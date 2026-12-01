//! A word holds one signal bit from up to 64 independent combinational vectors.
use super::EvaluationPlan;
use crate::{Kind, Node, NodeConfig};
use std::collections::BTreeMap;

pub(crate) struct PackedPlan<'a> {
    steps: Vec<Step<'a>>,
    words: Vec<u64>,
    outputs: Vec<(&'a Node, usize)>,
}

struct Step<'a> {
    node: &'a Node,
    offset: usize,
    sources: [usize; 4],
}

impl<'a> PackedPlan<'a> {
    /// Port offsets refer only to earlier steps in the validated combinational order.
    pub(super) fn new(plan: &EvaluationPlan<'a>) -> Self {
        let mut offsets = BTreeMap::new();
        let mut outputs = Vec::new();
        let mut steps = Vec::with_capacity(plan.order.len());
        let mut offset = 0;
        for &node in &plan.order {
            let mut sources = [0; 4];
            for (slot, port) in sources.iter_mut().zip(node.kind.input_names()) {
                let driver = plan.drivers[&(node.id.as_str(), *port)];
                *slot = offsets[driver.from.as_str()];
            }
            if node.kind == Kind::Output {
                outputs.push((node, offset));
            }
            offsets.insert(node.id.as_str(), offset);
            steps.push(Step {
                node,
                offset,
                sources,
            });
            offset += usize::from(node.width);
        }
        Self {
            steps,
            words: vec![0; offset],
            outputs,
        }
    }

