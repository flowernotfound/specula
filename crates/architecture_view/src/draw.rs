//! Drawing of the diagram: the dependencies as paths and the components as elements over them.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, Font, Hsla, InteractiveElement, IntoElement, ParentElement,
    PathBuilder, Pixels, StatefulInteractiveElement, Styled, TextRun, TextStyle, Window, div,
    point, px,
};
use ui::theme::{Color, Theme};
use ui::tooltip::TextTooltip;

use crate::graph::{Edge, Graph, Node};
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

/// The size to shape text at for `zoom`, rounded down to a multiple of `FONT_SIZE_STEP`.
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

fn component_opacity(graph: &Graph, index: usize, selected: Option<usize>) -> f32 {
    match selected {
        Some(selected) if !graph.is_near(index, selected) => DIMMED_OPACITY,
        _ => 1.0,
    }
}

/// In the coordinates of the area.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stroke {
    opacity: f32,
    width: f32,
    /// The length of the dashes and of the gaps, or `None` for a solid line.
    dash: Option<f32>,
    /// The tip, then the two corners of the base.
    arrow: [Point; 3],
}

/// `None` when the bounds of the dependency are outside the area.
fn stroke(
    edge: &Edge,
    points: &[Point],
    selected: Option<usize>,
    zoom: f32,
    area: Size,
) -> Option<Stroke> {
    let &[.., before, end] = points else {
        return None;
    };
    let (mut low, mut high) = (end, end);
    for p in points {
        low = Point {
            x: low.x.min(p.x),
            y: low.y.min(p.y),
        };
        high = Point {
            x: high.x.max(p.x),
            y: high.y.max(p.y),
        };
    }
    let margin = ARROW_LENGTH * zoom;
    let bounds = Rect {
        x: low.x - margin,
        y: low.y - margin,
        width: high.x - low.x + 2.0 * margin,
        height: high.y - low.y + 2.0 * margin,
    };
    let visible = Rect {
        x: 0.0,
        y: 0.0,
        width: area.width,
        height: area.height,
    };
    if !bounds.intersects(&visible) {
        return None;
    }

    let incident = selected.map(|selected| edge.from == selected || edge.to == selected);
    let back = if end.x >= before.x { -margin } else { margin };
    let half = ARROW_HALF_WIDTH * zoom;
    let corner = |y: f32| Point { x: end.x + back, y };
    Some(Stroke {
        opacity: if incident == Some(false) {
            DIMMED_EDGE_OPACITY
        } else {
            1.0
        },
        width: if incident == Some(true) {
            (SELECTED_EDGE_WIDTH * zoom).max(MIN_EDGE_WIDTH)
        } else {
            (EDGE_WIDTH * zoom).max(MIN_EDGE_WIDTH)
        },
        dash: edge
            .policy_or_name_only
            .then(|| (DASH * zoom).max(MIN_DASH)),
        arrow: [end, corner(end.y - half), corner(end.y + half)],
    })
}

pub(crate) fn controls(before: Point, next: Point) -> (Point, Point) {
    let middle = (before.x + next.x) / 2.0;
    let first = Point {
        x: middle,
        y: before.y,
    };
    let second = Point {
        x: middle,
        y: next.y,
    };
    (first, second)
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

#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    fill: Option<Color>,
    border: Color,
    dashed: bool,
    name: Color,
}

fn look(theme: &Theme, outside: bool, selected: bool) -> Look {
    let border = match (selected, outside) {
        (true, _) => theme.accent.primary,
        (false, true) => theme.text.faint,
        (false, false) => theme.border.overlay,
    };
    Look {
        fill: (!outside).then_some(theme.surface.raised),
        border,
        dashed: outside,
        name: if outside {
            theme.text.muted
        } else {
            theme.text.primary
        },
    }
}

fn component(scene: &Scene<'_>, index: usize, rect: Rect) -> AnyElement {
    let node = &scene.graph.nodes[index];
    let theme = scene.theme;
    let zoom = scene.viewport.zoom;
    let selected = scene.selected == Some(index);
    let opacity = component_opacity(scene.graph, index, scene.selected);
    let dimmed = opacity < 1.0;
    let look = look(&theme, node.outside, selected);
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
        line(single_line(&node.name), size, look.name.into())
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
        .when_some(look.fill, |element, fill| element.bg(fill))
        .border_1()
        .when(look.dashed, |element| element.border_dashed())
        .border_color(look.border)
        .rounded(px(theme.radius.medium * zoom))
        .opacity(opacity)
        .when(scene.truncated[index], |element| {
            element.tooltip(move |_, cx| TextTooltip::build(full.clone().into(), cx))
        })
        .children(name)
        .children(detail)
        .into_any_element()
}

