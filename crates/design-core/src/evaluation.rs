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

/// Sampled bits with a mask for unknown bits. Unknown bits carry no numeric value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct LogicValue {
    pub bits: u64,
    pub unknown: u64,
}

pub type SignalSample = BTreeMap<String, LogicValue>;

impl LogicValue {
    const X: Self = Self {
        bits: 0,
        unknown: 1,
    };

    pub fn known(bits: u64) -> Self {
        Self { bits, unknown: 0 }
    }

    fn bounded(self, width: u8) -> Self {
        Self {
            bits: self.bits & !self.unknown & mask(width),
            unknown: self.unknown & mask(width),
        }
    }

    fn inverted(self) -> Self {
        Self {
            bits: !self.bits & !self.unknown,
            unknown: self.unknown,
        }
    }

    fn and(self, rhs: Self) -> Self {
        let bits = self.bits & rhs.bits;
        Self {
            bits,
            unknown: ((self.bits | self.unknown) & (rhs.bits | rhs.unknown)) & !bits,
        }
    }

    fn or(self, rhs: Self) -> Self {
        let bits = self.bits | rhs.bits;
        Self {
            bits,
            unknown: (self.unknown | rhs.unknown) & !bits,
        }
    }

    fn xor(self, rhs: Self) -> Self {
        let unknown = self.unknown | rhs.unknown;
        Self {
            bits: (self.bits ^ rhs.bits) & !unknown,
            unknown,
        }
    }

    fn choose(self, yes: Self, no: Self) -> Self {
        match (self.bits, self.unknown) {
            (1, _) => yes,
            (0, 0) => no,
            _ => {
                let unknown = yes.unknown | no.unknown | (yes.bits ^ no.bits);
                Self {
                    bits: yes.bits & !unknown,
                    unknown,
                }
            }
        }
    }

    fn eq_literal(self, literal: u64) -> Self {
        if (self.bits ^ literal) & !self.unknown != 0 {
            Self::known(0)
        } else if self.unknown != 0 {
            Self::X
        } else {
            Self::known(1)
        }
    }

    fn rising_from(self, previous: Self) -> bool {
        (self.bits == 1 && previous.bits != 1) || (self == Self::X && previous == Self::known(0))
    }

