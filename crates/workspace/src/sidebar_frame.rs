use std::path::PathBuf;

use gpui::{
    App, AppContext, ClickEvent, Context, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px,
};

use sidebar::file_tree::{FileTree, FileTreeEvent};
use sidebar::search_panel::{SearchPanel, SearchPanelEvent};
use ui::assets::{Icon, icon};
use ui::theme::{Color, Theme};
use ui::tooltip::TextTooltip;

use super::texts::{Texts, texts};
use super::{DIVIDER_GRAB_PX, DIVIDER_PX, Launch, MIN_PANE_WIDTH_PX, Workspace};

pub(super) const SIDEBAR_DEFAULT_WIDTH_PX: f32 = 240.0;
const SIDEBAR_MIN_WIDTH_PX: f32 = 120.0;
pub(super) const SIDEBAR_MODE_INSET_PX: f32 = 8.0;
pub(super) const SIDEBAR_MODE_FRAME_PADDING_PX: f32 = 2.0;
pub(super) const SIDEBAR_MODE_BUTTON_PX: f32 = 28.0;
const SIDEBAR_MODE_ICON_PX: f32 = 16.0;
const SIDEBAR_MODE_VERTICAL_INSET_PX: f32 = 4.0;
pub const SIDEBAR_MODE_BAR_HEIGHT_PX: f32 =
    SIDEBAR_MODE_BUTTON_PX + 2.0 * (SIDEBAR_MODE_FRAME_PADDING_PX + SIDEBAR_MODE_VERTICAL_INSET_PX);

struct SidebarModeButton {
    mode: SidebarMode,
    icon: Icon,
    /// Names the button in the ids of the elements.
    key: &'static str,
    shortcut: &'static str,
}

impl SidebarModeButton {
    fn label(&self, texts: &Texts) -> &'static str {
        match self.mode {
            SidebarMode::Files => texts.files_label,
            SidebarMode::Search => texts.search_label,
        }
    }

    fn tooltip(&self, texts: &Texts) -> String {
        (texts.sidebar_tooltip)(self.label(texts), self.shortcut)
    }

    fn icon_color(&self, theme: &Theme, active: bool) -> Color {
        if active {
            theme.accent.primary
        } else {
            theme.text.muted
        }
    }

    fn background(&self, theme: &Theme, active: bool) -> Option<Color> {
        active.then_some(theme.surface.raised)
    }
}

