//! Helpers used by the tests of several modules.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext, Context, DisplayId, Entity, EntityId, Global, Hsla,
    InputEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, Task,
    TestAppContext, VisualTestContext, Window, WindowBounds, WindowHandle, WindowOptions, point,
    px,
};
use session::Command;
use tempfile::TempDir;
use watch::Changes;

use crate::pane_tree::{PaneId, Rect};
use architecture_view::ArchitectureView;
use file_view::FileView;
use image_view::ImageView;
use markdown_view::MarkdownView;
use project::Position;
use sidebar::file_tree::{ROW_HEIGHT_PX, RowKind};
use sidebar::search_panel::{SearchPanel, SearchState};
use terminal_view::TerminalView;
use ui::mono_font::Metrics;
use ui::test_support::{assert_eventually, draw_frame};
use ui::theme::Theme;

use super::render::TAB_WIDTH_PX;
use super::sidebar_frame::{
    SIDEBAR_DEFAULT_WIDTH_PX, SIDEBAR_MODE_BAR_HEIGHT_PX, SIDEBAR_MODE_BUTTON_PX,
    SIDEBAR_MODE_FRAME_PADDING_PX, SIDEBAR_MODE_INSET_PX,
};
use super::tabs::{RenderedView, Tab, TabContent};
use super::terminal_area;
use super::title_bar::{OnTitleBarPress, TitleBarPress};
use super::watching::OnFileWatchBatch;
use super::*;

pub struct Fixture {
    pub log: PathBuf,
    pub home: TempDir,
    pub _dir: TempDir,
}

thread_local! {
    pub static OPENED_WINDOW_OPTIONS: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    pub static OPENED_WINDOW_PLACEMENTS: std::cell::RefCell<Vec<(Option<WindowBounds>, Option<DisplayId>)>> = const { std::cell::RefCell::new(Vec::new()) };
    pub static TITLE_BAR_OPERATIONS: std::cell::RefCell<Vec<TitleBarPress>> = const { std::cell::RefCell::new(Vec::new()) };
    pub static REVEALED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
    pub static TRASHED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
    pub static FAKE_TRASH_DIR: std::cell::RefCell<PathBuf> = const { std::cell::RefCell::new(PathBuf::new()) };
    pub static FAKE_TRASH_FAILURE: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    pub static FILE_WATCH_CHANGES: std::cell::RefCell<Vec<(PathBuf, watch::Changes)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn record_window_options(options: &WindowOptions) {
    OPENED_WINDOW_OPTIONS.with(|opened| *opened.borrow_mut() = format!("{options:?}"));
    OPENED_WINDOW_PLACEMENTS.with(|opened| {
        opened
            .borrow_mut()
            .push((options.window_bounds, options.display_id))
    });
}

fn record_file_watch_changes(watched: &Path, changes: &watch::Changes) {
    FILE_WATCH_CHANGES.with(|recorded| {
        recorded
            .borrow_mut()
            .push((watched.to_path_buf(), changes.clone()))
    });
}

fn record_reveal(path: &Path) -> std::io::Result<()> {
    REVEALED.with(|revealed| revealed.borrow_mut().push(path.to_path_buf()));
    Ok(())
}

fn fake_trash(path: &Path) -> std::io::Result<()> {
    if let Some(message) = FAKE_TRASH_FAILURE.get() {
        return Err(std::io::Error::other(message));
    }
    let count = TRASHED.with(|trashed| {
        trashed.borrow_mut().push(path.to_path_buf());
        trashed.borrow().len()
    });
    FAKE_TRASH_DIR.with(|dir| fs::rename(path, dir.borrow().join(count.to_string())))
}

fn record_title_bar_press(press: TitleBarPress) {
    TITLE_BAR_OPERATIONS.with(|operations| operations.borrow_mut().push(press));
}

pub const LOG_LINE: &str = "echo \"$$ $(pwd -P)\" >> \"$LOG\"";

pub fn setup(cx: &mut TestAppContext) -> Fixture {
    setup_with_script(cx, &format!("{LOG_LINE}; exec sleep 60"))
}

pub fn setup_with_script(cx: &mut TestAppContext, script: &str) -> Fixture {
    let fixture = setup_without_keys(cx, script);
    cx.update(bind_view_keys);
    fixture
}

/// Sets up a test without registering the screen's key bindings.
pub fn setup_without_keys(cx: &mut TestAppContext, script: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let command = Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .env("LOG", &log);
    let home_path = home.path().canonicalize().unwrap();
    cx.executor().allow_parking();
    cx.update(|cx| {
        ui::test_support::install_defaults(cx);
        cx.set_global(Launch {
            command,
            home: Some(home_path),
            perf: None,
            reveal: record_reveal,
            trash: fake_trash,
        });
        cx.set_global(OnWindowOptions(record_window_options));
        cx.set_global(OnTitleBarPress(record_title_bar_press));
        cx.set_global(OnFileWatchBatch(record_file_watch_changes));
    });
    OPENED_WINDOW_OPTIONS.with(|opened| opened.borrow_mut().clear());
    OPENED_WINDOW_PLACEMENTS.with(|opened| opened.borrow_mut().clear());
    TITLE_BAR_OPERATIONS.with(|operations| operations.borrow_mut().clear());
    FILE_WATCH_CHANGES.with(|recorded| recorded.borrow_mut().clear());
    REVEALED.with(|revealed| revealed.borrow_mut().clear());
    TRASHED.with(|trashed| trashed.borrow_mut().clear());
    FAKE_TRASH_FAILURE.set(None);
    let trash_dir = dir.path().join("trash");
    fs::create_dir(&trash_dir).unwrap();
    FAKE_TRASH_DIR.with(|path| *path.borrow_mut() = trash_dir);
    Fixture {
        log,
        home,
        _dir: dir,
    }
}

fn bind_view_keys(cx: &mut App) {
    ui::shared_actions::bind_keys(cx);
    ui::context_menu::bind_keys(cx);
    bind_keys(cx);
    sidebar::search_panel::bind_keys(cx);
    sidebar::file_finder::bind_keys(cx);
    ui::text_input::bind_keys(cx);
    sidebar::file_tree::bind_keys(cx);
    ui::find_bar::bind_keys(cx);
    file_view::bind_keys(cx);
    markdown_view::bind_keys(cx);
    architecture_view::bind_keys(cx);
    image_view::bind_keys(cx);
}

pub fn folder(name: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::create_dir(&path).unwrap();
    let path = path.canonicalize().unwrap();
    (dir, path)
}

pub fn locked_folder() -> (LockedDir, PathBuf) {
    let (dir, path) = folder("locked");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    (
        LockedDir {
            path: path.clone(),
            _dir: dir,
        },
        path,
    )
}

pub struct LockedDir {
    pub path: PathBuf,
    pub _dir: TempDir,
}

impl Drop for LockedDir {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
    }
}

