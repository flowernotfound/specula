//! Converts key and mouse input into escape sequences according to the terminal's modes.

use std::marker::PhantomData;
use std::ptr;

use ghostty_vt_sys as sys;

use crate::{Error, Terminal, check};

const INITIAL_OUTPUT_CAPACITY: usize = 128;

macro_rules! keys {
    ($($name:ident => $raw:ident),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Key {
            $($name),*
        }

        impl Key {
            fn raw(self) -> sys::GhosttyKey {
                match self {
                    $(Key::$name => sys::$raw),*
                }
            }
        }
    };
}

keys! {
    A => GhosttyKey_GHOSTTY_KEY_A,
    B => GhosttyKey_GHOSTTY_KEY_B,
    C => GhosttyKey_GHOSTTY_KEY_C,
    D => GhosttyKey_GHOSTTY_KEY_D,
    E => GhosttyKey_GHOSTTY_KEY_E,
    F => GhosttyKey_GHOSTTY_KEY_F,
    G => GhosttyKey_GHOSTTY_KEY_G,
    H => GhosttyKey_GHOSTTY_KEY_H,
    I => GhosttyKey_GHOSTTY_KEY_I,
    J => GhosttyKey_GHOSTTY_KEY_J,
    K => GhosttyKey_GHOSTTY_KEY_K,
    L => GhosttyKey_GHOSTTY_KEY_L,
    M => GhosttyKey_GHOSTTY_KEY_M,
    N => GhosttyKey_GHOSTTY_KEY_N,
    O => GhosttyKey_GHOSTTY_KEY_O,
    P => GhosttyKey_GHOSTTY_KEY_P,
    Q => GhosttyKey_GHOSTTY_KEY_Q,
    R => GhosttyKey_GHOSTTY_KEY_R,
    S => GhosttyKey_GHOSTTY_KEY_S,
    T => GhosttyKey_GHOSTTY_KEY_T,
    U => GhosttyKey_GHOSTTY_KEY_U,
    V => GhosttyKey_GHOSTTY_KEY_V,
    W => GhosttyKey_GHOSTTY_KEY_W,
    X => GhosttyKey_GHOSTTY_KEY_X,
    Y => GhosttyKey_GHOSTTY_KEY_Y,
    Z => GhosttyKey_GHOSTTY_KEY_Z,
    Digit0 => GhosttyKey_GHOSTTY_KEY_DIGIT_0,
    Digit1 => GhosttyKey_GHOSTTY_KEY_DIGIT_1,
    Digit2 => GhosttyKey_GHOSTTY_KEY_DIGIT_2,
    Digit3 => GhosttyKey_GHOSTTY_KEY_DIGIT_3,
    Digit4 => GhosttyKey_GHOSTTY_KEY_DIGIT_4,
    Digit5 => GhosttyKey_GHOSTTY_KEY_DIGIT_5,
    Digit6 => GhosttyKey_GHOSTTY_KEY_DIGIT_6,
    Digit7 => GhosttyKey_GHOSTTY_KEY_DIGIT_7,
    Digit8 => GhosttyKey_GHOSTTY_KEY_DIGIT_8,
    Digit9 => GhosttyKey_GHOSTTY_KEY_DIGIT_9,
    Minus => GhosttyKey_GHOSTTY_KEY_MINUS,
    Equal => GhosttyKey_GHOSTTY_KEY_EQUAL,
    BracketLeft => GhosttyKey_GHOSTTY_KEY_BRACKET_LEFT,
    BracketRight => GhosttyKey_GHOSTTY_KEY_BRACKET_RIGHT,
    Backslash => GhosttyKey_GHOSTTY_KEY_BACKSLASH,
    Semicolon => GhosttyKey_GHOSTTY_KEY_SEMICOLON,
    Quote => GhosttyKey_GHOSTTY_KEY_QUOTE,
    Backquote => GhosttyKey_GHOSTTY_KEY_BACKQUOTE,
    Comma => GhosttyKey_GHOSTTY_KEY_COMMA,
    Period => GhosttyKey_GHOSTTY_KEY_PERIOD,
    Slash => GhosttyKey_GHOSTTY_KEY_SLASH,
    Enter => GhosttyKey_GHOSTTY_KEY_ENTER,
    Tab => GhosttyKey_GHOSTTY_KEY_TAB,
    Backspace => GhosttyKey_GHOSTTY_KEY_BACKSPACE,
    Escape => GhosttyKey_GHOSTTY_KEY_ESCAPE,
    Space => GhosttyKey_GHOSTTY_KEY_SPACE,
    ArrowUp => GhosttyKey_GHOSTTY_KEY_ARROW_UP,
    ArrowDown => GhosttyKey_GHOSTTY_KEY_ARROW_DOWN,
    ArrowLeft => GhosttyKey_GHOSTTY_KEY_ARROW_LEFT,
    ArrowRight => GhosttyKey_GHOSTTY_KEY_ARROW_RIGHT,
    Home => GhosttyKey_GHOSTTY_KEY_HOME,
    End => GhosttyKey_GHOSTTY_KEY_END,
    PageUp => GhosttyKey_GHOSTTY_KEY_PAGE_UP,
    PageDown => GhosttyKey_GHOSTTY_KEY_PAGE_DOWN,
    Insert => GhosttyKey_GHOSTTY_KEY_INSERT,
    Delete => GhosttyKey_GHOSTTY_KEY_DELETE,
    F1 => GhosttyKey_GHOSTTY_KEY_F1,
    F2 => GhosttyKey_GHOSTTY_KEY_F2,
    F3 => GhosttyKey_GHOSTTY_KEY_F3,
    F4 => GhosttyKey_GHOSTTY_KEY_F4,
    F5 => GhosttyKey_GHOSTTY_KEY_F5,
    F6 => GhosttyKey_GHOSTTY_KEY_F6,
    F7 => GhosttyKey_GHOSTTY_KEY_F7,
    F8 => GhosttyKey_GHOSTTY_KEY_F8,
    F9 => GhosttyKey_GHOSTTY_KEY_F9,
    F10 => GhosttyKey_GHOSTTY_KEY_F10,
    F11 => GhosttyKey_GHOSTTY_KEY_F11,
    F12 => GhosttyKey_GHOSTTY_KEY_F12,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        shift: false,
        ctrl: false,
        alt: false,
        super_: false,
    };

    fn raw(self) -> sys::GhosttyMods {
        [
            (self.shift, sys::GHOSTTY_MODS_SHIFT),
            (self.ctrl, sys::GHOSTTY_MODS_CTRL),
            (self.alt, sys::GHOSTTY_MODS_ALT),
            (self.super_, sys::GHOSTTY_MODS_SUPER),
        ]
        .into_iter()
        .filter(|(pressed, _)| *pressed)
        .fold(0, |bits, (_, bit)| bits | bit as sys::GhosttyMods)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub mods: Mods,
    /// The text (UTF-8) that the key types.
    pub text: Option<String>,
    /// The text that the same key types when Shift is not held.
    pub unshifted: Option<char>,
}

