//! A safe wrapper around libghostty-vt.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use ghostty_vt_sys as sys;

mod input;
mod selection;

pub use selection::{Autoscroll, Pointer, PointerSurface, RowSelection};

pub use input::{
    Key, KeyEncoder, KeyEvent, Mods, MouseAction, MouseButton, MouseEncoder, MouseEvent, MouseSize,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    OutOfMemory,
    InvalidValue,
    OutOfSpace,
    NoValue,
    IoError,
    LimitExceeded,
    Rejected,
    Unsupported,
    InvalidUtf8,
    /// A `GhosttyResult` value that is none of the above.
    Other(i32),
}

impl Error {
    fn from_result(result: sys::GhosttyResult) -> Error {
        match result {
            sys::GhosttyResult_GHOSTTY_OUT_OF_MEMORY => Error::OutOfMemory,
            sys::GhosttyResult_GHOSTTY_INVALID_VALUE => Error::InvalidValue,
            sys::GhosttyResult_GHOSTTY_OUT_OF_SPACE => Error::OutOfSpace,
            sys::GhosttyResult_GHOSTTY_NO_VALUE => Error::NoValue,
            sys::GhosttyResult_GHOSTTY_IO_ERROR => Error::IoError,
            sys::GhosttyResult_GHOSTTY_LIMIT_EXCEEDED => Error::LimitExceeded,
            sys::GhosttyResult_GHOSTTY_REJECTED => Error::Rejected,
            sys::GhosttyResult_GHOSTTY_UNSUPPORTED => Error::Unsupported,
            other => Error::Other(other),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::OutOfMemory => f.write_str("out of memory"),
            Error::InvalidValue => f.write_str("invalid argument value"),
            Error::OutOfSpace => f.write_str("buffer too small"),
            Error::NoValue => f.write_str("no value"),
            Error::IoError => f.write_str("I/O error"),
            Error::LimitExceeded => f.write_str("limit exceeded"),
            Error::Rejected => f.write_str("rejected by the safety check"),
            Error::Unsupported => f.write_str("not supported by this version of libghostty-vt"),
            Error::InvalidUtf8 => f.write_str("the string read back is not valid UTF-8"),
            Error::Other(code) => write!(f, "libghostty-vt returned an unknown error ({code})"),
        }
    }
}

impl std::error::Error for Error {}

fn check(result: sys::GhosttyResult) -> Result<(), Error> {
    if result == sys::GhosttyResult_GHOSTTY_SUCCESS {
        Ok(())
    } else {
        Err(Error::from_result(result))
    }
}

const TEXT_MIME: &str = "text/plain";
const MODE_MOUSE_ALTERNATE_SCROLL: u16 = 1007;

/// The same computation as `ghostty_mode_new(value, false)` (it is `static inline`, so bindgen does
/// not emit it).
fn dec_private_mode(value: u16) -> sys::GhosttyMode {
    value & 0x7FFF
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteOutcome {
    Sent,
    /// Rejected by the safety check.
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputState {
    pub alternate_screen: bool,
    pub mouse_tracking: bool,
    /// DEC mode 1007.
    pub alternate_scroll: bool,
}

type Responder = Box<dyn FnMut(&[u8]) + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryUsage {
    /// The number of bytes of physical memory used by the pages of the primary and alternate
    /// screens.
    pub resident_bytes: u64,
    /// The number of scrollback rows of the active screen. Its scope differs from `resident_bytes`.
    pub scrollback_rows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticPrompt {
    PromptStart,
    InputStart,
    OutputStart,
    CommandEnd,
}

/// Something that happened during `write`. Values are not stored, so call `Terminal::title` or
/// `Terminal::pwd` to read them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEvent {
    TitleChanged,
    PwdChanged,
    Prompt(SemanticPrompt),
}

const MAX_PENDING_EVENTS: usize = 1024;

#[derive(Default)]
struct EventQueue {
    events: VecDeque<TerminalEvent>,
    overflow_logged: bool,
}

impl EventQueue {
    fn push(&mut self, event: TerminalEvent) {
        if self.events.len() >= MAX_PENDING_EVENTS {
            self.events.pop_front();
            if !self.overflow_logged {
                self.overflow_logged = true;
                log::warn!("terminal events were not drained; dropped the oldest ones");
            }
        }
        self.events.push_back(event);
    }
}

/// The state that the C callbacks' `userdata` points to. `Terminal` holds it in a `Box`, so its
/// address does not change even if the terminal moves.
struct Callbacks {
    responder: Option<Responder>,
    /// A full reset (RIS) has happened and the override of the default colors has not been cleared
    /// yet.
    reset_pending: AtomicBool,
    events: Mutex<EventQueue>,
}

pub struct Terminal {
    raw: sys::GhosttyTerminal,
    gesture: selection::Gesture,
    callbacks: Box<Callbacks>,
}

// SAFETY: `ghostty_terminal_compress` in `terminal.h` only requires that operations on the same
// terminal be serialized. Nothing ties it to the thread that created it, and `Responder` is `Send`.
unsafe impl Send for Terminal {}

unsafe extern "C" fn write_pty_trampoline(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    data: *const u8,
    len: usize,
) {
    if userdata.is_null() || data.is_null() || len == 0 {
        return;
    }
    // A panic escaping from an `extern "C"` function aborts the process, so it is stopped here.
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `userdata` points to the `Callbacks` owned by the terminal, set by
        // `Terminal::new`. `responder` is replaced through `&mut self`, which never overlaps with a
        // call to `write`.
        let callbacks = unsafe { &mut *(userdata as *mut Callbacks) };
        let Some(responder) = callbacks.responder.as_mut() else {
            return;
        };
        // SAFETY: libghostty-vt guarantees that `data` is readable for `len` bytes.
        let data = unsafe { slice::from_raw_parts(data, len) };
        responder(data);
    }));
}

unsafe extern "C" fn reset_trampoline(_terminal: sys::GhosttyTerminal, userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to the `Callbacks` owned by the terminal, set by `Terminal::new`.
    // The flag is an `AtomicBool` and is updated through a shared reference only.
    let callbacks = unsafe { &*(userdata as *const Callbacks) };
    callbacks.reset_pending.store(true, Ordering::Release);
}

fn push_event(userdata: *mut c_void, event: TerminalEvent) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to the `Callbacks` owned by the terminal, set by `Terminal::new`.
    // The event queue is guarded by a `Mutex` and is updated through a shared reference only.
    let callbacks = unsafe { &*(userdata as *const Callbacks) };
    callbacks
        .events
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(event);
}

unsafe extern "C" fn title_changed_trampoline(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
) {
    push_event(userdata, TerminalEvent::TitleChanged);
}

unsafe extern "C" fn pwd_changed_trampoline(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
) {
    push_event(userdata, TerminalEvent::PwdChanged);
}

unsafe extern "C" fn semantic_prompt_trampoline(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    event: *const sys::GhosttyTerminalSemanticPrompt,
) {
    if event.is_null() {
        return;
    }
    // SAFETY: libghostty-vt guarantees that `event` is readable for the duration of the callback.
    let kind = unsafe { (*event).kind };
    let prompt = match kind {
        sys::GhosttySemanticPromptKind_GHOSTTY_SEMANTIC_PROMPT_PROMPT_START => {
            SemanticPrompt::PromptStart
        }
        sys::GhosttySemanticPromptKind_GHOSTTY_SEMANTIC_PROMPT_INPUT_START => {
            SemanticPrompt::InputStart
        }
        sys::GhosttySemanticPromptKind_GHOSTTY_SEMANTIC_PROMPT_OUTPUT_START => {
            SemanticPrompt::OutputStart
        }
        sys::GhosttySemanticPromptKind_GHOSTTY_SEMANTIC_PROMPT_COMMAND_END => {
            SemanticPrompt::CommandEnd
        }
        _ => return,
    };
    push_event(userdata, TerminalEvent::Prompt(prompt));
}

/// The terminal's default foreground and background, and the first 16 palette colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultColors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub ansi: [Rgb; ANSI_COLORS],
}

pub const ANSI_COLORS: usize = 16;
const PALETTE_COLORS: usize = 256;

