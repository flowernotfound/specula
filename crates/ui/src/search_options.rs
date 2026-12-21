//! Search options (case sensitivity, whole word, regular expression) and their toggle buttons.

use gpui::{
    ClickEvent, Context, Div, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Toggled, div, px,
};

use settings::Language;

use crate::assets::{Icon, icon};
use crate::settings::language;
use crate::texts::texts_for;
use crate::theme::{Color, Theme};
use crate::tooltip::TextTooltip;

pub const MAX_MATCHES: usize = 20_000;
pub const BUTTON_SIZE_PX: f32 = 22.0;
const TOGGLE_ICON_PX: f32 = 14.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionToggle {
    CaseSensitive,
    WholeWord,
    Regex,
}

impl OptionToggle {
    pub(crate) const ALL: [OptionToggle; 3] = [
        OptionToggle::CaseSensitive,
        OptionToggle::WholeWord,
        OptionToggle::Regex,
    ];

    pub(crate) fn icon(self) -> Icon {
        match self {
            OptionToggle::CaseSensitive => Icon::CaseSensitive,
            OptionToggle::WholeWord => Icon::WholeWord,
            OptionToggle::Regex => Icon::Regex,
        }
    }

    fn label(self, language: Language) -> &'static str {
        let texts = texts_for(language);
        match self {
            OptionToggle::CaseSensitive => texts.case_sensitive,
            OptionToggle::WholeWord => texts.whole_word,
            OptionToggle::Regex => texts.regex,
        }
    }

    pub fn tooltip(self, language: Language) -> &'static str {
        let texts = texts_for(language);
        match self {
            OptionToggle::CaseSensitive => texts.case_sensitive_tooltip,
            OptionToggle::WholeWord => texts.whole_word_tooltip,
            OptionToggle::Regex => texts.regex_tooltip,
        }
    }

    fn id_suffix(self) -> &'static str {
        match self {
            OptionToggle::CaseSensitive => "case",
            OptionToggle::WholeWord => "word",
            OptionToggle::Regex => "regex",
        }
    }

    pub(crate) fn is_on(self, options: &SearchOptions) -> bool {
        match self {
            OptionToggle::CaseSensitive => options.case_sensitive,
            OptionToggle::WholeWord => options.whole_word,
            OptionToggle::Regex => options.regex,
        }
    }

    pub fn flip(self) -> fn(&mut SearchOptions) {
        match self {
            OptionToggle::CaseSensitive => |o| o.case_sensitive = !o.case_sensitive,
            OptionToggle::WholeWord => |o| o.whole_word = !o.whole_word,
            OptionToggle::Regex => |o| o.regex = !o.regex,
        }
    }
}

fn toggle_icon_color(theme: &Theme, on: bool) -> Color {
    if on {
        theme.text.strong
    } else {
        theme.text.muted
    }
}

pub fn option_toggles<V: 'static>(
    prefix: &'static str,
    options: &SearchOptions,
    on_toggle: fn(&mut V, OptionToggle, &mut Context<V>),
    cx: &mut Context<V>,
) -> [Stateful<Div>; 3] {
    let theme = *Theme::of(cx);
    let language = language(cx);
    OptionToggle::ALL.map(|kind| {
        let id = SharedString::from(format!("{prefix}-{}", kind.id_suffix()));
        let on = kind.is_on(options);
        let tooltip = SharedString::from(kind.tooltip(language));
        let mut button = div()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.to_string()
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(BUTTON_SIZE_PX))
            .h(px(BUTTON_SIZE_PX))
            .rounded(px(theme.radius.small))
            .cursor_pointer()
            .role(Role::Button)
            .aria_label(kind.label(language))
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .child(
                icon(kind.icon())
                    .debug_selector(move || format!("{id}-icon-{}", kind.icon().path()))
                    .size(px(TOGGLE_ICON_PX))
                    .text_color(toggle_icon_color(&theme, on)),
            );
        button = if on {
            button.bg(theme.accent.primary_soft)
        } else {
            button.hover(|style| style.bg(theme.surface.hover))
        };
        button
            .tooltip(move |_, cx| TextTooltip::build(tooltip.clone(), cx))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| on_toggle(this, kind, cx)))
    })
}

#[cfg(any(test, feature = "test-support"))]
pub mod toggle_probe {
    use gpui::{Hsla, Modifiers, VisualTestContext};

    use super::{OptionToggle, Theme};
    use crate::input_frame::probe;

