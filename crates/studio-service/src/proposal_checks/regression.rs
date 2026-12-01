//! Bounded differential stimuli. Each clocked trial starts from synchronous reset.
use design_core::{
    mask,
    testbench::{Stimulus, Testbench, MAX_CSV_BYTES},
    Document, Kind, Node,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const TRIALS: usize = 64;
// Extra work on an interactive comparison, measured separately from the saved stimulus run.
const MAX_PROBE_NODE_SAMPLES: usize = 65_536;

fn interface(doc: &Document) -> BTreeMap<&str, (bool, u8, bool)> {
    doc.nodes
        .iter()
        .filter(|n| matches!(n.kind, Kind::Input | Kind::Output))
        .map(|n| (n.name.as_str(), (n.kind == Kind::Input, n.width, n.signed)))
        .collect()
}

// Use both versions so a disconnected driver can still lead to a relevant input.
fn affected_inputs<'a>(base: &'a Document, candidate: &'a Document) -> Option<BTreeSet<&'a str>> {
    fn drivers(doc: &Document) -> BTreeMap<(&str, &str), (&str, &str)> {
        doc.edges
            .iter()
            .map(|e| {
                (
                    (e.to.as_str(), e.port.as_str()),
                    (e.from.as_str(), e.source_port.as_str()),
                )
            })
            .collect()
    }
    let mut changed = Vec::new();
    for n in &candidate.nodes {
        if base.nodes.by_id(&n.id).is_none_or(|old| {
            old.kind != n.kind
                || old.config != n.config
                || old.width != n.width
                || old.signed != n.signed
                || (matches!(n.kind, Kind::Input | Kind::Output) && old.name != n.name)
        }) {
            changed.push(n.id.as_str());
        }
    }
    changed.extend(
        base.nodes
            .iter()
            .filter(|n| candidate.nodes.by_id(&n.id).is_none())
            .map(|n| n.id.as_str()),
    );
    let before = drivers(base);
    let after = drivers(candidate);
    for key in before.keys().chain(after.keys()) {
        if before.get(key) != after.get(key) {
            changed.push(key.0);
        }
    }
    if changed.is_empty() {
        return None;
    }
    let mut upstream: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in base.edges.iter().chain(candidate.edges.iter()) {
        upstream.entry(&edge.to).or_default().push(&edge.from);
    }
    let mut visited = BTreeSet::new();
    while let Some(id) = changed.pop() {
        if visited.insert(id) {
            if let Some(parents) = upstream.get(id) {
                changed.extend(parents.iter().copied());
            }
        }
    }
    Some(
        base.nodes
            .iter()
            .chain(candidate.nodes.iter())
            .filter(|n| n.kind == Kind::Input && visited.contains(n.id.as_str()))
            .map(|n| n.name.as_str())
            .collect(),
    )
}

fn boundary(width: u8, index: usize) -> u64 {
    let sign = 1u64 << (width - 1);
    [0, 1, mask(width), sign, sign - 1][index % 5]
}

fn pattern(
    index: usize,
    ports: &[&Node],
    seed: &[u64],
    total_bits: usize,
    random: &mut u64,
) -> Vec<u64> {
    if total_bits <= 6 {
        let mut bits = index as u64;
        return ports
            .iter()
            .map(|p| {
                let value = bits & mask(p.width);
                bits >>= p.width;
                value
            })
            .collect();
    }
    if index < 5 {
        return ports.iter().map(|p| boundary(p.width, index)).collect();
    }
    if index < TRIALS / 2 {
        let mut values = seed.to_vec();
        let slot = (index - 5) % ports.len();
        values[slot] = boundary(ports[slot].width, 1 + (index - 5) / ports.len());
        return values;
    }
    ports
        .iter()
        .map(|p| {
            *random ^= *random << 13;
            *random ^= *random >> 7;
            *random ^= *random << 17;
            *random & mask(p.width)
        })
        .collect()
}

fn row(ports: &[&Node], bits: &[u64], reset: bool) -> Stimulus {
    Stimulus {
        reset,
        inputs: ports
            .iter()
            .zip(bits)
            .map(|(p, value)| (p.name.clone(), p.decimal(*value)))
            .collect(),
        expected: BTreeMap::new(),
    }
}

pub(super) fn search(
    base: &Document,
    candidate: &Document,
    saved: &Testbench,
) -> Result<Value, String> {
    if interface(base) != interface(candidate) {
        return Ok(json!({"status":"interface_changed"}));
    }
    let base = if base.has_modules() {
        base.flatten()?
    } else {
        base.clone()
    };
    let candidate = if candidate.has_modules() {
        candidate.flatten()?
    } else {
        candidate.clone()
    };
    let clocked = [&base, &candidate]
        .iter()
        .any(|doc| doc.nodes.iter().any(|n| n.kind == Kind::Register));
    let mut ports: Vec<_> = base
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Input)
        .collect();
    let Some(focus) = affected_inputs(&base, &candidate) else {
        return Ok(json!({"status":"logic_unchanged"}));
    };
    ports.sort_by_key(|p| (!focus.contains(p.name.as_str()), &p.name));
    let total_bits = ports.iter().map(|p| usize::from(p.width)).sum::<usize>();
    let saved_inputs = saved
        .rows
        .iter()
        .map(|r| {
            ports
                .iter()
                .map(|p| p.parse_value(&r.inputs[&p.name]))
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let seed = saved_inputs.last().ok_or("Missing saved stimuli")?;
    let mut seen = BTreeSet::new();
    if !clocked {
        seen.extend(saved_inputs.iter().cloned());
    }
    let zeros = vec![0; ports.len()];
    let mut random = 0x5245_4752_4553_5349;
    let mut probes = Testbench::default();
    let mut bytes = 2; // Serialized array delimiters, plus at most one comma per row.
    let group = if clocked { 4 } else { 1 };
    let larger_circuit = base.nodes.len().max(candidate.nodes.len());
    for index in 0..TRIALS.min(1usize << total_bits.min(6)) {
        if (probes.rows.len() + group) * larger_circuit > MAX_PROBE_NODE_SAMPLES {
            break;
        }
        let bits = pattern(index, &ports, seed, total_bits, &mut random);
        if !seen.insert(bits.clone()) {
            continue;
        }
        let stimulus = row(&ports, &bits, false);
        let trial = if clocked {
            let flipped: Vec<_> = ports
                .iter()
                .zip(&bits)
                .map(|(p, value)| value ^ mask(p.width))
                .collect();
            vec![
                row(&ports, &zeros, true),
                stimulus.clone(),
                stimulus,
                row(&ports, &flipped, false),
            ]
        } else {
            vec![stimulus]
        };
        bytes += serde_json::to_vec(&trial).map_err(|e| e.to_string())?.len();
        if bytes > MAX_CSV_BYTES {
            break;
        }
        probes.rows.extend(trial);
    }
    let cycles = probes.rows.len();
    let trials = cycles / group;
    if cycles == 0 {
        return Ok(json!({"status":"complete","trials":0,"cycles":0,"witness":null}));
    }
    let outputs = |doc: &Document| -> Result<Vec<_>, String> {
        let (_, samples, _) = probes.run(doc)?;
        Ok(samples.into_iter().map(|s| s.outputs).collect())
    };
    let before = outputs(&base)?;
    let after = outputs(&candidate)?;
    // Check shorter reset prefixes first, so saved regression cases use fewer table rows.
    let by_prefix_length = (0..group).flat_map(|step| (step..cycles).step_by(group));
    for index in by_prefix_length {
        let left = &before[index];
        let right = &after[index];
        if let Some((signal, expected)) = left
            .iter()
            .find(|(name, old)| right.get(*name) != Some(*old))
        {
            let mut rows = probes.rows[index / group * group..=index].to_vec();
            rows.last_mut()
                .unwrap()
                .expected
                .insert(signal.clone(), expected.clone());
            let mut combined = saved.rows.clone();
            combined.extend_from_slice(&rows);
            let can_append = Testbench::validate_rows(&base, &combined).is_ok()
                && Testbench::validate_rows(&candidate, &combined).is_ok()
                && combined.len() * base.nodes.len().max(candidate.nodes.len()) <= 524_288;
            return Ok(json!({"status":"complete","trials":trials,"cycles":cycles,
                "witness":{"rows":rows,"signal":signal,"expected":expected,"actual":right[signal],"can_append":can_append}}));
        }
    }
    Ok(json!({"status":"complete","trials":trials,"cycles":cycles,"witness":null}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(source: &str) -> Document {
        let project: Value = serde_json::from_str(source).unwrap();
        serde_json::from_value(project["document"].clone()).unwrap()
    }

    fn bench(doc: &Document, csv: &str) -> Testbench {
        Testbench {
            rows: Testbench::import_csv(doc, csv).unwrap(),
            version: 1,
        }
    }

    fn reproduce(
        base: &Document,
        candidate: &Document,
        saved: &Testbench,
        result: &Value,
    ) -> Vec<Stimulus> {
        let rows: Vec<Stimulus> =
            serde_json::from_value(result["witness"]["rows"].clone()).unwrap();
        let mut table = saved.clone();
        table.rows.extend_from_slice(&rows);
        let (_, _, baseline) = table.run(base).unwrap();
        let (_, _, proposed) = table.run(candidate).unwrap();
        assert_eq!(baseline.passed, baseline.total);
        assert_eq!(proposed.failures.len(), 1);
        let failure = &proposed.failures[0];
        assert_eq!(failure.cycle, table.rows.len() - 1);
        assert_eq!(result["witness"]["actual"], failure.actual);
        rows
    }

    #[test]
    fn small_signed_interface_excludes_saved_bits_and_replays_the_generated_row() {
        let mut base = example(include_str!("../../../../examples/signed-add.json"));
        for n in &mut base.nodes {
            n.width = 2;
        }
        let mut candidate = base.clone();
        candidate
            .nodes
            .update("sum", |n| n.kind = Kind::Sub)
            .unwrap();
        let table = bench(&base, "reset,in.a,in.b,expect.result\n0,0x0,0,0\n");
        let result = search(&base, &candidate, &table).unwrap();
        assert_eq!(result["trials"], 15);
        assert_eq!(result["cycles"], 15);
        let rows = reproduce(&base, &candidate, &table, &result);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].inputs.values().any(|v| v != "0"));
        assert_eq!(result, search(&base, &candidate, &table).unwrap());
    }

    #[test]
    fn clocked_witness_replays_after_nonzero_saved_state_and_respects_capacity() {
        let base = example(include_str!("../../../../examples/signed-pipeline.json"));
        let mut candidate = base.clone();
        candidate
            .edges
            .iter_mut()
            .find(|e| e.to == "delay")
            .unwrap()
            .from = "inc".into();
        // The saved cycles end with a nonzero accumulator. Reset must travel with the witness.
        let table = bench(&base, "reset,in.inc,expect.current\n1,0,0\n0,0,0\n0,1,1\n");
        let result = search(&base, &candidate, &table).unwrap();
        let rows: Vec<Stimulus> =
            serde_json::from_value(result["witness"]["rows"].clone()).unwrap();
        assert!(rows[0].reset);
        assert!(rows.len() >= 2);
        let mut replay = table.clone();
        replay.rows.extend(rows);
        assert_eq!(replay.run(&base).unwrap().2.failures.len(), 0);
        let failures = replay.run(&candidate).unwrap().2.failures;
        assert_eq!(failures.len(), 1);
        assert_eq!(result["witness"]["actual"], failures[0].actual);
        let mut full = table.clone();
        full.rows.resize(256, table.rows[0].clone());
        assert_eq!(
            search(&base, &candidate, &full).unwrap()["witness"]["can_append"],
            false
        );
    }

    #[test]
    fn one_bit_wrapping_add_and_sub_match_on_all_remaining_inputs() {
        let mut base = example(include_str!("../../../../examples/signed-add.json"));
        for n in &mut base.nodes {
            n.width = 1;
        }
        let mut candidate = base.clone();
        candidate
            .nodes
            .update("sum", |n| n.kind = Kind::Sub)
            .unwrap();
        let table = bench(&base, "reset,in.a,in.b,expect.result\n0,0,0,0\n");
        assert_eq!(
            search(&base, &candidate, &table).unwrap(),
            json!({"status":"complete","trials":3,"cycles":3,"witness":null})
        );
    }

    #[test]
    fn layout_edits_and_changed_interfaces_are_identified_before_search() {
        let base = Document::demo();
        let table = bench(&base, "reset,in.a,in.b,in.op,expect.result\n0,0,0,0,0\n");
        let mut candidate = base.clone();
        candidate.nodes.update("add", |n| n.x += 20.).unwrap();
        assert_eq!(
            search(&base, &candidate, &table).unwrap()["status"],
            "logic_unchanged"
        );
        candidate
            .nodes
            .update("result", |n| n.name = "other".into())
            .unwrap();
        assert_eq!(
            search(&base, &candidate, &table).unwrap()["status"],
            "interface_changed"
        );
    }
}
