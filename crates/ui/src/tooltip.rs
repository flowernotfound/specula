//! A text-only tooltip.

use gpui::{
    AnyView, App, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, px,
};

use crate::overlay::overlay_surface;
use crate::theme::Theme;

const FONT_SIZE_PX: f32 = 12.0;

pub struct TextTooltip {
    text: SharedString,
}

impl TextTooltip {
    pub fn build(text: SharedString, cx: &mut App) -> AnyView {
        cx.new(|_| TextTooltip { text }).into()
    }
}

impl Render for TextTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        overlay_surface(theme)
            .debug_selector(|| format!("text-tooltip-{}", self.text))
            .px_2()
            .py_1()
            .rounded(px(theme.radius.medium))
            .text_color(theme.text.primary)
            .text_size(px(FONT_SIZE_PX))
            .child(self.text.clone())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Hsla, TestAppContext};

    use super::*;
    use crate::input_frame::probe;
    use crate::test_support::draw;

    // Summary: The tooltip is drawn with the same background and border as the floating surface,
    // and corners of `radius.medium`.
    #[gpui::test]
    fn tooltip_uses_the_overlay_border_with_a_medium_radius(cx: &mut TestAppContext) {
        // Arrange: Show a text-only tooltip in a window.
        cx.update(crate::test_support::install_defaults);
        let (_tooltip, cx) = cx.add_window_view(|_, _| TextTooltip {
            text: "名前".into(),
        });
        draw(cx);

        // Act: Read the quads of the tooltip.
        let quads = probe::quads_at(cx, "text-tooltip-名前");

        // Assert: The background is `surface.raised`, the border is `border.overlay`, and the
        // corners of the bordered quad are `radius.medium`.
        assert_eq!(
            probe::solid_backgrounds_at(cx, "text-tooltip-名前"),
            [Hsla::from(Theme::DUSK.surface.raised)]
        );
        assert_eq!(
            probe::border_colors_at(cx, "text-tooltip-名前"),
            [Hsla::from(Theme::DUSK.border.overlay)]
        );
        let bordered: Vec<_> = quads
            .iter()
            .filter(|quad| quad.border_widths.top.0 > 0.0)
            .collect();
        assert!(!bordered.is_empty());
        for quad in bordered {
            assert_eq!(
                quad.corner_radii.top_left.0,
                Theme::DUSK.radius.medium * 2.0
            );
        }
    }
}
