//! Paints the checkerboard that shows through the transparent parts of an image.

use gpui::{Bounds, ContentMask, Pixels, Window, fill};
use ui::theme::Theme;

const SQUARE_PX: f32 = 8.0;

pub(crate) fn checkerboard(
    picture: Bounds<Pixels>,
    area: Bounds<Pixels>,
    theme: &Theme,
    window: &mut Window,
) {
    // GPUI passes the size of a checkerboard square to the shader in device pixels.
    let square = SQUARE_PX * window.scale_factor();
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        window.paint_quad(fill(picture, theme.text.muted));
        window.paint_quad(fill(picture, gpui::checkerboard(theme.text.faint, square)));
    });
}
