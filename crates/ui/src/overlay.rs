//! The floating surface of an overlaid screen.

use gpui::{BoxShadow, Div, Styled, div, point, px};

use crate::theme::Theme;

const PADDING_PX: f32 = 4.0;

pub(crate) fn overlay_shadows(theme: &Theme) -> Vec<BoxShadow> {
    theme
        .shadow
        .overlay
        .iter()
        .map(|layer| BoxShadow {
            color: layer.color.into(),
            offset: point(px(0.0), px(layer.offset_y)),
            blur_radius: px(layer.blur),
            spread_radius: px(0.0),
            inset: false,
        })
        .collect()
}

pub fn overlay_surface(theme: &Theme) -> Div {
    div()
        .bg(theme.surface.raised)
        .border_1()
        .border_color(theme.border.overlay)
        .rounded(px(theme.radius.large))
        .p(px(PADDING_PX))
        .shadow(overlay_shadows(theme))
}

#[cfg(test)]
mod tests {
    use gpui::{AbsoluteLength, DefiniteLength, Fill, Hsla, Styled};

    use super::*;

    // Summary: The floating surface has background `surface.raised`, border `border.overlay`, and
    // corners `radius.large`, and carries two shadow layers.
    #[test]
    fn surface_is_raised_with_an_overlay_border_and_two_shadows() {
        // Arrange: List the two shadow layers of the theme as raw values.
        let theme = Theme::DUSK;
        let expected = [(12.0, 32.0, 0.45), (2.0, 6.0, 0.30)];

        // Act: Build the floating surface.
        let mut surface = overlay_surface(&theme);

        // Assert: The background, border, and corners are as expected, and the two shadows are
        // listed starting from the wide back layer.
        let style = surface.style();
        assert_eq!(style.background, Some(Fill::from(theme.surface.raised)));
        assert_eq!(style.border_color, Some(Hsla::from(theme.border.overlay)));
        assert_eq!(
            style.corner_radii.top_left,
            Some(AbsoluteLength::Pixels(px(theme.radius.large)))
        );
        let shadows = style.box_shadow.clone().unwrap();
        assert_eq!(shadows.len(), 2);
        for (shadow, (offset_y, blur, alpha)) in shadows.iter().zip(expected) {
            assert_eq!(shadow.offset, point(px(0.0), px(offset_y)));
            assert_eq!(shadow.blur_radius, px(blur));
            assert_eq!(shadow.color.h, 0.0);
            assert_eq!(shadow.color.l, 0.0);
            assert!((shadow.color.a - alpha).abs() < 0.005);
        }
    }

    // Summary: The padding inside the floating surface is 4px on all four sides.
    #[test]
    fn surface_has_four_pixels_of_padding() {
        // Act: Build the floating surface.
        let mut surface = overlay_surface(&Theme::DUSK);

        // Assert: The padding is 4px on the top, bottom, left, and right.
        let padding = surface.style().padding.clone();
        for side in [padding.top, padding.right, padding.bottom, padding.left] {
            assert_eq!(side, Some(DefiniteLength::from(px(4.0))));
        }
    }

    // Summary: The border color is white in Dusk and black in Dawn, both at 8% opacity.
    #[test]
    fn overlay_border_is_translucent_and_contrasts_with_the_surface() {
        // Arrange: List the border color (0xRRGGBB) of each theme.
        let expected = [(Theme::DUSK, 0xffffff), (Theme::DAWN, 0x000000)];

        for (theme, hex) in expected {
            // Act & Assert: The border color is the expected color, and the opacity is 8%.
            assert_eq!(theme.border.overlay.hex(), hex);
            assert!((theme.border.overlay.alpha() - 0.08).abs() < 0.005);
        }
    }
}
