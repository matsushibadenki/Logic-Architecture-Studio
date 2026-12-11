//! Sampled generated-RTL verification. Only validated, internally generated code
//! is executed, with fixed arguments and bounded wall time/output.
use design_core::{Document, Kind, TestVector};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[cfg(unix)]
const TOOL_FILE_LIMIT: u64 = 64 * 1024 * 1024;
pub(crate) const LOG_LIMIT: u64 = 4 * 1024 * 1024;

const RUN_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
const RUN_ARTIFACT_ENTRIES: usize = 8192;

pub(crate) fn check_run_artifacts(root: &Path) -> Result<(), String> {
    let mut directories = vec![root.to_path_buf()];
    let mut bytes = 0u64;
    let mut entries = 0;
    while let Some(directory) = directories.pop() {
        let scan = (|| -> std::io::Result<Option<&str>> {
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                entries += 1;
                if entries > RUN_ARTIFACT_ENTRIES {
                    return Ok(Some("Tool artifact directory exceeded 8192 entries"));
                }
                // DirEntry::metadata does not follow symbolic links.
                let metadata = match entry.metadata() {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if metadata.is_dir() {
                    directories.push(entry.path());
                } else if metadata.is_file() {
                    bytes = bytes.saturating_add(metadata.len());
                    if bytes > RUN_ARTIFACT_BYTES {
                        return Ok(Some("Tool artifacts exceeded 256 MiB"));
                    }
                }
            }
            Ok(None)
        })();
        match scan {
            Ok(None) => {}
            Ok(Some(message)) => return Err(message.into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Could not monitor tool artifacts: {error}")),
        }
    }
    Ok(())
}

pub(crate) const RTL_INPUT_FILE: &str = "inputs.hex";
pub(crate) const RTL_TESTBENCH_BYTES: usize = 16 * 1024 * 1024;

struct RtlTestbench {
    source: String,
    stimulus: String,
    reference: Vec<BTreeMap<String, u64>>,
    contract: design_core::TestReport,
}

fn testbench(
    doc: &Document,
    revision: u64,
    vectors: &[TestVector],
) -> Result<RtlTestbench, String> {
    use std::fmt::Write;
    crate::jobs::checkpoint()?;
    let ports: Vec<_> = doc
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, Kind::Input | Kind::Output))
        .collect();
    if vectors
        .len()
        .saturating_mul(ports.iter().filter(|n| n.kind == Kind::Output).count())
        > 131_072
    {
        return Err("RTL samples exceed 131072 output values".into());
    }
    let mut text = "`timescale 1ns/1ps\nmodule __las_verification_tb;\n".to_string();
    for (i, n) in ports.iter().enumerate() {
        text += &format!(
            "{}{} [{}:0] p{i};\n",
            if n.kind == Kind::Input { "reg" } else { "wire" },
            if n.signed { " signed" } else { "" },
            n.width - 1
        );
    }
    text += &format!(
        "las_{} dut ({});\n",
        doc.name,
        ports
            .iter()
            .enumerate()
            .map(|(i, n)| format!(".n_{}(p{i})", n.name))
            .collect::<Vec<_>>()
            .join(",")
    );
    let input_ports: Vec<_> = ports
        .iter()
        .enumerate()
        .filter(|(_, n)| n.kind == Kind::Input)
        .collect();
    let output_ports: Vec<_> = ports
        .iter()
        .enumerate()
        .filter(|(_, n)| n.kind == Kind::Output)
        .map(|(i, _)| format!("p{i}"))
        .collect();
    let output_format = vec!["%h"; output_ports.len()].join(" ");
    let output_list = output_ports.join(",");
    // Compile one loop body regardless of how many vectors are supplied.
    // Keep the hex stream in declaration order so both simulators see the
    // same fixed-width input bits, including signed values.
    text += "integer vector_index;\n";
    if !input_ports.is_empty() {
        text += "integer stimulus_file;\nreg [63:0] stimulus_bits;\n";
    }
    text += "initial begin\n";
    if !input_ports.is_empty() {
        writeln!(text, "stimulus_file = $fopen(\"{RTL_INPUT_FILE}\", \"r\");")
            .expect("write to String");
        text += "if (stimulus_file == 0) $fatal(1, \"Could not open RTL inputs\");\n";
    }
    writeln!(
        text,
        "for (vector_index = 0; vector_index < {}; vector_index = vector_index + 1) begin",
        vectors.len()
    )
    .expect("write to String");
    // Assign scanned bits explicitly so older Verilator versions update driven logic.
    for &(i, port) in &input_ports {
        writeln!(
            text,
            "if ($fscanf(stimulus_file, \"%h\", stimulus_bits) != 1) $fatal(1, \"Invalid RTL input at vector %0d\", vector_index);\np{i} = stimulus_bits[{}:0];",
            port.width - 1
        )
        .expect("write to String");
    }
    writeln!(
        text,
        "#1; $display(\"LAS_RESULT %0d {output_format}\", vector_index, {output_list});\nend"
    )
    .expect("write to String");
    if !input_ports.is_empty() {
        text += "$fclose(stimulus_file);\n";
    }
    text += "$display(\"LAS_DONE\"); $finish;\nend\nendmodule\n";

    let mut stimulus = String::new();
    let mut reference = Vec::new();
    let contract =
        design_core::verify_with_samples(doc, revision, vectors, |index, inputs, actual| {
            if index % 64 == 0 {
                crate::jobs::checkpoint()?;
            }
            for &(_, port) in &input_ports {
                writeln!(stimulus, "{:x}", inputs[&port.name]).expect("write to String");
            }
            if text.len() + stimulus.len() > RTL_TESTBENCH_BYTES {
                return Err("RTL testbench and inputs exceed 16 MiB".into());
            }
            reference.push(actual);
            Ok(())
        })?;
    Ok(RtlTestbench {
        source: text,
        stimulus,
        reference,
        contract,
    })
}
#[cfg(target_os = "macos")]
fn tool_command(binary: &Path, dir: &Path) -> Result<Command, String> {
    const PROFILE: &str = r#"
        (version 1)
        (allow default)
        (deny network*)
        (deny file-write*)
        (allow file-write* (subpath (param "RUN_DIR")) (literal "/dev/null"))
    "#;
    let dir = dir.canonicalize().map_err(|error| error.to_string())?;
    let binary = binary.canonicalize().map_err(|error| error.to_string())?;
    let mut parameter = std::ffi::OsString::from("RUN_DIR=");
    parameter.push(&dir);
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .arg("-D")
        .arg(parameter)
        .args(["-p", PROFILE])
        .arg(binary)
        .env("TMPDIR", &dir)
        .env("TMP", &dir)
        .env("TEMP", &dir)
        .env("CLANG_MODULE_CACHE_PATH", dir.join("clang-module-cache"));
    Ok(command)
}

#[cfg(target_os = "macos")]
const MACOS_GROUP_LIMITS: (u64, Duration) = (4 * 1024 * 1024 * 1024, Duration::from_secs(90));

#[cfg(target_os = "macos")]
fn check_process_group(
    group: u32,
    max_resident_bytes: u64,
    max_cpu: Duration,
) -> Result<(), String> {
    // Darwin's proc_listpids filter for an exact process group.
    const PROC_PGRP_ONLY: u32 = 2;
    const MAX_PROCESSES: usize = 64;
    let mut pids = [0i32; MAX_PROCESSES + 1];
    let bytes = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            group,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as i32,
        )
    };
    if bytes < 0 {
        return Err(format!(
            "Could not monitor tool processes: {}",
            std::io::Error::last_os_error()
        ));
    }
    let count = bytes as usize / std::mem::size_of::<i32>();
    if count > MAX_PROCESSES {
        return Err("Tool process group exceeded 64 processes".into());
    }
    let mut resident = 0u64;
    let mut cpu_nanoseconds = 0u64;
    for &pid in &pids[..count] {
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v1>::uninit();
        let result =
            unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V1, info.as_mut_ptr().cast()) };
        // A process may exit between enumeration and the resource query.
        if result == 0 {
            let info = unsafe { info.assume_init() };
            resident = resident.saturating_add(info.ri_resident_size);
            // Include time the kernel has already attributed to reaped children.
            for time in [
                info.ri_user_time,
                info.ri_system_time,
                info.ri_child_user_time,
                info.ri_child_system_time,
            ] {
                cpu_nanoseconds = cpu_nanoseconds.saturating_add(time);
            }
        }
    }
    if Duration::from_nanos(cpu_nanoseconds) > max_cpu {
        return Err(format!(
            "Tool process group exceeded {} ms of CPU time",
            max_cpu.as_millis()
        ));
    }
    if resident > max_resident_bytes {
        return Err(format!(
            "Tool process group exceeded {} bytes of resident memory",
            max_resident_bytes
        ));
    }
    Ok(())
}

