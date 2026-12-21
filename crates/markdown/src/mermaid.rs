use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Deref;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::time::Duration;

use merman::render::RenderError;
use merman::svg::SvgPipeline;
use merman::theme::{Appearance, Color, ThemeCompiler, ThemeSelection};
use merman::{
    CancelReason, MermaidConfig, OperationControl, RenderOutput, RenderRequest, Renderer,
    SvgRequest, TerminalDiagnosticClass,
};

use crate::{Block, BlockKind};

/// Colors used to draw diagrams (all 0xRRGGBB).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DiagramColors {
    pub edge_label: u32,
    /// Background of boxes.
    pub node: u32,
    pub node_border: u32,
    pub text: u32,
    /// Lines and arrows.
    pub line: u32,
    /// Background of groups (subgraph).
    pub cluster: u32,
    pub cluster_border: u32,
    /// Background of sequence-diagram notes.
    pub note: u32,
    /// Series colors for pie charts, Gantt charts, and so on.
    pub series: [u32; 8],
}

impl DiagramColors {
    fn theme_json(&self) -> String {
        let hex = |color: u32| {
            debug_assert!(color <= 0xff_ffff, "the color fits in 24 bits: {color:#x}");
            format!("\"#{color:06x}\"")
        };
        let series = self.series.map(hex).join(",");
        format!(
            concat!(
                "{{\"schema_version\":2,\"extends\":\"studio\",\"appearances\":{{\"dark\":{{",
                "\"seed\":{{\"canvas\":{background},\"ink\":{text},\"accent\":{accent}}},",
                "\"roles\":{{",
                "\"surface.node\":{node},\"surface.container\":{cluster},\"surface.callout\":{note},",
                "\"stroke.border\":{node_border},\"stroke.connector\":{line},\"stroke.guide\":{cluster_border},",
                "\"text.primary\":{text}}},",
                "\"data\":{{\"ink\":[{series}],\"fill\":[{series}]}}",
                "}}}}}}"
            ),
            background = hex(self.edge_label),
            text = hex(self.text),
            accent = hex(self.series[0]),
            node = hex(self.node),
            cluster = hex(self.cluster),
            note = hex(self.note),
            node_border = hex(self.node_border),
            line = hex(self.line),
            cluster_border = hex(self.cluster_border),
            series = series,
        )
    }
}

const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
const RENDER_TIMEOUT: Duration = Duration::from_secs(2);
/// Upper limit of the logical SVG size (width x height).
const MAX_DIAGRAM_AREA: f64 = 4_000_000.0;
/// Why a diagram could not be drawn. The screens turn it into a sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagramError {
    /// The drawing is larger than `MAX_DIAGRAM_AREA`.
    TooLarge,
    /// The code is not read as a Mermaid diagram.
    NotADiagram,
    /// Drawing took longer than `RENDER_TIMEOUT`.
    TooSlow,
    /// The drawing code panicked.
    Panicked,
    /// The kind of the diagram cannot be told from the code.
    TypeUnknown,
    /// The kind of the diagram (its name) is not supported.
    UnsupportedType(String),
    /// Any other failure. The message is the engine's own (English) message.
    Other(String),
}

const UNSUPPORTED_CODE: &str = "merman.parse.unsupported_diagram";
const NO_DIAGRAM_CODE: &str = "merman.parse.no_diagram_detected";

/// The SVG string built from Mermaid; it shares the same `Arc`, and the hash is computed only once
/// when it is built.
#[derive(Clone, Debug)]
pub struct Svg {
    text: Arc<str>,
    hash: u64,
}

impl Svg {
    pub fn new(text: &str) -> Svg {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        Svg {
            text: Arc::from(text),
            hash: hasher.finish(),
        }
    }

    /// Whether this shares the same `Arc` as `other`.
    pub fn is_same(&self, other: &Svg) -> bool {
        Arc::ptr_eq(&self.text, &other.text)
    }
}

impl Deref for Svg {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl Hash for Svg {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

impl PartialEq for Svg {
    fn eq(&self, other: &Svg) -> bool {
        self.is_same(other) || (self.hash == other.hash && self.text == other.text)
    }
}

impl Eq for Svg {}

/// The diagrams built in the previous parse; a diagram whose code is unchanged reuses this result
/// without calling Mermaid.
#[derive(Clone, Debug, Default)]
pub struct Diagrams(HashMap<(String, DiagramColors), Result<Svg, DiagramError>>);

impl Diagrams {
    /// Collects the diagrams of `blocks`; `colors` are the colors used when `blocks` was parsed.
    pub fn of(blocks: &[Block], colors: DiagramColors) -> Diagrams {
        let mut diagrams = Diagrams::default();
        blocks
            .iter()
            .for_each(|block| diagrams.collect(&block.kind, colors));
        diagrams
    }

