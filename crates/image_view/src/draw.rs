//! Paints the checkerboard that shows through the transparent parts of an image.

use gpui::{Bounds, Pixels, Window, fill, point, px, size};
use ui::theme::Theme;

const SQUARE_PX: f32 = 8.0;

/// Fills the part of `picture` inside `area`, with the squares starting at the top left of
/// `picture`.
pub(crate) fn checkerboard(
    picture: Bounds<Pixels>,
    area: Bounds<Pixels>,
    theme: &Theme,
    window: &mut Window,
) {
    let visible = picture.intersect(&area);
    if visible.size.width <= px(0.0) || visible.size.height <= px(0.0) {
        return;
    }
    window.paint_quad(fill(visible, theme.text.muted));
    let squares = |from: Pixels, to: Pixels| {
        let first = (f32::from(from) / SQUARE_PX).floor() as i32;
        let last = (f32::from(to) / SQUARE_PX).ceil() as i32;
        first..last
    };
    let rows = squares(
        visible.origin.y - picture.origin.y,
        visible.bottom() - picture.origin.y,
    );
    let columns = squares(
        visible.origin.x - picture.origin.x,
        visible.right() - picture.origin.x,
    );
    for row in rows {
        for column in columns.clone().filter(|column| (row + column) % 2 != 0) {
            let square = Bounds::new(
                picture.origin + point(px(column as f32 * SQUARE_PX), px(row as f32 * SQUARE_PX)),
                size(px(SQUARE_PX), px(SQUARE_PX)),
            );
            window.paint_quad(fill(square.intersect(&visible), theme.text.faint));
        }
    }
}
