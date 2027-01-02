use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use architecture_view::{ArchitectureView, Selection};
use gpui::{
    AnyElement, App, AppContext, AsyncApp, Context, Entity, EntityId, FocusHandle,
    IntoElement as _, Subscription, WeakEntity, Window,
};
use highlight::Language;
use image_view::ImageView;
use session::{Command, Session};

use crate::pane_tree::{Axis, Direction, Layout, PaneId};
use file_view::{FileView, FileViewEvent, SavedPosition};
use markdown_view::{MarkdownView, MarkdownViewEvent};
use project::Position;
use project::display::tilde_path;
use terminal_view::TerminalLabel;
use terminal_view::{Engines, TerminalEvent, TerminalView};
use ui::mono_font::Metrics;
use ui::theme::Theme;

use super::closing::RunningProcess;
use super::panes::{active_after_close, cycled_index};
use super::terminal_area;
use super::texts::{Texts, texts};
use super::watching::Watch;
use super::{Launch, Workspace};

const MAX_RECENT_FILES: usize = 50;

static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(0);

pub(super) struct Tab {
    pub(super) id: u64,
    pub(super) content: TabContent,
    pub(super) rendered: Option<Rendered>,
    pub(super) preview: bool,
    _events: Option<Subscription>,
    pub(super) _watch: Option<Watch>,
}

pub(super) struct Rendered {
    pub(super) view: RenderedView,
    pub(super) showing: Showing,
    pub(super) conflicted: bool,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone)]
pub(super) enum RenderedView {
    Markdown(Entity<MarkdownView>),
    Svg(Entity<ImageView>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RenderedKind {
    Markdown,
    Svg,
}

impl RenderedKind {
    pub(super) fn of(path: &Path) -> Option<RenderedKind> {
        let is_svg = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
        if is_svg {
            Some(RenderedKind::Svg)
        } else if Language::from_path(path) == Some(Language::Markdown) {
            Some(RenderedKind::Markdown)
        } else {
            None
        }
    }
}

impl RenderedView {
    pub(super) fn kind(&self) -> RenderedKind {
        match self {
            RenderedView::Markdown(_) => RenderedKind::Markdown,
            RenderedView::Svg(_) => RenderedKind::Svg,
        }
    }

    pub(super) fn markdown(&self) -> Option<&Entity<MarkdownView>> {
        match self {
            RenderedView::Markdown(view) => Some(view),
            RenderedView::Svg(_) => None,
        }
    }

    pub(super) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            RenderedView::Markdown(view) => view.read(cx).focus_handle().clone(),
            RenderedView::Svg(view) => view.read(cx).focus_handle().clone(),
        }
    }

    pub(super) fn element(&self) -> AnyElement {
        match self {
            RenderedView::Markdown(view) => view.clone().into_any_element(),
            RenderedView::Svg(view) => view.clone().into_any_element(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Showing {
    Preview,
    Source,
}

pub(super) enum TabContent {
    Terminal(Entity<TerminalView>),
    File(Entity<FileView>),
    Image(Entity<ImageView>),
    SidePreview(SidePreview),
    Architecture(Entity<ArchitectureView>),
    Failed(StartFailure),
}

/// Why a terminal could not be started. The `kind` is turned into a sentence when it is drawn;
/// the `detail` is the cause as the lower layers report it (in English).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StartFailure {
    pub(super) kind: StartFailureKind,
    pub(super) detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartFailureKind {
    /// The engines that read the screen could not be prepared.
    ScreenReader,
    /// The command could not be started.
    Command,
}

impl StartFailure {
    /// The sentence shown in the failed tab, in the language of the screens.
    pub(super) fn message(&self, texts: &Texts) -> String {
        match self.kind {
            StartFailureKind::ScreenReader => (texts.screen_reader_failure)(&self.detail),
            StartFailureKind::Command => (texts.command_failure)(&self.detail),
        }
    }
}

impl fmt::Display for StartFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            StartFailureKind::ScreenReader => {
                write!(f, "failed to prepare the screen reader: {}", self.detail)
            }
            StartFailureKind::Command => write!(f, "failed to start the command: {}", self.detail),
        }
    }
}

pub(super) struct SidePreview {
    pub(super) view: RenderedView,
    pub(super) source_tab: u64,
    /// The name of the file that the preview shows.
    pub(super) name: String,
    _subscriptions: Vec<Subscription>,
}

impl Tab {
    pub(super) fn terminal(&self) -> Option<&Entity<TerminalView>> {
        match &self.content {
            TabContent::Terminal(terminal) => Some(terminal),
            TabContent::File(_)
            | TabContent::Image(_)
            | TabContent::SidePreview(_)
            | TabContent::Architecture(_)
            | TabContent::Failed(_) => None,
        }
    }

    pub(super) fn file(&self) -> Option<&Entity<FileView>> {
        match &self.content {
            TabContent::File(file) => Some(file),
            TabContent::Terminal(_)
            | TabContent::Image(_)
            | TabContent::SidePreview(_)
            | TabContent::Architecture(_)
            | TabContent::Failed(_) => None,
        }
    }

    pub(super) fn image(&self) -> Option<&Entity<ImageView>> {
        match &self.content {
            TabContent::Image(image) => Some(image),
            TabContent::Terminal(_)
            | TabContent::File(_)
            | TabContent::SidePreview(_)
            | TabContent::Architecture(_)
            | TabContent::Failed(_) => None,
        }
    }

    pub(super) fn path<'a>(&self, cx: &'a App) -> Option<&'a Path> {
        match &self.content {
            TabContent::File(file) => Some(file.read(cx).path()),
            TabContent::Image(image) => Some(image.read(cx).path()),
            TabContent::Terminal(_)
            | TabContent::SidePreview(_)
            | TabContent::Architecture(_)
            | TabContent::Failed(_) => None,
        }
    }

    pub(super) fn shows_file(&self) -> bool {
        self.file().is_some() || self.image().is_some()
    }

    pub(super) fn previewing(&self) -> Option<&RenderedView> {
        self.rendered
            .as_ref()
            .filter(|rendered| rendered.showing == Showing::Preview)
            .map(|rendered| &rendered.view)
    }

    pub(super) fn content_focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        match &self.content {
            TabContent::Terminal(terminal) => Some(terminal.read(cx).focus_handle().clone()),
            TabContent::File(file) => Some(match self.previewing() {
                Some(view) => view.focus_handle(cx),
                None => file.read(cx).focus_handle().clone(),
            }),
            TabContent::Image(image) => Some(image.read(cx).focus_handle().clone()),
            TabContent::SidePreview(side) => Some(side.view.focus_handle(cx)),
            TabContent::Architecture(view) => Some(view.read(cx).focus_handle().clone()),
            TabContent::Failed(_) => None,
        }
    }

    pub(super) fn has_foreground_job(&self, cx: &App) -> bool {
        self.terminal()
            .is_some_and(|terminal| terminal.read(cx).has_foreground_job())
    }

    pub(super) fn conflicted(&self, cx: &App) -> bool {
        self.dirty_file(cx)
            .is_some_and(|file| file.read(cx).has_conflict())
    }

    pub(super) fn dirty_file(&self, cx: &App) -> Option<Entity<FileView>> {
        self.file().filter(|file| file.read(cx).is_dirty()).cloned()
    }

    pub(super) fn title(&self, cx: &App) -> String {
        match &self.content {
            TabContent::Terminal(terminal) => terminal.read(cx).label().to_owned(),
            TabContent::File(file) => file.read(cx).title(cx),
            TabContent::Image(image) => image.read(cx).title(cx),
            TabContent::SidePreview(side) => (texts(cx).side_preview_title)(&side.name),
            TabContent::Architecture(_) => texts(cx).architecture_tab_title.to_owned(),
            TabContent::Failed(_) => texts(cx).failed_tab_title.to_owned(),
        }
    }

    pub(super) fn tooltip(&self, cx: &App) -> String {
        if let Some(path) = self.path(cx) {
            return tilde_path(path, cx.global::<Launch>().home.as_deref());
        }
        match &self.content {
            TabContent::Terminal(terminal) => terminal.read(cx).tooltip(),
            TabContent::File(_)
            | TabContent::Image(_)
            | TabContent::SidePreview(_)
            | TabContent::Architecture(_)
            | TabContent::Failed(_) => self.title(cx),
        }
    }
}

fn terminal_command(base: &Command, dir: Option<&Path>, home: Option<&Path>) -> Command {
    let mut command = base.clone();
    command.cwd = dir.or(home).map(Path::to_path_buf);
    command
}

fn next_tab_id() -> u64 {
    NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed)
}

impl Workspace {
    #[cfg(any(test, feature = "test-support"))]
    pub fn file_titles(&self, cx: &App) -> Vec<String> {
        self.panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(Tab::file)
            .map(|file| file.read(cx).title(cx))
            .collect()
    }

    pub(super) fn cancel_selection_drag_in(&self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(tab) = self.panes.get(pane).and_then(|p| p.tabs.get(p.active)) else {
            return;
        };
        match &tab.content {
            TabContent::Terminal(terminal) => {
                terminal.update(cx, |terminal, cx| terminal.cancel_selection_drag(cx))
            }
            TabContent::File(file) => file.update(cx, |file, cx| file.end_drag(cx)),
            TabContent::Image(_)
            | TabContent::SidePreview(_)
            | TabContent::Architecture(_)
            | TabContent::Failed(_) => {}
        }
    }

    pub fn open_file(
        &mut self,
        path: PathBuf,
        preview: bool,
        position: Option<Position>,
        match_chars: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((pane_id, index)) = self.find_or_add_file_tab(path, preview, None, window, cx)
        else {
            return;
        };
        self.cancel_selection_drag_in(pane_id, cx);
        let pane = self.panes.get_mut(pane_id).expect("pane exists");
        pane.active = index;
        if let Some(position) = position {
            if let Some(rendered) = pane.tabs[index].rendered.as_mut() {
                rendered.showing = Showing::Source;
            }
            if let Some(file) = pane.tabs[index].file() {
                file.update(cx, |file, cx| file.reveal(position, match_chars, cx));
            }
        }
        self.panes.set_last_file_pane(pane_id);
        if preview {
            cx.notify();
        } else {
            self.focus_pane(pane_id, window, cx);
        }
    }

