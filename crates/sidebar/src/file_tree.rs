//! The file tree shown in the sidebar.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, MouseDownEvent, ParentElement,
    Pixels, Point, Render, ScrollStrategy, Stateful, StatefulInteractiveElement, Styled,
    Subscription, UniformListScrollHandle, Window, actions, div, px, uniform_list,
};
use project::{Entry, EntryKind};

use crate::texts::texts;
use ui::assets::{Icon, file_icon, icon};
use ui::context_menu::{ContextMenu, ContextMenuEvent, MenuEntry, MenuItem};
use ui::theme::{Color, SELECTION_MARGIN_PX, Theme};

pub(crate) const KEY_CONTEXT: &str = "FileTree";

actions!(
    specula,
    [
        SelectPreviousEntry,
        SelectNextEntry,
        ExpandEntry,
        CollapseEntry,
        ConfirmEntry
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPreviousEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("right", ExpandEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("left", CollapseEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", ConfirmEntry, Some(KEY_CONTEXT)),
    ]);
}

pub const ROW_HEIGHT_PX: f32 = 22.0;
const FONT_SIZE_PX: f32 = 13.0;
const ROW_PADDING_PX: f32 = 6.0;
pub(crate) const CHEVRON_SLOT_PX: f32 = 14.0;
const INDENT_PX: f32 = CHEVRON_SLOT_PX;
const ICON_PX: f32 = 14.0;
const ICON_GAP_PX: f32 = 4.0;
const GUIDE_WIDTH_PX: f32 = 1.0;
const GITIGNORE_NAME: &str = ".gitignore";

enum DirState {
    Loading,
    Loaded(Vec<Entry>),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
    File,
    Dir {
        expanded: bool,
    },
    /// Stands for the entries of a folder that could not be read.
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    pub depth: usize,
    pub kind: RowKind,
    pub ignored: bool,
}

impl Row {
    fn is_selectable(&self) -> bool {
        !matches!(self.kind, RowKind::Unreadable)
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The text drawn for the row: the name, or the notice that stands for an unreadable folder.
    pub fn label(&self, cx: &App) -> String {
        match self.kind {
            RowKind::Unreadable => texts(cx).tree_unreadable.to_owned(),
            _ => self.name(),
        }
    }
}

pub enum FileTreeEvent {
    Open { path: PathBuf, preview: bool },
    Reveal { path: PathBuf },
    OpenTerminal { dir: PathBuf },
}

#[derive(Clone, Copy)]
enum MenuCommand {
    CopyPath,
    CopyRelativePath,
    Reveal,
    OpenTerminal,
}

struct MenuTarget {
    path: PathBuf,
    is_dir: bool,
}

struct OpenMenu {
    view: Entity<ContextMenu<MenuCommand>>,
    _events: Subscription,
}

/// Returns `.` for `root` itself.
fn relative_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    if relative.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        relative.to_string_lossy().into_owned()
    }
}

type DirRead = (PathBuf, io::Result<Vec<Entry>>);

fn read_dirs(root: &Path, mut targets: Vec<(PathBuf, bool)>) -> Vec<DirRead> {
    targets.sort_by_key(|(dir, _)| dir.components().count());
    let mut reads: Vec<DirRead> = Vec::with_capacity(targets.len());
    for (dir, current) in targets {
        let ignored = fresh_ignored(&reads, &dir).unwrap_or(current);
        let result = project::read_dir(root, &dir, ignored);
        reads.push((dir, result));
    }
    reads
}

fn fresh_ignored(reads: &[DirRead], dir: &Path) -> Option<bool> {
    let parent = dir.parent()?;
    let (_, Ok(entries)) = reads.iter().find(|(read, _)| read == parent)? else {
        return None;
    };
    entries
        .iter()
        .find(|entry| entry.path == dir)
        .map(|entry| entry.ignored)
}

pub struct FileTree {
    root: PathBuf,
    expanded: HashSet<PathBuf>,
    dirs: HashMap<PathBuf, DirState>,
    stamps: HashMap<PathBuf, u64>,
    next_stamp: u64,
    selected: Option<PathBuf>,
    rows: Vec<Row>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    menu: Option<OpenMenu>,
}

impl EventEmitter<FileTreeEvent> for FileTree {}

impl FileTree {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> FileTree {
        let mut tree = FileTree {
            root: root.clone(),
            expanded: HashSet::new(),
            dirs: HashMap::new(),
            stamps: HashMap::new(),
            next_stamp: 0,
            selected: None,
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            menu: None,
        };
        tree.load(root, false, cx);
        tree
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn select_first_if_none(&mut self, cx: &mut Context<Self>) {
        if self.selected_index().is_some() {
            return;
        }
        if let Some(index) = self.rows.iter().position(Row::is_selectable) {
            self.select_index(index, cx);
        }
    }

    fn load(&mut self, dir: PathBuf, ignored: bool, cx: &mut Context<Self>) {
        self.dirs.insert(dir.clone(), DirState::Loading);
        self.read(vec![(dir, ignored)], cx);
    }

