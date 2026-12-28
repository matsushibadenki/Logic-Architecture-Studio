mod regression;
use crate::verification_evidence::{Evidence, Summary, Version};
use crate::Service;
use design_core::{apply, testbench::Testbench, Document, Kind, Patch};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    patch: Patch,
    expected_version: u64,
}

type OutputSample = BTreeMap<String, String>;

fn run(
    document: &Document,
    bench: &Testbench,
    version: Version,
) -> (Value, Option<Vec<OutputSample>>) {
    let flat;
    let (document, origins) = if document.has_modules() {
        match document.flatten_with_origins() {
            Ok((elaborated, origins)) => {
                flat = elaborated;
                (&flat, origins)
            }
            Err(error) => return (json!({"error":error}), None),
        }
    } else {
        (document, Default::default())
    };
    match bench.run_elaborated(document, &origins, "en") {
        Ok((_, samples, mut report)) => {
            let evidence = Evidence::new(version, Summary::rust(samples.len(), &report), &origins);
            report.failures.truncate(5);
            let outputs = samples.into_iter().map(|sample| sample.outputs).collect();
            (json!({"report":report, "evidence":evidence}), Some(outputs))
        }
        Err(error) => (json!({"error":error}), None),
    }
}

#[derive(Serialize)]
struct SuggestedExpectation<'a> {
    cycle: usize,
    expected: &'a str,
}

#[derive(Serialize)]
struct OutputChange<'a> {
    signal: &'a str,
    first_cycle: usize,
    before: Option<&'a str>,
    after: Option<&'a str>,
    changed_cycles: usize,
    without_expectation: usize,
    suggested_expectation: Option<SuggestedExpectation<'a>>,
}

// Compare post-edge decimal outputs by public port name, including added or removed ports.
fn observed_outputs<'a>(
    baseline: &'a [OutputSample],
    candidate: &'a [OutputSample],
    bench: &Testbench,
    proposed_document: &Document,
) -> Value {
    // Both runs succeeded on the same validated, non-empty table.
    let signals: BTreeSet<_> = baseline[0].keys().chain(candidate[0].keys()).collect();
    let ports: BTreeMap<_, _> = proposed_document
        .nodes
        .iter()
        .filter(|node| node.kind == Kind::Output)
        .map(|node| (node.name.as_str(), node))
        .collect();
    let mut changes = Vec::new();
    for &signal in &signals {
        let mut change = None;
        for (cycle, ((before, after), row)) in
            baseline.iter().zip(candidate).zip(&bench.rows).enumerate()
        {
            let old = before.get(signal);
            let new = after.get(signal);
            if old != new {
                let entry = change.get_or_insert_with(|| OutputChange {
                    signal,
                    first_cycle: cycle,
                    before: old.map(String::as_str),
                    after: new.map(String::as_str),
                    changed_cycles: 0,
                    without_expectation: 0,
                    suggested_expectation: None,
                });
                entry.changed_cycles += 1;
                if !row.expected.contains_key(signal) {
                    entry.without_expectation += 1;
                    if entry.suggested_expectation.is_none() {
                        entry.suggested_expectation = old
                            .zip(ports.get(signal.as_str()))
                            .filter(|(value, port)| port.parse_value(value).is_ok())
                            .map(|(expected, _)| SuggestedExpectation { cycle, expected });
                    }
                }
            }
        }
        changes.extend(change);
    }
    json!({"cycles":bench.rows.len(),"signals":signals.len(),"changes":changes})
}

