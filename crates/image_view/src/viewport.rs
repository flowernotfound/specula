//! The zoom and position of the image inside the area that shows it.

use gpui::{Point, Size, point};

pub(crate) const MIN_ZOOM: f32 = 0.1;
pub(crate) const MAX_ZOOM: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Fit {
    Contain,
    Width,
}

impl Fit {
    fn zoom(self, content: Size<f32>, area: Size<f32>) -> f32 {
        let of_width = area.width.max(1.0) / content.width;
        match self {
            Fit::Contain => of_width.min(area.height.max(1.0) / content.height),
            Fit::Width => of_width,
        }
    }

    fn initial_zoom(self, content: Size<f32>, area: Size<f32>) -> f32 {
        let zoom = self.zoom(content, area);
        match self {
            Fit::Contain => zoom.min(1.0),
            Fit::Width => zoom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Viewport {
    pub(crate) zoom: f32,
    pub(crate) top_left_in_area: Point<f32>,
}

impl Viewport {
    pub(crate) fn initial(fit: Fit, image: Size<f32>, area: Size<f32>) -> Self {
        Viewport {
            zoom: fit.initial_zoom(image, area),
            top_left_in_area: point(0.0, 0.0),
        }
        .clamped(image, area)
    }

    pub(crate) fn zoomed(
        self,
        zoom: f32,
        anchor: Point<f32>,
        fit: Fit,
        image: Size<f32>,
        area: Size<f32>,
    ) -> Self {
        let zoom = zoom.clamp(
            lowest_zoom(self.zoom, fit.zoom(image, area)),
            highest_zoom(self.zoom, fit.initial_zoom(image, area)),
        );
        let scale = zoom / self.zoom;
        Viewport {
            zoom,
            top_left_in_area: point(
                anchor.x - (anchor.x - self.top_left_in_area.x) * scale,
                anchor.y - (anchor.y - self.top_left_in_area.y) * scale,
            ),
        }
        .clamped(image, area)
    }

    pub(crate) fn panned(self, delta: Point<f32>, image: Size<f32>, area: Size<f32>) -> Self {
        Viewport {
            zoom: self.zoom,
            top_left_in_area: point(
                self.top_left_in_area.x + delta.x,
                self.top_left_in_area.y + delta.y,
            ),
        }
        .clamped(image, area)
    }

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
            top_left_in_area: point(
                clamp(self.top_left_in_area.x, image.width * self.zoom, area.width),
                clamp(
                    self.top_left_in_area.y,
                    image.height * self.zoom,
                    area.height,
                ),
            ),
        }
    }
}

fn lowest_zoom(current: f32, fitting: f32) -> f32 {
    MIN_ZOOM.min(fitting).min(current)
}

fn highest_zoom(current: f32, initial: f32) -> f32 {
    MAX_ZOOM.max(initial).max(current)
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
        for (name, image, zoom, top_left_in_area) in cases {
            // Act: Take the first view.
            let viewport = Viewport::initial(Fit::Contain, image, area);

            // Assert: The zoom and position are those of the case.
            assert_eq!(
                viewport,
                Viewport {
                    zoom,
                    top_left_in_area
                },
                "{name}"
            );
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
            top_left_in_area: point(-100.0, -50.0),
        };

        // Act: Zoom in about a point away from the center.
        let zoomed = start.zoomed(2.0, point(300.0, 200.0), Fit::Contain, image, area);

        // Assert: The image pixel (400, 250) stays at the anchor.
        assert_eq!(zoomed.top_left_in_area, point(-500.0, -300.0));

        // Act & Assert: The zoom stops at both ends of the range.
        assert_eq!(
            start
                .zoomed(100.0, point(0.0, 0.0), Fit::Contain, image, area)
                .zoom,
            20.0
        );
        assert_eq!(
            start
                .zoomed(0.001, point(0.0, 0.0), Fit::Contain, image, area)
                .zoom,
            0.1
        );
    }

    // Summary: An image more than ten times the area starts at its fitting zoom, which is then the
    // end of zooming out.
    #[test]
    fn a_huge_image_goes_down_to_its_fitting_zoom() {
        // Arrange: An image 20 times as wide as the area.
        let image = size(20000.0, 100.0);
        let area = size(1000.0, 500.0);

        // Act: Take the first view and zoom far out.
        let first = Viewport::initial(Fit::Contain, image, area);
        let out = first.zoomed(0.001, point(0.0, 0.0), Fit::Contain, image, area);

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
            top_left_in_area: point(400.0, 200.0),
        };

        // Act: Zoom out.
        let out = start.zoomed(0.04, point(0.0, 0.0), Fit::Contain, image, area);

        // Assert: The zoom stays.
        assert_eq!(out.zoom, 0.05);
    }

    // Summary: Zooming in from a zoom above the range, left by a wider area, does not shrink.
    #[test]
    fn zooming_in_above_the_range_never_shrinks() {
        // Arrange: A zoom of 40 of content that the area now fits at 10.
        let content = size(100.0, 100.0);
        let area = size(1000.0, 500.0);
        let start = Viewport {
            zoom: 40.0,
            top_left_in_area: point(0.0, 0.0),
        };

        // Act: Zoom in.
        let zoomed = start.zoomed(48.0, point(0.0, 0.0), Fit::Width, content, area);

        // Assert: The zoom stays.
        assert_eq!(zoomed.zoom, 40.0);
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
            top_left_in_area: point(-500.0, 200.0),
        };

        // Act: Pan far to both sides.
        let towards_start = start.panned(point(-9000.0, -9000.0), image, area);
        let towards_end = start.panned(point(9000.0, 9000.0), image, area);

        // Assert: The edges of the image stop at the edges of the area.
        assert_eq!(towards_start.top_left_in_area, point(-2000.0, 200.0));
        assert_eq!(towards_end.top_left_in_area, point(0.0, 200.0));
    }
}
