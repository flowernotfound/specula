//! Drawing of the diagram: the dependencies as paths and the components as elements over them.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, Font, Hsla, InteractiveElement, IntoElement, ParentElement,
    PathBuilder, Pixels, StatefulInteractiveElement, Styled, TextRun, TextStyle, Window, div,
    point, px,
};
use ui::theme::Theme;
use ui::tooltip::TextTooltip;

use crate::graph::{Graph, Node};
use crate::layout::{Arrangement, HEADING_HEIGHT, Point, Rect, Size};
use crate::texts::Texts;
use crate::viewport::Viewport;

const NAME_FONT_SIZE: f32 = 13.0;
const DETAIL_FONT_SIZE: f32 = 11.0;
const LINE_HEIGHT_FACTOR: f32 = 1.3;
const FONT_SIZE_STEP: f32 = 0.5;
const MIN_FONT_SIZE: f32 = 4.0;
const NODE_HEIGHT: f32 = 40.0;
const NODE_MIN_WIDTH: f32 = 120.0;
const NODE_MAX_WIDTH: f32 = 260.0;
const NODE_SIDE_SPACE: f32 = 12.0;
const NODE_PADDING: f32 = 8.0;
const DIMMED_OPACITY: f32 = 0.25;
const DIMMED_EDGE_OPACITY: f32 = 0.15;
const EDGE_WIDTH: f32 = 1.2;
const SELECTED_EDGE_WIDTH: f32 = 1.8;
const MIN_EDGE_WIDTH: f32 = 0.75;
const DASH: f32 = 4.0;
const MIN_DASH: f32 = 2.0;
const ARROW_LENGTH: f32 = 8.0;
const ARROW_HALF_WIDTH: f32 = 4.0;

/// The size to shape text at for `zoom`, rounded down to steps so that few sizes are used.
/// `None` when the text would be too small to read.
pub(crate) fn font_size(base: f32, zoom: f32) -> Option<f32> {
    let size = (base * zoom / FONT_SIZE_STEP).floor() * FONT_SIZE_STEP;
    (size >= MIN_FONT_SIZE).then_some(size)
}

fn font() -> Font {
    TextStyle::default().font()
}

fn text_width(text: &str, size: f32, window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: font(),
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.to_string().into(), px(size), &[run], None);
    f32::from(line.width())
}

pub(crate) struct Measured {
    pub(crate) size: Size,
    pub(crate) truncated: bool,
}

pub(crate) fn measure(node: &Node, window: &Window) -> Measured {
    let name = text_width(&single_line(&node.name), NAME_FONT_SIZE, window);
    let detail = text_width(&single_line(&node.detail), DETAIL_FONT_SIZE, window);
    let natural = (name.max(detail) + 2.0 * NODE_SIDE_SPACE).ceil();
    Measured {
        size: Size {
            width: natural.clamp(NODE_MIN_WIDTH, NODE_MAX_WIDTH),
            height: NODE_HEIGHT,
        },
        truncated: natural > NODE_MAX_WIDTH,
    }
}

fn single_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

pub(crate) struct Scene<'a> {
    pub(crate) graph: &'a Graph,
    pub(crate) arrangement: &'a Arrangement,
    pub(crate) truncated: &'a [bool],
    pub(crate) selected: Option<usize>,
    pub(crate) viewport: Viewport,
    pub(crate) theme: Theme,
    pub(crate) texts: &'static Texts,
}

pub(crate) fn prepaint(
    scene: &Scene<'_>,
    area: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let zoom = scene.viewport.zoom;
    let visible = Rect {
        x: 0.0,
        y: 0.0,
        width: f32::from(area.size.width),
        height: f32::from(area.size.height),
    };
    let mut elements = Vec::new();
    let mut place = |rect: Rect, element: AnyElement, window: &mut Window, cx: &mut App| {
        let mut element = element;
        let origin = area.origin + point(px(rect.x), px(rect.y));
        let space = gpui::size(px(rect.width).into(), px(rect.height).into());
        element.layout_as_root(space, window, cx);
        element.prepaint_at(origin, window, cx);
        elements.push(element);
    };

    for (index, rect) in scene.arrangement.rects.iter().enumerate() {
        let rect = scene.viewport.rect_to_area(*rect);
        if rect.intersects(&visible) {
            place(rect, component(scene, index, rect), window, cx);
        }
    }
    if let Some(isolated) = scene.arrangement.isolated
        && let Some(size) = font_size(NAME_FONT_SIZE, zoom)
    {
        let origin = scene.viewport.to_area(isolated.heading);
        let text = (scene.texts.isolated)(isolated.count);
        let rect = Rect {
            x: origin.x,
            y: origin.y,
            width: text_width(&text, size, window) + NODE_PADDING,
            height: HEADING_HEIGHT * zoom,
        };
        if rect.intersects(&visible) {
            let heading = div()
                .debug_selector(|| "architecture-isolated-heading".to_string())
                .w(px(rect.width))
                .font(font())
                .text_size(px(size))
                .whitespace_nowrap()
                .text_color(scene.theme.text.muted)
                .child(text)
                .into_any_element();
            place(rect, heading, window, cx);
        }
    }
    elements
}

