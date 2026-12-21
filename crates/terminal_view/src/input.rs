//! Converts GPUI input events into the form that is passed to ghostty-vt.

use ghostty_vt::{InputState, Key, KeyEvent, Mods, MouseButton, MouseSize};
use gpui::{Keystroke, Modifiers, Pixels, ScrollDelta};

const NAMED_KEYS: &[(&str, Key)] = &[
    ("enter", Key::Enter),
    ("tab", Key::Tab),
    ("backspace", Key::Backspace),
    ("escape", Key::Escape),
    ("up", Key::ArrowUp),
    ("down", Key::ArrowDown),
    ("left", Key::ArrowLeft),
    ("right", Key::ArrowRight),
    ("home", Key::Home),
    ("end", Key::End),
    ("pageup", Key::PageUp),
    ("pagedown", Key::PageDown),
    ("insert", Key::Insert),
    ("delete", Key::Delete),
    ("f1", Key::F1),
    ("f2", Key::F2),
    ("f3", Key::F3),
    ("f4", Key::F4),
    ("f5", Key::F5),
    ("f6", Key::F6),
    ("f7", Key::F7),
    ("f8", Key::F8),
    ("f9", Key::F9),
    ("f10", Key::F10),
    ("f11", Key::F11),
    ("f12", Key::F12),
];

const UNSHIFTED_CHARACTERS: &[(char, Key)] = &[
    (' ', Key::Space),
    ('-', Key::Minus),
    ('=', Key::Equal),
    ('[', Key::BracketLeft),
    (']', Key::BracketRight),
    ('\\', Key::Backslash),
    (';', Key::Semicolon),
    ('\'', Key::Quote),
    ('`', Key::Backquote),
    (',', Key::Comma),
    ('.', Key::Period),
    ('/', Key::Slash),
];

const SHIFTED_SYMBOLS: &[(char, char)] = &[
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('~', '`'),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
];

const LETTER_KEYS: [Key; 26] = [
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
];

