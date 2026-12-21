//! The search field and match tracking, overlaid on the top right of the file view and the preview.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, AppContext, ClickEvent, Context, Entity, InteractiveElement, KeyBinding, MouseButton,
    MouseDownEvent, ParentElement, Stateful, StatefulInteractiveElement, Styled, Subscription,
    Task, Window, div, px,
};
use project::{SearchError, SearchQuery};
use settings::Language;

use crate::input_frame::{InputState, input_frame};
use crate::overlay::overlay_surface;
use crate::search_options::{MAX_MATCHES, SearchOptions, option_toggles};
use crate::settings::language;
use crate::shared_actions::{
    FindPrevious, SelectAll, ToggleCaseSensitive, ToggleRegex, ToggleWholeWord,
};
use crate::text_input::{TextInput, TextInputEvent};
use crate::texts::texts_for;
use crate::theme::{Color, Theme};

pub(crate) const FIND_BAR_KEY_CONTEXT: &str = "FindBar";
pub const FIND_BAR_SELECTOR: &str = "find-bar";
pub const FIND_INPUT_FRAME_SELECTOR: &str = "find-input-frame";
const INPUT_WIDTH_PX: f32 = 200.0;
const ROW_HEIGHT_PX: f32 = 24.0;
const BUTTON_SIZE_PX: f32 = 22.0;
const FONT_SIZE_PX: f32 = 13.0;
const SMALL_FONT_SIZE_PX: f32 = 11.0;
const COUNT_WIDTH_PX: f32 = 64.0;
const OFFSET_PX: f32 = 8.0;
const OVERFLOW_SUFFIX: &str = "+";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "shift-enter",
        FindPrevious,
        Some(FIND_BAR_KEY_CONTEXT),
    )]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindState {
    Empty,
    Searching,
    Done,
    Truncated,
    InvalidRegex,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Signature {
    text: String,
    options: SearchOptions,
    content: u64,
}

pub struct FindBar {
    pub input: Entity<TextInput>,
    pub options: SearchOptions,
    pub matches: Arc<Vec<Range<usize>>>,
    pub current: Option<usize>,
    pub state: FindState,
    pub open: bool,
    task: Option<Task<()>>,
    cancel: Arc<AtomicBool>,
    searched: Option<Signature>,
    _input_events: Subscription,
}

impl Drop for FindBar {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub trait FindHost: Sized + 'static {
    fn find_bar(&self) -> Option<&FindBar>;
    fn find_input_event(&mut self, event: &TextInputEvent, cx: &mut Context<Self>);
    fn toggle_find_option(&mut self, change: fn(&mut SearchOptions), cx: &mut Context<Self>);
    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>);
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchStart {
    /// Nothing was searched because the input, toggles, and content are the same as last time.
    Unchanged,
    Started,
    /// Nothing was searched because the search string is empty or the regular expression is
    /// invalid.
    Rejected,
}

impl FindBar {
    pub fn new<V: FindHost>(cx: &mut Context<V>) -> FindBar {
        let input = cx.new(|cx| {
            TextInput::new(
                |language| texts_for(language).find_placeholder,
                FONT_SIZE_PX,
                6.0,
                cx,
            )
        });
        let input_events = cx.subscribe(&input, |view: &mut V, _, event: &TextInputEvent, cx| {
            view.find_input_event(event, cx)
        });
        FindBar {
            input,
            options: SearchOptions::default(),
            matches: Arc::new(Vec::new()),
            current: None,
            state: FindState::Empty,
            open: false,
            task: None,
            cancel: Arc::new(AtomicBool::new(false)),
            searched: None,
            _input_events: input_events,
        }
    }

    pub fn discard(&mut self) {
        self.stop();
        self.clear_matches();
        self.state = FindState::Empty;
        self.searched = None;
    }

    /// Skips the search when the field text, toggles, and `content` (the version of the searched
    /// text) match the last search. Otherwise builds `haystack` in the background, searches, and
    /// calls `finish` when done.
    pub fn search<V: FindHost>(
        &mut self,
        content: u64,
        haystack: impl FnOnce() -> String + Send + 'static,
        cx: &mut Context<V>,
        finish: impl FnOnce(&mut V, Vec<Range<usize>>, bool, &mut Context<V>) + 'static,
    ) -> SearchStart {
        let signature = Signature {
            text: self.input.read(cx).text().to_owned(),
            options: self.options,
            content,
        };
        if self.searched.as_ref() == Some(&signature) {
            return SearchStart::Unchanged;
        }
        let query = SearchQuery {
            text: signature.text.clone(),
            case_sensitive: signature.options.case_sensitive,
            whole_word: signature.options.whole_word,
            regex: signature.options.regex,
        };
        self.stop();
        self.searched = Some(signature);
        let matcher = match project::compile(&query) {
            Ok(matcher) => matcher,
            Err(error) => {
                self.clear_matches();
                self.state = match error {
                    SearchError::Empty => FindState::Empty,
                    SearchError::InvalidRegex(_) => FindState::InvalidRegex,
                };
                return SearchStart::Rejected;
            }
        };
        self.state = FindState::Searching;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let (matches, truncated) = cx
                .background_executor()
                .spawn(
                    async move { project::find_all(&haystack(), &matcher, MAX_MATCHES, &cancel) },
                )
                .await;
            this.update(cx, |view, cx| finish(view, matches, truncated, cx))
                .ok();
        }));
        SearchStart::Started
    }

    /// Takes in the finished search results. The current match is the first one at or after `from`
    /// (a byte offset in the searched text), or the first match if none.
    pub fn apply_results(&mut self, matches: Vec<Range<usize>>, truncated: bool, from: usize) {
        self.state = if truncated {
            FindState::Truncated
        } else {
            FindState::Done
        };
        let first = matches.partition_point(|range| range.start < from);
        self.current =
            (!matches.is_empty()).then_some(if first < matches.len() { first } else { 0 });
        self.matches = Arc::new(matches);
    }

    /// Moves to the next or previous match, wrapping around to the opposite end at either edge.
    /// Returns `false` when there are no matches.
    pub fn step(&mut self, forward: bool) -> bool {
        let len = self.matches.len();
        if len == 0 {
            return false;
        }
        self.current = Some(match (self.current, forward) {
            (None, true) => 0,
            (None, false) => len - 1,
            (Some(current), true) => (current + 1) % len,
            (Some(current), false) => (current + len - 1) % len,
        });
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.task = None;
    }

    pub fn clear_matches(&mut self) {
        self.matches = Arc::new(Vec::new());
        self.current = None;
    }

    /// Returns the matches overlapping `line_start..line_end` (byte offsets in the document) as
    /// positions within that range. The flag is true for the current match.
    pub fn line_matches(
        &self,
        line_start: usize,
        line_end: usize,
    ) -> impl Iterator<Item = (Range<usize>, bool)> + '_ {
        let first = self
            .matches
            .partition_point(|range| range.end <= line_start);
        self.matches[first..]
            .iter()
            .enumerate()
            .take_while(move |(_, range)| range.start < line_end)
            .map(move |(offset, range)| {
                (
                    range.start - line_start..range.end - line_start,
                    self.current == Some(first + offset),
                )
            })
    }

    pub fn current_range(&self) -> Option<Range<usize>> {
        self.matches.get(self.current?).cloned()
    }

    /// Returns "current/total"; when the search was truncated, the total gets a "+" after
    /// `MAX_MATCHES`. Returns the no-result label when there are no matches, and an empty string
    /// while searching or when empty.
    pub fn count_label(&self, language: Language) -> String {
        match (self.state, self.current) {
            (FindState::Done | FindState::Truncated, _) if self.matches.is_empty() => {
                texts_for(language).find_no_result.to_owned()
            }
            (_, Some(current)) => {
                let suffix = if self.state == FindState::Truncated {
                    OVERFLOW_SUFFIX
                } else {
                    ""
                };
                format!("{}/{}{suffix}", current + 1, self.matches.len())
            }
            _ => String::new(),
        }
    }
}

