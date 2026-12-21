//! Editing for the file view (typing, newline, indent, delete, cut, paste, undo, redo, reload) and
//! the pure functions that compute ranges to delete and so on.

use std::borrow::Cow;
use std::ops::Range;

use gpui::{ClipboardItem, Context, Window};
use project::{Indent, TextFile};

use super::history::{Change, StepKind};
use super::motion::{self, Cursor};
use super::{
    FileState, FileView, FileViewEvent, Pos, TAB_WIDTH, columns, snap_to_grapheme, tab_fill,
};

type Shifts = Vec<(Range<usize>, usize)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deletion {
    Backward,
    Forward,
    WordBackward,
    WordForward,
    LineStart,
    LineEnd,
}

fn line_break_len(file: &TextFile, line: usize) -> usize {
    if line + 1 >= file.line_count() {
        return 0;
    }
    file.line_start(line + 1) - file.line_start(line) - file.line(line).len()
}

/// The range (document bytes) to delete when `deletion` is applied at `head`. Returns `selection`
/// if there is one. `None` when there is nothing to delete (for example Backspace at the start of
/// the document). Backward deletion at a line start and forward deletion at a line end delete the
/// line-separating newline.
pub fn deletion_range(
    file: &TextFile,
    head: usize,
    selection: Option<Range<usize>>,
    deletion: Deletion,
) -> Option<Range<usize>> {
    if selection.is_some() {
        return selection;
    }
    let line = file.line_of(head);
    let start = file.line_start(line);
    let text = file.line(line);
    let column = head - start;
    let join_before = || (line > 0).then(|| start - line_break_len(file, line - 1)..start);
    let join_after = || (line + 1 < file.line_count()).then(|| head..file.line_start(line + 1));
    let backward = column > 0;
    let forward = column < text.len();
    match deletion {
        Deletion::Backward if backward => {
            motion::prev_grapheme(&text, column).map(|byte| start + byte..head)
        }
        Deletion::WordBackward if backward => {
            Some(start + motion::word_start_before(&text, column)..head)
        }
        Deletion::LineStart if backward => Some(start..head),
        Deletion::Backward | Deletion::WordBackward | Deletion::LineStart => join_before(),
        Deletion::Forward if forward => {
            motion::next_grapheme(&text, column).map(|byte| head..start + byte)
        }
        Deletion::WordForward if forward => {
            Some(head..start + motion::word_end_after(&text, column))
        }
        Deletion::LineEnd if forward => Some(head..start + text.len()),
        Deletion::Forward | Deletion::WordForward | Deletion::LineEnd => join_after(),
    }
}

/// The newline string followed by the spaces and tabs from the start of `line` up to `column`
/// bytes.
pub fn newline_with_indent(file: &TextFile, line: &str, column: usize) -> String {
    let indent: String = line[..column.min(line.len())]
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .collect();
    format!("{}{indent}", file.line_ending().as_str())
}

fn display_column(text: &str) -> usize {
    text.chars().fold(0, |column, c| {
        column
            + if c == '\t' {
                tab_fill(column)
            } else {
                columns(c)
            }
    })
}

fn indent_unit(file: &TextFile) -> String {
    match file.indent() {
        Indent::Tab => "\t".to_owned(),
        Indent::Spaces(width) => " ".repeat(width),
    }
}

/// The string Tab inserts after `before` (from the line start to the cursor). If it is all spaces,
/// up to the next indent position.
pub fn tab_text(file: &TextFile, before: &str) -> String {
    match file.indent() {
        Indent::Tab => "\t".to_owned(),
        Indent::Spaces(width) => " ".repeat(width - display_column(before) % width),
    }
}

/// The lines covered by a selection over the range `start..end` (document bytes). If the end is at
/// a line start, that line is excluded.
pub fn selected_lines(file: &TextFile, start: usize, end: usize) -> Range<usize> {
    let first = file.line_of(start);
    let mut last = file.line_of(end);
    if end > start && end == file.line_start(last) && last > first {
        last -= 1;
    }
    first..last + 1
}

/// Positions (ascending document bytes) at which to add an indent to the start of each non-empty
/// line in `lines`.
pub fn indent_points(file: &TextFile, lines: Range<usize>) -> Vec<usize> {
    lines
        .filter(|&line| !file.line(line).is_empty())
        .map(|line| file.line_start(line))
        .collect()
}

