use crate::entities::{Entities, Entity};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Input,
    Output,
    Add,
    Sub,
    And,
    Nand,
    Nor,
    Xnor,
    Or,
    Xor,
    Not,
    Mux,
    Register,
    Constant,
    Slice,
    Concat,
    ZeroExtend,
    SignExtend,
    Module,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodeConfig {
    #[default]
    None,
    Module {
        definition: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width_override: Option<u8>,
        inputs: Vec<ModulePort>,
        outputs: Vec<ModulePort>,
    },
    Constant {
        value: String,
    },
    Slice {
        input_width: u8,
        lsb: u8,
    },
    ZeroExtend {
        input_width: u8,
    },
    SignExtend {
        input_width: u8,
    },
    Concat {
        high_width: u8,
        low_width: u8,
    },
}
impl NodeConfig {
    fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModulePort {
    pub name: String,
    pub width: u8,
    #[serde(default)]
    pub signed: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModuleDefinition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_parameter: Option<u8>,
    pub nodes: Entities<Node>,
    pub edges: Entities<Edge>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub width: u8,
    #[serde(default, skip_serializing_if = "is_false")]
    pub signed: bool,
    #[serde(default, skip_serializing_if = "NodeConfig::is_none")]
    pub config: NodeConfig,
    pub x: f32,
    pub y: f32,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub id: String,
    pub from: String,
    #[serde(
        default = "default_source_port",
        skip_serializing_if = "is_default_source_port"
    )]
    pub source_port: String,
    pub to: String,
    pub port: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub name: String,
    pub nodes: Entities<Node>,
    pub edges: Entities<Edge>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modules: BTreeMap<String, std::sync::Arc<ModuleDefinition>>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub node: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CycleInput {
    pub reset: bool,
    pub inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CycleSample {
    /// Post-edge values keyed by stable node ID, retained in Rust for annotation.
    #[serde(skip_serializing)]
    pub values: BTreeMap<String, u64>,
    pub reset: bool,
    pub outputs: BTreeMap<String, String>,
    pub registers: BTreeMap<String, String>,
}

pub fn valid_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_alphabetic()
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && ![
            "module",
            "endmodule",
            "input",
            "output",
            "wire",
            "reg",
            "assign",
            "always",
            "begin",
            "end",
            "logic",
            "if",
            "else",
            "case",
            "endcase",
            "generate",
            "endgenerate",
            "integer",
            "parameter",
            "localparam",
            "signed",
            "unsigned",
            "initial",
            "for",
            "while",
            "function",
            "endfunction",
            "task",
            "endtask",
            "inout",
            "tri",
            "supply0",
            "supply1",
        ]
        .contains(&s)
}
pub fn default_source_port() -> String {
    "y".into()
}
fn is_default_source_port(port: &String) -> bool {
    port == "y"
}
impl Kind {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
            Self::Add => "add",
            Self::Sub => "sub",
            Self::And => "and",
            Self::Nand => "nand",
            Self::Nor => "nor",
            Self::Xnor => "xnor",
            Self::Or => "or",
            Self::Xor => "xor",
            Self::Not => "not",
            Self::Mux => "mux",
            Self::Register => "register",
            Self::Constant => "constant",
            Self::Slice => "slice",
            Self::Concat => "concat",
            Self::ZeroExtend => "zero_extend",
            Self::SignExtend => "sign_extend",
            Self::Module => "module",
        }
    }

    pub fn input_names(&self) -> &'static [&'static str] {
        match self {
            Self::Input | Self::Constant | Self::Module => &[],
            Self::Slice | Self::ZeroExtend | Self::SignExtend => &["a"],
            Self::Concat => &["hi", "lo"],
            Self::Register => &["d", "clk", "rst", "pr", "clr"],
            Self::Output | Self::Not => &["a"],
            Self::Mux => &["d0", "d1", "d2", "sel"],
            _ => &["a", "b"],
        }
    }
}
pub const NODE_WIDTH: f32 = 288.;

