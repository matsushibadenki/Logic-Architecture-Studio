//! Run with cargo run --release -p design-core --example vector_benchmark.
use design_core::{alu_vectors, verify, Document, Edge, Kind, Node, NodeConfig, TestVector};
use std::collections::BTreeMap;
use std::time::Instant;

fn gate_fixture() -> (Document, Vec<TestVector>) {
    let nodes = (0..2000)
        .map(|i| Node {
            id: format!("n{i}"),
            name: format!("n{i}"),
            kind: match i {
                0 => Kind::Input,
                1999 => Kind::Output,
                _ => Kind::Not,
            },
            width: 1,
            signed: false,
            config: NodeConfig::None,
            x: 0.,
            y: 0.,
        })
        .collect::<Vec<_>>();
    let edges = (1..2000)
        .map(|i| Edge {
            id: format!("e{i}"),
            from: format!("n{}", i - 1),
            source_port: "y".into(),
            to: format!("n{i}"),
            port: "a".into(),
        })
        .collect::<Vec<_>>();
    let vectors = (0..320)
        .map(|i| TestVector {
            inputs: BTreeMap::from([("n0".into(), (i % 2).to_string())]),
            expected: BTreeMap::from([("n1999".into(), (i % 2).to_string())]),
        })
        .collect();
    (
        Document {
            name: "GateChain".into(),
            nodes: nodes.into(),
            edges: edges.into(),
            modules: BTreeMap::new(),
        },
        vectors,
    )
}

fn measure(doc: &Document, vectors: &[TestVector]) {
    let mut elapsed = Vec::new();
    for _ in 0..6 {
        let start = Instant::now();
        let report = verify(doc, 0, vectors).unwrap();
        elapsed.push(start.elapsed());
        assert_eq!(
            (report.passed, report.total),
            (vectors.len(), vectors.len())
        );
    }
    let measured = &mut elapsed[1..];
    measured.sort();
    println!(
        "{} nodes × {} vectors: median {:.3} ms",
        doc.nodes.len(),
        vectors.len(),
        measured[2].as_secs_f64() * 1000.
    );
}

fn main() {
    let alu = Document::demo();
    measure(&alu, &alu_vectors(&alu).unwrap());
    let (gates, vectors) = gate_fixture();
    measure(&gates, &vectors);
}