pub struct KeyEncoder {
    raw: sys::GhosttyKeyEncoder,
}

impl KeyEncoder {
    pub fn new() -> Result<KeyEncoder, Error> {
        let mut raw: sys::GhosttyKeyEncoder = ptr::null_mut();
        // SAFETY: Passes NULL (the default) as the allocator, and `raw` is a valid write
        // destination.
        check(unsafe { sys::ghostty_key_encoder_new(ptr::null(), &mut raw) })?;
        Ok(KeyEncoder { raw })
    }

    /// Converts according to the current modes of `terminal` (cursor keys, kitty keyboard protocol,
    /// and so on). Option is not treated as Alt; it is treated as input of the character that
    /// `text` points to.
    pub fn encode(&mut self, terminal: &Terminal, event: &KeyEvent) -> Result<Vec<u8>, Error> {
        // SAFETY: `self.raw` and `terminal.raw` are valid handles created by `new`.
        check(unsafe { sys::ghostty_key_encoder_set_from_terminal(self.raw, terminal.raw) })?;
        let raw_event = RawKeyEvent::new(event)?;
        encode_with_growing_buffer(|buf, len, written| {
            // SAFETY: `self.raw` and `raw_event.raw` are valid, and `buf` can hold `len` bytes.
            unsafe { sys::ghostty_key_encoder_encode(self.raw, raw_event.raw, buf, len, written) }
        })
    }
}