fn component(scene: &Scene<'_>, index: usize, rect: Rect) -> AnyElement {
    let node = &scene.graph.nodes[index];
    let theme = scene.theme;
    let zoom = scene.viewport.zoom;
    let selected = scene.selected == Some(index);
    let dimmed = scene
        .selected
        .is_some_and(|selected| !scene.graph.is_near(index, selected));
    let line = |text: String, size: f32, color: Hsla| {
        div()
            .w_full()
            .text_center()
            .truncate()
            .text_size(px(size))
            .line_height(px(size * LINE_HEIGHT_FACTOR))
            .text_color(color)
            .child(text)
    };
    let id = node.id.as_str();
    let name = font_size(NAME_FONT_SIZE, zoom).map(|size| {
        line(single_line(&node.name), size, theme.text.primary.into())
            .debug_selector(|| format!("component-name:{id}"))
    });
    let detail = font_size(DETAIL_FONT_SIZE, zoom)
        .map(|size| line(single_line(&node.detail), size, theme.text.muted.into()));
    let full = format!("{}\n{}", node.name, node.detail);
    div()
        .id(("architecture-component", index))
        .debug_selector(|| {
            let state = match (selected, dimmed) {
                (true, _) => "selected",
                (_, true) => "dimmed",
                _ => "plain",
            };
            format!("component:{id}:{state}")
        })
        .w(px(rect.width))
        .h(px(rect.height))
        .flex()
        .flex_col()
        .justify_center()
        .overflow_hidden()
        .px(px(NODE_PADDING * zoom))
        .font(font())
        .bg(theme.surface.raised)
        .border_1()
        .border_color(if selected {
            theme.accent.primary
        } else {
            theme.border.overlay
        })
        .rounded(px(theme.radius.medium * zoom))
        .when(dimmed, |element| element.opacity(DIMMED_OPACITY))
        .when(scene.truncated[index], |element| {
            element.tooltip(move |_, cx| TextTooltip::build(full.clone().into(), cx))
        })
        .children(name)
        .children(detail)
        .into_any_element()
}

pub(crate) fn paint_edges(scene: &Scene<'_>, area: Bounds<Pixels>, window: &mut Window) {
    let zoom = scene.viewport.zoom;
    let on_screen = |p: Point| {
        let p = scene.viewport.to_area(p);
        area.origin + point(px(p.x), px(p.y))
    };
    for (edge, route) in scene.graph.edges.iter().zip(&scene.arrangement.routes) {
        let points: Vec<_> = route.iter().map(|&p| on_screen(p)).collect();
        let Some((&first, rest)) = points.split_first() else {
            continue;
        };
        let (mut low, mut high) = (first, first);
        for p in rest {
            low = point(low.x.min(p.x), low.y.min(p.y));
            high = point(high.x.max(p.x), high.y.max(p.y));
        }
        let margin = px(ARROW_LENGTH * zoom);
        let bounds = Bounds::from_corners(
            point(low.x - margin, low.y - margin),
            point(high.x + margin, high.y + margin),
        );
        if !bounds.intersects(&area) {
            continue;
        }

        let incident = scene
            .selected
            .map(|selected| edge.from == selected || edge.to == selected);
        let mut color: Hsla = if edge.iam_only {
            scene.theme.text.faint.into()
        } else {
            scene.theme.text.muted.into()
        };
        if incident == Some(false) {
            color.a *= DIMMED_EDGE_OPACITY;
        }
        let width = if incident == Some(true) {
            SELECTED_EDGE_WIDTH
        } else {
            EDGE_WIDTH
        };
        let mut line = PathBuilder::stroke(px((width * zoom).max(MIN_EDGE_WIDTH)));
        if edge.iam_only {
            let dash = px((DASH * zoom).max(MIN_DASH));
            line = line.dash_array(&[dash, dash]);
        }
        line.move_to(first);
        let mut before = first;
        for &next in rest {
            let middle = (before.x + next.x) / 2.0;
            line.cubic_bezier_to(next, point(middle, before.y), point(middle, next.y));
            before = next;
        }
        match line.build() {
            Ok(path) => window.paint_path(path, color),
            Err(error) => log::warn!("failed to build the path of a dependency: {error}"),
        }

        let Some(&[before, end]) = points.last_chunk::<2>() else {
            continue;
        };
        let back = if end.x >= before.x {
            -px(ARROW_LENGTH * zoom)
        } else {
            px(ARROW_LENGTH * zoom)
        };
        let half = px(ARROW_HALF_WIDTH * zoom);
        let mut arrow = PathBuilder::fill();
        arrow.move_to(end);
        arrow.line_to(point(end.x + back, end.y - half));
        arrow.line_to(point(end.x + back, end.y + half));
        arrow.close();
        if let Ok(path) = arrow.build() {
            window.paint_path(path, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: Text sizes are rounded down to half pixels, and text under 4px is left out.
    #[test]
    fn font_sizes_are_stepped() {
        let cases = [
            (13.0, 1.0, Some(13.0)),
            (13.0, 0.99, Some(12.5)),
            (11.0, 1.13, Some(12.0)),
            (13.0, 0.31, Some(4.0)),
            (13.0, 0.3, None),
        ];
        for (base, zoom, expected) in cases {
            // Act & Assert: The size is that of the case.
            assert_eq!(font_size(base, zoom), expected, "{base} {zoom}");
        }
    }
}
