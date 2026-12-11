use std::collections::BTreeMap;
use unge_core::{Locale, Rect};

/// Presentation metadata supplied by the host; never persisted in Document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LabelText {
    pub en: String,
    pub ja: String,
    pub zh_cn: String,
}
impl LabelText {
    pub fn get(&self, locale: Locale) -> &str {
        match locale {
            Locale::En => &self.en,
            Locale::Ja => &self.ja,
            Locale::ZhCn => &self.zh_cn,
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeLabels {
    /// Accent shared by the header, ports and outgoing cables.
    pub tone: crate::NodeTone,
    pub gate: Option<crate::GateSymbol>,
    pub hide_frame: bool,
    /// Optional per-node-kind sRGB accent supplied by the host.
    pub color: Option<[u8; 3]>,
    /// Optional short symbol (two characters maximum) and one-line footer.
    pub symbol: String,
    pub caption: LabelText,
    pub state: Option<String>,
    pub changed_bits: Option<String>,
    pub next_state: Option<String>,
    pub signal_width: u8,
    pub title: LabelText,
    /// Keys are stable port identifiers; translations never change connections.
    pub inputs: BTreeMap<String, LabelText>,
    pub outputs: BTreeMap<String, LabelText>,
    pub port_values: Option<PortValues>,
}

/// Values of the named input and output pins in one sampled instance.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct PortValues {
    pub inputs: BTreeMap<String, String>,
    pub outputs: BTreeMap<String, String>,
}
pub type LabelCatalog = BTreeMap<String, NodeLabels>;

/// A single, clipped line in world coordinates. Labels are painted after the
/// indicated geometry instance, preserving node stacking and preview overlays.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLabel {
    pub text: String,
    pub rect: Rect,
    pub font_size: f32,
    pub right_aligned: bool,
    /// Center the visible glyph bounds on both axes within rect.
    pub centered: bool,
    pub bold: bool,
    pub color: [f32; 4],
    pub after_quad: usize,
}
pub(crate) fn label_text(localized: Option<&LabelText>, fallback: &str, locale: Locale) -> String {
    let text = localized
        .map(|v| v.get(locale))
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    // Bound shaping work independently of host metadata length. Keep one line.
    text.chars()
        .take(256)
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                ' '
            } else {
                c
            }
        })
        .collect()
}
