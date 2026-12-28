//! Ephemeral, shared simulation state. Windows are replicas, never trace owners.
use crate::verification_evidence::{Evidence, Recent, Summary};
use design_core::modules::ElaborationOrigins;
use design_core::{CycleInput, CycleSample, Document, Kind, Workspace};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(crate) struct Session {
    generation: u64,
    version: u64,
    trace: Option<Trace>,
    evidence: Recent,
}
#[derive(Default, Serialize)]
struct ScopeMarks {
    definition: Option<String>,
    display_path: String,
    values: BTreeMap<String, String>,
    masks: BTreeMap<String, String>,
    edges: Vec<String>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum FaninMode {
    #[default]
    Structural,
    Selected,
}

#[derive(Clone, Deserialize, Serialize)]
struct TracePoint {
    node: String,
    index: usize,
    #[serde(default)]
    pre: bool,
    via: Option<String>,
}

#[derive(Serialize)]
struct Highlight {
    #[serde(flatten)]
    point: TracePoint,
    scopes: BTreeMap<String, ScopeMarks>,
}
struct Trace {
    fanin_mode: FaninMode,
    origins: ElaborationOrigins,
    highlight: Option<Highlight>,
    id: String,
    revision: u64,
    document: Arc<Document>,
    cycles: Vec<CycleInput>,
    samples: Vec<CycleSample>,
    selected: usize,
    radix: u32,
    testbench_version: Option<u64>,
    checks: Option<design_core::testbench::CheckReport>,
    external: Option<Value>,
    external_vcd: Option<String>,
}
fn simulation_document(
    workspace: &Workspace,
) -> Result<(Arc<Document>, ElaborationOrigins), String> {
    if workspace.document.has_modules() {
        let (doc, map) = workspace.document.flatten_with_origins()?;
        Ok((Arc::new(doc), map))
    } else {
        Ok((workspace.document.clone(), ElaborationOrigins::default()))
    }
}

impl Session {
    fn next_trace_id(&mut self) -> String {
        self.generation += 1;
        format!(
            "{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            self.generation
        )
    }

    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    pub(crate) fn record_evidence(&mut self, evidence: Evidence) {
        self.evidence.record(evidence);
    }

    pub(crate) fn install_external(
        &mut self,
        workspace: &Workspace,
        run: crate::rtl_stimuli::Run,
    ) -> Result<(), String> {
        let (document, origins) = simulation_document(workspace)?;
        let id = self.next_trace_id();
        self.version += 1;
        let radix = self.trace.as_ref().map_or(10, |t| t.radix);
        self.trace = Some(Trace {
            fanin_mode: FaninMode::default(),
            origins,
            highlight: None,
            id,
            revision: workspace.revision,
            document,
            selected: run.samples.len() - 1,
            samples: run.samples,
            cycles: run.cycles,
            radix,
            testbench_version: Some(workspace.testbench.version),
            checks: Some(run.checks),
            external: Some(run.comparison),
            external_vcd: Some(run.vcd),
        });
        self.record_evidence(run.evidence);
        Ok(())
    }

    pub(crate) fn native_annotation(&self, revision: u64, stimulus_version: u64) -> Value {
        self.trace
            .as_ref()
            .filter(|t| t.is_current(revision, stimulus_version))
            .map(|t| {
                let mut sample = t.root_sample(true);
                sample["module_ports"] = t.root_module_ports();
                sample
            })
            .unwrap_or_else(|| json!({"values":{}, "register_d":{}, "fanin":null}))
    }

