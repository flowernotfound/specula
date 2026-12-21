//! Find operations of `FileView` and the computation for drawing the matches.

use std::ops::Range;
use std::sync::Arc;

use gpui::{Context, IntoElement, Pixels, Window, point, px};

use super::motion::Cursor;
use super::{FileView, Pos};
use ui::find_bar::{FindBar, FindHost, SearchStart};
use ui::search_options::SearchOptions;
use ui::text_input::TextInputEvent;
use ui::theme::{Color, Theme};

impl FindHost for FileView {
    fn find_bar(&self) -> Option<&FindBar> {
        self.find.as_ref()
    }

    fn find_input_event(&mut self, event: &TextInputEvent, cx: &mut Context<Self>) {
        if !self.find_open() {
            return;
        }
        match event {
            TextInputEvent::Changed => self.research(None, cx),
            TextInputEvent::Submit => self.step_find(true, cx),
        }
    }

    fn toggle_find_option(&mut self, change: fn(&mut SearchOptions), cx: &mut Context<Self>) {
        FileView::toggle_find_option(self, change, cx)
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        FileView::step_find(self, forward, cx)
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        FileView::close_find(self, window, cx)
    }
}

/// One match to draw. `display` is the byte range within the display string with tabs expanded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchRect {
    pub display: Range<usize>,
    pub color: Color,
}

/// Converts a byte range within the line text `text` (after truncation) into a range within the
/// display string. The part sticking out past `text` is clamped to the end of `text`.
pub fn display_range(text: &str, range: Range<usize>) -> Range<usize> {
    super::display_index(text, range.start.min(text.len()))
        ..super::display_index(text, range.end.min(text.len()))
}

/// Turns the result of `line_matches` into ranges to draw and colors. Ranges whose display width is
/// gone are excluded.
pub fn match_rects(
    theme: &Theme,
    text: &str,
    matches: impl Iterator<Item = (Range<usize>, bool)>,
) -> Vec<MatchRect> {
    matches
        .map(|(range, is_current)| MatchRect {
            display: display_range(text, range),
            color: if is_current {
                theme.status.find_current
            } else {
                theme.status.find_match
            },
        })
        .filter(|rect| !rect.display.is_empty())
        .collect()
}

/// If the match's `x_start..x_end` fits in the visible width, `scroll_x` stays; otherwise it moves so
/// the start of the match is centered.
fn scroll_x_to_show(
    x_start: Pixels,
    x_end: Pixels,
    scroll_x: Pixels,
    visible_width: Pixels,
) -> Pixels {
    if x_start >= scroll_x && x_end <= scroll_x + visible_width {
        scroll_x
    } else {
        (x_start - visible_width / 2.0).max(px(0.0))
    }
}

impl FileView {
    pub fn find_open(&self) -> bool {
        self.find.as_ref().is_some_and(|find| find.open)
    }

    fn single_line_selection(&self) -> Option<(Range<usize>, String)> {
        let file = self.file()?;
        let (start, end) = self.cursor.selection()?;
        if start.line != end.line {
            return None;
        }
        let base = file.line_start(start.line);
        let range = base + start.byte..base + end.byte;
        Some((range.clone(), file.slice(range)?.into_owned()))
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file().is_none() {
            return;
        }
        let selected = self.single_line_selection();
        if self.find.is_none() {
            self.find = Some(FindBar::new(cx));
        }
        let find = self
            .find
            .as_mut()
            .expect("the find bar was created just before");
        let was_open = std::mem::replace(&mut find.open, true);
        let input = find.input.clone();
        let is_current = selected
            .as_ref()
            .is_some_and(|(range, _)| find.current_range().as_ref() == Some(range));
        window.focus(&input.read(cx).focus_handle().clone(), cx);
        if let Some((_, text)) = selected.filter(|_| !is_current) {
            input.update(cx, |input, cx| input.set_text(&text, cx));
        }
        input.update(cx, |input, cx| input.select_all(cx));
        if !was_open {
            self.research(None, cx);
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        find.open = false;
        self.discard_find_results();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Discards the in-progress search, the matches, and the destination before they are taken in.
    pub(super) fn discard_find_results(&mut self) {
        if let Some(find) = self.find.as_mut() {
            find.discard();
        }
        self.pending_find = None;
    }

    pub(super) fn toggle_find_option(
        &mut self,
        change: impl FnOnce(&mut SearchOptions),
        cx: &mut Context<Self>,
    ) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            cx.propagate();
            return;
        };
        change(&mut find.options);
        self.research(None, cx);
    }

