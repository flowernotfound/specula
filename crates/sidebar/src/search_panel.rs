//! The field and results for full-text search of the whole project, shown in the sidebar.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    App, AppContext, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight,
    HighlightStyle, Hsla, InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement,
    Render, ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText,
    Subscription, Task, UniformListScrollHandle, Window, div, px, uniform_list,
};
use project::{FileMatches, SearchError, SearchQuery};

use crate::file_tree::{CHEVRON_SLOT_PX, ConfirmEntry, SelectNextEntry, SelectPreviousEntry};
use crate::texts::{Texts, texts, texts_for};
use project::Position;
use ui::assets::{Icon, file_icon, icon};
use ui::input_frame::{InputState, input_frame};
use ui::search_options::{MAX_MATCHES, OptionToggle, SearchOptions, option_toggles};
use ui::shared_actions::{
    ToggleCaseSensitive, ToggleRegex, ToggleWholeWord, bind_search_option_keys,
};
use ui::text_input::{TextInput, TextInputEvent};
use ui::theme::{Color, SELECTION_MARGIN_PX, Theme};

pub(crate) const KEY_CONTEXT: &str = "SearchPanel";
pub(crate) const RESULTS_KEY_CONTEXT: &str = "SearchResults";

pub fn bind_keys(cx: &mut App) {
    bind_search_option_keys(KEY_CONTEXT, cx);
    cx.bind_keys([
        KeyBinding::new("up", SelectPreviousEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", ConfirmEntry, Some(RESULTS_KEY_CONTEXT)),
    ]);
}

pub const ROW_HEIGHT_PX: f32 = 22.0;
pub const INPUT_ROW_HEIGHT_PX: f32 = 26.0;
pub const HEADER_PADDING_PX: f32 = 6.0;
pub const SEARCH_DELAY: Duration = Duration::from_millis(300);
pub const BATCH_INTERVAL: Duration = Duration::from_millis(16);
pub const MESSAGE_ROW_HEIGHT_PX: f32 = 20.0;
pub const HEADER_GAP_PX: f32 = 4.0;
pub const BUTTON_GAP_PX: f32 = 2.0;
const FONT_SIZE_PX: f32 = 13.0;
const SMALL_FONT_SIZE_PX: f32 = 11.0;
const ICON_PX: f32 = 14.0;
const LINE_NUMBER_WIDTH_PX: f32 = 34.0;
const ROW_PADDING_PX: f32 = 6.0;
pub(crate) const INPUT_FRAME_SELECTOR: &str = "search-input-frame";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchState {
    Empty,
    Searching,
    Done,
    Truncated,
    InvalidRegex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    File(usize),
    Line(usize, usize),
}

pub enum SearchPanelEvent {
    Open {
        path: PathBuf,
        position: Position,
        match_chars: usize,
        preview: bool,
    },
}

pub struct SearchPanel {
    root: PathBuf,
    input: Entity<TextInput>,
    options: SearchOptions,
    results: Vec<FileMatches>,
    match_count: usize,
    collapsed: HashSet<PathBuf>,
    rows: Vec<Row>,
    selected: Option<(usize, usize)>,
    state: SearchState,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
    delay: Option<Task<()>>,
    results_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _input_events: Subscription,
}

impl EventEmitter<SearchPanelEvent> for SearchPanel {}

impl Drop for SearchPanel {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl SearchPanel {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> SearchPanel {
        let input = cx.new(|cx| {
            TextInput::new(
                |language| texts_for(language).search_placeholder,
                FONT_SIZE_PX,
                HEADER_PADDING_PX,
                cx,
            )
        });
        let input_events =
            cx.subscribe(&input, |panel, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => panel.input_changed(cx),
                TextInputEvent::Submit => panel.search_now(cx),
            });
        SearchPanel {
            root,
            input,
            options: SearchOptions::default(),
            results: Vec::new(),
            match_count: 0,
            collapsed: HashSet::new(),
            rows: Vec::new(),
            selected: None,
            state: SearchState::Empty,
            cancel: Arc::new(AtomicBool::new(false)),
            task: None,
            delay: None,
            results_focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _input_events: input_events,
        }
    }

    pub fn input_focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.read(cx).focus_handle().clone()
    }

    pub fn results_focus_handle(&self) -> &FocusHandle {
        &self.results_focus
    }

    pub fn has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.input
            .read(cx)
            .focus_handle()
            .contains_focused(window, cx)
            || self.results_focus.contains_focused(window, cx)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn results(&self) -> &[FileMatches] {
        &self.results
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn selected(&self) -> Option<(usize, usize)> {
        self.selected
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn state(&self) -> SearchState {
        self.state
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn options(&self) -> SearchOptions {
        self.options
    }

    #[cfg(test)]
    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    #[cfg(test)]
    pub(crate) fn match_count(&self) -> usize {
        self.match_count
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_collapsed(&self, path: &std::path::Path) -> bool {
        self.collapsed.contains(path)
    }

    fn input_changed(&mut self, cx: &mut Context<Self>) {
        if self.input.read(cx).text().is_empty() {
            self.search_now(cx);
            return;
        }
        self.delay = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            this.update(cx, |panel, cx| panel.search_now(cx)).ok();
        }));
    }

    fn toggle_option(&mut self, change: impl FnOnce(&mut SearchOptions), cx: &mut Context<Self>) {
        change(&mut self.options);
        self.search_now(cx);
    }

    fn search_now(&mut self, cx: &mut Context<Self>) {
        self.delay = None;
        self.task = None;
        self.cancel.store(true, Ordering::Relaxed);
        self.results.clear();
        self.collapsed.clear();
        self.rows.clear();
        self.selected = None;
        self.match_count = 0;
        cx.notify();
        let query = SearchQuery {
            text: self.input.read(cx).text().to_owned(),
            case_sensitive: self.options.case_sensitive,
            whole_word: self.options.whole_word,
            regex: self.options.regex,
        };
        let matcher = match project::compile(&query) {
            Ok(matcher) => matcher,
            Err(SearchError::Empty) => {
                self.state = SearchState::Empty;
                return;
            }
            Err(SearchError::InvalidRegex(_)) => {
                self.state = SearchState::InvalidRegex;
                return;
            }
        };
        self.state = SearchState::Searching;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let root = self.root.clone();
        let (sender, receiver) = async_channel::unbounded();
        let search = cx.background_executor().spawn(async move {
            project::search(&root, &matcher, MAX_MATCHES, &cancel, |file| {
                sender.send_blocking(file).ok();
            })
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut pending = Vec::new();
            while let Ok(file) = receiver.recv().await {
                pending.push(file);
                cx.background_executor().timer(BATCH_INTERVAL).await;
                while let Ok(file) = receiver.try_recv() {
                    pending.push(file);
                }
                let batch = std::mem::take(&mut pending);
                if this
                    .update(cx, |panel, cx| panel.add_files(batch, cx))
                    .is_err()
                {
                    return;
                }
            }
            let truncated = search.await;
            this.update(cx, |panel, cx| panel.finish(truncated, cx))
                .ok();
        }));
    }

    fn add_files(&mut self, files: Vec<FileMatches>, cx: &mut Context<Self>) {
        for file in files {
            let index = self.results.len();
            self.match_count += file.match_count();
            self.rows.push(Row::File(index));
            self.rows
                .extend((0..file.lines.len()).map(|line| Row::Line(index, line)));
            self.results.push(file);
        }
        cx.notify();
    }

    fn finish(&mut self, truncated: bool, cx: &mut Context<Self>) {
        self.state = if truncated {
            SearchState::Truncated
        } else {
            SearchState::Done
        };
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        for (index, file) in self.results.iter().enumerate() {
            self.rows.push(Row::File(index));
            if !self.collapsed.contains(&file.path) {
                self.rows
                    .extend((0..file.lines.len()).map(|line| Row::Line(index, line)));
            }
        }
    }

    fn toggle_collapsed(&mut self, file: usize, cx: &mut Context<Self>) {
        let path = self.results[file].path.clone();
        if !self.collapsed.remove(&path) {
            self.collapsed.insert(path);
            if self.selected.is_some_and(|(selected, _)| selected == file) {
                self.selected = None;
            }
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn selected_row(&self) -> Option<usize> {
        let (file, line) = self.selected?;
        self.rows
            .iter()
            .position(|row| *row == Row::Line(file, line))
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Row::Line(file, line) = self.rows[row] {
            self.selected = Some((file, line));
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            self.open_selected(true, cx);
            cx.notify();
        }
    }

    fn is_line(&self, row: usize) -> bool {
        matches!(self.rows[row], Row::Line(..))
    }

    fn select_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.selected_row().map_or(0, |row| row + 1);
        let Some(row) = (from..self.rows.len()).find(|&row| self.is_line(row)) else {
            return;
        };
        if !self.results_focus.contains_focused(window, cx) {
            window.focus(&self.results_focus, cx);
        }
        self.select_row(row, cx);
    }

    fn select_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.results_focus.contains_focused(window, cx) {
            return;
        }
        let before = self.selected_row().unwrap_or(0);
        match (0..before).rev().find(|&row| self.is_line(row)) {
            Some(row) => self.select_row(row, cx),
            None => {
                let input = self.input_focus_handle(cx);
                window.focus(&input, cx);
            }
        }
    }

    fn open_selected(&mut self, preview: bool, cx: &mut Context<Self>) {
        let Some((file, line)) = self.selected else {
            return;
        };
        let file = &self.results[file];
        let line = &file.lines[line];
        let match_chars = line
            .ranges
            .first()
            .map_or(0, |range| line.text[range.clone()].chars().count());
        cx.emit(SearchPanelEvent::Open {
            path: self.root.join(&file.path),
            position: Position {
                line: line.line,
                column: Some(line.column),
            },
            match_chars,
            preview,
        });
    }

    fn click_row(&mut self, row: usize, click_count: usize, cx: &mut Context<Self>) {
        match self.rows[row] {
            Row::File(file) => self.toggle_collapsed(file, cx),
            Row::Line(file, line) => {
                self.selected = Some((file, line));
                self.open_selected(click_count < 2, cx);
                cx.notify();
            }
        }
    }

    fn message(&self, theme: &Theme, cx: &gpui::App) -> Option<(String, Color)> {
        let texts = texts(cx);
        let (dim, error) = (theme.text.muted, theme.status.error);
        match self.state {
            SearchState::Empty => None,
            SearchState::Searching => Some((texts.search_searching.to_owned(), dim)),
            SearchState::InvalidRegex => Some((texts.search_invalid_regex.to_owned(), error)),
            SearchState::Done if self.results.is_empty() => {
                Some((texts.search_no_result.to_owned(), dim))
            }
            SearchState::Done => Some((self.summary(texts), dim)),
            SearchState::Truncated => Some(((texts.search_truncated)(&self.summary(texts)), error)),
        }
    }

    fn summary(&self, texts: &Texts) -> String {
        (texts.search_summary)(self.match_count, self.results.len())
    }

    fn render_row(&self, index: usize, focused: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = *Theme::of(cx);
        let row = self.rows[index];
        let base = div()
            .flex()
            .items_center()
            .size_full()
            .rounded(px(theme.radius.medium))
            .pl(px(ROW_PADDING_PX))
            .pr(px(ROW_PADDING_PX))
            .text_size(px(FONT_SIZE_PX))
            .text_color(theme.text.primary)
            .whitespace_nowrap()
            .overflow_hidden();
        let element = match row {
            Row::File(file) => {
                let matches = &self.results[file];
                let chevron = if self.collapsed.contains(&matches.path) {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                };
                let kind_icon = file_icon(&matches.path);
                let name = matches
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dir = matches
                    .path
                    .parent()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let count = matches.match_count();
                base.gap(px(6.0))
                    .child(
                        div().w(px(CHEVRON_SLOT_PX)).flex_none().child(
                            icon(chevron)
                                .debug_selector(|| {
                                    format!("search-chevron-{index}-{}", chevron.path())
                                })
                                .size(px(CHEVRON_SLOT_PX))
                                .text_color(theme.text.muted),
                        ),
                    )
                    .child(
                        icon(kind_icon)
                            .debug_selector(|| format!("search-icon-{index}-{}", kind_icon.path()))
                            .flex_none()
                            .size(px(ICON_PX))
                            .text_color(theme.text.muted),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .text_size(px(SMALL_FONT_SIZE_PX))
                            .text_color(theme.text.muted)
                            .child(dir),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(5.0))
                            .rounded(px(8.0))
                            .bg(theme.surface.hover)
                            .text_size(px(SMALL_FONT_SIZE_PX))
                            .child(count.to_string()),
                    )
            }
            Row::Line(file, line) => {
                let matched = &self.results[file].lines[line];
                let selected = self.selected == Some((file, line));
                let mut element = base
                    .pl(px(ROW_PADDING_PX + CHEVRON_SLOT_PX))
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(LINE_NUMBER_WIDTH_PX))
                            .flex_none()
                            .text_right()
                            .text_color(theme.text.muted)
                            .child(matched.line.to_string()),
                    )
                    .child(highlighted(&theme, &matched.text, &matched.ranges));
                if selected {
                    element = element.bg(theme.selection.row_background(focused));
                }
                element
            }
        };
        div()
            .id(("search-row", index))
            .w_full()
            .h(px(ROW_HEIGHT_PX))
            .px(px(SELECTION_MARGIN_PX))
            .child(element)
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.click_row(index, event.click_count(), cx)
            }))
    }
}

