use crate::*;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
const SNIPPET_LIMIT: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CircuitSnippet {
    schema: u32,
    root: String,
    modules: BTreeMap<String, Arc<ModuleDefinition>>,
}

impl Document {
    pub(crate) fn export_snippet(&self, root: &str) -> Result<String, String> {
        let mut modules = BTreeMap::new();
        let mut pending = vec![root];
        while let Some(name) = pending.pop() {
            if modules.contains_key(name) {
                continue;
            }
            let definition = self
                .modules
                .get(name)
                .ok_or_else(|| format!("Unknown snippet module: {name}"))?;
            modules.insert(name.to_owned(), definition.clone());
            pending.extend(
                definition
                    .nodes
                    .iter()
                    .filter_map(|node| match &node.config {
                        NodeConfig::Module { definition, .. } => Some(definition.as_str()),
                        _ => None,
                    }),
            );
        }
        let source = serde_json::to_string(&CircuitSnippet {
            schema: 1,
            root: root.into(),
            modules,
        })
        .map_err(|error| error.to_string())?;
        if source.len() > SNIPPET_LIMIT {
            return Err("Circuit snippet exceeds 256 KiB".into());
        }
        Ok(source)
    }

    pub(crate) fn import_snippet(&self, source: &str) -> Result<Self, String> {
        if source.len() > SNIPPET_LIMIT {
            return Err("Circuit snippet exceeds 256 KiB".into());
        }
        let snippet: CircuitSnippet =
            serde_json::from_str(source).map_err(|error| error.to_string())?;
        if snippet.schema != 1 {
            return Err("Unsupported circuit snippet format".into());
        }
        // Check the bundle independently so it cannot depend on the destination.
        let bundle = Document {
            name: snippet.root.clone(),
            nodes: Vec::new().into(),
            edges: Vec::new().into(),
            modules: snippet.modules,
        };
        bundle.export_snippet(&snippet.root)?;
        bundle.validate(false)?;

        let mut next = self.clone();
        for (name, definition) in bundle.modules {
            if let Some(existing) = next.modules.get(&name) {
                if existing != &definition {
                    return Err(format!("Different module already exists: {name}"));
                }
            } else {
                next.modules.insert(name, definition);
            }
        }
        next.validate(false)?;
        Ok(next)
    }
}

impl ModuleDefinition {
    pub fn ports(&self) -> (Vec<ModulePort>, Vec<ModulePort>) {
        let ports = |kind| {
            self.nodes
                .iter()
                .filter(|n| n.kind == kind)
                .map(|n| ModulePort {
                    name: n.name.clone(),
                    width: n.width,
                    signed: n.signed,
                })
                .collect()
        };
        (ports(Kind::Input), ports(Kind::Output))
    }

    fn width_binding(&self, requested: Option<u8>) -> Result<Option<(u8, u8)>, String> {
        match (self.width_parameter, requested) {
            (_, None) => Ok(None),
            (Some(default), Some(width)) if (1..=64).contains(&width) => {
                Ok((default != width).then_some((default, width)))
            }
            (None, Some(_)) => Err("Module does not define WIDTH".into()),
            _ => Err("WIDTH must be 1–64 bits".into()),
        }
    }

    pub(crate) fn resolved_ports(
        &self,
        requested: Option<u8>,
    ) -> Result<(Vec<ModulePort>, Vec<ModulePort>), String> {
        let (mut inputs, mut outputs) = self.ports();
        if let Some((default, width)) = self.width_binding(requested)? {
            for port in inputs.iter_mut().chain(&mut outputs) {
                if port.width == default {
                    port.width = width;
                }
            }
        }
        Ok((inputs, outputs))
    }
}

fn configure_width(
    node: &mut Node,
    definitions: &BTreeMap<String, Arc<ModuleDefinition>>,
    requested: Option<u8>,
) -> Result<(), String> {
    let NodeConfig::Module {
        definition,
        width_override,
        inputs,
        outputs,
    } = &mut node.config
    else {
        return Err("Select a module instance".into());
    };
    let def = definitions
        .get(definition)
        .ok_or("Unknown module definition")?;
    (*inputs, *outputs) = def.resolved_ports(requested)?;
    node.width = outputs
        .iter()
        .map(|port| port.width)
        .max()
        .ok_or("Missing module output")?;
    *width_override = requested;
    Ok(())
}

fn resolve_definition<'a>(
    library: &'a BTreeMap<String, Arc<ModuleDefinition>>,
    name: &str,
    requested: Option<u8>,
) -> Result<Cow<'a, ModuleDefinition>, String> {
    let definition = library.get(name).ok_or("Unknown module definition")?;
    let Some((default, width)) = definition.width_binding(requested)? else {
        return Ok(Cow::Borrowed(definition));
    };
    let bind = |field: &mut u8| {
        if *field == default {
            *field = width;
        }
    };
    let mut resolved = definition.as_ref().clone();
    for node in &mut resolved.nodes {
        match &mut node.config {
            NodeConfig::Module {
                definition: child,
                width_override,
                ..
            } => {
                let child = library.get(child).ok_or("Unknown module definition")?;
                if width_override.is_none() && child.width_parameter == Some(default) {
                    configure_width(node, library, Some(width))?;
                }
            }
            NodeConfig::Slice { input_width, .. }
            | NodeConfig::ZeroExtend { input_width }
            | NodeConfig::SignExtend { input_width } => {
                bind(input_width);
                bind(&mut node.width);
            }
            NodeConfig::Concat {
                high_width,
                low_width,
            } => {
                bind(high_width);
                bind(low_width);
                node.width = high_width
                    .checked_add(*low_width)
                    .filter(|&total| total <= 64)
                    .ok_or("Concat output exceeds 64 bits")?;
            }
            _ => bind(&mut node.width),
        }
    }
    Ok(Cow::Owned(resolved))
}