/// Ranges (ascending document bytes) that remove one indent level from the start of `lines`.
pub fn outdent_ranges(file: &TextFile, lines: Range<usize>) -> Vec<Range<usize>> {
    let width = match file.indent() {
        Indent::Tab => TAB_WIDTH,
        Indent::Spaces(width) => width,
    };
    lines
        .filter_map(|line| {
            let start = file.line_start(line);
            let text = file.line(line);
            let len = if text.starts_with('\t') {
                1
            } else {
                text.bytes().take_while(|&b| b == b' ').take(width).count()
            };
            (len > 0).then_some(start..start + len)
        })
        .collect()
}

/// The `offset` after the per-line insertions. An insertion at the same position as `offset` is not
/// counted.
pub fn offset_after_inserts(points: &[usize], unit_len: usize, offset: usize) -> usize {
    offset + unit_len * points.iter().filter(|&&point| point < offset).count()
}

pub fn offset_after_removals(ranges: &[Range<usize>], offset: usize) -> usize {
    offset
        - ranges
            .iter()
            .map(|range| (offset.saturating_sub(range.start)).min(range.len()))
            .sum::<usize>()
}

pub fn pos_of(file: &TextFile, offset: usize) -> Pos {
    let line = file.line_of(offset);
    Pos {
        line,
        byte: offset - file.line_start(line),
    }
}

pub fn offset_of(file: &TextFile, pos: Pos) -> usize {
    file.line_start(pos.line) + pos.byte
}

impl FileView {
    fn offsets(&self) -> Option<(usize, usize)> {
        let file = self.file()?;
        Some((
            offset_of(file, self.cursor.anchor),
            offset_of(file, self.cursor.head),
        ))
    }

    /// The selection range (document bytes). `None` if there is no range.
    pub(super) fn selection_offsets(&self) -> Option<Range<usize>> {
        let (anchor, head) = self.offsets()?;
        (anchor != head).then(|| anchor.min(head)..anchor.max(head))
    }

    /// Applies `edits` to the document in order, and returns the change that keeps the replaced
    /// text, plus the ranges (ascending) that shift highlights and find. Ranges are in document
    /// bytes before `edits` are applied. `edits` are ordered from the last edit backward (when
    /// `ascending` is false) or from the first edit forward (when true).
    fn write_edits(
        &mut self,
        edits: &[(Range<usize>, String)],
        ascending: bool,
    ) -> Option<(Vec<Change>, Shifts)> {
        let FileState::Loaded { file, .. } = &mut self.state else {
            return None;
        };
        let mut changes = Vec::with_capacity(edits.len());
        let mut shifts = Vec::with_capacity(edits.len());
        let mut applied_delta = 0isize;
        for (range, text) in edits {
            let old = file
                .slice(range.clone())
                .map(Cow::into_owned)
                .unwrap_or_default();
            let edit = file.edit(range.clone(), text);
            let start = edit.start.wrapping_add_signed(-applied_delta);
            let old_end = edit.old_end.wrapping_add_signed(-applied_delta);
            shifts.push((start..old_end, text.len()));
            if ascending {
                applied_delta += text.len() as isize - (edit.old_end - edit.start) as isize;
            }
            changes.push(Change {
                range: range.clone(),
                old,
                new: text.clone(),
            });
        }
        if !ascending {
            shifts.reverse();
        }
        Some((changes, shifts))
    }

    /// Realigns highlights, find, and the cursor after the document changes. `shifts` are the
    /// changed ranges and their new lengths (ascending). The cursor is placed at bytes `anchor` and
    /// `head` in the document.
    fn after_text_change(
        &mut self,
        shifts: &[(Range<usize>, usize)],
        anchor: usize,
        head: usize,
        cx: &mut Context<Self>,
    ) {
        let FileState::Loaded { file, highlight } = &mut self.state else {
            return;
        };
        if let Some(highlighted) = highlight {
            highlight::shift_spans(&mut highlighted.spans, shifts);
        }
        let cursor = Cursor::range(pos_of(file, anchor), pos_of(file, head));
        self.content += 1;
        self.pending_find = None;
        self.shift_find_matches(shifts);
        self.show_cursor(cursor);
        self.schedule_highlight(cx);
        self.research_after_edit(head, cx);
    }

