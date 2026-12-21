//! The outer frame of an input field, whose border color changes with its state.

use gpui::{Div, Styled, div, px};

use crate::theme::{Color, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputState {
    Idle,
    Focused,
    Invalid,
}

impl InputState {
    pub fn of(invalid: bool, focused: bool) -> InputState {
        if invalid {
            InputState::Invalid
        } else if focused {
            InputState::Focused
        } else {
            InputState::Idle
        }
    }

    pub(crate) fn border(self, theme: &Theme) -> Color {
        match self {
            InputState::Idle => theme.border.guide,
            InputState::Focused => theme.accent.primary,
            InputState::Invalid => theme.status.error,
        }
    }
}

pub fn input_frame(state: InputState, theme: &Theme) -> Div {
    div()
        .bg(theme.surface.base)
        .border_1()
        .border_color(state.border(theme))
        .rounded(px(theme.radius.medium))
}

#[cfg(any(test, feature = "test-support"))]
pub mod probe {
    use gpui::{Action, KeyContext, Quad, VisualTestContext};

    pub fn quads_at(cx: &mut VisualTestContext, selector: &'static str) -> Vec<Quad> {
        let bounds = cx.debug_bounds(selector).expect("the element is painted");
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let wanted = [
                f32::from(bounds.origin.x) * scale,
                f32::from(bounds.origin.y) * scale,
                f32::from(bounds.size.width) * scale,
                f32::from(bounds.size.height) * scale,
            ];
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    let rect = [
                        quad.bounds.origin.x.0,
                        quad.bounds.origin.y.0,
                        quad.bounds.size.width.0,
                        quad.bounds.size.height.0,
                    ];
                    rect.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.5)
                })
                .collect()
        })
    }

    pub fn border_colors_at(cx: &mut VisualTestContext, selector: &'static str) -> Vec<gpui::Hsla> {
        let mut colors: Vec<gpui::Hsla> = Vec::new();
        for quad in quads_at(cx, selector) {
            if quad.border_widths.top.0 > 0.0 && !colors.contains(&quad.border_color) {
                colors.push(quad.border_color);
            }
        }
        colors
    }

    pub fn solid_backgrounds_at(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> Vec<gpui::Hsla> {
        let mut colors: Vec<gpui::Hsla> = Vec::new();
        for quad in quads_at(cx, selector) {
            let color = quad.background.as_solid();
            if let Some(color) = color.filter(|color| color.a > 0.0 && !colors.contains(color)) {
                colors.push(color);
            }
        }
        colors
    }

    pub fn shortcut_label(
        cx: &mut VisualTestContext,
        action: &dyn Action,
        context: &str,
    ) -> String {
        cx.update(|window, _| {
            let context = KeyContext::parse(context).unwrap();
            let bindings = window.bindings_for_action_in_context(action, context);
            let keystroke = &bindings[0].keystrokes()[0];
            let modifiers = keystroke.modifiers();
            format!(
                "{}{}{}{}",
                if modifiers.shift { "⇧" } else { "" },
                if modifiers.alt { "⌥" } else { "" },
                if modifiers.platform { "⌘" } else { "" },
                keystroke.key().to_uppercase()
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AbsoluteLength, Fill, Hsla, Styled};

    use super::*;

    // Summary: The frame border is `border.guide` when `Idle`, `accent.primary` when `Focused`, and
    // `status.error` when `Invalid`.
    #[test]
    fn border_follows_the_state() {
        // Arrange: List pairs of a state and the expected border color.
        let theme = Theme::DUSK;
        let cases = [
            (InputState::Idle, theme.border.guide),
            (InputState::Focused, theme.accent.primary),
            (InputState::Invalid, theme.status.error),
        ];

        for (state, expected) in cases {
            // Act: Build a frame for each state.
            let mut frame = input_frame(state, &theme);

            // Assert: The border has that color, the background is `surface.base`, and the corners
            // use `radius.medium`.
            let style = frame.style();
            assert_eq!(style.border_color, Some(Hsla::from(expected)), "{state:?}");
            assert_eq!(
                style.background,
                Some(Fill::from(theme.surface.base)),
                "{state:?}"
            );
            assert_eq!(
                style.corner_radii.top_left,
                Some(AbsoluteLength::Pixels(gpui::px(theme.radius.medium))),
                "{state:?}"
            );
        }
    }

    // Summary: The state is `Invalid` when an error and focus coincide, `Focused` when there is
    // focus without an error, and `Idle` when there is neither.
    #[test]
    fn invalid_wins_over_focus() {
        // Act & Assert: The state is as expected for all four combinations.
        assert_eq!(InputState::of(true, true), InputState::Invalid);
        assert_eq!(InputState::of(true, false), InputState::Invalid);
        assert_eq!(InputState::of(false, true), InputState::Focused);
        assert_eq!(InputState::of(false, false), InputState::Idle);
    }
}