pub(crate) fn rtl_definition_name(definition: &str, width_override: Option<u8>) -> String {
    match width_override {
        Some(width) => format!("las_width_{width}_{definition}"),
        None => format!("las_def_{definition}"),
    }
}
fn unique(prefix: &str, used: &mut BTreeSet<String>) -> String {
    for i in 0.. {
        let s = format!("{prefix}{i}");
        if used.insert(s.clone()) {
            return s;
        }
    }
    unreachable!()
}
/// Maps elaborated IDs back to local schematic entities, separately for each instance.
#[derive(Default)]
pub struct ElaborationOrigins {
    pub instances: BTreeMap<String, InstanceOrigin>,
    pub node_names: BTreeMap<String, String>,
    pub nodes: BTreeMap<String, (String, String)>,
    pub edges: BTreeMap<String, (String, String)>,
}

/// Maps a named interface port to its elaborated boundary buffer ID.
#[derive(Default)]
pub struct InstancePorts {
    pub inputs: BTreeMap<String, String>,
    pub outputs: BTreeMap<String, String>,
}

pub struct InstanceOrigin {
    pub definition: String,
    pub display_path: String,
    pub width: Option<u8>,
    pub ports: InstancePorts,
}

fn scoped(path: &str, id: &str) -> String {
    let digest = Sha256::digest(format!("{path}/{id}").as_bytes());
    format!("m_{:x}", digest)[..42].to_string()
}
impl Document {
    pub(crate) fn set_instance_width(&mut self, id: &str, width: Option<u8>) -> Result<(), String> {
        let mut node = self.node(id)?.clone();
        configure_width(&mut node, &self.modules, width)?;
        self.nodes.update(id, |stored| *stored = node)
    }

    pub(crate) fn instance_graph(&self, path: &[String]) -> Result<ModuleDefinition, String> {
        let mut nodes = self.nodes.clone();
        for (index, id) in path.iter().enumerate() {
            let node = nodes.by_id(id).ok_or("Unknown module instance")?;
            let NodeConfig::Module {
                definition,
                width_override,
                ..
            } = &node.config
            else {
                return Err("Expected a module instance".into());
            };
            let graph = resolve_definition(&self.modules, definition, *width_override)?;
            if index + 1 == path.len() {
                return Ok(graph.into_owned());
            }
            nodes = graph.nodes.clone();
        }
        Err("Missing module instance path".into())
    }

    pub fn definition_graph(&self, name: &str) -> Result<Self, String> {
        let definition = self.modules.get(name).ok_or("Unknown module definition")?;
        Ok(Self {
            name: name.into(),
            nodes: definition.nodes.clone(),
            edges: definition.edges.clone(),
            modules: self.modules.clone(),
        })
    }

    pub fn has_modules(&self) -> bool {
        self.nodes.iter().any(|n| n.kind == Kind::Module)
    }
    /// Elaborate references without changing the saved hierarchy. Boundary buffers
    /// preserve signed widths and let the existing sequential engine see registers
    /// inside arbitrary nested instances, including feedback across boundaries.
    pub fn flatten(&self) -> Result<Document, String> {
        self.elaborate(None)
    }

    pub fn flatten_with_origins(&self) -> Result<(Document, ElaborationOrigins), String> {
        let mut origins = ElaborationOrigins::default();
        let document = self.elaborate(Some(&mut origins))?;
        Ok((document, origins))
    }