    fn finish_user_edit(&mut self, window: &Window, cx: &mut Context<Self>) {
        cx.emit(FileViewEvent::Pin);
        self.scroll.y = self.scroll.y.min(self.max_scroll().y);
        self.scroll_cursor_into_view(window, cx);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    /// Applies `edits` to the document in order and records them in history as a step of `kind`.
    /// Ranges are ordered from the last edit backward. When all the edits change nothing, does
    /// nothing and returns false. After applying, the cursor is at bytes `anchor` and `head` in the
    /// document.
    pub(super) fn apply_edits(
        &mut self,
        kind: StepKind,
        edits: &[(Range<usize>, String)],
        anchor: usize,
        head: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if edits
            .iter()
            .all(|(range, text)| range.is_empty() && text.is_empty())
        {
            return false;
        }
        let Some(before) = self.offsets() else {
            return false;
        };
        let Some((changes, shifts)) = self.write_edits(edits, false) else {
            return false;
        };
        self.history.record(kind, changes, before, (anchor, head));
        self.after_text_change(&shifts, anchor, head, cx);
        self.finish_user_edit(window, cx);
        true
    }

    /// Undoes the last step and places the cursor before that step.
    pub(super) fn undo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let Some(step) = self.history.pop_undo() else {
            return;
        };
        let edits: Vec<_> = step
            .changes
            .iter()
            .rev()
            .map(|change| {
                let start = change.range.start;
                (start..start + change.new.len(), change.old.clone())
            })
            .collect();
        self.replay(&edits, true, step.before, window, cx);
        self.history.push_redo(step);
        self.reload_if_conflict_resolved_by_history(cx);
    }

