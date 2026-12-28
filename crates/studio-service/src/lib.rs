mod delta;
#[cfg(target_os = "macos")]
mod guest_setup;
mod jobs;
pub mod mcp;
pub mod native_sync;
pub mod netlist;
mod netlist_cone;
mod persistence;
mod proposal_checks;
pub mod recovery;
mod routes;
mod rtl_stimuli;
mod rtl_verification;
mod simulation;
#[cfg(target_os = "linux")]
mod tool_cgroup;
#[cfg(target_os = "macos")]
mod tool_guest;
mod tool_process;
#[cfg(target_os = "macos")]
mod tool_volume;
mod verification_evidence;
use design_core::Workspace;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::{
    fs::PermissionsExt,
    net::{UnixListener, UnixStream},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub method: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default = "default_actor")]
    pub actor: String,
}
fn default_actor() -> String {
    "local".into()
}
pub fn workspace_root() -> PathBuf {
    std::env::var_os("LAS_WORKSPACE")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap())
}
pub fn socket_path(root: &Path) -> PathBuf {
    let direct = root.join(".logic/studio.sock");
    if direct.as_os_str().len() <= 100 {
        return direct;
    }
    // macOS sockaddr_un paths are limited to 104 bytes. Application Support
    // paths routinely exceed this; keep long-workspace sockets in user temp.
    use sha2::{Digest, Sha256};
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let digest = format!(
        "{:x}",
        Sha256::digest(canonical.to_string_lossy().as_bytes())
    );
    std::env::temp_dir()
        .join(format!("las-{}", &digest[..16]))
        .join("core.sock")
}
#[derive(Clone)]
pub struct Service {
    pub state: Arc<Mutex<Workspace>>,
    sync: Arc<Mutex<delta::Journal>>,
    persistence: Arc<Mutex<persistence::Persistence>>,
    root: PathBuf,
    _lock: Arc<File>,
    rtl_job: Arc<Mutex<()>>,
    jobs: Arc<jobs::Jobs>,
    simulation: Arc<Mutex<simulation::Session>>,
    #[cfg(target_os = "macos")]
    guest_setup: Arc<Mutex<guest_setup::Setup>>,
}
impl Service {
    pub fn open(root: &Path) -> Result<Self, String> {
        let dir = root.join(".logic");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("owner.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|_| "A Design Core already owns this workspace".to_string())?;
        let (persistence, state) = persistence::Persistence::open(root)?;
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
            persistence: Arc::new(Mutex::new(persistence)),
            sync: Arc::new(Mutex::new(delta::Journal::new(format!(
                "{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_nanos()
            )))),
            rtl_job: Arc::new(Mutex::new(())),
            jobs: Arc::new(jobs::Jobs::default()),
            simulation: Arc::new(Mutex::new(simulation::Session::default())),
            #[cfg(target_os = "macos")]
            guest_setup: Default::default(),
            root: root.into(),
            _lock: Arc::new(lock),
        })
    }
    pub fn execute(&self, req: Request) -> Result<Value, String> {
        if req.method == "eda.settings.get" {
            #[cfg(target_os = "macos")]
            return tool_guest::scoped(&self.root, || Ok(tool_guest::status()));
            #[cfg(not(target_os = "macos"))]
            return Ok(json!({"supported":false}));
        }
        #[cfg(not(target_os = "macos"))]
        if req.method == "eda.setup.status" {
            return Ok(json!({"phase":"idle","image":null,"log":"","error":null}));
        }
        #[cfg(target_os = "macos")]
        {
            if matches!(req.method.as_str(), "eda.setup.start" | "eda.setup.status") {
                if req.actor != "gui" {
                    return Err("EDA setup requires the desktop app".into());
                }
                if req.method == "eda.setup.start" {
                    let action = req.args["action"]
                        .as_str()
                        .ok_or("Missing EDA setup action")?;
                    return Ok(json!(guest_setup::start(
                        &self.guest_setup,
                        &self.root,
                        action
                    )?));
                }
                return Ok(json!(*self
                    .guest_setup
                    .lock()
                    .map_err(|error| error.to_string())?));
            }
            if req.method == "eda.settings.set" {
                if req.actor != "gui" {
                    return Err("EDA settings require the desktop app".into());
                }
                let enabled = req.args["enabled"]
                    .as_bool()
                    .ok_or("Missing EDA backend selection")?;
                let _guard = self.state.lock().map_err(|error| error.to_string())?;
                tool_guest::save(&self.root, enabled)?;
                return Ok(json!({"enabled":enabled}));
            }
            if matches!(
                req.method.as_str(),
                "tools.status"
                    | "verify.rtl"
                    | "verify.formal"
                    | "synthesis.run"
                    | "simulation.rtl_testbench"
            ) {
                return tool_guest::scoped(&self.root, || self.execute_inner(req));
            }
        }
        self.execute_inner(req)
    }

    fn execute_inner(&self, mut req: Request) -> Result<Value, String> {
        if req.method == "design.check_proposal" {
            return proposal_checks::compare(self, req.args);
        }
        if req.method == "view.routes" {
            return routes::execute(self, req.args);
        }
        let compact = req.method == "view.command";
        let native_base = (compact && req.actor == "native")
            .then(|| req.args["native_cursor"].as_str().map(str::to_owned))
            .flatten();
        let expected_testbench_version = req
            .args
            .get("expected_testbench_version")
            .filter(|_| compact && req.args["method"] == "design.apply_patch")
            .map(|value| value.as_u64().ok_or("Invalid stimulus table version"))
            .transpose()?;
        if compact {
            let method = req.args["method"]
                .as_str()
                .ok_or("Missing view command")?
                .to_string();
            if ![
                "module.import_snippet",
                "module.group",
                "rtl.apply_import",
                "module.edit",
                "module.set_width_parameter",
                "module.instantiate",
                "module.explode",
                "design.apply_patch",
                "design.set_signed",
                "design.undo",
                "design.redo",
                "project.import",
                "layout.auto_arrange",
                "view.focus_module",
                "view.select_nodes",
                "view.preferences",
            ]
            .contains(&method.as_str())
            {
                return Err("Unsupported view command".into());
            }
            req = Request {
                method,
                args: req.args["args"].clone(),
                actor: req.actor,
            };
        }
        validate_request(&req.method, &req.args)?;
        match req.method.as_str() {
            "job.start" => return self.jobs.start(self, req),
            "synthesis.netlist" if req.actor == "gui" => return netlist::read(self, &req.args),
            "job.status" | "job.cancel" => {
                return self.jobs.inspect(&req.args, req.method == "job.cancel")
            }
            _ => {}
        }
        if req.method == "tools.status" {
            return Ok(tool_status());
        }
        if req.method == "simulation.rtl_testbench" {
            let target = match req.args.get("target") {
                Some(value) => serde_json::from_value(value.clone()).map_err(|e| e.to_string())?,
                None => rtl_stimuli::Target::Flattened,
            };
            let _job = self
                .rtl_job
                .try_lock()
                .map_err(|_| "RTL verification already running")?;
            let (snapshot, session_version) = {
                let state = self.state.lock().map_err(|e| e.to_string())?;
                if req.args["expected_revision"].as_u64() != Some(state.revision)
                    || req.args["expected_version"].as_u64() != Some(state.testbench.version)
                {
                    return Err("Circuit or stimulus table changed; reload before running".into());
                }
                let version = self.simulation.lock().map_err(|e| e.to_string())?.version();
                (state.clone(), version)
            };
            let run = rtl_stimuli::run(
                &self.root,
                &snapshot,
                req.args["engine"].as_str().ok_or("Missing engine")?,
                target,
            )?;
            let state = self.state.lock().map_err(|e| e.to_string())?;
            if state.revision != snapshot.revision
                || state.testbench.version != snapshot.testbench.version
            {
                return Err("Circuit or stimulus table changed during RTL execution; rerun".into());
            }
            if target == rtl_stimuli::Target::Hierarchical {
                jobs::begin_publish()?;
                self.simulation
                    .lock()
                    .map_err(|e| e.to_string())?
                    .record_evidence(run.evidence.clone());
                return Ok(json!({
                    "revision": snapshot.revision,
                    "testbench_version": snapshot.testbench.version,
                    "comparison": run.comparison,
                    "checks": run.checks,
                    "evidence": run.evidence
                }));
            }
            let mut session = self.simulation.lock().map_err(|e| e.to_string())?;
            if session.version() != session_version {
                return Err("Simulation changed during RTL execution; rerun".into());
            }
            jobs::begin_publish()?;
            session.install_external(&state, run)?;
            return session.execute(&state, "simulation.state", &json!({}));
        }
        if matches!(req.method.as_str(), "verify.rtl" | "verify.formal") {
            let _job = self
                .rtl_job
                .try_lock()
                .map_err(|_| "RTL verification already running")?;
            let (revision, document) = {
                let state = self.state.lock().map_err(|e| e.to_string())?;
                if req.args["expected_revision"].as_u64() != Some(state.revision) {
                    return Err("Revision conflict".into());
                }
                (state.revision, state.document.clone())
            };
            if req.method == "verify.formal" {
                let result = rtl_verification::prove_alu(&self.root, revision, &document)?;
                let state = self.state.lock().map_err(|e| e.to_string())?;
                if state.revision != revision {
                    return Err("Circuit changed during formal verification; rerun".into());
                }
                return Ok(result);
            }
            let vectors = if req.args["vectors"].is_null() {
                design_core::alu_vectors(&document)?
            } else {
                serde_json::from_value(req.args["vectors"].clone()).map_err(|e| e.to_string())?
            };
            let result = match req.args["engine"].as_str().unwrap_or("icarus") {
                "icarus" => rtl_verification::run(&self.root, revision, &document, &vectors),
                "verilator" => {
                    rtl_verification::run_verilator(&self.root, revision, &document, &vectors)
                }
                _ => Err("Unsupported RTL engine".into()),
            }?;
            let state = self.state.lock().map_err(|e| e.to_string())?;
            if state.revision != revision {
                return Err("Circuit changed during RTL verification; rerun".into());
            }
            return Ok(result);
        }
        if req.method == "synthesis.run" {
            let _job = self
                .rtl_job
                .try_lock()
                .map_err(|_| "EDA tool already running")?;
            let (revision, document) = {
                let state = self.state.lock().map_err(|e| e.to_string())?;
                if let Some(expected) = req.args["expected_revision"].as_u64() {
                    if expected != state.revision {
                        return Err("Revision conflict".into());
                    }
                }
                (state.revision, state.document.clone())
            };
            jobs::checkpoint()?;
            let source = document.rtl()?;
            return synthesis(&self.root, revision, &source, &document.name);
        }
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        if expected_testbench_version.is_some_and(|version| version != state.testbench.version) {
            return Err("The stimulus table changed. Run exploration again.".into());
        }
        if req.method.starts_with("simulation.") {
            return self.simulation.lock().map_err(|e| e.to_string())?.execute(
                &state,
                &req.method,
                &req.args,
            );
        }
        if req.method == "project.sync" {
            let journal = self.sync.lock().map_err(|e| e.to_string())?;
            let epoch = &journal.epoch;
            let cursor = journal.cursor();
            // Canvas annotations have their own cursor; selecting a trace never advances design history.
            let reply = |mut response: Value| -> Result<Value, String> {
                if req.args["scope"] == "native_delta"
                    && req.args.get("annotation_cursor").is_some()
                {
                    let session = self.simulation.lock().map_err(|e| e.to_string())?;
                    let stamp = format!(
                        "{epoch}:{}:{}:{}",
                        session.version(),
                        state.revision,
                        state.testbench.version
                    );
                    if req.args["annotation_cursor"].as_str() != Some(&stamp) {
                        response["annotation_cursor"] = json!(stamp);
                        response["annotation_revision"] = json!(state.revision);
                        response["annotation"] =
                            session.native_annotation(state.revision, state.testbench.version);
                    }
                }
                Ok(response)
            };
            if req.args["cursor"].as_str() == Some(&cursor) {
                return reply(json!({"cursor":cursor,"changed":false}));
            }
            if req.args["scope"] == "web" || req.args["scope"] == "native_delta" {
                if let Some(mut deltas) = req.args["cursor"].as_str().and_then(|c| journal.since(c))
                {
                    if req.args["scope"] == "native_delta" {
                        deltas = deltas.iter().map(native_sync::filter).collect();
                    }
                    return reply(
                        json!({"cursor":cursor,"base":req.args["cursor"],"changed":true,"kind":"delta","deltas":deltas}),
                    );
                }
            }
            let snapshot = if req.args["scope"] == "native" || req.args["scope"] == "native_delta" {
                let mut snapshot = json!({"revision":state.revision,"selected":state.selected,"selection":state.selected_nodes(),
                    "locale":state.locale,"gate_symbols":state.gate_symbols,"hide_gate_frames":state.hide_gate_frames,"theme":state.theme,"node_colors":state.node_colors,"panels":state.panels});
                // A service restart invalidates the document cache even when
                // the persisted revision happens to match the client's value.
                let same_session = req.args["cursor"]
                    .as_str()
                    .and_then(|c| c.rsplit_once(':'))
                    .is_some_and(|(e, _)| e == epoch);
                if req.args["scope"] == "native_delta"
                    || !same_session
                    || req.args["document_revision"].as_u64() != Some(state.revision)
                {
                    snapshot["document"] =
                        serde_json::to_value(&state.document).map_err(|e| e.to_string())?;
                }
                snapshot
            } else {
                state.snapshot()
            };
            return reply(
                json!({"cursor":cursor,"changed":true,"kind":"snapshot","snapshot":snapshot}),
            );
        }
        if req.method == "project.inspect" || req.method == "design.get_ir" {
            return Ok(state.snapshot());
        }
        if req.method == "verify.get_result" {
            return Ok(state.verification_result());
        }
        if req.method == "revision.list_snapshots" {
            return Ok(state.revision_snapshot_list());
        }
        if req.method == "revision.changes_since" {
            return state.revision_changes_since(&req.args);
        }
        // Transactional clone: failed validation or disk writes never change the live document.
        let mut next = state.clone();
        let mut result = if compact {
            next.dispatch_view(&req.method, req.args.clone(), &req.actor)?
        } else {
            next.dispatch(&req.method, req.args.clone(), &req.actor)?
        };
        if ![
            "project.inspect",
            "module.export_snippet",
            "module.instance_graph",
            "project.export",
            "testbench.export_csv",
            "design.get_ir",
            "rtl.generate",
            "rtl.preview_import",
            "simulation.evaluate",
            "simulation.cycles",
            "design.propose_patch",
            "revision.diff",
            "experiment.compare",
            "experiment.get_status",
        ]
        .contains(&req.method.as_str())
        {
            let delta = delta::between(&state, &next);
            self.persistence.lock().map_err(|e| e.to_string())?.commit(
                &next,
                &req.method,
                &req.args,
                &req.actor,
            )?;
            *state = next;
            let mut journal = self.sync.lock().map_err(|e| e.to_string())?;
            let native_delta = native_base
                .as_deref()
                .filter(|base| {
                    req.method == "design.apply_patch"
                        && design_core::is_position_patch(&req.args)
                        && journal.cursor() == *base
                })
                .map(|_| native_sync::filter(&delta));
            journal.publish(delta);
            if let Some(delta) = native_delta {
                result["native_sync"] = json!({
                    "cursor": journal.cursor(), "base": native_base,
                    "changed": true, "kind": "delta", "deltas": [delta],
                });
            }
        }
        Ok(result)
    }
    #[cfg(unix)]
    pub fn listen(self) -> Result<(), String> {
        let socket = socket_path(&self.root);
        let parent = socket.parent().ok_or("Invalid socket directory")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        if fs::symlink_metadata(parent)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
        {
            return Err("Socket directory must not be a symlink".into());
        }
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
        if socket.exists() {
            fs::remove_file(&socket).map_err(|e| e.to_string())?;
        }
        let listener = UnixListener::bind(&socket).map_err(|e| e.to_string())?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
        for stream in listener.incoming() {
            let mut stream = stream.map_err(|e| e.to_string())?;
            let service = self.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                let mut line = String::new();
                let result = (|| -> Result<Value, String> {
                    BufReader::new((&stream).take(1_048_577))
                        .read_line(&mut line)
                        .map_err(|e| e.to_string())?;
                    if line.len() > 1_048_576 {
                        return Err("Request exceeds 1 MiB".into());
                    }
                    let request = serde_json::from_str(&line).map_err(|e| e.to_string())?;
                    service.execute(request)
                })();
                let response = match result {
                    Ok(result) => json!({"ok":true,"result":result}),
                    Err(error) => json!({"ok":false,"error":error}),
                };
                let _ = writeln!(stream, "{response}");
            });
        }
        Ok(())
    }
}
fn validate_request(method: &str, args: &Value) -> Result<(), String> {
    if let Some(schema) = design_core::protocol::input_schema(method) {
        design_core::protocol::validate(schema, args)?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn call(root: &Path, request: &Request) -> Result<Value, String> {
    let mut stream = UnixStream::connect(socket_path(root))
        .map_err(|e| format!("Start Design Core first (npm run core): {e}"))?;
    let timeout = if matches!(
        request.method.as_str(),
        "verify.rtl" | "simulation.rtl_testbench"
    ) && request.args["engine"] == "verilator"
    {
        rtl_verification::VERILATOR_WALL_LIMIT + Duration::from_secs(15)
    } else {
        Duration::from_secs(40)
    };
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{}", serde_json::to_string(request).unwrap()).map_err(|e| e.to_string())?;
    let mut text = String::new();
    BufReader::new(stream.take(if request.method == "simulation.vcd" {
        32 * 1024 * 1024
    } else {
        16 * 1024 * 1024
    }))
    .read_line(&mut text)
    .map_err(|e| e.to_string())?;
    let response: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if response["ok"] == true {
        Ok(response["result"].clone())
    } else {
        Err(response["error"].as_str().unwrap_or("Core error").into())
    }
}
fn executable(name: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    if tool_guest::enabled() {
        return matches!(name, "iverilog" | "vvp" | "yosys" | "verilator")
            .then(|| Path::new("/usr/bin").join(name));
    }
    host_executable(name)
}

fn host_executable(name: &str) -> Option<PathBuf> {
    let mut directories: Vec<_> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    // Finder-launched macOS apps do not inherit a shell's Homebrew PATH.
    #[cfg(target_os = "macos")]
    directories.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    directories
        .into_iter()
        .map(|directory| directory.join(name))
        .find_map(|path| {
            if !path.is_file() {
                return None;
            }
            #[cfg(unix)]
            {
                if std::fs::metadata(&path).ok()?.permissions().mode() & 0o111 == 0 {
                    return None;
                }
            }
            path.canonicalize().ok()
        })
}
pub fn tool_status() -> Value {
    json!([
        "yosys",
        "verilator",
        "iverilog",
        "vvp",
        "openroad",
        "klayout"
    ]
    .into_iter()
    .map(|name| json!({"name":name,"installed":executable(name).is_some()}))
    .collect::<Vec<_>>())
}
fn synthesis(root: &Path, revision: u64, source: &str, name: &str) -> Result<Value, String> {
    jobs::checkpoint()?;
    if !design_core::valid_identifier(name) {
        return Err("Invalid synthesis top module".into());
    }
    let script =
        format!("read_verilog design.v; synth -top las_{name}; stat; write_json netlist.json");
    let binary =
        executable("yosys").ok_or("Yosys is not installed; no synthesis results were generated")?;
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = root.join(format!(".logic/runs/{revision}-{run}"));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join("design.v"), source).map_err(|e| e.to_string())?;
    let success = rtl_verification::execute(
        &binary,
        &["-p", &script],
        &dir,
        "yosys.log",
        std::time::Instant::now() + Duration::from_secs(30),
    )?;
    let mut log = String::new();
    File::open(dir.join("yosys.log"))
        .map_err(|e| e.to_string())?
        .take(256 * 1024)
        .read_to_string(&mut log)
        .map_err(|e| e.to_string())?;
    let result = json!({"revision":revision,"success":success,"engine":"Yosys","log":log,"artifact_directory":dir,"ppa":null});
    jobs::begin_publish()?;
    fs::write(
        dir.join("result.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stimulus_table_persists_and_failed_runs_keep_previous_trace() {
        let root = std::env::temp_dir().join(format!("las-stimuli-{}", std::process::id()));
        let request = |method: &str, args| Request {
            method: method.into(),
            args,
            actor: "gui".into(),
        };
        let service = Service::open(&root).unwrap();
        let web = service
            .execute(request("project.sync", json!({"scope":"web"})))
            .unwrap();
        let source = "reset,in.a,in.b,in.op,expect.result\n0,1,2,0,3\n0,3,4,0,8\n";
        service
            .execute(request(
                "testbench.import_csv",
                json!({"expected_revision":0,"expected_version":0,"source":source}),
            ))
            .unwrap();
        let delta = service
            .execute(request(
                "project.sync",
                json!({"scope":"web","cursor":web["cursor"]}),
            ))
            .unwrap();
        assert_eq!(delta["deltas"][0]["set"]["testbench"]["version"], 1);
        assert!(delta["deltas"][0].get("document").is_none());
        let trace = service
            .execute(request(
                "simulation.testbench",
                json!({"expected_revision":0,"expected_version":1}),
            ))
            .unwrap();
        assert_eq!(trace["session"]["checks"]["passed"], 1);
        assert_eq!(trace["session"]["checks"]["failures"][0]["actual"], "7");
        assert_eq!(trace["session"]["testbench_version"], 1);
        assert!(service
            .execute(request(
                "simulation.testbench",
                json!({"expected_revision":0,"expected_version":0})
            ))
            .is_err());
        assert_eq!(
            service
                .execute(request(
                    "simulation.state",
                    json!({"cursor":trace["cursor"]})
                ))
                .unwrap()["changed"],
            false
        );
        let native = service
            .execute(request(
                "project.sync",
                json!({
                    "scope":"native_delta","cursor":delta["cursor"],"annotation_cursor":null
                }),
            ))
            .unwrap();
        assert_eq!(native["changed"], false);
        assert_eq!(native["annotation"]["values"]["result"], "7");
        service.execute(request("simulation.highlight_fanin", json!({
            "expected_revision":0,"cursor_index":1,"node":"add","index":1,"trace_id":trace["session"]["id"]
        }))).unwrap();
        let poll =
            |stamp: &Value| {
                service.execute(request("project.sync",json!({
            "scope":"native_delta","cursor":native["cursor"],"annotation_cursor":stamp
        }))).unwrap()
            };
        let marked = poll(&native["annotation_cursor"]);
        assert_eq!(marked["changed"], false);
        assert_eq!(
            marked["annotation"]["fanin"]["edges"],
            json!(["a_add", "b_add"])
        );
        assert_eq!(marked["annotation"]["fanin"]["masks"]["add"], "0x4");
        assert!(poll(&marked["annotation_cursor"])
            .get("annotation")
            .is_none());
        let selected=service.execute(request("simulation.select",json!({"expected_revision":0,"trace_id":trace["session"]["id"],"index":0,"radix":16}))).unwrap();
        assert_eq!(
            selected["session"]["annotation"]["values"]["result"],
            "0x00000003"
        );
        assert!(service
            .execute(request(
                "simulation.vcd",
                json!({"expected_revision":0,"trace_id":trace["session"]["id"]})
            ))
            .unwrap()["source"]
            .as_str()
            .unwrap()
            .contains("$enddefinitions"));
        let cursor = service
            .execute(request("project.sync", json!({"scope":"web"})))
            .unwrap()["cursor"]
            .clone();
        service
            .execute(request(
                "testbench.export_csv",
                json!({"expected_revision":0,"expected_version":1}),
            ))
            .unwrap();
        assert_eq!(
            service
                .execute(request(
                    "project.sync",
                    json!({"scope":"web","cursor":cursor})
                ))
                .unwrap()["changed"],
            false
        );
        drop(service);
        let restored = Service::open(&root).unwrap();
        let state = restored
            .execute(request("project.inspect", json!({})))
            .unwrap();
        assert_eq!(state["revision"], 0);
        assert_eq!(state["testbench"]["rows"].as_array().unwrap().len(), 2);
        assert_eq!(
            restored
                .execute(request(
                    "simulation.testbench",
                    json!({"expected_revision":0,"expected_version":1})
                ))
                .unwrap()["session"]["checks"]["total"],
            2
        );
        drop(restored);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn appearance_persists_and_syncs_without_document_delta() {
        let root = std::env::temp_dir().join(format!("las-appearance-{}", std::process::id()));
        let request = |method: &str, args| Request {
            method: method.into(),
            args,
            actor: "gui".into(),
        };
        let service = Service::open(&root).unwrap();
        let web = service
            .execute(request("project.sync", json!({"scope":"web"})))
            .unwrap();
        service.execute(request("view.command", json!({"method":"view.preferences","args":{"locale":"ja","theme":"light","hide_gate_frames":true,"node_colors":{"add":"#123456"}}}))).unwrap();
        let delta = service
            .execute(request(
                "project.sync",
                json!({"scope":"web","cursor":web["cursor"]}),
            ))
            .unwrap();
        assert_eq!(delta["deltas"][0]["set"]["node_colors"]["add"], "#123456");
        assert_eq!(delta["deltas"][0]["set"]["theme"], "light");
        assert!(delta["deltas"][0].get("document").is_none());
        drop(service);
        let reopened = Service::open(&root).unwrap();
        let state = reopened
            .execute(request("project.inspect", json!({})))
            .unwrap();
        assert_eq!(state["node_colors"]["add"], "#123456");
        assert_eq!(state["theme"], "light");
        assert_eq!(state["hide_gate_frames"], true);
        assert_eq!(state["locale"], "ja");
        assert_eq!(state["revision"], 0);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn view_mutations_return_small_ack_and_publish_delta() {
        let root = std::env::temp_dir().join(format!("las-view-{}", std::process::id()));
        let service = Service::open(&root).unwrap();
        let request = |method: &str, args| Request {
            method: method.into(),
            args,
            actor: "gui".into(),
        };
        let web = service
            .execute(request("project.sync", json!({"scope":"web"})))
            .unwrap();
        let ack = service
            .execute(request(
                "view.command",
                json!({"method":"view.preferences","args":{"locale":"zh"}}),
            ))
            .unwrap();
        assert_eq!(ack, json!({"revision":0,"committed":true}));
        let delta = service
            .execute(request(
                "project.sync",
                json!({"scope":"web","cursor":web["cursor"]}),
            ))
            .unwrap();
        assert_eq!(delta["deltas"][0]["set"]["locale"], "zh");
        assert!(delta["deltas"][0].get("document").is_none());
        assert!(service
            .execute(request(
                "view.command",
                json!({"method":"view.command","args":{}})
            ))
            .is_err());
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn conditional_sync_tracks_metadata_documents_and_service_restart() {
        let root = std::env::temp_dir().join(format!("las-sync-{}", std::process::id()));
        let service = Service::open(&root).unwrap();
        let request = |method: &str, args| Request {
            method: method.into(),
            args,
            actor: "test".into(),
        };
        let initial = service
            .execute(request("project.sync", json!({"scope":"native"})))
            .unwrap();
        assert!(initial["snapshot"]["document"].is_object());
        assert!(initial["snapshot"]["history"].is_null());
        let cursor = initial["cursor"].clone();
        let unchanged = service
            .execute(request(
                "project.sync",
                json!({"cursor":cursor,"scope":"native","document_revision":0}),
            ))
            .unwrap();
        assert_eq!(unchanged["changed"], false);
        assert!(unchanged.get("snapshot").is_none());
        assert!(serde_json::to_vec(&unchanged).unwrap().len() < 200);
        service
            .execute(request("view.preferences", json!({"locale":"zh"})))
            .unwrap();
        let meta = service
            .execute(request(
                "project.sync",
                json!({"cursor":cursor,"scope":"native","document_revision":0}),
            ))
            .unwrap();
        assert_eq!(meta["snapshot"]["locale"], "zh");
        assert!(meta["snapshot"].get("document").is_none());
        service
            .execute(request(
                "layout.auto_arrange",
                json!({"expected_revision":0}),
            ))
            .unwrap();
        let changed = service
            .execute(request(
                "project.sync",
                json!({"cursor":meta["cursor"],"scope":"native","document_revision":0}),
            ))
            .unwrap();
        assert_eq!(changed["snapshot"]["revision"], 1);
        assert!(changed["snapshot"]["document"].is_object());
        let ui = service.execute(request("project.sync", json!({}))).unwrap();
        assert_eq!(
            ui["snapshot"],
            service
                .execute(request("project.inspect", json!({})))
                .unwrap()
        );
        drop(service);
        let restarted = Service::open(&root).unwrap();
        let restored = restarted
            .execute(request(
                "project.sync",
                json!({"cursor":changed["cursor"],"scope":"native","document_revision":1}),
            ))
            .unwrap();
        assert_ne!(restored["cursor"], changed["cursor"]);
        assert!(restored["snapshot"]["document"].is_object());
        drop(restarted);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn revision_summaries_detect_history_gaps() {
        let mut workspace = Workspace::default();
        for revision in 0..102 {
            workspace
                .dispatch(
                    "design.apply_patch",
                    json!({
                        "expected_revision":revision,
                        "label":"Move add",
                        "operations":[{"op":"update_node","id":"add","x":500 + revision}]
                    }),
                    "gui",
                )
                .unwrap();
        }
        for (since, count, resync) in [
            (102, 0, false),
            (100, 2, false),
            (2, 100, false),
            (1, 0, true),
            (103, 0, true),
        ] {
            let result = workspace
                .revision_changes_since(&json!({"since_revision":since}))
                .unwrap();
            assert_eq!(result["revision"], 102);
            assert_eq!(result["resync_required"], resync);
            let changes = result["changes"].as_array().unwrap();
            assert_eq!(changes.len(), count);
            if let Some(last) = changes.last() {
                assert_eq!(
                    *last,
                    json!({"revision":102,"actor":"gui","label":"Move add"})
                );
            }
        }
        assert_eq!(workspace.revision, 102);
    }

    #[test]
    fn serialized_native_move_commits_and_replays() {
        let root = std::env::temp_dir().join(format!("las-native-move-{}", std::process::id()));
        let service = Service::open(&root).unwrap();
        let movement = design_core::Patch {
            expected_revision: 0,
            label: "Native gesture".into(),
            operations: vec![design_core::Operation::UpdateNode {
                id: "add".into(),
                name: None,
                kind: None,
                width: None,
                signed: None,
                config: None,
                x: Some(451.25),
                y: Some(83.5),
            }],
        };
        let ack = service
            .execute(Request {
                method: "view.command".into(),
                args: json!({"method":"design.apply_patch","args":movement}),
                actor: "native".into(),
            })
            .unwrap();
        assert_eq!(ack, json!({"revision":1,"committed":true}));
        drop(service);
        let reopened = Service::open(&root).unwrap();
        let state = reopened.state.lock().unwrap();
        let node = state.document.node("add").unwrap();
        assert_eq!((node.x, node.y), (451.25, 83.5));
        drop(state);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn native_move_acknowledges_current_base_and_falls_back_for_stale_base() {
        let root = std::env::temp_dir().join(format!("las-native-ack-{}", std::process::id()));
        let service = Service::open(&root).unwrap();
        let request = |method: &str, args| Request {
            method: method.into(),
            args,
            actor: "native".into(),
        };
        let snapshot = service
            .execute(request("project.sync", json!({"scope":"native_delta"})))
            .unwrap();
        let base = native_sync::apply(None, &snapshot).unwrap();
        let move_at = |revision, x| {
            service.execute(request("view.command", json!({
            "method":"design.apply_patch", "native_cursor":base.cursor,
            "args":{"expected_revision":revision,"label":"move","operations":[{"op":"update_node","id":"add","x":x}]}
        }))).unwrap()
        };
        let ack = move_at(0, 777);
        let applied = native_sync::apply(Some(&base), &ack["native_sync"]).unwrap();
        assert_eq!(applied.document.node("add").unwrap().x, 777.);
        assert_eq!(applied.meta["revision"], 1);
        let sync = service
            .execute(request(
                "project.sync",
                json!({"scope":"native_delta","cursor":base.cursor}),
            ))
            .unwrap();
        assert_eq!(sync, ack["native_sync"]);
        let stale = move_at(1, 778);
        assert!(stale.get("native_sync").is_none());
        assert_eq!(stale["revision"], 2);
        drop(service);
        let reopened = Service::open(&root).unwrap();
        assert_eq!(
            reopened
                .state
                .lock()
                .unwrap()
                .document
                .node("add")
                .unwrap()
                .x,
            778.
        );
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_move_log_write_does_not_publish_state_or_cursor() {
        let root = std::env::temp_dir().join(format!("las-wal-fail-{}", std::process::id()));
        let service = Service::open(&root).unwrap();
        let request = |method: &str, args| Request {
            method: method.into(),
            args,
            actor: "test".into(),
        };
        let before = service
            .execute(request("project.inspect", json!({})))
            .unwrap();
        let cursor = service
            .execute(request("project.sync", json!({"scope":"native_delta"})))
            .unwrap()["cursor"]
            .clone();
        let wal = root.join(".logic/workspace.wal");
        let backup = root.join(".logic/workspace.wal.backup");
        fs::rename(&wal, &backup).unwrap();
        fs::create_dir(&wal).unwrap();
        assert!(service.execute(request("view.command", json!({"method":"design.apply_patch","args":{
            "expected_revision":0,"label":"move","operations":[{"op":"update_node","id":"add","x":777}]
        }}))).is_err());
        assert_eq!(
            service
                .execute(request("project.inspect", json!({})))
                .unwrap(),
            before
        );
        assert_eq!(
            service
                .execute(request(
                    "project.sync",
                    json!({"scope":"native_delta","cursor":cursor})
                ))
                .unwrap()["changed"],
            false
        );
        fs::remove_dir(&wal).unwrap();
        fs::rename(backup, wal).unwrap();
        drop(service);
        let reopened = Service::open(&root).unwrap();
        assert_eq!(
            reopened
                .execute(request("project.inspect", json!({})))
                .unwrap(),
            before
        );
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn failed_disk_write_rolls_back() {
        let root = std::env::temp_dir().join(format!("las-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let service = Service::open(&root).unwrap();
        let cursor = service
            .execute(Request {
                method: "project.sync".into(),
                args: json!({}),
                actor: "test".into(),
            })
            .unwrap()["cursor"]
            .clone();
        fs::create_dir(root.join(".logic/workspace.tmp")).unwrap();
        assert!(service
            .execute(Request {
                method: "layout.auto_arrange".into(),
                args: json!({"expected_revision":0}),
                actor: "test".into()
            })
            .is_err());
        assert_eq!(service.state.lock().unwrap().revision, 0);
        let unchanged = service
            .execute(Request {
                method: "project.sync".into(),
                args: json!({"cursor":cursor}),
                actor: "test".into(),
            })
            .unwrap();
        assert_eq!(unchanged["changed"], false);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn modules_persist_and_replay_in_native_delta() {
        let root = std::env::temp_dir().join(format!("las-module-sync-{}", std::process::id()));
        let service = Service::open(&root).unwrap();
        let request = |method: &str, args| Request {
            method: method.into(),
            args,
            actor: "gui".into(),
        };
        let initial = service
            .execute(request("project.sync", json!({"scope":"native"})))
            .unwrap();
        let before = native_sync::apply(None, &initial).unwrap();
        service.execute(request("view.command",json!({"method":"module.group","args":{"expected_revision":0,"name":"Arithmetic","ids":["add","bit_and"]}}))).unwrap();
        let changed = service
            .execute(request(
                "project.sync",
                json!({"scope":"native","cursor":initial["cursor"]}),
            ))
            .unwrap();
        let after = native_sync::apply(Some(&before), &changed).unwrap();
        assert_eq!(after.document, service.state.lock().unwrap().document);
        assert!(after.document.modules.contains_key("Arithmetic"));
        let trace = service
            .execute(request(
                "simulation.evaluate",
                json!({"inputs":{"a":"3","b":"4","op":"0"}}),
            ))
            .unwrap();
        assert_eq!(trace["outputs"]["result"], "7");
        drop(service);
        let reopened = Service::open(&root).unwrap();
        assert_eq!(reopened.state.lock().unwrap().document, after.document);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }
}