pub fn started(fixture: &Fixture, count: usize) -> Vec<(String, PathBuf)> {
    let mut text = String::new();
    let mut lines = Vec::new();
    assert!(
        test_wait::wait_until(|| {
            text = fs::read_to_string(&fixture.log).unwrap_or_default();
            lines = text
                .lines()
                .filter_map(|line| line.split_once(' '))
                .map(|(pid, cwd)| (pid.to_owned(), PathBuf::from(cwd)))
                .collect();
            lines.len() >= count
        }),
        "{count} shells did not start: {text:?}"
    );
    lines
}

pub fn is_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

pub fn wait_until_dead(pid: &str) -> bool {
    test_wait::wait_until(|| !is_alive(pid))
}

pub fn window_count(cx: &TestAppContext) -> usize {
    cx.windows().len()
}

pub fn folders(cx: &mut TestAppContext) -> Vec<Option<PathBuf>> {
    cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<Workspace>())
            .map(|handle| handle.read(cx).unwrap().folder.clone())
            .collect()
    })
}

pub fn activate_first_window(cx: &mut TestAppContext) {
    let window: AnyWindowHandle = cx.windows()[0];
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
}

pub fn close_first_window(cx: &mut TestAppContext) {
    let window: AnyWindowHandle = cx.windows()[0];
    cx.dispatch_action(window, CloseWindow);
    cx.run_until_parked();
}

pub fn workspace_handle(cx: &TestAppContext) -> WindowHandle<Workspace> {
    cx.windows()[0].downcast::<Workspace>().unwrap()
}

pub fn with_workspace<R>(
    cx: &mut TestAppContext,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
) -> R {
    let handle = workspace_handle(cx);
    cx.update(|cx| handle.update(cx, |workspace, window, cx| f(workspace, window, cx)))
        .unwrap()
}

pub fn dispatch(cx: &mut TestAppContext, action: impl gpui::Action) {
    let window = cx.windows()[0];
    cx.dispatch_action(window, action);
    cx.run_until_parked();
    draw_frame(cx);
}

pub fn open_active_window(cx: &mut TestAppContext, folder: Option<&PathBuf>) {
    open(cx, folder);
    activate_first_window(cx);
}

pub fn tab_ids(cx: &mut TestAppContext) -> Vec<EntityId> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .focused_pane()
            .tabs
            .iter()
            .map(|tab| tab.terminal().unwrap().entity_id())
            .collect()
    })
}

pub fn active_tab(cx: &mut TestAppContext) -> usize {
    with_workspace(cx, |workspace, _, _| workspace.panes.focused_pane().active)
}

pub fn pane_ids(cx: &mut TestAppContext) -> Vec<PaneId> {
    with_workspace(cx, |workspace, _, _| workspace.panes.leaves())
}

pub fn focused_pane_id(cx: &mut TestAppContext) -> PaneId {
    with_workspace(cx, |workspace, _, _| workspace.panes.focused())
}

pub fn pane_rect(cx: &mut TestAppContext, pane: PaneId) -> Rect {
    with_workspace(cx, |workspace, window, cx| {
        workspace.layout(window, cx).pane(pane).unwrap()
    })
}

pub fn tab_count(cx: &mut TestAppContext, pane: PaneId) -> usize {
    with_workspace(cx, |workspace, _, _| workspace.panes[pane].tabs.len())
}

pub fn terminal_grid(cx: &mut TestAppContext, pane: PaneId) -> (u16, u16) {
    with_workspace(cx, |workspace, _, cx| {
        let terminal = workspace.panes[pane].active_terminal().unwrap();
        terminal.read(cx).grid()
    })
}

pub fn focused_terminal_has_focus(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, window, cx| {
        workspace
            .panes
            .focused_pane()
            .active_terminal()
            .unwrap()
            .read(cx)
            .focus_handle()
            .is_focused(window)
    })
}

pub fn send_mouse(cx: &mut TestAppContext, event: impl InputEvent) {
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(event.to_platform_input(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    draw_frame(cx);
}

pub fn right_click(cx: &mut TestAppContext, y: f32) {
    let position = point(px(60.0), px(y));
    send_mouse(
        cx,
        MouseDownEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Right,
            click_count: 1,
            first_mouse: false,
        },
    );
    send_mouse(
        cx,
        MouseUpEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Right,
            click_count: 1,
        },
    );
}

pub fn click(cx: &mut TestAppContext, x: f32, y: f32, click_count: usize) {
    send_mouse(
        cx,
        MouseDownEvent {
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count,
            first_mouse: false,
        },
    );
    send_mouse(
        cx,
        MouseUpEvent {
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count,
        },
    );
}

pub fn drag_divider_to_x(cx: &mut TestAppContext, from_x: f32, to_x: f32, y: f32) {
    send_mouse(
        cx,
        MouseDownEvent {
            position: point(px(from_x), px(y)),
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        },
    );
    send_mouse(
        cx,
        MouseMoveEvent {
            position: point(px(to_x), px(y)),
            pressed_button: Some(gpui::MouseButton::Left),
            modifiers: Modifiers::none(),
        },
    );
    send_mouse(
        cx,
        MouseUpEvent {
            position: point(px(to_x), px(y)),
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 1,
        },
    );
}