pub(crate) fn valid_coordinate(value: f32) -> bool {
    value.abs() <= 100_000.
}
fn height_for_rows(rows: usize) -> f32 {
    NODE_WIDTH.max((rows + 1) as f32 * 64.)
}
/// Default height for a primitive without an instance-specific interface.
pub fn node_height(kind: &Kind) -> f32 {
    if *kind == Kind::Register {
        // Keep the footprint of saved register placements when exposing optional pins.
        return NODE_WIDTH;
    }
    height_for_rows(kind.input_names().len())
}
fn is_false(value: &bool) -> bool {
    !value
}
impl Node {
    pub fn height(&self) -> f32 {
        match &self.config {
            NodeConfig::Module {
                inputs, outputs, ..
            } => height_for_rows(inputs.len().max(outputs.len())),
            _ => node_height(&self.kind),
        }
    }
    pub fn outputs(&self) -> Vec<(&str, u8, bool)> {
        match &self.config {
            NodeConfig::Module { outputs, .. } => outputs
                .iter()
                .map(|p| (p.name.as_str(), p.width, p.signed))
                .collect(),
            _ if self.kind == Kind::Output => vec![],
            _ if self.kind == Kind::Register => vec![
                ("y", self.width, self.signed),
                ("qn", self.width, self.signed),
            ],
            _ => vec![("y", self.width, self.signed)],
        }
    }
    pub fn output(&self, port: &str) -> Result<(u8, bool), String> {
        self.outputs()
            .into_iter()
            .find(|p| p.0 == port)
            .map(|(_, w, s)| (w, s))
            .ok_or_else(|| format!("Unknown source port: {}.{port}", self.name))
    }
    pub fn input_signed(&self, port: &str) -> Option<bool> {
        if let NodeConfig::Module { inputs, .. } = &self.config {
            return inputs.iter().find(|p| p.name == port).map(|p| p.signed);
        }
        if port == "sel" || !self.input_required(port) {
            Some(false)
        } else if matches!(self.kind, Kind::ZeroExtend | Kind::SignExtend) {
            None
        } else {
            Some(self.signed)
        }
    }
    pub fn input_required(&self, port: &str) -> bool {
        !(self.kind == Kind::Register && matches!(port, "clk" | "rst" | "pr" | "clr"))
    }
    pub fn parse_value(&self, text: &str) -> Result<u64, String> {
        parse_typed_value(text, self.width, self.signed)
    }
    pub fn decimal(&self, bits: u64) -> String {
        if self.signed {
            signed_value(bits, self.width).to_string()
        } else {
            bits.to_string()
        }
    }

    pub fn inputs(&self) -> Vec<(&str, u8)> {
        if let NodeConfig::Module { inputs, .. } = &self.config {
            return inputs.iter().map(|p| (p.name.as_str(), p.width)).collect();
        }
        self.kind
            .input_names()
            .iter()
            .map(|&name| {
                (
                    name,
                    match (&self.config, name) {
                        (
                            NodeConfig::Slice { input_width, .. }
                            | NodeConfig::ZeroExtend { input_width }
                            | NodeConfig::SignExtend { input_width },
                            "a",
                        ) => *input_width,
                        (NodeConfig::Concat { high_width, .. }, "hi") => *high_width,
                        (NodeConfig::Concat { low_width, .. }, "lo") => *low_width,
                        (_, "sel") => 2,
                        (_, "clk" | "rst" | "pr" | "clr") => 1,
                        _ => self.width,
                    },
                )
            })
            .collect()
    }
}

pub(crate) fn module_output_signal(node: &Node, port: &str) -> String {
    named_module_output(&node.name, port)
}

pub(crate) fn named_module_output(name: &str, port: &str) -> String {
    format!("las_out_{}_{}_{}", name.len(), name, port)
}

const INACTIVE_ASYNC_CONTROL: &str = "1'b1";

pub(crate) fn register_control_default(port: &str) -> Option<&'static str> {
    match port {
        "clk" => Some("las_clk"),
        "rst" => Some("las_reset"),
        "pr" | "clr" => Some(INACTIVE_ASYNC_CONTROL),
        _ => None,
    }
}