impl Drop for KeyEncoder {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is the encoder created by `new`, and it is freed here exactly once.
        unsafe { sys::ghostty_key_encoder_free(self.raw) };
    }
}

struct RawKeyEvent<'a> {
    raw: sys::GhosttyKeyEvent,
    _text: PhantomData<&'a str>,
}

impl<'a> RawKeyEvent<'a> {
    fn new(event: &'a KeyEvent) -> Result<RawKeyEvent<'a>, Error> {
        let mut raw: sys::GhosttyKeyEvent = ptr::null_mut();
        // SAFETY: Passes NULL (the default) as the allocator, and `raw` is a valid write
        // destination.
        check(unsafe { sys::ghostty_key_event_new(ptr::null(), &mut raw) })?;
        let this = RawKeyEvent {
            raw,
            _text: PhantomData,
        };
        // SAFETY: `raw` is a valid event created just before.
        // `text` is borrowed only for `'a`, and the event does not outlive it.
        unsafe {
            check(sys::ghostty_key_event_set_action(
                raw,
                sys::GhosttyKeyAction_GHOSTTY_KEY_ACTION_PRESS,
            ))?;
            check(sys::ghostty_key_event_set_key(raw, event.key.raw()))?;
            check(sys::ghostty_key_event_set_mods(raw, event.mods.raw()))?;
            if let Some(text) = &event.text {
                check(sys::ghostty_key_event_set_utf8(
                    raw,
                    sys::GhosttyString {
                        ptr: text.as_ptr(),
                        len: text.len(),
                    },
                ))?;
            }
            if let Some(unshifted) = event.unshifted {
                check(sys::ghostty_key_event_set_unshifted_codepoint(
                    raw,
                    u32::from(unshifted),
                ))?;
            }
        }
        Ok(this)
    }
}

impl Drop for RawKeyEvent<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is the event created by `new`, and it is freed here exactly once.
        unsafe { sys::ghostty_key_event_free(self.raw) };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

impl MouseButton {
    fn raw(self) -> sys::GhosttyMouseButton {
        match self {
            MouseButton::Left => sys::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT,
            MouseButton::Middle => sys::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_MIDDLE,
            MouseButton::Right => sys::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_RIGHT,
            MouseButton::WheelUp => sys::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FOUR,
            MouseButton::WheelDown => sys::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FIVE,
        }
    }