// The C++ build can spend minutes waiting for CPU on a busy host.
pub(crate) const VERILATOR_WALL_LIMIT: Duration = Duration::from_secs(240);

pub(crate) fn verilator_arguments(top: &str, trace: bool) -> Vec<&str> {
    let mut args = vec!["--binary", "--timing"];
    if trace {
        args.push("--trace");
    }
    args.extend([
        "--top-module",
        top,
        "--Mdir",
        "obj_dir",
        "-o",
        "las_sim",
        "--build-jobs",
        "2",
        // Each verification builds a fresh executable for a bounded stimulus set.
        "-MAKEFLAGS",
        "OPT_FAST=-O0 OPT_GLOBAL=-O0",
        "-Wno-fatal",
        "design.v",
        "testbench.v",
    ]);
    args
}

pub(crate) fn execute(
    binary: &Path,
    args: &[&str],
    dir: &Path,
    log_name: &str,
    deadline: Instant,
) -> Result<bool, String> {
    crate::jobs::checkpoint()?;
    if Instant::now() >= deadline {
        return Err(format!("Tool timed out before starting {log_name}"));
    }
    check_run_artifacts(dir)?;
    #[cfg(target_os = "macos")]
    if crate::tool_guest::enabled() {
        return crate::tool_guest::execute(binary, args, dir, log_name, deadline);
    }
    #[cfg(target_os = "macos")]
    {
        let volume = crate::tool_volume::ToolVolume::open(dir)?;
        let binary = binary.canonicalize().map_err(|error| error.to_string())?;
        let original = dir.canonicalize().map_err(|error| error.to_string())?;
        let staged = binary
            .strip_prefix(&original)
            .ok()
            .map(|path| volume.work.join(path));
        let result = execute_stage(
            staged.as_deref().unwrap_or(&binary),
            args,
            &volume.work,
            log_name,
            deadline,
            MACOS_GROUP_LIMITS,
        );
        if result.is_ok() {
            volume.publish(dir)?;
        } else {
            // Preserve the bounded diagnostic log when the stage is aborted.
            let source = volume.work.join(log_name);
            if let Ok(metadata) = fs::symlink_metadata(&source) {
                if metadata.is_file() && metadata.len() <= LOG_LIMIT {
                    let destination = dir.join(log_name);
                    if !destination.exists() && fs::symlink_metadata(&destination).is_err() {
                        let _ = fs::copy(source, destination);
                    }
                }
            }
        }
        result
    }
    #[cfg(not(target_os = "macos"))]
    execute_stage(binary, args, dir, log_name, deadline)
}

