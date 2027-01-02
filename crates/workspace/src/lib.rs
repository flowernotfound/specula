//! Work of a single window (folder, panes, tabs, sidebar, and the confirmation when closing the
//! window).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::{
    Action, App, AppContext, Context, FocusHandle, Global, KeyBinding, Task, Window, WindowHandle,
    WindowOptions, actions,
};
use session::Command;

use crate::pane_tree::{Layout, Rect};
use crate::tab_drag::DropTarget;
use settings::SettingsError;
use ui::perf::{self, MemoryTotal, Perf, REPORT_INTERVAL};
use ui::settings::settings_errors;

mod architecture;
mod closing;
mod drag;
mod finder;
#[cfg(test)]
mod image_tests;
mod pane_tree;
mod panes;
mod preview;
mod renaming;
mod render;
mod restoring;
mod sidebar_frame;
#[cfg(test)]
mod svg_tests;
mod tab_drag;
mod tabs;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
mod texts;
mod title_bar;
mod trashing;
mod watching;

use drag::DividerDrag;
use finder::{FileList, OpenFinder};
use panes::{Pane, Panes};
use render::content_top;
use restoring::Plan;
use sidebar_frame::Sidebar;
use tabs::{Tab, start_tab, start_tab_or_failure};
use title_bar::title_for;
use title_bar::window_options;
use watching::Watch;

pub const DEFAULT_TITLE: &str = "Specula";
pub use closing::RunningProcess;
pub use title_bar::restart_to_update_label;

const TITLE_BAR_HEIGHT_PX: f32 = 34.0;

const TAB_BAR_HEIGHT_PX: f32 = 32.0;
const TAB_FONT_SIZE_PX: f32 = 12.0;

const DIVIDER_PX: f32 = 1.0;
const DIVIDER_GRAB_PX: f32 = 5.0;

const MIN_PANE_WIDTH_PX: f32 = 120.0;

actions!(
    specula,
    [
        CloseWindow,
        OpenSettings,
        RestartToUpdate,
        Minimize,
        Zoom,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        SelectLastTab,
        SplitRight,
        SplitDown,
        FocusPaneLeft,
        FocusPaneRight,
        FocusPaneUp,
        FocusPaneDown,
        ToggleSidebar,
        FocusFileTree,
        FocusSearch,
        ToggleFileFinder,
        TogglePreview,
        OpenPreviewToSide,
        OpenArchitecture
    ]
);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = specula, no_json)]
pub struct SelectTab(pub usize);

const SELECT_TAB_KEYS: [&str; 8] = [
    "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8",
];

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-9", SelectLastTab, None),
        KeyBinding::new("cmd-d", SplitRight, None),
        KeyBinding::new("cmd-shift-d", SplitDown, None),
        KeyBinding::new("cmd-alt-left", FocusPaneLeft, None),
        KeyBinding::new("cmd-alt-right", FocusPaneRight, None),
        KeyBinding::new("cmd-alt-up", FocusPaneUp, None),
        KeyBinding::new("cmd-alt-down", FocusPaneDown, None),
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-shift-e", FocusFileTree, None),
        KeyBinding::new("cmd-shift-f", FocusSearch, None),
        KeyBinding::new("cmd-p", ToggleFileFinder, None),
        KeyBinding::new("cmd-shift-v", TogglePreview, None),
        KeyBinding::new("cmd-k v", OpenPreviewToSide, None),
        KeyBinding::new("cmd-shift-a", OpenArchitecture, None),
    ]);
    cx.bind_keys(
        SELECT_TAB_KEYS
            .into_iter()
            .enumerate()
            .map(|(index, key)| KeyBinding::new(key, SelectTab(index), None)),
    );
}

/// Pass it to this function right after `open_window` has built the `WindowOptions`.
pub struct OnWindowOptions(pub fn(&WindowOptions));

impl Global for OnWindowOptions {}

