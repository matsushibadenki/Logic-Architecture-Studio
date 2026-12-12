pub mod editor;
pub mod retained;
pub use unge_core::Viewport as NativeViewport;
pub use unge_interaction;
// UNGE rendering adapter. The design service remains the only editable authority.
// This crate derives an immutable render scene, never a second editable workspace.
use design_core::{Document, Kind};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use unge_core::{
    Cardinality, Command, DataType, Editor, Endpoint, Id, Locale, Port, Properties, Rect, Viewport,
};
use unge_render::{
    LabelCatalog, LabelText, NodeLabels, NodeTone, SceneIndex, SurfaceRenderer, Theme,
};

pub use design_core::{node_height, NODE_WIDTH};
fn text(en: &str, ja: &str, zh: &str) -> LabelText {
    LabelText {
        en: en.into(),
        ja: ja.into(),
        zh_cn: zh.into(),
    }
}
fn labels(kind: &Kind) -> (NodeTone, &'static str, LabelText) {
    match kind {
        Kind::Module => (NodeTone::Violet, "M", text("Module", "モジュール", "模块")),
        Kind::ZeroExtend => (
            NodeTone::Violet,
            "ZX",
            text("Zero extend", "ゼロ拡張", "零扩展"),
        ),
        Kind::SignExtend => (
            NodeTone::Amber,
            "SX",
            text("Sign extend", "符号拡張", "符号扩展"),
        ),
        Kind::Constant => (NodeTone::Mint, "#", text("Constant", "定数", "常量")),
        Kind::Slice => (NodeTone::Violet, "[:]", text("Slice", "スライス", "切片")),
        Kind::Concat => (
            NodeTone::Violet,
            "{}",
            text("y = {hi, lo}", "y = {hi, lo}", "y = {hi, lo}"),
        ),
        Kind::Input => (NodeTone::Mint, "I", text("Input", "入力", "输入")),
        Kind::Output => (NodeTone::Rose, "O", text("Output", "出力", "输出")),
        Kind::Add => (
            NodeTone::Blue,
            "+",
            text("y = a + b", "y = a + b", "y = a + b"),
        ),
        Kind::Sub => (
            NodeTone::Blue,
            "−",
            text("y = a − b", "y = a − b", "y = a − b"),
        ),
        Kind::Nand => (
            NodeTone::Violet,
            "NAND",
            text("y = ~(a & b)", "y = ~(a & b)", "y = ~(a & b)"),
        ),
        Kind::Nor => (
            NodeTone::Violet,
            "NOR",
            text("y = ~(a | b)", "y = ~(a | b)", "y = ~(a | b)"),
        ),
        Kind::Xnor => (
            NodeTone::Violet,
            "XNOR",
            text("y = ~(a ^ b)", "y = ~(a ^ b)", "y = ~(a ^ b)"),
        ),
        Kind::And => (
            NodeTone::Violet,
            "&",
            text("y = a & b", "y = a & b", "y = a & b"),
        ),
        Kind::Or => (
            NodeTone::Violet,
            "|",
            text("y = a | b", "y = a | b", "y = a | b"),
        ),
        Kind::Xor => (
            NodeTone::Violet,
            "^",
            text("y = a ^ b", "y = a ^ b", "y = a ^ b"),
        ),
        Kind::Not => (NodeTone::Violet, "~", text("y = ~a", "y = ~a", "y = ~a")),
        Kind::Register => (
            NodeTone::Amber,
            "D/Q",
            text(
                "↑ CLK · sync RST→0",
                "↑ CLK · 同期RST→0",
                "↑ CLK · 同步RST→0",
            ),
        ),
        Kind::Mux => (
            NodeTone::Amber,
            "M",
            text(
                "sel → d0 / d1 / d2",
                "sel → d0 / d1 / d2",
                "sel → d0 / d1 / d2",
            ),
        ),
    }
}
fn stable_id(domain: &str, id: &str) -> Id {
    let digest = Sha256::digest(format!("{domain}:{id}").as_bytes());
    Id::from_bytes(digest[..16].try_into().unwrap())
}
fn node_rect(n: &design_core::Node) -> Rect {
    Rect {
        x: n.x,
        y: n.y,
        width: NODE_WIDTH,
        height: n.height(),
    }
}
fn render_node(n: &design_core::Node) -> unge_core::Node {
    let port = |name: &str, width: u8, signed: Option<bool>, required: bool| Port {
        name: name.into(),
        data_type: DataType::Bits { width, signed },
        cardinality: Cardinality::Single,
        required,
    };
    unge_core::Node {
        id: stable_id("node", &n.id),
        type_id: n.id.clone(),
        inputs: n
            .inputs()
            .into_iter()
            .map(|(p, w)| port(p, w, n.input_signed(p), n.input_required(p)))
            .collect(),
        outputs: n
            .outputs()
            .into_iter()
            .map(|(p, w, s)| port(p, w, Some(s), false))
            .collect(),
        properties: if matches!(n.kind, Kind::Register | Kind::Module) {
            [(unge_core::CLOCKED_NODE_PROPERTY.into(), true.into())].into()
        } else {
            Properties::new()
        },
    }
}
fn render_edge(e: &design_core::Edge) -> unge_core::Edge {
    unge_core::Edge {
        id: stable_id("edge", &e.id),
        from: Endpoint {
            node: stable_id("node", &e.from),
            port: e.source_port.clone(),
        },
        to: Endpoint {
            node: stable_id("node", &e.to),
            port: e.port.clone(),
        },
    }
}
fn node_labels(n: &design_core::Node) -> NodeLabels {
    let (tone, symbol, mut caption) = labels(&n.kind);
    let expression = match &n.config {
        design_core::NodeConfig::Module { definition, .. } => Some(definition.clone()),
        design_core::NodeConfig::Constant { value } => Some(format!("y = {value}")),
        design_core::NodeConfig::Slice { lsb, .. } => {
            Some(format!("y = a[{}:{}]", lsb + n.width - 1, lsb))
        }
        design_core::NodeConfig::ZeroExtend { input_width } => Some(format!(
            "u{input_width} → {}{} · 0",
            if n.signed { "s" } else { "u" },
            n.width
        )),
        design_core::NodeConfig::SignExtend { input_width } => Some(format!(
            "s{input_width} → {}{} · MSB",
            if n.signed { "s" } else { "u" },
            n.width
        )),
        _ => None,
    };
    if let Some(expr) = expression {
        caption = text(&expr, &expr, &expr);
    }
    let title = format!(
        "{} · {}{}",
        n.name,
        n.width,
        if n.signed { "s" } else { "u" }
    );
    NodeLabels {
        tone,
        color: None,
        gate: None,
        hide_frame: false,
        symbol: symbol.into(),
        caption,
        state: None,
        changed_bits: None,
        next_state: None,
        port_values: None,
        signal_width: n.width,
        title: text(&title, &title, &title),
        inputs: n
            .inputs()
            .into_iter()
            .map(|(p, w)| {
                let display = if n.kind == Kind::Register {
                    match p {
                        "d" => "D",
                        "clk" => "CLK",
                        "rst" => "RST",
                        "pr" => "P̅R̅",
                        "clr" => "C̅L̅R̅",
                        _ => p,
                    }
                } else {
                    p
                };
                let label = if w == 1 {
                    display.into()
                } else {
                    format!("{display}[{}:0]", w - 1)
                };
                let label = if n.input_signed(p) == Some(true) {
                    format!("{label} s")
                } else {
                    label
                };
                (p.into(), text(&label, &label, &label))
            })
            .collect(),
        outputs: n
            .outputs()
            .into_iter()
            .map(|(port, width, signed)| {
                let display_port = if n.kind == Kind::Register {
                    if port == "qn" {
                        "Q̅"
                    } else {
                        "Q"
                    }
                } else {
                    port
                };
                let title = if width == 1 {
                    display_port.to_string()
                } else {
                    format!("{display_port}[{}:0]", width - 1)
                };
                let title = if signed { format!("{title} s") } else { title };
                (port.to_string(), text(&title, &title, &title))
            })
            .collect(),
    }
}
/// Stateless projection using UNGE's validated Batch and native port geometry.
pub fn project(
    document: &Document,
) -> Result<(unge_core::Document, LabelCatalog, BTreeMap<String, Id>), String> {
    document.validate(false)?;
    let ids: BTreeMap<_, _> = document
        .nodes
        .iter()
        .map(|n| (n.id.clone(), stable_id("node", &n.id)))
        .collect();
    let mut commands = vec![];
    let mut catalog = LabelCatalog::new();
    for n in &document.nodes {
        catalog.insert(n.id.clone(), node_labels(n));
        commands.push(Command::AddNode {
            node: render_node(n),
            rect: node_rect(n),
        });
    }
    for e in &document.edges {
        commands.push(Command::Connect {
            edge: unge_core::Edge {
                id: stable_id("edge", &e.id),
                from: Endpoint {
                    node: ids[&e.from],
                    port: e.source_port.clone(),
                },
                to: Endpoint {
                    node: ids[&e.to],
                    port: e.port.clone(),
                },
            },
        });
    }
    let mut editor = Editor::new(unge_core::Document::default(), 0).map_err(|e| e.to_string())?;
    if !commands.is_empty() {
        editor
            .execute(Command::Batch { commands })
            .map_err(|e| e.to_string())?;
    }
    Ok((editor.document().clone(), catalog, ids))
}

