//! Merge generated HDL statements into their owning schematic definitions.
use super::{
    apply_operations, preview_changes, Document, Kind, ModuleDefinition, Operation, Workspace,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

fn lines(source: &str) -> Vec<&str> {
    let mut lines: Vec<_> = source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let declaration = |s: &str| s.starts_with("wire ") || s.starts_with("reg ");
    for group in lines.chunk_by_mut(|a, b| declaration(a) == declaration(b)) {
        if declaration(group[0]) {
            group.sort_unstable();
        }
    }
    lines
}

// Only generated single-line statements are matched.
fn statement_key(line: &str) -> Option<&str> {
    let mut words = line.split_ascii_whitespace();
    match words.next()? {
        "always" => line.split_once("<=")?.0.split_ascii_whitespace().last(),
        "assign" => words.next(),
        module if module.starts_with("las_def_") || module.starts_with("las_width_") => {
            words.next()
        }
        _ => None,
    }
}

fn operands<'a>(mut pattern: &str, mut text: &'a str) -> Option<BTreeMap<String, &'a str>> {
    let mut ports = BTreeMap::new();
    while let Some((literal, rest)) = pattern.split_once("@!") {
        text = text.strip_prefix(literal)?;
        let (port, suffix) = rest.split_once("!@")?;
        let len = text
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let (source, remainder) = text.split_at(len);
        if source.is_empty()
            || ports
                .insert(port.to_string(), source)
                .is_some_and(|old| old != source)
        {
            return None;
        }
        pattern = suffix;
        text = remainder;
    }
    (text == pattern).then_some(ports)
}

fn module_operations(
    doc: &Document,
    baseline: &[&str],
    edited: &[&str],
) -> Result<(usize, Vec<Operation>), String> {
    let order: Vec<_> = doc
        .order()?
        .into_iter()
        .filter(|id| doc.node(id).is_ok_and(|n| n.kind != Kind::Input))
        .collect();
    let end = baseline.len() - 1;
    let start = end - order.len();
    if baseline.len() != edited.len()
        || baseline[..start] != edited[..start]
        || edited[end] != "endmodule"
    {
        return Err("Only existing logic statements can be changed".into());
    }
    let mut statements = BTreeMap::new();
    for line in &edited[start..end] {
        let key = statement_key(line).ok_or("Expected a generated logic statement")?;
        if statements.insert(key, *line).is_some() {
            return Err(format!("Duplicate HDL destination: {key}"));
        }
    }

    let mut sources = BTreeMap::new();
    for n in &doc.nodes {
        for (port, _, _) in n.outputs() {
            let name = if n.kind == Kind::Module || (n.kind == Kind::Register && port == "qn") {
                super::model::module_output_signal(n, port)
            } else {
                format!("n_{}", n.name)
            };
            sources.insert(name, (n.id.as_str(), port));
        }
    }
    let drivers = doc.drivers();
    let mut operations = Vec::new();
    for (id, before) in order.iter().zip(&baseline[start..end]) {
        let key = statement_key(before).ok_or("Invalid generated RTL")?;
        let after = *statements
            .get(key)
            .ok_or_else(|| format!("Missing HDL destination: {key}"))?;
        if *before == after {
            continue;
        }
        let n = doc.node(id)?;
        let binary = [Kind::Add, Kind::Sub, Kind::And, Kind::Or, Kind::Xor];
        let kinds = if binary.contains(&n.kind) {
            &binary[..]
        } else {
            std::slice::from_ref(&n.kind)
        };
        let mut matched = None;
        for kind in kinds {
            let pattern = Document::rtl_statement(
                n,
                kind,
                &format!("n_{}", n.name),
                before.contains(".las_clk(las_clk)"),
                |port| {
                    if n.kind == Kind::Register && !drivers.contains_key(&(id.as_str(), port)) {
                        return super::model::register_control_default(port)
                            .expect("register control")
                            .to_owned();
                    }
                    format!("@!{port}!@")
                },
            )?;
            if let Some(ports) = operands(pattern.trim(), after) {
                matched = Some((kind, ports));
                break;
            }
        }
        let (kind, ports) = matched.ok_or_else(|| format!("Unsupported expression for {key}"))?;
        if *kind != n.kind {
            operations.push(Operation::UpdateNode {
                id: id.clone(),
                kind: Some(kind.clone()),
                name: None,
                width: None,
                signed: None,
                config: None,
                x: None,
                y: None,
            });
        }
        for (port, source) in ports {
            let &(from, source_port) = sources
                .get(source)
                .ok_or_else(|| format!("Unknown source {source} for {key}.{port}"))?;
            let old = drivers[&(id.as_str(), port.as_str())];
            if old.from != from || old.source_port != source_port {
                let mut edge = old.clone();
                edge.from = from.into();
                edge.source_port = source_port.into();
                operations.push(Operation::Disconnect {
                    id: edge.id.clone(),
                });
                operations.push(Operation::Connect { edge });
            }
        }
    }
    Ok((start, operations))
}

