//! The input field and candidate list for fuzzy file-name search, opened with Cmd+P.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, HighlightStyle,
    Hsla, InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement, Render,
    ScrollStrategy, SharedString, Stateful, Styled, StyledText, Subscription, Task,
    UniformListScrollHandle, Window, actions, div, px, uniform_list,
};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::texts::{texts, texts_for};
use project::{Position, split_position};
use ui::input_frame::{InputState, input_frame};
use ui::overlay::overlay_surface;
use ui::text_input::{TextInput, TextInputEvent};
use ui::theme::{SELECTION_MARGIN_PX, Theme};

pub(crate) const KEY_CONTEXT: &str = "FileFinder";

actions!(
    specula,
    [SelectPreviousCandidate, SelectNextCandidate, DismissFinder]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPreviousCandidate, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-p", SelectPreviousCandidate, Some(KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextCandidate, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-n", SelectNextCandidate, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", DismissFinder, Some(KEY_CONTEXT)),
    ]);
}

pub(crate) const INPUT_FRAME_SELECTOR: &str = "file-finder-input-frame";
pub(crate) const FINDER_SELECTOR: &str = "file-finder-surface";
pub(crate) const MAX_RESULTS: usize = 200;
pub(crate) const VISIBLE_ROWS: usize = 12;
pub(crate) const ROW_HEIGHT_PX: f32 = 26.0;
const NAME_MATCH_BONUS: u32 = 1 << 20;
const PANEL_WIDTH_PX: f32 = 600.0;
const PANEL_TOP_PX: f32 = 56.0;
const INPUT_HEIGHT_PX: f32 = 36.0;
const INPUT_FONT_SIZE_PX: f32 = 14.0;
const NAME_FONT_SIZE_PX: f32 = 14.0;
const DIR_FONT_SIZE_PX: f32 = 12.0;
const TEXT_PADDING_PX: f32 = 6.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: PathBuf,
    pub score: u32,
    /// The highlighted positions when counting `path` in characters (char). Ascending.
    pub matched: Vec<usize>,
}

/// Splits the input into the search string and a position. A trailing `:` is stripped even before
/// digits follow.
fn parse_query(query: &str) -> (&str, Option<Position>) {
    let (text, position) = split_position(query.trim_end_matches(':'));
    (text.trim(), position)
}

fn name_start(text: &str) -> usize {
    text.rfind('/').map_or(0, |index| index + 1)
}

/// Fuzzy-searches `files` with `query` and returns up to `limit` entries, highest score first. For
/// words separated by whitespace, only entries that match all of them remain. Returns empty when
/// `query` has no words. `query` is passed to `Pattern` as it is, so `!`, `^`, `'`, and `$` carry
/// their nucleo meanings.
pub(crate) fn rank(files: &[PathBuf], query: &str, limit: usize) -> Vec<Candidate> {
    let pattern = Pattern::new(
        query,
        CaseMatching::Smart,
        Normalization::Smart,
        AtomKind::Fuzzy,
    );
    if pattern.atoms.is_empty() {
        return Vec::new();
    }
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut path_buf = Vec::new();
    let mut name_buf = Vec::new();
    let mut scored: Vec<(u32, bool, usize)> = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let text = file.to_string_lossy();
        let Some(path_score) = pattern.score(Utf32Str::new(&text, &mut path_buf), &mut matcher)
        else {
            continue;
        };
        let name = &text[name_start(&text)..];
        let name_score = pattern.score(Utf32Str::new(name, &mut name_buf), &mut matcher);
        let score = path_score + name_score.map_or(0, |score| NAME_MATCH_BONUS + score);
        scored.push((score, name_score.is_some(), index));
    }
    let order = |a: &(u32, bool, usize), b: &(u32, bool, usize)| {
        b.0.cmp(&a.0)
            .then_with(|| {
                files[a.2]
                    .as_os_str()
                    .len()
                    .cmp(&files[b.2].as_os_str().len())
            })
            .then_with(|| files[a.2].cmp(&files[b.2]))
    };
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit, order);
        scored.truncate(limit);
    }
    scored.sort_unstable_by(order);
    scored
        .into_iter()
        .map(|(score, in_name, index)| {
            let path = files[index].clone();
            let text = path.to_string_lossy();
            let start = name_start(&text);
            let (haystack, offset) = if in_name {
                (&text[start..], text[..start].chars().count())
            } else {
                (&text[..], 0)
            };
            let mut indices = Vec::new();
            pattern.indices(
                Utf32Str::new(haystack, &mut path_buf),
                &mut matcher,
                &mut indices,
            );
            indices.sort_unstable();
            indices.dedup();
            let matched = indices
                .into_iter()
                .map(|position| position as usize + offset)
                .collect();
            Candidate {
                path,
                score,
                matched,
            }
        })
        .collect()
}