const DIGIT_KEYS: [Key; 10] = [
    Key::Digit0,
    Key::Digit1,
    Key::Digit2,
    Key::Digit3,
    Key::Digit4,
    Key::Digit5,
    Key::Digit6,
    Key::Digit7,
    Key::Digit8,
    Key::Digit9,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyInput {
    Encode(KeyEvent),
    Text,
    Ignore,
}

struct CharacterKey {
    key: Key,
    unshifted: char,
    needs_shift: bool,
}

fn character_key(character: char) -> Option<CharacterKey> {
    let (base, needs_shift) = match character {
        'A'..='Z' => (character.to_ascii_lowercase(), true),
        _ => match SHIFTED_SYMBOLS
            .iter()
            .find(|(shifted, _)| *shifted == character)
        {
            Some((_, base)) => (*base, true),
            None => (character, false),
        },
    };
    let key = match base {
        'a'..='z' => LETTER_KEYS[usize::from(base as u8 - b'a')],
        '0'..='9' => DIGIT_KEYS[usize::from(base as u8 - b'0')],
        _ => {
            UNSHIFTED_CHARACTERS
                .iter()
                .find(|(unshifted, _)| *unshifted == base)?
                .1
        }
    };
    Some(CharacterKey {
        key,
        unshifted: base,
        needs_shift,
    })
}

pub fn keystroke_to_event(keystroke: &Keystroke) -> KeyInput {
    let modifiers = &keystroke.modifiers;
    if modifiers.platform {
        return KeyInput::Ignore;
    }
    let mut mods = Mods {
        shift: modifiers.shift,
        ctrl: modifiers.control,
        alt: modifiers.alt,
        super_: false,
    };

    if let Some((_, key)) = NAMED_KEYS
        .iter()
        .find(|(name, _)| *name == keystroke.key.as_str())
    {
        return KeyInput::Encode(KeyEvent {
            key: *key,
            mods,
            text: None,
            unshifted: None,
        });
    }

    let character = match keystroke.key.as_str() {
        "space" => ' ',
        key => {
            let mut chars = key.chars();
            match (chars.next(), chars.next()) {
                (Some(character), None) => character,
                _ => return KeyInput::Ignore,
            }
        }
    };
    let Some(CharacterKey {
        key,
        unshifted,
        needs_shift,
    }) = character_key(character)
    else {
        return KeyInput::Ignore;
    };
    let has_text = keystroke
        .key_char
        .as_ref()
        .is_some_and(|text| !text.is_empty());
    if has_text && !mods.ctrl {
        return KeyInput::Text;
    }
    mods.shift |= needs_shift;
    KeyInput::Encode(KeyEvent {
        key,
        mods,
        text: mods
            .ctrl
            .then(|| typed_character(unshifted, mods.shift).to_string()),
        unshifted: Some(unshifted),
    })
}

/// The character typed on a US layout when the `unshifted` key is pressed with the `shift` state.
fn typed_character(unshifted: char, shift: bool) -> char {
    if !shift {
        return unshifted;
    }
    SHIFTED_SYMBOLS
        .iter()
        .find(|(_, base)| *base == unshifted)
        .map_or_else(|| unshifted.to_ascii_uppercase(), |(shifted, _)| *shifted)
}

pub fn mods_from(modifiers: &Modifiers) -> Mods {
    Mods {
        shift: modifiers.shift,
        ctrl: modifiers.control,
        alt: modifiers.alt,
        super_: modifiers.platform,
    }
}

pub fn mouse_button_from(button: gpui::MouseButton) -> Option<MouseButton> {
    match button {
        gpui::MouseButton::Left => Some(MouseButton::Left),
        gpui::MouseButton::Middle => Some(MouseButton::Middle),
        gpui::MouseButton::Right => Some(MouseButton::Right),
        gpui::MouseButton::Navigate(_) => None,
    }
}

pub fn mouse_size(width: f32, height: f32, cell_width: f32, cell_height: f32) -> MouseSize {
    MouseSize {
        screen_px: (width.max(0.0) as u32, height.max(0.0) as u32),
        cell_px: (cell_width as u32, cell_height as u32),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelAction {
    Arrows,
    Report,
    Scroll,
}

pub fn wheel_action(state: &InputState, shift: bool) -> WheelAction {
    if shift {
        return WheelAction::Scroll;
    }
    if state.mouse_tracking {
        WheelAction::Report
    } else if state.alternate_screen && state.alternate_scroll {
        WheelAction::Arrows
    } else {
        WheelAction::Scroll
    }
}

/// Combines wheel and trackpad values into a number of rows.
#[derive(Debug, Default)]
pub struct ScrollAccumulator {
    pending_px: f32,
}

impl ScrollAccumulator {
    /// A positive value means movement up. A value that arrives in pixels (trackpad) is divided by
    /// the row height, and the remainder is carried over to the next call. A value that arrives in
    /// rows (wheel) is, unless it is 0, rounded up in absolute value to an integer of 1 or more.
    pub fn lines(&mut self, delta: ScrollDelta, line_height: Pixels) -> i32 {
        let line_height = f32::from(line_height);
        match delta {
            ScrollDelta::Pixels(point) => {
                let dy = f32::from(point.y);
                if dy != 0.0 && dy.signum() != self.pending_px.signum() {
                    self.pending_px = 0.0;
                }
                self.pending_px += dy;
                let lines = (self.pending_px / line_height).trunc();
                self.pending_px -= lines * line_height;
                lines as i32
            }
            ScrollDelta::Lines(point) => {
                self.pending_px = 0.0;
                if point.y == 0.0 {
                    0
                } else {
                    point.y.abs().ceil().copysign(point.y) as i32
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px};

    use super::*;

    fn keystroke(source: &'static str) -> Keystroke {
        Keystroke::parse(source).unwrap()
    }

    fn event(key: Key, mods: Mods, unshifted: Option<char>) -> KeyEvent {
        KeyEvent {
            key,
            mods,
            text: None,
            unshifted,
        }
    }

    fn typed(key: Key, mods: Mods, text: &str, unshifted: char) -> KeyEvent {
        KeyEvent {
            key,
            mods,
            text: Some(text.to_owned()),
            unshifted: Some(unshifted),
        }
    }

    const CTRL: Mods = Mods {
        shift: false,
        ctrl: true,
        alt: false,
        super_: false,
    };
    const SHIFT: Mods = Mods {
        shift: true,
        ctrl: false,
        alt: false,
        super_: false,
    };

    // Summary: Ctrl+C, Enter, Shift+Tab, arrows, and F1 are classified as Encode.
    #[test]
    fn special_and_control_keys_are_encoded() {
        // Arrange: Prepare five key inputs and pairs with the expected KeyEvent.
        let cases = [
            ("ctrl-c", typed(Key::C, CTRL, "c", 'c')),
            ("enter", event(Key::Enter, Mods::NONE, None)),
            ("shift-tab", event(Key::Tab, SHIFT, None)),
            ("up", event(Key::ArrowUp, Mods::NONE, None)),
            ("f1", event(Key::F1, Mods::NONE, None)),
        ];

        for (source, expected) in cases {
            // Act: Classify the Keystroke.
            let input = keystroke_to_event(&keystroke(source));

            // Assert: It is an Encode of the expected KeyEvent.
            assert_eq!(input, KeyInput::Encode(expected), "{source}");
        }
    }

    // Summary: Keys with text (a, ß from Option+s, Shift+a, and Space) are classified as Text.
    #[test]
    fn keys_with_characters_are_text() {
        // Arrange: Prepare key inputs that have text.
        let cases = ["a->a", "alt-s->ß", "shift-a->A", "space->\u{20}"];

        for source in cases {
            // Act: Classify the Keystroke.
            let input = keystroke_to_event(&keystroke(source));

            // Assert: It is Text.
            assert_eq!(input, KeyInput::Text, "{source}");
        }
    }

    // Summary: Keys with Cmd are classified as Ignore.
    #[test]
    fn command_keys_are_ignored() {
        // Act & Assert: Cmd+V and Cmd+Q are Ignore.
        assert_eq!(keystroke_to_event(&keystroke("cmd-v")), KeyInput::Ignore);
        assert_eq!(keystroke_to_event(&keystroke("cmd-q")), KeyInput::Ignore);
    }

    // Summary: Keys that are not in the mapping table are classified as Ignore.
    #[test]
    fn unknown_keys_are_ignored() {
        // Act & Assert: A named key that is not supported and a character that is not on the US
        // layout are Ignore.
        assert_eq!(keystroke_to_event(&keystroke("f13")), KeyInput::Ignore);
        assert_eq!(keystroke_to_event(&keystroke("ctrl-é")), KeyInput::Ignore);
    }

    // Summary: An Option key without text (Option+arrow) is classified as Encode with Alt.
    #[test]
    fn option_arrow_is_encoded_with_alt() {
        // Act: Classify Option+Left.
        let input = keystroke_to_event(&keystroke("alt-left"));

        // Assert: It is an Encode of the left arrow with Alt.
        let alt = Mods {
            alt: true,
            ..Mods::NONE
        };
        assert_eq!(input, KeyInput::Encode(event(Key::ArrowLeft, alt, None)));
    }

    // Summary: Space with Ctrl is classified as Encode, not Text.
    #[test]
    fn control_space_is_encoded() {
        // Act: Classify Ctrl+Space.
        let input = keystroke_to_event(&keystroke("ctrl-space"));

        // Assert: It is an Encode of Space with Ctrl.
        assert_eq!(input, KeyInput::Encode(typed(Key::Space, CTRL, " ", ' ')));
    }

    // Summary: A symbol for which GPUI removed Shift and produced the shifted character is
    // converted back to a key with Shift and the original character.
    #[test]
    fn shifted_symbol_is_mapped_back_to_unshifted_key() {
        // Arrange: Ctrl+_ (Ctrl+Shift+- on a US layout). GPUI removes shift and makes key "_".
        let keystroke = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Modifiers::none()
            },
            key: "_".into(),
            key_char: None,
        };

        // Act: Classify.
        let input = keystroke_to_event(&keystroke);

        // Assert: It is Minus with Shift and Ctrl, the text to type is _, and the original
        // character is -.
        let mods = Mods {
            shift: true,
            ctrl: true,
            alt: false,
            super_: false,
        };
        assert_eq!(input, KeyInput::Encode(typed(Key::Minus, mods, "_", '-')));
    }

    // Summary: A key with Ctrl is classified as Encode carrying the text to type, not as Text, even
    // when key_char is present.
    #[test]
    fn control_key_with_key_char_is_encoded_with_text() {
        // Arrange: Prepare Ctrl+C with key_char "c".
        let keystroke = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Modifiers::none()
            },
            key: "c".into(),
            key_char: Some("c".into()),
        };

        // Act: Classify.
        let input = keystroke_to_event(&keystroke);

        // Assert: It is an Encode whose text to type is c.
        assert_eq!(input, KeyInput::Encode(typed(Key::C, CTRL, "c", 'c')));
    }

    // Summary: Symbols and letters with Ctrl are classified as Encode, with the shifted character
    // as the text.
    #[test]
    fn control_keys_carry_the_typed_character() {
        // Arrange: Prepare Ctrl+[, Ctrl+I, Ctrl+M, Ctrl+Shift+2 (key is both 2 and @),
        // Ctrl+Shift+6, and pairs with the expected KeyEvent.
        let ctrl_shift = Mods {
            shift: true,
            ..CTRL
        };
        let cases = [
            ("ctrl-[", typed(Key::BracketLeft, CTRL, "[", '[')),
            ("ctrl-i", typed(Key::I, CTRL, "i", 'i')),
            ("ctrl-m", typed(Key::M, CTRL, "m", 'm')),
            ("ctrl-shift-2", typed(Key::Digit2, ctrl_shift, "@", '2')),
            ("ctrl-@", typed(Key::Digit2, ctrl_shift, "@", '2')),
            ("ctrl-^", typed(Key::Digit6, ctrl_shift, "^", '6')),
            ("ctrl-shift-m", typed(Key::M, ctrl_shift, "M", 'm')),
        ];

        for (source, expected) in cases {
            // Act: Classify the Keystroke.
            let input = keystroke_to_event(&keystroke(source));

            // Assert: It is an Encode with the text to type.
            assert_eq!(input, KeyInput::Encode(expected), "{source}");
        }
    }

    // Summary: Every symbol on the US layout is converted to its corresponding key.
    #[test]
    fn all_us_symbols_map_to_a_key() {
        // Arrange: Prepare the input of every symbol with Ctrl pressed.
        let symbols = "-=[]\\;',./`_+{}|:\"<>?~!@#$%^&*()0123456789abcxyzXYZ ";

        for symbol in symbols.chars() {
            let keystroke = Keystroke {
                modifiers: Modifiers {
                    control: true,
                    ..Modifiers::none()
                },
                key: symbol.to_string(),
                key_char: None,
            };

            // Act: Classify.
            let input = keystroke_to_event(&keystroke);

            // Assert: It is Encode.
            assert!(matches!(input, KeyInput::Encode(_)), "{symbol:?}");
        }
    }

    fn state(alternate_screen: bool, mouse_tracking: bool, alternate_scroll: bool) -> InputState {
        InputState {
            alternate_screen,
            mouse_tracking,
            alternate_scroll,
        }
    }

    // Summary: wheel_action returns one of three branches: arrows, wheel reports, and scrollback.
    #[test]
    fn wheel_action_branches() {
        // Act & Assert: On the alternate screen, with no reporting and alternate scroll enabled, it
        // is arrows.
        assert_eq!(
            wheel_action(&state(true, false, true), false),
            WheelAction::Arrows
        );

        // Act & Assert: When mouse reporting is enabled, it is a wheel report (on both the
        // alternate and primary screens).
        assert_eq!(
            wheel_action(&state(true, true, true), false),
            WheelAction::Report
        );
        assert_eq!(
            wheel_action(&state(false, true, true), false),
            WheelAction::Report
        );

        // Act & Assert: On the primary screen with no reporting, it is scrollback.
        assert_eq!(
            wheel_action(&state(false, false, true), false),
            WheelAction::Scroll
        );

        // Act & Assert: Even on the alternate screen, with alternate scroll disabled, it is
        // scrollback.
        assert_eq!(
            wheel_action(&state(true, false, false), false),
            WheelAction::Scroll
        );
    }

    // Summary: While Shift is held, neither mouse reports nor arrows are used, and the scrollback
    // is moved.
    #[test]
    fn shift_wheel_scrolls_viewport() {
        // Act & Assert: It is Scroll whether reporting is enabled or the alternate scroll condition
        // holds.
        assert_eq!(
            wheel_action(&state(false, true, true), true),
            WheelAction::Scroll
        );
        assert_eq!(
            wheel_action(&state(true, false, true), true),
            WheelAction::Scroll
        );
    }

    // Summary: A pixel value is divided by the row height into rows, and the remainder is carried
    // over to the next call.
    #[test]
    fn pixel_scroll_accumulates_remainder() {
        // Arrange: Prepare trackpad input with a row height of 17px.
        let mut accumulator = ScrollAccumulator::default();
        let pixels = |y: f32| ScrollDelta::Pixels(point(px(0.0), px(y)));

        // Act & Assert: 10px gives 0 rows; the next 10px brings the total to 20px and gives one row
        // (carrying over a 3px remainder); a further 14px gives one row (a 0px remainder); and
        // -40px gives -2 rows.
        assert_eq!(accumulator.lines(pixels(10.0), px(17.0)), 0);
        assert_eq!(accumulator.lines(pixels(10.0), px(17.0)), 1);
        assert_eq!(accumulator.lines(pixels(14.0), px(17.0)), 1);
        assert_eq!(accumulator.lines(pixels(-40.0), px(17.0)), -2);
    }

    // Summary: When the direction changes, the carried-over remainder is discarded.
    #[test]
    fn pixel_scroll_drops_remainder_on_direction_change() {
        // Arrange: Move up by only 10px to carry over a remainder.
        let mut accumulator = ScrollAccumulator::default();
        let pixels = |y: f32| ScrollDelta::Pixels(point(px(0.0), px(y)));
        accumulator.lines(pixels(10.0), px(17.0));

        // Act: Move down by 10px.
        let lines = accumulator.lines(pixels(-10.0), px(17.0));

        // Assert: They do not cancel out and it stays at 0 rows, and moving down another 10px then
        // gives -1 row.
        assert_eq!(lines, 0);
        assert_eq!(accumulator.lines(pixels(-10.0), px(17.0)), -1);
    }

    // Summary: A row value is, unless it is 0, rounded up in absolute value to an integer of 1 or
    // more.
    #[test]
    fn line_scroll_rounds_away_from_zero() {
        // Arrange: Prepare wheel input.
        let mut accumulator = ScrollAccumulator::default();
        let lines = |y: f32| ScrollDelta::Lines(point(0.0, y));

        // Act & Assert: 0.1 becomes 1, -0.1 becomes -1, 2.5 becomes 3, and 0 stays 0.
        assert_eq!(accumulator.lines(lines(0.1), px(17.0)), 1);
        assert_eq!(accumulator.lines(lines(-0.1), px(17.0)), -1);
        assert_eq!(accumulator.lines(lines(2.5), px(17.0)), 3);
        assert_eq!(accumulator.lines(lines(0.0), px(17.0)), 0);
    }

    // Summary: The mouse size is passed with the px of the area and the cell converted to integers.
    #[test]
    fn mouse_size_uses_region_and_cell_pixels() {
        // Act & Assert: The width and height of the area and of the cell become integers with the
        // fractional part truncated.
        assert_eq!(
            mouse_size(800.5, 480.2, 9.0, 17.0),
            MouseSize {
                screen_px: (800, 480),
                cell_px: (9, 17)
            }
        );
    }
}
