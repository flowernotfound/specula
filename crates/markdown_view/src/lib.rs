//! The Markdown preview screen (block drawing, selection, search, images and diagrams).

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, CursorStyle, DispatchPhase,
    EventEmitter, FocusHandle, Hitbox, HitboxBehavior, Hsla, InteractiveElement, IntoElement,
    KeyBinding, KeyDownEvent, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, StatefulInteractiveElement,
    Styled, Subscription, Task, WeakEntity, Window, anchored, canvas, deferred, div, list, px,
};
use markdown::{Block, DiagramColors, Diagrams};

use file_view::{FileFailure, FileView};
use ui::find_bar::{FindBar, FindHost};
use ui::overlay::overlay_surface;
use ui::settings::SettingsGlobal;
use ui::shared_actions::{
    Copy, DismissFind, FindInFile, FindNext, FindPrevious, Save, SelectAll, bind_search_option_keys,
};
use ui::theme::{SELECTION_MARGIN_PX, Theme};

mod blocks;
mod diagram_image;
mod find;
mod images;
mod link;
mod piece;
mod selection;
mod sync;
mod texts;

use blocks::{CodeSpans, Decor, Mark};
use images::ImageStore;
pub use link::FileLink;
use piece::Layouts;
use selection::{DocPoint, PieceIndex, Pieces, Selection};
use texts::texts;

pub(crate) const KEY_CONTEXT: &str = "MarkdownView";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-s", Save, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-f", FindInFile, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-g", FindNext, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-g", FindPrevious, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", DismissFind, Some(KEY_CONTEXT)),
    ]);
    bind_search_option_keys(KEY_CONTEXT, cx);
}

pub const PARSE_DELAY: Duration = Duration::from_millis(100);
const LIST_OVERDRAW_PX: f32 = 600.0;
const ARROW_SCROLL_PX: f32 = 40.0;
const PAGE_OVERLAP_PX: f32 = 40.0;
const PAGE_WIDTH_PX: f32 = 900.0;
const PAGE_PADDING_PX: f32 = 32.0;
const BLOCK_GAP_PX: f32 = 16.0;
const CLICK_SLOP_PX: f32 = 3.0;
const MIN_AUTOSCROLL_PX: f32 = 4.0;
const MAX_AUTOSCROLL_PX: f32 = 40.0;
const REVEAL_ATTEMPTS: usize = 8;
const MENU_WIDTH_PX: f32 = 200.0;
const MENU_ITEM_HEIGHT_PX: f32 = 26.0;

pub enum MarkdownViewEvent {
    OpenLink(FileLink),
    /// The scroll position changed through user action. It is not emitted when moved by
    /// synchronization.
    Scrolled,
}

enum PendingSync {
    Line(f32),
    FractionInBlock {
        block: usize,
        fraction: f32,
        attempts: usize,
    },
}

impl EventEmitter<MarkdownViewEvent> for MarkdownView {}

fn notify_scrolled_after_handler_returns(list: &ListState, view: WeakEntity<MarkdownView>) {
    // GPUI's `ListState` scroll handler is called while the state is still borrowed.
    list.set_scroll_handler(move |_, _, cx| {
        let view = view.clone();
        cx.defer(move |cx| {
            view.update(cx, |view, cx| view.user_scrolled(cx)).ok();
        });
    });
}

struct Rendered {
    text: Arc<String>,
    blocks: Vec<Block>,
    diagram_colors: DiagramColors,
    image_label: &'static str,
    lines: Vec<Range<usize>>,
    code: CodeSpans,
    pieces: Arc<Pieces>,
    index: Rc<PieceIndex>,
}

impl Rendered {
    fn new(text: Arc<String>, parsed: Parsed) -> Rendered {
        Rendered {
            text,
            blocks: parsed.blocks,
            diagram_colors: parsed.diagram_colors,
            image_label: parsed.image_label,
            lines: parsed.lines,
            code: parsed.code,
            pieces: parsed.pieces,
            index: Rc::new(parsed.index),
        }
    }

    fn source(&self, block: &Block) -> &str {
        &self.text[block.source.clone()]
    }

    fn piece(&self, point: DocPoint) -> Option<&markdown::Piece> {
        self.pieces.get(point.block)?.get(point.piece)
    }

    fn link_at(&self, point: DocPoint) -> Option<&str> {
        self.piece(point)?
            .links
            .iter()
            .find(|link| link.range.contains(&point.offset))
            .map(|link| link.url.as_str())
    }
}

struct Parsed {
    blocks: Vec<Block>,
    diagram_colors: DiagramColors,
    image_label: &'static str,
    lines: Vec<Range<usize>>,
    code: CodeSpans,
    pieces: Arc<Pieces>,
    index: PieceIndex,
}

impl Parsed {
    fn parse_reusing(
        text: &str,
        diagrams: &Diagrams,
        colors: DiagramColors,
        image_label: &'static str,
    ) -> Parsed {
        Parsed::of(
            text,
            markdown::parse_reusing(text, diagrams, colors, image_label),
            colors,
            image_label,
        )
    }

