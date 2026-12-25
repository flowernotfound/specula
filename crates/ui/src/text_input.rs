//! A single-line input field that accepts input through the Japanese IME.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, InputHandler, InteractiveElement, IntoElement,
    KeyBinding, KeyDownEvent, ParentElement, Pixels, Point, Render, SharedString, Styled,
    UTF16Selection, Window, actions, canvas, div, point, px, size,
};
use settings::Language;
use unicode_width::UnicodeWidthStr;

use crate::settings::language;
use crate::shared_actions::Paste;
use crate::theme::Theme;

pub const KEY_CONTEXT: &str = "TextInput";

actions!(specula, [SubmitInput]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("enter", SubmitInput, Some(KEY_CONTEXT))]);
}

const GLYPH_WIDTH_RATIO: f32 = 0.55;
const CARET_WIDTH_PX: f32 = 1.0;

pub enum TextInputEvent {
    Changed,
    /// An Enter that arrives neither during composition nor right after composition is confirmed
    /// (before the next redraw).
    Submit,
}

pub struct TextInput {
    text: String,
    marked: Option<String>,
    swallow_enter: bool,
    bytes_after_caret: usize,
    before_selected: bool,
    placeholder: fn(Language) -> &'static str,
    font_size: f32,
    padding: f32,
    focus_handle: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    pub fn new(
        placeholder: fn(Language) -> &'static str,
        font_size: f32,
        padding: f32,
        cx: &mut Context<Self>,
    ) -> TextInput {
        TextInput {
            text: String::new(),
            marked: None,
            swallow_enter: false,
            bytes_after_caret: 0,
            before_selected: false,
            placeholder,
            font_size,
            padding,
            focus_handle: cx.focus_handle(),
            bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn selected_text(&self) -> &str {
        if self.before_selected {
            self.before()
        } else {
            ""
        }
    }

    pub fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn marked_text(&self) -> Option<&str> {
        self.marked.as_deref()
    }

    fn caret(&self) -> usize {
        self.text.len() - self.bytes_after_caret
    }

    fn before(&self) -> &str {
        &self.text[..self.caret()]
    }

    /// Replaces the content and puts the caret at the end. Emits `Changed` only when it changed.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.before_selected = false;
        self.bytes_after_caret = 0;
        if self.text == text {
            cx.notify();
            return;
        }
        self.text = text.to_owned();
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    /// Selects the whole content. The next input or deletion replaces the selected content.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.select_prefix(self.text.len(), cx);
    }

    /// Selects the content up to the byte position `end`, a character boundary, and puts the caret
    /// there. The next input or deletion replaces the selected content.
    pub fn select_prefix(&mut self, end: usize, cx: &mut Context<Self>) {
        self.bytes_after_caret = self.text.len() - end;
        self.before_selected = end > 0;
        cx.notify();
    }

    /// Moves the caret one character back. With a selection, moves to its start instead.
    pub fn move_left(&mut self, cx: &mut Context<Self>) {
        let caret = match self.before().chars().next_back() {
            _ if self.before_selected => 0,
            Some(c) => self.caret() - c.len_utf8(),
            None => 0,
        };
        self.move_to(caret, cx);
    }

    /// Moves the caret one character forward. With a selection, moves to its end instead.
    pub fn move_right(&mut self, cx: &mut Context<Self>) {
        let next = self.text[self.caret()..].chars().next();
        let caret = match next {
            Some(c) if !self.before_selected => self.caret() + c.len_utf8(),
            _ => self.caret(),
        };
        self.move_to(caret, cx);
    }

    pub fn move_to_start(&mut self, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    pub fn move_to_end(&mut self, cx: &mut Context<Self>) {
        self.move_to(self.text.len(), cx);
    }

    fn move_to(&mut self, caret: usize, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        self.before_selected = false;
        self.bytes_after_caret = self.text.len() - caret;
        cx.notify();
    }

    fn delete_before_caret(&mut self) {
        self.text.drain(..self.caret());
    }

    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if text.is_empty() {
            return;
        }
        if std::mem::take(&mut self.before_selected) {
            self.delete_before_caret();
        }
        self.text.insert_str(self.caret(), &text);
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    pub fn backspace(&mut self, whole: bool, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let selected = std::mem::take(&mut self.before_selected);
        if whole || selected {
            self.delete_before_caret();
        } else if let Some(c) = self.before().chars().next_back() {
            self.text.remove(self.caret() - c.len_utf8());
        }
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let line = text.lines().next().unwrap_or_default().to_owned();
            self.insert(&line, cx);
        }
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        if std::mem::take(&mut self.swallow_enter) {
            return;
        }
        cx.emit(TextInputEvent::Submit);
    }

    fn text_width(&self, text: &str) -> f32 {
        text.width() as f32 * self.font_size * GLYPH_WIDTH_RATIO
    }

    fn caret_overflow_width(&self) -> f32 {
        let shown = self.text_width(self.before())
            + self.text_width(self.marked.as_deref().unwrap_or_default())
            + CARET_WIDTH_PX;
        let inner = f32::from(self.bounds.get().size.width) - 2.0 * self.padding;
        if inner <= 0.0 {
            return 0.0;
        }
        (shown - inner).max(0.0)
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let input = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let bounds_cell = self.bounds.clone();
        let mut line = div()
            .debug_selector(|| "text-input-line".into())
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .whitespace_nowrap()
            .relative()
            .left(px(-self.caret_overflow_width()));
        if self.text.is_empty() && self.marked.is_none() {
            let placeholder = (self.placeholder)(language(cx));
            line = line.child(
                div()
                    .debug_selector(move || format!("text-input-placeholder:{placeholder}"))
                    .text_color(theme.text.muted)
                    .child(SharedString::from(placeholder)),
            );
        }
        let mut before = div().child(self.before().to_owned());
        if self.before_selected {
            before = before.bg(theme.selection.text);
        }
        let caret_shown = !self.before_selected && self.focus_handle.is_focused(window);
        let line = line
            .child(before)
            .children(
                self.marked
                    .clone()
                    .map(|marked| div().underline().child(marked)),
            )
            .children(caret_shown.then(|| {
                div()
                    .debug_selector(|| "text-input-caret".into())
                    .w(px(CARET_WIDTH_PX))
                    .h(px(self.font_size))
                    .bg(theme.text.primary)
            }))
            .child(self.text[self.caret()..].to_owned());
        div()
            .id("text-input")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .items_center()
            .px(px(self.padding))
            .text_size(px(self.font_size))
            .text_color(theme.text.primary)
            .cursor_text()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "backspace" {
                    this.backspace(event.keystroke.modifiers.platform, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &SubmitInput, _, cx| this.submit(cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        bounds_cell.set(bounds);
                        window.handle_input(
                            &focus_handle,
                            TextInputHandler {
                                input: input.clone(),
                            },
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(line),
            )
    }
}

pub struct TextInputHandler {
    pub input: gpui::Entity<TextInput>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

impl InputHandler for TextInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        let input = self.input.read(cx);
        let end = utf16_len(input.before());
        let start = if input.before_selected { 0 } else { end };
        Some(UTF16Selection {
            range: start..end,
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let input = self.input.read(cx);
        let start = utf16_len(input.before());
        input
            .marked
            .as_ref()
            .map(|marked| start..start + utf16_len(marked))
    }

    fn text_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<String> {
        None
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let was_composing = self.input.update(cx, |input, cx| {
            let was_composing = input.marked.take().is_some();
            input.swallow_enter |= was_composing;
            input.insert(text, cx);
            cx.notify();
            was_composing
        });
        if was_composing {
            let input = self.input.clone();
            window.on_next_frame(move |_, cx| {
                input.update(cx, |input, _| input.swallow_enter = false)
            });
            window.invalidate_character_coordinates();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.input.update(cx, |input, cx| {
            if std::mem::take(&mut input.before_selected) && !new_text.is_empty() {
                input.delete_before_caret();
                cx.emit(TextInputEvent::Changed);
            }
            input.marked = (!new_text.is_empty()).then(|| new_text.to_owned());
            cx.notify();
        });
        window.invalidate_character_coordinates();
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.marked = None;
            cx.notify();
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let input = self.input.read(cx);
        let field = input.bounds.get();
        let marked = input.marked.as_deref().unwrap_or_default();
        let before_marked = range_utf16.start.saturating_sub(utf16_len(input.before()));
        let mut units = 0;
        let shown: String = marked
            .chars()
            .take_while(|ch| {
                units += ch.len_utf16();
                units <= before_marked
            })
            .collect();
        let x = input.padding + input.text_width(input.before()) + input.text_width(&shown)
            - input.caret_overflow_width();
        Some(Bounds::new(
            field.origin + point(px(x), px(0.0)),
            size(px(input.font_size), field.size.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::test_support::advance_frame;

    const FONT_SIZE_PX: f32 = 14.0;
    const PADDING_PX: f32 = 10.0;

    fn open_input(cx: &mut TestAppContext) -> (Entity<TextInput>, &mut VisualTestContext) {
        cx.update(crate::test_support::install_defaults);
        let (input, cx) =
            cx.add_window_view(|_, cx| TextInput::new(|_| "input", FONT_SIZE_PX, PADDING_PX, cx));
        cx.update(|window, cx| window.focus(&input.read(cx).focus_handle().clone(), cx));
        (input, cx)
    }

    const NARROW_WIDTH_PX: f32 = 150.0;
    const ROW_HEIGHT_PX: f32 = 26.0;

    struct Narrow(Entity<TextInput>);

    impl Render for Narrow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(NARROW_WIDTH_PX))
                .h(px(ROW_HEIGHT_PX))
                .child(self.0.clone())
        }
    }

    fn open_narrow_input(cx: &mut TestAppContext) -> (Entity<TextInput>, &mut VisualTestContext) {
        cx.update(crate::test_support::install_defaults);
        let input = cx.new(|cx| TextInput::new(|_| "input", FONT_SIZE_PX, PADDING_PX, cx));
        let (_, cx) = cx.add_window_view({
            let input = input.clone();
            move |_, _| Narrow(input)
        });
        cx.update(|window, cx| window.focus(&input.read(cx).focus_handle().clone(), cx));
        (input, cx)
    }

    fn handler(input: &Entity<TextInput>) -> TextInputHandler {
        TextInputHandler {
            input: input.clone(),
        }
    }

    fn count_events(
        input: &Entity<TextInput>,
        cx: &mut VisualTestContext,
    ) -> (Rc<Cell<usize>>, Rc<Cell<usize>>) {
        let changed = Rc::new(Cell::new(0));
        let submitted = Rc::new(Cell::new(0));
        let (changes, submits) = (changed.clone(), submitted.clone());
        cx.update(|_, cx| {
            cx.subscribe(input, move |_, event: &TextInputEvent, _| match event {
                TextInputEvent::Changed => changes.set(changes.get() + 1),
                TextInputEvent::Submit => submits.set(submits.get() + 1),
            })
            .detach();
        });
        (changed, submitted)
    }

    // Summary: Text under composition does not enter text and emits no change notification; only
    // the confirmed text becomes text.
    #[gpui::test]
    fn marked_text_is_not_text_until_committed(cx: &mut TestAppContext) {
        // Arrange: An empty field and a record of change notifications.
        let (input, cx) = open_input(cx);
        let (changed, _) = count_events(&input, cx);
        let mut handler = handler(&input);

        // Act: Start composing the hiragana reading of "sekkei" (design), read the range, and
        // confirm it with its kanji conversion.
        let marked = cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "せっけい", None, window, cx);
            handler.marked_text_range(window, cx)
        });
        let during = input.read_with(cx, |input, _| {
            (
                input.text().to_owned(),
                input.marked_text().map(str::to_owned),
            )
        });
        let changes_while_marked = changed.get();
        let unmarked = cx.update(|window, cx| {
            handler.replace_text_in_range(None, "設計", window, cx);
            handler.marked_text_range(window, cx)
        });

        // Assert: During composition text is empty, four characters are being composed, and no
        // notification was emitted.
        assert_eq!(marked, Some(0..4));
        assert_eq!(during, (String::new(), Some("せっけい".to_owned())));
        assert_eq!(changes_while_marked, 0);

        // Assert: After confirmation text is the converted word, nothing is being composed, and one
        // notification is emitted.
        assert_eq!(unmarked, None);
        assert_eq!(
            input.read_with(cx, |input, _| input.text().to_owned()),
            "設計"
        );
        assert_eq!(changed.get(), 1);
    }

    // Summary: An Enter during composition and an Enter right after confirmation (before the
    // redraw) do not submit, while an Enter after the redraw does.
    #[gpui::test]
    fn enter_during_and_right_after_composition_does_not_submit(cx: &mut TestAppContext) {
        // Arrange: An empty field and a record of submit notifications.
        let (input, cx) = open_input(cx);
        let (_, submitted) = count_events(&input, cx);
        let mut handler = handler(&input);

        // Act: Send an Enter during composition, an Enter right after confirming, and an Enter
        // after redrawing.
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "に", None, window, cx)
        });
        input.update(cx, |input, cx| input.submit(cx));
        let while_marked = submitted.get();
        cx.update(|window, cx| handler.replace_text_in_range(None, "a", window, cx));
        input.update(cx, |input, cx| input.submit(cx));
        let right_after = submitted.get();
        advance_frame(cx);
        input.update(cx, |input, cx| input.submit(cx));

        // Assert: The first two do not submit, and only the third submits, once.
        assert_eq!((while_marked, right_after, submitted.get()), (0, 0, 1));
    }

    // Summary: Positions of composing text are counted in UTF-16 length, so a surrogate pair
    // character also counts toward the width.
    #[gpui::test]
    fn bounds_count_surrogate_pair_in_marked_text(cx: &mut TestAppContext) {
        // Arrange: A field composing an emoji followed by a hiragana character.
        let (input, cx) = open_input(cx);
        let mut handler = handler(&input);
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "😀あ", None, window, cx)
        });

        // Act: Ask for the position at the start of the composing text and at UTF-16 offset 2
        // (0-based), just before the hiragana character.
        let (start, after_emoji) = cx.update(|window, cx| {
            (
                handler.bounds_for_range(0..0, window, cx).unwrap(),
                handler.bounds_for_range(2..2, window, cx).unwrap(),
            )
        });

        // Assert: The difference between the two positions is the width of the emoji (width 2).
        let expected = 2.0 * FONT_SIZE_PX * GLYPH_WIDTH_RATIO;
        let moved = f32::from(after_emoji.origin.x - start.origin.x);
        assert!((moved - expected).abs() < 0.01);
    }

    // Summary: Backspace with `whole` false deletes one character, with `whole` true deletes
    // everything, and does nothing during composition.
    #[gpui::test]
    fn backspace_removes_one_char_or_all_but_not_while_marked(cx: &mut TestAppContext) {
        // Arrange: A field with two hiragana characters entered.
        let (input, cx) = open_input(cx);
        input.update(cx, |input, cx| input.insert("あい", cx));
        let text = |cx: &mut VisualTestContext| input.read_with(cx, |i, _| i.text().to_owned());

        // Act: Call backspace with `whole` false.
        input.update(cx, |input, cx| input.backspace(false, cx));

        // Assert: Only the first hiragana character remains.
        assert_eq!(text(cx), "あ");

        // Act: Call backspace during composition.
        let mut handler = handler(&input);
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "う", None, window, cx)
        });
        input.update(cx, |input, cx| input.backspace(false, cx));

        // Assert: Nothing changes.
        assert_eq!(text(cx), "あ");

        // Act: Confirm the composition, then call backspace with `whole` true.
        cx.update(|window, cx| handler.replace_text_in_range(None, "う", window, cx));
        input.update(cx, |input, cx| input.backspace(true, cx));

        // Assert: The field is empty.
        assert_eq!(text(cx), "");
    }

    // Summary: With a long input that does not fit the width, both the position to draw the end and
    // the position of the conversion candidates stay within the field width.
    #[gpui::test]
    fn long_text_is_scrolled_so_the_tail_and_candidate_window_stay_in_the_field(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Put a short input that fits into a field of width NARROW_WIDTH_PX, and record
        // the position at that point.
        let (input, cx) = open_narrow_input(cx);
        let mut handler = handler(&input);
        input.update(cx, |input, cx| input.insert("abc", cx));
        cx.run_until_parked();
        let short_x = cx.update(|window, cx| {
            f32::from(handler.bounds_for_range(3..3, window, cx).unwrap().origin.x)
        });
        let short_line = cx.debug_bounds("text-input-line").unwrap();

        // Act: Append 60 characters well past the width, start composing the hiragana reading of
        // "sekkei", and ask for the position of the end.
        input.update(cx, |input, cx| input.insert(&"x".repeat(60), cx));
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "せっけい", None, window, cx)
        });
        cx.run_until_parked();
        let end = 63;
        let (marked_start, marked_end) = cx.update(|window, cx| {
            (
                handler.bounds_for_range(end..end, window, cx).unwrap(),
                handler
                    .bounds_for_range(end + 4..end + 4, window, cx)
                    .unwrap(),
            )
        });
        let line = cx.debug_bounds("text-input-line").unwrap();

        // Assert: The position for the short input stays at padding plus the width of three
        // characters, without shifting.
        let glyph = FONT_SIZE_PX * GLYPH_WIDTH_RATIO;
        assert!((short_x - (PADDING_PX + 3.0 * glyph)).abs() < 0.01);
        assert!(f32::from(short_line.origin.x) >= 0.0);

        // Assert: For the long input, both the start and the end of the composing text are within
        // the field width.
        assert!(f32::from(marked_start.origin.x) < NARROW_WIDTH_PX);
        assert!(f32::from(marked_end.origin.x) <= NARROW_WIDTH_PX - PADDING_PX + 0.01);
        assert!(f32::from(marked_end.origin.x) > f32::from(marked_start.origin.x));

        // Assert: The drawn line is shifted left, and the distance from the line start to the
        // candidate position is the width of the input plus the composing text.
        assert!(f32::from(line.origin.x) < 0.0);
        let shown_width = (63.0 + 8.0) * glyph;
        let measured = f32::from(marked_end.origin.x - line.origin.x);
        assert!((measured - shown_width).abs() < 0.5);
    }

    // Summary: After selecting everything, the next input and deletion replace the content, and
    // `set_text` notifies a change only when it changed.
    #[gpui::test]
    fn select_all_makes_the_next_edit_replace_and_set_text_notifies_on_change(
        cx: &mut TestAppContext,
    ) {
        // Arrange: A field with two hiragana characters, and a record of change notifications.
        let (input, cx) = open_input(cx);
        input.update(cx, |input, cx| input.insert("あい", cx));
        let (changed, _) = count_events(&input, cx);
        let text = |cx: &mut VisualTestContext| input.read_with(cx, |i, _| i.text().to_owned());

        // Act: Select everything and type "u".
        input.update(cx, |input, cx| input.select_all(cx));
        input.update(cx, |input, cx| input.insert("u", cx));

        // Assert: The content is only "u".
        assert_eq!(text(cx), "u");

        // Act: Select everything and call a one-character deletion.
        input.update(cx, |input, cx| input.select_all(cx));
        input.update(cx, |input, cx| input.backspace(false, cx));

        // Assert: The content is empty.
        assert_eq!(text(cx), "");

        // Act: Call `set_text` twice with the same content and once with different content.
        let before = changed.get();
        input.update(cx, |input, cx| input.set_text("x", cx));
        input.update(cx, |input, cx| input.set_text("x", cx));
        input.update(cx, |input, cx| input.set_text("y", cx));

        // Assert: Notifications fire only for the two changes, and the content is "y".
        assert_eq!(changed.get() - before, 2);
        assert_eq!(text(cx), "y");
    }

    // Summary: With a prefix selected, typing replaces only that part, and the caret can be moved
    // through the rest.
    #[gpui::test]
    fn a_selected_prefix_is_replaced_and_the_caret_moves(cx: &mut TestAppContext) {
        // Arrange: A field with "note.md" whose "note" is selected.
        let (input, cx) = open_input(cx);
        let text = |cx: &mut VisualTestContext| input.read_with(cx, |i, _| i.text().to_owned());
        input.update(cx, |input, cx| {
            input.set_text("note.md", cx);
            input.select_prefix(4, cx);
        });
        let selected = input.read_with(cx, |i, _| i.selected_text().to_owned());

        // Act: Type over the selection.
        input.update(cx, |input, cx| input.insert("ab", cx));

        // Assert: Only the selected part was replaced, and nothing is selected.
        assert_eq!(selected, "note");
        assert_eq!(text(cx), "ab.md");
        assert_eq!(input.read_with(cx, |i, _| i.selected_text().to_owned()), "");

        // Act: Move back one character and delete the one before the caret.
        input.update(cx, |input, cx| {
            input.move_left(cx);
            input.backspace(false, cx);
        });

        // Assert: The character before the caret is gone.
        assert_eq!(text(cx), "b.md");

        // Act: Go to the end, delete once, and type.
        input.update(cx, |input, cx| {
            input.move_to_end(cx);
            input.backspace(false, cx);
            input.insert("x", cx);
        });

        // Assert: The edit happened at the end.
        assert_eq!(text(cx), "b.mx");

        // Act: Select a prefix again, step right out of it, and type.
        input.update(cx, |input, cx| {
            input.select_prefix(1, cx);
            input.move_right(cx);
            input.insert("y", cx);
        });

        // Assert: The text was inserted after the former selection.
        assert_eq!(text(cx), "by.mx");
    }

    // Summary: The caret is drawn at the end of the text while the field has the focus.
    #[gpui::test]
    fn the_caret_is_drawn_at_the_end(cx: &mut TestAppContext) {
        // Arrange: A field with a selected prefix.
        let (input, cx) = open_input(cx);
        input.update(cx, |input, cx| {
            input.set_text("note.md", cx);
            input.select_prefix(4, cx);
        });
        cx.run_until_parked();

        // Act: Move to the end.
        input.update(cx, |input, cx| input.move_to_end(cx));
        cx.run_until_parked();

        // Assert: The caret is drawn.
        assert!(cx.debug_bounds("text-input-caret").is_some());
    }

    // Summary: The range reported to the input method covers the selection.
    #[gpui::test]
    fn the_selected_range_is_reported(cx: &mut TestAppContext) {
        // Arrange: A field with a selected prefix.
        let (input, cx) = open_input(cx);
        input.update(cx, |input, cx| {
            input.set_text("note.md", cx);
            input.select_prefix(4, cx);
        });
        let mut handler = handler(&input);

        // Act: Ask for the selected range.
        let range = cx.update(|window, cx| handler.selected_text_range(false, window, cx));

        // Assert: It is the prefix.
        assert_eq!(range.map(|selection| selection.range), Some(0..4));
    }
}