    fn falling_from(self, previous: Self) -> bool {
        self.inverted()
            .bounded(1)
            .rising_from(previous.inverted().bounded(1))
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
    fn controls(&self, doc: &Document, values: &SignalSample) -> [LogicValue; 3] {
        let read = |edge: Option<&Edge>, default| {
            edge.map_or(default, |edge| doc.observed_edge(edge, values))
        };
        [
            read(self.clock, LogicValue::known(0)),
            read(self.preset, LogicValue::known(1)),
            read(self.clear, LogicValue::known(1)),
        ]
    }

    fn capture(
        &self,
        doc: &Document,
        values: &SignalSample,
        controls: [LogicValue; 3],
        shared_reset: bool,
    ) -> Result<LogicValue, String> {
        let [_, preset, clear] = controls;
        if clear == LogicValue::known(0) {
            if preset == LogicValue::known(0) {
                return Err(format!("{}: PR and CLR cannot both be low", self.node.name));
            }
            return Ok(preset.choose(
                LogicValue::known(0),
                LogicValue {
                    bits: 0,
                    unknown: mask(self.node.width),
                },
            ));
        }
        if preset == LogicValue::known(0) {
            return Ok(LogicValue::known(mask(self.node.width)));
        }
        let reset = self
            .reset
            .map_or(LogicValue::known(u64::from(shared_reset)), |edge| {
                doc.observed_edge(edge, values)
            });
        Ok(reset.choose(LogicValue::known(0), doc.observed_edge(self.data, values)))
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
        registers: &SignalSample,
    ) -> Result<BTreeMap<String, u64>, String> {
        known_values(self.observe(inputs, registers)?)
    }

    fn observe(
        &self,
        inputs: &BTreeMap<String, u64>,
        registers: &SignalSample,
    ) -> Result<SignalSample, String> {
        let mut values = SignalSample::new();
        for n in &self.order {
            let id = &n.id;
            let get = |port: &str| {
                self.document
                    .observed_edge(self.drivers[&(id.as_str(), port)], &values)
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
                    LogicValue::known(value)
                }
                Kind::Constant => match &n.config {
                    NodeConfig::Constant { value } => LogicValue::known(n.parse_value(value)?),
                    _ => unreachable!(),
                },
                Kind::Slice => match n.config {
                    NodeConfig::Slice { lsb, .. } => {
                        let a = get("a");
                        LogicValue {
                            bits: a.bits >> lsb,
                            unknown: a.unknown >> lsb,
                        }
                    }
                    _ => unreachable!(),
                },
                Kind::Concat => match n.config {
                    NodeConfig::Concat { low_width, .. } => {
                        let (hi, lo) = (get("hi"), get("lo"));
                        LogicValue {
                            bits: (hi.bits << low_width) | lo.bits,
                            unknown: (hi.unknown << low_width) | lo.unknown,
                        }
                    }
                    _ => unreachable!(),
                },
                Kind::SignExtend => match n.config {
                    NodeConfig::SignExtend { input_width } => {
                        let mut a = get("a");
                        let sign = 1 << (input_width - 1);
                        let padding = mask(n.width) ^ mask(input_width);
                        if a.bits & sign != 0 {
                            a.bits |= padding;
                        }
                        if a.unknown & sign != 0 {
                            a.unknown |= padding;
                        }
                        a
                    }
                    _ => unreachable!(),
                },
                Kind::Register => registers[id],
                Kind::ZeroExtend | Kind::Output => get("a"),
                Kind::Add | Kind::Sub => {
                    let (a, b) = (get("a"), get("b"));
                    if a.unknown | b.unknown != 0 {
                        LogicValue {
                            bits: 0,
                            unknown: mask(n.width),
                        }
                    } else if n.kind == Kind::Add {
                        LogicValue::known(a.bits.wrapping_add(b.bits))
                    } else {
                        LogicValue::known(a.bits.wrapping_sub(b.bits))
                    }
                }
                Kind::And => get("a").and(get("b")),
                Kind::Nand => get("a").and(get("b")).inverted(),
                Kind::Nor => get("a").or(get("b")).inverted(),
                Kind::Xnor => get("a").xor(get("b")).inverted(),
                Kind::Or => get("a").or(get("b")),
                Kind::Xor => get("a").xor(get("b")),
                Kind::Not => get("a").inverted(),
                Kind::Mux => {
                    let sel = get("sel");
                    sel.eq_literal(0)
                        .choose(get("d0"), sel.eq_literal(1).choose(get("d1"), get("d2")))
                }
            };
            values.insert(id.clone(), value.bounded(n.width));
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

    // Evaluate each wave from a single snapshot, like nonblocking RTL updates.
    fn settle_registers(
        &self,
        regs: &[Register<'_>],
        levels: &mut [[LogicValue; 3]],
        states: &mut SignalSample,
        inputs: &BTreeMap<String, u64>,
        mut values: SignalSample,
        reset: bool,
    ) -> Result<SignalSample, String> {
        for wave in 0..=64 {
            let mut changed = false;
            for (reg, previous) in regs.iter().zip(levels.iter_mut()) {
                let controls = reg.controls(self.document, &values);
                let [clock, preset, clear] = controls;
                let triggered = clock.rising_from(previous[0])
                    || preset.falling_from(previous[1])
                    || clear.falling_from(previous[2]);
                *previous = controls;
                if preset == LogicValue::known(0) && clear == LogicValue::known(0) {
                    return Err(format!("{}: PR and CLR cannot both be low", reg.node.name));
                }
                if triggered {
                    let next = reg.capture(self.document, &values, controls, reset)?;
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
            values = self.observe(inputs, states)?;
        }
        unreachable!()
    }
}

fn known_values(values: SignalSample) -> Result<BTreeMap<String, u64>, String> {
    values
        .into_iter()
        .map(|(id, value)| {
            if value.unknown == 0 {
                Ok((id, value.bits))
            } else {
                Err(format!("{id} contains X/Z"))
            }
        })
        .collect()
}

impl CycleSample {
    pub fn from_observation<'a>(
        cycle: &CycleInput,
        values: SignalSample,
        nodes: impl IntoIterator<Item = &'a Node>,
        index: usize,
    ) -> Result<Self, String> {
        let values =
            known_values(values).map_err(|error| format!("Cycle {}: {error}", index + 1))?;
        let mut outputs = BTreeMap::new();
        let mut registers = BTreeMap::new();
        for node in nodes {
            let signals = match node.kind {
                Kind::Output => &mut outputs,
                Kind::Register => &mut registers,
                _ => continue,
            };
            let bits = values.get(&node.id).ok_or("Missing observed signal")?;
            signals.insert(node.name.clone(), node.decimal(*bits));
        }
        Ok(Self {
            reset: cycle.reset,
            outputs,
            registers,
            values,
        })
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

    fn observed_edge(&self, edge: &Edge, values: &SignalSample) -> LogicValue {
        let value = values[&edge.from];
        if edge.source_port == "qn" {
            let source = self.nodes.by_id(&edge.from).expect("validated source");
            if source.kind == Kind::Register {
                return value.inverted().bounded(source.width);
            }
        }
        value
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
        let plan = EvaluationPlan::new(self)?;
        let regs = plan.registers();
        let mut registers = initial_registers(&regs);
        let mut levels = vec![[LogicValue::X; 3]; regs.len()];
        if let Some(sample) = previous {
            let prior: SignalSample = sample
                .values
                .iter()
                .map(|(id, &bits)| (id.clone(), LogicValue::known(bits)))
                .collect();
            for (reg, level) in regs.iter().zip(&mut levels) {
                *level = reg.controls(self, &prior);
                registers.insert(reg.node.id.clone(), prior[&reg.node.id]);
            }
        }
        let values = plan.observe(&inputs, &registers)?;
        let observed = plan.settle_registers(
            &regs,
            &mut levels,
            &mut registers,
            &inputs,
            values,
            cycle.reset,
        )?;
        // Omit X values from the numeric fan-in view before initialization.
        Ok(observed
            .into_iter()
            .filter_map(|(id, value)| (value.unknown == 0).then_some((id, value.bits)))
            .collect())
    }

    pub fn simulate_cycles(&self, cycles: &[CycleInput]) -> Result<Vec<CycleSample>, String> {
        if self.has_modules() {
            let (flat, origins) = self.flatten_with_origins()?;
            return flat.simulate_numeric(cycles, &origins, "en");
        }
        self.simulate_numeric(cycles, &Default::default(), "en")
    }

    pub fn simulate_numeric(
        &self,
        cycles: &[CycleInput],
        origins: &crate::modules::ElaborationOrigins,
        locale: &str,
    ) -> Result<Vec<CycleSample>, String> {
        if !self.nodes.iter().any(|node| node.kind == Kind::Register) {
            return Err("Cycle simulation requires a register".into());
        }
        let observed = self.observe_cycles(cycles)?;
        let unknown = self.first_unknown_registers(&observed, origins);
        if !unknown.is_empty() {
            return Err(describe_unknown(&unknown, locale, "Rust"));
        }
        self.numeric_samples(cycles, observed)
    }

    /// Sample the elaborated document after each row settles, retaining X bits.
    pub fn observe_cycles(&self, cycles: &[CycleInput]) -> Result<Vec<SignalSample>, String> {
        let plan = EvaluationPlan::new(self)?;
        if cycles.len().saturating_mul(self.nodes.len()) > 524_288 {
            return Err("Trace exceeds 524288 node samples; use fewer cycles".into());
        }
        if cycles.is_empty() || cycles.len() > 256 {
            return Err("Supply 1–256 cycles".into());
        }
        let regs = plan.registers();
        if !cycles[0].reset && self.requires_first_shared_reset() {
            return Err("Cycle 1 must assert the shared reset".into());
        }
        let mut registers = initial_registers(&regs);
        let mut levels = vec![[LogicValue::X; 3]; regs.len()];
        let mut samples = Vec::with_capacity(cycles.len());
        for (index, cycle) in cycles.iter().enumerate() {
            let inputs = self.parse_signals(&cycle.inputs, Kind::Input)?;
            let initial = plan.observe(&inputs, &registers)?;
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
                let controls = reg.controls(self, &before);
                let next = reg
                    .capture(self, &before, controls, cycle.reset)
                    .map_err(with_cycle)?;
                *registers.get_mut(&reg.node.id).expect("register state") = next;
            }
            let after = plan.observe(&inputs, &registers)?;
            samples.push(
                plan.settle_registers(
                    &regs,
                    &mut levels,
                    &mut registers,
                    &inputs,
                    after,
                    cycle.reset,
                )
                .map_err(with_cycle)?,
            );
        }
        Ok(samples)
    }

    pub fn numeric_samples(
        &self,
        cycles: &[CycleInput],
        observed: Vec<SignalSample>,
    ) -> Result<Vec<CycleSample>, String> {
        cycles
            .iter()
            .zip(observed)
            .enumerate()
            .map(|(index, (cycle, values))| {
                CycleSample::from_observation(cycle, values, &self.nodes, index)
            })
            .collect()
    }

    pub fn first_unknown_registers(
        &self,
        samples: &[SignalSample],
        origins: &crate::modules::ElaborationOrigins,
    ) -> BTreeMap<String, usize> {
        self.nodes
            .iter()
            .filter(|node| node.kind == Kind::Register)
            .filter_map(|node| {
                let cycle = samples
                    .iter()
                    .position(|sample| sample[&node.id].unknown != 0)?
                    + 1;
                let path = origins.nodes.get(&node.id).map_or_else(
                    || node.name.clone(),
                    |(path, _)| {
                        format!(
                            "{}/{}",
                            origins.instances[path].display_path, origins.node_names[&node.id]
                        )
                    },
                );
                Some((path, cycle))
            })
            .collect()
    }
}

fn initial_registers(regs: &[Register<'_>]) -> SignalSample {
    regs.iter()
        .map(|reg| {
            (
                reg.node.id.clone(),
                LogicValue {
                    bits: 0,
                    unknown: mask(reg.node.width),
                },
            )
        })
        .collect()
}

pub fn describe_unknown(registers: &BTreeMap<String, usize>, locale: &str, engine: &str) -> String {
    let heading = match locale {
        "ja" => "レジスタ出力にXが残っています（最初のサイクル）",
        "zh" | "zh-CN" => "寄存器输出含 X（首次出现的周期）",
        _ => "Register outputs contain X (first cycle)",
    };
    let entries = registers
        .iter()
        .map(|(path, cycle)| format!("{path} [#{cycle}]"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{engine} · {heading} · {entries}")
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