const SIDEBAR_MODE_BUTTONS: [SidebarModeButton; 2] = [
    SidebarModeButton {
        mode: SidebarMode::Files,
        icon: Icon::Folder,
        key: "files",
        shortcut: "⇧⌘E",
    },
    SidebarModeButton {
        mode: SidebarMode::Search,
        icon: Icon::Search,
        key: "search",
        shortcut: "⇧⌘F",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarMode {
    Files,
    Search,
}

pub(super) struct Sidebar {
    pub(super) tree: Entity<FileTree>,
    pub(super) search: Entity<SearchPanel>,
    mode: SidebarMode,
    width: f32,
    pub(super) visible: bool,
    _events: Subscription,
    _search_events: Subscription,
}

impl Sidebar {
    pub(super) fn new(
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Sidebar {
        let tree = cx.new(|cx| FileTree::new(folder.clone(), cx));
        let events = cx.subscribe_in(
            &tree,
            window,
            |workspace, _, event: &FileTreeEvent, window, cx| match event {
                FileTreeEvent::Open {
                    path,
                    preview,
                    take_focus: true,
                } => workspace.open_file(path.clone(), *preview, None, None, window, cx),
                FileTreeEvent::Open {
                    path,
                    take_focus: false,
                    ..
                } => workspace.open_file_behind_focus(path.clone(), window, cx),
                FileTreeEvent::Reveal { path } => workspace.reveal(path.clone(), cx),
                FileTreeEvent::OpenTerminal { dir } => workspace.open_terminal(dir, window, cx),
                FileTreeEvent::Renamed { from, to } => {
                    workspace.follow_rename(from, to, window, cx);
                    Workspace::follow_rename_in_other_windows(from, to, window, cx);
                }
            },
        );
        let search = cx.new(|cx| SearchPanel::new(folder, cx));
        let search_events = cx.subscribe_in(
            &search,
            window,
            |workspace, _, event: &SearchPanelEvent, window, cx| match event {
                SearchPanelEvent::Open {
                    path,
                    position,
                    match_chars,
                    preview,
                } => workspace.open_file(
                    path.clone(),
                    *preview,
                    Some(*position),
                    Some(*match_chars),
                    window,
                    cx,
                ),
            },
        );
        Sidebar {
            tree,
            search,
            mode: SidebarMode::Files,
            width: SIDEBAR_DEFAULT_WIDTH_PX,
            visible: true,
            _events: events,
            _search_events: search_events,
        }
    }

    pub(super) fn width_in(&self, viewport_width: f32) -> f32 {
        let widest = (viewport_width - DIVIDER_PX - MIN_PANE_WIDTH_PX).max(SIDEBAR_MIN_WIDTH_PX);
        self.width.clamp(SIDEBAR_MIN_WIDTH_PX, widest)
    }
}

impl Workspace {
    pub(super) fn tree_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.sidebar.as_ref().is_some_and(|sidebar| {
            sidebar.visible
                && sidebar
                    .tree
                    .read(cx)
                    .focus_handle()
                    .contains_focused(window, cx)
        })
    }

    pub(super) fn sidebar_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.tree_has_focus(window, cx)
            || self.sidebar.as_ref().is_some_and(|sidebar| {
                sidebar.visible && sidebar.search.read(cx).has_focus(window, cx)
            })
    }

    pub(super) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.sidebar_has_focus(window, cx);
        let Some(sidebar) = self.sidebar.as_mut() else {
            return;
        };
        sidebar.visible = !sidebar.visible;
        if had_focus {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    pub(super) fn focus_tree(
        &mut self,
        select_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sidebar) = self.sidebar.as_mut() else {
            return;
        };
        sidebar.visible = true;
        sidebar.mode = SidebarMode::Files;
        self.focus_visible_tree(select_first, window, cx);
    }

    fn reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let reveal = cx.global::<Launch>().reveal;
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = reveal(&path) {
                    log::warn!("cannot show {} in Finder: {error}", path.display());
                }
            })
            .detach();
    }

    pub(super) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sidebar) = self.sidebar.as_mut() else {
            return;
        };
        sidebar.visible = true;
        sidebar.mode = SidebarMode::Search;
        let handle = sidebar.search.read(cx).input_focus_handle(cx);
        self.cancel_selection_drag_in(self.panes.focused(), cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(super) fn focus_visible_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.sidebar.as_ref().filter(|sidebar| sidebar.visible) {
            Some(sidebar) if sidebar.mode == SidebarMode::Search => self.focus_search(window, cx),
            Some(_) => self.focus_visible_tree(true, window, cx),
            None => {}
        }
    }

    fn focus_visible_tree(
        &mut self,
        select_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sidebar) = self.sidebar.as_ref().filter(|sidebar| sidebar.visible) else {
            return;
        };
        let tree = sidebar.tree.clone();
        let handle = tree.read(cx).focus_handle().clone();
        if select_first {
            tree.update(cx, |tree, cx| tree.select_first_if_none(cx));
        }
        self.cancel_selection_drag_in(self.panes.focused(), cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(super) fn drag_sidebar_to(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sidebar_drag {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.sidebar_drag = false;
            cx.notify();
            return;
        }
        let viewport_width = f32::from(window.viewport_size().width);
        if let Some(sidebar) = self.sidebar.as_mut() {
            sidebar.width = f32::from(event.position.x) - DIVIDER_PX / 2.0;
            sidebar.width = sidebar.width_in(viewport_width);
            cx.notify();
        }
    }

    pub(super) fn render_sidebar(
        &self,
        sidebar: &Sidebar,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let texts = texts(cx);
        let frame = SIDEBAR_MODE_BUTTONS.iter().fold(
            div()
                .debug_selector(|| "sidebar-mode-frame".into())
                .flex()
                .flex_none()
                .p(px(SIDEBAR_MODE_FRAME_PADDING_PX))
                .rounded(px(theme.radius.medium))
                .bg(theme.surface.base),
            |frame, button| {
                let active = button.mode == sidebar.mode;
                let mode = button.mode;
                let tooltip = SharedString::from(button.tooltip(texts));
                let mut element = div()
                    .id(button.key)
                    .debug_selector(|| format!("sidebar-mode-{}", button.key))
                    .role(Role::Button)
                    .aria_label(button.label(texts))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(SIDEBAR_MODE_BUTTON_PX))
                    .rounded(px(theme.radius.small))
                    .cursor_pointer();
                if let Some(background) = button.background(&theme, active) {
                    element = element.bg(background);
                }
                frame.child(
                    element
                        .child(
                            icon(button.icon)
                                .size(px(SIDEBAR_MODE_ICON_PX))
                                .text_color(button.icon_color(&theme, active)),
                        )
                        .tooltip(move |_, cx| TextTooltip::build(tooltip.clone(), cx))
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| match mode {
                                SidebarMode::Files => this.focus_tree(false, window, cx),
                                SidebarMode::Search => this.focus_search(window, cx),
                            },
                        )),
                )
            },
        );
        let mode_bar = div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(SIDEBAR_MODE_BAR_HEIGHT_PX))
            .debug_selector(|| "sidebar-mode-bar".into())
            .px(px(SIDEBAR_MODE_INSET_PX))
            .bg(theme.surface.panel)
            .child(frame);
        let body = match sidebar.mode {
            SidebarMode::Files => sidebar.tree.clone().into_any_element(),
            SidebarMode::Search => sidebar.search.clone().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(mode_bar)
            .child(div().flex_1().min_h_0().child(body))
    }

    pub(super) fn render_sidebar_divider(
        &self,
        width: f32,
        top: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let grab = (DIVIDER_GRAB_PX - DIVIDER_PX) / 2.0;
        div()
            .id("sidebar-divider")
            .debug_selector(|| "sidebar-divider".into())
            .absolute()
            .left(px(width - grab))
            .top(px(top))
            .bottom_0()
            .w(px(DIVIDER_PX + 2.0 * grab))
            .occlude()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_drag = true;
                    cx.notify();
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::ops::Range;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use gpui::{
        AppContext, Hsla, InputHandler, Modifiers, MouseDownEvent, MouseUpEvent, TestAppContext,
        VisualTestContext, point,
    };
    use tempfile::TempDir;

    use sidebar::search_panel::{Row, SearchState};
    use ui::test_support::{assert_eventually, draw_frame};
    use ui::text_input::TextInputHandler;
    use ui::theme::{Color, Theme};

    use super::super::test_support::*;
    use super::super::*;
    use super::*;
    use crate::texts::{EN, JA};

    fn dimmed_rows(cx: &mut TestAppContext) -> Vec<String> {
        with_workspace(cx, |workspace, _, cx| {
            let sidebar = workspace.sidebar.as_ref().unwrap();
            sidebar
                .tree
                .read(cx)
                .rows()
                .iter()
                .filter(|row| row.ignored)
                .map(|row| format!("{}{}", "  ".repeat(row.depth), row.label(cx)))
                .collect()
        })
    }

    fn sidebar_width(cx: &mut TestAppContext) -> f32 {
        with_workspace(cx, |workspace, window, _| {
            let sidebar = workspace.sidebar.as_ref().unwrap();
            sidebar.width_in(f32::from(window.viewport_size().width))
        })
    }

    // Summary: Clicking a directory row opens or closes it, and the child rows appear indented.
    #[gpui::test]
    fn clicking_directory_toggles_it(cx: &mut TestAppContext) {
        // Arrange: Open a folder that has a directory.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);

        // Act: Click the `sub` row.
        click_tree_row(cx, 0);

        // Assert: The child rows appear indented.
        assert_tree_rows(cx, &["sub/", "  deep/", "  inner.txt", "a.txt", "b.txt"]);

        // Act: Close it and open it again.
        click_tree_row(cx, 0);
        let closed = tree_rows(cx);
        click_tree_row(cx, 0);

        // Assert: On closing, the children disappear, and on reopening they appear again.
        assert_eq!(closed, ["sub/", "a.txt", "b.txt"]);
        assert_eq!(
            tree_rows(cx),
            ["sub/", "  deep/", "  inner.txt", "a.txt", "b.txt"]
        );
    }

    // Summary: Clicking a file row selects that row and moves focus to the tree.
    #[gpui::test]
    fn clicking_file_selects_it(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);

        // Act: Click the `b.txt` row.
        click_tree_row(cx, 2);

        // Assert: `b.txt` is selected and the tree has focus. The order of the rows does not
        // change.
        assert_eq!(selected_name(cx).as_deref(), Some("b.txt"));
        assert!(tree_has_focus_now(cx));
        assert_eq!(tree_rows(cx), ["sub/", "a.txt", "b.txt"]);
    }

    // Summary: Items excluded by `.gitignore` and the contents of excluded directories appear as
    // dimmed rows.
    #[gpui::test]
    fn ignored_entries_are_listed_dimmed(cx: &mut TestAppContext) {
        // Arrange: In a git repository, the root `.gitignore` excludes `target/` and `*.log`.
        let _fixture = setup(cx);
        let (_dir, path) = folder("proj");
        fs::create_dir(path.join(".git")).unwrap();
        fs::write(path.join(".gitignore"), "target/\n*.log\n").unwrap();
        fs::create_dir_all(path.join("target").join("debug")).unwrap();
        fs::write(path.join("target").join("out.bin"), "").unwrap();
        fs::write(path.join("run.log"), "").unwrap();
        fs::write(path.join("main.rs"), "").unwrap();
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["target/", ".gitignore", "main.rs", "run.log"]);

        // Act: Open `target`.
        click_tree_row(cx, 0);

        // Assert: Only the excluded rows are dimmed, and the contents of `target` are dimmed too.
        assert_tree_rows(
            cx,
            &[
                "target/",
                "  debug/",
                "  out.bin",
                ".gitignore",
                "main.rs",
                "run.log",
            ],
        );
        assert_eq!(
            dimmed_rows(cx),
            ["target", "  debug", "  out.bin", "run.log"]
        );
    }

    // Summary: Opening an unreadable directory shows an "unreadable" row in the place of its
    // children.
    #[gpui::test]
    fn unreadable_directory_shows_message_row(cx: &mut TestAppContext) {
        // Arrange: Open a folder that has a directory with its permissions removed.
        let _fixture = setup(cx);
        let (_dir, path) = folder("proj");
        let locked = path.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = LockedDir {
            path: locked,
            _dir: tempfile::tempdir().unwrap(),
        };
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["locked/"]);

        // Act: Click that directory.
        click_tree_row(cx, 0);

        // Assert: An "unreadable" row appears in the place of the children.
        assert_tree_rows(cx, &["locked/", "  Can't read"]);
    }

    // Summary: Cmd+B hides the sidebar so the panes extend to the left edge, and pressing it again
    // restores it.
    #[gpui::test]
    fn cmd_b_toggles_sidebar_and_pane_edge(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        let pane = focused_pane_id(cx);
        let shown = pane_rect(cx, pane);

        // Act: Press Cmd+B.
        type_keys(cx, "cmd-b");
        let hidden = pane_rect(cx, pane);

        // Assert: The pane starts at the left edge and is wider by that much.
        assert_eq!(shown.x, SIDEBAR_DEFAULT_WIDTH_PX + DIVIDER_PX);
        assert_eq!(hidden.x, 0.0);
        assert_eq!(hidden.width, shown.width + shown.x);

        // Act: Press Cmd+B again.
        type_keys(cx, "cmd-b");

        // Assert: It returns to its original position and width.
        assert_eq!(pane_rect(cx, pane), shown);
    }

    // Summary: In a window without a folder, Cmd+B and Cmd+Shift+E do nothing.
    #[gpui::test]
    fn sidebar_keys_do_nothing_without_folder(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let pane = focused_pane_id(cx);
        let before = pane_rect(cx, pane);

        // Act: Press Cmd+B and Cmd+Shift+E.
        type_keys(cx, "cmd-b cmd-shift-e");

        // Assert: The pane is unchanged, and the terminal has focus.
        assert_eq!(pane_rect(cx, pane), before);
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: Cmd+Shift+E moves focus to the tree, and the arrow keys and Enter move the selection
    // and open or close.
    #[gpui::test]
    fn tree_keys_move_selection_and_open_directories(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);

        // Act: Press Cmd+Shift+E.
        type_keys(cx, "cmd-shift-e");

        // Assert: The tree has focus and the terminal does not. The first `sub` is selected.
        assert!(tree_has_focus_now(cx));
        assert!(!focused_terminal_has_focus(cx));
        assert_eq!(selected_name(cx).as_deref(), Some("sub"));

        // Act: Move down twice and up once.
        type_keys(cx, "down down up");

        // Assert: Going down, down, up from `sub`, `a.txt` is selected.
        assert_eq!(selected_name(cx).as_deref(), Some("a.txt"));

        // Act: Move up and open with the right arrow.
        type_keys(cx, "up right");

        // Assert: `sub` opens.
        assert_tree_rows(cx, &["sub/", "  deep/", "  inner.txt", "a.txt", "b.txt"]);

        // Act: Enter the first child with the right arrow, and return to the parent with the left
        // arrow.
        type_keys(cx, "right");

        // Assert: The first child, `deep`, is selected.
        assert_eq!(selected_name(cx).as_deref(), Some("deep"));
        type_keys(cx, "left");

        // Assert: It returns to the parent `sub`.
        assert_eq!(selected_name(cx).as_deref(), Some("sub"));

        // Act: Close with the left arrow.
        type_keys(cx, "left");

        // Assert: `sub` closes.
        assert_eq!(tree_rows(cx), ["sub/", "a.txt", "b.txt"]);

        // Act: Press Enter.
        type_keys(cx, "enter");

        // Assert: `sub` opens.
        assert_tree_rows(cx, &["sub/", "  deep/", "  inner.txt", "a.txt", "b.txt"]);
    }

    // Summary: Right after moving to the tree, the first row is selected, and the right arrow opens
    // that directory.
    #[gpui::test]
    fn focusing_tree_selects_first_row(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);

        // Act: Move to the tree with Cmd+Shift+E.
        type_keys(cx, "cmd-shift-e");

        // Assert: The first `sub` is selected.
        assert_eq!(selected_name(cx).as_deref(), Some("sub"));

        // Act: Press the right arrow.
        type_keys(cx, "right");

        // Assert: The first `sub` opens.
        assert_tree_rows(cx, &["sub/", "  deep/", "  inner.txt", "a.txt", "b.txt"]);
    }

    // Summary: A hidden sidebar is not opened by Cmd+Option+left arrow, and is opened by
    // Cmd+Shift+E.
    #[gpui::test]
    fn hidden_sidebar_opens_only_by_cmd_shift_e(cx: &mut TestAppContext) {
        // Arrange: Open a folder and hide the sidebar.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        let pane = focused_pane_id(cx);
        type_keys(cx, "cmd-b");
        let hidden = pane_rect(cx, pane);

        // Act: Press Cmd+Option+left arrow in the leftmost pane.
        type_keys(cx, "cmd-alt-left");

        // Assert: The sidebar stays hidden and the pane has focus.
        assert_eq!(pane_rect(cx, pane), hidden);
        assert!(!tree_has_focus_now(cx));
        assert!(focused_terminal_has_focus(cx));

        // Act: Press Cmd+Shift+E.
        type_keys(cx, "cmd-shift-e");

        // Assert: The sidebar appears and the tree has focus.
        assert!(tree_has_focus_now(cx));
        assert_eq!(pane_rect(cx, pane).x, SIDEBAR_DEFAULT_WIDTH_PX + DIVIDER_PX);
    }

    // Summary: When the window is narrow, the sidebar width is limited to a value that leaves the
    // panes' minimum width.
    #[gpui::test]
    fn sidebar_width_is_limited_by_viewport(cx: &mut TestAppContext) {
        // Arrange: Open a folder and set a wide width.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        let viewport_width = with_workspace(cx, |workspace, window, _| {
            workspace.sidebar.as_mut().unwrap().width = 100_000.0;
            f32::from(window.viewport_size().width)
        });

        // Act & Assert: The width becomes the value that leaves the divider and the panes' minimum
        // width.
        assert_eq!(
            sidebar_width(cx),
            viewport_width - DIVIDER_PX - MIN_PANE_WIDTH_PX
        );

        // Act & Assert: Even if the width is set smaller than the minimum width, it becomes the
        // minimum width.
        with_workspace(cx, |workspace, _, _| {
            workspace.sidebar.as_mut().unwrap().width = 1.0;
        });
        assert_eq!(sidebar_width(cx), SIDEBAR_MIN_WIDTH_PX);
    }

    // Summary: A directory that could not be read is read again when closed and reopened.
    #[gpui::test]
    fn failed_directory_is_reread_when_reopened(cx: &mut TestAppContext) {
        // Arrange: Open a directory with its permissions removed and show the "unreadable" row.
        let _fixture = setup(cx);
        let (_dir, path) = folder("proj");
        let locked = path.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("inner.txt"), "").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = LockedDir {
            path: locked.clone(),
            _dir: tempfile::tempdir().unwrap(),
        };
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["locked/"]);
        click_tree_row(cx, 0);
        assert_tree_rows(cx, &["locked/", "  Can't read"]);

        // Act: Restore the permissions, then close and reopen it.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        click_tree_row(cx, 0);
        click_tree_row(cx, 0);

        // Assert: The contents are readable and the child rows appear.
        assert_tree_rows(cx, &["locked/", "  inner.txt"]);
    }

    // Summary: Pressing Cmd+Option+left arrow in the leftmost pane moves to the tree, and
    // Cmd+Option+right arrow returns to the left pane.
    #[gpui::test]
    fn focus_moves_between_leftmost_pane_and_tree(cx: &mut TestAppContext) {
        // Arrange: Open a folder, split to the right, and put focus on the right pane.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        assert_ne!(left, right);

        // Act: Press Cmd+Option+left arrow twice.
        type_keys(cx, "cmd-alt-left");

        // Assert: The first press moves to the left pane.
        assert_eq!(focused_pane_id(cx), left);
        assert!(!tree_has_focus_now(cx));
        type_keys(cx, "cmd-alt-left");

        // Assert: The second press moves to the tree.
        assert!(tree_has_focus_now(cx));

        // Act: Press Cmd+Option+right arrow.
        type_keys(cx, "cmd-alt-right");

        // Assert: It returns to the left pane that last had focus.
        assert!(!tree_has_focus_now(cx));
        assert_eq!(focused_pane_id(cx), left);
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: Characters typed while the tree has focus do not reach the terminal, and do after
    // returning.
    #[gpui::test]
    fn typing_in_tree_does_not_reach_terminal(cx: &mut TestAppContext) {
        // Arrange: Open a folder with a shell that writes out the first byte in hexadecimal.
        let fixture = setup_with_script(
            cx,
            "stty raw -echo; echo \"$$ $(pwd -P)\" >> \"$LOG\"; dd bs=1 count=1 2>/dev/null | od -An -tx1 > \"$LOG.byte\"; sleep 60",
        );
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        started(&fixture, 1);
        let output = PathBuf::from(format!("{}.byte", fixture.log.display()));

        // Act: Move focus to the tree and type x, then return to the pane and type y.
        type_keys(cx, "cmd-shift-e x");
        type_keys(cx, "cmd-alt-right y");

        // Assert: The first byte the shell received is y (79 in hexadecimal).
        assert_eventually(cx, "the condition was not met", |_| {
            fs::read_to_string(&output).is_ok_and(|text| !text.trim().is_empty())
        });
        assert_eq!(fs::read_to_string(&output).unwrap().trim(), "79");
    }

    // Summary: Hiding with Cmd+B while the tree has focus returns focus to the pane.
    #[gpui::test]
    fn hiding_sidebar_returns_focus_to_pane(cx: &mut TestAppContext) {
        // Arrange: Open a folder and move focus to the tree.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        type_keys(cx, "cmd-shift-e");
        assert!(tree_has_focus_now(cx));

        // Act: Press Cmd+B.
        type_keys(cx, "cmd-b");

        // Assert: The terminal has focus.
        assert!(focused_terminal_has_focus(cx));

        // Act: Press Cmd+Shift+E while it is hidden.
        type_keys(cx, "cmd-shift-e");

        // Assert: The sidebar appears and the tree has focus.
        assert!(tree_has_focus_now(cx));
        let pane = focused_pane_id(cx);
        assert_eq!(pane_rect(cx, pane).x, SIDEBAR_DEFAULT_WIDTH_PX + DIVIDER_PX);
    }

    // Summary: Dragging the sidebar's right border changes its width, stops while leaving the
    // panes' minimum width, and the sidebar width also stops at its minimum width.
    #[gpui::test]
    fn dragging_sidebar_edge_resizes_within_limits(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        let pane = focused_pane_id(cx);
        let line_x = SIDEBAR_DEFAULT_WIDTH_PX + DIVIDER_PX / 2.0;

        // Act: Drag the border to x = 300.
        drag_divider_to_x(cx, line_x, 300.0, 200.0);

        // Assert: The width is 300 minus half the line, and the pane starts to the right of it.
        assert!((sidebar_width(cx) - (300.0 - DIVIDER_PX / 2.0)).abs() < 0.01);
        assert!((pane_rect(cx, pane).x - (sidebar_width(cx) + DIVIDER_PX)).abs() < 0.01);

        // Act: Drag the border to the right edge.
        let line_x = sidebar_width(cx) + DIVIDER_PX / 2.0;
        let right_edge = with_workspace(cx, |_, window, _| f32::from(window.viewport_size().width));
        drag_divider_to_x(cx, line_x, right_edge - 1.0, 200.0);

        // Assert: The pane width stops at the minimum width.
        assert!((pane_rect(cx, pane).width - MIN_PANE_WIDTH_PX).abs() < 0.01);

        // Act: Drag the border to the left edge.
        let line_x = sidebar_width(cx) + DIVIDER_PX / 2.0;
        drag_divider_to_x(cx, line_x, 0.0, 200.0);

        // Assert: The sidebar width stops at the minimum width.
        assert_eq!(sidebar_width(cx), SIDEBAR_MIN_WIDTH_PX);
    }

    fn sidebar_mode(cx: &mut TestAppContext) -> SidebarMode {
        with_workspace(cx, |workspace, _, _| {
            workspace.sidebar.as_ref().unwrap().mode
        })
    }

    fn search_input_has_focus(cx: &mut TestAppContext) -> bool {
        with_workspace(cx, |workspace, window, cx| {
            let panel = workspace.sidebar.as_ref().unwrap().search.read(cx);
            panel.input_focus_handle(cx).is_focused(window)
        })
    }

    fn search_results_have_focus(cx: &mut TestAppContext) -> bool {
        with_workspace(cx, |workspace, window, cx| {
            let panel = workspace.sidebar.as_ref().unwrap().search.read(cx);
            panel.results_focus_handle().is_focused(window)
        })
    }

    fn result_lines(cx: &mut TestAppContext, path: &str) -> Vec<u32> {
        panel_state(cx, |panel| {
            panel
                .results()
                .iter()
                .filter(|file| file.path == Path::new(path))
                .flat_map(|file| file.lines.iter().map(|line| line.line))
                .collect()
        })
    }

    fn result_row_of(cx: &mut TestAppContext, path: &str, line: Option<u32>) -> usize {
        panel_state(cx, |panel| {
            panel
                .rows()
                .iter()
                .position(|row| match (*row, line) {
                    (Row::File(file), None) => panel.results()[file].path == Path::new(path),
                    (Row::Line(file, index), Some(line)) => {
                        panel.results()[file].path == Path::new(path)
                            && panel.results()[file].lines[index].line == line
                    }
                    _ => false,
                })
                .unwrap()
        })
    }

    fn click_result(cx: &mut TestAppContext, row: usize, click_count: usize) {
        click(cx, 120.0, result_y(row), click_count);
    }

    fn click_option_button(cx: &mut TestAppContext, index: usize) {
        use sidebar::search_panel::{HEADER_PADDING_PX, INPUT_ROW_HEIGHT_PX};
        let y = TITLE_BAR_HEIGHT_PX
            + SIDEBAR_MODE_BAR_HEIGHT_PX
            + HEADER_PADDING_PX
            + INPUT_ROW_HEIGHT_PX / 2.0;
        click(cx, option_button_x(index), y, 1);
    }

    fn selection_span_of_active_file(cx: &mut TestAppContext) -> Option<(usize, Range<usize>)> {
        let pane = only_file_pane(cx);
        with_workspace(cx, |workspace, _, cx| {
            let pane = &workspace.panes[pane];
            let file = pane.tabs[pane.active].file().unwrap();
            file.read(cx).selection_span()
        })
    }

    // Summary: Cmd+Shift+F switches the sidebar to search and moves focus to the field, going back
    // to the tree with Cmd+Shift+E keeps the search input and results, and pressing Cmd+Shift+F
    // after hiding the sidebar shows the search.
    #[gpui::test]
    fn cmd_shift_f_switches_to_search_and_cmd_shift_e_keeps_its_state(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder. The tree is shown and the terminal has focus.
        let (_fixture, _dir, _path) = open_search_window(cx);
        assert_eq!(sidebar_mode(cx), SidebarMode::Files);
        assert!(focused_terminal_has_focus(cx));

        // Act: Press Cmd+Shift+F.
        type_keys(cx, "cmd-shift-f");

        // Assert: It switches to search and focus moves to the field.
        assert_eq!(sidebar_mode(cx), SidebarMode::Search);
        assert!(search_input_has_focus(cx));
        assert!(!focused_terminal_has_focus(cx));

        // Act: Search to produce results, and press Cmd+Shift+E.
        set_search_text(cx, "needle");
        type_keys(cx, "enter");
        settle_search(cx);
        type_keys(cx, "cmd-shift-e");

        // Assert: It returns to the tree and focus moves there, and the search input and results
        // remain.
        assert_eq!(sidebar_mode(cx), SidebarMode::Files);
        assert!(tree_has_focus_now(cx));
        assert_eq!(
            panel_state(cx, |p| p.input().clone()).read_with(cx, |i, _| i.text().to_owned()),
            "needle"
        );
        assert_eq!(panel_state(cx, |p| p.results().len()), 2);

        // Act: Hide the sidebar and press Cmd+Shift+F.
        type_keys(cx, "cmd-b");
        type_keys(cx, "cmd-shift-f");

        // Assert: The sidebar appears showing search, the field has focus, and the results remain.
        assert!(with_workspace(cx, |w, _, _| w
            .sidebar
            .as_ref()
            .unwrap()
            .visible));
        assert_eq!(sidebar_mode(cx), SidebarMode::Search);
        assert!(search_input_has_focus(cx));
        assert_eq!(panel_state(cx, |p| p.results().len()), 2);
    }

    // Summary: Clicking the "Files" or "Search" buttons at the top of the sidebar switches the mode
    // and moves focus.
    #[gpui::test]
    fn mode_bar_clicks_switch_sidebar_mode(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder.
        let (_fixture, _dir, _path) = open_search_window(cx);

        // Act: Click "Search".
        click(
            cx,
            mode_button_center_x(1),
            TITLE_BAR_HEIGHT_PX + SIDEBAR_MODE_BAR_HEIGHT_PX / 2.0,
            1,
        );

        // Assert: It switches to search and the field has focus.
        assert_eq!(sidebar_mode(cx), SidebarMode::Search);
        assert!(search_input_has_focus(cx));

        // Act: Click "Files".
        click(
            cx,
            mode_button_center_x(0),
            TITLE_BAR_HEIGHT_PX + SIDEBAR_MODE_BAR_HEIGHT_PX / 2.0,
            1,
        );

        // Assert: It returns to the tree and the tree has focus.
        assert_eq!(sidebar_mode(cx), SidebarMode::Files);
        assert!(tree_has_focus_now(cx));
    }

    // Summary: Of the switch buttons, only the selected one gets the accent-colored icon and a
    // background one step higher.
    #[test]
    fn mode_buttons_mark_the_active_one() {
        // Arrange: The dusk theme.
        let theme = Theme::DUSK;
        let [files, search] = &SIDEBAR_MODE_BUTTONS;

        // Act & Assert: When "Files" is selected, only that one gets the accent color and the
        // higher background.
        assert_eq!(files.icon_color(&theme, true), theme.accent.primary);
        assert_eq!(files.background(&theme, true), Some(theme.surface.raised));
        assert_eq!(search.icon_color(&theme, false), theme.text.muted);
        assert_eq!(search.background(&theme, false), None);
    }

    // Summary: The tooltip of a switch button is its name and shortcut.
    #[test]
    fn mode_buttons_name_themselves_in_the_tooltip() {
        // Act & Assert: The tooltip is the name and the shortcut.
        let [files, search] = &SIDEBAR_MODE_BUTTONS;
        assert_eq!(files.tooltip(&EN), "Files (⇧⌘E)");
        assert_eq!(search.tooltip(&EN), "Search (⇧⌘F)");
        assert_eq!(files.tooltip(&JA), "ファイル（⇧⌘E）");
        assert_eq!(search.tooltip(&JA), "検索（⇧⌘F）");
    }

    // Summary: The shortcut shown in the tooltip matches the current key bindings.
    #[gpui::test]
    fn mode_button_shortcuts_match_the_key_bindings(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder.
        let (_fixture, _dir, _path) = open_search_window(cx);

        // Act: Read the bindings for focusing the file tree and focusing search.
        let bound = with_workspace(cx, |_, window, _| {
            [
                window.bindings_for_action(&FocusFileTree),
                window.bindings_for_action(&FocusSearch),
            ]
            .map(|bindings| {
                let keystroke = &bindings[0].keystrokes()[0];
                let modifiers = keystroke.modifiers();
                (
                    modifiers.platform,
                    modifiers.shift,
                    keystroke.key().to_uppercase(),
                )
            })
        });

        // Assert: Both are Cmd+Shift, and the key is the same as the last character of the tooltip.
        for (button, (platform, shift, key)) in SIDEBAR_MODE_BUTTONS.iter().zip(bound) {
            assert!(platform && shift);
            assert_eq!(button.shortcut, format!("⇧⌘{key}"));
        }
    }

    // Summary: The two switch buttons are laid out at the left below the title bar, as squares of
    // `SIDEBAR_MODE_BUTTON_PX`.
    #[gpui::test]
    fn mode_buttons_are_laid_out_side_by_side(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder.
        let (_fixture, _dir, _path) = open_search_window(cx);

        // Act: Read the bounds of the two buttons.
        let files = debug_bounds_of(cx, "sidebar-mode-files");
        let search = debug_bounds_of(cx, "sidebar-mode-search");

        // Assert: Both are square, with centers at `mode_button_center_x` and the vertical middle
        // of the switch band.
        for (bounds, index) in [(files, 0), (search, 1)] {
            let center = bounds.center();
            assert_eq!(
                (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                (SIDEBAR_MODE_BUTTON_PX, SIDEBAR_MODE_BUTTON_PX)
            );
            assert_eq!(f32::from(center.x), mode_button_center_x(index));
            assert_eq!(
                f32::from(center.y),
                TITLE_BAR_HEIGHT_PX + SIDEBAR_MODE_BAR_HEIGHT_PX / 2.0
            );
        }
    }

    // Summary: The two switch buttons are conveyed to assistive technology as buttons named "Files"
    // and "Search".
    #[gpui::test]
    fn mode_buttons_are_named_buttons_for_assistive_technology(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder and draw it with assistive technology in use.
        let (_fixture, _dir, _path) = open_search_window(cx);
        let window = cx.windows()[0];
        VisualTestContext::from_window(window, cx)
            .into_mut()
            .simulate_accessibility_activation();
        draw_frame(cx);

        // Act: Read the accessibility tree of the drawn elements.
        let tree = with_workspace(cx, |_, window, _| window.debug_a11y_tree_json()).unwrap();

        // Assert: There are buttons named "Files" and "Search".
        for button in &SIDEBAR_MODE_BUTTONS {
            let label = button.label(&EN);
            let named = format!(
                "\"role\": \"Button\",\n        \"on_action\": [\n          \"Click\"\n        ],\n        \"label\": \"{label}\""
            );
            assert!(tree.contains(&named), "{label}: {tree}");
        }
    }

    /// Whether a solid-color rectangle of `color` is drawn as the background of a sidebar list row
    /// (the full width minus the left and right margins).
    fn sidebar_has_row_background(cx: &mut TestAppContext, color: Color) -> bool {
        let window = cx.windows()[0];
        let scale = cx
            .update_window(window, |_, window, _| window.scale_factor())
            .unwrap();
        let wanted = Hsla::from(color);
        let top = (TITLE_BAR_HEIGHT_PX + SIDEBAR_MODE_BAR_HEIGHT_PX) * scale;
        let row_width = (SIDEBAR_DEFAULT_WIDTH_PX - 2.0 * ui::theme::SELECTION_MARGIN_PX) * scale;
        solid_backgrounds(cx, |rect| {
            rect[1] >= top && (rect[2] - row_width).abs() <= 2.0 * scale
        })
        .contains(&wanted)
    }

    // Summary: The selected row of the file tree gets the `selection.row` background if the tree
    // has focus, and `selection.row_unfocused` if not.
    #[gpui::test]
    fn file_tree_selected_row_follows_the_tree_focus(cx: &mut TestAppContext) {
        // Arrange: Select the `a.txt` row, with the tree having focus.
        let (_fixture, _dir) = open_viewer_window(cx);
        click_file(cx, "a.txt", 1);
        draw_frame(cx);
        let theme = Theme::DUSK;

        // Assert: The selected row's background is `row`, not `row_unfocused`.
        assert!(sidebar_has_row_background(cx, theme.selection.row));
        assert!(!sidebar_has_row_background(
            cx,
            theme.selection.row_unfocused
        ));

        // Act: Move focus to the pane.
        dispatch(cx, FocusPaneRight);

        // Assert: The selected row's background becomes `row_unfocused`.
        assert!(!sidebar_has_row_background(cx, theme.selection.row));
        assert!(sidebar_has_row_background(
            cx,
            theme.selection.row_unfocused
        ));
    }

    // Summary: The selected row of the search results gets the `selection.row` background if the
    // results have focus, and `selection.row_unfocused` if not.
    #[gpui::test]
    fn search_selected_row_follows_the_results_focus(cx: &mut TestAppContext) {
        // Arrange: Search for "needle" and select the `src/b.rs` row (the results have focus).
        let (_fixture, _dir, _path) = open_search_window(cx);
        search_for(cx, "needle");
        let line = result_row_of(cx, "src/b.rs", Some(1));
        click_result(cx, line, 1);
        draw_frame(cx);
        let theme = Theme::DUSK;

        // Assert: The selected row's background is `row`, not `row_unfocused`.
        assert!(sidebar_has_row_background(cx, theme.selection.row));
        assert!(!sidebar_has_row_background(
            cx,
            theme.selection.row_unfocused
        ));

        // Act: Move focus to the search field.
        type_keys(cx, "cmd-shift-f");
        draw_frame(cx);

        // Assert: The selected row's background becomes `row_unfocused`.
        assert!(!sidebar_has_row_background(cx, theme.selection.row));
        assert!(sidebar_has_row_background(
            cx,
            theme.selection.row_unfocused
        ));
    }

    // Summary: Clicking the "Files" tab does not select a tree row, and Cmd+Shift+E selects the
    // first row of the tree.
    #[gpui::test]
    fn files_tab_click_does_not_select_but_cmd_shift_e_does(cx: &mut TestAppContext) {
        // Arrange: A window with a folder switched to search. Nothing is selected in the tree.
        let (_fixture, _dir, path) = open_search_window(cx);
        type_keys(cx, "cmd-shift-f");
        let tree_selection = |cx: &mut TestAppContext| {
            with_workspace(cx, |workspace, _, cx| {
                let tree = workspace.sidebar.as_ref().unwrap().tree.read(cx);
                tree.selected().map(Path::to_path_buf)
            })
        };
        assert_eq!(tree_selection(cx), None);

        // Act: Click the "Files" tab.
        click(
            cx,
            mode_button_center_x(0),
            TITLE_BAR_HEIGHT_PX + SIDEBAR_MODE_BAR_HEIGHT_PX / 2.0,
            1,
        );

        // Assert: It switches to the tree and focus moves, and no row is selected.
        assert_eq!(sidebar_mode(cx), SidebarMode::Files);
        assert!(tree_has_focus_now(cx));
        assert_eq!(tree_selection(cx), None);

        // Act: Return to search and press Cmd+Shift+E.
        type_keys(cx, "cmd-shift-f");
        type_keys(cx, "cmd-shift-e");

        // Assert: The first row of the tree is selected.
        assert_eq!(tree_selection(cx), Some(path.join("src")));
    }

    // Summary: In a window without a folder, Cmd+Shift+F does nothing.
    #[gpui::test]
    fn cmd_shift_f_without_folder_does_nothing(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        assert!(focused_terminal_has_focus(cx));

        // Act: Press Cmd+Shift+F.
        type_keys(cx, "cmd-shift-f");

        // Assert: There is no sidebar, and focus stays on the terminal.
        assert!(!has_sidebar(cx));
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: Search results are grouped by file, excluded files and binaries do not appear, and
    // clicking a heading collapses it.
    #[gpui::test]
    fn results_are_grouped_by_file_and_header_click_collapses(cx: &mut TestAppContext) {
        // Arrange: In a folder with an excluded file and a binary, switch to search with
        // Cmd+Shift+F.
        let (_fixture, _dir, _path) = open_search_window(cx);

        // Act: Type "needle" and wait for the search to finish.
        type_keys(cx, "cmd-shift-f");
        set_search_text(cx, "needle");
        let before_delay = panel_state(cx, |panel| panel.state());
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.executor()
                .advance_clock(sidebar::search_panel::SEARCH_DELAY);
            panel_state(cx, |panel| panel.state() == SearchState::Done)
        });

        // Assert: Right after typing it has not searched yet, and after searching only `a.txt` and
        // `src/b.rs` are listed, with line numbers 1-based.
        assert_eq!(before_delay, SearchState::Empty);
        let mut paths: Vec<_> = panel_state(cx, |panel| {
            panel.results().iter().map(|f| f.path.clone()).collect()
        });
        paths.sort();
        assert_eq!(paths, [PathBuf::from("a.txt"), PathBuf::from("src/b.rs")]);
        assert_eq!(result_lines(cx, "a.txt"), [2, 3, 4, 5]);
        assert_eq!(result_lines(cx, "src/b.rs"), [1]);
        assert_eq!(panel_state(cx, |panel| panel.rows().len()), 2 + 5);

        // Act: Click the heading of `a.txt`.
        let header = result_row_of(cx, "a.txt", None);
        draw_frame(cx);
        click_result(cx, header, 1);

        // Assert: The four rows of `a.txt` disappear, leaving two headings and one row of
        // `src/b.rs`.
        assert_eq!(panel_state(cx, |panel| panel.rows().len()), 3);
        assert!(panel_state(cx, |panel| panel.is_collapsed(Path::new("a.txt"))));

        // Act: Click it again.
        click_result(cx, header, 1);

        // Assert: The rows come back.
        assert_eq!(panel_state(cx, |panel| panel.rows().len()), 7);
    }

    // Summary: The toggles for case, whole word, and regular expression work both by key and by
    // button.
    #[gpui::test]
    fn option_keys_and_buttons_change_results(cx: &mut TestAppContext) {
        // Arrange: Show the results of searching for "needle". The second to fifth lines of a.txt
        // match.
        let (_fixture, _dir, _path) = open_search_window(cx);
        search_for(cx, "needle");
        assert_eq!(result_lines(cx, "a.txt"), [2, 3, 4, 5]);

        // Act: Press Cmd+Option+C.
        type_keys(cx, "cmd-alt-c");
        settle_search(cx);

        // Assert: It becomes case-sensitive and line 4 (1-based), "Needle", drops out.
        assert_eq!(result_lines(cx, "a.txt"), [2, 3, 5]);

        // Act: Press Cmd+Option+W.
        type_keys(cx, "cmd-alt-w");
        settle_search(cx);

        // Assert: It becomes whole-word and line 5 (1-based), "needles", drops out too.
        assert_eq!(result_lines(cx, "a.txt"), [2, 3]);

        // Act: Click the "Aa" button to turn off case sensitivity.
        click_option_button(cx, 0);
        settle_search(cx);

        // Assert: Line 4 (1-based), "Needle", comes back.
        assert_eq!(result_lines(cx, "a.txt"), [2, 3, 4]);
        assert!(!panel_state(cx, |panel| panel.options().case_sensitive));

        // Act: Change the query to "needl.", then click the ".*" button to turn on regular
        // expressions.
        set_search_text(cx, "needl.");
        type_keys(cx, "enter");
        settle_search(cx);
        let plain = result_lines(cx, "a.txt");
        click_option_button(cx, 2);
        settle_search(cx);

        // Assert: While regular expressions are off it does not match, and after turning them on
        // three lines of "needle" match.
        assert_eq!(plain, Vec::<u32>::new());
        assert_eq!(result_lines(cx, "a.txt"), [2, 3, 4]);
        assert!(panel_state(cx, |panel| panel.options().regex));

        // Act: Enter an unclosed parenthesis.
        set_search_text(cx, "(");
        type_keys(cx, "enter");
        settle_search(cx);

        // Assert: It goes into an error state and the results disappear.
        assert_eq!(
            panel_state(cx, |panel| panel.state()),
            SearchState::InvalidRegex
        );
        assert_eq!(panel_state(cx, |panel| panel.results().len()), 0);
    }

    // Summary: A single click or the up and down arrows on a result row selects the match of that
    // row in a preview tab and leaves focus on the results, and Enter makes it a regular tab and
    // moves focus.
    #[gpui::test]
    fn click_and_arrows_preview_and_enter_pins_with_focus(cx: &mut TestAppContext) {
        // Arrange: Show the results of searching for "needle".
        let (_fixture, _dir, _path) = open_search_window(cx);
        search_for(cx, "needle");
        let line2 = result_row_of(cx, "a.txt", Some(2));

        // Act: Click line 2 (1-based) of `a.txt` once.
        click_result(cx, line2, 1);
        wait_for_files_loaded(cx);

        // Assert: It opens in a preview tab, the match on that line is selected, and focus stays on
        // the results.
        let pane = only_file_pane(cx);
        assert_eq!(file_tabs(cx, pane), [("a.txt".to_owned(), true)]);
        assert_eq!(selection_span_of_active_file(cx), Some((1, 0..6)));
        assert_eq!(selected_text_of_active_file(cx), Some("needle".to_owned()));
        assert!(search_results_have_focus(cx));
        assert!(!file_view_has_focus(cx));

        // Act: Press the down arrow.
        type_keys(cx, "down");
        wait_for_files_loaded(cx);

        // Assert: The match on the next line, line 3 (1-based), is selected in the preview, and
        // focus stays on the results.
        assert_eq!(file_tabs(cx, pane), [("a.txt".to_owned(), true)]);
        assert_eq!(selection_span_of_active_file(cx), Some((2, 5..11)));
        assert_eq!(selected_text_of_active_file(cx), Some("needle".to_owned()));
        assert!(search_results_have_focus(cx));

        // Act: Press the up arrow.
        type_keys(cx, "up");
        wait_for_files_loaded(cx);

        // Assert: It returns to the match on line 2 (1-based).
        assert_eq!(selection_span_of_active_file(cx), Some((1, 0..6)));
        assert_eq!(selected_text_of_active_file(cx), Some("needle".to_owned()));

        // Act: Press Enter.
        type_keys(cx, "enter");
        wait_for_files_loaded(cx);

        // Assert: It becomes a regular tab and focus moves to the tab.
        assert_eq!(file_tabs(cx, pane), [("a.txt".to_owned(), false)]);
        assert_eq!(selection_span_of_active_file(cx), Some((1, 0..6)));
        assert_eq!(selected_text_of_active_file(cx), Some("needle".to_owned()));
        assert!(file_view_has_focus(cx));
        assert!(!search_results_have_focus(cx));
    }

    // Summary: Double-clicking a result row selects the match of that row in a regular tab and
    // moves focus to the tab.
    #[gpui::test]
    fn double_click_on_result_opens_pinned_tab_with_focus(cx: &mut TestAppContext) {
        // Arrange: Show the results of searching for "needle".
        let (_fixture, _dir, _path) = open_search_window(cx);
        search_for(cx, "needle");
        let line1 = result_row_of(cx, "src/b.rs", Some(1));

        // Act: Double-click line 1 (1-based) of `src/b.rs`.
        click_result(cx, line1, 1);
        click_result(cx, line1, 2);
        wait_for_files_loaded(cx);

        // Assert: It opens in a regular tab, the match on that line is selected, and the tab has
        // focus.
        let pane = only_file_pane(cx);
        assert_eq!(file_tabs(cx, pane), [("b.rs".to_owned(), false)]);
        assert_eq!(selection_span_of_active_file(cx), Some((0, 3..9)));
        assert_eq!(selected_text_of_active_file(cx), Some("needle".to_owned()));
        assert!(file_view_has_focus(cx));
    }

    // Summary: The down arrow from the field moves to the results and selects the first row, and
    // the up arrow on the first row returns to the field.
    #[gpui::test]
    fn down_from_input_enters_results_and_up_returns(cx: &mut TestAppContext) {
        // Arrange: Show the results of searching for "needle". Focus is on the field.
        let (_fixture, _dir, _path) = open_search_window(cx);
        search_for(cx, "needle");
        assert!(search_input_has_focus(cx));

        // Act: Press the down arrow.
        type_keys(cx, "down");
        wait_for_files_loaded(cx);

        // Assert: Focus moves to the results, and the first row is selected and opened in the
        // preview.
        assert!(search_results_have_focus(cx));
        let first_line = panel_state(cx, |panel| {
            panel
                .rows()
                .iter()
                .position(|row| matches!(row, Row::Line(..)))
                .unwrap()
        });
        let selected_row = panel_state(cx, |panel| {
            let (file, line) = panel.selected().unwrap();
            panel
                .rows()
                .iter()
                .position(|row| *row == Row::Line(file, line))
                .unwrap()
        });
        assert_eq!(selected_row, first_line);
        let pane = only_file_pane(cx);
        assert!(file_tabs(cx, pane)[0].1);

        // Act: Press the up arrow.
        type_keys(cx, "up");

        // Assert: Focus returns to the field.
        assert!(search_input_has_focus(cx));
    }

    fn selected_result_row(cx: &mut TestAppContext) -> Option<usize> {
        panel_state(cx, |panel| {
            let (file, line) = panel.selected()?;
            panel
                .rows()
                .iter()
                .position(|row| *row == Row::Line(file, line))
        })
    }

    fn next_line_row_after(cx: &mut TestAppContext, row: usize) -> usize {
        panel_state(cx, |panel| {
            (row + 1..panel.rows().len())
                .find(|&next| matches!(panel.rows()[next], Row::Line(..)))
                .unwrap()
        })
    }

    // Summary: When the field has focus, the down arrow selects the first result row, or the next
    // row if one is selected, and the up arrow does nothing.
    #[gpui::test]
    fn down_from_input_moves_past_the_selection_and_up_does_nothing(cx: &mut TestAppContext) {
        // Arrange: Show the results of searching for "needle". Focus is on the field and nothing is
        // selected.
        let (_fixture, _dir, _path) = open_search_window(cx);
        search_for(cx, "needle");

        // Act: Press the up arrow.
        type_keys(cx, "up");

        // Assert: Nothing is selected and focus stays on the field.
        assert_eq!(selected_result_row(cx), None);
        assert!(search_input_has_focus(cx));

        // Act: Press the down arrow.
        type_keys(cx, "down");
        wait_for_files_loaded(cx);

        // Assert: The first result row is selected and focus moves to the results.
        let first = selected_result_row(cx);
        assert_eq!(first, Some(next_line_row_after(cx, 0)));
        assert!(search_results_have_focus(cx));

        // Act: Select the second row with the down arrow, return focus to the field with
        // Cmd+Shift+F, and press the down arrow.
        type_keys(cx, "down");
        let second = selected_result_row(cx).unwrap();
        type_keys(cx, "cmd-shift-f");
        type_keys(cx, "down");

        // Assert: The row after the second is selected, and the same row is not reopened.
        assert_eq!(second, next_line_row_after(cx, first.unwrap()));
        assert_eq!(
            selected_result_row(cx),
            Some(next_line_row_after(cx, second))
        );

        // Act: Return focus to the field with Cmd+Shift+F and press the up arrow.
        let before_up = selected_result_row(cx);
        type_keys(cx, "cmd-shift-f");
        type_keys(cx, "up");

        // Assert: The selection does not change and focus stays on the field.
        assert_eq!(selected_result_row(cx), before_up);
        assert!(search_input_has_focus(cx));
    }

    // Summary: When the search field has confirmed text, Enter during composition and Enter right
    // after confirming do not search, and the confirmed input is searched after SEARCH_DELAY has
    // passed.
    #[gpui::test]
    fn enter_while_composing_in_sidebar_search_does_not_search(cx: &mut TestAppContext) {
        // Arrange: In a folder with a file containing the Japanese word for "design", move focus to
        // the search field and enter its already confirmed first character.
        let (_fixture, _dir, path) = open_search_window(cx);
        fs::write(path.join("jp.txt"), "設計の話\n").unwrap();
        type_keys(cx, "cmd-shift-f");
        set_search_text(cx, "設");
        let mut handler = with_workspace(cx, |workspace, _, cx| TextInputHandler {
            input: workspace
                .sidebar
                .as_ref()
                .unwrap()
                .search
                .read(cx)
                .input()
                .clone(),
        });

        // Act: Put the reading of the second character into composition and press Enter.
        with_workspace(cx, |_, window, cx| {
            handler.replace_and_mark_text_in_range(None, "けい", None, window, cx)
        });
        type_keys(cx, "enter");

        // Assert: It has not searched.
        assert_eq!(panel_state(cx, |panel| panel.state()), SearchState::Empty);

        // Act: Press Enter right after confirming the second character, before redrawing.
        with_workspace(cx, |_, window, cx| {
            handler.replace_text_in_range(None, "計", window, cx)
        });
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "enter");

        // Assert: It has not searched yet.
        assert_eq!(panel_state(cx, |panel| panel.state()), SearchState::Empty);

        // Act: Wait for SEARCH_DELAY to pass and for the search to finish.
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.executor()
                .advance_clock(sidebar::search_panel::SEARCH_DELAY);
            panel_state(cx, |panel| panel.state() == SearchState::Done)
        });

        // Assert: The results of searching for the confirmed Japanese word appear.
        assert_eq!(result_lines(cx, "jp.txt"), [1]);
    }

    fn right_click(cx: &mut TestAppContext, y: f32) {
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

    fn choose(cx: &mut TestAppContext, item: &'static str) {
        let center = debug_bounds_of(cx, item).center();
        click(cx, f32::from(center.x), f32::from(center.y), 1);
    }

    fn menu_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
        let fixture = setup(cx);
        let (dir, root) = project_with_entries();
        open_active_window(cx, Some(&root));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);
        started(&fixture, 1);
        (fixture, dir, root)
    }

    // Summary: "Reveal in Finder" passes the absolute path of the clicked entry.
    #[gpui::test]
    fn reveal_passes_the_path_of_the_entry(cx: &mut TestAppContext) {
        // Arrange: Open a window on a folder.
        let (_fixture, _dir, root) = menu_window(cx);

        // Act: Choose the item on `a.txt`.
        let row = row_of(cx, "a.txt");
        right_click(cx, row_y(row));
        choose(cx, "file-tree-menu-reveal");

        // Assert: Only the path of `a.txt` is revealed.
        assert_eq!(
            REVEALED.with(|revealed| revealed.borrow().clone()),
            [root.join("a.txt")]
        );
    }

    // Summary: "Open in Terminal" on a folder adds a terminal in that folder to the focused pane,
    // and it has the focus.
    #[gpui::test]
    fn open_in_terminal_on_a_folder_adds_a_tab_to_the_focused_pane(cx: &mut TestAppContext) {
        // Arrange: Split to the right, which focuses the right pane.
        let (fixture, _dir, root) = menu_window(cx);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        started(&fixture, 2);

        // Act: Choose the item on `sub/`.
        let row = row_of(cx, "sub/");
        right_click(cx, row_y(row));
        choose(cx, "file-tree-menu-open-terminal");

        // Assert: The right pane gains the selected tab, its shell starts in `sub/` and it has the
        // focus.
        assert_eq!(tab_count(cx, left), 1);
        assert_eq!(tab_count(cx, right), 2);
        assert_eq!(active_tab(cx), 1);
        assert_eq!(started(&fixture, 3)[2].1, root.join("sub"));
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: "Open in Terminal" below the rows starts the shell in the root.
    #[gpui::test]
    fn open_in_terminal_on_empty_space_uses_the_root(cx: &mut TestAppContext) {
        // Arrange: Open a window on a folder.
        let (fixture, _dir, root) = menu_window(cx);

        // Act: Choose the item below the rows.
        right_click(cx, row_y(10));
        choose(cx, "file-tree-menu-open-terminal");

        // Assert: The shell starts in the root.
        assert_eq!(started(&fixture, 2)[1].1, root);
    }

    // Summary: "Open in Terminal" on a file starts the shell in the folder of the file.
    #[gpui::test]
    fn open_in_terminal_on_a_file_uses_its_folder(cx: &mut TestAppContext) {
        // Arrange: Open `sub/`.
        let (fixture, _dir, root) = menu_window(cx);
        let row = row_of(cx, "sub/");
        click_tree_row(cx, row);
        assert_tree_rows(cx, &["sub/", "  deep/", "  inner.txt", "a.txt", "b.txt"]);

        // Act: Choose the item on `sub/inner.txt`.
        let row = row_of(cx, "  inner.txt");
        right_click(cx, row_y(row));
        choose(cx, "file-tree-menu-open-terminal");

        // Assert: The shell starts in `sub/`.
        assert_eq!(started(&fixture, 2)[1].1, root.join("sub"));
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: Closing the menu with Escape gives the focus back to the terminal.
    #[gpui::test]
    fn escape_from_the_tree_menu_returns_to_the_terminal(cx: &mut TestAppContext) {
        // Arrange: Open the menu while the terminal has the focus.
        let (_fixture, _dir, _root) = menu_window(cx);
        assert!(focused_terminal_has_focus(cx));
        right_click(cx, row_y(0));
        assert!(!focused_terminal_has_focus(cx));

        // Act: Press Escape.
        type_keys(cx, "escape");

        // Assert: The terminal has the focus again.
        assert!(focused_terminal_has_focus(cx));
    }

    fn type_new_name(cx: &mut TestAppContext, name: &str) {
        type_keys(cx, "cmd-shift-e cmd-n");
        let window = cx.windows()[0];
        cx.simulate_input(window, name);
        cx.run_until_parked();
        draw_frame(cx);
    }

    // Summary: A new file made by clicking the terminal opens without taking the focus from it.
    #[gpui::test]
    fn a_file_made_by_clicking_the_terminal_leaves_the_focus_there(cx: &mut TestAppContext) {
        // Arrange: Type a name for a new file.
        let (_fixture, _dir, root) = menu_window(cx);
        let pane = focused_pane_id(cx);
        type_new_name(cx, "new.txt");

        // Act: Click the terminal.
        let rect = pane_rect(cx, pane);
        click(cx, rect.x + rect.width / 2.0, rect.y + rect.height / 2.0, 1);

        // Assert: The file is open in a tab, and the terminal keeps the focus.
        assert!(root.join("sub/new.txt").is_file());
        let opened = file_panes(cx);
        assert_eq!(opened.len(), 1);
        assert_eq!(file_tabs(cx, opened[0]), [("new.txt".to_owned(), false)]);
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: A new file does not cover the terminal that was clicked in the pane for files.
    #[gpui::test]
    fn a_file_made_by_clicking_a_terminal_in_the_file_pane_stays_behind_it(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Put a terminal tab in front of the file tab, and type a name for a new file.
        let (fixture, _dir, root) = menu_window(cx);
        open_pinned(cx, "a.txt");
        let pane = file_panes(cx)[0];
        dispatch(cx, NewTab);
        started(&fixture, 2);
        assert_eq!(focused_pane_id(cx), pane);
        type_new_name(cx, "new.txt");

        // Act: Click the terminal.
        let rect = pane_rect(cx, pane);
        click(cx, rect.x + rect.width / 2.0, rect.y + rect.height / 2.0, 1);

        // Assert: The file has a tab, and the terminal stays in front with the focus.
        assert!(root.join("new.txt").is_file());
        assert_eq!(file_tabs(cx, pane).len(), 2);
        assert_eq!(active_tab(cx), 1);
        assert!(focused_terminal_has_focus(cx));
    }

    // Summary: A right click while naming leaves the focus in the menu, and Escape closes it.
    #[gpui::test]
    fn a_right_click_while_naming_leaves_the_menu_with_the_focus(cx: &mut TestAppContext) {
        // Arrange: Type a name for a new file.
        let (_fixture, _dir, root) = menu_window(cx);
        type_new_name(cx, "new.txt");

        // Act: Right click below the rows.
        right_click(cx, row_y(10));

        // Assert: The file is open, and the tree, which holds the menu, has the focus.
        assert!(root.join("sub/new.txt").is_file());
        assert_eq!(file_panes(cx).len(), 1);
        assert!(tree_has_focus_now(cx));

        // Act: Press Escape.
        type_keys(cx, "escape");

        // Assert: The menu closes and the tree keeps the focus.
        assert!(!menu_is_drawn(cx));
        assert!(tree_has_focus_now(cx));
    }

    fn menu_is_drawn(cx: &mut TestAppContext) -> bool {
        draw_frame(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();
        visual.debug_bounds("file-tree-menu").is_some()
    }
}