impl Terminal {
    /// Returns `Err(Error::InvalidValue)` when `cols` or `rows` is 0. Also returns `Err` when
    /// setting the colors fails.
    ///
    /// `colors` becomes the default foreground and background and the first 16 palette colors.
    /// Palette indices from 16 onward stay at the libghostty-vt defaults. After a full reset
    /// (`ESC c`), the foreground and background that a program overrode with OSC 10 and 11 are also
    /// cleared and return to `colors`.
    pub fn new(cols: u16, rows: u16, colors: &DefaultColors) -> Result<Terminal, Error> {
        if cols == 0 || rows == 0 {
            return Err(Error::InvalidValue);
        }
        let mut raw: sys::GhosttyTerminal = ptr::null_mut();
        // SAFETY: Passes NULL (the default) as the allocator, and `raw` is a valid write
        // destination.
        let result = unsafe { sys::ghostty_terminal_new(ptr::null(), &mut raw, cols, rows) };
        check(result)?;
        let gesture = match selection::Gesture::new() {
            Ok(gesture) => gesture,
            Err(error) => {
                // SAFETY: `raw` is the terminal created just before, and it is freed here exactly
                // once.
                unsafe { sys::ghostty_terminal_free(raw) };
                return Err(error);
            }
        };
        let mut terminal = Terminal {
            raw,
            gesture,
            callbacks: Box::new(Callbacks {
                responder: None,
                reset_pending: AtomicBool::new(false),
                events: Mutex::new(EventQueue::default()),
            }),
        };
        terminal.set_default_colors(colors)?;
        let userdata: *mut Callbacks = &mut *terminal.callbacks;
        terminal.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_USERDATA,
            userdata.cast(),
        )?;
        terminal.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_RESET,
            reset_trampoline as *const c_void,
        )?;
        terminal.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_TITLE_CHANGED,
            title_changed_trampoline as *const c_void,
        )?;
        terminal.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_PWD_CHANGED,
            pwd_changed_trampoline as *const c_void,
        )?;
        terminal.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SEMANTIC_PROMPT,
            semantic_prompt_trampoline as *const c_void,
        )?;
        Ok(terminal)
    }

    /// Replaces the default foreground and background and the first 16 palette colors.
    /// Colors that a program changed with OSC 4, 10, and 11 remain after the replacement.
    pub fn set_default_colors(&mut self, colors: &DefaultColors) -> Result<(), Error> {
        let foreground = sys::GhosttyColorRgb::from(colors.foreground);
        let background = sys::GhosttyColorRgb::from(colors.background);
        self.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND,
            (&foreground as *const sys::GhosttyColorRgb).cast(),
        )?;
        self.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND,
            (&background as *const sys::GhosttyColorRgb).cast(),
        )?;
        let mut palette = [sys::GhosttyColorRgb { r: 0, g: 0, b: 0 }; PALETTE_COLORS];
        // SAFETY: `self.raw` is a valid terminal, and the output type of `COLOR_PALETTE_DEFAULT` is
        // an array of 256 `GhosttyColorRgb`.
        check(unsafe {
            sys::ghostty_terminal_get(
                self.raw,
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_PALETTE_DEFAULT,
                palette.as_mut_ptr().cast(),
            )
        })?;
        for (slot, color) in palette.iter_mut().zip(colors.ansi) {
            *slot = color.into();
        }
        self.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_COLOR_PALETTE,
            palette.as_ptr().cast(),
        )
    }

    /// `responder` is called inside `write`, so it must not call `write` on the same terminal.
    /// The second and later calls replace the previous `responder`.
    /// Even if `responder` panics, the panic does not escape `write`.
    pub fn set_pty_responder(&mut self, responder: Responder) -> Result<(), Error> {
        let old = self.callbacks.responder.replace(responder);
        let result = self.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_WRITE_PTY,
            write_pty_trampoline as *const c_void,
        );
        if result.is_err() {
            // Passing NULL resets the option to its default (unset).
            let _ = self.set_option(
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_WRITE_PTY,
                ptr::null(),
            );
            self.callbacks.responder = None;
        }
        drop(old);
        result
    }

    fn set_option(
        &mut self,
        option: sys::GhosttyTerminalOption,
        value: *const c_void,
    ) -> Result<(), Error> {
        // SAFETY: `self.raw` is a valid terminal created by `new`, and the type of `value` is the
        // type that `option` requires.
        check(unsafe { sys::ghostty_terminal_set(self.raw, option, value) })
    }

    /// 0 disables scrollback and discards the history.
    /// History is kept in units of pages, so the amount actually retained can exceed `bytes`.
    pub fn set_scrollback_limit(&mut self, bytes: usize) -> Result<(), Error> {
        self.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES,
            (&bytes as *const usize).cast(),
        )
    }

    /// This walks every page, so do not call it on every write.
    pub fn memory_usage(&self) -> Result<MemoryUsage, Error> {
        // SAFETY: `GhosttyTerminalMemoryUsage` is a struct of only integers and bools, so the
        // all-zero bit pattern is valid.
        let mut usage: sys::GhosttyTerminalMemoryUsage = unsafe { std::mem::zeroed() };
        usage.size = std::mem::size_of::<sys::GhosttyTerminalMemoryUsage>();
        // SAFETY: `self.raw` is a valid terminal, and the output type of `MEMORY_USAGE` is
        // `GhosttyTerminalMemoryUsage` with `size` set.
        check(unsafe {
            sys::ghostty_terminal_get(
                self.raw,
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_MEMORY_USAGE,
                (&mut usage as *mut sys::GhosttyTerminalMemoryUsage).cast(),
            )
        })?;
        let scrollback_rows =
            self.get_data::<usize>(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS)?;
        Ok(MemoryUsage {
            resident_bytes: usage.primary_resident_bytes + usage.alternate_resident_bytes,
            scrollback_rows,
        })
    }

    /// Returns the title set by OSC 0 and 2. It is an empty string if none is set.
    /// Bytes that are invalid UTF-8 are not replaced; the result is `Err(Error::InvalidUtf8)`.
    pub fn title(&self) -> Result<&str, Error> {
        let mut title = sys::GhosttyString {
            ptr: ptr::null(),
            len: 0,
        };
        // SAFETY: `self.raw` is a valid terminal, and the output type of `DATA_TITLE` is
        // `GhosttyString`.
        check(unsafe {
            sys::ghostty_terminal_get(
                self.raw,
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_TITLE,
                (&mut title as *mut sys::GhosttyString).cast(),
            )
        })?;
        if title.ptr.is_null() {
            return Ok("");
        }
        // SAFETY: On success, `title.ptr` points to `title.len` bytes and stays valid until the
        // terminal is next modified. The returned `&str` borrows `&self`, so it never overlaps with
        // a call that modifies through `&mut self`.
        let bytes = unsafe { slice::from_raw_parts(title.ptr, title.len) };
        std::str::from_utf8(bytes).map_err(|_| Error::InvalidUtf8)
    }

    /// Returns the current directory set by OSC 7 and similar as the bytes that were sent. It is
    /// empty if none was set or it was cleared. The form of the value is decided by the sender (for
    /// OSC 7, usually a `file://` URI). Bytes that are invalid UTF-8 are not replaced; the result
    /// is `Err(Error::InvalidUtf8)`.
    pub fn pwd(&self) -> Result<&str, Error> {
        let mut pwd = sys::GhosttyString {
            ptr: ptr::null(),
            len: 0,
        };
        // SAFETY: `self.raw` is a valid terminal, and the output type of `DATA_PWD` is
        // `GhosttyString`.
        check(unsafe {
            sys::ghostty_terminal_get(
                self.raw,
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_PWD,
                (&mut pwd as *mut sys::GhosttyString).cast(),
            )
        })?;
        if pwd.ptr.is_null() {
            return Ok("");
        }
        // SAFETY: On success, `pwd.ptr` points to `pwd.len` bytes and stays valid until the
        // terminal is next modified. The returned `&str` borrows `&self`, so it never overlaps with
        // a call that modifies through `&mut self`.
        let bytes = unsafe { slice::from_raw_parts(pwd.ptr, pwd.len) };
        std::str::from_utf8(bytes).map_err(|_| Error::InvalidUtf8)
    }

    /// Returns the events that happened during `write` in the order they happened, and empties the
    /// queue. The queue holds up to `MAX_PENDING_EVENTS` entries, and drops the oldest ones when it
    /// goes over.
    pub fn take_events(&mut self) -> Vec<TerminalEvent> {
        let mut queue = self
            .callbacks
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        queue.events.drain(..).collect()
    }

    pub fn write(&mut self, bytes: &[u8]) {
        // SAFETY: `self.raw` is a valid terminal created by `new`, and `bytes` is readable for
        // `len` bytes.
        unsafe { sys::ghostty_terminal_vt_write(self.raw, bytes.as_ptr(), bytes.len()) };
        self.clear_color_overrides_after_reset();
    }

    /// RIS restores the palette but keeps the overrides made with OSC 10, 11, and 12. Wait until no
    /// sequence is in progress, then clear them with OSC 110, 111, and 112.
    fn clear_color_overrides_after_reset(&mut self) {
        const RESET_DYNAMIC_COLORS: &[u8] = b"\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";
        if !self.callbacks.reset_pending.load(Ordering::Acquire) {
            return;
        }
        let at_ground = self
            .get_data::<bool>(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_VT_GROUND)
            .unwrap_or(false);
        if !at_ground {
            return;
        }
        self.callbacks.reset_pending.store(false, Ordering::Release);
        // SAFETY: `self.raw` is a valid terminal created by `new`, and `RESET_DYNAMIC_COLORS` is
        // readable for `len` bytes.
        unsafe {
            sys::ghostty_terminal_vt_write(
                self.raw,
                RESET_DYNAMIC_COLORS.as_ptr(),
                RESET_DYNAMIC_COLORS.len(),
            )
        };
    }

    /// Returns `Err(Error::InvalidValue)` when `cols` or `rows` is 0.
    /// The pixel size is used for images and size reports.
    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> Result<(), Error> {
        // SAFETY: `self.raw` is a valid terminal created by `new`.
        check(unsafe {
            sys::ghostty_terminal_resize(self.raw, cols, rows, cell_width_px, cell_height_px)
        })
    }

    /// Moves the screen by `delta_rows` rows. A negative value moves up (toward the past) and a
    /// positive value moves down.
    pub fn scroll_viewport(&mut self, delta_rows: isize) {
        let behavior = sys::GhosttyTerminalScrollViewport {
            tag: sys::GhosttyTerminalScrollViewportTag_GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA,
            value: sys::GhosttyTerminalScrollViewportValue { delta: delta_rows },
        };
        // SAFETY: `self.raw` is a valid terminal created by `new`, and the `delta` matching `tag`
        // is set. It fails only when `tag` is unknown, so the result is not checked.
        let _ = unsafe { sys::ghostty_terminal_scroll_viewport(self.raw, behavior) };
    }

    /// Returns the screen to the bottom of the scrollback (the current input position).
    pub fn scroll_viewport_to_bottom(&mut self) {
        let behavior = sys::GhosttyTerminalScrollViewport {
            tag: sys::GhosttyTerminalScrollViewportTag_GHOSTTY_TERMINAL_SCROLL_VIEWPORT_BOTTOM,
            value: sys::GhosttyTerminalScrollViewportValue { delta: 0 },
        };
        // SAFETY: `self.raw` is a valid terminal created by `new`, and `BOTTOM` reads no value.
        // It fails only when `tag` is unknown, so the result is not checked.
        let _ = unsafe { sys::ghostty_terminal_scroll_viewport(self.raw, behavior) };
    }

    /// Sends the text to paste to the responder of `set_pty_responder`, following the terminal's
    /// modes (wrapping it in bracketed paste and removing control characters). Returns
    /// `Err(Error::InvalidValue)` when there is no responder. When `allow_unsafe` is false and
    /// there is an unwrapped `\n` or `\r`, or an `ESC [ 201 ~` in the body, nothing is sent and
    /// `Ok(PasteOutcome::Rejected)` is returned.
    pub fn paste(&mut self, text: &str, allow_unsafe: bool) -> Result<PasteOutcome, Error> {
        unsafe extern "C" fn read_text(
            userdata: *mut c_void,
            _mime: sys::GhosttyString,
            writer: sys::GhosttyWriter,
        ) -> bool {
            // SAFETY: `userdata` points to the `&str` that `paste` passed.
            let text = unsafe { &*(userdata as *const &str) };
            if text.is_empty() {
                return true;
            }
            let Some(write) = writer.write else {
                return false;
            };
            // SAFETY: `writer` is valid only for the duration of this call, as set up by
            // libghostty-vt, and `text` is readable for `len` bytes.
            unsafe { write(writer.userdata, text.as_ptr(), text.len()) }
        }

        let mime = TEXT_MIME;
        let mimes = [sys::GhosttyString {
            ptr: mime.as_ptr(),
            len: mime.len(),
        }];
        let mut text = text;
        let request = sys::GhosttyPaste {
            size: std::mem::size_of::<sys::GhosttyPaste>(),
            location: sys::GhosttyClipboardLocation_GHOSTTY_CLIPBOARD_LOCATION_STANDARD,
            source: sys::GhosttyPasteSource_GHOSTTY_PASTE_SOURCE_CLIPBOARD,
            mimes: mimes.as_ptr(),
            mimes_len: mimes.len(),
            reader: sys::GhosttyMimeReader {
                read: Some(read_text),
                userdata: (&mut text as *mut &str).cast(),
            },
            allow_unsafe,
        };
        // SAFETY: `self.raw` is a valid terminal, and `request` and the `mimes` and `text` it
        // points to live only for the duration of the call.
        let result = unsafe { sys::ghostty_terminal_paste(self.raw, &request, ptr::null_mut()) };
        match result {
            sys::GhosttyResult_GHOSTTY_REJECTED => Ok(PasteOutcome::Rejected),
            other => check(other).map(|()| PasteOutcome::Sent),
        }
    }

    pub fn input_state(&self) -> Result<InputState, Error> {
        let alternate_screen = self.get_data::<sys::GhosttyTerminalScreen>(
            sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN,
        )? == sys::GhosttyTerminalScreen_GHOSTTY_TERMINAL_SCREEN_ALTERNATE;
        let mouse_tracking =
            self.get_data::<bool>(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_MOUSE_TRACKING)?;
        let mut mode = sys::GhosttyTerminalModeConfig {
            mode: dec_private_mode(MODE_MOUSE_ALTERNATE_SCROLL),
            value: false,
        };
        // SAFETY: The input and output type of `MODE` is `GhosttyTerminalModeConfig`, with `mode`
        // already set.
        check(unsafe {
            sys::ghostty_terminal_get(
                self.raw,
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_MODE,
                (&mut mode as *mut sys::GhosttyTerminalModeConfig).cast(),
            )
        })?;
        Ok(InputState {
            alternate_screen,
            mouse_tracking,
            alternate_scroll: mode.value,
        })
    }

    fn get_data<T: Default>(&self, data: sys::GhosttyTerminalData) -> Result<T, Error> {
        let mut out = T::default();
        // SAFETY: `self.raw` is a valid terminal, and the caller makes the output type of `data`
        // match `T`.
        check(unsafe { sys::ghostty_terminal_get(self.raw, data, (&mut out as *mut T).cast()) })?;
        Ok(out)
    }

    /// Returns the screen contents as plain text with trailing whitespace trimmed.
    /// Bytes that are invalid UTF-8 are not replaced; the result is `Err(Error::InvalidUtf8)`.
    pub fn plain_text(&self) -> Result<String, Error> {
        self.format(None, false)
    }

    fn format(
        &self,
        selection: Option<&sys::GhosttySelection>,
        unwrap: bool,
    ) -> Result<String, Error> {
        let mut formatter: sys::GhosttyFormatter = ptr::null_mut();
        // SAFETY: `self.raw` is a valid terminal created by `new`.
        // The formatter is freed inside this function, so it does not outlive the terminal.
        check(unsafe {
            sys::ghostty_formatter_terminal_new(ptr::null(), &mut formatter, self.raw)
        })?;
        if let Err(error) = Self::configure_formatter(formatter, selection, unwrap) {
            // SAFETY: `formatter` is the unfreed formatter created just before.
            unsafe { sys::ghostty_formatter_free(formatter) };
            return Err(error);
        }

        let mut buf: *mut u8 = ptr::null_mut();
        let mut len: usize = 0;
        // SAFETY: `formatter` is the valid formatter created just before, and the output pointers
        // are valid.
        let result = unsafe {
            sys::ghostty_formatter_format_alloc(formatter, ptr::null(), &mut buf, &mut len)
        };

        let text = check(result).and_then(|()| {
            if buf.is_null() {
                return Ok(String::new());
            }
            // SAFETY: On success, `buf` points to an allocated region of `len` bytes.
            let bytes = unsafe { slice::from_raw_parts(buf, len) };
            std::str::from_utf8(bytes)
                .map(str::to_owned)
                .map_err(|_| Error::InvalidUtf8)
        });

        // SAFETY: On success, `buf` and `len` are the pair returned by `format_alloc`, and
        // `formatter` is unfreed. On failure, `buf` keeps its initial value NULL, and
        // `ghostty_free` does nothing for a NULL `ptr`.
        unsafe {
            sys::ghostty_free(ptr::null(), buf, len);
            sys::ghostty_formatter_free(formatter);
        }
        text
    }
}