pub(crate) fn parse_port_values(
    ports: &BTreeMap<&str, &Node>,
    values: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, u64>, String> {
    if values.keys().map(String::as_str).ne(ports.keys().copied()) {
        return Err("Supply exactly the design signal names".into());
    }
    values
        .iter()
        .map(|(name, value)| {
            Ok((
                name.clone(),
                ports[name.as_str()]
                    .parse_value(value)
                    .map_err(|e| format!("{name}: {e}"))?,
            ))
        })
        .collect()
}

impl Document {
    pub fn parse_signals(
        &self,
        values: &BTreeMap<String, String>,
        kind: Kind,
    ) -> Result<BTreeMap<String, u64>, String> {
        parse_port_values(&self.signal_ports(kind), values)
    }
    pub(crate) fn signal_ports(&self, kind: Kind) -> BTreeMap<&str, &Node> {
        self.nodes
            .iter()
            .filter(|node| node.kind == kind)
            .map(|node| (node.name.as_str(), node))
            .collect()
    }
    pub fn format_outputs(&self, values: &BTreeMap<String, u64>) -> BTreeMap<String, String> {
        self.nodes
            .iter()
            .filter(|n| n.kind == Kind::Output)
            .map(|n| (n.name.clone(), n.decimal(values[&n.name])))
            .collect()
    }
    /// Propagate the equality constraints on connected data ports, including feedback.
    /// Extension inputs are explicit conversion boundaries; selectors stay unsigned.
    pub fn set_signed(&self, id: &str, signed: bool) -> Result<Self, String> {
        self.node(id)?;
        let mut neighbors: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for e in &self.edges {
            let target = self.node(&e.to)?;
            if e.port != "sel"
                && target.input_required(&e.port)
                && target.input_signed(&e.port).is_some()
            {
                neighbors.entry(&e.from).or_default().push(&e.to);
                neighbors.entry(&e.to).or_default().push(&e.from);
            }
        }
        let mut seen = BTreeSet::new();
        let mut queue = vec![id];
        while let Some(next) = queue.pop() {
            if seen.insert(next) {
                if let Some(edges) = neighbors.get(next) {
                    queue.extend(edges);
                }
            }
        }
        let mut doc = self.clone();
        for id in seen {
            doc.nodes.update(id, |n| n.signed = signed)?;
        }
        doc.validate(false)?;
        Ok(doc)
    }

    pub fn encoded_len(&self) -> usize {
        b"{\"name\":,\"nodes\":,\"edges\":}".len()
            + crate::encoded_size(&self.name)
            + self.nodes.encoded_len()
            + self.edges.encoded_len()
            + if self.modules.is_empty() {
                0
            } else {
                11 + crate::encoded_size(&self.modules)
            }
    }

    pub fn demo() -> Self {
        let specs = [
            ("a", Kind::Input, 32, 40., 80.),
            ("b", Kind::Input, 32, 40., 400.),
            ("op", Kind::Input, 2, 40., 720.),
            ("add", Kind::Add, 32, 400., 70.),
            ("bit_and", Kind::And, 32, 400., 390.),
            ("bit_xor", Kind::Xor, 32, 400., 710.),
            ("select", Kind::Mux, 32, 760., 380.),
            ("result", Kind::Output, 32, 1120., 400.),
        ];
        let nodes = specs
            .into_iter()
            .map(|(id, kind, width, x, y)| Node {
                signed: false,
                config: Default::default(),
                id: id.into(),
                name: id.into(),
                kind,
                width,
                x,
                y,
            })
            .collect();
        let mut edges = vec![];
        for to in ["add", "bit_and", "bit_xor"] {
            for port in ["a", "b"] {
                edges.push(Edge {
                    source_port: "y".into(),
                    id: format!("{port}_{to}"),
                    from: port.into(),
                    to: to.into(),
                    port: port.into(),
                });
            }
        }
        for (from, port) in [
            ("add", "d0"),
            ("bit_and", "d1"),
            ("bit_xor", "d2"),
            ("op", "sel"),
        ] {
            edges.push(Edge {
                source_port: "y".into(),
                id: format!("{from}_select"),
                from: from.into(),
                to: "select".into(),
                port: port.into(),
            });
        }
        edges.push(Edge {
            source_port: "y".into(),
            id: "select_result".into(),
            from: "select".into(),
            to: "result".into(),
            port: "a".into(),
        });
        Self {
            modules: Default::default(),
            name: "ALU32".into(),
            nodes,
            edges: edges.into(),
        }
    }
    pub fn node(&self, id: &str) -> Result<&Node, String> {
        self.nodes
            .by_id(id)
            .ok_or_else(|| format!("Unknown node: {id}"))
    }
    pub fn validate(&self, complete: bool) -> Result<(), String> {
        if !valid_identifier(&self.name) {
            return Err("Invalid module identifier".into());
        }
        if self.nodes.len() > 2000 || self.edges.len() > 8000 {
            return Err("Design size limit exceeded".into());
        }
        if self.modules.len() > 64 {
            return Err("At most 64 module definitions".into());
        }
        for (name, def) in &self.modules {
            if !valid_identifier(name) {
                return Err("Invalid module definition name".into());
            }
            let (inputs, outputs) = def.ports();
            if inputs.len() > 16 || outputs.is_empty() || outputs.len() > 16 {
                return Err("Module interface exceeds 16 ports per side or has no output".into());
            }
            if def.width_parameter.is_some_and(|width| {
                !(1..=64).contains(&width)
                    || !inputs
                        .iter()
                        .chain(&outputs)
                        .any(|port| port.width == width)
            }) {
                return Err(format!(
                    "{name}: WIDTH must match an interface port (1–64 bits)"
                ));
            }
            let definition = Document {
                name: name.clone(),
                nodes: def.nodes.clone(),
                edges: def.edges.clone(),
                modules: self.modules.clone(),
            };
            definition.flatten()?.validate(false)?;
        }
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for n in &self.nodes {
            if !valid_identifier(&n.id)
                || !valid_identifier(&n.name)
                || !ids.insert(&n.id)
                || !names.insert(&n.name)
            {
                return Err("Node IDs and names must be unique HDL identifiers".into());
            }
            if n.width == 0 || n.width > 64 {
                return Err("Width must be 1–64 bits".into());
            }
            match (&n.kind, &n.config) {
                (
                    Kind::Module,
                    NodeConfig::Module {
                        definition,
                        width_override,
                        inputs,
                        outputs,
                    },
                ) => {
                    let def = self
                        .modules
                        .get(definition)
                        .ok_or("Unknown module definition")?;
                    let (expected_in, expected_out) = def.resolved_ports(*width_override)?;
                    if *inputs != expected_in
                        || *outputs != expected_out
                        || width_override.is_some()
                            && Some(n.width) != expected_out.iter().map(|p| p.width).max()
                    {
                        return Err("Module interface does not match its definition".into());
                    }
                }
                (Kind::Module, _) => return Err("Missing module definition".into()),
                (Kind::Constant, NodeConfig::Constant { value }) => {
                    if value.len() > 20 || n.parse_value(value)? > mask(n.width) {
                        return Err(format!(
                            "Constant {} exceeds unsigned {}-bit range",
                            n.name, n.width
                        ));
                    }
                }
                (Kind::Slice, NodeConfig::Slice { input_width, lsb }) => {
                    if !(1..=64).contains(input_width)
                        || u16::from(*lsb) + u16::from(n.width) > u16::from(*input_width)
                    {
                        return Err(
                            "Slice range must fit the declared input width (1–64 bits)".into()
                        );
                    }
                }
                (
                    Kind::Concat,
                    NodeConfig::Concat {
                        high_width,
                        low_width,
                    },
                ) => {
                    if *high_width == 0
                        || *low_width == 0
                        || u16::from(*high_width) + u16::from(*low_width) != u16::from(n.width)
                    {
                        return Err(
                            "Concat output width must equal hi + lo (both nonzero, total ≤64)"
                                .into(),
                        );
                    }
                }
                (Kind::ZeroExtend, NodeConfig::ZeroExtend { input_width })
                | (Kind::SignExtend, NodeConfig::SignExtend { input_width }) => {
                    if !(1..=n.width).contains(input_width) {
                        return Err("Extension requires 1 ≤ input width ≤ output width ≤ 64; use a slice to narrow".into());
                    }
                }
                (
                    Kind::Constant
                    | Kind::Slice
                    | Kind::Concat
                    | Kind::ZeroExtend
                    | Kind::SignExtend,
                    _,
                ) => return Err("Missing or incompatible node configuration".into()),
                (_, NodeConfig::None) => {}
                _ => return Err("Configuration does not match node kind".into()),
            }
            if !valid_coordinate(n.x) || !valid_coordinate(n.y) {
                return Err("Invalid coordinates".into());
            }
        }
        let mut edge_ids = BTreeSet::new();
        let mut destinations = BTreeSet::new();
        for e in &self.edges {
            if !valid_identifier(&e.id) || !edge_ids.insert(&e.id) {
                return Err("Invalid or duplicate connection ID".into());
            }
            let source = self.node(&e.from)?;
            let target = self.node(&e.to)?;
            if source.kind == Kind::Output {
                return Err("Output nodes cannot drive connections".into());
            }
            let width = target
                .inputs()
                .into_iter()
                .find(|(p, _)| *p == e.port)
                .map(|(_, w)| w)
                .ok_or("Unknown destination port")?;
            let (source_width, source_signed) = source.output(&e.source_port)?;
            if source_width != width {
                return Err(format!(
                    "Width mismatch: {} ({} bits) → {}.{} ({} bits)",
                    source.name, source_width, target.name, e.port, width
                ));
            }
            if target
                .input_signed(&e.port)
                .is_some_and(|signed| signed != source_signed)
            {
                return Err(format!(
                    "Signedness mismatch: {} → {}.{}; use an explicit extension/cast boundary",
                    source.name, target.name, e.port
                ));
            }
            if !destinations.insert((e.to.as_str(), e.port.as_str())) {
                return Err("An input can have only one driver".into());
            }
        }
        if self.nodes.iter().any(|n| n.kind == Kind::Module) {
            self.flatten()?.validate(complete)?;
        } else {
            self.order()?;
        }
        if complete {
            for n in &self.nodes {
                for (port, _) in n.inputs() {
                    if n.input_required(port) && !destinations.contains(&(n.id.as_str(), port)) {
                        return Err(format!("Unconnected input: {}.{port}", n.name));
                    }
                }
            }
            if !self.nodes.iter().any(|n| n.kind == Kind::Output) {
                return Err("At least one output is required".into());
            }
        }
        Ok(())
    }
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let drivers = self.drivers();
        let mut result = vec![];
        for n in &self.nodes {
            for (port, _) in n.inputs() {
                if n.input_required(port) && !drivers.contains_key(&(n.id.as_str(), port)) {
                    result.push(Diagnostic {
                        code: "unconnected_input".into(),
                        node: Some(n.id.clone()),
                        message: format!("{}.{port}", n.name),
                    });
                }
            }
        }
        result
    }
    pub fn rtl(&self) -> Result<String, String> {
        self.validate(true)?;
        let mut rtl = String::from("// Generated by Logic Architecture Studio\n");
        let mut clocked = BTreeMap::new();
        self.emit_rtl_definitions(&self.nodes, &mut clocked, &mut rtl)?;
        rtl += &self.rtl_module(&format!("las_{}", self.name), &clocked)?;
        Ok(rtl)
    }

    pub(crate) fn rtl_module(
        &self,
        module_name: &str,
        clocked: &BTreeMap<String, bool>,
    ) -> Result<String, String> {
        use crate::modules::rtl_definition_name;
        let signal = |id: &str| format!("n_{}", self.node(id).unwrap().name);
        let source_signal = |edge: &Edge| {
            let source = self.node(&edge.from).unwrap();
            if source.kind == Kind::Module
                || (source.kind == Kind::Register && edge.source_port == "qn")
            {
                module_output_signal(source, &edge.source_port)
            } else {
                signal(&edge.from)
            }
        };
        let sequential = self.nodes.iter().any(|node| match &node.config {
            NodeConfig::Module {
                definition,
                width_override,
                ..
            } => clocked[&rtl_definition_name(definition, *width_override)],
            _ => node.kind == Kind::Register,
        });
        let mut ports: Vec<_> = self
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, Kind::Input | Kind::Output))
            .map(|n| {
                format!(
                    "  {} wire{} [{}:0] n_{}",
                    if n.kind == Kind::Input {
                        "input"
                    } else {
                        "output"
                    },
                    if n.signed { " signed" } else { "" },
                    n.width - 1,
                    n.name
                )
            })
            .collect();
        if sequential {
            ports.extend([
                "  input wire las_clk".into(),
                "  input wire las_reset".into(),
            ]);
        }
        let mut rtl = format!("module {module_name} (\n{}\n);\n", ports.join(",\n"));
        let complemented: BTreeSet<_> = self
            .edges
            .iter()
            .filter(|e| e.source_port == "qn")
            .map(|e| e.from.as_str())
            .collect();
        for n in &self.nodes {
            if let NodeConfig::Module { outputs, .. } = &n.config {
                for port in outputs {
                    let net = module_output_signal(n, &port.name);
                    let signed = if port.signed { " signed" } else { "" };
                    rtl += &format!("  wire{signed} [{}:0] {net};\n", port.width - 1);
                }
            } else if !matches!(n.kind, Kind::Input | Kind::Output) {
                let storage = if n.kind == Kind::Register {
                    "reg"
                } else {
                    "wire"
                };
                rtl += &format!(
                    "  {storage}{} [{}:0] n_{};\n",
                    if n.signed { " signed" } else { "" },
                    n.width - 1,
                    n.name
                );
            }
        }
        for n in self
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Register && complemented.contains(n.id.as_str()))
        {
            let net = module_output_signal(n, "qn");
            let signed = if n.signed { " signed" } else { "" };
            rtl += &format!(
                "  wire{signed} [{}:0] {net};\n  assign {net} = ~n_{};\n",
                n.width - 1,
                n.name
            );
        }
        let drivers = self.drivers();
        for id in self.order()? {
            let n = self.node(&id)?;
            if n.kind == Kind::Input {
                continue;
            }
            let get = |port: &str| match drivers.get(&(id.as_str(), port)) {
                Some(edge) => source_signal(edge),
                None => register_control_default(port)
                    .expect("validated input")
                    .to_owned(),
            };
            let instance_clocked = matches!(&n.config, NodeConfig::Module { definition, width_override, .. } if clocked[&rtl_definition_name(definition, *width_override)]);
            rtl += &Self::rtl_statement(n, &n.kind, &signal(&id), instance_clocked, get)?;
        }
        rtl += "endmodule\n";
        Ok(rtl)
    }
    pub(crate) fn rtl_statement(
        n: &Node,
        kind: &Kind,
        net: &str,
        instance_clocked: bool,
        get: impl Fn(&str) -> String,
    ) -> Result<String, String> {
        if let NodeConfig::Module {
            definition,
            width_override,
            inputs,
            outputs,
        } = &n.config
        {
            let mut ports: Vec<_> = inputs
                .iter()
                .map(|port| format!(".n_{}({})", port.name, get(&port.name)))
                .chain(outputs.iter().map(|port| {
                    format!(".n_{}({})", port.name, module_output_signal(n, &port.name))
                }))
                .collect();
            if instance_clocked {
                ports.extend([".las_clk(las_clk)".into(), ".las_reset(las_reset)".into()]);
            }
            return Ok(format!(
                "  {} inst_{} ({});\n",
                crate::modules::rtl_definition_name(definition, *width_override),
                n.name,
                ports.join(", ")
            ));
        }
        if *kind == Kind::Register {
            let clk = get("clk");
            let clr = get("clr");
            let pr = get("pr");
            let clear_wired = clr != INACTIVE_ASYNC_CONTROL;
            let preset_wired = pr != INACTIVE_ASYNC_CONTROL;
            let zero = format!("{}'d0", n.width);
            let mut statement = format!("{net} <= {} ? {zero} : {};", get("rst"), get("d"));
            let mut events = format!("posedge {clk}");
            if preset_wired {
                events += &format!(" or negedge {pr}");
                statement = format!(
                    "if (!{pr}) {net} <= {}'h{:X}; else {statement}",
                    n.width,
                    mask(n.width)
                );
            }
            if clear_wired {
                events += &format!(" or negedge {clr}");
                let cleared = if preset_wired {
                    format!("(!{pr} ? {}'bx : {zero})", n.width)
                } else {
                    zero
                };
                statement = format!("if (!{clr}) {net} <= {cleared}; else {statement}");
            }
            return Ok(format!("  always @({events}) {statement}\n"));
        }
        let expr = match kind {
            Kind::Constant => match &n.config {
                NodeConfig::Constant { value } => {
                    format!("{}'h{:X}", n.width, n.parse_value(value)?)
                }
                _ => unreachable!(),
            },
            Kind::Slice => match n.config {
                NodeConfig::Slice { lsb, .. } => {
                    format!("{}[{}:{}]", get("a"), lsb + n.width - 1, lsb)
                }
                _ => unreachable!(),
            },
            Kind::Concat => format!("{{{}, {}}}", get("hi"), get("lo")),
            Kind::ZeroExtend | Kind::SignExtend => match n.config {
                NodeConfig::ZeroExtend { input_width } | NodeConfig::SignExtend { input_width } => {
                    let padding = n.width - input_width;
                    if padding == 0 {
                        get("a")
                    } else {
                        let fill = if n.kind == Kind::SignExtend {
                            format!("{}[{}]", get("a"), input_width - 1)
                        } else {
                            "1'b0".into()
                        };
                        format!("{{{{{padding}{{{fill}}}}}, {}}}", get("a"))
                    }
                }
                _ => unreachable!(),
            },
            Kind::Output => get("a"),
            Kind::Not => format!("~{}", get("a")),
            Kind::Nand | Kind::Nor | Kind::Xnor => format!(
                "~({} {} {})",
                get("a"),
                match kind {
                    Kind::Nand => "&",
                    Kind::Nor => "|",
                    _ => "^",
                },
                get("b")
            ),
            Kind::Mux => format!(
                "{} == 2'd0 ? {} : ({} == 2'd1 ? {} : {})",
                get("sel"),
                get("d0"),
                get("sel"),
                get("d1"),
                get("d2")
            ),
            _ => format!(
                "{} {} {}",
                get("a"),
                match kind {
                    Kind::Add => "+",
                    Kind::Sub => "-",
                    Kind::And => "&",
                    Kind::Or => "|",
                    _ => "^",
                },
                get("b")
            ),
        };
        Ok(format!("  assign {} = {};\n", net, expr))
    }
}
pub fn mask(width: u8) -> u64 {
    if width == 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    }
}