    pub fn execute(
        &mut self,
        workspace: &Workspace,
        method: &str,
        args: &Value,
    ) -> Result<Value, String> {
        match method {
            "simulation.evidence" => {
                let path = args["path"]
                    .as_str()
                    .ok_or("Missing module instance path")?;
                return Ok(self.evidence.instance(workspace.into(), path));
            }
            "simulation.cycles" | "simulation.evaluate" | "simulation.testbench" => {
                if method != "simulation.evaluate"
                    && args["expected_revision"].as_u64() != Some(workspace.revision)
                {
                    return Err("Revision conflict".into());
                }
                let (document, origins) = simulation_document(workspace)?;
                let mut checks = None;
                let mut testbench_version = None;
                let (cycles, samples) = if method == "simulation.testbench" {
                    if args["expected_version"].as_u64() != Some(workspace.testbench.version) {
                        return Err("Stimulus table changed; reload before running".into());
                    }
                    let (cycles, samples, report) = workspace.testbench.run_elaborated(
                        &document,
                        &origins,
                        &workspace.locale,
                    )?;
                    checks = Some(report);
                    testbench_version = Some(workspace.testbench.version);
                    (cycles, samples)
                } else if method == "simulation.cycles" {
                    let cycles: Vec<CycleInput> = serde_json::from_value(args["cycles"].clone())
                        .map_err(|e| e.to_string())?;
                    let samples =
                        document.simulate_numeric(&cycles, &origins, &workspace.locale)?;
                    (cycles, samples)
                } else {
                    let cycle = CycleInput {
                        reset: false,
                        inputs: serde_json::from_value(args["inputs"].clone())
                            .map_err(|e| e.to_string())?,
                    };
                    let sample = document.combinational_sample(&cycle)?;
                    (vec![cycle], vec![sample])
                };
                let trace_bytes = serde_json::to_vec(&(&cycles, &samples))
                    .map_err(|e| e.to_string())?
                    .len();
                if trace_bytes > 4 * 1024 * 1024 {
                    return Err("Trace exceeds 4 MiB; use fewer cycles".into());
                }
                if let Some(report) = &checks {
                    self.record_evidence(Evidence::new(
                        workspace.into(),
                        Summary::rust(cycles.len(), report),
                        &origins,
                    ));
                }
                let id = self.next_trace_id();
                let radix = self.trace.as_ref().map_or(10, |t| t.radix);
                self.trace = Some(Trace {
                    fanin_mode: FaninMode::default(),
                    origins,
                    highlight: None,
                    id,
                    revision: workspace.revision,
                    document,
                    selected: samples.len() - 1,
                    samples,
                    cycles,
                    radix,
                    checks,
                    testbench_version,
                    external: None,
                    external_vcd: None,
                });
                self.version += 1;
            }
            "simulation.select" => {
                let trace = self.trace.as_mut().ok_or("No simulation trace")?;
                trace.check_request(workspace, args)?;
                let index = args["index"].as_u64().ok_or("Missing sample index")? as usize;
                let radix = args["radix"].as_u64().ok_or("Missing radix")? as u32;
                if index >= trace.samples.len() || ![10, 16].contains(&radix) {
                    return Err("Invalid sample or radix".into());
                }
                if index != trace.selected {
                    trace.highlight = None;
                } else if radix != trace.radix {
                    trace.refresh_highlight(radix, trace.fanin_mode)?;
                }
                trace.selected = index;
                trace.radix = radix;
                self.version += 1;
            }
            "simulation.set_fanin_mode" => {
                let trace = self.trace.as_mut().ok_or("No simulation trace")?;
                trace.check_cursor(workspace, args)?;
                let mode = serde_json::from_value(args["mode"].clone())
                    .map_err(|_| "Unknown fan-in mode")?;
                trace.refresh_highlight(trace.radix, mode)?;
                trace.fanin_mode = mode;
                self.version += 1;
            }
            "simulation.fanin" => {
                let trace = self.trace.as_ref().ok_or("No simulation trace")?;
                trace.check_request(workspace, args)?;
                return trace
                    .fanin(trace_point(args)?, trace.radix, trace.fanin_mode)
                    .map(|(rows, _)| json!({"rows":rows}));
            }
            "simulation.highlight_fanin" => {
                let trace = self.trace.as_mut().ok_or("No simulation trace")?;
                trace.check_cursor(workspace, args)?;
                trace.highlight = if args.get("node") == Some(&Value::Null) {
                    None
                } else {
                    let highlight = trace
                        .fanin(trace_point(args)?, trace.radix, trace.fanin_mode)?
                        .1;
                    if args["select_sample"] == true {
                        trace.selected = highlight.point.index;
                    }
                    Some(highlight)
                };
                self.version += 1;
            }
            "simulation.vcd" => {
                let trace = self.trace.as_ref().ok_or("No simulation trace")?;
                trace.check_request(workspace, args)?;
                let source = trace.external_vcd.clone().unwrap_or_else(|| trace.vcd());
                if source.len() > 12 * 1024 * 1024 {
                    return Err("VCD exceeds 12 MiB; use fewer cycles".into());
                }
                return Ok(
                    json!({"revision":trace.revision,"source":source,"filename":"simulation.vcd"}),
                );
            }
            "simulation.state" => {}
            _ => return Err("Unknown simulation method".into()),
        }
        let cursor = format!(
            "{}:{}:{}:{}",
            self.trace.as_ref().map_or("none", |t| t.id.as_str()),
            self.version,
            workspace.revision,
            workspace.testbench.version
        );
        if method == "simulation.state" && args["cursor"].as_str() == Some(&cursor) {
            return Ok(json!({"changed":false,"cursor":cursor}));
        }
        let session = self.trace.as_ref().map(|trace| {
            json!({"id":trace.id,"revision":trace.revision,"cycles":trace.cycles,"samples":trace.samples,"selected":trace.selected,"radix":trace.radix,"fanin_mode":trace.fanin_mode,"checks":trace.checks,"external":trace.external,"testbench_version":trace.testbench_version,
                "signals": trace.document.nodes.iter().filter(|n| matches!(n.kind, Kind::Input | Kind::Output | Kind::Register)).map(|n| json!({"id":n.id,"name":n.name,"kind":n.kind,"width":n.width,"signed":n.signed})).collect::<Vec<_>>(),
                "annotation": trace.is_current(workspace.revision, workspace.testbench.version).then(|| trace.annotation(self.version))})
        });
        // Keep the existing GUI/MCP evaluation response fields compatible.
        let trace = self.trace.as_ref();
        Ok(
            json!({"changed":true,"cursor":cursor,"session":session,"revision":trace.map(|t| t.revision),
            "samples": if method == "simulation.cycles" { trace.map(|t| &t.samples) } else { None },
            "outputs": if method == "simulation.evaluate" { trace.map(|t| &t.samples[0].outputs) } else { None }}),
        )
    }
}

fn trace_point(args: &Value) -> Result<TracePoint, String> {
    serde_json::from_value(args.clone()).map_err(|e| e.to_string())
}

impl Trace {
    fn check_cursor(&self, workspace: &Workspace, args: &Value) -> Result<(), String> {
        self.check_request(workspace, args)?;
        if args["cursor_index"].as_u64() != Some(self.selected as u64) {
            return Err("Simulation cursor changed".into());
        }
        Ok(())
    }

    fn refresh_highlight(&mut self, radix: u32, mode: FaninMode) -> Result<(), String> {
        if let Some(focus) = &self.highlight {
            self.highlight = Some(self.fanin(focus.point.clone(), radix, mode)?.1);
        }
        Ok(())
    }