pub(crate) fn compare(service: &Service, args: Value) -> Result<Value, String> {
    let Request {
        patch,
        expected_version,
    } = serde_json::from_value(args).map_err(|err| err.to_string())?;
    let (document, bench) = {
        let state = service.state.lock().map_err(|err| err.to_string())?;
        if state.revision != patch.expected_revision {
            return Err("The circuit revision changed. Generate a new proposal.".into());
        }
        if state.testbench.version != expected_version {
            return Err("The stimulus table changed. Run the comparison again.".into());
        }
        (state.document.clone(), state.testbench.clone())
    };
    if !bench.rows.iter().any(|row| !row.expected.is_empty()) {
        return Err("Save stimulus rows with expected outputs before comparing a proposal.".into());
    }
    let candidate = apply(&document, &patch.operations)?;
    let version = Version {
        revision: patch.expected_revision,
        testbench_version: bench.version,
    };
    let (baseline, before) = run(&document, &bench, version);
    let (proposed, after) = run(&candidate, &bench, version);
    let impact = before
        .as_deref()
        .zip(after.as_deref())
        .map(|(before, after)| observed_outputs(before, after, &bench, &candidate));
    let generated = impact
        .as_ref()
        .filter(|summary| summary["changes"].as_array().is_some_and(Vec::is_empty))
        .map(|_| {
            regression::search(&document, &candidate, &bench)
                .unwrap_or_else(|error| json!({"status":"error","error":error}))
        });
    let state = service.state.lock().map_err(|err| err.to_string())?;
    if Version::from(&*state) != version {
        return Err(
            "The circuit or stimulus table changed during comparison. Run it again.".into(),
        );
    }
    Ok(json!({
        "revision":patch.expected_revision,
        "testbench_version":bench.version,
        "baseline":baseline,
        "candidate":proposed,
        "output_impact":impact,
        "generated_regression":generated
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_edge_differences_include_outputs_with_no_expectations() {
        let project: Value =
            serde_json::from_str(include_str!("../../../examples/signed-pipeline.json")).unwrap();
        let baseline: Document = serde_json::from_value(project["document"].clone()).unwrap();
        let mut candidate = baseline.clone();
        let delay = candidate
            .edges
            .iter_mut()
            .find(|edge| edge.to == "delay")
            .unwrap();
        delay.from = "inc".into();
        let bench = Testbench {
            version: 3,
            rows: Testbench::import_csv(
                &baseline,
                "reset,in.inc,expect.current,expect.result\n1,0,0,\n0,-3,-3,\n0,2,-1,-3\n",
            )
            .unwrap(),
        };
        let version = Version {
            revision: 0,
            testbench_version: bench.version,
        };
        let (base_report, before) = run(&baseline, &bench, version);
        let (report, after) = run(&candidate, &bench, version);
        assert_eq!(base_report["report"]["passed"], 4);
        assert_eq!(report["report"]["passed"], 3);
        let impact = observed_outputs(&before.unwrap(), &after.unwrap(), &bench, &candidate);
        assert_eq!(
            impact,
            json!({"cycles":3,"signals":2,"changes":[{
                "signal":"result","first_cycle":1,"before":"0","after":"-3","changed_cycles":2,"without_expectation":1,"suggested_expectation":{"cycle":1,"expected":"0"}
            }]})
        );
    }

    #[test]
    fn compares_saved_assertions_without_changing_the_workspace() {
        let root = std::env::temp_dir().join(format!("las-proposal-check-{}", std::process::id()));
        let service = Service::open(&root).unwrap();
        let command = |method: &str, args| {
            service.execute(crate::Request {
                method: method.into(),
                args,
                actor: "test".into(),
            })
        };
        command(
            "testbench.import_csv",
            json!({"expected_revision":0,"expected_version":0,
                "source":"reset,in.a,in.b,in.op,expect.result\n0,3,2,0,5\n"}),
        )
        .unwrap();
        let args = json!({"expected_version":1,"patch":{
            "expected_revision":0,"label":"Try subtract",
            "operations":[{"op":"update_node","id":"add","kind":"sub"}]
        }});
        let before = command("project.inspect", json!({})).unwrap();
        let result = command("design.check_proposal", args.clone()).unwrap();
        assert_eq!(result["baseline"]["report"]["passed"], 1);
        assert_eq!(result["candidate"]["report"]["passed"], 0);
        assert_eq!(result["candidate"]["report"]["failures"][0]["actual"], "1");
        for (variant, passed) in [("baseline", 1), ("candidate", 0)] {
            assert_eq!(result[variant]["evidence"]["revision"], 0);
            assert_eq!(result[variant]["evidence"]["testbench_version"], 1);
            assert_eq!(result[variant]["evidence"]["summary"]["engine"], "rust");
            assert_eq!(
                result[variant]["evidence"]["summary"]["assertions"]["passed"],
                passed
            );
        }
        assert_eq!(command("project.inspect", json!({})).unwrap(), before);

        let mut changed = args.clone();
        changed["patch"]["operations"] = json!([{"op":"update_node","id":"add","x":145}]);
        assert_eq!(
            command("design.check_proposal", changed.clone()).unwrap()["output_impact"],
            json!({"signals":1,"cycles":1,"changes":[]})
        );
        changed["patch"]["operations"] = json!([{"op":"disconnect","id":"select_result"}]);
        let incomplete = command("design.check_proposal", changed).unwrap();
        assert!(incomplete["candidate"]["error"].is_string());
        assert!(incomplete["candidate"].get("evidence").is_none());
        assert!(incomplete["output_impact"].is_null());

        let mut stale = args;
        stale["expected_version"] = json!(0);
        assert!(command("design.check_proposal", stale.clone()).is_err());
        let mut apply = json!({
            "method":"design.apply_patch",
            "args":stale["patch"],
            "expected_testbench_version":0
        });
        assert!(command("view.command", apply.clone()).is_err());
        assert_eq!(command("project.inspect", json!({})).unwrap(), before);
        apply["expected_testbench_version"] = json!(1);
        command("view.command", apply).unwrap();
        assert_eq!(
            command("project.inspect", json!({})).unwrap()["revision"],
            1
        );

        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}