/// Opens one window. When `folder` is `None`, the window has no folder. `after_open` is called
/// synchronously right after the `Workspace` is created and before the window opens. Right after
/// the request to open the window, the app is brought to the front. The returned `Task` yields a
/// `WindowHandle` if the window opened and an `Err` if it did not. Dropping the `Task` cancels the
/// request, so call `detach` if you do not wait for it.
pub fn open_window(
    folder: Option<PathBuf>,
    cx: &mut App,
    after_open: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Task<gpui::Result<WindowHandle<Workspace>>> {
    open_window_with(folder, None, cx, after_open)
}

/// Opens one window the way `saved` was when it was saved, in the folder of `saved`.
pub fn open_restored_window(
    saved: restore::Window,
    cx: &mut App,
    after_open: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Task<gpui::Result<WindowHandle<Workspace>>> {
    open_window_with(saved.folder.clone(), Some(saved), cx, after_open)
}

fn open_window_with(
    folder: Option<PathBuf>,
    saved: Option<restore::Window>,
    cx: &mut App,
    after_open: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Task<gpui::Result<WindowHandle<Workspace>>> {
    let mut options = window_options(folder.as_deref());
    if let Some(saved) = &saved {
        restoring::place_window(&mut options, saved.bounds.as_ref(), cx);
    }
    if let Some(observe) = cx.try_global::<OnWindowOptions>().map(|observe| observe.0) {
        observe(&options);
    }
    #[cfg(any(test, feature = "test-support"))]
    let faulted_folder = folder.clone();
    let build = move |window: &mut Window, cx: &mut App| {
        let restored = saved.is_some();
        let workspace = cx.new(|cx| Workspace::new(folder, saved.as_ref(), window, cx));
        workspace.update(cx, |workspace, cx| {
            if restored {
                workspace.focus_active(window, cx);
            }
            after_open(workspace, window, cx)
        });
        workspace
    };
    #[cfg(any(test, feature = "test-support"))]
    let opening = test_support::open_with_fault(faulted_folder.as_deref(), options, build, cx);
    #[cfg(not(any(test, feature = "test-support")))]
    let opening = cx.open_window(options, build);
    cx.activate(true);
    opening
}

pub struct Launch {
    pub command: Command,
    pub home: Option<PathBuf>,
    pub perf: Option<Perf>,
    /// Shows the path in the file manager. It can block.
    pub reveal: fn(&Path) -> io::Result<()>,
    /// Moves the path to the Trash. It can block.
    pub trash: fn(&Path) -> io::Result<()>,
}

impl Global for Launch {}

pub struct Workspace {
    pub folder: Option<PathBuf>,
    sidebar: Option<Sidebar>,
    folder_watch: Option<Watch>,
    sidebar_drag: bool,
    panes: Panes,
    divider_drag: Option<DividerDrag>,
    drop_target: Option<DropTarget>,
    focus_handle: FocusHandle,
    prompt_open: bool,
    trashing: HashSet<PathBuf>,
    hovered_tab: Option<u64>,
    perf: Option<Perf>,
    file_list: FileList,
    recent: Vec<PathBuf>,
    finder: Option<OpenFinder>,
    title: String,
    title_bar_pressed: bool,
    dismissed_errors: Option<Vec<SettingsError>>,
}

fn terminal_area(pane: &Rect) -> (f32, f32) {
    (pane.width, (pane.height - TAB_BAR_HEIGHT_PX).max(0.0))
}

fn pane_area(window: &Window, sidebar: Option<&Sidebar>, top: f32) -> Rect {
    let viewport = window.viewport_size();
    let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
    let left = sidebar
        .filter(|sidebar| sidebar.visible)
        .map_or(0.0, |sidebar| sidebar.width_in(width) + DIVIDER_PX);
    Rect::new(left, top, width - left, height - top)
}

impl Workspace {
    pub(crate) fn new(
        folder: Option<PathBuf>,
        saved: Option<&restore::Window>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Workspace {
        let sidebar = folder
            .clone()
            .map(|folder| Sidebar::new(folder, window, cx));
        let top = content_top(!settings_errors(cx).is_empty());
        let area = pane_area(window, sidebar.as_ref(), top);
        let folder_watch = folder
            .as_deref()
            .and_then(|folder| Watch::folder(folder, cx));
        let panes = match saved {
            Some(saved) => {
                Plan::of(saved).start(folder.as_deref(), folder_watch.as_ref(), area, window, cx)
            }
            None => {
                let tab = start_tab_or_failure(folder.as_deref(), terminal_area(&area), window, cx);
                Panes::new(Pane::single(tab))
            }
        };
        let title = title_for(folder.as_deref());
        window.set_window_title(&title);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |workspace, cx| {
                workspace.should_close_window(window, cx)
            })
            .unwrap_or(true)
        });
        let perf = cx.global_mut::<Launch>().perf.take();
        if perf.is_some() {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(REPORT_INTERVAL).await;
                    if this
                        .update_in(cx, |workspace, window, cx| {
                            workspace.report_perf(window, cx)
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            })
            .detach();
        }
        Workspace {
            folder,
            sidebar,
            folder_watch,
            sidebar_drag: false,
            panes,
            divider_drag: None,
            drop_target: None,
            focus_handle: cx.focus_handle(),
            prompt_open: false,
            trashing: HashSet::new(),
            hovered_tab: None,
            perf,
            file_list: FileList::default(),
            recent: Vec::new(),
            finder: None,
            title,
            title_bar_pressed: false,
            dismissed_errors: None,
        }
    }

    fn report_perf(&mut self, window: &Window, cx: &App) {
        let Some(perf) = self.perf.as_mut() else {
            return;
        };
        let tick = perf.tick(Instant::now());
        perf::emit(&perf::format_frames(
            &tick.frames,
            window.refresh_interval(cx),
        ));
        if tick.memory_due {
            perf::emit(&perf::format_memory(&self.memory_total(cx)));
        }
    }

    fn memory_total(&self, cx: &App) -> MemoryTotal {
        let mut total = MemoryTotal::default();
        let terminals = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(Tab::terminal);
        for terminal in terminals {
            match terminal.read(cx).memory_usage() {
                Ok(usage) => total.add(&usage),
                Err(error) => log::warn!("failed to read the Terminal memory: {error}"),
            }
        }
        total
    }

    fn perf_on_render(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(perf) = self.perf.as_mut() else {
            return;
        };
        perf.record_frame(Instant::now());
        if perf.take_startup_pending() {
            let workspace = cx.entity();
            perf::after_next_draw(window, move |_, cx| {
                workspace.update(cx, |workspace, _| {
                    if let Some(perf) = &workspace.perf {
                        perf::emit(&perf.startup_line(Instant::now()));
                    }
                });
            });
        }
    }

    fn perf_on_key_down(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(perf) = self.perf.as_mut() else {
            return;
        };
        if perf.key_down(Instant::now()) {
            let workspace = cx.entity();
            perf::after_next_draw(window, move |_, cx| {
                workspace.update(cx, |workspace, _| {
                    if let Some(line) = workspace
                        .perf
                        .as_mut()
                        .and_then(|perf| perf.input_line(Instant::now()))
                    {
                        perf::emit(&line);
                    }
                });
            });
        }
    }

    pub fn replace_with_folder(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sidebar = Sidebar::new(folder.clone(), window, cx);
        let area = terminal_area(&pane_area(
            window,
            Some(&sidebar),
            content_top(self.banner_visible(cx)),
        ));
        match start_tab(Some(&folder), area, window, cx) {
            Ok(tab) => {
                self.sidebar = Some(sidebar);
                self.folder_watch = Watch::folder(&folder, cx);
                self.sidebar_drag = false;
                self.finder = None;
                self.file_list = FileList::default();
                self.panes = Panes::new(Pane::single(tab));
                self.divider_drag = None;
                self.title = title_for(Some(&folder));
                window.set_window_title(&self.title);
                self.folder = Some(folder);
                cx.notify();
            }
            Err(error) => log::error!("{error}"),
        }
    }

    fn layout(&self, window: &Window, cx: &App) -> Layout {
        self.panes.layout(self.pane_area(window, cx), DIVIDER_PX)
    }

    fn pane_area(&self, window: &Window, cx: &App) -> Rect {
        pane_area(
            window,
            self.sidebar.as_ref(),
            content_top(self.banner_visible(cx)),
        )
    }

    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.panes.focused_pane();
        let handle = pane
            .tabs
            .get(pane.active)
            .and_then(|tab| tab.content_focus_handle(cx))
            .unwrap_or_else(|| self.focus_handle.clone());
        if pane
            .tabs
            .get(pane.active)
            .is_some_and(|tab| tab.shows_file())
        {
            self.panes.set_last_file_pane(self.panes.focused());
        }
        window.focus(&handle, cx);
    }
}