    /// Redoes the undone step and places the cursor after that step.
    pub(super) fn redo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let Some(step) = self.history.pop_redo() else {
            return;
        };
        let edits: Vec<_> = step
            .changes
            .iter()
            .map(|change| (change.range.clone(), change.new.clone()))
            .collect();
        self.replay(&edits, false, step.after, window, cx);
        self.history.push_undo(step);
        self.reload_if_conflict_resolved_by_history(cx);
    }

    fn replay(
        &mut self,
        edits: &[(Range<usize>, String)],
        ascending: bool,
        cursor: (usize, usize),
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, shifts)) = self.write_edits(edits, ascending) else {
            return;
        };
        self.after_text_change(&shifts, cursor.0, cursor.1, cx);
        self.finish_user_edit(window, cx);
    }

    /// Adds the loaded content `new` to history as a step over the one range that differs from the
    /// current document, and marks it as saved. If the content is the same, no step is added. A
    /// cursor outside the differing range stays; one inside moves to the range start.
    pub(super) fn reload_as_step(&mut self, new: TextFile, cx: &mut Context<Self>) {
        let before = self.offsets().unwrap_or_default();
        let FileState::Loaded { file, .. } = &mut self.state else {
            return;
        };
        let Some((old_range, new_range)) = file.changed_range(&new) else {
            *file = new;
            return;
        };
        let slice = |file: &TextFile, range: &Range<usize>| {
            file.slice(range.clone())
                .map(Cow::into_owned)
                .unwrap_or_default()
        };
        let change = Change {
            range: old_range.clone(),
            old: slice(file, &old_range),
            new: slice(&new, &new_range),
        };
        *file = new;
        let shift = |offset: usize| {
            if offset <= old_range.start {
                offset
            } else if offset >= old_range.end {
                offset - old_range.len() + new_range.len()
            } else {
                old_range.start
            }
        };
        let after = (shift(before.0), shift(before.1));
        self.history
            .record(StepKind::Reload, vec![change], before, after);
        self.history.mark_saved();
        self.after_text_change(&[(old_range, new_range.len())], after.0, after.1, cx);
        if let Some(file) = self.file() {
            let cursor = Cursor::range(
                snap_to_grapheme(file, self.cursor.anchor),
                snap_to_grapheme(file, self.cursor.head),
            );
            self.show_cursor(cursor);
        }
        self.scroll.y = self.scroll.y.min(self.max_scroll().y);
    }

    /// Replaces the selection (or the cursor position if none) with `text` and places the cursor
    /// after `text`.
    pub(super) fn replace_selection(
        &mut self,
        text: &str,
        kind: StepKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((anchor, head)) = self.offsets() else {
            return;
        };
        let range = anchor.min(head)..anchor.max(head);
        let after = range.start + text.len();
        self.apply_edits(kind, &[(range, text.to_owned())], after, after, window, cx);
    }

    /// Types `text` at the cursor. Newlines are normalized to the file's newline.
    pub(super) fn type_text(&mut self, text: &str, window: &Window, cx: &mut Context<Self>) {
        self.insert_text(text, StepKind::Typing, window, cx);
    }

    fn insert_text(&mut self, text: &str, kind: StepKind, window: &Window, cx: &mut Context<Self>) {
        let Some(file) = self.file() else {
            return;
        };
        let text = file.line_ending().normalize(text).into_owned();
        self.replace_selection(&text, kind, window, cx);
    }

    pub(super) fn insert_newline(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() || std::mem::take(&mut self.swallow_enter) {
            return;
        }
        let (Some(file), Some(range)) = (self.file(), self.range_or_cursor()) else {
            return;
        };
        let line = file.line_of(range.start);
        let text = newline_with_indent(file, &file.line(line), range.start - file.line_start(line));
        self.replace_selection(&text, StepKind::Other, window, cx);
    }

    fn range_or_cursor(&self) -> Option<Range<usize>> {
        let (anchor, head) = self.offsets()?;
        Some(anchor.min(head)..anchor.max(head))
    }

    pub(super) fn indent(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let (Some(file), Some(range), Some((anchor, head))) =
            (self.file(), self.range_or_cursor(), self.offsets())
        else {
            return;
        };
        if range.is_empty() {
            let line = file.line_of(range.start);
            let line_start = file.line_start(line);
            let before = file.line(line);
            let text = tab_text(file, &before[..range.start - line_start]);
            self.replace_selection(&text, StepKind::Other, window, cx);
            return;
        }
        let unit = indent_unit(file);
        let points = indent_points(file, selected_lines(file, range.start, range.end));
        let edits: Vec<_> = points
            .iter()
            .rev()
            .map(|&point| (point..point, unit.clone()))
            .collect();
        let shift = |offset| offset_after_inserts(&points, unit.len(), offset);
        let (anchor, head) = (shift(anchor), shift(head));
        self.apply_edits(StepKind::Other, &edits, anchor, head, window, cx);
    }

    pub(super) fn outdent(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let (Some(file), Some(range), Some((anchor, head))) =
            (self.file(), self.range_or_cursor(), self.offsets())
        else {
            return;
        };
        let ranges = outdent_ranges(file, selected_lines(file, range.start, range.end));
        let edits: Vec<_> = ranges
            .iter()
            .rev()
            .map(|range| (range.clone(), String::new()))
            .collect();
        let shift = |offset| offset_after_removals(&ranges, offset);
        let (anchor, head) = (shift(anchor), shift(head));
        self.apply_edits(StepKind::Other, &edits, anchor, head, window, cx);
    }

    pub(super) fn delete(&mut self, deletion: Deletion, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let Some(file) = self.file() else {
            return;
        };
        let head = offset_of(file, self.cursor.head);
        let Some(range) = deletion_range(file, head, self.selection_offsets(), deletion) else {
            return;
        };
        let start = range.start;
        self.apply_edits(
            StepKind::Deleting,
            &[(range, String::new())],
            start,
            start,
            window,
            cx,
        );
    }

    /// The selection range, or the whole cursor line (including its trailing newline) if none.
    fn copy_range(&self) -> Option<Range<usize>> {
        let file = self.file()?;
        self.selection_offsets().or_else(|| {
            let line = file.line_of(offset_of(file, self.cursor.head));
            Some(file.line_start(line)..file.line_start(line + 1))
        })
    }

    pub(super) fn copy_text(&self) -> Option<String> {
        let range = self.copy_range()?;
        self.file()?
            .slice(range)
            .map(std::borrow::Cow::into_owned)
            .filter(|text| !text.is_empty())
    }

    pub(super) fn copy(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.copy_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub(super) fn cut(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let (Some(text), Some(range)) = (self.copy_text(), self.copy_range()) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let start = range.start;
        self.apply_edits(
            StepKind::Other,
            &[(range, String::new())],
            start,
            start,
            window,
            cx,
        );
    }

    pub(super) fn paste_clipboard(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.insert_text(&text, StepKind::Other, window, cx);
        }
    }
}