pub fn expected_grid(cx: &mut TestAppContext, rect: Rect) -> (u16, u16) {
    with_workspace(cx, |_, window, cx| {
        let area = terminal_area(&rect);
        Metrics::measure(window.text_system(), Theme::of(cx)).grid_size(area.0, area.1)
    })
}

pub fn tab_titles(cx: &mut TestAppContext) -> Vec<String> {
    with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .focused_pane()
            .tabs
            .iter()
            .map(|tab| tab.title(cx))
            .collect()
    })
}

pub fn kill(pid: &str) {
    std::process::Command::new("kill")
        .arg(pid)
        .status()
        .unwrap();
}

pub fn debug_bounds_of(cx: &mut TestAppContext, id: &'static str) -> gpui::Bounds<gpui::Pixels> {
    draw_frame(cx);
    let window = cx.windows()[0];
    let visual = VisualTestContext::from_window(window, cx).into_mut();
    visual.debug_bounds(id).unwrap()
}

pub fn mouse_move(cx: &mut TestAppContext, x: f32, y: f32, pressed: bool) {
    send_mouse(
        cx,
        MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: pressed.then_some(gpui::MouseButton::Left),
            modifiers: Modifiers::none(),
        },
    );
}

pub fn mouse_down(cx: &mut TestAppContext, x: f32, y: f32) {
    send_mouse(
        cx,
        MouseDownEvent {
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        },
    );
}

pub fn mouse_up(cx: &mut TestAppContext, x: f32, y: f32) {
    send_mouse(
        cx,
        MouseUpEvent {
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 1,
        },
    );
}

pub fn tab_selector(cx: &mut TestAppContext, pane: PaneId, index: usize) -> &'static str {
    let id = with_workspace(cx, |workspace, _, _| workspace.panes[pane].tabs[index].id);
    Box::leak(format!("tab-{id}").into_boxed_str())
}

pub fn tab_point(cx: &mut TestAppContext, pane: PaneId, index: usize, fraction: f32) -> (f32, f32) {
    let count = tab_count(cx, pane);
    let last = tab_selector(cx, pane, count - 1);
    let last = debug_bounds_of(cx, last);
    let y = f32::from(last.center().y);
    if index < count {
        let selector = tab_selector(cx, pane, index);
        let bounds = debug_bounds_of(cx, selector);
        let x = f32::from(bounds.left()) + f32::from(bounds.size.width) * fraction;
        return (x, y);
    }
    let past_end = (index - count) as f32 + fraction;
    (f32::from(last.right()) + TAB_WIDTH_PX * past_end, y)
}

pub fn body_point(cx: &mut TestAppContext, pane: PaneId, fx: f32, fy: f32) -> (f32, f32) {
    let rect = pane_rect(cx, pane);
    let body_height = rect.height - TAB_BAR_HEIGHT_PX;
    (
        rect.x + rect.width * fx,
        rect.y + TAB_BAR_HEIGHT_PX + body_height * fy,
    )
}

pub fn start_tab_drag(cx: &mut TestAppContext, from: (f32, f32)) {
    mouse_down(cx, from.0, from.1);
    mouse_move(cx, from.0 + 6.0, from.1, true);
}

pub fn drag_tab(cx: &mut TestAppContext, from: (f32, f32), to: (f32, f32)) {
    start_tab_drag(cx, from);
    mouse_move(cx, to.0, to.1, true);
    mouse_up(cx, to.0, to.1);
}

pub fn dragging(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| cx.has_active_drag())
}

pub fn enable_perf(cx: &mut TestAppContext) {
    cx.update(|cx| cx.global_mut::<Launch>().perf = Some(Perf::new(Instant::now(), None)));
}

pub fn perf_frames_since_last_tick(cx: &mut TestAppContext) -> usize {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .perf
            .as_mut()
            .unwrap()
            .tick(Instant::now())
            .frames
            .frames
    })
}

pub fn waiting_for_frame(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, _, _| {
        workspace.perf.as_ref().unwrap().is_waiting_for_frame()
    })
}

pub fn tree_rows(cx: &mut TestAppContext) -> Vec<String> {
    with_workspace(cx, |workspace, _, cx| {
        let Some(sidebar) = &workspace.sidebar else {
            return Vec::new();
        };
        sidebar
            .tree
            .read(cx)
            .rows()
            .iter()
            .map(|row| {
                let suffix = if matches!(row.kind, RowKind::Dir { .. }) {
                    "/"
                } else {
                    ""
                };
                format!("{}{}{}", "  ".repeat(row.depth), row.label(cx), suffix)
            })
            .collect()
    })
}

pub fn assert_tree_rows(cx: &mut TestAppContext, expected: &[&str]) {
    assert_eventually(cx, "the condition was not met", |cx| {
        tree_rows(cx) == expected
    });
}

pub fn selected_name(cx: &mut TestAppContext) -> Option<String> {
    with_workspace(cx, |workspace, _, cx| {
        let tree = workspace.sidebar.as_ref().unwrap().tree.read(cx);
        tree.selected()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
    })
}

pub fn tree_has_focus_now(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, window, cx| {
        workspace.tree_has_focus(window, cx)
    })
}

pub fn click_tree_row(cx: &mut TestAppContext, index: usize) {
    click(cx, 60.0, row_y(index), 1);
}

pub fn type_keys(cx: &mut TestAppContext, keys: &str) {
    let window = cx.windows()[0];
    cx.simulate_keystrokes(window, keys);
    cx.run_until_parked();
    draw_frame(cx);
}

pub fn project_with_entries() -> (TempDir, PathBuf) {
    let (dir, path) = folder("proj");
    fs::create_dir(path.join("sub")).unwrap();
    fs::write(path.join("sub").join("inner.txt"), "").unwrap();
    fs::create_dir(path.join("sub").join("deep")).unwrap();
    fs::write(path.join("b.txt"), "").unwrap();
    fs::write(path.join("a.txt"), "").unwrap();
    (dir, path)
}

pub fn viewer_project() -> (TempDir, PathBuf) {
    let (dir, path) = folder("proj");
    fs::create_dir(path.join("sub")).unwrap();
    fs::write(path.join("a.txt"), "alpha one\nalpha two\n").unwrap();
    fs::write(path.join("b.txt"), "bravo one\nbravo two\n").unwrap();
    fs::write(path.join("c.txt"), "charlie\n").unwrap();
    (dir, path)
}