    fn read(&mut self, targets: Vec<(PathBuf, bool)>, cx: &mut Context<Self>) {
        self.next_stamp += 1;
        let stamp = self.next_stamp;
        for (dir, _) in &targets {
            self.stamps.insert(dir.clone(), stamp);
        }
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let reads = cx
                .background_executor()
                .spawn(async move { read_dirs(&root, targets) })
                .await;
            this.update(cx, |tree, cx| tree.finish_read(stamp, reads, cx))
                .ok();
        })
        .detach();
    }

    fn finish_read(&mut self, stamp: u64, reads: Vec<DirRead>, cx: &mut Context<Self>) {
        for (dir, result) in reads {
            if self.stamps.get(&dir) != Some(&stamp) {
                continue;
            }
            match result {
                Ok(entries) => {
                    self.forget_vanished_dirs(&dir, &entries);
                    self.dirs.insert(dir, DirState::Loaded(entries));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound && dir != self.root => {
                    self.forget_subtree(&dir);
                }
                Err(error) => {
                    log::warn!("failed to read {}: {error}", dir.display());
                    self.dirs.insert(dir, DirState::Failed);
                }
            }
        }
        self.rebuild_rows();
        if self
            .selected
            .as_deref()
            .is_some_and(|path| self.is_known_missing(path))
        {
            self.selected = None;
        }
        cx.notify();
    }

    fn forget_vanished_dirs(&mut self, dir: &Path, entries: &[Entry]) {
        let Some(DirState::Loaded(old)) = self.dirs.get(dir) else {
            return;
        };
        let vanished: Vec<PathBuf> = old
            .iter()
            .filter(|old| {
                old.kind == EntryKind::Dir
                    && !entries
                        .iter()
                        .any(|new| new.kind == EntryKind::Dir && new.path == old.path)
            })
            .map(|old| old.path.clone())
            .collect();
        for path in vanished {
            self.forget_subtree(&path);
        }
    }

    fn forget_subtree(&mut self, dir: &Path) {
        self.dirs.retain(|path, _| !path.starts_with(dir));
        self.expanded.retain(|path| !path.starts_with(dir));
        self.stamps.retain(|path, _| !path.starts_with(dir));
    }

    fn is_known_missing(&self, path: &Path) -> bool {
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return false;
        };
        let mut dir = self.root.clone();
        for part in relative.components() {
            let child = dir.join(part);
            match self.dirs.get(&dir) {
                Some(DirState::Loaded(entries)) => {
                    if !entries.iter().any(|entry| entry.path == child) {
                        return true;
                    }
                }
                _ => return false,
            }
            dir = child;
        }
        false
    }

    fn is_reloadable(&self, dir: &Path) -> bool {
        matches!(
            self.dirs.get(dir),
            Some(DirState::Loaded(_) | DirState::Loading)
        )
    }

    fn dirs_to_reload(&self, changed: &[PathBuf]) -> Vec<PathBuf> {
        let mut dirs = BTreeSet::new();
        for path in changed {
            if !path.starts_with(&self.root) || project::is_hidden_path(&self.root, path) {
                continue;
            }
            let Some(parent) = path.parent() else {
                continue;
            };
            if path.file_name().is_some_and(|name| name == GITIGNORE_NAME) {
                dirs.extend(
                    self.dirs
                        .keys()
                        .filter(|dir| dir.starts_with(parent) && self.is_reloadable(dir))
                        .cloned(),
                );
            } else if self.is_reloadable(parent) {
                dirs.insert(parent.to_path_buf());
            }
        }
        dirs.into_iter().collect()
    }

    fn dir_ignored(&self, dir: &Path) -> bool {
        let Some(DirState::Loaded(siblings)) =
            dir.parent().and_then(|parent| self.dirs.get(parent))
        else {
            return false;
        };
        siblings
            .iter()
            .find(|entry| entry.path == dir)
            .is_some_and(|entry| entry.ignored)
    }

    fn reload(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            return;
        }
        let targets = dirs
            .into_iter()
            .map(|dir| {
                let ignored = self.dir_ignored(&dir);
                (dir, ignored)
            })
            .collect();
        self.read(targets, cx);
    }

    /// Rereads those parent directories of `changed` that have been read before. When `.gitignore`
    /// changed, rereads everything that has been read under its directory. Ignores paths for which
    /// `is_hidden_path` is true, paths outside root, and changes in directories that were never
    /// read.
    pub fn refresh(&mut self, changed: &[PathBuf], cx: &mut Context<Self>) {
        let dirs = self.dirs_to_reload(changed);
        self.reload(dirs, cx);
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let dirs = self
            .dirs
            .keys()
            .filter(|dir| self.is_reloadable(dir))
            .cloned()
            .collect();
        self.reload(dirs, cx);
    }

    fn rebuild_rows(&mut self) {
        let mut rows = Vec::new();
        self.push_children(&self.root, 0, &mut rows);
        self.rows = rows;
    }

    fn push_children(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        match self.dirs.get(dir) {
            Some(DirState::Loaded(entries)) => {
                for entry in entries {
                    let expanded = self.expanded.contains(&entry.path);
                    let kind = match entry.kind {
                        EntryKind::File => RowKind::File,
                        EntryKind::Dir => RowKind::Dir { expanded },
                    };
                    rows.push(Row {
                        path: entry.path.clone(),
                        depth,
                        kind,
                        ignored: entry.ignored,
                    });
                    if entry.kind == EntryKind::Dir && expanded {
                        self.push_children(&entry.path, depth + 1, rows);
                    }
                }
            }
            Some(DirState::Failed) => rows.push(Row {
                path: dir.to_path_buf(),
                depth,
                kind: RowKind::Unreadable,
                ignored: false,
            }),
            Some(DirState::Loading) | None => {}
        }
    }

    fn set_expanded(&mut self, index: usize, expanded: bool, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let RowKind::Dir { expanded: current } = row.kind else {
            return;
        };
        if current == expanded {
            return;
        }
        let path = row.path.clone();
        let ignored = row.ignored;
        if expanded {
            self.expanded.insert(path.clone());
            if !matches!(
                self.dirs.get(&path),
                Some(DirState::Loaded(_) | DirState::Loading)
            ) {
                self.load(path, ignored, cx);
            }
        } else {
            self.expanded.remove(&path);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn click_row(&mut self, index: usize, click_count: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index).filter(|row| row.is_selectable()) else {
            return;
        };
        self.selected = Some(row.path.clone());
        match row.kind {
            RowKind::Dir { expanded } => self.set_expanded(index, !expanded, cx),
            RowKind::File => cx.emit(FileTreeEvent::Open {
                path: row.path.clone(),
                preview: click_count < 2,
            }),
            RowKind::Unreadable => {}
        }
        cx.notify();
    }

    fn open_menu(
        &mut self,
        index: Option<usize>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = match index.and_then(|index| self.rows.get(index)) {
            Some(row) => {
                if row.is_selectable() {
                    self.selected = Some(row.path.clone());
                }
                MenuTarget {
                    path: row.path.clone(),
                    is_dir: row.kind != RowKind::File,
                }
            }
            None => MenuTarget {
                path: self.root.clone(),
                is_dir: true,
            },
        };
        let texts = texts(cx);
        let item = |id, label, value| {
            MenuEntry::Item(MenuItem {
                id,
                label,
                enabled: true,
                value,
            })
        };
        let entries = vec![
            item(
                "file-tree-menu-copy-path",
                texts.tree_copy_path,
                MenuCommand::CopyPath,
            ),
            item(
                "file-tree-menu-copy-relative-path",
                texts.tree_copy_relative_path,
                MenuCommand::CopyRelativePath,
            ),
            MenuEntry::Separator,
            item(
                "file-tree-menu-reveal",
                texts.tree_reveal_in_finder,
                MenuCommand::Reveal,
            ),
            item(
                "file-tree-menu-open-terminal",
                texts.tree_open_in_terminal,
                MenuCommand::OpenTerminal,
            ),
        ];
        let menu = cx.new(|cx| ContextMenu::new("file-tree-menu", position, entries, window, cx));
        let events = cx.subscribe(&menu, move |tree, _, event, cx| {
            tree.menu = None;
            if let ContextMenuEvent::Chosen(command) = event {
                tree.run_menu_command(*command, &target, cx);
            }
            cx.notify();
        });
        self.menu = Some(OpenMenu {
            view: menu,
            _events: events,
        });
        cx.notify();
    }

    fn run_menu_command(
        &mut self,
        command: MenuCommand,
        target: &MenuTarget,
        cx: &mut Context<Self>,
    ) {
        let path = &target.path;
        match command {
            MenuCommand::CopyPath => {
                let text = path.to_string_lossy().into_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            MenuCommand::CopyRelativePath => {
                let text = relative_path(&self.root, path);
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            MenuCommand::Reveal => cx.emit(FileTreeEvent::Reveal { path: path.clone() }),
            MenuCommand::OpenTerminal => {
                let dir = match path.parent() {
                    Some(parent) if !target.is_dir => parent,
                    _ => path,
                };
                cx.emit(FileTreeEvent::OpenTerminal {
                    dir: dir.to_path_buf(),
                });
            }
        }
    }

    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.rows
            .iter()
            .position(|row| row.is_selectable() && &row.path == selected)
    }

    fn select_index(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(self.rows[index].path.clone());
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn select_adjacent(&mut self, forward: bool, cx: &mut Context<Self>) {
        let selectable = |row: &Row| row.is_selectable();
        let target = match (self.selected_index(), forward) {
            (Some(current), true) => {
                (current + 1..self.rows.len()).find(|&index| selectable(&self.rows[index]))
            }
            (Some(current), false) => (0..current)
                .rev()
                .find(|&index| selectable(&self.rows[index])),
            (None, true) => self.rows.iter().position(selectable),
            (None, false) => self.rows.iter().rposition(selectable),
        };
        if let Some(index) = target {
            self.select_index(index, cx);
        }
    }

    fn expand_selected(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_index() else {
            return;
        };
        match self.rows[index].kind {
            RowKind::Dir { expanded: false } => self.set_expanded(index, true, cx),
            RowKind::Dir { expanded: true } => {
                let child = index + 1;
                if self.rows.get(child).is_some_and(|row| {
                    row.is_selectable() && row.depth == self.rows[index].depth + 1
                }) {
                    self.select_index(child, cx);
                }
            }
            _ => {}
        }
    }

    fn collapse_selected(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_index() else {
            return;
        };
        if self.rows[index].kind == (RowKind::Dir { expanded: true }) {
            self.set_expanded(index, false, cx);
            return;
        }
        let depth = self.rows[index].depth;
        if let Some(parent) = (0..index)
            .rev()
            .find(|&candidate| self.rows[candidate].depth + 1 == depth)
        {
            self.select_index(parent, cx);
        }
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_index() else {
            return;
        };
        match self.rows[index].kind {
            RowKind::Dir { expanded } => self.set_expanded(index, !expanded, cx),
            RowKind::File => cx.emit(FileTreeEvent::Open {
                path: self.rows[index].path.clone(),
                preview: false,
            }),
            RowKind::Unreadable => {}
        }
    }

    fn render_row(
        &self,
        index: usize,
        selected: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let row = &self.rows[index];
        let theme = *Theme::of(cx);
        let color = match row.kind {
            RowKind::Unreadable => theme.status.error,
            _ if row.ignored => theme.text.faint,
            _ => theme.text.primary,
        };
        let icon_color = icon_color(&theme, row.ignored);
        let (chevron, kind_icon) = match row.kind {
            RowKind::Dir { expanded: true } => (Some(Icon::ChevronDown), Some(Icon::FolderOpen)),
            RowKind::Dir { expanded: false } => (Some(Icon::ChevronRight), Some(Icon::Folder)),
            RowKind::File => (None, Some(file_icon(&row.path))),
            RowKind::Unreadable => (None, None),
        };
        let mut content = div()
            .relative()
            .flex()
            .items_center()
            .size_full()
            .rounded(px(theme.radius.medium))
            .pl(px(ROW_PADDING_PX + INDENT_PX * row.depth as f32))
            .pr(px(ROW_PADDING_PX))
            .text_size(px(FONT_SIZE_PX))
            .text_color(color)
            .whitespace_nowrap()
            .overflow_hidden();
        for level in 0..row.depth {
            let center = ROW_PADDING_PX + INDENT_PX * level as f32 + CHEVRON_SLOT_PX / 2.0;
            content = content.child(
                div()
                    .debug_selector(|| format!("tree-guide-{index}-{level}"))
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(px(center - GUIDE_WIDTH_PX / 2.0))
                    .w(px(GUIDE_WIDTH_PX))
                    .bg(theme.border.guide),
            );
        }
        let chevron_slot =
            div()
                .w(px(CHEVRON_SLOT_PX))
                .flex_none()
                .when_some(chevron, |slot, chevron| {
                    slot.child(
                        icon(chevron)
                            .debug_selector(|| format!("tree-chevron-{index}-{}", chevron.path()))
                            .size(px(CHEVRON_SLOT_PX))
                            .text_color(icon_color),
                    )
                });
        content = content.child(chevron_slot);
        if let Some(kind_icon) = kind_icon {
            content = content.child(
                icon(kind_icon)
                    .debug_selector(|| format!("tree-icon-{index}-{}", kind_icon.path()))
                    .flex_none()
                    .size(px(ICON_PX))
                    .mr(px(ICON_GAP_PX))
                    .text_color(icon_color),
            );
        }
        let label = row.label(cx);
        content = if row.kind == RowKind::Unreadable {
            content.child(
                div()
                    .debug_selector({
                        let label = label.clone();
                        move || format!("tree-unreadable:{label}")
                    })
                    .child(label),
            )
        } else {
            content.child(label)
        };
        if selected {
            content = content.bg(theme.selection.row_background(focused));
        }
        div()
            .id(("file-tree-row", index))
            .w_full()
            .h(px(ROW_HEIGHT_PX))
            .px(px(SELECTION_MARGIN_PX))
            .child(content)
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.click_row(index, event.click_count(), cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(Some(index), event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
    }
}

fn icon_color(theme: &Theme, ignored: bool) -> Color {
    if ignored {
        theme.text.faint
    } else {
        theme.text.muted
    }
}

impl Render for FileTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.contains_focused(window, cx);
        div()
            .id("file-tree")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(Theme::of(cx).surface.panel)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus_handle, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(None, event.position, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &SelectPreviousEntry, _, cx| this.select_adjacent(false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectNextEntry, _, cx| this.select_adjacent(true, cx)),
            )
            .on_action(cx.listener(|this, _: &ExpandEntry, _, cx| this.expand_selected(cx)))
            .on_action(cx.listener(|this, _: &CollapseEntry, _, cx| this.collapse_selected(cx)))
            .on_action(cx.listener(|this, _: &ConfirmEntry, _, cx| this.confirm_selected(cx)))
            .child(
                uniform_list(
                    "file-tree-rows",
                    self.rows.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let selected = this.selected_index();
                        range
                            .map(|index| {
                                this.render_row(index, selected == Some(index), focused, cx)
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .children(self.menu.as_ref().map(|menu| menu.view.clone()))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point};
    use tempfile::TempDir;

    use super::*;
    use ui::settings::Language;
    use ui::test_support::{assert_eventually_in, clipboard_text, draw, is_drawn, project};

    fn open_tree<'a>(
        cx: &'a mut TestAppContext,
        files: &[&str],
    ) -> (
        TempDir,
        PathBuf,
        Entity<FileTree>,
        &'a mut VisualTestContext,
    ) {
        cx.executor().allow_parking();
        let entries: Vec<(&str, &str)> = files.iter().map(|file| (*file, "x")).collect();
        let (dir, root) = project(&entries);
        cx.update(ui::test_support::install_defaults);
        let (tree, cx) = cx.add_window_view({
            let root = root.clone();
            |_, cx| FileTree::new(root, cx)
        });
        assert_eventually_in(&tree, cx, "the condition was not met", |tree| {
            matches!(tree.dirs.get(&tree.root), Some(DirState::Loaded(_)))
        });
        (dir, root, tree, cx)
    }

    fn names(tree: &FileTree) -> Vec<String> {
        tree.rows()
            .iter()
            .map(|row| {
                let suffix = if matches!(row.kind, RowKind::Dir { .. }) {
                    "/"
                } else {
                    ""
                };
                format!("{}{}{}", "  ".repeat(row.depth), row.name(), suffix)
            })
            .collect()
    }

    fn wait_for_rows(cx: &mut VisualTestContext, tree: &Entity<FileTree>, expected: &[&str]) {
        assert_eventually_in(tree, cx, "the condition was not met", |tree| {
            names(tree) == expected
        });
    }

    fn dimmed(tree: &FileTree) -> Vec<String> {
        tree.rows()
            .iter()
            .filter(|row| row.ignored)
            .map(|row| row.name())
            .collect()
    }

    fn expand(tree: &Entity<FileTree>, cx: &mut VisualTestContext, dir: &Path) {
        tree.update(cx, |tree, cx| {
            let index = tree.rows.iter().position(|row| row.path == dir).unwrap();
            tree.set_expanded(index, true, cx);
        });
        assert_eventually_in(tree, cx, "the condition was not met", |tree| {
            matches!(tree.dirs.get(dir), Some(DirState::Loaded(_)))
        });
    }

    fn select(tree: &Entity<FileTree>, cx: &mut VisualTestContext, path: &Path) {
        tree.update(cx, |tree, cx| {
            let index = tree.rows.iter().position(|row| row.path == path).unwrap();
            tree.select_index(index, cx);
        });
    }

    fn refresh(tree: &Entity<FileTree>, cx: &mut VisualTestContext, paths: &[PathBuf]) {
        tree.update(cx, |tree, cx| tree.refresh(paths, cx));
    }

    // Summary: Even after closing and reopening, a directory that has been read is not read again.
    #[gpui::test]
    fn reopening_a_directory_does_not_reread_it(cx: &mut TestAppContext) {
        // Arrange: Open `d/` and show the child rows.
        let (_dir, root, tree, cx) = open_tree(cx, &["d/x.txt", "d/y.txt"]);
        let d = root.join("d");
        expand(&tree, cx, &d);
        tree.read_with(cx, |tree, _| {
            assert_eq!(names(tree), ["d/", "  x.txt", "  y.txt"]);
        });

        // Act: Delete the children from disk, close `d/`, and reopen it.
        fs::remove_file(d.join("y.txt")).unwrap();
        tree.update(cx, |tree, cx| tree.set_expanded(0, false, cx));
        tree.update(cx, |tree, cx| tree.set_expanded(0, true, cx));
        cx.run_until_parked();

        // Assert: The child rows stay as they were before the deletion.
        tree.read_with(cx, |tree, _| {
            assert_eq!(names(tree), ["d/", "  x.txt", "  y.txt"]);
        });
    }

    // Summary: Creating, deleting, and renaming files in a directory that was read show up in the
    // rows, while the open state and the selection are kept.
    #[gpui::test]
    fn refresh_updates_rows_and_keeps_expansion_and_selection(cx: &mut TestAppContext) {
        // Arrange: Open `d/` and select `d/x.txt`.
        let (_dir, root, tree, cx) = open_tree(cx, &["a.txt", "d/x.txt"]);
        expand(&tree, cx, &root.join("d"));
        select(&tree, cx, &root.join("d/x.txt"));

        // Act: Create files in the root and in `d/`, and rename `a.txt`.
        fs::write(root.join("b.txt"), "x").unwrap();
        fs::write(root.join("d/y.txt"), "x").unwrap();
        fs::rename(root.join("a.txt"), root.join("c.txt")).unwrap();
        refresh(
            &tree,
            cx,
            &[
                root.join("b.txt"),
                root.join("d/y.txt"),
                root.join("a.txt"),
                root.join("c.txt"),
            ],
        );

        // Assert: The rows take the new order, `d/` stays open, and the selection stays on
        // `d/x.txt`.
        wait_for_rows(cx, &tree, &["d/", "  x.txt", "  y.txt", "b.txt", "c.txt"]);
        tree.read_with(cx, |tree, _| {
            assert_eq!(tree.selected(), Some(root.join("d/x.txt").as_path()));
            assert_eq!(tree.rows()[0].kind, RowKind::Dir { expanded: true });
        });

        // Act: Delete the selected file.
        fs::remove_file(root.join("d/x.txt")).unwrap();
        refresh(&tree, cx, &[root.join("d/x.txt")]);

        // Assert: The row disappears, and the selection is cleared.
        wait_for_rows(cx, &tree, &["d/", "  y.txt", "b.txt", "c.txt"]);
        tree.read_with(cx, |tree, _| assert_eq!(tree.selected(), None));
    }

    // Summary: Deleting an open directory removes its rows and what was remembered about it, and
    // recreating it shows it closed.
    #[gpui::test]
    fn refresh_forgets_a_removed_directory(cx: &mut TestAppContext) {
        // Arrange: Open `d/` and select a file inside it.
        let (_dir, root, tree, cx) = open_tree(cx, &["d/x.txt", "z.txt"]);
        let d = root.join("d");
        expand(&tree, cx, &d);
        select(&tree, cx, &root.join("d/x.txt"));

        // Act: Delete `d/`.
        fs::remove_dir_all(&d).unwrap();
        refresh(&tree, cx, std::slice::from_ref(&d));

        // Assert: The rows, the read record, and the open state disappear, and the selection is
        // cleared.
        wait_for_rows(cx, &tree, &["z.txt"]);
        tree.read_with(cx, |tree, _| {
            assert!(!tree.dirs.contains_key(&d));
            assert!(!tree.expanded.contains(&d));
            assert_eq!(tree.selected(), None);
        });

        // Act: Recreate it with the same name.
        fs::create_dir(&d).unwrap();
        fs::write(d.join("n.txt"), "x").unwrap();
        refresh(&tree, cx, std::slice::from_ref(&d));

        // Assert: A closed row appears.
        wait_for_rows(cx, &tree, &["d/", "z.txt"]);
        tree.read_with(cx, |tree, _| {
            assert_eq!(tree.rows()[0].kind, RowKind::Dir { expanded: false });
        });
    }

    // Summary: Changes in a directory never read, inside `.git`, to `.DS_Store`, and outside root
    // do not become reread targets, and a change directly under the root targets only the root.
    #[gpui::test]
    fn refresh_ignores_unloaded_dirs_git_and_outside_paths(cx: &mut TestAppContext) {
        // Arrange: Make it so that only the root has been read (`sub/` is not open).
        let (_dir, root, tree, cx) = open_tree(cx, &["sub/a.txt", "top.txt"]);
        let targets = |cx: &mut VisualTestContext, paths: Vec<PathBuf>| {
            tree.read_with(cx, |tree, _| tree.dirs_to_reload(&paths))
        };

        // Act & Assert: A change directly under the root rereads only the root.
        assert_eq!(
            targets(cx, vec![root.join("new.txt")]),
            std::slice::from_ref(&root)
        );

        // Act & Assert: A change inside `sub/`, which was never read, rereads nothing.
        assert_eq!(
            targets(cx, vec![root.join("sub/new.txt")]),
            Vec::<PathBuf>::new()
        );

        // Act & Assert: Changes inside `.git`, to `.git` itself, to `.DS_Store`, and outside root
        // reread nothing.
        assert_eq!(
            targets(
                cx,
                vec![
                    root.join(".git/index.lock"),
                    root.join(".git"),
                    root.join(".DS_Store"),
                    PathBuf::from("/elsewhere/x.txt"),
                ]
            ),
            Vec::<PathBuf>::new()
        );

        // Act: Create a file in `sub/`, which is not open, and notify.
        fs::write(root.join("sub/new.txt"), "x").unwrap();
        refresh(&tree, cx, &[root.join("sub/new.txt")]);

        // Assert: `sub/` is not read and no read record is made. Opening it shows the new content.
        tree.read_with(cx, |tree, _| {
            assert!(!tree.dirs.contains_key(&root.join("sub")));
            assert!(!tree.stamps.contains_key(&root.join("sub")));
        });
        expand(&tree, cx, &root.join("sub"));
        wait_for_rows(cx, &tree, &["sub/", "  a.txt", "  new.txt", "top.txt"]);
    }

    // Summary: A change to `.gitignore` changes the dimmed color of directories that were read
    // under its directory.
    #[gpui::test]
    fn gitignore_change_rereads_loaded_dirs_below(cx: &mut TestAppContext) {
        // Arrange: With `sub/` open, `.gitignore` excludes nothing.
        let (_dir, root, tree, cx) = open_tree(cx, &["sub/a.log", "sub/b.txt", ".gitignore"]);
        fs::write(root.join(".gitignore"), "").unwrap();
        expand(&tree, cx, &root.join("sub"));
        tree.read_with(cx, |tree, _| assert_eq!(dimmed(tree), Vec::<String>::new()));

        // Act: Exclude `*.log` and notify.
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        refresh(&tree, cx, &[root.join(".gitignore")]);

        // Assert: `a.log` in `sub/` is dimmed.
        assert_eventually_in(&tree, cx, "the condition was not met", |tree| {
            dimmed(tree) == ["a.log"]
        });
    }

    // Summary: Removing the exclusion of a directory that `.gitignore` excluded also clears the
    // dimmed color of the content that was read.
    #[gpui::test]
    fn gitignore_change_follows_the_parent_for_ignored_dirs(cx: &mut TestAppContext) {
        // Arrange: `out/` is excluded and open.
        let (_dir, root, tree, cx) = open_tree(cx, &["out/f.txt", "keep.txt"]);
        fs::write(root.join(".gitignore"), "out/\n").unwrap();
        refresh(&tree, cx, &[root.join(".gitignore")]);
        assert_eventually_in(&tree, cx, "the condition was not met", |tree| {
            dimmed(tree) == ["out"]
        });
        expand(&tree, cx, &root.join("out"));
        tree.read_with(cx, |tree, _| assert_eq!(dimmed(tree), ["out", "f.txt"]));

        // Act: Remove the exclusion and notify.
        fs::write(root.join(".gitignore"), "").unwrap();
        refresh(&tree, cx, &[root.join(".gitignore")]);

        // Assert: Neither `out/` nor `f.txt` inside it is dimmed.
        assert_eventually_in(&tree, cx, "the condition was not met", |tree| {
            dimmed(tree).is_empty()
        });
    }

    // Summary: Rereading everything shows changes that came without a notification in directories
    // that were read, and does not read directories that were never read.
    #[gpui::test]
    fn refresh_all_rereads_every_loaded_dir(cx: &mut TestAppContext) {
        // Arrange: Read the root and `d/`, and leave `e/` unopened.
        let (_dir, root, tree, cx) = open_tree(cx, &["d/x.txt", "e/y.txt"]);
        expand(&tree, cx, &root.join("d"));

        // Act: Change three places without a notification, and reread everything.
        fs::write(root.join("top.txt"), "x").unwrap();
        fs::write(root.join("d/new.txt"), "x").unwrap();
        fs::write(root.join("e/new.txt"), "x").unwrap();
        tree.update(cx, |tree, cx| tree.refresh_all(cx));

        // Assert: The changes appear in the root and `d/`, and `e/` stays unread.
        wait_for_rows(cx, &tree, &["d/", "  new.txt", "  x.txt", "e/", "top.txt"]);
        tree.read_with(cx, |tree, _| {
            assert!(!tree.dirs.contains_key(&root.join("e")));
        });
    }

    // Summary: Even when a child is listed before its parent, the parent is read first, and the
    // child's exclusion mark follows the parent's new listing.
    #[test]
    fn read_dirs_reads_parents_first_and_follows_their_fresh_ignored_mark() {
        // Arrange: List `out/`, which is not excluded, before its parent with an old mark saying it
        // is excluded.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("out")).unwrap();
        fs::write(root.join("out/f.txt"), "x").unwrap();
        let targets = vec![(root.join("out"), true), (root.clone(), false)];

        // Act: Read.
        let reads = read_dirs(&root, targets);

        // Assert: The parent is read first, and `f.txt` inside `out/` is not excluded.
        assert_eq!(reads[0].0, root);
        let (_, out) = &reads[1];
        assert!(!out.as_ref().unwrap()[0].ignored);
    }

    // Summary: A result from an old read is discarded even when it returns after a new read has
    // started.
    #[gpui::test]
    fn stale_read_result_is_discarded(cx: &mut TestAppContext) {
        // Arrange: With the root read, start one more reread.
        let (_dir, root, tree, cx) = open_tree(cx, &["a.txt"]);
        fs::write(root.join("b.txt"), "x").unwrap();
        refresh(&tree, cx, &[root.join("b.txt")]);
        wait_for_rows(cx, &tree, &["a.txt", "b.txt"]);

        // Act: Return the result of an empty listing under the number of the old read.
        let stale = tree.read_with(cx, |tree, _| tree.stamps[&root] - 1);
        tree.update(cx, |tree, cx| {
            tree.finish_read(stale, vec![(root.clone(), Ok(Vec::new()))], cx)
        });

        // Assert: The rows stay as they were.
        tree.read_with(cx, |tree, _| assert_eq!(names(tree), ["a.txt", "b.txt"]));
    }

    fn row_of(tree: &Entity<FileTree>, cx: &mut VisualTestContext, name: &str) -> usize {
        tree.read_with(cx, |tree, _| {
            tree.rows()
                .iter()
                .position(|row| row.name() == name)
                .unwrap()
        })
    }

    fn has_icon(cx: &mut VisualTestContext, kind: &str, index: usize, icon: Icon) -> bool {
        is_drawn(cx, format!("tree-{kind}-{index}-{}", icon.path()))
    }

    fn guide_count(tree: &Entity<FileTree>, cx: &mut VisualTestContext, name: &str) -> usize {
        let index = row_of(tree, cx, name);
        (0..8)
            .filter(|level| is_drawn(cx, format!("tree-guide-{index}-{level}")))
            .count()
    }

    // Summary: A closed folder is drawn with a right-pointing chevron and a closed folder icon, and
    // an open folder with a down-pointing chevron and an open folder icon.
    #[gpui::test]
    fn directory_rows_draw_chevron_and_folder_icons(cx: &mut TestAppContext) {
        // Arrange: Draw a tree that has one folder with content.
        let (_dir, root, tree, cx) = open_tree(cx, &["d/x.txt"]);
        draw(cx);

        // Assert: Because it is closed, only the right-pointing chevron and the closed folder
        // appear.
        assert!(has_icon(cx, "chevron", 0, Icon::ChevronRight));
        assert!(has_icon(cx, "icon", 0, Icon::Folder));
        assert!(!has_icon(cx, "chevron", 0, Icon::ChevronDown));
        assert!(!has_icon(cx, "icon", 0, Icon::FolderOpen));

        // Act: Open the folder and draw.
        expand(&tree, cx, &root.join("d"));
        draw(cx);

        // Assert: Only the down-pointing chevron and the open folder appear.
        assert!(has_icon(cx, "chevron", 0, Icon::ChevronDown));
        assert!(has_icon(cx, "icon", 0, Icon::FolderOpen));
        assert!(!has_icon(cx, "chevron", 0, Icon::ChevronRight));
        assert!(!has_icon(cx, "icon", 0, Icon::Folder));
    }

    // Summary: A file row has the icon of the kind given by the extension table, and has no
    // chevron.
    #[gpui::test]
    fn file_rows_draw_the_icon_of_their_kind(cx: &mut TestAppContext) {
        // Arrange: Draw a tree with files of different kinds.
        let files = [
            ("main.rs", Icon::FileCode),
            ("README.md", Icon::FileText),
            ("Cargo.toml", Icon::FileCog),
            ("Cargo.lock", Icon::Lock),
            ("a.PNG", Icon::Image),
            (".gitignore", Icon::File),
            ("Makefile", Icon::File),
        ];
        let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
        let (_dir, _root, tree, cx) = open_tree(cx, &names);
        draw(cx);

        for (name, expected) in files {
            // Act: Find the row of that file.
            let index = row_of(&tree, cx, name);

            // Assert: The icon of that kind appears, and no chevron appears.
            assert!(has_icon(cx, "icon", index, expected), "{name}");
            assert!(
                !has_icon(cx, "chevron", index, Icon::ChevronRight)
                    && !has_icon(cx, "chevron", index, Icon::ChevronDown),
                "{name}"
            );
        }
    }

    // Summary: A vertical guide line is drawn at the x of the center of that level's folder
    // chevron, with width `GUIDE_WIDTH_PX` and color `border.guide`.
    #[gpui::test]
    fn guide_lines_are_centered_on_the_chevron_of_their_level(cx: &mut TestAppContext) {
        // Arrange: Draw, fully opened, a tree with a file at the bottom of folders three levels
        // deep.
        let (_dir, root, tree, cx) = open_tree(cx, &["a/b/c/f.txt"]);
        expand(&tree, cx, &root.join("a"));
        expand(&tree, cx, &root.join("a/b"));
        expand(&tree, cx, &root.join("a/b/c"));
        draw(cx);
        let file = row_of(&tree, cx, "f.txt");
        let scale = cx.update(|window, _| window.scale_factor());
        let quads = cx.update(|window, _| window.painted_quads());

        for (level, folder) in ["a", "b", "c"].into_iter().enumerate() {
            // Act: Read the line of that level and the bounds of the chevron of that level's
            // folder.
            let folder = row_of(&tree, cx, folder);
            let guide = cx
                .debug_bounds(Box::leak(
                    format!("tree-guide-{file}-{level}").into_boxed_str(),
                ))
                .unwrap();
            let chevron = cx
                .debug_bounds(Box::leak(
                    format!("tree-chevron-{folder}-{}", Icon::ChevronDown.path()).into_boxed_str(),
                ))
                .unwrap();

            // Assert: The center of the line is at the x of the center of the chevron, and the
            // width is `GUIDE_WIDTH_PX`.
            assert!(
                (f32::from(guide.center().x) - f32::from(chevron.center().x)).abs() < 0.01,
                "{level}"
            );
            assert_eq!(f32::from(guide.size.width), GUIDE_WIDTH_PX);

            // Assert: The quad with the same bounds as the line is filled with the color
            // `border.guide`.
            let colors: Vec<_> = quads
                .iter()
                .filter(|quad| {
                    let bounds = quad.bounds;
                    (bounds.origin.x.0 - f32::from(guide.origin.x) * scale).abs() < 0.5
                        && (bounds.origin.y.0 - f32::from(guide.origin.y) * scale).abs() < 0.5
                        && (bounds.size.width.0 - f32::from(guide.size.width) * scale).abs() < 0.5
                })
                .filter_map(|quad| quad.background.as_solid())
                .collect();
            assert_eq!(
                colors,
                [gpui::Hsla::from(Theme::DUSK.border.guide)],
                "{level}"
            );
        }
    }

    // Summary: The icon color of a row is `text.faint` for an ignored file and `text.muted`
    // otherwise.
    #[test]
    fn icon_color_is_faint_only_for_ignored_rows() {
        // Arrange: Use the default theme.
        let theme = Theme::DUSK;

        // Act & Assert: Ignored rows get `text.faint`, and other rows get `text.muted`.
        assert_eq!(icon_color(&theme, true), theme.text.faint);
        assert_eq!(icon_color(&theme, false), theme.text.muted);
    }

    // Summary: A row at depth `d` gets `d` vertical lines.
    #[gpui::test]
    fn a_row_at_depth_d_draws_d_guide_lines(cx: &mut TestAppContext) {
        // Arrange: Draw, fully opened, a tree with a file at the bottom of folders three levels
        // deep.
        let (_dir, root, tree, cx) = open_tree(cx, &["a/b/c/f.txt"]);
        expand(&tree, cx, &root.join("a"));
        expand(&tree, cx, &root.join("a/b"));
        expand(&tree, cx, &root.join("a/b/c"));

        // Act: Draw.
        draw(cx);

        // Assert: Rows at depths 0, 1, and 3 have 0, 1, and 3 vertical lines.
        assert_eq!(guide_count(&tree, cx, "a"), 0);
        assert_eq!(guide_count(&tree, cx, "b"), 1);
        assert_eq!(guide_count(&tree, cx, "f.txt"), 3);
    }

    /// Makes the folder readable again when it goes out of scope, so the temporary directory can
    /// be removed even when the test fails.
    struct LockedDir(std::path::PathBuf);

    impl Drop for LockedDir {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(
                &self.0,
                std::os::unix::fs::PermissionsExt::from_mode(0o755),
            );
        }
    }

    // Summary: A folder that cannot be read is marked with a notice in the language of the
    // screens, and the notice follows a switch.
    #[gpui::test]
    fn an_unreadable_folder_is_marked_in_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: Open a tree with a folder that cannot be read, and expand it.
        let (_dir, root, tree, cx) = open_tree(cx, &["locked/a.txt"]);
        let locked = root.join("locked");
        std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o000))
            .unwrap();
        let _restore = LockedDir(locked.clone());
        tree.update(cx, |tree, cx| {
            let index = tree.rows.iter().position(|row| row.path == locked).unwrap();
            tree.set_expanded(index, true, cx);
        });
        assert_eventually_in(&tree, cx, "the folder was not marked", |tree| {
            tree.rows()
                .iter()
                .any(|row| row.kind == RowKind::Unreadable)
        });
        draw(cx);

        // Assert: The notice is drawn in English.
        assert!(is_drawn(cx, "tree-unreadable:Can't read".to_owned()));

        // Act: Switch the screens to Japanese.
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        draw(cx);

        // Assert: The same row now reads in Japanese.
        assert!(is_drawn(cx, "tree-unreadable:読めません".to_owned()));
    }

    fn right_click(cx: &mut VisualTestContext, position: Point<Pixels>) {
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
        draw(cx);
    }

    fn row_position(index: usize) -> Point<Pixels> {
        point(px(50.0), px(ROW_HEIGHT_PX * (index as f32 + 0.5)))
    }

    fn choose(cx: &mut VisualTestContext, item: &'static str) {
        let center = cx.debug_bounds(item).expect("the item is drawn").center();
        cx.simulate_click(center, Modifiers::default());
        draw(cx);
    }

    // Summary: A right click on a row selects it and opens the menu at the cursor.
    #[gpui::test]
    fn right_click_on_a_row_selects_it_and_opens_the_menu(cx: &mut TestAppContext) {
        // Arrange: Draw two files and select the first.
        let (_dir, root, tree, cx) = open_tree(cx, &["a.txt", "b.txt"]);
        draw(cx);
        select(&tree, cx, &root.join("a.txt"));

        // Act: Right click the second row.
        right_click(cx, row_position(1));

        // Assert: The second file is selected and the menu starts at the cursor.
        tree.read_with(cx, |tree, _| {
            assert_eq!(tree.selected(), Some(root.join("b.txt").as_path()));
        });
        let menu = cx.debug_bounds("file-tree-menu").unwrap();
        assert_eq!(menu.origin, row_position(1));
    }

    // Summary: A right click below the rows targets the root and keeps the selection.
    #[gpui::test]
    fn right_click_on_empty_space_targets_the_root(cx: &mut TestAppContext) {
        // Arrange: Draw one file and select it.
        let (_dir, root, tree, cx) = open_tree(cx, &["a.txt"]);
        cx.update(|_, cx| ui::context_menu::bind_keys(cx));
        draw(cx);
        select(&tree, cx, &root.join("a.txt"));

        // Act: Right click far below the row and copy the path.
        right_click(cx, row_position(10));
        choose(cx, "file-tree-menu-copy-path");

        // Assert: The root is copied, the selection stays and the menu closes.
        assert_eq!(clipboard_text(cx), Some(root.display().to_string()));
        tree.read_with(cx, |tree, _| {
            assert_eq!(tree.selected(), Some(root.join("a.txt").as_path()));
        });
        assert!(cx.debug_bounds("file-tree-menu").is_none());

        // Act: Right click there again and copy the relative path.
        right_click(cx, row_position(10));
        choose(cx, "file-tree-menu-copy-relative-path");

        // Assert: The relative path of the root is a dot.
        assert_eq!(clipboard_text(cx).as_deref(), Some("."));
    }

    // Summary: A menu opened below the rows has the keys.
    #[gpui::test]
    fn the_menu_opened_on_empty_space_has_the_keys(cx: &mut TestAppContext) {
        // Arrange: Draw one file and bind the keys of the menu.
        let (_dir, root, _tree, cx) = open_tree(cx, &["a.txt"]);
        cx.update(|_, cx| ui::context_menu::bind_keys(cx));
        draw(cx);

        // Act: Right click below the row and choose the first item with the keys.
        right_click(cx, row_position(10));
        cx.simulate_keystrokes("down enter");
        draw(cx);

        // Assert: The absolute path of the root is copied.
        assert_eq!(clipboard_text(cx), Some(root.display().to_string()));
    }

    // Summary: The two copy items put the absolute path and the path below the root on the
    // clipboard.
    #[gpui::test]
    fn copy_items_put_the_paths_on_the_clipboard(cx: &mut TestAppContext) {
        // Arrange: Open `d/` and draw.
        let (_dir, root, tree, cx) = open_tree(cx, &["d/x.txt"]);
        expand(&tree, cx, &root.join("d"));
        draw(cx);

        // Act: Copy the path of `d/x.txt`.
        right_click(cx, row_position(1));
        choose(cx, "file-tree-menu-copy-path");

        // Assert: It is the absolute path.
        assert_eq!(
            clipboard_text(cx),
            Some(root.join("d/x.txt").display().to_string())
        );

        // Act: Copy the relative path of the same file.
        right_click(cx, row_position(1));
        choose(cx, "file-tree-menu-copy-relative-path");

        // Assert: It starts below the root.
        assert_eq!(clipboard_text(cx).as_deref(), Some("d/x.txt"));
    }

    // Summary: The menu is labelled in the language of the screens.
    #[gpui::test]
    fn the_menu_is_in_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: Draw one file.
        let (_dir, _root, _tree, cx) = open_tree(cx, &["a.txt"]);
        cx.update(|_, cx| ui::context_menu::bind_keys(cx));
        draw(cx);
        let cases = [
            (
                Language::En,
                [
                    "file-tree-menu-copy-path-label:Copy Path",
                    "file-tree-menu-copy-relative-path-label:Copy Relative Path",
                    "file-tree-menu-reveal-label:Reveal in Finder",
                    "file-tree-menu-open-terminal-label:Open in Terminal",
                ],
            ),
            (
                Language::Ja,
                [
                    "file-tree-menu-copy-path-label:パスをコピー",
                    "file-tree-menu-copy-relative-path-label:相対パスをコピー",
                    "file-tree-menu-reveal-label:Finder で表示",
                    "file-tree-menu-open-terminal-label:ターミナルで開く",
                ],
            ),
        ];

        for (language, labels) in cases {
            // Act: Switch the language and open the menu.
            cx.update(|_, cx| ui::test_support::use_language(cx, language));
            right_click(cx, row_position(0));

            // Assert: Every item has the label of the language.
            for label in labels {
                assert!(cx.debug_bounds(label).is_some(), "{label}");
            }
            cx.simulate_keystrokes("escape");
            draw(cx);
        }
    }

    // Summary: The left and right keys do not reach the tree while the menu is open.
    #[gpui::test]
    fn the_tree_ignores_left_and_right_under_the_menu(cx: &mut TestAppContext) {
        // Arrange: Draw a closed folder and bind the keys of the tree and the menu.
        let (_dir, root, tree, cx) = open_tree(cx, &["d/x.txt"]);
        cx.update(|_, cx| {
            ui::context_menu::bind_keys(cx);
            bind_keys(cx);
        });
        draw(cx);

        // Act: Open the menu on the folder and press right.
        right_click(cx, row_position(0));
        cx.simulate_keystrokes("right");
        draw(cx);

        // Assert: The folder stays closed.
        tree.read_with(cx, |tree, _| {
            assert!(!tree.expanded.contains(&root.join("d")))
        });

        // Act: Close the menu, open the folder, and press left with the menu on the file.
        cx.simulate_keystrokes("escape");
        expand(&tree, cx, &root.join("d"));
        draw(cx);
        right_click(cx, row_position(1));
        cx.simulate_keystrokes("left");
        draw(cx);

        // Assert: The file stays selected.
        tree.read_with(cx, |tree, _| {
            assert_eq!(tree.selected(), Some(root.join("d/x.txt").as_path()));
        });
    }

    // Summary: A click on a row while the menu is open only closes the menu.
    #[gpui::test]
    fn a_click_that_closes_the_menu_does_not_act_on_the_row(cx: &mut TestAppContext) {
        // Arrange: Open the menu on a closed folder above a file.
        let (_dir, root, tree, cx) = open_tree(cx, &["d/x.txt", "z.txt"]);
        draw(cx);
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let _events = cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(&tree, move |_, event, _| {
                if matches!(event, FileTreeEvent::Open { .. }) {
                    opened.set(opened.get() + 1);
                }
            })
        });
        right_click(cx, row_position(0));

        // Act: Click the file, left of the menu.
        cx.simulate_click(point(px(10.0), row_position(1).y), Modifiers::default());
        draw(cx);

        // Assert: The menu closes, and the file is neither selected nor opened.
        assert!(cx.debug_bounds("file-tree-menu").is_none());
        assert_eq!(opened.get(), 0);
        tree.read_with(cx, |tree, _| {
            assert_eq!(tree.selected(), Some(root.join("d").as_path()));
        });
    }

    // Summary: A right click on the row of an unreadable folder targets that folder and keeps the
    // selection.
    #[gpui::test]
    fn right_click_on_an_unreadable_row_targets_its_folder(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;

        // Arrange: Open a folder that cannot be read, and select the file below it.
        let (_dir, root, tree, cx) = open_tree(cx, &["locked/x.txt", "z.txt"]);
        let locked = root.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        tree.update(cx, |tree, cx| tree.set_expanded(0, true, cx));
        assert_eventually_in(&tree, cx, "the condition was not met", |tree| {
            matches!(tree.dirs.get(&locked), Some(DirState::Failed))
        });
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        select(&tree, cx, &root.join("z.txt"));
        draw(cx);
        let targets = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _events = cx.update(|_, cx| {
            let targets = targets.clone();
            cx.subscribe(&tree, move |_, event, _| {
                if let FileTreeEvent::OpenTerminal { dir } = event {
                    targets.borrow_mut().push(dir.clone());
                }
            })
        });

        // Act: Choose "Open in Terminal" on the unreadable row.
        right_click(cx, row_position(1));
        choose(cx, "file-tree-menu-open-terminal");

        // Assert: The folder itself is the target, and the selection stays.
        assert_eq!(*targets.borrow(), [locked]);
        tree.read_with(cx, |tree, _| {
            assert_eq!(tree.selected(), Some(root.join("z.txt").as_path()));
        });
    }
}
