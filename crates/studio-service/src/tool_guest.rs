//! Optional Linux cgroup v2 execution through the local Docker Desktop socket.
use std::{
    fs::{self, File},
    io::{self, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const STAGE: &str = r#"
set -eu
memory=$1
quota=$2
budget=$3
tasks=$4
shift 4
cg=/sys/fs/cgroup
[ -r "$cg/cgroup.controllers" ] &&
[ "$(cat "$cg/memory.max")" = "$memory" ] &&
[ "$(cat "$cg/memory.swap.max")" = 0 ] &&
[ "$(cat "$cg/pids.max")" = "$tasks" ] &&
[ "$(cat "$cg/cpu.max")" = "$quota 100000" ] || {
    echo 'Linux guest did not apply the requested cgroup v2 limits' >&2
    exit 125
}
"$@" </dev/null &
tool=$!
check_limits() {
    while read -r key value; do
        if [ "$key" = oom_kill ] && [ "$value" -gt 0 ]; then exit 201; fi
    done < "$cg/memory.events"
    while read -r key value; do
        if [ "$key" = max ] && [ "$value" -gt 0 ]; then exit 203; fi
    done < "$cg/pids.events"
    while read -r key value; do
        if [ "$key" = usage_usec ] && [ "$value" -ge "$budget" ]; then
            cat "$cg/cpu.stat" >&2
            exit 202
        fi
    done < "$cg/cpu.stat"
}
while kill -0 "$tool" 2>/dev/null; do
    check_limits
    # The host supplies ticks. A shell builtin waits without creating another
    # Linux task when every slot in this stage is legitimately occupied.
    IFS= read -r tick || exit 125
done
status=0
wait "$tool" || status=$?
check_limits
[ "$status" -eq 0 ]
"#;

const DEFAULT_IMAGE: &str = "las-eda-guest:bookworm";

thread_local! {
    static IMAGE: std::cell::RefCell<Option<Option<String>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn image() -> Option<String> {
    IMAGE
        .with_borrow(|current| current.clone())
        .unwrap_or_else(|| std::env::var("LAS_EDA_GUEST_IMAGE").ok())
}

pub(crate) fn enabled() -> bool {
    image().is_some()
}

pub(crate) fn scoped<T>(root: &Path, run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let previous = IMAGE.replace(Some(configured_image(root)?));
    struct Restore(Option<Option<String>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            IMAGE.replace(self.0.take());
        }
    }
    let _restore = Restore(previous);
    run()
}

fn configured_image(root: &Path) -> Result<Option<String>, String> {
    let inherited = std::env::var("LAS_EDA_GUEST_IMAGE").ok();
    match fs::read_to_string(root.join(".logic/eda-backend")) {
        Ok(value) if value == "native" => Ok(None),
        Ok(value) if value == "guest" => {
            Ok(Some(inherited.unwrap_or_else(|| DEFAULT_IMAGE.into())))
        }
        Ok(_) => Err("Invalid EDA backend setting".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(inherited),
        Err(error) => Err(error.to_string()),
    }
}

pub(crate) fn save(root: &Path, enabled: bool) -> Result<(), String> {
    use std::io::Write;
    let dir = root.join(".logic");
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|error| error.to_string())?;
    let temp = dir.join(format!(
        "eda-backend-{:032x}.tmp",
        u128::from_ne_bytes(nonce)
    ));
    let mut file = File::create_new(&temp).map_err(|error| error.to_string())?;
    let result = file
        .write_all(if enabled { b"guest" } else { b"native" })
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temp, dir.join("eda-backend")));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.map_err(|error| error.to_string())
}

fn probe(args: &[&str]) -> Option<String> {
    use std::io::Read;
    let mut child = docker()
        .ok()?
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut output = String::new();
                child
                    .stdout
                    .take()?
                    .take(1024)
                    .read_to_string(&mut output)
                    .ok()?;
                return Some(output.trim().into());
            }
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub(crate) fn setup_image() -> String {
    image()
        .or_else(|| std::env::var("LAS_EDA_GUEST_IMAGE").ok())
        .unwrap_or_else(|| DEFAULT_IMAGE.into())
}

