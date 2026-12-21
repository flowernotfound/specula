//! Text input such as the Japanese IME (text being converted stays out of the document until it is
//! committed).

use std::ops::Range;

use gpui::{
    Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point, px, size,
};
use project::{utf16_len, utf16_to_byte};

use super::edit::{offset_of, pos_of};
use super::history::StepKind;
use super::motion::Cursor;
use super::{FileView, visible_line};

/// Text being converted. `offset` is the position (in bytes) in the document where it will be
/// inserted.
pub struct Marked {
    pub text: String,
    pub offset: usize,
    /// The range selected among the candidates (a UTF-16 position within `text`).
    pub selected: Range<usize>,
    /// The selection was deleted when the conversion started (grouped with the commit insertion as
    /// one step).
    pub replaced_selection: bool,
}

impl FileView {
    /// The macOS IME also sends the Enter that commits a conversion as a key, so the Enter right
    /// after a commit is swallowed until the next frame.
    fn swallow_enter_until_next_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.swallow_enter = true;
        let view = cx.entity();
        window.on_next_frame(move |_, cx| view.update(cx, |view, _| view.swallow_enter = false));
    }

    /// The document position (in bytes) where the text being converted goes. Out of range or
    /// mid-character, it is clamped to a boundary.
    fn marked_offset(&self) -> Option<usize> {
        Some(self.file()?.snap(self.marked.as_ref()?.offset))
    }

    pub(super) fn composing_line(&self) -> Option<(usize, usize)> {
        let pos = pos_of(self.file()?, self.marked_offset()?);
        Some((pos.line, pos.byte))
    }

    /// The line's text after inserting the text being converted. `None` when no conversion is in
    /// progress.
    pub(super) fn composing_text(&self, line: usize) -> Option<String> {
        let file = self.file()?;
        let (marked_line, byte) = self.composing_line()?;
        if marked_line != line {
            return None;
        }
        let text = visible_line(file, line);
        let byte = byte.min(text.len());
        Some(format!(
            "{}{}{}",
            &text[..byte],
            self.marked.as_ref()?.text,
            &text[byte..]
        ))
    }

    fn marked_utf16_range(&self) -> Option<Range<usize>> {
        let marked = self.marked.as_ref()?;
        let start = self.file()?.utf16_of(self.marked_offset()?);
        Some(start..start + utf16_len(&marked.text))
    }

    fn commit_marked(&mut self, text: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(offset) = self.marked_offset() else {
            self.marked = None;
            return;
        };
        let Some(marked) = self.marked.take() else {
            return;
        };
        let text = text.map_or(marked.text, str::to_owned);
        let text = self.file().map_or(text.clone(), |file| {
            file.line_ending().normalize(&text).into_owned()
        });
        let after = offset + text.len();
        let recorded = self.apply_edits(
            StepKind::Other,
            &[(offset..offset, text)],
            after,
            after,
            window,
            cx,
        );
        if recorded && marked.replaced_selection {
            self.history.join_last_two();
        }
        self.swallow_enter_until_next_frame(window, cx);
        window.invalidate_character_coordinates();
        self.run_deferred_reload(cx);
    }

    fn run_deferred_reload(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.reload_pending) {
            self.reload(cx);
        }
    }

    fn bytes_of_utf16(&self, range: Range<usize>) -> Option<Range<usize>> {
        let file = self.file()?;
        Some(file.byte_of_utf16(range.start)..file.byte_of_utf16(range.end))
    }
}

