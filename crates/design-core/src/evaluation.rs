//! A validated, borrowed circuit plan. All samples of one run use the same topology.
mod packed;
use crate::{mask, CycleInput, CycleSample, Document, Edge, Kind, Node, NodeConfig};
use std::collections::BTreeMap;

/// The three-input MUX routes both remaining two-bit selector codes to d2.
pub fn mux_data_port(selector: u64) -> &'static str {
    match selector {
        0 => "d0",
        1 => "d1",
        _ => "d2",
    }
}

pub(crate) struct EvaluationPlan<'a> {
    document: &'a Document,
    order: Vec<&'a Node>,
    drivers: BTreeMap<(&'a str, &'a str), &'a Edge>,
}

struct Register<'a> {
    node: &'a Node,
    data: &'a Edge,
    clock: Option<&'a Edge>,
    reset: Option<&'a Edge>,
    preset: Option<&'a Edge>,
    clear: Option<&'a Edge>,
}

impl Register<'_> {
    fn forced_value(
        &self,
        document: &Document,
        values: &BTreeMap<String, u64>,
    ) -> Result<Option<u64>, String> {
        let asserted =
            |edge: Option<&Edge>| edge.is_some_and(|edge| document.edge_value(edge, values) == 0);
        match (asserted(self.preset), asserted(self.clear)) {
            (true, true) => Err(format!("{}: PR and CLR cannot both be low", self.node.name)),
            (true, false) => Ok(Some(mask(self.node.width))),
            (false, true) => Ok(Some(0)),
            (false, false) => Ok(None),
        }
    }

    fn capture(
        &self,
        plan: &EvaluationPlan<'_>,
        values: &BTreeMap<String, u64>,
        shared_reset: bool,
    ) -> u64 {
        if self.reset.map_or(shared_reset, |reset| {
            plan.document.edge_value(reset, values) != 0
        }) {
            0
        } else {
            plan.document.edge_value(self.data, values)
        }
    }
}