pub(crate) fn paint_edges(scene: &Scene<'_>, area: Bounds<Pixels>, window: &mut Window) {
    let size = Size {
        width: f32::from(area.size.width),
        height: f32::from(area.size.height),
    };
    let on_screen = |p: Point| area.origin + point(px(p.x), px(p.y));
    for (edge, route) in scene.graph.edges.iter().zip(&scene.arrangement.routes) {
        let points: Vec<Point> = route.iter().map(|&p| scene.viewport.to_area(p)).collect();
        let zoom = scene.viewport.zoom;
        let Some(stroke) = stroke(edge, &points, scene.selected, zoom, size) else {
            continue;
        };
        let mut color: Hsla = if edge.policy_or_name_only {
            scene.theme.text.faint.into()
        } else {
            scene.theme.text.muted.into()
        };
        color.a *= stroke.opacity;
        let mut line = PathBuilder::stroke(px(stroke.width));
        if let Some(dash) = stroke.dash {
            line = line.dash_array(&[px(dash), px(dash)]);
        }
        let mut before = points[0];
        line.move_to(on_screen(before));
        for &next in &points[1..] {
            let (first, second) = controls(before, next);
            line.cubic_bezier_to(on_screen(next), on_screen(first), on_screen(second));
            before = next;
        }
        match line.build() {
            Ok(path) => window.paint_path(path, color),
            Err(error) => log::warn!("failed to build the path of a dependency: {error}"),
        }

        let [tip, low, high] = stroke.arrow.map(on_screen);
        let mut arrow = PathBuilder::fill();
        arrow.move_to(tip);
        arrow.line_to(low);
        arrow.line_to(high);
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

    fn edge(policy_or_name_only: bool) -> Edge {
        Edge {
            from: 0,
            to: 1,
            policy_or_name_only,
        }
    }

    fn at(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    const AREA: Size = Size {
        width: 100.0,
        height: 100.0,
    };

    // Summary: The look of a dependency follows its evidence, the selection and its direction.
    #[test]
    fn strokes_follow_the_dependency_and_the_selection() {
        let right = [at(10.0, 10.0), at(50.0, 30.0)];
        let left = [at(50.0, 30.0), at(10.0, 10.0)];
        let toward_right = [at(50.0, 30.0), at(42.0, 26.0), at(42.0, 34.0)];
        let toward_left = [at(10.0, 10.0), at(18.0, 6.0), at(18.0, 14.0)];
        let plain = Stroke {
            opacity: 1.0,
            width: 1.2,
            dash: None,
            arrow: toward_right,
        };
        let incident = Stroke {
            width: 1.8,
            ..plain
        };
        let cases = [
            ("no selection", false, None, right, plain),
            (
                "arrow to the left",
                false,
                None,
                left,
                Stroke {
                    arrow: toward_left,
                    ..plain
                },
            ),
            (
                "policy or name only",
                true,
                None,
                right,
                Stroke {
                    dash: Some(4.0),
                    ..plain
                },
            ),
            ("caller selected", false, Some(0), right, incident),
            ("callee selected", false, Some(1), right, incident),
            (
                "another selected",
                false,
                Some(2),
                right,
                Stroke {
                    opacity: 0.15,
                    ..plain
                },
            ),
        ];
        for (name, marked, selected, points, expected) in cases {
            // Act: Take the stroke.
            let found = stroke(&edge(marked), &points, selected, 1.0, AREA);

            // Assert: It is that of the case.
            assert_eq!(found, Some(expected), "{name}");
        }
    }

    // Summary: A dependency is drawn when a part of it is inside the area.
    #[test]
    fn strokes_outside_the_area_are_left_out() {
        let cases = [
            ("inside", [at(10.0, 10.0), at(50.0, 10.0)], true),
            ("partly inside", [at(90.0, 10.0), at(300.0, 10.0)], true),
            (
                "right of the area",
                [at(200.0, 10.0), at(300.0, 10.0)],
                false,
            ),
            ("below the area", [at(10.0, 200.0), at(50.0, 200.0)], false),
        ];
        for (name, points, expected) in cases {
            // Act: Take the stroke.
            let found = stroke(&edge(false), &points, None, 1.0, AREA);

            // Assert: There is one as the case says.
            assert_eq!(found.is_some(), expected, "{name}");
        }
    }

    // Summary: In both themes, a component outside the directory has no fill, a dashed border and
    // a muted name, and a selection colors the border of either kind with the accent.
    #[test]
    fn components_outside_the_directory_look_apart() {
        for theme in [Theme::DUSK, Theme::DAWN] {
            let inside = Look {
                fill: Some(theme.surface.raised),
                border: theme.border.overlay,
                dashed: false,
                name: theme.text.primary,
            };
            let outside = Look {
                fill: None,
                border: theme.text.faint,
                dashed: true,
                name: theme.text.muted,
            };
            let selected = |look: Look| Look {
                border: theme.accent.primary,
                ..look
            };
            let cases = [
                (false, false, inside),
                (false, true, selected(inside)),
                (true, false, outside),
                (true, true, selected(outside)),
            ];
            for (is_outside, is_selected, expected) in cases {
                // Act: Take the look.
                let found = look(&theme, is_outside, is_selected);

                // Assert: It is that of the case.
                assert_eq!(found, expected, "{is_outside} {is_selected}");
            }
        }
    }

    // Summary: A selection fades the components that it does not touch.
    #[test]
    fn components_away_from_the_selection_are_faded() {
        // Arrange: A dependency from the first of three components to the second.
        let graph = Graph {
            nodes: Vec::new(),
            edges: vec![edge(false)],
        };
        let cases = [(None, [1.0, 1.0, 1.0]), (Some(0), [1.0, 1.0, 0.25])];
        for (selected, expected) in cases {
            // Act: Take the opacity of each component.
            let found = [0, 1, 2].map(|index| component_opacity(&graph, index, selected));

            // Assert: It is that of the case.
            assert_eq!(found, expected, "{selected:?}");
        }
    }
}
