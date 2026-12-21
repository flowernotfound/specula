//! Search inside the preview. The field widgets and the search logic are shared with the source
//! view.

use gpui::{Context, Window};

use super::MarkdownView;
use super::selection::{DocPoint, PieceIndex};
use ui::find_bar::{FindBar, FindHost, SearchStart};
use ui::search_options::SearchOptions;
use ui::text_input::TextInputEvent;

impl MarkdownView {
    pub(super) fn find_open(&self) -> bool {
        self.find.as_ref().is_some_and(|find| find.open)
    }

    fn single_line_selection(&self) -> Option<String> {
        let text = self.selected_text()?;
        (!text.is_empty() && !text.contains('\n')).then_some(text)
    }

    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rendered.is_none() && self.failure.is_some() {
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
        window.focus(&input.read(cx).focus_handle().clone(), cx);
        if let Some(text) = selected {
            input.update(cx, |input, cx| input.set_text(&text, cx));
        }
        input.update(cx, |input, cx| input.select_all(cx));
        if !was_open {
            self.research(None, true, cx);
        }
        cx.notify();
    }

    pub(super) fn close_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        find.open = false;
        find.discard();
        self.pending_reveal = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// `from` is the first position to make the current match (a byte in the concatenated string);
    /// with `None`, the start of the first visible block. If `jump` is true, scrolls to the current
    /// match.
    pub(super) fn research(&mut self, from: Option<usize>, jump: bool, cx: &mut Context<Self>) {
        let Some(rendered) = self.rendered.clone() else {
            return;
        };
        if !self.find_open() {
            return;
        }
        let from = from.unwrap_or_else(|| {
            rendered
                .index
                .block_start(self.list.logical_scroll_top().item_ix)
        });
        let version = self.render_version;
        let pieces = rendered.pieces.clone();
        let find = self
            .find
            .as_mut()
            .expect("the find bar was seen just before");
        let started = find.search(
            version,
            move || PieceIndex::join(&pieces),
            cx,
            move |view, matches, truncated, cx| {
                view.finish_find(version, matches, truncated, from, jump, cx)
            },
        );
        match started {
            SearchStart::Unchanged => {}
            SearchStart::Started => cx.notify(),
            SearchStart::Rejected => {
                self.pending_reveal = None;
                cx.notify();
            }
        }
    }

    pub(super) fn research_after_parse(&mut self, cx: &mut Context<Self>) {
        self.research(None, false, cx);
    }

    fn finish_find(
        &mut self,
        version: u64,
        matches: Vec<std::ops::Range<usize>>,
        truncated: bool,
        from: usize,
        jump: bool,
        cx: &mut Context<Self>,
    ) {
        if version != self.render_version {
            return;
        }
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        find.apply_results(matches, truncated, from);
        match self.current_match_point().filter(|_| jump) {
            Some(point) => self.reveal(point, cx),
            None => cx.notify(),
        }
    }

    fn current_match_point(&self) -> Option<DocPoint> {
        let start = self.find.as_ref()?.current_range()?.start;
        self.rendered.as_ref()?.index.locate(start)
    }
}

impl FindHost for MarkdownView {
    fn find_bar(&self) -> Option<&FindBar> {
        self.find.as_ref()
    }

    fn find_input_event(&mut self, event: &TextInputEvent, cx: &mut Context<Self>) {
        if !self.find_open() {
            return;
        }
        match event {
            TextInputEvent::Changed => self.research(None, true, cx),
            TextInputEvent::Submit => self.step_find(true, cx),
        }
    }

    fn toggle_find_option(&mut self, change: fn(&mut SearchOptions), cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            cx.propagate();
            return;
        };
        change(&mut find.options);
        self.research(None, true, cx);
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        if !find.step(forward) {
            return;
        }
        match self.current_match_point() {
            Some(point) => self.reveal(point, cx),
            None => cx.notify(),
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_find_bar(window, cx);
    }
}