impl<'a> EvaluationPlan<'a> {
    fn new(document: &'a Document) -> Result<Self, String> {
        document.validate(true)?;
        let order = document
            .order()?
            .iter()
            .map(|id| document.node(id))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            document,
            order,
            drivers: document.drivers(),
        })
    }

    pub(crate) fn combinational(document: &'a Document) -> Result<Self, String> {
        document.require_combinational()?;
        Self::new(document)
    }

    pub(crate) fn packed(&self) -> packed::PackedPlan<'a> {
        packed::PackedPlan::new(self)
    }

    pub(crate) fn outputs(
        &self,
        inputs: &BTreeMap<String, u64>,
    ) -> Result<BTreeMap<String, u64>, String> {
        let values = self.values(inputs, &BTreeMap::new())?;
        Ok(self
            .document
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Output)
            .map(|n| (n.name.clone(), values[&n.id]))
            .collect())
    }

    pub(crate) fn sample(&self, cycle: &CycleInput) -> Result<CycleSample, String> {
        let inputs = self.document.parse_signals(&cycle.inputs, Kind::Input)?;
        let values = self.values(&inputs, &BTreeMap::new())?;
        Ok(CycleSample {
            outputs: self.document.sample_outputs(&values),
            values,
            reset: cycle.reset,
            registers: BTreeMap::new(),
        })
    }

    fn values(
        &self,
        inputs: &BTreeMap<String, u64>,
        registers: &BTreeMap<String, u64>,
    ) -> Result<BTreeMap<String, u64>, String> {
        let mut values: BTreeMap<String, u64> = BTreeMap::new();
        for n in &self.order {
            let id = &n.id;
            let get = |port: &str| {
                self.document
                    .edge_value(self.drivers[&(id.as_str(), port)], &values)
            };
            let value = match n.kind {
                Kind::Module => return Err("Unelaborated module".into()),
                Kind::Input => {
                    let value = *inputs
                        .get(&n.name)
                        .ok_or_else(|| format!("Missing input: {}", n.name))?;
                    if value > mask(n.width) {
                        return Err(format!("Input {} exceeds unsigned {}-bit range; use an explicit width conversion", n.name, n.width));
                    }
                    value
                }
                Kind::Constant => match &n.config {
                    NodeConfig::Constant { value } => n.parse_value(value)?,
                    _ => unreachable!(),
                },
                Kind::Slice => match n.config {
                    NodeConfig::Slice { lsb, .. } => get("a") >> lsb,
                    _ => unreachable!(),
                },
                Kind::Concat => match n.config {
                    NodeConfig::Concat { low_width, .. } => (get("hi") << low_width) | get("lo"),
                    _ => unreachable!(),
                },
                Kind::ZeroExtend => get("a"),
                Kind::SignExtend => match n.config {
                    NodeConfig::SignExtend { input_width } => {
                        let value = get("a");
                        if value & (1u64 << (input_width - 1)) != 0 {
                            value | (mask(n.width) ^ mask(input_width))
                        } else {
                            value
                        }
                    }
                    _ => unreachable!(),
                },
                Kind::Register => registers[id],
                Kind::Output => get("a"),
                Kind::Add => get("a").wrapping_add(get("b")),
                Kind::Sub => get("a").wrapping_sub(get("b")),
                Kind::And => get("a") & get("b"),
                Kind::Nand => !(get("a") & get("b")),
                Kind::Nor => !(get("a") | get("b")),
                Kind::Xnor => !(get("a") ^ get("b")),
                Kind::Or => get("a") | get("b"),
                Kind::Xor => get("a") ^ get("b"),
                Kind::Not => !get("a"),
                Kind::Mux => get(mux_data_port(get("sel"))),
            };
            values.insert(id.clone(), value & mask(n.width));
        }
        Ok(values)
    }

    fn registers(&self) -> Vec<Register<'a>> {
        self.order
            .iter()
            .filter(|node| node.kind == Kind::Register)
            .map(|node| {
                let id = node.id.as_str();
                Register {
                    node,
                    data: self.drivers[&(id, "d")],
                    clock: self.drivers.get(&(id, "clk")).copied(),
                    reset: self.drivers.get(&(id, "rst")).copied(),
                    preset: self.drivers.get(&(id, "pr")).copied(),
                    clear: self.drivers.get(&(id, "clr")).copied(),
                }
            })
            .collect()
    }

    // Settle simultaneous captures and asynchronous overrides before checking derived events again.
    fn settle_registers(
        &self,
        regs: &[Register<'_>],
        levels: &mut [bool],
        states: &mut BTreeMap<String, u64>,
        inputs: &BTreeMap<String, u64>,
        mut values: BTreeMap<String, u64>,
        reset: bool,
    ) -> Result<BTreeMap<String, u64>, String> {
        for wave in 0..=64 {
            let mut changed = false;
            for (reg, level) in regs.iter().zip(levels.iter_mut()) {
                let high = reg
                    .clock
                    .is_some_and(|clock| self.document.edge_value(clock, &values) != 0);
                let rising = high && !*level;
                *level = high;
                let next = reg
                    .forced_value(self.document, &values)?
                    .or_else(|| rising.then(|| reg.capture(self, &values, reset)));
                if let Some(next) = next {
                    let state = states.get_mut(&reg.node.id).expect("register state");
                    changed |= *state != next;
                    *state = next;
                }
            }
            if !changed {
                return Ok(values);
            }
            if wave == 64 {
                return Err("Wired register controls did not settle within 64 event waves".into());
            }
            values = self.values(inputs, states)?;
        }
        unreachable!()
    }
}

impl Document {
    /// Resolve the bits on an edge from a validated, elaborated sample.
    pub fn edge_value(&self, edge: &Edge, values: &BTreeMap<String, u64>) -> u64 {
        let bits = values[&edge.from];
        if edge.source_port == "qn" {
            let source = self.nodes.by_id(&edge.from).expect("validated source");
            if source.kind == Kind::Register {
                return !bits & mask(source.width);
            }
        }
        bits
    }