    pub(crate) fn outputs(
        &mut self,
        inputs: &[BTreeMap<String, u64>],
    ) -> Result<Vec<BTreeMap<String, u64>>, String> {
        debug_assert!((1..=64).contains(&inputs.len()));
        for Step {
            node,
            offset,
            sources: [a, b, c, sel],
        } in &self.steps
        {
            let width = usize::from(node.width);
            let (prior, rest) = self.words.split_at_mut(*offset);
            let out = &mut rest[..width];
            match node.kind {
                Kind::Input => {
                    out.fill(0);
                    for (lane, vector) in inputs.iter().enumerate() {
                        let value = vector[&node.name];
                        for (bit, plane) in out.iter_mut().enumerate() {
                            *plane |= ((value >> bit) & 1) << lane;
                        }
                    }
                }
                Kind::Constant => {
                    let NodeConfig::Constant { value } = &node.config else {
                        unreachable!()
                    };
                    let value = node.parse_value(value)?;
                    for (bit, plane) in out.iter_mut().enumerate() {
                        *plane = 0u64.wrapping_sub((value >> bit) & 1);
                    }
                }
                Kind::Slice => {
                    let NodeConfig::Slice { lsb, .. } = node.config else {
                        unreachable!()
                    };
                    let start = a + usize::from(lsb);
                    out.copy_from_slice(&prior[start..start + width]);
                }
                Kind::Concat => {
                    let NodeConfig::Concat { low_width, .. } = node.config else {
                        unreachable!()
                    };
                    let (lo, hi) = out.split_at_mut(usize::from(low_width));
                    hi.copy_from_slice(&prior[*a..a + hi.len()]);
                    lo.copy_from_slice(&prior[*b..b + lo.len()]);
                }
                Kind::ZeroExtend | Kind::SignExtend => {
                    let input_width = match node.config {
                        NodeConfig::ZeroExtend { input_width }
                        | NodeConfig::SignExtend { input_width } => usize::from(input_width),
                        _ => unreachable!(),
                    };
                    let (original, extension) = out.split_at_mut(input_width);
                    original.copy_from_slice(&prior[*a..a + input_width]);
                    extension.fill(if node.kind == Kind::SignExtend {
                        original[input_width - 1]
                    } else {
                        0
                    });
                }
                Kind::Output => out.copy_from_slice(&prior[*a..a + width]),
                Kind::Mux => {
                    let high = prior[sel + 1];
                    let low = prior[*sel];
                    for (bit, plane) in out.iter_mut().enumerate() {
                        *plane = (prior[a + bit] & !high & !low)
                            | (prior[b + bit] & !high & low)
                            | (prior[c + bit] & high);
                    }
                }
                Kind::Add | Kind::Sub => {
                    // Two's complement subtraction is a + !b + 1 in each lane.
                    let invert = if node.kind == Kind::Sub { u64::MAX } else { 0 };
                    let mut carry = invert;
                    for (bit, plane) in out.iter_mut().enumerate() {
                        let x = prior[a + bit];
                        let y = prior[b + bit] ^ invert;
                        let propagate = x ^ y;
                        *plane = propagate ^ carry;
                        carry = (x & y) | (propagate & carry);
                    }
                }
                Kind::Not => {
                    for (bit, plane) in out.iter_mut().enumerate() {
                        *plane = !prior[a + bit];
                    }
                }
                Kind::And | Kind::Nand | Kind::Nor | Kind::Xnor | Kind::Or | Kind::Xor => {
                    for (bit, plane) in out.iter_mut().enumerate() {
                        let (x, y) = (prior[a + bit], prior[b + bit]);
                        *plane = match node.kind {
                            Kind::And => x & y,
                            Kind::Nand => !(x & y),
                            Kind::Or => x | y,
                            Kind::Nor => !(x | y),
                            Kind::Xor => x ^ y,
                            Kind::Xnor => !(x ^ y),
                            _ => unreachable!(),
                        };
                    }
                }
                Kind::Register | Kind::Module => {
                    unreachable!("validated flat combinational circuit")
                }
            }
        }
        let mut results = vec![BTreeMap::new(); inputs.len()];
        for &(node, offset) in &self.outputs {
            let planes = &self.words[offset..offset + usize::from(node.width)];
            for (lane, result) in results.iter_mut().enumerate() {
                let mut value = 0;
                for (bit, plane) in planes.iter().enumerate() {
                    value |= ((plane >> lane) & 1) << bit;
                }
                result.insert(node.name.clone(), value);
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{mask, verify, Document, TestVector};

    fn example(json: &str) -> Document {
        let file: serde_json::Value = serde_json::from_str(json).unwrap();
        serde_json::from_value(file["document"].clone()).unwrap()
    }

    fn compare(doc: &Document) {
        let plan = EvaluationPlan::combinational(doc).unwrap();
        let mut packed = plan.packed();
        let mut seed = 0x6c6173766563746fu64;
        let ports = doc.signal_ports(Kind::Input);
        let mut vectors = Vec::new();
        for lanes in [64, 64, 3] {
            let inputs: Vec<_> = (0..lanes)
                .map(|_| {
                    ports
                        .iter()
                        .map(|(&name, node)| {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                            (name.to_owned(), seed & mask(node.width))
                        })
                        .collect()
                })
                .collect();
            let actual = packed.outputs(&inputs).unwrap();
            for (input, output) in inputs.iter().zip(actual) {
                let reference = plan.outputs(input).unwrap();
                assert_eq!(output, reference);
                vectors.push(TestVector {
                    inputs: input
                        .iter()
                        .map(|(name, &bits)| (name.clone(), ports[name.as_str()].decimal(bits)))
                        .collect(),
                    expected: doc.format_outputs(&reference),
                });
            }
        }
        assert_eq!(verify(doc, 7, &vectors).unwrap().passed, vectors.len());
    }

    #[test]
    fn packed_matches_every_scalar_output_across_word_boundaries() {
        for source in [
            include_str!("../../../../examples/bit-nodes.json"),
            include_str!("../../../../examples/extension-nodes.json"),
            include_str!("../../../../examples/logic-gates.json"),
            include_str!("../../../../examples/signed-add.json"),
        ] {
            compare(&example(source));
        }
        let mut doc = Document::demo();
        for node in &mut doc.nodes {
            if node.width == 32 {
                node.width = 64;
            }
        }
        compare(&doc);
        doc.nodes
            .update("add", |node| node.kind = Kind::Sub)
            .unwrap();
        compare(&doc);
    }

    #[test]
    fn verification_preserves_vector_indices_failure_limit_and_input_errors() {
        let doc = Document::demo();
        let mut vectors = crate::alu_vectors(&doc).unwrap();
        for vector in &mut vectors[63..85] {
            let value: u64 = vector.expected["result"].parse().unwrap();
            vector
                .expected
                .insert("result".into(), (value ^ 1).to_string());
        }
        let report = verify(&doc, 42, &vectors).unwrap();
        assert_eq!(
            (report.revision, report.passed, report.total),
            (42, 298, 320)
        );
        assert_eq!(report.failures.len(), 20);
        for (index, failure) in report.failures.iter().enumerate() {
            let i = index + 63;
            let scalar = verify(&doc, 42, &vectors[i..=i]).unwrap();
            assert_eq!(
                *failure,
                scalar.failures[0].replacen("Vector 0", &format!("Vector {i}"), 1)
            );
        }
        vectors[64].inputs.insert("op".into(), "4".into());
        assert_eq!(
            verify(&doc, 42, &vectors).unwrap_err(),
            verify(&doc, 42, &vectors[64..65]).unwrap_err()
        );
    }
}