    fn fanin(
        &self,
        point: TracePoint,
        radix: u32,
        mode: FaninMode,
    ) -> Result<(Vec<Value>, Highlight), String> {
        let id = point.node.as_str();
        let index = point.index;
        let pre = point.pre;
        if index >= self.samples.len() {
            return Err("Invalid sample".into());
        }
        let values = |i: usize| -> Result<std::borrow::Cow<'_, BTreeMap<String, u64>>, String> {
            if pre {
                Ok(std::borrow::Cow::Owned(self.document.pre_edge_values(
                    &self.cycles[i],
                    i.checked_sub(1).map(|j| &self.samples[j]),
                )?))
            } else {
                Ok(std::borrow::Cow::Borrowed(&self.samples[i].values))
            }
        };
        let now = values(index)?;
        let previous = index.checked_sub(1).map(values).transpose()?;
        let mut drivers = BTreeMap::new();
        for edge in &self.document.edges {
            drivers
                .entry(edge.to.as_str())
                .or_insert_with(Vec::new)
                .push(edge);
        }
        let mut queue = std::collections::VecDeque::from([id]);
        let mut seen = std::collections::BTreeSet::new();
        let mut rows = Vec::new();
        let mut scopes = BTreeMap::<String, ScopeMarks>::new();
        let local = |map: &BTreeMap<String, (String, String)>, id: &str| {
            map.get(id)
                .cloned()
                .unwrap_or_else(|| (String::new(), id.to_owned()))
        };
        if let Some(via) = point.via.as_deref() {
            let edge = self
                .document
                .edges
                .by_id(via)
                .ok_or("Unknown register input wire")?;
            if !pre
                || edge.port != "d"
                || edge.from != id
                || self.document.node(&edge.to)?.kind != Kind::Register
                || drivers[edge.to.as_str()]
                    .iter()
                    .any(|e| matches!(e.port.as_str(), "clk" | "rst" | "pr" | "clr"))
                || self.cycles[index].reset
            {
                return Err("Wire is not a captured register input at this sample".into());
            }
            let (scope, local_id) = local(&self.origins.edges, via);
            scopes.entry(scope).or_default().edges.push(local_id);
        }
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id) {
                continue;
            }
            let node = self.document.node(id)?;
            let bits = *now
                .get(id)
                .ok_or_else(|| format!("{} contains X before the shared edge", node.name))?;
            let prior = previous.as_ref().and_then(|v| v.get(id)).copied();
            let format = |v| {
                if radix == 16 {
                    format!(
                        "0x{v:0width$X}",
                        width = usize::from(node.width).div_ceil(4)
                    )
                } else {
                    node.decimal(v)
                }
            };
            let mut origin = Value::Null;
            let mut mux_choice = None;
            let mut shared_reset = false;
            if node.kind == Kind::Register {
                let edges = drivers.get(id).map_or(&[][..], Vec::as_slice);
                let wired_clock = edges.iter().any(|edge| edge.port == "clk");
                let wired_reset = edges
                    .iter()
                    .any(|edge| matches!(edge.port.as_str(), "rst" | "pr" | "clr"));
                shared_reset = !pre && !wired_clock && !wired_reset && self.cycles[index].reset;
                // Explicit clocks can capture several times within a row. The
                // single pre-shared-edge snapshot only describes shared captures.
                if pre && !wired_clock && !wired_reset {
                    if let Some(i) = index.checked_sub(1) {
                        origin = json!({"node":id,"index":i,"pre":false});
                    }
                } else if !pre && !wired_clock && !wired_reset && !shared_reset {
                    if let Some(edge) = edges.iter().find(|edge| edge.port == "d") {
                        origin = json!({"node":edge.from,"index":index,"pre":true,"via":edge.id});
                    }
                }
            } else if let Some(edges) = drivers.get(id) {
                if node.kind == Kind::Mux {
                    let selector = edges
                        .iter()
                        .find(|edge| edge.port == "sel")
                        .filter(|edge| now.contains_key(&edge.from))
                        .map(|edge| self.document.edge_value(edge, &now))
                        .ok_or("MUX selector sample is unavailable or contains X")?;
                    mux_choice = Some((selector, design_core::mux_data_port(selector)));
                }
                for edge in edges {
                    if mode == FaninMode::Selected
                        && mux_choice
                            .is_some_and(|(_, port)| edge.port != "sel" && edge.port != port)
                    {
                        continue;
                    }
                    queue.push_back(edge.from.as_str());
                    let (scope, local_id) = local(&self.origins.edges, &edge.id);
                    scopes.entry(scope).or_default().edges.push(local_id);
                }
            }
            let (scope, local_id) = local(&self.origins.nodes, id);
            let name = if scope.is_empty() {
                node.name.clone()
            } else {
                format!(
                    "{}/{}",
                    self.origins.instances[&scope].display_path, self.origins.node_names[id]
                )
            };
            let marks = scopes.entry(scope).or_default();
            let value = format(bits);
            marks.values.insert(local_id.clone(), value.clone());
            if let Some(diff) = prior.map(|v| bits ^ v).filter(|&diff| diff != 0) {
                marks.masks.insert(local_id, format!("0x{diff:X}"));
            }
            rows.push(json!({"id":id,"name":name,"value":value,
                "previous":prior.map(format),"delta":prior.map(|v|format!("0x{:X}",bits ^ v)),
                "mux_choice":mux_choice.map(|(selector,port)| json!({"selector":selector,"port":port})),
                "origin":origin,"reset":shared_reset}));
        }
        for (path, marks) in &mut scopes {
            if let Some(instance) = self.origins.instances.get(path) {
                marks.definition = Some(instance.definition.clone());
                marks.display_path = instance.display_path.clone();
            }
        }
        Ok((rows, Highlight { point, scopes }))
    }

    fn annotation(&self, version: u64) -> Value {
        let mut annotation = self.root_sample(false);
        annotation["revision"] = json!(self.revision);
        annotation["version"] = json!(version);
        annotation["highlight"] = json!(self.highlight);
        if !self.origins.instances.is_empty() {
            annotation["module_ports"] = self.root_module_ports();
            annotation["module_scopes"] = self.module_scopes();
        }
        annotation
    }

    fn format_sample_value(&self, node: &design_core::Node, bits: u64) -> String {
        if self.radix == 16 {
            format!(
                "0x{bits:0width$X}",
                width = usize::from(node.width).div_ceil(4)
            )
        } else {
            node.decimal(bits)
        }
    }

    fn is_current(&self, revision: u64, stimulus_version: u64) -> bool {
        self.revision == revision && self.matches_stimulus(stimulus_version)
    }

    fn matches_stimulus(&self, version: u64) -> bool {
        self.testbench_version
            .is_none_or(|captured| captured == version)
    }

    fn boundary_value(&self, id: &str) -> String {
        let node = self
            .document
            .nodes
            .by_id(id)
            .expect("elaborated port buffer");
        self.format_sample_value(node, self.samples[self.selected].values[id])
    }

    fn format_ports(&self, ports: &design_core::modules::InstancePorts) -> Value {
        let values = |ports: &BTreeMap<String, String>| {
            ports
                .iter()
                .map(|(name, id)| (name.clone(), self.boundary_value(id)))
                .collect::<BTreeMap<_, _>>()
        };
        json!({"inputs": values(&ports.inputs), "outputs": values(&ports.outputs)})
    }

    fn root_module_ports(&self) -> Value {
        Value::Object(
            self.origins
                .instances
                .iter()
                .filter_map(|(path, instance)| {
                    let id = path.strip_prefix('/')?;
                    (!id.contains('/')).then(|| (id.to_owned(), self.format_ports(&instance.ports)))
                })
                .collect(),
        )
    }

    fn module_scopes(&self) -> Value {
        Value::Object(
            self.origins
                .instances
                .iter()
                .map(|(path, instance)| {
                    let ports = &instance.ports;
                    let boundary: BTreeMap<_, _> = ports
                        .inputs
                        .values()
                        .chain(ports.outputs.values())
                        .map(|id| (&self.origins.nodes[id].1, self.boundary_value(id)))
                        .collect();
                    let mut scope = json!({"boundary":boundary});
                    if path.trim_start_matches('/').contains('/') {
                        scope["ports"] = self.format_ports(ports);
                    }
                    (path.clone(), scope)
                })
                .collect(),
        )
    }

    fn root_sample(&self, native: bool) -> Value {
        if let Some(highlight) = &self.highlight {
            let root = highlight.scopes.get("");
            let mut sample = json!({"values":{}, "register_d":{}});
            if let Some(root) = root {
                sample["values"] = json!(root.values);
            }
            if native {
                sample["fanin"] = root
                    .map(|s| json!({"edges":s.edges,"masks":s.masks}))
                    .unwrap_or_else(|| json!({"edges":[],"masks":{}}));
            }
            return sample;
        }
        let sample = &self.samples[self.selected];
        let format = |node, bits| self.format_sample_value(node, bits);
        let values: BTreeMap<_, _> = self
            .document
            .nodes
            .iter()
            .filter(|n| !native || !self.origins.nodes.contains_key(&n.id))
            .map(|node| (&node.id, format(node, sample.values[&node.id])))
            .collect();
        let mut register_d = BTreeMap::new();
        let mut controls: BTreeMap<&str, BTreeMap<&str, String>> = BTreeMap::new();
        for edge in &self.document.edges {
            let target = self
                .document
                .nodes
                .by_id(&edge.to)
                .expect("validated trace target");
            if target.kind == Kind::Register
                && (!native || !self.origins.nodes.contains_key(&target.id))
            {
                let bits = self.document.edge_value(edge, &sample.values);
                let value = if edge.port == "d" {
                    let d = format(target, bits);
                    register_d.insert(&edge.to, d.clone());
                    d
                } else if self.radix == 16 {
                    format!("0x{bits:X}")
                } else {
                    bits.to_string()
                };
                controls
                    .entry(&edge.to)
                    .or_default()
                    .insert(&edge.port, value);
            }
        }
        let mut register_ports = BTreeMap::new();
        let mut register_scopes = BTreeMap::<&str, BTreeMap<&str, Value>>::new();
        for node in self
            .document
            .nodes
            .iter()
            .filter(|node| node.kind == Kind::Register)
        {
            let scope = self.origins.nodes.get(&node.id);
            if native && scope.is_some() {
                continue;
            }
            let q = sample.values[&node.id];
            let ports = json!({
                "inputs":controls.get(node.id.as_str()),
                "outputs":{"y":format(node,q), "qn":format(node, !q & design_core::mask(node.width))}
            });
            if let Some((path, id)) = scope {
                register_scopes.entry(path).or_default().insert(id, ports);
            } else {
                register_ports.insert(&node.id, ports);
            }
        }
        json!({"values":values,"register_d":register_d,"register_ports":register_ports,"register_scopes":register_scopes})
    }

    fn check_request(&self, workspace: &Workspace, args: &Value) -> Result<(), String> {
        let revision = workspace.revision;
        if args["expected_revision"].as_u64() != Some(revision) || self.revision != revision {
            return Err("Revision conflict; rerun simulation".into());
        }
        if !self.matches_stimulus(workspace.testbench.version) {
            return Err("Stimulus table changed; rerun simulation".into());
        }
        if args["trace_id"].as_str() != Some(&self.id) {
            return Err("Simulation trace replaced".into());
        }
        Ok(())
    }

    fn vcd(&self) -> String {
        use std::fmt::Write;
        let mut out = String::from("$version Logic Architecture Studio $end\n$comment Rust two-state bit-vector samples after each stimulus row. The 1 ns spacing is synthetic. $end\n$timescale 1 ns $end\n$scope module logic $end\n$var wire 1 rst reset $end\n");
        for (index, node) in self.document.nodes.iter().enumerate() {
            writeln!(
                out,
                "$var wire {} s{} n_{} [{}:0] $end",
                node.width,
                index,
                node.name,
                node.width - 1
            )
            .unwrap();
            if node.kind == Kind::Register {
                writeln!(
                    out,
                    "$var wire {} qn{} las_qn_{} [{}:0] $end",
                    node.width,
                    index,
                    node.name,
                    node.width - 1
                )
                .unwrap();
            }
        }
        out.push_str("$upscope $end\n$enddefinitions $end\n");
        for (cycle, sample) in self.samples.iter().enumerate() {
            writeln!(out, "#{cycle}").unwrap();
            if cycle == 0 {
                out.push_str("$dumpvars\n");
            }
            writeln!(out, "{}rst", u8::from(sample.reset)).unwrap();
            for (index, node) in self.document.nodes.iter().enumerate() {
                let value = sample.values[&node.id];
                if cycle == 0 || self.samples[cycle - 1].values[&node.id] != value {
                    writeln!(
                        out,
                        "b{:0width$b} s{}",
                        value,
                        index,
                        width = usize::from(node.width)
                    )
                    .unwrap();
                    if node.kind == Kind::Register {
                        writeln!(
                            out,
                            "b{:0width$b} qn{index}",
                            !value & design_core::mask(node.width),
                            width = usize::from(node.width)
                        )
                        .unwrap();
                    }
                }
            }
            if cycle == 0 {
                out.push_str("$end\n");
            }
        }
        writeln!(out, "#{}", self.samples.len()).unwrap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn accumulator() -> Workspace {
        let nodes = [
            ("inc", Kind::Input),
            ("sum", Kind::Add),
            ("acc", Kind::Register),
            ("result", Kind::Output),
        ]
        .into_iter()
        .map(|(id, kind)| design_core::Node {
            signed: false,
            config: Default::default(),
            id: id.into(),
            name: id.into(),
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
            ("acc", "result", "a"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (from, to, port))| design_core::Edge {
            source_port: "y".into(),
            id: format!("e{i}"),
            from: from.into(),
            to: to.into(),
            port: port.into(),
        })
        .collect::<Vec<_>>();
        let mut workspace = Workspace::default();
        workspace.document = Arc::new(Document {
            modules: Default::default(),
            name: "accumulator".into(),
            nodes: nodes.into(),
            edges: edges.into(),
        });
        workspace
    }
    fn run(session: &mut Session, workspace: &Workspace) -> Value {
        session.execute(workspace, "simulation.cycles", &json!({"expected_revision":0,"cycles":[{"reset":true,"inputs":{"inc":"3"}},{"reset":false,"inputs":{"inc":"3"}},{"reset":false,"inputs":{"inc":"3"}},{"reset":false,"inputs":{"inc":"3"}},{"reset":true,"inputs":{"inc":"7"}}]})).unwrap()
    }
    #[test]
    fn fanin_separates_settled_values_and_captured_data() {
        let mut session = Session::default();
        let workspace = accumulator();
        let response = run(&mut session, &workspace);
        let query = |session: &mut Session, node, index, pre| {
            session
                .execute(
                    &workspace,
                    "simulation.fanin",
                    &json!({
                        "node": node, "index": index, "pre": pre,
                        "trace_id":response["session"]["id"], "expected_revision":0
                    }),
                )
                .unwrap()
        };
        let output = query(&mut session, "result", 2, false);
        assert_eq!(output["rows"].as_array().unwrap().len(), 2);
        let q = &output["rows"][1];
        assert_eq!(q["value"], "6");
        assert_eq!(q["previous"], "3");
        assert_eq!(q["delta"], "0x5");
        assert_eq!(
            q["origin"],
            json!({"node":"sum","index":2,"pre":true,"via":"e2"})
        );
        let before = query(&mut session, "sum", 2, true);
        assert_eq!(before["rows"][0]["value"], "6");
        assert_eq!(
            query(&mut session, "sum", 2, false)["rows"][0]["value"],
            "1"
        );
        assert_eq!(
            query(&mut session, "acc", 0, false)["rows"][0]["origin"],
            Value::Null
        );
    }
    #[test]
    fn highlighted_cone_stops_at_q_and_follows_only_the_captured_d_wire() {
        let mut session = Session::default();
        let ws = accumulator();
        let initial = run(&mut session, &ws);
        let mut args = json!({"node":"result","index":2,"pre":false,"select_sample":true,
            "cursor_index":4,"trace_id":initial["session"]["id"],"expected_revision":0});
        let mut mark = |args: &Value| session.execute(&ws, "simulation.highlight_fanin", args);
        let result = mark(&args).unwrap();
        let scope = &result["session"]["annotation"]["highlight"]["scopes"][""];
        assert_eq!(scope["edges"], json!(["e3"]));
        assert_eq!(scope["masks"], json!({"result":"0x5","acc":"0x5"}));
        assert!(mark(&args).is_err()); // stale cursor
        args["cursor_index"] = json!(2);
        args["node"] = json!("sum");
        args["pre"] = json!(true);
        args["via"] = json!("e3");
        assert!(mark(&args).is_err());
        args["via"] = json!("e2");
        let result = mark(&args).unwrap();
        let scope = &result["session"]["annotation"]["highlight"]["scopes"][""];
        assert_eq!(scope["values"]["sum"], "6");
        assert_eq!(scope["edges"], json!(["e2", "e0", "e1"]));
        assert!(scope["masks"]["inc"].is_null());
        args["index"] = json!(4); // reset prevents capture
        assert!(mark(&args).is_err());
        args["node"] = Value::Null;
        let cleared = mark(&args).unwrap();
        assert!(cleared["session"]["annotation"]["highlight"].is_null());
        assert_eq!(cleared["session"]["annotation"]["values"]["sum"], "1");
        assert_eq!(ws.revision, 0);
    }

    #[test]
    fn selected_mux_cone_keeps_the_control_and_only_the_driving_branch() {
        let mut ws = Workspace::default();
        Arc::make_mut(&mut ws.testbench).rows = design_core::testbench::Testbench::import_csv(
            &ws.document,
            "reset,in.a,in.b,in.op\n0,6,3,0\n0,6,3,1\n0,6,3,2\n0,6,3,3\n",
        )
        .unwrap();
        let mut session = Session::default();
        let run = session
            .execute(
                &ws,
                "simulation.testbench",
                &json!({"expected_revision":0,"expected_version":ws.testbench.version}),
            )
            .unwrap();
        let mut args = json!({"expected_revision":0,"trace_id":run["session"]["id"],"cursor_index":3,"node":"result","index":3});
        let set =
            |s: &mut Session, mode: &str| {
                s.execute(&ws,"simulation.set_fanin_mode",&json!({
            "expected_revision":0,"trace_id":args["trace_id"],"cursor_index":3,"mode":mode
        }))
            };
        let structural = session
            .execute(&ws, "simulation.highlight_fanin", &args)
            .unwrap();
        let edges = |r: &Value| {
            r["session"]["annotation"]["highlight"]["scopes"][""]["edges"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(edges(&structural), ws.document.edges.len());
        let selected = set(&mut session, "selected").unwrap();
        assert_eq!(edges(&selected), 5);
        assert!(set(&mut session, "bad").is_err());
        assert_eq!(
            edges(&set(&mut session, "structural").unwrap()),
            ws.document.edges.len()
        );
        set(&mut session, "selected").unwrap();
        for (index, (gate, port, output)) in [
            ("add", "d0", "9"),
            ("bit_and", "d1", "2"),
            ("bit_xor", "d2", "5"),
            ("bit_xor", "d2", "5"),
        ]
        .into_iter()
        .enumerate()
        {
            args["index"] = json!(index);
            let result = session
                .execute(&ws, "simulation.highlight_fanin", &args)
                .unwrap();
            let root = &result["session"]["annotation"]["highlight"]["scopes"][""];
            assert_eq!(root["values"]["result"], output);
            assert_eq!(root["edges"].as_array().unwrap().len(), 5);
            for edge in [
                "select_result".into(),
                "op_select".into(),
                format!("{gate}_select"),
                format!("a_{gate}"),
                format!("b_{gate}"),
            ] {
                assert!(root["edges"].as_array().unwrap().contains(&json!(edge)));
            }
            let read = session.execute(&ws, "simulation.fanin", &args).unwrap();
            let mux = read["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "select")
                .unwrap();
            assert_eq!(mux["mux_choice"], json!({"selector":index,"port":port}));
        }
        let hex = session
            .execute(
                &ws,
                "simulation.select",
                &json!({
                    "expected_revision":0,"trace_id":args["trace_id"],"index":3,"radix":16
                }),
            )
            .unwrap();
        assert_eq!(edges(&hex), 5);
        assert_eq!(
            hex["session"]["annotation"]["values"]["result"],
            "0x00000005"
        );
    }

    #[test]
    fn nested_mux_uses_the_selector_at_the_inspected_clock_phase() {
        let mut ws = Workspace::default();
        let mut doc = (*ws.document).clone();
        let mut reg = doc.node("op").unwrap().clone();
        reg.kind = Kind::Register;
        reg.id = "ctrl".into();
        reg.name = "control".into();
        doc.nodes.push(reg);
        let wire = doc.edges.iter_mut().find(|e| e.port == "sel").unwrap();
        let mut d = wire.clone();
        d.id = "op_ctrl".into();
        d.to = "ctrl".into();
        d.port = "d".into();
        wire.from = "ctrl".into();
        doc.edges.push(d);
        let (doc, inner) = doc.group_module(&["select".into()], "Choice").unwrap();
        let (doc, outer) = doc
            .group_module(std::slice::from_ref(&inner), "Wrapper")
            .unwrap();
        ws.document = Arc::new(doc);
        let mut session = Session::default();
        let run = session
            .execute(
                &ws,
                "simulation.cycles",
                &json!({"expected_revision":0,"cycles":[
                    {"reset":true,"inputs":{"a":"6","b":"3","op":"0"}},
                    {"reset":false,"inputs":{"a":"6","b":"3","op":"3"}}
                ]}),
            )
            .unwrap();
        let mut args = json!({"expected_revision":0,"trace_id":run["session"]["id"],"index":1,"cursor_index":1,"mode":"selected","node":"result"});
        session
            .execute(&ws, "simulation.set_fanin_mode", &args)
            .unwrap();
        for (pre, selector, port, value) in [(true, 0, "d0", "9"), (false, 3, "d2", "5")] {
            args["pre"] = json!(pre);
            let result = session
                .execute(&ws, "simulation.highlight_fanin", &args)
                .unwrap();
            let scope = &result["session"]["annotation"]["highlight"]["scopes"]
                [format!("/{outer}/{inner}")];
            assert_eq!(scope["values"]["select"], value);
            let read = session.execute(&ws, "simulation.fanin", &args).unwrap();
            let mux = read["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| !row["mux_choice"].is_null())
                .unwrap();
            assert_eq!(mux["mux_choice"], json!({"selector":selector,"port":port}));
            assert!(scope["edges"].as_array().unwrap().iter().all(|id| {
                let edge = ws.document.modules["Choice"]
                    .edges
                    .by_id(id.as_str().unwrap())
                    .unwrap();
                edge.to != "select" || edge.port == "sel" || edge.port == port
            }));
        }
    }

    #[test]
    fn nested_instance_overlays_keep_local_ids_and_independent_values() {
        let mut ws = Workspace::default();
        let (inner, child) = ws.document.group_module(&["add".into()], "Adder").unwrap();
        let (outer, left) = inner
            .group_module(std::slice::from_ref(&child), "Wrapper")
            .unwrap();
        let (mut doc, right) = outer.instantiate_module("Wrapper", 1800., 40.).unwrap();
        let drivers: Vec<_> = doc.edges.iter().filter(|e| e.to == left).cloned().collect();
        for mut edge in drivers {
            edge.id = format!("extra_{}", edge.id);
            edge.to = right.clone();
            edge.from = "a".into();
            doc.edges.push(edge);
        }
        let output = doc
            .edges
            .iter_mut()
            .find(|e| e.to == "select" && e.port == "d1")
            .unwrap();
        output.from = right.clone();
        output.source_port = "out0".into();
        doc.nodes.iter_mut().find(|n| n.id == right).unwrap().name = "second".into();
        ws.document = Arc::new(doc);
        let mut session = Session::default();
        Arc::make_mut(&mut ws.testbench).rows = design_core::testbench::Testbench::import_csv(
            &ws.document,
            "reset,in.a,in.b,in.op\n0,1,2,0\n0,3,2,0\n",
        )
        .unwrap();
        let result = session
            .execute(
                &ws,
                "simulation.testbench",
                &json!({
                    "expected_revision": 0, "expected_version": ws.testbench.version
                }),
            )
            .unwrap();
        let ports = &result["session"]["annotation"]["module_ports"];
        assert_eq!(ports[&left]["outputs"], json!({"out0":"5"}));
        assert_eq!(ports[&right]["outputs"], json!({"out0":"6"}));
        assert_eq!(ports[&left]["inputs"], json!({"in0":"3","in1":"2"}));
        let module_scopes = &result["session"]["annotation"]["module_scopes"];
        let left_child = format!("/{left}/{child}");
        let right_child = format!("/{right}/{child}");
        assert_eq!(
            module_scopes[&left_child]["ports"]["outputs"],
            json!({"out0":"5"})
        );
        assert_eq!(
            module_scopes[&right_child]["ports"]["outputs"],
            json!({"out0":"6"})
        );
        assert_eq!(
            module_scopes[&right_child]["boundary"],
            json!({"in0":"3","in1":"3","out0":"6"})
        );
        let native = session.native_annotation(0, ws.testbench.version);
        assert_eq!(
            native["module_ports"][&right]["outputs"],
            json!({"out0":"6"})
        );
        assert!(native.get("module_scopes").is_none());
        assert!(session
            .native_annotation(0, ws.testbench.version + 1)
            .get("module_ports")
            .is_none());
        let args = json!({"expected_revision":0,"trace_id":result["session"]["id"],
            "node":"result","index":1,"cursor_index":1});
        let result = session
            .execute(&ws, "simulation.highlight_fanin", &args)
            .unwrap();
        let scopes = &result["session"]["annotation"]["highlight"]["scopes"];
        let first = &scopes[format!("/{left}/{child}")];
        let second = &scopes[format!("/{right}/{child}")];
        assert_eq!(first["definition"], "Adder");
        assert_eq!(first["edges"], second["edges"]);
        assert_eq!(first["values"]["add"], "5");
        assert_eq!(second["values"]["add"], "6");
        assert_eq!(first["masks"]["add"], "0x6");
        assert_eq!(second["masks"]["add"], "0x4");
        assert_eq!(second["display_path"], format!("/second/{child}"));
        assert!(session.native_annotation(0, ws.testbench.version)["values"]
            .get("add")
            .is_none());
        let hex = session
            .execute(
                &ws,
                "simulation.select",
                &json!({"expected_revision":0,
            "trace_id":args["trace_id"],"index":1,"radix":16}),
            )
            .unwrap();
        assert_eq!(
            hex["session"]["annotation"]["module_ports"][&right]["outputs"],
            json!({"out0":"0x00000006"})
        );
        assert_eq!(
            hex["session"]["annotation"]["module_scopes"][&right_child]["boundary"]["out0"],
            "0x00000006"
        );
        assert_eq!(
            hex["session"]["annotation"]["highlight"]["scopes"][format!("/{left}/{child}")]
                ["values"]["add"],
            "0x00000005"
        );
    }

    #[test]
    fn signed_feedback_trace_formats_d_q_results_and_negative_expectations() {
        let mut w = accumulator();
        w.document = Arc::new(w.document.set_signed("acc", true).unwrap());
        assert!(w.document.nodes.iter().all(|n| n.signed));
        assert!(w.document.rtl().unwrap().contains("reg signed [2:0] n_acc"));
        Arc::make_mut(&mut w.testbench).rows = design_core::testbench::Testbench::import_csv(
            &w.document,
            "cycle,reset,in.inc,expect.result\n1,1,-3,0\n2,0,-3,-3\n3,0,-3,2\n4,1,-3,0\n",
        )
        .unwrap();
        let mut session = Session::default();
        let result = session
            .execute(
                &w,
                "simulation.testbench",
                &json!({"expected_revision":0,"expected_version":0}),
            )
            .unwrap();
        assert_eq!(result["session"]["checks"]["passed"], 4);
        let selected=session.execute(&w,"simulation.select",&json!({"expected_revision":0,"trace_id":result["session"]["id"],"index":1,"radix":10})).unwrap();
        assert_eq!(selected["session"]["annotation"]["values"]["acc"], "-3");
        assert_eq!(selected["session"]["annotation"]["register_d"]["acc"], "2");
        assert_eq!(selected["session"]["samples"][1]["registers"]["acc"], "-3");
    }

    #[test]
    fn typed_annotations_and_results_are_signed_while_vcd_retains_bits() {
        let project: Value =
            serde_json::from_str(include_str!("../../../examples/extension-nodes.json")).unwrap();
        let mut workspace = Workspace::default();
        workspace.document = Arc::new(serde_json::from_value(project["document"].clone()).unwrap());
        workspace.document = Arc::new(workspace.document.set_signed("signed_bits", true).unwrap());
        let mut session = Session::default();
        let result = session
            .execute(
                &workspace,
                "simulation.evaluate",
                &json!({"inputs":{"data":"8"}}),
            )
            .unwrap();
        assert_eq!(result["outputs"]["sign_out"], "-8");
        assert_eq!(
            result["session"]["annotation"]["values"]["signed_bits"],
            "-8"
        );
        assert_eq!(result["session"]["annotation"]["values"]["zero"], "8");
        assert_eq!(result["session"]["annotation"]["values"]["sign_out"], "-8");
        let id = result["session"]["id"].clone();
        let hex = session
            .execute(
                &workspace,
                "simulation.select",
                &json!({"expected_revision":0,"trace_id":id,"index":0,"radix":16}),
            )
            .unwrap();
        assert_eq!(
            hex["session"]["annotation"]["values"]["signed_bits"],
            "0xF8"
        );
        let vcd = session
            .execute(
                &workspace,
                "simulation.vcd",
                &json!({"expected_revision":0,"trace_id":id}),
            )
            .unwrap();
        assert!(vcd["source"].as_str().unwrap().contains("b11111000"));
        assert!(!vcd["source"].as_str().unwrap().contains("b-"));
        for n in Arc::make_mut(&mut workspace.document).nodes.iter_mut() {
            n.width = 64;
            match &mut n.config {
                design_core::NodeConfig::ZeroExtend { input_width }
                | design_core::NodeConfig::SignExtend { input_width } => *input_width = 64,
                _ => {}
            }
        }
        let mut session = Session::default();
        let result = session
            .execute(
                &workspace,
                "simulation.evaluate",
                &json!({"inputs":{"data":"0x8000000000000000"}}),
            )
            .unwrap();
        assert_eq!(
            result["session"]["annotation"]["values"]["signed_bits"],
            "-9223372036854775808"
        );
    }

    #[test]
    fn changing_stimuli_invalidates_trace_actions_until_rerun() {
        let mut ws = accumulator();
        let mut session = Session::default();
        Arc::make_mut(&mut ws.testbench).rows = design_core::testbench::Testbench::import_csv(
            &ws.document,
            "reset,in.inc,expect.result\n1,1,0\n0,1,1\n",
        )
        .unwrap();
        let run_table = |session: &mut Session, ws: &Workspace| {
            session
                .execute(
                    ws,
                    "simulation.testbench",
                    &json!({"expected_revision":0,"expected_version":ws.testbench.version}),
                )
                .unwrap()
        };
        let first = run_table(&mut session, &ws);
        let args = json!({"expected_revision":0,"trace_id":first["session"]["id"],
            "cursor_index":1,"index":1,"node":"result","radix":16,"mode":"selected"});
        session
            .execute(&ws, "simulation.highlight_fanin", &args)
            .unwrap();
        ws.dispatch(
            "testbench.import_csv",
            json!({"expected_revision":0,"expected_version":0,
                   "source":"reset,in.inc,expect.result\n1,1,0\n0,3,3\n"}),
            "gui",
        )
        .unwrap();
        let stale = session
            .execute(&ws, "simulation.state", &json!({}))
            .unwrap();
        assert_eq!(stale["session"]["samples"], first["session"]["samples"]);
        assert!(stale["session"]["annotation"].is_null());
        assert_eq!(
            session.native_annotation(0, ws.testbench.version)["values"],
            json!({})
        );
        for method in [
            "simulation.select",
            "simulation.fanin",
            "simulation.highlight_fanin",
            "simulation.set_fanin_mode",
            "simulation.vcd",
        ] {
            let err = session.execute(&ws, method, &args).unwrap_err();
            assert!(err.contains("Stimulus table changed"), "{method}: {err}");
        }
        let fresh = run_table(&mut session, &ws);
        assert_eq!(fresh["session"]["annotation"]["values"]["result"], "3");
        assert_eq!(fresh["session"]["checks"]["passed"], 2);
        let manual = run(&mut session, &ws);
        Arc::make_mut(&mut ws.testbench).version += 1;
        let state = session
            .execute(&ws, "simulation.state", &json!({}))
            .unwrap();
        assert_eq!(
            state["session"]["annotation"],
            manual["session"]["annotation"]
        );
    }

    #[test]
    fn shared_selection_uses_post_edge_values_and_rejects_stale_results() {
        let mut workspace = accumulator();
        let mut session = Session::default();
        let first = run(&mut session, &workspace);
        let selection =
            json!({"expected_revision":0,"trace_id":first["session"]["id"],"index":2,"radix":16});
        let result = session
            .execute(&workspace, "simulation.select", &selection)
            .unwrap();
        assert_eq!(result["session"]["annotation"]["values"]["acc"], "0x6");
        assert_eq!(result["session"]["annotation"]["values"]["sum"], "0x1");
        assert_eq!(result["session"]["annotation"]["register_d"]["acc"], "0x1");
        assert!(result["session"]["samples"][0].get("values").is_none());
        assert_eq!(
            session
                .execute(
                    &workspace,
                    "simulation.state",
                    &json!({"cursor":result["cursor"]})
                )
                .unwrap()["changed"],
            false
        );
        // A second window reads the same selection without owning or replaying cycles.
        assert_eq!(
            session
                .execute(&workspace, "simulation.state", &json!({}))
                .unwrap()["session"]["selected"],
            2
        );
        workspace.revision += 1;
        let stale = session
            .execute(
                &workspace,
                "simulation.state",
                &json!({"cursor":result["cursor"]}),
            )
            .unwrap();
        assert_eq!(stale["changed"], true);
        assert!(stale["session"]["annotation"].is_null());
        assert!(session
            .execute(&workspace, "simulation.select", &selection)
            .is_err());
        assert!(session
            .execute(
                &workspace,
                "simulation.vcd",
                &json!({"expected_revision":1,"trace_id":first["session"]["id"]})
            )
            .is_err());
    }
    #[test]
    fn invalid_inputs_keep_previous_trace_and_replacement_guards_selection() {
        let workspace = accumulator();
        let mut session = Session::default();
        let first = run(&mut session, &workspace);
        assert!(session
            .execute(
                &workspace,
                "simulation.cycles",
                &json!({"expected_revision":0,"cycles":[{"reset":true,"inputs":{"inc":"8"}}]})
            )
            .unwrap_err()
            .contains("unsigned 3-bit"));
        assert_eq!(
            session
                .execute(
                    &workspace,
                    "simulation.state",
                    &json!({"cursor":first["cursor"]})
                )
                .unwrap()["changed"],
            false
        );
        run(&mut session, &workspace);
        assert!(session.execute(&workspace, "simulation.select", &json!({"expected_revision":0,"trace_id":first["session"]["id"],"index":0,"radix":10})).is_err());
    }
    #[test]
    fn vcd_contains_all_nodes_wrap_reset_and_exact_64_bit_values() {
        let workspace = accumulator();
        let mut session = Session::default();
        let first = run(&mut session, &workspace);
        let exported = session
            .execute(
                &workspace,
                "simulation.vcd",
                &json!({"expected_revision":0,"trace_id":first["session"]["id"]}),
            )
            .unwrap();
        let source = exported["source"].as_str().unwrap();
        assert!(source.contains("$var wire 3 s2 n_acc [2:0] $end"));
        assert!(source.contains("$var wire 3 qn2 las_qn_acc [2:0] $end"));
        assert!(source.contains("#3\n0rst\nb100 s1\nb001 s2\nb110 qn2\nb001 s3"));
        assert!(source.contains("#4\n1rst\nb111 s0\nb111 s1\nb000 s2\nb111 qn2\nb000 s3"));
        assert!(source.ends_with("#5\n"));
        let mut workspace = Workspace::default();
        for n in &mut Arc::make_mut(&mut workspace.document).nodes {
            if n.width == 32 {
                n.width = 64;
            }
        }
        let result = session
            .execute(
                &workspace,
                "simulation.evaluate",
                &json!({"inputs":{"a":"18446744073709551615","b":"0","op":"0"}}),
            )
            .unwrap();
        assert_eq!(
            result["session"]["annotation"]["values"]["result"],
            "18446744073709551615"
        );
        assert!(session
            .trace
            .as_ref()
            .unwrap()
            .vcd()
            .contains(&format!("b{} ", "1".repeat(64))));
    }
}
