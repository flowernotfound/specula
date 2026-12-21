//! Values for tab dragging, the preview, and the decision of the drop target.

use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};

use crate::pane_tree::{Direction, PaneId, Rect};
use ui::theme::Theme;

const EDGE_FRACTION: f32 = 0.25;
const PREVIEW_FONT_SIZE_PX: f32 = 12.0;

#[derive(Debug, Clone)]
pub struct TabDrag {
    pub tab: u64,
    pub title: SharedString,
}

pub struct TabDragPreview {
    title: SharedString,
}

impl TabDragPreview {
    pub fn new(drag: &TabDrag) -> TabDragPreview {
        TabDragPreview {
            title: drag.title.clone(),
        }
    }
}

impl Render for TabDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .px_2()
            .py_1()
            .rounded(px(theme.radius.small))
            .bg(theme.surface.raised)
            .text_color(theme.text.strong)
            .text_size(px(PREVIEW_FONT_SIZE_PX))
            .child(self.title.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Center,
    Edge(Direction),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DropTarget {
    /// `index` is the insertion position, and a value equal to the number of tabs points to the
    /// end. `line_x` is the `x` inside the window.
    Tab {
        pane: PaneId,
        index: usize,
        line_x: f32,
    },
    Zone {
        pane: PaneId,
        zone: Zone,
    },
}

impl DropTarget {
    pub fn pane(&self) -> PaneId {
        match self {
            DropTarget::Tab { pane, .. } | DropTarget::Zone { pane, .. } => *pane,
        }
    }
}

/// Returns the region that `(x, y)` inside `body` (the area of a pane below its tab bar) falls
/// into. Coordinates outside `body` are not expected (the caller checks that they are inside
/// `body`). The distance to an edge is compared as a ratio to the width or height. If the smallest
/// of the ratios is below `EDGE_FRACTION`, the result is the edge side. Otherwise it is the center.
pub fn zone_at(body: &Rect, x: f32, y: f32) -> Zone {
    let left = (x - body.x) / body.width;
    let right = 1.0 - left;
    let top = (y - body.y) / body.height;
    let bottom = 1.0 - top;
    let edges = [
        (left, Direction::Left),
        (right, Direction::Right),
        (top, Direction::Up),
        (bottom, Direction::Down),
    ];
    let (distance, side) = edges
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .expect("edges is not empty");
    if distance < EDGE_FRACTION {
        Zone::Edge(side)
    } else {
        Zone::Center
    }
}

pub fn zone_highlight_rect(body: &Rect, zone: Zone) -> Rect {
    let half_width = body.width / 2.0;
    let half_height = body.height / 2.0;
    match zone {
        Zone::Center => *body,
        Zone::Edge(Direction::Left) => Rect::new(body.x, body.y, half_width, body.height),
        Zone::Edge(Direction::Right) => {
            Rect::new(body.x + half_width, body.y, half_width, body.height)
        }
        Zone::Edge(Direction::Up) => Rect::new(body.x, body.y, body.width, half_height),
        Zone::Edge(Direction::Down) => {
            Rect::new(body.x, body.y + half_height, body.width, half_height)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: Rect = Rect {
        x: 100.0,
        y: 50.0,
        width: 400.0,
        height: 200.0,
    };

    // Summary: A position in a pane is an edge region when its ratio to an edge is below
    // `EDGE_FRACTION`, and the center region otherwise.
    #[test]
    fn zone_is_edge_within_a_quarter_and_center_inside() {
        // Arrange: A table of positions and the expected regions.
        let cases = [
            ("左端", 110.0, 150.0, Zone::Edge(Direction::Left)),
            ("右端", 490.0, 150.0, Zone::Edge(Direction::Right)),
            ("上端", 300.0, 55.0, Zone::Edge(Direction::Up)),
            ("下端", 300.0, 245.0, Zone::Edge(Direction::Down)),
            ("中央", 300.0, 150.0, Zone::Center),
            ("左の境の内側", 201.0, 150.0, Zone::Center),
            ("左の境の外側", 199.0, 150.0, Zone::Edge(Direction::Left)),
            ("左上は近い辺", 105.0, 120.0, Zone::Edge(Direction::Left)),
            ("左上の上寄り", 180.0, 52.0, Zone::Edge(Direction::Up)),
        ];
        for (name, x, y, expected) in cases {
            // Act & Assert: Finding the region from each position gives the expected region.
            assert_eq!(zone_at(&BODY, x, y), expected, "{name}");
        }
    }

    // Summary: When dropped on an edge the fill is the half where the new pane goes, and for the
    // center it is the whole pane.
    #[test]
    fn zone_highlight_rect_is_the_half_where_the_new_pane_goes() {
        // Arrange: A table of regions and the expected rectangles.
        let cases = [
            (
                Zone::Edge(Direction::Left),
                Rect::new(100.0, 50.0, 200.0, 200.0),
            ),
            (
                Zone::Edge(Direction::Right),
                Rect::new(300.0, 50.0, 200.0, 200.0),
            ),
            (
                Zone::Edge(Direction::Up),
                Rect::new(100.0, 50.0, 400.0, 100.0),
            ),
            (
                Zone::Edge(Direction::Down),
                Rect::new(100.0, 150.0, 400.0, 100.0),
            ),
            (Zone::Center, BODY),
        ];
        for (zone, expected) in cases {
            // Act: Find the fill rectangle of each region.
            let rect = zone_highlight_rect(&BODY, zone);

            // Assert: It is the expected rectangle.
            assert_eq!(rect, expected, "{zone:?}");
        }
    }
}