    fn collect(&mut self, kind: &BlockKind, colors: DiagramColors) {
        match kind {
            BlockKind::Mermaid { code, diagram } => {
                self.0.insert((code.clone(), colors), diagram.clone());
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => {
                blocks.iter().for_each(|kind| self.collect(kind, colors));
            }
            BlockKind::List { items, .. } => items
                .iter()
                .flat_map(|item| &item.blocks)
                .for_each(|kind| self.collect(kind, colors)),
            _ => {}
        }
    }

    pub(crate) fn diagram(&self, code: &str, colors: DiagramColors) -> Result<Svg, DiagramError> {
        self.0
            .get(&(code.to_owned(), colors))
            .cloned()
            .unwrap_or_else(|| render(code, colors))
    }
}

#[cfg(test)]
pub(crate) const TEST_COLORS: DiagramColors = DiagramColors {
    edge_label: 0x15131c,
    node: 0x24202f,
    node_border: 0x3a3548,
    text: 0xddd8e8,
    line: 0x8c86a0,
    cluster: 0x1b1824,
    cluster_border: 0x2a2636,
    note: 0x2c2838,
    series: [
        0xff8a4c, 0xff5c8a, 0x7fd6d0, 0xffd97a, 0xd49cff, 0x8fa8ff, 0xa8e6a3, 0xff6b81,
    ],
};

#[cfg(test)]
thread_local! {
    static RENDER_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The number of times `render` was called on this thread.
#[cfg(test)]
pub(crate) fn render_calls() -> usize {
    RENDER_CALLS.with(std::cell::Cell::get)
}

/// Returns an SVG with a transparent background in the `colors` palette; when it cannot be drawn,
/// returns `Err` holding the reason.
pub(crate) fn render(code: &str, colors: DiagramColors) -> Result<Svg, DiagramError> {
    #[cfg(test)]
    RENDER_CALLS.with(|calls| calls.set(calls.get() + 1));
    catching_panics(|| draw(code, colors, RENDER_TIMEOUT))
}

fn catching_panics(draw: impl FnOnce() -> Result<Svg, DiagramError>) -> Result<Svg, DiagramError> {
    panic::catch_unwind(AssertUnwindSafe(draw)).unwrap_or(Err(DiagramError::Panicked))
}

fn draw(code: &str, colors: DiagramColors, timeout: Duration) -> Result<Svg, DiagramError> {
    let document = ThemeCompiler::new()
        .parse_json(colors.theme_json().as_bytes())
        .map_err(|error| DiagramError::Other(error.to_string()))?;
    let theme = ThemeSelection::document(document, Some(Appearance::Dark))
        .map_err(|error| DiagramError::Other(error.to_string()))?;
    let mut request = SvgRequest::default()
        .with_native_theme(theme)
        .with_background(TRANSPARENT);
    request.pipeline = Some(SvgPipeline::resvg_safe());
    request.environment = request.environment.with_trusted_theme_css(true);
    let control = OperationControl::new().with_deadline(timeout);
    let rendered = renderer(colors)?
        .render(RenderRequest::svg(code, control, request))
        .map_err(|error| error_of(&error))?;
    match rendered {
        RenderOutput::Svg(Some(svg)) if is_too_large(svg.svg()) => Err(DiagramError::TooLarge),
        RenderOutput::Svg(Some(svg)) => Ok(Svg::new(svg.svg())),
        _ => Err(DiagramError::NotADiagram),
    }
}

fn renderer(colors: DiagramColors) -> Result<Renderer, DiagramError> {
    let mut config = MermaidConfig::empty_object();
    config.set_value(
        "themeCSS",
        format!(".labelBkg{{background-color:#{:06x};}}", colors.edge_label).into(),
    );
    Renderer::builder()
        .with_site_config(config)
        .build()
        .map_err(|error| DiagramError::Other(error.to_string()))
}

/// When the root `viewBox` width x height exceeds `MAX_DIAGRAM_AREA`; false if it cannot be read.
fn is_too_large(svg: &str) -> bool {
    let Some(start) = svg.find("viewBox=\"") else {
        return false;
    };
    let rest = &svg[start + "viewBox=\"".len()..];
    let Some(end) = rest.find('"') else {
        return false;
    };
    let numbers: Vec<f64> = rest[..end]
        .split_whitespace()
        .filter_map(|number| number.parse().ok())
        .collect();
    matches!(numbers.as_slice(), [_, _, width, height] if width * height > MAX_DIAGRAM_AREA)
}

fn error_of(error: &RenderError) -> DiagramError {
    match error {
        RenderError::Cancelled(cancelled) if cancelled.reason == CancelReason::DeadlineExceeded => {
            DiagramError::TooSlow
        }
        RenderError::NoDiagram => DiagramError::TypeUnknown,
        RenderError::Parse(diagnostic) if diagnostic.class() == TerminalDiagnosticClass::Parse => {
            let details = diagnostic.terminal_diagnostic_details();
            match (details.code.as_str(), details.diagram_type) {
                (UNSUPPORTED_CODE, Some(kind)) => DiagramError::UnsupportedType(kind.to_string()),
                (NO_DIAGRAM_CODE, _) => DiagramError::TypeUnknown,
                _ => DiagramError::Other(error.to_string()),
            }
        }
        _ => DiagramError::Other(error.to_string()),
    }
}

#[cfg(test)]
#[path = "mermaid_tests.rs"]
mod tests;