    fn elaborate(&self, origins: Option<&mut ElaborationOrigins>) -> Result<Document, String> {
        struct Builder<'a> {
            origins: Option<&'a mut ElaborationOrigins>,
            library: &'a BTreeMap<String, Arc<ModuleDefinition>>,
            nodes: Vec<Node>,
            edges: Vec<Edge>,
            stack: Vec<String>,
        }
        type Ports = BTreeMap<(String, String), String>;
        impl Builder<'_> {
            fn expand(
                &mut self,
                nodes: &entities::Entities<Node>,
                edges: &entities::Entities<Edge>,
                path: &str,
            ) -> Result<(Ports, Ports), String> {
                if self.stack.len() > 16 {
                    return Err("Module nesting exceeds 16 levels".into());
                }
                let mut seen_ids = BTreeSet::new();
                let mut seen_names = BTreeSet::new();
                for n in nodes {
                    if !valid_identifier(&n.id)
                        || !valid_identifier(&n.name)
                        || !seen_ids.insert(&n.id)
                        || !seen_names.insert(&n.name)
                    {
                        return Err("Invalid or duplicate module node identifier".into());
                    }
                }
                let mut ins = Ports::new();
                let mut outs = Ports::new();
                for n in nodes {
                    if let NodeConfig::Module {
                        definition,
                        width_override,
                        inputs,
                        outputs,
                    } = &n.config
                    {
                        if n.kind != Kind::Module {
                            return Err("Module configuration on primitive node".into());
                        }
                        if self.stack.contains(definition) {
                            return Err("Recursive module reference".into());
                        }
                        let def = resolve_definition(self.library, definition, *width_override)?;
                        if (inputs.clone(), outputs.clone()) != def.ports()
                            || width_override.is_some()
                                && Some(n.width) != outputs.iter().map(|p| p.width).max()
                        {
                            return Err("Module interface mismatch".into());
                        }
                        self.stack.push(definition.clone());
                        let subpath = format!("{path}/{}", n.id);
                        if let Some(map) = &mut self.origins {
                            let parent = map
                                .instances
                                .get(path)
                                .map_or("", |p| p.display_path.as_str());
                            map.instances.insert(
                                subpath.clone(),
                                InstanceOrigin {
                                    definition: definition.clone(),
                                    display_path: format!("{parent}/{}", n.name),
                                    width: width_override.or(def.width_parameter),
                                    ports: InstancePorts::default(),
                                },
                            );
                        }
                        let (subin, subout) = self
                            .expand(&def.nodes, &def.edges, &subpath)
                            .map_err(|error| format!("{}: {error}", n.name))?;
                        self.stack.pop();
                        let mut boundary = self
                            .origins
                            .as_mut()
                            .and_then(|origins| origins.instances.get_mut(&subpath));
                        for p in def.nodes.iter().filter(|p| p.kind == Kind::Input) {
                            let id = &subin[&(p.id.clone(), "a".into())];
                            ins.insert((n.id.clone(), p.name.clone()), id.clone());
                            if let Some(instance) = boundary.as_deref_mut() {
                                instance.ports.inputs.insert(p.name.clone(), id.clone());
                            }
                        }
                        for p in def.nodes.iter().filter(|p| p.kind == Kind::Output) {
                            let id = &subout[&(p.id.clone(), "y".into())];
                            outs.insert((n.id.clone(), p.name.clone()), id.clone());
                            if let Some(instance) = boundary.as_deref_mut() {
                                instance.ports.outputs.insert(p.name.clone(), id.clone());
                            }
                        }
                    } else {
                        if n.kind == Kind::Module {
                            return Err("Missing module configuration".into());
                        }
                        let mut flat = n.clone();
                        if !path.is_empty() {
                            flat.id = scoped(path, &n.id);
                            if let Some(map) = &mut self.origins {
                                map.node_names.insert(flat.id.clone(), n.name.clone());
                                map.nodes
                                    .insert(flat.id.clone(), (path.into(), n.id.clone()));
                            }
                            let readable = format!(
                                "{}_{}",
                                path.trim_start_matches('/').replace('/', "_"),
                                n.name
                            );
                            flat.name = format!(
                                "{}__{}",
                                &readable[..readable.len().min(20)],
                                &flat.id[2..]
                            );
                            // Definition IO is an internal wire; only root IO remains external.
                            if matches!(flat.kind, Kind::Input | Kind::Output) {
                                flat.kind = Kind::ZeroExtend;
                                flat.config = NodeConfig::ZeroExtend {
                                    input_width: flat.width,
                                };
                            }
                        }
                        for (port, _) in flat.inputs() {
                            ins.insert((n.id.clone(), port.into()), flat.id.clone());
                        }
                        // Boundary outputs become drivers inside an instance.
                        for (port, _, _) in flat.outputs() {
                            outs.insert((n.id.clone(), port.into()), flat.id.clone());
                        }
                        self.nodes.push(flat);
                        if self.nodes.len() > 2000 {
                            return Err("Expanded design exceeds 2000 nodes".into());
                        }
                    }
                }
                for e in edges {
                    let source = nodes.by_id(&e.from).ok_or("Unknown module source")?;
                    let target = nodes.by_id(&e.to).ok_or("Unknown module target")?;
                    let (width, signed) = source.output(&e.source_port)?;
                    if !target
                        .inputs()
                        .iter()
                        .any(|p| p.0 == e.port && p.1 == width)
                        || target.input_signed(&e.port).is_some_and(|s| s != signed)
                    {
                        return Err(format!(
                            "Module connection width/signedness mismatch: {}.{} ({} bits) → {}.{}",
                            source.name, e.source_port, width, target.name, e.port
                        ));
                    }
                    let from = outs
                        .get(&(e.from.clone(), e.source_port.clone()))
                        .ok_or("Unknown module source port")?;
                    let to = ins
                        .get(&(e.to.clone(), e.port.clone()))
                        .ok_or("Unknown module destination port")?;
                    let target = nodes.by_id(&e.to).ok_or("Unknown destination")?;
                    let id = if path.is_empty() {
                        e.id.clone()
                    } else {
                        let id = scoped(path, &e.id);
                        if let Some(map) = &mut self.origins {
                            map.edges.insert(id.clone(), (path.into(), e.id.clone()));
                        }
                        id
                    };
                    self.edges.push(Edge {
                        id,
                        from: from.clone(),
                        source_port: if source.kind == Kind::Module {
                            "y".into()
                        } else {
                            e.source_port.clone()
                        },
                        to: to.clone(),
                        port: if target.kind == Kind::Module {
                            "a".into()
                        } else {
                            e.port.clone()
                        },
                    });
                    if self.edges.len() > 8000 {
                        return Err("Expanded design exceeds 8000 edges".into());
                    }
                }
                Ok((ins, outs))
            }
        }
        let mut b = Builder {
            origins,
            library: &self.modules,
            nodes: vec![],
            edges: vec![],
            stack: vec![],
        };
        b.expand(&self.nodes, &self.edges, "")?;
        Ok(Document {
            name: self.name.clone(),
            nodes: b.nodes.into(),
            edges: b.edges.into(),
            modules: BTreeMap::new(),
        })
    }
    // Called only after full graph validation, which rejects recursive references.
    pub(crate) fn emit_rtl_definitions(
        &self,
        nodes: &entities::Entities<Node>,
        clocked: &mut BTreeMap<String, bool>,
        rtl: &mut String,
    ) -> Result<bool, String> {
        let mut sequential = false;
        for node in nodes {
            if let NodeConfig::Module {
                definition,
                width_override,
                ..
            } = &node.config
            {
                let target = rtl_definition_name(definition, *width_override);
                if !clocked.contains_key(&target) {
                    let def = resolve_definition(&self.modules, definition, *width_override)?;
                    let child_clocked = self.emit_rtl_definitions(&def.nodes, clocked, rtl)?;
                    let graph = Document {
                        name: definition.clone(),
                        nodes: def.nodes.clone(),
                        edges: def.edges.clone(),
                        modules: BTreeMap::new(),
                    };
                    if let Some(width) = width_override {
                        *rtl += &format!("// {definition}: WIDTH={width}\n");
                    }
                    *rtl += &graph.rtl_module(&target, clocked)?;
                    rtl.push('\n');
                    clocked.insert(target.clone(), child_clocked);
                }
                sequential |= clocked[&target];
            } else {
                sequential |= node.kind == Kind::Register;
            }
        }
        Ok(sequential)
    }
    pub fn module_node(
        &self,
        definition: &str,
        id: String,
        x: f32,
        y: f32,
    ) -> Result<Node, String> {
        let def = self
            .modules
            .get(definition)
            .ok_or("Unknown module definition")?;
        let (inputs, outputs) = def.ports();
        if inputs.len() > 16 || outputs.is_empty() || outputs.len() > 16 {
            return Err("Modules need 1–16 outputs and at most 16 inputs".into());
        }
        Ok(Node {
            name: id.clone(),
            id,
            kind: Kind::Module,
            width: outputs.iter().map(|p| p.width).max().unwrap(),
            signed: false,
            config: NodeConfig::Module {
                definition: definition.into(),
                width_override: None,
                inputs,
                outputs,
            },
            x,
            y,
        })
    }
    pub fn group_module(&self, ids: &[String], name: &str) -> Result<(Self, String), String> {
        if !valid_identifier(name) || self.modules.contains_key(name) || self.modules.len() >= 64 {
            return Err("Choose a unique HDL module name (up to 64 definitions)".into());
        }
        let mut selected = BTreeSet::new();
        for id in ids {
            let n = self.node(id)?;
            // Preserve external signal names/test vectors when selecting the entire diagram.
            if !matches!(n.kind, Kind::Input | Kind::Output) {
                selected.insert(id.clone());
            }
        }
        if selected.is_empty() || selected.len() > 512 {
            return Err("Select 1–512 processing nodes; top-level IO stays outside".into());
        }
        let mut members: Vec<_> = self
            .nodes
            .iter()
            .filter(|n| selected.contains(&n.id))
            .cloned()
            .collect();
        let x = members.iter().map(|n| n.x).fold(f32::INFINITY, f32::min);
        let y = members.iter().map(|n| n.y).fold(f32::INFINITY, f32::min);
        for n in &mut members {
            n.x -= x - 360.;
            n.y -= y;
        }
        let mut internal: Vec<_> = self
            .edges
            .iter()
            .filter(|e| selected.contains(&e.from) && selected.contains(&e.to))
            .cloned()
            .collect();
        let mut used: BTreeSet<_> = members
            .iter()
            .flat_map(|n| [n.id.clone(), n.name.clone()])
            .collect();
        let mut edge_ids: BTreeSet<_> = internal.iter().map(|e| e.id.clone()).collect();
        type Endpoint = (String, String);
        type InputBoundary = (String, Option<Endpoint>);
        let mut inputs: BTreeMap<Endpoint, InputBoundary> = BTreeMap::new();
        for n in self.nodes.iter().filter(|n| selected.contains(&n.id)) {
            for (port, width) in n.inputs() {
                let driver = self.edges.iter().find(|e| e.to == n.id && e.port == port);
                if driver.is_some_and(|e| selected.contains(&e.from))
                    || (driver.is_none() && !n.input_required(port))
                {
                    continue;
                }
                let key = driver
                    .map(|e| (e.from.clone(), e.source_port.clone()))
                    .unwrap_or((n.id.clone(), port.into()));
                let boundary = if let Some((id, _)) = inputs.get(&key) {
                    id.clone()
                } else {
                    let id = unique("in", &mut used);
                    let signed = driver
                        .map(|e| {
                            self.node(&e.from)
                                .unwrap()
                                .output(&e.source_port)
                                .unwrap()
                                .1
                        })
                        .unwrap_or(n.input_signed(port).unwrap_or(false));
                    members.push(Node {
                        id: id.clone(),
                        name: id.clone(),
                        kind: Kind::Input,
                        width,
                        signed,
                        config: NodeConfig::None,
                        x: 0.,
                        y: inputs.len() as f32 * 320.,
                    });
                    inputs.insert(
                        key,
                        (
                            id.clone(),
                            driver.map(|e| (e.from.clone(), e.source_port.clone())),
                        ),
                    );
                    id
                };
                internal.push(Edge {
                    id: unique("edge", &mut edge_ids),
                    from: boundary,
                    source_port: "y".into(),
                    to: n.id.clone(),
                    port: port.into(),
                });
            }
        }
        let mut outputs = BTreeMap::new();
        for n in self.nodes.iter().filter(|n| selected.contains(&n.id)) {
            for (port, width, signed) in n.outputs() {
                let outgoing: Vec<_> = self
                    .edges
                    .iter()
                    .filter(|e| e.from == n.id && e.source_port == port)
                    .collect();
                if n.kind == Kind::Register && port == "qn" && outgoing.is_empty() {
                    continue;
                }
                if !outgoing.is_empty() && outgoing.iter().all(|e| selected.contains(&e.to)) {
                    continue;
                }
                let id = unique("out", &mut used);
                members.push(Node {
                    id: id.clone(),
                    name: id.clone(),
                    kind: Kind::Output,
                    width,
                    signed,
                    config: NodeConfig::None,
                    x: 1080.,
                    y: outputs.len() as f32 * 320.,
                });
                internal.push(Edge {
                    id: unique("edge", &mut edge_ids),
                    from: n.id.clone(),
                    source_port: port.into(),
                    to: id.clone(),
                    port: "a".into(),
                });
                outputs.insert((n.id.clone(), port.to_string()), id);
            }
        }
        if outputs.is_empty() {
            return Err("Selected module has no external output".into());
        }
        let mut next = self.clone();
        next.modules.insert(
            name.into(),
            Arc::new(ModuleDefinition {
                width_parameter: None,
                nodes: members.into(),
                edges: internal.into(),
            }),
        );
        let mut ids: BTreeSet<_> = self
            .nodes
            .iter()
            .flat_map(|n| [n.id.clone(), n.name.clone()])
            .collect();
        let instance = unique("mod", &mut ids);
        let module = next.module_node(name, instance.clone(), x, y)?;
        next.nodes.retain(|n| !selected.contains(&n.id));
        next.nodes.push(module);
        let mut edges: Vec<_> = self
            .edges
            .iter()
            .filter(|e| !selected.contains(&e.to))
            .cloned()
            .collect();
        for e in &mut edges {
            if selected.contains(&e.from) {
                e.source_port = outputs[&(e.from.clone(), e.source_port.clone())].clone();
                e.from = instance.clone();
            }
        }
        let mut ids: BTreeSet<_> = edges.iter().map(|e| e.id.clone()).collect();
        for (_, (port, driver)) in inputs {
            if let Some((from, source_port)) = driver {
                edges.push(Edge {
                    id: unique("edge", &mut ids),
                    from,
                    source_port,
                    to: instance.clone(),
                    port,
                });
            }
        }
        next.edges = edges.into();
        next.validate(false)?;
        Ok((next, instance))
    }
    pub fn instantiate_module(&self, name: &str, x: f32, y: f32) -> Result<(Self, String), String> {
        let mut used = self
            .nodes
            .iter()
            .flat_map(|n| [n.id.clone(), n.name.clone()])
            .collect();
        let id = unique("mod", &mut used);
        let mut next = self.clone();
        next.nodes.push(self.module_node(name, id.clone(), x, y)?);
        next.validate(false)?;
        Ok((next, id))
    }
}
impl Document {
    pub fn explode_module(&self, id: &str) -> Result<(Self, Vec<String>), String> {
        let instance = self.node(id)?;
        let NodeConfig::Module {
            definition,
            width_override,
            ..
        } = &instance.config
        else {
            return Err("Select a module instance".into());
        };
        let def = resolve_definition(&self.modules, definition, *width_override)?;
        let mut next = self.clone();
        let mut used: BTreeSet<_> = self
            .nodes
            .iter()
            .flat_map(|n| [n.id.clone(), n.name.clone()])
            .collect();
        let mut mapping = BTreeMap::new();
        let mut added = Vec::new();
        let min_x = def
            .nodes
            .iter()
            .filter(|n| !matches!(n.kind, Kind::Input | Kind::Output))
            .map(|n| n.x)
            .fold(f32::INFINITY, f32::min);
        let min_y = def
            .nodes
            .iter()
            .filter(|n| !matches!(n.kind, Kind::Input | Kind::Output))
            .map(|n| n.y)
            .fold(f32::INFINITY, f32::min);
        for n in def
            .nodes
            .iter()
            .filter(|n| !matches!(n.kind, Kind::Input | Kind::Output))
        {
            let mut copy = n.clone();
            let key = unique(&format!("{}_", n.kind.key()), &mut used);
            mapping.insert(n.id.clone(), key.clone());
            copy.id = key.clone();
            copy.name = key.clone();
            copy.x = instance.x + n.x - min_x;
            copy.y = instance.y + n.y - min_y;
            next.nodes.push(copy);
            added.push(key);
        }
        let source = |from: &str, port: &str| -> Option<(String, String)> {
            let mut from = from.to_string();
            let mut port = port.to_string();
            for _ in 0..=def.nodes.len() {
                let n = def.nodes.by_id(&from)?;
                if n.kind != Kind::Input {
                    return mapping.get(&from).map(|key| (key.clone(), port));
                }
                let driver = self.edges.iter().find(|e| e.to == id && e.port == n.name)?;
                if driver.from != id {
                    return Some((driver.from.clone(), driver.source_port.clone()));
                }
                // A clocked module may feed its own output back into an input.
                // Resolve that boundary to the new internal node before removing it.
                let output = def
                    .nodes
                    .iter()
                    .find(|n| n.kind == Kind::Output && n.name == driver.source_port)?;
                let internal = def
                    .edges
                    .iter()
                    .find(|e| e.to == output.id && e.port == "a")?;
                from = internal.from.clone();
                port = internal.source_port.clone();
            }
            None
        };
        let mut edges = Vec::new();
        for e in &self.edges {
            if e.to == id {
                continue;
            }
            let mut copy = e.clone();
            if e.from == id {
                let out = def
                    .nodes
                    .iter()
                    .find(|n| n.kind == Kind::Output && n.name == e.source_port)
                    .ok_or("Missing module output")?;
                let driver = def.edges.iter().find(|e| e.to == out.id && e.port == "a");
                let Some((from, port)) = driver.and_then(|e| source(&e.from, &e.source_port))
                else {
                    continue;
                };
                copy.from = from;
                copy.source_port = port;
            }
            edges.push(copy);
        }
        let mut edge_ids: BTreeSet<_> = edges.iter().map(|e| e.id.clone()).collect();
        for e in &def.edges {
            let Some(to) = mapping.get(&e.to) else {
                continue;
            };
            if let Some((from, source_port)) = source(&e.from, &e.source_port) {
                edges.push(Edge {
                    id: unique("edge", &mut edge_ids),
                    from,
                    source_port,
                    to: to.clone(),
                    port: e.port.clone(),
                });
            }
        }
        next.nodes.retain(|n| n.id != id);
        next.edges = edges.into();
        next.validate(false)?;
        Ok((next, added))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_width_overrides_are_atomic_and_preserve_signed_results_and_hierarchy() {
        let example: Value =
            serde_json::from_str(include_str!("../../../examples/signed-add.json")).unwrap();
        let flat: Document = serde_json::from_value(example["document"].clone()).unwrap();
        let (grouped, child) = flat.group_module(&["sum".into()], "Adder").unwrap();
        let (nested, wide) = grouped
            .group_module(std::slice::from_ref(&child), "Wrapper")
            .unwrap();
        let (nested, narrow) = nested.instantiate_module("Wrapper", 320., 320.).unwrap();
        let mut workspace = Workspace {
            document: Arc::new(nested),
            ..Workspace::default()
        };
        for definition in ["Adder", "Wrapper"] {
            workspace
                .dispatch(
                    "module.set_width_parameter",
                    json!({
                        "expected_revision":workspace.revision, "definition":definition, "width":8
                    }),
                    "test",
                )
                .unwrap();
        }
        let before = workspace.document.clone();
        for (id, width) in [(&wide, 4), (&narrow, 0), (&narrow, 65)] {
            assert!(workspace
                .dispatch(
                    "design.apply_patch",
                    json!({
                        "expected_revision":2, "label":"Invalid width",
                        "operations":[{"op":"set_module_width", "id":id, "width":width}]
                    }),
                    "test"
                )
                .is_err());
            assert_eq!(workspace.revision, 2);
            assert_eq!(workspace.document, before);
        }
        workspace.dispatch("design.apply_patch", json!({
            "expected_revision":2, "label":"Add a 4-bit branch",
            "operations":[
                {"op":"set_module_width", "id":narrow, "width":4},
                {"op":"add_node", "node":{"id":"c","name":"c","kind":"input","width":4,"signed":true,"x":0,"y":300}},
                {"op":"add_node", "node":{"id":"d","name":"d","kind":"input","width":4,"signed":true,"x":0,"y":600}},
                {"op":"add_node", "node":{"id":"small","name":"small","kind":"output","width":4,"signed":true,"x":700,"y":300}},
                {"op":"connect", "edge":{"id":"ca","from":"c","to":narrow,"port":"in0"}},
                {"op":"connect", "edge":{"id":"db","from":"d","to":narrow,"port":"in1"}},
                {"op":"connect", "edge":{"id":"qs","from":narrow,"source_port":"out0","to":"small","port":"a"}}
            ]
        }), "test").unwrap();
        let document: Document = serde_json::from_value(json!(workspace.document)).unwrap();
        let instance = |top: &str| {
            document
                .instance_graph(&[top.to_owned(), child.clone()])
                .unwrap()
        };
        assert_eq!(instance(&wide).nodes.by_id("sum").unwrap().width, 8);
        assert_eq!(instance(&narrow).nodes.by_id("sum").unwrap().width, 4);
        let rows = testbench::Testbench::import_csv(
            &document,
            "cycle,reset,in.a,in.b,in.c,in.d,expect.result,expect.small\n1,0,7,3,7,3,10,-6\n",
        )
        .unwrap();
        let testbench = testbench::Testbench { version: 0, rows };
        let (_, samples, checks) = testbench.run(&document).unwrap();
        assert_eq!(checks.passed, 2);
        assert_eq!(samples[0].outputs["result"], "10");
        assert_eq!(samples[0].outputs["small"], "-6");
        let verilog = document.rtl().unwrap();
        assert_eq!(verilog.matches("module las_width_4_Adder (").count(), 1);
        assert!(verilog.contains("las_width_4_Adder inst_"));
        assert!(verilog.contains("las_width_4_Wrapper inst_"));
        assert!(verilog.contains("input wire signed [3:0] n_in0"));
        assert!(verilog.contains("input wire signed [7:0] n_in0"));
        let (expanded, _) = document.explode_module(&narrow).unwrap();
        assert_eq!(
            testbench.run(&expanded).unwrap().1[0].outputs,
            samples[0].outputs
        );
        assert!(workspace
            .dispatch(
                "module.set_width_parameter",
                json!({
                    "expected_revision":3, "definition":"Adder", "width":null
                }),
                "test"
            )
            .is_err());
        workspace
            .dispatch("design.undo", json!({"expected_revision":3}), "test")
            .unwrap();
        assert_eq!(workspace.document, before);
    }

    #[test]
    fn group_nest_reuse_expand_preserves_every_output() {
        let original = Document::demo();
        let (first, id) = original
            .group_module(&["add".into(), "bit_and".into()], "Arithmetic")
            .unwrap();
        assert_eq!(first.node(&id).unwrap().outputs().len(), 2);
        let (nested, outer) = first
            .group_module(&[id.clone(), "bit_xor".into(), "select".into()], "ALU")
            .unwrap();
        assert_eq!(nested.modules.len(), 2);
        for a in [0, 1, 13, u32::MAX as u64] {
            for b in [0, 2, 15, u32::MAX as u64] {
                for op in 0..3 {
                    let inputs =
                        BTreeMap::from([("a".into(), a), ("b".into(), b), ("op".into(), op)]);
                    assert_eq!(
                        original.evaluate(&inputs).unwrap(),
                        nested.evaluate(&inputs).unwrap()
                    );
                    let (expanded, _) = nested.explode_module(&outer).unwrap();
                    assert_eq!(
                        original.evaluate(&inputs).unwrap(),
                        expanded.evaluate(&inputs).unwrap()
                    );
                }
            }
        }
        let (reused, second) = nested.instantiate_module("ALU", 1800., 0.).unwrap();
        assert_ne!(second, outer);
        assert_eq!(
            reused
                .flatten()
                .unwrap()
                .nodes
                .iter()
                .filter(|n| n.kind == Kind::Add)
                .count(),
            2
        );
        let text = serde_json::to_string(&nested).unwrap();
        let restored: Document = serde_json::from_str(&text).unwrap();
        assert_eq!(restored, nested);
        assert_eq!(restored.rtl().unwrap(), nested.rtl().unwrap());
    }
    #[test]
    fn shared_definition_edit_rejects_interface_changes_and_supports_undo() {
        let mut workspace = Workspace::default();
        workspace
            .dispatch(
                "module.group",
                serde_json::json!({"expected_revision":0,"name":"Adder","ids":["add"]}),
                "test",
            )
            .unwrap();
        let before = workspace.document.clone();
        let edit = |id: &str, changes: serde_json::Value| {
            let mut op = serde_json::json!({"op":"update_node","id":id});
            op.as_object_mut()
                .unwrap()
                .extend(changes.as_object().unwrap().clone());
            serde_json::json!({"expected_revision":1,"definition":"Adder","operations":[op]})
        };
        assert!(workspace
            .dispatch(
                "module.edit",
                edit("in0", serde_json::json!({"name":"changed"})),
                "test",
            )
            .is_err());
        assert_eq!(workspace.document, before);
        let patch = edit("add", serde_json::json!({"kind":"sub"}));
        workspace
            .dispatch("module.edit", patch.clone(), "test")
            .unwrap();
        let inputs = BTreeMap::from([("a".into(), 9), ("b".into(), 3), ("op".into(), 0)]);
        assert_eq!(workspace.document.evaluate(&inputs).unwrap()["result"], 6);
        assert!(workspace.dispatch("module.edit", patch, "test").is_err());
        workspace
            .dispatch(
                "design.undo",
                serde_json::json!({"expected_revision":2}),
                "test",
            )
            .unwrap();
        assert_eq!(workspace.document, before);
    }

    #[test]
    fn recursion_bad_interfaces_and_stale_edits_are_rejected() {
        let (mut doc, id) = Document::demo()
            .group_module(&["add".into()], "Adder")
            .unwrap();
        doc.nodes
            .update(&id, |n| {
                if let NodeConfig::Module { inputs, .. } = &mut n.config {
                    inputs[0].width = 3;
                }
            })
            .unwrap();
        assert!(doc.validate(false).is_err());
        let (mut doc, id) = Document::demo()
            .group_module(&["add".into()], "Adder")
            .unwrap();
        let instance = doc.node(&id).unwrap().clone();
        Arc::make_mut(doc.modules.get_mut("Adder").unwrap())
            .nodes
            .push(instance);
        assert!(doc.validate(false).unwrap_err().contains("Recursive"));
        let mut workspace = Workspace::default();
        assert!(workspace
            .dispatch(
                "module.group",
                serde_json::json!({"expected_revision":1,"name":"Adder","ids":["add"]}),
                "test"
            )
            .is_err());
        workspace
            .dispatch(
                "module.group",
                serde_json::json!({"expected_revision":0,"name":"Adder","ids":["add"]}),
                "test",
            )
            .unwrap();
        workspace
            .dispatch(
                "design.undo",
                serde_json::json!({"expected_revision":1}),
                "test",
            )
            .unwrap();
        assert_eq!(*workspace.document, Document::demo());
    }
}
#[cfg(test)]
mod sequential_tests {
    use super::*;
    #[test]
    fn independent_register_instances_and_feedback_expansion() {
        let doc: Document = serde_json::from_value(serde_json::json!({
            "name":"Registers", "nodes":[
                {"id":"a","name":"a","kind":"input","width":8,"x":0,"y":0},
                {"id":"r","name":"r","kind":"register","width":8,"x":360,"y":0},
                {"id":"q","name":"q","kind":"output","width":8,"x":720,"y":0}
            ], "edges":[
                {"id":"ar","from":"a","to":"r","port":"d"},
                {"id":"rq","from":"r","to":"q","port":"a"}
            ]
        }))
        .unwrap();
        let (grouped, first) = doc.group_module(&["r".into()], "RegisterCell").unwrap();
        let (mut reused, second) = grouped
            .instantiate_module("RegisterCell", 360., 360.)
            .unwrap();
        let mut input = doc.node("a").unwrap().clone();
        input.id = "b".into();
        input.name = "b".into();
        reused.nodes.push(input);
        let mut output = doc.node("q").unwrap().clone();
        output.id = "s".into();
        output.name = "s".into();
        reused.nodes.push(output);
        reused.edges.push(Edge {
            id: "br".into(),
            from: "b".into(),
            source_port: "y".into(),
            to: second.clone(),
            port: "in0".into(),
        });
        reused.edges.push(Edge {
            id: "rs".into(),
            from: second,
            source_port: "out0".into(),
            to: "s".into(),
            port: "a".into(),
        });
        let rows = testbench::Testbench::import_csv(
            &reused,
            "cycle,reset,in.a,in.b,expect.q,expect.s\n1,1,3,9,0,0\n2,0,3,9,3,9\n3,0,7,21,7,21\n",
        )
        .unwrap();
        let tb = testbench::Testbench { version: 0, rows };
        let checks = tb.run(&reused).unwrap().2;
        assert_eq!(checks.passed, checks.total);
        let mut feedback = grouped;
        let incoming = feedback.edges.iter_mut().find(|e| e.to == first).unwrap();
        incoming.from = first.clone();
        incoming.source_port = "out0".into();
        feedback.validate(true).unwrap();
        let (expanded, _) = feedback.explode_module(&first).unwrap();
        expanded.validate(true).unwrap();
        let register = expanded
            .nodes
            .iter()
            .find(|n| n.kind == Kind::Register)
            .unwrap();
        assert!(expanded
            .edges
            .iter()
            .any(|e| e.from == register.id && e.to == register.id));
    }
    #[test]
    fn nested_signed_registers_reset_and_expectations_match_original() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../examples/signed-pipeline.json")).unwrap();
        let doc: Document = serde_json::from_value(fixture["document"].clone()).unwrap();
        let rows = testbench::Testbench::import_csv(
            &doc,
            include_str!("../../../examples/signed-pipeline-stimuli.csv"),
        )
        .unwrap();
        let tb = testbench::Testbench { version: 0, rows };
        let (_, expected, checks) = tb.run(&doc).unwrap();
        assert_eq!(checks.passed, checks.total);
        let (first, inner) = doc
            .group_module(&["sum".into(), "acc".into()], "Accumulator")
            .unwrap();
        let (nested, outer) = first
            .group_module(&[inner, "delay".into()], "Pipeline")
            .unwrap();
        let mut missing_reset = tb.clone();
        missing_reset.rows[0].reset = false;
        let error = missing_reset.run(&nested).unwrap_err();
        assert!(error.contains("Cycle 1 must assert the shared reset"));
        assert_eq!(
            testbench::Testbench::validate_rows(&nested, &missing_reset.rows).unwrap_err(),
            error
        );
        let (_, actual, checks) = tb.run(&nested).unwrap();
        assert_eq!(checks.passed, checks.total);
        assert_eq!(
            expected.iter().map(|s| &s.outputs).collect::<Vec<_>>(),
            actual.iter().map(|s| &s.outputs).collect::<Vec<_>>()
        );
        assert!(nested.rtl().unwrap().contains("posedge las_clk"));
        let (two, copy) = nested.instantiate_module("Pipeline", 2000., 0.).unwrap();
        let flat = two.flatten().unwrap();
        assert_eq!(
            flat.nodes
                .iter()
                .filter(|n| n.kind == Kind::Register)
                .count(),
            4
        );
        assert_ne!(outer, copy);
        let (expanded, _) = nested.explode_module(&outer).unwrap();
        assert_eq!(tb.run(&expanded).unwrap().2.passed, checks.total);
    }
    #[test]
    fn circuit_snippet_round_trips_nested_modules_and_rejects_conflicts() {
        let base = Document::demo();
        let (source, first) = base.group_module(&["add".into()], "Adder").unwrap();
        let (source, _) = source.group_module(&[first], "Outer").unwrap();
        let source = source.export_snippet("Outer").unwrap();
        let imported = base.import_snippet(&source).unwrap();
        assert_eq!(imported.nodes, base.nodes);
        assert_eq!(imported.modules.len(), 2);
        assert!(imported.instantiate_module("Outer", 0., 0.).is_ok());
        assert_eq!(imported.import_snippet(&source).unwrap(), imported);

        let (conflicting, _) = base.group_module(&["bit_and".into()], "Adder").unwrap();
        assert!(conflicting
            .import_snippet(&source)
            .unwrap_err()
            .contains("Adder"));
        assert!(!conflicting.modules.contains_key("Outer"));
    }
}