    fn of(
        text: &str,
        blocks: Vec<Block>,
        diagram_colors: DiagramColors,
        image_label: &'static str,
    ) -> Parsed {
        let lines = sync::block_lines(text, blocks.iter().map(|block| block.source.clone()));
        let code = CodeSpans::of(&blocks);
        let pieces: Pieces = blocks.iter().map(|block| block.kind.pieces()).collect();
        let index = PieceIndex::new(&pieces);
        Parsed {
            blocks,
            diagram_colors,
            image_label,
            lines,
            code,
            pieces: Arc::new(pieces),
            index,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Piece,
}

struct Press {
    position: Point<Pixels>,
    last_position: Point<Pixels>,
    unit: Unit,
    /// The range of the unit (character, word, piece) that was pressed. The range selected by
    /// dragging extends from here.
    origin: (DocPoint, DocPoint),
    link: Option<String>,
    moved: bool,
}

impl Press {
    fn moved_to(&self, position: Point<Pixels>) -> bool {
        self.moved
            || (position.x - self.position.x).abs() > px(CLICK_SLOP_PX)
            || (position.y - self.position.y).abs() > px(CLICK_SLOP_PX)
    }
}

pub struct MarkdownView {
    file: WeakEntity<FileView>,
    focus_handle: FocusHandle,
    list: ListState,
    rendered: Option<Rc<Rendered>>,
    failure: Option<FileFailure>,
    requested_version: Option<u64>,
    parsing: bool,
    parse_runs: usize,
    debounce: Option<Task<()>>,
    layouts: Layouts,
    images: ImageStore,
    selection: Option<Selection>,
    caret: Option<DocPoint>,
    press: Option<Press>,
    hover_link: bool,
    menu: Option<Point<Pixels>>,
    find: Option<FindBar>,
    render_version: u64,
    pending_reveal: Option<(DocPoint, usize)>,
    pending_anchor: Option<String>,
    pending_sync: Option<PendingSync>,
    sync_writes: usize,
    _file_changes: Subscription,
    _theme_changes: Subscription,
    _language_changes: Subscription,
    _release_images: Subscription,
}

impl MarkdownView {
    pub fn new(file: &gpui::Entity<FileView>, cx: &mut Context<Self>) -> MarkdownView {
        let list = ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW_PX));
        notify_scrolled_after_handler_returns(&list, cx.weak_entity());
        let mut view = MarkdownView {
            file: file.downgrade(),
            focus_handle: cx.focus_handle(),
            list,
            rendered: None,
            failure: None,
            requested_version: None,
            parsing: false,
            parse_runs: 0,
            debounce: None,
            layouts: Layouts::default(),
            images: ImageStore::default(),
            selection: None,
            caret: None,
            press: None,
            hover_link: false,
            menu: None,
            find: None,
            render_version: 0,
            pending_reveal: None,
            pending_anchor: None,
            pending_sync: None,
            sync_writes: 0,
            _file_changes: cx.observe(file, |view, _, cx| view.file_changed(cx)),
            _theme_changes: cx.observe_global::<Theme>(|view, cx| view.theme_changed(cx)),
            _language_changes: cx
                .observe_global::<SettingsGlobal>(|view, cx| view.theme_changed(cx)),
            _release_images: cx.on_release(|view, cx| view.release_images(cx)),
        };
        view.file_changed(cx);
        view
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    fn file_changed(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file.upgrade() else {
            return;
        };
        let (failure, loaded, version) = {
            let file = file.read(cx);
            (
                file.failure().cloned(),
                file.is_loaded(),
                file.content_version(),
            )
        };
        if failure != self.failure {
            self.failure = failure;
            cx.notify();
        }
        if loaded && self.requested_version != Some(version) {
            self.schedule_parse(cx);
        }
    }

    /// Whether the parse was made with other diagram colors or another image word than the ones
    /// now in effect.
    fn parse_is_stale(&self, cx: &App) -> bool {
        self.rendered.as_ref().is_some_and(|rendered| {
            rendered.diagram_colors != Theme::of(cx).diagram()
                || rendered.image_label != texts(cx).image
        })
    }

    fn theme_changed(&mut self, cx: &mut Context<Self>) {
        if self.parse_is_stale(cx) {
            self.start_parse(cx);
        }
        cx.notify();
    }

    fn schedule_parse(&mut self, cx: &mut Context<Self>) {
        if self.rendered.is_none() {
            self.start_parse(cx);
            return;
        }
        self.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PARSE_DELAY).await;
            this.update(cx, |view, cx| view.start_parse(cx)).ok();
        }));
    }

    fn start_parse(&mut self, cx: &mut Context<Self>) {
        self.debounce = None;
        if self.parsing {
            return;
        }
        let Some(file) = self.file.upgrade() else {
            return;
        };
        let (version, text) = {
            let file = file.read(cx);
            (file.content_version(), file.text())
        };
        let Some(text) = text else {
            return;
        };
        self.requested_version = Some(version);
        self.parsing = true;
        self.parse_runs += 1;
        let text = Arc::new(text);
        let colors = Theme::of(cx).diagram();
        let image_label = texts(cx).image;
        let diagrams = self
            .rendered
            .as_ref()
            .map(|rendered| Diagrams::of(&rendered.blocks, rendered.diagram_colors))
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let source = text.clone();
            let parsed = cx
                .background_executor()
                .spawn(
                    async move { Parsed::parse_reusing(&source, &diagrams, colors, image_label) },
                )
                .await;
            this.update(cx, |view, cx| view.finish_parse(text, parsed, cx))
                .ok();
        })
        .detach();
    }

    fn finish_parse(&mut self, text: Arc<String>, parsed: Parsed, cx: &mut Context<Self>) {
        self.parsing = false;
        self.show(text, parsed);
        self.sync_images(cx);
        if let Some(PendingSync::Line(line)) = self.pending_sync.take() {
            self.sync_to_top_line(line, cx);
        }
        if let Some(anchor) = self.pending_anchor.take() {
            self.jump_to_anchor(&anchor, cx);
        }
        self.research_after_parse(cx);
        cx.notify();
        let current = self
            .file
            .upgrade()
            .map(|file| file.read(cx).content_version());
        if self.parse_is_stale(cx) || (current.is_some() && current != self.requested_version) {
            self.schedule_parse(cx);
        }
    }

    fn show(&mut self, text: Arc<String>, parsed: Parsed) {
        let new = Rendered::new(text, parsed);
        let (prefix, suffix, old_len) = match &self.rendered {
            Some(old) => {
                let (prefix, suffix) = unchanged_edges(old, &new);
                (prefix, suffix, old.blocks.len())
            }
            None => (0, 0, 0),
        };
        self.list
            .splice(prefix..old_len - suffix, new.blocks.len() - prefix - suffix);
        let shift =
            |selection: Selection| selection.after_edit(prefix, suffix, old_len, new.blocks.len());
        self.selection = self.selection.and_then(shift);
        self.press = self.press.take().and_then(|mut press| {
            let origin = shift(Selection {
                anchor: press.origin.0,
                head: press.origin.1,
            })?;
            press.origin = (origin.anchor, origin.head);
            Some(press)
        });
        self.hover_link = false;
        self.caret = None;
        self.menu = None;
        self.pending_reveal = None;
        self.render_version += 1;
        if let Some(find) = self.find.as_mut() {
            find.discard();
        }
        self.rendered = Some(Rc::new(new));
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.file.upgrade() {
            file.update(cx, |file, cx| file.save_with_report(window, cx));
        }
    }

    fn scroll(&self, distance: Pixels) -> bool {
        self.list.scroll_by(distance);
        true
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt {
            return;
        }
        let page = (self.list.viewport_bounds().size.height - px(PAGE_OVERLAP_PX)).max(px(0.0));
        let handled = match (keystroke.key.as_str(), modifiers.platform, modifiers.shift) {
            ("up", false, _) => self.scroll(px(-ARROW_SCROLL_PX)),
            ("down", false, _) => self.scroll(px(ARROW_SCROLL_PX)),
            ("pageup", false, _) | ("space", false, true) => self.scroll(-page),
            ("pagedown", false, _) | ("space", false, false) => self.scroll(page),
            ("home", false, _) | ("up", true, _) => {
                self.list.scroll_to(ListOffset::default());
                true
            }
            ("end", false, _) | ("down", true, _) => {
                self.list.scroll_to_end();
                true
            }
            _ => false,
        };
        if handled {
            self.user_scrolled(cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn user_scrolled(&mut self, cx: &mut Context<Self>) {
        self.pending_sync = None;
        cx.emit(MarkdownViewEvent::Scrolled);
    }

    /// Scrolls to match the top source line (fractional, 0-based). Does not emit `Scrolled`.
    /// If parsing has not finished, it matches after it finishes.
    pub fn sync_to_top_line(&mut self, line: f32, cx: &mut Context<Self>) {
        self.sync_writes += 1;
        let Some(rendered) = &self.rendered else {
            self.pending_sync = Some(PendingSync::Line(line));
            return;
        };
        let point = sync::point_of_line(&rendered.lines, line);
        self.list.scroll_to(ListOffset {
            item_ix: point.block,
            offset_in_item: px(0.0),
        });
        self.pending_sync = (point.fraction > 0.0).then_some(PendingSync::FractionInBlock {
            block: point.block,
            fraction: point.fraction,
            attempts: 0,
        });
        cx.notify();
    }

    /// The source line (fractional, 0-based) that the top block and ratio of the preview point to.
    pub fn top_line(&self) -> Option<f32> {
        let rendered = self.rendered.as_ref()?;
        let top = self.list.logical_scroll_top();
        let fraction = self
            .list
            .bounds_for_item(top.item_ix)
            .map_or(0.0, |bounds| top.offset_in_item / bounds.size.height);
        let point = sync::SyncPoint {
            block: top.item_ix,
            fraction: if fraction.is_finite() { fraction } else { 0.0 },
        };
        Some(sync::line_of_point(&rendered.lines, point))
    }

    /// The source line (fractional, 0-based) to save for the top of the preview: the one of a
    /// scroll that is still pending, or else the one at the top now. `None` when no file has been
    /// read and no line has been asked for.
    pub fn line_to_save(&self) -> Option<f32> {
        match (&self.pending_sync, &self.rendered) {
            (Some(PendingSync::Line(line)), _) => Some(*line),
            (
                Some(PendingSync::FractionInBlock {
                    block, fraction, ..
                }),
                Some(rendered),
            ) => Some(sync::line_of_point(
                &rendered.lines,
                sync::SyncPoint {
                    block: *block,
                    fraction: *fraction,
                },
            )),
            _ => self.top_line(),
        }
    }

    fn apply_fraction_after_block_is_measured(&mut self, cx: &mut Context<Self>) {
        let Some(PendingSync::FractionInBlock {
            block,
            fraction,
            attempts,
        }) = self.pending_sync
        else {
            return;
        };
        match self.list.bounds_for_item(block) {
            Some(bounds) => {
                self.list.scroll_to(ListOffset {
                    item_ix: block,
                    offset_in_item: bounds.size.height * fraction,
                });
                self.pending_sync = None;
            }
            None if attempts < REVEAL_ATTEMPTS => {
                self.pending_sync = Some(PendingSync::FractionInBlock {
                    block,
                    fraction,
                    attempts: attempts + 1,
                });
            }
            None => self.pending_sync = None,
        }
        cx.notify();
    }

    fn selection_range(&self) -> Option<(DocPoint, DocPoint)> {
        self.selection
            .filter(|selection| !selection.is_empty())
            .map(|selection| selection.range())
    }

    fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection_range()?;
        Some(selection::selected_text(
            &self.rendered.as_ref()?.pieces,
            start,
            end,
        ))
    }

    fn selected_markdown(&self) -> Option<String> {
        let rendered = self.rendered.as_ref()?;
        let blocks = self.selection.filter(|s| !s.is_empty())?.blocks();
        let first = rendered.blocks.get(blocks.start)?;
        let last = rendered.blocks.get(blocks.end - 1)?;
        Some(rendered.text[first.source.start..last.source.end].to_owned())
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn copy_as_markdown(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_markdown() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let Some(rendered) = &self.rendered else {
            return;
        };
        let (Some(anchor), Some(head)) = (
            selection::first_point(&rendered.pieces),
            selection::last_point(&rendered.pieces),
        ) else {
            return;
        };
        self.selection = Some(Selection { anchor, head });
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        } else if self.find_open() {
            self.close_find(window, cx);
        } else if self.selection.take().is_some() {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    fn unit_range(&self, point: DocPoint, unit: Unit) -> (DocPoint, DocPoint) {
        let Some(piece) = self.rendered.as_ref().and_then(|r| r.piece(point)) else {
            return (point, point);
        };
        let range = match unit {
            Unit::Char => point.offset..point.offset,
            Unit::Word => selection::word_range(&piece.text, point.offset),
            Unit::Piece => 0..piece.text.len(),
        };
        (
            DocPoint {
                offset: range.start,
                ..point
            },
            DocPoint {
                offset: range.end,
                ..point
            },
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.menu = None;
        let Some(hit) = self.layouts.hit(event.position) else {
            return;
        };
        let point = hit.point;
        let extend = event.modifiers.shift && event.click_count == 1;
        let unit = match event.click_count {
            1 => Unit::Char,
            2 => Unit::Word,
            _ => Unit::Piece,
        };
        let origin = if extend {
            let anchor = self
                .selection
                .map(|selection| selection.anchor)
                .or(self.caret)
                .unwrap_or(point);
            (anchor, anchor)
        } else {
            self.unit_range(point, unit)
        };
        let link = (unit == Unit::Char && !extend && hit.inside)
            .then(|| {
                let rendered = self.rendered.as_ref()?;
                rendered.link_at(point).map(str::to_owned)
            })
            .flatten();
        self.selection = match (extend, unit) {
            (true, _) => Some(Selection {
                anchor: origin.0,
                head: point,
            }),
            (false, Unit::Char) => None,
            (false, _) => Some(Selection {
                anchor: origin.0,
                head: origin.1,
            }),
        };
        if unit == Unit::Char && !extend {
            self.caret = Some(point);
        }
        self.press = Some(Press {
            position: event.position,
            last_position: event.position,
            unit: if extend { Unit::Char } else { unit },
            origin,
            link,
            moved: false,
        });
        cx.notify();
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let dragging = event.pressed_button == Some(MouseButton::Left);
        if !dragging && self.press.take().is_some() {
            cx.notify();
        }
        let Some(press) = self.press.as_mut() else {
            let hovering = self
                .layouts
                .hit(event.position)
                .filter(|hit| hit.inside)
                .and_then(|hit| self.rendered.as_ref()?.link_at(hit.point).map(|_| ()))
                .is_some();
            if hovering != self.hover_link {
                self.hover_link = hovering;
                cx.notify();
            }
            return;
        };
        let moved = press.moved_to(event.position);
        press.moved = moved;
        press.last_position = event.position;
        if moved {
            self.extend_selection_to(event.position, cx);
        }
    }

    fn extend_selection_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.autoscroll(position, cx);
        let Some(hit) = self.layouts.hit(position) else {
            return;
        };
        let Some((unit, origin)) = self.press.as_ref().map(|press| (press.unit, press.origin))
        else {
            return;
        };
        let (start, end) = self.unit_range(hit.point, unit);
        self.selection = Some(if hit.point < origin.0 {
            Selection {
                anchor: origin.1,
                head: start,
            }
        } else {
            Selection {
                anchor: origin.0,
                head: end,
            }
        });
        cx.notify();
    }

    fn autoscroll(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let viewport = self.list.viewport_bounds();
        let clamp = |distance: Pixels| distance.clamp(px(MIN_AUTOSCROLL_PX), px(MAX_AUTOSCROLL_PX));
        if position.y < viewport.top() {
            self.list.scroll_by(-clamp(viewport.top() - position.y));
        } else if position.y > viewport.bottom() {
            self.list.scroll_by(clamp(position.y - viewport.bottom()));
        } else {
            return;
        }
        self.user_scrolled(cx);
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(press) = self.press.take() else {
            return;
        };
        let clicked = !press.moved_to(event.position);
        if let Some(link) = press.link.filter(|_| clicked) {
            self.open_link(&link, cx);
        }
        cx.notify();
    }

    fn open_link(&mut self, link: &str, cx: &mut Context<Self>) {
        let Some(directory) = self
            .file
            .upgrade()
            .and_then(|file| file.read(cx).path().parent().map(Path::to_path_buf))
        else {
            return;
        };
        match link::resolve(link, &directory) {
            link::Action::Url(url) => cx.open_url(&url),
            link::Action::Anchor(anchor) => self.jump_to_anchor(&anchor, cx),
            link::Action::Open(link) => cx.emit(MarkdownViewEvent::OpenLink(link)),
            link::Action::Ignore => {}
        }
    }

    fn jump_to_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        let Some(rendered) = &self.rendered else {
            return;
        };
        if let Some(block) = markdown::top_level_block_of(&rendered.blocks, anchor) {
            self.list.scroll_to(ListOffset {
                item_ix: block,
                offset_in_item: px(0.0),
            });
            self.user_scrolled(cx);
        }
    }

    /// When parsing first finishes after opening, jumps to the heading with that name. If already
    /// parsed, jumps immediately.
    pub fn show_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        if self.rendered.is_some() {
            self.jump_to_anchor(anchor, cx);
            cx.notify();
        } else {
            self.pending_anchor = Some(anchor.to_owned());
        }
    }

    fn open_menu(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.menu = Some(event.position);
        cx.notify();
    }

    fn render_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let theme = *Theme::of(cx);
        let has_selection = self.selection_range().is_some();
        let texts = texts(cx);
        let item = |id: &'static str,
                    label: &'static str,
                    enabled: bool,
                    action: fn(&mut MarkdownView, &mut Context<MarkdownView>)| {
            div()
                .id(id)
                .debug_selector(|| id.into())
                .h(px(MENU_ITEM_HEIGHT_PX))
                .px(px(SELECTION_MARGIN_PX))
                .when(enabled, |element| {
                    element.cursor_pointer().on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.menu = None;
                            action(this, cx);
                            cx.notify();
                        },
                    ))
                })
                .child(
                    div()
                        .debug_selector(move || format!("{id}-label:{label}"))
                        .size_full()
                        .px(px(6.0))
                        .rounded(px(theme.radius.medium))
                        .flex()
                        .items_center()
                        .text_size(px(13.0))
                        .text_color(if enabled {
                            theme.text.primary
                        } else {
                            theme.text.faint
                        })
                        .when(enabled, |content| {
                            content.hover(|style| style.bg(theme.selection.row))
                        })
                        .child(label),
                )
        };
        deferred(
            anchored()
                .position(position)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    overlay_surface(&theme)
                        .id("markdown-menu")
                        .debug_selector(|| "markdown-menu".into())
                        .w(px(MENU_WIDTH_PX))
                        .cursor_default()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(item(
                            "markdown-menu-copy",
                            texts.copy,
                            has_selection,
                            |this, cx| this.copy(cx),
                        ))
                        .child(item(
                            "markdown-menu-copy-markdown",
                            texts.copy_as_markdown,
                            has_selection,
                            |this, cx| this.copy_as_markdown(cx),
                        ))
                        .child(item(
                            "markdown-menu-select-all",
                            texts.select_all,
                            true,
                            |this, cx| this.select_all(cx),
                        )),
                ),
        )
        .into_any_element()
    }

    /// Called after drawing. If the drag continues beyond the edge of the pane, it extends the
    /// selection, and if the search match is not within the visible vertical position, it adds
    /// scrolling. Returns `true` if the next frame is needed too.
    fn after_paint(&mut self, cx: &mut Context<Self>) -> bool {
        let viewport = self.list.viewport_bounds();
        if viewport.size.height <= px(0.0) {
            return false;
        }
        let dragging_outside = self.press.as_ref().is_some_and(|press| {
            press.moved
                && (press.last_position.y < viewport.top()
                    || press.last_position.y > viewport.bottom())
        });
        if dragging_outside {
            let position = self
                .press
                .as_ref()
                .expect("the press was seen just before")
                .last_position;
            self.extend_selection_to(position, cx);
            return true;
        }
        self.apply_fraction_after_block_is_measured(cx);
        self.reveal_after_paint(viewport, cx);
        false
    }

    fn reveal_after_paint(&mut self, viewport: Bounds<Pixels>, cx: &mut Context<Self>) {
        let Some((point, attempts)) = self.pending_reveal else {
            return;
        };
        let Some(layout) = self.layouts.get(point.block, point.piece) else {
            self.pending_reveal = (attempts < REVEAL_ATTEMPTS).then_some((point, attempts + 1));
            cx.notify();
            return;
        };
        self.pending_reveal = None;
        let Some(position) = layout.position_for_index(point.offset) else {
            return;
        };
        let line_height = layout.line_height();
        if position.y < viewport.top() || position.y + line_height > viewport.bottom() {
            let wanted = viewport.top() + viewport.size.height / 3.0;
            self.list.scroll_by(position.y - wanted);
            self.user_scrolled(cx);
            cx.notify();
        }
    }

    /// If the block containing the match is not visible, brings it to the top edge, and reserves
    /// the vertical adjustment after drawing.
    fn reveal(&mut self, point: DocPoint, cx: &mut Context<Self>) {
        let viewport = self.list.viewport_bounds();
        let visible = self
            .list
            .bounds_for_item(point.block)
            .is_some_and(|bounds| {
                bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()
            });
        if !visible {
            self.list.scroll_to(ListOffset {
                item_ix: point.block,
                offset_in_item: px(0.0),
            });
            self.user_scrolled(cx);
        }
        self.pending_reveal = Some((point, 0));
        cx.notify();
    }

    fn marks_for(&self, theme: &Theme) -> impl Fn(usize, usize, usize) -> Vec<Mark> + use<> {
        let selection = self.selection_range();
        let (matches, current) = match self.find.as_ref().filter(|find| find.open) {
            Some(find) => (Some(find.matches.clone()), find.current),
            None => (None, None),
        };
        let index = self
            .rendered
            .as_ref()
            .map(|rendered| rendered.index.clone());
        let status = theme.status;
        let selection_color = Hsla::from(theme.selection.text);
        move |block, piece, len| {
            let mut marks = Vec::new();
            if let (Some(matches), Some(index)) = (&matches, &index) {
                let start = index.start_of(block, piece);
                let first = matches.partition_point(|range| range.end <= start);
                for (offset, range) in matches[first..]
                    .iter()
                    .enumerate()
                    .take_while(|(_, range)| range.start < start + len)
                {
                    if let Some(range) = index.within_piece(range, block, piece, len) {
                        marks.push(Mark {
                            range,
                            background: Hsla::from(if current == Some(first + offset) {
                                status.find_current
                            } else {
                                status.find_match
                            }),
                        });
                    }
                }
            }
            if let Some(range) = selection
                .and_then(|selection| selection::range_in_piece(selection, block, piece, len))
            {
                marks.push(Mark {
                    range,
                    background: selection_color,
                });
            }
            marks
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sync_writes(&self) -> usize {
        self.sync_writes
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn link_spot(&self, index: usize) -> Option<Point<Pixels>> {
        let link = self
            .rendered
            .as_ref()?
            .pieces
            .first()?
            .first()?
            .links
            .get(index)?;
        let layout = self.layouts.get(0, 0)?;
        let at = layout.position_for_index(link.range.start)?;
        Some(Point {
            x: at.x + px(1.0),
            y: at.y + layout.line_height() / 2.0,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn block_sources(&self) -> Vec<String> {
        self.rendered.as_ref().map_or_else(Vec::new, |rendered| {
            rendered
                .blocks
                .iter()
                .map(|block| rendered.source(block).to_owned())
                .collect()
        })
    }

    #[cfg(test)]
    pub(crate) fn shown_failure(&self) -> Option<&FileFailure> {
        self.failure.as_ref()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn list_state(&self) -> ListState {
        self.list.clone()
    }

    #[cfg(test)]
    pub(crate) fn parse_runs(&self) -> usize {
        self.parse_runs
    }

    #[cfg(test)]
    pub(crate) fn has_scheduled_parse(&self) -> bool {
        self.debounce.is_some()
    }

    #[cfg(test)]
    pub(crate) fn rendered_id(&self) -> Option<*const ()> {
        self.rendered
            .as_ref()
            .map(|rendered| Rc::as_ptr(rendered).cast())
    }

    #[cfg(test)]
    pub(crate) fn highlighted_code_count(&self) -> usize {
        self.rendered
            .as_ref()
            .map_or(0, |rendered| rendered.code.len())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_find_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| input.set_text(text, cx));
        }
    }

    #[cfg(test)]
    pub(crate) fn find_is_open(&self) -> bool {
        self.find_open()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn find_count_label(&self, cx: &App) -> Option<String> {
        self.find
            .as_ref()
            .map(|find| find.count_label(ui::settings::language(cx)))
    }
}

fn unchanged_edges(old: &Rendered, new: &Rendered) -> (usize, usize) {
    let same =
        |old_block: &Block, new_block: &Block| old.source(old_block) == new.source(new_block);
    let shared = old.blocks.len().min(new.blocks.len());
    let prefix = old
        .blocks
        .iter()
        .zip(&new.blocks)
        .take_while(|(old_block, new_block)| same(old_block, new_block))
        .count();
    let suffix = old
        .blocks
        .iter()
        .rev()
        .zip(new.blocks.iter().rev())
        .take(shared - prefix)
        .take_while(|(old_block, new_block)| same(old_block, new_block))
        .count();
    (prefix, suffix)
}

impl Render for MarkdownView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.layouts.clear();
        let theme = *Theme::of(cx);
        let root = div()
            .size_full()
            .relative()
            .debug_selector(|| "markdown-view".into())
            .bg(theme.surface.base)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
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
            .on_action(cx.listener(|this, _: &DismissFind, window, cx| this.dismiss(window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key(event, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.mouse_down(event, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(event, window, cx)
                }),
            );
        if let Some(failure) = &self.failure {
            return root
                .p_4()
                .text_color(theme.text.muted)
                .child(failure.message(cx));
        }
        let Some(rendered) = self.rendered.clone() else {
            return root;
        };
        let last = rendered.blocks.len().saturating_sub(1);
        let layouts = self.layouts.clone();
        let texts = texts(cx);
        let marks = self.marks_for(&theme);
        let view = cx.entity();
        let images = self.images.view({
            let view = view.downgrade();
            Rc::new(move |link: &str, cx: &mut gpui::App| {
                view.update(cx, |view, cx| view.open_link(link, cx)).ok();
            })
        });
        let find_bar = self
            .find
            .as_ref()
            .filter(|find| find.open)
            .map(|find| find.render(window, cx));
        let menu = self.menu.map(|position| self.render_menu(position, cx));
        let hover_link = self.hover_link;
        // In GPUI, the cursor shape that was requested last wins.
        root.child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |_, hitbox: Hitbox, window, _| {
                    let cursor = if hover_link {
                        CursorStyle::PointingHand
                    } else {
                        CursorStyle::IBeam
                    };
                    window.set_cursor_style(cursor, &hitbox);
                },
            )
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full(),
        )
        .child(
            list(self.list.clone(), move |index, window, cx| {
                images.measure(&rendered.blocks[index].kind, window, cx);
                let marks_in_block =
                    |piece: usize, len: usize, _runs: &[gpui::TextRun]| marks(index, piece, len);
                let decor = Decor::new(index, &marks_in_block, &layouts, &images, texts);
                let block =
                    blocks::block(&theme, &rendered.blocks[index].kind, &rendered.code, &decor);
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(PAGE_WIDTH_PX + 2.0 * PAGE_PADDING_PX))
                            .px(px(PAGE_PADDING_PX))
                            .pt(px(if index == 0 { PAGE_PADDING_PX } else { 0.0 }))
                            .pb(px(if index == last {
                                PAGE_PADDING_PX
                            } else {
                                BLOCK_GAP_PX
                            }))
                            .child(block),
                    )
                    .into_any_element()
            })
            .size_full(),
        )
        .child(
            canvas(
                |bounds, _, _| bounds,
                move |_, bounds, window, cx| {
                    if view.update(cx, |view, cx| view.after_paint(cx)) {
                        window.request_animation_frame();
                    }
                    let moves = view.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            moves.update(cx, |view, cx| {
                                if bounds.contains(&event.position) || view.press.is_some() {
                                    view.mouse_moved(event, cx)
                                }
                            });
                        }
                    });
                    let ups = view.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            ups.update(cx, |view, cx| view.mouse_up(event, cx));
                        }
                    });
                },
            )
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full(),
        )
        .children(find_bar)
        .children(menu)
    }
}