impl EntityInputHandler for FileView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let file = self.file()?;
        let doc = |from: usize, to: usize| {
            file.slice(file.byte_of_utf16(from)..file.byte_of_utf16(to))
                .unwrap_or_default()
        };
        let marked = self.marked_utf16_range().zip(self.marked.as_ref());
        let marked_len = marked.as_ref().map_or(0, |(range, _)| range.len());
        let total = file.utf16_of(file.len()) + marked_len;
        let start = range.start.min(total);
        let end = range.end.clamp(start, total);
        *adjusted_range = Some(start..end);
        let Some((marked_range, marked)) = marked else {
            return Some(doc(start, end).into_owned());
        };
        let mut text = String::new();
        if start < marked_range.start {
            text.push_str(&doc(start, end.min(marked_range.start)));
        }
        let (from, to) = (start.max(marked_range.start), end.min(marked_range.end));
        if from < to {
            let local = |units: usize| utf16_to_byte(&marked.text, units - marked_range.start);
            text.push_str(&marked.text[local(from)..local(to)]);
        }
        if end > marked_range.end {
            text.push_str(&doc(
                start.max(marked_range.end) - marked_len,
                end - marked_len,
            ));
        }
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let file = self.file()?;
        if let Some(marked) = &self.marked {
            let start = file.utf16_of(file.snap(marked.offset));
            return Some(UTF16Selection {
                range: start + marked.selected.start..start + marked.selected.end,
                reversed: false,
            });
        }
        let (anchor, head) = (
            file.utf16_of(offset_of(file, self.cursor.anchor)),
            file.utf16_of(offset_of(file, self.cursor.head)),
        );
        Some(UTF16Selection {
            range: anchor.min(head)..anchor.max(head),
            reversed: head < anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_utf16_range()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_marked(None, window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked.is_some() {
            self.commit_marked(Some(text), window, cx);
            return;
        }
        let Some(range) = range.and_then(|range| self.bytes_of_utf16(range)) else {
            self.type_text(text, window, cx);
            return;
        };
        let Some(file) = self.file() else {
            return;
        };
        let text = file.line_ending().normalize(text).into_owned();
        let after = range.start + text.len();
        self.apply_edits(StepKind::Typing, &[(range, text)], after, after, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = new_selected_range.unwrap_or(utf16_len(new_text)..utf16_len(new_text));
        if let Some(marked) = self.marked.as_mut() {
            if new_text.is_empty() {
                self.marked = None;
                self.run_deferred_reload(cx);
            } else {
                marked.text = new_text.to_owned();
                marked.selected = selected;
            }
        } else if !new_text.is_empty() {
            let Some(file) = self.file() else {
                return;
            };
            let target = range
                .and_then(|range| self.bytes_of_utf16(range))
                .or_else(|| self.selection_offsets());
            let offset = target
                .as_ref()
                .map_or_else(|| offset_of(file, self.cursor.head), |range| range.start);
            let mut replaced_selection = false;
            if let Some(range) = target.filter(|range| !range.is_empty()) {
                replaced_selection = self.apply_edits(
                    StepKind::Other,
                    &[(range, String::new())],
                    offset,
                    offset,
                    window,
                    cx,
                );
            }
            self.marked = Some(Marked {
                text: new_text.to_owned(),
                offset,
                selected,
                replaced_selection,
            });
            if let Some(file) = self.file() {
                let pos = pos_of(file, offset);
                self.place_cursor(Cursor::range(pos, pos));
            }
        }
        self.scroll_cursor_into_view(window, cx);
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let file = self.file()?;
        let (offset, extra) = match (self.marked_utf16_range(), &self.marked) {
            (Some(marked_range), Some(marked)) if range_utf16.start > marked_range.start => {
                if range_utf16.start <= marked_range.end {
                    let inside = range_utf16.start - marked_range.start;
                    (
                        file.snap(marked.offset),
                        utf16_to_byte(&marked.text, inside),
                    )
                } else {
                    let doc = range_utf16.start - marked_range.len();
                    (file.byte_of_utf16(doc), marked.text.len())
                }
            }
            _ => (file.byte_of_utf16(range_utf16.start), 0),
        };
        let pos = pos_of(file, offset);
        let text = self
            .composing_text(pos.line)
            .unwrap_or_else(|| visible_line(file, pos.line).into_owned());
        let byte = if self
            .composing_line()
            .is_some_and(|(line, _)| line == pos.line)
        {
            pos.byte + extra
        } else {
            pos.byte
        };
        let x = self.x_of(window, &text, byte);
        let line_height = self.line_height();
        let origin = element_bounds.origin
            + point(
                self.text_left(file.line_count()) - self.scroll.x + x,
                line_height * pos.line as f32 - self.scroll.y,
            );
        Some(Bounds::new(
            origin,
            size(px(self.metrics.cell_width), line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
