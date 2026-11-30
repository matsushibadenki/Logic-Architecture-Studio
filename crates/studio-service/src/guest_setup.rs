//! Workspace-local progress for explicit Docker Desktop setup operations.
use crate::tool_guest;
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Idle,
    Starting,
    Building,
    Ready,
    Failed,
}

#[derive(Clone, Serialize)]
pub(crate) struct Setup {
    phase: Phase,
    image: Option<String>,
    log: String,
    error: Option<String>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            image: None,
            log: String::new(),
            error: None,
        }
    }
}

pub(crate) fn start(work: &Arc<Mutex<Setup>>, root: &Path, action: &str) -> Result<Setup, String> {
    let phase = match action {
        "docker" => Phase::Starting,
        "image" => Phase::Building,
        _ => return Err("Unsupported EDA setup action".into()),
    };
    let mut state = work.lock().map_err(|error| error.to_string())?;
    if matches!(state.phase, Phase::Starting | Phase::Building) {
        return Ok(state.clone());
    }
    let image = if matches!(phase, Phase::Building) {
        Some(tool_guest::scoped(root, || Ok(tool_guest::setup_image()))?)
    } else {
        None
    };
    let next = Setup {
        phase,
        image,
        ..Setup::default()
    };
    let worker = work.clone();
    let root = root.to_owned();
    let target = next.image.clone();
    std::thread::Builder::new()
        .name("eda-guest-setup".into())
        .spawn(move || {
            let outcome = match target {
                Some(image) => build(&root, &image, &worker),
                None => start_docker(),
            };
            let mut state = worker.lock().unwrap();
            state.phase = if outcome.is_ok() {
                Phase::Ready
            } else {
                Phase::Failed
            };
            state.error = outcome.err();
        })
        .map_err(|error| error.to_string())?;
    *state = next.clone();
    Ok(next)
}

fn start_docker() -> Result<(), String> {
    if tool_guest::docker_status() == "ready" {
        return Ok(());
    }
    let result = Command::new("/usr/bin/open")
        .args(["-g", "-b", "com.electron.dockerdesktop"])
        .output()
        .map_err(|error| error.to_string())?;
    if !result.status.success() {
        return Err(format!(
            "Docker Desktop could not be started: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match tool_guest::docker_status() {
            "ready" => return Ok(()),
            "incompatible" => return Err("Docker Desktop must use Linux cgroup v2".into()),
            _ if Instant::now() >= deadline => {
                return Err("Docker Desktop did not become ready in 120 seconds".into())
            }
            _ => std::thread::sleep(Duration::from_secs(1)),
        }
    }
}

struct BuildLog(PathBuf);

impl Drop for BuildLog {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn build(root: &Path, image: &str, setup: &Mutex<Setup>) -> Result<(), String> {
    if tool_guest::docker_status() != "ready" {
        return Err("Docker Desktop must be connected with Linux cgroup v2".into());
    }
    if image.is_empty()
        || image.starts_with('-')
        || !image
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._:-".contains(&c))
    {
        return Err("The EDA image must have a buildable Docker tag".into());
    }
    if tool_guest::image_installed(image) {
        return Ok(());
    }
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|error| error.to_string())?;
    let path = root
        .join(".logic")
        .join(format!("eda-build-{:032x}.log", u128::from_ne_bytes(nonce)));
    let log = File::create_new(&path).map_err(|error| error.to_string())?;
    let log_path = BuildLog(path);
    let mut child = tool_guest::docker()?
        .env("BUILDKIT_PROGRESS", "plain")
        .env_remove("BUILDX_BUILDER")
        .args(["build", "--tag", image, "-"])
        .stdin(Stdio::piped())
        .stdout(log.try_clone().map_err(|error| error.to_string())?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .map_err(|error| error.to_string())?;
    let outcome = (|| {
        child
            .stdin
            .take()
            .ok_or("Missing Docker build input")?
            .write_all(include_bytes!("../../../scripts/eda-guest/Dockerfile"))
            .map_err(|error| error.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(600);
        let mut size = 0;
        loop {
            let status = child.try_wait().map_err(|error| error.to_string())?;
            let mut output = File::open(&log_path.0).map_err(|error| error.to_string())?;
            let length = output.metadata().map_err(|error| error.to_string())?.len();
            if length > 4 * 1024 * 1024 {
                return Err("Docker build log exceeded 4 MiB".into());
            }
            if length != size {
                output
                    .seek(SeekFrom::Start(length.saturating_sub(4096)))
                    .map_err(|error| error.to_string())?;
                let mut tail = Vec::new();
                output
                    .take(4096)
                    .read_to_end(&mut tail)
                    .map_err(|error| error.to_string())?;
                setup.lock().unwrap().log = String::from_utf8_lossy(&tail).into_owned();
                size = length;
            }
            if let Some(status) = status {
                if !status.success() {
                    return Err(format!("Docker image build failed ({status})"));
                }
                return tool_guest::image_installed(image)
                    .then_some(())
                    .ok_or_else(|| "Docker build completed without the local EDA image".into());
            }
            if Instant::now() >= deadline {
                return Err("Docker image build timed out after 10 minutes".into());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    })();
    if outcome.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    outcome
}