impl Terminal {
    fn configure_formatter(
        formatter: sys::GhosttyFormatter,
        selection: Option<&sys::GhosttySelection>,
        unwrap: bool,
    ) -> Result<(), Error> {
        // SAFETY: `formatter` is valid, the value type of `UNWRAP` is bool, and the value type of
        // `SELECTION` is `GhosttySelection`. The formatter keeps a copy of the selection, so
        // `selection` need not live past the call.
        unsafe {
            check(sys::ghostty_formatter_set(
                formatter,
                sys::GhosttyFormatterOption_GHOSTTY_FORMATTER_OPT_UNWRAP,
                (&unwrap as *const bool).cast(),
            ))?;
            if let Some(selection) = selection {
                check(sys::ghostty_formatter_set(
                    formatter,
                    sys::GhosttyFormatterOption_GHOSTTY_FORMATTER_OPT_SELECTION,
                    (selection as *const sys::GhosttySelection).cast(),
                ))?;
            }
        }
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is a terminal created by `new` and is freed afterward, so it is alive
        // right now. The gesture is freed here and not used afterward.
        unsafe { self.gesture.free(self.raw) };
        // SAFETY: `self.raw` is a terminal created by `new`, and it is freed here exactly once.
        unsafe { sys::ghostty_terminal_free(self.raw) };
    }
}

const STYLE_FLAG_BOLD: u16 = 1 << 0;
const STYLE_FLAG_ITALIC: u16 = 1 << 1;
const STYLE_FLAG_FAINT: u16 = 1 << 2;
const STYLE_FLAG_INVERSE: u16 = 1 << 4;
const STYLE_FLAG_INVISIBLE: u16 = 1 << 5;
const STYLE_FLAG_STRIKETHROUGH: u16 = 1 << 6;
const STYLE_UNDERLINE_MASK: u16 = 0x7 << sys::GHOSTTY_STYLE_UNDERLINE_SHIFT;
const INITIAL_GRAPHEME_CAPACITY: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl From<Rgb> for sys::GhosttyColorRgb {
    fn from(color: Rgb) -> sys::GhosttyColorRgb {
        sys::GhosttyColorRgb {
            r: color.r,
            g: color.g,
            b: color.b,
        }
    }
}