pub enum FinderEvent {
    /// Opens the selected file. `path` is a path relative to the folder or an absolute path, and
    /// `position` is the trailing `:line[:column]` of the input (`None` when absent).
    Open {
        path: PathBuf,
        position: Option<Position>,
    },
    Dismiss,
}

pub struct FileFinder {
    input: Entity<TextInput>,
    candidates: Vec<Candidate>,
    selected: usize,
    files: Arc<Vec<PathBuf>>,
    recent: Vec<PathBuf>,
    loading: bool,
    searching: bool,
    confirm_when_ready: bool,
    scroll: UniformListScrollHandle,
    search: Option<Task<()>>,
    _input_events: Subscription,
}

impl EventEmitter<FinderEvent> for FileFinder {}

impl FileFinder {
    pub fn new(
        files: Option<Arc<Vec<PathBuf>>>,
        recent: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> FileFinder {
        let input = cx.new(|cx| {
            TextInput::new(
                |language| texts_for(language).finder_placeholder,
                INPUT_FONT_SIZE_PX,
                TEXT_PADDING_PX,
                cx,
            )
        });
        let input_events = cx.subscribe(
            &input,
            |finder, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    finder.confirm_when_ready = false;
                    finder.search(cx);
                }
                TextInputEvent::Submit => finder.confirm(cx),
            },
        );
        let mut finder = FileFinder {
            input,
            candidates: Vec::new(),
            selected: 0,
            loading: files.is_none(),
            files: files.unwrap_or_default(),
            recent,
            searching: false,
            confirm_when_ready: false,
            scroll: UniformListScrollHandle::new(),
            search: None,
            _input_events: input_events,
        };
        finder.search(cx);
        finder
    }

    pub fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.read(cx).focus_handle().clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }

    fn query<'a>(&self, cx: &'a gpui::App) -> &'a str {
        self.input.read(cx).text()
    }

    pub fn set_files(&mut self, files: Arc<Vec<PathBuf>>, cx: &mut Context<Self>) {
        self.files = files;
        self.loading = false;
        self.search(cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn selected(&self) -> usize {
        self.selected
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let text = parse_query(self.query(cx)).0.to_owned();
        self.searching = !text.is_empty();
        if text.is_empty() {
            self.search = None;
            self.candidates = self
                .recent
                .iter()
                .take(MAX_RESULTS)
                .map(|path| Candidate {
                    path: path.clone(),
                    score: 0,
                    matched: Vec::new(),
                })
                .collect();
            self.show_first(cx);
            return;
        }
        let files = self.files.clone();
        self.search = Some(cx.spawn(async move |this, cx| {
            let ranked = cx
                .background_executor()
                .spawn(async move { rank(&files, &text, MAX_RESULTS) })
                .await;
            this.update(cx, |this, cx| {
                this.searching = false;
                this.candidates = ranked;
                this.show_first(cx);
                if this.confirm_when_ready && !this.loading {
                    this.confirm_when_ready = false;
                    this.confirm(cx);
                }
            })
            .ok();
        }));
    }

    fn show_first(&mut self, cx: &mut Context<Self>) {
        self.selected = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn select_adjacent(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.candidates.is_empty() {
            return;
        }
        let last = self.candidates.len() - 1;
        self.selected = if forward {
            (self.selected + 1).min(last)
        } else {
            self.selected.saturating_sub(1)
        };
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.searching {
            self.confirm_when_ready = true;
            return;
        }
        self.open_candidate(self.selected, cx);
    }

    fn open_candidate(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(candidate) = self.candidates.get(index) {
            let position = parse_query(self.query(cx)).1;
            cx.emit(FinderEvent::Open {
                path: candidate.path.clone(),
                position,
            });
        }
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let candidate = &self.candidates[index];
        let text = candidate.path.to_string_lossy().into_owned();
        let split = name_start(&text);
        let (dir, name) = text.split_at(split);
        let dir_chars = dir.chars().count();
        let in_dir: Vec<usize> = candidate
            .matched
            .iter()
            .copied()
            .filter(|&position| position < dir_chars)
            .collect();
        let in_name: Vec<usize> = candidate
            .matched
            .iter()
            .filter_map(|&position| position.checked_sub(dir_chars))
            .collect();
        let theme = *Theme::of(cx);
        let selected = index == self.selected;
        let mut content = div()
            .flex()
            .items_center()
            .size_full()
            .gap(px(8.0))
            .px(px(TEXT_PADDING_PX))
            .rounded(px(theme.radius.medium))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .text_size(px(NAME_FONT_SIZE_PX))
                    .text_color(theme.text.primary)
                    .child(highlighted(&theme, name, &in_name)),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(DIR_FONT_SIZE_PX))
                    .text_color(theme.text.muted)
                    .child(highlighted(&theme, dir.trim_end_matches('/'), &in_dir)),
            );
        if selected {
            content = content.bg(theme.selection.row_background(true));
        }
        div()
            .id(("candidate", index))
            .w_full()
            .h(px(ROW_HEIGHT_PX))
            .px(px(SELECTION_MARGIN_PX))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.selected = index;
                    this.open_candidate(index, cx);
                }),
            )
            .child(content)
    }

    fn message(&self, cx: &gpui::App) -> Option<&'static str> {
        if !self.candidates.is_empty() {
            return None;
        }
        let searching = !parse_query(self.query(cx)).0.is_empty();
        let texts = texts(cx);
        Some(match (searching, self.loading) {
            (true, true) => texts.finder_loading,
            (true, false) => texts.finder_no_match,
            (false, _) => texts.finder_no_recent,
        })
    }
}