fn find_button<V: FindHost>(
    id: &'static str,
    label: &'static str,
    action: fn(&mut V, &mut Window, &mut Context<V>),
    cx: &mut Context<V>,
) -> Stateful<gpui::Div> {
    let theme = Theme::of(cx);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(BUTTON_SIZE_PX))
        .h(px(BUTTON_SIZE_PX))
        .rounded(px(theme.radius.small))
        .text_size(px(SMALL_FONT_SIZE_PX))
        .text_color(theme.text.primary)
        .child(label)
        .debug_selector(|| id.into())
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| action(this, window, cx)))
}

impl FindBar {
    pub fn render<V: FindHost>(&self, window: &Window, cx: &mut Context<V>) -> Stateful<gpui::Div> {
        let theme = *Theme::of(cx);
        let input_handle = self.input.read(cx).focus_handle().clone();
        let invalid = self.state == FindState::InvalidRegex;
        let options = self.options;
        let label_color: Color = if self.state != FindState::Searching
            && self.matches.is_empty()
            && self.state != FindState::Empty
            && !invalid
        {
            theme.status.error
        } else {
            theme.text.muted
        };
        let input_focused = self.input.read(cx).focus_handle().is_focused(window);
        let input_box = input_frame(InputState::of(invalid, input_focused), &theme)
            .debug_selector(|| FIND_INPUT_FRAME_SELECTOR.into())
            .w(px(INPUT_WIDTH_PX))
            .h(px(ROW_HEIGHT_PX))
            .flex_none()
            .child(self.input.clone());
        let [case_toggle, word_toggle, regex_toggle] = option_toggles(
            "find",
            &options,
            |this: &mut V, kind, cx| this.toggle_find_option(kind.flip(), cx),
            cx,
        );
        overlay_surface(&theme)
            .id("find-bar")
            .debug_selector(|| FIND_BAR_SELECTOR.into())
            .key_context(FIND_BAR_KEY_CONTEXT)
            .absolute()
            .top(px(OFFSET_PX))
            .right(px(OFFSET_PX * 2.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .cursor_default()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _: &MouseDownEvent, window, cx| {
                    window.focus(&input_handle, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .on_action(cx.listener(|this: &mut V, _: &SelectAll, _, cx| {
                if let Some(find) = this.find_bar() {
                    find.input.update(cx, |input, cx| input.select_all(cx));
                }
            }))
            .on_action(cx.listener(|this: &mut V, _: &ToggleCaseSensitive, _, cx| {
                this.toggle_find_option(|o| o.case_sensitive = !o.case_sensitive, cx)
            }))
            .on_action(cx.listener(|this: &mut V, _: &ToggleWholeWord, _, cx| {
                this.toggle_find_option(|o| o.whole_word = !o.whole_word, cx)
            }))
            .on_action(cx.listener(|this: &mut V, _: &ToggleRegex, _, cx| {
                this.toggle_find_option(|o| o.regex = !o.regex, cx)
            }))
            .child(input_box)
            .child(
                div()
                    .w(px(COUNT_WIDTH_PX))
                    .flex_none()
                    .px(px(4.0))
                    .text_size(px(SMALL_FONT_SIZE_PX))
                    .text_color(label_color)
                    .child(self.count_label(language(cx))),
            )
            .child(case_toggle)
            .child(word_toggle)
            .child(regex_toggle)
            .child(find_button(
                "find-previous",
                "↑",
                |this: &mut V, _, cx| this.step_find(false, cx),
                cx,
            ))
            .child(find_button(
                "find-next",
                "↓",
                |this: &mut V, _, cx| this.step_find(true, cx),
                cx,
            ))
            .child(find_button(
                "find-close",
                "×",
                |this: &mut V, window, cx| this.close_find(window, cx),
                cx,
            ))
    }
}
