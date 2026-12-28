//! Run saved, validated stimulus rows against generated RTL only.
use crate::rtl_verification::{execute, log, RTL_INPUT_FILE, RTL_TESTBENCH_BYTES};
use crate::verification_evidence::{Counts, Evidence, Summary, Version};
use design_core::{
    describe_unknown, mask, modules::ElaborationOrigins, testbench::CheckReport, CycleInput,
    CycleSample, Document, Kind, LogicValue, Node, SignalSample, Workspace,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const VCD_LIMIT: u64 = 12 * 1024 * 1024;
pub(crate) struct Run {
    pub cycles: Vec<CycleInput>,
    pub samples: Vec<CycleSample>,
    pub checks: CheckReport,
    pub comparison: Value,
    pub vcd: String,
    pub evidence: Evidence,
}
#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Target {
    Flattened,
    Hierarchical,
}

fn bench(
    doc: &Document,
    nodes: &[&Node],
    cycles: &[CycleInput],
    observe_x: bool,
) -> Result<(String, String), String> {
    let sequential = doc.nodes.iter().any(|n| n.kind == Kind::Register);
    let ports: Vec<_> = doc
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, Kind::Input | Kind::Output))
        .collect();
    let mut text = String::from(
        "`timescale 1ns/1ps\nmodule testbench_las_stimuli;\nreg tb_clk=0; reg tb_reset=0;\n/* verilator tracing_off */\ninteger cycle_index, stimulus_file;\nreg [63:0] stimulus_bits;\n/* verilator tracing_on */\n",
    );
    for (i, n) in ports.iter().enumerate() {
        text += &format!(
            "{}{} [{}:0] p{i};\n",
            if n.kind == Kind::Input { "reg" } else { "wire" },
            if n.signed { " signed" } else { "" },
            n.width - 1
        );
    }
    let mut connections: Vec<_> = ports
        .iter()
        .enumerate()
        .map(|(i, n)| format!(".n_{}(p{i})", n.name))
        .collect();
    if sequential {
        connections.extend([".las_clk(tb_clk)".into(), ".las_reset(tb_reset)".into()]);
    }
    text += &format!(
        "las_{} dut ({});\ninitial begin\n$dumpfile(\"simulation.vcd\"); $dumpvars(0,dut);\n",
        doc.name,
        connections.join(",")
    );
    let signals: Vec<_> = nodes.iter().map(|n| format!("dut.n_{}", n.name)).collect();
    writeln!(text, "stimulus_file = $fopen(\"{RTL_INPUT_FILE}\", \"r\");")
        .expect("write to String");
    text += "if (stimulus_file == 0) $fatal(1, \"Could not open RTL inputs\");\n";
    writeln!(
        text,
        "for (cycle_index = 0; cycle_index < {}; cycle_index = cycle_index + 1) begin",
        cycles.len()
    )
    .expect("write to String");
    let input_ports: Vec<_> = ports
        .iter()
        .enumerate()
        .filter(|(_, node)| node.kind == Kind::Input)
        .collect();
    text += "if ($fscanf(stimulus_file, \"%h\", stimulus_bits) != 1) $fatal(1, \"Invalid RTL reset at cycle %0d\", cycle_index + 1);\ntb_reset = stimulus_bits[0];\n";
    // Assign from a scratch value so older Verilator versions schedule
    // evaluation of the logic driven by each input port.
    for &(index, node) in &input_ports {
        writeln!(
            text,
            "if ($fscanf(stimulus_file, \"%h\", stimulus_bits) != 1) $fatal(1, \"Invalid RTL input at cycle %0d\", cycle_index + 1);\np{index} = stimulus_bits[{}:0];",
            node.width - 1
        )
        .expect("write to String");
    }
    text += if sequential {
        "#5; tb_clk=1; #1;\n"
    } else {
        "#6;\n"
    };
    if observe_x {
        text += "$write(\"LAS_SAMPLE %0d\",cycle_index);\n";
        for net in &signals {
            writeln!(
                text,
                r#"if (^{net} === 1'bx) $write(" x:%b",{net}); else $write(" %0h",{net});"#
            )
            .expect("write to String");
        }
        text += "$display(\"\");\n";
    } else {
        writeln!(
            text,
            "$display(\"LAS_SAMPLE %0d {}\",cycle_index,{});",
            vec!["%h"; signals.len()].join(" "),
            signals.join(","),
        )
        .expect("write to String");
    }
    text += "#4; tb_clk=0;\nend\n";
    text += "$fclose(stimulus_file);\n$display(\"LAS_DONE\"); $finish;\nend\nendmodule\n";

    // The file stores reset first, then the data inputs in declaration order.
    let mut stimulus = String::new();
    for cycle in cycles {
        writeln!(stimulus, "{}", u8::from(cycle.reset)).expect("write to String");
        for &(_, node) in &input_ports {
            let bits = node.parse_value(&cycle.inputs[&node.name])?;
            writeln!(stimulus, "{bits:x}").expect("write to String");
        }
    }
    if text.len() + stimulus.len() > RTL_TESTBENCH_BYTES {
        return Err("RTL testbench and inputs exceed 16 MiB".into());
    }
    Ok((text, stimulus))
}
fn parse_value(field: &str, width: u8) -> Result<LogicValue, &'static str> {
    if let Some(binary) = field.strip_prefix("x:") {
        if binary.len() != usize::from(width) {
            return Err("RTL bit pattern has an invalid width");
        }
        let mut value = LogicValue::known(0);
        for bit in binary.bytes() {
            value.bits <<= 1;
            value.unknown <<= 1;
            match bit {
                b'0' => {}
                b'1' => value.bits |= 1,
                b'x' | b'X' => value.unknown |= 1,
                _ => return Err("X/Z or an invalid RTL value"),
            }
        }
        return Ok(value);
    }
    let bits = u64::from_str_radix(field, 16).map_err(|_| "X/Z or an invalid RTL value")?;
    if bits > mask(width) {
        return Err("RTL value exceeds declared width");
    }
    Ok(LogicValue::known(bits))
}