    pub(super) fn open_file_behind_focus(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused_tab = self.panes.values().find_map(|pane| {
            let tab = pane.tabs.get(pane.active)?;
            tab.content_focus_handle(cx)?
                .contains_focused(window, cx)
                .then_some(tab.id)
        });
        let Some((pane_id, index)) =
            self.find_or_add_file_tab(path, false, focused_tab, window, cx)
        else {
            return;
        };
        let pane = &self.panes[pane_id];
        let covers_focus = pane
            .tabs
            .get(pane.active)
            .is_some_and(|tab| Some(tab.id) == focused_tab);
        if !covers_focus {
            self.cancel_selection_drag_in(pane_id, cx);
            self.panes.get_mut(pane_id).expect("pane exists").active = index;
        }
        self.panes.set_last_file_pane(pane_id);
        cx.notify();
    }

    fn find_or_add_file_tab(
        &mut self,
        path: PathBuf,
        preview: bool,
        kept_tab: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(PaneId, usize)> {
        self.record_recent(&path);
        let pane_id = match self.panes.file_pane() {
            Some(id) => id,
            None => self.panes.split(self.panes.focused(), Axis::Horizontal)?,
        };
        let existing = self.panes[pane_id]
            .tabs
            .iter()
            .position(|tab| tab.path(cx) == Some(path.as_path()));
        let index = match existing {
            Some(index) => {
                if !preview {
                    self.panes.get_mut(pane_id).expect("pane exists").tabs[index].preview = false;
                }
                index
            }
            None => {
                let needs_own_watch = !self.folder_watch_covers(&path);
                let tab = new_file_tab(path, preview, None, needs_own_watch, window, cx);
                let pane = self.panes.get_mut(pane_id).expect("pane exists");
                let replaced = pane
                    .tabs
                    .iter()
                    .position(|tab| tab.preview && Some(tab.id) != kept_tab);
                match replaced {
                    Some(index) => {
                        let id = pane.tabs[index].id;
                        pane.tabs[index] = Tab { id, ..tab };
                        index
                    }
                    None => {
                        pane.tabs.push(tab);
                        pane.tabs.len() - 1
                    }
                }
            }
        };
        Some((pane_id, index))
    }

    fn record_recent(&mut self, path: &Path) {
        self.recent.retain(|recent| recent != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(MAX_RECENT_FILES);
    }

    pub(super) fn pin_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some((pane, index)) = self.locate_tab(id)
            && let Some(pane) = self.panes.get_mut(pane)
            && pane.tabs[index].preview
        {
            pane.tabs[index].preview = false;
            cx.notify();
        }
    }

    fn pin_file_view(&mut self, view: EntityId, cx: &mut Context<Self>) {
        let id = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .find_map(|tab| {
                tab.file()
                    .is_some_and(|file| file.entity_id() == view)
                    .then_some(tab.id)
            });
        if let Some(id) = id {
            self.pin_tab(id, cx);
        }
    }

    pub(super) fn focus_pane(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.panes.focused();
        if !self.panes.focus(id) {
            return;
        }
        if id != previous {
            self.cancel_selection_drag_in(previous, cx);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(super) fn fit_hidden_tabs(&self, layout: &Layout, cx: &mut Context<Self>) {
        for (id, rect) in &layout.panes {
            let (width, height) = terminal_area(rect);
            let pane = &self.panes[*id];
            for (index, tab) in pane.tabs.iter().enumerate() {
                if let Some(terminal) = tab.terminal().filter(|_| index != pane.active) {
                    terminal.update(cx, |terminal, cx| {
                        terminal.fit_grid_to_size(width, height, cx)
                    });
                }
            }
        }
    }

    pub(super) fn focus_neighbor(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_has_focus(window, cx) {
            if direction == Direction::Right {
                self.focus_active(window, cx);
            }
            return;
        }
        match self.panes.neighbor(self.panes.focused(), direction) {
            Some(id) => self.focus_pane(id, window, cx),
            None if direction == Direction::Left => self.focus_visible_sidebar(window, cx),
            None => {}
        }
    }

    pub(super) fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.panes.split(self.panes.focused(), axis) else {
            return;
        };
        let area = self
            .layout(window, cx)
            .pane(id)
            .map_or((1.0, 1.0), |rect| terminal_area(&rect));
        let tab = start_tab_or_failure(self.folder.as_deref(), area, window, cx);
        self.panes.get_mut(id).expect("pane exists").push_tab(tab);
        self.focus_pane(id, window, cx);
    }

    pub(super) fn new_tab(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        self.new_tab_in(pane, folder.as_deref(), window, cx);
    }

    pub(super) fn open_terminal(
        &mut self,
        dir: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_in(self.panes.focused(), Some(dir), window, cx);
    }

    fn new_tab_in(
        &mut self,
        pane: PaneId,
        dir: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rect) = self.layout(window, cx).pane(pane) else {
            return;
        };
        self.focus_pane(pane, window, cx);
        self.cancel_selection_drag_in(pane, cx);
        let tab = start_tab_or_failure(dir, terminal_area(&rect), window, cx);
        if let Some(pane) = self.panes.get_mut(pane) {
            pane.push_tab(tab);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(super) fn select_tab(
        &mut self,
        pane: PaneId,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.get(pane).is_none_or(|p| index >= p.tabs.len()) {
            return;
        }
        self.focus_pane(pane, window, cx);
        self.cancel_selection_drag_in(pane, cx);
        if let Some(pane) = self.panes.get_mut(pane) {
            pane.active = index;
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(super) fn select_adjacent_tab(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = &self.panes.focused_pane();
        if pane.tabs.is_empty() {
            return;
        }
        let index = cycled_index(pane.active, pane.tabs.len(), forward);
        self.select_tab(self.panes.focused(), index, window, cx);
    }

    pub(super) fn select_last_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = self.panes.focused_pane().tabs.len().checked_sub(1) {
            self.select_tab(self.panes.focused(), last, window, cx);
        }
    }

    pub(super) fn remove_tab(
        &mut self,
        pane: PaneId,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.get(pane).is_none_or(|p| index >= p.tabs.len()) {
            return;
        }
        self.cancel_selection_drag_in(pane, cx);
        let was_focused = self.panes.focused() == pane;
        let Some(target) = self.panes.get_mut(pane) else {
            return;
        };
        let removed = target.tabs.remove(index).id;
        target.active = active_after_close(target.active, index, target.tabs.len());
        self.close_pane_if_empty(pane);
        for side in self.side_previews_of(removed) {
            if let Some((pane, index)) = self.locate_tab(side) {
                self.remove_tab(pane, index, window, cx);
            }
        }
        if was_focused {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    pub(super) fn close_pane_if_empty(&mut self, pane: PaneId) {
        if self.panes.close_if_empty(pane) {
            self.divider_drag = None;
        }
    }

    pub(super) fn locate_tab(&self, id: u64) -> Option<(PaneId, usize)> {
        self.panes.iter().find_map(|(pane, state)| {
            state
                .tabs
                .iter()
                .position(|tab| tab.id == id)
                .map(|index| (*pane, index))
        })
    }

    fn remove_terminal(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let position = self.panes.iter().find_map(|(pane, state)| {
            state
                .tabs
                .iter()
                .position(|tab| {
                    tab.terminal()
                        .is_some_and(|terminal| terminal.entity_id() == id)
                })
                .map(|index| (*pane, index))
        });
        if let Some((pane, index)) = position {
            self.remove_tab(pane, index, window, cx);
        }
    }

    pub(super) fn close_tab(
        &mut self,
        pane: PaneId,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.panes.get(pane).and_then(|p| p.tabs.get(index)) else {
            return;
        };
        let dirty: Vec<_> = tab.dirty_file(cx).into_iter().collect();
        let process = tab.has_foreground_job(cx).then_some(RunningProcess::Tab);
        if dirty.is_empty() && process.is_none() {
            self.remove_tab(pane, index, window, cx);
            return;
        }
        let id = tab.id;
        self.confirm_close(dirty, process, window, cx, move |workspace, window, cx| {
            if let Some((pane, index)) = workspace.locate_tab(id) {
                workspace.remove_tab(pane, index, window, cx);
            }
        });
    }

    pub(super) fn close_tab_with_id(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((pane, index)) = self.locate_tab(id) {
            self.close_tab(pane, index, window, cx);
        }
    }

    pub(super) fn select_tab_with_id(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((pane, index)) = self.locate_tab(id) {
            self.select_tab(pane, index, window, cx);
        }
    }

    pub(super) fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab(
            self.panes.focused(),
            self.panes.focused_pane().active,
            window,
            cx,
        );
    }
}

pub(super) fn new_file_tab(
    path: PathBuf,
    preview: bool,
    position: Option<SavedPosition>,
    needs_own_watch: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Tab {
    if image_view::is_image(&path) || image_view::is_pdf(&path) {
        return new_image_tab(path, preview, needs_own_watch, cx);
    }
    let (file, events, watch) = new_file_tab_parts(path, position, needs_own_watch, window, cx);
    let rendered = new_rendered(&file, window, cx);
    Tab {
        id: next_tab_id(),
        content: TabContent::File(file),
        rendered,
        preview,
        _events: Some(events),
        _watch: watch,
    }
}

fn new_image_tab(
    path: PathBuf,
    preview: bool,
    needs_own_watch: bool,
    cx: &mut Context<Workspace>,
) -> Tab {
    let image = cx.new(|cx| {
        if image_view::is_pdf(&path) {
            ImageView::pdf(path, cx)
        } else {
            ImageView::new(path, cx)
        }
    });
    let watch = if needs_own_watch {
        Watch::image(&image, cx)
    } else {
        None
    };
    Tab {
        id: next_tab_id(),
        content: TabContent::Image(image),
        rendered: None,
        preview,
        _events: None,
        _watch: watch,
    }
}

fn new_file_tab_parts(
    path: PathBuf,
    position: Option<SavedPosition>,
    needs_own_watch: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> (Entity<FileView>, Subscription, Option<Watch>) {
    let file = cx.new(|cx| match position {
        Some(position) => FileView::restored(path, position, window, cx),
        None => FileView::new(path, window, cx),
    });
    let watch = if needs_own_watch {
        Watch::file(&file, cx)
    } else {
        None
    };
    let events = cx.subscribe(
        &file,
        |workspace, file, event: &FileViewEvent, cx| match event {
            FileViewEvent::Pin => workspace.pin_file_view(file.entity_id(), cx),
            FileViewEvent::Scrolled => {}
        },
    );
    (file, events, watch)
}

pub(super) fn new_side_preview_tab(
    source_tab: u64,
    file: &Entity<FileView>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Tab {
    let path = file.read(cx).path();
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let (view, subscriptions) = match RenderedKind::of(path) {
        Some(RenderedKind::Svg) => {
            let (view, text) = new_svg_view(file, cx);
            (RenderedView::Svg(view), vec![text])
        }
        _ => {
            let (view, sync) = new_synced_markdown_view(source_tab, file, window, cx);
            (RenderedView::Markdown(view), sync)
        }
    };
    Tab {
        id: next_tab_id(),
        content: TabContent::SidePreview(SidePreview {
            view,
            source_tab,
            name,
            _subscriptions: subscriptions,
        }),
        rendered: None,
        preview: false,
        _events: None,
        _watch: None,
    }
}

fn new_synced_markdown_view(
    source_tab: u64,
    file: &Entity<FileView>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> (Entity<MarkdownView>, Vec<Subscription>) {
    let view = cx.new(|cx| MarkdownView::new(file, cx));
    let line = file.read(cx).saved_position().top_line;
    view.update(cx, |view, cx| view.sync_to_top_line(line, cx));
    let preview = view.downgrade();
    let source = cx.subscribe(file, move |workspace, _, event: &FileViewEvent, cx| {
        if let FileViewEvent::Scrolled = event {
            workspace.sync_preview_to_source(source_tab, &preview, cx);
        }
    });
    let shown = file.downgrade();
    let preview = cx.subscribe_in(
        &view,
        window,
        move |workspace, view, event: &MarkdownViewEvent, window, cx| match event {
            MarkdownViewEvent::OpenLink(link) => {
                let Some(file) = shown.upgrade() else {
                    return;
                };
                let path = file.read(cx).path().to_path_buf();
                workspace.open_link_from_side_preview(view, &path, link.clone(), window, cx)
            }
            MarkdownViewEvent::Scrolled => workspace.sync_source_to_preview(source_tab, view, cx),
        },
    );
    (view, vec![source, preview])
}

fn new_svg_view(
    file: &Entity<FileView>,
    cx: &mut Context<Workspace>,
) -> (Entity<ImageView>, Subscription) {
    let path = file.read(cx).path().to_path_buf();
    let view = cx.new(|cx| ImageView::svg(path, cx));
    let picture = view.downgrade();
    let mut passed = None;
    let mut pass_text = move |file: &Entity<FileView>, cx: &mut App| {
        let file = file.read(cx);
        let current = match file.failure() {
            Some(failure) => Err(failure.clone()),
            None => Ok(file.content_version()),
        };
        if passed.as_ref() == Some(&current) {
            return;
        }
        match &current {
            Err(failure) => {
                let failure = failure.clone();
                picture
                    .update(cx, |view, cx| {
                        view.set_svg_unavailable(move |cx| failure.message(cx), cx)
                    })
                    .ok();
            }
            Ok(_) => {
                let Some(text) = file.text() else {
                    return;
                };
                picture
                    .update(cx, |view, cx| view.set_svg_text(text, cx))
                    .ok();
            }
        }
        passed = Some(current);
    };
    pass_text(file, cx);
    let changes = cx.observe(file, move |_, file, cx| pass_text(&file, cx));
    (view, changes)
}

pub(super) fn new_architecture_tab(
    folder: PathBuf,
    selection: Selection,
    cx: &mut Context<Workspace>,
) -> Tab {
    let view = cx.new(|cx| ArchitectureView::new(folder, selection, cx));
    Tab {
        id: next_tab_id(),
        content: TabContent::Architecture(view),
        rendered: None,
        preview: false,
        _events: None,
        _watch: None,
    }
}

pub(super) fn new_rendered(
    file: &Entity<FileView>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Rendered> {
    Some(match RenderedKind::of(file.read(cx).path())? {
        RenderedKind::Markdown => new_rendered_markdown(file, window, cx),
        RenderedKind::Svg => {
            let (view, text) = new_svg_view(file, cx);
            Rendered {
                view: RenderedView::Svg(view),
                showing: Showing::Source,
                conflicted: false,
                _subscriptions: vec![text, observe_conflicts(file, window, cx)],
            }
        }
    })
}

fn new_rendered_markdown(
    file: &Entity<FileView>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Rendered {
    let view = cx.new(|cx| MarkdownView::new(file, cx));
    let link_events = cx.subscribe_in(
        &view,
        window,
        |workspace, _, event: &MarkdownViewEvent, window, cx| match event {
            MarkdownViewEvent::OpenLink(link) => workspace.open_link(link.clone(), window, cx),
            MarkdownViewEvent::Scrolled => {}
        },
    );
    let conflicts = observe_conflicts(file, window, cx);
    Rendered {
        view: RenderedView::Markdown(view),
        showing: Showing::Preview,
        conflicted: false,
        _subscriptions: vec![link_events, conflicts],
    }
}

fn observe_conflicts(
    file: &Entity<FileView>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Subscription {
    cx.observe_in(file, window, |workspace, file, window, cx| {
        workspace.switch_to_source_on_new_conflict(&file, window, cx)
    })
}

fn start_failure(kind: StartFailureKind, error: impl fmt::Display) -> StartFailure {
    StartFailure {
        kind,
        detail: error.to_string(),
    }
}

/// Starts a terminal tab in `dir`, or in the home directory when `dir` is `None`.
pub(super) fn start_tab_or_failure(
    dir: Option<&Path>,
    area: (f32, f32),
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Tab {
    start_tab(dir, area, window, cx).unwrap_or_else(|error| {
        log::error!("{error}");
        Tab {
            id: next_tab_id(),
            content: TabContent::Failed(error),
            rendered: None,
            preview: false,
            _events: None,
            _watch: None,
        }
    })
}

pub(super) fn start_tab(
    dir: Option<&Path>,
    area: (f32, f32),
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Result<Tab, StartFailure> {
    let terminal = start_terminal_view(dir, area, window, cx)?;
    let events = cx.subscribe_in(
        &terminal,
        window,
        |workspace, terminal, event, window, cx| match event {
            TerminalEvent::LabelChanged => cx.notify(),
            TerminalEvent::Exited => workspace.remove_terminal(terminal.entity_id(), window, cx),
        },
    );
    Ok(Tab {
        id: next_tab_id(),
        content: TabContent::Terminal(terminal),
        rendered: None,
        preview: false,
        _events: Some(events),
        _watch: None,
    })
}

fn start_terminal_view(
    dir: Option<&Path>,
    area: (f32, f32),
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Result<Entity<TerminalView>, StartFailure> {
    let launch = cx.global_mut::<Launch>();
    let command = terminal_command(&launch.command, dir, launch.home.as_deref());

    let metrics = Metrics::measure(window.text_system(), Theme::of(cx));
    let (cols, rows) = metrics.grid_size(area.0, area.1);

    let engines =
        Engines::new().map_err(|error| start_failure(StartFailureKind::ScreenReader, error))?;
    let (updates, notified) = async_channel::bounded::<()>(1);
    let colors = Theme::of(cx).terminal.default_colors();
    let start_dir = command
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"));
    let home = cx.global::<Launch>().home.clone();
    let session = Session::spawn(&command, &colors, cols, rows, move || {
        let _ = updates.try_send(());
    })
    .map_err(|error| start_failure(StartFailureKind::Command, error))?;
    let view = cx.new(|cx| {
        TerminalView::new(
            engines,
            session,
            metrics,
            (cols, rows),
            TerminalLabel::new(start_dir, home),
            window,
            cx,
        )
    });
    let focus_handle = view.read(cx).focus_handle().clone();
    window.focus(&focus_handle, cx);
    cx.spawn({
        let view = view.downgrade();
        async move |_, cx: &mut AsyncApp| redraw_on_update(view, notified, cx).await
    })
    .detach();
    Ok(view)
}

async fn redraw_on_update(
    view: WeakEntity<TerminalView>,
    notified: async_channel::Receiver<()>,
    cx: &mut AsyncApp,
) {
    while notified.recv().await.is_ok() {
        let updated = view.update(cx, |view, cx| {
            view.sync_label(cx);
            cx.notify();
        });
        if updated.is_err() {
            return;
        }
    }
    let _ = view.update(cx, |view, cx| view.emit_exited(cx));
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use gpui::{
        AppContext, Entity, InputEvent, Modifiers, MouseDownEvent, TestAppContext,
        VisualTestContext, WindowHandle, point, px,
    };
    use session::Command;
    use tempfile::TempDir;

    use crate::pane_tree::PaneId;
    use file_view::FileView;
    use ui::test_support::{assert_eventually, draw_frame};
    use ui::theme::Theme;

    use super::super::test_support::*;
    use super::super::*;
    use super::*;

    fn tab_grid(cx: &mut TestAppContext, pane: PaneId, index: usize) -> (u16, u16) {
        with_workspace(cx, |workspace, _, cx| {
            let terminal = workspace.panes[pane].tabs[index].terminal().unwrap();
            terminal.read(cx).grid()
        })
    }

    // Summary: The shell's working directory is the folder if there is one, and the home directory
    // otherwise.
    #[test]
    fn terminal_command_uses_folder_then_home() {
        // Arrange: Build a `Command` without `cwd`.
        let base = Command::new("sh");

        // Act: Build the `Command` with and without a folder.
        let with_folder = terminal_command(&base, Some(Path::new("/f")), Some(Path::new("/h")));
        let without_folder = terminal_command(&base, None, Some(Path::new("/h")));

        // Assert: It is /f with a folder and /h without.
        assert_eq!(with_folder.cwd, Some(PathBuf::from("/f")));
        assert_eq!(without_folder.cwd, Some(PathBuf::from("/h")));
    }

    // Summary: Opening a new tab in a window with a folder starts another shell in that folder.
    #[gpui::test]
    fn new_tab_starts_shell_in_folder(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder.
        let fixture = setup(cx);
        let (_dir, path) = folder("proj");
        open_active_window(cx, Some(&path));
        started(&fixture, 1);

        // Act: Send the new-tab action.
        dispatch(cx, NewTab);

        // Assert: The second shell also starts in proj, and the new tab is selected.
        let shells = started(&fixture, 2);
        assert_eq!(shells[1].1, path);
        assert_ne!(shells[0].0, shells[1].0);
        assert_eq!(tab_ids(cx).len(), 2);
        assert_eq!(active_tab(cx), 1);
    }

    // Summary: A new tab in a window without a folder starts in the home directory.
    #[gpui::test]
    fn new_tab_without_folder_starts_in_home(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let fixture = setup(cx);
        open_active_window(cx, None);
        started(&fixture, 1);

        // Act: Send the new-tab action.
        dispatch(cx, NewTab);

        // Assert: The second shell starts in the home directory.
        let home = fixture.home.path().canonicalize().unwrap();
        assert_eq!(started(&fixture, 2)[1].1, home);
    }

    // Summary: Closing a tab ends that tab's shell, and the Terminal (and Session) are freed.
    #[gpui::test]
    fn closing_tab_ends_shell_and_releases_terminal(cx: &mut TestAppContext) {
        // Arrange: Open two tabs and select the first.
        let fixture = setup(cx);
        open_active_window(cx, None);
        started(&fixture, 1);
        dispatch(cx, NewTab);
        let shells = started(&fixture, 2);
        dispatch(cx, SelectTab(0));
        let closed = with_workspace(cx, |workspace, _, _| {
            workspace.panes.focused_pane().tabs[0]
                .terminal()
                .unwrap()
                .downgrade()
        });

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: The first shell ends, the Terminal is freed, and the second shell is running.
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            closed.upgrade().is_none()
        });
        assert!(wait_until_dead(&shells[0].0));
        assert!(is_alive(&shells[1].0));
        assert_eq!(tab_ids(cx).len(), 1);
    }

    // Summary: Next and previous tab wrap around to the opposite end, a tab can be selected by
    // index and the last tab can be selected, and an out-of-range index does not move.
    #[gpui::test]
    fn tab_selection_cycles_and_jumps(cx: &mut TestAppContext) {
        // Arrange: Open three tabs (the third is selected).
        let _fixture = setup(cx);
        open_active_window(cx, None);
        dispatch(cx, NewTab);
        dispatch(cx, NewTab);
        assert_eq!(active_tab(cx), 2);

        // Act: Move to the next tab at the right end.
        dispatch(cx, NextTab);

        // Assert: It wraps to the left end.
        assert_eq!(active_tab(cx), 0);

        // Act: Move to the previous tab at the left end.
        dispatch(cx, PreviousTab);

        // Assert: It wraps to the right end.
        assert_eq!(active_tab(cx), 2);

        // Act: Select the tab at index 1.
        dispatch(cx, SelectTab(1));

        // Assert: The tab at index 1 is selected.
        assert_eq!(active_tab(cx), 1);

        // Act: Select an out-of-range index.
        dispatch(cx, SelectTab(5));

        // Assert: The selected tab does not change.
        assert_eq!(active_tab(cx), 1);

        // Act: Select the last tab.
        dispatch(cx, SelectLastTab);

        // Assert: The rightmost tab is selected.
        assert_eq!(active_tab(cx), 2);
    }

    // Summary: Switching tabs in the middle of a selection drag ends the drag of the original tab.
    #[gpui::test]
    fn switching_tab_ends_selection_drag(cx: &mut TestAppContext) {
        // Arrange: Open two tabs and press the mouse button on the first tab.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        dispatch(cx, NewTab);
        dispatch(cx, SelectTab(0));
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.dispatch_event(
                MouseDownEvent {
                    position: point(px(100.0), px(100.0)),
                    modifiers: Modifiers::none(),
                    button: gpui::MouseButton::Left,
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
        let first = with_workspace(cx, |workspace, _, _| {
            workspace.panes.focused_pane().tabs[0]
                .terminal()
                .unwrap()
                .clone()
        });
        assert!(first.read_with(cx, |terminal, _| terminal.is_dragging_selection()));

        // Act: Switch to the second tab.
        dispatch(cx, SelectTab(1));

        // Assert: The drag of the first tab has ended.
        assert!(!first.read_with(cx, |terminal, _| terminal.is_dragging_selection()));
    }

    // Summary: After closing a tab, the right neighbor of the closed tab is selected, or the left
    // neighbor if it was at the right end, and closing an unselected tab does not change the
    // selected tab.
    #[gpui::test]
    fn closing_tab_selects_right_neighbor_then_left(cx: &mut TestAppContext) {
        // Arrange: Open four tabs and select the tab at index 1.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        for _ in 0..3 {
            dispatch(cx, NewTab);
        }
        let ids = tab_ids(cx);
        dispatch(cx, SelectTab(1));

        // Act: Close the selected tab.
        dispatch(cx, CloseTab);

        // Assert: The right neighbor of the closed tab (originally index 2) is selected.
        assert_eq!(tab_ids(cx), [ids[0], ids[2], ids[3]]);
        assert_eq!(active_tab(cx), 1);

        // Act: Select the rightmost tab and close it.
        dispatch(cx, SelectLastTab);
        dispatch(cx, CloseTab);

        // Assert: The left neighbor is selected.
        assert_eq!(tab_ids(cx), [ids[0], ids[2]]);
        assert_eq!(active_tab(cx), 1);

        // Act: Close a tab to the left of the selected tab.
        with_workspace(cx, |workspace, window, cx| {
            workspace.close_tab(workspace.panes.focused(), 0, window, cx)
        });

        // Assert: The previously selected tab stays as it was.
        assert_eq!(tab_ids(cx), [ids[2]]);
        assert_eq!(active_tab(cx), 0);
    }

    // Summary: When a shell ends its tab closes, and if it was the last tab the window remains with
    // no tabs and a new tab can be opened.
    #[gpui::test]
    fn shell_exit_closes_tab_and_keeps_window(cx: &mut TestAppContext) {
        // Arrange: Open two tabs.
        let fixture = setup(cx);
        open_active_window(cx, None);
        dispatch(cx, NewTab);
        let shells = started(&fixture, 2);

        // Act: End the first shell externally.
        kill(&shells[0].0);

        // Assert: Only that tab closes.
        assert_eventually(cx, "the condition was not met", |cx| tab_ids(cx).len() == 1);
        assert!(is_alive(&shells[1].0));

        // Act: End the last shell too.
        kill(&shells[1].0);

        // Assert: The tabs are gone and the window remains.
        assert_eventually(cx, "the condition was not met", |cx| tab_ids(cx).is_empty());
        assert_eq!(window_count(cx), 1);

        // Act: Send the new-tab action.
        dispatch(cx, NewTab);

        // Assert: One tab is created.
        assert_eq!(tab_ids(cx).len(), 1);
    }

    // Summary: Even if the shell of a new tab cannot start, the failure is shown only in that tab,
    // and the other tabs keep running.
    #[gpui::test]
    fn new_tab_start_failure_keeps_other_tabs(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder and make that folder impossible to enter.
        let fixture = setup(cx);
        let (_dir, path) = folder("a");
        open_active_window(cx, Some(&path));
        let (pid, _) = started(&fixture, 1).remove(0);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = LockedDir {
            path: path.clone(),
            _dir: tempfile::tempdir().unwrap(),
        };

        // Act: Send the new-tab action.
        dispatch(cx, NewTab);

        // Assert: A failed tab is added, and the first shell keeps running.
        let failed = with_workspace(cx, |workspace, _, _| {
            matches!(
                workspace.panes.focused_pane().tabs[1].content,
                TabContent::Failed(_)
            )
        });
        assert!(failed);
        assert!(is_alive(&pid));
    }

    // Summary: The tab of a shell that sets no title is called by the name of the folder it started
    // in.
    #[gpui::test]
    fn tab_title_is_start_folder_name_without_osc_title(cx: &mut TestAppContext) {
        // Arrange: Prepare a shell that sets no title, and a folder proj.
        let _fixture = setup(cx);
        let (_dir, path) = folder("proj");

        // Act: Open a window with that folder.
        open_active_window(cx, Some(&path));

        // Assert: The tab name is proj.
        assert_eq!(tab_titles(cx), ["proj"]);
    }

    // Summary: When a program sets the title with OSC 2, the tab title changes.
    #[gpui::test]
    fn tab_title_changes_when_program_sets_title(cx: &mut TestAppContext) {
        // Arrange: Prepare a shell that sets the title with OSC 2 and then waits.
        let _fixture = setup_with_script(cx, "printf '\\033]2;foo\\007'; exec sleep 60");

        // Act: Open a window.
        open_active_window(cx, None);

        // Assert: The tab title becomes foo.
        assert_eventually(cx, "the condition was not met", |cx| {
            tab_titles(cx) == ["foo"]
        });
    }

    // Summary: When a shell exits by itself, its tab closes even if a grandchild process keeps
    // holding the PTY.
    #[gpui::test]
    fn shell_exit_closes_tab_even_if_grandchild_holds_pty(cx: &mut TestAppContext) {
        // Arrange: Open a shell that leaves a grandchild sleep in the background and exits by
        // itself after a short wait.
        let fixture = setup_with_script(
            cx,
            &format!("{LOG_LINE}; sleep 300 & echo $! > \"$LOG.grandchild\"; sleep 0.5; exit 0"),
        );
        open_active_window(cx, None);
        started(&fixture, 1);

        // Act: Wait for the shell to exit.
        assert_eventually(cx, "the condition was not met", |cx| tab_ids(cx).is_empty());

        // Assert: The tab closes and the window remains.
        assert_eq!(window_count(cx), 1);
        let grandchild = fs::read_to_string(fixture.log.with_extension("grandchild"));
        if let Ok(pid) = grandchild {
            kill(pid.trim());
        }
    }

    // Summary: Splitting to the right creates a new pane on the right, and focus moves to that
    // pane's terminal.
    #[gpui::test]
    fn split_right_opens_pane_to_the_right_and_moves_focus(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let first_pane = focused_pane_id(cx);

        // Act: Send the action that splits to the right.
        dispatch(cx, SplitRight);

        // Assert: There are two panes, the new pane is to the right of the original, it has focus,
        // and it has one terminal tab.
        assert_eq!(pane_ids(cx).len(), 2);
        let new_pane = focused_pane_id(cx);
        assert_ne!(new_pane, first_pane);
        assert!(pane_rect(cx, new_pane).x > pane_rect(cx, first_pane).x);
        assert_eq!(pane_rect(cx, new_pane).y, pane_rect(cx, first_pane).y);
        assert!(focused_terminal_has_focus(cx));
        assert_eq!(tab_count(cx, new_pane), 1);
    }

    // Summary: The shell of a new pane opened by a split starts in the window's folder.
    #[gpui::test]
    fn split_starts_shell_in_folder(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder.
        let fixture = setup(cx);
        let (_dir, path) = folder("proj");
        open_active_window(cx, Some(&path));
        let (first_pid, _) = started(&fixture, 1).remove(0);

        // Act: Send the action that splits to the right.
        dispatch(cx, SplitRight);

        // Assert: A shell different from the first starts in proj.
        let shells = started(&fixture, 2);
        let second = shells.iter().find(|(pid, _)| *pid != first_pid).unwrap();
        assert_eq!(second.1, path);
    }

    // Summary: Splitting downward creates a new pane below, and focus moves to that pane's
    // terminal.
    #[gpui::test]
    fn split_down_opens_pane_below_and_moves_focus(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let first_pane = focused_pane_id(cx);

        // Act: Send the action that splits downward.
        dispatch(cx, SplitDown);

        // Assert: The new pane is below the original and has focus.
        let new_pane = focused_pane_id(cx);
        assert_ne!(new_pane, first_pane);
        assert!(pane_rect(cx, new_pane).y > pane_rect(cx, first_pane).y);
        assert_eq!(pane_rect(cx, new_pane).x, pane_rect(cx, first_pane).x);
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: The shell of a new pane split in a window without a folder starts in the home
    // directory.
    #[gpui::test]
    fn split_without_folder_starts_shell_in_home(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let fixture = setup(cx);
        open_active_window(cx, None);
        started(&fixture, 1);

        // Act: Send the action that splits downward.
        dispatch(cx, SplitDown);

        // Assert: The second shell starts in the home directory.
        let home = fixture.home.path().canonicalize().unwrap();
        assert_eq!(started(&fixture, 2)[1].1, home);
    }

    // Summary: The open-new-tab action adds a tab to the focused pane.
    #[gpui::test]
    fn new_tab_applies_to_focused_pane(cx: &mut TestAppContext) {
        // Arrange: Split to the right and return focus to the left pane.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        dispatch(cx, FocusPaneLeft);

        // Act: Open a new tab.
        dispatch(cx, NewTab);

        // Assert: Only the left pane gains a tab, and focus stays on the left.
        assert_eq!(tab_count(cx, left), 2);
        assert_eq!(tab_count(cx, right), 1);
        assert_eq!(focused_pane_id(cx), left);
    }

    // Summary: The switch-tab and close-tab actions act on the focused pane.
    #[gpui::test]
    fn tab_switch_and_close_apply_to_focused_pane(cx: &mut TestAppContext) {
        // Arrange: Split to the right and open two tabs in the left pane (the second is selected).
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        dispatch(cx, FocusPaneLeft);
        dispatch(cx, NewTab);
        let left_active =
            |cx: &mut TestAppContext| with_workspace(cx, |w, _, _| w.panes[left].active);
        assert_eq!(left_active(cx), 1);

        // Act: Move focus to the right pane and switch to the next tab.
        dispatch(cx, FocusPaneRight);
        dispatch(cx, NextTab);

        // Assert: The selection of the left pane stays on the second.
        assert_eq!(left_active(cx), 1);

        // Act: Return to the left pane and switch to the previous tab.
        dispatch(cx, FocusPaneLeft);
        dispatch(cx, PreviousTab);

        // Assert: The selection of the left pane becomes the first.
        assert_eq!(left_active(cx), 0);

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: Only the left pane's tabs decrease.
        assert_eq!(tab_count(cx, left), 1);
        assert_eq!(tab_count(cx, right), 1);
    }

    // Summary: Closing the last tab of a pane closes the pane, and a neighbor takes the remaining
    // space and receives focus.
    #[gpui::test]
    fn closing_last_tab_closes_pane_and_neighbor_takes_space(cx: &mut TestAppContext) {
        // Arrange: Split to the right to make two panes (the right has focus).
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);

        // Act: Close the last tab of the right pane.
        dispatch(cx, CloseTab);

        // Assert: The right pane is gone, and the left pane takes the whole area and receives
        // focus.
        assert_eq!(pane_ids(cx), [left]);
        assert_eq!(focused_pane_id(cx), left);
        assert_eq!(pane_rect(cx, left).x, 0.0);
        assert!(!with_workspace(cx, |w, _, _| w.panes.get(right).is_some()));
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: Closing the last tab of the last pane leaves the pane, showing the no-tab state.
    #[gpui::test]
    fn closing_last_tab_of_last_pane_keeps_empty_pane(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let pane = focused_pane_id(cx);

        // Act: Close the only tab.
        dispatch(cx, CloseTab);

        // Assert: The pane remains and has no tabs.
        assert_eq!(pane_ids(cx), [pane]);
        assert_eq!(tab_count(cx, pane), 0);
    }

    // Summary: When the shell of an unfocused pane ends, that pane closes and focus does not move.
    #[gpui::test]
    fn shell_exit_in_unfocused_pane_closes_it_and_keeps_focus(cx: &mut TestAppContext) {
        // Arrange: Split to the right and return focus to the left pane.
        let fixture = setup(cx);
        open_active_window(cx, None);
        let (first_pid, _) = started(&fixture, 1).remove(0);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        dispatch(cx, FocusPaneLeft);
        let shells = started(&fixture, 2);
        let second_pid = &shells.iter().find(|(pid, _)| *pid != first_pid).unwrap().0;

        // Act: End the shell of the right pane externally.
        kill(second_pid);

        // Assert: The right pane closes, and the left pane remains and keeps focus.
        assert_eventually(cx, "the condition was not met", |cx| {
            pane_ids(cx).len() == 1
        });
        assert_eq!(pane_ids(cx), [left]);
        assert_eq!(focused_pane_id(cx), left);
        assert!(is_alive(&first_pid));
    }

    // Summary: A direction action moves focus to the neighboring pane in that direction.
    #[gpui::test]
    fn focus_actions_move_to_neighbor_in_direction(cx: &mut TestAppContext) {
        // Arrange: Split into A on the left, B on the upper right, and C on the lower right (C has
        // focus).
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let a = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let b = focused_pane_id(cx);
        dispatch(cx, SplitDown);
        let c = focused_pane_id(cx);

        // Act: Move up from C.
        dispatch(cx, FocusPaneUp);

        // Assert: B has focus.
        assert_eq!(focused_pane_id(cx), b);

        // Act: Move down from B.
        dispatch(cx, FocusPaneDown);

        // Assert: C has focus.
        assert_eq!(focused_pane_id(cx), c);

        // Act: Move left from C.
        dispatch(cx, FocusPaneLeft);

        // Assert: A has focus, and its terminal receives keys.
        assert_eq!(focused_pane_id(cx), a);
        assert!(focused_terminal_has_focus(cx));

        // Act: Move right from A.
        dispatch(cx, FocusPaneRight);

        // Assert: B, the touching upper pane, has focus.
        assert_eq!(focused_pane_id(cx), b);
    }

    // Summary: When there is no neighboring pane in that direction, the focus action does not move
    // focus.
    #[gpui::test]
    fn focus_actions_stay_when_no_neighbor(cx: &mut TestAppContext) {
        // Arrange: Split to the right and return focus to the left pane.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        dispatch(cx, FocusPaneLeft);

        // Act: Try to move left, up, and down from the left edge.
        dispatch(cx, FocusPaneLeft);
        dispatch(cx, FocusPaneUp);
        dispatch(cx, FocusPaneDown);

        // Assert: Focus stays on the left pane, and the terminal receives keys.
        assert_eq!(focused_pane_id(cx), left);
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: Clicking a pane moves focus to that pane.
    #[gpui::test]
    fn clicking_pane_moves_focus(cx: &mut TestAppContext) {
        // Arrange: Split to the right (the right has focus).
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let rect = pane_rect(cx, left);

        // Act: Click the body of the left pane.
        click(cx, rect.x + rect.width / 2.0, rect.y + 100.0, 1);

        // Assert: Focus moves to the left pane, and its terminal receives keys.
        assert_eq!(focused_pane_id(cx), left);
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: Clicking the tab bar at the top of a pane also moves focus to that pane.
    #[gpui::test]
    fn clicking_tab_bar_moves_focus(cx: &mut TestAppContext) {
        // Arrange: Split to the right (the right has focus).
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let rect = pane_rect(cx, left);

        // Act: Click an empty area of the left pane's tab bar.
        click(cx, rect.x + rect.width - 30.0, rect.y + 10.0, 1);

        // Assert: Focus moves to the left pane.
        assert_eq!(focused_pane_id(cx), left);
    }

    // Summary: The default foreground and background of the window's terminal are the theme's
    // values.
    #[gpui::test]
    fn terminal_starts_with_the_theme_colors(cx: &mut TestAppContext) {
        // Arrange: Open a window.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let pane = focused_pane_id(cx);

        // Act: Read the effective foreground and background of the terminal.
        let (foreground, background) = with_workspace(cx, |workspace, _, cx| {
            let terminal = workspace.panes[pane].active_terminal().unwrap();
            terminal.read(cx).effective_colors()
        });

        // Assert: The foreground is `terminal.foreground` and the background is
        // `terminal.background`.
        let colors = Theme::DUSK.terminal;
        assert_eq!(foreground, colors.foreground.to_terminal());
        assert_eq!(background, colors.background.to_terminal());
    }

    // Summary: The row and column counts of each split pane's terminal are computed from the pane's
    // size, not from the window's size.
    #[gpui::test]
    fn terminal_grid_follows_pane_size(cx: &mut TestAppContext) {
        // Arrange: Open a window and note the terminal's row and column counts.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        draw_frame(cx);
        let left = focused_pane_id(cx);
        let whole_window = terminal_grid(cx, left);

        // Act: Split to the right, and split the right pane further downward.
        dispatch(cx, SplitRight);
        let right_top = focused_pane_id(cx);
        dispatch(cx, SplitDown);
        let right_bottom = focused_pane_id(cx);

        // Assert: The row and column counts of the three panes are the values computed from their
        // respective sizes.
        for pane in [left, right_top, right_bottom] {
            let rect = pane_rect(cx, pane);
            assert_eq!(terminal_grid(cx, pane), expected_grid(cx, rect), "{pane}");
        }
        assert_ne!(terminal_grid(cx, left), whole_window);
        assert_ne!(
            terminal_grid(cx, right_top).1,
            terminal_grid(cx, left).1,
            "上下に分けたペインは、全高のペインと行数が違う"
        );
    }

    // Summary: The terminal of a tab sent to the background also changes its row and column counts
    // to fit the split pane's size.
    #[gpui::test]
    fn hidden_tab_grid_follows_split(cx: &mut TestAppContext) {
        // Arrange: Open two tabs and send the first tab to the background.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        dispatch(cx, NewTab);
        let left = focused_pane_id(cx);
        assert_eq!(active_tab(cx), 1);

        // Act: Split to the right and make the left pane narrower.
        dispatch(cx, SplitRight);

        // Assert: Both the background first tab and the foreground second tab have the values
        // computed from the left pane's size.
        let rect = pane_rect(cx, left);
        assert_eq!(tab_grid(cx, left, 0), expected_grid(cx, rect));
        assert_eq!(tab_grid(cx, left, 1), expected_grid(cx, rect));
    }

    // Summary: Resizing the window makes the row and column counts of each pane's terminal, and of
    // background tabs' terminals, follow the new pane size.
    #[gpui::test]
    fn terminal_grids_follow_window_resize(cx: &mut TestAppContext) {
        // Arrange: Split to the right, open one more tab in the left pane, and send the first tab
        // to the background.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, NewTab);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        let before = terminal_grid(cx, right);

        // Act: Make the window smaller.
        let window = cx.windows()[0];
        cx.simulate_window_resize(window, gpui::size(px(600.0), px(400.0)));
        draw_frame(cx);

        // Assert: Both the foreground terminal and the background tab have the values computed from
        // the new pane size.
        assert_ne!(terminal_grid(cx, right), before);
        for (pane, index) in [(left, 0), (left, 1), (right, 0)] {
            let rect = pane_rect(cx, pane);
            assert_eq!(tab_grid(cx, pane, index), expected_grid(cx, rect));
        }
    }

    // Summary: Moving focus to another pane in the middle of a selection drag ends the drag of the
    // original pane.
    #[gpui::test]
    fn moving_focus_to_other_pane_ends_selection_drag(cx: &mut TestAppContext) {
        // Arrange: Split to the right and go back to the left, then press the mouse button over the
        // left pane.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        dispatch(cx, SplitRight);
        dispatch(cx, FocusPaneLeft);
        let left = focused_pane_id(cx);
        let rect = pane_rect(cx, left);
        send_mouse(
            cx,
            MouseDownEvent {
                position: point(px(rect.x + 100.0), px(rect.y + 100.0)),
                modifiers: Modifiers::none(),
                button: gpui::MouseButton::Left,
                click_count: 1,
                first_mouse: false,
            },
        );
        let terminal = with_workspace(cx, |w, _, _| {
            w.panes[left].active_terminal().unwrap().clone()
        });
        assert!(terminal.read_with(cx, |terminal, _| terminal.is_dragging_selection()));

        // Act: Move focus to the right pane.
        dispatch(cx, FocusPaneRight);

        // Assert: The drag of the left pane has ended.
        assert!(!terminal.read_with(cx, |terminal, _| terminal.is_dragging_selection()));
    }

    // Summary: Closing another tab in the same pane in the middle of a selection drag ends the drag
    // of that pane's foreground tab.
    #[gpui::test]
    fn closing_other_tab_ends_selection_drag(cx: &mut TestAppContext) {
        // Arrange: Open two tabs and press the mouse button on the second tab.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        dispatch(cx, NewTab);
        let pane = focused_pane_id(cx);
        let rect = pane_rect(cx, pane);
        send_mouse(
            cx,
            MouseDownEvent {
                position: point(px(rect.x + 100.0), px(rect.y + 100.0)),
                modifiers: Modifiers::none(),
                button: gpui::MouseButton::Left,
                click_count: 1,
                first_mouse: false,
            },
        );
        let terminal = with_workspace(cx, |w, _, _| {
            w.panes[pane].active_terminal().unwrap().clone()
        });
        assert!(terminal.read_with(cx, |terminal, _| terminal.is_dragging_selection()));

        // Act: Close the first tab.
        with_workspace(cx, |workspace, window, cx| {
            workspace.close_tab(pane, 0, window, cx)
        });

        // Assert: The drag of the second tab has ended.
        assert!(!terminal.read_with(cx, |terminal, _| terminal.is_dragging_selection()));
    }

    // Summary: A single click when there is no file pane creates a new pane on the right and opens
    // in a preview tab.
    #[gpui::test]
    fn clicking_file_opens_preview_tab_in_new_pane_on_the_right(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = open_viewer_window(cx);
        let terminal_pane = focused_pane_id(cx);

        // Act: Click the `a.txt` row once.
        open_preview(cx, "a.txt");
        wait_for_files_loaded(cx);

        // Assert: One pane is added on the right, with exactly one preview tab for the file name in
        // it.
        assert_eq!(pane_ids(cx).len(), 2);
        let file_pane = only_file_pane(cx);
        assert_ne!(file_pane, terminal_pane);
        assert!(pane_rect(cx, file_pane).x > pane_rect(cx, terminal_pane).x);
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), true)]);
        assert_eq!(
            with_workspace(cx, |ws, _, cx| ws.panes[file_pane].tabs[0].title(cx)),
            "a.txt"
        );

        // Assert: The terminal pane is as it was, focus is on the tree, and the terminal pane
        // remains the pane that last had focus.
        assert_eq!(tab_count(cx, terminal_pane), 1);
        assert!(tree_has_focus_now(cx));
        assert_eq!(focused_pane_id(cx), terminal_pane);
    }

    // Summary: Clicking another file once in a row replaces the contents of the same preview tab,
    // and no pane or tab is added.
    #[gpui::test]
    fn clicking_another_file_replaces_preview_tab(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);

        // Act: Click the `b.txt` row once.
        open_preview(cx, "b.txt");
        wait_for_files_loaded(cx);

        // Assert: There are still two panes, and the contents of the one preview tab become
        // `b.txt`.
        assert_eq!(pane_ids(cx).len(), 2);
        assert_eq!(file_tabs(cx, file_pane), [("b.txt".to_owned(), true)]);
        assert!(tree_has_focus_now(cx));
    }

    // Summary: The file pane is created to the right of the pane that last had focus.
    #[gpui::test]
    fn file_pane_opens_right_of_last_focused_pane(cx: &mut TestAppContext) {
        // Arrange: Split to the right to make two terminal panes, and return focus to the left.
        let _fixture = open_viewer_window(cx);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        type_keys(cx, "cmd-alt-left");
        assert_eq!(focused_pane_id(cx), left);

        // Act: Click a file once.
        open_preview(cx, "a.txt");

        // Assert: There are three panes, and the file pane goes between the left pane and the right
        // pane.
        assert_eq!(pane_ids(cx).len(), 3);
        let file_pane = only_file_pane(cx);
        let (left_x, file_x, right_x) = (
            pane_rect(cx, left).x,
            pane_rect(cx, file_pane).x,
            pane_rect(cx, right).x,
        );
        assert!(
            left_x < file_x && file_x < right_x,
            "{left_x} {file_x} {right_x}"
        );
    }

    // Summary: If a file pane exists, files open there even when another pane has focus.
    #[gpui::test]
    fn file_opens_in_existing_file_pane_when_another_pane_is_focused(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview, focus the terminal pane, and split to the right.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);
        dispatch(cx, SplitRight);
        assert_eq!(pane_ids(cx).len(), 3);
        assert_ne!(focused_pane_id(cx), file_pane);

        // Act: Click the `b.txt` row once.
        open_preview(cx, "b.txt");

        // Assert: No pane is added, and the tab of the file pane becomes `b.txt`.
        assert_eq!(pane_ids(cx).len(), 3);
        assert_eq!(file_tabs(cx, file_pane), [("b.txt".to_owned(), true)]);
    }

    // Summary: When several panes have file tabs, the next file also opens in the pane where a file
    // was last opened.
    #[gpui::test]
    fn file_opens_in_last_used_file_pane_not_first_in_layout(cx: &mut TestAppContext) {
        // Arrange: Open two files in regular tabs and drag the first tab to the right edge, making
        // two panes with file tabs.
        let _fixture = open_viewer_window(cx);
        open_pinned(cx, "a.txt");
        open_pinned(cx, "b.txt");
        let first = only_file_pane(cx);
        let from = tab_point(cx, first, 0, 0.3);
        let to = body_point(cx, first, 0.95, 0.5);
        drag_tab(cx, from, to);
        let later = focused_pane_id(cx);
        assert_eq!(file_panes(cx), [first, later]);
        assert_eq!(file_tabs(cx, later), [("a.txt".to_owned(), false)]);

        // Act: Click `c.txt` once in the tree.
        open_preview(cx, "c.txt");

        // Assert: A preview tab is added to the pane that is later in the layout, and the first
        // pane is unchanged.
        assert_eq!(
            file_tabs(cx, later),
            [("a.txt".to_owned(), false), ("c.txt".to_owned(), true)]
        );
        assert_eq!(file_tabs(cx, first), [("b.txt".to_owned(), false)]);
    }

    fn assert_pinned_and_next_file_adds_tab(cx: &mut TestAppContext, file_pane: PaneId) {
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), false)]);
        open_preview(cx, "b.txt");
        assert_eq!(
            file_tabs(cx, file_pane),
            [("a.txt".to_owned(), false), ("b.txt".to_owned(), true)]
        );
    }

    // Summary: Double-clicking in the tree makes a regular tab, and focus moves to that tab.
    #[gpui::test]
    fn double_clicking_in_tree_pins_tab_and_focuses_it(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), true)]);

        // Act: Click the same row once more, making a double-click.
        click_file(cx, "a.txt", 2);
        wait_for_files_loaded(cx);

        // Assert: It becomes a regular tab, and focus is on the file tab.
        assert!(file_view_has_focus(cx));
        assert_eq!(focused_pane_id(cx), file_pane);

        // Assert: Opening the next file adds a tab.
        assert_pinned_and_next_file_adds_tab(cx, file_pane);
    }

    // Summary: Pressing Enter in the tree opens in a regular tab, and focus moves to that tab.
    #[gpui::test]
    fn enter_in_tree_opens_pinned_tab_and_focuses_it(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);

        // Act: Press Enter.
        type_keys(cx, "enter");

        // Assert: It becomes a regular tab, and focus is on the file tab.
        assert!(file_view_has_focus(cx));

        // Assert: Opening the next file adds a tab.
        assert_pinned_and_next_file_adds_tab(cx, file_pane);
    }

    // Summary: Even for a file merely selected in the tree, Enter opens the new file in a regular
    // tab.
    #[gpui::test]
    fn enter_on_unopened_file_opens_pinned_tab(cx: &mut TestAppContext) {
        // Arrange: Open a folder and select `a.txt` with the keys.
        let _fixture = open_viewer_window(cx);
        type_keys(cx, "cmd-shift-e");
        type_keys(cx, "down");
        assert_eq!(selected_name(cx).as_deref(), Some("a.txt"));
        let terminal_pane = focused_pane_id(cx);
        assert_eq!(pane_ids(cx).len(), 1);

        // Act: Press Enter.
        type_keys(cx, "enter");

        // Assert: It opens in a regular tab in the right pane.
        let file_pane = only_file_pane(cx);
        assert!(pane_rect(cx, file_pane).x > pane_rect(cx, terminal_pane).x);
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), false)]);
        assert!(file_view_has_focus(cx));
    }

    // Summary: Double-clicking a tab makes it a regular tab.
    #[gpui::test]
    fn double_clicking_tab_pins_it(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);

        // Act: Double-click the tab.
        let (x, y) = tab_point(cx, file_pane, 0, 0.3);
        click(cx, x, y, 2);

        // Assert: It becomes a regular tab, and opening the next file adds a tab.
        assert_pinned_and_next_file_adds_tab(cx, file_pane);
    }

    // Summary: Selecting a range inside the view makes it a regular tab.
    #[gpui::test]
    fn selecting_in_view_pins_tab(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview and wait until it is drawn.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);
        wait_for_files_loaded(cx);

        // Act: Drag over the text on line 0 (0-based).
        let (from, to) = with_workspace(cx, |workspace, window, cx| {
            let file = workspace.panes[file_pane].tabs[0].file().unwrap().read(cx);
            (file.point_of(0, 0, window), file.point_of(0, 5, window))
        });
        mouse_down(cx, f32::from(from.x), f32::from(from.y));
        mouse_move(cx, f32::from(to.x), f32::from(to.y), true);
        mouse_up(cx, f32::from(to.x), f32::from(to.y));

        // Assert: It becomes a regular tab, and opening the next file adds a tab.
        assert_pinned_and_next_file_adds_tab(cx, file_pane);
    }

    // Summary: Dragging the tab makes it a regular tab.
    #[gpui::test]
    fn dragging_tab_pins_it(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);

        // Act: Drag the tab to an empty area of the same bar.
        let from = tab_point(cx, file_pane, 0, 0.3);
        let to = tab_point(cx, file_pane, 2, 0.5);
        drag_tab(cx, from, to);

        // Assert: It becomes a regular tab, and opening the next file adds a tab.
        assert_pinned_and_next_file_adds_tab(cx, file_pane);
    }

    // Summary: Opening again a file already opened in a regular tab does not add a tab, and that
    // tab comes to the front.
    #[gpui::test]
    fn opening_same_file_again_activates_existing_tab(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in a regular tab and open `b.txt` in a regular tab.
        let _fixture = open_viewer_window(cx);
        open_pinned(cx, "a.txt");
        let file_pane = only_file_pane(cx);
        open_pinned(cx, "b.txt");
        assert_eq!(active_file(cx, file_pane).as_deref(), Some("b.txt"));
        assert_eq!(file_tabs(cx, file_pane).len(), 2);

        // Act: Open `a.txt` again in the preview.
        open_preview(cx, "a.txt");

        // Assert: There are still two tabs, and `a.txt` comes to the front. Both remain regular
        // tabs.
        assert_eq!(
            file_tabs(cx, file_pane),
            [("a.txt".to_owned(), false), ("b.txt".to_owned(), false)]
        );
        assert_eq!(active_file(cx, file_pane).as_deref(), Some("a.txt"));

        // Act: Open a preview tab, then open it in the preview once more.
        open_preview(cx, "c.txt");
        open_preview(cx, "c.txt");

        // Assert: The tabs stop at three.
        assert_eq!(file_tabs(cx, file_pane).len(), 3);
        assert_eq!(active_file(cx, file_pane).as_deref(), Some("c.txt"));
    }

    // Summary: Reopening in a regular tab a file open in the preview makes it a regular tab.
    #[gpui::test]
    fn reopening_preview_file_normally_pins_it(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        let file_pane = only_file_pane(cx);

        // Act: Reopen it with Enter.
        type_keys(cx, "enter");

        // Assert: There is still one tab, and it is a regular tab.
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), false)]);
    }

    // Summary: Typing into a file opened in a preview tab makes it a regular tab.
    #[gpui::test]
    fn typing_in_a_preview_tab_pins_it(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in the preview and move focus to the file view.
        let _fixture = open_viewer_window(cx);
        open_preview(cx, "a.txt");
        wait_for_files_loaded(cx);
        let file_pane = only_file_pane(cx);
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), true)]);
        with_workspace(cx, |workspace, window, cx| {
            let pane = &workspace.panes[file_pane];
            let file = pane.tabs[pane.active].file().unwrap();
            window.focus(&file.read(cx).focus_handle().clone(), cx);
        });

        // Act: Type one character.
        type_keys(cx, "x");

        // Assert: The character goes in and it becomes a regular tab.
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), false)]);
        assert_eq!(
            with_workspace(cx, |workspace, _, cx| {
                let pane = &workspace.panes[file_pane];
                pane.tabs[pane.active].file().unwrap().read(cx).text()
            }),
            Some("xalpha one\nalpha two\n".to_owned())
        );
    }

    // Summary: File tabs switch with Cmd+Shift+] and close without a confirmation.
    #[gpui::test]
    fn file_tabs_switch_and_close_without_asking(cx: &mut TestAppContext) {
        // Arrange: Open two files in regular tabs.
        let _fixture = open_viewer_window(cx);
        open_pinned(cx, "a.txt");
        open_pinned(cx, "b.txt");
        let file_pane = only_file_pane(cx);

        // Act: Click the first tab.
        let (x, y) = tab_point(cx, file_pane, 0, 0.3);
        click(cx, x, y, 1);

        // Assert: The first tab comes to the front and has focus.
        assert_eq!(active_file(cx, file_pane).as_deref(), Some("a.txt"));
        assert!(file_view_has_focus(cx));

        // Act: Press Cmd+Shift+].
        type_keys(cx, "cmd-shift-]");

        // Assert: The second tab comes to the front and has focus.
        assert_eq!(active_file(cx, file_pane).as_deref(), Some("b.txt"));
        assert!(file_view_has_focus(cx));

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: No confirmation appears, and only that tab closes.
        assert!(!cx.has_pending_prompt());
        assert_eq!(file_tabs(cx, file_pane), [("a.txt".to_owned(), false)]);

        // Act: Close the remaining tab too.
        dispatch(cx, CloseTab);

        // Assert: No confirmation appears, and the file pane closes.
        assert!(!cx.has_pending_prompt());
        assert_eq!(pane_ids(cx).len(), 1);
    }

    fn hundred_lines_project() -> (TempDir, PathBuf) {
        let (dir, path) = folder("proj");
        let text: String = (1..=100)
            .map(|number| {
                if number == 50 {
                    format!("line 50 {}\n", "x".repeat(300))
                } else {
                    format!("line {number}\n")
                }
            })
            .collect();
        fs::write(path.join("long.txt"), text).unwrap();
        (dir, path)
    }

    fn assert_centered(
        view: &Entity<FileView>,
        line: usize,
        cx: &mut TestAppContext,
        handle: WindowHandle<Workspace>,
    ) {
        let (top, height, line_height) = in_window(cx, handle, |_, window, cx| {
            let view = view.read(cx);
            let (bounds, line_height) = view.viewport();
            let top = view.point_of(line, 0, window).y - px(2.0) - bounds.top();
            (
                f32::from(top),
                f32::from(bounds.size.height),
                f32::from(line_height),
            )
        });
        assert!(
            (top - (height - line_height) / 2.0).abs() < 1.0,
            "行の上端 {top}、高さ {height}、行の高さ {line_height}"
        );
    }

    // Summary: Opening with a line and column specified scrolls, after loading, so the line is
    // vertically in the middle and selected and the column is horizontally visible.
    #[gpui::test]
    fn opening_with_position_centers_and_selects_the_line(cx: &mut TestAppContext) {
        // Arrange: Open a folder with a file of 100 lines.
        let _fixture = setup(cx);
        let (_dir, path) = hundred_lines_project();
        open_active_window(cx, Some(&path));
        let handle = window_with_folder(cx, Some(&path));

        // Act: Open it with line 50 (1-based) and column 20 (1-based) specified.
        open_file_now(cx, file_spec(&path.join("long.txt"), Some(50), Some(20)));
        wait_for_window_files_loaded(cx, handle);

        // Assert: Line 50 (1-based) is in the middle and selected, and it does not scroll
        // horizontally.
        let view = active_file_view(cx, handle);
        assert_centered(&view, 49, cx, handle);
        assert_eq!(
            view.read_with(cx, |view, _| view.selected()),
            Some(format!("line 50 {}", "x".repeat(300)))
        );
        assert_eq!(
            view.read_with(cx, |view, _| f32::from(view.scroll().x)),
            0.0
        );

        // Act: Reopen the same file with line 50 (1-based) and column 250 (1-based) specified.
        open_file_now(cx, file_spec(&path.join("long.txt"), Some(50), Some(250)));
        draw_window(cx, handle);

        // Assert: Column 250 (1-based) is within the horizontally visible range.
        let (scroll_x, x, visible) = in_window(cx, handle, |_, window, cx| {
            let view = view.read(cx);
            let (bounds, _) = view.viewport();
            let x = view.point_of(49, "line 50 ".len() + 250 - 8, window).x;
            (view.scroll().x, x, bounds.right())
        });
        assert!(scroll_x > px(0.0));
        assert!(
            x < visible,
            "the column is to the right of the visible range: {x:?} {visible:?}"
        );
        assert_eq!(all_file_tabs(cx, handle), [("long.txt".to_owned(), false)]);
    }

    // Summary: Specifying a line beyond the file's line count gives the last line.
    #[gpui::test]
    fn position_beyond_the_end_selects_the_last_line(cx: &mut TestAppContext) {
        // Arrange: Open a folder with a file of 100 lines.
        let _fixture = setup(cx);
        let (_dir, path) = hundred_lines_project();
        open_active_window(cx, Some(&path));
        let handle = window_with_folder(cx, Some(&path));

        // Act: Open it with line 999 (1-based) specified.
        open_file_now(cx, file_spec(&path.join("long.txt"), Some(999), None));
        wait_for_window_files_loaded(cx, handle);

        // Assert: The last line, line 100 (1-based), is selected and in the middle.
        let view = active_file_view(cx, handle);
        assert_eq!(
            view.read_with(cx, |view, _| view.selected()),
            Some("line 100".to_owned())
        );
        assert_centered(&view, 99, cx, handle);
    }

    // Summary: Reopening a tab that was opened without a position, this time with a position,
    // moves to that line.
    #[gpui::test]
    fn reopening_an_open_file_with_position_moves_to_it(cx: &mut TestAppContext) {
        // Arrange: Open without specifying a position.
        let _fixture = setup(cx);
        let (_dir, path) = hundred_lines_project();
        open_active_window(cx, Some(&path));
        let handle = window_with_folder(cx, Some(&path));
        open_file_now(cx, file_spec(&path.join("long.txt"), None, None));
        wait_for_window_files_loaded(cx, handle);
        let view = active_file_view(cx, handle);
        assert_eq!(view.read_with(cx, |view, _| view.selected()), None);

        // Act: Reopen with line 70 (1-based) specified.
        open_file_now(cx, file_spec(&path.join("long.txt"), Some(70), None));
        draw_window(cx, handle);

        // Assert: No tab is added, and line 70 (1-based) is selected and in the middle.
        assert_eq!(all_file_tabs(cx, handle), [("long.txt".to_owned(), false)]);
        assert_eq!(
            view.read_with(cx, |view, _| view.selected()),
            Some("line 70".to_owned())
        );
        assert_centered(&view, 69, cx, handle);
    }

    // Summary: Cmd+F on a file tab opens the search field and moves focus to its input, and Esc
    // closes it and returns focus to the tab.
    #[gpui::test]
    fn cmd_f_in_a_file_tab_opens_and_escape_closes_the_find_bar(cx: &mut TestAppContext) {
        // Arrange: Open a file of 100 lines in a tab.
        let _fixture = setup(cx);
        let (_dir, path) = hundred_lines_project();
        open_active_window(cx, Some(&path));
        let handle = window_with_folder(cx, Some(&path));
        open_file_now(cx, file_spec(&path.join("long.txt"), None, None));
        wait_for_window_files_loaded(cx, handle);
        let view = active_file_view(cx, handle);
        assert!(file_has_focus(cx, handle));

        // Act: Press Cmd+F.
        type_keys(cx, "cmd-f");

        // Assert: The field opens and the input has focus.
        assert!(view.read_with(cx, |view, _| view.find_open()));
        assert!(in_window(cx, handle, |_, window, cx| view
            .read(cx)
            .find_input_has_focus(window, cx)));

        // Act: Press Esc.
        type_keys(cx, "escape");

        // Assert: The field closes and focus returns to the file tab.
        assert!(!view.read_with(cx, |view, _| view.find_open()));
        assert!(file_has_focus(cx, handle));
    }

    // Summary: Even when Cmd+F is pressed on a terminal tab, Cmd+F does not reach the shell and no
    // file tab opens.
    #[gpui::test]
    fn cmd_f_in_a_terminal_tab_does_nothing(cx: &mut TestAppContext) {
        // Arrange: Open a shell that puts the terminal in raw mode and writes out the first byte in
        // hexadecimal.
        let fixture = setup_with_script(
            cx,
            "stty raw -echo; echo \"$$ $(pwd -P)\" >> \"$LOG\"; dd bs=1 count=1 2>/dev/null | od -An -tx1 > \"$LOG.byte\"; sleep 60",
        );
        open_active_window(cx, None);
        started(&fixture, 1);
        let output = PathBuf::from(format!("{}.byte", fixture.log.display()));

        // Act: Press Escape after Cmd+F.
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "cmd-f escape");

        // Assert: The first thing the shell receives is the Escape 1b, and there is no file tab.
        assert_eventually(cx, "the condition was not met", |_| {
            fs::read_to_string(&output).is_ok_and(|text| text.trim() == "1b")
        });
        assert!(file_panes(cx).is_empty());
    }

    fn conflict_bar_is_shown(cx: &mut TestAppContext) -> bool {
        draw_frame(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();
        visual.debug_bounds("conflict-keep").is_some()
    }

    // Summary: Within the workspace, pressing the bar's Keep Edits button makes the bar
    // disappear, and the following keystrokes go into the document.
    #[gpui::test]
    fn keep_button_in_a_workspace_hides_the_bar_and_keeps_typing(cx: &mut TestAppContext) {
        // Arrange: Put `a.txt` in conflict and place the pointer over the button.
        let _fixture = open_viewer_window(cx);
        let dir = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        make_first_tab_conflicted(cx, &dir);
        let (x, y) = conflict_button_center(cx, "conflict-keep");
        mouse_move(cx, x, y, false);

        // Act: Press the Keep Edits button.
        mouse_down(cx, x, y);
        mouse_move(cx, x, y, true);
        mouse_up(cx, x, y);

        // Assert: The bar disappears.
        assert!(!conflict_bar_is_shown(cx));

        // Act: Type one character.
        type_keys(cx, "y");

        // Assert: The character goes into the document.
        let text = with_workspace(cx, |workspace, _, cx| {
            let file = workspace.panes.focused_pane().tabs[0]
                .file()
                .unwrap()
                .clone();
            file.read(cx).text().unwrap()
        });
        assert!(text.contains('y'));
    }

    // Summary: Within the workspace, pressing the bar's Reload button makes the document
    // the disk contents and the bar disappears.
    #[gpui::test]
    fn reload_button_in_a_workspace_takes_the_disk_content(cx: &mut TestAppContext) {
        // Arrange: Put `a.txt` in conflict and place the pointer over the button.
        let _fixture = open_viewer_window(cx);
        let dir = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        make_first_tab_conflicted(cx, &dir);
        let (x, y) = conflict_button_center(cx, "conflict-reload");
        mouse_move(cx, x, y, false);

        // Act: Press the Reload button.
        click(cx, x, y, 1);

        // Assert: The bar disappears and the document becomes the disk contents.
        assert!(!conflict_bar_is_shown(cx));
        let text = with_workspace(cx, |workspace, _, cx| {
            let file = workspace.panes.focused_pane().tabs[0]
                .file()
                .unwrap()
                .clone();
            file.read(cx).text().unwrap()
        });
        assert_eq!(text, "theirs\n");
    }

    // Summary: Even in the right pane of a window split left and right, pressing the bar's
    // Keep Edits button makes the bar disappear.
    #[gpui::test]
    fn keep_button_in_a_split_workspace_hides_the_bar(cx: &mut TestAppContext) {
        // Arrange: Split to the right, put `a.txt` in conflict, and place the pointer over the
        // button.
        let _fixture = open_viewer_window(cx);
        let dir = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        dispatch(cx, SplitRight);
        edit_file_tab(cx, "a.txt");
        make_tab_conflicted(cx, &dir, "a.txt");
        let (x, y) = conflict_button_center(cx, "conflict-keep");
        mouse_move(cx, x, y, false);

        // Act: Press the Keep Edits button.
        click(cx, x, y, 1);

        // Assert: The bar disappears.
        assert!(!conflict_bar_is_shown(cx));
    }
}