fn execute_stage(
    binary: &Path,
    args: &[&str],
    dir: &Path,
    log_name: &str,
    deadline: Instant,
    #[cfg(target_os = "macos")] group_limits: (u64, Duration),
) -> Result<bool, String> {
    crate::jobs::checkpoint()?;
    check_run_artifacts(dir)?;
    let log = File::create(dir.join(log_name)).map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    let mut command = tool_command(binary, dir)?;
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new(binary);
    command
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        // The limits are inherited by compilers and simulators spawned by the tool.
        // Only async-signal-safe calls are allowed between fork and exec.
        unsafe {
            command.pre_exec(|| {
                for (resource, maximum) in [
                    (libc::RLIMIT_FSIZE, TOOL_FILE_LIMIT as libc::rlim_t),
                    (libc::RLIMIT_CORE, 0),
                    (libc::RLIMIT_CPU, 120),
                ] {
                    let mut limit = libc::rlimit {
                        rlim_cur: 0,
                        rlim_max: 0,
                    };
                    if libc::getrlimit(resource, &mut limit) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    limit.rlim_max = limit.rlim_max.min(maximum);
                    limit.rlim_cur = limit.rlim_cur.min(limit.rlim_max);
                    if libc::setrlimit(resource, &limit) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(target_os = "linux")]
    let cgroup = crate::tool_cgroup::ToolCgroup::configured()?;
    #[cfg(target_os = "linux")]
    if let Some(group) = &cgroup {
        group
            .attach(&mut command)
            .map_err(|error| format!("Join EDA cgroup: {error}"))?;
    }
    crate::jobs::checkpoint()?;
    if Instant::now() >= deadline {
        return Err(format!("Tool timed out before starting {log_name}"));
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    crate::jobs::stage(log_name);
    let mut last_scan = Instant::now();
    let monitored = loop {
        let exited = crate::tool_process::exited(&mut child);
        #[cfg(unix)]
        if exited
            .as_ref()
            .is_err_and(|error| error.raw_os_error() == Some(libc::ECHILD))
        {
            // We no longer own a waitable PID. Never signal its numeric group.
            return Err(format!("Lost EDA child during {log_name}"));
        }
        #[cfg(target_os = "macos")]
        let quota_error = match crate::tool_volume::exhausted(dir) {
            Ok(true) => Some("Tool exhausted the macOS disk quota".to_owned()),
            Ok(false) => None,
            Err(error) => Some(format!("Could not check tool disk quota: {error}")),
        };
        #[cfg(target_os = "macos")]
        let quota_error = quota_error.or_else(|| {
            if matches!(exited, Ok(false)) {
                check_process_group(child.id(), group_limits.0, group_limits.1).err()
            } else {
                None
            }
        });
        #[cfg(target_os = "linux")]
        let quota_error = cgroup
            .as_ref()
            .and_then(|group| group.check(45_000_000).err());
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let quota_error = None;
        if crate::jobs::cancelled() {
            break Err("Job cancelled".into());
        }
        if let Some(error) = quota_error.or_else(|| output_limit_error(dir, log_name)) {
            break Err(error);
        }
        if Instant::now() >= deadline {
            break Err(format!("Tool timed out during {log_name}"));
        }
        match exited {
            Ok(true) => break Ok(()),
            Err(error) => {
                break Err(format!(
                    "Could not monitor EDA tool during {log_name}: {error}"
                ))
            }
            Ok(false) => {}
        }
        if last_scan.elapsed() >= Duration::from_millis(250) {
            last_scan = Instant::now();
            if let Err(error) = check_run_artifacts(dir) {
                break Err(error);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    #[cfg(target_os = "linux")]
    let group_stop = cgroup.as_ref().map(|group| group.kill()).transpose();
    let status = crate::tool_process::finish(&mut child, monitored.is_err())
        .map_err(|error| format!("Finish EDA stage {log_name}: {error}"))?;
    #[cfg(target_os = "linux")]
    group_stop.map_err(|error| format!("Stop EDA cgroup: {error}"))?;
    monitored?;
    // Inspect the final output after stopping remaining helpers, including
    // when the tool itself returned an ordinary nonzero exit code.
    check_run_artifacts(dir)?;
    if let Some(error) = output_limit_error(dir, log_name) {
        return Err(error);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if status.signal() == Some(libc::SIGXFSZ) {
            return Err("Tool reached the OS file-size limit".into());
        }
    }
    Ok(status.success())
}

fn output_limit_error(dir: &Path, log_name: &str) -> Option<String> {
    if fs::metadata(dir.join(log_name)).is_ok_and(|m| m.len() > LOG_LIMIT) {
        Some("Tool output exceeded 4 MiB".into())
    } else if fs::metadata(dir.join("simulation.vcd"))
        .is_ok_and(|m| m.len() > crate::rtl_stimuli::VCD_LIMIT)
    {
        Some("VCD exceeds 12 MiB".into())
    } else {
        None
    }
}
pub(crate) fn log(dir: &Path, name: &str) -> String {
    let mut bytes = vec![];
    if let Ok(file) = File::open(dir.join(name)) {
        let _ = file.take(LOG_LIMIT).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
fn compare(
    text: &str,
    outputs: &[String],
    reference: &[BTreeMap<String, u64>],
) -> Result<(usize, Vec<String>), String> {
    let mut seen = 0;
    let mut passed = 0;
    let mut failures = vec![];
    let mut done = false;
    for line in text.lines() {
        if line == "LAS_DONE" {
            if done || seen != reference.len() {
                return Err("Incomplete or duplicated RTL result stream".into());
            }
            done = true;
        }
        if !line.starts_with("LAS_RESULT ") {
            continue;
        }
        let words: Vec<_> = line.split_whitespace().collect();
        if done
            || words.len() != outputs.len() + 2
            || words[1].parse::<usize>().ok() != Some(seen)
            || seen >= reference.len()
        {
            return Err("Malformed RTL result stream".into());
        }
        let matches = outputs.iter().enumerate().all(|(i, name)| {
            u64::from_str_radix(words[i + 2], 16).ok() == reference[seen].get(name).copied()
        });
        if matches {
            passed += 1;
        } else if failures.len() < 20 {
            failures.push(format!(
                "Vector {seen}: RTL {} ; Rust {:?}",
                words[2..].join(" "),
                reference[seen]
            ));
        }
        seen += 1;
    }
    if !done || seen != reference.len() {
        return Err("RTL simulation did not produce every vector and completion marker".into());
    }
    Ok((passed, failures))
}
#[derive(Clone, Copy)]
enum Engine {
    Icarus,
    Verilator,
}
impl Engine {
    fn id(self) -> &'static str {
        match self {
            Self::Icarus => "icarus",
            Self::Verilator => "verilator",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Icarus => "Icarus Verilog",
            Self::Verilator => "Verilator",
        }
    }
}
pub fn run_verilator(
    root: &Path,
    revision: u64,
    doc: &Document,
    vectors: &[TestVector],
) -> Result<Value, String> {
    if doc.has_modules() {
        return run_verilator(root, revision, &doc.flatten()?, vectors);
    }
    run_engine_source(root, revision, doc, vectors, &doc.rtl()?, Engine::Verilator)
}
pub fn run(
    root: &Path,
    revision: u64,
    doc: &Document,
    vectors: &[TestVector],
) -> Result<Value, String> {
    if doc.has_modules() {
        return run(root, revision, &doc.flatten()?, vectors);
    }
    run_engine_source(root, revision, doc, vectors, &doc.rtl()?, Engine::Icarus)
}
#[cfg(test)]
fn run_source(
    root: &Path,
    revision: u64,
    doc: &Document,
    vectors: &[TestVector],
    source: &str,
) -> Result<Value, String> {
    run_engine_source(root, revision, doc, vectors, source, Engine::Icarus)
}
fn run_engine_source(
    root: &Path,
    revision: u64,
    doc: &Document,
    vectors: &[TestVector],
    source: &str,
    engine: Engine,
) -> Result<Value, String> {
    let RtlTestbench {
        source: bench,
        stimulus,
        reference,
        contract,
    } = testbench(doc, revision, vectors)?;
    let compiler = super::executable(match engine {
        Engine::Icarus => "iverilog",
        Engine::Verilator => "verilator",
    })
    .ok_or_else(|| format!("{} is not installed", engine.label()))?;
    let runtime = match engine {
        Engine::Icarus => {
            Some(super::executable("vvp").ok_or("Icarus vvp runtime is not installed")?)
        }
        Engine::Verilator => None,
    };
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let dir = root.join(format!(".logic/runs/rtl-{}-{revision}-{run}", engine.id()));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    fs::write(dir.join("design.v"), source).map_err(|e| e.to_string())?;
    fs::write(dir.join("testbench.v"), bench).map_err(|e| e.to_string())?;
    if !stimulus.is_empty() {
        fs::write(dir.join(RTL_INPUT_FILE), stimulus).map_err(|e| e.to_string())?;
    }
    fs::write(
        dir.join("vectors.json"),
        serde_json::to_vec(vectors).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        dir.join("reference.json"),
        serde_json::to_vec(&reference).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let deadline = Instant::now()
        + match engine {
            Engine::Icarus => Duration::from_secs(30),
            Engine::Verilator => VERILATOR_WALL_LIMIT,
        };
    let mut result = json!({"revision":revision,"backend":engine.id(),"engine":format!("{} / Rust · sampled vectors (not formal proof)",engine.label()),"success":false,"stage":"compile","total":vectors.len(),"rtl_passed":0,"contract_passed":contract.passed,"failures":contract.failures,"artifact_directory":dir});
    let outcome = (|| -> Result<(), String> {
        let icarus = [
            "-g2012",
            "-s",
            "__las_verification_tb",
            "-o",
            "simulation.vvp",
            "design.v",
            "testbench.v",
        ];
        let verilator;
        let arguments: &[&str] = match engine {
            Engine::Icarus => &icarus,
            Engine::Verilator => {
                verilator = verilator_arguments("__las_verification_tb", false);
                &verilator
            }
        };
        if !execute(&compiler, arguments, &dir, "compile.log", deadline)? {
            return Err("RTL compilation failed".into());
        }
        result["stage"] = json!("simulation");
        let runtime = runtime.unwrap_or_else(|| dir.join("obj_dir/las_sim"));
        let args: &[&str] = match engine {
            Engine::Icarus => &["-n", "simulation.vvp"],
            Engine::Verilator => &[],
        };
        if !execute(&runtime, args, &dir, "simulation.log", deadline)? {
            return Err("RTL simulation failed".into());
        }
        let outputs: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Output)
            .map(|n| n.name.clone())
            .collect();
        let (passed, failures) = compare(&log(&dir, "simulation.log"), &outputs, &reference)?;
        result["rtl_passed"] = json!(passed);
        result["success"] = json!(passed == vectors.len() && contract.passed == vectors.len());
        result["rtl_failures"] = json!(failures);
        result["stage"] = json!("complete");
        Ok(())
    })();
    if let Err(error) = outcome {
        result["error"] = json!(error);
    }
    result["log"] = json!(format!(
        "{}\n{}",
        log(&dir, "compile.log"),
        log(&dir, "simulation.log")
    )
    .chars()
    .take(256 * 1024)
    .collect::<String>());
    fs::write(
        dir.join("result.json"),
        serde_json::to_vec_pretty(&result).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(result)
}

pub fn prove_alu(root: &Path, revision: u64, doc: &Document) -> Result<Value, String> {
    let width = design_core::alu_width(doc)?;
    let source = doc.rtl()?;
    let yosys = super::executable("yosys").ok_or("Yosys is not installed")?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let dir = root.join(format!(".logic/runs/formal-{revision}-{timestamp}"));
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let dir = dir.canonicalize().map_err(|error| error.to_string())?;
    let high_bit = width - 1;
    let module = &doc.name;
    let miter = format!(
        "module __las_alu_miter(input [{high_bit}:0] a, b, input [1:0] op, output mismatch);
         wire [{high_bit}:0] actual;
         reg [{high_bit}:0] expected;
         las_{module} dut(.n_a(a), .n_b(b), .n_op(op), .n_result(actual));
         always @* begin
             case (op)
                 2'd0: expected = a + b;
                 2'd1: expected = a & b;
                 default: expected = a ^ b;
             endcase
         end
         assign mismatch = actual != expected;
         endmodule"
    );
    let script = "read_verilog design.v miter.v
prep -top __las_alu_miter -flatten
sat -timeout 25 -set-def-inputs -prove mismatch 0 -verify -show a -show b -show op -show actual -show expected -dump_json counterexample.json";
    for (name, content) in [
        ("design.v", source.as_str()),
        ("miter.v", &miter),
        ("prove.ys", script),
    ] {
        fs::write(dir.join(name), content).map_err(|error| error.to_string())?;
    }
    let outcome = execute(
        &yosys,
        &["-Q", "-s", "prove.ys"],
        &dir,
        "yosys.log",
        Instant::now() + Duration::from_secs(30),
    );
    let output = log(&dir, "yosys.log");
    let witness = File::open(dir.join("counterexample.json"))
        .ok()
        .and_then(|file| serde_json::from_reader::<_, Value>(file.take(64 * 1024)).ok())
        .and_then(|wave| {
            let signals = wave["signal"].as_array()?;
            let mut values = BTreeMap::new();
            for (name, bits) in [
                ("a", width),
                ("b", width),
                ("op", 2),
                ("actual", width),
                ("expected", width),
            ] {
                let signal = signals.iter().find(|signal| signal["name"] == name)?;
                let binary = signal["data"][0].as_str()?;
                if binary.len() != usize::from(bits) {
                    return None;
                }
                let value = u64::from_str_radix(binary, 2).ok()?;
                values.insert(name, format!("0x{value:x}"));
            }
            (values["actual"] != values["expected"]).then_some(values)
        });
    let status = match &outcome {
        Ok(true) if output.contains("SAT proof finished - no model found: SUCCESS!") => "proved",
        Ok(false) if witness.is_some() && output.contains("proof did fail") => "counterexample",
        _ => "inconclusive",
    };
    let result = json!({
        "revision": revision, "engine": "Yosys SAT", "status": status,
        "contract": "alu", "width": width,
        "counterexample": witness, "artifact_directory": dir,
        "error": outcome.err(), "log": output.chars().take(256 * 1024).collect::<String>(),
    });
    fs::write(
        dir.join("result.json"),
        serde_json::to_vec_pretty(&result).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Root(std::path::PathBuf);
    impl Root {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("las-rtl-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    #[ignore = "Runs native child processes (uses Seatbelt on macOS)"]
    fn stage_exit_stops_background_workers_and_preserves_tool_status() {
        let root = Root::new("worker-lifetime");
        for code in ["0", "9"] {
            let dir = root.0.join(code);
            fs::create_dir(&dir).unwrap();
            let success = execute_stage(
                Path::new("/bin/sh"),
                &[
                    "-c",
                    r#"
                    (echo ready > ready; sleep 1; echo late > late) &
                    while [ ! -s ready ]; do sleep 0.01; done
                    exit "$1"
                "#,
                    "test",
                    code,
                ],
                &dir,
                "stage.log",
                Instant::now() + Duration::from_secs(5),
                #[cfg(target_os = "macos")]
                MACOS_GROUP_LIMITS,
            )
            .unwrap();
            assert_eq!(success, code == "0");
            assert!(dir.join("ready").exists());
        }
        // No helpers: an already-exited leader must also keep its own status.
        for (program, success) in [("/usr/bin/true", true), ("/usr/bin/false", false)] {
            let actual = execute_stage(
                Path::new(program),
                &[],
                &root.0,
                "single.log",
                Instant::now() + Duration::from_secs(5),
                #[cfg(target_os = "macos")]
                MACOS_GROUP_LIMITS,
            )
            .unwrap();
            assert_eq!(actual, success);
        }
        std::thread::sleep(Duration::from_millis(1200));
        for code in ["0", "9"] {
            assert!(
                !root.0.join(code).join("late").exists(),
                "worker outlived stage {code}"
            );
        }
    }

    #[test]
    fn rejects_missing_duplicate_out_of_order_and_unknown_result_values() {
        let reference = vec![BTreeMap::from([("out".into(), u64::MAX)])];
        let outputs = vec!["out".into()];
        for text in [
            "",
            "LAS_RESULT 0 ffffffffffffffff",
            "LAS_DONE",
            "LAS_RESULT 1 0\nLAS_DONE",
            "LAS_RESULT 0 0\nLAS_RESULT 0 0\nLAS_DONE",
        ] {
            assert!(compare(text, &outputs, &reference).is_err());
        }
        let (passed, failures) = compare(
            "LAS_RESULT 0 xxxxxxxxxxxxxxxx\nLAS_DONE",
            &outputs,
            &reference,
        )
        .unwrap();
        assert_eq!(passed, 0);
        assert_eq!(failures.len(), 1);
        assert_eq!(
            compare(
                "LAS_RESULT 0 ffffffffffffffff\nLAS_DONE",
                &outputs,
                &reference
            )
            .unwrap()
            .0,
            1
        );
    }
    #[test]
    #[ignore = "Requires installed Icarus Verilog and child processes"]
    fn real_icarus_covers_widths_operators_contracts_and_bad_generated_rtl() {
        let root = Root::new("real");
        for width in [1, 8, 32, 64] {
            let mut doc = Document::demo();
            for node in doc.nodes.iter_mut() {
                if node.id != "op" {
                    node.width = width;
                }
            }
            let vectors = design_core::alu_vectors(&doc).unwrap();
            let result = run(&root.0, 17, &doc, &vectors).unwrap();
            assert_eq!(result["success"], true, "{result}");
            assert_eq!(result["rtl_passed"], 320);
            for (id, kind) in [
                ("add", Kind::Sub),
                ("bit_and", Kind::Or),
                ("bit_xor", Kind::Not),
            ] {
                doc.nodes.iter_mut().find(|n| n.id == id).unwrap().kind = kind;
            }
            doc.edges.retain(|e| e.id != "b_bit_xor");
            let custom: Vec<_> = vectors
                .iter()
                .map(|v| {
                    let inputs = v
                        .inputs
                        .iter()
                        .map(|(k, v)| (k.clone(), design_core::number(v).unwrap()))
                        .collect();
                    TestVector {
                        inputs: v.inputs.clone(),
                        expected: doc
                            .evaluate(&inputs)
                            .unwrap()
                            .into_iter()
                            .map(|(k, v)| (k, v.to_string()))
                            .collect(),
                    }
                })
                .collect();
            assert_eq!(run(&root.0, 18, &doc, &custom).unwrap()["success"], true);
        }
        let mut doc = Document::demo();
        doc.name = "tb".into(); // Must not collide with the generated testbench.
        let vectors = design_core::alu_vectors(&doc).unwrap();
        let source = doc.rtl().unwrap().replace("n_a + n_b", "n_a - n_b");
        let result = run_source(&root.0, 20, &doc, &vectors, &source).unwrap();
        assert_eq!(result["contract_passed"], 320);
        assert_eq!(result["success"], false);
        assert!(result["rtl_passed"].as_u64().unwrap() < 320);
        let result = run_source(&root.0, 21, &doc, &vectors, "invalid Verilog").unwrap();
        assert_eq!(result["success"], false);
        assert_eq!(result["stage"], "compile");
        assert!(result["error"].is_string());
        let mut bad_contract = vectors.clone();
        bad_contract[0].expected.insert("result".into(), "1".into());
        let result = run(&root.0, 22, &doc, &bad_contract).unwrap();
        assert_eq!(result["rtl_passed"], 320);
        assert_eq!(result["contract_passed"], 319);
        assert_eq!(result["success"], false);
        let service = crate::Service::open(&root.0).unwrap();
        let before = service.state.lock().unwrap().clone();
        let request = |revision| crate::Request {
            method: "verify.rtl".into(),
            args: json!({"expected_revision":revision}),
            actor: "test".into(),
        };
        assert!(service.execute(request(999)).is_err());
        assert_eq!(service.execute(request(0)).unwrap()["success"], true);
        assert_eq!(*service.state.lock().unwrap(), before);
    }
    #[test]
    #[ignore = "Requires Verilator, Icarus, C++ compiler and child processes"]
    fn real_verilator_differential_regression_and_failures() {
        let root = Root::new("verilator");
        for width in [1, 8, 32, 64] {
            let mut doc = Document::demo();
            for node in doc.nodes.iter_mut() {
                if node.id != "op" {
                    node.width = width;
                }
            }
            for alternate in [false, true] {
                if alternate {
                    for (id, kind) in [
                        ("add", Kind::Sub),
                        ("bit_and", Kind::Or),
                        ("bit_xor", Kind::Not),
                    ] {
                        doc.nodes.iter_mut().find(|n| n.id == id).unwrap().kind = kind;
                    }
                    doc.edges.retain(|e| e.id != "b_bit_xor");
                }
                let mut vectors = design_core::alu_vectors(&doc).unwrap();
                if alternate {
                    for vector in &mut vectors {
                        let inputs = vector
                            .inputs
                            .iter()
                            .map(|(k, v)| (k.clone(), design_core::number(v).unwrap()))
                            .collect();
                        vector.expected = doc
                            .evaluate(&inputs)
                            .unwrap()
                            .into_iter()
                            .map(|(k, v)| (k, v.to_string()))
                            .collect();
                    }
                }
                let icarus = run(&root.0, 0, &doc, &vectors).unwrap();
                let verilator = run_verilator(&root.0, 0, &doc, &vectors).unwrap();
                assert_eq!(
                    verilator["success"], true,
                    "width {width}, alternate {alternate}: {verilator}"
                );
                assert_eq!(verilator["rtl_passed"], icarus["rtl_passed"]);
                assert_eq!(verilator["contract_passed"], icarus["contract_passed"]);
                assert_eq!(verilator["backend"], "verilator");
            }
        }
        let mut doc = Document::demo();
        doc.name = "tb".into();
        let vectors = design_core::alu_vectors(&doc).unwrap();
        let bad = doc.rtl().unwrap().replace("n_a + n_b", "n_a - n_b");
        let result =
            run_engine_source(&root.0, 0, &doc, &vectors, &bad, Engine::Verilator).unwrap();
        assert_eq!(result["success"], false);
        assert_eq!(result["stage"], "complete");
        assert!(result["rtl_passed"].as_u64().unwrap() < 320);
        assert_eq!(result["contract_passed"], 320);
        let result = run_engine_source(
            &root.0,
            0,
            &doc,
            &vectors,
            "invalid Verilog",
            Engine::Verilator,
        )
        .unwrap();
        assert_eq!(result["success"], false);
        assert_eq!(result["stage"], "compile");
        let service = crate::Service::open(&root.0).unwrap();
        let result = service
            .execute(crate::Request {
                method: "verify.rtl".into(),
                args: json!({"expected_revision":0,"engine":"verilator"}),
                actor: "test".into(),
            })
            .unwrap();
        assert_eq!(result["success"], true, "{result}");
        assert_eq!(service.state.lock().unwrap().revision, 0);
    }
    #[test]
    #[ignore = "Requires installed Yosys"]
    fn formal_alu_proves_and_returns_counterexample() {
        let root = Root::new("formal");
        let service = crate::Service::open(&root.0).unwrap();
        let request = |revision| crate::Request {
            method: "verify.formal".into(),
            args: json!({"expected_revision": revision}),
            actor: "test".into(),
        };
        assert!(service.execute(request(1)).is_err());
        let result = service.execute(request(0)).unwrap();
        assert_eq!(result["status"], "proved", "{result}");
        assert_eq!(service.state.lock().unwrap().revision, 0);

        let mut doc = Document::demo();
        for node in doc.nodes.iter_mut() {
            if node.id != "op" {
                node.width = 64;
            }
        }
        let result = prove_alu(&root.0, 0, &doc).unwrap();
        assert_eq!(result["status"], "proved", "{result}");
        doc.nodes
            .iter_mut()
            .find(|node| node.id == "add")
            .unwrap()
            .kind = Kind::Sub;
        let result = prove_alu(&root.0, 1, &doc).unwrap();
        assert_eq!(result["status"], "counterexample", "{result}");
        let witness = &result["counterexample"];
        let value = |name: &str| design_core::number(witness[name].as_str().unwrap()).unwrap();
        assert_eq!(value("op"), 0);
        assert_eq!(value("actual"), value("a").wrapping_sub(value("b")));
        assert_eq!(value("expected"), value("a").wrapping_add(value("b")));
    }

    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn bit_nodes_match_independent_expectations_in_both_simulators() {
        let root = Root::new("bit-nodes");
        for width in [2u8, 8, 32, 64] {
            let doc: Document = serde_json::from_value(json!({"name":"BitOps","nodes":[
                {"id":"data","name":"data","kind":"input","width":width,"x":0,"y":0},
                {"id":"one","name":"one","kind":"constant","width":1,"x":0,"y":0,"config":{"type":"constant","value":"1"}},
                {"id":"maxval","name":"maxval","kind":"constant","width":width,"x":0,"y":0,"config":{"type":"constant","value":design_core::mask(width).to_string()}},
                {"id":"cut","name":"cut","kind":"slice","width":width-1,"x":0,"y":0,"config":{"type":"slice","input_width":width,"lsb":1}},
                {"id":"cat","name":"cat","kind":"concat","width":width,"x":0,"y":0,"config":{"type":"concat","high_width":width-1,"low_width":1}},
                {"id":"full","name":"full","kind":"slice","width":width,"x":0,"y":0,"config":{"type":"slice","input_width":width,"lsb":0}},
                {"id":"result","name":"result","kind":"output","width":width,"x":0,"y":0},
                {"id":"maxout","name":"maxout","kind":"output","width":width,"x":0,"y":0},
                {"id":"copyout","name":"copyout","kind":"output","width":width,"x":0,"y":0}
            ],"edges":[
                {"id":"e0","from":"data","to":"cut","port":"a"},
                {"id":"e1","from":"cut","to":"cat","port":"hi"},
                {"id":"e2","from":"one","to":"cat","port":"lo"},
                {"id":"e3","from":"cat","to":"result","port":"a"},
                {"id":"e4","from":"maxval","to":"maxout","port":"a"},
                {"id":"e5","from":"data","to":"full","port":"a"},
                {"id":"e6","from":"full","to":"copyout","port":"a"}
            ]})).unwrap();
            let vectors: Vec<TestVector> = [
                0,
                1,
                design_core::mask(width),
                1u64 << (width - 1),
                0x123456789ABCDEF0 & design_core::mask(width),
            ]
            .into_iter()
            .map(|value| TestVector {
                inputs: BTreeMap::from([("data".into(), value.to_string())]),
                expected: BTreeMap::from([
                    ("result".into(), (value | 1).to_string()),
                    ("maxout".into(), design_core::mask(width).to_string()),
                    ("copyout".into(), value.to_string()),
                ]),
            })
            .collect();
            for engine in [Engine::Icarus, Engine::Verilator] {
                let result =
                    run_engine_source(&root.0, 0, &doc, &vectors, &doc.rtl().unwrap(), engine)
                        .unwrap();
                assert_eq!(result["success"], true, "width {width}: {result}");
                assert_eq!(result["rtl_passed"], 5);
                assert_eq!(result["contract_passed"], 5);
            }
        }
    }

    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn extensions_match_signed_math_in_both_simulators() {
        let root = Root::new("extensions");
        let project: Value =
            serde_json::from_str(include_str!("../../../examples/extension-nodes.json")).unwrap();
        for (input, output) in [
            (1u8, 1u8),
            (1, 64),
            (4, 8),
            (8, 16),
            (31, 32),
            (32, 64),
            (63, 64),
            (64, 64),
        ] {
            let mut doc: Document = serde_json::from_value(project["document"].clone()).unwrap();
            for n in doc.nodes.iter_mut() {
                n.width = if n.kind == Kind::Input { input } else { output };
                match &mut n.config {
                    design_core::NodeConfig::ZeroExtend { input_width }
                    | design_core::NodeConfig::SignExtend { input_width } => *input_width = input,
                    _ => {}
                }
            }
            let sign = 1u64 << (input - 1);
            let vectors: Vec<TestVector> = [
                0,
                sign - 1,
                sign,
                design_core::mask(input),
                0xA55A123456789ABC & design_core::mask(input),
            ]
            .into_iter()
            .map(|bits| {
                let signed = i128::from(bits) - if bits >= sign { 1i128 << input } else { 0 };
                let extended = (signed & i128::from(design_core::mask(output))) as u64;
                TestVector {
                    inputs: BTreeMap::from([("data".into(), bits.to_string())]),
                    expected: BTreeMap::from([
                        ("zero_out".into(), bits.to_string()),
                        ("sign_out".into(), extended.to_string()),
                    ]),
                }
            })
            .collect();
            for engine in [Engine::Icarus, Engine::Verilator] {
                let result =
                    run_engine_source(&root.0, 0, &doc, &vectors, &doc.rtl().unwrap(), engine)
                        .unwrap();
                assert_eq!(result["success"], true, "{input} → {output}: {result}");
                assert_eq!(result["rtl_passed"], 5);
                assert_eq!(result["contract_passed"], 5);
            }
        }
    }

    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn signed_operators_match_independent_math_in_both_simulators() {
        let root = Root::new("signed");
        for width in [1u8, 4, 8, 32, 64] {
            for kind in [
                Kind::Add,
                Kind::Sub,
                Kind::And,
                Kind::Or,
                Kind::Xor,
                Kind::Not,
                Kind::Mux,
            ] {
                let mut doc = Document::demo().set_signed("a", true).unwrap();
                for n in doc.nodes.iter_mut() {
                    if n.id != "op" {
                        n.width = width;
                    }
                }
                if kind != Kind::Mux {
                    doc.nodes.update("add", |n| n.kind = kind.clone()).unwrap();
                    if kind == Kind::Not {
                        doc.edges.retain(|e| e.id != "b_add");
                    }
                }
                let min = -(1i128 << (width - 1));
                let max = -min - 1;
                let mut vectors = vec![];
                for (a, b) in [(min, -1), (max, 1.min(max)), (-1, 0), (min, max), (0, -1)] {
                    for sel in 0..3 {
                        let op = if kind == Kind::Mux {
                            match sel {
                                0 => Kind::Add,
                                1 => Kind::And,
                                _ => Kind::Xor,
                            }
                        } else {
                            kind.clone()
                        };
                        let math = match op {
                            Kind::Add => a + b,
                            Kind::Sub => a - b,
                            Kind::And => a & b,
                            Kind::Or => a | b,
                            Kind::Xor => a ^ b,
                            Kind::Not => !a,
                            _ => unreachable!(),
                        };
                        let modulus = 1i128 << width;
                        let bits = math.rem_euclid(modulus);
                        let expected = if bits > max { bits - modulus } else { bits };
                        vectors.push(TestVector {
                            inputs: BTreeMap::from([
                                ("a".into(), a.to_string()),
                                ("b".into(), b.to_string()),
                                (
                                    "op".into(),
                                    if kind == Kind::Mux {
                                        sel.to_string()
                                    } else {
                                        "0".into()
                                    },
                                ),
                            ]),
                            expected: BTreeMap::from([("result".into(), expected.to_string())]),
                        });
                    }
                }
                for engine in [Engine::Icarus, Engine::Verilator] {
                    let result =
                        run_engine_source(&root.0, 0, &doc, &vectors, &doc.rtl().unwrap(), engine)
                            .unwrap();
                    assert_eq!(result["success"], true, "{kind:?}/{width}: {result}");
                    assert_eq!(result["rtl_passed"], vectors.len());
                    assert_eq!(result["contract_passed"], vectors.len());
                }
            }
        }
    }

    fn next_sample(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn generated_circuit(seed: u64, widths: [u8; 2]) -> (Document, Vec<TestVector>) {
        let mut state = seed;
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        for (lane, width) in widths.into_iter().enumerate() {
            let mut available = Vec::new();
            let selector = format!("sel_{lane}");
            for index in 0..3 {
                let name = format!("input_{lane}_{index}");
                available.push(name.clone());
                nodes.push(design_core::Node {
                    signed: false,
                    config: Default::default(),
                    id: name.clone(),
                    name,
                    kind: Kind::Input,
                    width,
                    x: 0.,
                    y: 0.,
                });
            }
            nodes.push(design_core::Node {
                signed: false,
                config: Default::default(),
                id: selector.clone(),
                name: selector.clone(),
                kind: Kind::Input,
                width: 2,
                x: 0.,
                y: 0.,
            });
            for (index, kind) in [
                Kind::Add,
                Kind::Sub,
                Kind::And,
                Kind::Or,
                Kind::Xor,
                Kind::Not,
                Kind::Mux,
                Kind::Output,
                Kind::Output,
            ]
            .into_iter()
            .enumerate()
            {
                let name = format!("gate_{lane}_{index}");
                let node = design_core::Node {
                    signed: false,
                    config: Default::default(),
                    id: name.clone(),
                    name,
                    kind,
                    width,
                    x: 0.,
                    y: 0.,
                };
                for (port_index, (port, _)) in node.inputs().into_iter().enumerate() {
                    let source = if port == "sel" {
                        &selector
                    } else if port_index == 0 && index != 8 {
                        available.last().unwrap()
                    } else {
                        &available[(next_sample(&mut state) as usize) % available.len()]
                    };
                    edges.push(design_core::Edge {
                        source_port: "y".into(),
                        id: format!("edge_{}", edges.len()),
                        from: source.clone(),
                        to: node.id.clone(),
                        port: port.into(),
                    });
                }
                if node.kind != Kind::Output {
                    available.push(node.id.clone());
                }
                nodes.push(node);
            }
        }
        // Reverse document order to exercise forward references and output ordering.
        nodes.reverse();
        let doc = Document {
            modules: Default::default(),
            name: format!("seed_{seed:x}"),
            nodes: nodes.into(),
            edges: edges.into(),
        };
        let vectors = (0..64)
            .map(|index| {
                let inputs: BTreeMap<_, _> = doc
                    .nodes
                    .iter()
                    .filter(|node| node.kind == Kind::Input)
                    .map(|node| {
                        let value = if node.name.starts_with("sel_") {
                            index % 4
                        } else {
                            match index {
                                0..=3 => 0,
                                4..=7 => u64::MAX,
                                _ => next_sample(&mut state),
                            }
                        };
                        (node.name.clone(), value & design_core::mask(node.width))
                    })
                    .collect();
                let expected = doc.evaluate(&inputs).unwrap();
                TestVector {
                    inputs: inputs
                        .into_iter()
                        .map(|(name, value)| (name, format!("0x{value:x}")))
                        .collect(),
                    expected: expected
                        .into_iter()
                        .map(|(name, value)| (name, value.to_string()))
                        .collect(),
                }
            })
            .collect();
        (doc, vectors)
    }

    #[test]
    fn partial_batch_keeps_actual_rtl_reference_when_an_expectation_is_wrong() {
        let (doc, mut vectors) = generated_circuit(0xb729, [7, 63]);
        let mut last = vectors[13].clone();
        let inputs = doc.parse_signals(&last.inputs, Kind::Input).unwrap();
        let actual = doc.evaluate(&inputs).unwrap();
        let signal = actual.keys().next().unwrap();
        last.expected
            .insert(signal.clone(), (actual[signal] ^ 1).to_string());
        vectors.push(last);
        for count in [1, 63, 64, 65] {
            let bench = testbench(&doc, 12, &vectors[..count]).unwrap();
            assert_eq!(bench.reference.len(), count);
            assert_eq!(bench.contract.total, count);
            assert_eq!(bench.contract.passed, count.min(64));
            assert_eq!(bench.source.matches("$display(\"LAS_RESULT").count(), 1);
            let mut stimulus = bench.stimulus.lines();
            for (sample, vector) in bench.reference.iter().zip(&vectors) {
                let inputs = doc.parse_signals(&vector.inputs, Kind::Input).unwrap();
                assert_eq!(sample, &doc.evaluate(&inputs).unwrap());
                for port in doc.nodes.iter().filter(|node| node.kind == Kind::Input) {
                    assert_eq!(
                        u64::from_str_radix(stimulus.next().unwrap(), 16).unwrap(),
                        inputs[&port.name]
                    );
                }
            }
            assert_eq!(stimulus.next(), None);
        }
    }

    #[test]
    fn constant_only_rtl_testbench_does_not_open_a_stimulus_file() {
        let file: Value =
            serde_json::from_str(include_str!("../../../examples/signed-add.json")).unwrap();
        let mut doc: Document = serde_json::from_value(file["document"].clone()).unwrap();
        for node in doc.nodes.iter_mut().filter(|node| node.kind == Kind::Input) {
            node.kind = Kind::Constant;
            node.config = design_core::NodeConfig::Constant { value: "-1".into() };
        }
        let vector = TestVector {
            inputs: BTreeMap::new(),
            expected: BTreeMap::from([("result".into(), "-2".into())]),
        };
        let bench = testbench(&doc, 0, &[vector]).unwrap();
        assert_eq!(bench.contract.passed, 1);
        assert!(bench.stimulus.is_empty());
        assert!(!bench.source.contains("$fopen"));
    }

    #[test]
    #[ignore = "Requires Icarus, Verilator and C++ compiler"]
    fn rtl_input_file_preserves_signed_bits_and_checks_missing_or_short_input() {
        let root = Root::new("rtl-input-file");
        let file: Value =
            serde_json::from_str(include_str!("../../../examples/signed-add.json")).unwrap();
        let mut doc: Document = serde_json::from_value(file["document"].clone()).unwrap();
        for node in doc.nodes.iter_mut() {
            node.width = 64;
        }
        let cases = [(0, 0), (i64::MIN, -1), (i64::MAX, 1), (-1, -1)];
        let vectors: Vec<_> = cases
            .into_iter()
            .cycle()
            .take(4096)
            .map(|(a, b)| TestVector {
                inputs: BTreeMap::from([("a".into(), a.to_string()), ("b".into(), b.to_string())]),
                expected: BTreeMap::from([("result".into(), a.wrapping_add(b).to_string())]),
            })
            .collect();

        for engine in [Engine::Icarus, Engine::Verilator] {
            let result =
                run_engine_source(&root.0, 0, &doc, &vectors, &doc.rtl().unwrap(), engine).unwrap();
            assert_eq!(result["success"], true, "{result}");
            assert_eq!(result["rtl_passed"], 4096);
            assert_eq!(result["contract_passed"], 4096);
            let dir = Path::new(result["artifact_directory"].as_str().unwrap());
            let stimulus = dir.join(RTL_INPUT_FILE);
            let (runtime, args): (_, &[&str]) = match engine {
                Engine::Icarus => (
                    super::super::executable("vvp").unwrap(),
                    &["-n", "simulation.vvp"],
                ),
                Engine::Verilator => (dir.join("obj_dir/las_sim"), &[]),
            };
            fs::remove_file(&stimulus).unwrap();
            for (index, message) in ["Could not open RTL inputs", "Invalid RTL input at vector 0"]
                .into_iter()
                .enumerate()
            {
                let log_name = if index == 0 {
                    "missing.log"
                } else {
                    "short.log"
                };
                assert!(!execute(
                    &runtime,
                    args,
                    dir,
                    log_name,
                    Instant::now() + Duration::from_secs(20)
                )
                .unwrap());
                assert!(log(dir, log_name).contains(message));
                if index == 0 {
                    fs::write(&stimulus, "0\n").unwrap();
                }
            }
        }
    }

    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn seeded_multi_output_circuits_match_both_simulators() {
        let root = Root::new("seeded");
        for (seed, widths) in [(0xa103, [3, 17]), (0xb729, [7, 33]), (0xc451, [31, 63])] {
            let (doc, vectors) = generated_circuit(seed, widths);
            for result in [
                run(&root.0, 0, &doc, &vectors),
                run_verilator(&root.0, 0, &doc, &vectors),
            ] {
                let result = result.unwrap();
                assert_eq!(
                    result["success"], true,
                    "seed {seed:x}, widths {widths:?}: {result}"
                );
                assert_eq!(result["rtl_passed"], 64);
            }
        }
    }
    #[test]
    #[ignore = "Requires installed Icarus"]
    fn sequential_feedback_reset_and_pipeline_match_generated_rtl() {
        let root = Root::new("sequential");
        let nodes = [
            ("inc", Kind::Input),
            ("sum", Kind::Add),
            ("acc", Kind::Register),
            ("delay", Kind::Register),
            ("result", Kind::Output),
        ]
        .into_iter()
        .map(|(name, kind)| design_core::Node {
            signed: false,
            config: Default::default(),
            id: name.into(),
            name: name.into(),
            kind,
            width: 3,
            x: 0.,
            y: 0.,
        })
        .collect::<Vec<_>>();
        let edges = [
            ("inc", "sum", "a"),
            ("acc", "sum", "b"),
            ("sum", "acc", "d"),
            ("acc", "delay", "d"),
            ("delay", "result", "a"),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (from, to, port))| design_core::Edge {
            source_port: "y".into(),
            id: format!("edge_{index}"),
            from: from.into(),
            to: to.into(),
            port: port.into(),
        })
        .collect::<Vec<_>>();
        let doc = Document {
            modules: Default::default(),
            name: "accumulator".into(),
            nodes: nodes.into(),
            edges: edges.into(),
        };
        let mut workspace = design_core::Workspace::default();
        workspace.document = std::sync::Arc::new(doc.clone());
        workspace
            .dispatch(
                "layout.auto_arrange",
                json!({"expected_revision":0}),
                "test",
            )
            .unwrap();
        assert!(doc.evaluate(&BTreeMap::new()).is_err());
        assert!(doc.simulate_cycles(&[]).is_err());
        let cycles = [
            (true, 3),
            (false, 3),
            (false, 3),
            (false, 3),
            (true, 7),
            (false, 7),
        ];
        let payload =
            cycles.map(|(reset, inc)| json!({"reset":reset,"inputs":{"inc":inc.to_string()}}));
        let response = workspace
            .dispatch(
                "simulation.cycles",
                json!({"expected_revision":1,"cycles":payload}),
                "test",
            )
            .unwrap();
        let samples = response["samples"].as_array().unwrap();
        let expected = ["0 0", "3 0", "6 3", "1 6", "0 0", "7 0"];
        for (sample, expected) in samples.iter().zip(expected) {
            assert_eq!(
                format!(
                    "{} {}",
                    sample["registers"]["acc"].as_str().unwrap(),
                    sample["outputs"]["result"].as_str().unwrap()
                ),
                expected
            );
        }
        fs::write(root.0.join("design.v"), doc.rtl().unwrap()).unwrap();
        let mut bench = String::from("module tb; reg clk=0, rst; reg [2:0] inc; wire [2:0] result; las_accumulator dut(.las_clk(clk), .las_reset(rst), .n_inc(inc), .n_result(result)); initial begin\n");
        for (reset, inc) in cycles {
            bench += &format!("rst={}; inc={inc}; #1; clk=1; #1; $display(\"%0d %0d\", dut.n_acc, result); clk=0; #1;\n", u8::from(reset));
        }
        bench += "end endmodule";
        fs::write(root.0.join("tb.v"), bench).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        assert!(
            execute(
                &super::super::executable("iverilog").unwrap(),
                &["-s", "tb", "-o", "sim.vvp", "design.v", "tb.v"],
                &root.0,
                "compile.log",
                deadline
            )
            .unwrap(),
            "{}",
            log(&root.0, "compile.log")
        );
        assert!(execute(
            &super::super::executable("vvp").unwrap(),
            &["sim.vvp"],
            &root.0,
            "sim.log",
            deadline
        )
        .unwrap());
        assert_eq!(
            log(&root.0, "sim.log").lines().collect::<Vec<_>>(),
            expected
        );
        // The same feedback/pipeline, now using signed decimal stimulus and results.
        let signed = doc.set_signed("inc", true).unwrap();
        let payload = cycles.map(|(reset, inc)| design_core::CycleInput {
            reset,
            inputs: BTreeMap::from([("inc".into(), design_core::signed_value(inc, 3).to_string())]),
        });
        let samples = signed.simulate_cycles(&payload).unwrap();
        let expected_signed = ["0 0", "3 0", "-2 3", "1 -2", "0 0", "-1 0"];
        for (sample, expected) in samples.iter().zip(expected_signed) {
            assert_eq!(
                format!("{} {}", sample.registers["acc"], sample.outputs["result"]),
                expected
            );
        }
        fs::write(root.0.join("design.v"), signed.rtl().unwrap()).unwrap();
        let mut bench=String::from("module tb; reg clk=0,rst; reg signed [2:0] inc; wire signed [2:0] result; las_accumulator dut(.las_clk(clk),.las_reset(rst),.n_inc(inc),.n_result(result)); initial begin\n");
        for cycle in payload {
            bench+=&format!("rst={}; inc={}; #1; clk=1; #1; $display(\"%0d %0d\",dut.n_acc,result); clk=0; #1;\n",u8::from(cycle.reset),cycle.inputs["inc"]);
        }
        bench += "end endmodule";
        fs::write(root.0.join("tb.v"), bench).unwrap();
        assert!(execute(
            &super::super::executable("iverilog").unwrap(),
            &["-s", "tb", "-o", "sim.vvp", "design.v", "tb.v"],
            &root.0,
            "compile.log",
            deadline
        )
        .unwrap());
        assert!(execute(
            &super::super::executable("vvp").unwrap(),
            &["sim.vvp"],
            &root.0,
            "sim.log",
            deadline
        )
        .unwrap());
        assert_eq!(
            log(&root.0, "sim.log").lines().collect::<Vec<_>>(),
            expected_signed
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "Requires child processes"]
    fn tool_deadline_and_output_limit_fail_closed() {
        let root = Root::new("limits");
        let expired = execute(
            Path::new("/bin/sh"),
            &["-c", "touch launched"],
            &root.0,
            "expired.log",
            Instant::now(),
        );
        assert_eq!(
            expired.unwrap_err(),
            "Tool timed out before starting expired.log"
        );
        assert!(!root.0.join("launched").exists());
        assert!(execute(
            Path::new("/bin/sh"),
            &["-c", "sleep 60"],
            &root.0,
            "timeout.log",
            Instant::now() + Duration::from_millis(50)
        )
        .unwrap_err()
        .contains("timed out"));
        assert!(execute(
            Path::new("/bin/sh"),
            &["-c", "yes output"],
            &root.0,
            "output.log",
            Instant::now() + Duration::from_secs(5)
        )
        .unwrap_err()
        .contains("output exceeded"));
    }
    #[cfg(unix)]
    #[test]
    #[ignore = "Requires child processes"]
    fn tool_file_size_limit_applies_to_unmonitored_artifacts() {
        let root = Root::new("artifact-limit");
        #[cfg(target_os = "macos")]
        let volume = crate::tool_volume::ToolVolume::open(&root.0).unwrap();
        #[cfg(target_os = "macos")]
        let dir = &volume.work;
        #[cfg(not(target_os = "macos"))]
        let dir = &root.0;
        let result = execute_stage(
            Path::new("/bin/sh"),
            &[
                "-c",
                "exec /bin/dd if=/dev/zero of=artifact.bin bs=1048576 seek=63 count=2",
            ],
            dir,
            "artifact.log",
            Instant::now() + Duration::from_secs(5),
            #[cfg(target_os = "macos")]
            MACOS_GROUP_LIMITS,
        );
        assert_ne!(result, Ok(true));
        let size = fs::metadata(dir.join("artifact.bin")).unwrap().len();
        assert!(size > 0 && size <= TOOL_FILE_LIMIT);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    #[ignore = "Requires child processes"]
    fn successful_tool_exit_still_checks_total_artifact_size() {
        let root = Root::new("aggregate-limit");
        let result = execute(
            Path::new("/bin/sh"),
            &["-c", "mkdir nested && for i in 1 2 3 4 5; do /bin/dd if=/dev/zero of=nested/$i bs=1048576 seek=55 count=1 || exit; done"],
            &root.0,
            "artifact.log",
            Instant::now() + Duration::from_secs(5),
            #[cfg(target_os = "macos")]
            MACOS_GROUP_LIMITS,
        );
        assert_eq!(result.unwrap_err(), "Tool artifacts exceeded 256 MiB");
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires macOS Seatbelt and child processes"]
    fn tool_sandbox_limits_child_writes_and_network() {
        let root = Root::new("sandbox");
        let run = root.0.join("run");
        fs::create_dir(&run).unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        assert!(execute(
            Path::new("/bin/sh"),
            &[
                "-c",
                r#"
                /bin/sh -c 'echo allowed > "$TMPDIR/allowed"' || exit 1
                /bin/sh -c 'echo denied > ../outside' && exit 2
                /usr/bin/nc -n -v -z -w 1 127.0.0.1 "$1" 2>network.log && exit 3
                exit 0
            "#,
                "sandbox-probe",
                &port,
            ],
            &run,
            "sandbox.log",
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap());
        assert!(run.join("allowed").is_file());
        assert!(!root.0.join("outside").exists());
        assert!(log(&run, "sandbox.log").contains("Operation not permitted"));
        let network_log = log(&run, "network.log");
        assert!(
            network_log.contains("Operation not permitted"),
            "{network_log:?}"
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires macOS disk images, Icarus Verilog and Yosys"]
    fn os_quota_stops_children_and_verification_and_synthesis_can_rerun() {
        let root = Root::new("quota-rerun");
        let run = root.0.join("run");
        fs::create_dir(&run).unwrap();
        let script = r#"
            /bin/sleep 60 &
            echo "$!"
            for i in 1 2 3 4 5; do
                /bin/dd if=/dev/zero of="part-$i" bs=1048576 count=60 || break
            done
            wait
        "#;
        let error = execute(
            Path::new("/bin/sh"),
            &["-c", script],
            &run,
            "quota.log",
            Instant::now() + Duration::from_secs(30),
        )
        .unwrap_err();
        assert_eq!(error, "Tool exhausted the macOS disk quota");
        let pid = log(&run, "quota.log")
            .lines()
            .next()
            .unwrap()
            .parse::<u32>()
            .unwrap();
        assert_tool_child_stopped(pid);
        assert_eda_tools_can_rerun(&root.0);
    }

    #[cfg(target_os = "macos")]
    fn assert_tool_child_stopped(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let output = Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            let status = String::from_utf8_lossy(&output.stdout);
            if status.trim().is_empty() || status.trim_start().starts_with('Z') {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Child {pid} still active: {status}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(target_os = "macos")]
    fn assert_eda_tools_can_rerun(root: &Path) {
        let service = crate::Service::open(root).unwrap();
        for (method, args) in [
            (
                "verify.rtl",
                json!({"expected_revision":0,"engine":"icarus"}),
            ),
            ("synthesis.run", json!({"expected_revision":0})),
        ] {
            let result = service
                .execute(crate::Request {
                    method: method.into(),
                    args,
                    actor: "test".into(),
                })
                .unwrap();
            assert_eq!(result["success"], true, "{result}");
        }
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires macOS child processes, Icarus Verilog and Yosys"]
    fn sampled_cpu_and_memory_limits_stop_children_and_allow_eda_reruns() {
        let root = Root::new("group-rerun");
        for (name, limits, script, reason) in [
            (
                "cpu",
                (u64::MAX, Duration::from_millis(200)),
                "(while :; do :; done) & echo $!; wait",
                "CPU time",
            ),
            (
                "memory",
                (24 * 1024 * 1024, Duration::MAX),
                "/usr/bin/awk 'BEGIN { for (i=0; i<1000000; i++) a[i]=i; while (1) {} }' & echo $!; wait",
                "resident memory",
            ),
        ] {
            let dir = root.0.join(name);
            fs::create_dir(&dir).unwrap();
            let volume = crate::tool_volume::ToolVolume::open(&dir).unwrap();
            let log_name = "group.log";
            let error = execute_stage(
                Path::new("/bin/sh"),
                &["-c", script],
                &volume.work,
                log_name,
                Instant::now() + Duration::from_secs(20),
                limits,
            )
            .unwrap_err();
            assert!(error.contains(reason), "{error}");
            let pid = log(&volume.work, log_name).trim().parse().unwrap();
            assert_tool_child_stopped(pid);
        }
        assert_eda_tools_can_rerun(&root.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires macOS child processes and disk images"]
    fn process_group_limit_stops_many_children() {
        let root = Root::new("process-limit");
        let error = execute(
            Path::new("/bin/sh"),
            &[
                "-c",
                "i=0; while [ $i -lt 65 ]; do /bin/sleep 60 & i=$((i+1)); done; wait",
            ],
            &root.0,
            "process.log",
            Instant::now() + Duration::from_secs(15),
        )
        .unwrap_err();
        assert_eq!(error, "Tool process group exceeded 64 processes");
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires macOS child processes"]
    fn process_group_monitor_counts_actual_resident_memory() {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("/bin/sleep")
            .arg("10")
            .process_group(0)
            .spawn()
            .unwrap();
        let result = check_process_group(child.id(), 1, Duration::MAX);
        let _ = child.kill();
        child.wait().unwrap();
        assert!(result.unwrap_err().contains("resident memory"));
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires macOS child processes"]
    fn process_group_monitor_counts_cpu_from_reaped_children() {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                r#"
                /bin/sh -c 'i=0; while [ "$i" -lt 500000 ]; do i=$((i+1)); done'
                echo ready
                /bin/sleep 10
                :
            "#,
            ])
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        use std::io::BufRead;
        let mut marker = String::new();
        let read = std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut marker);
        let result = check_process_group(child.id(), u64::MAX, Duration::from_millis(5));
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        child.wait().unwrap();
        assert!(read.is_ok());
        assert_eq!(marker.trim(), "ready");
        assert!(result.unwrap_err().contains("CPU time"));
    }
}