fn samples(
    nodes: &[&Node],
    cycles: &[CycleInput],
    text: &str,
) -> Result<Vec<SignalSample>, String> {
    let mut samples = vec![];
    let mut done = false;
    for line in text.lines() {
        if line == "LAS_DONE" {
            if done || samples.len() != cycles.len() {
                return Err("Incomplete or duplicate RTL completion".into());
            }
            done = true;
        } else if line.starts_with("LAS_SAMPLE ") {
            let fields: Vec<_> = line.split_whitespace().collect();
            let i = samples.len();
            if done
                || i >= cycles.len()
                || fields.len() != nodes.len() + 2
                || fields[1].parse::<usize>().ok() != Some(i)
            {
                return Err("Malformed RTL sample stream".into());
            }
            let values = nodes
                .iter()
                .zip(&fields[2..])
                .map(|(node, field)| {
                    let value = parse_value(field, node.width)
                        .map_err(|error| format!("Cycle {}: {}: {error}", i + 1, node.name))?;
                    Ok((node.id.clone(), value))
                })
                .collect::<Result<SignalSample, String>>()?;
            samples.push(values);
        }
    }
    if !done {
        return Err("Missing RTL completion marker".into());
    }
    Ok(samples)
}

fn compare_unknown(
    doc: &Document,
    rust: &[SignalSample],
    actual: &[SignalSample],
    origins: &ElaborationOrigins,
    locale: &str,
) -> Result<(), String> {
    let rust_registers = doc.first_unknown_registers(rust, origins);
    let rtl_registers = doc.first_unknown_registers(actual, origins);
    if rust_registers.is_empty() && rtl_registers.is_empty() {
        return Ok(());
    }
    let (matched, total) = rust
        .iter()
        .zip(actual)
        .fold((0, 0), |(matched, total), (rust, rtl)| {
            (
                matched
                    + rust
                        .iter()
                        .filter(|(id, value)| rtl.get(*id) == Some(*value))
                        .count(),
                total + rust.len(),
            )
        });
    let no_x = match locale {
        "ja" => "レジスタ出力にXなし",
        "zh" => "寄存器输出无 X",
        _ => "No X in register outputs",
    };
    let comparison = match locale {
        "ja" => "一致した信号サンプル",
        "zh" => "匹配的信号采样",
        _ => "Matching signal samples",
    };
    let describe = |registers: &BTreeMap<String, usize>, engine| {
        if registers.is_empty() {
            format!("{engine} · {no_x}")
        } else {
            describe_unknown(registers, locale, engine)
        }
    };
    Err(format!(
        "{} / {} / {comparison} {matched}/{total}",
        describe(&rust_registers, "Rust"),
        describe(&rtl_registers, "Icarus")
    ))
}

fn compare(
    workspace: &Workspace,
    actual: &[CycleSample],
    reference: &[CycleSample],
    target: Target,
) -> Result<(CheckReport, Counts, Vec<Value>), String> {
    let doc = &workspace.document;
    let checks = workspace.testbench.check_samples(doc, actual)?;
    let nodes: Vec<_> = doc
        .nodes
        .iter()
        .filter(|node| target == Target::Flattened || node.kind == Kind::Output)
        .collect();
    let mut passed = 0;
    let mut failures = vec![];
    for (i, (sample, rust)) in actual.iter().zip(reference).enumerate() {
        for node in &nodes {
            if sample.values[&node.id] == rust.values[&node.id] {
                passed += 1;
            } else if failures.len() < 100 {
                failures.push(json!({"cycle":i,"signal":node.name,"expected":node.decimal(rust.values[&node.id]),"actual":node.decimal(sample.values[&node.id])}));
            }
        }
    }
    Ok((
        checks,
        Counts {
            total: actual.len() * nodes.len(),
            passed,
        },
        failures,
    ))
}
pub(crate) fn run(
    root: &Path,
    workspace: &Workspace,
    engine: &str,
    target: Target,
) -> Result<Run, String> {
    let original = &workspace.document;
    let mut flat;
    let (workspace, origins) = if workspace.document.has_modules() {
        let (doc, origins) = workspace.document.flatten_with_origins()?;
        flat = workspace.clone();
        flat.document = std::sync::Arc::new(doc);
        (&flat, origins)
    } else {
        (workspace, ElaborationOrigins::default())
    };
    let source = match target {
        Target::Flattened => workspace.document.rtl()?,
        Target::Hierarchical => original.rtl()?,
    };
    run_source(root, workspace, engine, &source, &origins, target)
}