pub(crate) fn docker_status() -> &'static str {
    match probe(&["info", "--format", "{{.OSType}} {{.CgroupVersion}}"]) {
        Some(value) if value == "linux 2" => "ready",
        Some(_) => "incompatible",
        None => "disconnected",
    }
}

pub(crate) fn image_installed(image: &str) -> bool {
    probe(&["image", "inspect", "--format", "{{.Id}}", image]).is_some()
}

pub(crate) fn status() -> serde_json::Value {
    let enabled = enabled();
    let image = setup_image();
    let docker = docker_status();
    let installed = (docker == "ready").then(|| image_installed(&image));
    serde_json::json!({"supported":true,"enabled":enabled,"docker":docker,"image":image,"installed":installed})
}

struct Limits {
    memory: u64,
    cpu_quota: u64,
    cpu_budget: u64,
    tasks: u32,
}

pub(crate) fn execute(
    binary: &Path,
    args: &[&str],
    dir: &Path,
    log_name: &str,
    deadline: Instant,
) -> Result<bool, String> {
    let command = if let Ok(relative) = binary.strip_prefix(dir) {
        Path::new("/work").join(relative)
    } else if binary.starts_with("/usr/bin") {
        binary.to_owned()
    } else {
        return Err("Invalid Linux guest tool path".into());
    };
    run(
        &command,
        args,
        dir,
        log_name,
        deadline,
        Limits {
            memory: 4 * 1024 * 1024 * 1024,
            cpu_quota: 200_000,
            cpu_budget: 45_000_000,
            tasks: 64,
        },
    )
}

pub(crate) fn docker() -> Result<Command, String> {
    let binary = super::host_executable("docker").ok_or("Docker Desktop CLI is unavailable")?;
    let home = std::env::var_os("HOME").ok_or("Missing HOME for Docker Desktop")?;
    let socket = PathBuf::from(home).join(".docker/run/docker.sock");
    let mut address = std::ffi::OsString::from("unix://");
    address.push(socket);
    let mut command = Command::new(binary);
    command
        .env_remove("DOCKER_CONTEXT")
        .arg("--host")
        .arg(address);
    Ok(command)
}