    fn is_wheel(self) -> bool {
        matches!(self, MouseButton::WheelUp | MouseButton::WheelDown)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseEvent {
    pub action: MouseAction,
    /// `None` is a move with no button pressed.
    pub button: Option<MouseButton>,
    pub mods: Mods,
    /// Pixels, with the top-left of the rendering area as the origin.
    pub position_px: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseSize {
    pub screen_px: (u32, u32),
    /// Neither the width nor the height may be 0.
    pub cell_px: (u32, u32),
}

pub struct MouseEncoder {
    raw: sys::GhosttyMouseEncoder,
    event: sys::GhosttyMouseEvent,
    size: Option<MouseSize>,
    any_button_pressed: bool,
}

impl MouseEncoder {
    pub fn new() -> Result<MouseEncoder, Error> {
        let mut encoder = MouseEncoder {
            raw: ptr::null_mut(),
            event: ptr::null_mut(),
            size: None,
            any_button_pressed: false,
        };
        // SAFETY: Passes NULL (the default) as the allocator, and the write destination is valid.
        // Even if this fails midway, `Drop` of `encoder` frees only what has been allocated.
        unsafe {
            check(sys::ghostty_mouse_encoder_new(
                ptr::null(),
                &mut encoder.raw,
            ))?;
            check(sys::ghostty_mouse_event_new(
                ptr::null(),
                &mut encoder.event,
            ))?;
        }
        let track_last_cell = true;
        // SAFETY: The value type of `TRACK_LAST_CELL` is bool.
        check(unsafe {
            sys::ghostty_mouse_encoder_set(
                encoder.raw,
                sys::GhosttyMouseEncoderOption_GHOSTTY_MOUSE_ENCODER_OPT_TRACK_LAST_CELL,
                (&track_last_cell as *const bool).cast(),
            )
        })?;
        Ok(encoder)
    }

    /// Sets the rendering area and the cell size. Call this at least once before `encode`.
    pub fn set_size(&mut self, size: MouseSize) {
        self.size = Some(size);
    }

    /// Converts according to the mouse tracking mode and format of `terminal`. Returns an empty
    /// byte sequence when tracking is disabled or for events that are not reported. Returns
    /// `Err(Error::InvalidValue)` before `set_size` is called.
    pub fn encode(&mut self, terminal: &Terminal, event: &MouseEvent) -> Result<Vec<u8>, Error> {
        let size = self.size.ok_or(Error::InvalidValue)?;
        if event.button.is_some_and(|button| !button.is_wheel()) {
            match event.action {
                MouseAction::Press => self.any_button_pressed = true,
                MouseAction::Release => self.any_button_pressed = false,
                MouseAction::Motion => {}
            }
        }
        let raw_size = sys::GhosttyMouseEncoderSize {
            size: std::mem::size_of::<sys::GhosttyMouseEncoderSize>(),
            screen_width: size.screen_px.0,
            screen_height: size.screen_px.1,
            cell_width: size.cell_px.0,
            cell_height: size.cell_px.1,
            padding_top: 0,
            padding_bottom: 0,
            padding_right: 0,
            padding_left: 0,
        };
        let any_button_pressed = self.any_button_pressed;
        // SAFETY: `self.raw`, `self.event`, and `terminal.raw` are valid handles,
        // and the value type of each option is `GhosttyMouseEncoderSize` or bool.
        unsafe {
            check(sys::ghostty_mouse_encoder_set_from_terminal(
                self.raw,
                terminal.raw,
            ))?;
            check(sys::ghostty_mouse_encoder_set(
                self.raw,
                sys::GhosttyMouseEncoderOption_GHOSTTY_MOUSE_ENCODER_OPT_SIZE,
                (&raw_size as *const sys::GhosttyMouseEncoderSize).cast(),
            ))?;
            check(sys::ghostty_mouse_encoder_set(
                self.raw,
                sys::GhosttyMouseEncoderOption_GHOSTTY_MOUSE_ENCODER_OPT_ANY_BUTTON_PRESSED,
                (&any_button_pressed as *const bool).cast(),
            ))?;
            check(sys::ghostty_mouse_event_set_action(
                self.event,
                match event.action {
                    MouseAction::Press => sys::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_PRESS,
                    MouseAction::Release => sys::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_RELEASE,
                    MouseAction::Motion => sys::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_MOTION,
                },
            ))?;
            match event.button {
                Some(button) => check(sys::ghostty_mouse_event_set_button(
                    self.event,
                    button.raw(),
                ))?,
                None => check(sys::ghostty_mouse_event_clear_button(self.event))?,
            }
            check(sys::ghostty_mouse_event_set_mods(
                self.event,
                event.mods.raw(),
            ))?;
            check(sys::ghostty_mouse_event_set_position(
                self.event,
                sys::GhosttyMousePosition {
                    x: event.position_px.0,
                    y: event.position_px.1,
                },
            ))?;
        }
        encode_with_growing_buffer(|buf, len, written| {
            // SAFETY: `self.raw` and `self.event` are valid, and `buf` can hold `len` bytes.
            unsafe { sys::ghostty_mouse_encoder_encode(self.raw, self.event, buf, len, written) }
        })
    }
}

impl Drop for MouseEncoder {
    fn drop(&mut self) {
        // SAFETY: Each handle is either one created by `new` or NULL, and it is freed here exactly
        // once. Every function accepts NULL.
        unsafe {
            sys::ghostty_mouse_event_free(self.event);
            sys::ghostty_mouse_encoder_free(self.raw);
        }
    }
}

/// If the buffer is too small, grows it once to the required length and retries; if it is still too
/// small, returns `Err(Error::OutOfSpace)`.
fn encode_with_growing_buffer(
    mut call: impl FnMut(*mut u8, usize, *mut usize) -> sys::GhosttyResult,
) -> Result<Vec<u8>, Error> {
    let mut buffer = vec![0u8; INITIAL_OUTPUT_CAPACITY];
    for _ in 0..2 {
        let mut written = 0usize;
        let result = call(buffer.as_mut_ptr(), buffer.len(), &mut written);
        if result == sys::GhosttyResult_GHOSTTY_OUT_OF_SPACE && written > buffer.len() {
            buffer.resize(written, 0);
            continue;
        }
        check(result)?;
        buffer.truncate(written);
        return Ok(buffer);
    }
    Err(Error::OutOfSpace)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT_OF_SPACE: sys::GhosttyResult = sys::GhosttyResult_GHOSTTY_OUT_OF_SPACE;
    const SUCCESS: sys::GhosttyResult = sys::GhosttyResult_GHOSTTY_SUCCESS;

    // Summary: When the required length is returned for a too-small buffer, grows to that length,
    // retries, and returns the result.
    #[test]
    fn buffer_grows_once_to_required_length() {
        // Arrange: Prepare a function that first reports that 200 bytes are needed, and on the next
        // call writes 200 sevens.
        let required = INITIAL_OUTPUT_CAPACITY + 72;
        let mut calls = 0;

        // Act: Encode.
        let output = encode_with_growing_buffer(|buf, len, written| {
            calls += 1;
            // SAFETY: `written` is a valid write destination, and `buf` can hold `len` bytes.
            unsafe {
                *written = required;
                if len < required {
                    return OUT_OF_SPACE;
                }
                ptr::write_bytes(buf, 7, required);
            }
            SUCCESS
        });

        // Assert: Two calls return 200 sevens.
        assert_eq!(output, Ok(vec![7u8; required]));
        assert_eq!(calls, 2);
    }

    // Summary: When the buffer is too small but the reported required length is not larger than the
    // current buffer, returns Err without retrying.
    #[test]
    fn out_of_space_without_larger_requirement_is_error() {
        // Arrange: Prepare a function that always reports that 0 bytes are needed and returns
        // OUT_OF_SPACE.
        let mut calls = 0;

        // Act: Encode.
        let output = encode_with_growing_buffer(|_, _, written| {
            calls += 1;
            // SAFETY: `written` is a valid write destination.
            unsafe { *written = 0 };
            OUT_OF_SPACE
        });

        // Assert: One call is made and the result is Err(Error::OutOfSpace).
        assert_eq!(output, Err(Error::OutOfSpace));
        assert_eq!(calls, 1);
    }

    // Summary: When the buffer is still too small after growing, retries once more and returns Err.
    #[test]
    fn out_of_space_after_growing_is_error() {
        // Arrange: Prepare a function that always reports that 1000 bytes are needed and returns
        // OUT_OF_SPACE.
        let mut calls = 0;

        // Act: Encode.
        let output = encode_with_growing_buffer(|_, _, written| {
            calls += 1;
            // SAFETY: `written` is a valid write destination.
            unsafe { *written = 1000 };
            OUT_OF_SPACE
        });

        // Assert: Two calls are made and the result is Err(Error::OutOfSpace).
        assert_eq!(output, Err(Error::OutOfSpace));
        assert_eq!(calls, 2);
    }
}