impl From<sys::GhosttyColorRgb> for Rgb {
    fn from(color: sys::GhosttyColorRgb) -> Rgb {
        Rgb {
            r: color.r,
            g: color.g,
            b: color.b,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CellFlags {
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CellWidth {
    #[default]
    Narrow,
    Wide,
    SpacerTail,
    SpacerHead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    Bar,
    Underline,
    BlockHollow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// The grapheme (including combining characters). An empty string for a cell with no character.
    pub text: String,
    /// `None` is the default foreground.
    pub fg: Option<Rgb>,
    /// `None` is the default background.
    pub bg: Option<Rgb>,
    pub flags: CellFlags,
    pub underline: Underline,
    pub width: CellWidth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    pub style: CursorStyle,
    /// True when the cursor is on a double-width character. `x` points to the cell on the left of
    /// the character.
    pub wide: bool,
    /// False when the terminal hides the cursor with `ESC [ ? 25 l`. The position is valid even
    /// while hidden.
    pub visible: bool,
}

struct RawCursor {
    x: u16,
    y: u16,
    style: CursorStyle,
    wide_tail: bool,
    visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub cols: u16,
    pub rows: u16,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    /// `Some` only when the position is inside the screen. Whether it is hidden is checked with
    /// `Cursor::visible`.
    pub cursor: Option<Cursor>,
    /// `rows × cols` cells, ordered by row and, within a row, by column.
    pub cells: Vec<Cell>,
    /// The range of selected columns for each row. `None` for rows outside the selection. Empty
    /// when there is no selection, and `rows` entries when there is.
    pub selection: Vec<Option<RowSelection>>,
}

impl Frame {
    pub fn cell(&self, x: u16, y: u16) -> Option<&Cell> {
        if x >= self.cols || y >= self.rows {
            return None;
        }
        self.cells
            .get(usize::from(y) * usize::from(self.cols) + usize::from(x))
    }
}

/// A copy of one frame of a `Terminal`. After `update`, `frame` can be called without touching the
/// `Terminal`.
pub struct RenderState {
    raw: sys::GhosttyRenderState,
    rows: sys::GhosttyRenderStateRowIterator,
    cells: sys::GhosttyRenderStateRowCells,
    has_selection: bool,
}

impl RenderState {
    pub fn new() -> Result<RenderState, Error> {
        let mut state = RenderState {
            raw: ptr::null_mut(),
            rows: ptr::null_mut(),
            cells: ptr::null_mut(),
            has_selection: false,
        };
        // SAFETY: Passes NULL (the default) as the allocator, and the write destination is valid.
        // Even if this fails midway, `Drop` of `state` frees only what has been allocated.
        unsafe {
            check(sys::ghostty_render_state_new(ptr::null(), &mut state.raw))?;
            check(sys::ghostty_render_state_row_iterator_new(
                ptr::null(),
                &mut state.rows,
            ))?;
            check(sys::ghostty_render_state_row_cells_new(
                ptr::null(),
                &mut state.cells,
            ))?;
        }
        Ok(state)
    }

    pub fn update(&mut self, terminal: &Terminal) -> Result<(), Error> {
        // SAFETY: `self.raw` and `terminal.raw` are valid handles created by `new`.
        check(unsafe { sys::ghostty_render_state_update(self.raw, terminal.raw) })?;
        self.has_selection = terminal.has_selection()?;
        Ok(())
    }

    /// Copies the screen as of the last `update`.
    pub fn frame(&mut self) -> Result<Frame, Error> {
        let cols: u16 = self.get(sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_COLS)?;
        let rows: u16 = self.get(sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_ROWS)?;
        let colors = self.colors()?;
        let cursor = self.cursor_state()?;

        let mut cells = Vec::with_capacity(usize::from(cols) * usize::from(rows));
        let mut selection = Vec::with_capacity(usize::from(rows));
        // SAFETY: `self.rows` is a valid iterator, and the output type of `ROW_ITERATOR` is a
        // pointer to that handle.
        check(unsafe {
            sys::ghostty_render_state_get(
                self.raw,
                sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR,
                (&mut self.rows as *mut sys::GhosttyRenderStateRowIterator).cast(),
            )
        })?;
        // SAFETY: `self.rows` is the valid iterator that was populated just before.
        while unsafe { sys::ghostty_render_state_row_iterator_next(self.rows) } {
            if self.has_selection {
                selection.push(selection::read_row_selection(self.rows)?);
            }
            // SAFETY: `self.rows` is positioned on a row, and the output type of `CELLS` is a
            // pointer to a row-cells handle.
            check(unsafe {
                sys::ghostty_render_state_row_get(
                    self.rows,
                    sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_CELLS,
                    (&mut self.cells as *mut sys::GhosttyRenderStateRowCells).cast(),
                )
            })?;
            // SAFETY: `self.cells` is the valid handle that was populated just before.
            while unsafe { sys::ghostty_render_state_row_cells_next(self.cells) } {
                cells.push(self.read_cell()?);
            }
        }

        let cursor = cursor.map(|raw| {
            let RawCursor {
                x,
                y,
                style,
                wide_tail,
                visible,
            } = raw;
            let x = if wide_tail { x.saturating_sub(1) } else { x };
            let wide = wide_tail
                || cells
                    .get(usize::from(y) * usize::from(cols) + usize::from(x))
                    .is_some_and(|cell| cell.width == CellWidth::Wide);
            Cursor {
                x,
                y,
                style,
                wide,
                visible,
            }
        });
        Ok(Frame {
            cols,
            rows,
            default_fg: colors.foreground.into(),
            default_bg: colors.background.into(),
            cursor,
            cells,
            selection,
        })
    }

    fn get<T: Default>(&self, data: sys::GhosttyRenderStateData) -> Result<T, Error> {
        let mut out = T::default();
        // SAFETY: `self.raw` is a valid render state, and the caller makes the output type of
        // `data` match `T`.
        check(unsafe {
            sys::ghostty_render_state_get(self.raw, data, (&mut out as *mut T).cast())
        })?;
        Ok(out)
    }

    fn colors(&self) -> Result<sys::GhosttyRenderStateColors, Error> {
        // SAFETY: Every field is an integer or a bool, so the all-zero bit pattern is a valid
        // value.
        let mut colors: sys::GhosttyRenderStateColors = unsafe { std::mem::zeroed() };
        colors.size = std::mem::size_of::<sys::GhosttyRenderStateColors>();
        // SAFETY: The output type of `COLORS` is `GhosttyRenderStateColors` with `size`
        // initialized.
        check(unsafe {
            sys::ghostty_render_state_get(
                self.raw,
                sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_COLORS,
                (&mut colors as *mut sys::GhosttyRenderStateColors).cast(),
            )
        })?;
        Ok(colors)
    }

    fn cursor_state(&self) -> Result<Option<RawCursor>, Error> {
        // SAFETY: Every field is an integer or a bool, so the all-zero bit pattern is a valid
        // value.
        let mut cursor: sys::GhosttyRenderStateCursor = unsafe { std::mem::zeroed() };
        cursor.size = std::mem::size_of::<sys::GhosttyRenderStateCursor>();
        // SAFETY: The output type of `CURSOR` is `GhosttyRenderStateCursor` with `size`
        // initialized.
        check(unsafe {
            sys::ghostty_render_state_get(
                self.raw,
                sys::GhosttyRenderStateData_GHOSTTY_RENDER_STATE_DATA_CURSOR,
                (&mut cursor as *mut sys::GhosttyRenderStateCursor).cast(),
            )
        })?;
        if !cursor.viewport_has_value {
            return Ok(None);
        }
        let style = match cursor.visual_style {
            sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BAR => CursorStyle::Bar,
            sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_UNDERLINE => CursorStyle::Underline,
            sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BLOCK_HOLLOW => CursorStyle::BlockHollow,
            _ => CursorStyle::Block,
        };
        Ok(Some(RawCursor {
            x: cursor.viewport_x,
            y: cursor.viewport_y,
            style,
            wide_tail: cursor.wide_tail,
            visible: cursor.visible,
        }))
    }

    fn read_cell(&self) -> Result<Cell, Error> {
        // SAFETY: Every field is an integer, so the all-zero bit pattern is a valid value.
        let mut style: sys::GhosttyStyle = unsafe { std::mem::zeroed() };
        self.cell_get(
            sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE,
            &mut style,
        )?;
        let mut raw: sys::GhosttyCell = 0;
        self.cell_get(
            sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW,
            &mut raw,
        )?;
        let mut wide: sys::GhosttyCellWide = sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_NARROW;
        // SAFETY: The output type of `WIDE` is `GhosttyCellWide`, and `raw` is the cell read just
        // before.
        check(unsafe {
            sys::ghostty_cell_get(
                raw,
                sys::GhosttyCellData_GHOSTTY_CELL_DATA_WIDE,
                (&mut wide as *mut sys::GhosttyCellWide).cast(),
            )
        })?;

        Ok(Cell {
            text: self.cell_text()?,
            fg: self.cell_color(
                sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR,
            )?,
            bg: self.cell_color(
                sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR,
            )?,
            flags: CellFlags {
                bold: style.flags & STYLE_FLAG_BOLD != 0,
                italic: style.flags & STYLE_FLAG_ITALIC != 0,
                faint: style.flags & STYLE_FLAG_FAINT != 0,
                inverse: style.flags & STYLE_FLAG_INVERSE != 0,
                invisible: style.flags & STYLE_FLAG_INVISIBLE != 0,
                strikethrough: style.flags & STYLE_FLAG_STRIKETHROUGH != 0,
            },
            underline: match u32::from(
                (style.flags & STYLE_UNDERLINE_MASK) >> sys::GHOSTTY_STYLE_UNDERLINE_SHIFT,
            ) {
                sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_SINGLE => Underline::Single,
                sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_DOUBLE => Underline::Double,
                sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_CURLY => Underline::Curly,
                sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_DOTTED => Underline::Dotted,
                sys::GhosttySgrUnderline_GHOSTTY_SGR_UNDERLINE_DASHED => Underline::Dashed,
                _ => Underline::None,
            },
            width: match wide {
                sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_WIDE => CellWidth::Wide,
                sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_SPACER_TAIL => CellWidth::SpacerTail,
                sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_SPACER_HEAD => CellWidth::SpacerHead,
                _ => CellWidth::Narrow,
            },
        })
    }

    fn cell_get<T>(
        &self,
        data: sys::GhosttyRenderStateRowCellsData,
        out: &mut T,
    ) -> Result<(), Error> {
        // SAFETY: `self.cells` is positioned on a valid cell, and the caller makes the output type
        // of `data` match `T`.
        check(unsafe {
            sys::ghostty_render_state_row_cells_get(self.cells, data, (out as *mut T).cast())
        })
    }

    fn cell_color(&self, data: sys::GhosttyRenderStateRowCellsData) -> Result<Option<Rgb>, Error> {
        let mut color = sys::GhosttyColorRgb { r: 0, g: 0, b: 0 };
        // SAFETY: The output type of `FG_COLOR` and `BG_COLOR` is `GhosttyColorRgb`.
        let result = unsafe {
            sys::ghostty_render_state_row_cells_get(
                self.cells,
                data,
                (&mut color as *mut sys::GhosttyColorRgb).cast(),
            )
        };
        match result {
            sys::GhosttyResult_GHOSTTY_NO_VALUE => Ok(None),
            other => check(other).map(|()| Some(color.into())),
        }
    }

    fn cell_text(&self) -> Result<String, Error> {
        let mut bytes = vec![0u8; INITIAL_GRAPHEME_CAPACITY];
        loop {
            let mut buffer = sys::GhosttyBuffer {
                ptr: bytes.as_mut_ptr(),
                cap: bytes.len(),
                len: 0,
            };
            // SAFETY: The output type of `GRAPHEMES_UTF8` is `GhosttyBuffer`, and `ptr` can be
            // written for `cap` bytes.
            let result = unsafe {
                sys::ghostty_render_state_row_cells_get(
                    self.cells,
                    sys::GhosttyRenderStateRowCellsData_GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_UTF8,
                    (&mut buffer as *mut sys::GhosttyBuffer).cast(),
                )
            };
            if result == sys::GhosttyResult_GHOSTTY_OUT_OF_SPACE {
                bytes.resize(buffer.len, 0);
                continue;
            }
            check(result)?;
            return std::str::from_utf8(&bytes[..buffer.len])
                .map(str::to_owned)
                .map_err(|_| Error::InvalidUtf8);
        }
    }
}

impl Drop for RenderState {
    fn drop(&mut self) {
        // SAFETY: Each handle is either one created by `new` or NULL, and it is freed here exactly
        // once. Every function accepts NULL.
        unsafe {
            sys::ghostty_render_state_row_cells_free(self.cells);
            sys::ghostty_render_state_row_iterator_free(self.rows);
            sys::ghostty_render_state_free(self.raw);
        }
    }
}

#[cfg(test)]
pub(crate) const TEST_COLORS: DefaultColors = {
    let mut ansi = [Rgb { r: 0, g: 0, b: 0 }; ANSI_COLORS];
    let mut index = 0;
    while index < ANSI_COLORS {
        ansi[index] = Rgb {
            r: 100 + index as u8,
            g: 120 + index as u8,
            b: 140 + index as u8,
        };
        index += 1;
    }
    DefaultColors {
        foreground: Rgb { r: 1, g: 2, b: 3 },
        background: Rgb { r: 4, g: 5, b: 6 },
        ansi,
    }
};

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn text_after_writing(bytes: &[u8]) -> String {
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        terminal.write(bytes);
        terminal.plain_text().unwrap()
    }

    // Summary: The title set by OSC 2 can be read, and it is empty when none is set.
    #[test]
    fn title_follows_osc_2() {
        // Arrange: Create a terminal with nothing written.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Assert: The title is empty before it is set.
        assert_eq!(terminal.title().unwrap(), "");

        // Act: Set the title with OSC 2.
        terminal.write("\x1b]2;foo 日本\x07".as_bytes());

        // Assert: The value is the one that was set (including Japanese).
        assert_eq!(terminal.title().unwrap(), "foo 日本");
    }

    // Summary: The title, the current directory, and the four OSC 133 marks can be taken out as
    // events in the order they were written.
    #[test]
    fn events_are_taken_in_the_order_they_were_written() {
        // Arrange: Create a terminal with nothing written.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Act: Write A, B, C, the title, the current directory, and D in that order, and take out
        // the events.
        terminal.write(
            b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C\x07\x1b]2;t\x07\x1b]7;file://h/a\x07\x1b]133;D;0\x07",
        );
        let events = terminal.take_events();

        // Assert: Six events line up in the order they were written.
        assert_eq!(
            events,
            [
                TerminalEvent::Prompt(SemanticPrompt::PromptStart),
                TerminalEvent::Prompt(SemanticPrompt::InputStart),
                TerminalEvent::Prompt(SemanticPrompt::OutputStart),
                TerminalEvent::TitleChanged,
                TerminalEvent::PwdChanged,
                TerminalEvent::Prompt(SemanticPrompt::CommandEnd),
            ]
        );

        // Assert: The queue is empty after they are taken out.
        assert_eq!(terminal.take_events(), []);
    }

    // Summary: The OSC 7 value can be read as a URI, and an empty OSC 7 returns it to empty.
    #[test]
    fn pwd_is_the_raw_osc_7_value() {
        // Arrange: Create a terminal with nothing written.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Assert: It is empty before it is set.
        assert_eq!(terminal.pwd().unwrap(), "");

        // Act: Send an OSC 7 with a URI that encodes a space.
        terminal.write(b"\x1b]7;file://host/a%20b\x07");

        // Assert: It is the bytes that were sent, unchanged.
        assert_eq!(terminal.pwd().unwrap(), "file://host/a%20b");

        // Act: Send an empty OSC 7.
        terminal.write(b"\x1b]7;\x07");

        // Assert: It returns to empty.
        assert_eq!(terminal.pwd().unwrap(), "");
    }

    // Summary: Events that are not taken out do not grow beyond `MAX_PENDING_EVENTS`, and the
    // oldest are dropped first.
    #[test]
    fn pending_events_are_capped_and_oldest_are_dropped() {
        // Arrange: Write one OutputStart and then MAX_PENDING_EVENTS PromptStart events, in that
        // order.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        terminal.write(b"\x1b]133;C\x07");
        for _ in 0..MAX_PENDING_EVENTS {
            terminal.write(b"\x1b]133;A\x07");
        }

        // Act: Take out the events.
        let events = terminal.take_events();

        // Assert: The count is at the limit, and the leading OutputStart has been dropped.
        assert_eq!(events.len(), MAX_PENDING_EVENTS);
        assert!(
            events
                .iter()
                .all(|event| *event == TerminalEvent::Prompt(SemanticPrompt::PromptStart))
        );
    }

    // Summary: The warning about dropped events stays marked as warned after the events are taken
    // out, so it is not repeated.
    #[test]
    fn overflow_warning_is_logged_only_once() {
        // Arrange: Write past the limit so that the warning is emitted.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        for _ in 0..=MAX_PENDING_EVENTS {
            terminal.write(b"\x1b]133;A\x07");
        }

        // Act: Take out the events.
        terminal.take_events();

        // Assert: The warned flag stays set.
        assert!(terminal.callbacks.events.lock().unwrap().overflow_logged);
    }