fn run(
    binary: &Path,
    args: &[&str],
    dir: &Path,
    log_name: &str,
    deadline: Instant,
    limits: Limits,
) -> Result<bool, String> {
    let image = image().ok_or("Missing Linux guest image")?;
    if image.is_empty() || image.starts_with('-') {
        return Err("Invalid Linux guest image reference".into());
    }
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let path = dir
        .to_str()
        .filter(|s| !s.contains([',', '"', '\n', '\r']))
        .ok_or("Linux guest run directory contains unsupported characters")?;
    let mount = format!("type=bind,src={path},dst=/work");
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let name = format!("las-eda-{:032x}", u128::from_ne_bytes(nonce));
    crate::jobs::checkpoint()?;
    let output = docker()?
        .args([
            "create",
            "--pull=never",
            "--interactive",
            "--name",
            &name,
            "--network=none",
            "--cgroupns=private",
            "--log-driver=none",
            "--ipc=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--pids-limit",
            &limits.tasks.to_string(),
            "--ulimit",
            "fsize=67108864:67108864",
            "--ulimit",
            "core=0:0",
            "--memory",
            &limits.memory.to_string(),
            "--memory-swap",
            &limits.memory.to_string(),
            "--cpu-period=100000",
            "--cpu-quota",
            &limits.cpu_quota.to_string(),
            "--tmpfs",
            "/tmp:rw,nosuid,nodev,size=64m",
            "--mount",
            &mount,
            "--workdir",
            "/work",
            "--entrypoint",
            "/bin/sh",
            &image,
            "-c",
            STAGE,
            "las-eda",
            &limits.memory.to_string(),
            &limits.cpu_quota.to_string(),
            &limits.cpu_budget.to_string(),
            &limits.tasks.to_string(),
        ])
        .arg(binary)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Create Linux EDA guest: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let result = (|| {
        crate::jobs::checkpoint()?;
        if Instant::now() >= deadline {
            return Err(format!("Tool timed out before starting {log_name}"));
        }
        let log = File::create(dir.join(log_name)).map_err(|e| e.to_string())?;
        let (mut ticks, input) = UnixStream::pair().map_err(|error| error.to_string())?;
        ticks
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let mut child = docker()?
            .args(["start", "--attach", "--interactive", &name])
            .stdin(Stdio::from(OwnedFd::from(input)))
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log)
            .spawn()
            .map_err(|e| e.to_string())?;
        crate::jobs::stage(log_name);
        let mut next_scan = Instant::now();
        let mut next_tick = next_scan;
        loop {
            let check = (|| {
                crate::jobs::checkpoint()?;
                if Instant::now() >= deadline {
                    return Err(format!("Tool timed out during {log_name}"));
                }
                if fs::metadata(dir.join(log_name))
                    .is_ok_and(|m| m.len() > super::rtl_verification::LOG_LIMIT)
                {
                    return Err("Tool output exceeded 4 MiB".into());
                }
                if fs::metadata(dir.join("simulation.vcd"))
                    .is_ok_and(|m| m.len() > super::rtl_stimuli::VCD_LIMIT)
                {
                    return Err("VCD exceeds 12 MiB".into());
                }
                let status = child.try_wait().map_err(|e| e.to_string())?;
                if status.is_none() && Instant::now() >= next_tick {
                    if let Err(error) = ticks.write(b"\n") {
                        // A full pipe already contains a tick. At shutdown the
                        // CLI may close stdin just before publishing its status.
                        if !matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::BrokenPipe
                                | io::ErrorKind::ConnectionReset
                        ) {
                            return Err(format!("Wake Linux guest supervisor: {error}"));
                        }
                    }
                    next_tick = Instant::now() + Duration::from_millis(50);
                }
                if status.is_some() || Instant::now() >= next_scan {
                    super::rtl_verification::check_run_artifacts(&dir)?;
                    next_scan = Instant::now() + Duration::from_millis(250);
                }
                Ok(status)
            })();
            match check {
                Ok(Some(status)) => {
                    break match status.code() {
                        Some(201) => Err("Linux guest reached its kernel memory limit".into()),
                        Some(202) => Err("Linux guest exhausted its cumulative CPU budget".into()),
                        Some(203) => Err("Linux guest reached its kernel task limit".into()),
                        Some(125) => {
                            Err("Linux guest could not start or apply cgroup v2 limits".into())
                        }
                        Some(137) => {
                            // An OOM can kill PID 1 before it reads memory.events.
                            let state = docker()?
                                .args(["inspect", "--format", "{{.State.OOMKilled}}", &name])
                                .output()
                                .map_err(|error| error.to_string())?;
                            if state.status.success() && state.stdout.trim_ascii() == b"true" {
                                Err("Linux guest reached its kernel memory limit".into())
                            } else {
                                Err("Linux guest was killed; inspect the stage log".into())
                            }
                        }
                        _ => Ok(status.success()),
                    };
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(error);
                }
            }
        }
    })();
    // The daemon owns the guest process tree, so killing the CLI alone is insufficient.
    let cleanup = docker()?
        .args(["rm", "--force", &name])
        .output()
        .map_err(|e| e.to_string())?;
    if !cleanup.status.success() {
        return Err(format!(
            "Remove Linux EDA guest {name}: {}",
            String::from_utf8_lossy(&cleanup.stderr).trim()
        ));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "Requires Docker Desktop with the LAS EDA guest image"]
    fn guest_kernel_limits_stop_descendants_and_eda_reruns() {
        let root = std::env::temp_dir().join(format!("las-guest-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for (name, limits, program, expected) in [
            (
                "cpu",
                Limits {
                    memory: 128 * 1024 * 1024,
                    cpu_quota: 10_000,
                    cpu_budget: 350_000,
                    tasks: 64,
                },
                r#"(sleep 8; touch survived) & (while :; do :; done) & (while :; do :; done) & wait"#,
                "cumulative CPU budget",
            ),
            (
                "tasks",
                Limits {
                    memory: 128 * 1024 * 1024,
                    cpu_quota: 100_000,
                    cpu_budget: 45_000_000,
                    tasks: 8,
                },
                r#"exec python3 -c '
import os, subprocess, time
if os.fork() == 0:
    open("armed", "w").close()
    time.sleep(2)
    open("survived", "w").close()
    os._exit(0)
while not os.path.exists("armed"):
    time.sleep(0.01)
for _ in range(9):
    try:
        subprocess.Popen(["sleep", "5"])
    except BlockingIOError:
        break
'"#,
                "kernel task limit",
            ),
            (
                "memory",
                Limits {
                    memory: 64 * 1024 * 1024,
                    cpu_quota: 100_000,
                    cpu_budget: 45_000_000,
                    tasks: 64,
                },
                r#"(sleep 8; touch survived) & python3 -c 'import os, time; os.fork(); a = bytearray(42*1024*1024); time.sleep(20)' & wait"#,
                "kernel memory limit",
            ),
        ] {
            let dir = root.join(name);
            fs::create_dir(&dir).unwrap();
            let error = run(
                Path::new("/bin/sh"),
                &["-c", &format!("echo ready; {program}")],
                &dir,
                "group.log",
                Instant::now() + Duration::from_secs(25),
                limits,
            )
            .unwrap_err();
            assert!(
                error.contains(expected),
                "{error}: {}",
                super::super::rtl_verification::log(&dir, "group.log")
            );
            assert!(super::super::rtl_verification::log(&dir, "group.log").contains("ready"));
            assert!(!dir.join("survived").exists());
            if name == "tasks" {
                assert!(dir.join("armed").exists());
                std::thread::sleep(Duration::from_secs(2));
                assert!(!dir.join("survived").exists());
            }
            if name == "cpu" {
                let log = crate::rtl_verification::log(&dir, "group.log");
                assert!(
                    log.lines()
                        .filter_map(|line| line.strip_prefix("nr_throttled "))
                        .any(|value| value.parse::<u64>().is_ok_and(|count| count > 0)),
                    "{log}"
                );
            }
        }
        // Filling the limit without a rejected creation is valid. The
        // supervisor must not consume a temporary slot for its own timer.
        for (script, success) in [("sleep 0.3 & wait", true), ("exit 203", false)] {
            assert_eq!(
                run(
                    Path::new("/bin/sh"),
                    &["-c", script],
                    &root,
                    "status.log",
                    Instant::now() + Duration::from_secs(15),
                    Limits {
                        memory: 128 * 1024 * 1024,
                        cpu_quota: 100_000,
                        cpu_budget: 45_000_000,
                        tasks: 3
                    },
                )
                .unwrap(),
                success
            );
        }
        let service = crate::Service::open(&root).unwrap();
        let setting = |service: &crate::Service, method: &str, args| {
            service
                .execute(crate::Request {
                    method: method.into(),
                    args,
                    actor: "gui".into(),
                })
                .unwrap()
        };
        setting(&service, "eda.settings.set", json!({"enabled":false}));
        assert_eq!(
            setting(&service, "eda.settings.get", json!({}))["enabled"],
            false
        );
        setting(&service, "eda.settings.set", json!({"enabled":true}));
        drop(service);
        let service = crate::Service::open(&root).unwrap();
        let status = setting(&service, "eda.settings.get", json!({}));
        assert_eq!(status["enabled"], true);
        assert_eq!(status["docker"], "ready");
        assert_eq!(status["installed"], true);
        for method in ["verify.rtl", "synthesis.run"] {
            let result = service
                .execute(crate::Request {
                    method: method.into(),
                    args: json!({"expected_revision":0}),
                    actor: "test".into(),
                })
                .unwrap();
            assert_eq!(result["success"], true, "{result}");
            if method == "verify.rtl" {
                assert_eq!(result["rtl_passed"], 320);
            } else {
                let netlist =
                    Path::new(result["artifact_directory"].as_str().unwrap()).join("netlist.json");
                let json: serde_json::Value =
                    serde_json::from_slice(&fs::read(netlist).unwrap()).unwrap();
                assert!(!json["modules"]["las_ALU32"]["cells"]
                    .as_object()
                    .unwrap()
                    .is_empty());
            }
        }
        for name in ["cpu", "memory", "tasks"] {
            assert!(!root.join(name).join("survived").exists());
        }
        drop(service);
        fs::remove_dir_all(root).unwrap();
    }
}
