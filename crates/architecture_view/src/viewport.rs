//! The zoom and position of the diagram inside the area that shows it.

use crate::layout::{Point, Rect, Size};

pub(crate) const MIN_ZOOM: f32 = 0.1;
pub(crate) const MAX_ZOOM: f32 = 2.0;
const INITIAL_MIN_ZOOM: f32 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Viewport {
    pub(crate) zoom: f32,
    /// Where the origin of the diagram is, relative to the area.
    pub(crate) offset: Point,
}

fn fitting_zoom(diagram: Size, area: Size) -> f32 {
    (area.width / diagram.width).min(area.height / diagram.height)
}

fn placed(zoom: f32, diagram: Size, area: Size) -> Viewport {
    let spare = Point {
        x: area.width - diagram.width * zoom,
        y: area.height - diagram.height * zoom,
    };
    let offset = if spare.x >= -0.5 && spare.y >= -0.5 {
        Point {
            x: spare.x / 2.0,
            y: spare.y / 2.0,
        }
    } else {
        Point::default()
    };
    Viewport { zoom, offset }
}

impl Viewport {
    pub(crate) fn initial(diagram: Size, area: Size) -> Self {
        let zoom = fitting_zoom(diagram, area).clamp(INITIAL_MIN_ZOOM, 1.0);
        placed(zoom, diagram, area)
    }

    pub(crate) fn fit_all(diagram: Size, area: Size) -> Self {
        let zoom = fitting_zoom(diagram, area).clamp(MIN_ZOOM, 1.0);
        placed(zoom, diagram, area)
    }

    pub(crate) fn to_area(self, point: Point) -> Point {
        Point {
            x: self.offset.x + point.x * self.zoom,
            y: self.offset.y + point.y * self.zoom,
        }
    }

    pub(crate) fn to_diagram(self, point: Point) -> Point {
        Point {
            x: (point.x - self.offset.x) / self.zoom,
            y: (point.y - self.offset.y) / self.zoom,
        }
    }

    pub(crate) fn rect_to_area(self, rect: Rect) -> Rect {
        let origin = self.to_area(Point {
            x: rect.x,
            y: rect.y,
        });
        Rect {
            x: origin.x,
            y: origin.y,
            width: rect.width * self.zoom,
            height: rect.height * self.zoom,
        }
    }

    pub(crate) fn zoomed(self, zoom: f32, anchor: Point, diagram: Size, area: Size) -> Self {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let under = self.to_diagram(anchor);
        Viewport {
            zoom,
            offset: Point {
                x: anchor.x - under.x * zoom,
                y: anchor.y - under.y * zoom,
            },
        }
        .clamped(diagram, area)
    }

    pub(crate) fn panned(self, delta: Point, diagram: Size, area: Size) -> Self {
        Viewport {
            zoom: self.zoom,
            offset: Point {
                x: self.offset.x + delta.x,
                y: self.offset.y + delta.y,
            },
        }
        .clamped(diagram, area)
    }

    pub(crate) fn clamped(self, diagram: Size, area: Size) -> Self {
        let clamp = |offset: f32, length: f32, room: f32| {
            let kept = (room / 2.0).min(length);
            offset.max(kept - length).min(room - kept)
        };
        Viewport {
            zoom: self.zoom,
            offset: Point {
                x: clamp(self.offset.x, diagram.width * self.zoom, area.width),
                y: clamp(self.offset.y, diagram.height * self.zoom, area.height),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Size = Size {
        width: 1000.0,
        height: 500.0,
    };

    fn size(width: f32, height: f32) -> Size {
        Size { width, height }
    }

    fn at(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    // Summary: The first view fits the diagram between 0.6 and 1.0, from the top left when 0.6
    // is not enough.
    #[test]
    fn the_initial_view_follows_the_size() {
        let cases = [
            ("small", size(500.0, 100.0), 1.0, at(250.0, 200.0)),
            ("fits", size(1250.0, 500.0), 0.8, at(0.0, 50.0)),
            ("large", size(4000.0, 500.0), 0.6, at(0.0, 0.0)),
        ];
        for (name, diagram, zoom, offset) in cases {
            // Act: Take the first view.
            let viewport = Viewport::initial(diagram, AREA);

            // Assert: The zoom and position are those of the case.
            assert_eq!(viewport, Viewport { zoom, offset }, "{name}");
        }
    }

    // Summary: Showing all shrinks no further than 0.1.
    #[test]
    fn fit_all_stops_at_the_smallest_zoom() {
        // Act: Fit a diagram fifty times as wide as the area.
        let viewport = Viewport::fit_all(size(50_000.0, 500.0), AREA);

        // Assert: The zoom is 0.1.
        assert_eq!(viewport.zoom, 0.1);
    }

    // Summary: Zooming keeps the diagram point under the anchor and stays from 0.1 to 2.0.
    #[test]
    fn zooming_keeps_the_anchor_and_the_range() {
        // Arrange: A view of a large diagram, moved from the origin.
        let diagram = size(4000.0, 2000.0);
        let start = Viewport {
            zoom: 1.0,
            offset: at(-100.0, -50.0),
        };
        let anchor = at(300.0, 200.0);
        let cases = [(0.5, 0.5), (1.6, 1.6), (9.0, 2.0)];
        for (asked, expected) in cases {
            // Act: Zoom about the anchor.
            let viewport = start.zoomed(asked, anchor, diagram, AREA);

            // Assert: The diagram point (400, 250) stays at the anchor.
            assert_eq!(viewport.zoom, expected, "{asked}");
            let moved = viewport.to_area(at(400.0, 250.0));
            assert!((moved.x - 300.0).abs() < 0.01, "{asked} {moved:?}");
            assert!((moved.y - 200.0).abs() < 0.01, "{asked} {moved:?}");
        }
        assert_eq!(start.zoomed(0.01, anchor, diagram, AREA).zoom, 0.1);
    }

    // Summary: Panning keeps half of the area or all of the diagram inside, whichever is less.
    #[test]
    fn panning_keeps_half_the_area_or_the_whole_diagram() {
        let cases = [
            (
                "larger than half the area",
                size(4000.0, 2000.0),
                at(-3500.0, -1750.0),
                at(500.0, 250.0),
            ),
            (
                "smaller than half the area",
                size(400.0, 200.0),
                at(0.0, 0.0),
                at(600.0, 300.0),
            ),
            (
                "each direction on its own",
                size(400.0, 2000.0),
                at(0.0, -1750.0),
                at(600.0, 250.0),
            ),
        ];
        for (name, diagram, low, high) in cases {
            // Arrange: A view at the origin.
            let start = Viewport {
                zoom: 1.0,
                offset: at(0.0, 0.0),
            };

            // Act: Pan far to both corners.
            let towards_start = start.panned(at(-9000.0, -9000.0), diagram, AREA);
            let towards_end = start.panned(at(9000.0, 9000.0), diagram, AREA);

            // Assert: The offsets stop at those of the case.
            assert_eq!(towards_start.offset, low, "{name}");
            assert_eq!(towards_end.offset, high, "{name}");
        }
    }
}