fn run_source(
    root: &Path,
    workspace: &Workspace,
    engine: &str,
    source: &str,
    origins: &ElaborationOrigins,
    target: Target,
) -> Result<Run, String> {
    crate::jobs::checkpoint()?;
    let doc = &workspace.document;
    let nodes: Vec<_> = doc
        .nodes
        .iter()
        .filter(|node| {
            target == Target::Flattened || matches!(node.kind, Kind::Input | Kind::Output)
        })
        .collect();
    if target == Target::Hierarchical && !nodes.iter().any(|node| node.kind == Kind::Output) {
        return Err("Exported Verilog verification requires a top-level output".into());
    }
    if workspace.testbench.rows.len().saturating_mul(nodes.len()) > 131_072 {
        return Err("External trace exceeds 131072 node samples; use fewer cycles".into());
    }
    let (engine, command) = match engine {
        "icarus" => ("icarus", "iverilog"),
        "verilator" => ("verilator", "verilator"),
        _ => return Err("Unsupported RTL engine".into()),
    };
    let compiler =
        crate::executable(command).ok_or_else(|| format!("{engine} is not installed"))?;
    let runtime = if engine == "icarus" {
        Some(crate::executable("vvp").ok_or("Icarus vvp is not installed")?)
    } else {
        None
    };
    let cycles = workspace.testbench.cycles(doc)?;
    let observed = doc.observe_cycles(&cycles)?;
    if target == Target::Flattened && engine != "icarus" {
        let unknown = doc.first_unknown_registers(&observed, origins);
        if !unknown.is_empty() {
            return Err(describe_unknown(&unknown, &workspace.locale, "Rust"));
        }
    }
    let (bench, stimulus) = bench(doc, &nodes, &cycles, engine == "icarus")?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let dir = root.join(format!(
        ".logic/runs/stimuli-{engine}-{}-{}-{stamp}",
        workspace.revision, workspace.testbench.version
    ));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let result = (|| -> Result<Run, String> {
        let to_numeric = |observations: Vec<SignalSample>| {
            cycles
                .iter()
                .zip(observations)
                .enumerate()
                .map(|(index, (cycle, values))| {
                    CycleSample::from_observation(cycle, values, nodes.iter().copied(), index)
                })
                .collect::<Result<Vec<_>, String>>()
        };
        fs::write(dir.join("design.v"), source).map_err(|e| e.to_string())?;
        fs::write(dir.join("testbench.v"), bench).map_err(|e| e.to_string())?;
        fs::write(dir.join(RTL_INPUT_FILE), stimulus).map_err(|e| e.to_string())?;
        fs::write(
            dir.join("stimuli.json"),
            serde_json::to_vec_pretty(&workspace.testbench).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let deadline = Instant::now()
            + if engine == "icarus" {
                Duration::from_secs(30)
            } else {
                crate::rtl_verification::VERILATOR_WALL_LIMIT
            };
        let icarus = [
            "-g2012",
            "-s",
            "testbench_las_stimuli",
            "-o",
            "simulation.vvp",
            "design.v",
            "testbench.v",
        ];
        let verilator;
        let args: &[&str] = if engine == "icarus" {
            &icarus
        } else {
            verilator = crate::rtl_verification::verilator_arguments("testbench_las_stimuli", true);
            &verilator
        };
        if !execute(&compiler, args, &dir, "compile.log", deadline)? {
            return Err("RTL compilation failed".into());
        }
        let binary = runtime.unwrap_or_else(|| dir.join("obj_dir/las_sim"));
        let args: &[&str] = if engine == "icarus" {
            &["-n", "simulation.vvp"]
        } else {
            &[]
        };
        if !execute(&binary, args, &dir, "simulation.log", deadline)? {
            return Err("RTL simulation failed".into());
        }
        let actual = samples(&nodes, &cycles, &log(&dir, "simulation.log"))?;
        if target == Target::Flattened && engine == "icarus" {
            if let Err(error) = compare_unknown(doc, &observed, &actual, origins, &workspace.locale)
            {
                fs::write(
                    dir.join("reference-signal-samples.json"),
                    serde_json::to_vec(&observed).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
                return Err(error);
            }
        }
        let reference = match target {
            Target::Flattened => to_numeric(observed)?,
            Target::Hierarchical => to_numeric(
                observed
                    .into_iter()
                    .map(|values| {
                        nodes
                            .iter()
                            .map(|node| (node.id.clone(), values[&node.id]))
                            .collect()
                    })
                    .collect(),
            )
            .map_err(|error| format!("Rust reference: {error}"))?,
        };
        fs::write(
            dir.join("reference.json"),
            serde_json::to_vec(&reference).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let actual = to_numeric(actual).map_err(|error| format!("RTL observation: {error}"))?;
        if serde_json::to_vec(&(&cycles, &actual))
            .map_err(|e| e.to_string())?
            .len()
            > 4 * 1024 * 1024
        {
            return Err("Trace exceeds 4 MiB".into());
        }
        let path = dir.join("simulation.vcd");
        if fs::metadata(&path).map_err(|e| e.to_string())?.len() > VCD_LIMIT {
            return Err("VCD exceeds 12 MiB".into());
        }
        let vcd = fs::read_to_string(path).map_err(|e| e.to_string())?;
        if !vcd.contains("$enddefinitions") || !vcd.contains("$var") || !vcd.contains("#") {
            return Err("RTL did not produce a valid VCD".into());
        }
        let (checks, agreement, failures) = compare(workspace, &actual, &reference, target)?;
        let comparison = json!({
            "engine": engine, "target": target, "artifact_directory": dir,
            "passed": agreement.passed, "total": agreement.total, "failures": failures,
            "success": agreement.passed == agreement.total && checks.passed == checks.total
        });
        let evidence = Evidence::new(
            Version::from(workspace),
            Summary {
                engine,
                target: Some(target),
                cycles: cycles.len(),
                assertions: (&checks).into(),
                agreement: Some(agreement),
            },
            origins,
        );
        let result = json!({
            "revision": workspace.revision, "testbench_version": workspace.testbench.version,
            "comparison": comparison, "checks": checks, "samples": actual, "evidence": evidence
        });
        fs::write(
            dir.join("result.json"),
            serde_json::to_vec_pretty(&result).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(Run {
            cycles,
            samples: actual,
            checks,
            comparison,
            vcd,
            evidence,
        })
    })();
    result.map_err(|e| {
        let _ = fs::write(dir.join("error.txt"), &e);
        format!("{e} — {}", dir.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, sync::Arc};

    fn run(root: &Path, workspace: &Workspace, engine: &str) -> Result<Run, String> {
        super::run(root, workspace, engine, Target::Flattened)
    }

    struct Root(PathBuf);
    impl Root {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir()
                .join(format!("las-stimuli-{name}-{}-{stamp}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn exported_verilog_checks_two_nested_width_overrides_in_both_simulators() {
        let root = Root::new("hierarchical-widths");
        let mut w = workspace(false);
        let (inner, child) = w.document.group_module(&["sum".into()], "Adder").unwrap();
        let (nested, default_instance) = inner
            .group_module(std::slice::from_ref(&child), "Wrapper")
            .unwrap();
        w.document = Arc::new(nested);
        let mut instances = vec![(default_instance, 8)];
        for definition in ["Adder", "Wrapper"] {
            w.dispatch(
                "module.set_width_parameter",
                json!({
                    "expected_revision": w.revision, "definition": definition, "width": 8
                }),
                "test",
            )
            .unwrap();
        }
        for width in [4u8, 6] {
            let (doc, instance) = w
                .document
                .instantiate_module("Wrapper", 320., f32::from(width) * 200.)
                .unwrap();
            w.document = Arc::new(doc);
            let a = format!("a{width}");
            let b = format!("b{width}");
            let result = format!("result{width}");
            w.dispatch("design.apply_patch", json!({
                "expected_revision": w.revision, "label": "Add specialized wrapper",
                "operations": [
                    {"op":"set_module_width","id":instance,"width":width},
                    {"op":"add_node","node":{"id":a,"name":a,"kind":"input","width":width,"signed":true,"x":0,"y":300}},
                    {"op":"add_node","node":{"id":b,"name":b,"kind":"input","width":width,"signed":true,"x":0,"y":600}},
                    {"op":"add_node","node":{"id":result,"name":result,"kind":"output","width":width,"signed":true,"x":700,"y":300}},
                    {"op":"connect","edge":{"id":format!("wire_a{width}"),"from":a,"to":instance,"port":"in0"}},
                    {"op":"connect","edge":{"id":format!("wire_b{width}"),"from":b,"to":instance,"port":"in1"}},
                    {"op":"connect","edge":{"id":format!("wire_result{width}"),"from":instance,"source_port":"out0","to":result,"port":"a"}}
                ]
            }), "test").unwrap();
            instances.push((instance, width));
        }
        let csv = "reset,in.a,in.b,in.a4,in.b4,in.a6,in.b6,expect.result,expect.result4,expect.result6\n0,7,3,7,3,7,3,10,-6,10\n0,-8,0,-8,-1,31,1,eq in.a,7,-32\n";
        let rows = design_core::testbench::Testbench::import_csv(&w.document, csv).unwrap();
        Arc::make_mut(&mut w.testbench).rows = rows;
        let source = w.document.rtl().unwrap();
        for width in [4u8, 6] {
            assert!(source.contains(&format!("module las_width_{width}_Wrapper")));
            assert!(source.contains(&format!("las_width_{width}_Adder inst_")));
        }
        fs::create_dir_all(root.0.join(".logic")).unwrap();
        fs::write(
            root.0.join(".logic/workspace.json"),
            serde_json::to_vec(&w).unwrap(),
        )
        .unwrap();
        let service = crate::Service::open(&root.0).unwrap();
        let execute = |method: &str, args| {
            service.execute(crate::Request {
                method: method.into(),
                args,
                actor: "test".into(),
            })
        };
        let initial = execute(
            "simulation.testbench",
            json!({
                "expected_revision":w.revision,"expected_version":0
            }),
        )
        .unwrap();
        for engine in ["icarus", "verilator"] {
            let result = execute("simulation.rtl_testbench", json!({
                "expected_revision":w.revision, "expected_version":0, "engine":engine, "target":"hierarchical"
            })).unwrap();
            assert_eq!(result["revision"], w.revision);
            assert_eq!(result["testbench_version"], 0);
            assert_eq!(result["comparison"]["target"], "hierarchical");
            assert_eq!(result["comparison"]["total"], 6);
            assert_eq!(result["comparison"]["passed"], 6);
            assert_eq!(result["checks"]["passed"], 6);
            assert_eq!(result["checks"]["total"], 6);
            assert_eq!(result["evidence"]["summary"]["engine"], engine);
            assert_eq!(
                result["evidence"]["summary"]["agreement"],
                json!({"passed":6,"total":6})
            );
            let dir = result["comparison"]["artifact_directory"].as_str().unwrap();
            assert_eq!(
                fs::read_to_string(Path::new(dir).join("design.v")).unwrap(),
                source
            );
            let artifact: Value = serde_json::from_str(
                &fs::read_to_string(Path::new(dir).join("result.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(artifact["evidence"], result["evidence"]);
        }
        for (instance, width) in &instances {
            let path = format!("/{instance}/{child}");
            let review = execute("simulation.evidence", json!({"path":path})).unwrap();
            assert_eq!(review["revision"], w.revision);
            assert_eq!(review["testbench_version"], 0);
            let records = review["records"].as_array().unwrap();
            assert_eq!(records.len(), 3);
            for (record, engine) in records.iter().zip(["verilator", "icarus", "rust"]) {
                assert_eq!(record["instance"]["definition"], "Adder");
                assert_eq!(record["instance"]["width"], *width);
                assert_eq!(record["summary"]["engine"], engine);
            }
        }
        let current = execute("simulation.state", json!({})).unwrap();
        assert_eq!(current["session"]["id"], initial["session"]["id"]);

        let (flat, origins) = w.document.flatten_with_origins().unwrap();
        let mut flat_workspace = w.clone();
        flat_workspace.document = Arc::new(flat);
        let bad_source = source.replace(
            "assign n_sum = n_in0 + n_in1;",
            "assign n_sum = n_in0 - n_in1;",
        );
        assert_ne!(bad_source, source);
        let failing = run_source(
            &root.0,
            &flat_workspace,
            "icarus",
            &bad_source,
            &origins,
            Target::Hierarchical,
        )
        .unwrap();
        assert_eq!(failing.comparison["success"], false);
        assert!(failing.comparison["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|failure| failure["signal"] == "result4" && failure["cycle"] == 0));
        let path = format!("/{}/{child}", instances[1].0);
        execute(
            "testbench.import_csv",
            json!({
                "expected_revision":w.revision, "expected_version":0, "source":csv
            }),
        )
        .unwrap();
        assert_eq!(
            execute("simulation.evidence", json!({"path":path})).unwrap()["records"],
            json!([])
        );
        execute(
            "simulation.testbench",
            json!({
                "expected_revision":w.revision, "expected_version":1
            }),
        )
        .unwrap();
        assert_eq!(
            execute("simulation.evidence", json!({"path":path})).unwrap()["records"][0]["summary"]
                ["engine"],
            "rust"
        );
        execute(
            "design.apply_patch",
            json!({
                "expected_revision":w.revision, "label":"Edit layout",
                "operations":[{"op":"update_node", "id":instances[1].0, "x":410}]
            }),
        )
        .unwrap();
        assert_eq!(
            execute("simulation.evidence", json!({"path":path})).unwrap()["records"],
            json!([])
        );
    }

    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn nested_modules_preserve_signed_pipeline_in_both_simulators() {
        let mut w = workspace(true);
        let (first, inner) = w
            .document
            .group_module(&["sum".into(), "acc".into()], "Accumulator")
            .unwrap();
        let (nested, _) = first
            .group_module(&[inner, "delay".into()], "Pipeline")
            .unwrap();
        w.document = Arc::new(nested);
        let rows = &mut std::sync::Arc::make_mut(&mut w.testbench).rows;
        rows[1].expected.insert("current".into(), "lt 0".into());
        rows[2]
            .expected
            .insert("result".into(), "eq prev.out.current".into());
        rows[5]
            .expected
            .insert("current".into(), "eq in.inc".into());
        for engine in ["icarus", "verilator"] {
            let root = Root::new("nested-modules");
            let result = run(&root.0, &w, engine).unwrap();
            assert_eq!(result.checks.passed, result.checks.total);
            assert_eq!(result.comparison["passed"], result.comparison["total"]);
            assert!(result.vcd.contains("$enddefinitions"));
            let mut session = crate::simulation::Session::default();
            session.install_external(&w, result).unwrap();
            let state = session.execute(&w, "simulation.state", &json!({})).unwrap();
            assert!(state["session"]["annotation"]["values"]
                .as_object()
                .unwrap()
                .contains_key("current"));
        }
    }

    #[test]
    #[ignore = "Requires installed Icarus and Yosys"]
    fn exported_hierarchy_matches_signed_pipeline_and_synthesizes() {
        let w = workspace(true);
        let (first, inner) = w
            .document
            .group_module(&["sum".into(), "acc".into()], "Accumulator")
            .unwrap();
        let (nested, _) = first
            .group_module(&[inner, "delay".into()], "Pipeline")
            .unwrap();
        let source = nested.rtl().unwrap();
        assert_eq!(source.matches("module las_def_Accumulator (").count(), 1);
        assert_eq!(source.matches("module las_def_Pipeline (").count(), 1);
        assert!(source.contains("las_def_Accumulator inst_"));
        assert!(source.contains("las_def_Pipeline inst_"));
        let (cycles, samples, _) = w.testbench.run(&nested).unwrap();
        let mut bench = String::from(
            "module test_export;
             reg clk = 0, reset = 0;
             reg signed [7:0] inc;
             wire signed [7:0] current, result;
             las_SignedPipeline dut(.n_inc(inc), .n_current(current), .n_result(result),
                                    .las_clk(clk), .las_reset(reset));
             initial begin
",
        );
        for (index, (cycle, sample)) in cycles.iter().zip(&samples).enumerate() {
            bench += &format!(
                "inc = {}; reset = {}; #5; clk = 1; #1;
                 if (current !== {} || result !== {}) $fatal(1, \"cycle {}\");
                 #4; clk = 0;\n",
                cycle.inputs["inc"],
                u8::from(cycle.reset),
                sample.outputs["current"],
                sample.outputs["result"],
                index + 1
            );
        }
        bench += "$finish; end endmodule\n";
        let root = Root::new("hierarchical-export");
        fs::write(root.0.join("design.v"), &source).unwrap();
        fs::write(root.0.join("bench.v"), bench).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        for (tool, args) in [
            (
                "iverilog",
                &[
                    "-g2012",
                    "-s",
                    "test_export",
                    "-o",
                    "sim.vvp",
                    "design.v",
                    "bench.v",
                ][..],
            ),
            ("vvp", &["sim.vvp"][..]),
        ] {
            let binary = crate::executable(tool).unwrap();
            assert!(
                execute(&binary, args, &root.0, "export.log", deadline).unwrap(),
                "{tool}: {}",
                log(&root.0, "export.log"),
            );
        }
        let synthesis = crate::synthesis(&root.0, 0, &source, &nested.name).unwrap();
        assert_eq!(synthesis["success"], true, "{}", synthesis["log"]);
        let artifact = Path::new(synthesis["artifact_directory"].as_str().unwrap());
        let netlist: Value =
            serde_json::from_slice(&fs::read(artifact.join("netlist.json")).unwrap()).unwrap();
        assert_eq!(
            netlist["modules"]["las_SignedPipeline"]["attributes"]["top"]
                .as_str()
                .unwrap()
                .trim_start_matches('0'),
            "1"
        );
        assert!(netlist["modules"]["las_def_Accumulator"].is_object());
    }

    fn workspace(sequential: bool) -> Workspace {
        let project: Value = serde_json::from_str(if sequential {
            include_str!("../../../examples/signed-pipeline.json")
        } else {
            include_str!("../../../examples/signed-add.json")
        })
        .unwrap();
        let mut w = Workspace::default();
        w.document = Arc::new(serde_json::from_value(project["document"].clone()).unwrap());
        Arc::make_mut(&mut w.testbench).rows = design_core::testbench::Testbench::import_csv(
            &w.document,
            if sequential {
                include_str!("../../../examples/signed-pipeline-stimuli.csv")
            } else {
                include_str!("../../../examples/signed-stimuli.csv")
            },
        )
        .unwrap();
        w
    }

    fn ripple_counter_workspace() -> Workspace {
        let project: Value =
            serde_json::from_str(include_str!("../../../examples/ripple-counter-2bit.json"))
                .unwrap();
        let mut w = Workspace::default();
        w.document = Arc::new(serde_json::from_value(project["document"].clone()).unwrap());
        Arc::make_mut(&mut w.testbench).rows = design_core::testbench::Testbench::import_csv(
            &w.document,
            include_str!("../../../examples/ripple-counter-2bit-stimuli.csv"),
        )
        .unwrap();
        w
    }

    fn nested_ripple_with_delayed_clear() -> Workspace {
        let mut w = ripple_counter_workspace();
        let (doc, inner) = w
            .document
            .group_module(&["ff_lsb".into(), "ff_msb".into()], "Stages")
            .unwrap();
        let (mut doc, outer) = doc
            .group_module(&[inner.clone(), "pack".into()], "Counter")
            .unwrap();
        doc.nodes
            .update(&outer, |node| node.name = "u_counter".into())
            .unwrap();
        let definition = doc.modules.get_mut("Counter").unwrap();
        Arc::make_mut(definition)
            .nodes
            .update(&inner, |node| node.name = "u_stages".into())
            .unwrap();
        let rows = design_core::testbench::Testbench::import_csv(
            &doc,
            "cycle,reset,in.clk_in,in.preset_n,in.clear_n,expect.count\n1,0,0,1,1,\n2,0,0,1,0,0\n3,0,0,1,1,0\n4,0,1,1,1,1\n5,0,0,1,1,1\n6,0,1,1,1,2\n",
        )
        .unwrap();
        w.document = Arc::new(doc);
        Arc::make_mut(&mut w.testbench).rows = rows;
        w
    }

    #[test]
    fn nested_ripple_reports_the_instance_paths_and_first_x_in_rust() {
        let w = nested_ripple_with_delayed_clear();
        let mut session = crate::simulation::Session::default();
        let error = session
            .execute(
                &w,
                "simulation.testbench",
                &json!({"expected_revision":0,"expected_version":0}),
            )
            .unwrap_err();
        assert!(error.contains("Rust · レジスタ出力にX"), "{error}");
        assert!(error.contains("/u_counter/u_stages/ff_lsb [#1]"), "{error}");
        assert!(error.contains("/u_counter/u_stages/ff_msb [#1]"), "{error}");
        let (doc, origins) = w.document.flatten_with_origins().unwrap();
        let cycles = w.testbench.cycles(&doc).unwrap();
        let mut observed = doc.observe_cycles(&cycles).unwrap();
        assert_eq!(doc.first_unknown_registers(&observed, &origins).len(), 2);
        observed.remove(0);
        let initialized = doc.numeric_samples(&cycles[1..], observed).unwrap();
        assert_eq!(
            initialized
                .iter()
                .map(|sample| sample.outputs["count"].as_str())
                .collect::<Vec<_>>(),
            ["0", "0", "1", "1", "2"]
        );
    }

    #[test]
    #[ignore = "Requires installed Icarus"]
    fn nested_ripple_compares_x_and_known_samples_with_icarus() {
        let root = Root::new("nested-ripple-x");
        let mut w = nested_ripple_with_delayed_clear();
        w.locale = "en".into();
        let error = run(&root.0, &w, "icarus").err().unwrap();
        assert!(
            error.matches("/u_counter/u_stages/ff_lsb [#1]").count() == 2,
            "{error}"
        );
        assert!(
            error.matches("/u_counter/u_stages/ff_msb [#1]").count() == 2,
            "{error}"
        );
        let total = w.document.flatten().unwrap().nodes.len() * w.testbench.rows.len();
        assert!(
            error.contains(&format!("Matching signal samples {total}/{total}")),
            "{error}"
        );
        Arc::make_mut(&mut w.testbench).rows.remove(0);
        let result = run(&root.0, &w, "icarus").unwrap();
        assert_eq!(result.comparison["success"], true);
        assert_eq!(result.checks.passed, 5);
        assert_eq!(result.samples[4].outputs["count"], "2");
    }

    #[test]
    #[ignore = "Requires installed Icarus"]
    fn captures_from_uninitialized_registers_report_the_first_affected_cycle() {
        let root = Root::new("captured-x");
        let mut w = ripple_counter_workspace();
        w.locale = "en".into();
        let doc = Arc::make_mut(&mut w.document);
        doc.edges.retain(|edge| edge.id != "clear_lsb");
        doc.edges
            .update("ripple_clock", |edge| {
                edge.from = "clock".into();
                edge.source_port = "y".into();
            })
            .unwrap();
        doc.edges
            .update("toggle_msb", |edge| edge.from = "ff_lsb".into())
            .unwrap();
        Arc::make_mut(&mut w.testbench).rows.truncate(3);
        let error = run(&root.0, &w, "icarus").err().unwrap();
        assert_eq!(error.matches("ff_lsb [#1]").count(), 2, "{error}");
        assert_eq!(error.matches("ff_msb [#3]").count(), 2, "{error}");
        assert!(error.contains("Matching signal samples 21/21"), "{error}");
    }

    #[test]
    fn ripple_counter_counts_wraps_and_honors_async_controls() {
        let w = ripple_counter_workspace();
        let (cycles, samples, checks) = w.testbench.run(&w.document).unwrap();
        assert_eq!(checks.passed, 17);
        let expected = [0, 0, 1, 1, 2, 2, 3, 3, 0, 0, 3, 3, 0, 0, 1, 1, 2];
        for (sample, count) in samples.iter().zip(expected) {
            assert_eq!(sample.outputs["count"], count.to_string());
            assert_eq!(sample.registers["ff_lsb"], (count & 1).to_string());
            assert_eq!(sample.registers["ff_msb"], (count >> 1).to_string());
        }
        assert!(cycles[9..14].iter().all(|row| row.inputs["clk_in"] == "0"));
    }

    #[test]
    #[ignore = "Requires installed Icarus"]
    fn ripple_counter_export_matches_rust_in_icarus() {
        let root = Root::new("ripple-counter");
        let w = ripple_counter_workspace();
        let result = run(&root.0, &w, "icarus").unwrap();
        assert_eq!(result.checks.passed, 17);
        assert_eq!(result.comparison["success"], true, "{}", result.comparison);
        assert_eq!(result.comparison["passed"], 17 * w.document.nodes.len());
    }
    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn gate_symbols_rtl_matches_independent_truth_table() {
        let root = Root::new("gates");
        let fixture: Value =
            serde_json::from_str(include_str!("../../../examples/logic-gates.json")).unwrap();
        let mut w = Workspace::default();
        w.document = Arc::new(serde_json::from_value(fixture["document"].clone()).unwrap());
        Arc::make_mut(&mut w.testbench).rows = [0u64, 1, 85, 255]
            .into_iter()
            .flat_map(|a| {
                [0u64, 1, 170, 255]
                    .into_iter()
                    .map(move |b| design_core::testbench::Stimulus {
                        reset: false,
                        inputs: BTreeMap::from([
                            ("a".into(), a.to_string()),
                            ("b".into(), b.to_string()),
                        ]),
                        expected: [
                            ("and", a & b),
                            ("or", a | b),
                            ("xor", a ^ b),
                            ("not", !a),
                            ("nand", !(a & b)),
                            ("nor", !(a | b)),
                            ("xnor", !(a ^ b)),
                        ]
                        .into_iter()
                        .map(|(k, v)| (format!("out_{k}"), (v & 255).to_string()))
                        .collect(),
                    })
            })
            .collect();
        for engine in ["icarus", "verilator"] {
            let result = run(&root.0, &w, engine).unwrap();
            assert_eq!(result.comparison["success"], true);
            assert_eq!(result.checks.passed, 112);
            assert_eq!(result.checks.total, 112);
        }
    }
    #[test]
    fn bench_and_parser_enforce_edges_limits_and_complete_known_values() {
        let w = workspace(true);
        let (cycles, reference, _) = w.testbench.run(&w.document).unwrap();
        let nodes: Vec<_> = w.document.nodes.iter().collect();
        let (text, stimulus) = bench(&w.document, &nodes, &cycles, true).unwrap();
        assert!(text.contains("#5; tb_clk=1; #1;"));
        assert_eq!(text.matches("LAS_SAMPLE").count(), 1);
        assert_eq!(stimulus, "1\n80\n0\n80\n0\nff\n0\n1\n1\nfd\n0\nfd\n0\nfd\n");
        assert!(text.contains("$dumpvars(0,dut)"));
        let mut text = String::new();
        for (i, s) in reference.iter().enumerate() {
            text += &format!(
                "LAS_SAMPLE {i} {}\n",
                w.document
                    .nodes
                    .iter()
                    .map(|n| format!("{:x}", s.values[&n.id]))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        text += "LAS_DONE\n";
        assert_eq!(
            w.document
                .numeric_samples(&cycles, samples(&nodes, &cycles, &text).unwrap())
                .unwrap()[1]
                .outputs["current"],
            "-128"
        );
        for bad in [
            text.replace("LAS_DONE", ""),
            text.clone() + "LAS_DONE\n",
            text.replace("LAS_SAMPLE 1", "LAS_SAMPLE 2"),
            text.replacen("80", "xx", 1),
            text.replacen("80", "100", 1),
        ] {
            assert!(samples(&nodes, &cycles, &bad).is_err());
        }
        let mut actual = w
            .document
            .numeric_samples(&cycles, samples(&nodes, &cycles, &text).unwrap())
            .unwrap();
        actual[1].values.insert("sum".into(), 1);
        let (_, agreement, failures) = compare(&w, &actual, &reference, Target::Flattened).unwrap();
        assert_eq!(agreement.passed, agreement.total - 1);
        assert_eq!(failures[0]["signal"], "sum");
    }
    #[test]
    #[ignore = "Requires installed Icarus, Verilator and C++ compiler"]
    fn saved_stimuli_match_both_engines_with_signed_pipeline_reset_and_vcd() {
        let root = Root::new("both");
        for sequential in [false, true] {
            let w = workspace(sequential);
            for engine in ["icarus", "verilator"] {
                let run = run(&root.0, &w, engine).unwrap();
                assert_eq!(run.comparison["success"], true, "{}", run.comparison);
                assert_eq!(run.checks.total, if sequential { 14 } else { 4 });
                assert_eq!(run.checks.passed, run.checks.total);
                assert!(run.vcd.contains("$enddefinitions"));
                assert!(!run.vcd.contains("cycle_index"));
                assert!(!run.vcd.contains("stimulus_file"));
                assert!(!run.vcd.contains("stimulus_bits"));
                assert!(
                    run.vcd.contains("#10000"),
                    "{engine}/{sequential}: {}",
                    run.vcd
                );
                if sequential {
                    assert_eq!(run.samples[1].outputs["current"], "-128");
                    assert_eq!(run.samples[2].outputs["result"], "-128");
                    assert_eq!(run.samples[4].registers["acc"], "0");
                    assert!(run.vcd.contains("las_clk"));
                    assert!(run.vcd.contains("las_reset"));
                    assert!(run.vcd.contains("#5000"));
                    assert!(run.vcd.contains("#15000"));
                }
                // The shared trace and export contain RTL observations, never a replacement Rust trace.
                let vcd = run.vcd.clone();
                let mut session = crate::simulation::Session::default();
                session.install_external(&w, run).unwrap();
                let state = session.execute(&w, "simulation.state", &json!({})).unwrap();
                assert_eq!(state["session"]["external"]["engine"], engine);
                let export = session
                    .execute(
                        &w,
                        "simulation.vcd",
                        &json!({"expected_revision":0,"trace_id":state["session"]["id"]}),
                    )
                    .unwrap();
                assert_eq!(export["source"], vcd);
            }
        }
        for width in [1u8, 64] {
            let mut w = workspace(true);
            for n in Arc::make_mut(&mut w.document).nodes.iter_mut() {
                n.width = width;
            }
            let min = -(1i128 << (width - 1));
            let modulus = 1i128 << width;
            let wrap = |v: i128| {
                let bits = v.rem_euclid(modulus);
                if bits >= -min {
                    bits - modulus
                } else {
                    bits
                }
            };
            let mut q = 0;
            let mut rows = vec![];
            for (reset, input) in [
                (true, -1),
                (false, -1),
                (false, -1),
                (true, 0),
                (false, min),
                (false, -1),
            ] {
                let delay = if reset { 0 } else { q };
                q = if reset { 0 } else { wrap(q + input) };
                rows.push(design_core::testbench::Stimulus {
                    reset,
                    inputs: BTreeMap::from([("inc".into(), input.to_string())]),
                    expected: BTreeMap::from([
                        ("current".into(), q.to_string()),
                        ("result".into(), delay.to_string()),
                    ]),
                });
            }
            Arc::make_mut(&mut w.testbench).rows = rows;
            for engine in ["icarus", "verilator"] {
                let result = run(&root.0, &w, engine).unwrap();
                assert_eq!(result.comparison["success"], true);
                assert_eq!(result.checks.passed, 12);
            }
        }
    }
    #[test]
    #[ignore = "Requires installed Icarus"]
    fn wrong_expectations_and_mutated_rtl_fail_independently() {
        let root = Root::new("failure");
        let mut w = workspace(false);
        Arc::make_mut(&mut w.testbench).rows[0]
            .expected
            .insert("result".into(), "0".into());
        let r = run(&root.0, &w, "icarus").unwrap();
        assert_eq!(r.comparison["passed"], r.comparison["total"]);
        assert_eq!(r.comparison["success"], false);
        assert_eq!(r.checks.passed, 3);
        let w = workspace(false);
        let rtl = w.document.rtl().unwrap().replace("n_a + n_b", "n_a - n_b");
        let r = run_source(
            &root.0,
            &w,
            "icarus",
            &rtl,
            &Default::default(),
            Target::Flattened,
        )
        .unwrap();
        assert_eq!(r.samples[2].outputs["result"], "-9");
        assert_eq!(r.comparison["success"], false);
        assert!(!r.comparison["failures"].as_array().unwrap().is_empty());
        assert!(run_source(
            &root.0,
            &w,
            "icarus",
            "invalid verilog",
            &Default::default(),
            Target::Flattened
        )
        .is_err());
        let unknown = w
            .document
            .rtl()
            .unwrap()
            .replace("n_a + n_b", "8'bxxxxxxxx");
        assert!(run_source(
            &root.0,
            &w,
            "icarus",
            &unknown,
            &Default::default(),
            Target::Flattened
        )
        .err()
        .unwrap()
        .contains("X/Z"));
    }
    #[test]
    #[ignore = "Requires installed Verilator and C++ compiler"]
    fn service_rejects_stale_run_without_overwriting_shared_trace() {
        let root = Root::new("stale");
        let w = workspace(true);
        fs::create_dir_all(root.0.join(".logic")).unwrap();
        fs::write(
            root.0.join(".logic/workspace.json"),
            serde_json::to_vec(&w).unwrap(),
        )
        .unwrap();
        let service = crate::Service::open(&root.0).unwrap();
        let req = |method: &str, args: Value| crate::Request {
            method: method.into(),
            args,
            actor: "test".into(),
        };
        let initial = service
            .execute(req(
                "simulation.testbench",
                json!({"expected_revision":0,"expected_version":0}),
            ))
            .unwrap();
        assert!(service
            .execute(req(
                "simulation.rtl_testbench",
                json!({"expected_revision":0,"expected_version":1,"engine":"verilator"})
            ))
            .is_err());
        let worker = service.clone();
        let task = std::thread::spawn(move || {
            worker.execute(crate::Request {
                method: "simulation.rtl_testbench".into(),
                args: json!({"expected_revision":0,"expected_version":0,"engine":"verilator"}),
                actor: "test".into(),
            })
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !root.0.join(".logic/runs").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        service
            .execute(req(
                "testbench.set",
                json!({"expected_revision":0,"expected_version":0,"rows":w.testbench.rows}),
            ))
            .unwrap();
        assert!(task
            .join()
            .unwrap()
            .unwrap_err()
            .contains("changed during RTL"));
        let state = service.execute(req("simulation.state", json!({}))).unwrap();
        assert_eq!(initial["session"]["id"], state["session"]["id"]);
        let result = service
            .execute(req(
                "simulation.rtl_testbench",
                json!({"expected_revision":0,"expected_version":1,"engine":"verilator"}),
            ))
            .unwrap();
        assert_eq!(result["session"]["testbench_version"], 1);
        assert_eq!(result["session"]["external"]["success"], true);
        let export = service
            .execute(req(
                "simulation.vcd",
                json!({"expected_revision":0,"trace_id":result["session"]["id"]}),
            ))
            .unwrap();
        assert!(export["source"].as_str().unwrap().contains("las_clk"));
    }
}