pub fn open_viewer_window(cx: &mut TestAppContext) -> (Fixture, TempDir) {
    let fixture = setup(cx);
    let (dir, path) = viewer_project();
    open_active_window(cx, Some(&path));
    assert_tree_rows(cx, &["sub/", "a.txt", "b.txt", "c.txt"]);
    (fixture, dir)
}

pub fn row_of(cx: &mut TestAppContext, name: &str) -> usize {
    tree_rows(cx).iter().position(|row| row == name).unwrap()
}

pub fn row_y(index: usize) -> f32 {
    TITLE_BAR_HEIGHT_PX + SIDEBAR_MODE_BAR_HEIGHT_PX + ROW_HEIGHT_PX * (index as f32 + 0.5)
}

pub fn click_file(cx: &mut TestAppContext, name: &str, click_count: usize) {
    let index = row_of(cx, name);
    click(cx, 60.0, row_y(index), click_count);
}

pub fn open_preview(cx: &mut TestAppContext, name: &str) {
    click_file(cx, name, 1);
}

pub fn open_pinned(cx: &mut TestAppContext, name: &str) {
    click_file(cx, name, 1);
    type_keys(cx, "enter");
}

pub fn file_tabs(cx: &mut TestAppContext, pane: PaneId) -> Vec<(String, bool)> {
    with_workspace(cx, |workspace, _, cx| {
        workspace.panes[pane]
            .tabs
            .iter()
            .filter_map(|tab| {
                tab.file()
                    .map(|file| (file.read(cx).title(cx), tab.preview))
            })
            .collect()
    })
}

pub fn file_panes(cx: &mut TestAppContext) -> Vec<PaneId> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .filter(|pane| {
                workspace.panes[*pane]
                    .tabs
                    .iter()
                    .any(|tab| tab.file().is_some())
            })
            .collect()
    })
}

pub fn only_file_pane(cx: &mut TestAppContext) -> PaneId {
    let panes = file_panes(cx);
    assert_eq!(panes.len(), 1);
    panes[0]
}

pub fn wait_for_files_loaded(cx: &mut TestAppContext) {
    assert_eventually(cx, "the condition was not met", |cx| {
        with_workspace(cx, |workspace, _, cx| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter_map(Tab::file)
                .all(|file| file.read(cx).is_loaded())
        })
    });
    draw_frame(cx);
}

/// The views of the file tabs of the first window, in pane order, then tab order.
pub fn file_views(cx: &mut TestAppContext) -> Vec<Entity<FileView>> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(Tab::file)
            .cloned()
            .collect()
    })
}

pub fn file_tab_preview_views(cx: &mut TestAppContext) -> Vec<Entity<MarkdownView>> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(|tab| tab.rendered.as_ref())
            .filter_map(|rendered| rendered.view.markdown())
            .cloned()
            .collect()
    })
}

pub fn side_preview_views(cx: &mut TestAppContext) -> Vec<Entity<MarkdownView>> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(|tab| match &tab.content {
                TabContent::SidePreview(side) => side.view.markdown().cloned(),
                _ => None,
            })
            .collect()
    })
}

/// The pictures of the SVG file tabs and side previews of the first window, in pane order, then
/// tab order.
pub fn svg_views(cx: &mut TestAppContext) -> Vec<Entity<ImageView>> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(|tab| match &tab.content {
                TabContent::SidePreview(side) => Some(&side.view),
                _ => tab.rendered.as_ref().map(|rendered| &rendered.view),
            })
            .filter_map(|view| match view {
                RenderedView::Svg(view) => Some(view.clone()),
                RenderedView::Markdown(_) => None,
            })
            .collect()
    })
}

pub fn architecture_project() -> (TempDir, PathBuf) {
    ui::test_support::project(&[
        (
            "app/envs/prod/main.tf",
            "resource \"aws_sqs_queue\" \"jobs\" {}\n\
             resource \"aws_sqs_queue\" \"events\" {}\n\
             resource \"aws_sqs_queue\" \"dead\" {}\n",
        ),
        (
            "app/envs/dev/main.tf",
            "resource \"aws_sqs_queue\" \"mail\" {}\n",
        ),
        (
            "data/envs/dev/main.tf",
            "resource \"aws_dynamodb_table\" \"orders\" {}\n",
        ),
    ])
}

pub fn architecture_views(cx: &mut TestAppContext) -> Vec<Entity<ArchitectureView>> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(|tab| match &tab.content {
                TabContent::Architecture(view) => Some(view.clone()),
                _ => None,
            })
            .collect()
    })
}

/// The views of the image tabs of the first window, in pane order, then tab order.
pub fn image_views(cx: &mut TestAppContext) -> Vec<Entity<ImageView>> {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(Tab::image)
            .cloned()
            .collect()
    })
}

pub fn wait_for_images(cx: &mut TestAppContext) {
    let views = image_views(cx);
    assert_eventually(cx, "the images are not loaded", |cx| {
        cx.update(|cx| views.iter().all(|view| !view.read(cx).is_loading()))
    });
    draw_frame(cx);
}

pub fn wait_for_diagrams(cx: &mut TestAppContext) {
    let views = architecture_views(cx);
    assert_eventually(cx, "the diagrams are not loaded", |cx| {
        draw_frame(cx);
        cx.update(|cx| views.iter().all(|view| !view.read(cx).is_loading()))
    });
    draw_frame(cx);
}

pub fn file_view_has_focus(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, window, cx| {
        let pane = workspace.panes.focused_pane();
        pane.tabs
            .get(pane.active)
            .and_then(Tab::file)
            .is_some_and(|file| file.read(cx).focus_handle().is_focused(window))
    })
}

pub fn active_file(cx: &mut TestAppContext, pane: PaneId) -> Option<String> {
    with_workspace(cx, |workspace, _, cx| {
        let pane = &workspace.panes[pane];
        pane.tabs
            .get(pane.active)
            .and_then(Tab::file)
            .map(|file| file.read(cx).title(cx))
    })
}