    /// `from` is the first position (a byte in the document) to make the current match. `None`
    /// means the start of the first line on screen. Does not search when the input, the toggles,
    /// and the content are the same as last time.
    pub(super) fn research(&mut self, from: Option<usize>, cx: &mut Context<Self>) {
        self.research_with(from, true, cx);
    }

    /// Re-searches after an edit. The current match becomes the first one after `cursor` (a byte in
    /// the document), and the selection does not move. Until the result arrives, the previous
    /// matches are kept, shifted to follow the edit.
    pub(super) fn research_after_edit(&mut self, cursor: usize, cx: &mut Context<Self>) {
        self.research_with(Some(cursor), false, cx);
    }

    /// Shifts the matches to follow `edits` (the replaced ranges and new lengths). If the count
    /// changes, the current match is dropped.
    pub(super) fn shift_find_matches(&mut self, edits: &[(Range<usize>, usize)]) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        let before = find.matches.len();
        highlight::shift_spans(Arc::make_mut(&mut find.matches), edits);
        if find.matches.len() != before {
            find.current = None;
        }
    }

    /// If `jump` is true, moves the cursor to the current match.
    fn research_with(&mut self, from: Option<usize>, jump: bool, cx: &mut Context<Self>) {
        let Some(file) = self.file() else {
            return;
        };
        if !self.find_open() {
            return;
        }
        let from = from.unwrap_or_else(|| {
            let line = ((self.scroll.y / self.line_height()).floor().max(0.0) as usize)
                .min(file.line_count() - 1);
            file.line_start(line)
        });
        let rope = file.clone();
        let content = self.content;
        let find = self
            .find
            .as_mut()
            .expect("the find bar was checked just before");
        let started = find.search(
            content,
            move || rope.to_string(),
            cx,
            move |view, matches, truncated, cx| {
                view.finish_find(matches, truncated, from, jump, cx)
            },
        );
        match started {
            SearchStart::Unchanged => {}
            SearchStart::Started => cx.notify(),
            SearchStart::Rejected => {
                self.pending_find = None;
                cx.notify();
            }
        }
    }

    pub(super) fn finish_find(
        &mut self,
        matches: Vec<Range<usize>>,
        truncated: bool,
        from: usize,
        jump: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        find.apply_results(matches, truncated, from);
        self.pending_find = find.current_range().filter(|_| jump);
        cx.notify();
    }

    /// Wraps around to the opposite end at an end.
    pub(super) fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        if !find.step(forward) {
            return;
        }
        self.pending_find = find.current_range();
        cx.notify();
    }

    pub(super) fn research_after_load(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        find.clear_matches();
        self.research(None, cx);
    }

    /// Selects the current match, and if it is off screen, shows its line in the middle. Called
    /// during drawing.
    pub(super) fn apply_find_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(file) = self.file() else {
            return;
        };
        let Some(range) = self.pending_find.clone() else {
            return;
        };
        let bounds = self.geometry.get().bounds;
        if bounds.size.height <= px(0.0) {
            return;
        }
        if range.end > file.len() {
            self.pending_find = None;
            return;
        }
        let line = file.line_of(range.start);
        let base = file.line_start(line);
        let (from, to) = (range.start - base, range.end - base);
        let text = super::visible_line(file, line);
        let display = super::expand_tabs(&text);
        let shaped = self.shape(window, &display);
        let span = display_range(&text, from..to);
        let x_start = shaped.x_for_index(span.start);
        let x_end = shaped.x_for_index(span.end);
        let line_count = file.line_count();
        let line_height = self.line_height();
        let top = line_height * line as f32;
        let fully_visible =
            top >= self.scroll.y && top + line_height <= self.scroll.y + bounds.size.height;
        let scroll_y = if fully_visible {
            self.scroll.y
        } else {
            (top - (bounds.size.height - line_height) / 2.0).clamp(px(0.0), self.max_scroll().y)
        };
        let visible_width = bounds.size.width - self.text_left(line_count);
        let scroll_x = scroll_x_to_show(x_start, x_end, self.scroll.x, visible_width);
        self.place_cursor(Cursor::range(
            Pos { line, byte: from },
            Pos { line, byte: to },
        ));
        self.pending_find = None;
        let before = self.scroll.y;
        self.scroll = point(scroll_x, scroll_y);
        self.emit_scrolled_from(before, cx);
        window.request_animation_frame();
        cx.notify();
    }

    pub(super) fn render_find_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        self.find
            .as_ref()
            .filter(|find| find.open)
            .map(|find| find.render(window, cx))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn find_input_has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.find
            .as_ref()
            .is_some_and(|find| find.input.read(cx).focus_handle().is_focused(window))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Hsla};

    use super::*;
    use crate::visible_text;
    use ui::find_bar::{FIND_BAR_SELECTOR, FIND_INPUT_FRAME_SELECTOR, FindState};
    use ui::input_frame::probe;
    use ui::search_options::toggle_probe;
    use ui::shared_actions::{ToggleCaseSensitive, ToggleRegex, ToggleWholeWord};
    use ui::test_support::{assert_eventually_in, draw, is_drawn};

    fn displays(rects: &[MatchRect]) -> Vec<Range<usize>> {
        rects.iter().map(|rect| rect.display.clone()).collect()
    }

    // Summary: On a line with Japanese and a tab, the match range becomes a range within the
    // display string.
    #[test]
    fn match_rects_follow_tabs_and_multibyte_chars() {
        // Arrange: A line with a hiragana character (3 bytes, width 2), then a tab, then "x".
        let text = "あ\tx";

        // Act: Pass the matches for the hiragana character and "x".
        let rects = match_rects(
            &Theme::DUSK,
            text,
            [(0..3, false), (4..5, false)].into_iter(),
        );

        // Assert: The hiragana character stays 0..3, and "x" becomes 5..6 after the tab expands to
        // two spaces.
        assert_eq!(displays(&rects), [0..3, 5..6]);
    }

    // Summary: A tab at the line start expands to four spaces, so a match after it shifts by 3
    // bytes in the display.
    #[test]
    fn match_rects_shift_by_the_tab_width() {
        // Act: Pass "foo" (the byte range 1..4) after the leading tab.
        let rects = match_rects(&Theme::DUSK, "\tfoo", [(1..4, true)].into_iter());

        // Assert: The display range is 4..7.
        assert_eq!(displays(&rects), vec![4..7]);
    }

    // Summary: The display holds up to 10,000 characters, so matches after that are not drawn and a
    // match across the cutoff is cut at it.
    #[test]
    fn match_rects_stop_at_the_visible_char_limit() {
        // Arrange: A line over 10,000 characters, truncated the same way as when drawing.
        let line = format!("{}needle{}needle", "a".repeat(9_998), "a".repeat(100));
        let text = visible_text(&line);
        assert_eq!(text.len(), 10_000);

        // Act: Pass a match across the cutoff and a match after the cutoff.
        let matches = [(9_998..10_004, false), (10_104..10_110, false)];
        let rects = match_rects(&Theme::DUSK, text, matches.into_iter());

        // Assert: The straddling one is cut to 9,998..10,000, and the later one is not included.
        assert_eq!(displays(&rects), vec![9_998..10_000]);
    }

    // Summary: Only the current match gets the darker color, and the order stays as passed.
    #[test]
    fn match_rects_color_only_the_current_match_darker() {
        // Act: Pass the matches with the current one as the second.
        let matches = [(0..2, false), (3..5, true), (6..8, false)];
        let rects = match_rects(&Theme::DUSK, "ab ab ab", matches.into_iter());

        // Assert: Only the second is `status.find_current`, and the others are `status.find_match`.
        let status = Theme::DUSK.status;
        assert_eq!(
            rects.iter().map(|rect| rect.color).collect::<Vec<_>>(),
            [status.find_match, status.find_current, status.find_match]
        );
        assert_ne!(status.find_match, status.find_current);
    }

    // Summary: A match within the visible width leaves the scroll unchanged, otherwise it moves to
    // the middle, and never goes left of 0.
    #[test]
    fn scroll_x_moves_only_when_the_match_is_outside() {
        let visible = px(300.0);

        // Act & Assert: A match within the visible width does not move.
        assert_eq!(
            scroll_x_to_show(px(120.0), px(160.0), px(100.0), visible),
            px(100.0)
        );

        // Act & Assert: For a match sticking out on the right, its start comes to the middle of the
        // width.
        assert_eq!(
            scroll_x_to_show(px(500.0), px(540.0), px(100.0), visible),
            px(350.0)
        );

        // Act & Assert: For a match sticking out on the left, if the centered position is negative
        // it becomes 0.
        assert_eq!(
            scroll_x_to_show(px(50.0), px(90.0), px(100.0), visible),
            px(0.0)
        );
    }

    fn open_with_find_bar(
        cx: &mut gpui::TestAppContext,
    ) -> (
        tempfile::TempDir,
        Entity<FileView>,
        &mut gpui::VisualTestContext,
    ) {
        cx.executor().allow_parking();
        cx.update(ui::test_support::install_defaults);
        cx.update(|cx| {
            ui::shared_actions::bind_keys(cx);
            ui::text_input::bind_keys(cx);
            crate::bind_keys(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.txt");
        std::fs::write(&path, "Foo foo\n").unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| FileView::new(path, window, cx));
        assert_eventually_in(&view, cx, "the load did not finish", |view| {
            !matches!(view.state, super::super::FileState::Loading)
        });
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        let handle = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&handle, cx));
        view.update(cx, |view, cx| view.set_window_active(true, cx));
        cx.simulate_keystrokes("cmd-f");
        draw(cx);
        (dir, view, cx)
    }

    // Summary: The border of the in-file find input is `border.guide` without focus,
    // `accent.primary` with focus, and `status.error` when the regex is invalid.
    #[gpui::test]
    fn find_input_border_follows_focus_and_regex_error(cx: &mut gpui::TestAppContext) {
        // Arrange: Open the find bar (focus goes to the input).
        let (_dir, view, cx) = open_with_find_bar(cx);

        // Assert: The border is `accent.primary`.
        assert_eq!(
            probe::border_colors_at(cx, FIND_INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.accent.primary)]
        );

        // Act: Return focus to the file body.
        let handle = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&handle, cx));
        draw(cx);

        // Assert: The border becomes `border.guide`.
        assert_eq!(
            probe::border_colors_at(cx, FIND_INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.border.guide)]
        );

        // Act: Return focus to the input, enter a regex, and search for an invalid expression.
        let input = view.read_with(cx, |view, _| view.find.as_ref().unwrap().input.clone());
        let input_handle = input.read_with(cx, |input, _| input.focus_handle().clone());
        cx.update(|window, cx| window.focus(&input_handle, cx));
        cx.simulate_keystrokes("cmd-alt-r");
        input.update(cx, |input, cx| input.set_text("(", cx));
        assert_eventually_in(&view, cx, "it did not become an error", |view| {
            view.find.as_ref().unwrap().state == FindState::InvalidRegex
        });
        draw(cx);

        // Assert: Even with focus, the border becomes `status.error`.
        assert_eq!(
            probe::border_colors_at(cx, FIND_INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.status.error)]
        );

        // Act: Return focus to the body.
        cx.update(|window, cx| window.focus(&handle, cx));
        draw(cx);

        // Assert: Even without focus, the border stays `status.error`.
        assert_eq!(
            probe::border_colors_at(cx, FIND_INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.status.error)]
        );
    }

    // Summary: The find bar is drawn as a raised surface (background `surface.raised`, border
    // `border.overlay`, corners `radius.large`), and the input's background is `surface.base`.
    #[gpui::test]
    fn find_bar_is_an_overlay_surface_holding_a_recessed_input(cx: &mut gpui::TestAppContext) {
        // Arrange: Open the find bar.
        let (_dir, _view, cx) = open_with_find_bar(cx);

        // Act: Read the rectangles of the bar and the input.
        let bar = probe::quads_at(cx, FIND_BAR_SELECTOR);

        // Assert: The bar's background, border, and corners have the raised surface values, and the
        // input's background is `surface.base`.
        assert_eq!(
            probe::solid_backgrounds_at(cx, FIND_BAR_SELECTOR),
            [Hsla::from(Theme::DUSK.surface.raised)]
        );
        assert_eq!(
            probe::border_colors_at(cx, FIND_BAR_SELECTOR),
            [Hsla::from(Theme::DUSK.border.overlay)]
        );
        assert!(
            bar.iter()
                .filter(|quad| quad.border_widths.top.0 > 0.0)
                .all(|quad| quad.corner_radii.top_left.0 == Theme::DUSK.radius.large * 2.0)
        );
        assert_eq!(
            probe::solid_backgrounds_at(cx, FIND_INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.surface.base)]
        );
    }

    // Summary: All three find-bar toggles are drawn as 14px icons, get the background
    // `accent.primary_soft` when pressed on, and get `surface.hover` when off with the pointer over
    // them.
    #[gpui::test]
    fn find_toggles_draw_icons_and_mark_the_active_one(cx: &mut gpui::TestAppContext) {
        // Arrange: Open the find bar.
        let (_dir, _view, cx) = open_with_find_bar(cx);

        // Act: Press the three in turn, hover and leave, and read the background each time.
        let active = toggle_probe::check_toggle_looks(cx, "find", draw);

        // Assert: In the end, only the two other than "whole word", which was turned off, are on.
        assert_eq!(
            active,
            [
                ui::search_options::OptionToggle::CaseSensitive,
                ui::search_options::OptionToggle::Regex
            ]
        );
    }

    // Summary: Hovering a find-bar toggle shows a tooltip with its name and key, and the key
    // matches the registered key binding.
    #[gpui::test]
    fn find_toggle_tooltips_name_the_toggle_and_its_shortcut(cx: &mut gpui::TestAppContext) {
        // Arrange: Open the find bar.
        let (_dir, _view, cx) = open_with_find_bar(cx);
        let cases = [
            ("find-case", "Match Case (⌥⌘C)", "⌥⌘C"),
            ("find-word", "Match Whole Word (⌥⌘W)", "⌥⌘W"),
            ("find-regex", "Use Regular Expression (⌥⌘R)", "⌥⌘R"),
        ];

        for (id, text, _) in cases {
            // Act: Hover the pointer over the button and wait.
            let center = cx.debug_bounds(id).unwrap().center();
            cx.simulate_mouse_move(center, None, gpui::Modifiers::none());
            draw(cx);
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(600));
            cx.run_until_parked();

            // Assert: The button's tooltip appears.
            assert!(is_drawn(cx, format!("text-tooltip-{text}")), "{id}");
        }

        // Assert: The three keys equal the file view's bindings.
        let actions: [&dyn gpui::Action; 3] =
            [&ToggleCaseSensitive, &ToggleWholeWord, &ToggleRegex];
        for ((_, _, key), action) in cases.into_iter().zip(actions) {
            assert_eq!(
                probe::shortcut_label(cx, action, super::super::KEY_CONTEXT),
                key
            );
        }
    }

    fn search_for(view: &Entity<FileView>, cx: &mut gpui::VisualTestContext, text: &str) {
        let input = view.read_with(cx, |view, _| view.find.as_ref().unwrap().input.clone());
        input.update(cx, |input, cx| input.set_text(text, cx));
        assert_eventually_in(view, cx, "the search did not finish", |view| {
            view.find.as_ref().unwrap().state == FindState::Done
        });
        draw(cx);
    }

    fn click(cx: &mut gpui::VisualTestContext, id: &'static str) {
        let center = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(center, gpui::Modifiers::none());
        draw(cx);
    }

    fn current_match(view: &Entity<FileView>, cx: &mut gpui::VisualTestContext) -> Option<usize> {
        view.read_with(cx, |view, _| view.find.as_ref().unwrap().current)
    }

    // Summary: The "↓" in the find bar moves the current position to the next match, and "↑" moves
    // it to the previous match.
    #[gpui::test]
    fn find_next_and_previous_buttons_move_the_current_match(cx: &mut gpui::TestAppContext) {
        // Arrange: Open the find bar and search for `o`, which matches four places.
        let (_dir, view, cx) = open_with_find_bar(cx);
        search_for(&view, cx, "o");
        let start = current_match(&view, cx).unwrap();

        // Act: Press "↓".
        click(cx, "find-next");

        // Assert: The current position advances to the next match.
        assert_eq!(current_match(&view, cx), Some((start + 1) % 4));

        // Act: Press "↑".
        click(cx, "find-previous");

        // Assert: The current position returns to the first match.
        assert_eq!(current_match(&view, cx), Some(start));

        // Act: Press "↑" once more.
        click(cx, "find-previous");

        // Assert: The current position moves to the match before the first one.
        assert_eq!(current_match(&view, cx), Some((start + 3) % 4));
    }

    // Summary: The "×" in the find bar closes the bar.
    #[gpui::test]
    fn find_close_button_closes_the_find_bar(cx: &mut gpui::TestAppContext) {
        // Arrange: Open the find bar.
        let (_dir, view, cx) = open_with_find_bar(cx);

        // Act: Press "×".
        click(cx, "find-close");

        // Assert: The bar closes and is no longer drawn.
        assert!(!view.read_with(cx, |view, _| view.find.as_ref().unwrap().open));
        assert!(!is_drawn(cx, FIND_BAR_SELECTOR.into()));
    }
}