    fn leak(selector: String) -> &'static str {
        Box::leak(selector.into_boxed_str())
    }

    fn active(cx: &mut VisualTestContext, prefix: &str) -> Vec<OptionToggle> {
        let soft = Hsla::from(Theme::DUSK.accent.primary_soft);
        OptionToggle::ALL
            .into_iter()
            .filter(|kind| {
                let id = leak(format!("{prefix}-{}", kind.id_suffix()));
                probe::solid_backgrounds_at(cx, id).contains(&soft)
            })
            .collect()
    }

    fn backgrounds(cx: &mut VisualTestContext, prefix: &str, kind: OptionToggle) -> Vec<Hsla> {
        probe::solid_backgrounds_at(cx, leak(format!("{prefix}-{}", kind.id_suffix())))
    }

    pub fn check_toggle_looks(
        cx: &mut VisualTestContext,
        prefix: &str,
        draw: fn(&mut VisualTestContext),
    ) -> Vec<OptionToggle> {
        let soft = Hsla::from(Theme::DUSK.accent.primary_soft);
        let hover = Hsla::from(Theme::DUSK.surface.hover);

        // Assert: The three icons are drawn 14px square, and none is active.
        for kind in OptionToggle::ALL {
            let icon = cx
                .debug_bounds(leak(format!(
                    "{prefix}-{}-icon-{}",
                    kind.id_suffix(),
                    kind.icon().path()
                )))
                .unwrap();
            assert_eq!(f32::from(icon.size.width), 14.0, "{kind:?}");
            assert_eq!(f32::from(icon.size.height), 14.0, "{kind:?}");
        }
        assert_eq!(active(cx, prefix), []);

        for kind in OptionToggle::ALL {
            // Act: Press that button.
            let center = cx
                .debug_bounds(leak(format!("{prefix}-{}", kind.id_suffix())))
                .unwrap()
                .center();
            cx.simulate_click(center, Modifiers::none());
            draw(cx);

            // Assert: Every button up to the pressed one gets the background `accent.primary_soft`.
            let pressed =
                &OptionToggle::ALL[..=OptionToggle::ALL.iter().position(|k| *k == kind).unwrap()];
            assert_eq!(active(cx, prefix), pressed, "{kind:?}");
            assert_eq!(backgrounds(cx, prefix, kind), [soft], "{kind:?}");
        }

        // Act: With all three active, press the whole-word toggle to turn it off.
        let word = OptionToggle::WholeWord;
        let center = cx
            .debug_bounds(leak(format!("{prefix}-{}", word.id_suffix())))
            .unwrap()
            .center();
        cx.simulate_click(center, Modifiers::none());
        draw(cx);

        // Assert: Only the whole-word toggle is off, and the other two stay active.
        assert_eq!(
            active(cx, prefix),
            [OptionToggle::CaseSensitive, OptionToggle::Regex]
        );

        // Act: Place the pointer over the inactive whole-word toggle.
        cx.simulate_mouse_move(center, None, Modifiers::none());
        draw(cx);

        // Assert: The background is `surface.hover`.
        assert_eq!(backgrounds(cx, prefix, word), [hover]);

        // Act: Move the pointer away to the top-left corner of the screen.
        cx.simulate_mouse_move(
            gpui::point(gpui::px(1.0), gpui::px(1.0)),
            None,
            Modifiers::none(),
        );
        draw(cx);

        // Assert: The background is gone.
        assert_eq!(backgrounds(cx, prefix, word), []);
        active(cx, prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: The toggle icon color is `text.strong` when active and `text.muted` when inactive.
    #[test]
    fn toggle_icon_color_is_strong_only_when_on() {
        // Act & Assert: Read the active and inactive colors.
        let theme = Theme::DUSK;
        assert_eq!(toggle_icon_color(&theme, true), theme.text.strong);
        assert_eq!(toggle_icon_color(&theme, false), theme.text.muted);
    }

    // Summary: Each search option has a label and a tooltip with its shortcut in each language.
    #[test]
    fn options_are_named_in_each_language() {
        // Act: Read the labels and tooltips of all options in each language.
        let read = |language| {
            OptionToggle::ALL.map(|toggle| (toggle.label(language), toggle.tooltip(language)))
        };

        // Assert: Each option has these labels, and tooltips that end with its shortcut, in each
        // language.
        assert_eq!(
            read(Language::En),
            [
                ("Match Case", "Match Case (⌥⌘C)"),
                ("Match Whole Word", "Match Whole Word (⌥⌘W)"),
                ("Use Regular Expression", "Use Regular Expression (⌥⌘R)"),
            ]
        );
        assert_eq!(
            read(Language::Ja),
            [
                ("大文字と小文字を区別", "大文字と小文字を区別（⌥⌘C）"),
                ("単語単位", "単語単位（⌥⌘W）"),
                ("正規表現", "正規表現（⌥⌘R）"),
            ]
        );
    }
}