pub fn all_file_titles(cx: &mut TestAppContext) -> Vec<String> {
    with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(Tab::file)
            .map(|file| file.read(cx).title(cx))
            .collect()
    })
}

pub fn stop_watching(cx: &mut TestAppContext) {
    with_workspace(cx, |workspace, _, _| {
        assert!(workspace.folder_watch.take().is_some());
    });
}

pub fn apply(cx: &mut TestAppContext, changes: Changes) {
    with_workspace(cx, |workspace, _, cx| workspace.apply_changes(changes, cx));
}

pub fn window_with_folder(
    cx: &mut TestAppContext,
    folder: Option<&Path>,
) -> WindowHandle<Workspace> {
    cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<Workspace>())
            .find(|handle| handle.read(cx).unwrap().folder.as_deref() == folder)
            .unwrap()
    })
}

pub fn in_window<R>(
    cx: &mut TestAppContext,
    handle: WindowHandle<Workspace>,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
) -> R {
    cx.update(|cx| handle.update(cx, |workspace, window, cx| f(workspace, window, cx)))
        .unwrap()
}

pub fn activate_window(cx: &mut TestAppContext, handle: WindowHandle<Workspace>) {
    in_window(cx, handle, |_, window, _| window.activate_window());
    cx.run_until_parked();
}

pub fn draw_window(cx: &mut TestAppContext, handle: WindowHandle<Workspace>) {
    for _ in 0..3 {
        cx.update_window(handle.into(), |_, window, _| window.refresh())
            .unwrap();
        cx.run_until_parked();
    }
}

pub fn all_file_tabs(
    cx: &mut TestAppContext,
    handle: WindowHandle<Workspace>,
) -> Vec<(String, bool)> {
    in_window(cx, handle, |workspace, _, cx| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(|tab| {
                tab.file()
                    .map(|file| (file.read(cx).title(cx), tab.preview))
            })
            .collect()
    })
}

pub fn active_file_view(
    cx: &mut TestAppContext,
    handle: WindowHandle<Workspace>,
) -> Entity<FileView> {
    in_window(cx, handle, |workspace, _, _| {
        let pane = workspace.panes.focused_pane();
        pane.tabs[pane.active].file().unwrap().clone()
    })
}

pub fn wait_for_window_files_loaded(cx: &mut TestAppContext, handle: WindowHandle<Workspace>) {
    assert_eventually(cx, "the condition was not met", |cx| {
        in_window(cx, handle, |workspace, _, cx| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter_map(Tab::file)
                .all(|file| file.read(cx).is_loaded())
        })
    });
    draw_window(cx, handle);
}

pub fn active_window_is(cx: &mut TestAppContext, handle: WindowHandle<Workspace>) -> bool {
    cx.update(|cx| cx.active_window() == Some(handle.into()))
}

pub fn file_has_focus(cx: &mut TestAppContext, handle: WindowHandle<Workspace>) -> bool {
    in_window(cx, handle, |workspace, window, cx| {
        let pane = workspace.panes.focused_pane();
        pane.tabs
            .get(pane.active)
            .and_then(Tab::file)
            .is_some_and(|file| file.read(cx).focus_handle().is_focused(window))
    })
}

pub fn finder_project() -> (TempDir, PathBuf) {
    let (dir, path) = folder("proj");
    fs::create_dir(path.join(".git")).unwrap();
    fs::create_dir_all(path.join("src")).unwrap();
    fs::create_dir_all(path.join("docs/main")).unwrap();
    fs::write(path.join("src/main.rs"), "l1\nl2\nl3\n").unwrap();
    fs::write(path.join("docs/main/notes.txt"), "notes\n").unwrap();
    fs::write(path.join("a.txt"), "a\n").unwrap();
    fs::write(path.join("b.txt"), "b\n").unwrap();
    fs::write(path.join("c.txt"), "c\n").unwrap();
    fs::write(path.join("設計.md"), "設計\n").unwrap();
    fs::write(path.join("ignored.txt"), "").unwrap();
    fs::write(path.join(".gitignore"), "ignored.txt\n").unwrap();
    (dir, path)
}

pub fn open_finder_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, path) = finder_project();
    open_active_window(cx, Some(&path));
    assert_tree_rows(
        cx,
        &[
            "docs/",
            "src/",
            ".gitignore",
            "a.txt",
            "b.txt",
            "c.txt",
            "ignored.txt",
            "設計.md",
        ],
    );
    (fixture, dir, path)
}

pub fn finder_is_open(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, _, _| workspace.finder.is_some())
}

pub fn finder_paths(cx: &mut TestAppContext) -> Vec<String> {
    with_workspace(cx, |workspace, _, cx| {
        workspace.finder.as_ref().map_or_else(Vec::new, |open| {
            open.finder
                .read(cx)
                .candidates()
                .iter()
                .map(|candidate| candidate.path.to_string_lossy().into_owned())
                .collect()
        })
    })
}

pub fn assert_finder_paths(cx: &mut TestAppContext, expected: &[&str]) {
    assert_eventually(cx, "the condition was not met", |cx| {
        finder_paths(cx) == expected
    });
    draw_frame(cx);
}

pub fn wait_for_file_list(cx: &mut TestAppContext, expected: &[&str]) {
    assert_eventually(cx, "the condition was not met", |cx| {
        with_workspace(cx, |workspace, _, _| {
            let list = &workspace.file_list;
            let mut files: Vec<String> = list.files.as_ref().map_or_else(Vec::new, |files| {
                files
                    .iter()
                    .map(|file| file.to_string_lossy().into_owned())
                    .collect()
            });
            files.sort();
            !list.building && files == expected
        })
    });
}

pub fn open_finder_now(cx: &mut TestAppContext) {
    dispatch(cx, ToggleFileFinder);
    assert!(finder_is_open(cx));
}