fn highlighted(theme: &Theme, text: &str, ranges: &[std::ops::Range<usize>]) -> StyledText {
    let style = HighlightStyle {
        background_color: Some(Hsla::from(theme.status.find_match)),
        ..HighlightStyle::default()
    };
    StyledText::new(SharedString::from(text.to_owned()))
        .with_highlights(ranges.iter().map(|range| (range.clone(), style)))
}

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let focused = self.results_focus.contains_focused(window, cx);
        let input_handle = self.input_focus_handle(cx);
        let options = self.options;
        let invalid = self.state == SearchState::InvalidRegex;
        let input_focused = self.input.read(cx).focus_handle().is_focused(window);
        let message = self.message(&theme, cx).map(|(text, color)| {
            div()
                .h(px(MESSAGE_ROW_HEIGHT_PX))
                .flex()
                .items_center()
                .text_size(px(SMALL_FONT_SIZE_PX))
                .text_color(color)
                .child(text)
        });
        let header = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(HEADER_GAP_PX))
            .p(px(HEADER_PADDING_PX))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    window.focus(&input_handle, cx);
                    window.prevent_default();
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(BUTTON_GAP_PX))
                    .h(px(INPUT_ROW_HEIGHT_PX))
                    .child(
                        input_frame(InputState::of(invalid, input_focused), &theme)
                            .debug_selector(|| INPUT_FRAME_SELECTOR.into())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.input.clone()),
                    )
                    .children(option_toggles(
                        "search",
                        &options,
                        |this: &mut SearchPanel, kind, cx| this.toggle_option(kind.flip(), cx),
                        cx,
                    )),
            )
            .children(message);
        let results = div()
            .id("search-results")
            .key_context(RESULTS_KEY_CONTEXT)
            .track_focus(&self.results_focus)
            .flex_1()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.results_focus, cx)),
            )
            .on_action(cx.listener(|this, _: &ConfirmEntry, _, cx| this.open_selected(false, cx)))
            .child(
                uniform_list(
                    "search-result-rows",
                    self.rows.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|index| this.render_row(index, focused, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            );
        div()
            .id("search-panel")
            .key_context(KEY_CONTEXT)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface.panel)
            .on_action(cx.listener(|this, _: &SelectPreviousEntry, window, cx| {
                this.select_previous(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SelectNextEntry, window, cx| this.select_next(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleCaseSensitive, _, cx| {
                this.toggle_option(OptionToggle::CaseSensitive.flip(), cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleWholeWord, _, cx| {
                this.toggle_option(OptionToggle::WholeWord.flip(), cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleRegex, _, cx| {
                this.toggle_option(OptionToggle::Regex.flip(), cx)
            }))
            .child(header)
            .child(results)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{InputHandler, TestAppContext, VisualTestContext};

    use super::*;
    use ui::input_frame::probe;
    use ui::test_support::{advance, assert_eventually, draw, is_drawn, project};
    use ui::text_input::TextInputHandler;

    fn open_panel<'a>(
        cx: &'a mut TestAppContext,
        root: &Path,
    ) -> (Entity<SearchPanel>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let root = root.to_path_buf();
        cx.update(ui::test_support::install_defaults);
        cx.add_window_view(|_, cx| SearchPanel::new(root, cx))
    }

    fn type_text(panel: &Entity<SearchPanel>, cx: &mut VisualTestContext, text: &str) {
        let input = panel.read_with(cx, |panel, _| panel.input().clone());
        input.update(cx, |input, cx| input.insert(text, cx));
    }

    fn submit(panel: &Entity<SearchPanel>, cx: &mut VisualTestContext) {
        let input = panel.read_with(cx, |panel, _| panel.input().clone());
        input.update(cx, |input, cx| input.submit(cx));
    }

    fn settle_with_clock(
        panel: &Entity<SearchPanel>,
        cx: &mut VisualTestContext,
        condition: impl Fn(&SearchPanel) -> bool,
    ) {
        assert_eventually(cx, "the condition was not met", |cx| {
            advance(cx, BATCH_INTERVAL);
            panel.read_with(cx, |panel, _| condition(panel))
        });
    }

    fn finished(panel: &SearchPanel) -> bool {
        matches!(panel.state(), SearchState::Done | SearchState::Truncated)
    }

    fn texts(panel: &SearchPanel) -> Vec<(String, u32, String)> {
        let mut found: Vec<_> = panel
            .results()
            .iter()
            .flat_map(|file| {
                file.lines.iter().map(|line| {
                    (
                        file.path.to_string_lossy().into_owned(),
                        line.line,
                        line.text.clone(),
                    )
                })
            })
            .collect();
        found.sort();
        found
    }

    fn two_files() -> Vec<(&'static str, String)> {
        vec![
            ("a.txt", "alpha\nneedle one\nbeta needle\n".to_owned()),
            ("src/b.rs", "fn needle() {}\n".to_owned()),
        ]
    }

    // Summary: Nothing is searched until SEARCH_DELAY passes after typing stops, and then it
    // searches and lists the results.
    #[gpui::test]
    fn typing_searches_only_after_the_delay(cx: &mut TestAppContext) {
        // Arrange: A search field for a folder that has two files.
        let (_dir, root) = project(&two_files());
        let (panel, cx) = open_panel(cx, &root);

        // Act: Type, and advance time to 1ms before SEARCH_DELAY.
        type_text(&panel, cx, "needle");
        advance(cx, SEARCH_DELAY - Duration::from_millis(1));

        // Assert: It has not searched yet.
        assert_eq!(panel.read_with(cx, |p, _| p.state()), SearchState::Empty);

        // Act: Advance the remaining 1ms, and wait for the results to appear.
        advance(cx, Duration::from_millis(1));
        settle_with_clock(&panel, cx, finished);

        // Assert: Three matches are listed with their files and 1-based line numbers.
        let found = panel.read_with(cx, |p, _| texts(p));
        assert_eq!(
            found,
            [
                ("a.txt".to_owned(), 2, "needle one".to_owned()),
                ("a.txt".to_owned(), 3, "beta needle".to_owned()),
                ("src/b.rs".to_owned(), 1, "fn needle() {}".to_owned()),
            ]
        );
        assert_eq!(panel.read_with(cx, |p, _| p.match_count()), 3);
    }

    // Summary: While typing continues it searches SEARCH_DELAY after the last input, and Enter
    // searches immediately without waiting.
    #[gpui::test]
    fn typing_restarts_the_delay_and_enter_searches_immediately(cx: &mut TestAppContext) {
        // Arrange: A search field for a folder that has two files.
        let (_dir, root) = project(&two_files());
        let (panel, cx) = open_panel(cx, &root);
        let state = |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.state());

        // Act: Type "need", advance by half of SEARCH_DELAY and add "l", then advance by the other
        // half.
        type_text(&panel, cx, "need");
        advance(cx, SEARCH_DELAY / 2);
        type_text(&panel, cx, "l");
        advance(cx, SEARCH_DELAY / 2);

        // Assert: SEARCH_DELAY has passed since the first input, but it has not searched yet.
        assert_eq!(state(cx), SearchState::Empty);

        // Act: Advance to 1ms before SEARCH_DELAY since the last input.
        advance(cx, SEARCH_DELAY / 2 - Duration::from_millis(1));

        // Assert: It has not searched yet.
        assert_eq!(state(cx), SearchState::Empty);

        // Act: Advance the remaining 1ms, and wait for the results to appear.
        advance(cx, Duration::from_millis(1));
        settle_with_clock(&panel, cx, finished);

        // Assert: It searches SEARCH_DELAY after the last input, and three matches for "needl" are
        // listed.
        assert_eq!(panel.read_with(cx, |p, _| p.match_count()), 3);

        // Act: Add "e" and press Enter without advancing time.
        type_text(&panel, cx, "e");
        submit(&panel, cx);

        // Assert: It starts searching immediately.
        assert_eq!(state(cx), SearchState::Searching);
        settle_with_clock(&panel, cx, finished);
        assert_eq!(panel.read_with(cx, |p, _| p.match_count()), 3);
    }

    // Summary: Changing a toggle searches again, and regular expression, case sensitivity, and
    // whole word change the results.
    #[gpui::test]
    fn toggling_options_searches_again(cx: &mut TestAppContext) {
        // Arrange: A file with lines whose results change by case, word boundary, and regular
        // expression, and a field with "needl." typed.
        let (_dir, root) = project(&[("a.txt", "needle\nNeedle\nneedles\n".to_owned())]);
        let (panel, cx) = open_panel(cx, &root);
        type_text(&panel, cx, "needl.");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);
        let lines = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, _| {
                texts(p).into_iter().map(|t| t.1).collect::<Vec<_>>()
            })
        };

        // Assert: It is not a regular expression, so "." is searched as a character, and nothing
        // matches.
        assert_eq!(lines(cx), Vec::<u32>::new());

        // Act: Turn on the regular expression.
        panel.update(cx, |p, cx| p.toggle_option(|o| o.regex = true, cx));
        settle_with_clock(&panel, cx, finished);

        // Assert: All three lines match.
        assert_eq!(lines(cx), [1, 2, 3]);

        // Act: Turn on case sensitivity.
        panel.update(cx, |p, cx| p.toggle_option(|o| o.case_sensitive = true, cx));
        settle_with_clock(&panel, cx, finished);

        // Assert: The "Needle" line drops out.
        assert_eq!(lines(cx), [1, 3]);

        // Act: Turn off the regular expression, change the input to "needle", and press Enter.
        panel.update(cx, |p, cx| p.toggle_option(|o| o.regex = false, cx));
        let input = panel.read_with(cx, |p, _| p.input().clone());
        input.update(cx, |input, cx| input.backspace(true, cx));
        type_text(&panel, cx, "needle");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: With case-sensitive "needle", line 3 (1-based), which contains "needles", also
        // matches.
        assert_eq!(lines(cx), [1, 3]);

        // Act: Turn on whole word.
        panel.update(cx, |p, cx| p.toggle_option(|o| o.whole_word = true, cx));
        settle_with_clock(&panel, cx, finished);

        // Assert: Line 3 (1-based), which contains "needles", drops out.
        assert_eq!(lines(cx), [1]);
    }

    // Summary: An invalid regular expression puts the panel in an error state and clears the
    // previous results.
    #[gpui::test]
    fn invalid_regex_clears_results_and_reports_error(cx: &mut TestAppContext) {
        // Arrange: In a field that shows results, turn on the regular expression.
        let (_dir, root) = project(&two_files());
        let (panel, cx) = open_panel(cx, &root);
        type_text(&panel, cx, "needle");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);
        panel.update(cx, |p, cx| p.toggle_option(|o| o.regex = true, cx));
        settle_with_clock(&panel, cx, finished);

        // Act: Add an unclosed parenthesis and press Enter.
        type_text(&panel, cx, "(");
        submit(&panel, cx);

        // Assert: The panel is in the error state, the results are empty, and the message is shown.
        let (state, results, message) = panel.read_with(cx, |p, cx| {
            (p.state(), p.results().len(), p.message(&Theme::DUSK, cx))
        });
        assert_eq!(state, SearchState::InvalidRegex);
        assert_eq!(results, 0);
        assert_eq!(
            message,
            Some((
                "The regular expression isn't valid".to_owned(),
                Theme::DUSK.status.error
            ))
        );
    }

    // Summary: When the matches exceed MAX_MATCHES, only MAX_MATCHES are shown and the panel enters
    // the truncated state.
    #[gpui::test]
    fn results_are_truncated_at_the_match_limit(cx: &mut TestAppContext) {
        // Arrange: A file with MAX_MATCHES + 1 lines, each with one match.
        let content = "x\n".repeat(MAX_MATCHES + 1);
        let (_dir, root) = project(&[("many.txt", content)]);
        let (panel, cx) = open_panel(cx, &root);

        // Act: Search.
        type_text(&panel, cx, "x");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: The search is truncated at MAX_MATCHES matches, and its message is shown.
        let (state, count, message) = panel.read_with(cx, |p, cx| {
            (p.state(), p.match_count(), p.message(&Theme::DUSK, cx))
        });
        assert_eq!((state, count), (SearchState::Truncated, MAX_MATCHES));
        assert!(
            message
                .unwrap()
                .0
                .starts_with("Too many results, showing only some (")
        );
    }

    fn many_files(first: usize, second: usize) -> Vec<(String, String)> {
        (0..first + second)
            .map(|index| {
                let word = if index < first { "first" } else { "second" };
                (
                    format!("d{}/f{index}.txt", index % 10),
                    format!("{word}\n").repeat(50),
                )
            })
            .collect()
    }

    fn borrowed(files: &[(String, String)]) -> Vec<(&str, String)> {
        files.iter().map(|(n, c)| (n.as_str(), c.clone())).collect()
    }

    fn start_search_and_leave_results_unread(
        panel: &Entity<SearchPanel>,
        cx: &mut VisualTestContext,
        text: &str,
    ) {
        type_text(panel, cx, text);
        submit(panel, cx);
        cx.run_until_parked();
    }

    // Summary: Starting the next search before the previous search's results arrive stops the
    // previous search, and its results are not mixed in.
    #[gpui::test]
    fn a_new_search_replaces_the_previous_one(cx: &mut TestAppContext) {
        // Arrange: Files with 100 "first" files and 100 "second" files. Search for "first", and
        // leave it in the state where the background search has finished but the UI has not taken
        // in the results.
        let files = many_files(100, 100);
        let (_dir, root) = project(&borrowed(&files));
        let (panel, cx) = open_panel(cx, &root);
        start_search_and_leave_results_unread(&panel, cx, "first");
        let first_cancel = panel.read_with(cx, |p, _| p.cancel_flag());

        // Act: Change the input to "second", search, and wait for it to finish.
        let input = panel.read_with(cx, |p, _| p.input().clone());
        input.update(cx, |input, cx| input.backspace(true, cx));
        type_text(&panel, cx, "second");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: The cancel of the previous search is set, only the 50 rows of each of the 100
        // "second" files are listed, and no "first" rows are mixed in.
        assert!(first_cancel.load(Ordering::Relaxed));
        let (found, count) = panel.read_with(cx, |p, _| (texts(p), p.match_count()));
        assert_eq!(found.len(), 100 * 50);
        assert!(found.iter().all(|(_, _, text)| text == "second"));
        assert_eq!(count, 100 * 50);
    }

    // Summary: Emptying the field or entering an invalid regular expression while searching
    // discards the previous search, and its results never arrive later.
    #[gpui::test]
    fn emptying_or_breaking_the_query_drops_the_previous_search(cx: &mut TestAppContext) {
        // Arrange: In a folder with 100 "first" files and 100 "second" files, search for "first"
        // and leave the results not yet taken in.
        let files = many_files(100, 100);
        let (_dir, root) = project(&borrowed(&files));
        let (panel, cx) = open_panel(cx, &root);
        start_search_and_leave_results_unread(&panel, cx, "first");
        let input = panel.read_with(cx, |p, _| p.input().clone());

        // Act: Empty the field.
        input.update(cx, |input, cx| input.backspace(true, cx));
        advance(cx, BATCH_INTERVAL);
        cx.run_until_parked();

        // Assert: The state is empty, and the previous results are not included.
        let (state, results) = panel.read_with(cx, |p, _| (p.state(), p.results().len()));
        assert_eq!((state, results), (SearchState::Empty, 0));

        // Act: Search for "second" and wait for it to finish.
        type_text(&panel, cx, "second");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: Only the 50 rows of each of the 100 "second" files are listed, and no "first" rows
        // from the previous search are mixed in.
        let (found, count) = panel.read_with(cx, |p, _| (texts(p), p.match_count()));
        assert_eq!(found.len(), 100 * 50);
        assert!(found.iter().all(|(_, _, text)| text == "second"));
        assert_eq!(count, 100 * 50);

        // Arrange: Search for "first" again with the regular expression, and leave the results not
        // yet taken in.
        input.update(cx, |input, cx| input.backspace(true, cx));
        type_text(&panel, cx, "first");
        panel.update(cx, |p, cx| p.toggle_option(|o| o.regex = true, cx));
        cx.run_until_parked();

        // Act: Add an unclosed parenthesis and press Enter.
        type_text(&panel, cx, "(");
        submit(&panel, cx);
        advance(cx, BATCH_INTERVAL);
        cx.run_until_parked();

        // Assert: The state is the error state, and the previous results are not included.
        let (state, results) = panel.read_with(cx, |p, _| (p.state(), p.results().len()));
        assert_eq!((state, results), (SearchState::InvalidRegex, 0));

        // Act: Empty the field, search for "second", and wait for it to finish.
        input.update(cx, |input, cx| input.backspace(true, cx));
        type_text(&panel, cx, "second");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: Only the 50 rows of each of the 100 "second" files are listed, and no "first" rows
        // from the previous search are mixed in.
        let (found, count) = panel.read_with(cx, |p, _| (texts(p), p.match_count()));
        assert_eq!(found.len(), 100 * 50);
        assert!(found.iter().all(|(_, _, text)| text == "second"));
        assert_eq!(count, 100 * 50);
    }

    // Summary: Dropping the SearchPanel sets cancel on a search that is in progress.
    #[gpui::test]
    fn dropping_the_panel_cancels_the_running_search(cx: &mut TestAppContext) {
        // Arrange: A panel that started searching in a folder with files, and its cancel.
        cx.executor().allow_parking();
        let (_dir, root) = project(&[("a.txt", "needle\n".to_owned())]);
        let panel = cx.new(|cx| SearchPanel::new(root, cx));
        let input = panel.read_with(cx, |p, _| p.input().clone());
        input.update(cx, |input, cx| input.insert("needle", cx));
        input.update(cx, |input, cx| input.submit(cx));
        let cancel = panel.read_with(cx, |p, _| p.cancel_flag());
        assert!(!cancel.load(Ordering::Relaxed));

        // Act: Drop the panel.
        drop(panel);
        cx.update(|_| {});

        // Assert: The cancel is set.
        assert!(cancel.load(Ordering::Relaxed));
    }

    // Summary: Matches that do not fit in the clip also count toward the total.
    #[gpui::test]
    fn matches_beyond_the_clip_are_counted(cx: &mut TestAppContext) {
        // Arrange: A one-line file with "ab " repeated 200 times (80 matches fit in the clip).
        let (_dir, root) = project(&[("a.txt", format!("{}\n", "ab ".repeat(200)))]);
        let (panel, cx) = open_panel(cx, &root);

        // Act: Search.
        type_text(&panel, cx, "ab");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: The count is 200, and the summary text also shows 200.
        let (count, message) =
            panel.read_with(cx, |p, cx| (p.match_count(), p.message(&Theme::DUSK, cx)));
        assert_eq!(count, 200);
        assert_eq!(
            message,
            Some(("200 results in 1 file".to_owned(), Theme::DUSK.text.muted))
        );
    }

    // Summary: A long line is listed as a clipped line, and it is visible that the front was cut.
    #[gpui::test]
    fn long_lines_are_clipped_in_results(cx: &mut TestAppContext) {
        // Arrange: A one-line file with 500 characters before "needle".
        let content = format!("{}needle{}\n", "x".repeat(500), "y".repeat(500));
        let (_dir, root) = project(&[("long.txt", content)]);
        let (panel, cx) = open_panel(cx, &root);

        // Act: Search.
        type_text(&panel, cx, "needle");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: The line is a clip starting with "…", `column` is 501 (1-based), and the
        // highlight range points to "needle".
        let (text, column, range) = panel.read_with(cx, |p, _| {
            let line = &p.results()[0].lines[0];
            (line.text.clone(), line.column, line.ranges[0].clone())
        });
        assert!(text.starts_with('…'));
        assert!(text.len() < 400);
        assert_eq!(column, 501);
        assert_eq!(&text[range], "needle");
    }

    // Summary: Clicking a heading row collapses the rows below it and clears the selection, and
    // clicking again restores them.
    #[gpui::test]
    fn clicking_a_file_header_collapses_and_expands_it(cx: &mut TestAppContext) {
        // Arrange: In a field that shows results, select the row of the first file.
        let (_dir, root) = project(&[("a.txt", "needle\nneedle\n".to_owned())]);
        let (panel, cx) = open_panel(cx, &root);
        type_text(&panel, cx, "needle");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);
        panel.update(cx, |p, cx| p.click_row(1, 1, cx));
        let before = panel.read_with(cx, |p, _| (p.rows().to_vec(), p.selected()));

        // Assert: There are two rows under the heading, and the first row is selected.
        assert_eq!(
            before,
            (
                vec![Row::File(0), Row::Line(0, 0), Row::Line(0, 1)],
                Some((0, 0))
            )
        );

        // Act: Collapse the heading.
        panel.update(cx, |p, cx| p.click_row(0, 1, cx));

        // Assert: Only the heading remains, and the selection is cleared.
        let collapsed = panel.read_with(cx, |p, _| {
            (
                p.rows().to_vec(),
                p.selected(),
                p.is_collapsed(Path::new("a.txt")),
            )
        });
        assert_eq!(collapsed, (vec![Row::File(0)], None, true));

        // Act: Click again.
        panel.update(cx, |p, cx| p.click_row(0, 1, cx));

        // Assert: The two rows return.
        let rows = panel.read_with(cx, |p, _| p.rows().to_vec());
        assert_eq!(rows, [Row::File(0), Row::Line(0, 0), Row::Line(0, 1)]);
    }

    fn focus_input(panel: &Entity<SearchPanel>, cx: &mut VisualTestContext) {
        let handle = panel.read_with(cx, |panel, cx| panel.input_focus_handle(cx));
        cx.update(|window, cx| window.focus(&handle, cx));
        draw(cx);
    }

    // Summary: The input frame border is `border.guide` without focus, `accent.primary` with focus,
    // and `status.error` when the regular expression is invalid.
    #[gpui::test]
    fn input_frame_border_follows_focus_and_regex_error(cx: &mut TestAppContext) {
        // Arrange: Show the search panel.
        let (_dir, root) = project(&[("a.rs", "needle\n".to_owned())]);
        let (panel, cx) = open_panel(cx, &root);
        draw(cx);

        // Assert: While it has no focus, the border is `border.guide`.
        assert_eq!(
            probe::border_colors_at(cx, INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.border.guide)]
        );

        // Act: Give the input field focus.
        focus_input(&panel, cx);

        // Assert: The border becomes `accent.primary`.
        assert_eq!(
            probe::border_colors_at(cx, INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.accent.primary)]
        );

        // Act: Turn on the regular expression, and search for an invalid expression.
        panel.update(cx, |p, cx| p.toggle_option(|o| o.regex = true, cx));
        type_text(&panel, cx, "(");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, |p| p.state() == SearchState::InvalidRegex);
        draw(cx);

        // Assert: Even with focus, the border becomes `status.error`.
        assert_eq!(
            probe::border_colors_at(cx, INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.status.error)]
        );
    }

    // Summary: The input frame has background `surface.base` and corners `radius.medium`.
    #[gpui::test]
    fn input_frame_is_a_recessed_medium_rounded_box(cx: &mut TestAppContext) {
        // Arrange: Show the search panel.
        let (_dir, root) = project(&[("a.rs", "needle\n".to_owned())]);
        let (_panel, cx) = open_panel(cx, &root);
        draw(cx);

        // Act: Read the quads of the frame.
        let quads = probe::quads_at(cx, INPUT_FRAME_SELECTOR);

        // Assert: The background is `surface.base`, and the corners are `radius.medium`.
        assert_eq!(
            probe::solid_backgrounds_at(cx, INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.surface.base)]
        );
        let bordered: Vec<_> = quads
            .iter()
            .filter(|quad| quad.border_widths.top.0 > 0.0)
            .collect();
        assert!(!bordered.is_empty());
        for quad in bordered {
            assert_eq!(
                quad.corner_radii.top_left.0,
                Theme::DUSK.radius.medium * 2.0
            );
        }
    }

    // Summary: Each of the three toggles is drawn with a 14px icon, turns on when pressed and gets
    // the background `accent.primary_soft`, and when off with the pointer over it gets the
    // background `surface.hover`.
    #[gpui::test]
    fn option_toggles_draw_icons_and_mark_the_active_one(cx: &mut TestAppContext) {
        // Arrange: Show the search panel.
        let (_dir, root) = project(&[("a.rs", "needle\n".to_owned())]);
        let (_panel, cx) = open_panel(cx, &root);
        draw(cx);

        // Act: Press the three in order, and put the pointer on and off them, reading the
        // background each time.
        let active = ui::search_options::toggle_probe::check_toggle_looks(cx, "search", draw);

        // Assert: At the end, only the two toggles other than whole word are on, with whole word
        // turned off.
        assert_eq!(active, [OptionToggle::CaseSensitive, OptionToggle::Regex]);
    }

    // Summary: Toggles are exposed to assistive technology as named buttons, along with whether
    // they are on.
    #[gpui::test]
    fn option_toggles_are_named_toggle_buttons_for_assistive_technology(cx: &mut TestAppContext) {
        // Arrange: Show the search panel, and draw with assistive technology active.
        let (_dir, root) = project(&[("a.rs", "needle\n".to_owned())]);
        let (panel, cx) = open_panel(cx, &root);
        cx.simulate_accessibility_activation();
        draw(cx);

        // Act: Turn on case sensitivity, and read the tree for assistive technology.
        panel.update(cx, |p, cx| p.toggle_option(|o| o.case_sensitive = true, cx));
        draw(cx);
        let tree = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .unwrap();

        // Assert: There are three named buttons, and only the one turned on is reported as on.
        let state = |label: &str, toggled: &str| {
            tree.contains(&format!(
                "\"role\": \"Button\",\n        \"on_action\": [\n          \"Click\"\n        ],\n        \"label\": \"{label}\",\n        \"toggled\": \"{toggled}\""
            ))
        };
        assert!(state("Match Case", "True"), "{tree}");
        assert!(state("Match Whole Word", "False"), "{tree}");
        assert!(state("Use Regular Expression", "False"), "{tree}");
    }

    // Summary: Hovering a toggle shows a tooltip with its name and key, and the key matches the
    // registered key binding.
    #[gpui::test]
    fn option_toggle_tooltips_name_the_toggle_and_its_shortcut(cx: &mut TestAppContext) {
        // Arrange: Show the search panel, and set the key bindings.
        let (_dir, root) = project(&[("a.rs", "needle\n".to_owned())]);
        let (_panel, cx) = open_panel(cx, &root);
        cx.update(|_, cx| {
            ui::shared_actions::bind_keys(cx);
            ui::text_input::bind_keys(cx);
            bind_keys(cx);
        });
        draw(cx);
        let cases = [
            ("search-case", "Match Case (⌥⌘C)", "⌥⌘C"),
            ("search-word", "Match Whole Word (⌥⌘W)", "⌥⌘W"),
            ("search-regex", "Use Regular Expression (⌥⌘R)", "⌥⌘R"),
        ];

        for (id, text, _) in cases {
            // Act: Put the pointer on the button and wait.
            let center = cx.debug_bounds(id).unwrap().center();
            cx.simulate_mouse_move(center, None, gpui::Modifiers::none());
            draw(cx);
            advance(cx, Duration::from_millis(600));

            // Assert: The tooltip for that button appears.
            assert!(is_drawn(cx, format!("text-tooltip-{text}")), "{id}");
        }

        // Assert: The three keys are the same as the bindings of the search panel.
        let actions: [&dyn gpui::Action; 3] =
            [&ToggleCaseSensitive, &ToggleWholeWord, &ToggleRegex];
        for ((_, _, key), action) in cases.into_iter().zip(actions) {
            assert_eq!(probe::shortcut_label(cx, action, KEY_CONTEXT), key);
        }
    }

    // Summary: A result file row is drawn with a down-pointing chevron when open and a
    // right-pointing chevron when collapsed, together with the icon of its kind.
    #[gpui::test]
    fn file_rows_draw_chevron_and_kind_icons(cx: &mut TestAppContext) {
        // Arrange: Show results where a Rust file and a Markdown file have matches.
        let (_dir, root) = project(&[
            ("a.rs", "needle\n".to_owned()),
            ("b.md", "needle\n".to_owned()),
        ]);
        let (panel, cx) = open_panel(cx, &root);
        type_text(&panel, cx, "needle");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);
        draw(cx);

        // Assert: Both headings show a down-pointing chevron and the icon of their kind, and no
        // right-pointing chevron appears.
        let headers = panel.read_with(cx, |p, _| {
            p.rows()
                .iter()
                .enumerate()
                .filter_map(|(index, row)| match row {
                    Row::File(file) => Some((index, p.results()[*file].path.clone())),
                    Row::Line(..) => None,
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(headers.len(), 2);
        for (index, path) in &headers {
            let kind = if path.extension().unwrap() == "rs" {
                Icon::FileCode
            } else {
                Icon::FileText
            };
            assert!(is_drawn(
                cx,
                format!("search-chevron-{index}-{}", Icon::ChevronDown.path())
            ));
            assert!(is_drawn(cx, format!("search-icon-{index}-{}", kind.path())));
            assert!(!is_drawn(
                cx,
                format!("search-chevron-{index}-{}", Icon::ChevronRight.path())
            ));
        }
        let first = headers[0].0;

        // Act: Collapse the row of the first file.
        panel.update(cx, |p, cx| p.click_row(first, 1, cx));
        draw(cx);

        // Assert: The first row gets a right-pointing chevron.
        assert!(is_drawn(
            cx,
            format!("search-chevron-{first}-{}", Icon::ChevronRight.path())
        ));
        assert!(!is_drawn(
            cx,
            format!("search-chevron-{first}-{}", Icon::ChevronDown.path())
        ));
    }

    // Summary: In a field with confirmed text, an Enter during composition and an Enter right after
    // confirmation do not search, and the search happens once SEARCH_DELAY has passed after
    // confirmation.
    #[gpui::test]
    fn enter_while_composing_does_not_search(cx: &mut TestAppContext) {
        // Arrange: In the search field for a folder with a Japanese file, enter a confirmed first
        // character of the Japanese word for "design".
        let (_dir, root) = project(&[("a.txt", "設計の話\n".to_owned())]);
        let (panel, cx) = open_panel(cx, &root);
        type_text(&panel, cx, "設");
        let input = panel.read_with(cx, |p, _| p.input().clone());
        let mut handler = TextInputHandler { input };

        // Act: Start composing the remaining hiragana reading and press Enter.
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "けい", None, window, cx)
        });
        submit(&panel, cx);

        // Assert: It has not searched.
        assert_eq!(panel.read_with(cx, |p, _| p.state()), SearchState::Empty);

        // Act: Right after confirming the final character, press Enter before the redraw.
        cx.update(|window, cx| handler.replace_text_in_range(None, "計", window, cx));
        submit(&panel, cx);

        // Assert: It has not searched yet.
        assert_eq!(panel.read_with(cx, |p, _| p.state()), SearchState::Empty);

        // Act: Wait until SEARCH_DELAY has passed.
        advance(cx, SEARCH_DELAY);
        settle_with_clock(&panel, cx, finished);

        // Assert: The results of searching for the confirmed word appear.
        assert_eq!(
            panel.read_with(cx, |p, _| texts(p)),
            [("a.txt".to_owned(), 1, "設計の話".to_owned())]
        );
    }

    // Summary: The panel's placeholder, status messages and result summary are in the language of
    // the screens, and follow a switch.
    #[gpui::test]
    fn the_panel_speaks_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: Open a panel over two files, one word of which is found three times in them.
        let (_dir, root) = project(&two_files());
        let (panel, cx) = open_panel(cx, &root);
        draw(cx);

        // Assert: The placeholder is in English.
        assert!(is_drawn(cx, "text-input-placeholder:Search".to_owned()));

        // Act: Search.
        type_text(&panel, cx, "needle");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: The summary is in English, with the plural forms.
        let summary = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |p, cx| {
                p.message(&Theme::DUSK, cx).map(|message| message.0)
            })
        };
        assert_eq!(summary(cx).as_deref(), Some("3 results in 2 files"));

        // Act: Switch the screens to Japanese.
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        draw(cx);

        // Assert: The summary is in Japanese.
        assert_eq!(summary(cx).as_deref(), Some("3 件の結果（2 個のファイル）"));

        // Act: Empty the field.
        panel
            .read_with(cx, |p, _| p.input().clone())
            .update(cx, |input, cx| input.set_text("", cx));
        draw(cx);

        // Assert: The placeholder is in Japanese.
        assert!(is_drawn(cx, "text-input-placeholder:検索".to_owned()));

        // Act: Search for a term that is not found, in Japanese.
        type_text(&panel, cx, "zzz");
        submit(&panel, cx);
        settle_with_clock(&panel, cx, finished);

        // Assert: The no-result message is in Japanese.
        assert_eq!(summary(cx).as_deref(), Some("結果がありません"));
    }
}
