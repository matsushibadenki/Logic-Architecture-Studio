mod evaluation;
mod hdl_names;
mod rtl_import;
pub use evaluation::{describe_unknown, mux_data_port, LogicValue, SignalSample};
mod preferences;
pub mod testbench;
mod topology;
pub use preferences::{default_node_colors, parse_node_color, AppearanceTheme};
pub mod entities;
pub mod model;
pub mod modules;
pub mod protocol;
pub use model::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

fn preview_entities<T>(before: &entities::Entities<T>, after: &entities::Entities<T>) -> Vec<Value>
where
    T: entities::Entity + Clone + PartialEq + Serialize,
{
    if let Some(changed) = after.changed(before) {
        return changed
            .into_iter()
            .map(|(new, old)| json!({"id":new.id(),"before":old,"after":new}))
            .collect();
    }
    let mut result = Vec::new();
    for old in before.iter() {
        let new = after.by_id(old.id());
        if new != Some(old) {
            result.push(json!({"id":old.id(),"before":old,"after":new}));
        }
    }
    for new in after.iter() {
        if before.by_id(new.id()).is_none() {
            result.push(json!({"id":new.id(),"before":null,"after":new}));
        }
    }
    result
}

fn preview_changes(before: &Document, after: &Document, revision: u64, label: &str) -> Value {
    let modules = before
        .modules
        .keys()
        .chain(after.modules.keys())
        .collect::<std::collections::BTreeSet<_>>();
    let empty_nodes = entities::Entities::from(Vec::new());
    let empty_edges = entities::Entities::from(Vec::new());
    let modules: Vec<_> = modules.into_iter().filter_map(|name| {
        let old = before.modules.get(name);
        let new = after.modules.get(name);
        if old == new {
            return None;
        }
        Some(json!({
            "name": name,
            "status": if old.is_none() { "added" } else if new.is_none() { "removed" } else { "modified" },
            "width_parameter": (old.and_then(|m| m.width_parameter) != new.and_then(|m| m.width_parameter))
                .then(|| json!({"before":old.and_then(|m| m.width_parameter), "after":new.and_then(|m| m.width_parameter)})),
            "nodes": preview_entities(old.map_or(&empty_nodes, |m| &m.nodes), new.map_or(&empty_nodes, |m| &m.nodes)),
            "edges": preview_entities(old.map_or(&empty_edges, |m| &m.edges), new.map_or(&empty_edges, |m| &m.edges)),
        }))
    }).collect();
    json!({
        "revision": revision, "label": label,
        "nodes": preview_entities(&before.nodes, &after.nodes),
        "edges": preview_entities(&before.edges, &after.edges),
        "modules": modules,
        "document_name": (before.name != after.name).then(|| json!({"before":before.name, "after":after.name})),
        "diagnostics": after.diagnostics(),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    AddNode {
        node: Node,
    },
    RemoveNode {
        id: String,
    },
    SetModuleWidth {
        id: String,
        width: Option<u8>,
    },
    UpdateNode {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        kind: Option<Kind>,
        #[serde(skip_serializing_if = "Option::is_none")]
        width: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        signed: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        config: Option<NodeConfig>,
        #[serde(skip_serializing_if = "Option::is_none")]
        x: Option<f32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        y: Option<f32>,
    },
    Connect {
        edge: Edge,
    },
    Disconnect {
        id: String,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub expected_revision: u64,
    pub label: String,
    pub operations: Vec<Operation>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub revision: u64,
    pub label: String,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored_by_undo: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestVector {
    pub inputs: BTreeMap<String, String>,
    pub expected: BTreeMap<String, String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputMismatch {
    pub signal: String,
    pub expected: String,
    pub actual: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorFailure {
    pub vector: usize,
    pub outputs: Vec<OutputMismatch>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestReport {
    pub revision: u64,
    pub passed: usize,
    pub total: usize,
    pub failures: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failure_details: Vec<VectorFailure>,
    pub engine: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub document: Arc<Document>,
    pub report: Option<TestReport>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Experiment {
    pub id: String,
    pub name: String,
    pub base_revision: u64,
    pub candidates: Vec<Candidate>,
}
#[derive(Debug, Clone, Default)]
struct HistoryCache(Option<(Vec<usize>, Vec<usize>)>);
// A recomputable byte-count cache is not part of workspace semantics.
impl PartialEq for HistoryCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
fn encoded_size(value: &impl Serialize) -> usize {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Counter(0);
    if serde_json::to_writer(&mut count, value).is_err() {
        usize::MAX / 1024
    } else {
        count.0
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RevisionSnapshot {
    revision: u64,
    document: Arc<Document>,
    #[serde(skip)]
    encoded_bytes: usize,
}

impl RevisionSnapshot {
    fn new(revision: u64, document: &Arc<Document>) -> Self {
        Self {
            revision,
            document: document.clone(),
            encoded_bytes: document.encoded_len(),
        }
    }
}

impl PartialEq for RevisionSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision && self.document == other.document
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub schema: u32,
    pub revision: u64,
    pub document: Arc<Document>,
    pub history: Vec<Revision>,
    pub undo: Vec<Arc<Document>>,
    pub redo: Vec<Arc<Document>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision_snapshots: Option<Vec<RevisionSnapshot>>,
    pub report: Option<TestReport>,
    pub experiments: Vec<Experiment>,
    pub selected: Option<String>,
    #[serde(default)]
    pub selection: Vec<String>,
    pub locale: String,
    #[serde(default = "default_node_colors")]
    pub node_colors: BTreeMap<String, String>,
    #[serde(default)]
    pub gate_symbols: bool,
    #[serde(default)]
    pub hide_gate_frames: bool,
    #[serde(default)]
    pub theme: AppearanceTheme,
    pub panels: BTreeMap<String, String>,
    #[serde(default)]
    pub testbench: Arc<testbench::Testbench>,
    #[serde(skip)]
    history_cache: HistoryCache,
}
impl Default for Workspace {
    fn default() -> Self {
        Self {
            schema: 1,
            revision: 0,
            document: Arc::new(Document::demo()),
            history: vec![],
            undo: vec![],
            redo: vec![],
            revision_snapshots: None,
            report: None,
            experiments: vec![],
            selected: Some("add".into()),
            selection: vec!["add".into()],
            locale: "ja".into(),
            node_colors: default_node_colors(),
            gate_symbols: false,
            hide_gate_frames: false,
            theme: AppearanceTheme::Dark,
            history_cache: HistoryCache::default(),
            testbench: Arc::default(),
            panels: BTreeMap::new(),
        }
    }
}
fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| e.to_string())
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    v[k].as_str().ok_or_else(|| format!("Missing string: {k}"))
}
fn revision(v: &Value) -> Result<u64, String> {
    v["expected_revision"]
        .as_u64()
        .ok_or("expected_revision is required".into())
}
pub fn apply(document: &Document, operations: &[Operation]) -> Result<Document, String> {
    let next = apply_operations(document, operations)?;
    next.validate(false)?;
    Ok(next)
}

// Hierarchical HDL imports validate the assembled document after all scopes are edited.
fn apply_operations(document: &Document, operations: &[Operation]) -> Result<Document, String> {
    if operations.is_empty() || operations.len() > 512 {
        return Err("Patch needs 1–512 operations".into());
    }
    let mut next = document.clone();
    for operation in operations {
        match operation {
            Operation::AddNode { node } => next.nodes.push(node.clone()),
            Operation::RemoveNode { id } => {
                next.node(id)?;
                next.nodes.retain(|n| n.id != *id);
                next.edges.retain(|e| e.from != *id && e.to != *id);
            }
            Operation::SetModuleWidth { id, width } => next.set_instance_width(id, *width)?,
            Operation::UpdateNode {
                id,
                name,
                kind,
                width,
                signed,
                config,
                x,
                y,
            } => {
                let n = next
                    .nodes
                    .iter_mut()
                    .find(|n| n.id == *id)
                    .ok_or("Unknown node")?;
                if let Some(v) = name {
                    n.name = v.clone();
                }
                if let Some(v) = kind {
                    n.kind = v.clone();
                }
                if let Some(v) = signed {
                    n.signed = *v;
                }
                if let Some(v) = config {
                    n.config = v.clone();
                }
                if let Some(v) = width {
                    n.width = *v;
                }
                if let Some(v) = x {
                    n.x = *v;
                }
                if let Some(v) = y {
                    n.y = *v;
                }
            }
            Operation::Connect { edge } => next.edges.push(edge.clone()),
            Operation::Disconnect { id } => {
                if !next.edges.iter().any(|e| e.id == *id) {
                    return Err("Unknown connection".into());
                }
                next.edges.retain(|e| e.id != *id);
            }
        }
    }
    Ok(next)
}
impl Patch {
    fn only_moves_nodes(&self) -> bool {
        !self.operations.is_empty() && self.operations.iter().all(|op| matches!(op,
            Operation::UpdateNode { name: None, kind: None, width: None, signed: None, config: None, x, y, .. }
            if x.is_some() || y.is_some()
        ))
    }
}

pub fn is_position_patch(args: &Value) -> bool {
    serde_json::from_value::<Patch>(args.clone()).is_ok_and(|p| p.only_moves_nodes())
}
fn apply_positions(document: &Document, operations: &[Operation]) -> Result<Document, String> {
    if operations.is_empty() || operations.len() > 512 {
        return Err("Patch needs 1–512 operations".into());
    }
    let mut next = document.clone();
    for op in operations {
        let Operation::UpdateNode {
            id,
            name: None,
            kind: None,
            width: None,
            signed: None,
            config: None,
            x,
            y,
        } = op
        else {
            return Err("Position-only patch required".into());
        };
        if x.iter().chain(y).any(|&value| !valid_coordinate(value)) {
            return Err("Invalid coordinates".into());
        }
        next.nodes.update(id, |node| {
            if let Some(x) = x {
                node.x = *x;
            }
            if let Some(y) = y {
                node.y = *y;
            }
        })?;
    }
    Ok(next)
}
impl Workspace {
    pub fn selected_nodes(&self) -> Vec<String> {
        if self.selection.is_empty() {
            self.selected.iter().cloned().collect()
        } else {
            self.selection.clone()
        }
    }
    pub fn snapshot(&self) -> Value {
        json!({"document":self.document,"revision":self.revision,"history":self.history,"can_undo":!self.undo.is_empty(),"can_redo":!self.redo.is_empty(),"report":self.report,"experiments":self.experiments,"selected":self.selected,"selection":self.selected_nodes(),"locale":self.locale,"gate_symbols":self.gate_symbols,"hide_gate_frames":self.hide_gate_frames,"theme":self.theme,"node_colors":self.node_colors,"testbench":self.testbench,"panels":self.panels,"diagnostics":self.document.diagnostics()})
    }
    pub fn verification_result(&self) -> Value {
        let status = match &self.report {
            None => "not_run",
            Some(report) if report.revision == self.revision => "current",
            Some(_) => "stale",
        };
        json!({"revision":self.revision,"status":status,"report":self.report})
    }

    fn check_revision(&self, r: u64) -> Result<(), String> {
        if r != self.revision {
            Err(format!(
                "Revision conflict: expected {r}, current {}. Refresh before retrying.",
                self.revision
            ))
        } else {
            Ok(())
        }
    }
    pub fn revision_changes_since(&self, args: &Value) -> Result<Value, String> {
        let since = args["since_revision"]
            .as_u64()
            .ok_or("Missing since_revision")?;
        let first = self
            .history
            .partition_point(|event| event.revision <= since);
        let events = &self.history[first..];
        let contiguous = since <= self.revision
            && u64::try_from(events.len()).ok() == Some(self.revision - since)
            && events
                .iter()
                .enumerate()
                .all(|(index, event)| event.revision == since + index as u64 + 1);
        let changes: Vec<_> = (if contiguous { events } else { &[] })
            .iter()
            .map(|event| json!({"revision":event.revision,"label":event.label,"actor":event.actor}))
            .collect();
        Ok(json!({
            "revision": self.revision,
            "resync_required": !contiguous,
            "changes": changes,
        }))
    }

    // Older checkpoints did not identify individual Undo snapshots. Only
    // recover entries whose chronological position can be established.
    fn legacy_revision_snapshots(&self) -> Vec<RevisionSnapshot> {
        let mut snapshots = Vec::new();
        let mut undo = self.undo.iter().rev();
        let mut expected = self.revision;
        for event in self.history.iter().rev() {
            if event.revision != expected || expected == 0 {
                break;
            }
            if event.label == "design.undo" && event.restored_by_undo != Some(false) {
                if expected == self.revision {
                    if let Some(document) = self.redo.last() {
                        snapshots.push(RevisionSnapshot::new(expected - 1, document));
                    }
                }
                break;
            }
            if event.label == "design.redo" {
                if expected == self.revision {
                    if let Some(document) = undo.next() {
                        snapshots.push(RevisionSnapshot::new(expected - 1, document));
                    }
                }
                break;
            }
            let Some(document) = undo.next() else { break };
            expected -= 1;
            snapshots.push(RevisionSnapshot::new(expected, document));
        }
        snapshots.reverse();
        snapshots
    }

    fn archived_revisions(&self) -> std::borrow::Cow<'_, [RevisionSnapshot]> {
        match &self.revision_snapshots {
            Some(entries) => std::borrow::Cow::Borrowed(entries),
            None => std::borrow::Cow::Owned(self.legacy_revision_snapshots()),
        }
    }

    fn retain_current_revision(&mut self) {
        if self.revision_snapshots.is_none() {
            self.revision_snapshots = Some(self.legacy_revision_snapshots());
        }
        let snapshots = self.revision_snapshots.as_mut().unwrap();
        snapshots.push(RevisionSnapshot::new(self.revision, &self.document));
        let mut bytes = 0usize;
        let count = snapshots
            .iter_mut()
            .rev()
            .take(100)
            .map(|entry| {
                if entry.encoded_bytes == 0 {
                    entry.encoded_bytes = entry.document.encoded_len();
                }
                bytes = bytes.saturating_add(entry.encoded_bytes);
                bytes
            })
            .take_while(|bytes| *bytes <= 16 * 1024 * 1024)
            .count();
        snapshots.drain(..snapshots.len() - count);
    }

    pub fn revision_snapshot_list(&self) -> Value {
        let past = self.archived_revisions();
        let revisions: Vec<_> = std::iter::once(self.revision)
            .chain(past.iter().rev().map(|entry| entry.revision))
            .map(|revision| {
                let label = self
                    .history
                    .iter()
                    .find(|event| event.revision == revision)
                    .map(|event| event.label.as_str());
                json!({"revision": revision, "label": label})
            })
            .collect();
        json!({"revision": self.revision, "snapshots": revisions})
    }

    fn record(&mut self, label: String, actor: &str, restored_by_undo: bool) {
        self.revision += 1;
        self.history.push(Revision {
            revision: self.revision,
            label,
            actor: actor.into(),
            restored_by_undo: Some(restored_by_undo),
        });
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|id| self.document.node(id).is_err())
        {
            self.selected = None;
        }
        self.selection.retain(|id| self.document.node(id).is_ok());
        if self.selected.is_none() {
            self.selected = self.selection.first().cloned();
        }
    }
    pub fn init_history_budget(&mut self) {
        self.history_cache.0 = Some((
            self.undo.iter().map(|doc| doc.encoded_len()).collect(),
            self.redo.iter().map(|doc| doc.encoded_len()).collect(),
        ));
    }
    fn take_history_budget(&mut self) -> (Vec<usize>, Vec<usize>) {
        if self
            .history_cache
            .0
            .as_ref()
            .is_none_or(|(u, r)| u.len() != self.undo.len() || r.len() != self.redo.len())
        {
            self.init_history_budget();
        }
        self.history_cache.0.take().unwrap()
    }
    fn trim_history(&mut self, mut sizes: (Vec<usize>, Vec<usize>)) {
        while self.undo.len() + self.redo.len() > 100
            || 7 + sizes.0.iter().chain(&sizes.1).sum::<usize>()
                + sizes.0.len().saturating_sub(1)
                + sizes.1.len().saturating_sub(1)
                > 16 * 1024 * 1024
        {
            if !self.undo.is_empty() {
                self.undo.remove(0);
                sizes.0.remove(0);
            } else if !self.redo.is_empty() {
                self.redo.remove(0);
                sizes.1.remove(0);
            } else {
                break;
            }
        }
        self.history_cache.0 = Some(sizes);
    }
    pub fn limit_history(&mut self) {
        // Public callers may have edited the public vectors directly.
        self.init_history_budget();
        let sizes = self.take_history_budget();
        self.trim_history(sizes);
    }
    fn commit(&mut self, doc: impl Into<Arc<Document>>, label: String, actor: &str) {
        self.retain_current_revision();
        let mut sizes = self.take_history_budget();
        sizes.0.push(self.document.encoded_len());
        sizes.1.clear();
        self.undo.push(self.document.clone());
        self.redo.clear();
        self.trim_history(sizes);
        self.document = doc.into();
        self.record(label, actor, false);
    }
    fn reply(&self, compact: bool) -> Value {
        if compact {
            json!({"revision":self.revision,"committed":true})
        } else {
            self.snapshot()
        }
    }
    pub fn dispatch_view(
        &mut self,
        method: &str,
        args: Value,
        actor: &str,
    ) -> Result<Value, String> {
        self.dispatch_inner(method, args, actor, true)
    }
    pub fn dispatch(&mut self, method: &str, args: Value, actor: &str) -> Result<Value, String> {
        self.dispatch_inner(method, args, actor, false)
    }
    fn dispatch_inner(
        &mut self,
        method: &str,
        args: Value,
        actor: &str,
        compact: bool,
    ) -> Result<Value, String> {
        match method {
            "module.export_snippet" => {
                Ok(json!({"source":self.document.export_snippet(field(&args, "name")?)?}))
            }
            "module.import_snippet" => {
                self.check_revision(revision(&args)?)?;
                let next = self.document.import_snippet(field(&args, "source")?)?;
                if next.modules.len() != self.document.modules.len() {
                    self.commit(next, "Import circuit snippet".into(), actor);
                }
                Ok(self.reply(compact))
            }
            "module.group" => {
                self.check_revision(revision(&args)?)?;
                let ids: Vec<String> = parse(args["ids"].clone())?;
                let (doc, id) = self.document.group_module(&ids, field(&args, "name")?)?;
                self.commit(doc, "Create module".into(), actor);
                self.selected = Some(id.clone());
                self.selection = vec![id];
                Ok(self.reply(compact))
            }
            "module.set_width_parameter" => {
                self.check_revision(revision(&args)?)?;
                let name = field(&args, "definition")?;
                let width: Option<u8> = parse(args["width"].clone())?;
                let mut next = (*self.document).clone();
                let definition = next
                    .modules
                    .get_mut(name)
                    .ok_or("Unknown module definition")?;
                if definition.width_parameter != width {
                    Arc::make_mut(definition).width_parameter = width;
                    next.validate(false)?;
                    self.commit(next, format!("Set WIDTH for {name}"), actor);
                }
                Ok(self.reply(compact))
            }
            "module.instance_graph" => {
                self.check_revision(revision(&args)?)?;
                let path: Vec<String> = parse(args["path"].clone())?;
                if path.len() > 16 {
                    return Err("Module nesting exceeds 16 levels".into());
                }
                Ok(json!(self.document.instance_graph(&path)?))
            }
            "module.explode" => {
                self.check_revision(revision(&args)?)?;
                let (doc, ids) = self.document.explode_module(field(&args, "id")?)?;
                self.commit(doc, "Expand module".into(), actor);
                self.selected = ids.first().cloned();
                self.selection = ids;
                Ok(self.reply(compact))
            }
            "module.instantiate" => {
                self.check_revision(revision(&args)?)?;
                let x = args["x"].as_f64().ok_or("Missing x")? as f32;
                let y = args["y"].as_f64().ok_or("Missing y")? as f32;
                let (doc, id) = self
                    .document
                    .instantiate_module(field(&args, "name")?, x, y)?;
                self.commit(doc, "Instantiate module".into(), actor);
                self.selected = Some(id.clone());
                self.selection = vec![id];
                Ok(self.reply(compact))
            }
            "project.inspect" | "design.get_ir" => Ok(self.snapshot()),
            "project.export" => Ok(json!({"schema":1,"document":self.document})),
            "project.import" => {
                self.check_revision(revision(&args)?)?;
                let project = &args["project"];
                if project["schema"].as_u64() != Some(1) {
                    return Err("Unsupported project schema".into());
                }
                let document: Document = parse(project["document"].clone())?;
                document.validate(false)?;
                self.commit(document, "Import project".into(), actor);
                Ok(self.reply(compact))
            }
            "module.edit" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Edit {
                    expected_revision: u64,
                    definition: String,
                    operations: Vec<Operation>,
                }
                let edit: Edit = parse(args)?;
                self.check_revision(edit.expected_revision)?;
                let graph = self.document.definition_graph(&edit.definition)?;
                let ports = self.document.modules[&edit.definition].ports();
                let graph = apply(&graph, &edit.operations)?;
                let changed = ModuleDefinition {
                    width_parameter: self.document.modules[&edit.definition].width_parameter,
                    nodes: graph.nodes,
                    edges: graph.edges,
                };
                if changed.ports() != ports {
                    return Err(
                        "Module port names, widths, signedness and order must stay fixed".into(),
                    );
                }
                let mut next = (*self.document).clone();
                next.modules
                    .insert(edit.definition.clone(), Arc::new(changed));
                next.validate(false)?;
                self.commit(next, format!("Edit module {}", edit.definition), actor);
                Ok(self.reply(compact))
            }
            "design.propose_patch" | "design.apply_patch" => {
                let mut args = args;
                let compact_preview = method == "design.propose_patch"
                    && args
                        .as_object_mut()
                        .and_then(|object| object.remove("compact"))
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false);
                let patch: Patch = parse(args)?;
                self.check_revision(patch.expected_revision)?;
                if patch.label.len() > 160 {
                    return Err("Patch label too long".into());
                }
                let next = if patch.only_moves_nodes() {
                    apply_positions(&self.document, &patch.operations)?
                } else {
                    apply(&self.document, &patch.operations)?
                };
                if compact_preview {
                    let mut preview =
                        preview_changes(&self.document, &next, self.revision, &patch.label);
                    preview["valid"] = json!(true);
                    return Ok(preview);
                }
                if method == "design.propose_patch" {
                    return Ok(
                        json!({"valid":true,"patch":patch,"before":self.document,"after":next,"diagnostics":next.diagnostics()}),
                    );
                }
                self.commit(next, patch.label, actor);
                Ok(self.reply(compact))
            }
            "design.undo" | "design.redo" => {
                self.check_revision(revision(&args)?)?;
                if method == "design.undo" && self.undo.is_empty() {
                    return Err("Nothing to undo".into());
                }
                if method == "design.redo" && self.redo.is_empty() {
                    return Err("Nothing to redo".into());
                }
                self.retain_current_revision();
                let mut sizes = self.take_history_budget();
                if method == "design.undo" {
                    let previous = self.undo.pop().ok_or("Nothing to undo")?;
                    sizes.0.pop();
                    sizes.1.push(self.document.encoded_len());
                    self.redo.push(self.document.clone());
                    self.document = previous;
                } else {
                    let next = self.redo.pop().ok_or("Nothing to redo")?;
                    sizes.1.pop();
                    sizes.0.push(self.document.encoded_len());
                    self.undo.push(self.document.clone());
                    self.document = next;
                }
                self.trim_history(sizes);
                self.record(method.into(), actor, method == "design.undo");
                Ok(self.reply(compact))
            }
            "design.set_signed" => {
                self.check_revision(revision(&args)?)?;
                let signed = args["signed"].as_bool().ok_or("Missing signed Boolean")?;
                let doc = self.document.set_signed(field(&args, "id")?, signed)?;
                self.commit(doc, "Change connected signal type".into(), actor);
                Ok(self.reply(compact))
            }
            "layout.auto_arrange" => {
                self.check_revision(revision(&args)?)?;
                let doc = self.document.auto_arranged()?;
                self.commit(doc, "layout.auto_arrange".into(), actor);
                Ok(self.reply(compact))
            }
            "view.focus_module" => {
                let id = field(&args, "id")?;
                self.document.node(id)?;
                self.selected = Some(id.into());
                self.selection = vec![id.into()];
                Ok(self.reply(compact))
            }
            "view.select_nodes" => {
                self.check_revision(revision(&args)?)?;
                let mut ids: Vec<String> = parse(args["ids"].clone())?;
                if ids.len() > 512 {
                    return Err("Select at most 512 nodes".into());
                }
                ids.sort();
                if ids.windows(2).any(|pair| pair[0] == pair[1]) {
                    return Err("Duplicate selection ID".into());
                }
                for id in &ids {
                    self.document.node(id)?;
                }
                self.selected = ids.first().cloned();
                self.selection = ids;
                Ok(self.reply(compact))
            }
            "view.preferences" => {
                // Validate every field before publishing any preference changes.
                let locale = args
                    .get("locale")
                    .map(|v| v.as_str().ok_or("Invalid locale"))
                    .transpose()?;
                if locale.is_some_and(|v| !["en", "ja", "zh"].contains(&v)) {
                    return Err("Unknown locale".into());
                }
                let panel = args
                    .get("panel")
                    .map(|v| v.as_str().ok_or("Invalid panel"))
                    .transpose()?;
                let position = if let Some(panel) = panel {
                    if !["inspector", "results", "library"].contains(&panel) {
                        return Err("Unknown panel".into());
                    }
                    let position = field(&args, "position")?;
                    if !["left", "right", "bottom", "floating", "hidden"].contains(&position) {
                        return Err("Unknown panel position".into());
                    }
                    Some(position)
                } else {
                    None
                };
                let theme: Option<AppearanceTheme> =
                    args.get("theme").map(|v| parse(v.clone())).transpose()?;
                let hide_gate_frames = args
                    .get("hide_gate_frames")
                    .map(|v| v.as_bool().ok_or("Invalid hide_gate_frames"))
                    .transpose()?;
                let gate_symbols = args
                    .get("gate_symbols")
                    .map(|v| v.as_bool().ok_or("Invalid gate_symbols"))
                    .transpose()?;
                let reset = args
                    .get("reset_colors")
                    .map(|v| v.as_bool().ok_or("Invalid reset_colors"))
                    .transpose()?
                    .unwrap_or(false);
                let defaults = default_node_colors();
                let mut colors = if reset {
                    defaults.clone()
                } else {
                    self.node_colors.clone()
                };
                if let Some(changes) = args.get("node_colors") {
                    let changes: BTreeMap<String, Option<String>> = parse(changes.clone())?;
                    for (kind, color) in changes {
                        let default = defaults.get(&kind).ok_or("Unknown node kind")?;
                        if let Some(color) = color {
                            if parse_node_color(&color).is_none() {
                                return Err("Color must be #RRGGBB".into());
                            }
                            colors.insert(kind, color.to_ascii_lowercase());
                        } else {
                            colors.insert(kind, default.clone());
                        }
                    }
                }
                if let Some(locale) = locale {
                    self.locale = locale.into();
                }
                if let (Some(panel), Some(position)) = (panel, position) {
                    self.panels.insert(panel.into(), position.into());
                }
                self.node_colors = colors;
                if let Some(hidden) = hide_gate_frames {
                    self.hide_gate_frames = hidden;
                }
                if let Some(theme) = theme {
                    self.theme = theme;
                }
                if let Some(value) = gate_symbols {
                    self.gate_symbols = value;
                }
                Ok(self.reply(compact))
            }
            "testbench.set" | "testbench.import_csv" => {
                self.check_revision(
                    args["expected_revision"]
                        .as_u64()
                        .ok_or("Missing revision")?,
                )?;
                if args["expected_version"].as_u64() != Some(self.testbench.version) {
                    return Err(
                        "Stimulus table changed in another window; reload before saving".into(),
                    );
                }
                let rows = if method == "testbench.import_csv" {
                    testbench::Testbench::import_csv(&self.document, field(&args, "source")?)?
                } else {
                    parse(args["rows"].clone())?
                };
                testbench::Testbench::validate_rows(&self.document, &rows)?;
                self.testbench = Arc::new(testbench::Testbench {
                    version: self
                        .testbench
                        .version
                        .checked_add(1)
                        .ok_or("Stimulus version overflow")?,
                    rows,
                });
                Ok(json!({"version":self.testbench.version,"committed":true}))
            }
            "testbench.export_csv" => {
                self.check_revision(
                    args["expected_revision"]
                        .as_u64()
                        .ok_or("Missing revision")?,
                )?;
                if args["expected_version"].as_u64() != Some(self.testbench.version) {
                    return Err("Stimulus table changed; reload before exporting".into());
                }
                Ok(json!({"source":self.testbench.export_csv(&self.document)?}))
            }
            "rtl.apply_import" => {
                self.check_revision(revision(&args)?)?;
                let document = rtl_import::resolve(self, &args)?;
                if document != *self.document {
                    self.commit(document, "HDL sync".into(), actor);
                }
                Ok(self.reply(compact))
            }
            "rtl.preview_import" => {
                self.check_revision(revision(&args)?)?;
                rtl_import::preview_request(self, &args)
            }
            "rtl.generate" => Ok(
                json!({"revision":self.revision,"language":"Verilog-2005","source":self.document.rtl()?}),
            ),
            "simulation.cycles" => {
                if args["expected_revision"].as_u64() != Some(self.revision) {
                    return Err("Revision conflict".into());
                }
                let cycles: Vec<CycleInput> = parse(args["cycles"].clone())?;
                Ok(
                    json!({"revision": self.revision, "samples": self.document.simulate_cycles(&cycles)?}),
                )
            }
            "simulation.evaluate" => {
                let strings: BTreeMap<String, String> = parse(args["inputs"].clone())?;
                let inputs = self.document.parse_signals(&strings, Kind::Input)?;
                let output = self.document.evaluate(&inputs)?;
                Ok(
                    json!({"revision":self.revision,"outputs":self.document.format_outputs(&output)}),
                )
            }
            "verify.get_result" => Ok(self.verification_result()),
            "verify.run_tests" => {
                if let Some(expected) = args.get("expected_revision") {
                    self.check_revision(expected.as_u64().ok_or("Invalid expected_revision")?)?;
                }
                let vectors = if args["vectors"].is_null() {
                    alu_vectors(&self.document)?
                } else {
                    parse(args["vectors"].clone())?
                };
                let report = verify(&self.document, self.revision, &vectors)?;
                self.report = Some(report.clone());
                Ok(json!(report))
            }
            "revision.changes_since" => self.revision_changes_since(&args),
            "revision.list_snapshots" => Ok(self.revision_snapshot_list()),
            "revision.diff" => {
                if args.get("expected_revision").is_some() {
                    self.check_revision(revision(&args)?)?;
                }
                let (from, to) = match (args.get("from_revision"), args.get("to_revision")) {
                    (Some(from), Some(to)) => (
                        from.as_u64().ok_or("Invalid from_revision")?,
                        to.as_u64().ok_or("Invalid to_revision")?,
                    ),
                    (None, None) => (self.revision.saturating_sub(1), self.revision),
                    _ => return Err("Specify both from_revision and to_revision".into()),
                };
                let archived = self.archived_revisions();
                let find = |revision| {
                    if revision == self.revision {
                        Some(self.document.as_ref())
                    } else {
                        archived
                            .iter()
                            .find(|entry| entry.revision == revision)
                            .map(|entry| entry.document.as_ref())
                    }
                };
                let pair = if self.revision == 0 && args.get("from_revision").is_none() {
                    None
                } else {
                    find(from).zip(find(to))
                };
                if args["compact"] == true {
                    let Some((before, after)) = pair else {
                        return Ok(json!({"available":false,"revision":self.revision}));
                    };
                    let label = self
                        .history
                        .iter()
                        .find(|event| event.revision == to)
                        .map_or("", |event| event.label.as_str());
                    let mut preview = preview_changes(before, after, to, label);
                    preview["available"] = json!(true);
                    preview["from_revision"] = json!(from);
                    return Ok(preview);
                }
                let (before, after) = pair.ok_or("Revision snapshot unavailable")?;
                Ok(json!({"before":before,"after":after,"revision":to}))
            }
            "experiment.create" => {
                self.check_revision(revision(&args)?)?;
                if self.experiments.len() >= 20 {
                    return Err("Experiment limit (20) reached".into());
                }
                let name = field(&args, "name")?.to_string();
                if name.len() > 120 {
                    return Err("Name too long".into());
                }
                let variants = args["variants"].as_array().ok_or("variants is required")?;
                if variants.is_empty() || variants.len() > 8 {
                    return Err("Use 1–8 candidates".into());
                }
                let id = format!("exp_{}", self.experiments.len() + 1);
                let mut candidates = vec![];
                for (i, v) in variants.iter().enumerate() {
                    let ops: Vec<Operation> = parse(v["operations"].clone())?;
                    let document = if ops.is_empty() {
                        self.document.clone()
                    } else {
                        Arc::new(apply(&self.document, &ops)?)
                    };
                    candidates.push(Candidate {
                        id: format!("candidate_{i}"),
                        name: field(v, "name")?.into(),
                        document,
                        report: None,
                    });
                }
                self.experiments.push(Experiment {
                    id: id.clone(),
                    name,
                    base_revision: self.revision,
                    candidates,
                });
                Ok(json!({"id":id}))
            }
            "experiment.run" => {
                let id = field(&args, "id")?;
                let exp = self
                    .experiments
                    .iter_mut()
                    .find(|e| e.id == id)
                    .ok_or("Unknown experiment")?;
                let vectors = if args["vectors"].is_null() {
                    alu_vectors(&exp.candidates[0].document)?
                } else {
                    parse(args["vectors"].clone())?
                };
                let reports = exp
                    .candidates
                    .iter()
                    .map(|candidate| verify(&candidate.document, exp.base_revision, &vectors))
                    .collect::<Result<Vec<_>, _>>()?;
                for (candidate, report) in exp.candidates.iter_mut().zip(reports) {
                    candidate.report = Some(report);
                }
                Ok(json!(exp))
            }
            "experiment.compare" | "experiment.get_status" => {
                let id = field(&args, "id")?;
                let exp = self
                    .experiments
                    .iter()
                    .find(|e| e.id == id)
                    .ok_or("Unknown experiment")?;
                Ok(json!(exp))
            }
            "experiment.adopt" => {
                self.check_revision(revision(&args)?)?;
                let exp = self
                    .experiments
                    .iter()
                    .find(|e| e.id == args["id"])
                    .ok_or("Unknown experiment")?;
                if exp.base_revision != self.revision {
                    return Err("Experiment is stale; rebase before adoption".into());
                }
                let c = exp
                    .candidates
                    .iter()
                    .find(|c| c.id == args["candidate_id"])
                    .ok_or("Unknown candidate")?;
                if !c
                    .report
                    .as_ref()
                    .is_some_and(|r| r.passed == r.total && r.total > 0)
                {
                    return Err("Only passing candidates can be adopted".into());
                }
                self.commit(c.document.clone(), format!("Adopt {}", c.name), actor);
                Ok(self.reply(compact))
            }
            _ => Err(format!("Unsupported command: {method}")),
        }
    }
}
/// Parse an unsigned signal value without losing 64-bit integer precision.
pub fn number(s: &str) -> Result<u64, String> {
    if let Some(s) = s.strip_prefix("0x") {
        u64::from_str_radix(s, 16)
    } else {
        s.parse()
    }
    .map_err(|_| "Expected unsigned 64-bit decimal or hexadecimal string".into())
}
pub fn alu_width(doc: &Document) -> Result<u8, String> {
    doc.require_combinational()?;
    let a = doc
        .nodes
        .iter()
        .find(|n| n.name == "a" && n.kind == Kind::Input)
        .ok_or("Provide explicit test vectors for this design")?;
    let b = doc
        .nodes
        .iter()
        .find(|n| n.name == "b" && n.kind == Kind::Input)
        .ok_or("Provide explicit test vectors for this design")?;
    if doc.nodes.iter().any(|n| n.signed) {
        return Err("Provide explicit vectors for signed designs".into());
    }
    if a.width != b.width
        || !doc
            .nodes
            .iter()
            .any(|n| n.name == "op" && n.kind == Kind::Input && n.width == 2)
        || !doc
            .nodes
            .iter()
            .any(|n| n.name == "result" && n.kind == Kind::Output && n.width == a.width)
        || doc.nodes.iter().filter(|n| n.kind == Kind::Input).count() != 3
    {
        return Err(
            "Built-in ALU contract requires a, b, op → result; supply vectors for other circuits"
                .into(),
        );
    }
    Ok(a.width)
}

pub fn alu_vectors(doc: &Document) -> Result<Vec<TestVector>, String> {
    let width = alu_width(doc)?;
    let max = mask(width);
    let values = [0, 1, max, max >> 1];
    let mut pairs = vec![];
    for x in values {
        for y in values {
            pairs.push((x, y));
        }
    }
    let mut seed = 0x4c41535f524e475fu64;
    for _ in 0..64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let x = seed & max;
        seed = seed.rotate_left(19) ^ 0x9e3779b97f4a7c15;
        pairs.push((x, seed & max));
    }
    let mut vectors = vec![];
    for (x, y) in pairs {
        for op in 0..4 {
            let result = match op {
                0 => x.wrapping_add(y) & max,
                1 => x & y,
                _ => x ^ y,
            };
            vectors.push(TestVector {
                inputs: BTreeMap::from([
                    ("a".into(), x.to_string()),
                    ("b".into(), y.to_string()),
                    ("op".into(), op.to_string()),
                ]),
                expected: BTreeMap::from([("result".into(), result.to_string())]),
            });
        }
    }
    Ok(vectors)
}
pub fn verify(doc: &Document, rev: u64, vectors: &[TestVector]) -> Result<TestReport, String> {
    verify_with_samples(doc, rev, vectors, |_, _, _| Ok(()))
}

/// Evaluate independent vectors and visit their parsed input bits and actual
/// output bits in vector order. A visitor error aborts the suite. Callers that
/// publish samples must wait for the complete report before doing so.
pub fn verify_with_samples(
    doc: &Document,
    rev: u64,
    vectors: &[TestVector],
    mut visit: impl FnMut(usize, &BTreeMap<String, u64>, BTreeMap<String, u64>) -> Result<(), String>,
) -> Result<TestReport, String> {
    if doc.has_modules() {
        doc.validate(true)?;
        return verify_with_samples(&doc.flatten()?, rev, vectors, visit);
    }
    let plan = evaluation::EvaluationPlan::combinational(doc)?;
    if vectors.is_empty() || vectors.len() > 4096 {
        return Err("Use 1–4096 test vectors".into());
    }
    let inputs = doc.signal_ports(Kind::Input);
    let outputs = doc.signal_ports(Kind::Output);
    let mut packed = (vectors.len() >= 64).then(|| plan.packed());
    let mut failures = vec![];
    let mut failure_details = vec![];
    let mut passed = 0;
    for (batch, chunk) in vectors.chunks(64).enumerate() {
        let mut parsed = Vec::with_capacity(chunk.len());
        let mut expectations = Vec::with_capacity(chunk.len());
        for vector in chunk {
            if vector
                .expected
                .keys()
                .map(String::as_str)
                .ne(outputs.keys().copied())
            {
                return Err("Every output needs an expected value".into());
            }
            parsed.push(model::parse_port_values(&inputs, &vector.inputs)?);
            expectations.push(model::parse_port_values(&outputs, &vector.expected)?);
        }
        let actual = match &mut packed {
            Some(plan) => plan.outputs(&parsed)?,
            None => parsed
                .iter()
                .map(|values| plan.outputs(values))
                .collect::<Result<_, _>>()?,
        };
        for (lane, (expected, actual)) in expectations.iter().zip(actual).enumerate() {
            let i = batch * 64 + lane;
            if &actual == expected {
                passed += 1;
            } else if failures.len() < 20 {
                let mut mismatches = Vec::new();
                for (signal, expected_bits) in expected {
                    let actual_bits = actual[signal];
                    if *expected_bits != actual_bits {
                        let port = outputs[signal.as_str()];
                        mismatches.push(OutputMismatch {
                            signal: signal.clone(),
                            expected: port.decimal(*expected_bits),
                            actual: port.decimal(actual_bits),
                        });
                    }
                }
                failure_details.push(VectorFailure {
                    vector: i,
                    outputs: mismatches,
                });
                failures.push(format!("Vector {i}: expected {expected:?}, got {actual:?}"));
            }
            visit(i, &parsed[lane], actual)?;
        }
    }
    Ok(TestReport {
        revision: rev,
        passed,
        total: vectors.len(),
        failures,
        failure_details,
        engine: "Rust behavioral evaluator • ALU contract / supplied vectors (not formal proof)"
            .into(),
    })
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod bit_nodes_tests;

#[cfg(test)]
mod extension_tests;

#[cfg(test)]
mod signed_tests;