pub fn search_project() -> (TempDir, PathBuf) {
    let (dir, path) = folder("proj");
    fs::create_dir(path.join(".git")).unwrap();
    fs::create_dir_all(path.join("src")).unwrap();
    fs::write(
        path.join("a.txt"),
        "alpha\nneedle one\nbeta needle\nNeedle\nneedles\n",
    )
    .unwrap();
    fs::write(path.join("src/b.rs"), "fn needle() {}\n").unwrap();
    fs::write(path.join("ignored.txt"), "needle\n").unwrap();
    fs::write(path.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(path.join("bin.dat"), b"needle\0").unwrap();
    (dir, path)
}

pub fn open_search_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, path) = search_project();
    open_active_window(cx, Some(&path));
    assert_tree_rows(
        cx,
        &["src/", ".gitignore", "a.txt", "bin.dat", "ignored.txt"],
    );
    (fixture, dir, path)
}

pub fn search_panel(cx: &mut TestAppContext) -> Entity<SearchPanel> {
    with_workspace(cx, |workspace, _, _| {
        workspace.sidebar.as_ref().unwrap().search.clone()
    })
}

pub fn panel_state<R>(cx: &mut TestAppContext, f: impl FnOnce(&SearchPanel) -> R) -> R {
    let panel = search_panel(cx);
    panel.read_with(cx, |panel, _| f(panel))
}

pub fn mode_button_center_x(index: usize) -> f32 {
    SIDEBAR_MODE_INSET_PX
        + SIDEBAR_MODE_FRAME_PADDING_PX
        + SIDEBAR_MODE_BUTTON_PX * (index as f32 + 0.5)
}

pub fn settle_search(cx: &mut TestAppContext) {
    assert_eventually(cx, "the condition was not met", |cx| {
        cx.executor()
            .advance_clock(sidebar::search_panel::BATCH_INTERVAL);
        panel_state(cx, |panel| {
            matches!(
                panel.state(),
                SearchState::Done | SearchState::Truncated | SearchState::InvalidRegex
            )
        })
    });
    draw_frame(cx);
}

pub fn set_search_text(cx: &mut TestAppContext, text: &str) {
    let input = panel_state(cx, |panel| panel.input().clone());
    input.update(cx, |input, cx| {
        input.backspace(true, cx);
        input.insert(text, cx);
    });
}

pub fn search_for(cx: &mut TestAppContext, text: &str) {
    type_keys(cx, "cmd-shift-f");
    set_search_text(cx, text);
    type_keys(cx, "enter");
    settle_search(cx);
}

pub fn result_y(row: usize) -> f32 {
    TITLE_BAR_HEIGHT_PX
        + SIDEBAR_MODE_BAR_HEIGHT_PX
        + 2.0 * sidebar::search_panel::HEADER_PADDING_PX
        + sidebar::search_panel::INPUT_ROW_HEIGHT_PX
        + sidebar::search_panel::HEADER_GAP_PX
        + sidebar::search_panel::MESSAGE_ROW_HEIGHT_PX
        + sidebar::search_panel::ROW_HEIGHT_PX * (row as f32 + 0.5)
}

pub fn option_button_x(index: usize) -> f32 {
    use sidebar::search_panel::{BUTTON_GAP_PX, HEADER_PADDING_PX};
    use ui::search_options::BUTTON_SIZE_PX;
    let from_right = 2 - index;
    SIDEBAR_DEFAULT_WIDTH_PX
        - HEADER_PADDING_PX
        - BUTTON_SIZE_PX / 2.0
        - from_right as f32 * (BUTTON_SIZE_PX + BUTTON_GAP_PX)
}

pub fn selected_text_of_active_file(cx: &mut TestAppContext) -> Option<String> {
    let pane = only_file_pane(cx);
    with_workspace(cx, |workspace, _, cx| {
        let pane = &workspace.panes[pane];
        let file = pane.tabs[pane.active].file().unwrap();
        file.read(cx).selected()
    })
}

pub fn painted_quads(cx: &mut TestAppContext) -> Vec<gpui::Quad> {
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, _| window.painted_quads())
        .unwrap()
}

/// Makes the element's bounds a tuple of (left, top, width, height), in the same units as the drawn
/// rectangles.
pub fn scaled_rect(cx: &mut TestAppContext, selector: &'static str) -> [f32; 4] {
    let bounds = debug_bounds_of(cx, selector);
    let window = cx.windows()[0];
    let scale = cx
        .update_window(window, |_, window, _| window.scale_factor())
        .unwrap();
    [
        f32::from(bounds.origin.x) * scale,
        f32::from(bounds.origin.y) * scale,
        f32::from(bounds.size.width) * scale,
        f32::from(bounds.size.height) * scale,
    ]
}

pub fn quad_rect(quad: &gpui::Quad) -> [f32; 4] {
    let bounds = quad.bounds;
    [
        bounds.origin.x.0,
        bounds.origin.y.0,
        bounds.size.width.0,
        bounds.size.height.0,
    ]
}

pub fn solid_backgrounds(cx: &mut TestAppContext, keep: impl Fn(&[f32; 4]) -> bool) -> Vec<Hsla> {
    painted_quads(cx)
        .iter()
        .filter(|quad| keep(&quad_rect(quad)))
        .filter_map(|quad| quad.background.as_solid())
        .collect()
}

/// The background of a rectangle drawn over the same bounds as the element (a solid color one; the
/// border line color is excluded).
pub fn backgrounds_at(cx: &mut TestAppContext, selector: &'static str) -> Vec<Hsla> {
    let wanted = scaled_rect(cx, selector);
    let border = Hsla::from(Theme::DUSK.border.subtle);
    let mut found = solid_backgrounds(cx, |rect| {
        rect.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.5)
    });
    found.retain(|color| *color != border);
    found
}

pub fn assert_all_painted_with(colors: &[Hsla], expected: Hsla) {
    assert!(!colors.is_empty());
    assert!(colors.iter().all(|color| *color == expected), "{colors:?}");
}

pub fn edit_file_tab(cx: &mut TestAppContext, name: &str) {
    open_pinned(cx, name);
    wait_for_files_loaded(cx);
    type_keys(cx, "x");
}

pub fn dirty_flags(cx: &mut TestAppContext) -> Vec<bool> {
    with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter(|tab| tab.file().is_some())
            .map(|tab| tab.dirty_file(cx).is_some())
            .collect()
    })
}