    // Summary: Output containing a line break is written from the start of the next row.
    #[test]
    fn newline_moves_to_next_line() {
        // Act & Assert: Writing two lines returns two lines of text.
        assert_eq!(text_after_writing(b"hello\r\nworld"), "hello\nworld");
    }

    // Summary: SGR color specifications are interpreted and only the characters remain.
    #[test]
    fn sgr_sequence_is_interpreted() {
        // Act & Assert: Only the characters between the red specification and its reset are
        // returned.
        assert_eq!(text_after_writing(b"\x1b[31mred\x1b[0m"), "red");
    }

    // Summary: A CSI that moves the cursor back is interpreted and the text is overwritten.
    #[test]
    fn cursor_movement_overwrites() {
        // Act & Assert: Moving back two cells to the left and writing x replaces the middle.
        assert_eq!(text_after_writing(b"abc\x1b[2Dx"), "axc");
    }

    // Summary: Full-width characters can be read back as they were written.
    #[test]
    fn japanese_text_round_trips() {
        // Act & Assert: The Japanese string is returned unchanged.
        assert_eq!(
            text_after_writing("こんにちは、世界".as_bytes()),
            "こんにちは、世界"
        );
    }

    // Summary: The text of a terminal with nothing written is empty.
    #[test]
    fn empty_terminal_has_empty_text() {
        // Act & Assert: An empty string is returned.
        assert_eq!(text_after_writing(b""), "");
    }

    const TEST_SCROLLBACK_LIMIT_BYTES: usize = 10_000_000;
    const TEST_LINES: usize = 100_000;

    fn scrollback_rows_after_writing_lines(limit: Option<usize>) -> usize {
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        if let Some(limit) = limit {
            terminal.set_scrollback_limit(limit).unwrap();
        }
        for i in 0..TEST_LINES {
            terminal.write(format!("line {i:06} {}\r\n", "x".repeat(60)).as_bytes());
        }
        terminal.memory_usage().unwrap().scrollback_rows
    }

    // Summary: Setting a limit retains more than the default does, but stops at a fraction of the
    // number of rows written.
    #[test]
    fn scrollback_rows_stop_at_limit() {
        // Act: Write the same large number of rows to a terminal with a limit and to a default
        // terminal.
        let limited = scrollback_rows_after_writing_lines(Some(TEST_SCROLLBACK_LIMIT_BYTES));
        let default = scrollback_rows_after_writing_lines(None);

        // Assert: The terminal with a limit retains more than the default and stops at far fewer
        // rows than were written.
        assert!(limited > default, "limited={limited} default={default}");
        assert!(limited < TEST_LINES / 2, "limited={limited}");
        assert!(limited > 5_000, "limited={limited}");
    }

    // Summary: The memory usage grows when something is written.
    #[test]
    fn memory_usage_grows_with_output() {
        // Arrange: Read the usage of a terminal with nothing written.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        let before = terminal.memory_usage().unwrap();

        // Act: Write a large number of rows and read it again.
        for i in 0..5_000 {
            terminal.write(format!("line {i}\r\n").as_bytes());
        }
        let after = terminal.memory_usage().unwrap();

        // Assert: The row count grows from 0, and so does the memory.
        assert_eq!(before.scrollback_rows, 0);
        assert!(after.scrollback_rows > 0);
        assert!(after.resident_bytes > before.resident_bytes);
    }

    // Summary: The memory usage includes the pages of the alternate screen.
    #[test]
    fn memory_usage_includes_alternate_screen() {
        // Arrange: Read the usage of a terminal that has only the primary screen.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        let primary_only = terminal.memory_usage().unwrap();

        // Act: Switch to the alternate screen, write characters across the whole screen, and read
        // it again.
        terminal.write(b"\x1b[?1049h");
        for row in 0..24 {
            terminal.write(format!("\x1b[{};1H{}", row + 1, "x".repeat(80)).as_bytes());
        }
        let with_alternate = terminal.memory_usage().unwrap();

        // Assert: Nothing was written to the primary screen or the history, so the increase comes
        // from the alternate screen.
        assert_eq!(with_alternate.scrollback_rows, 0);
        assert!(
            with_alternate.resident_bytes > primary_only.resident_bytes,
            "primary_only={} with_alternate={}",
            primary_only.resident_bytes,
            with_alternate.resident_bytes
        );
    }

