//! Monospace font size and how a single cell is measured.

use gpui::{Font, FontFeatures, FontStyle, FontWeight, SharedString, WindowTextSystem, px};

use crate::theme::Theme;

const FONT_SIZE_PX: f32 = 14.0;
const LINE_HEIGHT_RATIO: f32 = 1.2;
const MEASURED_CHAR: char = 'm';

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub cell_width: f32,
    pub cell_height: f32,
    pub font_size: f32,
}

impl Metrics {
    pub fn from_advance(advance: f32) -> Metrics {
        Metrics {
            cell_width: advance.ceil(),
            cell_height: (FONT_SIZE_PX * LINE_HEIGHT_RATIO).ceil(),
            font_size: FONT_SIZE_PX,
        }
    }

    pub fn measure(text_system: &WindowTextSystem, theme: &Theme) -> Metrics {
        let font_id = text_system.resolve_font(&font(theme, false, false));
        let advance = text_system
            .advance(font_id, px(FONT_SIZE_PX), MEASURED_CHAR)
            .map(|size| f32::from(size.width))
            .unwrap_or_else(|error| {
                log::warn!(
                    "failed to measure the cell width; using half the font size instead: {error}"
                );
                FONT_SIZE_PX / 2.0
            });
        Metrics::from_advance(advance)
    }

    /// Returns the number of columns and rows, each at least one.
    pub fn grid_size(&self, width: f32, height: f32) -> (u16, u16) {
        let count =
            |length: f32, cell: f32| (length / cell).floor().clamp(1.0, f32::from(u16::MAX)) as u16;
        (
            count(width, self.cell_width),
            count(height, self.cell_height),
        )
    }
}

pub fn font(theme: &Theme, bold: bool, italic: bool) -> Font {
    Font {
        family: SharedString::from(theme.font.mono),
        features: FontFeatures::disable_ligatures(),
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..Font::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: The column and row counts are the area size divided by the cell size, rounded down.
    #[test]
    fn grid_size_floors_area_over_cell() {
        // Arrange: Create a cell with width 9 and height 17.
        let metrics = Metrics::from_advance(8.4);

        // Act & Assert: Width 900 and height 599 give 100 columns and 35 rows.
        assert_eq!(metrics.grid_size(900.0, 599.0), (100, 35));
    }

    // Summary: The cell width is the advance rounded up to an integer, and the height is 1.2 times
    // the font size rounded up.
    #[test]
    fn cell_size_rounds_up_to_whole_pixels() {
        // Act: Build Metrics from an advance of 8.4.
        let metrics = Metrics::from_advance(8.4);

        // Assert: The width is 9, and the height is 17 (14 × 1.2 = 16.8 rounded up).
        assert_eq!(
            metrics,
            Metrics {
                cell_width: 9.0,
                cell_height: 17.0,
                font_size: 14.0
            }
        );
    }

    // Summary: The column and row counts are at least one even when the window is smaller than a
    // single cell.
    #[test]
    fn grid_size_is_at_least_one() {
        // Act & Assert: A size smaller than a cell still gives (1, 1).
        assert_eq!(Metrics::from_advance(8.0).grid_size(3.0, 3.0), (1, 1));
    }
}