pub fn disk(path: &Path, name: &str) -> String {
    fs::read_to_string(path.join(name)).unwrap()
}

pub fn tab_id(cx: &mut TestAppContext, pane: PaneId, index: usize) -> u64 {
    with_workspace(cx, |workspace, _, _| workspace.panes[pane].tabs[index].id)
}

pub const LONG_FILE_NAME: &str = "an_extremely_long_file_name_to_fill_the_maximum_tab_width.txt";

pub fn open_tab_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, path) = folder("proj");
    fs::write(path.join("a.txt"), "alpha\n").unwrap();
    fs::write(path.join("b.txt"), "bravo\n").unwrap();
    fs::write(path.join(LONG_FILE_NAME), "long\n").unwrap();
    open_active_window(cx, Some(&path));
    assert_tree_rows(cx, &["a.txt", LONG_FILE_NAME, "b.txt"]);
    (fixture, dir, path)
}

pub fn tab_width(cx: &mut TestAppContext, pane: PaneId, index: usize) -> f32 {
    let selector = tab_selector(cx, pane, index);
    f32::from(debug_bounds_of(cx, selector).size.width)
}

pub fn move_pointer_to_tab(cx: &mut TestAppContext, pane: PaneId, index: usize) {
    let (x, y) = tab_point(cx, pane, index, 0.4);
    mouse_move(cx, x, y, false);
}

pub fn make_tab_conflicted(cx: &mut TestAppContext, dir: &Path, name: &str) {
    fs::write(dir.join(name), "theirs\n").unwrap();
    let file = with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(Tab::file)
            .find(|file| file.read(cx).file_name() == name)
            .unwrap()
            .clone()
    });
    cx.update(|cx| file.update(cx, |file, cx| file.reload(cx)));
    assert_eventually(cx, "the condition was not met", |cx| {
        file.read_with(cx, |file, _| file.has_conflict())
    });
}

pub fn make_first_tab_conflicted(cx: &mut TestAppContext, dir: &Path) {
    edit_file_tab(cx, "a.txt");
    make_tab_conflicted(cx, dir, "a.txt");
}

pub fn conflict_button_center(cx: &mut TestAppContext, id: &'static str) -> (f32, f32) {
    draw_frame(cx);
    let window = cx.windows()[0];
    let visual = VisualTestContext::from_window(window, cx).into_mut();
    let center = visual.debug_bounds(id).unwrap().center();
    (f32::from(center.x), f32::from(center.y))
}

pub fn markdown_project() -> (TempDir, PathBuf) {
    let (dir, path) = folder("proj");
    fs::write(path.join("note.md"), "# note\n\nfirst paragraph\n").unwrap();
    fs::write(path.join("other.md"), "# other\n").unwrap();
    fs::write(path.join("doc.markdown"), "doc\n").unwrap();
    fs::write(path.join("main.rs"), "fn main() {}\n").unwrap();
    fs::write(path.join("plain.txt"), "plain\n").unwrap();
    (dir, path)
}

pub fn open_markdown_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, path) = markdown_project();
    open_active_window(cx, Some(&path));
    assert_tree_rows(
        cx,
        &[
            "doc.markdown",
            "main.rs",
            "note.md",
            "other.md",
            "plain.txt",
        ],
    );
    (fixture, dir, path)
}

pub fn open_pinned_and_loaded(cx: &mut TestAppContext, name: &str) {
    open_pinned(cx, name);
    wait_for_files_loaded(cx);
}

pub fn split_doc() -> String {
    let mut text = String::from("# title\n\n");
    for index in 0..300 {
        text.push_str(&format!("paragraph {index}\n\n"));
    }
    text
}

pub fn open_split_window_with(cx: &mut TestAppContext, note: &str) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, path) = folder("proj");
    fs::write(path.join("note.md"), note).unwrap();
    fs::write(path.join("main.rs"), "fn main() {}\n").unwrap();
    open_active_window(cx, Some(&path));
    assert_tree_rows(cx, &["main.rs", "note.md"]);
    open_pinned_and_loaded(cx, "note.md");
    (fixture, dir, path)
}

pub fn source_tab(cx: &mut TestAppContext) -> (PaneId, u64) {
    with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .iter()
            .find_map(|(pane, state)| {
                state
                    .tabs
                    .iter()
                    .find(|tab| tab.rendered.is_some())
                    .map(|tab| (*pane, tab.id))
            })
            .expect("the source tab exists")
    })
}

pub fn side_tabs(cx: &mut TestAppContext) -> Vec<(PaneId, u64, String)> {
    with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .iter()
            .flat_map(|(pane, state)| state.tabs.iter().map(|tab| (*pane, tab)))
            .filter(|(_, tab)| matches!(tab.content, TabContent::SidePreview(_)))
            .map(|(pane, tab)| (pane, tab.id, tab.title(cx)))
            .collect()
    })
}

pub fn focus_pane_now(cx: &mut TestAppContext, pane: PaneId) {
    with_workspace(cx, |workspace, window, cx| {
        workspace.focus_pane(pane, window, cx)
    });
    draw_frame(cx);
}

pub fn open_side_by_side(cx: &mut TestAppContext) -> (Fixture, PaneId, PaneId) {
    open_side_by_side_with(cx, &split_doc())
}

pub fn open_side_by_side_with(cx: &mut TestAppContext, note: &str) -> (Fixture, PaneId, PaneId) {
    let (fixture, _dir, _path) = open_split_window_with(cx, note);
    std::mem::forget(_dir);
    type_keys(cx, "cmd-k v");
    let (source_pane, _) = source_tab(cx);
    let side_pane = side_tabs(cx)[0].0;
    (fixture, source_pane, side_pane)
}

pub fn open(cx: &mut TestAppContext, folder: Option<&PathBuf>) {
    cx.update(|cx| {
        open_window(folder.cloned(), cx, |_, _, _| {}).detach();
    });
    cx.run_until_parked();
}

pub struct FileSpec {
    path: PathBuf,
    position: Option<Position>,
}