    pub fn evaluate(
        &self,
        inputs: &BTreeMap<String, u64>,
    ) -> Result<BTreeMap<String, u64>, String> {
        if self.has_modules() {
            return self.flatten()?.evaluate(inputs);
        }
        EvaluationPlan::combinational(self)?.outputs(inputs)
    }
    pub fn require_combinational(&self) -> Result<(), String> {
        if self.has_modules() {
            return self.flatten()?.require_combinational();
        }
        if self.nodes.iter().any(|node| node.kind == Kind::Register) {
            return Err("Sequential circuit requires cycle simulation".into());
        }
        Ok(())
    }
    pub fn combinational_sample(&self, cycle: &CycleInput) -> Result<CycleSample, String> {
        if self.has_modules() {
            return self.flatten()?.combinational_sample(cycle);
        }
        EvaluationPlan::combinational(self)?.sample(cycle)
    }

    pub fn evaluate_signals(
        &self,
        inputs: &BTreeMap<String, u64>,
    ) -> Result<BTreeMap<String, u64>, String> {
        if self.has_modules() {
            return self.flatten()?.evaluate_signals(inputs);
        }
        EvaluationPlan::combinational(self)?.values(inputs, &BTreeMap::new())
    }
    fn sample_outputs(&self, values: &BTreeMap<String, u64>) -> BTreeMap<String, String> {
        self.nodes
            .iter()
            .filter(|n| n.kind == Kind::Output)
            .map(|n| (n.name.clone(), n.decimal(values[&n.id])))
            .collect()
    }
    /// Evaluate the circuit after input-driven clock events, before the shared edge.
    pub fn pre_edge_values(
        &self,
        cycle: &CycleInput,
        previous: Option<&CycleSample>,
    ) -> Result<BTreeMap<String, u64>, String> {
        let inputs = self.parse_signals(&cycle.inputs, Kind::Input)?;
        let mut registers = BTreeMap::new();
        for node in self.nodes.iter().filter(|n| n.kind == Kind::Register) {
            let bits = match previous {
                Some(sample) => *sample
                    .values
                    .get(&node.id)
                    .ok_or("Missing register sample")?,
                None => 0,
            };
            registers.insert(node.id.clone(), bits);
        }
        let plan = EvaluationPlan::new(self)?;
        let values = plan.values(&inputs, &registers)?;
        let regs = plan.registers();
        let mut levels = regs
            .iter()
            .map(|reg| {
                previous
                    .zip(reg.clock)
                    .is_some_and(|(sample, clock)| self.edge_value(clock, &sample.values) != 0)
            })
            .collect::<Vec<_>>();
        plan.settle_registers(
            &regs,
            &mut levels,
            &mut registers,
            &inputs,
            values,
            cycle.reset,
        )
    }