fn highlighted(theme: &Theme, text: &str, matched: &[usize]) -> StyledText {
    let boundaries: Vec<(usize, char)> = text.char_indices().collect();
    let style = HighlightStyle {
        color: Some(Hsla::from(theme.accent.primary)),
        font_weight: Some(FontWeight::BOLD),
        ..HighlightStyle::default()
    };
    let ranges: Vec<(Range<usize>, HighlightStyle)> = matched
        .iter()
        .filter_map(|&position| boundaries.get(position))
        .map(|&(start, ch)| (start..start + ch.len_utf8(), style))
        .collect();
    StyledText::new(SharedString::from(text.to_owned())).with_highlights(ranges)
}

impl Render for FileFinder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let input_handle = self.input.read(cx).focus_handle().clone();
        let rows = self.candidates.len();
        let list_height = rows.min(VISIBLE_ROWS) as f32 * ROW_HEIGHT_PX;
        let viewport = f32::from(window.viewport_size().width);
        let input_focused = self.input.read(cx).focus_handle().is_focused(window);
        let field = input_frame(InputState::of(false, input_focused), &theme)
            .debug_selector(|| INPUT_FRAME_SELECTOR.into())
            .h(px(INPUT_HEIGHT_PX))
            .child(self.input.clone());
        let list = match self.message(cx) {
            Some(message) => div()
                .h(px(ROW_HEIGHT_PX))
                .px(px(TEXT_PADDING_PX))
                .flex()
                .items_center()
                .text_size(px(DIR_FONT_SIZE_PX))
                .text_color(theme.text.muted)
                .child(message)
                .into_any_element(),
            None => uniform_list(
                "file-finder-rows",
                rows,
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range
                        .map(|index| this.render_row(index, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .h(px(list_height))
            .into_any_element(),
        };
        div()
            .size_full()
            .pt(px(PANEL_TOP_PX))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(FinderEvent::Dismiss)),
            )
            .child(
                overlay_surface(&theme)
                    .id("file-finder")
                    .debug_selector(|| FINDER_SELECTOR.into())
                    .key_context(KEY_CONTEXT)
                    .mx_auto()
                    .w(px(PANEL_WIDTH_PX.min(viewport - 24.0)))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, window, cx| {
                            window.focus(&input_handle, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_action(cx.listener(|this, _: &SelectPreviousCandidate, _, cx| {
                        this.select_adjacent(false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectNextCandidate, _, cx| {
                        this.select_adjacent(true, cx)
                    }))
                    .on_action(
                        cx.listener(|_, _: &DismissFinder, _, cx| cx.emit(FinderEvent::Dismiss)),
                    )
                    .child(field)
                    .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{Hsla, InputHandler, TestAppContext, VisualTestContext};

    use super::*;
    use ui::input_frame::probe;
    use ui::test_support::{advance_frame, assert_eventually_in, draw, is_drawn};
    use ui::text_input::TextInputHandler;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    fn ranked_names(files: &[PathBuf], query: &str) -> Vec<String> {
        rank(files, query, MAX_RESULTS)
            .into_iter()
            .map(|candidate| candidate.path.to_string_lossy().into_owned())
            .collect()
    }

    // Summary: Entries that match the file name rank above entries that match only in the middle of
    // the path.
    #[test]
    fn name_matches_rank_above_directory_matches() {
        // Arrange: A list of a deep path whose file name matches the characters of `main` apart
        // from each other, and a short path whose directory name matches them consecutively.
        let files = paths(&["main/a.rs", "x/y/z/xxxmxxxaxxxixxxn.rs"]);

        // Act: Search for `main`.
        let names = ranked_names(&files, "main");

        // Assert: The deep path that matches the file name comes first, followed by the short path
        // that matches the directory name.
        assert_eq!(names, ["x/y/z/xxxmxxxaxxxixxxn.rs", "main/a.rs"]);
    }

    // Summary: The first character of a path scores the same as a character right after a
    // separator.
    #[test]
    fn path_start_scores_like_after_separator() {
        // Arrange: A file directly under the folder, and a file with the same name inside a
        // subfolder.
        let files = paths(&["main.rs", "d/main.rs"]);

        // Act: Search for `main`.
        let found = rank(&files, "main", MAX_RESULTS);

        // Assert: The scores of the two entries are equal.
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].score, found[1].score);
    }

    // Summary: The positions of matched characters are returned as character positions within the
    // path.
    #[test]
    fn matched_positions_index_into_the_path() {
        // Arrange: A list with a case that matches the file name and a case that matches characters
        // of a directory.
        let files = paths(&["src/main.rs", "abc/xyz.txt"]);

        // Act: Search that matches the file name, and a search that spans the path.
        let in_name = rank(&files, "main", MAX_RESULTS);
        let across = rank(&files, "axyz", MAX_RESULTS);

        // Assert: The former returns the four characters of `main` (positions 4 to 7), and the
        // latter returns the positions of `a` (0) and `xyz` (4 to 6).
        assert_eq!(in_name[0].matched, [4, 5, 6, 7]);
        assert_eq!(across[0].path, PathBuf::from("abc/xyz.txt"));
        assert_eq!(across[0].matched, [0, 4, 5, 6]);
    }

    // Summary: Japanese file names match too, and positions are counted in characters.
    #[test]
    fn japanese_names_match_by_character_position() {
        // Arrange: A list that contains a Japanese file name.
        let files = paths(&["docs/設計メモ.md", "docs/readme.md"]);

        // Act: Search for the Japanese word for "design".
        let found = rank(&files, "設計", MAX_RESULTS);

        // Assert: Only the Japanese file remains, and the highlight covers the two characters of
        // the word (positions 5 and 6).
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, PathBuf::from("docs/設計メモ.md"));
        assert_eq!(found[0].matched, [5, 6]);
    }

    // Summary: For words separated by whitespace only entries that match all of them remain, and an
    // input with no words returns nothing.
    #[test]
    fn every_word_must_match_and_blank_query_returns_nothing() {
        // Arrange: Three paths.
        let files = paths(&["src/app/main.rs", "src/lib.rs", "app/readme.md"]);

        // Act: Search with two words, and also search with only whitespace.
        let both = ranked_names(&files, "app main");
        let blank = rank(&files, "  ", MAX_RESULTS);

        // Assert: Only the one entry that matches both words remains, and the whitespace-only
        // search is empty.
        assert_eq!(both, ["src/app/main.rs"]);
        assert!(blank.is_empty());
    }

    // Summary: The number of results is cut at the limit, and for equal scores the shorter path
    // comes first.
    #[test]
    fn results_are_limited_and_ties_prefer_shorter_paths() {
        // Arrange: Paths with the same file name at different depths.
        let files = paths(&["a/b/c/x.rs", "x.rs", "a/x.rs"]);

        // Act: Search with a limit of 2 and extract the paths.
        let found = rank(&files, "x.rs", 2);
        let names: Vec<_> = found.iter().map(|c| c.path.to_string_lossy()).collect();

        // Assert: Two entries, shortest first.
        assert_eq!(names, ["x.rs", "a/x.rs"]);
    }

    fn open_finder<'a>(
        cx: &'a mut TestAppContext,
        files: &[&str],
        recent: &[&str],
    ) -> (gpui::Entity<FileFinder>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let files = Arc::new(paths(files));
        let recent = paths(recent);
        cx.update(ui::test_support::install_defaults);
        let (finder, cx) = cx.add_window_view(|_, cx| FileFinder::new(Some(files), recent, cx));
        cx.update(|window, cx| window.focus(&finder.read(cx).focus_handle(cx), cx));
        (finder, cx)
    }

    fn handler(finder: &gpui::Entity<FileFinder>, cx: &mut VisualTestContext) -> TextInputHandler {
        TextInputHandler {
            input: finder.read_with(cx, |finder, _| finder.input().clone()),
        }
    }

    fn insert(finder: &gpui::Entity<FileFinder>, cx: &mut VisualTestContext, text: &str) {
        let input = finder.read_with(cx, |finder, _| finder.input().clone());
        input.update(cx, |input, cx| input.insert(text, cx));
    }

    fn submit(finder: &gpui::Entity<FileFinder>, cx: &mut VisualTestContext) {
        let input = finder.read_with(cx, |finder, _| finder.input().clone());
        input.update(cx, |input, cx| input.submit(cx));
    }

    fn input_text(finder: &gpui::Entity<FileFinder>, cx: &mut VisualTestContext) -> String {
        let input = finder.read_with(cx, |finder, _| finder.input().clone());
        input.read_with(cx, |input, _| input.text().to_owned())
    }

    // Summary: Text under composition appears in the field but is not used for searching, and only
    // the confirmed text becomes the input.
    #[gpui::test]
    fn marked_text_is_shown_but_only_commit_is_searched(cx: &mut TestAppContext) {
        // Arrange: A list that includes a Japanese file, and an input handler.
        let (finder, cx) = open_finder(cx, &["設計.md", "readme.md"], &[]);
        let mut input = handler(&finder, cx);

        // Act: Start composing the hiragana reading of "sekkei" (design), read the range, and
        // confirm it with its kanji conversion.
        let marked = cx.update(|window, cx| {
            input.replace_and_mark_text_in_range(None, "せっけい", None, window, cx);
            input.marked_text_range(window, cx)
        });
        let during = {
            let text = input_text(&finder, cx);
            let marked = finder
                .read_with(cx, |f, _| f.input().clone())
                .read_with(cx, |input, _| input.marked_text().map(str::to_owned));
            (text, marked)
        };
        let unmarked = cx.update(|window, cx| {
            input.replace_text_in_range(None, "設計", window, cx);
            input.marked_text_range(window, cx)
        });
        assert_eventually_in(&finder, cx, "the condition was not met", |f| {
            f.candidates().len() == 1
        });

        // Assert: During composition `query` is empty, and four characters are being composed.
        assert_eq!(marked, Some(0..4));
        assert_eq!(during, (String::new(), Some("せっけい".to_owned())));

        // Assert: After confirmation `query` is the converted word, and nothing is being composed.
        assert_eq!(unmarked, None);
        let query = input_text(&finder, cx);
        let names = finder.read_with(cx, |f, _| {
            f.candidates()
                .iter()
                .map(|c| c.path.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(query, "設計");

        // Assert: The only candidate is the file with that Japanese name.
        assert_eq!(names, paths(&["設計.md"]));
    }

    // Summary: An Enter during composition and an Enter right after confirmation (before the
    // redraw) do not open, and an Enter after the redraw opens.
    #[gpui::test]
    fn enter_during_and_right_after_composition_does_not_open(cx: &mut TestAppContext) {
        // Arrange: A field with one candidate, and a record of open notifications.
        let (finder, cx) = open_finder(cx, &["a.md"], &["a.md"]);
        let opened = Rc::new(Cell::new(0));
        let counter = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&finder, move |_, event: &FinderEvent, _| {
                if matches!(event, FinderEvent::Open { .. }) {
                    counter.set(counter.get() + 1);
                }
            })
            .detach();
        });
        let mut input = handler(&finder, cx);

        // Act: Send an Enter during composition, an Enter right after confirming, and an Enter
        // after redrawing.
        cx.update(|window, cx| input.replace_and_mark_text_in_range(None, "に", None, window, cx));
        submit(&finder, cx);
        let while_marked = opened.get();
        cx.update(|window, cx| input.replace_text_in_range(None, "a", window, cx));
        submit(&finder, cx);
        let right_after = opened.get();
        advance_frame(cx);
        submit(&finder, cx);
        cx.run_until_parked();

        // Assert: The first two do not open, and only the third opens, once.
        assert_eq!((while_marked, right_after, opened.get()), (0, 0, 1));
    }

    type Opens = Rc<std::cell::RefCell<Vec<(PathBuf, Option<Position>)>>>;

    fn record_opens(finder: &gpui::Entity<FileFinder>, cx: &mut VisualTestContext) -> Opens {
        let opened = Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(finder, move |_, event: &FinderEvent, _| {
                if let FinderEvent::Open { path, position } = event {
                    record.borrow_mut().push((path.clone(), *position));
                }
            })
            .detach();
        });
        opened
    }

    // Summary: An Enter before the search finishes opens the top entry for the current input once
    // the results arrive.
    #[gpui::test]
    fn enter_before_results_opens_top_of_current_query(cx: &mut TestAppContext) {
        // Arrange: A list where the top entry for `a` is `a.md` and the top entry for `ab` is
        // `ab.md`, and a record of open notifications.
        let (finder, cx) = open_finder(cx, &["a.md", "ab.md", "b.md"], &[]);
        let opened = record_opens(&finder, cx);
        insert(&finder, cx, "a");
        assert_eventually_in(&finder, cx, "the condition was not met", |f| {
            f.candidates().len() == 2
        });

        // Act: Add `b` and press Enter without waiting for the results.
        insert(&finder, cx, "b");
        submit(&finder, cx);

        // Assert: Nothing opens yet.
        assert!(opened.borrow().is_empty());

        // Act: Wait for the search results.
        assert_eventually_in(&finder, cx, "the condition was not met", |_| {
            !opened.borrow().is_empty()
        });

        // Assert: `ab.md`, the top entry for `ab`, opens once.
        assert_eq!(*opened.borrow(), [(PathBuf::from("ab.md"), None)]);
    }

    // Summary: When the input changes while waiting for search results, the earlier Enter is
    // discarded.
    #[gpui::test]
    fn typing_after_pending_enter_cancels_it(cx: &mut TestAppContext) {
        // Arrange: A field that shows candidates, and a record of open notifications.
        let (finder, cx) = open_finder(cx, &["a.md", "ab.md"], &[]);
        let opened = record_opens(&finder, cx);
        insert(&finder, cx, "a");
        assert_eventually_in(&finder, cx, "the condition was not met", |f| {
            f.candidates().len() == 2
        });

        // Act: Add `b` and press Enter, then add `.`.
        insert(&finder, cx, "b");
        submit(&finder, cx);
        insert(&finder, cx, ".");
        assert_eventually_in(&finder, cx, "the condition was not met", |f| {
            f.candidates().len() == 1
        });

        // Assert: Nothing opens.
        assert!(opened.borrow().is_empty());
    }

    // Summary: A trailing `:` is stripped for searching even before digits follow, and only `:line`
    // is read as the position when opening.
    #[gpui::test]
    fn trailing_colon_is_ignored_while_typing_position(cx: &mut TestAppContext) {
        // Arrange: A list, and a record of open notifications.
        let (finder, cx) = open_finder(cx, &["src/ab.md", "other.md"], &[]);
        let opened = record_opens(&finder, cx);

        // Act: Type up to `ab.md:`.
        insert(&finder, cx, "ab.md:");
        assert_eventually_in(&finder, cx, "the condition was not met", |f| {
            f.candidates().len() == 1
        });

        // Assert: The candidate `ab.md` is shown, and `:` alone does not make a position.
        submit(&finder, cx);
        assert_eq!(*opened.borrow(), [(PathBuf::from("src/ab.md"), None)]);

        // Act: Add `3:` and press Enter.
        insert(&finder, cx, "3:");
        assert_eventually_in(&finder, cx, "the condition was not met", |f| {
            f.candidates().len() == 1
        });
        submit(&finder, cx);

        // Assert: It opens at line 3 (1-based).
        assert_eq!(
            opened.borrow()[1],
            (
                PathBuf::from("src/ab.md"),
                Some(Position {
                    line: 3,
                    column: None
                })
            )
        );
    }

    // Summary: Even when few results are requested, the order matches the head of the full
    // ordering.
    #[test]
    fn limited_ranking_equals_prefix_of_full_ranking() {
        // Arrange: Sixty paths with varied scores and lengths.
        let files: Vec<PathBuf> = (0..60)
            .map(|index| {
                PathBuf::from(format!(
                    "d{}/file{}{}.rs",
                    index % 7,
                    index,
                    "x".repeat(index % 5)
                ))
            })
            .collect();

        // Act: Search with up to five results, and with all.
        let limited = rank(&files, "fl", 5);
        let full = rank(&files, "fl", files.len());

        // Assert: The five results equal the first five of the full list.
        assert_eq!(full.len(), 60);
        assert_eq!(limited, full[..5]);
    }

    // Summary: An Enter while the file list is loading opens the top entry for the current input
    // after the list arrives.
    #[gpui::test]
    fn enter_while_loading_opens_after_files_arrive(cx: &mut TestAppContext) {
        // Arrange: A field with no list (still loading), and a record of open notifications.
        cx.executor().allow_parking();
        cx.update(ui::test_support::install_defaults);
        let (finder, cx) = cx.add_window_view(|_, cx| FileFinder::new(None, Vec::new(), cx));
        let opened = record_opens(&finder, cx);

        // Act: Type `a`, press Enter, and wait for the background search to finish.
        insert(&finder, cx, "a");
        submit(&finder, cx);
        assert_eventually_in(&finder, cx, "the condition was not met", |finder| {
            !finder.searching
        });

        // Assert: Nothing opens while there is no list.
        assert!(opened.borrow().is_empty());

        // Act: Deliver the list.
        finder.update(cx, |finder, cx| {
            finder.set_files(Arc::new(paths(&["a.md"])), cx)
        });
        assert_eventually_in(&finder, cx, "the condition was not met", |_| {
            !opened.borrow().is_empty()
        });

        // Assert: `a.md` opens.
        assert_eq!(*opened.borrow(), [(PathBuf::from("a.md"), None)]);
    }

    // Summary: The input field border of the file search is `accent.primary` with focus and
    // `border.guide` without, and the background is `surface.base`.
    #[gpui::test]
    fn input_frame_border_follows_focus(cx: &mut TestAppContext) {
        // Arrange: Open the file search (the input field has focus).
        let (_finder, cx) = open_finder(cx, &["a.rs"], &[]);
        draw(cx);

        // Assert: The border is `accent.primary`, and the background is `surface.base`.
        assert_eq!(
            probe::border_colors_at(cx, INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.accent.primary)]
        );
        assert_eq!(
            probe::solid_backgrounds_at(cx, INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.surface.base)]
        );

        // Act: Remove the focus.
        cx.update(|window, cx| window.blur(cx));
        draw(cx);

        // Assert: The border becomes `border.guide`.
        assert_eq!(
            probe::border_colors_at(cx, INPUT_FRAME_SELECTOR),
            [Hsla::from(Theme::DUSK.border.guide)]
        );
    }

    // Summary: The file search surface is drawn as a floating surface with background
    // `surface.raised`, border `border.overlay`, and corners `radius.large`.
    #[gpui::test]
    fn finder_is_an_overlay_surface(cx: &mut TestAppContext) {
        // Arrange: Open the file search.
        let (_finder, cx) = open_finder(cx, &["a.rs"], &[]);
        draw(cx);

        // Act: Read the quads of the surface.
        let quads = probe::quads_at(cx, FINDER_SELECTOR);

        // Assert: The background and border are the floating-surface values, and the corners of the
        // bordered quad are `radius.large`.
        assert_eq!(
            probe::solid_backgrounds_at(cx, FINDER_SELECTOR),
            [Hsla::from(Theme::DUSK.surface.raised)]
        );
        assert_eq!(
            probe::border_colors_at(cx, FINDER_SELECTOR),
            [Hsla::from(Theme::DUSK.border.overlay)]
        );
        let bordered: Vec<_> = quads
            .iter()
            .filter(|quad| quad.border_widths.top.0 > 0.0)
            .collect();
        assert!(!bordered.is_empty());
        for quad in bordered {
            assert_eq!(quad.corner_radii.top_left.0, Theme::DUSK.radius.large * 2.0);
        }
    }

    // Summary: The finder's placeholder and its no-match message are in the language of the
    // screens, and follow a switch.
    #[gpui::test]
    fn the_finder_speaks_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: Open a finder with one file and no recent files.
        let (finder, cx) = open_finder(cx, &["a.txt"], &[]);
        draw(cx);
        let message = |cx: &mut VisualTestContext| finder.read_with(cx, |f, cx| f.message(cx));

        // Assert: With an empty query the finder says there are no recent files, and the
        // placeholder is drawn, in English.
        assert_eq!(message(cx), Some("No recent files"));
        assert!(is_drawn(
            cx,
            "text-input-placeholder:Search files by name (path:line to go to a line)".to_owned()
        ));

        // Act: Type a query that matches nothing.
        insert(&finder, cx, "zzz");
        assert_eventually_in(&finder, cx, "the list did not empty", |f| {
            f.candidates().is_empty()
        });

        // Assert: The finder says nothing matches.
        assert_eq!(message(cx), Some("No matching files"));

        // Act: Switch the screens to Japanese.
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Assert: The same state reads in Japanese.
        assert_eq!(message(cx), Some("一致するファイルがありません"));

        // Act: Empty the field.
        finder
            .read_with(cx, |f, _| f.input().clone())
            .update(cx, |input, cx| input.set_text("", cx));
        draw(cx);

        // Assert: The placeholder is in Japanese.
        assert!(is_drawn(
            cx,
            "text-input-placeholder:ファイル名で検索（path:行 で行へ移動）".to_owned()
        ));
    }
}