pub fn file_spec(path: &Path, line: Option<u32>, column: Option<u32>) -> FileSpec {
    FileSpec {
        path: path.to_path_buf(),
        position: line.map(|line| Position { line, column }),
    }
}

pub fn open_file_now(cx: &mut TestAppContext, target: FileSpec) {
    let handle = workspace_handle(cx);
    cx.update(|cx| {
        handle
            .update(cx, |workspace, window, cx| {
                workspace.open_file(target.path, false, target.position, None, window, cx);
                window.activate_window();
            })
            .unwrap();
        cx.activate(true);
    });
    cx.run_until_parked();
}

pub const JOB_SCRIPT: &str = "set -m; echo \"$$ $(pwd -P)\" >> \"$LOG\"; sleep 60";

pub const PROMPT_ONLY_SCRIPT: &str =
    "set -m; echo \"$$ $(pwd -P)\" >> \"$LOG\"; read line; sleep 60";

/// A shell that logs itself, marks a prompt (so that the terminal follows the directory the shell
/// reports), and then repeats whatever is typed, so a test can send it escape sequences.
pub const ECHO_SCRIPT: &str =
    "stty raw -echo; echo \"$$ $(pwd -P)\" >> \"$LOG\"; printf '\\033]133;A\\007'; exec cat";

pub const ALPHA: &str = "alpha one\nalpha two\n";

pub const ALPHA_EDITED: &str = "xalpha one\nalpha two\n";

pub fn wait_for_foreground_job(cx: &mut TestAppContext, expected: bool) {
    assert_eventually(cx, "the condition was not met", |cx| {
        with_workspace(cx, |workspace, _, cx| workspace.has_foreground_job(cx)) == expected
    });
}

pub fn has_sidebar(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, _, _| workspace.sidebar.is_some())
}

pub fn has_folder_watch(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, _, _| workspace.folder_watch.is_some())
}

pub fn window_has_sidebar(workspace: &Workspace) -> bool {
    workspace.sidebar.is_some()
}

pub fn no_tab_is_watched(workspace: &Workspace) -> bool {
    workspace
        .panes
        .values()
        .flat_map(|pane| &pane.tabs)
        .all(|tab| tab._watch.is_none())
}

pub fn close_first_file_tab(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let pane = workspace.panes.focused();
    let index = workspace.panes[pane]
        .tabs
        .iter()
        .position(|tab| tab.file().is_some())
        .unwrap();
    workspace.close_tab(pane, index, window, cx);
}

pub fn tab_terminal(workspace: &Workspace, tab: usize) -> Entity<TerminalView> {
    workspace.panes.focused_pane().tabs[tab]
        .terminal()
        .unwrap()
        .clone()
}

pub fn tab_file(workspace: &Workspace, tab: usize) -> Entity<FileView> {
    workspace.panes.focused_pane().tabs[tab]
        .file()
        .unwrap()
        .clone()
}

/// Drags the divider between the first two panes of the first window by `dx` pixels.
pub fn drag_first_divider_by(cx: &mut TestAppContext, dx: f32) {
    let first = pane_ids(cx)[0];
    let rect = pane_rect(cx, first);
    let divider_x = rect.x + rect.width + DIVIDER_PX / 2.0;
    drag_divider_to_x(cx, divider_x, divider_x + dx, 200.0);
}

fn terminal_of(workspace: &Workspace, pane: usize, tab: usize) -> Entity<TerminalView> {
    let id = workspace.panes.leaves()[pane];
    workspace.panes[id].tabs[tab]
        .terminal()
        .expect("a terminal tab")
        .clone()
}

/// Makes the shell of terminal `tab` of the `pane`-th pane (counted from the left) report `dir` as
/// its directory. The shell must be `ECHO_SCRIPT`.
pub fn report_dir(
    cx: &mut TestAppContext,
    handle: WindowHandle<Workspace>,
    pane: usize,
    tab: usize,
    dir: &Path,
) {
    let terminal = in_window(cx, handle, |workspace, _, _| {
        terminal_of(workspace, pane, tab)
    });
    let sequence = format!("\x1b]7;file://localhost{}\x07", dir.display());
    cx.update(|cx| terminal.read(cx).write_input(sequence.as_bytes()));
}

/// The directory terminal `tab` of the `pane`-th pane is in, as the window would save it.
pub fn terminal_dir(
    cx: &mut TestAppContext,
    handle: WindowHandle<Workspace>,
    pane: usize,
    tab: usize,
) -> PathBuf {
    let terminal = in_window(cx, handle, |workspace, _, _| {
        terminal_of(workspace, pane, tab)
    });
    cx.update(|cx| terminal.update(cx, |terminal, cx| terminal.current_dir(cx)))
}

pub fn wait_for_dir(
    cx: &mut TestAppContext,
    handle: WindowHandle<Workspace>,
    pane: usize,
    tab: usize,
    dir: &Path,
) {
    let mut now = PathBuf::new();
    assert!(
        test_wait::wait_until(|| {
            cx.run_until_parked();
            now = terminal_dir(cx, handle, pane, tab);
            now == dir
        }),
        "the terminal did not report {dir:?} (it is in {now:?})"
    );
}

/// What goes wrong when a window is opened.
pub enum OpeningFault {
    Fail,
    /// The window opens only after this much time of the test clock.
    Delay(Duration),
}

/// Chooses, by the folder of the window, the fault of each window a test opens.
pub struct OpeningFaults(pub fn(Option<&Path>) -> Option<OpeningFault>);

impl Global for OpeningFaults {}

pub(crate) fn open_with_fault<V: Render>(
    folder: Option<&Path>,
    options: WindowOptions,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<V>>> {
    let fault = cx
        .try_global::<OpeningFaults>()
        .and_then(|faults| (faults.0)(folder));
    match fault {
        None => cx.open_window(options, build),
        Some(OpeningFault::Fail) => Task::ready(Err(std::io::Error::other(
            "the test refused the window",
        )
        .into())),
        Some(OpeningFault::Delay(delay)) => cx.spawn(async move |cx| {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| cx.open_window(options, build)).await
        }),
    }
}