impl Entity for Node {
    fn id(&self) -> &str {
        &self.id
    }
}
impl Entity for Edge {
    fn id(&self) -> &str {
        &self.id
    }
}

/// Signed interpretation for display only; simulation/HDL retain exact bit patterns.
/// Width is a validated node width, including 64 (hence i128 for the subtraction).
pub fn signed_value(value: u64, width: u8) -> i128 {
    let bits = value & mask(width);
    i128::from(bits)
        - if bits & (1u64 << (width - 1)) != 0 {
            1i128 << width
        } else {
            0
        }
}

/// Decimal is a mathematical value; hex is an exact raw bit pattern.
pub fn parse_typed_value(text: &str, width: u8, signed: bool) -> Result<u64, String> {
    if !(1..=64).contains(&width) || text.is_empty() || text.len() > 20 {
        return Err("Invalid signal value/width".into());
    }
    if let Some(hex) = text.strip_prefix("0x") {
        let bits = u64::from_str_radix(hex, 16).map_err(|_| "Invalid hexadecimal bit pattern")?;
        if bits > mask(width) {
            return Err(format!("Value does not fit {width} bits"));
        }
        return Ok(bits);
    }
    if signed {
        let value = text
            .parse::<i128>()
            .map_err(|_| "Expected signed decimal or hexadecimal bit pattern")?;
        let bound = 1i128 << (width - 1);
        if value < -bound || value >= bound {
            return Err(format!("Value outside signed {width}-bit range"));
        }
        Ok((value & i128::from(mask(width))) as u64)
    } else {
        let bits = text
            .parse::<u64>()
            .map_err(|_| "Expected unsigned decimal or hexadecimal bit pattern")?;
        if bits > mask(width) {
            return Err(format!("Value outside unsigned {width}-bit range"));
        }
        Ok(bits)
    }
}