#[derive(Default)]
pub struct FaninMarks {
    pub edges: Vec<String>,
    pub masks: BTreeMap<String, String>,
}
struct SignalSample {
    fanin: Option<FaninMarks>,
    revision: u64,
    values: BTreeMap<String, String>,
    register_d: BTreeMap<String, String>,
    module_ports: BTreeMap<String, PortValues>,
}
pub use unge_render::{CpuSurfaceFrameTimings, GpuExecutionObserver, PortValues};

pub struct Renderer {
    pub dock_target: Option<[f32; 4]>,
    surface: SurfaceRenderer,
    size: [u32; 2],
    projection: Option<retained::RetainedProjection>,
    signal_sample: Option<SignalSample>,
    displayed_sample_revision: Option<u64>,
    node_colors: BTreeMap<String, String>,
    gate_symbols: bool,
    hide_gate_frames: bool,
    overlap_drag_drawable: bool,
    theme: Theme,
}
impl Renderer {
    pub fn new<W: HasWindowHandle + HasDisplayHandle + Send + Sync + 'static>(
        window: Arc<W>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        Ok(Self {
            dock_target: None,
            surface: pollster::block_on(SurfaceRenderer::new(window, [width, height]))?,
            size: [width, height],
            projection: None,
            signal_sample: None,
            displayed_sample_revision: None,
            node_colors: BTreeMap::new(),
            gate_symbols: false,
            hide_gate_frames: false,
            overlap_drag_drawable: cfg!(target_os = "macos")
                && std::env::var_os("LAS_GPU_OVERLAP_DRAWABLE").is_some(),
            theme: Theme::Dark,
        })
    }
    fn sync_document(&mut self, document: &Document) -> Result<(), String> {
        if let Some(projection) = &mut self.projection {
            projection.sync(document)?;
        } else {
            self.projection = Some(retained::RetainedProjection::new(document)?);
        }
        self.projection
            .as_mut()
            .unwrap()
            .set_node_colors(&self.node_colors);
        self.projection
            .as_mut()
            .unwrap()
            .set_gate_symbols(self.gate_symbols);
        self.projection
            .as_mut()
            .unwrap()
            .set_hide_gate_frames(self.hide_gate_frames);
        Ok(())
    }
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }
    pub fn set_hide_gate_frames(&mut self, hidden: bool) {
        self.hide_gate_frames = hidden;
    }
    pub fn set_gate_symbols(&mut self, enabled: bool) {
        self.gate_symbols = enabled;
    }
    pub fn set_node_colors(&mut self, colors: BTreeMap<String, String>) {
        let defaults = design_core::default_node_colors();
        self.node_colors = colors
            .into_iter()
            .filter(|(kind, color)| {
                defaults
                    .get(kind)
                    .is_none_or(|v| !v.eq_ignore_ascii_case(color))
            })
            .collect();
    }
    pub fn set_frame_latency(&mut self, frames: u32) {
        self.surface.set_frame_latency(frames);
    }
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.size == [width, height] {
            return;
        }
        self.size = [width, height];
        if let Err(e) = self.surface.resize(self.size) {
            eprintln!("Renderer resize: {e}");
        }
    }
    pub fn draw(
        &mut self,
        document: &Document,
        selected: Option<&str>,
        locale: &str,
    ) -> Result<(), String> {
        if self.size.contains(&0) {
            return Ok(());
        }
        self.sync_document(document)?;
        let projection = self.projection.as_ref().unwrap();
        let minx = document.nodes.iter().map(|n| n.x).fold(0., f32::min) - 30.;
        let miny = document.nodes.iter().map(|n| n.y).fold(0., f32::min) - 30.;
        let maxx = document
            .nodes
            .iter()
            .map(|n| n.x + NODE_WIDTH + 60.)
            .fold(1100., f32::max);
        let maxy = document
            .nodes
            .iter()
            .map(|n| n.y + n.height() + 60.)
            .fold(740., f32::max);
        let zoom = (self.size[0] as f32 / (maxx - minx))
            .min(self.size[1] as f32 / (maxy - miny))
            .clamp(0.02, 16.);
        let viewport = Viewport {
            origin: [
                minx - (self.size[0] as f32 / zoom - (maxx - minx)) / 2.,
                miny - (self.size[1] as f32 / zoom - (maxy - miny)) / 2.,
            ],
            zoom,
            size: self.size.map(|v| v as f32),
        };
        let selection: BTreeSet<_> = selected
            .and_then(|id| projection.ids.get(id))
            .copied()
            .into_iter()
            .collect();
        let scene = projection
            .index
            .scene_with_theme(
                viewport,
                &selection,
                &Default::default(),
                &projection.labels,
                match locale {
                    "ja" => Locale::Ja,
                    "zh" => Locale::ZhCn,
                    _ => Locale::En,
                },
                self.theme,
            )
            .map_err(|e| e.to_string())?;
        self.surface.draw(&scene, viewport)?;
        Ok(())
    }
    pub fn set_signal_sample(
        &mut self,
        revision: u64,
        values: BTreeMap<String, String>,
        register_d: BTreeMap<String, String>,
        module_ports: BTreeMap<String, PortValues>,
        fanin: Option<FaninMarks>,
    ) {
        self.signal_sample = Some(SignalSample {
            fanin,
            revision,
            values,
            register_d,
            module_ports,
        });
    }
    pub fn draw_editor(
        &mut self,
        document: &Document,
        locale: &str,
        view: &editor::EditorView,
        graph: [u32; 2],
        revision: u64,
        observe: Option<unge_render::GpuExecutionObserver>,
    ) -> Result<Option<(f64, unge_render::CpuSurfaceFrameTimings)>, String> {
        self.sync_document(document)?;
        let projection = self.projection.as_mut().unwrap();
        if self
            .displayed_sample_revision
            .is_some_and(|displayed| displayed != revision)
        {
            for label in projection.labels.values_mut() {
                label.state = None;
                label.next_state = None;
                label.changed_bits = None;
                label.port_values = None;
            }
            projection.index.set_fanin_edges(None);
            self.displayed_sample_revision = None;
        }
        if self
            .signal_sample
            .as_ref()
            .is_some_and(|sample| sample.revision <= revision)
        {
            let SignalSample {
                fanin,
                revision: sample_revision,
                values,
                register_d,
                mut module_ports,
            } = self.signal_sample.take().unwrap();
            if sample_revision == revision {
                for node in &document.nodes {
                    if let Some(label) = projection.labels.get_mut(&node.id) {
                        label.state = values.get(&node.id).cloned();
                        label.port_values = module_ports.remove(&node.id);
                        label.next_state = register_d.get(&node.id).cloned();
                        label.changed_bits =
                            fanin.as_ref().and_then(|f| f.masks.get(&node.id)).cloned();
                    }
                }
                projection.index.set_fanin_edges(
                    fanin.map(|f| f.edges.iter().map(|id| stable_id("edge", id)).collect()),
                );
                self.displayed_sample_revision = Some(revision);
            }
        }
        let theme = self.theme;
        let dock_target = self.dock_target;
        let index = &mut projection.index;
        let labels = &projection.labels;
        let viewport = view.viewport;
        let selection = &view.selection;
        let preview = view.interaction.preview();
        let dragging = !preview.placement.is_empty();
        let assemble = move || {
            // Own the exclusive borrow so the retained cache never requires Sync.
            let index = index;
            let mut scene = index
                .scene_with_theme(
                    viewport,
                    selection,
                    preview,
                    labels,
                    match locale {
                        "ja" => Locale::Ja,
                        "zh" => Locale::ZhCn,
                        _ => Locale::En,
                    },
                    theme,
                )
                .map_err(|e| e.to_string())?;
            if let Some([x, y, w, h]) = dock_target {
                let p = viewport.to_world([x, y]);
                let mut color = theme.palette().accent.linear();
                color[3] = 0.3;
                let width = w / viewport.zoom;
                let height = h / viewport.zoom;
                scene.quads.push(unge_render::Quad {
                    rect: [p[0] + width / 2., p[1] + height / 2., width, height],
                    color,
                    params: [0., 6., 0., 0.],
                });
            }
            Ok(scene)
        };
        if self.overlap_drag_drawable && dragging {
            let timed = observe.is_some();
            let drawn =
                self.surface
                    .draw_region_overlapped(view.viewport, graph, observe, assemble)?;
            return Ok(if timed { drawn } else { None });
        }
        let assembly = observe.as_ref().map(|_| std::time::Instant::now());
        let scene = assemble()?;
        if let Some(observe) = observe {
            let assembly_ms = assembly.unwrap().elapsed().as_secs_f64() * 1000.;
            return Ok(self
                .surface
                .draw_region_observed(&scene, view.viewport, graph, observe)?
                .map(|surface| (assembly_ms, surface)));
        }
        self.surface.draw_region(&scene, view.viewport, graph)?;
        Ok(None)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fanin_marks_only_requested_cables_and_restores_cached_scene() {
        let (doc, mut catalog, _) = project(&Document::demo()).unwrap();
        let mut index = SceneIndex::new(&doc);
        let view = Viewport {
            origin: [0., 0.],
            size: [1800., 1200.],
            zoom: 1.,
        };
        for theme in [Theme::Light, Theme::Dark] {
            let build = |index: &SceneIndex, labels: &LabelCatalog| {
                index
                    .scene_with_theme(
                        view,
                        &Default::default(),
                        &Default::default(),
                        labels,
                        Locale::En,
                        theme,
                    )
                    .unwrap()
            };
            let baseline = build(&index, &catalog);
            index.set_fanin_edges(Some([stable_id("edge", "a_add")].into()));
            catalog.get_mut("add").unwrap().changed_bits = Some("0x4".into());
            let scene = build(&index, &catalog);
            let wires: Vec<_> = scene
                .quads
                .iter()
                .filter(|quad| quad.params[2] == -1. && quad.rect[2] > 25.)
                .collect();
            assert!(wires
                .iter()
                .any(|q| q.color == theme.palette().amber.linear()));
            assert!(wires
                .iter()
                .any(|q| q.color == theme.palette().border.linear()));
            assert!(scene.labels.iter().any(|label| label.text == "Δ 0x4"));
            let cached = build(&index, &catalog);
            assert_eq!(cached.geometry_stats.rebuilt_edges, 0);
            index.set_fanin_edges(None);
            catalog.get_mut("add").unwrap().changed_bits = None;
            let restored = build(&index, &catalog);
            assert_eq!(restored.labels, baseline.labels);
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&restored.quads),
                bytemuck::cast_slice::<_, u8>(&baseline.quads)
            );
        }
    }

    #[test]
    fn smallest_lod_uses_role_fills_and_centered_white_symbols_only() {
        let (doc, catalog, _) = project(&Document::demo()).unwrap();
        let index = SceneIndex::new(&doc);
        for theme in [Theme::Dark, Theme::Light] {
            for zoom in [0.1, 0.2, 0.349, 0.35, 0.6, 0.2] {
                let scene = index
                    .scene_with_theme(
                        Viewport {
                            origin: [-60., -60.],
                            size: [1600., 1000.],
                            zoom,
                        },
                        &BTreeSet::new(),
                        &Default::default(),
                        &catalog,
                        Locale::Ja,
                        theme,
                    )
                    .unwrap();
                if zoom < 0.35 {
                    assert_eq!(scene.labels.len(), Document::demo().nodes.len());
                    assert!(scene.labels.iter().all(|l| l.centered
                        && l.bold
                        && l.color == [1.; 4]
                        && l.font_size >= 100.));
                    for expected in ["I", "+", "&", "⊕", "MUX", "O"] {
                        assert!(scene.labels.iter().any(|l| l.text == expected));
                    }
                    let add = Document::demo().node("add").unwrap().clone();
                    let center = [add.x + NODE_WIDTH / 2., add.y + add.height() / 2.];
                    let fill = scene
                        .quads
                        .iter()
                        .find(|q| q.rect[0..2] == center && q.rect[2] == NODE_WIDTH - 2.)
                        .unwrap();
                    let tone = theme.palette().tone(NodeTone::Blue).linear();
                    assert_eq!(
                        fill.color,
                        [tone[0] * 0.32, tone[1] * 0.32, tone[2] * 0.32, 1.]
                    );
                    let symbol = scene.labels.iter().find(|l| l.text == "+").unwrap();
                    assert!((symbol.rect.x + symbol.rect.width / 2. - center[0]).abs() < 0.001);
                    assert!((symbol.rect.y + symbol.rect.height / 2. - center[1]).abs() < 0.001);
                } else {
                    assert!(scene.labels.iter().any(|l| l.text == "add · 32u"));
                    assert!(scene.labels.iter().any(|l| l.text == "y = a + b"));
                }
            }
        }
    }
    #[test]
    fn overview_keeps_formula_and_width_legible_in_all_locales() {
        let (doc, catalog, _) = project(&Document::demo()).unwrap();
        let index = SceneIndex::new(&doc);
        for locale in [Locale::En, Locale::Ja, Locale::ZhCn] {
            for zoom in [0.4, 0.6, 1.0] {
                let scene = index
                    .scene_with_labels(
                        Viewport {
                            origin: [0., 0.],
                            size: [1600., 1000.],
                            zoom,
                        },
                        &BTreeSet::new(),
                        &Default::default(),
                        &catalog,
                        locale,
                    )
                    .unwrap();
                let formula = scene.labels.iter().find(|l| l.text == "y = a + b").unwrap();
                assert!(formula.font_size * zoom >= 11.0 - 0.001);
                let title = scene.labels.iter().find(|l| l.text == "add · 32u").unwrap();
                assert!(title.font_size * zoom >= 12.0 - 0.001);
                assert!(formula.rect.y >= title.rect.y + title.rect.height);
            }
        }
    }
    #[test]
    fn projection_keeps_register_feedback_edges() {
        let mut source = Document::demo();
        source
            .nodes
            .iter_mut()
            .find(|node| node.id == "bit_and")
            .unwrap()
            .kind = Kind::Register;
        source.edges.retain(|edge| edge.id != "b_bit_and");
        let input = source
            .edges
            .iter_mut()
            .find(|edge| edge.id == "a_bit_and")
            .unwrap();
        input.from = "select".into();
        input.port = "d".into();
        let (projection, _, ids) = project(&source).unwrap();
        assert_eq!(projection.graph().edges().len(), source.edges.len());
        assert!(projection.graph().edges().values().any(|edge| {
            edge.from.node == ids["select"] && edge.to.node == ids["bit_and"] && edge.to.port == "d"
        }));
    }

    #[test]
    fn projection_preserves_graph_and_widths() {
        let source = Document::demo();
        let (projection, _, ids) = project(&source).unwrap();
        assert_eq!(ids.len(), source.nodes.len());
        assert_eq!(projection.graph().nodes().len(), source.nodes.len());
        assert_eq!(projection.graph().edges().len(), source.edges.len());
        assert_eq!(source, Document::demo());
    }
}
