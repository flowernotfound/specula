//! The file view (text display, editing, saving, find, and change detection).

use std::borrow::Cow;
use std::cell::Cell;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Action, App, Bounds, ContentMask, Context, CursorStyle, DispatchPhase, ElementInputHandler,
    EventEmitter, FocusHandle, HitboxBehavior, Hsla, InteractiveElement, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    Render, ScrollEvent, ShapedLine, SharedString, Styled, Subscription, Task, TextAlign, TextRun,
    UnderlineStyle, Window, actions, canvas, div, fill, point, px, size,
};
use highlight::{Document, Language, MAX_HIGHLIGHT_BYTES, Span};
use project::{ReadFileError, TextFile};
use unicode_width::UnicodeWidthChar;

use project::Position;
use ui::mono_font::{Metrics, font};
use ui::perf;
use ui::shared_actions::{
    Copy, Cut, DismissFind, FindInFile, FindNext, FindPrevious, Paste, Save, SelectAll,
    bind_search_option_keys,
};
use ui::theme::{Look, Theme};

mod conflict;
mod edit;
mod find;
mod history;
mod ime;
mod motion;
mod save;
mod texts;

use conflict::{Conflict, DiskChange, Fetched};
use edit::Deletion;
use history::History;
use ime::Marked;
use motion::Motion;
use motion::{Cursor, VerticalTarget};
use save::SaveError;
pub use save::report_save_error;
use texts::texts;
use ui::find_bar::FindBar;

pub(crate) const KEY_CONTEXT: &str = "FileView";

actions!(specula, [InsertNewline, InsertTab, Outdent, Undo, Redo]);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = specula, no_json)]
pub(crate) struct MoveCursor {
    pub motion: Motion,
    pub extend: bool,
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = specula, no_json)]
pub(crate) struct DeleteText {
    pub deletion: Deletion,
}

const DELETE_KEYS: [(&str, Deletion); 6] = [
    ("backspace", Deletion::Backward),
    ("delete", Deletion::Forward),
    ("alt-backspace", Deletion::WordBackward),
    ("alt-delete", Deletion::WordForward),
    ("cmd-backspace", Deletion::LineStart),
    ("cmd-delete", Deletion::LineEnd),
];

const CURSOR_KEYS: [(&str, &str, Motion); 14] = [
    ("left", "shift-left", Motion::Left),
    ("right", "shift-right", Motion::Right),
    ("up", "shift-up", Motion::Up),
    ("down", "shift-down", Motion::Down),
    ("alt-left", "shift-alt-left", Motion::WordLeft),
    ("alt-right", "shift-alt-right", Motion::WordRight),
    ("cmd-left", "shift-cmd-left", Motion::LineStart),
    ("home", "shift-home", Motion::LineStart),
    ("cmd-right", "shift-cmd-right", Motion::LineEnd),
    ("end", "shift-end", Motion::LineEnd),
    ("cmd-up", "shift-cmd-up", Motion::DocStart),
    ("cmd-down", "shift-cmd-down", Motion::DocEnd),
    ("pageup", "shift-pageup", Motion::PageUp),
    ("pagedown", "shift-pagedown", Motion::PageDown),
];

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-f", FindInFile, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-g", FindNext, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-g", FindPrevious, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", DismissFind, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", InsertNewline, Some(KEY_CONTEXT)),
        KeyBinding::new("tab", InsertTab, Some(KEY_CONTEXT)),
        KeyBinding::new("shift-tab", Outdent, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-s", Save, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-z", Undo, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-z", Redo, Some(KEY_CONTEXT)),
    ]);
    bind_search_option_keys(KEY_CONTEXT, cx);
    cx.bind_keys(DELETE_KEYS.into_iter().map(|(keystroke, deletion)| {
        KeyBinding::new(keystroke, DeleteText { deletion }, Some(KEY_CONTEXT))
    }));
    cx.bind_keys(
        CURSOR_KEYS
            .into_iter()
            .flat_map(|(key, extend_key, motion)| {
                [(key, false), (extend_key, true)].map(|(keystroke, extend)| {
                    KeyBinding::new(keystroke, MoveCursor { motion, extend }, Some(KEY_CONTEXT))
                })
            }),
    );
}

const MAX_LINE_CHARS: usize = 10_000;
const TAB_WIDTH: usize = 4;
const MIN_LINE_NUMBER_DIGITS: usize = 3;
const GUTTER_PADDING_PX: f32 = 8.0;
const TEXT_PADDING_PX: f32 = 8.0;
const CARET_WIDTH_PX: f32 = 2.0;
const CARET_MARGIN_COLUMNS: f32 = 3.0;
const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);
const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(40);

fn visible_text(line: &str) -> &str {
    line.char_indices()
        .nth(MAX_LINE_CHARS)
        .map_or(line, |(end, _)| &line[..end])
}

fn visible_line(file: &TextFile, index: usize) -> Cow<'_, str> {
    match file.line(index) {
        Cow::Borrowed(line) => Cow::Borrowed(visible_text(line)),
        Cow::Owned(mut line) => {
            line.truncate(visible_text(&line).len());
            Cow::Owned(line)
        }
    }
}

fn columns(c: char) -> usize {
    c.width().unwrap_or(0)
}

fn tab_fill(column: usize) -> usize {
    TAB_WIDTH - column % TAB_WIDTH
}

fn expand_tabs(text: &str) -> String {
    let mut expanded = String::with_capacity(text.len());
    let mut column = 0;
    for c in text.chars() {
        if c == '\t' {
            let fill = tab_fill(column);
            expanded.extend(std::iter::repeat_n(' ', fill));
            column += fill;
        } else {
            expanded.push(c);
            column += columns(c);
        }
    }
    expanded
}

struct DisplayCell {
    index: usize,
    char: char,
    display: usize,
    width: usize,
}

fn cells(text: &str) -> impl Iterator<Item = DisplayCell> + '_ {
    let (mut column, mut display) = (0, 0);
    text.char_indices().map(move |(index, char)| {
        let width = if char == '\t' {
            tab_fill(column)
        } else {
            char.len_utf8()
        };
        let cell = DisplayCell {
            index,
            char,
            display,
            width,
        };
        column += if char == '\t' { width } else { columns(char) };
        display += width;
        cell
    })
}

fn display_index(text: &str, source: usize) -> usize {
    let mut end = 0;
    for cell in cells(text) {
        if cell.index >= source {
            return cell.display;
        }
        end = cell.display + cell.width;
    }
    end
}

fn source_index(text: &str, display: usize) -> usize {
    for cell in cells(text) {
        if display <= cell.display {
            return cell.index;
        }
        if display < cell.display + cell.width {
            return if 2 * (display - cell.display) < cell.width {
                cell.index
            } else {
                cell.index + cell.char.len_utf8()
            };
        }
    }
    text.len()
}

#[derive(PartialEq)]
enum CharClass {
    Space,
    Word,
    Hiragana,
    Katakana,
    Han,
    Other,
}

fn char_class(c: char) -> CharClass {
    match c {
        '\u{3040}'..='\u{309F}' => CharClass::Hiragana,
        '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}' => {
            CharClass::Katakana
        }
        '\u{3005}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{20000}'..='\u{2FA1F}' => CharClass::Han,
        c if c.is_whitespace() => CharClass::Space,
        c if c.is_alphanumeric() || c == '_' => CharClass::Word,
        _ => CharClass::Other,
    }
}

fn word_range(line: &str, byte: usize) -> Range<usize> {
    let Some((index, target)) = line[byte..]
        .chars()
        .next()
        .map(|c| (byte, c))
        .or_else(|| line[..byte].char_indices().next_back())
    else {
        return byte..byte;
    };
    let class = char_class(target);
    let start = line[..index]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| char_class(c) == class)
        .last()
        .map_or(index, |(start, _)| start);
    let end = line[index..]
        .char_indices()
        .find(|&(_, c)| char_class(c) != class)
        .map_or(line.len(), |(offset, _)| index + offset);
    start..end
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Pos {
    line: usize,
    byte: usize,
}

fn snap_to_grapheme(file: &TextFile, pos: Pos) -> Pos {
    Pos {
        line: pos.line,
        byte: motion::surrounding_boundaries(&file.line(pos.line), pos.byte).0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Line,
}

struct Drag {
    unit: Unit,
    origin: (Pos, Pos),
    pointer: Point<Pixels>,
}

enum FileState {
    Loading,
    Loaded {
        file: TextFile,
        highlight: Option<Highlighted>,
    },
    Failed(FileFailure),
}

struct Highlighted {
    range: Range<usize>,
    /// Ascending and non-overlapping.
    spans: Vec<Span>,
}

/// A multiple of the screen's line count that sets the margin added above and below the visible
/// lines.
const HIGHLIGHT_MARGIN_SCREENS: usize = 1;
/// The value treated as the number of visible lines before drawing, when the screen height is not
/// yet known.
const FALLBACK_VISIBLE_LINES: usize = 100;

fn text_run(theme: &Theme, len: usize, look: Look) -> TextRun {
    let color = Hsla::from(look.color);
    TextRun {
        len,
        font: font(theme, look.bold, look.italic),
        color,
        background_color: None,
        underline: look.underline.then_some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    }
}

fn display_offsets(text: &str) -> Vec<usize> {
    let mut offsets = vec![0; text.len() + 1];
    let mut end = 0;
    for cell in cells(text) {
        for inner in 0..cell.char.len_utf8() {
            offsets[cell.index + inner] = cell.display;
        }
        end = cell.display + cell.width;
    }
    offsets[text.len()] = end;
    offsets
}

/// `line_start` is the byte position within the file of `text` (the line after truncation with
/// `visible_text`, before tab expansion). The total length of the returned `TextRun`s equals the
/// length of `expand_tabs(text)`.
fn text_runs(theme: &Theme, spans: &[Span], line_start: usize, text: &str) -> Vec<TextRun> {
    let plain = theme.syntax.plain();
    let line_end = line_start + text.len();
    let offsets = text.contains('\t').then(|| display_offsets(text));
    let display_len = offsets
        .as_ref()
        .map_or(text.len(), |offsets| offsets[text.len()]);
    let to_display = |source: usize| offsets.as_ref().map_or(source, |offsets| offsets[source]);
    let mut pieces: Vec<(usize, Look)> = Vec::new();
    let mut push = |len: usize, look: Look| match pieces.last_mut() {
        Some((last_len, last_look)) if *last_look == look => *last_len += len,
        _ => pieces.push((len, look)),
    };
    let mut cursor = 0;
    let first = spans.partition_point(|span| span.range.end <= line_start);
    for span in &spans[first..] {
        if span.range.start >= line_end {
            break;
        }
        let start = to_display(span.range.start.max(line_start) - line_start).max(cursor);
        let end = to_display(span.range.end.min(line_end) - line_start);
        if end <= start {
            continue;
        }
        if start > cursor {
            push(start - cursor, plain);
        }
        push(end - start, theme.syntax.look(span.style));
        cursor = end;
    }
    if cursor < display_len {
        push(display_len - cursor, plain);
    }
    pieces
        .into_iter()
        .map(|(len, look)| text_run(theme, len, look))
        .collect()
}

fn line_layout<'a>(
    theme: &Theme,
    spans: &[Span],
    file: &'a TextFile,
    index: usize,
) -> (Cow<'a, str>, String, Vec<TextRun>) {
    let text = visible_line(file, index);
    let runs = text_runs(theme, spans, file.line_start(index), &text);
    let display = expand_tabs(&text);
    (text, display, runs)
}

/// Underlines the `range` part of `runs` (whose total length is the display string's length).
fn underline_runs(runs: Vec<TextRun>, range: Range<usize>) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut start = 0;
    for run in runs {
        let end = start + run.len;
        let (from, to) = (range.start.max(start), range.end.min(end));
        if from >= to {
            out.push(run);
        } else {
            if from > start {
                out.push(TextRun {
                    len: from - start,
                    ..run.clone()
                });
            }
            out.push(TextRun {
                len: to - from,
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(run.color),
                    wavy: false,
                }),
                ..run.clone()
            });
            if to < end {
                out.push(TextRun {
                    len: end - to,
                    ..run
                });
            }
        }
        start = end;
    }
    out
}

/// `spans` after opening up `inserted` bytes at `offset` (a span that straddles it becomes two).
fn spans_with_gap(spans: &[Span], offset: usize, inserted: usize) -> Vec<Span> {
    let moved = |span: &Span, range: Range<usize>| Span {
        range,
        style: span.style,
    };
    spans
        .iter()
        .flat_map(|span| {
            let range = span.range.clone();
            if range.end <= offset {
                vec![moved(span, range)]
            } else if range.start >= offset {
                vec![moved(span, range.start + inserted..range.end + inserted)]
            } else {
                vec![
                    moved(span, range.start..offset),
                    moved(span, offset + inserted..range.end + inserted),
                ]
            }
        })
        .collect()
}

#[derive(Clone, Copy, Default)]
struct Geometry {
    bounds: Bounds<Pixels>,
    content_width: Pixels,
}

pub enum FileViewEvent {
    Pin,
    /// The vertical scroll position changed by a user action. Not emitted when moved synchronously.
    Scrolled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedPosition {
    /// The 0-based line of the cursor.
    pub line: usize,
    /// The byte position of the cursor within the line.
    pub byte: usize,
    /// The topmost visible line (fractional, 0-based).
    pub top_line: f32,
}

#[cfg(test)]
#[derive(Debug)]
struct PaintedLineNumber {
    line_index: usize,
    color: Hsla,
}

pub struct FileView {
    path: PathBuf,
    state: FileState,
    generation: u64,
    content: u64,
    deleted: bool,
    saved_disk: Option<TextFile>,
    saved_epoch: u64,
    conflict: Option<Conflict>,
    saving: bool,
    queued_saves: Vec<async_channel::Sender<Result<(), SaveError>>>,
    history: History,
    highlight_running: bool,
    highlight_requested: Option<Instant>,
    discard_running_highlight: bool,
    /// Holds the parse tree. `None` during parsing because it is handed to a background task.
    document: Option<Document>,
    highlighted_content: Option<u64>,
    marked: Option<Marked>,
    reload_pending: bool,
    swallow_enter: bool,
    metrics: Metrics,
    theme: Theme,
    scroll: Point<Pixels>,
    sync_writes: usize,
    cursor: Cursor,
    caret_visible: bool,
    blink: Option<Task<()>>,
    window_active: bool,
    _activation: Subscription,
    pending_reveal: Option<(Position, Option<usize>)>,
    pending_restore: Option<SavedPosition>,
    find: Option<FindBar>,
    pending_find: Option<Range<usize>>,
    drag: Option<Drag>,
    autoscroll: Option<Task<()>>,
    geometry: Rc<Cell<Geometry>>,
    #[cfg(test)]
    painted_line_numbers: std::cell::RefCell<Vec<PaintedLineNumber>>,
    focus_handle: FocusHandle,
}

impl EventEmitter<FileViewEvent> for FileView {}

/// Why a file is not shown. The screens turn it into a sentence when they draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileFailure {
    Binary,
    TooLarge,
    /// The file could not be read. The reason is the operating system's message.
    Unreadable(String),
}

impl FileFailure {
    fn of(error: &ReadFileError) -> FileFailure {
        match error {
            ReadFileError::Binary => FileFailure::Binary,
            ReadFileError::TooLarge { .. } => FileFailure::TooLarge,
            ReadFileError::Io(error) => FileFailure::Unreadable(error.to_string()),
        }
    }

    /// The sentence that says why the file is not shown, in the language of the screens.
    pub fn message(&self, cx: &App) -> String {
        let texts = texts(cx);
        match self {
            FileFailure::Binary => texts.binary.to_owned(),
            FileFailure::TooLarge => texts.too_large.to_owned(),
            FileFailure::Unreadable(reason) => (texts.cannot_read)(reason),
        }
    }
}

/// The detail of a notice that saving would overwrite files changed on disk.
pub fn conflict_save_detail(cx: &App) -> &'static str {
    texts(cx).conflict_save_detail
}

impl FileView {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> FileView {
        let mut view = FileView {
            path,
            state: FileState::Loading,
            generation: 0,
            content: 0,
            deleted: false,
            saved_disk: None,
            saved_epoch: 0,
            conflict: None,
            saving: false,
            queued_saves: Vec::new(),
            history: History::default(),
            highlight_running: false,
            highlight_requested: None,
            discard_running_highlight: false,
            document: None,
            highlighted_content: None,
            marked: None,
            reload_pending: false,
            swallow_enter: false,
            metrics: Metrics::measure(window.text_system(), Theme::of(cx)),
            theme: *Theme::of(cx),
            scroll: Point::default(),
            sync_writes: 0,
            cursor: Cursor::default(),
            caret_visible: true,
            blink: None,
            window_active: window.is_window_active(),
            _activation: cx.observe_window_activation(window, |view, window, cx| {
                view.set_window_active(window.is_window_active(), cx)
            }),
            pending_reveal: None,
            pending_restore: None,
            find: None,
            pending_find: None,
            drag: None,
            autoscroll: None,
            geometry: Rc::new(Cell::new(Geometry::default())),
            #[cfg(test)]
            painted_line_numbers: Default::default(),
            focus_handle: cx.focus_handle(),
        };
        view.reload(cx);
        view
    }

    /// A view that puts the cursor and the vertical scroll at `position` once the file is loaded,
    /// without scrolling to the cursor.
    pub fn restored(
        path: PathBuf,
        position: SavedPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FileView {
        let mut view = FileView::new(path, window, cx);
        view.pending_restore = Some(position);
        view
    }

    /// The current content stays visible until the new result arrives.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.start_reload(cx).detach();
    }

