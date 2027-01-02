//! The zoom and position of the image inside the area that shows it.

use gpui::{Point, Size, point};

pub(crate) const MIN_ZOOM: f32 = 0.1;
pub(crate) const MAX_ZOOM: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Viewport {
    pub(crate) zoom: f32,
    /// Where the top left of the image is, relative to the area.
    pub(crate) offset: Point<f32>,
}

impl Viewport {
    /// Shrinks an image larger than the area to fit, even below `MIN_ZOOM`, and keeps a smaller
    /// one at its own size.
    pub(crate) fn initial(image: Size<f32>, area: Size<f32>) -> Self {
        Viewport {
            zoom: fitting(image, area).min(1.0),
            offset: point(0.0, 0.0),
        }
        .clamped(image, area)
    }

    /// Keeps the image pixel under `anchor` where it is, as far as `clamped` allows. The zoom goes
    /// below `MIN_ZOOM` only down to the fitting zoom or the current one.
    pub(crate) fn zoomed(
        self,
        zoom: f32,
        anchor: Point<f32>,
        image: Size<f32>,
        area: Size<f32>,
    ) -> Self {
        let lowest = MIN_ZOOM.min(fitting(image, area)).min(self.zoom);
        let zoom = zoom.clamp(lowest, MAX_ZOOM);
        let scale = zoom / self.zoom;
        Viewport {
            zoom,
            offset: point(
                anchor.x - (anchor.x - self.offset.x) * scale,
                anchor.y - (anchor.y - self.offset.y) * scale,
            ),
        }
        .clamped(image, area)
    }

    pub(crate) fn panned(self, delta: Point<f32>, image: Size<f32>, area: Size<f32>) -> Self {
        Viewport {
            zoom: self.zoom,
            offset: point(self.offset.x + delta.x, self.offset.y + delta.y),
        }
        .clamped(image, area)
    }

    /// Centers the image along a direction where it fits, and leaves no gap at either edge along
    /// a direction where it does not.
    pub(crate) fn clamped(self, image: Size<f32>, area: Size<f32>) -> Self {
        let clamp = |offset: f32, length: f32, room: f32| {
            if length <= room {
                (room - length) / 2.0
            } else {
                offset.clamp(room - length, 0.0)
            }
        };
        Viewport {
            zoom: self.zoom,
            offset: point(
                clamp(self.offset.x, image.width * self.zoom, area.width),
                clamp(self.offset.y, image.height * self.zoom, area.height),
            ),
        }
    }
}

/// The zoom at which the whole image fills the area along one direction.
fn fitting(image: Size<f32>, area: Size<f32>) -> f32 {
    (area.width.max(1.0) / image.width).min(area.height.max(1.0) / image.height)
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    // Summary: The first view shrinks a large image to fit and keeps a small one at its own size,
    // both centered.
    #[test]
    fn the_initial_view_fits_without_enlarging() {
        let area = size(1000.0, 500.0);
        let cases = [
            ("small", size(200.0, 100.0), 1.0, point(400.0, 200.0)),
            ("wide", size(4000.0, 1000.0), 0.25, point(0.0, 125.0)),
            ("tall", size(1000.0, 2000.0), 0.25, point(375.0, 0.0)),
        ];
        for (name, image, zoom, offset) in cases {
            // Act: Take the first view.
            let viewport = Viewport::initial(image, area);

            // Assert: The zoom and position are those of the case.
            assert_eq!(viewport, Viewport { zoom, offset }, "{name}");
        }
    }

    // Summary: Zooming keeps the image pixel under the anchor and stays from 0.1 to 20.
    #[test]
    fn zooming_keeps_the_anchor_and_the_range() {
        // Arrange: A view of an image larger than the area, moved from the origin.
        let image = size(4000.0, 2000.0);
        let area = size(1000.0, 500.0);
        let start = Viewport {
            zoom: 1.0,
            offset: point(-100.0, -50.0),
        };

        // Act: Zoom in about a point away from the center.
        let zoomed = start.zoomed(2.0, point(300.0, 200.0), image, area);

        // Assert: The image pixel (400, 250) stays at the anchor.
        assert_eq!(zoomed.offset, point(-500.0, -300.0));

        // Act & Assert: The zoom stops at both ends of the range.
        assert_eq!(start.zoomed(100.0, point(0.0, 0.0), image, area).zoom, 20.0);
        assert_eq!(start.zoomed(0.001, point(0.0, 0.0), image, area).zoom, 0.1);
    }

    // Summary: An image more than ten times the area starts at its fitting zoom, which is then the
    // end of zooming out.
    #[test]
    fn a_huge_image_goes_down_to_its_fitting_zoom() {
        // Arrange: An image 20 times as wide as the area.
        let image = size(20000.0, 100.0);
        let area = size(1000.0, 500.0);

        // Act: Take the first view and zoom far out.
        let first = Viewport::initial(image, area);
        let out = first.zoomed(0.001, point(0.0, 0.0), image, area);

        // Assert: Both are at the fitting zoom.
        assert_eq!(first.zoom, 0.05);
        assert_eq!(out.zoom, 0.05);
    }

    // Summary: Zooming out of a zoom below the range, left by a smaller area, does not enlarge.
    #[test]
    fn zooming_out_below_the_range_never_enlarges() {
        // Arrange: A zoom of 0.05 in an area that the image now fits at 0.25.
        let image = size(4000.0, 2000.0);
        let area = size(1000.0, 500.0);
        let start = Viewport {
            zoom: 0.05,
            offset: point(400.0, 200.0),
        };

        // Act: Zoom out.
        let out = start.zoomed(0.04, point(0.0, 0.0), image, area);

        // Assert: The zoom stays.
        assert_eq!(out.zoom, 0.05);
    }

    // Summary: Panning stops at the edges of an image larger than the area, and a direction where
    // the image fits stays centered.
    #[test]
    fn panning_stops_at_the_edges() {
        // Arrange: An image wider than the area and shorter than it.
        let image = size(3000.0, 100.0);
        let area = size(1000.0, 500.0);
        let start = Viewport {
            zoom: 1.0,
            offset: point(-500.0, 200.0),
        };

        // Act: Pan far to both sides.
        let towards_start = start.panned(point(-9000.0, -9000.0), image, area);
        let towards_end = start.panned(point(9000.0, 9000.0), image, area);

        // Assert: The edges of the image stop at the edges of the area.
        assert_eq!(towards_start.offset, point(-2000.0, 200.0));
        assert_eq!(towards_end.offset, point(0.0, 200.0));
    }
}