pub(super) struct Import {
    pub document: Document,
    changes: usize,
    top: Vec<Operation>,
}

fn merge(doc: &Document, source: &str) -> Result<Import, String> {
    let original = doc.rtl()?;
    let baseline = lines(&original);
    let edited = lines(source);
    let modules = |line: &&str| *line == "endmodule";
    let mut input = edited.split_inclusive(modules);
    let mut next = doc.clone();
    let mut changes = 0;
    let mut top = Vec::new();
    let mut bodies = Vec::new();
    let mut blocks = baseline.split_inclusive(modules).peekable();
    let mut offset = 0;
    while let Some(block) = blocks.next() {
        let supplied = input.next().ok_or("Missing HDL module")?;
        if block.len() != supplied.len() {
            return Err("Module interfaces and statement counts must stay fixed".into());
        }
        if block != supplied {
            let definition = if blocks.peek().is_none() {
                None
            } else {
                let name = block
                    .iter()
                    .find_map(|line| {
                        line.strip_prefix("module las_def_")
                            .and_then(|name| name.strip_suffix(" ("))
                    })
                    .ok_or("Width-specialized HDL bodies must be edited in the shared module definition")?;
                Some(name)
            };
            let graph = match definition {
                Some(name) => next.definition_graph(name)?,
                None => next.clone(),
            };
            let (start, operations) = module_operations(&graph, block, supplied)
                .map_err(|error| format!("{}: {error}", graph.name))?;
            bodies.push(offset + start..offset + block.len() - 1);
            changes += operations.len();
            if changes > 512 {
                return Err("HDL sync exceeds 512 patch operations".into());
            }
            if !operations.is_empty() {
                let changed = apply_operations(&graph, &operations)?;
                if let Some(name) = definition {
                    let updated = ModuleDefinition {
                        width_parameter: doc.modules[name].width_parameter,
                        nodes: changed.nodes,
                        edges: changed.edges,
                    };
                    if updated.ports() != doc.modules[name].ports() {
                        return Err(format!("Interface changed: {name}"));
                    }
                    next.modules.insert(name.into(), Arc::new(updated));
                } else {
                    next = changed;
                    top = operations;
                }
            }
        }
        offset += block.len();
    }
    if input.next().is_some() {
        return Err("Unexpected HDL module or trailing text".into());
    }
    let regenerated = next.rtl()?;
    let mut actual = lines(&regenerated);
    let mut expected = edited;
    if actual.len() != expected.len() {
        return Err("HDL round-trip length mismatch".into());
    }
    for body in bodies {
        actual[body.clone()].sort_unstable();
        expected[body].sort_unstable();
    }
    if actual != expected {
        return Err("HDL round-trip mismatch".into());
    }
    Ok(Import {
        document: next,
        changes,
        top,
    })
}

enum Review {
    SelectNames(Vec<super::hdl_names::Candidate>),
    Ready(Import),
}