#[cfg(test)]
mod images_tests;
#[cfg(test)]
mod interact_tests;
#[cfg(test)]
mod measure_tests;
#[cfg(test)]
mod mermaid_tests;
#[cfg(test)]
mod test_parse;
#[cfg(test)]
pub(crate) use test_parse::parse_for_test;
#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, size};
    use tempfile::TempDir;

    use super::*;
    use ui::test_support::{assert_eventually, draw};

    struct Harness {
        file: Entity<FileView>,
        markdown: Entity<MarkdownView>,
        with_source: bool,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            if self.with_source {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().h(px(100.0)).child(self.file.clone()))
                    .child(div().flex_1().child(self.markdown.clone()))
                    .into_any_element()
            } else {
                self.markdown.clone().into_any_element()
            }
        }
    }

    pub(super) struct Opened {
        pub(super) dir: TempDir,
        pub(super) file: Entity<FileView>,
        pub(super) markdown: Entity<MarkdownView>,
    }

    impl Opened {
        pub(super) fn path(&self) -> PathBuf {
            self.dir.path().join("note.md")
        }
    }

    pub(super) fn bind_all_keys(cx: &mut App) {
        ui::shared_actions::bind_keys(cx);
        ui::text_input::bind_keys(cx);
        ui::find_bar::bind_keys(cx);
        bind_keys(cx);
    }

    pub(super) fn sources(opened: &Opened, cx: &VisualTestContext) -> Vec<String> {
        opened
            .markdown
            .read_with(cx, |view, _| view.block_sources())
    }

    pub(super) fn open<'a>(
        cx: &'a mut TestAppContext,
        content: &str,
    ) -> (Opened, &'a mut VisualTestContext) {
        open_with(cx, content, false)
    }

    fn open_with<'a>(
        cx: &'a mut TestAppContext,
        content: &str,
        with_source: bool,
    ) -> (Opened, &'a mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, content).unwrap();
        cx.executor().allow_parking();
        cx.update(ui::test_support::install_defaults);
        cx.update(bind_all_keys);
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let file = cx.new(|cx| FileView::new(path, window, cx));
            let markdown = cx.new(|cx| MarkdownView::new(&file, cx));
            Harness {
                file,
                markdown,
                with_source,
            }
        });
        let (file, markdown) = harness.read_with(cx, |harness, _| {
            (harness.file.clone(), harness.markdown.clone())
        });
        cx.simulate_resize(size(px(1000.0), px(600.0)));
        let opened = Opened {
            dir,
            file,
            markdown,
        };
        assert_eventually(cx, "the preview did not appear", |cx| {
            !sources(&opened, cx).is_empty()
        });
        let focus_handle = if with_source {
            opened
                .file
                .read_with(cx, |file, _| file.focus_handle().clone())
        } else {
            opened
                .markdown
                .read_with(cx, |view, _| view.focus_handle().clone())
        };
        cx.update(|window, cx| window.focus(&focus_handle, cx));
        draw(cx);
        (opened, cx)
    }

    pub(super) fn rewrite(opened: &Opened, cx: &mut VisualTestContext, content: &str) {
        fs::write(opened.path(), content).unwrap();
        opened.file.update(cx, |file, cx| file.reload(cx));
        let expected = content.to_owned();
        assert_eventually(cx, "the file reload did not finish", |cx| {
            opened.file.read_with(cx, |file, _| file.text()) == Some(expected.clone())
        });
    }

    fn paragraphs(count: usize) -> String {
        (0..count)
            .map(|index| format!("paragraph {index}\n\n"))
            .collect()
    }

    // Summary: When a file is rewritten from outside, the blocks stay as before until the wait time
    // and are renewed after the wait time.
    #[gpui::test]
    fn external_rewrite_updates_blocks_after_the_delay(cx: &mut TestAppContext) {
        // Arrange: Open a file with a heading and a paragraph.
        let (opened, cx) = open(cx, "# old\n\nfirst\n");
        assert_eq!(sources(&opened, cx), ["# old\n", "first\n"]);

        // Act: Rewrite from outside to make it reload, and advance up to just before the wait time.
        rewrite(&opened, cx, "# new\n\nfirst\n\nsecond\n");
        cx.executor().advance_clock(PARSE_DELAY / 2);
        cx.run_until_parked();

        // Assert: The blocks are still the previous ones.
        assert_eq!(sources(&opened, cx), ["# old\n", "first\n"]);

        // Act: Advance until the wait time has passed.
        cx.executor().advance_clock(PARSE_DELAY);

        // Assert: The sequence of blocks is the new one.
        assert_eventually(cx, "the preview was not refreshed", |cx| {
            sources(&opened, cx) == ["# new\n", "first\n", "second\n"]
        });
    }

    // Summary: While rewrites continue, parsing does not happen until the wait time has passed
    // since the last rewrite.
    #[gpui::test]
    fn rapid_rewrites_are_parsed_once_after_the_last_one(cx: &mut TestAppContext) {
        // Arrange: Open a file with one paragraph.
        let (opened, cx) = open(cx, "a\n");

        // Act: Rewrite twice in a row, just before the wait time.
        rewrite(&opened, cx, "b\n");
        cx.executor().advance_clock(PARSE_DELAY * 3 / 4);
        rewrite(&opened, cx, "c\n");
        cx.executor().advance_clock(PARSE_DELAY * 3 / 4);
        cx.run_until_parked();

        // Assert: Even after the wait time has passed since the first rewrite, it is still as
        // before.
        assert_eq!(sources(&opened, cx), ["a\n"]);

        // Act: Advance until the wait time has passed since the last rewrite.
        cx.executor().advance_clock(PARSE_DELAY / 2);

        // Assert: It becomes the last content.
        assert_eventually(cx, "the preview was not refreshed", |cx| {
            sources(&opened, cx) == ["c\n"]
        });
    }

    // Summary: Even when the file changes during parsing, after parsing finishes it is reparsed
    // exactly once to the last content.
    #[gpui::test]
    fn change_during_a_parse_is_caught_up_once(cx: &mut TestAppContext) {
        // Arrange: Open with a source, type "b", and start that parse.
        let (opened, cx) = open_with(cx, "a\n", true);
        cx.simulate_keystrokes("b");
        let runs = opened.markdown.read_with(cx, |view, _| view.parse_runs());
        opened.markdown.update(cx, |view, cx| view.start_parse(cx));

        // Act: Type "c" before parsing finishes, try to start parsing as if the wait time had
        // passed, and let the parse finish.
        cx.simulate_keystrokes("c");
        opened.markdown.update(cx, |view, cx| view.start_parse(cx));
        cx.run_until_parked();
        cx.executor().advance_clock(PARSE_DELAY);
        let expected = opened.file.read_with(cx, |file, _| file.text()).unwrap();

        // Assert: The blocks are of the last content, and parsing happened twice (the one that
        // started and the redo).
        assert_eq!(expected, "bca\n");
        assert_eventually(
            cx,
            "the preview did not catch up with the last content",
            |cx| sources(&opened, cx) == [expected.clone()],
        );
        assert_eq!(
            opened.markdown.read_with(cx, |view, _| view.parse_runs()),
            runs + 2
        );
    }

    // Summary: When parsing finishes, the next parse is reserved if the file advanced meanwhile,
    // and not reserved if it did not.
    #[gpui::test]
    fn finishing_a_parse_schedules_another_only_if_the_file_moved_on(cx: &mut TestAppContext) {
        // Arrange: Open with a source and type "b" (the file's version advances beyond the parsed
        // version).
        let (opened, cx) = open_with(cx, "a\n", true);
        cx.simulate_keystrokes("b");
        let finish = |cx: &mut VisualTestContext, caught_up: bool| {
            opened.markdown.update(cx, |view, cx| {
                if caught_up {
                    let version = view.file.upgrade().unwrap().read(cx).content_version();
                    view.requested_version = Some(version);
                }
                view.debounce = None;
                view.parsing = true;
                let text = Arc::new("a\n".to_owned());
                let parsed = Parsed::parse(&text);
                view.finish_parse(text, parsed, cx);
                view.has_scheduled_parse()
            })
        };

        // Act & Assert: It is reserved when the file has advanced.
        assert!(finish(cx, false));

        // Act & Assert: It is not reserved when the parsed version has caught up with the file's
        // version.
        assert!(!finish(cx, true));
    }

    // Summary: While parsing, the next parse is not started.
    #[gpui::test]
    fn no_second_parse_starts_while_parsing(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (opened, cx) = open(cx, "a\n");
        let runs = opened.markdown.read_with(cx, |view, _| view.parse_runs());

        // Act: Start parsing, and try to start again before it finishes.
        opened.markdown.update(cx, |view, cx| {
            view.start_parse(cx);
            view.start_parse(cx);
        });
        cx.run_until_parked();

        // Assert: Parsing increases only once.
        assert_eq!(
            opened.markdown.read_with(cx, |view, _| view.parse_runs()),
            runs + 1
        );
    }

    // Summary: On a notification where the file content did not change, it does not reparse and
    // does not replace the result.
    #[gpui::test]
    fn notification_without_a_change_does_not_parse_again(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (opened, cx) = open(cx, "a\n");
        let (runs, rendered) = opened
            .markdown
            .read_with(cx, |view, _| (view.parse_runs(), view.rendered_id()));

        // Act: Emit only the `FileView` notification without changing the content, and advance
        // longer than the wait time.
        opened.file.update(cx, |_, cx| cx.notify());
        cx.executor().advance_clock(PARSE_DELAY * 2);
        cx.run_until_parked();

        // Assert: Neither the parse count nor the displayed result changes.
        assert_eq!(
            opened
                .markdown
                .read_with(cx, |view, _| (view.parse_runs(), view.rendered_id())),
            (runs, rendered)
        );
    }

    // Summary: Whether blocks before the viewed block increase or decrease, the viewed block stays
    // at the same position.
    #[gpui::test]
    fn viewed_block_stays_when_earlier_blocks_are_added_or_removed(cx: &mut TestAppContext) {
        // Arrange: Open a file with 100 paragraphs and scroll to inside paragraph number 50 (at
        // 10px).
        let (opened, cx) = open(cx, &paragraphs(100));
        let list = opened.markdown.read_with(cx, |view, _| view.list_state());
        list.scroll_to(ListOffset {
            item_ix: 50,
            offset_in_item: px(10.0),
        });
        draw(cx);
        assert_eq!(list.logical_scroll_top().item_ix, 50);

        // Act: Add three paragraphs before it and rewrite.
        rewrite(
            &opened,
            cx,
            &format!("added 1\n\nadded 2\n\nadded 3\n\n{}", paragraphs(100)),
        );
        cx.executor().advance_clock(PARSE_DELAY);
        assert_eventually(cx, "the preview was not refreshed", |cx| {
            sources(&opened, cx).len() == 103
        });

        // Assert: It points at the same position in the same block (whose number became three
        // higher).
        let top = list.logical_scroll_top();
        assert_eq!(top.item_ix, 53);
        assert_eq!(top.offset_in_item, px(10.0));
        assert_eq!(sources(&opened, cx)[top.item_ix], "paragraph 50\n");
        draw(cx);

        // Act: Delete the first five blocks and rewrite.
        rewrite(
            &opened,
            cx,
            &paragraphs(100).replacen(
                "paragraph 0\n\nparagraph 1\n\nparagraph 2\n\nparagraph 3\n\nparagraph 4\n\n",
                "",
                1,
            ),
        );
        cx.executor().advance_clock(PARSE_DELAY);
        assert_eventually(cx, "the preview was not refreshed", |cx| {
            sources(&opened, cx).len() == 95
        });

        // Assert: It points at the same position in the same block (whose number became five
        // lower).
        let top = list.logical_scroll_top();
        assert_eq!(top.item_ix, 45);
        assert_eq!(top.offset_in_item, px(10.0));
        assert_eq!(sources(&opened, cx)[top.item_ix], "paragraph 50\n");
        assert_eq!(list.item_count(), 95);
        draw(cx);
    }

    // Summary: When blocks are added right before the viewed block, the viewed block stays at the
    // same position.
    #[gpui::test]
    fn viewed_block_stays_when_blocks_are_added_right_before_it(cx: &mut TestAppContext) {
        // Arrange: Open a file with 100 paragraphs and scroll to inside paragraph number 1 (at
        // 10px).
        let (opened, cx) = open(cx, &paragraphs(100));
        let list = opened.markdown.read_with(cx, |view, _| view.list_state());
        list.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(10.0),
        });
        draw(cx);

        // Act: Add three paragraphs between paragraph number 0 and paragraph number 1, and rewrite.
        rewrite(
            &opened,
            cx,
            &paragraphs(100).replacen(
                "paragraph 0\n\n",
                "paragraph 0\n\nadded 1\n\nadded 2\n\nadded 3\n\n",
                1,
            ),
        );
        cx.executor().advance_clock(PARSE_DELAY);
        assert_eventually(cx, "the preview was not refreshed", |cx| {
            sources(&opened, cx).len() == 103
        });

        // Assert: It points at the same position in the same block (whose number became three
        // higher).
        let top = list.logical_scroll_top();
        assert_eq!(top.item_ix, 4);
        assert_eq!(top.offset_in_item, px(10.0));
        assert_eq!(sources(&opened, cx)[top.item_ix], "paragraph 1\n");
        draw(cx);
    }

    // Summary: When the viewed block itself is rewritten, it comes to the start of that block.
    #[gpui::test]
    fn rewritten_viewed_block_scrolls_to_its_top(cx: &mut TestAppContext) {
        // Arrange: Open a file with 100 paragraphs and scroll to inside paragraph number 50.
        let (opened, cx) = open(cx, &paragraphs(100));
        let list = opened.markdown.read_with(cx, |view, _| view.list_state());
        list.scroll_to(ListOffset {
            item_ix: 50,
            offset_in_item: px(10.0),
        });
        draw(cx);

        // Act: Change the text of paragraph number 50 and rewrite.
        rewrite(
            &opened,
            cx,
            &paragraphs(100).replace("paragraph 50", "changed 50"),
        );
        cx.executor().advance_clock(PARSE_DELAY);
        assert_eventually(cx, "the preview was not refreshed", |cx| {
            sources(&opened, cx)[50] == "changed 50\n"
        });

        // Assert: It points at the start of the block with the same number.
        assert_eq!(
            list.logical_scroll_top(),
            ListOffset {
                item_ix: 50,
                offset_in_item: px(0.0)
            }
        );
        draw(cx);
    }

    // Summary: Unchanged blocks before and after are kept, and only the changed range is subject to
    // replacement.
    #[test]
    fn only_the_changed_middle_of_the_blocks_is_replaced() {
        // Arrange: Five paragraphs, one with the middle one rewritten, one with one added at the
        // start, and an identical one.
        let rendered = |text: &str| Rendered::new(Arc::new(text.to_owned()), Parsed::parse(text));
        let base = rendered("a\n\nb\n\nc\n\nd\n\ne\n");
        let middle = rendered("a\n\nb\n\nX\n\nd\n\ne\n");
        let front = rendered("new\n\na\n\nb\n\nc\n\nd\n\ne\n");
        let same = rendered("a\n\nb\n\nc\n\nd\n\ne\n");

        // Act & Assert: The number of identical blocks at the start and at the end takes the value
        // fixed for each case.
        assert_eq!(unchanged_edges(&base, &middle), (2, 2));
        assert_eq!(unchanged_edges(&base, &front), (0, 5));
        assert_eq!(unchanged_edges(&front, &base), (0, 5));
        assert_eq!(unchanged_edges(&base, &same), (5, 0));
    }

    // Summary: Only the coloring of code blocks whose language can be looked up is built, with
    // identical content merged into one.
    #[gpui::test]
    fn code_blocks_with_known_languages_get_highlights(cx: &mut TestAppContext) {
        // Arrange: A file with Rust, an unknown language, and a code block without a language, plus
        // one more identical Rust code block.
        let text = "```rust\nfn main() {}\n```\n\n```nope\nx\n```\n\n```\nplain\n```\n\n```rust\nfn main() {}\n```\n";

        // Act: Open it.
        let (opened, cx) = open(cx, text);

        // Assert: The coloring merges identical content into one, so there is only the one for
        // Rust.
        assert_eq!(
            opened
                .markdown
                .read_with(cx, |view, _| view.highlighted_code_count()),
            1
        );
    }

    // Summary: A file that could not be read shows the same message as `FileView`, and has no
    // blocks.
    #[gpui::test]
    fn unreadable_file_shows_the_same_failure_message(cx: &mut TestAppContext) {
        // Arrange: Open a binary `.md`.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, [0u8, 159, 146, 150, 0]).unwrap();
        cx.executor().allow_parking();
        cx.update(ui::test_support::install_defaults);
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let file = cx.new(|cx| FileView::new(path, window, cx));
            let markdown = cx.new(|cx| MarkdownView::new(&file, cx));
            Harness {
                file,
                markdown,
                with_source: false,
            }
        });

        // Act: Wait for loading to finish.
        assert_eventually(cx, "it did not become a failure", |cx| {
            harness.read_with(cx, |harness, cx| harness.file.read(cx).failure().is_some())
        });

        // Assert: The preview's message equals the `FileView` message, and there are no blocks.
        let (failure, shown, blocks) = harness.read_with(cx, |harness, cx| {
            let view = harness.markdown.read(cx);
            (
                harness.file.read(cx).failure().cloned(),
                view.shown_failure().cloned(),
                view.block_sources(),
            )
        });
        assert!(failure.is_some());
        assert_eq!(shown, failure);
        assert!(blocks.is_empty());
    }

    // Summary: A document with headings, paragraphs, lists, quotes, code, tables, horizontal rules,
    // front matter, and HTML draws to the end without failing.
    #[gpui::test]
    fn every_kind_of_block_can_be_drawn(cx: &mut TestAppContext) {
        // Arrange: A document with every kind of block and decoration, plus an empty heading, empty
        // code, an empty cell, and a list with three-digit numbers.
        let text = "---\ntitle: t\n---\n\n# 見出し1\n\n###### 見出し6\n\n本文 **太字** *強調* ~~消~~ `code` [link](https://x.test/) https://bare.test/ 日本語の文章です。\n\n- a\n- [ ] b\n- [x] c\n  1. n\n\n3. x\n4. y\n\n> 引用\n>\n> ```rust\n> fn main() {\tlet x = 1; }\n> ```\n\n| 左 | 中 | 右 |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n| 4 |  | 6 |\n\n---\n\n<div>html</div>\n\n![alt](a.png)\n\n#\n\n```\n```\n\n100. a\n101. b\n";

        // Act: Open and draw.
        let (opened, cx) = open(cx, text);
        draw(cx);

        // Assert: Fourteen blocks are built (front matter, three headings, a paragraph, three lists,
        // a quote, a table, a horizontal rule, HTML, an image paragraph, and code).
        assert_eq!(sources(&opened, cx).len(), 14);
    }

    // Summary: PageDown, End, Home, and the up and down arrows scroll, and character keys do
    // nothing.
    #[gpui::test]
    fn keys_scroll_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open a file with 100 paragraphs and draw.
        let (opened, cx) = open(cx, &paragraphs(100));
        let list = opened.markdown.read_with(cx, |view, _| view.list_state());
        let top = |list: &ListState| {
            let offset = list.logical_scroll_top();
            (offset.item_ix, f32::from(offset.offset_in_item))
        };
        assert_eq!(top(&list), (0, 0.0));

        // Act: Press the down arrow.
        cx.simulate_keystrokes("down");
        draw(cx);

        // Assert: It advances by the amount of one movement.
        assert_eq!(top(&list), (0, ARROW_SCROLL_PX));

        // Act: Press PageDown.
        cx.simulate_keystrokes("pagedown");
        draw(cx);

        // Assert: It advances further, by nearly the height of the screen.
        let after_page = top(&list);
        assert!(after_page.0 > 5, "{after_page:?}");

        // Act: Press a character key.
        cx.simulate_keystrokes("x");
        draw(cx);

        // Assert: The position does not change.
        assert_eq!(top(&list), after_page);

        // Act: Press End.
        cx.simulate_keystrokes("end");
        draw(cx);

        // Assert: It advances until the number of the first block is 80 or more.
        assert!(top(&list).0 >= 80, "{:?}", top(&list));

        // Act: Press Home.
        cx.simulate_keystrokes("home");
        draw(cx);

        // Assert: It returns to the start.
        assert_eq!(top(&list), (0, 0.0));
    }

    // Summary: The up arrow, PageUp, and Shift+Space scroll up, Space scrolls down by the same
    // amount as PageDown, and nothing happens with Ctrl or Alt.
    #[gpui::test]
    fn keys_scroll_the_preview_both_ways(cx: &mut TestAppContext) {
        // Arrange: Open a file with 100 paragraphs and scroll to the start of paragraph number 50.
        let (opened, cx) = open(cx, &paragraphs(100));
        let list = opened.markdown.read_with(cx, |view, _| view.list_state());
        let start = ListOffset {
            item_ix: 50,
            offset_in_item: px(0.0),
        };
        list.scroll_to(start);
        draw(cx);

        // Act: Press the down arrow and then the up arrow.
        cx.simulate_keystrokes("down");
        draw(cx);
        assert_ne!(list.logical_scroll_top(), start);
        cx.simulate_keystrokes("up");
        draw(cx);

        // Assert: It returns to the original position.
        assert_eq!(list.logical_scroll_top(), start);

        // Act: Press PageDown and then PageUp.
        cx.simulate_keystrokes("pagedown");
        draw(cx);
        let after_page = list.logical_scroll_top();
        assert_ne!(after_page, start);
        cx.simulate_keystrokes("pageup");
        draw(cx);

        // Assert: It returns to the original position.
        assert_eq!(list.logical_scroll_top(), start);

        // Act: Press Space and then Shift+Space.
        cx.simulate_keystrokes("space");
        draw(cx);

        // Assert: It advances to the same position as PageDown.
        assert_eq!(list.logical_scroll_top(), after_page);

        // Act: Press Shift+Space.
        cx.simulate_keystrokes("shift-space");
        draw(cx);

        // Assert: It returns to the original position.
        assert_eq!(list.logical_scroll_top(), start);

        // Act: Press Ctrl+down arrow and Alt+down arrow.
        cx.simulate_keystrokes("ctrl-down");
        cx.simulate_keystrokes("alt-down");
        draw(cx);

        // Assert: The position does not change.
        assert_eq!(list.logical_scroll_top(), start);
    }
}