    fn text_with_responses(bytes: &[u8]) -> Vec<u8> {
        let responses = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&responses);
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        terminal
            .set_pty_responder(Box::new(move |data| {
                sink.lock().unwrap().extend_from_slice(data)
            }))
            .unwrap();
        terminal.write(bytes);
        std::mem::take(&mut *responses.lock().unwrap())
    }

    // Summary: A cursor position query is answered with a cursor position report.
    #[test]
    fn cursor_position_query_is_answered() {
        // Act & Assert: A query after writing three characters gets a report for row 1 (1-based),
        // column 4 (1-based).
        assert_eq!(text_with_responses(b"abc\x1b[6n"), b"\x1b[1;4R");
    }

    // Summary: A terminal with no responder ignores queries and accepts further writes.
    #[test]
    fn query_without_responder_is_ignored() {
        // Arrange: Create a terminal with no responder set.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Act: Write a query and then write characters.
        terminal.write(b"\x1b[6n");
        terminal.write(b"ok");

        // Assert: The following characters appear in the screen text.
        assert_eq!(terminal.plain_text().unwrap(), "ok");
    }

    // Summary: Even if the responder panics, the panic does not escape `write`.
    #[test]
    fn panic_in_responder_does_not_unwind_through_write() {
        // Arrange: Create a terminal with a responder that panics.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        terminal
            .set_pty_responder(Box::new(|_| panic!("responder")))
            .unwrap();

        // Act: Write a query and then write characters.
        terminal.write(b"\x1b[6n");
        terminal.write(b"ok");

        // Assert: `write` returns, and the following characters appear on the screen.
        assert_eq!(terminal.plain_text().unwrap(), "ok");
    }

    // Summary: Replacing the responder frees the previous responder, and the new one is called.
    #[test]
    fn replacing_responder_drops_the_old_one() {
        // Arrange: Prepare two responders that each hold an Arc collecting responses, and set the
        // first.
        let first = Arc::new(Mutex::new(Vec::<u8>::new()));
        let second = Arc::new(Mutex::new(Vec::<u8>::new()));
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        let sink = Arc::clone(&first);
        terminal
            .set_pty_responder(Box::new(move |d| sink.lock().unwrap().extend_from_slice(d)))
            .unwrap();

        // Act: Replace the responder and then write a query.
        let sink = Arc::clone(&second);
        terminal
            .set_pty_responder(Box::new(move |d| sink.lock().unwrap().extend_from_slice(d)))
            .unwrap();
        terminal.write(b"\x1b[6n");

        // Assert: The previous responder is freed, and responses reach only the new one.
        assert_eq!(Arc::strong_count(&first), 1);
        assert!(first.lock().unwrap().is_empty());
        assert_eq!(*second.lock().unwrap(), b"\x1b[1;1R");
    }

    // Summary: Dropping the terminal also frees the responder.
    #[test]
    fn dropping_terminal_drops_responder() {
        // Arrange: Create a terminal with a responder that holds an Arc.
        let probe = Arc::new(());
        let held = Arc::clone(&probe);
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        terminal
            .set_pty_responder(Box::new(move |_| {
                let _ = &held;
            }))
            .unwrap();

        // Act: Drop the terminal.
        drop(terminal);

        // Assert: The Arc is back to a single reference.
        assert_eq!(Arc::strong_count(&probe), 1);
    }

    // Summary: A terminal can be moved to another thread and used there.
    #[test]
    fn terminal_can_be_moved_to_another_thread() {
        // Arrange: Create a terminal.
        let terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Act: Write on another thread and read the text.
        let text = std::thread::spawn(move || {
            let mut terminal = terminal;
            terminal.write(b"moved");
            terminal.plain_text().unwrap()
        })
        .join()
        .unwrap();

        // Assert: The string that was written is returned.
        assert_eq!(text, "moved");
    }

    // Summary: A terminal whose column count or row count is 0 cannot be created.
    #[test]
    fn zero_size_is_rejected() {
        // Act: Create a terminal with only the column count set to 0.
        let zero_cols = Terminal::new(0, 24, &TEST_COLORS);

        // Assert: The result is Err.
        assert!(matches!(zero_cols, Err(Error::InvalidValue)));

        // Act: Create a terminal with only the row count set to 0.
        let zero_rows = Terminal::new(80, 0, &TEST_COLORS);

        // Assert: The result is Err.
        assert!(matches!(zero_rows, Err(Error::InvalidValue)));
    }

    fn frame_after_writing(cols: u16, rows: u16, bytes: &[u8]) -> Frame {
        let mut terminal = Terminal::new(cols, rows, &TEST_COLORS).unwrap();
        terminal.write(bytes);
        let mut state = RenderState::new().unwrap();
        state.update(&terminal).unwrap();
        state.frame().unwrap()
    }

    // Summary: Only the cell of a colored character has a foreground color, and the next cell has
    // the default foreground.
    #[test]
    fn colored_cell_has_foreground_and_next_cell_has_none() {
        // Act: Write A in red and then reset the color.
        let frame = frame_after_writing(10, 3, b"\x1b[31mA\x1b[0m");

        // Assert: The first cell is A with a non-default foreground, and the foreground of the
        // second cell is None.
        assert_eq!(frame.cells.len(), 30);
        assert_eq!(frame.cells[0].text, "A");
        let fg = frame.cells[0].fg.expect("the foreground is resolved");
        assert_ne!(fg, frame.default_fg);
        assert_eq!(frame.cells[1].fg, None);
        assert_eq!(frame.cells[1].text, "");
    }

    // Summary: Cells are ordered by row and, within a row, by column.
    #[test]
    fn cells_are_in_row_major_order() {
        // Act: Write A at `y` = 0 and B at `x` = 2 of `y` = 1.
        let frame = frame_after_writing(5, 3, b"A\r\n  B");

        // Assert: A is at index 0 and B is at 1 * 5 + 2, and `cell` returns the same positions.
        assert_eq!((frame.cols, frame.rows), (5, 3));
        assert_eq!(frame.cells[0].text, "A");
        assert_eq!(frame.cells[7].text, "B");
        assert_eq!(frame.cell(2, 1).unwrap().text, "B");
        assert_eq!(frame.cell(5, 0), None);
    }

    // Summary: A double-width character becomes two cells, Wide and SpacerTail, and the cursor
    // advances to the column after them.
    #[test]
    fn wide_character_occupies_wide_and_spacer_tail() {
        // Act: Write a double-width character.
        let frame = frame_after_writing(10, 3, "あ".as_bytes());

        // Assert: The first two cells are Wide and SpacerTail, and the cursor is at `x` = 2.
        assert_eq!(frame.cells[0].text, "あ");
        assert_eq!(frame.cells[0].width, CellWidth::Wide);
        assert_eq!(frame.cells[1].width, CellWidth::SpacerTail);
        assert_eq!(frame.cells[2].width, CellWidth::Narrow);
        let cursor = frame.cursor.expect("the cursor is visible");
        assert_eq!((cursor.x, cursor.y), (2, 0));
        assert!(!cursor.wide);
    }

    // Summary: Attributes and underline kinds are reflected in the cell's flags and underline.
    #[test]
    fn style_flags_and_underline_are_mapped() {
        // Act: Write one character each with bold, italic, faint, inverse, strikethrough, and a
        // curly underline.
        let frame = frame_after_writing(
            10,
            2,
            b"\x1b[1mb\x1b[0m\x1b[3mi\x1b[0m\x1b[2mf\x1b[0m\x1b[7mr\x1b[0m\x1b[9ms\x1b[0m\x1b[4:3mu\x1b[0m",
        );

        // Assert: Only the corresponding attribute is set on each cell.
        let only = |bold, italic, faint, inverse, strikethrough| CellFlags {
            bold,
            italic,
            faint,
            inverse,
            invisible: false,
            strikethrough,
        };
        assert_eq!(frame.cells[0].flags, only(true, false, false, false, false));
        assert_eq!(frame.cells[1].flags, only(false, true, false, false, false));
        assert_eq!(frame.cells[2].flags, only(false, false, true, false, false));
        assert_eq!(frame.cells[3].flags, only(false, false, false, true, false));
        assert_eq!(frame.cells[4].flags, only(false, false, false, false, true));
        assert_eq!(frame.cells[5].underline, Underline::Curly);
        assert_eq!(frame.cells[0].underline, Underline::None);
    }

    // Summary: Only cells with a specified background color have bg, and the others are None.
    #[test]
    fn background_color_is_resolved() {
        // Act: Write one character with a green background.
        let frame = frame_after_writing(10, 2, b"\x1b[42mX\x1b[0mY");

        // Assert: Only the X cell has a background.
        assert!(frame.cells[0].bg.is_some());
        assert_eq!(frame.cells[1].bg, None);
    }

    // Summary: The default foreground and background and the first 16 colors that were passed are
    // used, and palette indices from 16 onward stay at the libghostty-vt defaults.
    #[test]
    fn default_colors_are_applied() {
        // Act: Write one character each with the normal eight colors (SGR 30 to 37), the bright
        // eight colors (SGR 90 to 97), and foregrounds of palette index 16 and 231.
        let mut bytes = Vec::new();
        for code in (30..=37).chain(90..=97) {
            bytes.extend_from_slice(format!("\x1b[{code}mA").as_bytes());
        }
        bytes.extend_from_slice(b"\x1b[38;5;16mC\x1b[38;5;231mD");
        let frame = frame_after_writing(20, 2, &bytes);

        // Assert: The default foreground and background and the first 16 colors are the values that
        // were passed.
        assert_eq!(frame.default_fg, TEST_COLORS.foreground);
        assert_eq!(frame.default_bg, TEST_COLORS.background);
        for index in 0..ANSI_COLORS {
            assert_eq!(
                frame.cells[index].fg,
                Some(TEST_COLORS.ansi[index]),
                "{index}"
            );
        }

        // Assert: Indices 16 and 231 stay at the black and white of the xterm 6x6x6 cube.
        assert_eq!(frame.cells[16].fg, Some(Rgb { r: 0, g: 0, b: 0 }));
        assert_eq!(
            frame.cells[17].fg,
            Some(Rgb {
                r: 255,
                g: 255,
                b: 255
            })
        );
    }

    // Summary: A background changed with OSC 11 becomes the effective color, and the default
    // background stays at the value that was passed.
    #[test]
    fn osc_11_overrides_background_over_the_default() {
        // Arrange: Create a terminal with the default colors.
        let mut terminal = Terminal::new(10, 2, &TEST_COLORS).unwrap();

        // Act: Change the background with OSC 11 and read the frame.
        terminal.write(b"\x1b]11;rgb:11/22/33\x07");
        let mut state = RenderState::new().unwrap();
        state.update(&terminal).unwrap();
        let frame = state.frame().unwrap();

        // Assert: The effective background is the changed color, and the default background stays
        // at the value that was passed.
        assert_eq!(
            frame.default_bg,
            Rgb {
                r: 0x11,
                g: 0x22,
                b: 0x33
            }
        );
        let [r, g, b]: [u8; 3] = terminal
            .get_data(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND_DEFAULT)
            .unwrap();
        assert_eq!(Rgb { r, g, b }, TEST_COLORS.background);
    }

    fn effective_colors_of(terminal: &Terminal) -> (Rgb, Rgb) {
        let mut state = RenderState::new().unwrap();
        state.update(terminal).unwrap();
        let frame = state.frame().unwrap();
        (frame.default_fg, frame.default_bg)
    }

    // Summary: The foreground and background overridden with OSC 10 and 11 return to the passed
    // defaults on a full reset (`ESC c`).
    #[test]
    fn default_colors_survive_ris() {
        // Arrange: Create a terminal whose foreground and background were overridden with OSC 10
        // and OSC 11.
        let mut terminal = Terminal::new(10, 2, &TEST_COLORS).unwrap();
        terminal.write(b"\x1b]10;rgb:aa/bb/cc\x07\x1b]11;rgb:11/22/33\x07");
        assert_ne!(effective_colors_of(&terminal).1, TEST_COLORS.background);

        // Act: Write a full reset.
        terminal.write(b"\x1bc");

        // Assert: The effective foreground and background are the passed defaults.
        assert_eq!(
            effective_colors_of(&terminal),
            (TEST_COLORS.foreground, TEST_COLORS.background)
        );
    }

    // Summary: Even when a full reset is in a write that ends in the middle of a sequence, the rest
    // is not corrupted, and the defaults return after the following write.
    #[test]
    fn ris_inside_a_split_sequence_resets_colors_after_it_ends() {
        // Arrange: Write a full reset and the first half of an SGR to a terminal whose background
        // was overridden.
        let mut terminal = Terminal::new(10, 2, &TEST_COLORS).unwrap();
        terminal.write(b"\x1b]11;rgb:11/22/33\x07");
        terminal.write(b"\x1bc\x1b[3");

        // Assert: It is in the middle of an SGR, so the override still remains.
        assert_ne!(effective_colors_of(&terminal).1, TEST_COLORS.background);

        // Act: Write the second half of the SGR and one character.
        terminal.write(b"1mA");

        // Assert: The SGR takes effect as red, and the background returns to the default.
        let mut state = RenderState::new().unwrap();
        state.update(&terminal).unwrap();
        let frame = state.frame().unwrap();
        assert_eq!(frame.cells[0].fg, Some(TEST_COLORS.ansi[1]));
        assert_eq!(frame.default_bg, TEST_COLORS.background);
    }

    // Summary: OSC 110 and 111 return the overridden foreground and background to the passed
    // defaults.
    #[test]
    fn osc_110_and_111_restore_the_default_colors() {
        // Arrange: Create a terminal whose foreground and background were overridden.
        let mut terminal = Terminal::new(10, 2, &TEST_COLORS).unwrap();
        terminal.write(b"\x1b]10;rgb:aa/bb/cc\x07\x1b]11;rgb:11/22/33\x07");

        // Act: Write only OSC 111.
        terminal.write(b"\x1b]111\x07");

        // Assert: Only the background returns to the default.
        let (fg, bg) = effective_colors_of(&terminal);
        assert_eq!(bg, TEST_COLORS.background);
        assert_ne!(fg, TEST_COLORS.foreground);

        // Act: Write OSC 110.
        terminal.write(b"\x1b]110\x07");

        // Assert: The foreground also returns to the default.
        assert_eq!(effective_colors_of(&terminal).0, TEST_COLORS.foreground);
    }

    // Summary: Replacing the default colors with `set_default_colors` gives already-written
    // characters the new colors too, and colors that a program changed with OSC remain.
    #[test]
    fn set_default_colors_replaces_defaults_and_keeps_osc_overrides() {
        // Arrange: Write red (SGR 31) and green (SGR 32) characters to a terminal whose foreground
        // was changed with OSC 10 and whose palette red was changed with OSC 4.
        let mut terminal = Terminal::new(10, 2, &TEST_COLORS).unwrap();
        terminal.write(b"\x1b]10;rgb:aa/bb/cc\x07\x1b]4;1;rgb:11/22/33\x07");
        terminal.write(b"\x1b[31mA\x1b[32mB");
        let replaced = DefaultColors {
            foreground: Rgb { r: 7, g: 8, b: 9 },
            background: Rgb {
                r: 10,
                g: 11,
                b: 12,
            },
            ansi: [Rgb {
                r: 200,
                g: 201,
                b: 202,
            }; ANSI_COLORS],
        };

        // Act: Replace the default colors and read the frame.
        terminal.set_default_colors(&replaced).unwrap();
        let mut state = RenderState::new().unwrap();
        state.update(&terminal).unwrap();
        let frame = state.frame().unwrap();

        // Assert: The background is the replaced value, and green is the replaced palette value.
        assert_eq!(frame.default_bg, replaced.background);
        assert_eq!(frame.cells[1].fg, Some(replaced.ansi[2]));

        // Assert: The foreground changed with OSC and the palette red remain as they were.
        assert_eq!(
            frame.default_fg,
            Rgb {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc
            }
        );
        assert_eq!(
            frame.cells[0].fg,
            Some(Rgb {
                r: 0x11,
                g: 0x22,
                b: 0x33
            })
        );

        // Act: Clear the foreground override with OSC 110.
        terminal.write(b"\x1b]110\x07");

        // Assert: The foreground becomes the replaced default.
        assert_eq!(effective_colors_of(&terminal).0, replaced.foreground);
    }

    // Summary: The cursor shape and the hidden setting are reflected in the Frame.
    #[test]
    fn cursor_style_and_visibility_are_mapped() {
        // Act: Switch to the underline shape and write two characters.
        let frame = frame_after_writing(10, 2, b"\x1b[4 qab");

        // Assert: The shape is Underline, the position is `x` = 2 and `y` = 0, and `visible` is
        // true.
        let cursor = frame.cursor.unwrap();
        assert_eq!(
            (cursor.x, cursor.y, cursor.style),
            (2, 0, CursorStyle::Underline)
        );
        assert!(cursor.visible);

        // Act: Hide the cursor.
        let hidden = frame_after_writing(10, 2, b"ab\x1b[?25l");

        // Assert: The position stays `Some` at the same `x` = 2 and `y` = 0 as before hiding, and
        // `visible` is false.
        let hidden_cursor = hidden.cursor.unwrap();
        assert_eq!((hidden_cursor.x, hidden_cursor.y), (2, 0));
        assert!(!hidden_cursor.visible);
    }

    // Summary: A combining character is gathered into the text of the same cell as its base
    // character.
    #[test]
    fn combining_mark_stays_in_one_cell() {
        // Act: Write e and a combining accent (U+0301).
        let frame = frame_after_writing(10, 2, "e\u{301}x".as_bytes());

        // Assert: The first cell holds two characters, and the next cell is x.
        assert_eq!(frame.cells[0].text, "e\u{301}");
        assert_eq!(frame.cells[1].text, "x");
    }

    // Summary: Changing the Terminal after update leaves a Frame made earlier unchanged, and
    // updating again gives the new contents.
    #[test]
    fn frame_is_a_snapshot_until_next_update() {
        // Arrange: Write A, call update, and create a Frame.
        let mut terminal = Terminal::new(10, 2, &TEST_COLORS).unwrap();
        terminal.write(b"A");
        let mut state = RenderState::new().unwrap();
        state.update(&terminal).unwrap();
        let first = state.frame().unwrap();

        // Act: Add B and call frame without update, and then call update and call frame.
        terminal.write(b"B");
        let stale = state.frame().unwrap();
        state.update(&terminal).unwrap();
        let fresh = state.frame().unwrap();

        // Assert: B does not appear until update.
        assert_eq!(first.cells[1].text, "");
        assert_eq!(stale, first);
        assert_eq!(fresh.cells[1].text, "B");
    }

    fn terminal_after_writing(bytes: &[u8]) -> Terminal {
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        terminal.write(bytes);
        terminal
    }

    fn key(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent {
            key,
            mods,
            text: None,
            unshifted: None,
        }
    }

    fn ctrl() -> Mods {
        Mods {
            ctrl: true,
            ..Mods::NONE
        }
    }

    // Summary: Ctrl+C is converted to 0x03, Enter to CR, and the up arrow to ESC [ A.
    #[test]
    fn key_encoder_converts_basic_keys() {
        // Arrange: Create a terminal with nothing written and an encoder.
        let terminal = terminal_after_writing(b"");
        let mut encoder = KeyEncoder::new().unwrap();

        // Act: Convert the three keys.
        let ctrl_c = encoder.encode(&terminal, &key(Key::C, ctrl())).unwrap();
        let enter = encoder
            .encode(&terminal, &key(Key::Enter, Mods::NONE))
            .unwrap();
        let up = encoder
            .encode(&terminal, &key(Key::ArrowUp, Mods::NONE))
            .unwrap();

        // Assert: They become 0x03, \r, and \x1b[A respectively.
        assert_eq!(ctrl_c, b"\x03");
        assert_eq!(enter, b"\r");
        assert_eq!(up, b"\x1b[A");
    }

    // Summary: Shift+Tab is converted to ESC [ Z, and a key with text is converted to that text.
    #[test]
    fn key_encoder_converts_shift_tab_and_text() {
        // Arrange: Create a terminal and an encoder.
        let terminal = terminal_after_writing(b"");
        let mut encoder = KeyEncoder::new().unwrap();

        // Act: Convert Shift+Tab and the A key with the text a.
        let shift_tab = encoder
            .encode(
                &terminal,
                &key(
                    Key::Tab,
                    Mods {
                        shift: true,
                        ..Mods::NONE
                    },
                ),
            )
            .unwrap();
        let text = encoder
            .encode(
                &terminal,
                &KeyEvent {
                    key: Key::A,
                    mods: Mods::NONE,
                    text: Some("a".into()),
                    unshifted: Some('a'),
                },
            )
            .unwrap();

        // Assert: Shift+Tab becomes \x1b[Z, and the key with text becomes a.
        assert_eq!(shift_tab, b"\x1b[Z");
        assert_eq!(text, b"a");
    }

    // Summary: In the cursor-key application mode, the up arrow becomes ESC O A.
    #[test]
    fn key_encoder_follows_cursor_key_mode() {
        // Arrange: Create a terminal with the cursor-key application mode (DEC mode 1) enabled.
        let terminal = terminal_after_writing(b"\x1b[?1h");
        let mut encoder = KeyEncoder::new().unwrap();

        // Act: Convert the up arrow.
        let up = encoder
            .encode(&terminal, &key(Key::ArrowUp, Mods::NONE))
            .unwrap();

        // Assert: It becomes \x1bOA.
        assert_eq!(up, b"\x1bOA");
    }

    // Summary: Even with the same encoder, the terminal's modes are reflected on every conversion.
    #[test]
    fn key_encoder_reflects_mode_changes_between_calls() {
        // Arrange: Create an encoder and convert once with the terminal before the mode is changed.
        let mut terminal = terminal_after_writing(b"");
        let mut encoder = KeyEncoder::new().unwrap();
        let before = encoder
            .encode(&terminal, &key(Key::ArrowUp, Mods::NONE))
            .unwrap();

        // Act: Enable the mode and convert once more.
        terminal.write(b"\x1b[?1h");
        let after = encoder
            .encode(&terminal, &key(Key::ArrowUp, Mods::NONE))
            .unwrap();

        // Assert: The conversion result changes according to the mode.
        assert_eq!(before, b"\x1b[A");
        assert_eq!(after, b"\x1bOA");
    }

    // Summary: On a terminal with the kitty keyboard protocol enabled, Escape becomes CSI u.
    #[test]
    fn key_encoder_follows_kitty_keyboard_protocol() {
        // Arrange: Create a terminal with the kitty keyboard protocol's disambiguate (flag 1)
        // enabled.
        let terminal = terminal_after_writing(b"\x1b[>1u");
        let mut encoder = KeyEncoder::new().unwrap();

        // Act: Convert Escape.
        let escape = encoder
            .encode(&terminal, &key(Key::Escape, Mods::NONE))
            .unwrap();

        // Assert: It becomes \x1b[27u.
        assert_eq!(escape, b"\x1b[27u");
    }

    // Summary: An arrow with Alt is converted to a CSI with a modifier.
    #[test]
    fn key_encoder_passes_alt_modifier() {
        // Arrange: Create a terminal and an encoder.
        let terminal = terminal_after_writing(b"");
        let mut encoder = KeyEncoder::new().unwrap();

        // Act: Convert the up arrow with Alt.
        let output = encoder
            .encode(
                &terminal,
                &key(
                    Key::ArrowUp,
                    Mods {
                        alt: true,
                        ..Mods::NONE
                    },
                ),
            )
            .unwrap();

        // Assert: It becomes \x1b[1;3A, carrying the modifier value 3 (Alt).
        assert_eq!(output, b"\x1b[1;3A");
    }

    // Summary: When the text to type is passed with a Ctrl key, the legacy conversion returns the
    // sequence that libghostty-vt defines.
    #[test]
    fn key_encoder_converts_ctrl_keys_with_text() {
        // Arrange: Create a terminal and an encoder, and prepare pairs of a key, the text to type,
        // and the expected sequence.
        let terminal = terminal_after_writing(b"");
        let mut encoder = KeyEncoder::new().unwrap();
        let ctrl_shift = Mods {
            shift: true,
            ..ctrl()
        };
        let cases: [(Key, Mods, &str, char, &[u8]); 6] = [
            (Key::Minus, ctrl_shift, "_", '-', b"\x1f"),
            (Key::Digit6, ctrl_shift, "^", '6', b"\x1e"),
            (Key::BracketLeft, ctrl(), "[", '[', b"\x1b[91;5u"),
            (Key::Digit2, ctrl_shift, "@", '2', b"\x1b[64;5u"),
            (Key::I, ctrl(), "i", 'i', b"\x1b[105;5u"),
            (Key::M, ctrl(), "m", 'm', b"\x1b[109;5u"),
        ];

        for (key, mods, text, unshifted, expected) in cases {
            // Act: Convert with the text attached.
            let output = encoder
                .encode(
                    &terminal,
                    &KeyEvent {
                        key,
                        mods,
                        text: Some(text.into()),
                        unshifted: Some(unshifted),
                    },
                )
                .unwrap();

            // Assert: It is the expected sequence.
            assert_eq!(output, expected, "{key:?} {text:?}");
        }
    }

    fn mouse_size() -> MouseSize {
        MouseSize {
            screen_px: (800, 480),
            cell_px: (10, 20),
        }
    }

    fn mouse_event(action: MouseAction, button: Option<MouseButton>, x: f32, y: f32) -> MouseEvent {
        MouseEvent {
            action,
            button,
            mods: Mods::NONE,
            position_px: (x, y),
        }
    }

    fn press_left(x: f32, y: f32) -> MouseEvent {
        mouse_event(MouseAction::Press, Some(MouseButton::Left), x, y)
    }

    // Summary: On a terminal with mouse tracking disabled, a left click gives an empty byte
    // sequence.
    #[test]
    fn mouse_encoder_reports_nothing_when_tracking_is_off() {
        // Arrange: Create a terminal with tracking disabled and an encoder.
        let terminal = terminal_after_writing(b"");
        let mut encoder = MouseEncoder::new().unwrap();
        encoder.set_size(mouse_size());

        // Act: Left-click the top-left cell.
        let bytes = encoder.encode(&terminal, &press_left(0.0, 0.0)).unwrap();

        // Assert: The result is an empty byte sequence.
        assert!(bytes.is_empty());
    }

    // Summary: With tracking (1000) and the SGR format (1006) enabled, a left-button press is
    // reported in SGR.
    #[test]
    fn mouse_encoder_reports_sgr_press_in_top_left_cell() {
        // Arrange: Create a terminal with modes 1000 and 1006 enabled and an encoder.
        let terminal = terminal_after_writing(b"\x1b[?1000h\x1b[?1006h");
        let mut encoder = MouseEncoder::new().unwrap();
        encoder.set_size(mouse_size());

        // Act: Left-click the top-left cell and release.
        let press = encoder.encode(&terminal, &press_left(0.0, 0.0)).unwrap();
        let release = encoder
            .encode(
                &terminal,
                &mouse_event(MouseAction::Release, Some(MouseButton::Left), 0.0, 0.0),
            )
            .unwrap();

        // Assert: The press is \x1b[<0;1;1M and the release is \x1b[<0;1;1m.
        assert_eq!(press, b"\x1b[<0;1;1M");
        assert_eq!(release, b"\x1b[<0;1;1m");
    }

    // Summary: A pixel position is converted to a cell position by dividing by the cell size.
    #[test]
    fn mouse_encoder_converts_pixels_to_cells() {
        // Arrange: Create a terminal with modes 1000 and 1006 enabled and an encoder whose cells
        // are ten wide and twenty tall.
        let terminal = terminal_after_writing(b"\x1b[?1000h\x1b[?1006h");
        let mut encoder = MouseEncoder::new().unwrap();
        encoder.set_size(mouse_size());

        // Act: Left-click at a position 25px across and 45px down.
        let bytes = encoder.encode(&terminal, &press_left(25.0, 45.0)).unwrap();

        // Assert: It becomes SGR column 3 (1-based), row 3 (1-based).
        assert_eq!(bytes, b"\x1b[<0;3;3M");
    }

    // Summary: The wheel is reported as buttons 64 (up) and 65 (down).
    #[test]
    fn mouse_encoder_reports_wheel_buttons() {
        // Arrange: Create a terminal with modes 1000 and 1006 enabled and an encoder.
        let terminal = terminal_after_writing(b"\x1b[?1000h\x1b[?1006h");
        let mut encoder = MouseEncoder::new().unwrap();
        encoder.set_size(mouse_size());

        // Act: Turn the wheel up and down.
        let up = encoder
            .encode(
                &terminal,
                &mouse_event(MouseAction::Press, Some(MouseButton::WheelUp), 0.0, 0.0),
            )
            .unwrap();
        let down = encoder
            .encode(
                &terminal,
                &mouse_event(MouseAction::Press, Some(MouseButton::WheelDown), 0.0, 0.0),
            )
            .unwrap();

        // Assert: Up is 64 and down is 65.
        assert_eq!(up, b"\x1b[<64;1;1M");
        assert_eq!(down, b"\x1b[<65;1;1M");
    }

    // Summary: Movement is reported only when the cell changes.
    #[test]
    fn mouse_encoder_skips_motion_within_same_cell() {
        // Arrange: Create a terminal with any-event tracking (1003) and the SGR format enabled and
        // an encoder.
        let terminal = terminal_after_writing(b"\x1b[?1003h\x1b[?1006h");
        let mut encoder = MouseEncoder::new().unwrap();
        encoder.set_size(mouse_size());
        let motion = |x| mouse_event(MouseAction::Motion, None, x, 5.0);

        // Act: Move twice within the same cell and once to the next cell.
        let first = encoder.encode(&terminal, &motion(1.0)).unwrap();
        let same_cell = encoder.encode(&terminal, &motion(3.0)).unwrap();
        let next_cell = encoder.encode(&terminal, &motion(12.0)).unwrap();

        // Assert: The second move within the same cell is empty, and the first move and the move to
        // the next cell are reported.
        assert_eq!(first, b"\x1b[<35;1;1M");
        assert!(same_cell.is_empty());
        assert_eq!(next_cell, b"\x1b[<35;2;1M");
    }

    // Summary: Movement outside the area is reported only while a button is held.
    #[test]
    fn mouse_encoder_reports_outside_motion_only_while_button_is_pressed() {
        // Arrange: Create a terminal with any-event tracking and the SGR format enabled and an
        // encoder.
        let terminal = terminal_after_writing(b"\x1b[?1003h\x1b[?1006h");
        let mut encoder = MouseEncoder::new().unwrap();
        encoder.set_size(mouse_size());
        let outside = |button| mouse_event(MouseAction::Motion, button, -10.0, 45.0);

        // Act: Move outside the area without pressing, press and then move, and release and then
        // move again.
        let idle = encoder.encode(&terminal, &outside(None)).unwrap();
        encoder.encode(&terminal, &press_left(5.0, 5.0)).unwrap();
        let dragging = encoder
            .encode(&terminal, &outside(Some(MouseButton::Left)))
            .unwrap();
        encoder
            .encode(
                &terminal,
                &mouse_event(MouseAction::Release, Some(MouseButton::Left), 5.0, 5.0),
            )
            .unwrap();
        let released = encoder.encode(&terminal, &outside(None)).unwrap();

        // Assert: Only while held, it is reported as a button 0 move (32), at SGR
        // column 1 (1-based), row 3 (1-based).
        assert!(idle.is_empty());
        assert_eq!(dragging, b"\x1b[<32;1;3M");
        assert!(released.is_empty());
    }

    // Summary: Calling encode before set_size gives Err.
    #[test]
    fn mouse_encoder_requires_size() {
        // Arrange: Create an encoder whose size has not been set.
        let terminal = terminal_after_writing(b"\x1b[?1000h");
        let mut encoder = MouseEncoder::new().unwrap();

        // Act: Convert.
        let result = encoder.encode(&terminal, &press_left(0.0, 0.0));

        // Assert: The result is InvalidValue.
        assert_eq!(result, Err(Error::InvalidValue));
    }

    fn terminal_collecting_pty_output(setup: &[u8]) -> (Terminal, Arc<Mutex<Vec<u8>>>) {
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&output);
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        terminal
            .set_pty_responder(Box::new(move |data| {
                sink.lock().unwrap().extend_from_slice(data)
            }))
            .unwrap();
        terminal.write(setup);
        (terminal, output)
    }

    // Summary: When bracketed paste (2004) is enabled, a paste is wrapped in ESC [ 200 ~ and ESC [
    // 201 ~.
    #[test]
    fn paste_is_wrapped_when_bracketed_paste_is_enabled() {
        // Arrange: Create a terminal with mode 2004 enabled.
        let (mut terminal, output) = terminal_collecting_pty_output(b"\x1b[?2004h");

        // Act: Paste a string containing a line break.
        let outcome = terminal.paste("a\nb", false).unwrap();

        // Assert: The wrapped string flows to the responder.
        assert_eq!(outcome, PasteOutcome::Sent);
        assert_eq!(*output.lock().unwrap(), b"\x1b[200~a\nb\x1b[201~");
    }

    // Summary: A paste containing a line break is rejected and nothing flows when bracketed paste
    // is disabled.
    #[test]
    fn unsafe_paste_is_rejected_without_output() {
        // Arrange: Create a terminal with bracketed paste disabled.
        let (mut terminal, output) = terminal_collecting_pty_output(b"");

        // Act: Paste a string containing a line break.
        let outcome = terminal.paste("a\nb", false).unwrap();

        // Assert: The result is Rejected and nothing flows.
        assert_eq!(outcome, PasteOutcome::Rejected);
        assert!(output.lock().unwrap().is_empty());
    }

    // Summary: When allow_unsafe is true, a paste containing a line break also flows.
    #[test]
    fn unsafe_paste_is_sent_when_allowed() {
        // Arrange: Create a terminal with bracketed paste disabled.
        let (mut terminal, output) = terminal_collecting_pty_output(b"");

        // Act: Paste a string containing a line break with allow_unsafe set to true.
        let outcome = terminal.paste("a\nb", true).unwrap();

        // Assert: The line break is converted to CR and flows.
        assert_eq!(outcome, PasteOutcome::Sent);
        assert_eq!(*output.lock().unwrap(), b"a\rb");
    }

    // Summary: A paste with no line break flows without confirmation even when bracketed paste is
    // disabled.
    #[test]
    fn single_line_paste_is_sent_without_confirmation() {
        // Arrange: Create a terminal with bracketed paste disabled.
        let (mut terminal, output) = terminal_collecting_pty_output(b"");

        // Act: Paste a one-line Japanese string.
        let outcome = terminal.paste("こんにちは", false).unwrap();

        // Assert: It flows unchanged.
        assert_eq!(outcome, PasteOutcome::Sent);
        assert_eq!(*output.lock().unwrap(), "こんにちは".as_bytes());
    }

    // Summary: Pasting into a terminal with no responder gives Err.
    #[test]
    fn paste_without_responder_fails() {
        // Arrange: Create a terminal with no responder set.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Act: Paste.
        let result = terminal.paste("a", false);

        // Assert: The result is InvalidValue.
        assert_eq!(result, Err(Error::InvalidValue));
    }

    // Summary: A Frame after resize has the new column count and row count.
    #[test]
    fn resize_changes_frame_size() {
        // Arrange: Create a terminal of 80 columns by 24 rows and a RenderState.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();
        let mut state = RenderState::new().unwrap();

        // Act: Change it to 100 columns by 30 rows and read the Frame.
        terminal.resize(100, 30, 9, 17).unwrap();
        state.update(&terminal).unwrap();
        let frame = state.frame().unwrap();

        // Assert: The column count is 100 and the row count is 30.
        assert_eq!((frame.cols, frame.rows), (100, 30));
    }

    // Summary: A resize with a column count of 0 gives Err.
    #[test]
    fn resize_to_zero_is_rejected() {
        // Arrange: Create a terminal.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Act: Set the column count to 0.
        let result = terminal.resize(0, 24, 9, 17);

        // Assert: The result is Err.
        assert!(result.is_err());
    }

    // Summary: scroll_viewport moves the screen toward the past (negative) and toward the present
    // (positive).
    #[test]
    fn scroll_viewport_moves_visible_rows() {
        // Arrange: Write 100 lines to a five-row terminal (the last line has no line break).
        let mut terminal = Terminal::new(10, 5, &TEST_COLORS).unwrap();
        let lines: Vec<String> = (0..100).map(|n| format!("L{n}")).collect();
        terminal.write(lines.join("\r\n").as_bytes());
        let mut state = RenderState::new().unwrap();
        let top_row = |terminal: &Terminal, state: &mut RenderState| {
            state.update(terminal).unwrap();
            let frame = state.frame().unwrap();
            frame.cells[..3]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
        };
        let at_bottom = top_row(&terminal, &mut state);

        // Act: Move three rows toward the past and then three rows toward the present.
        terminal.scroll_viewport(-3);
        let scrolled_up = top_row(&terminal, &mut state);
        terminal.scroll_viewport(3);
        let scrolled_back = top_row(&terminal, &mut state);

        // Assert: The first row moves from L95 to L92 and returns to L95.
        assert_eq!(
            [
                at_bottom.as_str(),
                scrolled_up.as_str(),
                scrolled_back.as_str()
            ],
            ["L95", "L92", "L95"]
        );
    }

    // Summary: scroll_viewport_to_bottom returns a scrolled-back screen to the bottom.
    #[test]
    fn scroll_viewport_to_bottom_returns_to_active_area() {
        // Arrange: Write 100 lines to a five-row terminal and move ten rows toward the past.
        let mut terminal = Terminal::new(10, 5, &TEST_COLORS).unwrap();
        let lines: Vec<String> = (0..100).map(|n| format!("L{n}")).collect();
        terminal.write(lines.join("\r\n").as_bytes());
        let mut state = RenderState::new().unwrap();
        let top_row = |terminal: &Terminal, state: &mut RenderState| {
            state.update(terminal).unwrap();
            state.frame().unwrap().cells[..3]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
        };
        terminal.scroll_viewport(-10);
        let scrolled_up = top_row(&terminal, &mut state);

        // Act: Return to the bottom.
        terminal.scroll_viewport_to_bottom();
        let at_bottom = top_row(&terminal, &mut state);

        // Assert: The first row moves from L85 to L95.
        assert_eq!([scrolled_up.as_str(), at_bottom.as_str()], ["L85", "L95"]);
    }

    // Summary: input_state returns the alternate screen, mouse tracking, and alternate scroll
    // modes.
    #[test]
    fn input_state_reflects_terminal_modes() {
        // Arrange: Create a terminal with nothing written.
        let mut terminal = Terminal::new(80, 24, &TEST_COLORS).unwrap();

        // Act: Read the initial state.
        let initial = terminal.input_state().unwrap();

        // Assert: It is the primary screen, there is no tracking, and alternate scroll is enabled.
        assert_eq!(
            initial,
            InputState {
                alternate_screen: false,
                mouse_tracking: false,
                alternate_scroll: true
            }
        );

        // Act: Enter the alternate screen (1049), enable tracking (1000), and turn off alternate
        // scroll (1007).
        terminal.write(b"\x1b[?1049h\x1b[?1000h\x1b[?1007l");

        // Assert: All three change.
        assert_eq!(
            terminal.input_state().unwrap(),
            InputState {
                alternate_screen: true,
                mouse_tracking: true,
                alternate_scroll: false
            }
        );
    }

    // Summary: Every error prints an English message that starts with a lower-case letter and has
    // no trailing period.
    #[test]
    fn error_messages_are_in_english() {
        // Act: Print each kind of error.
        let messages = [
            Error::OutOfMemory,
            Error::InvalidValue,
            Error::OutOfSpace,
            Error::NoValue,
            Error::IoError,
            Error::LimitExceeded,
            Error::Rejected,
            Error::Unsupported,
            Error::InvalidUtf8,
            Error::Other(-7),
        ]
        .map(|error| error.to_string());

        // Assert: The messages are the expected English sentences.
        assert_eq!(
            messages,
            [
                "out of memory",
                "invalid argument value",
                "buffer too small",
                "no value",
                "I/O error",
                "limit exceeded",
                "rejected by the safety check",
                "not supported by this version of libghostty-vt",
                "the string read back is not valid UTF-8",
                "libghostty-vt returned an unknown error (-7)",
            ]
        );
    }
}