    pub fn simulate_cycles(&self, cycles: &[CycleInput]) -> Result<Vec<CycleSample>, String> {
        if self.has_modules() {
            return self.flatten()?.simulate_cycles(cycles);
        }
        let plan = EvaluationPlan::new(self)?;
        if cycles.len().saturating_mul(self.nodes.len()) > 524_288 {
            return Err("Trace exceeds 524288 node samples; use fewer cycles".into());
        }
        if cycles.is_empty() || cycles.len() > 256 {
            return Err("Supply 1–256 cycles".into());
        }
        let regs = plan.registers();
        if regs.is_empty() {
            return Err("Cycle simulation requires a register".into());
        }
        if !cycles[0].reset && self.requires_first_shared_reset() {
            return Err("Cycle 1 must assert the shared reset".into());
        }
        let mut registers = regs.iter().map(|reg| (reg.node.id.clone(), 0)).collect();
        let mut levels = vec![false; regs.len()];
        let mut samples = Vec::with_capacity(cycles.len());
        for (index, cycle) in cycles.iter().enumerate() {
            let inputs = self.parse_signals(&cycle.inputs, Kind::Input)?;
            let initial = plan.values(&inputs, &registers)?;
            let with_cycle = |error| format!("Cycle {}: {error}", index + 1);
            let before = plan
                .settle_registers(
                    &regs,
                    &mut levels,
                    &mut registers,
                    &inputs,
                    initial,
                    cycle.reset,
                )
                .map_err(with_cycle)?;
            for reg in regs.iter().filter(|reg| reg.clock.is_none()) {
                *registers.get_mut(&reg.node.id).expect("register state") = reg
                    .forced_value(self, &before)
                    .map_err(with_cycle)?
                    .unwrap_or_else(|| reg.capture(&plan, &before, cycle.reset));
            }
            let after = plan.values(&inputs, &registers)?;
            let after = plan
                .settle_registers(
                    &regs,
                    &mut levels,
                    &mut registers,
                    &inputs,
                    after,
                    cycle.reset,
                )
                .map_err(with_cycle)?;
            samples.push(CycleSample {
                reset: cycle.reset,
                outputs: self.sample_outputs(&after),
                values: after,
                registers: self
                    .nodes
                    .iter()
                    .filter(|node| node.kind == Kind::Register)
                    .map(|node| (node.name.clone(), node.decimal(registers[&node.id])))
                    .collect(),
            });
        }
        Ok(samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asynchronous_controls_force_the_register_at_a_steady_clock() {
        let doc: Document = serde_json::from_value(json!({"name":"AsyncDff","nodes":[
            {"id":"data","name":"data_in","kind":"input","width":4,"x":0,"y":0},
            {"id":"clock","name":"clock","kind":"input","width":1,"x":0,"y":330},
            {"id":"preset","name":"preset_n","kind":"input","width":1,"x":0,"y":660},
            {"id":"clear","name":"clear_n","kind":"input","width":1,"x":0,"y":990},
            {"id":"ff","name":"ff","kind":"register","width":4,"x":400,"y":340},
            {"id":"q","name":"q_out","kind":"output","width":4,"x":900,"y":200},
            {"id":"qn","name":"qn_out","kind":"output","width":4,"x":900,"y":520}
        ],"edges":[
            {"id":"dw","from":"data","to":"ff","port":"d"},
            {"id":"cw","from":"clock","to":"ff","port":"clk"},
            {"id":"pw","from":"preset","to":"ff","port":"pr"},
            {"id":"rw","from":"clear","to":"ff","port":"clr"},
            {"id":"qw","from":"ff","to":"q","port":"a"},
            {"id":"qnw","from":"ff","source_port":"qn","to":"qn","port":"a"}
        ]}))
        .unwrap();
        let inputs = [
            (0, 1, 0, false),
            (0, 0, 1, false),
            (0, 1, 1, false),
            (0, 1, 0, false),
            (0, 1, 1, false),
            (1, 1, 1, false),
            (1, 0, 1, false),
            (0, 0, 1, true),
            (1, 0, 1, true),
            (1, 1, 1, true),
            (0, 1, 1, true),
            (1, 1, 1, true),
        ];
        let cycles = inputs.map(
            |(clock, preset, clear, reset): (u8, u8, u8, bool)| CycleInput {
                reset,
                inputs: BTreeMap::from([
                    ("data_in".into(), "10".into()),
                    ("clock".into(), clock.to_string()),
                    ("preset_n".into(), preset.to_string()),
                    ("clear_n".into(), clear.to_string()),
                ]),
            },
        );
        let expected = [0, 15, 15, 0, 0, 10, 15, 15, 15, 15, 15, 0];
        let (nested, _) = doc.group_module(&["ff".into()], "Cell").unwrap();
        for graph in [&doc, &nested] {
            for (sample, q) in graph.simulate_cycles(&cycles).unwrap().iter().zip(expected) {
                assert_eq!(sample.outputs["q_out"], q.to_string());
                assert_eq!(sample.outputs["qn_out"], (15 - q).to_string());
            }
        }
        let mut invalid = cycles;
        invalid[1].inputs.insert("clear_n".into(), "0".into());
        assert_eq!(
            doc.simulate_cycles(&invalid).unwrap_err(),
            "Cycle 2: ff: PR and CLR cannot both be low"
        );
        let source = doc.rtl().unwrap();
        assert!(
            source.contains("always @(posedge n_clock or negedge n_preset_n or negedge n_clear_n)")
        );
        assert!(source.contains("(!n_preset_n ? 4'bx : 4'd0)"));
        let smaller = doc.nodes.by_id("ff").unwrap();
        assert_eq!(
            (smaller.inputs()[3], smaller.input_signed("clr")),
            (("pr", 1), Some(false))
        );
    }

    #[test]
    fn wired_registers_hold_reset_and_cascade_through_the_inverted_port() {
        let doc: Document = serde_json::from_value(json!({"name":"DFlipFlops","nodes":[
            {"id":"data","name":"data","kind":"input","width":1,"x":0,"y":0},
            {"id":"clock","name":"clock","kind":"input","width":1,"x":0,"y":320},
            {"id":"clear","name":"clear","kind":"input","width":1,"x":0,"y":640},
            {"id":"one","name":"one","kind":"constant","width":1,"config":{"type":"constant","value":"1"},"x":0,"y":960},
            {"id":"a","name":"ff_a","kind":"register","width":1,"x":350,"y":0},
            {"id":"b","name":"ff_b","kind":"register","width":1,"x":350,"y":400},
            {"id":"q","name":"value","kind":"output","width":1,"x":700,"y":0},
            {"id":"qn","name":"inverted","kind":"output","width":1,"x":700,"y":320},
            {"id":"cascade","name":"cascade","kind":"output","width":1,"x":700,"y":640}
        ],"edges":[
            {"id":"ad","from":"data","to":"a","port":"d"},
            {"id":"ac","from":"clock","to":"a","port":"clk"},
            {"id":"ar","from":"clear","to":"a","port":"rst"},
            {"id":"bd","from":"one","to":"b","port":"d"},
            {"id":"bc","from":"a","source_port":"qn","to":"b","port":"clk"},
            {"id":"br","from":"clear","to":"b","port":"rst"},
            {"id":"aq","from":"a","to":"q","port":"a"},
            {"id":"an","from":"a","source_port":"qn","to":"qn","port":"a"},
            {"id":"bq","from":"b","to":"cascade","port":"a"}
        ]})).unwrap();
        let cycles = [
            (0, 1, 1),
            (1, 1, 0),
            (1, 0, 0),
            (1, 1, 0),
            (1, 1, 1),
            (1, 0, 1),
            (1, 1, 1),
            (1, 0, 0),
            (1, 1, 0),
            (1, 0, 0),
            (0, 1, 0),
        ]
        .map(|(data, clock, clear): (u8, u8, u8)| CycleInput {
            reset: false,
            inputs: BTreeMap::from([
                ("data".into(), data.to_string()),
                ("clock".into(), clock.to_string()),
                ("clear".into(), clear.to_string()),
            ]),
        });
        let samples = doc.simulate_cycles(&cycles).unwrap();
        assert_eq!(
            samples
                .iter()
                .map(|s| s.outputs["value"].as_str())
                .collect::<Vec<_>>(),
            ["0", "0", "0", "1", "1", "1", "0", "0", "1", "1", "0"]
        );
        assert!(samples
            .iter()
            .all(|s| s.outputs["inverted"] != s.outputs["value"]));
        assert!(samples[..10].iter().all(|s| s.outputs["cascade"] == "0"));
        assert_eq!(samples[10].outputs["cascade"], "1");
        let (nested, _) = doc.group_module(&["a".into(), "b".into()], "Pair").unwrap();
        let nested_samples = nested.simulate_cycles(&cycles).unwrap();
        assert!(samples
            .iter()
            .zip(nested_samples)
            .all(|(a, b)| a.outputs == b.outputs));
        let rtl = nested.rtl().unwrap();
        assert!(rtl.contains("always @(posedge las_out_4_ff_a_qn) n_ff_b"));
        assert!(rtl.contains("assign las_out_4_ff_a_qn = ~n_ff_a;"));
        let mut invalid = doc;
        invalid.nodes.update("clock", |n| n.width = 2).unwrap();
        assert!(invalid
            .validate(false)
            .unwrap_err()
            .contains("Width mismatch"));
    }
}