    fn start_reload(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.generation += 1;
        let generation = self.generation;
        let target = self.path.clone();
        let saved = self.saved_disk.clone();
        let known = self.conflict.as_ref().map(|conflict| conflict.disk.clone());
        let saved_epoch = self.saved_epoch;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    project::read_text_file(&target).map(|file| {
                        let change = DiskChange::compare(&file, saved.as_ref(), known.as_ref());
                        Fetched {
                            file,
                            change,
                            saved_epoch,
                        }
                    })
                })
                .await;
            this.update(cx, |view, cx| view.finish_load(generation, result, cx))
                .ok();
        })
    }

    /// After loading and drawing finish, shows that line in the vertical middle and selects it. If
    /// both `position.column` and `match_chars` (a character count) are present, selects that range
    /// instead of the whole line.
    pub fn reveal(
        &mut self,
        position: Position,
        match_chars: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.state, FileState::Failed(_)) {
            return;
        }
        self.pending_reveal = Some((position, match_chars));
        cx.notify();
    }

    fn apply_reveal(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some((position, match_chars)), Some(file)) = (self.pending_reveal, self.file()) else {
            return;
        };
        let bounds = self.geometry.get().bounds;
        if bounds.size.height <= px(0.0) {
            return;
        }
        let last =
            file.line_count() - usize::from(file.ends_with_newline() && file.line_count() > 1) - 1;
        let line = (position.line as usize - 1).min(last);
        let text = visible_line(file, line);
        let byte = position.column.map_or(0, |column| {
            text.char_indices()
                .nth(column as usize - 1)
                .map_or(text.len(), |(index, _)| index)
        });
        let display = expand_tabs(&text);
        let x = self
            .shape(window, &display)
            .x_for_index(display_index(&text, byte));
        let visible_width = bounds.size.width - self.text_left(file.line_count());
        let scroll_x = if x < visible_width {
            px(0.0)
        } else {
            x - visible_width / 2.0
        };
        let line_height = self.line_height();
        let scroll_y = line_height * line as f32 - (bounds.size.height - line_height) / 2.0;
        let (from, to) = match (position.column, match_chars) {
            (Some(_), Some(chars)) => (
                byte,
                text[byte..]
                    .char_indices()
                    .nth(chars)
                    .map_or(text.len(), |(index, _)| byte + index),
            ),
            _ => (0, file.line(line).len()),
        };
        self.place_cursor(Cursor::range(
            Pos { line, byte: from },
            Pos { line, byte: to },
        ));
        self.pending_reveal = None;
        let max_y = self.max_scroll().y;
        let before = self.scroll.y;
        self.scroll = point(scroll_x.max(px(0.0)), scroll_y.clamp(px(0.0), max_y));
        self.emit_scrolled_from(before, cx);
        window.request_animation_frame();
        cx.notify();
    }

    /// The position to save: the one still waiting for the file to load, or the current one.
    pub fn saved_position(&self) -> SavedPosition {
        self.pending_restore.unwrap_or_else(|| {
            let (line, byte) = self.cursor_pos();
            SavedPosition {
                line,
                byte,
                top_line: self.top_line(),
            }
        })
    }

    fn apply_restore(&mut self, cx: &mut Context<Self>) {
        let (Some(position), Some(file)) = (self.pending_restore.take(), self.file()) else {
            return;
        };
        let cursor = snap_to_grapheme(
            file,
            Pos {
                line: position.line.min(file.line_count() - 1),
                byte: position.byte,
            },
        );
        self.place_cursor(Cursor::range(cursor, cursor));
        let before = self.scroll.y;
        self.scroll.y =
            (self.line_height() * position.top_line).clamp(px(0.0), self.max_scroll().y);
        self.emit_scrolled_from(before, cx);
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Call after the file was moved to `path`. Keeps the unsaved edits, the cursor, the scroll
    /// position and the history.
    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let language_changed = Language::from_path(&path) != Language::from_path(&self.path);
        self.path = path;
        self.deleted = false;
        if language_changed {
            self.discard_running_highlight = self.highlight_running;
            self.document = None;
            self.highlighted_content = None;
            if let FileState::Loaded { highlight, .. } = &mut self.state {
                *highlight = None;
            }
        }
        self.reload(cx);
        cx.notify();
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    }

    /// A number that increases every time the content changes. It does not change with cursor
    /// movement.
    pub fn content_version(&self) -> u64 {
        self.content
    }

    pub fn title(&self, cx: &App) -> String {
        let name = self.file_name();
        if self.deleted {
            format!("{name}{}", texts(cx).deleted_suffix)
        } else {
            name
        }
    }

    fn finish_load(
        &mut self,
        generation: u64,
        result: Result<Fetched, ReadFileError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        if self.marked.is_some() {
            self.reload_pending = true;
            return;
        }
        match result {
            Ok(fetched) if self.history.is_dirty() && fetched.saved_epoch != self.saved_epoch => {
                self.reload(cx);
                return;
            }
            Ok(fetched) if self.history.is_dirty() => {
                self.deleted = false;
                self.apply_disk_change(fetched.file, fetched.change);
            }
            Ok(fetched) => self.show(fetched.file, cx),
            Err(ReadFileError::Io(error))
                if error.kind() == io::ErrorKind::NotFound
                    && matches!(self.state, FileState::Loaded { .. }) =>
            {
                self.deleted = true;
                self.conflict = None;
            }
            Err(_) if self.history.is_dirty() => {}
            Err(error) => {
                log::warn!("failed to open {}: {error}", self.path.display());
                self.deleted = false;
                self.saved_disk = None;
                self.conflict = None;
                self.pending_reveal = None;
                self.discard_find_results();
                self.history = History::default();
                self.state = FileState::Failed(FileFailure::of(&error));
            }
        }
        cx.notify();
    }

    fn show(&mut self, file: TextFile, cx: &mut Context<Self>) {
        self.deleted = false;
        self.conflict = None;
        self.saved_disk = Some(file.clone());
        self.saved_epoch += 1;
        if matches!(self.state, FileState::Loaded { .. }) {
            self.reload_as_step(file, cx);
            return;
        }
        self.history = History::default();
        self.content += 1;
        self.cursor = Cursor::default();
        self.state = FileState::Loaded {
            file,
            highlight: None,
        };
        self.highlighted_content = None;
        self.apply_restore(cx);
        self.schedule_highlight(cx);
        self.scroll.y = self.scroll.y.min(self.max_scroll().y);
        self.research_after_load(cx);
    }

    /// The byte ranges of the visible lines (`visible`) and of that range with a margin added above
    /// and below (`margin`).
    fn highlight_wanted(&self, file: &TextFile) -> (Range<usize>, Range<usize>) {
        let line_height = self.line_height();
        let height = self.geometry.get().bounds.size.height;
        let count = if height > px(0.0) {
            (height / line_height).ceil() as usize + 1
        } else {
            FALLBACK_VISIBLE_LINES
        };
        let lines = file.line_count();
        let first = ((self.scroll.y / line_height).floor().max(0.0) as usize).min(lines - 1);
        let last = (first + count).min(lines);
        let margin = count * HIGHLIGHT_MARGIN_SCREENS;
        let from = first.saturating_sub(margin);
        let to = (last + margin).min(lines);
        (
            file.line_start(first)..file.line_start(last),
            file.line_start(from)..file.line_start(to),
        )
    }

    /// Parsing runs one at a time, and if the document or the visible range changed by the time it
    /// finishes, it runs again. Parses only when the document changes, or when the visible lines
    /// move out of the colored range.
    fn schedule_highlight(&mut self, cx: &mut Context<Self>) {
        let Some(language) = Language::from_path(&self.path) else {
            return;
        };
        let too_large = matches!(
            &self.state,
            FileState::Loaded { file, .. } if file.len() > MAX_HIGHLIGHT_BYTES
        );
        if too_large {
            if let FileState::Loaded { highlight, .. } = &mut self.state {
                *highlight = None;
            }
            self.document = None;
            return;
        }
        let FileState::Loaded { file, highlight } = &self.state else {
            return;
        };
        let (visible, margin) = self.highlight_wanted(file);
        let covered = self.highlighted_content == Some(self.content)
            && highlight.as_ref().is_some_and(|highlighted| {
                highlighted.range.start <= visible.start && visible.end <= highlighted.range.end
            });
        if covered {
            return;
        }
        let file = file.clone();
        self.highlight_requested.get_or_insert_with(Instant::now);
        if self.highlight_running {
            return;
        }
        self.highlight_running = true;
        let content = self.content;
        let mut document = self
            .document
            .take()
            .unwrap_or_else(|| Document::new(language));
        cx.spawn(async move |this, cx| {
            let (document, highlighted) = cx
                .background_executor()
                .spawn(async move {
                    document.update(file.to_string());
                    let spans = document.spans(margin.clone());
                    (
                        document,
                        Highlighted {
                            range: margin,
                            spans,
                        },
                    )
                })
                .await;
            this.update(cx, |view, cx| {
                view.finish_highlight(content, document, highlighted, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_highlight(
        &mut self,
        content: u64,
        document: Document,
        highlighted: Highlighted,
        cx: &mut Context<Self>,
    ) {
        self.highlight_running = false;
        if std::mem::take(&mut self.discard_running_highlight) {
            self.schedule_highlight(cx);
            return;
        }
        self.document = Some(document);
        if content == self.content
            && let FileState::Loaded { file, highlight } = &mut self.state
        {
            if let Some(requested) = self.highlight_requested.take() {
                perf::emit(&perf::format_highlight(requested.elapsed(), file.len()));
            }
            *highlight = Some(highlighted);
            self.highlighted_content = Some(content);
            cx.notify();
        }
        self.schedule_highlight(cx);
    }

    fn file(&self) -> Option<&TextFile> {
        match &self.state {
            FileState::Loaded { file, .. } => Some(file),
            _ => None,
        }
    }

    /// The display string and colors of the line containing the text being converted. The underline
    /// goes on the text being converted.
    fn composing_layout<'a>(
        &self,
        file: &'a TextFile,
        index: usize,
    ) -> Option<(Cow<'a, str>, String, Vec<TextRun>)> {
        let combined = self.composing_text(index)?;
        let marked = self.marked.as_ref()?;
        let line_start = file.line_start(index);
        let byte = self
            .composing_line()?
            .1
            .min(visible_line(file, index).len());
        let line_end = line_start + file.line(index).len();
        let spans = self.spans();
        let first = spans.partition_point(|span| span.range.end <= line_start);
        let last = spans.partition_point(|span| span.range.start < line_end);
        let local = spans_with_gap(
            &spans[first..last.max(first)],
            line_start + byte,
            marked.text.len(),
        );
        let runs = text_runs(&self.theme, &local, line_start, &combined);
        let display = expand_tabs(&combined);
        let marked_range =
            display_index(&combined, byte)..display_index(&combined, byte + marked.text.len());
        Some((
            Cow::Owned(combined),
            display,
            underline_runs(runs, marked_range),
        ))
    }

    /// The text of the line containing the cursor, and the cursor's byte position within it. During
    /// a conversion, after the text being converted.
    fn caret_line_and_byte(&self, file: &TextFile) -> (String, usize) {
        let head = self.cursor.head;
        match (self.composing_text(head.line), &self.marked) {
            (Some(text), Some(marked)) => (text, head.byte + marked.text.len()),
            _ => (visible_line(file, head.line).into_owned(), head.byte),
        }
    }

    fn spans(&self) -> &[Span] {
        match &self.state {
            FileState::Loaded {
                highlight: Some(highlighted),
                ..
            } => &highlighted.spans,
            _ => &[],
        }
    }

    fn line_height(&self) -> Pixels {
        px(self.metrics.cell_height)
    }

    fn text_left(&self, line_count: usize) -> Pixels {
        let digits = line_count.to_string().len().max(MIN_LINE_NUMBER_DIGITS);
        px(digits as f32 * self.metrics.cell_width + 2.0 * GUTTER_PADDING_PX + TEXT_PADDING_PX)
    }

    fn text_bounds(&self, bounds: Bounds<Pixels>, line_count: usize) -> Bounds<Pixels> {
        Bounds::from_corners(
            point(bounds.left() + self.text_left(line_count), bounds.top()),
            bounds.bottom_right(),
        )
    }

    fn max_scroll(&self) -> Point<Pixels> {
        let Some(file) = self.file() else {
            return Point::default();
        };
        let geometry = self.geometry.get();
        let visible_width = geometry.bounds.size.width - self.text_left(file.line_count());
        point(
            (geometry.content_width - visible_width).max(px(0.0)),
            self.line_height() * (file.line_count() - 1) as f32,
        )
    }

    fn scroll_to(&mut self, target: Point<Pixels>, cx: &mut Context<Self>) {
        let max = self.max_scroll();
        let before = self.scroll.y;
        self.scroll = point(
            target.x.clamp(px(0.0), max.x),
            target.y.clamp(px(0.0), max.y),
        );
        self.emit_scrolled_from(before, cx);
        cx.notify();
    }

    fn emit_scrolled_from(&self, before: Pixels, cx: &mut Context<Self>) {
        if self.scroll.y != before {
            cx.emit(FileViewEvent::Scrolled);
        }
    }

    /// The topmost visible line (fractional; 0-based).
    pub fn top_line(&self) -> f32 {
        self.scroll.y / self.line_height()
    }

    /// Scrolls so that the top line is `line` (fractional; 0-based). Does not emit `Scrolled`.
    pub fn sync_scroll_to_line(&mut self, line: f32, cx: &mut Context<Self>) {
        self.sync_writes += 1;
        let max = self.max_scroll().y;
        self.scroll.y = (self.line_height() * line).clamp(px(0.0), max);
        cx.notify();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sync_writes(&self) -> usize {
        self.sync_writes
    }

    fn clamp_scroll_x(&mut self, window: &Window, cx: &mut Context<Self>) {
        let max = self.max_scroll().x;
        if self.scroll.x > max {
            self.scroll.x = max;
            window.request_animation_frame();
            cx.notify();
        }
    }

    fn scroll_by(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        self.scroll_to(self.scroll + delta, cx);
    }

    fn page_height(&self) -> Pixels {
        let height = self.geometry.get().bounds.size.height;
        let lines = (height / self.line_height()).floor().max(2.0) - 1.0;
        self.line_height() * lines
    }

    fn scroll_by_pages(&mut self, pages: f32, cx: &mut Context<Self>) {
        self.scroll_by(point(px(0.0), self.page_height() * pages), cx);
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(self.line_height());
        self.scroll_by(point(-delta.x, -delta.y), cx);
    }

    fn shape(&self, window: &Window, display: &str) -> ShapedLine {
        self.shape_with_runs(
            window,
            display,
            &[text_run(
                &self.theme,
                display.len(),
                self.theme.syntax.plain(),
            )],
        )
    }

    fn shape_with_runs(&self, window: &Window, display: &str, runs: &[TextRun]) -> ShapedLine {
        if display.is_empty() {
            return ShapedLine::default();
        }
        window.text_system().shape_line(
            SharedString::from(display.to_owned()),
            px(self.metrics.font_size),
            runs,
            None,
        )
    }

    fn x_of(&self, window: &Window, text: &str, byte: usize) -> Pixels {
        self.shape(window, &expand_tabs(text))
            .x_for_index(display_index(text, byte.min(text.len())))
    }

    /// `x` is the distance from the left edge of the line. Inside a grapheme, it snaps to the
    /// nearer boundary.
    fn byte_at_x(&self, window: &Window, text: &str, x: Pixels) -> usize {
        if x <= px(0.0) {
            return 0;
        }
        let display = expand_tabs(text);
        let shaped = self.shape(window, &display);
        let index = shaped.closest_index_for_x(x).min(display.len());
        let mut byte = source_index(text, index);
        if byte == text.len()
            && let Some(last) = motion::prev_grapheme(text, text.len())
        {
            let last_x = shaped.x_for_index(display_index(text, last));
            if x < (last_x + shaped.width()) / 2.0 {
                byte = last;
            }
        }
        let (before, after) = motion::surrounding_boundaries(text, byte);
        if before == after {
            return byte;
        }
        let distance = |byte: usize| (shaped.x_for_index(display_index(text, byte)) - x).abs();
        if distance(before) <= distance(after) {
            before
        } else {
            after
        }
    }

    fn position_at(&self, pointer: Point<Pixels>, window: &Window) -> Pos {
        let Some(file) = self.file() else {
            return Pos::default();
        };
        let bounds = self.geometry.get().bounds;
        let y = pointer.y - bounds.top() + self.scroll.y;
        let line = ((y / self.line_height()).floor().max(0.0) as usize).min(file.line_count() - 1);
        let text = visible_line(file, line);
        let x = pointer.x - bounds.left() - self.text_left(file.line_count()) + self.scroll.x;
        Pos {
            line,
            byte: self.byte_at_x(window, &text, x),
        }
    }

    fn unit_range(&self, unit: Unit, pos: Pos) -> (Pos, Pos) {
        let Some(file) = self.file() else {
            return (pos, pos);
        };
        let line = file.line(pos.line);
        let (start, end) = match unit {
            Unit::Char => (pos.byte, pos.byte),
            Unit::Word => {
                let range = word_range(&line, pos.byte);
                (range.start, range.end)
            }
            Unit::Line => (0, line.len()),
        };
        (
            Pos {
                line: pos.line,
                byte: start,
            },
            Pos {
                line: pos.line,
                byte: end,
            },
        )
    }

    /// Can be called during drawing. The caret restarts blinking from the shown state.
    fn place_cursor(&mut self, cursor: Cursor) {
        self.history.close();
        self.show_cursor(cursor);
    }

    fn show_cursor(&mut self, cursor: Cursor) {
        self.cursor = cursor;
        self.caret_visible = true;
        self.blink = None;
    }

    fn set_cursor(&mut self, cursor: Cursor, cx: &mut Context<Self>) {
        if !cursor.is_empty() {
            cx.emit(FileViewEvent::Pin);
        }
        self.place_cursor(cursor);
        cx.notify();
    }

    fn set_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.window_active = active;
        if !active {
            self.caret_visible = true;
            self.blink = None;
        }
        cx.notify();
    }

    fn caret_active(&self, window: &Window) -> bool {
        self.window_active && self.focus_handle.is_focused(window)
    }

    fn ensure_blinking(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.blink.is_some() || !self.caret_active(window) {
            return;
        }
        self.blink = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(CARET_BLINK_INTERVAL).await;
                let keep_going = this
                    .update_in(cx, |view, window, cx| view.blink_tick(window, cx))
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }
        }));
        window.request_animation_frame();
    }

    fn blink_tick(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let focused = self.caret_active(window);
        self.caret_visible = !focused || !self.caret_visible;
        if !focused {
            self.blink = None;
        }
        cx.notify();
        focused
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file().is_none() {
            return;
        }
        let pos = self.position_at(event.position, window);
        let (unit, origin) = if event.modifiers.shift {
            (Unit::Char, (self.cursor.anchor, self.cursor.anchor))
        } else {
            let unit = match event.click_count {
                1 => Unit::Char,
                2 => Unit::Word,
                _ => Unit::Line,
            };
            (unit, self.unit_range(unit, pos))
        };
        self.drag = Some(Drag {
            unit,
            origin,
            pointer: event.position,
        });
        self.update_drag(event.position, window, cx);
    }

    fn update_drag(&mut self, pointer: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        drag.pointer = pointer;
        let (unit, origin) = (drag.unit, drag.origin);
        let pos = self.position_at(pointer, window);
        let (start, end) = self.unit_range(unit, pos);
        let cursor = if start < origin.0 {
            Cursor::range(origin.1, start)
        } else {
            Cursor::range(origin.0, end)
        };
        self.set_cursor(cursor, cx);
        self.start_autoscroll_if_needed(window, cx);
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_none() {
            return;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            self.update_drag(event.position, window, cx);
        } else {
            self.end_drag(cx);
        }
    }

    fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_drag(event.position, window, cx);
        self.end_drag(cx);
    }

    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.autoscroll = None;
            cx.notify();
        }
    }

    fn autoscroll_direction(&self, pointer: Point<Pixels>) -> Point<Pixels> {
        let Some(file) = self.file() else {
            return Point::default();
        };
        let bounds = self.geometry.get().bounds;
        let step = self.line_height();
        let toward = |value: Pixels, low: Pixels, high: Pixels, can_go_low: bool| {
            if value < low && can_go_low {
                -step
            } else if value > high {
                step
            } else {
                px(0.0)
            }
        };
        point(
            toward(
                pointer.x,
                bounds.left() + self.text_left(file.line_count()),
                bounds.right(),
                self.scroll.x > px(0.0),
            ),
            toward(pointer.y, bounds.top(), bounds.bottom(), true),
        )
    }

    fn start_autoscroll_if_needed(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else {
            return;
        };
        if self.autoscroll.is_some() || self.autoscroll_direction(drag.pointer) == Point::default()
        {
            return;
        }
        self.autoscroll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSCROLL_INTERVAL).await;
                let keep_going = this
                    .update_in(cx, |view, window, cx| view.autoscroll_tick(window, cx))
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }
        }));
    }

    fn autoscroll_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pointer) = self.drag.as_ref().map(|drag| drag.pointer) else {
            self.autoscroll = None;
            return false;
        };
        let direction = self.autoscroll_direction(pointer);
        if direction == Point::default() {
            self.autoscroll = None;
            return false;
        }
        self.scroll_by(direction, cx);
        self.update_drag(pointer, window, cx);
        true
    }

    fn selected_text(&self) -> Option<String> {
        let file = self.file()?;
        let (start, end) = self.cursor.selection()?;
        let offset = |pos: Pos| file.line_start(pos.line) + pos.byte;
        file.slice(offset(start)..offset(end)).map(Cow::into_owned)
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file() else {
            return;
        };
        let last = file.line_count() - 1;
        let end = Pos {
            line: last,
            byte: file.len() - file.line_start(last),
        };
        self.set_cursor(Cursor::range(Pos::default(), end), cx);
    }

    fn move_cursor(
        &mut self,
        motion: Motion,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.file() else {
            return;
        };
        let cursor = self.cursor;
        let (head, goal_x) = match motion {
            Motion::Left | Motion::Right if !extend && !cursor.is_empty() => {
                let (start, end) = cursor.ordered();
                (if motion == Motion::Left { start } else { end }, None)
            }
            Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => {
                let page = (self.page_height() / self.line_height()).round().max(1.0) as isize;
                let lines = match motion {
                    Motion::Up => -1,
                    Motion::Down => 1,
                    Motion::PageUp => -page,
                    _ => page,
                };
                let from = visible_line(file, cursor.head.line);
                let goal = cursor
                    .goal_x
                    .unwrap_or_else(|| self.x_of(window, &from, cursor.head.byte));
                match motion::vertical_target(file, cursor.head.line, lines) {
                    VerticalTarget::Edge(pos) => (pos, Some(goal)),
                    VerticalTarget::Line(line) => {
                        let text = visible_line(file, line);
                        let byte = self.byte_at_x(window, &text, goal);
                        (Pos { line, byte }, Some(goal))
                    }
                }
            }
            _ => (motion::horizontal(file, cursor.head, motion), None),
        };
        let anchor = if extend { cursor.anchor } else { head };
        self.set_cursor(
            Cursor {
                anchor,
                head,
                goal_x,
            },
            cx,
        );
        if matches!(motion, Motion::PageUp | Motion::PageDown) {
            let direction = if motion == Motion::PageUp { -1.0 } else { 1.0 };
            self.scroll_by_pages(direction, cx);
        }
        self.scroll_cursor_into_view(window, cx);
    }

    fn scroll_cursor_into_view(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(file) = self.file() else {
            return;
        };
        let bounds = self.geometry.get().bounds;
        let head = self.cursor.head;
        let line_height = self.line_height();
        let top = line_height * head.line as f32;
        let y = motion::scroll_to_show(top, top + line_height, self.scroll.y, bounds.size.height);
        let visible_width = bounds.size.width - self.text_left(file.line_count());
        let (caret_text, caret_byte) = self.caret_line_and_byte(file);
        let caret_x = self.x_of(window, &caret_text, caret_byte);
        let margin = px(CARET_MARGIN_COLUMNS * self.metrics.cell_width);
        let caret_right = caret_x + px(CARET_WIDTH_PX);
        let x = if caret_x < self.scroll.x {
            (caret_x - margin).max(px(0.0))
        } else if caret_right > self.scroll.x + visible_width {
            caret_right + margin - visible_width
        } else {
            self.scroll.x
        };
        let max_y = self.max_scroll().y;
        let before = self.scroll.y;
        self.scroll = point(x, y.clamp(px(0.0), max_y));
        self.emit_scrolled_from(before, cx);
        cx.notify();
    }

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        window.paint_quad(fill(bounds, self.theme.surface.base));
        let Some(file) = self.file() else {
            return;
        };
        let line_height = self.line_height();
        let text_left = self.text_left(file.line_count());
        let first = (self.scroll.y / line_height).floor().max(0.0) as usize;
        let top = bounds.top() - (self.scroll.y - line_height * first as f32);
        let count = (bounds.size.height / line_height).ceil() as usize + 1;
        let text_bounds = self.text_bounds(bounds, file.line_count());
        let find = self.find.as_ref().filter(|find| find.open);
        let current_match = find.and_then(|find| find.current_range());
        let selection = self.cursor.selection().filter(|&(start, end)| {
            start.line != end.line
                || current_match.as_ref().is_none_or(|range| {
                    let base = file.line_start(start.line);
                    *range != (base + start.byte..base + end.byte)
                })
        });
        let highlighted_line = self.cursor.is_empty().then_some(self.cursor.head.line);
        #[cfg(test)]
        self.painted_line_numbers.borrow_mut().clear();
        let caret = self.caret_visible && self.caret_active(window) && self.marked.is_none();
        let mut content_width = px(0.0);
        let digits = file
            .line_count()
            .to_string()
            .len()
            .max(MIN_LINE_NUMBER_DIGITS);
        let gutter_right = bounds.left()
            + px(digits as f32 * self.metrics.cell_width + 2.0 * GUTTER_PADDING_PX)
            - px(GUTTER_PADDING_PX);
        for index in first..(first + count).min(file.line_count()) {
            let y = top + line_height * (index - first) as f32;
            if highlighted_line == Some(index) {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left(), y),
                            size(bounds.size.width, line_height),
                        ),
                        self.theme.selection.cursor_line,
                    ));
                });
            }
            let (text, display, runs) = self
                .composing_layout(file, index)
                .unwrap_or_else(|| line_layout(&self.theme, self.spans(), file, index));
            let text = &*text;
            let shaped = self.shape_with_runs(window, &display, &runs);
            content_width = content_width.max(shaped.width());
            let caret_x = (index == self.cursor.head.line && self.cursor.head.byte <= text.len())
                .then(|| shaped.x_for_index(display_index(text, self.cursor.head.byte)));
            if let Some(x) = caret_x {
                content_width = content_width.max(x + px(CARET_WIDTH_PX));
            }
            let origin = point(bounds.left() + text_left - self.scroll.x, y);
            window.with_content_mask(
                Some(ContentMask {
                    bounds: text_bounds,
                }),
                |window| {
                    if let Some(find) = find {
                        let line_start = file.line_start(index);
                        let line_end = line_start + file.line(index).len();
                        for rect in find::match_rects(
                            &self.theme,
                            text,
                            find.line_matches(line_start, line_end),
                        ) {
                            let x0 = shaped.x_for_index(rect.display.start);
                            let x1 = shaped.x_for_index(rect.display.end);
                            window.paint_quad(fill(
                                Bounds::new(
                                    origin + point(x0, px(0.0)),
                                    size(x1 - x0, line_height),
                                ),
                                rect.color,
                            ));
                        }
                    }
                    if let Some((start, end)) = selection
                        && (start.line..=end.line).contains(&index)
                    {
                        let from = if index == start.line { start.byte } else { 0 };
                        let to = if index == end.line {
                            end.byte
                        } else {
                            text.len()
                        };
                        let x0 = shaped.x_for_index(display_index(text, from.min(text.len())));
                        let mut x1 = shaped.x_for_index(display_index(text, to.min(text.len())));
                        if index < end.line {
                            x1 += px(self.metrics.cell_width);
                        }
                        if x1 > x0 {
                            window.paint_quad(fill(
                                Bounds::new(
                                    origin + point(x0, px(0.0)),
                                    size(x1 - x0, line_height),
                                ),
                                self.theme.selection.text,
                            ));
                        }
                    }
                    if let Err(error) =
                        shaped.paint(origin, line_height, TextAlign::Left, None, window, cx)
                    {
                        log::warn!("failed to paint text: {error}");
                    }
                    if caret && let Some(x) = caret_x {
                        window.paint_quad(fill(
                            Bounds::new(
                                origin + point(x, px(0.0)),
                                size(px(CARET_WIDTH_PX), line_height),
                            ),
                            self.theme.text.primary,
                        ));
                    }
                },
            );
            let number = (index + 1).to_string();
            let number_color = if index == self.cursor.head.line {
                self.theme.text.primary
            } else {
                self.theme.text.muted
            };
            let number_run = TextRun {
                len: number.len(),
                font: font(&self.theme, false, false),
                color: Hsla::from(number_color),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            #[cfg(test)]
            self.painted_line_numbers
                .borrow_mut()
                .push(PaintedLineNumber {
                    line_index: index,
                    color: number_run.color,
                });
            let number_line = window.text_system().shape_line(
                SharedString::from(number),
                px(self.metrics.font_size),
                &[number_run],
                None,
            );
            let number_origin = point(gutter_right - number_line.width(), y);
            if let Err(error) = number_line.paint(
                number_origin,
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            ) {
                log::warn!("failed to paint line numbers: {error}");
            }
        }
        self.geometry.set(Geometry {
            bounds,
            content_width,
        });
    }

    pub fn failure(&self) -> Option<&FileFailure> {
        match &self.state {
            FileState::Failed(failure) => Some(failure),
            _ => None,
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.file().is_some()
    }

    #[cfg(test)]
    pub(crate) fn highlighted_range(&self) -> Option<Range<usize>> {
        match &self.state {
            FileState::Loaded { highlight, .. } => highlight
                .as_ref()
                .map(|highlighted| highlighted.range.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn highlight_spans(&self) -> Option<&[Span]> {
        match &self.state {
            FileState::Loaded { highlight, .. } => highlight
                .as_ref()
                .map(|highlighted| highlighted.spans.as_slice()),
            _ => None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn line_runs(&self, line: usize) -> Vec<TextRun> {
        line_layout(&self.theme, self.spans(), self.file().unwrap(), line).2
    }

    /// The number of times a reload has started (including the first load).
    #[cfg(any(test, feature = "test-support"))]
    pub fn reload_count(&self) -> u64 {
        self.generation
    }

    /// The document's current content, including unsaved edits. `None` while loading and on
    /// failure.
    pub fn text(&self) -> Option<String> {
        self.file().map(ToString::to_string)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn scroll(&self) -> Point<Pixels> {
        self.scroll
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn viewport(&self) -> (Bounds<Pixels>, Pixels) {
        (self.geometry.get().bounds, self.line_height())
    }

    #[cfg(test)]
    pub(crate) fn is_autoscrolling(&self) -> bool {
        self.autoscroll.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn selected(&self) -> Option<String> {
        self.selected_text()
    }

    #[cfg(test)]
    pub(crate) fn anchor_pos(&self) -> (usize, usize) {
        (self.cursor.anchor.line, self.cursor.anchor.byte)
    }

    #[cfg(test)]
    pub(crate) fn marked_text(&self) -> Option<&str> {
        self.marked.as_ref().map(|marked| marked.text.as_str())
    }

    #[cfg(test)]
    pub(crate) fn line_display(&self, line: usize) -> (String, Vec<TextRun>) {
        let file = self.file().unwrap();
        let (_, display, runs) = self
            .composing_layout(file, line)
            .unwrap_or_else(|| line_layout(&self.theme, self.spans(), file, line));
        (display, runs)
    }

    /// The 0-based line of the cursor and its byte position within the line.
    pub fn cursor_pos(&self) -> (usize, usize) {
        (self.cursor.head.line, self.cursor.head.byte)
    }

    #[cfg(test)]
    pub(crate) fn caret_visible(&self) -> bool {
        self.caret_visible
    }

    #[cfg(test)]
    pub(crate) fn caret_shown(&self, window: &Window) -> bool {
        self.caret_visible && self.caret_active(window)
    }

    #[cfg(test)]
    pub(crate) fn text_area(&self) -> (Pixels, Pixels) {
        let file = self.file().unwrap();
        let width = self.geometry.get().bounds.size.width - self.text_left(file.line_count());
        (width, px(self.metrics.cell_width))
    }

    #[cfg(test)]
    pub(crate) fn caret_x(&self, window: &Window) -> Pixels {
        let (text, byte) = self.caret_line_and_byte(self.file().unwrap());
        self.x_of(window, &text, byte)
    }

    #[cfg(test)]
    pub(crate) fn is_blinking(&self) -> bool {
        self.blink.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn selection_span(&self) -> Option<(usize, std::ops::Range<usize>)> {
        let (start, end) = self.cursor.selection()?;
        (start.line == end.line).then_some((start.line, start.byte..end.byte))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn point_of(&self, line: usize, byte: usize, window: &Window) -> Point<Pixels> {
        let file = self.file().unwrap();
        let bounds = self.geometry.get().bounds;
        let text = visible_line(file, line);
        let display = expand_tabs(&text);
        let x = self
            .shape(window, &display)
            .x_for_index(display_index(&text, byte));
        point(
            bounds.left() + self.text_left(file.line_count()) - self.scroll.x + x + px(1.0),
            bounds.top() + self.line_height() * line as f32 - self.scroll.y + px(2.0),
        )
    }
}

impl Render for FileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme = *Theme::of(cx);
        let root = div()
            .size_full()
            .debug_selector(|| "file-view".into())
            .bg(self.theme.surface.base)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Copy, window, cx| {
                if this.selected_text().is_some() || this.focus_handle.is_focused(window) {
                    this.copy(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Cut, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.cut(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save_with_report(window, cx)))
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.undo(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Redo, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.redo(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Paste, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.paste_clipboard(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &InsertNewline, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.insert_newline(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &InsertTab, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.indent(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Outdent, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.outdent(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, action: &DeleteText, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.delete(action.deletion, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &FindInFile, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, window, cx| {
                if this.find_open() {
                    this.step_find(true, cx);
                } else {
                    this.open_find(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, window, cx| {
                if this.find_open() {
                    this.step_find(false, cx);
                } else {
                    this.open_find(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DismissFind, window, cx| {
                if this.find_open() {
                    this.close_find(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, action: &MoveCursor, window, cx| {
                if this.focus_handle.is_focused(window) && this.marked.is_none() {
                    this.move_cursor(action.motion, action.extend, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_scroll(
                cx.listener(|this, event: &ScrollEvent, _, cx| this.handle_scroll(event, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.handle_mouse_down(event, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.handle_mouse_move(event, window, cx)
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.handle_mouse_up(event, window, cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.handle_mouse_up(event, window, cx)
                }),
            );
        match &self.state {
            FileState::Loading => root,
            FileState::Failed(failure) => root
                .p_4()
                .text_color(self.theme.text.muted)
                .child(failure.message(cx)),
            FileState::Loaded { .. } => {
                let view = cx.entity();
                let focus_handle = self.focus_handle.clone();
                let conflict_bar = self.render_conflict_bar(cx);
                let find_bar = self.render_find_bar(window, cx);
                let text_view = view.clone();
                let document = div().relative().flex_1().w_full().min_h(px(0.0)).child(
                    canvas(
                        move |bounds, window, cx| {
                            let view = text_view.read(cx);
                            let line_count = view.file().map_or(0, |file| file.line_count());
                            window.insert_hitbox(
                                view.text_bounds(bounds, line_count),
                                HitboxBehavior::Normal,
                            )
                        },
                        move |bounds, text_hitbox, window, cx| {
                            window.set_cursor_style(CursorStyle::IBeam, &text_hitbox);
                            window.handle_input(
                                &focus_handle,
                                ElementInputHandler::new(bounds, view.clone()),
                                cx,
                            );
                            view.update(cx, |view, cx| {
                                view.paint(bounds, window, cx);
                                view.schedule_highlight(cx);
                                view.clamp_scroll_x(window, cx);
                                view.apply_reveal(window, cx);
                                view.apply_find_focus(window, cx);
                                view.ensure_blinking(window, cx);
                            });
                            let drag_view = view.clone();
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Bubble
                                        && !bounds.contains(&event.position)
                                    {
                                        drag_view.update(cx, |view, cx| {
                                            view.handle_mouse_move(event, window, cx)
                                        });
                                    }
                                },
                            );
                        },
                    )
                    .size_full(),
                );
                root.flex()
                    .flex_col()
                    .children(conflict_bar)
                    .child(document.children(find_bar))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::atomic::Ordering;

    use gpui::{
        AppContext, Entity, EntityInputHandler, InputHandler, Modifiers, ScrollDelta,
        TestAppContext, TouchPhase, VisualTestContext,
    };
    use tempfile::TempDir;
    use ui::text_input::TextInput;

    use highlight::Style;

    use super::*;
    use ui::find_bar::FindState;
    use ui::test_support::{
        advance, advance_frame, assert_eventually, assert_eventually_in, clipboard_text, draw,
        set_clipboard,
    };
    use ui::theme::Color;

    const LINE_HEIGHT: f32 = 17.0;

    fn highlighted_spans(language: Language, text: &str) -> Vec<Span> {
        let mut document = Document::new(language);
        document.update(text.to_owned());
        document.spans(0..text.len())
    }

    // Summary: A tab character becomes spaces up to the next multiple-of-four position.
    #[test]
    fn tabs_expand_to_next_multiple_of_four() {
        // Act & Assert: The number of spaces varies by position.
        assert_eq!(expand_tabs("\t"), "    ");
        assert_eq!(expand_tabs("a\tb"), "a   b");
        assert_eq!(expand_tabs("abcd\te"), "abcd    e");
        assert_eq!(expand_tabs("abc\td"), "abc d");
        assert_eq!(expand_tabs("日\tx"), "日  x");

        // Assert: Original byte positions map to display positions, and display positions map back
        // to the original positions.
        assert_eq!(display_index("a\tb", 0), 0);
        assert_eq!(display_index("a\tb", 1), 1);
        assert_eq!(display_index("a\tb", 2), 4);
        assert_eq!(display_index("a\tb", 3), 5);
        assert_eq!(source_index("a\tb", 1), 1);
        assert_eq!(source_index("a\tb", 4), 2);
        assert_eq!(source_index("a\tb", 5), 3);
        assert_eq!(source_index("あ\tb", 3), 3);

        // Assert: In the middle of a tab's spaces, it snaps to the nearer tab edge.
        assert_eq!(source_index("a\tb", 2), 1);
        assert_eq!(source_index("a\tb", 3), 2);
    }

    // Summary: A line displays up to its first `MAX_LINE_CHARS` characters.
    #[test]
    fn visible_text_is_cut_at_10000_chars() {
        // Arrange: Build a line of exactly 10,000 characters and a Japanese line with one character
        // more.
        let exact = "a".repeat(10_000);
        let over = "あ".repeat(10_001);

        // Act & Assert: The exact one stays as is, and the longer one is cut to 10,000 characters
        // (counted in characters, not bytes).
        assert_eq!(visible_text(&exact).len(), 10_000);
        assert_eq!(visible_text(&over), "あ".repeat(10_000));
    }

    // Summary: A word range extends over a run of characters of the same kind (alphanumerics and
    // underscore, blanks, symbols).
    #[test]
    fn word_range_follows_character_class() {
        // Act & Assert: The range is decided inside a word, on a blank, on a symbol, at a line end,
        // and on an empty line.
        let line = "foo_bar  += baz";
        assert_eq!(word_range(line, 5), 0..7);
        assert_eq!(word_range(line, 7), 7..9);
        assert_eq!(word_range(line, 9), 9..11);
        assert_eq!(word_range(line, 15), 12..15);
        assert_eq!(word_range("", 0), 0..0);
    }

    // Summary: The spans covering a line are split into `TextRun`s with the spans' colors and
    // `TextRun`s with the default color in between.
    #[test]
    fn text_runs_split_a_line_at_span_boundaries() {
        // Arrange: The line starts at byte 100 (0-based), and there are keyword and string spans.
        let spans = [
            span(100..103, Style::Keyword),
            span(108..111, Style::String),
        ];

        // Act: Build the `TextRun`s for the line `let x = "a"`.
        let runs = text_runs(&Theme::DUSK, &spans, 100, "let x = \"a\"");

        // Assert: The lengths and colors are set in the order keyword, default, string.
        assert_eq!(
            summary(&runs),
            [
                (3, color(Theme::DUSK.syntax.keyword)),
                (5, color(Theme::DUSK.syntax.variable)),
                (3, color(Theme::DUSK.syntax.string)),
            ]
        );
    }

    // Summary: A line with no span becomes one `TextRun` with the default color over the whole
    // line.
    #[test]
    fn text_runs_without_spans_are_one_plain_run() {
        // Act & Assert: A line with no spans, and a line with only a span that ends on the previous
        // line, each get one default color.
        assert_eq!(
            summary(&text_runs(&Theme::DUSK, &[], 0, "abc")),
            [(3, color(Theme::DUSK.syntax.variable))]
        );
        assert_eq!(
            summary(&text_runs(
                &Theme::DUSK,
                &[span(0..10, Style::Keyword)],
                10,
                "abc"
            )),
            [(3, color(Theme::DUSK.syntax.variable))]
        );
    }

    // Summary: A span across lines is cut at the line's range.
    #[test]
    fn text_runs_clip_spans_that_cross_lines() {
        // Arrange: There is a comment span that continues from the previous line into the next.
        let spans = [span(95..108, Style::Comment)];

        // Act & Assert: For a 10-byte line starting at byte 100 (0-based), the first 8 bytes get
        // the comment color.
        assert_eq!(
            summary(&text_runs(&Theme::DUSK, &spans, 100, "abcdefghij")),
            [
                (8, color(Theme::DUSK.syntax.comment)),
                (2, color(Theme::DUSK.syntax.variable))
            ]
        );
    }

    // Summary: On a line containing a tab, the color ranges still match the positions after tab
    // expansion, keeping the original positions.
    #[test]
    fn text_runs_follow_tab_expansion() {
        // Arrange: There is a keyword span on `fn` in a line that starts with a tab.
        let text = "\tfn a";
        let spans = [span(101..103, Style::Keyword)];

        // Act: Build the `TextRun`s treating the line as starting at byte 100 (0-based).
        let runs = text_runs(&Theme::DUSK, &spans, 100, text);

        // Assert: In the expanded "    fn a", the first four columns are default, the next 2 bytes are
        // the keyword, and the rest is default.
        assert_eq!(
            summary(&runs),
            [
                (4, color(Theme::DUSK.syntax.variable)),
                (2, color(Theme::DUSK.syntax.keyword)),
                (2, color(Theme::DUSK.syntax.variable)),
            ]
        );
        assert_eq!(
            runs.iter().map(|run| run.len).sum::<usize>(),
            expand_tabs(text).len()
        );
    }

    // Summary: Even for a span containing a tab in the middle of a column, the color ranges match
    // the positions after expansion, and the total length matches the expanded length.
    #[test]
    fn text_runs_cover_tabs_inside_a_span_and_wide_chars() {
        // Arrange: There is a comment span that includes a tab after a hiragana character.
        let text = "あ\tb";
        let spans = [span(0..4, Style::Comment)];

        // Act: Build the `TextRun`s.
        let runs = text_runs(&Theme::DUSK, &spans, 0, text);

        // Assert: The hiragana character is 3 bytes and the tab is two columns wide (after the
        // width-2 hiragana character), so the comment is 5 bytes and the default is 1 byte.
        assert_eq!(expand_tabs(text), "あ  b");
        assert_eq!(
            summary(&runs),
            [
                (5, color(Theme::DUSK.syntax.comment)),
                (1, color(Theme::DUSK.syntax.variable))
            ]
        );
        assert_eq!(
            runs.iter().map(|run| run.len).sum::<usize>(),
            expand_tabs(text).len()
        );
    }

    // Summary: On a line cut after 10,000 characters, no `TextRun` is produced for a span beyond
    // the cut.
    #[test]
    fn text_runs_stop_at_the_visible_cut() {
        // Arrange: A Japanese line of 10,001 characters has a span covering all of it and a span
        // only beyond the cut.
        let line = "あ".repeat(10_001);
        let text = visible_text(&line);
        let spans = [
            span(0..line.len(), Style::String),
            span(line.len() - 3..line.len(), Style::Keyword),
        ];

        // Act: Build the `TextRun`s for the cut line.
        let runs = text_runs(&Theme::DUSK, &spans, 0, text);

        // Assert: There is only one string-colored `TextRun`, whose length is the whole cut line.
        assert_eq!(text.len(), 30_000);
        assert_eq!(summary(&runs), [(30_000, color(Theme::DUSK.syntax.string))]);
    }

    // Summary: The `TextRun` for each style gets the theme's syntax color and the bold, italic, and
    // underline settings.
    #[test]
    fn text_runs_follow_the_theme_syntax() {
        // Arrange: Build a table of each style's expected syntax slot and decorations (bold,
        // italic, underline).
        let syntax = Theme::DUSK.syntax;
        let table = [
            (Style::Keyword, syntax.keyword, false, false, false),
            (Style::String, syntax.string, false, false, false),
            (Style::Comment, syntax.comment, false, true, false),
            (Style::Function, syntax.function, false, false, false),
            (Style::Type, syntax.type_name, false, false, false),
            (Style::Constant, syntax.constant, false, false, false),
            (Style::Number, syntax.constant, false, false, false),
            (Style::Property, syntax.property, false, false, false),
            (Style::Variable, syntax.variable, false, false, false),
            (Style::Operator, syntax.operator, false, false, false),
            (Style::Punctuation, syntax.operator, false, false, false),
            (Style::Heading, syntax.function, true, false, false),
            (Style::Emphasis, syntax.variable, false, true, false),
            (Style::Strong, syntax.variable, true, false, false),
            (Style::Code, syntax.string, false, false, false),
            (Style::Link, syntax.property, false, false, true),
        ];
        for (style, expected, bold, italic, underline) in table {
            // Act & Assert: The style's `TextRun` has the color and decorations from the table.
            let run = text_run(&Theme::DUSK, 1, syntax.look(style));
            assert_eq!(run.color, color(expected), "{style:?}");
            assert_eq!(run.font, font(&Theme::DUSK, bold, italic), "{style:?}");
            assert_eq!(run.underline.is_some(), underline, "{style:?}");
        }
    }

    fn open_view<'a>(
        cx: &'a mut TestAppContext,
        content: &[u8],
    ) -> (TempDir, Entity<FileView>, &'a mut VisualTestContext) {
        open_named(cx, "sample.txt", content)
    }

    fn open_named<'a>(
        cx: &'a mut TestAppContext,
        name: &str,
        content: &[u8],
    ) -> (TempDir, Entity<FileView>, &'a mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::write(&path, content).unwrap();
        open_path(cx, dir, path)
    }

    // Summary: A restored position is reported as the one to save while the file is not loaded, and
    // once loaded in a file that got shorter, the cursor is on the last line and on a character
    // boundary, and the scroll is limited to the end.
    #[gpui::test]
    fn a_restored_position_is_kept_until_loaded_and_fits_the_file(cx: &mut TestAppContext) {
        // Arrange: A file of two lines, and a position past its end.
        let (_dir, view, cx) = open_view(cx, "one\n日本".as_bytes());
        let path = view.read_with(cx, |view, _| view.path().to_path_buf());
        let position = SavedPosition {
            line: 9,
            byte: 4,
            top_line: 5.0,
        };

        // Act: Give the position to a new view of the file.
        let restored =
            cx.update(|window, cx| cx.new(|cx| FileView::restored(path, position, window, cx)));
        let waiting = restored.read_with(cx, |view, _| view.saved_position());

        // Assert: It is what would be saved.
        assert_eq!(waiting, position);

        // Act: Let the file load.
        assert_eventually_in(&restored, cx, "the file did not load", FileView::is_loaded);

        // Assert: The cursor is after the first character of the last line, and the top line is the
        // last one.
        restored.read_with(cx, |view, _| {
            assert_eq!(view.cursor_pos(), (1, 3));
            assert_eq!(view.top_line(), 1.0);
        });
    }

    // Summary: A restored position stays the one to save when the load fails, and is applied when a
    // later load succeeds.
    #[gpui::test]
    fn a_restored_position_outlives_a_failed_load(cx: &mut TestAppContext) {
        // Arrange: A file containing NUL.
        let (_dir, view, cx) = open_view(cx, "one".as_bytes());
        let path = view.read_with(cx, |view, _| view.path().to_path_buf());
        fs::write(&path, b"abc\0def").unwrap();
        let position = SavedPosition {
            line: 2,
            byte: 1,
            top_line: 1.0,
        };

        // Act: Restore a view of the file at the position, and let the load fail.
        let restored = cx.update(|window, cx| {
            cx.new(|cx| FileView::restored(path.clone(), position, window, cx))
        });
        assert_eventually_in(&restored, cx, "the load did not fail", |view| {
            view.failure().is_some()
        });

        // Assert: The position is still the one to save.
        restored.read_with(cx, |view, _| assert_eq!(view.saved_position(), position));

        // Act: Rewrite the file into readable content and reload.
        fs::write(&path, numbered_lines(10)).unwrap();
        reload(&restored, cx);
        assert_eventually_in(&restored, cx, "the file did not load", FileView::is_loaded);

        // Assert: The cursor and the top line are at the position.
        restored.read_with(cx, |view, _| {
            assert_eq!(view.cursor_pos(), (2, 1));
            assert_eq!(view.top_line(), 1.0);
        });
    }

    fn wait_for_spans(view: &Entity<FileView>, cx: &mut VisualTestContext) {
        assert_eventually_in(view, cx, "the highlighting did not finish", |view| {
            view.highlight_spans().is_some()
        });
    }

    fn span(range: Range<usize>, style: Style) -> Span {
        Span { range, style }
    }

    fn summary(runs: &[TextRun]) -> Vec<(usize, Hsla)> {
        runs.iter().map(|run| (run.len, run.color)).collect()
    }

    fn color(color: Color) -> Hsla {
        Hsla::from(color)
    }

    fn open_path(
        cx: &mut TestAppContext,
        dir: TempDir,
        path: PathBuf,
    ) -> (TempDir, Entity<FileView>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(ui::test_support::install_defaults);
        cx.update(|cx| {
            ui::shared_actions::bind_keys(cx);
            ui::text_input::bind_keys(cx);
            ui::find_bar::bind_keys(cx);
            bind_keys(cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| FileView::new(path, window, cx));
        let focus_handle = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus_handle, cx));
        view.update(cx, |view, cx| view.set_window_active(true, cx));
        assert_eventually_in(&view, cx, "the load did not finish", |view| {
            !matches!(view.state, FileState::Loading)
        });
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        draw(cx);
        (dir, view, cx)
    }

    fn numbered_lines(count: usize) -> String {
        (0..count).map(|index| format!("line {index}\n")).collect()
    }

    fn wheel(cx: &mut VisualTestContext, delta: ScrollDelta) {
        cx.simulate_event(ScrollEvent {
            position: point(px(300.0), px(300.0)),
            delta,
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        draw(cx);
    }

    fn scroll_of(view: &Entity<FileView>, cx: &VisualTestContext) -> (f32, f32) {
        let scroll = view.read_with(cx, |view, _| view.scroll());
        (f32::from(scroll.x), f32::from(scroll.y))
    }

    fn point_of(
        view: &Entity<FileView>,
        cx: &mut VisualTestContext,
        line: usize,
        byte: usize,
    ) -> Point<Pixels> {
        cx.update(|window, cx| view.read(cx).point_of(line, byte, window))
    }

    fn selected(view: &Entity<FileView>, cx: &VisualTestContext) -> Option<String> {
        view.read_with(cx, |view, _| view.selected())
    }

    fn click_n(cx: &mut VisualTestContext, position: Point<Pixels>, click_count: usize) {
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count,
        });
    }

    fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    }

    // Summary: The wheel scrolls vertically and horizontally, and does not move past the ends.
    #[gpui::test]
    fn wheel_scrolls_both_axes_within_limits(cx: &mut TestAppContext) {
        // Arrange: Open a file with 100 lines of 400 characters.
        let content = format!("{}\n", "x".repeat(400)).repeat(100);
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act: Turn the wheel three lines down and 40px right.
        wheel(cx, ScrollDelta::Lines(point(0.0, -3.0)));
        wheel(cx, ScrollDelta::Pixels(point(px(-40.0), px(0.0))));

        // Assert: It moved vertically by three times `LINE_HEIGHT` and horizontally by 40px.
        assert_eq!(scroll_of(&view, cx), (40.0, 3.0 * LINE_HEIGHT));

        // Act: Turn it far in the opposite direction.
        wheel(cx, ScrollDelta::Pixels(point(px(500.0), px(5000.0))));

        // Assert: It stops at the top-left end.
        assert_eq!(scroll_of(&view, cx), (0.0, 0.0));

        // Act: Turn it far down.
        wheel(cx, ScrollDelta::Pixels(point(px(0.0), px(-100000.0))));

        // Assert: It stops where the last line (the empty line at `y` = 100) reaches the top edge.
        assert_eq!(scroll_of(&view, cx).1, 100.0 * LINE_HEIGHT);

        // Act: Turn it far to the right.
        wheel(cx, ScrollDelta::Pixels(point(px(-100000.0), px(0.0))));

        // Assert: Only the last empty line is visible, so it cannot move horizontally.
        assert_eq!(scroll_of(&view, cx).0, 0.0);

        // Act: Return to the top, and turn it far to the right.
        wheel(cx, ScrollDelta::Pixels(point(px(0.0), px(100000.0))));
        wheel(cx, ScrollDelta::Pixels(point(px(-100000.0), px(0.0))));

        // Assert: It stops at the width of 400 characters minus the display width.
        let (x, _) = scroll_of(&view, cx);
        assert!(x > 2_000.0 && x < 400.0 * 9.0, "x = {x}");
    }

    // Summary: It can scroll horizontally up to the width of the longest visible line.
    #[gpui::test]
    fn horizontal_scroll_stops_at_widest_visible_line(cx: &mut TestAppContext) {
        // Arrange: Open a file with a very long line at the start.
        let content = format!("{}\nshort\n", "x".repeat(400));
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act: Turn it far to the right.
        wheel(cx, ScrollDelta::Pixels(point(px(-100000.0), px(0.0))));

        // Assert: It moves and stops at the width of 400 characters minus the display width (more
        // than 2,000px and less than the width of 400 characters).
        let (x, _) = scroll_of(&view, cx);
        assert!(x > 2_000.0 && x < 400.0 * 9.0, "x = {x}");
    }

    fn cursor_of(view: &Entity<FileView>, cx: &VisualTestContext) -> (usize, usize) {
        view.read_with(cx, |view, _| view.cursor_pos())
    }

    fn pin_counter(
        view: &Entity<FileView>,
        cx: &mut VisualTestContext,
    ) -> (Rc<Cell<usize>>, gpui::Subscription) {
        let pins = Rc::new(Cell::new(0));
        let counter = pins.clone();
        let subscription = cx.update(|_, cx| {
            cx.subscribe(view, move |_, event: &FileViewEvent, _| {
                if matches!(event, FileViewEvent::Pin) {
                    counter.set(counter.get() + 1)
                }
            })
        });
        (pins, subscription)
    }

    // Summary: Clicking puts the cursor at that position, and it blinks while focused.
    #[gpui::test]
    fn click_places_the_caret_and_it_blinks(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\nthird\n");

        // Act: Click after "sec" on line 2 (1-based).
        let target = point_of(&view, cx, 1, 3);
        cx.simulate_click(target, Modifiers::none());
        draw(cx);

        // Assert: The cursor is at byte 3 (0-based) of line 2 (1-based), and it is shown and
        // blinking.
        assert_eq!(cursor_of(&view, cx), (1, 3));
        assert!(view.read_with(cx, |view, _| view.caret_visible() && view.is_blinking()));

        // Act: Advance time by the blink interval.
        advance(cx, CARET_BLINK_INTERVAL);

        // Assert: The cursor disappears.
        assert!(!view.read_with(cx, |view, _| view.caret_visible()));

        // Act: Advance time by the interval once more.
        advance(cx, CARET_BLINK_INTERVAL);

        // Assert: The cursor is shown again.
        assert!(view.read_with(cx, |view, _| view.caret_visible()));
    }

    // Summary: Right after the cursor moves it is shown even if it was in the hidden phase, and
    // blinking restarts for one period from the move.
    #[gpui::test]
    fn moving_the_cursor_shows_the_caret_and_restarts_the_blink(cx: &mut TestAppContext) {
        // Arrange: Put the cursor in the hidden state.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\n");
        advance(cx, CARET_BLINK_INTERVAL);
        assert!(!view.read_with(cx, |view, _| view.caret_visible()));

        // Act: Move it right.
        cx.simulate_keystrokes("right");
        draw(cx);

        // Assert: The cursor is shown.
        assert!(view.read_with(cx, |view, _| view.caret_visible()));

        // Act: Advance half the blink period, then move it right.
        cx.executor().advance_clock(CARET_BLINK_INTERVAL / 2);
        cx.run_until_parked();
        cx.simulate_keystrokes("right");
        draw(cx);

        // Assert: Even after three quarters of the period has passed since the move, it stays
        // shown.
        cx.executor().advance_clock(CARET_BLINK_INTERVAL * 3 / 4);
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.caret_visible()));

        // Act: Advance the remaining quarter.
        cx.executor().advance_clock(CARET_BLINK_INTERVAL / 4);
        cx.run_until_parked();

        // Assert: One full period has passed since the move, so it disappears.
        assert!(!view.read_with(cx, |view, _| view.caret_visible()));
    }

    // Summary: While the window is inactive, blinking stops and the cursor is not drawn, and it
    // resumes when the window becomes active again.
    #[gpui::test]
    fn blinking_stops_while_the_window_is_inactive_and_resumes(cx: &mut TestAppContext) {
        // Arrange: From the blinking state, make the window inactive.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\n");
        assert!(view.read_with(cx, |view, _| view.is_blinking()));
        view.update(cx, |view, cx| view.set_window_active(false, cx));
        draw(cx);

        // Act: Advance time by the blink interval.
        advance(cx, CARET_BLINK_INTERVAL);

        // Assert: Blinking has stopped and the cursor is not drawn.
        assert!(!view.read_with(cx, |view, _| view.is_blinking()));
        assert!(!cx.update(|window, cx| view.read(cx).caret_shown(window)));

        // Act: Make the window active again and draw.
        view.update(cx, |view, cx| view.set_window_active(true, cx));
        draw(cx);

        // Assert: Blinking resumes and the cursor is drawn.
        assert!(view.read_with(cx, |view, _| view.is_blinking()));
        assert!(cx.update(|window, cx| view.read(cx).caret_shown(window)));
    }

    // Summary: Blinking stops when focus is lost and resumes when it returns.
    #[gpui::test]
    fn blinking_stops_without_focus_and_resumes_with_it(cx: &mut TestAppContext) {
        // Arrange: From the blinking state, remove focus.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\n");
        assert!(view.read_with(cx, |view, _| view.is_blinking()));
        cx.update(|window, cx| window.blur(cx));

        // Act: Advance time by the blink interval.
        advance(cx, CARET_BLINK_INTERVAL);

        // Assert: Blinking has stopped.
        assert!(!view.read_with(cx, |view, _| view.is_blinking()));

        // Act: Restore focus and draw.
        let focus_handle = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus_handle, cx));
        draw(cx);

        // Assert: Blinking has resumed.
        assert!(view.read_with(cx, |view, _| view.is_blinking()));
    }

    // Summary: Left and right arrows move by one character, Option plus left and right by a word,
    // and Cmd plus left and right, Home, and End to the line start and end.
    #[gpui::test]
    fn horizontal_keys_move_by_grapheme_word_and_line(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file that includes an indented line.
        let (_dir, view, cx) = open_view(cx, b"foo bar_baz\n    indented x\nlast\n");

        // Act & Assert: Press the keys one at a time and check the cursor position each time.
        let steps: [(&str, (usize, usize)); 14] = [
            ("right right", (0, 2)),
            ("left", (0, 1)),
            ("alt-right", (0, 3)),
            ("alt-right", (0, 11)),
            ("alt-left", (0, 4)),
            ("end", (0, 11)),
            ("home", (0, 0)),
            ("right", (0, 1)),
            ("cmd-right", (0, 11)),
            ("right", (1, 0)),
            ("end home", (1, 4)),
            ("home", (1, 0)),
            ("cmd-left", (1, 4)),
            ("left left left left left", (0, 11)),
        ];
        for (keys, expected) in steps {
            cx.simulate_keystrokes(keys);
            assert_eq!(cursor_of(&view, cx), expected, "{keys}");
        }
    }

    // Summary: Up and down arrows move one line, Cmd plus up and down go to the document start and
    // end, and PageUp and PageDown move by one screen.
    #[gpui::test]
    fn vertical_keys_move_by_line_page_and_document(cx: &mut TestAppContext) {
        // Arrange: Open a 200-line file.
        let (_dir, view, cx) = open_view(cx, numbered_lines(200).as_bytes());

        // Act & Assert: Down advances one line, and up goes back.
        cx.simulate_keystrokes("down down");
        assert_eq!(cursor_of(&view, cx), (2, 0));
        cx.simulate_keystrokes("up");
        assert_eq!(cursor_of(&view, cx), (1, 0));

        // Act & Assert: PageDown advances one screen with one line overlapping (600px is 35 lines,
        // so 34 lines), and PageUp goes back.
        cx.simulate_keystrokes("pagedown");
        assert_eq!(cursor_of(&view, cx), (35, 0));
        cx.simulate_keystrokes("pageup");
        assert_eq!(cursor_of(&view, cx), (1, 0));

        // Act & Assert: Cmd plus down goes to the start of the last (empty) line, and Cmd plus up
        // goes to the document start.
        cx.simulate_keystrokes("cmd-down");
        assert_eq!(cursor_of(&view, cx), (200, 0));
        cx.simulate_keystrokes("cmd-up");
        assert_eq!(cursor_of(&view, cx), (0, 0));

        // Act & Assert: Up at the start stays at the start, and down at the end stays at the end.
        cx.simulate_keystrokes("up");
        assert_eq!(cursor_of(&view, cx), (0, 0));
        cx.simulate_keystrokes("cmd-down down");
        assert_eq!(cursor_of(&view, cx), (200, 0));
    }

    // Summary: Adding Shift extends the range, and left and right with a range move to the range's
    // edge.
    #[gpui::test]
    fn shift_extends_and_arrows_collapse_to_the_range_edge(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file and put the cursor at byte 1 (0-based) of
        // line 1 (1-based).
        let (_dir, view, cx) = open_view(cx, b"hello world\nsecond\nthird\n");
        cx.simulate_keystrokes("right");

        // Act: Press Shift plus right three times.
        cx.simulate_keystrokes("shift-right shift-right shift-right");

        // Assert: "ell" is selected, and the cursor is at the right edge of the range.
        assert_eq!(selected(&view, cx).as_deref(), Some("ell"));
        assert_eq!(cursor_of(&view, cx), (0, 4));

        // Act: Press left.
        cx.simulate_keystrokes("left");

        // Assert: The range is gone, and the cursor is at the left edge of the range.
        assert_eq!(selected(&view, cx), None);
        assert_eq!(cursor_of(&view, cx), (0, 1));

        // Act: Press Shift plus right twice, then right.
        cx.simulate_keystrokes("shift-right shift-right right");

        // Assert: The range is gone, and the cursor is at the right edge of the range.
        assert_eq!(selected(&view, cx), None);
        assert_eq!(cursor_of(&view, cx), (0, 3));

        // Act: Press Shift plus down and Shift plus Option plus right.
        cx.simulate_keystrokes("shift-down shift-alt-right");

        // Assert: The range from byte 3 (0-based) to the end of the word on line 2 (1-based) is
        // selected.
        assert_eq!(selected(&view, cx).as_deref(), Some("lo world\nsecond"));

        // Act: Press Cmd plus A.
        cx.simulate_keystrokes("cmd-a");

        // Assert: Everything is selected, and the cursor is at the document end.
        assert_eq!(
            selected(&view, cx).as_deref(),
            Some("hello world\nsecond\nthird\n")
        );
        assert_eq!(cursor_of(&view, cx), (3, 0));
    }

    // Summary: Up and down keep the x where the move began, and return to the original column after
    // passing through a short line.
    #[gpui::test]
    fn vertical_motion_keeps_the_starting_column_through_short_lines(cx: &mut TestAppContext) {
        // Arrange: Open a file with a long line, a short line, and a long line, and click
        // byte 10 (0-based) of line 1 (1-based).
        let content = format!("{}\nbbb\n{}\n", "a".repeat(20), "c".repeat(20));
        let (_dir, view, cx) = open_view(cx, content.as_bytes());
        let target = point_of(&view, cx, 0, 10);
        cx.simulate_click(target, Modifiers::none());

        // Act: Press down.
        cx.simulate_keystrokes("down");

        // Assert: On the short line, it stops at the line end.
        assert_eq!(cursor_of(&view, cx), (1, 3));

        // Act: Press down once more.
        cx.simulate_keystrokes("down");

        // Assert: On line 3 (1-based), it returns to the original byte 10 (0-based).
        assert_eq!(cursor_of(&view, cx), (2, 10));

        // Act: Press up twice.
        cx.simulate_keystrokes("up up");

        // Assert: It returns to byte 10 (0-based) of line 1 (1-based).
        assert_eq!(cursor_of(&view, cx), (0, 10));

        // Act: Press down to enter the short line, change the column with left, then press down.
        cx.simulate_keystrokes("down left down");

        // Assert: The kept column is discarded, and it moves to byte 2 (0-based) of
        // line 3 (1-based).
        assert_eq!(cursor_of(&view, cx), (2, 2));
    }

    // Summary: When the cursor leaves the screen, it scrolls by the minimum amount to bring it into
    // view.
    #[gpui::test]
    fn cursor_moves_scroll_only_as_far_as_needed(cx: &mut TestAppContext) {
        // Arrange: Open a 200-line file and advance the cursor to line 35 (1-based), the last line
        // on the screen.
        let (_dir, view, cx) = open_view(cx, numbered_lines(200).as_bytes());
        for _ in 0..34 {
            cx.simulate_keystrokes("down");
        }

        // Assert: It fits on the screen, so it has not scrolled.
        assert_eq!(cursor_of(&view, cx), (34, 0));
        assert_eq!(scroll_of(&view, cx).1, 0.0);

        // Act: Press down to enter a line that is only partly visible.
        cx.simulate_keystrokes("down");

        // Assert: It moves by the amount that aligns that line's bottom edge with the screen's
        // bottom edge.
        assert_eq!(scroll_of(&view, cx).1, 36.0 * LINE_HEIGHT - 600.0);

        // Act: Press down one more line.
        cx.simulate_keystrokes("down");

        // Assert: It moves by one line.
        assert_eq!(scroll_of(&view, cx).1, 37.0 * LINE_HEIGHT - 600.0);

        // Act: Press up within the visible range.
        cx.simulate_keystrokes("up");

        // Assert: The scroll does not move.
        assert_eq!(scroll_of(&view, cx).1, 37.0 * LINE_HEIGHT - 600.0);

        // Act: Return to the start with Cmd plus up.
        cx.simulate_keystrokes("cmd-up");

        // Assert: The scroll returns to the top.
        assert_eq!(scroll_of(&view, cx).1, 0.0);

        // Act: Press PageDown.
        cx.simulate_keystrokes("pagedown");

        // Assert: It scrolls by a screen, and the cursor is at the same position on the screen.
        assert_eq!(scroll_of(&view, cx).1, 34.0 * LINE_HEIGHT);
        assert_eq!(cursor_of(&view, cx), (34, 0));

        // Act: Press PageUp.
        cx.simulate_keystrokes("pageup");

        // Assert: The scroll returns to the top.
        assert_eq!(scroll_of(&view, cx).1, 0.0);
    }

    // Summary: When the cursor appears past the right of a line, it scrolls horizontally leaving a
    // margin of three columns, and returns to 0 when back at the line start.
    #[gpui::test]
    fn cursor_moves_scroll_horizontally_with_a_margin(cx: &mut TestAppContext) {
        // Arrange: Open a file with a 400-character line.
        let content = format!("{}\nshort\n", "x".repeat(400));
        let (_dir, view, cx) = open_view(cx, content.as_bytes());
        assert_eq!(scroll_of(&view, cx).0, 0.0);

        // Act: Move right one character at a time until it scrolls horizontally.
        for _ in 0..400 {
            cx.simulate_keystrokes("right");
            if scroll_of(&view, cx).0 > 0.0 {
                break;
            }
        }

        // Assert: The cursor's right edge plus a three-column width lands at the right edge of the
        // display.
        let (visible_width, cell) = view.read_with(cx, |view, _| view.text_area());
        let caret_x = cx.update(|window, cx| view.read(cx).caret_x(window));
        let expected = f32::from(caret_x) + 2.0 + 3.0 * f32::from(cell) - f32::from(visible_width);
        let (scroll_x, _) = scroll_of(&view, cx);
        assert!((scroll_x - expected).abs() < 0.1, "{scroll_x} {expected}");

        // Act: Move to the line start.
        cx.simulate_keystrokes("home");
        draw(cx);

        // Assert: It returns to the left edge.
        assert_eq!(scroll_of(&view, cx).0, 0.0);
    }

    // Summary: A combining character and a ZWJ emoji are crossed in one move, and the x after a tab
    // matches the drawn spaces.
    #[gpui::test]
    fn cursor_never_lands_inside_a_grapheme_and_follows_tab_width(cx: &mut TestAppContext) {
        // Arrange: Open a file with lines of a kana plus a combining dakuten, a ZWJ emoji, and
        // spaces as wide as a tab.
        let content =
            "\u{304b}\u{3099}x\n\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}b\na\tb\na   b\n";
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act & Assert: It moves to after the combining character (6 bytes) and to after the emoji
        // (18 bytes).
        cx.simulate_keystrokes("right");
        assert_eq!(cursor_of(&view, cx), (0, 6));
        cx.simulate_keystrokes("left");
        assert_eq!(cursor_of(&view, cx), (0, 0));
        cx.simulate_keystrokes("down right");
        assert_eq!(cursor_of(&view, cx), (1, 18));
        cx.simulate_keystrokes("shift-left");
        assert_eq!(
            selected(&view, cx).as_deref(),
            Some("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}")
        );

        // Act: Click the middle of the combining character.
        let inside = point_of(&view, cx, 0, 3);
        cx.simulate_click(inside, Modifiers::none());

        // Assert: The cursor is before or after the combining character.
        let (line, byte) = cursor_of(&view, cx);
        assert!(line == 0 && (byte == 0 || byte == 6), "{line} {byte}");

        // Act: Compare the x after the tab with the x after the spaces of the same width. The
        // former is byte 2 (0-based) of line 3 (1-based), and the latter is byte 4 (0-based) of
        // line 4 (1-based).
        let after_tab = point_of(&view, cx, 2, 2);
        let after_spaces = point_of(&view, cx, 3, 4);

        // Assert: The x is the same. Clicking after the spaces and pressing up moves to after the
        // tab.
        assert_eq!(after_tab.x, after_spaces.x);
        cx.simulate_click(after_spaces, Modifiers::none());
        assert_eq!(cursor_of(&view, cx), (3, 4));
        cx.simulate_keystrokes("up");
        assert_eq!(cursor_of(&view, cx), (2, 2));
    }

    // Summary: Moving the cursor alone does not dismiss the preview, but selecting a range does.
    #[gpui::test]
    fn moving_the_cursor_does_not_pin_but_selecting_does(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file and count events.
        let (_dir, view, cx) = open_view(cx, b"hello world\nsecond\nthird\n");
        let (pins, _subscription) = pin_counter(&view, cx);

        // Act: Click, and move with keys.
        let target = point_of(&view, cx, 0, 2);
        cx.simulate_click(target, Modifiers::none());
        cx.simulate_keystrokes("right down alt-right end home pagedown cmd-up");

        // Assert: The preview is not dismissed.
        assert_eq!(pins.get(), 0);

        // Act: Select a range with Shift plus right.
        cx.simulate_keystrokes("shift-right");

        // Assert: One event that dismisses the preview is emitted.
        assert_eq!(pins.get(), 1);
    }

    // Summary: While the find box has focus, arrow keys do not move the file's cursor.
    #[gpui::test]
    fn arrow_keys_in_the_find_bar_do_not_move_the_file_cursor(cx: &mut TestAppContext) {
        // Arrange: Open the find box.
        let (_dir, view, cx) = open_view(cx, b"hello\nworld\n");
        cx.simulate_keystrokes("cmd-f");
        assert!(input_has_focus(&view, cx));

        // Act: Press an arrow key.
        cx.simulate_keystrokes("right down");

        // Assert: The cursor stays at the start.
        assert_eq!(cursor_of(&view, cx), (0, 0));
    }

    // Summary: Jumping to a find match puts the cursor at the end of the selection.
    #[gpui::test]
    fn find_and_reveal_put_the_cursor_at_the_end_of_the_selection(cx: &mut TestAppContext) {
        // Arrange: Search for "needle" and jump to the match.
        let (_dir, view, cx) = open_view(cx, b"a\nxx needle yy\nlast needle\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        draw(cx);

        // Assert: The selection is "needle" on line 2 (1-based), and the cursor is at its end.
        assert_eq!(
            view.read_with(cx, |view, _| view.selection_span()),
            Some((1, 3..9))
        );
        assert_eq!(cursor_of(&view, cx), (1, 9));

        // Act: Jump by specifying the line, column, and character count.
        view.update(cx, |view, cx| {
            view.reveal(
                Position {
                    line: 3,
                    column: Some(6),
                },
                Some(6),
                cx,
            )
        });
        draw(cx);

        // Assert: The cursor is at the end of the selection on line 3 (1-based).
        assert_eq!(cursor_of(&view, cx), (2, 11));

        // Act: Jump by specifying only the line.
        view.update(cx, |view, cx| {
            view.reveal(
                Position {
                    line: 2,
                    column: None,
                },
                None,
                cx,
            )
        });
        draw(cx);

        // Assert: The cursor is at the end of line 2 (1-based).
        assert_eq!(cursor_of(&view, cx), (1, 12));
    }

    // Summary: When a jump target is applied during drawing, the next frame is requested to draw
    // its result.
    #[gpui::test]
    fn applying_a_reveal_while_painting_requests_another_frame(cx: &mut TestAppContext) {
        // Arrange: Make the window inactive so blink requests do not mix in, use up the previous
        // frame's requests, and give a jump target.
        let (_dir, view, cx) = open_view(cx, b"a\nneedle\n");
        view.update(cx, |view, cx| view.set_window_active(false, cx));
        draw(cx);
        advance_frame(cx);
        view.update(cx, |view, cx| {
            view.reveal(
                Position {
                    line: 2,
                    column: None,
                },
                None,
                cx,
            )
        });

        // Act: Draw and count the next-frame requests.
        cx.run_until_parked();
        let applied = view.read_with(cx, |view, _| view.pending_reveal.is_none());
        let requested = cx.update(|window, cx| window.simulate_next_frame(cx));

        // Assert: The jump target is applied, and there is at least one next-frame request.
        assert!(applied);
        assert!(requested > 0);
    }

    // Summary: When blinking is stopped and drawing starts blinking, the next frame is requested.
    #[gpui::test]
    fn restarting_the_blink_while_painting_requests_another_frame(cx: &mut TestAppContext) {
        // Arrange: Use up the previous frame's requests and stop blinking.
        let (_dir, view, cx) = open_view(cx, b"a\nb\n");
        advance_frame(cx);
        view.update(cx, |view, cx| {
            view.blink = None;
            cx.notify();
        });

        // Act: Draw and count the next-frame requests.
        cx.run_until_parked();
        let blinking = view.read_with(cx, |view, _| view.is_blinking());
        let requested = cx.update(|window, cx| window.simulate_next_frame(cx));

        // Assert: Blinking has started, and there is at least one next-frame request.
        assert!(blinking);
        assert!(requested > 0);
    }

    // Summary: When drawing clamps the horizontal scroll into range, the next frame is requested.
    #[gpui::test]
    fn clamping_the_horizontal_scroll_while_painting_requests_another_frame(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Make the window inactive so blink requests do not mix in, use up the previous
        // frame's requests, and scroll out of range.
        let (_dir, view, cx) = open_view(cx, b"a\nb\n");
        view.update(cx, |view, cx| view.set_window_active(false, cx));
        draw(cx);
        advance_frame(cx);
        view.update(cx, |view, cx| {
            view.scroll.x = px(100.0);
            cx.notify();
        });

        // Act: Draw and count the next-frame requests.
        cx.run_until_parked();
        let scroll_x = view.read_with(cx, |view, _| view.scroll.x);
        let requested = cx.update(|window, cx| window.simulate_next_frame(cx));

        // Assert: The scroll is clamped to 0, and there is at least one next-frame request.
        assert_eq!(scroll_x, px(0.0));
        assert!(requested > 0);
    }

    // Summary: On reload, a cursor that would land inside a grapheme snaps to the previous
    // boundary.
    #[gpui::test]
    fn reload_snaps_the_cursor_out_of_a_grapheme(cx: &mut TestAppContext) {
        // Arrange: Put the cursor at byte 1 (0-based) of line 1 (1-based), after "a".
        let (dir, view, cx) = open_view(cx, b"ab\ncd\n");
        cx.simulate_keystrokes("right");
        assert_eq!(cursor_of(&view, cx), (0, 1));

        // Act: Reload with content where "a" gets a dakuten and becomes one grapheme.
        let path = dir.path().join("sample.txt");
        fs::write(&path, "a\u{3099}b\ncd\n").unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| {
                view.text()
                    .is_some_and(|text| text.starts_with("a\u{3099}"))
            },
        );

        // Assert: The cursor is before the grapheme.
        assert_eq!(cursor_of(&view, cx), (0, 0));
    }

    // Summary: After a reload, up and down move from the x of the cursor's current position, not
    // from the column before the reload.
    #[gpui::test]
    fn reload_discards_the_goal_column(cx: &mut TestAppContext) {
        // Arrange: From byte 10 (0-based) of line 1 (1-based), press down to enter the short line.
        let content = "aaaaaaaaaa\nbbb\ncccccccccc\n";
        let (dir, view, cx) = open_view(cx, content.as_bytes());
        let target = point_of(&view, cx, 0, 10);
        cx.simulate_click(target, Modifiers::none());
        cx.simulate_keystrokes("down");
        assert_eq!(cursor_of(&view, cx), (1, 3));

        // Act: Add lines, reload, and press down.
        let path = dir.path().join("sample.txt");
        fs::write(&path, format!("{content}d\n")).unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| view.text().is_some_and(|text| text.ends_with("d\n")),
        );
        cx.simulate_keystrokes("down");

        // Assert: It moves to byte 3 (0-based) of line 3 (1-based).
        assert_eq!(cursor_of(&view, cx), (2, 3));
    }

    // Summary: Pressing up on the first line and down on the last line still keeps the original
    // column.
    #[gpui::test]
    fn vertical_motion_at_the_document_edges_keeps_the_column(cx: &mut TestAppContext) {
        // Arrange: Open a file with a long line, a short line, and a long line (no newline at the
        // end), and click byte 2 (0-based) of line 3 (1-based).
        let (_dir, view, cx) = open_view(cx, b"aaaaaaaaaa\nbbb\ncccccccccc");
        let target = point_of(&view, cx, 2, 2);
        cx.simulate_click(target, Modifiers::none());

        // Act: Press down on the last line, then press up.
        cx.simulate_keystrokes("down");
        assert_eq!(cursor_of(&view, cx), (2, 10));
        cx.simulate_keystrokes("up");

        // Assert: It moves to byte 2 (0-based) of line 2 (1-based).
        assert_eq!(cursor_of(&view, cx), (1, 2));

        // Act: Move to byte 10 (0-based) of line 1 (1-based), press up, then press down.
        let target = point_of(&view, cx, 0, 10);
        cx.simulate_click(target, Modifiers::none());
        cx.simulate_keystrokes("up");
        assert_eq!(cursor_of(&view, cx), (0, 0));
        cx.simulate_keystrokes("down");

        // Assert: It moves to the end of line 2 (1-based), at byte 3 (0-based).
        assert_eq!(cursor_of(&view, cx), (1, 3));
    }

    // Summary: Entering a line with a tab using up and down moves to the position that matches the
    // x counting the tab's width.
    #[gpui::test]
    fn vertical_motion_counts_tab_width(cx: &mut TestAppContext) {
        // Arrange: Open a file with a line with a tab and a line of the same width, and move to
        // after the tab.
        let (_dir, view, cx) = open_view(cx, b"a\tb\nabcdefg\n");
        cx.simulate_keystrokes("right right");
        assert_eq!(cursor_of(&view, cx), (0, 2));

        // Act & Assert: One tab takes three columns. Down moves to byte 4 (0-based) of
        // line 2 (1-based).
        cx.simulate_keystrokes("down");
        assert_eq!(cursor_of(&view, cx), (1, 4));

        // Act & Assert: Up returns to after the tab.
        cx.simulate_keystrokes("up");
        assert_eq!(cursor_of(&view, cx), (0, 2));
    }

    // Summary: Clicking the left half of a line's last character puts the cursor before it, and the
    // right half puts it at the line end.
    #[gpui::test]
    fn clicking_the_last_character_splits_at_its_middle(cx: &mut TestAppContext) {
        // Arrange: Open a file with a three-character line.
        let (_dir, view, cx) = open_view(cx, b"abc\n");
        let start = point_of(&view, cx, 0, 2);

        // Act: Click the left half of the last character.
        cx.simulate_click(start, Modifiers::none());

        // Assert: It is placed before the last character.
        assert_eq!(cursor_of(&view, cx), (0, 2));

        // Act: Click the right half of the last character.
        let right_half = start + point(px(6.0), px(0.0));
        cx.simulate_click(right_half, Modifiers::none());

        // Assert: It is placed at the line end.
        assert_eq!(cursor_of(&view, cx), (0, 3));
    }

    // Summary: Double-click selects a word, splitting at changes of Japanese character kind and at
    // the boundary between alphanumerics and hiragana.
    #[gpui::test]
    fn double_click_selects_a_japanese_word_by_script(cx: &mut TestAppContext) {
        // Arrange: Open a file with a line of kanji, hiragana, katakana, and alphanumerics in a
        // row, and a line where alphanumerics and hiragana are adjacent.
        let content = "漢字ひらがなカタカナabc\nabcひらがな\n";
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act & Assert: Double-click at each position and check the selected word.
        let cases = [
            (0, 0, "漢字"),
            (0, 6, "ひらがな"),
            (0, 18, "カタカナ"),
            (0, 30, "abc"),
            (1, 1, "abc"),
            (1, 3, "ひらがな"),
        ];
        for (line, byte, word) in cases {
            let target = point_of(&view, cx, line, byte);
            click_n(cx, target, 1);
            click_n(cx, target, 2);
            assert_eq!(selected(&view, cx).as_deref(), Some(word), "{line} {byte}");
        }
    }

    // Summary: Shift plus click after making a range keeps the range's start (`anchor`) and moves
    // the end.
    #[gpui::test]
    fn shift_click_keeps_the_anchor_of_an_existing_range(cx: &mut TestAppContext) {
        // Arrange: Select from before byte 1 (0-based) to before byte 4 (0-based) with Shift plus
        // right.
        let (_dir, view, cx) = open_view(cx, b"hello world\n");
        cx.simulate_keystrokes("right shift-right shift-right shift-right");
        assert_eq!(selected(&view, cx).as_deref(), Some("ell"));

        // Act: Shift plus click byte 8 (0-based).
        let target = point_of(&view, cx, 0, 8);
        cx.simulate_click(
            target,
            Modifiers {
                shift: true,
                ..Modifiers::none()
            },
        );

        // Assert: The range from before byte 1 (0-based) to before byte 8 (0-based) is selected.
        assert_eq!(selected(&view, cx).as_deref(), Some("ello wo"));
    }

    // Summary: Even on a line longer than `MAX_LINE_CHARS`, the cursor can move to the line end.
    #[gpui::test]
    fn cursor_can_go_past_the_drawn_cut_of_a_long_line(cx: &mut TestAppContext) {
        // Arrange: Open a file with a line longer than the cutoff.
        let length = MAX_LINE_CHARS + 50;
        let content = format!("{}\nx\n", "x".repeat(length));
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act: Move to the line end and go back one.
        cx.simulate_keystrokes("end");
        assert_eq!(cursor_of(&view, cx), (0, length));
        cx.simulate_keystrokes("left");

        // Assert: It moves one character at a time even past the cutoff.
        assert_eq!(cursor_of(&view, cx), (0, length - 1));
    }

    // Summary: Dragging selects a range, and Cmd plus C copies the original string including tab
    // characters.
    #[gpui::test]
    fn drag_selects_and_copy_keeps_tab_characters(cx: &mut TestAppContext) {
        // Arrange: Open a file with a line containing a tab character, and put another string on
        // the clipboard.
        let (_dir, view, cx) = open_view(cx, b"hello\tworld foo\nsecond line\nthird\n");
        set_clipboard(cx, "before");

        // Act: Drag over "hello" on line 1 (1-based).
        let from = point_of(&view, cx, 0, 0);
        let to = point_of(&view, cx, 0, 5);
        drag(cx, from, to);

        // Assert: "hello" is selected.
        assert_eq!(selected(&view, cx).as_deref(), Some("hello"));

        // Act: Drag "hello\tworld" across the tab character and press Cmd plus C.
        let to = point_of(&view, cx, 0, 11);
        drag(cx, from, to);
        cx.simulate_keystrokes("cmd-c");

        // Assert: The clipboard holds the string with the tab character intact, not spaces.
        assert_eq!(clipboard_text(cx).as_deref(), Some("hello\tworld"));
    }

    // Summary: Dragging from back to front also selects a range.
    #[gpui::test]
    fn drag_across_lines_and_backwards(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file.
        let (_dir, view, cx) = open_view(cx, b"hello\tworld foo\nsecond line\nthird\n");

        // Act: Drag from the end of "second" on the next line back to the start of "world" on
        // line 1 (1-based).
        let from = point_of(&view, cx, 1, 6);
        let to = point_of(&view, cx, 0, 6);
        drag(cx, from, to);

        // Assert: The selection includes the newline at the line end.
        assert_eq!(selected(&view, cx).as_deref(), Some("world foo\nsecond"));
    }

    // Summary: Double-click selects a word, and triple-click selects a line.
    #[gpui::test]
    fn double_and_triple_click_select_word_and_line(cx: &mut TestAppContext) {
        // Arrange: Open a file with a line containing a tab character.
        let (_dir, view, cx) = open_view(cx, b"hello\tworld foo\nsecond line\n");
        let on_world = point_of(&view, cx, 0, 7);

        // Act: Click "world" twice.
        click_n(cx, on_world, 1);
        click_n(cx, on_world, 2);

        // Assert: The word "world" is selected.
        assert_eq!(selected(&view, cx).as_deref(), Some("world"));

        // Act: Click once more.
        click_n(cx, on_world, 3);

        // Assert: Line 1 (1-based) is selected with its tab character intact (the line-end newline
        // is not included).
        assert_eq!(selected(&view, cx).as_deref(), Some("hello\tworld foo"));
    }

    // Summary: Shift plus click keeps the selection start and moves the end.
    #[gpui::test]
    fn shift_click_extends_selection(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file and click the start of line 2 (1-based).
        let (_dir, view, cx) = open_view(cx, b"hello\tworld foo\nsecond line\nthird\n");
        let line_start = point_of(&view, cx, 1, 0);
        cx.simulate_click(line_start, Modifiers::none());
        assert_eq!(selected(&view, cx), None);

        // Act: Shift plus click the end of "second" on line 2 (1-based).
        let word_end = point_of(&view, cx, 1, 6);
        cx.simulate_click(
            word_end,
            Modifiers {
                shift: true,
                ..Modifiers::none()
            },
        );

        // Assert: The range from the start of line 2 (1-based) to there is selected.
        assert_eq!(selected(&view, cx).as_deref(), Some("second"));
    }

    // Summary: Cmd plus A selects everything, including newlines and CRLF.
    #[gpui::test]
    fn cmd_a_selects_everything(cx: &mut TestAppContext) {
        // Arrange: Open a file with a CRLF line and a last line with no newline.
        let content = "one\r\ntwo\tx\r\nthree";
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act: Press Cmd plus A, then Cmd plus C.
        cx.simulate_keystrokes("cmd-a cmd-c");

        // Assert: The original string is copied as is.
        assert_eq!(selected(&view, cx).as_deref(), Some(content));
        assert_eq!(clipboard_text(cx).as_deref(), Some(content));
    }

    // Summary: A line over 10,000 characters is also returned in full on copy.
    #[gpui::test]
    fn copy_returns_whole_long_line(cx: &mut TestAppContext) {
        // Arrange: Open a file with one line of 20,000 characters.
        let content = "a".repeat(20_000);
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act: Select all and copy.
        cx.simulate_keystrokes("cmd-a cmd-c");

        // Assert: 20,000 characters are copied.
        assert_eq!(clipboard_text(cx).map(|text| text.len()), Some(20_000));
        assert!(view.read_with(cx, |view, _| view.is_loaded()));
    }

    // Summary: Cmd plus C with no selection puts the whole cursor line on the clipboard.
    #[gpui::test]
    fn copy_without_selection_copies_the_cursor_line(cx: &mut TestAppContext) {
        // Arrange: Open a file and put a string on the clipboard.
        let (_dir, _view, cx) = open_view(cx, b"hello\n");
        set_clipboard(cx, "before");

        // Act: Press Cmd plus C.
        cx.simulate_keystrokes("cmd-c");

        // Assert: The clipboard receives the cursor line with its newline.
        assert_eq!(clipboard_text(cx).as_deref(), Some("hello\n"));
    }

    // Summary: Dragging outside the view keeps scrolling.
    #[gpui::test]
    fn dragging_outside_selects_to_the_edge_and_autoscrolls(cx: &mut TestAppContext) {
        // Arrange: Open a 200-line file and press on the first line.
        let (_dir, view, cx) = open_view(cx, numbered_lines(200).as_bytes());
        let start = point_of(&view, cx, 0, 0);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());

        // Act: Drag to outside below the window and advance time.
        cx.simulate_mouse_move(
            point(px(100.0), px(700.0)),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();

        // Assert: It scrolled down, and the range from the top has grown longer.
        let (_, y) = scroll_of(&view, cx);
        assert!(y > 10.0 * LINE_HEIGHT, "y = {y}");
        let first = selected(&view, cx).unwrap();
        assert!(first.lines().count() > 10);

        // Act: Release the button and advance time.
        cx.simulate_mouse_up(
            point(px(100.0), px(700.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        let settled = scroll_of(&view, cx);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();

        // Assert: The scrolling stops.
        assert_eq!(scroll_of(&view, cx), settled);
    }

    // Summary: When vertical scrolling shrinks the horizontal maximum, the horizontal scroll also
    // returns to a position that fits.
    #[gpui::test]
    fn vertical_scroll_pulls_back_horizontal_scroll_when_widest_line_leaves(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Open a file with a 400-character line at the top followed by short lines.
        let content = format!("{}\n{}", "x".repeat(400), numbered_lines(100));
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act: Turn it far to the right.
        wheel(cx, ScrollDelta::Pixels(point(px(-100000.0), px(0.0))));

        // Assert: It has moved horizontally.
        assert!(scroll_of(&view, cx).0 > 0.0);

        // Act: Turn down by three lines until the long line is no longer visible.
        wheel(cx, ScrollDelta::Lines(point(0.0, -3.0)));

        // Assert: Only short lines are visible, so the horizontal scroll returns to 0.
        assert_eq!(scroll_of(&view, cx), (0.0, 3.0 * LINE_HEIGHT));
    }

    // Summary: Dragging after a double-click extends the range at word boundaries, and dragging
    // after a triple-click extends it at line boundaries.
    #[gpui::test]
    fn dragging_after_double_and_triple_click_extends_by_word_and_line(cx: &mut TestAppContext) {
        // Arrange: Open a two-line file and count events.
        let (_dir, view, cx) = open_view(cx, b"alpha beta gamma delta\nsecond line\nthird\n");
        let pins = Rc::new(Cell::new(0));
        let counter = pins.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &FileViewEvent, _| {
                if matches!(event, FileViewEvent::Pin) {
                    counter.set(counter.get() + 1)
                }
            })
        });
        let on_beta = point_of(&view, cx, 0, 7);
        let in_delta = point_of(&view, cx, 0, 19);

        // Act: Click "beta" once, then drag into "delta" without releasing the second press.
        click_n(cx, on_beta, 1);
        assert_eq!(pins.get(), 0);
        cx.simulate_event(MouseDownEvent {
            position: on_beta,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });

        // Assert: A Pin is emitted at the moment the word "beta" is selected.
        assert_eq!(selected(&view, cx).as_deref(), Some("beta"));
        assert_eq!(pins.get(), 1);

        // Act: Drag into "delta" and release.
        cx.simulate_mouse_move(in_delta, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(in_delta, MouseButton::Left, Modifiers::none());

        // Assert: It extends to the word boundary and includes "delta" to its end.
        assert_eq!(selected(&view, cx).as_deref(), Some("beta gamma delta"));

        // Act: Hold the triple-click press on line 1 (1-based) without releasing, drag into the
        // next line, and release.
        let on_first = point_of(&view, cx, 0, 3);
        let in_second = point_of(&view, cx, 1, 3);
        cx.simulate_event(MouseDownEvent {
            position: on_first,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 3,
            first_mouse: false,
        });
        cx.simulate_mouse_move(in_second, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(in_second, MouseButton::Left, Modifiers::none());

        // Assert: The range from the start of line 1 (1-based) to the end of the next line is
        // selected.
        assert_eq!(
            selected(&view, cx).as_deref(),
            Some("alpha beta gamma delta\nsecond line")
        );
    }

    // Summary: Dragging into the line-number gutter does not start auto-scroll unless the view is
    // scrolled horizontally.
    #[gpui::test]
    fn dragging_into_gutter_autoscrolls_only_when_scrolled_right(cx: &mut TestAppContext) {
        // Arrange: Open a file with 100 lines of 400 characters and press the start of
        // line 1 (1-based).
        let content = format!("{}\n", "x".repeat(400)).repeat(100);
        let (_dir, view, cx) = open_view(cx, content.as_bytes());
        let in_gutter = point(px(10.0), px(50.0));
        let start = point_of(&view, cx, 0, 0);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());

        // Act: With no horizontal scroll, drag to the line-number gutter.
        cx.simulate_mouse_move(in_gutter, Some(MouseButton::Left), Modifiers::none());

        // Assert: Auto-scroll does not start.
        assert!(!view.read_with(cx, |view, _| view.is_autoscrolling()));
        cx.simulate_mouse_up(in_gutter, MouseButton::Left, Modifiers::none());

        // Act: Move 100px to the right, then drag the same way.
        wheel(cx, ScrollDelta::Pixels(point(px(-100.0), px(0.0))));
        let start = point_of(&view, cx, 0, 20);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(in_gutter, Some(MouseButton::Left), Modifiers::none());

        // Assert: It auto-scrolls left, and the horizontal scroll returns.
        assert!(view.read_with(cx, |view, _| view.is_autoscrolling()));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(scroll_of(&view, cx).0, 0.0);
        cx.simulate_mouse_up(in_gutter, MouseButton::Left, Modifiers::none());
    }

    // Summary: Selecting a range emits the event that dismisses the tab preview.
    #[gpui::test]
    fn selecting_emits_pin_but_plain_click_does_not(cx: &mut TestAppContext) {
        // Arrange: Open a file and count events.
        let (_dir, view, cx) = open_view(cx, b"hello world\n");
        let pins = std::rc::Rc::new(Cell::new(0));
        let counter = pins.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &FileViewEvent, _| {
                if matches!(event, FileViewEvent::Pin) {
                    counter.set(counter.get() + 1)
                }
            })
        });

        // Act: Click once.
        let inside = point_of(&view, cx, 0, 2);
        cx.simulate_click(inside, Modifiers::none());

        // Assert: A click alone emits no event.
        assert_eq!(pins.get(), 0);

        // Act: Select by dragging.
        let (from, to) = (point_of(&view, cx, 0, 0), point_of(&view, cx, 0, 5));
        drag(cx, from, to);

        // Assert: A Pin is emitted.
        assert!(pins.get() >= 1);
    }

    // Summary: A binary file holds a failure in place of its content, and the sentence for it
    // follows the language of the screens.
    #[gpui::test]
    fn binary_file_shows_message_instead(cx: &mut TestAppContext) {
        // Act: Open a file containing NUL.
        let (_dir, view, cx) = open_view(cx, b"abc\0def");

        // Assert: The failure is set, the content is not loaded, and the sentence is in English.
        assert_eq!(
            view.read_with(cx, |view, _| view.failure().cloned()),
            Some(FileFailure::Binary)
        );
        assert_eq!(
            view.read_with(cx, |view, cx| view
                .failure()
                .map(|failure| failure.message(cx))),
            Some("This file is binary and can't be displayed.".to_owned())
        );
        assert!(!view.read_with(cx, |view, _| view.is_loaded()));

        // Act: Switch the screens to Japanese.
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Assert: The same failure now reads in Japanese.
        assert_eq!(
            view.read_with(cx, |view, cx| view
                .failure()
                .map(|failure| failure.message(cx))),
            Some("バイナリのファイルのため表示しません".to_owned())
        );
    }

    // Summary: A file over 20MB holds a size notice, and its sentence follows the language.
    #[gpui::test]
    fn too_large_file_shows_message(cx: &mut TestAppContext) {
        // Arrange: Build content one byte larger than 20MB.
        let content = vec![b'a'; 20 * 1024 * 1024 + 1];

        // Act: Open a file with that content.
        let (_dir, view, cx) = open_view(cx, &content);

        // Assert: The failure is set, and the sentence reads in English and then in Japanese.
        assert_eq!(
            view.read_with(cx, |view, _| view.failure().cloned()),
            Some(FileFailure::TooLarge)
        );
        let message = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, cx| {
                view.failure().map(|failure| failure.message(cx))
            })
        };
        assert_eq!(
            message(cx),
            Some("This file is too large to display (up to 20 MB).".to_owned())
        );
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        assert_eq!(
            message(cx),
            Some("ファイルが大きすぎるため表示しません（20MB まで）".to_owned())
        );
    }

    // Summary: A missing file holds the reason it cannot be read, and its sentence follows the
    // language.
    #[gpui::test]
    fn missing_file_shows_error_message(cx: &mut TestAppContext) {
        // Arrange: Build a path that does not exist.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("none.txt");

        // Act: Open the missing path.
        let (_dir, view, cx) = open_path(cx, dir, path);

        // Assert: The failure carries the reason, and the sentence is the cannot-read label of
        // each language followed by that reason.
        let failure = view.read_with(cx, |view, _| view.failure().cloned());
        let Some(FileFailure::Unreadable(reason)) = failure else {
            panic!("{failure:?}");
        };
        assert!(!reason.is_empty());
        let message = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, cx| {
                view.failure().map(|failure| failure.message(cx))
            })
        };
        assert_eq!(message(cx), Some(format!("Can't read the file: {reason}")));
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        assert_eq!(message(cx), Some(format!("ファイルを読めません: {reason}")));
    }

    // Summary: When loading finishes the view holds the content, and the title becomes the file
    // name.
    #[gpui::test]
    fn loaded_view_is_titled_by_file_name(cx: &mut TestAppContext) {
        // Act: Open the file and wait for loading.
        let (_dir, view, cx) = open_view(cx, b"abc\n");

        // Assert: It holds the content, has no notice message, and the title is the file name.
        assert!(view.read_with(cx, |view, _| view.is_loaded()));
        assert_eq!(view.read_with(cx, |view, _| view.failure().cloned()), None);
        assert_eq!(view.read_with(cx, |view, cx| view.title(cx)), "sample.txt");
    }

    // Summary: Right after loading the previous spans remain, and once highlighting finishes they
    // become the new content's spans.
    #[gpui::test]
    fn spans_arrive_after_the_highlight_finishes(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file and finish highlighting.
        let (_dir, view, cx) = open_named(cx, "sample.rs", b"fn main() {}\n");
        wait_for_spans(&view, cx);

        // Act: Trigger the load completion again with different content.
        let right_after_load = view.update(cx, |view, cx| {
            let generation = view.generation;
            view.finish_load(
                generation,
                Ok(fetched(view, TextFile::new("fn a() {}\n".to_owned()))),
                cx,
            );
            view.highlight_spans().map(<[Span]>::to_vec)
        });

        // Assert: Right after completion the previous spans remain, and when the background work
        // finishes the new content's spans are set.
        assert!(right_after_load.is_some());
        wait_for_spans(&view, cx);
        let spans = view.read_with(cx, |view, _| view.highlight_spans().unwrap().to_vec());
        assert_eq!(spans[0], span(0..2, Style::Keyword));
    }

    // Summary: When scrolling takes the visible range outside the colored range, newly visible
    // lines also get colored.
    #[gpui::test]
    fn scrolling_out_of_the_highlighted_range_colors_the_new_lines(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file of 2000 lines and finish highlighting the first range.
        let text = "fn a() {}\n".repeat(2000);
        let (_dir, view, cx) = open_named(cx, "sample.rs", text.as_bytes());
        wait_for_spans(&view, cx);
        draw(cx);
        let far = 1500;
        assert_eq!(view.read_with(cx, |view, _| view.line_runs(far).len()), 1);

        // Act: Scroll until line 1500 (0-based) is at the top.
        wheel(cx, ScrollDelta::Lines(point(0.0, -(far as f32))));

        // Assert: When parsing finishes, the `fn` on that line is colored.
        assert_eventually_in(
            &view,
            cx,
            "新しく見えた行に色が付かなかった",
            |view| view.line_runs(far).len() > 1,
        );
    }

    // Summary: Scrolling down and then back to the top colors the top lines again.
    #[gpui::test]
    fn scrolling_back_to_the_top_colors_the_first_lines_again(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file of 2000 lines, scroll to line 1500 (0-based), and wait until it
        // is colored.
        let text = "fn a() {}\n".repeat(2000);
        let (_dir, view, cx) = open_named(cx, "sample.rs", text.as_bytes());
        wait_for_spans(&view, cx);
        draw(cx);
        wheel(cx, ScrollDelta::Lines(point(0.0, -1500.0)));
        assert_eventually_in(&view, cx, "the lower lines were not colored", |view| {
            view.line_runs(1500).len() > 1
        });
        assert_eq!(view.read_with(cx, |view, _| view.line_runs(0).len()), 1);

        // Act: Scroll back to the top.
        wheel(cx, ScrollDelta::Lines(point(0.0, 1500.0)));

        // Assert: When parsing finishes, the top lines are colored.
        assert_eventually_in(
            &view,
            cx,
            "先頭の行に色が付かなかった",
            |view| view.line_runs(0).len() > 1,
        );
    }

    // Summary: Scrolling a few lines within the margin of the colored range does not rebuild the
    // colored range.
    #[gpui::test]
    fn scrolling_within_the_margin_does_not_reserve_an_analysis(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file of 2000 lines, scroll to line 1000 (0-based), and finish
        // highlighting that range.
        let text = "fn a() {}\n".repeat(2000);
        let (_dir, view, cx) = open_named(cx, "sample.rs", text.as_bytes());
        wait_for_spans(&view, cx);
        draw(cx);
        wheel(cx, ScrollDelta::Lines(point(0.0, -1000.0)));
        assert_eventually_in(&view, cx, "the lower lines were not colored", |view| {
            view.line_runs(1000).len() > 1
        });
        assert_eventually_in(
            &view,
            cx,
            "ハイライトが終わらなかった",
            |view| !view.highlight_running,
        );
        let before = view.read_with(cx, |view, _| view.highlighted_range());

        // Act: Scroll by five lines and draw.
        wheel(cx, ScrollDelta::Lines(point(0.0, -5.0)));

        // Assert: Parsing does not start, and the colored range is unchanged.
        assert!(!view.read_with(cx, |view, _| view.highlight_running));
        assert_eq!(
            view.read_with(cx, |view, _| view.highlighted_range()),
            before
        );
    }

    // Summary: When highlighting finishes, the `TextRun`s of drawn lines get the keyword color.
    #[gpui::test]
    fn highlighted_line_is_drawn_with_colored_runs(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file and finish highlighting.
        let (_dir, view, cx) = open_named(cx, "sample.rs", b"fn main() {}\n");
        wait_for_spans(&view, cx);
        draw(cx);

        // Act: Get the `TextRun`s of line 0 (0-based).
        let colored = view.read_with(cx, |view, _| summary(&view.line_runs(0)));

        // Assert: The leading `fn` gets the keyword color and the next `main` gets the function
        // color, and the total length matches the line length.
        assert_eq!(colored[0], (2, color(Theme::DUSK.syntax.keyword)));
        assert_eq!(colored[2], (4, color(Theme::DUSK.syntax.function)));
        assert_eq!(colored.iter().map(|run| run.0).sum::<usize>(), 12);
    }

    // Summary: A line over 10,000 characters is drawn with `TextRun`s of the length after
    // truncation.
    #[gpui::test]
    fn long_line_is_drawn_with_runs_of_the_cut_length(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file with a comment line of 10,100 Japanese characters and finish
        // highlighting.
        let line = format!("// {}\n", "あ".repeat(10_100));
        let (_dir, view, cx) = open_named(cx, "long.rs", line.as_bytes());
        wait_for_spans(&view, cx);
        draw(cx);

        // Act: Get the `TextRun`s of line 0 (0-based).
        let runs = view.read_with(cx, |view, _| summary(&view.line_runs(0)));

        // Assert: The 3-byte comment marker with its space and 9,997 hiragana characters make up
        // the whole, all in the comment color.
        assert_eq!(runs, [(3 + 9_997 * 3, color(Theme::DUSK.syntax.comment))]);
    }

    // Summary: A file with an unsupported extension is not highlighted.
    #[gpui::test]
    fn file_with_unknown_extension_is_not_highlighted(cx: &mut TestAppContext) {
        // Act: Open Rust code as a .txt file.
        let (_dir, view, cx) = open_named(cx, "sample.txt", b"fn main() {}\n");

        // Assert: Parsing does not start, and no spans are set.
        assert!(!view.read_with(cx, |view, _| view.highlight_running));
        assert_eq!(
            view.read_with(cx, |view, _| view.highlight_spans().map(<[Span]>::len)),
            None
        );
    }

    // Summary: A file larger than the highlight limit is not highlighted.
    #[gpui::test]
    fn file_over_the_highlight_limit_is_not_highlighted(cx: &mut TestAppContext) {
        // Arrange: Build Rust content one byte over the limit.
        let mut content = "// a\n".repeat(MAX_HIGHLIGHT_BYTES / 5);
        content.push_str(&"b".repeat(MAX_HIGHLIGHT_BYTES - content.len() + 1));
        assert_eq!(content.len(), MAX_HIGHLIGHT_BYTES + 1);

        // Act: Open a file with that content.
        let (_dir, view, cx) = open_named(cx, "big.rs", content.as_bytes());

        // Assert: Parsing does not start, no spans are set, and loading has finished.
        assert!(!view.read_with(cx, |view, _| view.highlight_running));
        assert!(view.read_with(cx, |view, _| view.is_loaded()));
        assert_eq!(
            view.read_with(cx, |view, _| view.highlight_spans().map(<[Span]>::len)),
            None
        );
    }

    fn fetched(view: &FileView, file: TextFile) -> Fetched {
        let change = DiskChange::compare(
            &file,
            view.saved_disk.as_ref(),
            view.conflict.as_ref().map(|conflict| &conflict.disk),
        );
        Fetched {
            file,
            change,
            saved_epoch: view.saved_epoch,
        }
    }

    fn reload(view: &Entity<FileView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.reload(cx));
    }

    fn reload_and_wait(view: &Entity<FileView>, cx: &mut VisualTestContext) {
        let loading = view.update(cx, |view, cx| view.start_reload(cx));
        cx.foreground_executor().block_test(loading);
        cx.run_until_parked();
    }

    // Summary: Rewriting the file and reloading refreshes the content and the highlighting, and
    // keeps the scroll position.
    #[gpui::test]
    fn reload_shows_new_text_and_highlight_and_keeps_scroll(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file of 100 lines and scroll down five lines.
        let old = "fn a() {}\n".repeat(100);
        let (dir, view, cx) = open_named(cx, "sample.rs", old.as_bytes());
        wait_for_spans(&view, cx);
        wheel(cx, ScrollDelta::Lines(point(0.0, -5.0)));
        assert_eq!(scroll_of(&view, cx), (0.0, 5.0 * LINE_HEIGHT));

        // Act: Change the line `y` = 0 into a comment and reload.
        let new = format!("// c\n{}", "fn a() {}\n".repeat(99));
        fs::write(dir.path().join("sample.rs"), &new).unwrap();
        reload(&view, cx);

        // Assert: The content is new, the highlighting is for the new content, and the scroll does
        // not move.
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| {
                view.text().as_deref() == Some(new.as_str())
                    && view
                        .highlight_spans()
                        .is_some_and(|spans| spans.first() == Some(&span(0..4, Style::Comment)))
            },
        );
        assert_eq!(scroll_of(&view, cx), (0.0, 5.0 * LINE_HEIGHT));
    }

    // Summary: When the file gets shorter, the scroll position settles at the new end.
    #[gpui::test]
    fn reload_clamps_scroll_when_the_file_gets_shorter(cx: &mut TestAppContext) {
        // Arrange: Open a 200-line file and scroll down 100 lines.
        let (dir, view, cx) = open_view(cx, numbered_lines(200).as_bytes());
        wheel(cx, ScrollDelta::Lines(point(0.0, -100.0)));
        assert_eq!(scroll_of(&view, cx).1, 100.0 * LINE_HEIGHT);

        // Act: Shrink it to 10 lines and reload.
        let short = numbered_lines(10);
        fs::write(dir.path().join("sample.txt"), &short).unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| view.text().as_deref() == Some(short.as_str()),
        );

        // Assert: It stops at the position where the last line (the empty line at `y` = 10) is at
        // the top edge.
        assert_eq!(scroll_of(&view, cx).1, 10.0 * LINE_HEIGHT);
    }

    // Summary: A line request left over after a load failure is not applied even if the file
    // becomes readable later.
    #[gpui::test]
    fn reveal_is_discarded_when_the_load_fails(cx: &mut TestAppContext) {
        // Arrange: Open a file containing NUL, specifying line 3 (1-based) before loading.
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.txt");
        fs::write(&path, b"abc\0def").unwrap();
        let position = Position {
            line: 3,
            column: None,
        };
        cx.update(ui::test_support::install_defaults);
        let (view, cx) = cx.add_window_view({
            let path = path.clone();
            move |window, cx| {
                let mut view = FileView::new(path, window, cx);
                view.reveal(position, None, cx);
                view
            }
        });
        assert_eventually_in(&view, cx, "the load did not fail", |view| {
            view.failure().is_some()
        });
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));

        // Act: Rewrite it into readable content and reload.
        fs::write(&path, numbered_lines(10)).unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the load did not finish", FileView::is_loaded);
        draw(cx);

        // Assert: No line is selected, and it does not scroll.
        assert_eq!(selected(&view, cx), None);
        assert_eq!(scroll_of(&view, cx), (0.0, 0.0));

        // Act: Return to the failed state, specify line 3 (1-based), rewrite it into readable
        // content, and reload.
        fs::write(&path, b"abc\0def").unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the load did not fail", |view| {
            view.failure().is_some()
        });
        view.update(cx, |view, cx| view.reveal(position, None, cx));
        fs::write(&path, numbered_lines(10)).unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the load did not finish", FileView::is_loaded);
        draw(cx);

        // Assert: The line specified while in the failed state is also not selected.
        assert_eq!(selected(&view, cx), None);
    }

    // Summary: A selection stays as is when before the range changed by a reload, shifts by the
    // length difference when after it, and keeps selecting the same text, with an end inside the
    // range moving to the range start.
    #[gpui::test]
    fn reload_moves_selection_by_the_change_and_pulls_inside_ends_to_its_start(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Select "second" on the line `y` = 1.
        let (dir, view, cx) = open_view(cx, b"first line\nsecond line\nthird\n");
        let from = point_of(&view, cx, 1, 0);
        let to = point_of(&view, cx, 1, 6);
        drag(cx, from, to);
        assert_eq!(selected(&view, cx).as_deref(), Some("second"));

        // Act: Append a line at the end and reload.
        let path = dir.path().join("sample.txt");
        fs::write(&path, "first line\nsecond line\nthird\nmore\n").unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| view.text().is_some_and(|text| text.ends_with("more\n")),
        );

        // Assert: The selection is kept.
        assert_eq!(selected(&view, cx).as_deref(), Some("second"));

        // Act: Reload with content where the line `y` = 1 ends at "sec".
        fs::write(&path, "first line\nsec\n").unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| view.text().as_deref() == Some("first line\nsec\n"),
        );

        // Assert: The end that fell in the differing range moves to the range start, and the
        // selection becomes "sec".
        assert_eq!(selected(&view, cx).as_deref(), Some("sec"));

        // Act: Reload with content that has 4 bytes added before the selection (at the start).
        fs::write(&path, "NEW first line\nsec\n").unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| view.text().as_deref() == Some("NEW first line\nsec\n"),
        );

        // Assert: The selection shifted by the added length and still selects the same "sec".
        assert_eq!(selected(&view, cx).as_deref(), Some("sec"));
        assert_eq!(cursor_of(&view, cx), (1, 3));
    }

    // Summary: When an LF file is rewritten as CRLF and reloaded, the newline detection is
    // refreshed too, and Enter inserts CRLF.
    #[gpui::test]
    fn reload_updates_the_line_ending_used_by_enter(cx: &mut TestAppContext) {
        // Arrange: Open an LF file.
        let (dir, view, cx) = open_view(cx, b"a\nb\n");

        // Act: Rewrite it as CRLF, reload, and press Enter at the start.
        fs::write(dir.path().join("sample.txt"), "a\r\nb\r\n").unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| view.text().is_some_and(|text| text.contains('\r')),
        );
        put_cursor(&view, cx, (0, 0), (0, 0));
        press_enter(&view, cx);

        // Assert: The inserted newline is CRLF.
        assert_eq!(doc(&view, cx), "\r\na\r\nb\r\n");
    }

    // Summary: When the content is the same, highlighting does not disappear right after loading
    // finishes.
    #[gpui::test]
    fn finishing_a_load_with_identical_text_keeps_the_highlight(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file that has finished highlighting.
        let (_dir, view, cx) = open_named(cx, "sample.rs", b"fn main() {}\n");
        wait_for_spans(&view, cx);

        // Act: Trigger the load completion again with the same content.
        let right_after_load = view.update(cx, |view, cx| {
            let generation = view.generation;
            view.finish_load(
                generation,
                Ok(fetched(view, TextFile::new("fn main() {}\n".to_owned()))),
                cx,
            );
            view.highlight_spans().is_some()
        });

        // Assert: The spans remain right after completion.
        assert!(right_after_load);
    }

    // Summary: Even when a reload during highlighting returns the result that the file is missing,
    // the content's highlighting is still applied.
    #[gpui::test]
    fn highlight_in_flight_survives_a_reload_that_finds_the_file_missing(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file, finish highlighting, then delete the file.
        let (dir, view, cx) = open_named(cx, "sample.rs", b"fn main() {}\n");
        wait_for_spans(&view, cx);
        fs::remove_file(dir.path().join("sample.rs")).unwrap();

        // Act: Start highlighting by loading different content, and before its result returns, make
        // a reload produce the file-missing result.
        view.update(cx, |view, cx| {
            let generation = view.generation;
            view.finish_load(
                generation,
                Ok(fetched(view, TextFile::new("fn a() {}\n".to_owned()))),
                cx,
            );
            view.reload(cx);
            let missing = io::Error::from(io::ErrorKind::NotFound);
            view.finish_load(view.generation, Err(ReadFileError::Io(missing)), cx);
        });

        // Assert: The deleted marker is set, and the highlighting of the kept content is applied.
        assert_eq!(
            view.read_with(cx, |view, cx| view.title(cx)),
            "sample.rs (Deleted)"
        );
        wait_for_spans(&view, cx);
    }

    // Summary: Even if an old load's result returns after a new load starts, the new content
    // remains.
    #[gpui::test]
    fn stale_load_result_is_discarded(cx: &mut TestAppContext) {
        // Arrange: Open a file whose load has finished, and put it in the state where two reloads
        // started in a row (generation 3).
        let (_dir, view, cx) = open_view(cx, b"v0\n");
        view.update(cx, |view, cx| {
            view.generation += 2;
            assert_eq!(view.generation, 3);

            // Act: Return the newer one's (3) result first and the older one's (2) result
            // afterward.
            view.finish_load(3, Ok(fetched(view, TextFile::new("v3\n".to_owned()))), cx);
            view.finish_load(2, Ok(fetched(view, TextFile::new("v2\n".to_owned()))), cx);
        });

        // Assert: The new content remains.
        assert_eq!(
            view.read_with(cx, |view, _| view.file().unwrap().to_string()),
            "v3\n"
        );
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.file().unwrap().to_string()),
            "v3\n"
        );
    }

    // Summary: After the load generation advances, an old load's result creates neither the deleted
    // marker nor the failed state.
    #[gpui::test]
    fn stale_failure_does_not_change_the_state(cx: &mut TestAppContext) {
        // Arrange: Open a file whose load has finished, and start a reload (the generation becomes
        // 2).
        let (_dir, view, cx) = open_view(cx, b"v0\n");
        reload(&view, cx);

        // Act: Return the old generation's (1) result saying the file was missing.
        view.update(cx, |view, cx| {
            let missing = io::Error::from(io::ErrorKind::NotFound);
            view.finish_load(1, Err(ReadFileError::Io(missing)), cx);
        });

        // Assert: The deleted marker is not set, and the view does not enter the failed state.
        assert_eq!(view.read_with(cx, |view, cx| view.title(cx)), "sample.txt");
        assert!(view.read_with(cx, |view, _| view.failure().is_none()));
    }

    // Summary: An old highlight result is discarded after a new load starts.
    #[gpui::test]
    fn stale_highlight_result_is_discarded(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file that has finished highlighting.
        let (dir, view, cx) = open_named(cx, "sample.rs", b"fn main() {}\n");
        wait_for_spans(&view, cx);
        let old_content = view.read_with(cx, |view, _| view.content);

        // Act: Reload with different content and return the old content's highlight result.
        fs::write(dir.path().join("sample.rs"), "// c\n").unwrap();
        reload(&view, cx);
        assert_eventually_in(
            &view,
            cx,
            "新しいハイライトが届かなかった",
            |view| {
                view.highlight_spans()
                    .is_some_and(|spans| spans.first() == Some(&span(0..4, Style::Comment)))
            },
        );
        view.update(cx, |view, cx| {
            let stale = Highlighted {
                range: 0..2,
                spans: vec![span(0..2, Style::Keyword)],
            };
            view.finish_highlight(old_content, Document::new(Language::Rust), stale, cx)
        });

        // Assert: The spans stay those of the new content.
        assert_eq!(
            view.read_with(cx, |view, _| view.highlight_spans().unwrap().to_vec()),
            [span(0..4, Style::Comment)]
        );
    }

    // Summary: Even when rewrites and reloads pile up, the last content and its highlighting
    // remain.
    #[gpui::test]
    fn overlapping_reloads_end_with_the_last_content(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file.
        let (dir, view, cx) = open_named(cx, "sample.rs", b"fn main() {}\n");
        let path = dir.path().join("sample.rs");

        // Act: Stack five rewrite-and-reload pairs without waiting for the results.
        for index in 0..5 {
            fs::write(&path, format!("// v{index}\n")).unwrap();
            reload(&view, cx);
        }

        // Assert: The view has the last content and its highlighting.
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the last content",
            |view| {
                view.text().as_deref() == Some("// v4\n")
                    && view
                        .highlight_spans()
                        .is_some_and(|spans| spans == [span(0..5, Style::Comment)])
            },
        );
    }

    // Summary: Deleting the file and reloading keeps the content and adds the "(deleted)" suffix to
    // the title, and recreating and reloading shows the new content and removes the marker.
    #[gpui::test]
    fn deleted_file_keeps_its_text_and_is_marked_until_recreated(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (dir, view, cx) = open_view(cx, b"hello\n");
        let path = dir.path().join("sample.txt");

        // Act: Delete it and reload.
        fs::remove_file(&path).unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the deleted mark was not set", |view| {
            view.deleted
        });

        // Assert: The content stays, and the marker is added to the title.
        assert_eq!(
            view.read_with(cx, |view, cx| view.title(cx)),
            "sample.txt (Deleted)"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.text()),
            Some("hello\n".to_owned())
        );
        assert!(view.read_with(cx, |view, _| view.failure().is_none()));

        // Act: Recreate it and reload.
        fs::write(&path, "again\n").unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the mark was not cleared", |view| !view.deleted);

        // Assert: The title returns to the original, and the content is new.
        assert_eq!(view.read_with(cx, |view, cx| view.title(cx)), "sample.txt");
        assert_eventually_in(
            &view,
            cx,
            "the content did not become the new content",
            |view| view.text().as_deref() == Some("again\n"),
        );
    }

    // Summary: A file that never existed does not get the "(deleted)" suffix on reload, and shows
    // its content once created.
    #[gpui::test]
    fn file_missing_from_the_start_is_failed_not_deleted(cx: &mut TestAppContext) {
        // Arrange: Open a path that does not exist.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("none.txt");
        let (dir, view, cx) = open_path(cx, dir, path.clone());

        // Act: Reload.
        reload_and_wait(&view, cx);

        // Assert: It stays as the notice message, and no marker is added.
        assert_eq!(view.read_with(cx, |view, cx| view.title(cx)), "none.txt");
        assert!(view.read_with(cx, |view, _| view.failure().is_some()));

        // Act: Create the file and reload.
        fs::write(dir.path().join("none.txt"), "now\n").unwrap();
        reload(&view, cx);

        // Assert: The content is shown.
        assert_eventually_in(&view, cx, "the content did not appear", |view| {
            view.text().as_deref() == Some("now\n")
        });
    }

    fn find_text(lines: usize, hits: &[(usize, &str)]) -> String {
        (0..lines)
            .map(|index| match hits.iter().find(|(line, _)| *line == index) {
                Some((_, text)) => format!("{text}\n"),
                None => format!("line {index}\n"),
            })
            .collect()
    }

    fn find_input(view: &Entity<FileView>, cx: &VisualTestContext) -> Entity<TextInput> {
        view.read_with(cx, |view, _| view.find.as_ref().unwrap().input.clone())
    }

    fn wait_for_find(view: &Entity<FileView>, cx: &mut VisualTestContext) {
        settle_find(view, cx);
        draw(cx);
    }

    fn settle_find(view: &Entity<FileView>, cx: &mut VisualTestContext) {
        assert_eventually_in(view, cx, "the search did not finish", |view| {
            !view
                .find
                .as_ref()
                .is_some_and(|find| find.state == FindState::Searching)
        });
    }

    fn deliver_find_result(view: &mut FileView, cx: &mut Context<FileView>) {
        let find = view.find.as_ref().unwrap();
        let from = find.current_range().unwrap().start;
        let matches = find.matches.to_vec();
        view.finish_find(matches, false, from, true, cx);
    }

    fn pending_before_and_after_query(
        view: &Entity<FileView>,
        cx: &mut VisualTestContext,
        text: &str,
    ) -> (bool, bool) {
        view.update(cx, |view, cx| {
            deliver_find_result(view, cx);
            let before = view.pending_find.is_some();
            let input = view.find.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_text(text, cx));
            view.research(None, cx);
            (before, view.pending_find.is_some())
        })
    }

    fn type_find(view: &Entity<FileView>, cx: &mut VisualTestContext, text: &str) {
        find_input(view, cx).update(cx, |input, cx| input.insert(text, cx));
        wait_for_find(view, cx);
    }

    fn set_find_text(view: &Entity<FileView>, cx: &mut VisualTestContext, text: &str) {
        find_input(view, cx).update(cx, |input, cx| input.set_text(text, cx));
        wait_for_find(view, cx);
    }

    fn find_label(view: &Entity<FileView>, cx: &VisualTestContext) -> String {
        view.read_with(cx, |view, cx| {
            view.find
                .as_ref()
                .unwrap()
                .count_label(ui::settings::language(cx))
        })
    }

    fn match_lines(view: &Entity<FileView>, cx: &VisualTestContext) -> Vec<usize> {
        view.read_with(cx, |view, _| {
            let file = view.file().unwrap();
            let find = view.find.as_ref().unwrap();
            find.matches
                .iter()
                .map(|range| file.line_of(range.start))
                .collect()
        })
    }

    fn current_match_line(view: &Entity<FileView>, cx: &VisualTestContext) -> Option<usize> {
        view.read_with(cx, |view, _| {
            let file = view.file()?;
            let find = view.find.as_ref()?;
            let range = find.matches.get(find.current?)?;
            Some(file.line_of(range.start))
        })
    }

    fn selection_line(view: &Entity<FileView>, cx: &VisualTestContext) -> Option<usize> {
        view.read_with(cx, |view, _| view.selection_span().map(|(line, _)| line))
    }

    fn input_has_focus(view: &Entity<FileView>, cx: &mut VisualTestContext) -> bool {
        let handle = find_input(view, cx).read_with(cx, |input, _| input.focus_handle().clone());
        cx.update(|window, _| handle.is_focused(window))
    }

    fn view_has_focus(view: &Entity<FileView>, cx: &mut VisualTestContext) -> bool {
        let handle = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, _| handle.is_focused(window))
    }

    fn scroll_view_to_line(view: &Entity<FileView>, cx: &mut VisualTestContext, line: usize) {
        view.update(cx, |view, cx| {
            let target = point(px(0.0), view.line_height() * line as f32);
            view.scroll_to(target, cx)
        });
        draw(cx);
    }

    fn give_line_background_a_unique_color(cx: &mut VisualTestContext) -> Hsla {
        let color = cx.update(|_, cx| {
            let theme = cx.global_mut::<Theme>();
            theme.selection.cursor_line = theme.accent.secondary;
            Hsla::from(theme.selection.cursor_line)
        });
        draw(cx);
        color
    }

    fn quads_of(cx: &mut VisualTestContext, color: Hsla) -> Vec<gpui::Quad> {
        cx.update(|window, _| {
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.background.as_solid() == Some(color))
                .collect()
        })
    }

    fn visible_bounds_of(cx: &mut VisualTestContext, color: Hsla) -> Vec<Bounds<Pixels>> {
        let scale = cx.update(|window, _| window.scale_factor());
        let logical = |value: gpui::ScaledPixels| px(value.0 / scale);
        quads_of(cx, color)
            .iter()
            .map(|quad| {
                let visible = quad.bounds.intersect(&quad.content_mask.bounds);
                Bounds::new(
                    point(logical(visible.origin.x), logical(visible.origin.y)),
                    size(logical(visible.size.width), logical(visible.size.height)),
                )
            })
            .collect()
    }

    fn row_bounds_at_top_scroll(
        view: &Entity<FileView>,
        cx: &VisualTestContext,
        line: usize,
    ) -> Bounds<Pixels> {
        let (bounds, _) = view.read_with(cx, |view, _| view.viewport());
        Bounds::new(
            point(bounds.left(), bounds.top() + px(LINE_HEIGHT * line as f32)),
            size(bounds.size.width, px(LINE_HEIGHT)),
        )
    }

    fn assert_numbers_muted_except(
        view: &Entity<FileView>,
        cx: &mut VisualTestContext,
        expected_primary_lines: &[usize],
    ) {
        view.read_with(cx, |view, cx| {
            let theme = Theme::of(cx);
            let numbers = view.painted_line_numbers.borrow();
            assert!(numbers.len() > 1, "{numbers:?}");
            for number in numbers.iter() {
                let expected = if expected_primary_lines.contains(&number.line_index) {
                    theme.text.primary
                } else {
                    theme.text.muted
                };
                assert_eq!(number.color, color(expected), "{number:?}");
            }
            for &line in expected_primary_lines {
                assert!(
                    numbers.iter().any(|number| number.line_index == line),
                    "{line}: {numbers:?}"
                );
            }
        });
    }

    // Summary: With nothing selected, only the cursor's line has a background across the whole
    // width of the view and only its number is in `text.primary`, and both follow the cursor.
    #[gpui::test]
    fn the_cursor_line_is_highlighted_and_follows_the_cursor(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\nthird");
        let background = give_line_background_a_unique_color(cx);

        // Assert: The first line's row is filled, and its number is in `text.primary`.
        assert_eq!(
            visible_bounds_of(cx, background),
            [row_bounds_at_top_scroll(&view, cx, 0)]
        );
        assert_numbers_muted_except(&view, cx, &[0]);

        // Act: Move the cursor down.
        cx.simulate_keystrokes("down");
        draw(cx);

        // Assert: The background and the number are those of the second line.
        assert_eq!(
            visible_bounds_of(cx, background),
            [row_bounds_at_top_scroll(&view, cx, 1)]
        );
        assert_numbers_muted_except(&view, cx, &[1]);
    }

    // Summary: With a selection, within a line or across lines, no line has the background, and
    // the number of the line with the selection's head stays in `text.primary`.
    #[gpui::test]
    fn a_selection_removes_the_line_background(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\nthird");
        let background = give_line_background_a_unique_color(cx);

        // Act: Select one character.
        cx.simulate_keystrokes("shift-right");
        draw(cx);

        // Assert: Nothing has the background, and the first number is in `text.primary`.
        assert_eq!(visible_bounds_of(cx, background), []);
        assert_numbers_muted_except(&view, cx, &[0]);

        // Act: Extend the selection to the next line.
        cx.simulate_keystrokes("shift-down");
        draw(cx);

        // Assert: Nothing has the background, and the number of the head's line is in
        // `text.primary`.
        assert_eq!(visible_bounds_of(cx, background), []);
        assert_numbers_muted_except(&view, cx, &[1]);

        // Act: Select backward from the third line to the second.
        cx.simulate_keystrokes("right down shift-up");
        draw(cx);

        // Assert: Nothing has the background, and only the upper number is in `text.primary`.
        assert_eq!(visible_bounds_of(cx, background), []);
        assert_numbers_muted_except(&view, cx, &[1]);
    }

    // GPUI lists overlapping quads in the order they were painted.
    // Summary: The cursor's line has one background, one find match and one caret, with the
    // background painted before the other two, and a selected find match removes the background.
    #[gpui::test]
    fn the_line_background_is_under_the_matches_and_the_caret(cx: &mut TestAppContext) {
        // Arrange: Open a file with "alpha" on the second line.
        let (_dir, view, cx) = open_view(cx, b"first\nbeta alpha");
        let background = give_line_background_a_unique_color(cx);

        // Act: Search for "alpha", which selects the match.
        cx.simulate_keystrokes("cmd-f");
        draw(cx);
        type_find(&view, cx, "alpha");

        // Assert: While the match is selected, nothing has the background.
        assert_eq!(visible_bounds_of(cx, background), []);

        // Act: Click on the same line outside the match.
        let target = point_of(&view, cx, 1, 1);
        cx.simulate_click(target, Modifiers::none());
        draw(cx);

        // Assert: There is one of each, and the background comes before the match and the caret.
        let (find_match, find_current, caret) = view.read_with(cx, |_, cx| {
            let theme = Theme::of(cx);
            (
                color(theme.status.find_match),
                color(theme.status.find_current),
                color(theme.text.primary),
            )
        });
        let painted: Vec<Hsla> = cx.update(|window, _| {
            window
                .painted_quads()
                .iter()
                .filter_map(|quad| quad.background.as_solid())
                .collect()
        });
        let places = |wanted: &[Hsla]| -> Vec<usize> {
            (0..painted.len())
                .filter(|&place| wanted.contains(&painted[place]))
                .collect()
        };
        let line = places(&[background]);
        let matches = places(&[find_match, find_current]);
        let caret = places(&[caret]);
        assert_eq!((line.len(), matches.len(), caret.len()), (1, 1, 1));
        assert!(line[0] < matches[0], "{line:?} {matches:?}");
        assert!(line[0] < caret[0], "{line:?} {caret:?}");
    }

    // Summary: Without focus, the cursor's line keeps its background and its number stays in
    // `text.primary`.
    #[gpui::test]
    fn the_cursor_line_is_highlighted_without_focus(cx: &mut TestAppContext) {
        // Arrange: Put the cursor on the second line.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\nthird");
        cx.simulate_keystrokes("down");
        let background = give_line_background_a_unique_color(cx);

        // Act: Take the focus away from the view.
        cx.update(|window, cx| window.blur(cx));
        draw(cx);

        // Assert: The view has no focus, and the second line keeps its background and its number is
        // in `text.primary`.
        assert!(!view_has_focus(&view, cx));
        assert_eq!(
            visible_bounds_of(cx, background),
            [row_bounds_at_top_scroll(&view, cx, 1)]
        );
        assert_numbers_muted_except(&view, cx, &[1]);
    }

    // Summary: While text is being composed, the cursor's line keeps its background.
    #[gpui::test]
    fn the_cursor_line_is_highlighted_while_composing(cx: &mut TestAppContext) {
        // Arrange: Open a three-line file and put the cursor on the second line.
        let (_dir, view, cx) = open_view(cx, b"first\nsecond\nthird");
        cx.simulate_keystrokes("down");
        let background = give_line_background_a_unique_color(cx);

        // Act: Compose a character.
        mark(&view, cx, "a");
        draw(cx);

        // Assert: The text is still being composed, and the second line's row is filled.
        assert!(view.read_with(cx, |view, _| view.marked.is_some()));
        assert_eq!(
            visible_bounds_of(cx, background),
            [row_bounds_at_top_scroll(&view, cx, 1)]
        );
    }

    // Summary: The background of a line scrolled partly above the view is clipped to the view.
    #[gpui::test]
    fn the_line_background_is_clipped_to_the_view(cx: &mut TestAppContext) {
        // Arrange: Open a 100-line file with the cursor on the first line, and make a conflict
        // whose bar puts the text below the top of the window.
        let (dir, view, cx) = open_view(cx, numbered_lines(100).as_bytes());
        cx.simulate_input("x");
        write_and_reload(&dir, &view, cx, &numbered_lines(90));
        assert_eventually_in(&view, cx, "no conflict arose", |view| view.has_conflict());
        let background = give_line_background_a_unique_color(cx);

        // Act: Scroll down by half a line.
        view.update(cx, |view, cx| {
            view.scroll_to(point(px(0.0), view.line_height() / 2.0), cx)
        });
        draw(cx);

        // Assert: The row starts above the view and is clipped at its top edge.
        let quads = quads_of(cx, background);
        assert_eq!(quads.len(), 1);
        let (bounds, _) = view.read_with(cx, |view, _| view.viewport());
        let top = f32::from(bounds.top()) * cx.update(|window, _| window.scale_factor());
        assert!(top > 0.0);
        assert!(quads[0].bounds.origin.y.0 < top);
        assert!((quads[0].content_mask.bounds.origin.y.0 - top).abs() < 0.5);
    }

    // Summary: Cmd plus F opens the bar and moves focus to the input, and a one-line range selected
    // in the view is put into the bar.
    #[gpui::test]
    fn cmd_f_opens_the_bar_with_the_selection_and_focuses_the_input(cx: &mut TestAppContext) {
        // Arrange: A view with "beta" selected on line 1 (1-based).
        let (_dir, view, cx) = open_view(cx, b"alpha beta gamma\nbeta\n");
        let from = point_of(&view, cx, 0, 6);
        let to = point_of(&view, cx, 0, 10);
        drag(cx, from, to);
        assert_eq!(selected(&view, cx).as_deref(), Some("beta"));

        // Act: Press Cmd plus F and wait for the search to finish.
        cx.simulate_keystrokes("cmd-f");
        wait_for_find(&view, cx);

        // Assert: The bar is open with the selected word in it, the input has focus, and two
        // matches are counted.
        assert!(view.read_with(cx, |view, _| view.find_open()));
        let text = find_input(&view, cx).read_with(cx, |input, _| input.text().to_owned());
        assert_eq!(text, "beta");
        assert!(input_has_focus(&view, cx));
        assert!(!view_has_focus(&view, cx));
        assert_eq!(find_label(&view, cx), "1/2");
    }

    // Summary: Cmd plus F with no selection opens with the term and toggles searched before closing
    // kept.
    #[gpui::test]
    fn cmd_f_without_selection_restores_the_previous_term(cx: &mut TestAppContext) {
        // Arrange: Search for "beta" with case sensitivity, close with Esc, and click the view to
        // clear the selection.
        let (_dir, view, cx) = open_view(cx, b"alpha beta gamma\nBeta\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "beta");
        cx.simulate_keystrokes("cmd-alt-c");
        cx.simulate_keystrokes("escape");
        let inside = point_of(&view, cx, 1, 2);
        cx.simulate_click(inside, Modifiers::none());
        assert_eq!(selected(&view, cx), None);

        // Act: Press Cmd plus F once more.
        cx.simulate_keystrokes("cmd-f");
        wait_for_find(&view, cx);

        // Assert: "beta" is in the bar, and only one match remains with case sensitivity still on.
        let text = find_input(&view, cx).read_with(cx, |input, _| input.text().to_owned());
        assert_eq!(text, "beta");
        assert_eq!(find_label(&view, cx), "1/1");
    }

    // Summary: Esc closes the bar and clears the highlight, focus returns to the view, and the
    // selection of the current match stays.
    #[gpui::test]
    fn escape_closes_the_bar_and_returns_focus_to_the_view(cx: &mut TestAppContext) {
        // Arrange: The state after searching for the text of the second line and getting one match.
        let (_dir, view, cx) = open_view(cx, b"line 0\nline 1\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "line 1");
        assert_eq!(find_label(&view, cx), "1/1");

        // Act: Press Esc.
        cx.simulate_keystrokes("escape");

        // Assert: The bar is closed, no matches remain as the source of highlights, the view has
        // focus, and the selection stays.
        assert!(!view.read_with(cx, |view, _| view.find_open()));
        assert!(view.read_with(cx, |view, _| view.find.as_ref().unwrap().matches.is_empty()));
        assert!(view_has_focus(&view, cx));
        assert_eq!(selected(&view, cx).as_deref(), Some("line 1"));
    }

    // Summary: Typing counts all matches, and the current match is the first one at or after the
    // first line on screen.
    #[gpui::test]
    fn typing_finds_all_and_starts_after_the_viewport_top(cx: &mut TestAppContext) {
        // Arrange: Scroll a 200-line file to line 50 (0-based), with
        // "needle" on lines 5, 100, and 150 (0-based).
        let text = find_text(
            200,
            &[(5, "a needle"), (100, "needle"), (150, "needle needle")],
        );
        let (_dir, view, cx) = open_view(cx, text.as_bytes());
        scroll_view_to_line(&view, cx, 50);
        cx.simulate_keystrokes("cmd-f");

        // Act: Type "needle".
        type_find(&view, cx, "needle");

        // Assert: Four match, the current one is the second, on line 100 (0-based), and that line
        // is selected.
        assert_eq!(match_lines(&view, cx), [5, 100, 150, 150]);
        assert_eq!(find_label(&view, cx), "2/4");
        assert_eq!(selection_line(&view, cx), Some(100));
    }

    // Summary: The highlight for matches is returned as the ranges within the line and whether each
    // is the current match.
    #[gpui::test]
    fn matches_on_a_line_are_split_into_current_and_others(cx: &mut TestAppContext) {
        // Arrange: A view containing a line with two "ab" on one line, where the first match is the
        // current one.
        let (_dir, view, cx) = open_view(cx, b"x ab ab\nab\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "ab");

        // Act: Ask for the highlights of line 1 (1-based) and line 2 (1-based).
        let (first, second) = view.read_with(cx, |view, _| {
            let find = view.find.as_ref().unwrap();
            (
                find.line_matches(0, 7).collect::<Vec<_>>(),
                find.line_matches(8, 10).collect::<Vec<_>>(),
            )
        });

        // Assert: Line 1 (1-based) has the current match and a faint one, and line 2 (1-based) has
        // only a faint one.
        assert_eq!(first, [(2..4, true), (5..7, false)]);
        assert_eq!(second, [(0..2, false)]);
    }

    // Summary: Enter and Cmd plus G go to the next match, Shift plus Enter and Cmd plus Shift plus
    // G go to the previous one, and it wraps around at the ends.
    #[gpui::test]
    fn keys_step_through_matches_and_wrap_at_the_ends(cx: &mut TestAppContext) {
        // Arrange: Searched in a file with "needle" on lines 3, 7, and 9 (0-based), with
        // the current one on line 3 (0-based).
        let text = find_text(20, &[(3, "needle"), (7, "needle"), (9, "needle")]);
        let (_dir, view, cx) = open_view(cx, text.as_bytes());
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        assert_eq!(selection_line(&view, cx), Some(3));

        // Act & Assert: Enter and Cmd plus G advance to 7 and then 9 (line indexes, 0-based) and
        // wrap around to 3 at the end.
        let mut seen = Vec::new();
        for keys in ["enter", "cmd-g", "enter"] {
            cx.simulate_keystrokes(keys);
            draw(cx);
            seen.push((find_label(&view, cx), selection_line(&view, cx)));
        }
        assert_eq!(
            seen,
            [
                ("2/3".to_owned(), Some(7)),
                ("3/3".to_owned(), Some(9)),
                ("1/3".to_owned(), Some(3))
            ]
        );

        // Act & Assert: Shift plus Enter wraps from index 3 past the end to 9 (line indexes,
        // 0-based), and Cmd plus Shift plus G and Shift plus Enter go back to 7 and then 3.
        let mut seen = Vec::new();
        for keys in ["shift-enter", "cmd-shift-g", "shift-enter"] {
            cx.simulate_keystrokes(keys);
            draw(cx);
            seen.push((find_label(&view, cx), selection_line(&view, cx)));
        }
        assert_eq!(
            seen,
            [
                ("3/3".to_owned(), Some(9)),
                ("2/3".to_owned(), Some(7)),
                ("1/3".to_owned(), Some(3))
            ]
        );
    }

    // Summary: If the current match is within the screen it does not scroll, and if outside it
    // shows that line in the middle.
    #[gpui::test]
    fn stepping_scrolls_only_when_the_match_is_off_screen(cx: &mut TestAppContext) {
        // Arrange: Search in a 200-line file scrolled to line 30 (0-based),
        // with matches on lines 40, 45, and 150 (0-based).
        let text = find_text(200, &[(40, "needle"), (45, "needle"), (150, "needle")]);
        let (_dir, view, cx) = open_view(cx, text.as_bytes());
        scroll_view_to_line(&view, cx, 30);
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        let top = f32::from(view.read_with(cx, |view, _| view.scroll().y));
        let (height, line_height) = view.read_with(cx, |view, _| {
            let (bounds, line_height) = view.viewport();
            (f32::from(bounds.size.height), f32::from(line_height))
        });
        let centered = |line: usize| line as f32 * line_height - (height - line_height) / 2.0;

        // Act: Advance from line 40 (0-based) to line 45 (0-based), which is within the screen.
        cx.simulate_keystrokes("enter");
        draw(cx);

        // Assert: The selection moves to line 45 (0-based), and the scroll does not move.
        assert_eq!(selection_line(&view, cx), Some(45));
        assert_eq!(scroll_of(&view, cx).1, top);

        // Act: Advance to line 150 (0-based), which is outside the screen.
        cx.simulate_keystrokes("enter");
        draw(cx);

        // Assert: Line 150 (0-based) is shown in the middle.
        assert_eq!(selection_line(&view, cx), Some(150));
        assert!((scroll_of(&view, cx).1 - centered(150)).abs() < 1.0);

        // Act: Wrap around and go back to line 40 (0-based), which is outside the screen.
        cx.simulate_keystrokes("enter");
        draw(cx);

        // Assert: Line 40 (0-based) is shown in the middle.
        assert_eq!(selection_line(&view, cx), Some(40));
        assert!((scroll_of(&view, cx).1 - centered(40)).abs() < 1.0);
    }

    // Summary: The current match becomes the selection, and Cmd plus C can copy its text.
    #[gpui::test]
    fn current_match_is_selected_and_copied(cx: &mut TestAppContext) {
        // Arrange: Search for "Needle" and "needle" without case sensitivity, and advance to the
        // second.
        let (_dir, view, cx) = open_view(cx, b"Needle\nxx needle\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        cx.simulate_keystrokes("enter");
        draw(cx);

        // Act: Press Cmd plus C.
        cx.simulate_keystrokes("cmd-c");

        // Assert: The selection is the byte range 3..9 on line 2 (1-based), and the clipboard holds
        // "needle".
        assert_eq!(
            view.read_with(cx, |view, _| view.selection_span()),
            Some((1, 3..9))
        );
        assert_eq!(clipboard_text(cx).as_deref(), Some("needle"));
    }

    // Summary: The toggle keys and buttons enable case sensitivity, whole word, and regex, and show
    // errors and no results.
    #[gpui::test]
    fn options_change_the_matches_and_report_errors(cx: &mut TestAppContext) {
        // Arrange: Search for "foo" (five matches: Foo, foo, FOO, the foo in foobar, and foo).
        let (_dir, view, cx) = open_view(cx, b"Foo foo FOO\nfoobar foo\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "foo");
        assert_eq!(find_label(&view, cx), "1/5");

        // Act & Assert: Cmd plus Option plus C makes it case-sensitive and gives three.
        cx.simulate_keystrokes("cmd-alt-c");
        wait_for_find(&view, cx);
        assert_eq!(find_label(&view, cx), "1/3");

        // Act & Assert: Cmd plus Option plus W makes it whole-word, drops the foo in foobar, and
        // gives two.
        cx.simulate_keystrokes("cmd-alt-w");
        wait_for_find(&view, cx);
        assert_eq!(find_label(&view, cx), "1/2");

        // Act & Assert: Pressing the whole-word button turns it off and returns to three.
        let button = cx.debug_bounds("find-word").unwrap().center();
        cx.simulate_click(button, Modifiers::none());
        wait_for_find(&view, cx);
        assert_eq!(find_label(&view, cx), "1/3");

        // Act & Assert: Entering a regex and searching for "o+" gives four matches with case
        // sensitivity.
        cx.simulate_keystrokes("cmd-alt-r");
        set_find_text(&view, cx, "o+");
        assert_eq!(find_label(&view, cx), "1/4");

        // Act & Assert: With an invalid regex, the state becomes an error and there are no matches.
        set_find_text(&view, cx, "(");
        assert_eq!(
            view.read_with(cx, |view, _| view.find.as_ref().unwrap().state),
            FindState::InvalidRegex
        );
        assert!(view.read_with(cx, |view, _| view.find.as_ref().unwrap().matches.is_empty()));

        // Act & Assert: A term that does not match gives "no results".
        set_find_text(&view, cx, "zzz");
        assert_eq!(find_label(&view, cx), "No results");

        // Act & Assert: The same state reads in Japanese once the language is switched.
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        assert_eq!(find_label(&view, cx), "結果なし");
    }

    // Summary: Reloading the content searches again, and the current match becomes the first one
    // after the cursor (or the range start if the cursor is inside a changed range).
    #[gpui::test]
    fn reload_searches_again_and_moves_the_current_match_to_the_first_after_the_cursor(
        cx: &mut TestAppContext,
    ) {
        // Arrange: In a file with matches on lines 3, 10, and 20 (0-based), advanced to the
        // second one on line 10 (0-based).
        let text = find_text(30, &[(3, "needle"), (10, "needle"), (20, "needle")]);
        let (dir, view, cx) = open_view(cx, text.as_bytes());
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!(find_label(&view, cx), "2/3");
        let reload_with = |content: String, cx: &mut VisualTestContext| {
            fs::write(dir.path().join("sample.txt"), &content).unwrap();
            view.update(cx, |view, cx| view.reload(cx));
            assert_eventually_in(&view, cx, "the reload did not finish", |view| {
                view.text().as_deref() == Some(content.as_str())
            });
            wait_for_find(&view, cx);
        };

        // Act: Delete the match on line 10 (0-based), add one on line 12 (0-based), and reload.
        reload_with(
            find_text(30, &[(3, "needle"), (12, "needle"), (20, "needle")]),
            cx,
        );

        // Assert: The matches are at 3, 12, and 20 (line indexes, 0-based). The cursor is at the
        // start of the deleted match, so the first one after it, on line 12 (0-based), becomes the
        // current match.
        assert_eq!(match_lines(&view, cx), [3, 12, 20]);
        assert_eq!(find_label(&view, cx), "2/3");
        assert_eq!(current_match_line(&view, cx), Some(12));

        // Act: Rewrite line 0 (0-based) into a long string, shift the byte position of
        // line 12 (0-based), and reload.
        reload_with(
            find_text(
                30,
                &[
                    (0, "changed"),
                    (3, "needle"),
                    (12, "needle"),
                    (20, "needle"),
                ],
            ),
            cx,
        );

        // Assert: The current match stays on the same line 12 (0-based).
        assert_eq!(find_label(&view, cx), "2/3");
        assert_eq!(current_match_line(&view, cx), Some(12));
    }

    // Summary: Over 20,000 the count shows "20000+".
    #[gpui::test]
    fn match_count_caps_at_20000(cx: &mut TestAppContext) {
        // Arrange: Search for "a" in a file with 20,001 lines that are all "a".
        let over = "a\n".repeat(20_001);
        let (_dir, view, cx) = open_view(cx, over.as_bytes());
        cx.simulate_keystrokes("cmd-f");

        // Act: Type "a".
        type_find(&view, cx, "a");

        // Assert: It is cut off at 20,000, and the count is "1/20000+".
        assert_eq!(find_label(&view, cx), "1/20000+");
        assert_eq!(match_lines(&view, cx).len(), 20_000);
    }

    // Summary: If there are exactly 20,000 matches, the "+" for cutoff is not added.
    #[gpui::test]
    fn exactly_20000_matches_are_not_marked_as_capped(cx: &mut TestAppContext) {
        // Arrange: Open a file with 20,000 lines that are all "a" and press Cmd plus F.
        let exact = "a\n".repeat(20_000);
        let (_dir, view, cx) = open_view(cx, exact.as_bytes());
        cx.simulate_keystrokes("cmd-f");

        // Act: Type "a".
        type_find(&view, cx, "a");

        // Assert: The count is "1/20000".
        assert_eq!(find_label(&view, cx), "1/20000");
    }

    // Summary: Enter during a conversion, and Enter right after a conversion is committed, do not
    // move to the next match.
    #[gpui::test]
    fn enter_during_ime_composition_does_not_step(cx: &mut TestAppContext) {
        // Arrange: In a file with three lines of two hiragana characters (a, i) and one line of only
        // the first, search for the committed first character and get four matches.
        let (_dir, view, cx) = open_view(cx, "あい\nあい\nあい\nあ\n".as_bytes());
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "あ");
        assert_eq!(find_label(&view, cx), "1/4");
        let mut handler = ui::text_input::TextInputHandler {
            input: find_input(&view, cx),
        };

        // Act: Put the second hiragana character into conversion and press Enter.
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "い", None, window, cx)
        });
        cx.simulate_keystrokes("enter");
        draw(cx);

        // Assert: Enter during a conversion does not move the current match, and the text being
        // converted is not searched.
        assert_eq!(find_label(&view, cx), "1/4");

        // Act: Commit the conversion and press Enter.
        cx.update(|window, cx| handler.replace_text_in_range(None, "い", window, cx));
        wait_for_find(&view, cx);
        assert_eq!(find_label(&view, cx), "1/3");
        cx.simulate_keystrokes("enter");
        draw(cx);

        // Assert: The committing Enter is skipped, and the current match is still the first.
        assert_eq!(find_label(&view, cx), "1/3");

        // Act: Press Enter once more.
        cx.simulate_keystrokes("enter");
        draw(cx);

        // Assert: It moves to the next and becomes the second.
        assert_eq!(find_label(&view, cx), "2/3");
    }

    // Summary: Pressing Cmd plus A in the bar selects the bar's content, the view's selection does
    // not become everything, and the next input replaces the content.
    #[gpui::test]
    fn cmd_a_in_the_bar_selects_only_the_bar_text(cx: &mut TestAppContext) {
        // Arrange: Search for "line".
        let (_dir, view, cx) = open_view(cx, b"line 0\nline 1\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "line");

        // Act: Press Cmd plus A and type "0".
        cx.simulate_keystrokes("cmd-a");
        type_find(&view, cx, "0");

        // Assert: The bar holds only "0", and the view's selection does not become everything.
        let text = find_input(&view, cx).read_with(cx, |input, _| input.text().to_owned());
        assert_eq!(text, "0");
        assert_ne!(selected(&view, cx).as_deref(), Some("line 0\nline 1\n"));
    }

    // Summary: Discarding the find bar raises a cancel flag on the search running in the
    // background.
    #[gpui::test]
    fn dropping_the_find_bar_cancels_the_running_search(cx: &mut TestAppContext) {
        // Arrange: A search has started running (its result is not yet taken in).
        let (_dir, view, cx) = open_view(cx, b"needle\n");
        cx.simulate_keystrokes("cmd-f");
        find_input(&view, cx).update(cx, |input, cx| input.insert("needle", cx));
        let cancel = view.read_with(cx, |view, _| view.find.as_ref().unwrap().cancel_flag());
        assert!(!cancel.load(Ordering::Relaxed));

        // Act: Discard the find bar.
        view.update(cx, |view, _| view.find = None);

        // Assert: The cancel flag is raised.
        assert!(cancel.load(Ordering::Relaxed));
    }

    // Summary: Searching again with an empty input or an invalid regex discards the jump target
    // from before redrawing.
    #[gpui::test]
    fn invalid_queries_discard_the_pending_jump(cx: &mut TestAppContext) {
        // Arrange: A state where the search for "needle" has finished.
        let (_dir, view, cx) = open_view(cx, b"a\nneedle\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");

        // Act: Take in the jump target before redrawing, then empty the bar and search again.
        let emptied = pending_before_and_after_query(&view, cx, "");

        // Assert: The jump target taken in is gone after the search.
        assert_eq!(emptied, (true, false));

        // Arrange: A state where "needle" was searched as a regex and finished.
        view.update(cx, |view, cx| {
            view.toggle_find_option(|options| options.regex = true, cx)
        });
        type_find(&view, cx, "needle");

        // Act: Take in the jump target before redrawing, then search again with an invalid regex.
        let invalid = pending_before_and_after_query(&view, cx, "(");

        // Assert: The jump target taken in is gone after the search.
        assert_eq!(invalid, (true, false));
    }

    // Summary: When a reload fails, the matches and the jump target from before redrawing
    // disappear.
    #[gpui::test]
    fn failed_reload_discards_matches_and_pending_jump(cx: &mut TestAppContext) {
        // Arrange: A state where the search for "needle" has finished.
        let (_dir, view, cx) = open_view(cx, b"a\nneedle\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");

        // Act: Take in the jump target before redrawing, then make the reload fail.
        let (before, after) = view.update(cx, |view, cx| {
            deliver_find_result(view, cx);
            let before = view.pending_find.is_some();
            let generation = view.generation;
            view.finish_load(generation, Err(ReadFileError::Binary), cx);
            let matches = view.find.as_ref().unwrap().matches.len();
            (before, (view.pending_find.is_some(), matches))
        });

        // Assert: The view is in the failed state, with no jump target and no matches.
        assert!(before);
        assert_eq!(after, (false, 0));
        assert!(view.read_with(cx, |view, _| view.failure().is_some()));
    }

    // Summary: Changing the input during a search stops the previous search, and the final count is
    // for the new input.
    #[gpui::test]
    fn changing_the_input_during_a_search_stops_it_and_keeps_the_new_count(
        cx: &mut TestAppContext,
    ) {
        // Arrange: In a file with two "aa" lines and three "bb" lines, the "aa" search has started
        // running (its result is not yet taken in).
        let (_dir, view, cx) = open_view(cx, b"aa\naa\nbb\nbb\nbb\n");
        cx.simulate_keystrokes("cmd-f");
        find_input(&view, cx).update(cx, |input, cx| input.insert("aa", cx));
        let first = view.read_with(cx, |view, _| view.find.as_ref().unwrap().cancel_flag());

        // Act: Change the input to "bb" before the search finishes.
        find_input(&view, cx).update(cx, |input, cx| input.set_text("bb", cx));
        wait_for_find(&view, cx);

        // Assert: The previous search has its cancel flag raised, and the count is for "bb".
        assert!(first.load(Ordering::Relaxed));
        assert_eq!(find_label(&view, cx), "1/3");
        assert_eq!(match_lines(&view, cx), [2, 3, 4]);
    }

    // Summary: Reloading the content during a search stops the previous search, and the final count
    // is for the new content.
    #[gpui::test]
    fn reloading_during_a_search_stops_it_and_keeps_the_new_count(cx: &mut TestAppContext) {
        // Arrange: In a file with two "aa" lines, the "aa" search has started running (its result
        // is not yet taken in).
        let (_dir, view, cx) = open_view(cx, b"aa\naa\nbb\n");
        cx.simulate_keystrokes("cmd-f");
        find_input(&view, cx).update(cx, |input, cx| input.insert("aa", cx));
        let first = view.read_with(cx, |view, _| view.find.as_ref().unwrap().cancel_flag());

        // Act: Before the search finishes, reload into content with four "aa" lines.
        view.update(cx, |view, cx| {
            let generation = view.generation;
            let file = TextFile::new("aa\naa\naa\naa\n".to_owned());
            view.finish_load(generation, Ok(fetched(view, file)), cx);
        });
        wait_for_find(&view, cx);

        // Assert: The previous search has its cancel flag raised, and the count is for the new
        // content.
        assert!(first.load(Ordering::Relaxed));
        assert_eq!(find_label(&view, cx), "1/4");
        assert_eq!(match_lines(&view, cx), [0, 1, 2, 3]);
    }

    // Summary: Pressing the case-sensitivity and regex buttons enables each toggle.
    #[gpui::test]
    fn case_and_regex_buttons_change_the_matches(cx: &mut TestAppContext) {
        // Arrange: Search for "fo+" (without regex, there is no literal "fo+").
        let (_dir, view, cx) = open_view(cx, b"Foo foo FOO\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "fo+");
        assert_eq!(find_label(&view, cx), "No results");

        // Act & Assert: Pressing the regex button gives three matches without case sensitivity.
        let regex = cx.debug_bounds("find-regex").unwrap().center();
        cx.simulate_click(regex, Modifiers::none());
        wait_for_find(&view, cx);
        assert_eq!(find_label(&view, cx), "1/3");

        // Act & Assert: Pressing the case-sensitivity button gives one match with case sensitivity.
        let case = cx.debug_bounds("find-case").unwrap().center();
        cx.simulate_click(case, Modifiers::none());
        wait_for_find(&view, cx);
        assert_eq!(find_label(&view, cx), "1/1");
    }

    // Summary: When a jump to a match is applied during drawing, the next frame is requested to
    // draw its result.
    #[gpui::test]
    fn applying_a_find_jump_while_painting_requests_another_frame(cx: &mut TestAppContext) {
        // Arrange: A state where the search for "needle" has finished and the previous frame's
        // requests are used up.
        let (_dir, view, cx) = open_view(cx, b"a\nneedle\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        advance_frame(cx);

        // Act: Take in the jump target and have drawing apply it.
        view.update(cx, deliver_find_result);
        cx.run_until_parked();
        let applied = view.read_with(cx, |view, _| view.pending_find.is_none());
        let requested = cx.update(|window, cx| window.simulate_next_frame(cx));

        // Assert: The jump target is applied, and there is at least one next-frame request.
        assert!(applied);
        assert!(requested > 0);
    }

    fn doc(view: &Entity<FileView>, cx: &VisualTestContext) -> String {
        view.read_with(cx, |view, _| view.text().unwrap())
    }

    fn anchor_of(view: &Entity<FileView>, cx: &VisualTestContext) -> (usize, usize) {
        view.read_with(cx, |view, _| view.anchor_pos())
    }

    fn put_cursor(
        view: &Entity<FileView>,
        cx: &mut VisualTestContext,
        anchor: (usize, usize),
        head: (usize, usize),
    ) {
        view.update(cx, |view, cx| {
            let pos = |(line, byte)| Pos { line, byte };
            view.set_cursor(Cursor::range(pos(anchor), pos(head)), cx)
        });
    }

    fn mark(view: &Entity<FileView>, cx: &mut VisualTestContext, text: &str) {
        view.update_in(cx, |view, window, cx| {
            view.replace_and_mark_text_in_range(None, text, None, window, cx)
        });
    }

    fn commit(view: &Entity<FileView>, cx: &mut VisualTestContext, text: &str) {
        view.update_in(cx, |view, window, cx| {
            view.replace_text_in_range(None, text, window, cx)
        });
    }

    fn press_enter(view: &Entity<FileView>, cx: &mut VisualTestContext) {
        view.update_in(cx, |view, window, cx| view.insert_newline(window, cx));
    }

    // Summary: Typed characters go in at the cursor, and the cursor moves after the inserted text.
    #[gpui::test]
    fn typed_characters_are_inserted_at_the_cursor(cx: &mut TestAppContext) {
        // Arrange: Open a two-line file and put the cursor after the first character (1-based) of
        // line 2 (1-based).
        let (_dir, view, cx) = open_view(cx, b"ab\ncd\n");
        put_cursor(&view, cx, (1, 1), (1, 1));

        // Act: Type "xy" with keys, and insert a hiragana character through the IME path.
        cx.simulate_input("xy");
        commit(&view, cx, "あ");

        // Assert: "xy" and the hiragana character are inserted after "c", and the cursor is after
        // the hiragana character (1 + 2 + 3 bytes).
        assert_eq!(doc(&view, cx), "ab\ncxyあd\n");
        assert_eq!(cursor_of(&view, cx), (1, 6));
        assert_eq!(anchor_of(&view, cx), (1, 6));
    }

    // Summary: Typing over a selected range replaces the range, and the cursor moves after the
    // inserted text.
    #[gpui::test]
    fn typing_over_a_selection_replaces_it(cx: &mut TestAppContext) {
        // Arrange: In "ab\ncd", select from "b" on the line `y` = 0 to "c" on the line `y` = 1, in
        // the backward direction.
        let (_dir, view, cx) = open_view(cx, b"ab\ncd\n");
        put_cursor(&view, cx, (1, 1), (0, 1));

        // Act: Type "Z".
        cx.simulate_input("Z");

        // Assert: The selected range is replaced by "Z", the cursor is after "Z", and there is no
        // range.
        assert_eq!(doc(&view, cx), "aZd\n");
        assert_eq!(cursor_of(&view, cx), (0, 2));
        assert_eq!(anchor_of(&view, cx), (0, 2));
    }

    // Summary: Enter in an LF file inserts LF and the indent of the line up to the cursor.
    #[gpui::test]
    fn enter_inserts_the_files_line_ending_and_the_indent(cx: &mut TestAppContext) {
        // Arrange: A file with an indented line using LF.
        let (_dir, view, cx) = open_view(cx, b"    fn a() {\n");

        // Act: Press Enter at the line end.
        put_cursor(&view, cx, (0, 12), (0, 12));
        cx.simulate_keystrokes("enter");

        // Assert: LF and four spaces are inserted, and the cursor is after the indent of the new
        // line.
        assert_eq!(doc(&view, cx), "    fn a() {\n    \n");
        assert_eq!(cursor_of(&view, cx), (1, 4));

        // Act: Press Enter in the middle of the indent (after the second space).
        put_cursor(&view, cx, (0, 2), (0, 2));
        cx.simulate_keystrokes("enter");

        // Assert: Only the two spaces before the cursor are carried over to the new line.
        assert_eq!(doc(&view, cx), "  \n    fn a() {\n    \n");
        assert_eq!(cursor_of(&view, cx), (1, 2));
    }

    // Summary: Enter in a CRLF file replaces the selected range with CRLF and the line's indent.
    #[gpui::test]
    fn enter_in_a_crlf_file_inserts_crlf_and_replaces_the_selection(cx: &mut TestAppContext) {
        // Arrange: A CRLF file with a line indented with a tab.
        let (_dir, view, cx) = open_view(cx, b"\tx = 1\r\n");

        // Act: Select "x" and press Enter.
        put_cursor(&view, cx, (0, 1), (0, 2));
        cx.simulate_keystrokes("enter");

        // Assert: "x" is replaced by CRLF and a tab, and the newline stays CRLF.
        assert_eq!(doc(&view, cx), "\t\r\n\t = 1\r\n");
        assert_eq!(cursor_of(&view, cx), (1, 1));
    }

    // Summary: Tab inserts the file's indent (a tab, spaces of the detected width, or four spaces
    // if undetected) up to the next indent position.
    #[gpui::test]
    fn tab_inserts_the_files_indent_up_to_the_next_stop(cx: &mut TestAppContext) {
        // Arrange: A table of file contents, cursor positions, and the line after Tab.
        let cases: [(&[u8], (usize, usize), &str); 5] = [
            (b"fn a() {\n\tb();\n\tc();\n}\n", (3, 0), "\t}"),
            (b"a:\n  b:\n    c: 1\n  d: 2\n", (0, 1), "a :"),
            (b"a:\n  b:\n    c: 1\n  d: 2\n", (0, 0), "  a:"),
            (b"a\nb\n", (0, 1), "a   "),
            (b"a\nb\n", (1, 0), "    b"),
        ];
        for (content, (line, byte), expected) in cases {
            let (_dir, view, cx) = open_view(cx, content);
            put_cursor(&view, cx, (line, byte), (line, byte));

            // Act: Press Tab.
            cx.simulate_keystrokes("tab");

            // Assert: The line becomes the string expected for each case.
            let text = doc(&view, cx);
            assert_eq!(text.lines().nth(line).unwrap(), expected, "{content:?}");
        }
    }

    // Summary: Tab with a selected range indents those lines together (except empty lines and a
    // line where the range ends at its start), and Shift plus Tab undoes it.
    #[gpui::test]
    fn tab_and_shift_tab_indent_and_outdent_the_selected_lines(cx: &mut TestAppContext) {
        // Arrange: In a four-line file with an empty line in between, select from the start of the
        // line `y` = 0 to the first character (1-based) of the line `y` = 2.
        let (_dir, view, cx) = open_view(cx, b"a\n\nb\nc\n");
        put_cursor(&view, cx, (0, 0), (2, 1));

        // Act: Press Tab.
        cx.simulate_keystrokes("tab");

        // Assert: Only the non-empty lines `y` = 0 and 2 are indented with four spaces, and the
        // selection stays the original range (from the start to after "b").
        assert_eq!(doc(&view, cx), "    a\n\n    b\nc\n");
        assert_eq!(anchor_of(&view, cx), (0, 0));
        assert_eq!(cursor_of(&view, cx), (2, 5));

        // Act: Press Shift plus Tab.
        cx.simulate_keystrokes("shift-tab");

        // Assert: It returns to the original, and the range is also the original.
        assert_eq!(doc(&view, cx), "a\n\nb\nc\n");
        assert_eq!(anchor_of(&view, cx), (0, 0));
        assert_eq!(cursor_of(&view, cx), (2, 1));

        // Act: Select so that the range ends at the start of the line `y` = 3, and press Tab.
        put_cursor(&view, cx, (2, 0), (3, 0));
        cx.simulate_keystrokes("tab");

        // Assert: The line `y` = 3 is not indented.
        assert_eq!(doc(&view, cx), "a\n\n    b\nc\n");
    }

    // Summary: Shift plus Tab with no range removes one indent level of the cursor's line and
    // shifts the cursor left.
    #[gpui::test]
    fn shift_tab_without_a_selection_outdents_the_cursor_line(cx: &mut TestAppContext) {
        // Arrange: A line indented with eight spaces and a line indented with a tab.
        let (_dir, view, cx) = open_view(cx, b"        x\n\ty\n");

        // Act: Press Shift plus Tab on the line `y` = 0.
        put_cursor(&view, cx, (0, 8), (0, 8));
        cx.simulate_keystrokes("shift-tab");

        // Assert: Four spaces are removed, and the cursor moves four to the left.
        assert_eq!(doc(&view, cx), "    x\n\ty\n");
        assert_eq!(cursor_of(&view, cx), (0, 4));

        // Act: Press Shift plus Tab before the indent of the line `y` = 1.
        put_cursor(&view, cx, (1, 0), (1, 0));
        cx.simulate_keystrokes("shift-tab");

        // Assert: The tab is removed, and the cursor stays at the line start.
        assert_eq!(doc(&view, cx), "    x\ny\n");
        assert_eq!(cursor_of(&view, cx), (1, 0));
    }

    // Summary: Backspace and Delete remove one grapheme (including combining characters and emoji
    // sequences) or the selected range, and remove the newline at a line boundary.
    #[gpui::test]
    fn backspace_and_delete_remove_a_grapheme_or_the_selection(cx: &mut TestAppContext) {
        // Arrange: A two-line file containing a kana with a combining dakuten and a family emoji.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let content = format!("a\u{304b}\u{3099}b\n{family}x\n");
        let (_dir, view, cx) = open_view(cx, content.as_bytes());

        // Act: Press Backspace after the kana with the dakuten.
        put_cursor(&view, cx, (0, 7), (0, 7));
        cx.simulate_keystrokes("backspace");

        // Assert: The whole combining character is removed, and the cursor is after "a".
        assert_eq!(doc(&view, cx), format!("ab\n{family}x\n"));
        assert_eq!(cursor_of(&view, cx), (0, 1));

        // Act: Press Delete at the start of the line `y` = 1.
        put_cursor(&view, cx, (1, 0), (1, 0));
        cx.simulate_keystrokes("delete");

        // Assert: The emoji sequence is removed as one.
        assert_eq!(doc(&view, cx), "ab\nx\n");

        // Act: Press Backspace at the start of the line `y` = 1.
        cx.simulate_keystrokes("backspace");

        // Assert: The lines join, and the cursor is at the boundary.
        assert_eq!(doc(&view, cx), "abx\n");
        assert_eq!(cursor_of(&view, cx), (0, 2));

        // Act: Select the range "bx" and press Delete.
        put_cursor(&view, cx, (0, 1), (0, 3));
        cx.simulate_keystrokes("delete");

        // Assert: Only the range is removed (not one character at a time).
        assert_eq!(doc(&view, cx), "a\n");
        assert_eq!(cursor_of(&view, cx), (0, 1));

        // Act: Press Delete at the line end.
        cx.simulate_keystrokes("delete");

        // Assert: The newline is removed, joining with the last empty line.
        assert_eq!(doc(&view, cx), "a");
    }

    // Summary: A deletion that joins lines in a CRLF file removes both characters of CRLF together.
    #[gpui::test]
    fn joining_lines_removes_the_whole_crlf(cx: &mut TestAppContext) {
        // Arrange: A CRLF file with two lines.
        let (_dir, view, cx) = open_view(cx, b"ab\r\ncd\r\n");

        // Act: Press Backspace at the start of the line `y` = 1.
        put_cursor(&view, cx, (1, 0), (1, 0));
        cx.simulate_keystrokes("backspace");

        // Assert: The whole CRLF is removed, and the cursor is at the boundary.
        assert_eq!(doc(&view, cx), "abcd\r\n");
        assert_eq!(cursor_of(&view, cx), (0, 2));

        // Act: Press Delete at the line end.
        put_cursor(&view, cx, (0, 4), (0, 4));
        cx.simulate_keystrokes("delete");

        // Assert: The whole CRLF is removed.
        assert_eq!(doc(&view, cx), "abcd");
    }

    // Summary: Backspace at the document start and Delete at the document end remove nothing.
    #[gpui::test]
    fn backspace_at_the_start_and_delete_at_the_end_do_nothing(cx: &mut TestAppContext) {
        // Arrange: A one-line file.
        let (_dir, view, cx) = open_view(cx, b"ab");
        let (pins, _subscription) = pin_counter(&view, cx);

        // Act: Press Backspace at the start and Delete at the end.
        put_cursor(&view, cx, (0, 0), (0, 0));
        cx.simulate_keystrokes("backspace");
        put_cursor(&view, cx, (0, 2), (0, 2));
        cx.simulate_keystrokes("delete");

        // Assert: The document is unchanged, and no edit notification is emitted.
        assert_eq!(doc(&view, cx), "ab");
        assert_eq!(pins.get(), 0);
    }

    // Summary: Option plus Backspace and Option plus Delete remove a word, Cmd plus Backspace
    // removes to the line start, Cmd plus Delete removes to the line end, and at a line start or
    // end they remove the newline.
    #[gpui::test]
    fn word_and_line_deletions_remove_by_unit(cx: &mut TestAppContext) {
        // Arrange: A line of an English word, an underscore, and Japanese (kanji and katakana) in a
        // row, and a following line.
        let (_dir, view, cx) = open_view(cx, "foo bar_baz  日本語テキスト\nnext\n".as_bytes());
        put_cursor(&view, cx, (0, 34), (0, 34));

        // Act: Press Option plus Backspace three times from the line end.
        cx.simulate_keystrokes("alt-backspace");

        // Assert: The first press removes only the katakana run.
        assert_eq!(doc(&view, cx), "foo bar_baz  日本語\nnext\n");

        // Act: Press once more.
        cx.simulate_keystrokes("alt-backspace");

        // Assert: Only the kanji run is removed.
        assert_eq!(doc(&view, cx), "foo bar_baz  \nnext\n");

        // Act: Press once more.
        cx.simulate_keystrokes("alt-backspace");

        // Assert: "bar_baz" (alphanumerics and underscore) is removed across the blank.
        assert_eq!(doc(&view, cx), "foo \nnext\n");

        // Act: Place the cursor at the line start and press Option plus Delete.
        put_cursor(&view, cx, (0, 0), (0, 0));
        cx.simulate_keystrokes("alt-delete");

        // Assert: Only "foo" is removed.
        assert_eq!(doc(&view, cx), " \nnext\n");

        // Act: Press Cmd plus Delete from the middle of the line.
        put_cursor(&view, cx, (1, 2), (1, 2));
        cx.simulate_keystrokes("cmd-delete");

        // Assert: From the cursor to the line end is removed.
        assert_eq!(doc(&view, cx), " \nne\n");

        // Act: Press Cmd plus Backspace from the middle of the line.
        put_cursor(&view, cx, (1, 1), (1, 1));
        cx.simulate_keystrokes("cmd-backspace");

        // Assert: From the line start to the cursor is removed.
        assert_eq!(doc(&view, cx), " \ne\n");

        // Act: Press Cmd plus Backspace at the line start.
        cx.simulate_keystrokes("cmd-backspace");

        // Assert: It joins with the previous line.
        assert_eq!(doc(&view, cx), " e\n");
        assert_eq!(cursor_of(&view, cx), (0, 1));

        // Act: Press Cmd plus Delete at the line end.
        put_cursor(&view, cx, (0, 2), (0, 2));
        cx.simulate_keystrokes("cmd-delete");

        // Assert: It joins with the next (empty) line.
        assert_eq!(doc(&view, cx), " e");

        // Act: Select a range and press Option plus Backspace.
        put_cursor(&view, cx, (0, 0), (0, 1));
        cx.simulate_keystrokes("alt-backspace");

        // Assert: Only the range is removed.
        assert_eq!(doc(&view, cx), "e");
    }

    // Summary: Copy and cut act on the range if there is one, and otherwise on the whole cursor
    // line (including its newline).
    #[gpui::test]
    fn copy_and_cut_use_the_selection_or_the_whole_line(cx: &mut TestAppContext) {
        // Arrange: A three-line file (the last line has no newline).
        let (_dir, view, cx) = open_view(cx, b"one\ntwo\nthree");

        // Act: Copy on the line `y` = 1 with no range.
        put_cursor(&view, cx, (1, 1), (1, 1));
        cx.simulate_keystrokes("cmd-c");

        // Assert: The whole line with its newline goes on the clipboard, and the document is
        // unchanged.
        assert_eq!(clipboard_text(cx), Some("two\n".to_owned()));
        assert_eq!(doc(&view, cx), "one\ntwo\nthree");

        // Act: Select from "ne" on the line `y` = 0 to "tw" on the line `y` = 1 and cut.
        put_cursor(&view, cx, (0, 1), (1, 2));
        cx.simulate_keystrokes("cmd-x");

        // Assert: Only the range moves to the clipboard, and the cursor is at the cut position.
        assert_eq!(clipboard_text(cx), Some("ne\ntw".to_owned()));
        assert_eq!(doc(&view, cx), "oo\nthree");
        assert_eq!(cursor_of(&view, cx), (0, 1));

        // Act: Cut on the line `y` = 0 with no range.
        cx.simulate_keystrokes("cmd-x");

        // Assert: The whole line (including the newline) moves, and the line `y` = 1 becomes the
        // line `y` = 0.
        assert_eq!(clipboard_text(cx), Some("oo\n".to_owned()));
        assert_eq!(doc(&view, cx), "three");
        assert_eq!(cursor_of(&view, cx), (0, 0));

        // Act: Cut on the last line (no newline).
        cx.simulate_keystrokes("cmd-x");

        // Assert: The line with no newline moves as is, and the document becomes empty.
        assert_eq!(clipboard_text(cx), Some("three".to_owned()));
        assert_eq!(doc(&view, cx), "");
    }

    // Summary: Pasting into a CRLF file normalizes all newlines to CRLF and puts the cursor after
    // the pasted text.
    #[gpui::test]
    fn paste_into_a_crlf_file_converts_newlines_to_crlf(cx: &mut TestAppContext) {
        // Arrange: A CRLF file and a clipboard with a mix of LF, CRLF, and CR.
        let (_dir, view, cx) = open_view(cx, b"x\r\ny\r\n");
        set_clipboard(cx, "a\nb\r\nc\rd");
        put_cursor(&view, cx, (0, 1), (0, 1));

        // Act: Paste after "x" on the line `y` = 0.
        cx.simulate_keystrokes("cmd-v");

        // Assert: All newlines become CRLF, and the cursor is after the pasted text.
        assert_eq!(doc(&view, cx), "xa\r\nb\r\nc\r\nd\r\ny\r\n");
        assert_eq!(cursor_of(&view, cx), (3, 1));
    }

    // Summary: Pasting into an LF file replaces the selected range and normalizes CRLF and CR to
    // LF.
    #[gpui::test]
    fn paste_into_an_lf_file_replaces_the_selection_and_converts_to_lf(cx: &mut TestAppContext) {
        // Arrange: An LF file and a clipboard containing CRLF and CR.
        let (_dir, view, cx) = open_view(cx, b"x\ny\n");
        set_clipboard(cx, "p\r\nq\rr");
        put_cursor(&view, cx, (0, 0), (1, 1));

        // Act: Select "x\ny" and paste.
        cx.simulate_keystrokes("cmd-v");

        // Assert: The range is replaced, and all newlines are LF.
        assert_eq!(doc(&view, cx), "p\nq\nr\n");
    }

    // Summary: Text being converted does not enter the document, appears in the UTF-16 range and
    // the displayed line, and enters the document when committed.
    #[gpui::test]
    fn marked_text_stays_out_of_the_document_until_committed(cx: &mut TestAppContext) {
        // Arrange: A file with the cursor after the "a" of "ab".
        let (_dir, view, cx) = open_view(cx, b"ab\n");
        put_cursor(&view, cx, (0, 1), (0, 1));
        let (pins, _subscription) = pin_counter(&view, cx);

        // Act: Put a four-character Japanese reading ("sekkei") into conversion.
        mark(&view, cx, "せっけい");
        draw(cx);

        // Assert: The document is unchanged, the converting range is 1..5 in UTF-16, the selection
        // is after the text being converted, and no edit notification is emitted.
        assert_eq!(doc(&view, cx), "ab\n");
        assert_eq!(
            view.read_with(cx, |view, _| view.marked_text().map(str::to_owned)),
            Some("せっけい".to_owned())
        );
        let (marked, selection) = view.update_in(cx, |view, window, cx| {
            (
                view.marked_text_range(window, cx),
                view.selected_text_range(false, window, cx).unwrap().range,
            )
        });
        assert_eq!((marked, selection), (Some(1..5), 5..5));
        assert_eq!(pins.get(), 0);

        // Assert: The displayed line has the text being converted at the cursor position.
        assert_eq!(
            view.read_with(cx, |view, _| view.line_display(0).0),
            "aせっけいb"
        );

        // Act: Change the text being converted to the word for "design" and commit.
        mark(&view, cx, "せっけ");
        commit(&view, cx, "設計");

        // Assert: The word is in the document, no conversion is in progress, the cursor is after
        // the word, and one edit notification is emitted.
        assert_eq!(doc(&view, cx), "a設計b\n");
        assert_eq!(
            view.read_with(cx, |view, _| view.marked_text().map(str::to_owned)),
            None
        );
        assert_eq!(cursor_of(&view, cx), (0, 7));
        assert_eq!(pins.get(), 1);
    }

    // Summary: When a range was selected before a conversion starts, the selected range is deleted
    // at the start of the conversion and does not come back even if the conversion is canceled.
    #[gpui::test]
    fn starting_a_composition_over_a_selection_removes_the_selection(cx: &mut TestAppContext) {
        // Arrange: Select "b" of "abc".
        let (_dir, view, cx) = open_view(cx, b"abc\n");
        put_cursor(&view, cx, (0, 1), (0, 2));

        // Act: Start a conversion, then cancel with an empty string.
        mark(&view, cx, "に");
        let started = doc(&view, cx);
        mark(&view, cx, "");

        // Assert: "b" is gone at the conversion start, does not return after the cancel, and no
        // conversion is in progress.
        assert_eq!(started, "ac\n");
        assert_eq!(doc(&view, cx), "ac\n");
        assert_eq!(
            view.read_with(cx, |view, _| view.marked_text().map(str::to_owned)),
            None
        );
        assert_eq!(cursor_of(&view, cx), (0, 1));
    }

    // Summary: Enter during a conversion and Enter right after a commit (before redrawing) insert
    // no newline, while Enter after redrawing inserts a newline.
    #[gpui::test]
    fn enter_during_and_right_after_composition_does_not_insert_a_newline(cx: &mut TestAppContext) {
        // Arrange: A one-line file with only "a", with the cursor after "a".
        let (_dir, view, cx) = open_view(cx, b"a\n");
        put_cursor(&view, cx, (0, 1), (0, 1));

        // Act: Press Enter during a conversion.
        mark(&view, cx, "に");
        press_enter(&view, cx);

        // Assert: No newline is inserted, and the conversion continues.
        assert_eq!(doc(&view, cx), "a\n");
        assert_eq!(
            view.read_with(cx, |view, _| view.marked_text().map(str::to_owned)),
            Some("に".to_owned())
        );

        // Act: Commit and press Enter right away.
        commit(&view, cx, "日");
        press_enter(&view, cx);

        // Assert: No newline is inserted.
        assert_eq!(doc(&view, cx), "a日\n");

        // Act: Redraw and then press Enter.
        advance_frame(cx);
        press_enter(&view, cx);

        // Assert: A newline is inserted.
        assert_eq!(doc(&view, cx), "a日\n\n");
        assert_eq!(cursor_of(&view, cx), (1, 0));
    }

    // Summary: During a conversion, Backspace, Delete, Tab, Shift plus Tab, paste, cut, right, and
    // down move none of the document, the cursor, or the text being converted.
    #[gpui::test]
    fn editing_keys_are_ignored_while_composing(cx: &mut TestAppContext) {
        // Arrange: In a two-line file, put the cursor between "a" and "b" and put a hiragana
        // character into conversion.
        let (_dir, view, cx) = open_view(cx, b"ab\ncd\n");
        put_cursor(&view, cx, (0, 1), (0, 1));
        set_clipboard(cx, "Z");
        mark(&view, cx, "に");

        // Act: During the conversion, press Backspace, Delete, Tab, Shift plus Tab, Cmd plus V, Cmd
        // plus X, right, and down.
        cx.simulate_keystrokes("backspace delete tab shift-tab cmd-v cmd-x right down");

        // Assert: None of the document, the cursor, and the text being converted changes.
        assert_eq!(doc(&view, cx), "ab\ncd\n");
        assert_eq!(cursor_of(&view, cx), (0, 1));
        assert_eq!(
            view.read_with(cx, |view, _| view.marked_text().map(str::to_owned)),
            Some("に".to_owned())
        );
    }

    // Summary: The candidate window's position has the start of the converting text at the cursor
    // position, shifts right as characters advance, and counts a surrogate pair as two units.
    #[gpui::test]
    fn candidate_bounds_follow_the_marked_text(cx: &mut TestAppContext) {
        // Arrange: Put an emoji followed by a hiragana character into conversion after "c" on the
        // line `y` = 1.
        let (_dir, view, cx) = open_view(cx, b"ab\ncd\n");
        put_cursor(&view, cx, (1, 1), (1, 1));
        mark(&view, cx, "😀あ");
        draw(cx);
        let start = 4;
        let bounds = |cx: &mut VisualTestContext, units: usize| {
            view.update_in(cx, |view, window, cx| {
                let element = view.viewport().0;
                view.bounds_for_range(units..units, element, window, cx)
                    .unwrap()
            })
        };

        // Act: Ask for the positions at the start of the converting text, in the middle of the
        // emoji (1 unit), after the emoji (2 units), and after the hiragana character (3 units).
        let first = bounds(cx, start);
        let after_emoji = bounds(cx, start + 2);
        let after_kana = bounds(cx, start + 3);
        let before_emoji = bounds(cx, start + 1);

        // Assert: The start equals the cursor position before the conversion (after "c" on the line
        // `y` = 1), excluding the 1px and 2px margins of `point_of`.
        let caret = point_of(&view, cx, 1, 1);
        assert_eq!(f32::from(first.origin.x), f32::from(caret.x) - 1.0);
        assert_eq!(f32::from(first.origin.y), f32::from(caret.y) - 2.0);

        // Assert: The positions advance to the right, and the middle of the emoji (1 unit) is the
        // same position as before the emoji (the start).
        assert!(after_emoji.origin.x > first.origin.x);
        assert!(after_kana.origin.x > after_emoji.origin.x);
        assert_eq!(before_emoji.origin.x, first.origin.x);

        // Assert: All four are at the same line height.
        assert_eq!(
            [first, after_emoji, after_kana, before_emoji].map(|b| f32::from(b.origin.y)),
            [f32::from(first.origin.y); 4]
        );
        assert_eq!(f32::from(first.size.height), LINE_HEIGHT);
    }

    // Summary: The converting text goes into the line's display and gets an underline only over its
    // range, not on other lines or characters.
    #[gpui::test]
    fn marked_text_is_painted_underlined_at_the_cursor(cx: &mut TestAppContext) {
        // Arrange: In a two-line file, put a two-character Japanese text into conversion after "c"
        // on the line `y` = 1.
        let (_dir, view, cx) = open_view(cx, b"ab\ncd\n");
        put_cursor(&view, cx, (1, 1), (1, 1));
        mark(&view, cx, "あい");
        draw(cx);

        // Act: Read the display of the line `y` = 0 and the line `y` = 1.
        let (first, second) =
            view.read_with(cx, |view, _| (view.line_display(0), view.line_display(1)));

        // Assert: The line `y` = 0 is unchanged, and the line `y` = 1 has the converting text
        // between "c" and "d", with the underline only on its 6 bytes.
        assert_eq!(first.0, "ab");
        assert!(first.1.iter().all(|run| run.underline.is_none()));
        assert_eq!(second.0, "cあいd");
        assert_eq!(
            second
                .1
                .iter()
                .map(|run| (run.len, run.underline.is_some()))
                .collect::<Vec<_>>(),
            [(1, false), (6, true), (1, false)]
        );
    }

    // Summary: The IME's UTF-16 positions are used for the selection, text, and replacement ranges,
    // counting a surrogate pair as two units.
    #[gpui::test]
    fn input_handler_positions_count_surrogate_pairs_as_two_units(cx: &mut TestAppContext) {
        // Arrange: A file with the cursor after the hiragana character (offset 7 in bytes) in
        // "emoji, hiragana, b".
        let (_dir, view, cx) = open_view(cx, "😀あb\n".as_bytes());
        put_cursor(&view, cx, (0, 7), (0, 7));

        // Act: Ask for the selection range and the text of the first two units.
        let (selection, text, adjusted) = view.update_in(cx, |view, window, cx| {
            let selection = view.selected_text_range(false, window, cx).unwrap();
            let mut adjusted = None;
            let text = view.text_for_range(0..2, &mut adjusted, window, cx);
            (selection, text, adjusted)
        });

        // Assert: The selection is 3..3 (the emoji is two units), and the text is the emoji.
        assert_eq!((selection.range, selection.reversed), (3..3, false));
        assert_eq!((text, adjusted), (Some("😀".to_owned()), Some(0..2)));

        // Act: Replace the range 0..2 (the emoji) with "x".
        view.update_in(cx, |view, window, cx| {
            view.replace_text_in_range(Some(0..2), "x", window, cx)
        });

        // Assert: Only the emoji is replaced, and the cursor is after "x".
        assert_eq!(doc(&view, cx), "xあb\n");
        assert_eq!(cursor_of(&view, cx), (0, 1));

        // Act: Select "x" and the hiragana character from back to front, and ask for the selection
        // range.
        put_cursor(&view, cx, (0, 4), (0, 0));
        let selection = view.update_in(cx, |view, window, cx| {
            view.selected_text_range(false, window, cx).unwrap()
        });

        // Assert: The range is 0..2, and the direction is reversed.
        assert_eq!((selection.range, selection.reversed), (0..2, true));
    }

    // Summary: Editing emits the notification that dismisses the preview, and a reload after
    // editing does not discard the content.
    #[gpui::test]
    fn editing_emits_pin_and_ignores_later_reloads(cx: &mut TestAppContext) {
        // Arrange: Open a file and count notifications.
        let (dir, view, cx) = open_view(cx, b"one\n");
        let (pins, _subscription) = pin_counter(&view, cx);

        // Act: Type one character.
        cx.simulate_input("x");

        // Assert: One notification is emitted.
        assert_eq!(pins.get(), 1);

        // Act: Rewrite the file and reload.
        fs::write(dir.path().join("sample.txt"), "changed\n").unwrap();
        reload_and_wait(&view, cx);

        // Assert: The typed content stays.
        assert_eq!(doc(&view, cx), "xone\n");
    }

    // Summary: Right after an edit the previous highlighting stays, shifted to follow the edit, and
    // after parsing it becomes the new document's highlighting.
    #[gpui::test]
    fn highlight_shifts_with_the_edit_and_then_catches_up(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file with a comment line and a function line, and wait for
        // highlighting.
        let (_dir, view, cx) = open_named(cx, "sample.rs", b"// a\nfn b() {}\n");
        wait_for_spans(&view, cx);
        let before = view.read_with(cx, |view, _| view.highlight_spans().unwrap().to_vec());
        put_cursor(&view, cx, (0, 0), (0, 0));

        // Act: Type two characters at the start (the parse result has not arrived yet).
        let (shifted, runs) = view.update_in(cx, |view, window, cx| {
            view.type_text("\n\n", window, cx);
            (view.highlight_spans().unwrap().to_vec(), view.line_runs(2))
        });

        // Assert: The comment range shifts by 2 bytes, the number of ranges is unchanged, and the
        // line `y` = 2 also gets the comment color.
        assert_eq!(before[0], span(0..4, Style::Comment));
        assert_eq!(shifted[0], span(2..6, Style::Comment));
        assert_eq!(shifted.len(), before.len());
        assert_eq!(runs[0].color, color(Theme::DUSK.syntax.comment));

        // Assert: When parsing finishes, it becomes the result of re-parsing the new document.
        let expected = highlighted_spans(Language::Rust, "\n\n// a\nfn b() {}\n");
        assert_eventually_in(
            &view,
            cx,
            "解析し直した結果にならなかった",
            |view| view.highlight_spans() == Some(expected.as_slice()),
        );
    }

    // Summary: While the in-file find bar is open, each edit searches again and changes the count,
    // and the selection does not move.
    #[gpui::test]
    fn find_results_are_refreshed_after_an_edit(cx: &mut TestAppContext) {
        // Arrange: In a file with one "needle" on each of two lines, search for "needle".
        let (_dir, view, cx) = open_view(cx, b"needle a\nb\nneedle\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        assert_eq!(find_label(&view, cx), "1/2");

        // Act: Return focus to the file view and append "needle" at the end of the line `y` = 2.
        let focus = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        put_cursor(&view, cx, (2, 6), (2, 6));
        cx.simulate_input("needle");
        wait_for_find(&view, cx);

        // Assert: There are three matches, and the cursor stays after the added text.
        assert_eq!(match_lines(&view, cx), [0, 2, 2]);
        assert_eq!(cursor_of(&view, cx), (2, 12));
        assert_eq!(selected(&view, cx), None);
    }

    // Summary: Even if an external change triggers a reload during a conversion, the reload is
    // deferred, and on commit the text goes in at the original position.
    #[gpui::test]
    fn reload_during_composition_is_deferred_and_the_commit_still_works(cx: &mut TestAppContext) {
        // Arrange: Put a hiragana character into conversion after "c" in "abcdef".
        let (dir, view, cx) = open_view(cx, b"abcdef\n");
        put_cursor(&view, cx, (0, 3), (0, 3));
        mark(&view, cx, "に");

        // Act: Rewrite the file to shorter content to trigger a reload, and commit with a kanji
        // character.
        fs::write(dir.path().join("sample.txt"), "x\n").unwrap();
        reload_and_wait(&view, cx);
        commit(&view, cx, "日");

        // Assert: The committed text goes in at the original position and is not replaced by the
        // reloaded content.
        assert_eq!(doc(&view, cx), "abc日def\n");
        assert_eq!(cursor_of(&view, cx), (0, 6));
    }

    // Summary: After a conversion is canceled, a deferred reload is performed if there are no
    // edits.
    #[gpui::test]
    fn reload_deferred_during_composition_runs_after_it_is_cancelled(cx: &mut TestAppContext) {
        // Arrange: Rewrite the file externally while it is being converted, and trigger a reload.
        let (dir, view, cx) = open_view(cx, b"abcdef\n");
        mark(&view, cx, "に");
        fs::write(dir.path().join("sample.txt"), "x\n").unwrap();
        reload_and_wait(&view, cx);
        assert_eq!(doc(&view, cx), "abcdef\n");

        // Act: Cancel the conversion with an empty string.
        mark(&view, cx, "");

        // Assert: The content becomes the reloaded content.
        assert_eventually_in(
            &view,
            cx,
            "読み直した中身にならなかった",
            |view| view.text().as_deref() == Some("x\n"),
        );
    }

    // Summary: An edit that changes nothing (Shift plus Tab on a line with no indent) emits no edit
    // notification, and a later external change is reloaded.
    #[gpui::test]
    fn an_edit_that_changes_nothing_is_not_an_edit(cx: &mut TestAppContext) {
        // Arrange: A file with a line that has no indent, and a record of notifications.
        let (dir, view, cx) = open_view(cx, b"abc\n");
        let (pins, _subscription) = pin_counter(&view, cx);

        // Act: Press Shift plus Tab, then rewrite the file and reload.
        cx.simulate_keystrokes("shift-tab");
        fs::write(dir.path().join("sample.txt"), "new\n").unwrap();
        reload_and_wait(&view, cx);

        // Assert: No notification is emitted, and the content becomes the reloaded content.
        assert_eq!(pins.get(), 0);
        assert_eq!(doc(&view, cx), "new\n");
    }

    // Summary: Backspace, Delete, Tab, and Option plus Backspace while the find bar has focus act
    // on the bar and do not edit the file.
    #[gpui::test]
    fn editing_keys_go_to_the_find_input_when_it_has_focus(cx: &mut TestAppContext) {
        // Arrange: Enter "ab" in the find bar.
        let (_dir, view, cx) = open_view(cx, b"abc\n");
        put_cursor(&view, cx, (0, 3), (0, 3));
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "ab");

        // Act: While the bar has focus, press each key.
        cx.simulate_keystrokes("backspace delete tab alt-backspace");

        // Assert: The file is unchanged, and the bar's characters are deleted one character at a time,
        // twice, leaving it empty.
        assert_eq!(doc(&view, cx), "abc\n");
        let text = find_input(&view, cx).read_with(cx, |input, _| input.text().to_owned());
        assert_eq!(text, "");
    }

    // Summary: `unmark_text` during a conversion puts the converting text into the document, and
    // the Enter right after it inserts no newline.
    #[gpui::test]
    fn unmark_text_commits_the_marked_text_and_swallows_enter(cx: &mut TestAppContext) {
        // Arrange: Put a hiragana character into conversion after "a".
        let (_dir, view, cx) = open_view(cx, b"a\n");
        put_cursor(&view, cx, (0, 1), (0, 1));
        mark(&view, cx, "に");

        // Act: Call `unmark_text` and press Enter.
        view.update_in(cx, |view, window, cx| view.unmark_text(window, cx));
        press_enter(&view, cx);

        // Assert: The text goes into the document, no conversion is in progress, and no newline is
        // inserted.
        assert_eq!(doc(&view, cx), "aに\n");
        assert_eq!(
            view.read_with(cx, |view, _| view.marked_text().map(str::to_owned)),
            None
        );
        assert_eq!(cursor_of(&view, cx), (0, 4));
    }

    // Summary: Editing again before the parse result arrives discards the old result, and in the
    // end the colors match the latest document.
    #[gpui::test]
    fn highlight_restarts_when_the_document_changes_during_analysis(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file and wait for highlighting.
        let (_dir, view, cx) = open_named(cx, "sample.rs", b"fn a() {}\n");
        wait_for_spans(&view, cx);
        put_cursor(&view, cx, (0, 0), (0, 0));

        // Act: Type twice in a row before the result arrives.
        view.update_in(cx, |view, window, cx| {
            view.type_text("// ", window, cx);
            view.type_text("x", window, cx);
        });

        // Assert: In the end, it becomes the result of parsing the latest document.
        let expected = highlighted_spans(Language::Rust, "// xfn a() {}\n");
        assert_eventually_in(
            &view,
            cx,
            "最新の文書の色にならなかった",
            |view| view.highlight_spans() == Some(expected.as_slice()),
        );
    }

    // Summary: Even if a UTF-16 position between the CR and LF of a CRLF is given, the insertion
    // goes before the CR.
    #[gpui::test]
    fn ime_position_between_cr_and_lf_is_moved_before_the_cr(cx: &mut TestAppContext) {
        // Arrange: Open a CRLF file.
        let (_dir, view, cx) = open_view(cx, b"a\r\nb\r\n");

        // Act: Insert "X" with the range being between the CR and LF after "a" (UTF-16 offset 2).
        view.update_in(cx, |view, window, cx| {
            view.replace_text_in_range(Some(2..2), "X", window, cx)
        });

        // Assert: "X" goes in before the CR.
        assert_eq!(doc(&view, cx), "aX\r\nb\r\n");
    }

    // Summary: When a file deleted after an edit is recreated and reloaded, the deleted marker is
    // removed and the edit stays.
    #[gpui::test]
    fn recreated_file_clears_the_deleted_mark_of_an_edited_view(cx: &mut TestAppContext) {
        // Arrange: Edit, then delete the file and reload.
        let (dir, view, cx) = open_view(cx, b"one\n");
        let path = dir.path().join("sample.txt");
        cx.simulate_input("x");
        fs::remove_file(&path).unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the deleted mark was not set", |view| {
            view.deleted
        });

        // Act: Recreate it and reload.
        fs::write(&path, "again\n").unwrap();
        reload(&view, cx);

        // Assert: The marker is removed, and the edited content stays.
        assert_eventually_in(&view, cx, "the deleted mark was not cleared", |view| {
            !view.deleted
        });
        assert_eq!(doc(&view, cx), "xone\n");
    }

    // Summary: During a conversion, UTF-16 positions for the selection, the converting range, and
    // text are counted in the document that includes the converting text.
    #[gpui::test]
    fn input_handler_text_includes_the_marked_text(cx: &mut TestAppContext) {
        // Arrange: Put a two-character Japanese text into conversion after the "a" of "ab".
        let (_dir, view, cx) = open_view(cx, b"ab\n");
        put_cursor(&view, cx, (0, 1), (0, 1));
        mark(&view, cx, "あい");

        // Act: Ask for the text of the ranges 0..3 and 2..4.
        let (head, tail) = view.update_in(cx, |view, window, cx| {
            let mut adjusted = None;
            (
                view.text_for_range(0..3, &mut adjusted, window, cx),
                view.text_for_range(2..4, &mut adjusted, window, cx),
            )
        });

        // Assert: They are "a" plus the converting text, and the last converting character plus
        // "b", with the converting text included.
        assert_eq!(
            (head.as_deref(), tail.as_deref()),
            (Some("aあい"), Some("いb"))
        );
    }

    // Summary: Right after an edit, until the re-search result arrives, the previous matches stay,
    // shifted to follow the edit.
    #[gpui::test]
    fn find_matches_shift_with_the_edit_until_the_new_result_arrives(cx: &mut TestAppContext) {
        // Arrange: Finish a search in a file with "needle" on two lines, and put the cursor at the
        // start.
        let (_dir, view, cx) = open_view(cx, b"needle\nb\nneedle\n");
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "needle");
        let focus = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        put_cursor(&view, cx, (0, 0), (0, 0));

        // Act: Read the matches right after inserting two characters at the start (before the
        // result arrives).
        let shifted = view.update_in(cx, |view, window, cx| {
            view.type_text("xx", window, cx);
            view.find.as_ref().unwrap().matches.to_vec()
        });

        // Assert: The two ranges remain, shifted by 2 bytes.
        assert_eq!(shifted, [2..8, 11..17]);
    }

    type Snapshot = (String, (usize, usize), (usize, usize));

    fn snapshot(view: &Entity<FileView>, cx: &VisualTestContext) -> Snapshot {
        (doc(view, cx), anchor_of(view, cx), cursor_of(view, cx))
    }

    fn undo(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
    }

    fn redo(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("cmd-shift-z");
        cx.run_until_parked();
    }

    fn is_dirty(view: &Entity<FileView>, cx: &VisualTestContext) -> bool {
        view.read_with(cx, |view, _| view.is_dirty())
    }

    fn save(view: &Entity<FileView>, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("cmd-s");
        assert_eventually_in(view, cx, "the save did not finish", |view| !view.is_dirty());
    }

    fn undo_steps(view: &Entity<FileView>, cx: &VisualTestContext) -> usize {
        view.read_with(cx, |view, _| view.history.undo_len())
    }

    fn wait_for_prompt(cx: &mut VisualTestContext) -> (String, String) {
        let mut prompt = None;
        assert_eventually(cx, "the confirmation prompt did not appear", |cx| {
            prompt = cx.pending_prompt();
            prompt.is_some()
        });
        prompt.unwrap()
    }

    fn can_write_readonly_file(path: &Path) -> bool {
        fs::OpenOptions::new().write(true).open(path).is_ok()
    }

    // Summary: Typing, Enter, Tab, paste, cut, and IME commit are each undone as one step, and the
    // document and cursor (range) return to before that step.
    #[gpui::test]
    fn undo_reverts_each_kind_of_edit_to_the_state_before_it(cx: &mut TestAppContext) {
        // Arrange: Put the cursor at the end of "ab".
        let (_dir, view, cx) = open_view(cx, b"ab\n");
        put_cursor(&view, cx, (0, 2), (0, 2));
        let mut before = vec![snapshot(&view, cx)];

        // Act: Perform typing, Enter, Tab, paste, a range cut, and an IME commit in order, keeping
        // the previous state each time.
        cx.simulate_input("xy");
        before.push(snapshot(&view, cx));
        press_enter(&view, cx);
        before.push(snapshot(&view, cx));
        cx.simulate_keystrokes("tab");
        before.push(snapshot(&view, cx));
        set_clipboard(cx, "P");
        cx.simulate_keystrokes("cmd-v");
        put_cursor(&view, cx, (0, 0), (0, 2));
        before.push(snapshot(&view, cx));
        cx.simulate_keystrokes("cmd-x");
        before.push(snapshot(&view, cx));
        mark(&view, cx, "に");
        commit(&view, cx, "に");
        assert_eq!(undo_steps(&view, cx), 6);

        // Assert: Pressing Undo once at a time returns to the kept states from the newest.
        for expected in before.iter().rev() {
            undo(cx);
            assert_eq!(&snapshot(&view, cx), expected);
        }
        undo(cx);
        assert_eq!(&snapshot(&view, cx), &before[0]);
    }

    // Summary: Grouping is broken by cursor movement, a change of operation kind, and blanks, and
    // consecutive characters and consecutive deletions become one step.
    #[gpui::test]
    fn undo_groups_consecutive_typing_and_deleting(cx: &mut TestAppContext) {
        // Arrange: Open an empty file.
        let (_dir, view, cx) = open_view(cx, b"\n");

        // Act: Type "ab", move the cursor left and right, type "c", and undo.
        cx.simulate_input("ab");
        cx.simulate_keystrokes("left right");
        cx.simulate_input("c");
        undo(cx);

        // Assert: Only "c" is removed.
        assert_eq!(doc(&view, cx), "ab\n");
        undo(cx);
        assert_eq!(doc(&view, cx), "\n");

        // Act: Type "ab cd", which includes a blank, and undo.
        cx.simulate_input("ab cd");
        undo(cx);

        // Assert: It splits before the blank, and "ab" remains.
        assert_eq!(doc(&view, cx), "ab\n");

        // Act: Undo further, type "abcdef", press Backspace three times from the end, and undo.
        undo(cx);
        cx.simulate_input("abcdef");
        cx.simulate_keystrokes("backspace backspace backspace");
        assert_eq!(doc(&view, cx), "abc\n");
        undo(cx);

        // Assert: The three characters return together, and the typed "abcdef" remains.
        assert_eq!(doc(&view, cx), "abcdef\n");
        assert_eq!(cursor_of(&view, cx), (0, 6));

        // Act: Press Backspace once after typing, and undo.
        cx.simulate_keystrokes("backspace");
        undo(cx);

        // Assert: The kind changed, so only the one deleted character returns.
        assert_eq!(doc(&view, cx), "abcdef\n");
        undo(cx);
        assert_eq!(doc(&view, cx), "\n");

        // Act: Type "abc", delete one character with Backspace, type "x", and undo.
        cx.simulate_input("abc");
        cx.simulate_keystrokes("backspace");
        cx.simulate_input("x");
        assert_eq!(doc(&view, cx), "abx\n");
        undo(cx);

        // Assert: The operation changed from delete to type, so only "x" is removed.
        assert_eq!(doc(&view, cx), "ab\n");
        undo(cx);
        assert_eq!(doc(&view, cx), "abc\n");
    }

    // Summary: Enter, Tab, paste, cut, and IME commit are each a separate step per use, even when
    // the same operation continues.
    #[gpui::test]
    fn repeating_enter_tab_paste_cut_and_commit_makes_a_step_each_time(cx: &mut TestAppContext) {
        // Arrange: Put the cursor at the start of a six-line file and put "P" on the clipboard.
        let (_dir, view, cx) = open_view(cx, b"a\nb\nc\nd\ne\nf\n");
        put_cursor(&view, cx, (0, 0), (0, 0));
        set_clipboard(cx, "P");

        // Act & Assert: Each time an operation is repeated twice, two steps are added.
        press_enter(&view, cx);
        press_enter(&view, cx);
        assert_eq!(undo_steps(&view, cx), 2);
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes("tab");
        assert_eq!(undo_steps(&view, cx), 4);
        cx.simulate_keystrokes("cmd-v");
        cx.simulate_keystrokes("cmd-v");
        assert_eq!(undo_steps(&view, cx), 6);
        put_cursor(&view, cx, (4, 0), (4, 0));
        cx.simulate_keystrokes("cmd-x");
        cx.simulate_keystrokes("cmd-x");
        assert_eq!(undo_steps(&view, cx), 8);
        for _ in 0..2 {
            mark(&view, cx, "に");
            commit(&view, cx, "に");
        }
        assert_eq!(undo_steps(&view, cx), 10);
    }

    // Summary: Redo after undo redoes in the same units and puts the cursor after the step, and
    // editing after undo clears the redo steps.
    #[gpui::test]
    fn redo_reapplies_steps_until_a_new_edit_clears_them(cx: &mut TestAppContext) {
        // Arrange: Type "hello world" (two steps, "hello" and " world").
        let (_dir, view, cx) = open_view(cx, b"\n");
        cx.simulate_input("hello world");

        // Act: Undo twice and redo once.
        undo(cx);
        undo(cx);
        assert_eq!(doc(&view, cx), "\n");
        redo(cx);

        // Assert: Only "hello" returns, and the cursor is after it.
        assert_eq!(doc(&view, cx), "hello\n");
        assert_eq!(cursor_of(&view, cx), (0, 5));

        // Act: Redo once more.
        redo(cx);

        // Assert: " world" also returns, and the cursor is after it.
        assert_eq!(doc(&view, cx), "hello world\n");
        assert_eq!(cursor_of(&view, cx), (0, 11));

        // Act: Undo twice, type a different character, then redo.
        undo(cx);
        undo(cx);
        cx.simulate_input("z");
        redo(cx);

        // Assert: The redo is gone, and only the typed "z" is in the document.
        assert_eq!(doc(&view, cx), "z\n");
    }

    // Summary: A multi-line Tab with a selected range returns to the pre-indent document and
    // selection on undo, and to the indented document and selection on redo.
    #[gpui::test]
    fn undo_and_redo_restore_a_multi_line_edit_and_its_selection(cx: &mut TestAppContext) {
        // Arrange: In a three-line file, select from the start to the first character (1-based) of
        // line 3 (1-based).
        let (_dir, view, cx) = open_view(cx, b"a\nb\nc\n");
        put_cursor(&view, cx, (0, 0), (2, 1));
        let before = snapshot(&view, cx);

        // Act: Indent with Tab and undo.
        cx.simulate_keystrokes("tab");
        let indented = snapshot(&view, cx);
        assert_eq!(indented.0, "    a\n    b\n    c\n");
        undo(cx);

        // Assert: It returns to the document and selection before the indent.
        assert_eq!(snapshot(&view, cx), before);

        // Act: Redo.
        redo(cx);

        // Assert: It returns to the document and selection after the indent.
        assert_eq!(snapshot(&view, cx), indented);
    }

    // Summary: Right after undoing a step with several changes (before re-parsing), the highlights
    // and find matches stay, shifted to the same positions as before that step.
    #[gpui::test]
    fn undo_of_a_multi_change_step_shifts_spans_and_matches_back(cx: &mut TestAppContext) {
        // Arrange: In a three-line Rust file, finish highlighting and the search for "fn", and
        // select everything.
        let (_dir, view, cx) = open_named(cx, "sample.rs", b"fn a() {}\nfn b() {}\nfn c() {}\n");
        wait_for_spans(&view, cx);
        cx.simulate_keystrokes("cmd-f");
        type_find(&view, cx, "fn");
        let focus = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        put_cursor(&view, cx, (0, 0), (2, 1));
        let keywords = |view: &FileView| -> Vec<Range<usize>> {
            view.highlight_spans()
                .unwrap()
                .iter()
                .filter(|span| span.style == Style::Keyword)
                .map(|span| span.range.clone())
                .collect()
        };
        let matches = |view: &FileView| view.find.as_ref().unwrap().matches.to_vec();
        let (spans_before, matches_before) =
            view.read_with(cx, |view, _| (keywords(view), matches(view)));
        assert_eq!(matches_before, [0..2, 10..12, 20..22]);

        // Act: Indent with Tab, wait for the re-parse and re-search, and read the positions right
        // after undoing.
        cx.simulate_keystrokes("tab");
        assert_eventually_in(
            &view,
            cx,
            "字下げの後の解析が終わらなかった",
            |view| keywords(view)[0] == (4..6) && matches(view)[0] == (4..6),
        );
        let (spans_after, matches_after) = view.update_in(cx, |view, window, cx| {
            view.undo(window, cx);
            (keywords(view), matches(view))
        });

        // Assert: They are back at the same positions as before the indent.
        assert_eq!(spans_after, spans_before);
        assert_eq!(matches_after, matches_before);
    }

    // Summary: Replacing a selection, starting a conversion, and committing is one step, and one
    // undo returns to the original document, including the selection, and the cursor.
    #[gpui::test]
    fn composing_over_a_selection_is_one_undo_step(cx: &mut TestAppContext) {
        // Arrange: Select "bc" of "abc".
        let (_dir, view, cx) = open_view(cx, b"abc\n");
        put_cursor(&view, cx, (0, 1), (0, 3));
        let before = snapshot(&view, cx);

        // Act: Convert a hiragana character and commit with a kanji character.
        mark(&view, cx, "に");
        commit(&view, cx, "日");

        // Assert: The document is "a" plus the kanji character, and there is one step.
        assert_eq!(doc(&view, cx), "a日\n");
        assert_eq!(undo_steps(&view, cx), 1);

        // Act: Undo.
        undo(cx);

        // Assert: It returns to the original document, including the selection, and the cursor.
        assert_eq!(snapshot(&view, cx), before);

        // Act: Redo.
        redo(cx);

        // Assert: It returns to the committed document and cursor.
        assert_eq!(doc(&view, cx), "a日\n");
        assert_eq!(cursor_of(&view, cx), (0, 4));
    }

    // Summary: Saving writes the newline style (LF or CRLF), the BOM, and the absence of a trailing
    // newline to the file as bytes, and the file's inode does not change.
    #[gpui::test]
    fn saving_writes_the_document_bytes_and_keeps_the_inode(cx: &mut TestAppContext) {
        // Arrange: Files with LF, CRLF, a BOM, and no trailing newline, each with the edit to
        // perform and the expected bytes.
        type Case = (&'static [u8], (usize, usize), &'static str, &'static [u8]);
        let cases: [Case; 4] = [
            (b"a\nb\n", (0, 1), "x", b"ax\nb\n"),
            (b"a\r\nb\r\n", (0, 1), "\n", b"a\r\n\r\nb\r\n"),
            (b"\xEF\xBB\xBFa\n", (0, 3), "x", b"\xEF\xBB\xBFxa\n"),
            (b"ab", (0, 2), "c", b"abc"),
        ];
        for (original, cursor, typed, expected) in cases {
            let (dir, view, cx) = open_view(cx, original);
            let path = dir.path().join("sample.txt");
            let inode = fs::metadata(&path).unwrap().ino();
            put_cursor(&view, cx, cursor, cursor);
            view.update_in(cx, |view, window, cx| view.type_text(typed, window, cx));
            assert!(is_dirty(&view, cx));

            // Act: Save.
            save(&view, cx);

            // Assert: The bytes are exactly the document's, and the inode does not change.
            assert_eq!(fs::read(&path).unwrap(), expected, "{original:?}");
            assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        }
    }

    // Summary: Edits made after a save starts do not enter the saved state, and remain unsaved even
    // after the write finishes.
    #[gpui::test]
    fn edits_after_a_save_starts_stay_dirty(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (dir, view, cx) = open_view(cx, b"one\n");
        let path = dir.path().join("sample.txt");
        put_cursor(&view, cx, (0, 0), (0, 0));

        // Act: Type "x" and start a save, then type "y" before the write finishes.
        let saving = view.update_in(cx, |view, window, cx| {
            view.type_text("x", window, cx);
            let saving = view.save(cx);
            view.type_text("y", window, cx);
            saving
        });
        assert_eventually_in(&view, cx, "the save did not finish", |view| !view.saving);

        // Assert: What was written goes up to "x", and the "y" part remains unsaved.
        drop(saving);
        assert_eq!(fs::read(&path).unwrap(), b"xone\n");
        assert_eq!(doc(&view, cx), "xyone\n");
        assert!(is_dirty(&view, cx));
    }

    // Summary: When saves are requested repeatedly during a write, the writes run one at a time in
    // sequence, the waiting saves coalesce into one, the document at that time is written, and it
    // becomes not unsaved.
    #[gpui::test]
    fn saves_requested_while_writing_run_one_after_another(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (dir, view, cx) = open_view(cx, b"one\n");
        let path = dir.path().join("sample.txt");
        put_cursor(&view, cx, (0, 0), (0, 0));

        // Act: Type and start a save, type "y" and request another save before the write finishes,
        // then type "z".
        let (first, second) = view.update_in(cx, |view, window, cx| {
            view.type_text("x", window, cx);
            let first = view.save(cx);
            view.type_text("y", window, cx);
            let second = view.save(cx);
            view.type_text("z", window, cx);
            (first, second)
        });
        assert_eventually_in(&view, cx, "the save did not finish", |view| !view.saving);

        // Assert: The last write is the document at that time, "xyzone", it is not unsaved, and
        // both saves succeeded.
        assert_eq!(fs::read(&path).unwrap(), b"xyzone\n");
        assert_eq!(doc(&view, cx), "xyzone\n");
        assert!(!is_dirty(&view, cx));
        assert!(cx.foreground_executor().block_test(first).is_ok());
        assert!(cx.foreground_executor().block_test(second).is_ok());
    }

    // Summary: Editing makes it unsaved, saving makes it not unsaved, and returning to the saved
    // state by undo makes it not unsaved.
    #[gpui::test]
    fn dirty_follows_edits_saves_and_undo(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (_dir, view, cx) = open_view(cx, b"one\n");

        // Assert: Right after opening it is not unsaved.
        assert!(!is_dirty(&view, cx));

        // Act: Type.
        cx.simulate_input("x");

        // Assert: It becomes unsaved.
        assert!(is_dirty(&view, cx));

        // Act: Save.
        save(&view, cx);

        // Assert: It is not unsaved.
        assert!(!is_dirty(&view, cx));

        // Act: Type more, and return to the saved state with undo.
        cx.simulate_input("y");
        assert!(is_dirty(&view, cx));
        undo(cx);

        // Assert: It is no longer unsaved.
        assert!(!is_dirty(&view, cx));

        // Act: Undo once more.
        undo(cx);

        // Assert: It is before the saved state and becomes unsaved.
        assert!(is_dirty(&view, cx));
    }

    // Summary: Saving a read-only file shows the reason, leaves the file unchanged, and stays
    // unsaved (in an environment that can write anyway, such as root, it returns without checking).
    #[gpui::test]
    fn saving_a_read_only_file_reports_the_error_and_keeps_it_dirty(cx: &mut TestAppContext) {
        // Arrange: Open a read-only file and edit it.
        let (dir, view, cx) = open_view(cx, b"one\n");
        let path = dir.path().join("sample.txt");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        if can_write_readonly_file(&path) {
            return;
        }
        cx.simulate_input("x");

        // Act: Save.
        cx.simulate_keystrokes("cmd-s");
        let (message, detail) = wait_for_prompt(cx);

        // Assert: The cannot-save message with the reason appears, the file is unchanged, and it
        // stays unsaved.
        assert_eq!(message, "“sample.txt” can't be saved");
        assert!(detail.contains("Permission denied"), "{detail}");
        cx.simulate_prompt_answer("OK");
        cx.run_until_parked();
        assert_eq!(fs::read(&path).unwrap(), b"one\n");
        assert!(is_dirty(&view, cx));
    }

    // Summary: A file that is not UTF-8 can be edited, but saving is refused, and the file's bytes
    // stay as they were.
    #[gpui::test]
    fn saving_a_non_utf8_file_is_refused(cx: &mut TestAppContext) {
        // Arrange: Open a file containing Shift_JIS bytes and edit it.
        let (dir, view, cx) = open_view(cx, b"\x82\xa0\n");
        let path = dir.path().join("sample.txt");
        put_cursor(&view, cx, (0, 0), (0, 0));
        cx.simulate_input("x");
        assert!(doc(&view, cx).starts_with('x'));

        // Act: Save.
        cx.simulate_keystrokes("cmd-s");
        let (message, detail) = wait_for_prompt(cx);

        // Assert: The reason it cannot be saved appears, the file is unchanged, and it stays
        // unsaved.
        assert_eq!(message, "“sample.txt” can't be saved");
        assert_eq!(detail, "Files that aren't UTF-8 can't be saved.");
        cx.simulate_prompt_answer("OK");
        cx.run_until_parked();
        assert_eq!(fs::read(&path).unwrap(), b"\x82\xa0\n");
        assert!(is_dirty(&view, cx));
    }

    // Summary: With the screens in Japanese, the confirmation for saving over a disk change and
    // its buttons are in Japanese, and choosing the overwrite button saves.
    #[gpui::test]
    fn the_overwrite_confirmation_is_in_japanese(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state with the screens in Japanese.
        let (dir, view, cx) = open_conflicted(cx);
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Act: Draw the bar.
        draw(cx);

        // Assert: The bar says in Japanese that the file changed on disk.
        assert!(
            cx.debug_bounds("conflict-bar-message:このファイルはディスク上で変更されました。")
                .is_some()
        );

        // Act: Press Cmd plus S.
        cx.simulate_keystrokes("cmd-s");
        let (message, _) = wait_for_prompt(cx);

        // Assert: The confirmation is in Japanese.
        assert_eq!(
            message,
            "『sample.txt』は、編集を始めてからディスク上で変更されました。上書きしますか？"
        );

        // Act: Choose the overwrite button by its Japanese label.
        cx.simulate_prompt_answer("上書き");
        assert_eventually_in(&view, cx, "the save did not finish", |view| {
            !view.is_dirty()
        });

        // Assert: The disk becomes the same as the document.
        assert_eq!(disk_text(&dir), "xone\n");
    }

    // Summary: With the screens in Japanese, the notice that a file cannot be saved names the
    // file and the reason in Japanese.
    #[gpui::test]
    fn the_save_refusal_is_in_japanese(cx: &mut TestAppContext) {
        // Arrange: Open a file with Shift_JIS bytes, edit it, and switch the screens to Japanese.
        let (_dir, view, cx) = open_view(cx, b"\x82\xa0\n");
        put_cursor(&view, cx, (0, 0), (0, 0));
        cx.simulate_input("x");
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Act: Save.
        cx.simulate_keystrokes("cmd-s");
        let (message, detail) = wait_for_prompt(cx);

        // Assert: The title and the reason are in Japanese.
        assert_eq!(message, "『sample.txt』を保存できません");
        assert_eq!(detail, "UTF-8 でないファイルは保存できません");
        cx.simulate_prompt_answer("OK");
    }

    // Summary: The title of a deleted file takes the suffix of the language of the screens at the
    // time it is read.
    #[gpui::test]
    fn the_deleted_suffix_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a file and delete it.
        let (dir, view, cx) = open_view(cx, b"hello\n");
        fs::remove_file(dir.path().join("sample.txt")).unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the deleted mark was not set", |view| {
            view.deleted
        });

        // Act: Read the title, switch the screens to Japanese, and read it again.
        let english = view.read_with(cx, |view, cx| view.title(cx));
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        let japanese = view.read_with(cx, |view, cx| view.title(cx));

        // Assert: The title follows the language.
        assert_eq!(english, "sample.txt (Deleted)");
        assert_eq!(japanese, "sample.txt（削除）");
    }

    // Summary: A reload when not unsaved becomes one undo step, and undo returns to the content
    // before the reload and becomes unsaved.
    #[gpui::test]
    fn reload_is_one_undo_step_and_undo_makes_it_dirty(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (dir, view, cx) = open_view(cx, b"one\n");

        // Act: Rewrite the file and reload.
        fs::write(dir.path().join("sample.txt"), "changed\n").unwrap();
        reload_and_wait(&view, cx);

        // Assert: It has the new content, is not unsaved, and has one more step.
        assert_eq!(doc(&view, cx), "changed\n");
        assert!(!is_dirty(&view, cx));
        assert_eq!(undo_steps(&view, cx), 1);

        // Act: Undo.
        undo(cx);

        // Assert: It returns to the content before the reload and becomes unsaved.
        assert_eq!(doc(&view, cx), "one\n");
        assert!(is_dirty(&view, cx));

        // Act: Redo.
        redo(cx);

        // Assert: It returns to the reloaded content and is no longer unsaved.
        assert_eq!(doc(&view, cx), "changed\n");
        assert!(!is_dirty(&view, cx));
    }

    // Summary: While there are unsaved edits it does not reload, and if undo returns to the saved
    // state, the next external change reloads.
    #[gpui::test]
    fn reload_waits_while_dirty_and_resumes_after_undo(cx: &mut TestAppContext) {
        // Arrange: Open a file and type one character.
        let (dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        let path = dir.path().join("sample.txt");

        // Act: Rewrite the file and reload.
        fs::write(&path, "first\n").unwrap();
        reload_and_wait(&view, cx);

        // Assert: The typed content stays.
        assert_eq!(doc(&view, cx), "xone\n");

        // Act: Return to the saved state with undo, and reload again.
        undo(cx);
        reload_and_wait(&view, cx);

        // Assert: It becomes the file's content.
        assert_eq!(doc(&view, cx), "first\n");
    }

    // Summary: A change notification arriving after the view's own save (a reload of the same
    // content) changes neither the history steps nor the unsaved state.
    #[gpui::test]
    fn reloading_what_was_just_saved_changes_nothing(cx: &mut TestAppContext) {
        // Arrange: Type and save.
        let (_dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        save(&view, cx);
        let steps = undo_steps(&view, cx);

        // Act: Reload.
        reload_and_wait(&view, cx);

        // Assert: The number of steps is the same, it is not unsaved, and the content is the same.
        assert_eq!(undo_steps(&view, cx), steps);
        assert!(!is_dirty(&view, cx));
        assert_eq!(doc(&view, cx), "xone\n");
    }

    // Summary: During a conversion, undo, redo, and save are not accepted.
    #[gpui::test]
    fn undo_redo_and_save_are_ignored_while_composing(cx: &mut TestAppContext) {
        // Arrange: Type and press Tab, undo the Tab (one undo step and one redo step exist), and
        // put a hiragana character into conversion.
        let (dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        cx.simulate_keystrokes("tab");
        undo(cx);
        assert_eq!(doc(&view, cx), "xone\n");
        mark(&view, cx, "に");

        // Act: Press undo, redo, and save.
        undo(cx);
        redo(cx);
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();

        // Assert: The document is unchanged, it stays unsaved, no save starts, and the file is not
        // written.
        assert_eq!(doc(&view, cx), "xone\n");
        assert!(is_dirty(&view, cx));
        assert!(!view.read_with(cx, |view, _| view.saving));
        assert_eq!(fs::read(dir.path().join("sample.txt")).unwrap(), b"one\n");
    }

    fn has_conflict(view: &Entity<FileView>, cx: &VisualTestContext) -> bool {
        view.read_with(cx, |view, _| view.has_conflict())
    }

    fn disk_text(dir: &TempDir) -> String {
        fs::read_to_string(dir.path().join("sample.txt")).unwrap()
    }

    fn write_and_reload(
        dir: &TempDir,
        view: &Entity<FileView>,
        cx: &mut VisualTestContext,
        content: &str,
    ) {
        fs::write(dir.path().join("sample.txt"), content).unwrap();
        reload_and_wait(view, cx);
    }

    fn bar_is_shown(cx: &mut VisualTestContext) -> bool {
        draw(cx);
        cx.debug_bounds("conflict-reload").is_some() && cx.debug_bounds("conflict-keep").is_some()
    }

    fn click_bar(cx: &mut VisualTestContext, id: &'static str) {
        draw(cx);
        let button = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(button, Modifiers::none());
        cx.run_until_parked();
    }

    fn open_conflicted(
        cx: &mut TestAppContext,
    ) -> (TempDir, Entity<FileView>, &mut VisualTestContext) {
        let (dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        write_and_reload(&dir, &view, cx, "theirs\n");
        assert_eventually_in(&view, cx, "no conflict arose", |view| view.has_conflict());
        (dir, view, cx)
    }

    fn document_is_focused(view: &Entity<FileView>, cx: &mut VisualTestContext) -> bool {
        let focus_handle = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, _| focus_handle.is_focused(window))
    }

    fn finish_load_with(
        view: &Entity<FileView>,
        cx: &mut VisualTestContext,
        text: &str,
        saved_epoch: u64,
    ) -> (u64, u64) {
        view.update(cx, |view, cx| {
            let before = view.generation;
            let fetched = Fetched {
                file: TextFile::new(text.to_owned()),
                change: DiskChange::New,
                saved_epoch,
            };
            view.finish_load(before, Ok(fetched), cx);
            (before, view.generation)
        })
    }

    fn saved_epoch(view: &Entity<FileView>, cx: &VisualTestContext) -> u64 {
        view.read_with(cx, |view, _| view.saved_epoch)
    }

    // Summary: When a file with unsaved edits is rewritten to content different from the saved one,
    // the edits stay, and it becomes a conflict and the bar appears.
    #[gpui::test]
    fn external_change_under_unsaved_edit_is_a_conflict_with_a_bar(cx: &mut TestAppContext) {
        // Arrange: Type "x" to make it unsaved.
        let (dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");

        // Act: Rewrite the disk to different content and reload.
        write_and_reload(&dir, &view, cx, "theirs\n");
        assert_eventually_in(&view, cx, "no conflict arose", |view| view.has_conflict());

        // Assert: The edits stay, it stays unsaved, and the bar shows two buttons.
        assert_eq!(doc(&view, cx), "xone\n");
        assert!(is_dirty(&view, cx));
        assert!(bar_is_shown(cx));
    }

    // Summary: Even if a file with unsaved edits is rewritten to the same content as the saved one,
    // it does not become a conflict.
    #[gpui::test]
    fn rewriting_the_saved_content_is_not_a_conflict(cx: &mut TestAppContext) {
        // Arrange: Type "x" to make it unsaved.
        let (dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");

        // Act: Rewrite the disk with the same content as when it was opened, and reload.
        write_and_reload(&dir, &view, cx, "one\n");

        // Assert: It does not become a conflict, and the bar does not appear.
        assert!(!has_conflict(&view, cx));
        assert!(!bar_is_shown(cx));
    }

    // Summary: After a save, the saved content becomes the saved state, and even typing more and
    // reloading does not make a conflict.
    #[gpui::test]
    fn after_saving_the_written_content_is_the_saved_state(cx: &mut TestAppContext) {
        // Arrange: Type and save, then type one more character.
        let (_dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        save(&view, cx);
        cx.simulate_input("y");

        // Act: Reload after the save.
        reload_and_wait(&view, cx);

        // Assert: It does not become a conflict.
        assert!(is_dirty(&view, cx));
        assert!(!has_conflict(&view, cx));
    }

    // Summary: A view that is not unsaved reloads an external change as is and does not become a
    // conflict.
    #[gpui::test]
    fn clean_view_reloads_an_external_change_without_conflict(cx: &mut TestAppContext) {
        // Arrange: Open a file (no edits).
        let (dir, view, cx) = open_view(cx, b"one\n");

        // Act: Rewrite the disk and reload.
        write_and_reload(&dir, &view, cx, "theirs\n");
        assert_eventually_in(&view, cx, "the file was not reloaded", |view| {
            view.text().as_deref() == Some("theirs\n")
        });

        // Assert: It does not become a conflict, and does not become unsaved either.
        assert!(!has_conflict(&view, cx));
        assert!(!is_dirty(&view, cx));
    }

    // Summary: The bar's Reload button makes the document the disk content and resolves the
    // conflict, and undo can return to the edits.
    #[gpui::test]
    fn reload_button_takes_the_disk_content_and_undo_restores_the_edit(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state.
        let (_dir, view, cx) = open_conflicted(cx);

        // Act: Press the Reload button.
        click_bar(cx, "conflict-reload");

        // Assert: The document is the disk content, neither unsaved nor conflicted, the bar
        // disappears, and focus remains.
        assert_eq!(doc(&view, cx), "theirs\n");
        assert!(!is_dirty(&view, cx));
        assert!(!has_conflict(&view, cx));
        assert!(!bar_is_shown(cx));
        assert!(document_is_focused(&view, cx));

        // Act: Undo.
        undo(cx);

        // Assert: It returns to the edited document and becomes unsaved, but not a conflict.
        assert_eq!(doc(&view, cx), "xone\n");
        assert!(is_dirty(&view, cx));

        // Act: Reload.
        reload_and_wait(&view, cx);

        // Assert: It does not become a conflict.
        assert!(!has_conflict(&view, cx));
    }

    // Summary: The bar's Keep Edits button hides the bar, and the following Cmd plus S overwrites
    // without a confirmation and resolves the conflict.
    #[gpui::test]
    fn keep_button_hides_the_bar_and_save_overwrites_without_asking(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state.
        let (dir, view, cx) = open_conflicted(cx);

        // Act: Press the Keep Edits button.
        let cursor = cursor_of(&view, cx);
        click_bar(cx, "conflict-keep");

        // Assert: The bar disappears, the conflict record stays, the document's cursor does not
        // move, and focus remains.
        assert!(!bar_is_shown(cx));
        assert!(has_conflict(&view, cx));
        assert_eq!(cursor_of(&view, cx), cursor);
        assert!(document_is_focused(&view, cx));

        // Act: Press Cmd plus S.
        cx.simulate_keystrokes("cmd-s");
        assert_eventually_in(&view, cx, "the save did not finish", |view| {
            !view.is_dirty()
        });

        // Assert: No confirmation appears, the disk becomes the same as the document, and the
        // conflict is resolved.
        assert!(!cx.has_pending_prompt());
        assert_eq!(disk_text(&dir), "xone\n");
        assert!(!has_conflict(&view, cx));
    }

    // Summary: Pressing Cmd plus S while conflicted shows the conflict bar and a confirmation in
    // English, and choosing the overwrite button saves and resolves the conflict.
    #[gpui::test]
    fn save_asks_and_overwrite_saves(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state.
        let (dir, view, cx) = open_conflicted(cx);

        // Act: Press Cmd plus S.
        cx.simulate_keystrokes("cmd-s");
        let (message, _) = wait_for_prompt(cx);

        // Assert: The bar says in English that the file changed on disk.
        draw(cx);
        assert!(
            cx.debug_bounds("conflict-bar-message:This file has been changed on disk.")
                .is_some()
        );

        // Assert: A confirmation saying the file changed on disk appears, and the disk has not
        // changed yet.
        assert_eq!(
            message,
            "“sample.txt” has been changed on disk since you started editing it. Do you want to overwrite it?"
        );
        assert_eq!(disk_text(&dir), "theirs\n");

        // Act: Choose the overwrite button.
        cx.simulate_prompt_answer("Overwrite");
        assert_eventually_in(&view, cx, "the save did not finish", |view| {
            !view.is_dirty()
        });

        // Assert: The disk becomes the same as the document, and the conflict is resolved.
        assert_eq!(disk_text(&dir), "xone\n");
        assert!(!has_conflict(&view, cx));
    }

    // Summary: Choosing the discard-edits button in the save confirmation takes in the disk
    // content and resolves the conflict, and undo can return to the edits.
    #[gpui::test]
    fn save_prompt_discard_takes_the_disk_content(cx: &mut TestAppContext) {
        // Arrange: Conflict, and show the Cmd plus S confirmation.
        let (dir, view, cx) = open_conflicted(cx);
        cx.simulate_keystrokes("cmd-s");
        wait_for_prompt(cx);

        // Act: Choose the discard-edits button.
        cx.simulate_prompt_answer("Discard Edits");
        assert_eventually_in(&view, cx, "the file was not reloaded", |view| {
            view.text().as_deref() == Some("theirs\n")
        });

        // Assert: The disk is unchanged, and it is neither unsaved nor conflicted.
        assert_eq!(disk_text(&dir), "theirs\n");
        assert!(!is_dirty(&view, cx));
        assert!(!has_conflict(&view, cx));

        // Act: Undo.
        undo(cx);

        // Assert: It returns to the edited document.
        assert_eq!(doc(&view, cx), "xone\n");
    }

    // Summary: Choosing the Cancel button in the save confirmation changes none of the disk, the
    // document, and the conflict state.
    #[gpui::test]
    fn save_prompt_cancel_changes_nothing(cx: &mut TestAppContext) {
        // Arrange: Conflict, and show the Cmd plus S confirmation.
        let (dir, view, cx) = open_conflicted(cx);
        cx.simulate_keystrokes("cmd-s");
        wait_for_prompt(cx);

        // Act: Choose the Cancel button.
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Assert: No save starts, neither the disk nor the document changes, and it stays an
        // unsaved conflict.
        assert!(!view.read_with(cx, |view, _| view.saving));
        assert_eq!(disk_text(&dir), "theirs\n");
        assert_eq!(doc(&view, cx), "xone\n");
        assert!(is_dirty(&view, cx));
        assert!(has_conflict(&view, cx));
        assert!(!cx.has_pending_prompt());
    }

    // Summary: After the Keep Edits button is pressed, the bar does not appear until the disk
    // changes further.
    #[gpui::test]
    fn bar_returns_when_the_disk_changes_again_after_keeping(cx: &mut TestAppContext) {
        // Arrange: Conflict, and choose the Keep Edits button.
        let (dir, view, cx) = open_conflicted(cx);
        click_bar(cx, "conflict-keep");

        // Act: Reload with the same content as when the conflict occurred.
        reload_and_wait(&view, cx);

        // Assert: The bar stays hidden.
        assert!(!bar_is_shown(cx));

        // Act: Rewrite the disk to yet different content and reload.
        write_and_reload(&dir, &view, cx, "theirs again\n");
        assert_eventually_in(&view, cx, "confirmation did not become necessary", |view| {
            view.needs_overwrite_confirmation()
        });

        // Assert: The bar appears again.
        assert!(bar_is_shown(cx));
    }

    // Summary: When a conflicted file is deleted it is treated as deleted and the conflict is
    // resolved, and when it is recreated it becomes a conflict.
    #[gpui::test]
    fn deleting_a_conflicted_file_resolves_it_and_recreating_conflicts_again(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Put it in a conflict state.
        let (dir, view, cx) = open_conflicted(cx);

        // Act: Delete the file and reload.
        fs::remove_file(dir.path().join("sample.txt")).unwrap();
        reload(&view, cx);
        assert_eventually_in(&view, cx, "the deleted mark was not set", |view| {
            view.deleted
        });

        // Assert: The edits stay, and the conflict is resolved.
        assert_eq!(doc(&view, cx), "xone\n");
        assert!(!has_conflict(&view, cx));

        // Act: Recreate it with content different from the saved one and reload.
        write_and_reload(&dir, &view, cx, "recreated\n");
        assert_eventually_in(&view, cx, "no conflict arose", |view| view.has_conflict());

        // Assert: The marker is removed, and the edits stay.
        assert!(!view.read_with(cx, |view, _| view.deleted));
        assert_eq!(doc(&view, cx), "xone\n");
    }

    // Summary: An external change that arrives during a conversion appears as a conflict after the
    // commit, even for an unsaved view.
    #[gpui::test]
    fn change_during_composition_becomes_a_conflict_after_the_commit(cx: &mut TestAppContext) {
        // Arrange: Start a conversion.
        let (dir, view, cx) = open_view(cx, b"one\n");
        mark(&view, cx, "に");

        // Act: Rewrite the disk and trigger a reload.
        write_and_reload(&dir, &view, cx, "theirs\n");

        // Assert: It does not become a conflict during the conversion.
        assert!(!has_conflict(&view, cx));

        // Act: Commit.
        commit(&view, cx, "日");

        // Assert: It becomes a conflict.
        assert_eventually_in(&view, cx, "no conflict arose", |view| view.has_conflict());
        assert_eq!(doc(&view, cx), "日one\n");
    }

    // Summary: In a conflicted unsaved view, undoing to the saved state reloads the disk content,
    // and the conflict ends.
    #[gpui::test]
    fn undoing_to_the_saved_state_while_conflicted_reloads_the_disk(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state.
        let (_dir, view, cx) = open_conflicted(cx);

        // Act: Return to the saved state with undo.
        undo(cx);
        assert_eventually_in(&view, cx, "the file was not reloaded", |view| {
            view.text().as_deref() == Some("theirs\n")
        });

        // Assert: It is neither unsaved nor conflicted.
        assert!(!is_dirty(&view, cx));
        assert!(!has_conflict(&view, cx));
    }

    // Summary: An unsaved view discards disk content read before the saved state changed, and
    // redoes the reload.
    #[gpui::test]
    fn stale_disk_read_is_discarded_and_reloaded(cx: &mut TestAppContext) {
        // Arrange: Type "x" to make it unsaved.
        let (_dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        let stale = saved_epoch(&view, cx) - 1;

        // Act: Trigger the completion of content read with an old `saved_epoch` that differs from
        // the saved one.
        let (before, after) = finish_load_with(&view, cx, "theirs\n", stale);

        // Assert: It does not become a conflict, and the reload is redone.
        assert!(!has_conflict(&view, cx));
        assert_eq!(after, before + 1);
    }

    // Summary: Content read with the current `saved_epoch` that differs from the saved one becomes
    // a conflict, and the reload is not redone.
    #[gpui::test]
    fn current_disk_read_under_unsaved_edit_is_a_conflict_without_reloading(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Type "x" to make it unsaved.
        let (_dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        let current = saved_epoch(&view, cx);

        // Act: Trigger the completion of content read with the current `saved_epoch` that differs
        // from the saved one.
        let (before, after) = finish_load_with(&view, cx, "theirs\n", current);

        // Assert: It becomes a conflict, and the reload is not redone.
        assert!(has_conflict(&view, cx));
        assert_eq!(after, before);
    }

    // Summary: When a save succeeds `saved_epoch` advances, and disk content read before the save
    // is discarded.
    #[gpui::test]
    fn disk_read_from_before_a_save_is_discarded(cx: &mut TestAppContext) {
        // Arrange: Keep the `saved_epoch` before the save, type and save, then type one more
        // character to make it unsaved.
        let (_dir, view, cx) = open_view(cx, b"one\n");
        let before_save = saved_epoch(&view, cx);
        cx.simulate_input("x");
        save(&view, cx);
        cx.simulate_input("y");

        // Act: Trigger the completion of content read with the `saved_epoch` before the save.
        let (before, after) = finish_load_with(&view, cx, "theirs\n", before_save);

        // Assert: It does not become a conflict, and the reload is redone.
        assert!(!has_conflict(&view, cx));
        assert_eq!(after, before + 1);
    }

    // Summary: The Reload button advances `saved_epoch`, and disk content read before it is
    // discarded.
    #[gpui::test]
    fn disk_read_from_before_discarding_edits_is_discarded(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state and keep its `saved_epoch`.
        let (_dir, view, cx) = open_conflicted(cx);
        let before_discard = saved_epoch(&view, cx);

        // Act: Press the Reload button, type one more character, then trigger the completion of
        // content read with the kept `saved_epoch`.
        click_bar(cx, "conflict-reload");
        cx.simulate_input("y");
        let (before, after) = finish_load_with(&view, cx, "other\n", before_discard);

        // Assert: It does not become a conflict, and the reload is redone.
        assert!(!has_conflict(&view, cx));
        assert_eq!(after, before + 1);
    }

    // Summary: A reload of a view that is not unsaved advances `saved_epoch`, and disk content read
    // before it is discarded.
    #[gpui::test]
    fn disk_read_from_before_a_clean_reload_is_discarded(cx: &mut TestAppContext) {
        // Arrange: Keep the `saved_epoch`, trigger a reload of an external change, and type to make
        // it unsaved.
        let (dir, view, cx) = open_view(cx, b"one\n");
        let before_reload = saved_epoch(&view, cx);
        write_and_reload(&dir, &view, cx, "theirs\n");
        assert_eventually_in(&view, cx, "the file was not reloaded", |view| {
            view.text().as_deref() == Some("theirs\n")
        });
        cx.simulate_input("y");

        // Act: Trigger the completion of content read with the `saved_epoch` before the reload.
        let (before, after) = finish_load_with(&view, cx, "other\n", before_reload);

        // Assert: It does not become a conflict, and the reload is redone.
        assert!(!has_conflict(&view, cx));
        assert_eq!(after, before + 1);
    }

    // Summary: If the disk returns to the saved content while conflicted, the conflict is resolved
    // and the bar disappears.
    #[gpui::test]
    fn disk_returning_to_the_saved_content_resolves_the_conflict(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state.
        let (dir, view, cx) = open_conflicted(cx);

        // Act: Restore the disk to the content from when it was opened and reload.
        write_and_reload(&dir, &view, cx, "one\n");
        assert_eventually_in(&view, cx, "the conflict was not resolved", |view| {
            !view.has_conflict()
        });

        // Assert: The edits stay, and the bar disappears.
        assert_eq!(doc(&view, cx), "xone\n");
        assert!(is_dirty(&view, cx));
        assert!(!bar_is_shown(cx));
    }

    // Summary: Discarding the edits during a conversion does nothing, and both the conflict and
    // the edits stay.
    #[gpui::test]
    fn discarding_edits_during_composition_does_nothing(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state and start a conversion.
        let (_dir, view, cx) = open_conflicted(cx);
        mark(&view, cx, "に");

        // Act: Discard the edits.
        view.update(cx, |view, cx| view.discard_edits_for_conflict(cx));

        // Assert: The conflict stays, and the document is unchanged.
        assert!(has_conflict(&view, cx));
        assert_eq!(doc(&view, cx), "xone\n");
    }

    // Summary: With a conflict caused by two edit steps, one undo stays unsaved, does not reload,
    // and keeps the conflict.
    #[gpui::test]
    fn undo_that_stays_dirty_keeps_the_conflict_without_reloading(cx: &mut TestAppContext) {
        // Arrange: Make a conflict with two steps, a typing step and an Enter step.
        let (dir, view, cx) = open_view(cx, b"one\n");
        cx.simulate_input("x");
        press_enter(&view, cx);
        write_and_reload(&dir, &view, cx, "theirs\n");
        assert_eventually_in(&view, cx, "no conflict arose", |view| view.has_conflict());
        let generation = view.read_with(cx, |view, _| view.generation);

        // Act: Undo once.
        undo(cx);

        // Assert: It stays unsaved with the conflict, and no reload happens.
        assert!(is_dirty(&view, cx));
        assert!(has_conflict(&view, cx));
        assert_eq!(view.read_with(cx, |view, _| view.generation), generation);
    }

    // Summary: A load error clears the saved-state record and the conflict.
    #[gpui::test]
    fn read_error_clears_the_saved_disk_and_the_conflict(cx: &mut TestAppContext) {
        // Arrange: Put it in a conflict state, then empty the history so it is not unsaved.
        let (_dir, view, cx) = open_conflicted(cx);
        view.update(cx, |view, _| view.history = History::default());

        // Act: Trigger the completion of a load that failed with a permission error.
        view.update(cx, |view, cx| {
            let generation = view.generation;
            let error = io::Error::from(io::ErrorKind::PermissionDenied);
            view.finish_load(generation, Err(ReadFileError::Io(error)), cx);
        });

        // Assert: Both the saved-state record and the conflict are gone.
        assert!(view.read_with(cx, |view, _| view.saved_disk.is_none()));
        assert!(!has_conflict(&view, cx));
    }

    // Summary: Moving a view to a name of another language drops a parse that was running for the
    // old one, and colors by the new name.
    #[gpui::test]
    fn set_path_recolors_by_the_new_name(cx: &mut TestAppContext) {
        // Arrange: Open a Rust file and move it to a name without a language.
        let (dir, view, cx) = open_named(cx, "a.rs", b"fn main() {}\n");
        wait_for_spans(&view, cx);
        let renamed = dir.path().canonicalize().unwrap().join("a.txt");
        std::fs::rename(dir.path().join("a.rs"), &renamed).unwrap();

        // Act: Follow the file, with a parse for the old language still to finish.
        view.update(cx, |view, cx| {
            view.highlight_running = true;
            view.set_path(renamed.clone(), cx);
            view.finish_highlight(
                view.content,
                Document::new(Language::Rust),
                Highlighted {
                    range: 0..3,
                    spans: vec![span(0..2, Style::Keyword)],
                },
                cx,
            );
        });
        cx.run_until_parked();

        // Assert: There are no colors.
        view.read_with(cx, |view, _| {
            assert_eq!(view.path(), renamed);
            assert_eq!(view.highlight_spans(), None);
        });

        // Act: Move it back to the Rust name.
        let back = renamed.with_extension("rs");
        std::fs::rename(&renamed, &back).unwrap();
        view.update(cx, |view, cx| view.set_path(back, cx));

        // Assert: It is colored again.
        wait_for_spans(&view, cx);
        view.read_with(cx, |view, _| assert!(view.highlight_spans().is_some()));
    }

    // Summary: A file moved while it is being saved gets the write at its new path, and nothing is
    // left at the old one.
    #[gpui::test]
    fn a_save_running_during_a_move_writes_to_the_new_path(cx: &mut TestAppContext) {
        for (old, new) in [
            ("a.txt", "b.txt"),
            ("d/a.txt", "m/a.txt"),
            ("a.txt", "A.txt"),
        ] {
            // Arrange: An edited file.
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let (from, to) = (root.join(old), root.join(new));
            fs::create_dir_all(from.parent().unwrap()).unwrap();
            fs::write(&from, "alpha\n").unwrap();
            let (_dir, view, cx) = open_path(cx, dir, from.clone());
            cx.simulate_input("x");

            // Act: Start to save, and move the file before the write runs.
            let save = view.update(cx, |view, cx| {
                let save = view.save(cx);
                if from.parent() == to.parent() {
                    fs::rename(&from, &to).unwrap();
                } else {
                    fs::rename(from.parent().unwrap(), to.parent().unwrap()).unwrap();
                }
                view.set_path(to.clone(), cx);
                save
            });
            let saved = cx.foreground_executor().block_test(save);
            cx.run_until_parked();

            // Assert: The save succeeds, only the new path has the file, and the edit is kept.
            assert!(saved.is_ok(), "{new}: {saved:?}");
            let listed: Vec<_> = fs::read_dir(to.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            assert_eq!(listed, std::slice::from_ref(&to), "{new}");
            assert!(from.parent() == to.parent() || !from.exists(), "{new}");
            assert_eq!(fs::read_to_string(&to).unwrap(), "xalpha\n", "{new}");
            view.read_with(cx, |view, _| {
                assert_eq!(view.text().unwrap(), "xalpha\n");
                assert!(!view.is_dirty());
                assert!(!view.has_conflict());
            });
        }
    }

    // Summary: Following a move removes the deleted mark at once, before the file is read again.
    #[gpui::test]
    fn set_path_removes_the_deleted_mark_at_once(cx: &mut TestAppContext) {
        // Arrange: A file that was removed and read again.
        let (dir, view, cx) = open_view(cx, b"alpha\n");
        let root = dir.path().canonicalize().unwrap();
        fs::remove_file(root.join("sample.txt")).unwrap();
        view.update(cx, |view, cx| view.reload(cx));
        assert_eventually_in(&view, cx, "the file is not marked deleted", |view| {
            view.deleted
        });

        // Act: Follow it to a new path, and take the title before anything else runs.
        let title = view.update(cx, |view, cx| {
            view.set_path(root.join("other.txt"), cx);
            view.title(cx)
        });

        // Assert: The title is the new name alone.
        assert_eq!(title, "other.txt");
    }
}