fn review(workspace: &Workspace, args: &Value) -> Result<Review, String> {
    let source = args["source"].as_str().ok_or("Missing HDL source")?;
    let matches: Vec<super::hdl_names::Match> = match args.get("matches") {
        Some(value) => serde_json::from_value(value.clone()).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let prepared = super::hdl_names::prepare(&workspace.document, source, &matches)?;
    if prepared.candidates.len() != matches.len() {
        return Ok(Review::SelectNames(prepared.candidates));
    }
    let mut import = merge(&prepared.document, &prepared.source)?;
    import.changes += matches.len();
    if import.changes > 512 {
        return Err("HDL sync exceeds 512 patch operations".into());
    }
    Ok(Review::Ready(import))
}

pub(super) fn resolve(workspace: &Workspace, args: &Value) -> Result<Document, String> {
    match review(workspace, args)? {
        Review::Ready(import) => Ok(import.document),
        Review::SelectNames(_) => Err("Select all HDL name matches".into()),
    }
}

#[cfg(test)]
fn preview(workspace: &Workspace, source: &str) -> Result<Value, String> {
    preview_request(workspace, &json!({"source":source}))
}

pub(super) fn preview_request(workspace: &Workspace, args: &Value) -> Result<Value, String> {
    let import = match review(workspace, args)? {
        Review::SelectNames(candidates) => return Ok(json!({"candidates":candidates})),
        Review::Ready(import) => import,
    };
    let label = "HDL sync";
    // The legacy patch representation can only describe top-level operations.
    let patch = (import.changes == import.top.len()).then(|| {
        json!({
            "expected_revision":workspace.revision, "operations":import.top,"label":label
        })
    });
    let mut diff = preview_changes(
        &workspace.document,
        &import.document,
        workspace.revision,
        label,
    );
    if let Some(modules) = diff["modules"]
        .as_array_mut()
        .filter(|modules| !modules.is_empty())
    {
        let mut counts = BTreeMap::<&str, usize>::new();
        let mut scopes = vec![&import.document.nodes];
        while let Some(nodes) = scopes.pop() {
            for node in nodes {
                if let super::NodeConfig::Module { definition, .. } = &node.config {
                    *counts.entry(definition.as_str()).or_default() += 1;
                    scopes.push(&import.document.modules[definition].nodes);
                }
            }
        }
        for module in modules {
            module["instances"] = json!(counts[module["name"].as_str().unwrap()]);
        }
    }
    Ok(json!({"preview":diff,"change_count":import.changes,"patch":patch}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambiguous_renames_require_individual_matches_and_preserve_identity() {
        let mut ws = Workspace::default();
        let original = ws.document.clone();
        let rtl = original.rtl().unwrap();
        let edited = rtl
            .replace("n_add", "n_sum_local")
            .replace("n_bit_xor", "n_logic_local");
        let mut args = json!({"source":edited,"expected_revision":0});
        let shown = ws
            .dispatch("rtl.preview_import", args.clone(), "gui")
            .unwrap();
        let candidates = shown["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 2);
        for c in candidates {
            assert_eq!(c["options"], json!(["logic_local", "sum_local"]));
        }
        assert!(ws
            .dispatch("rtl.apply_import", args.clone(), "gui")
            .is_err());
        let matches: Vec<_> = candidates
            .iter()
            .map(|c| {
                json!({"scope":c["scope"],"id":c["id"],
            "name": if c["old"] == "add" { "sum_local" } else { "logic_local" }})
            })
            .collect();
        args["matches"] = json!(matches);
        let mut duplicate = args.clone();
        duplicate["matches"][1]["name"] = matches[0]["name"].clone();
        assert!(ws.dispatch("rtl.apply_import", duplicate, "gui").is_err());
        assert_eq!(ws.document, original);
        let shown = ws
            .dispatch("rtl.preview_import", args.clone(), "gui")
            .unwrap();
        assert_eq!(shown["change_count"], 2);
        assert_eq!(shown["preview"]["nodes"].as_array().unwrap().len(), 2);
        assert!(shown["preview"]["edges"].as_array().unwrap().is_empty());
        ws.dispatch("rtl.apply_import", args.clone(), "gui")
            .unwrap();
        assert_eq!(ws.document.rtl().unwrap(), edited);
        assert_eq!(ws.document.edges, original.edges);
        for (before, after) in original.nodes.iter().zip(ws.document.nodes.iter()) {
            assert_eq!(
                (&before.id, before.x, before.y),
                (&after.id, after.x, after.y)
            );
        }
        assert!(ws.dispatch("rtl.apply_import", args, "gui").is_err());
        ws.dispatch("design.undo", json!({"expected_revision":1}), "gui")
            .unwrap();
        assert_eq!(ws.document, original);
        assert!(preview(&ws, &rtl.replace("n_add", "n_a")).is_err());
        assert!(preview(&ws, &rtl.replace("n_result", "n_output")).is_err());
    }

    #[test]
    fn shared_signal_and_instance_renames_are_scoped_and_validate_output_aliases() {
        let mut ws = Workspace::default();
        let (grouped, id) = ws
            .document
            .group_module(&["add".into(), "bit_xor".into()], "Parts")
            .unwrap();
        ws.document = Arc::new(grouped);
        let original = ws.document.clone();
        let instance = original.node(&id).unwrap();
        let rtl = original.rtl().unwrap();
        let edited = rtl
            .replace(&format!("inst_{} ", instance.name), "inst_unit ")
            .replace("n_bit_xor ", "n_logic_local ")
            .replace("n_bit_xor;", "n_logic_local;");
        let mut args = json!({"source":edited,"expected_revision":0});
        let pending = ws
            .dispatch("rtl.preview_import", args.clone(), "gui")
            .unwrap();
        let candidates = pending["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 2);
        assert_ne!(candidates[0]["scope"], candidates[1]["scope"]);
        let matches: Vec<_> = candidates
            .iter()
            .map(|c| json!({"scope":c["scope"],"id":c["id"],"name":c["options"][0]}))
            .collect();
        args["matches"] = json!(matches);
        let shown = ws
            .dispatch("rtl.preview_import", args.clone(), "gui")
            .unwrap();
        assert_eq!(shown["preview"]["modules"][0]["instances"], 1);
        let alias = super::super::model::module_output_signal(instance, instance.outputs()[0].0);
        let new_alias = super::super::model::named_module_output("unit", instance.outputs()[0].0);
        let mut mixed = args.clone();
        mixed["source"] = json!(edited.replace(&format!("({alias})"), &format!("({new_alias})")));
        assert!(ws.dispatch("rtl.apply_import", mixed, "gui").is_err());
        ws.dispatch("rtl.apply_import", args, "gui").unwrap();
        assert_eq!(ws.document.node(&id).unwrap().name, "unit");
        assert!(ws.document.rtl().unwrap().contains(&new_alias));
        assert_eq!(ws.document.edges, original.edges);
        ws.dispatch("design.undo", json!({"expected_revision":1}), "gui")
            .unwrap();
        assert_eq!(ws.document, original);
    }

    #[test]
    fn nested_shared_hdl_edit_updates_both_instances_atomically() {
        let mut workspace = Workspace::default();
        let (inner, instance) = workspace
            .document
            .group_module(&["add".into()], "Arithmetic")
            .unwrap();
        let (outer, first) = inner.group_module(&[instance], "Wrapper").unwrap();
        let (mut doc, second) = outer.instantiate_module("Wrapper", 1740., 380.).unwrap();
        let connections: Vec<_> = doc
            .edges
            .iter()
            .filter(|edge| edge.to == first)
            .cloned()
            .collect();
        for mut edge in connections {
            edge.id = format!("second_{}", edge.id);
            edge.to = second.clone();
            edge.from = if edge.from == "a" {
                "b".into()
            } else {
                "a".into()
            };
            doc.edges.push(edge);
        }
        let edge = doc
            .edges
            .iter_mut()
            .find(|e| e.to == "select" && e.port == "d1")
            .unwrap();
        edge.from = second;
        edge.source_port = "out0".into();
        workspace.document = Arc::new(doc);
        let original = workspace.document.clone();
        let source = original.rtl().unwrap();
        let edited = source
            .replace(" + ", " - ")
            .replace("n_a ^ n_b", "n_a | n_b");
        let request = json!({"expected_revision":0,"source":edited});
        let shown = workspace
            .dispatch("rtl.preview_import", request.clone(), "gui")
            .unwrap();
        assert_eq!(shown["preview"]["modules"][0]["name"], "Arithmetic");
        assert_eq!(shown["preview"]["nodes"][0]["id"], "bit_xor");
        assert!(shown["patch"].is_null());
        assert_eq!(shown["preview"]["modules"][0]["instances"], 2);
        let invalid =
            json!({"expected_revision":0,"source":edited.replace("output wire","output reg")});
        assert!(workspace
            .dispatch("rtl.apply_import", invalid, "gui")
            .is_err());
        assert_eq!(workspace.document, original);
        workspace
            .dispatch("rtl.apply_import", request.clone(), "gui")
            .unwrap();
        assert_eq!(workspace.revision, 1);
        let output = |sel| {
            workspace
                .document
                .evaluate(&BTreeMap::from([
                    ("a".into(), 9),
                    ("b".into(), 3),
                    ("op".into(), sel),
                ]))
                .unwrap()["result"]
        };
        assert_eq!(output(0), 6);
        assert_eq!(output(1), u64::from(3u32.wrapping_sub(9)));
        assert_eq!(workspace.document.rtl().unwrap(), edited);
        assert_eq!(
            workspace.document.modules["Wrapper"],
            original.modules["Wrapper"]
        );
        assert!(workspace
            .dispatch("rtl.apply_import", request, "gui")
            .is_err());
        workspace
            .dispatch("design.undo", json!({"expected_revision":1}), "gui")
            .unwrap();
        assert_eq!(workspace.document, original);
    }

    #[test]
    fn rewire_changes_only_the_driver_and_round_trips_after_reordering() {
        let mut workspace = Workspace::default();
        let original = workspace.document.clone();
        let rtl = original.rtl().unwrap();
        // A newly introduced dependency moves bit_xor before add in emitted RTL.
        let edit = rtl.replace("n_a + n_b", "n_bit_xor + n_b");
        let result = preview(&workspace, &edit).unwrap();
        let edges = result["preview"]["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0]["id"], "a_add");
        assert_eq!(edges[0]["before"]["from"], "a");
        assert_eq!(edges[0]["after"]["from"], "bit_xor");
        workspace
            .dispatch("design.apply_patch", result["patch"].clone(), "gui")
            .unwrap();
        assert_eq!(workspace.document.nodes, original.nodes);
        assert!(workspace
            .document
            .rtl()
            .unwrap()
            .contains("n_bit_xor + n_b"));
        assert!(workspace
            .dispatch("design.apply_patch", result["patch"].clone(), "gui")
            .is_err());
        workspace
            .dispatch("design.undo", json!({"expected_revision":1}), "gui")
            .unwrap();
        assert_eq!(workspace.document, original);
        for invalid in ["n_op", "n_add", "n_select", "unknown"] {
            assert!(preview(&workspace, &rtl.replace("n_a +", &format!("{invalid} +"))).is_err());
        }
    }

    #[test]
    fn mux_inputs_can_be_swapped_without_touching_the_selector() {
        let workspace = Workspace::default();
        let rtl = workspace.document.rtl().unwrap();
        let edit = rtl
            .replace("? n_add : (", "? n_bit_and : (")
            .replace("? n_bit_and : n_bit_xor", "? n_add : n_bit_xor");
        let preview = preview(&workspace, &edit).unwrap();
        let edges = preview["preview"]["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 2);
        for edge in edges {
            assert_eq!(edge["before"]["port"], edge["after"]["port"]);
            assert_ne!(edge["before"]["from"], edge["after"]["from"]);
        }
    }

    #[test]
    fn shared_output_can_drive_an_existing_top_level_port() {
        let mut workspace = Workspace::default();
        let (grouped, _) = workspace
            .document
            .group_module(&["add".into(), "bit_xor".into()], "Parts")
            .unwrap();
        workspace.document = std::sync::Arc::new(grouped);
        let rtl = workspace.document.rtl().unwrap();
        let instance = workspace
            .document
            .nodes
            .iter()
            .find(|n| n.kind == Kind::Module)
            .unwrap();
        let outputs = instance.outputs();
        assert_eq!(outputs.len(), 2);
        let (port, _, _) = outputs[1];
        let net = super::super::model::module_output_signal(instance, port);
        let edit = rtl.replace(
            "assign n_result = n_select;",
            &format!("assign n_result = {net};"),
        );
        let result = preview(&workspace, &edit).unwrap();
        let edge = &result["preview"]["edges"][0]["after"];
        assert_eq!(edge["from"], instance.id);
        assert_eq!(edge["source_port"], port);
    }

    #[test]
    fn preview_apply_and_undo_operator_edit() {
        let mut workspace = Workspace::default();
        let original = workspace.document.clone();
        let rtl = original.rtl().unwrap();
        let edit = rtl.replace("n_a + n_b", "n_a - n_b");
        assert_ne!(rtl, edit);
        let result = preview(&workspace, &edit).unwrap();
        assert_eq!(result["patch"]["operations"].as_array().unwrap().len(), 1);
        assert!(preview(&workspace, &edit.replace("n_a - n_b", "n_missing - n_a")).is_err());
        workspace
            .dispatch("design.apply_patch", result["patch"].clone(), "gui")
            .unwrap();
        assert_eq!(workspace.document.rtl().unwrap(), edit);
        workspace
            .dispatch("design.undo", json!({"expected_revision":1}), "gui")
            .unwrap();
        assert_eq!(workspace.document, original);
    }
}
