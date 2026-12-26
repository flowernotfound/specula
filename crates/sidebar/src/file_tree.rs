//! The file tree shown in the sidebar.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use git::{GitError, GitStatus, StatusMap};
use gpui::prelude::FluentBuilder;
use gpui::{
    Action, AnyElement, App, AppContext, Bounds, ClickEvent, ClipboardItem, Context, Div,
    ElementId, Empty, Entity, EventEmitter, FocusHandle, Global, InteractiveElement, IntoElement,
    KeyBinding, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollStrategy,
    Stateful, StatefulInteractiveElement, Styled, Subscription, UniformListDecoration,
    UniformListScrollHandle, Window, actions, anchored, deferred, div, px, uniform_list,
};
use project::{Entry, EntryKind, NameCheck, NameError, NameWarning, moved_path};

use crate::texts::{texts, texts_for};
use ui::assets::{Icon, file_icon, icon};
use ui::context_menu::{ContextMenu, ContextMenuEvent, MenuEntry, MenuItem};
use ui::input_frame::{InputState, input_frame};
use ui::overlay::overlay_surface;
use ui::settings::Language;
use ui::text_input::{TextInput, TextInputEvent};
use ui::theme::{Color, SELECTION_MARGIN_PX, Theme};

pub(crate) const KEY_CONTEXT: &str = "FileTree";
const FIELD_KEY_CONTEXT: &str = "FileTree > TextInput";

actions!(
    specula,
    [
        SelectPreviousEntry,
        SelectNextEntry,
        ExpandEntry,
        CollapseEntry,
        ConfirmEntry,
        NewFile,
        NewFolder,
        Rename,
        CaretLeft,
        CaretRight,
        CaretStart,
        CaretEnd,
        CancelNameEntry
    ]
);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = specula, no_json)]
pub struct Trash {
    pub skip_prompt: bool,
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPreviousEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("right", ExpandEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("left", CollapseEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", ConfirmEntry, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-n", NewFile, Some(KEY_CONTEXT)),
        KeyBinding::new("alt-cmd-n", NewFolder, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-n", NewFile, Some(FIELD_KEY_CONTEXT)),
        KeyBinding::new("f2", Rename, Some(KEY_CONTEXT)),
        KeyBinding::new("backspace", Trash { skip_prompt: false }, Some(KEY_CONTEXT)),
        KeyBinding::new("delete", Trash { skip_prompt: false }, Some(KEY_CONTEXT)),
        KeyBinding::new(
            "cmd-backspace",
            Trash { skip_prompt: true },
            Some(KEY_CONTEXT),
        ),
        KeyBinding::new("left", CaretLeft, Some(FIELD_KEY_CONTEXT)),
        KeyBinding::new("right", CaretRight, Some(FIELD_KEY_CONTEXT)),
        KeyBinding::new("cmd-left", CaretStart, Some(FIELD_KEY_CONTEXT)),
        KeyBinding::new("cmd-right", CaretEnd, Some(FIELD_KEY_CONTEXT)),
        KeyBinding::new("escape", CancelNameEntry, Some(KEY_CONTEXT)),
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
const INPUT_PADDING_PX: f32 = 4.0;
const MESSAGE_PADDING_PX: f32 = 6.0;
const GITIGNORE_NAME: &str = ".gitignore";
// git writes under `fsmonitor--daemon` each time `git status` asks its file system monitor.
const PATHS_WITHOUT_STATUS_CHANGES: [&str; 3] =
    [".git/objects", ".git/logs", ".git/fsmonitor--daemon"];

/// The git that `FileTree` runs. Without this global it runs
/// `git::Git::system`, and none in test builds.
pub struct GitCommand(pub git::Git);

impl Global for GitCommand {}

#[derive(Default)]
struct RefreshSchedule {
    running: bool,
    again: bool,
}

impl RefreshSchedule {
    fn request_starts_run(&mut self) -> bool {
        if self.running {
            self.again = true;
            return false;
        }
        self.running = true;
        true
    }

    fn finish_starts_next(&mut self) -> bool {
        self.running = std::mem::take(&mut self.again);
        self.running
    }
}

#[cfg(not(any(test, feature = "test-support")))]
fn status_without_command(root: &Path) -> Result<Option<StatusMap>, GitError> {
    git::status(root)
}

#[cfg(any(test, feature = "test-support"))]
fn status_without_command(root: &Path) -> Result<Option<StatusMap>, GitError> {
    git::Git::new(None).status(root)
}

fn may_change_git_status(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        !PATHS_WITHOUT_STATUS_CHANGES
            .iter()
            .any(|ignored| relative.starts_with(ignored))
    })
}

fn label_color(theme: &Theme, kind: &RowKind, ignored: bool, status: Option<GitStatus>) -> Color {
    match status {
        _ if *kind == RowKind::Unreadable => theme.status.error,
        _ if ignored => theme.text.faint,
        Some(GitStatus::Created) => theme.git.created,
        Some(GitStatus::Modified) => theme.git.modified,
        Some(GitStatus::Deleted) => theme.git.deleted,
        Some(GitStatus::Conflict) => theme.git.conflict,
        None => theme.text.primary,
    }
}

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
    /// The field for the name of an entry being created or renamed. Its `path` is empty.
    NameEntry,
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
        !matches!(self.kind, RowKind::Unreadable | RowKind::NameEntry)
    }

    pub fn name(&self) -> String {
        entry_name(&self.path)
    }

    /// The text drawn for the row: the name, or the notice that stands for an unreadable folder.
    pub fn label(&self, cx: &App) -> String {
        match self.kind {
            RowKind::Unreadable => texts(cx).tree_unreadable.to_owned(),
            _ => self.name(),
        }
    }
}

/// Returns an empty string when `path` has no file name.
pub fn entry_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub enum FileTreeEvent {
    /// A preview never moves the focus. `take_focus` asks a pinned open to move it to the file.
    Open {
        path: PathBuf,
        preview: bool,
        take_focus: bool,
    },
    Reveal {
        path: PathBuf,
    },
    OpenTerminal {
        dir: PathBuf,
    },
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    /// Asks to move the entry to the Trash. Call `show_trashed` after the move.
    Trash {
        path: PathBuf,
        skip_prompt: bool,
    },
}

#[derive(Clone, Copy)]
enum MenuCommand {
    NewFile,
    NewFolder,
    Rename,
    Trash,
    CopyPath,
    CopyRelativePath,
    Reveal,
    OpenTerminal,
}

struct MenuTarget {
    path: PathBuf,
    is_dir: bool,
}

struct NameEntry {
    dir: PathBuf,
    /// The entry being renamed. `None` for a new one.
    renaming: Option<PathBuf>,
    kind: EntryKind,
    input: Entity<TextInput>,
    focus_handle: FocusHandle,
    check: NameCheck,
    name_error: Option<String>,
    settle_on_blur: bool,
    _subscriptions: [Subscription; 2],
}

enum Committed {
    Created,
    Renamed { from: PathBuf, to: PathBuf },
}

// GPUI sends keys and input method events only to elements drawn in the frame.
struct OutOfSightField {
    row: usize,
    input: Entity<TextInput>,
}

impl UniformListDecoration for OutOfSightField {
    fn compute(
        &self,
        visible_range: std::ops::Range<usize>,
        _bounds: Bounds<Pixels>,
        _scroll_offset: Point<Pixels>,
        item_height: Pixels,
        _item_count: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        if visible_range.contains(&self.row) {
            return Empty.into_any_element();
        }
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .top(item_height * self.row as f32)
                    .w_full()
                    .h(item_height)
                    .child(self.input.clone()),
            )
            .into_any_element()
    }
}

struct OpenMenu {
    view: Entity<ContextMenu<MenuCommand>>,
    _events: Subscription,
}

/// The byte length of the part of `name` that starts out selected when it is renamed.
fn initial_selection_bytes(name: &str, kind: EntryKind) -> usize {
    match name.rfind('.') {
        Some(dot) if dot > 0 && kind == EntryKind::File => dot,
        _ => name.len(),
    }
}

fn containing_dir(path: &Path, is_dir: bool) -> &Path {
    match path.parent() {
        Some(parent) if !is_dir => parent,
        _ => path,
    }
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
    name_entry: Option<NameEntry>,
    git_status: StatusMap,
    git_refresh: RefreshSchedule,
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
            name_entry: None,
            git_status: StatusMap::default(),
            git_refresh: RefreshSchedule::default(),
        };
        tree.load(root, false, cx);
        tree.refresh_git_status(cx);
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

    fn load_if_unread(&mut self, dir: PathBuf, ignored: bool, cx: &mut Context<Self>) {
        if !self.is_read_or_being_read(&dir) {
            self.load(dir, ignored, cx);
        }
    }

    fn stamp_read(&mut self, targets: &[(PathBuf, bool)]) -> u64 {
        self.next_stamp += 1;
        for (dir, _) in targets {
            self.stamps.insert(dir.clone(), self.next_stamp);
        }
        self.next_stamp
    }

    fn read(&mut self, targets: Vec<(PathBuf, bool)>, cx: &mut Context<Self>) {
        let stamp = self.stamp_read(&targets);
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

    fn is_read_or_being_read(&self, dir: &Path) -> bool {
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
                        .filter(|dir| dir.starts_with(parent) && self.is_read_or_being_read(dir))
                        .cloned(),
                );
            } else if self.is_read_or_being_read(parent) {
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

    fn refresh_git_status(&mut self, cx: &mut Context<Self>) {
        if self.git_refresh.request_starts_run() {
            self.run_git_status(cx);
        }
    }

    fn run_git_status(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let command = cx
            .try_global::<GitCommand>()
            .map(|command| command.0.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match command {
                        Some(git) => git.status(&root),
                        None => status_without_command(&root),
                    }
                })
                .await;
            this.update(cx, |tree, cx| tree.finish_git_status(result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_git_status(
        &mut self,
        result: Result<Option<StatusMap>, GitError>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(status) => {
                let status = status.unwrap_or_default();
                if status != self.git_status {
                    self.git_status = status;
                    cx.notify();
                }
            }
            Err(error) => log::warn!(
                "failed to read the git status of {}: {error}",
                self.root.display()
            ),
        }
        if self.git_refresh.finish_starts_next() {
            self.run_git_status(cx);
        }
    }

    /// Rereads the directories and the git status that `changed` affects. Pass every changed path
    /// unfiltered, including those under `.git`.
    pub fn refresh(&mut self, changed: &[PathBuf], cx: &mut Context<Self>) {
        let dirs = self.dirs_to_reload(changed);
        self.reload(dirs, cx);
        if changed
            .iter()
            .any(|path| may_change_git_status(&self.root, path))
        {
            self.refresh_git_status(cx);
        }
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let dirs = self
            .dirs
            .keys()
            .filter(|dir| self.is_read_or_being_read(dir))
            .cloned()
            .collect();
        self.reload(dirs, cx);
        self.refresh_git_status(cx);
    }

    fn rebuild_rows(&mut self) {
        let mut rows = Vec::new();
        self.push_children(&self.root, 0, &mut rows);
        self.rows = rows;
    }

    fn push_children(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        let renamed = self
            .name_entry
            .as_ref()
            .and_then(|entry| entry.renaming.as_deref());
        let field = |depth| Row {
            path: PathBuf::new(),
            depth,
            kind: RowKind::NameEntry,
            ignored: false,
        };
        if self
            .name_entry
            .as_ref()
            .is_some_and(|entry| entry.renaming.is_none() && entry.dir == dir)
        {
            rows.push(field(depth));
        }
        match self.dirs.get(dir) {
            Some(DirState::Loaded(entries)) => {
                for entry in entries {
                    let expanded = self.expanded.contains(&entry.path);
                    let kind = match entry.kind {
                        EntryKind::File => RowKind::File,
                        EntryKind::Dir => RowKind::Dir { expanded },
                    };
                    rows.push(if renamed == Some(entry.path.as_path()) {
                        field(depth)
                    } else {
                        Row {
                            path: entry.path.clone(),
                            depth,
                            kind,
                            ignored: entry.ignored,
                        }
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
            self.load_if_unread(path, ignored, cx);
        } else {
            self.expanded.remove(&path);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn index_of(&self, drawn: &Row) -> Option<usize> {
        self.rows.iter().position(|row| {
            row.path == drawn.path
                && std::mem::discriminant(&row.kind) == std::mem::discriminant(&drawn.kind)
        })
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
                take_focus: true,
            }),
            RowKind::Unreadable | RowKind::NameEntry => {}
        }
        cx.notify();
    }

    fn is_name_field_focused(&self, window: &Window) -> bool {
        self.name_entry
            .as_ref()
            .is_some_and(|entry| entry.focus_handle.is_focused(window))
    }

    fn begin_name_entry(
        &mut self,
        kind: EntryKind,
        dir: PathBuf,
        from: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from.is_none() && dir != self.root {
            self.expanded.insert(dir.clone());
            let ignored = self.dir_ignored(&dir);
            self.load_if_unread(dir.clone(), ignored, cx);
        }
        let placeholder: fn(Language) -> &'static str = match kind {
            EntryKind::File => |language| texts_for(language).tree_file_name_placeholder,
            EntryKind::Dir => |language| texts_for(language).tree_folder_name_placeholder,
        };
        let input = cx.new(|cx| TextInput::new(placeholder, FONT_SIZE_PX, INPUT_PADDING_PX, cx));
        let mut check = NameCheck::Empty;
        if let Some(name) = from.as_deref().and_then(Path::file_name) {
            let name = name.to_string_lossy();
            input.update(cx, |input, cx| {
                input.set_text(&name, cx);
                input.select_prefix(initial_selection_bytes(&name, kind), cx);
            });
            check = NameCheck::Unchanged;
        }
        let events = cx.subscribe_in(
            &input,
            window,
            |tree, _, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Changed => tree.check_name_entry(cx),
                TextInputEvent::Submit => tree.submit_name_entry(window, cx),
            },
        );
        let focus_handle = input.read(cx).focus_handle().clone();
        let blur = cx.on_blur(&focus_handle, window, |tree, window, cx| {
            tree.settle_if_focus_left(window, cx)
        });
        window.focus(&focus_handle, cx);
        self.name_entry = Some(NameEntry {
            dir,
            renaming: from,
            kind,
            input,
            focus_handle,
            check,
            name_error: None,
            settle_on_blur: true,
            _subscriptions: [events, blur],
        });
        self.rebuild_rows();
        if let Some(index) = self
            .rows
            .iter()
            .position(|row| row.kind == RowKind::NameEntry)
        {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn new_entry_at_selection(
        &mut self,
        kind: EntryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_name_field_focused(window) {
            return;
        }
        let dir = match self.selected_index().map(|index| &self.rows[index]) {
            Some(row) => containing_dir(&row.path, row.kind != RowKind::File).to_path_buf(),
            None => self.root.clone(),
        };
        self.begin_name_entry(kind, dir, None, window, cx);
    }

    fn begin_rename(
        &mut self,
        path: PathBuf,
        kind: EntryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        self.begin_name_entry(kind, dir, Some(path), window, cx);
    }

    fn rename_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_name_field_focused(window) {
            return;
        }
        let Some(row) = self.selected_index().map(|index| &self.rows[index]) else {
            return;
        };
        let kind = match row.kind {
            RowKind::File => EntryKind::File,
            _ => EntryKind::Dir,
        };
        self.begin_rename(row.path.clone(), kind, window, cx);
    }

    fn trash_selection(&mut self, skip_prompt: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_name_field_focused(window) {
            cx.propagate();
            return;
        }
        if self.menu.is_some() {
            return;
        }
        if let Some(index) = self.selected_index() {
            cx.emit(FileTreeEvent::Trash {
                path: self.rows[index].path.clone(),
                skip_prompt,
            });
        }
    }

    /// The row to select once `path` and what is under it are gone: the next one, or else the
    /// previous one. `None` when `path` has no row or no other selectable row is left.
    pub fn neighbor_of(&self, path: &Path) -> Option<PathBuf> {
        let index = self.rows.iter().position(|row| row.path == path)?;
        let stays = |row: &&Row| row.is_selectable() && !row.path.starts_with(path);
        self.rows[index..]
            .iter()
            .find(stays)
            .or_else(|| self.rows[..index].iter().rev().find(stays))
            .map(|row| row.path.clone())
    }

    /// Rereads the folder that held `path`, after it was moved to the Trash. Selects `neighbor`,
    /// the result of `neighbor_of` from before the move, unless the selection has since gone to an
    /// entry that was not moved.
    pub fn show_trashed(&mut self, path: &Path, neighbor: Option<PathBuf>, cx: &mut Context<Self>) {
        if self
            .selected
            .as_ref()
            .is_none_or(|selected| selected.starts_with(path))
        {
            self.selected = neighbor;
        }
        let Some(parent) = path.parent() else {
            return;
        };
        self.read_at_once(parent, cx);
        if let Some(index) = self.selected_index() {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
    }

    fn read_at_once(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let targets = vec![(dir.to_path_buf(), self.dir_ignored(dir))];
        let stamp = self.stamp_read(&targets);
        let reads = read_dirs(&self.root, targets);
        self.finish_read(stamp, reads, cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn reread_at_once(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.read_at_once(dir, cx);
    }

    fn move_caret_or_propagate(
        &mut self,
        movement: fn(&mut TextInput, &mut Context<TextInput>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &self.name_entry {
            Some(entry) if entry.focus_handle.is_focused(window) => {
                entry.input.update(cx, movement)
            }
            _ => cx.propagate(),
        }
    }

    fn check_name_entry(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = &mut self.name_entry else {
            return;
        };
        let name = entry.input.read(cx).text();
        entry.check = match &entry.renaming {
            Some(from) => project::check_rename(from, name),
            None => project::check_name(&entry.dir, name, entry.kind),
        };
        entry.name_error = None;
        cx.notify();
    }

    fn submit_name_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.check_name_entry(cx);
        let Some(entry) = &self.name_entry else {
            return;
        };
        match entry.check {
            NameCheck::Ok { .. } => {
                if self.commit_name_entry(true, cx).is_some() {
                    window.focus(&self.focus_handle, cx);
                }
            }
            NameCheck::Empty | NameCheck::Unchanged => self.cancel_name_entry(window, cx),
            NameCheck::Error(_) => {}
        }
    }

    fn settle_if_focus_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.is_window_active() && !self.is_name_field_focused(window) {
            self.settle_name_entry(cx);
        }
    }

    fn settle_name_entry(&mut self, cx: &mut Context<Self>) -> Option<(PathBuf, PathBuf)> {
        let entry = self.name_entry.as_mut()?;
        if !std::mem::take(&mut entry.settle_on_blur) {
            return None;
        }
        self.check_name_entry(cx);
        let entry = self.name_entry.as_ref()?;
        let composing = entry.input.read(cx).is_composing();
        match entry.check {
            NameCheck::Ok { .. } if !composing => match self.commit_name_entry(false, cx)? {
                Committed::Renamed { from, to } => Some((from, to)),
                Committed::Created => None,
            },
            _ => {
                self.drop_name_entry(cx);
                None
            }
        }
    }

    fn commit_name_entry(&mut self, take_focus: bool, cx: &mut Context<Self>) -> Option<Committed> {
        let entry = self.name_entry.as_ref()?;
        let NameCheck::Ok { path, kind, .. } = entry.check.clone() else {
            return None;
        };
        match entry.renaming.clone() {
            Some(from) => {
                if !self.try_rename(&from, &path, cx) {
                    return None;
                }
                self.select_renamed(from.clone(), path.clone(), cx);
                Some(Committed::Renamed { from, to: path })
            }
            None => {
                if !self.try_create_entry(&path, kind, cx) {
                    return None;
                }
                self.select_and_open_created(path, kind, take_focus, cx);
                Some(Committed::Created)
            }
        }
    }

    // GPUI drops a click when the element's id changes between the press and the release, as the
    // ids of the rows under a renamed folder do.
    fn press_row(
        &mut self,
        pressed: &Row,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let under_renamed = self.name_entry.as_ref().is_some_and(|entry| {
            entry
                .renaming
                .as_ref()
                .is_some_and(|from| pressed.path.starts_with(from))
        });
        if !under_renamed || !self.is_name_field_focused(window) {
            return;
        }
        window.focus(&self.focus_handle, cx);
        let Some((from, to)) = self.settle_name_entry(cx) else {
            return;
        };
        let mut moved = pressed.clone();
        if let Some(path) = moved_path(&moved.path, &from, &to) {
            moved.path = path;
        }
        if let Some(index) = self.index_of(&moved) {
            self.click_row(index, click_count, cx);
        }
    }

    fn try_create_entry(&mut self, path: &Path, kind: EntryKind, cx: &mut Context<Self>) -> bool {
        let Err(error) = project::create_entry(path, kind) else {
            return true;
        };
        log::warn!("failed to create {}: {error}", path.display());
        self.show_failure(error, cx);
        false
    }

    fn try_rename(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) -> bool {
        let Err(error) = project::rename_entry(from, to) else {
            return true;
        };
        log::warn!(
            "failed to rename {} to {}: {error}",
            from.display(),
            to.display()
        );
        self.show_failure(error, cx);
        false
    }

    fn show_failure(&mut self, error: io::Error, cx: &mut Context<Self>) {
        if let Some(entry) = &mut self.name_entry {
            entry.name_error = Some(error.to_string());
        }
        cx.notify();
    }

    fn select_and_open_created(
        &mut self,
        path: PathBuf,
        kind: EntryKind,
        take_focus: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.name_entry.take() else {
            return;
        };
        self.show_and_select(&entry.dir, path.clone(), cx);
        if kind == EntryKind::File {
            cx.emit(FileTreeEvent::Open {
                path,
                preview: false,
                take_focus,
            });
        }
    }

    fn select_renamed(&mut self, from: PathBuf, to: PathBuf, cx: &mut Context<Self>) {
        let Some(entry) = self.name_entry.take() else {
            return;
        };
        let moved = self.move_subtree(&from, &to);
        self.show_and_select(&entry.dir, to.clone(), cx);
        self.reload(moved, cx);
        cx.emit(FileTreeEvent::Renamed { from, to });
    }

    fn move_subtree(&mut self, from: &Path, to: &Path) -> Vec<PathBuf> {
        let moved = |path: PathBuf| moved_path(&path, from, to).unwrap_or(path);
        self.expanded = std::mem::take(&mut self.expanded)
            .into_iter()
            .map(moved)
            .collect();
        let under: Vec<PathBuf> = self
            .dirs
            .keys()
            .filter(|dir| dir.starts_with(from))
            .cloned()
            .collect();
        under
            .into_iter()
            .filter_map(|dir| {
                let mut state = self.dirs.remove(&dir)?;
                if let DirState::Loaded(entries) = &mut state {
                    for entry in entries {
                        entry.path = moved(std::mem::take(&mut entry.path));
                    }
                }
                let dir = moved(dir);
                self.dirs.insert(dir.clone(), state);
                Some(dir)
            })
            .collect()
    }

    fn show_and_select(&mut self, top: &Path, path: PathBuf, cx: &mut Context<Self>) {
        let targets: Vec<(PathBuf, bool)> = path
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(top))
            .map(|dir| (dir.to_path_buf(), self.dir_ignored(dir)))
            .collect();
        for (dir, _) in &targets {
            if *dir != self.root {
                self.expanded.insert(dir.clone());
            }
        }
        let stamp = self.stamp_read(&targets);
        let reads = read_dirs(&self.root, targets);
        self.selected = Some(path);
        self.finish_read(stamp, reads, cx);
        if let Some(index) = self.selected_index() {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
    }

    fn drop_name_entry(&mut self, cx: &mut Context<Self>) {
        self.name_entry = None;
        self.rebuild_rows();
        cx.notify();
    }

    fn drop_vanished_name_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_name_field_focused(window) {
            self.cancel_name_entry(window, cx);
        } else {
            self.drop_name_entry(cx);
        }
    }

    fn cancel_name_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.drop_name_entry(cx);
    }

    fn open_menu(
        &mut self,
        index: Option<usize>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut row = index.and_then(|index| self.rows.get(index)).cloned();
        if self.is_name_field_focused(window) {
            window.focus(&self.focus_handle, cx);
            if let Some((from, to)) = self.settle_name_entry(cx)
                && let Some(row) = &mut row
                && let Some(path) = moved_path(&row.path, &from, &to)
            {
                row.path = path;
            }
        }
        let target = match row {
            Some(row) => {
                if row.is_selectable() {
                    self.selected = Some(row.path.clone());
                }
                MenuTarget {
                    is_dir: row.kind != RowKind::File,
                    path: row.path,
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
        let mut entries = vec![
            item(
                "file-tree-menu-new-file",
                texts.tree_new_file,
                MenuCommand::NewFile,
            ),
            item(
                "file-tree-menu-new-folder",
                texts.tree_new_folder,
                MenuCommand::NewFolder,
            ),
            MenuEntry::Separator,
            item(
                "file-tree-menu-rename",
                texts.tree_rename,
                MenuCommand::Rename,
            ),
            item(
                "file-tree-menu-trash",
                texts.tree_move_to_trash,
                MenuCommand::Trash,
            ),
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
        if target.path == self.root {
            entries.retain(|entry| {
                !matches!(
                    entry,
                    MenuEntry::Item(item)
                        if matches!(item.value, MenuCommand::Rename | MenuCommand::Trash)
                )
            });
        }
        let menu = cx.new(|cx| ContextMenu::new("file-tree-menu", position, entries, window, cx));
        let events = cx.subscribe_in(&menu, window, move |tree, _, event, window, cx| {
            tree.menu = None;
            if let ContextMenuEvent::Chosen(command) = event {
                tree.run_menu_command(*command, &target, window, cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = &target.path;
        let dir = containing_dir(path, target.is_dir).to_path_buf();
        match command {
            MenuCommand::NewFile => self.begin_name_entry(EntryKind::File, dir, None, window, cx),
            MenuCommand::NewFolder => self.begin_name_entry(EntryKind::Dir, dir, None, window, cx),
            MenuCommand::Rename => {
                let kind = if target.is_dir {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                };
                self.begin_rename(path.clone(), kind, window, cx);
            }
            MenuCommand::Trash => {
                window.focus(&self.focus_handle, cx);
                cx.emit(FileTreeEvent::Trash {
                    path: path.clone(),
                    skip_prompt: false,
                });
            }
            MenuCommand::CopyPath => {
                let text = path.to_string_lossy().into_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            MenuCommand::CopyRelativePath => {
                let text = relative_path(&self.root, path);
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            MenuCommand::Reveal => cx.emit(FileTreeEvent::Reveal { path: path.clone() }),
            MenuCommand::OpenTerminal => cx.emit(FileTreeEvent::OpenTerminal { dir }),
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
                take_focus: true,
            }),
            RowKind::Unreadable | RowKind::NameEntry => {}
        }
    }

    fn indented_content(&self, index: usize, depth: usize, theme: &Theme) -> Div {
        let mut content = div()
            .relative()
            .flex()
            .items_center()
            .size_full()
            .rounded(px(theme.radius.medium))
            .pl(px(ROW_PADDING_PX + INDENT_PX * depth as f32))
            .pr(px(ROW_PADDING_PX))
            .text_size(px(FONT_SIZE_PX))
            .whitespace_nowrap()
            .overflow_hidden();
        for level in 0..depth {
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
        content
    }

    fn render_name_entry(
        &self,
        entry: &NameEntry,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = *Theme::of(cx);
        let depth = self.rows[index].depth;
        let kind = match &entry.check {
            NameCheck::Ok { kind, .. } => *kind,
            _ => entry.kind,
        };
        let expanded = entry
            .renaming
            .as_ref()
            .is_some_and(|from| self.expanded.contains(from));
        let (chevron, kind_icon) = match kind {
            EntryKind::Dir if expanded => (Some(Icon::ChevronDown), Icon::FolderOpen),
            EntryKind::Dir => (Some(Icon::ChevronRight), Icon::Folder),
            EntryKind::File => (None, file_icon(Path::new(entry.input.read(cx).text()))),
        };
        let message = name_entry_message(entry, cx);
        let invalid = matches!(message, Some((Severity::Error, _)));
        let focused = entry.focus_handle.is_focused(window);
        let content = self
            .indented_content(index, depth, &theme)
            .child(chevron_slot(index, chevron, theme.text.muted))
            .child(kind_icon_element(index, kind_icon, theme.text.muted))
            .child(
                input_frame(InputState::of(invalid, focused), &theme)
                    .debug_selector(|| "name-entry-field".into())
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(entry.input.clone()),
            );
        let left = ROW_PADDING_PX + INDENT_PX * depth as f32 + CHEVRON_SLOT_PX;
        div()
            .id("file-tree-name-entry")
            .debug_selector(|| "name-entry-row".into())
            .relative()
            .w_full()
            .h(px(ROW_HEIGHT_PX))
            .px(px(SELECTION_MARGIN_PX))
            .child(content)
            .children(message.map(|(severity, text)| {
                let (name, color) = match severity {
                    Severity::Error => ("error", theme.status.error),
                    Severity::Warning => ("warning", theme.status.warning),
                };
                div()
                    .absolute()
                    .top(px(ROW_HEIGHT_PX))
                    .left(px(left))
                    .child(deferred(
                        anchored().snap_to_window().child(
                            overlay_surface(&theme)
                                .debug_selector({
                                    let text = text.clone();
                                    move || format!("name-entry-{name}:{text}")
                                })
                                .occlude()
                                .px(px(MESSAGE_PADDING_PX))
                                .text_size(px(FONT_SIZE_PX))
                                .text_color(color)
                                .whitespace_nowrap()
                                .child(text),
                        ),
                    ))
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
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
        let status = row
            .path
            .strip_prefix(&self.root)
            .ok()
            .and_then(|relative| self.git_status.get(relative));
        let color = label_color(&theme, &row.kind, row.ignored, status);
        let icon_color = icon_color(&theme, row.ignored);
        let (chevron, kind_icon) = match row.kind {
            RowKind::Dir { expanded: true } => (Some(Icon::ChevronDown), Some(Icon::FolderOpen)),
            RowKind::Dir { expanded: false } => (Some(Icon::ChevronRight), Some(Icon::Folder)),
            RowKind::File => (None, Some(file_icon(&row.path))),
            RowKind::Unreadable | RowKind::NameEntry => (None, None),
        };
        let mut content = self
            .indented_content(index, row.depth, &theme)
            .text_color(color)
            .child(chevron_slot(index, chevron, icon_color));
        if let Some(kind_icon) = kind_icon {
            content = content.child(kind_icon_element(index, kind_icon, icon_color));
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
            content.child(
                div()
                    .debug_selector({
                        let label = label.clone();
                        move || format!("tree-label:{label}:{:06x}", color.hex())
                    })
                    .child(label),
            )
        };
        if selected {
            content = content.bg(theme.selection.row_background(focused));
        }
        let id = match row.kind {
            RowKind::Unreadable => ElementId::from(("file-tree-row", index)),
            _ => ElementId::Path(row.path.as_path().into()),
        };
        let clicked = row.clone();
        let right_clicked = row.clone();
        let pressed = row.clone();
        div()
            .id(id)
            .w_full()
            .h(px(ROW_HEIGHT_PX))
            .px(px(SELECTION_MARGIN_PX))
            .child(content)
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if let Some(index) = this.index_of(&clicked) {
                    this.click_row(index, event.click_count(), cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.press_row(&pressed, event.click_count, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let index = this.index_of(&right_clicked);
                    this.open_menu(index, event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
    }
}

fn chevron_slot(index: usize, chevron: Option<Icon>, color: Color) -> Div {
    div()
        .w(px(CHEVRON_SLOT_PX))
        .flex_none()
        .when_some(chevron, |slot, chevron| {
            slot.child(
                icon(chevron)
                    .debug_selector(|| format!("tree-chevron-{index}-{}", chevron.path()))
                    .size(px(CHEVRON_SLOT_PX))
                    .text_color(color),
            )
        })
}

fn kind_icon_element(index: usize, kind_icon: Icon, color: Color) -> impl IntoElement {
    icon(kind_icon)
        .debug_selector(|| format!("tree-icon-{index}-{}", kind_icon.path()))
        .flex_none()
        .size(px(ICON_PX))
        .mr(px(ICON_GAP_PX))
        .text_color(color)
}

#[derive(Clone, Copy)]
enum Severity {
    Error,
    Warning,
}

fn name_entry_message(entry: &NameEntry, cx: &App) -> Option<(Severity, String)> {
    if let Some(error) = &entry.name_error {
        return Some((Severity::Error, error.clone()));
    }
    let texts = texts(cx);
    let (severity, text) = match &entry.check {
        NameCheck::Error(error) => {
            let text = match error {
                NameError::Blank => texts.tree_name_blank,
                NameError::Invalid => texts.tree_name_invalid,
                NameError::Exists => texts.tree_name_exists,
            };
            (Severity::Error, text)
        }
        NameCheck::Ok {
            warning: Some(NameWarning::Whitespace),
            ..
        } => (Severity::Warning, texts.tree_name_whitespace),
        NameCheck::Ok { warning: None, .. } | NameCheck::Empty | NameCheck::Unchanged => {
            return None;
        }
    };
    Some((severity, text.to_owned()))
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
        let naming = self.is_name_field_focused(window);
        if let Some(entry) = &mut self.name_entry {
            if !self.rows.iter().any(|row| row.kind == RowKind::NameEntry) {
                cx.defer_in(window, |tree, window, cx| {
                    tree.drop_vanished_name_entry(window, cx)
                });
            } else if naming {
                entry.settle_on_blur = true;
            } else if entry.settle_on_blur {
                cx.defer_in(window, |tree, window, cx| {
                    tree.settle_if_focus_left(window, cx)
                });
            }
        }
        let field = self.name_entry.as_ref().and_then(|entry| {
            let row = self
                .rows
                .iter()
                .position(|row| row.kind == RowKind::NameEntry)?;
            Some(OutOfSightField {
                row,
                input: entry.input.clone(),
            })
        });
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
            .on_action(cx.listener(|this, _: &SelectPreviousEntry, window, cx| {
                if !this.is_name_field_focused(window) {
                    this.select_adjacent(false, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNextEntry, window, cx| {
                if !this.is_name_field_focused(window) {
                    this.select_adjacent(true, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ExpandEntry, window, cx| {
                if !this.is_name_field_focused(window) {
                    this.expand_selected(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CollapseEntry, window, cx| {
                if !this.is_name_field_focused(window) {
                    this.collapse_selected(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ConfirmEntry, window, cx| {
                if !this.is_name_field_focused(window) {
                    this.confirm_selected(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| {
                this.new_entry_at_selection(EntryKind::File, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewFolder, window, cx| {
                this.new_entry_at_selection(EntryKind::Dir, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &Rename, window, cx| this.rename_selection(window, cx)),
            )
            .on_action(cx.listener(|this, trash: &Trash, window, cx| {
                this.trash_selection(trash.skip_prompt, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CaretLeft, window, cx| {
                this.move_caret_or_propagate(TextInput::move_left, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CaretRight, window, cx| {
                this.move_caret_or_propagate(TextInput::move_right, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CaretStart, window, cx| {
                this.move_caret_or_propagate(TextInput::move_to_start, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CaretEnd, window, cx| {
                this.move_caret_or_propagate(TextInput::move_to_end, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CancelNameEntry, window, cx| {
                if this.name_entry.is_some() {
                    this.cancel_name_entry(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(
                uniform_list(
                    "file-tree-rows",
                    self.rows.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                        let selected = this.selected_index();
                        range
                            .map(|index| match &this.name_entry {
                                Some(entry) if this.rows[index].kind == RowKind::NameEntry => {
                                    this.render_name_entry(entry, index, window, cx)
                                }
                                _ => this.render_row(index, selected == Some(index), focused, cx),
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full()
                .map(|list| match field {
                    Some(field) => list.with_decoration(field),
                    None => list,
                }),
            )
            .children(self.menu.as_ref().map(|menu| menu.view.clone()))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point};
    use tempfile::TempDir;

    use super::*;
    use git::test_support::{FakeGit, TestRepo};
    use gpui::InputHandler;
    use ui::test_support::{assert_eventually_in, clipboard_text, draw, is_drawn, project};
    use ui::text_input::TextInputHandler;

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

        // Act: Right click below the row and choose Copy Path with the keys.
        right_click(cx, row_position(10));
        cx.simulate_keystrokes("down down down enter");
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
                    "file-tree-menu-new-file-label:New File",
                    "file-tree-menu-new-folder-label:New Folder",
                    "file-tree-menu-rename-label:Rename",
                    "file-tree-menu-trash-label:Move to Trash",
                    "file-tree-menu-copy-path-label:Copy Path",
                    "file-tree-menu-copy-relative-path-label:Copy Relative Path",
                    "file-tree-menu-reveal-label:Reveal in Finder",
                    "file-tree-menu-open-terminal-label:Open in Terminal",
                ],
            ),
            (
                Language::Ja,
                [
                    "file-tree-menu-new-file-label:新しいファイル",
                    "file-tree-menu-new-folder-label:新しいフォルダ",
                    "file-tree-menu-rename-label:名前を変更",
                    "file-tree-menu-trash-label:ゴミ箱に入れる",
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

    fn trash_requests(
        tree: &Entity<FileTree>,
        cx: &mut VisualTestContext,
    ) -> std::rc::Rc<std::cell::RefCell<Vec<PathBuf>>> {
        let requested = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let requested = requested.clone();
            cx.subscribe(tree, move |_, event, _| {
                if let FileTreeEvent::Trash { path, .. } = event {
                    requested.borrow_mut().push(path.clone());
                }
            })
            .detach();
        });
        requested
    }

    // Summary: The menu offers the Trash on a row and not below the rows.
    #[gpui::test]
    fn the_menu_below_the_rows_has_no_trash_item(cx: &mut TestAppContext) {
        // Arrange: Draw one file.
        let (_dir, _root, _tree, cx) = open_focused_tree(cx, &["a.txt"]);

        // Act: Open the menu on the file.
        right_click(cx, row_position(0));

        // Assert: The item is there.
        assert!(cx.debug_bounds("file-tree-menu-trash").is_some());

        // Act: Open the menu below the rows.
        keys(cx, "escape");
        right_click(cx, row_position(10));

        // Assert: The menu has no such item.
        assert!(cx.debug_bounds("file-tree-menu").is_some());
        assert!(cx.debug_bounds("file-tree-menu-trash").is_none());
    }

    // Summary: The keys of the Trash ask for nothing while the menu is open.
    #[gpui::test]
    fn the_menu_keeps_the_trash_keys_from_the_tree(cx: &mut TestAppContext) {
        // Arrange: Open the menu on a file.
        let (_dir, _root, tree, cx) = open_focused_tree(cx, &["a.txt"]);
        let requested = trash_requests(&tree, cx);
        right_click(cx, row_position(0));

        // Act: Press the keys.
        keys(cx, "backspace delete cmd-backspace");

        // Assert: Nothing is asked for.
        assert!(requested.borrow().is_empty());
    }

    // Summary: The row chosen before the move is selected also when a reread has already dropped
    // the selection, and a selection that has gone to another entry stays.
    #[gpui::test]
    fn show_trashed_selects_the_neighbor_unless_the_selection_moved(cx: &mut TestAppContext) {
        // Arrange: Select the first of four files and note its neighbor.
        let (_dir, root, tree, cx) = open_tree(cx, &["a.txt", "b.txt", "c.txt", "d.txt"]);
        let a = root.join("a.txt");
        select(&tree, cx, &a);
        let neighbor = tree.read_with(cx, |tree, _| tree.neighbor_of(&a));

        // Act: Remove the file, let the tree reread it, and then report the move.
        fs::remove_file(&a).unwrap();
        refresh(&tree, cx, std::slice::from_ref(&a));
        wait_for_rows(cx, &tree, &["b.txt", "c.txt", "d.txt"]);
        tree.update(cx, |tree, cx| tree.show_trashed(&a, neighbor, cx));

        // Assert: The neighbor is selected.
        assert_eq!(selection(&tree, cx), Some(root.join("b.txt")));

        // Act: Note the neighbor of the selection, select another file, and report the move.
        let b = root.join("b.txt");
        let neighbor = tree.read_with(cx, |tree, _| tree.neighbor_of(&b));
        select(&tree, cx, &root.join("d.txt"));
        fs::remove_file(&b).unwrap();
        tree.update(cx, |tree, cx| tree.show_trashed(&b, neighbor, cx));

        // Assert: The other file stays selected and the row is gone.
        assert_eq!(selection(&tree, cx), Some(root.join("d.txt")));
        assert_eq!(rows_of(&tree, cx), ["c.txt", "d.txt"]);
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

    fn open_focused_tree<'a>(
        cx: &'a mut TestAppContext,
        files: &[&str],
    ) -> (
        TempDir,
        PathBuf,
        Entity<FileTree>,
        &'a mut VisualTestContext,
    ) {
        let (dir, root, tree, cx) = open_tree(cx, files);
        cx.update(|window, cx| {
            bind_keys(cx);
            ui::context_menu::bind_keys(cx);
            ui::text_input::bind_keys(cx);
            window.activate_window();
            let handle = tree.read(cx).focus_handle.clone();
            window.focus(&handle, cx);
        });
        draw(cx);
        (dir, root, tree, cx)
    }

    fn keys(cx: &mut VisualTestContext, keystrokes: &str) {
        cx.simulate_keystrokes(keystrokes);
        draw(cx);
    }

    fn type_name(cx: &mut VisualTestContext, name: &str) {
        cx.simulate_input(name);
        draw(cx);
    }

    fn opened_files(
        tree: &Entity<FileTree>,
        cx: &mut VisualTestContext,
    ) -> std::rc::Rc<std::cell::RefCell<Vec<(PathBuf, bool)>>> {
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(tree, move |_, event, _| {
                if let FileTreeEvent::Open { path, preview, .. } = event {
                    opened.borrow_mut().push((path.clone(), *preview));
                }
            })
            .detach();
        });
        opened
    }

    fn rows_of(tree: &Entity<FileTree>, cx: &mut VisualTestContext) -> Vec<String> {
        tree.read_with(cx, |tree, _| names(tree))
    }

    fn selection(tree: &Entity<FileTree>, cx: &mut VisualTestContext) -> Option<PathBuf> {
        tree.read_with(cx, |tree, _| tree.selected.clone())
    }

    /// The kind of the entry being named and whether its field has the focus.
    fn name_entry_state(
        tree: &Entity<FileTree>,
        cx: &mut VisualTestContext,
    ) -> Option<(EntryKind, bool)> {
        cx.update(|window, cx| {
            tree.read(cx)
                .name_entry
                .as_ref()
                .map(|entry| (entry.kind, entry.focus_handle.is_focused(window)))
        })
    }

    fn tree_has_focus(tree: &Entity<FileTree>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| tree.read(cx).focus_handle.is_focused(window))
    }

    fn typed(tree: &Entity<FileTree>, cx: &mut VisualTestContext) -> String {
        tree.read_with(cx, |tree, cx| {
            let entry = tree.name_entry.as_ref().expect("an entry is being named");
            entry.input.read(cx).text().to_owned()
        })
    }

    // Summary: The new file and new folder keys put the field first among the children of the
    // selected folder, of the folder of the selected file, or of the root, and focus it.
    #[gpui::test]
    fn the_keys_put_a_focused_field_in_the_target_folder(cx: &mut TestAppContext) {
        // Arrange: A closed folder and a file in the root.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/x.txt", "z.txt"]);
        let cases: [(&str, Option<&str>, EntryKind, &[&str]); 4] = [
            ("cmd-n", None, EntryKind::File, &["", "d/", "z.txt"]),
            (
                "cmd-n",
                Some("z.txt"),
                EntryKind::File,
                &["", "d/", "z.txt"],
            ),
            (
                "cmd-n",
                Some("d"),
                EntryKind::File,
                &["d/", "  ", "  x.txt", "z.txt"],
            ),
            (
                "alt-cmd-n",
                Some("d/x.txt"),
                EntryKind::Dir,
                &["d/", "  ", "  x.txt", "z.txt"],
            ),
        ];

        for (key, selected, kind, rows) in cases {
            // Act: Select the row and press the key.
            tree.update(cx, |tree, _| {
                tree.selected = selected.map(|name| root.join(name));
            });
            keys(cx, key);

            // Assert: The field is in the folder and has the focus.
            wait_for_rows(cx, &tree, rows);
            assert_eq!(
                name_entry_state(&tree, cx),
                Some((kind, true)),
                "{selected:?}"
            );

            keys(cx, "escape");
        }
    }

    // Summary: The menu items start a field in the clicked folder, in the folder of the clicked
    // file, and in the root below the rows.
    #[gpui::test]
    fn the_menu_items_start_a_field(cx: &mut TestAppContext) {
        // Arrange: A folder and a file.
        let (_dir, _root, tree, cx) = open_focused_tree(cx, &["d/x.txt", "z.txt"]);

        // Act: Choose the new file item on the folder.
        right_click(cx, row_position(0));
        choose(cx, "file-tree-menu-new-file");

        // Assert: A focused file field is inside the folder.
        wait_for_rows(cx, &tree, &["d/", "  ", "  x.txt", "z.txt"]);
        assert_eq!(name_entry_state(&tree, cx), Some((EntryKind::File, true)));

        // Act: Cancel, and choose the new folder item below the rows.
        keys(cx, "escape");
        right_click(cx, row_position(10));
        choose(cx, "file-tree-menu-new-folder");

        // Assert: A focused folder field is in the root.
        wait_for_rows(cx, &tree, &["", "d/", "  x.txt", "z.txt"]);
        assert_eq!(name_entry_state(&tree, cx), Some((EntryKind::Dir, true)));

        for (item, kind) in [
            ("file-tree-menu-new-file", EntryKind::File),
            ("file-tree-menu-new-folder", EntryKind::Dir),
        ] {
            // Act: Cancel, and choose the item on the file in the folder.
            keys(cx, "escape");
            right_click(cx, row_position(1));
            choose(cx, item);

            // Assert: A focused field is in the folder of the file.
            wait_for_rows(cx, &tree, &["d/", "  ", "  x.txt", "z.txt"]);
            assert_eq!(name_entry_state(&tree, cx), Some((kind, true)), "{item}");
        }
    }

    // Summary: Enter creates the file with the folders on the way, selects it, and asks to open
    // it for keeps.
    #[gpui::test]
    fn enter_creates_selects_and_opens_a_file(cx: &mut TestAppContext) {
        // Arrange: Start a file in the root and record the opened files.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["z.txt"]);
        let opened = opened_files(&tree, cx);
        keys(cx, "cmd-n");

        // Act: Type a nested name and press Enter.
        type_name(cx, "a/b.txt");
        keys(cx, "enter");

        // Assert: The file exists, its folder is open, it is selected and opened, and the tree
        // has the focus.
        let path = root.join("a/b.txt");
        assert!(path.is_file());
        assert_eq!(rows_of(&tree, cx), ["a/", "  b.txt", "z.txt"]);
        assert_eq!(selection(&tree, cx), Some(path.clone()));
        assert_eq!(*opened.borrow(), [(path, false)]);
        assert!(tree_has_focus(&tree, cx));
    }

    // Summary: A folder field and a name with a trailing slash make a folder that is selected
    // and not opened.
    #[gpui::test]
    fn enter_creates_and_selects_a_folder(cx: &mut TestAppContext) {
        // Arrange: A file, and a record of the opened files.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["z.txt"]);
        let opened = opened_files(&tree, cx);

        for (key, name) in [("alt-cmd-n", "made"), ("cmd-n", "slashed/")] {
            tree.update(cx, |tree, _| tree.selected = None);

            // Act: Type the name and press Enter.
            keys(cx, key);
            type_name(cx, name);
            keys(cx, "enter");

            // Assert: It is a folder, and it is selected.
            let path = root.join(name.trim_end_matches('/'));
            assert!(path.is_dir(), "{name}");
            assert_eq!(selection(&tree, cx), Some(path), "{name}");
        }

        // Assert: Nothing was opened.
        assert!(opened.borrow().is_empty());
    }

    // Summary: An error is shown under the field as the name is typed, and Enter creates nothing.
    #[gpui::test]
    fn errors_are_shown_while_typing_and_block_enter(cx: &mut TestAppContext) {
        // Arrange: A file in a folder, and a record of the opened files.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/x.txt"]);
        let opened = opened_files(&tree, cx);
        tree.update(cx, |tree, _| tree.selected = Some(root.join("d")));
        let cases = [
            ("  ", "name-entry-error:The name can't be only spaces"),
            ("../out", "name-entry-error:This name can't be used"),
            (
                "x.txt",
                "name-entry-error:A file or folder with this name already exists",
            ),
        ];

        for (name, message) in cases {
            // Act: Type the name and press Enter.
            keys(cx, "cmd-n");
            type_name(cx, name);
            let shown = is_drawn(cx, message.to_owned());
            keys(cx, "enter");

            // Assert: The message was shown, and the field stays with the text.
            assert!(shown, "{name}");
            assert_eq!(typed(&tree, cx), name);
            keys(cx, "escape");
        }

        // Assert: Nothing was made or opened.
        assert!(!root.join("out").exists());
        assert_eq!(fs::read_to_string(root.join("d/x.txt")).unwrap(), "x");
        assert!(opened.borrow().is_empty());
    }

    // Summary: Surrounding whitespace only warns, and Enter creates the name as typed.
    #[gpui::test]
    fn a_whitespace_warning_does_not_block_enter(cx: &mut TestAppContext) {
        // Arrange: Start a file in an empty root.
        let (_dir, root, _tree, cx) = open_focused_tree(cx, &[]);
        keys(cx, "cmd-n");

        // Act: Type a name that ends with a space.
        type_name(cx, "w.txt ");

        // Assert: A warning is shown.
        assert!(is_drawn(
            cx,
            "name-entry-warning:The name starts or ends with a space".to_owned()
        ));

        // Act: Press Enter.
        keys(cx, "enter");

        // Assert: The file has the name as typed.
        assert!(root.join("w.txt ").is_file());
    }

    // Summary: Enter on an empty field gives up and returns the focus to the tree.
    #[gpui::test]
    fn enter_on_an_empty_field_gives_up(cx: &mut TestAppContext) {
        // Arrange: Start a file.
        let (_dir, _root, tree, cx) = open_focused_tree(cx, &["z.txt"]);
        keys(cx, "cmd-n");

        // Act: Press Enter.
        keys(cx, "enter");

        // Assert: The field is gone and the tree has the focus.
        assert_eq!(rows_of(&tree, cx), ["z.txt"]);
        assert!(tree_has_focus(&tree, cx));
    }

    // Summary: A file that appeared after the name was typed is not overwritten.
    #[gpui::test]
    fn a_file_that_appeared_meanwhile_is_kept(cx: &mut TestAppContext) {
        // Arrange: Type a free name, then put a file there.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &[]);
        keys(cx, "cmd-n");
        type_name(cx, "late.txt");
        fs::write(root.join("late.txt"), "theirs").unwrap();

        // Act: Press Enter.
        keys(cx, "enter");

        // Assert: The content stays, and the field stays.
        assert_eq!(fs::read_to_string(root.join("late.txt")).unwrap(), "theirs");
        assert_eq!(typed(&tree, cx), "late.txt");
    }

    // Summary: Escape removes the field without creating, and returns the focus to the tree.
    #[gpui::test]
    fn escape_cancels_and_focuses_the_tree(cx: &mut TestAppContext) {
        // Arrange: Type a name.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["z.txt"]);
        keys(cx, "cmd-n");
        type_name(cx, "gone.txt");

        // Act: Press Escape.
        keys(cx, "escape");

        // Assert: There is no field and no file, and the tree has the focus.
        assert_eq!(rows_of(&tree, cx), ["z.txt"]);
        assert!(!root.join("gone.txt").exists());
        assert!(tree_has_focus(&tree, cx));
    }

    // Summary: Moving the focus away inside the active window creates a valid name, and gives
    // up an invalid one.
    #[gpui::test]
    fn losing_the_focus_creates_only_a_valid_name(cx: &mut TestAppContext) {
        // Arrange: A file, and another place to focus.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["z.txt"]);
        let elsewhere = cx.update(|_, cx| cx.focus_handle());

        for (name, rows) in [
            ("..", vec!["z.txt"]),
            ("  ", vec!["z.txt"]),
            ("kept.txt", vec!["kept.txt", "z.txt"]),
        ] {
            keys(cx, "cmd-n");
            type_name(cx, name);

            // Act: Focus the other place.
            cx.update(|window, cx| window.focus(&elsewhere, cx));
            draw(cx);

            // Assert: The field is gone, and only a valid name became a file.
            assert_eq!(name_entry_state(&tree, cx), None, "{name}");
            assert_eq!(rows_of(&tree, cx), rows, "{name}");
            cx.update(|window, cx| {
                let handle = tree.read(cx).focus_handle.clone();
                window.focus(&handle, cx);
                tree.update(cx, |tree, _| tree.selected = None);
            });
            draw(cx);
        }
        assert!(root.join("kept.txt").is_file());
    }

    // Summary: A right click while naming creates the valid name, and the closed menu gives the
    // focus back to the tree.
    #[gpui::test]
    fn a_right_click_while_naming_creates_and_opens_the_menu(cx: &mut TestAppContext) {
        // Arrange: Type a name above a file.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["z.txt"]);
        keys(cx, "cmd-n");
        type_name(cx, "a.txt");

        // Act: Right click below the rows.
        right_click(cx, row_position(10));

        // Assert: The file exists and the menu is open.
        assert!(root.join("a.txt").is_file());
        assert!(cx.debug_bounds("file-tree-menu").is_some());

        // Act: Close the menu.
        keys(cx, "escape");

        // Assert: The tree has the focus.
        assert!(tree_has_focus(&tree, cx));
    }

    const NOTIFIES_OF_A_RETRY_LOOP: usize = 100;

    // Summary: A creation that fails when the focus leaves keeps the field and its error, and is
    // not tried again.
    #[gpui::test]
    fn a_failure_after_losing_the_focus_keeps_the_field(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;

        // Arrange: Make the root read-only and type a name.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &[]);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let restore = LockedDir(root.clone());
        let error = fs::File::create(root.join("no.txt")).unwrap_err();
        keys(cx, "cmd-n");
        type_name(cx, "no.txt");
        let elsewhere = cx.update(|_, cx| cx.focus_handle());
        let notified = Cell::new(0);
        cx.update(|_, cx| {
            let root = root.clone();
            cx.observe(&tree, move |_, _| {
                notified.set(notified.get() + 1);
                if notified.get() == NOTIFIES_OF_A_RETRY_LOOP {
                    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
                }
            })
            .detach();
        });

        // Act: Focus another place, then make the root writable and redraw.
        cx.update(|window, cx| window.focus(&elsewhere, cx));
        draw(cx);
        drop(restore);
        draw(cx);

        // Assert: The field stays with its text and the error, and no file was made.
        assert_eq!(typed(&tree, cx), "no.txt");
        assert!(is_drawn(cx, format!("name-entry-error:{error}")));
        assert!(!root.join("no.txt").exists());
    }

    // Summary: A window that stops being active keeps the field and creates nothing.
    #[gpui::test]
    fn deactivating_the_window_keeps_the_field(cx: &mut TestAppContext) {
        // Arrange: Type a name.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &[]);
        keys(cx, "cmd-n");
        type_name(cx, "later.txt");

        // Act: Deactivate the window.
        cx.deactivate_window();
        draw(cx);

        // Assert: The field and its text stay, and no file was made.
        assert_eq!(typed(&tree, cx), "later.txt");
        assert!(!root.join("later.txt").exists());
    }

    // Summary: A focus change inside a window that is not active keeps the field and creates
    // nothing.
    #[gpui::test]
    fn a_focus_change_in_an_inactive_window_keeps_the_field(cx: &mut TestAppContext) {
        // Arrange: Type a name, and deactivate the window.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &[]);
        keys(cx, "cmd-n");
        type_name(cx, "later.txt");
        let elsewhere = cx.update(|_, cx| cx.focus_handle());
        cx.deactivate_window();
        draw(cx);

        // Act: Focus another place.
        cx.update(|window, cx| window.focus(&elsewhere, cx));
        draw(cx);

        // Assert: The field and its text stay, and no file was made.
        assert_eq!(typed(&tree, cx), "later.txt");
        assert!(!root.join("later.txt").exists());
    }

    // Summary: Keys typed while the field is scrolled out of sight still go to the field, and
    // Escape gives it up.
    #[gpui::test]
    fn the_field_scrolled_out_of_sight_keeps_its_keys(cx: &mut TestAppContext) {
        // Arrange: Type a name, and scroll to the last of more files than fit in the window.
        let files: Vec<String> = (0..200).map(|index| format!("f{index:03}")).collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let (_dir, _root, tree, cx) = open_focused_tree(cx, &files);
        keys(cx, "cmd-n");
        type_name(cx, "away");
        tree.update(cx, |tree, cx| {
            tree.scroll.scroll_to_item(200, ScrollStrategy::Bottom);
            cx.notify();
        });
        draw(cx);
        assert!(!is_drawn(cx, "name-entry-row".to_owned()));

        // Act: Type more, and press the new file key.
        type_name(cx, ".txt");
        keys(cx, "cmd-n");

        // Assert: The same field has the text and the focus.
        assert_eq!(typed(&tree, cx), "away.txt");
        assert_eq!(name_entry_state(&tree, cx), Some((EntryKind::File, true)));

        // Act: Press Escape.
        keys(cx, "escape");

        // Assert: The field is gone and the tree has the focus.
        assert_eq!(name_entry_state(&tree, cx), None);
        assert!(tree_has_focus(&tree, cx));
    }

    // Summary: A field without the focus whose folder is removed goes away, and the focus stays
    // where it is.
    #[gpui::test]
    fn removing_the_folder_of_an_unfocused_field_keeps_the_focus(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;

        // Arrange: Fail to create in a read-only folder by focusing another place.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/x.txt"]);
        let folder = root.join("d");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let restore = LockedDir(folder.clone());
        tree.update(cx, |tree, _| tree.selected = Some(folder.clone()));
        keys(cx, "cmd-n");
        type_name(cx, "no.txt");
        let elsewhere = cx.update(|_, cx| cx.focus_handle());
        cx.update(|window, cx| window.focus(&elsewhere, cx));
        draw(cx);
        assert_eq!(typed(&tree, cx), "no.txt");

        // Act: Remove the folder and notify.
        drop(restore);
        fs::remove_dir_all(&folder).unwrap();
        refresh(&tree, cx, std::slice::from_ref(&folder));

        // Assert: The field goes away and the other place keeps the focus.
        wait_for_rows(cx, &tree, &[]);
        draw(cx);
        assert_eq!(name_entry_state(&tree, cx), None);
        assert!(cx.update(|window, _| elsewhere.is_focused(window)));
    }

    // Summary: A folder typed in another case keeps its spelling on disk, so the new file is
    // selected in the tree.
    #[gpui::test]
    fn a_folder_typed_in_another_case_is_followed(cx: &mut TestAppContext) {
        // Arrange: A folder, on a volume that ignores case.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["src/x.txt"]);
        if !root.join("SRC").is_dir() {
            return;
        }
        let opened = opened_files(&tree, cx);
        keys(cx, "cmd-n");

        // Act: Type the folder in upper case.
        type_name(cx, "SRC/a.txt");
        keys(cx, "enter");

        // Assert: The file is selected and opened under the name of the folder.
        let path = root.join("src/a.txt");
        assert_eq!(rows_of(&tree, cx), ["src/", "  a.txt", "  x.txt"]);
        assert_eq!(selection(&tree, cx), Some(path.clone()));
        assert_eq!(*opened.borrow(), [(path, false)]);
    }

    // Summary: Scrolling the field out of sight keeps it and creates nothing.
    #[gpui::test]
    fn scrolling_the_field_away_keeps_it(cx: &mut TestAppContext) {
        // Arrange: Type a name above more files than fit in the window.
        let files: Vec<String> = (0..200).map(|index| format!("f{index:03}")).collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let (_dir, root, tree, cx) = open_focused_tree(cx, &files);
        keys(cx, "cmd-n");
        type_name(cx, "away.txt");

        // Act: Scroll to the last row.
        tree.update(cx, |tree, cx| {
            tree.scroll.scroll_to_item(200, ScrollStrategy::Bottom);
            cx.notify();
        });
        draw(cx);
        let drawn = is_drawn(cx, "name-entry-row".to_owned());

        // Assert: The row is out of sight, the text stays, and no file was made.
        assert!(!drawn);
        assert_eq!(typed(&tree, cx), "away.txt");
        assert!(!root.join("away.txt").exists());
    }

    // Summary: A click on a row below an empty field gives up the field and never opens the row
    // that moves under the cursor, with or without a redraw during the click.
    #[gpui::test]
    fn a_click_that_removes_the_field_does_not_hit_a_shifted_row(cx: &mut TestAppContext) {
        // Arrange: Two files, and a record of the opened files.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["a.txt", "b.txt"]);
        let opened = opened_files(&tree, cx);

        for redraw_during_click in [false, true] {
            tree.update(cx, |tree, _| tree.selected = None);
            keys(cx, "cmd-n");
            opened.borrow_mut().clear();

            // Act: Click where the first file is drawn, below the field.
            cx.simulate_mouse_down(row_position(1), MouseButton::Left, Modifiers::default());
            if redraw_during_click {
                draw(cx);
            }
            cx.simulate_mouse_up(row_position(1), MouseButton::Left, Modifiers::default());
            draw(cx);

            // Assert: The field is gone, and only the file that was clicked can have been opened.
            assert_eq!(name_entry_state(&tree, cx), None);
            assert!(
                opened
                    .borrow()
                    .iter()
                    .all(|(path, _)| *path == root.join("a.txt")),
                "{redraw_during_click}: {:?}",
                opened.borrow()
            );
        }
    }

    // Summary: A click inside the field keeps the focus in it.
    #[gpui::test]
    fn a_click_in_the_field_keeps_its_focus(cx: &mut TestAppContext) {
        // Arrange: Start a file.
        let (_dir, _root, tree, cx) = open_focused_tree(cx, &["a.txt"]);
        keys(cx, "cmd-n");
        let field = cx.debug_bounds("name-entry-field").unwrap().center();

        // Act: Click the field with each button.
        cx.simulate_click(field, Modifiers::default());
        right_click(cx, field);

        // Assert: The field keeps the focus, and no menu opened.
        assert_eq!(name_entry_state(&tree, cx), Some((EntryKind::File, true)));
        assert!(cx.debug_bounds("file-tree-menu").is_none());
    }

    // Summary: A folder that cannot be written keeps the field and shows the error.
    #[gpui::test]
    fn a_failed_creation_keeps_the_field_with_the_error(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;

        // Arrange: Make the root read-only and type a name.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["z.txt"]);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let _restore = LockedDir(root.clone());
        keys(cx, "cmd-n");
        type_name(cx, "no.txt");

        // Act: Press Enter.
        keys(cx, "enter");

        // Assert: The text stays, and the error of the system is shown.
        assert_eq!(typed(&tree, cx), "no.txt");
        let error = fs::File::create(root.join("no.txt")).unwrap_err();
        assert!(is_drawn(cx, format!("name-entry-error:{error}")));
    }

    // Summary: A reread during typing keeps the field and the typed text.
    #[gpui::test]
    fn a_reread_keeps_the_field_and_its_text(cx: &mut TestAppContext) {
        // Arrange: Type a name in a folder.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/x.txt"]);
        tree.update(cx, |tree, _| tree.selected = Some(root.join("d")));
        keys(cx, "cmd-n");
        type_name(cx, "half");

        // Act: Add a file to the folder and notify.
        fs::write(root.join("d/y.txt"), "x").unwrap();
        refresh(&tree, cx, &[root.join("d/y.txt")]);

        // Assert: The new file appears below the field, which keeps its text and the focus.
        wait_for_rows(cx, &tree, &["d/", "  ", "  x.txt", "  y.txt"]);
        draw(cx);
        assert_eq!(typed(&tree, cx), "half");
        assert_eq!(name_entry_state(&tree, cx), Some((EntryKind::File, true)));
    }

    // Summary: Removing the folder of the field from disk removes the field.
    #[gpui::test]
    fn removing_the_target_folder_gives_up_the_field(cx: &mut TestAppContext) {
        // Arrange: Type a name in a folder.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/x.txt"]);
        tree.update(cx, |tree, _| tree.selected = Some(root.join("d")));
        keys(cx, "cmd-n");
        type_name(cx, "half");

        // Act: Remove the folder and notify.
        fs::remove_dir_all(root.join("d")).unwrap();
        refresh(&tree, cx, &[root.join("d")]);

        // Assert: The field goes away and the tree has the focus.
        wait_for_rows(cx, &tree, &[]);
        draw(cx);
        assert_eq!(name_entry_state(&tree, cx), None);
        assert!(tree_has_focus(&tree, cx));
    }

    // Summary: The Enter that confirms a Japanese conversion does not create the entry.
    #[gpui::test]
    fn the_enter_of_a_conversion_creates_nothing(cx: &mut TestAppContext) {
        use gpui::InputHandler;
        use ui::text_input::TextInputHandler;

        // Arrange: Compose a name in the field.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &[]);
        keys(cx, "cmd-n");
        let input = tree.read_with(cx, |tree, _| {
            tree.name_entry.as_ref().unwrap().input.clone()
        });
        let mut handler = TextInputHandler { input };
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "めも", None, window, cx)
        });

        // Act: Confirm the conversion and press Enter before the next frame.
        cx.update(|window, cx| handler.replace_text_in_range(None, "メモ", window, cx));
        keys(cx, "enter");

        // Assert: The text stays in the field, and no file was made.
        assert_eq!(typed(&tree, cx), "メモ");
        assert!(!root.join("メモ").exists());
    }

    // Summary: The arrow keys and the new entry keys do nothing to the tree while a name is
    // typed.
    #[gpui::test]
    fn the_tree_ignores_keys_while_naming(cx: &mut TestAppContext) {
        // Arrange: Start a file in an open folder, beside a closed folder.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["c/y.txt", "d/x.txt", "z.txt"]);
        expand(&tree, cx, &root.join("d"));
        tree.update(cx, |tree, _| tree.selected = Some(root.join("d")));
        keys(cx, "cmd-n");
        type_name(cx, "n");
        let cases = [
            ("up", "d"),
            ("down", "d"),
            ("left", "d"),
            ("right", "c"),
            ("cmd-n", "z.txt"),
            ("alt-cmd-n", "z.txt"),
        ];

        for (key, selected) in cases {
            tree.update(cx, |tree, _| tree.selected = Some(root.join(selected)));

            // Act: Press the key.
            keys(cx, key);

            // Assert: The selection, the folders, and the field stay.
            assert_eq!(selection(&tree, cx), Some(root.join(selected)), "{key}");
            assert_eq!(
                rows_of(&tree, cx),
                ["c/", "d/", "  ", "  x.txt", "z.txt"],
                "{key}"
            );
            assert_eq!(typed(&tree, cx), "n", "{key}");
            assert_eq!(
                name_entry_state(&tree, cx),
                Some((EntryKind::File, true)),
                "{key}"
            );
        }
    }

    // Summary: The placeholder and the messages are in the language of the screens.
    #[gpui::test]
    fn the_field_is_in_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: A file.
        let (_dir, _root, _tree, cx) = open_focused_tree(cx, &["z.txt"]);
        let cases = [
            (
                Language::En,
                ["File name", "Folder name"],
                [
                    "name-entry-error:The name can't be only spaces",
                    "name-entry-error:This name can't be used",
                    "name-entry-error:A file or folder with this name already exists",
                    "name-entry-warning:The name starts or ends with a space",
                ],
            ),
            (
                Language::Ja,
                ["ファイル名", "フォルダ名"],
                [
                    "name-entry-error:名前が空白だけです",
                    "name-entry-error:この名前は使えません",
                    "name-entry-error:同じ名前のファイルかフォルダがあります",
                    "name-entry-warning:名前の前後に空白があります",
                ],
            ),
        ];

        for (language, placeholders, messages) in cases {
            cx.update(|_, cx| ui::test_support::use_language(cx, language));
            for (key, placeholder) in ["cmd-n", "alt-cmd-n"].into_iter().zip(placeholders) {
                // Act: Start a field.
                keys(cx, key);

                // Assert: It has the placeholder of the language.
                assert!(
                    is_drawn(cx, format!("text-input-placeholder:{placeholder}")),
                    "{placeholder}"
                );
                keys(cx, "escape");
            }
            for (name, message) in [" ", "..", "z.txt", "a "].into_iter().zip(messages) {
                // Act: Type a name that has a message.
                keys(cx, "cmd-n");
                type_name(cx, name);

                // Assert: The message is in the language.
                assert!(is_drawn(cx, message.to_owned()), "{message}");
                keys(cx, "escape");
            }
        }
    }

    fn field_text_and_selection(
        tree: &Entity<FileTree>,
        cx: &mut VisualTestContext,
    ) -> (String, String) {
        tree.read_with(cx, |tree, cx| {
            let entry = tree.name_entry.as_ref().expect("an entry is being named");
            let input = entry.input.read(cx);
            (input.text().to_owned(), input.selected_text().to_owned())
        })
    }

    fn renamed(
        tree: &Entity<FileTree>,
        cx: &mut VisualTestContext,
    ) -> std::rc::Rc<std::cell::RefCell<Vec<(PathBuf, PathBuf)>>> {
        let renamed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = renamed.clone();
        cx.update(|_, cx| {
            cx.subscribe(tree, move |_, event, _| {
                if let FileTreeEvent::Renamed { from, to } = event {
                    record.borrow_mut().push((from.clone(), to.clone()));
                }
            })
            .detach()
        });
        renamed
    }

    // Summary: F2 puts the field in place of the selected row, with the name up to its extension
    // selected for a file, and the whole name for a folder, a name that only starts with a dot or
    // a file without an extension.
    #[gpui::test]
    fn f2_renames_in_the_row_with_the_stem_selected(cx: &mut TestAppContext) {
        // Arrange: A folder with a dot in its name, and files with and without extensions.
        let (_dir, root, tree, cx) =
            open_focused_tree(cx, &["d.x/in.txt", ".env", "a.test.md", "plain"]);
        let all = rows_of(&tree, cx);
        for (name, selected) in [
            ("d.x", "d.x"),
            (".env", ".env"),
            ("a.test.md", "a.test"),
            ("plain", "plain"),
        ] {
            let index = tree.read_with(cx, |tree, _| {
                tree.rows.iter().position(|row| row.name() == name).unwrap()
            });
            select(&tree, cx, &root.join(name));

            // Act: Press F2.
            keys(cx, "f2");

            // Assert: The field replaces that row, holds the name and has the focus.
            let mut expected = all.clone();
            expected[index] = String::new();
            assert_eq!(rows_of(&tree, cx), expected, "{name}");
            assert_eq!(
                field_text_and_selection(&tree, cx),
                (name.to_owned(), selected.to_owned()),
                "{name}"
            );
            assert_eq!(
                name_entry_state(&tree, cx).map(|(_, focused)| focused),
                Some(true)
            );
            assert!(is_drawn(cx, "name-entry-field".to_owned()));

            keys(cx, "escape");
        }
    }

    // Summary: "Rename" in the menu of a row starts the field over that row, and the menu of empty
    // space has no such item.
    #[gpui::test]
    fn the_menu_renames_a_row_but_not_the_root(cx: &mut TestAppContext) {
        // Arrange: A folder with one file.
        let (_dir, _root, tree, cx) = open_focused_tree(cx, &["a.txt"]);

        // Act: Open the menu on empty space.
        right_click(cx, row_position(3));

        // Assert: There is no rename item.
        assert!(cx.debug_bounds("file-tree-menu-new-file").is_some());
        assert!(cx.debug_bounds("file-tree-menu-rename").is_none());
        keys(cx, "escape");

        // Act: Choose "Rename" on the file.
        right_click(cx, row_position(0));
        choose(cx, "file-tree-menu-rename");

        // Assert: The field holds the name of the file.
        assert_eq!(
            field_text_and_selection(&tree, cx),
            ("a.txt".to_owned(), "a".to_owned())
        );
    }

    // Summary: Enter renames, selects the new row, and keeps the folder and the folders under it
    // open.
    #[gpui::test]
    fn enter_renames_a_folder_and_keeps_it_open(cx: &mut TestAppContext) {
        // Arrange: Open `d/` and `d/e/`, and start to rename `d`.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/e/x.txt", "z.txt"]);
        let events = renamed(&tree, cx);
        expand(&tree, cx, &root.join("d"));
        expand(&tree, cx, &root.join("d/e"));
        select(&tree, cx, &root.join("d"));

        // Act: Press F2.
        keys(cx, "f2");

        // Assert: The rows under the field stay.
        assert_eq!(rows_of(&tree, cx), ["", "  e/", "    x.txt", "z.txt"]);

        // Act: Type a name and press Enter.
        type_name(cx, "m");
        keys(cx, "enter");

        // Assert: The folder moved on disk, the rows are open as before, the new one is selected,
        // the tree has the focus and the rename was announced.
        assert!(!root.join("d").exists());
        assert!(root.join("m/e/x.txt").is_file());
        assert_eq!(rows_of(&tree, cx), ["m/", "  e/", "    x.txt", "z.txt"]);
        assert_eq!(selection(&tree, cx), Some(root.join("m")));
        assert!(tree_has_focus(&tree, cx));
        assert_eq!(*events.borrow(), [(root.join("d"), root.join("m"))]);

        // Act: Create a file under the moved folder from outside.
        fs::write(root.join("m/e/y.txt"), "").unwrap();
        refresh(&tree, cx, &[root.join("m/e/y.txt")]);

        // Assert: The moved folder is still read.
        wait_for_rows(
            cx,
            &tree,
            &["m/", "  e/", "    x.txt", "    y.txt", "z.txt"],
        );
        assert!(root.join("m/e/y.txt").is_file());
    }

    // Summary: A name with slashes moves the entry into new folders, which open.
    #[gpui::test]
    fn a_name_with_slashes_moves_the_entry(cx: &mut TestAppContext) {
        // Arrange: Start to rename a file.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["a.txt"]);
        select(&tree, cx, &root.join("a.txt"));
        keys(cx, "f2");

        // Act: Replace the stem with a path.
        type_name(cx, "x/y/b");
        keys(cx, "enter");

        // Assert: The file is there, selected, and its folders are open.
        assert_eq!(rows_of(&tree, cx), ["x/", "  y/", "    b.txt"]);
        assert_eq!(selection(&tree, cx), Some(root.join("x/y/b.txt")));
    }

    // Summary: Enter on the unchanged name gives up without renaming, and a taken or unusable
    // name keeps the field with the error.
    #[gpui::test]
    fn an_unchanged_taken_or_unusable_name_renames_nothing(cx: &mut TestAppContext) {
        // Arrange: Start to rename `a.txt`.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["a.txt", "b.txt"]);
        let events = renamed(&tree, cx);
        select(&tree, cx, &root.join("a.txt"));
        keys(cx, "f2");

        // Act: Press Enter at once.
        keys(cx, "enter");

        // Assert: The field is gone, the tree has the focus, and nothing happened.
        assert_eq!(name_entry_state(&tree, cx), None);
        assert!(tree_has_focus(&tree, cx));
        assert_eq!(rows_of(&tree, cx), ["a.txt", "b.txt"]);

        for (name, error) in [
            (
                "b",
                "name-entry-error:A file or folder with this name already exists",
            ),
            ("c/", "name-entry-error:This name can't be used"),
        ] {
            // Act: Press F2, select the whole name, type the new one and press Enter.
            keys(cx, "f2");
            tree.update(cx, |tree, cx| {
                let input = tree.name_entry.as_ref().unwrap().input.clone();
                input.update(cx, |input, cx| input.select_all(cx));
            });
            let full = if name.ends_with('/') {
                name.to_owned()
            } else {
                format!("{name}.txt")
            };
            type_name(cx, &full);
            keys(cx, "enter");

            // Assert: The field stays with the error.
            assert!(is_drawn(cx, error.to_owned()), "{name}");
            assert_eq!(field_text_and_selection(&tree, cx).0, full);
            keys(cx, "escape");
        }

        // Assert: Nothing was renamed.
        assert!(events.borrow().is_empty());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "x");
    }

    // Summary: A file put at the new name after the check is kept, and the field shows the
    // failure.
    #[gpui::test]
    fn a_rename_onto_a_file_that_appeared_keeps_both(cx: &mut TestAppContext) {
        // Arrange: Type a free name, then put a file there.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["a.txt"]);
        select(&tree, cx, &root.join("a.txt"));
        keys(cx, "f2");
        type_name(cx, "b");
        fs::write(root.join("b.txt"), "theirs").unwrap();

        // Act: Rename.
        tree.update(cx, |tree, cx| {
            let from = root.join("a.txt");
            assert!(!tree.try_rename(&from, &root.join("b.txt"), cx));
        });

        draw(cx);

        // Assert: Both files are as they were, and the field is still there with the failure.
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "x");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "theirs");
        assert_eq!(field_text_and_selection(&tree, cx).0, "b.txt");
        let failure = io::Error::from(io::ErrorKind::AlreadyExists);
        assert!(is_drawn(cx, format!("name-entry-error:{failure}")));
    }

    // Summary: A change of letter case only renames.
    #[gpui::test]
    fn a_change_of_case_renames(cx: &mut TestAppContext) {
        // Arrange: Start to rename `readme.md`.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["readme.md"]);
        select(&tree, cx, &root.join("readme.md"));
        keys(cx, "f2");

        // Act: Type the stem in capitals.
        type_name(cx, "README");
        keys(cx, "enter");

        // Assert: The row has the new spelling.
        assert_eq!(rows_of(&tree, cx), ["README.md"]);
        assert_eq!(selection(&tree, cx), Some(root.join("README.md")));
    }

    // Summary: The arrow keys move the caret in the field, so the extension can be changed.
    #[gpui::test]
    fn the_arrows_move_the_caret_in_the_field(cx: &mut TestAppContext) {
        // Arrange: Start to rename a file.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["a.txt", "z"]);
        select(&tree, cx, &root.join("a.txt"));
        keys(cx, "f2");

        // Act: Step right out of the selection and over the extension, and type.
        keys(cx, "right right right right right");
        type_name(cx, "1");
        keys(cx, "left left");
        type_name(cx, "2");

        // Assert: The text went where the caret was, and the selected row did not change.
        assert_eq!(field_text_and_selection(&tree, cx).0, "a.tx2t1");
        assert_eq!(selection(&tree, cx), Some(root.join("a.txt")));

        // Act: Jump to the start and type.
        keys(cx, "cmd-left");
        type_name(cx, "0");

        // Assert: It went to the start.
        assert_eq!(field_text_and_selection(&tree, cx).0, "0a.tx2t1");
    }

    // Summary: Escape leaves the name as it was and gives the focus back to the tree.
    #[gpui::test]
    fn escape_cancels_a_rename(cx: &mut TestAppContext) {
        // Arrange: Type a new name.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["a.txt"]);
        let events = renamed(&tree, cx);
        select(&tree, cx, &root.join("a.txt"));
        keys(cx, "f2");
        type_name(cx, "b");

        // Act: Press Escape.
        keys(cx, "escape");

        // Assert: The row is back, and the tree has the focus.
        assert_eq!(rows_of(&tree, cx), ["a.txt"]);
        assert!(tree_has_focus(&tree, cx));
        assert!(root.join("a.txt").is_file());
        assert!(events.borrow().is_empty());
    }

    // Summary: Losing the focus renames with a valid name and gives up on an invalid one.
    #[gpui::test]
    fn losing_the_focus_renames_only_to_a_valid_name(cx: &mut TestAppContext) {
        for (name, expected) in [("c", ["c.txt", "b.txt"]), ("b", ["a.txt", "b.txt"])] {
            // Arrange: Type a name in the field.
            let (_dir, root, tree, cx) = open_focused_tree(cx, &["a.txt", "b.txt"]);
            select(&tree, cx, &root.join("a.txt"));
            keys(cx, "f2");
            type_name(cx, name);

            // Act: Move the focus elsewhere.
            cx.update(|window, cx| {
                let other = cx.focus_handle();
                window.focus(&other, cx);
            });
            draw(cx);

            // Assert: Only a usable name renamed, and the field is gone.
            let mut rows = rows_of(&tree, cx);
            rows.sort();
            let mut expected = expected.to_vec();
            expected.sort();
            assert_eq!(rows, expected, "{name}");
            assert_eq!(name_entry_state(&tree, cx), None);
        }
    }

    // Summary: A right click on a row under the folder being renamed renames it first, and the
    // menu targets the row at its new place.
    #[gpui::test]
    fn a_right_click_while_renaming_targets_the_moved_row(cx: &mut TestAppContext) {
        // Arrange: Type a new name for an open folder.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/x.txt"]);
        expand(&tree, cx, &root.join("d"));
        select(&tree, cx, &root.join("d"));
        keys(cx, "f2");
        type_name(cx, "m");

        // Act: Right click the file under it and copy its path.
        right_click(cx, row_position(1));
        choose(cx, "file-tree-menu-copy-path");

        // Assert: The folder is renamed, and the path is the new one.
        assert_eq!(rows_of(&tree, cx), ["m/", "  x.txt"]);
        assert_eq!(
            clipboard_text(cx),
            Some(root.join("m/x.txt").to_string_lossy().into_owned())
        );
    }

    // Summary: The field of a rename scrolled out of sight still takes the keys.
    #[gpui::test]
    fn the_rename_field_scrolled_out_of_sight_keeps_its_keys(cx: &mut TestAppContext) {
        // Arrange: Rename the first of many files, then scroll far down.
        let files: Vec<String> = (0..100).map(|index| format!("f{index:03}.txt")).collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let (_dir, root, tree, cx) = open_focused_tree(cx, &files);
        select(&tree, cx, &root.join("f000.txt"));
        keys(cx, "f2");
        tree.update(cx, |tree, cx| {
            tree.scroll.scroll_to_item(99, ScrollStrategy::Bottom);
            cx.notify();
        });
        draw(cx);

        // Act: Type and press Enter.
        type_name(cx, "g");
        keys(cx, "enter");

        // Assert: The file is renamed.
        assert!(root.join("g.txt").is_file());
    }

    // Summary: A click on a row under the folder being renamed renames it and opens that file.
    #[gpui::test]
    fn a_click_under_the_renamed_folder_opens_the_file(cx: &mut TestAppContext) {
        for redraw_during_click in [false, true] {
            // Arrange: Type a new name for an open folder.
            let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/x.txt"]);
            let opened = opened_files(&tree, cx);
            expand(&tree, cx, &root.join("d"));
            select(&tree, cx, &root.join("d"));
            keys(cx, "f2");
            type_name(cx, "m");

            // Act: Click the file under it.
            cx.simulate_mouse_down(row_position(1), MouseButton::Left, Modifiers::default());
            if redraw_during_click {
                draw(cx);
            }
            cx.simulate_mouse_up(row_position(1), MouseButton::Left, Modifiers::default());
            draw(cx);

            // Assert: The folder is renamed and the file is opened at its new place.
            assert_eq!(rows_of(&tree, cx), ["m/", "  x.txt"]);
            assert_eq!(
                *opened.borrow(),
                [(root.join("m/x.txt"), true)],
                "{redraw_during_click}"
            );
        }
    }

    // Summary: Losing the focus during a conversion gives the field up without renaming or
    // creating.
    #[gpui::test]
    fn losing_the_focus_during_a_conversion_gives_up(cx: &mut TestAppContext) {
        for key in ["f2", "cmd-n"] {
            // Arrange: Start a conversion in the field.
            let (_dir, root, tree, cx) = open_focused_tree(cx, &["report.txt"]);
            select(&tree, cx, &root.join("report.txt"));
            keys(cx, key);
            if key == "cmd-n" {
                type_name(cx, "memo");
            }
            let input = tree.read_with(cx, |tree, _| {
                tree.name_entry.as_ref().unwrap().input.clone()
            });
            cx.update(|window, cx| {
                let mut handler = TextInputHandler { input };
                handler.replace_and_mark_text_in_range(None, "ほ", None, window, cx);
            });
            draw(cx);

            // Act: Move the focus elsewhere.
            cx.update(|window, cx| {
                let other = cx.focus_handle();
                window.focus(&other, cx);
            });
            draw(cx);

            // Assert: The field is gone and the folder is as it was.
            assert_eq!(name_entry_state(&tree, cx), None, "{key}");
            assert_eq!(rows_of(&tree, cx), ["report.txt"], "{key}");
            assert!(root.join("report.txt").is_file(), "{key}");
        }
    }

    // Summary: A folder still being read when its parent is renamed is read at its new place, and
    // nothing is kept for the old place.
    #[gpui::test]
    fn a_folder_still_loading_is_read_at_its_new_place(cx: &mut TestAppContext) {
        // Arrange: Start to rename `d`, which holds a folder that has not been read.
        let (_dir, root, tree, cx) = open_focused_tree(cx, &["d/e/x.txt"]);
        expand(&tree, cx, &root.join("d"));
        select(&tree, cx, &root.join("d"));
        keys(cx, "f2");
        type_name(cx, "m");

        // Act: Open the inner folder, rename before its read is applied, and apply a read of the
        // old place.
        cx.update(|window, cx| {
            tree.update(cx, |tree, cx| {
                let index = tree
                    .rows
                    .iter()
                    .position(|row| row.path == root.join("d/e"))
                    .unwrap();
                tree.set_expanded(index, true, cx);
                let targets = vec![(root.join("d/e"), false)];
                let stamp = tree.stamp_read(&targets);
                let reads = read_dirs(&root, targets);
                tree.submit_name_entry(window, cx);
                tree.finish_read(stamp, reads, cx);
            })
        });
        draw(cx);

        // Assert: The inner folder shows its file, and nothing is kept under the old name.
        wait_for_rows(cx, &tree, &["m/", "  e/", "    x.txt"]);
        tree.read_with(cx, |tree, _| {
            let old = root.join("d");
            assert!(tree.dirs.keys().all(|dir| !dir.starts_with(&old)));
            assert!(tree.stamps.keys().all(|dir| !dir.starts_with(&old)));
        });
    }

    fn open_tree_with_git<'a>(
        cx: &'a mut TestAppContext,
        root: &Path,
        git: git::Git,
    ) -> (Entity<FileTree>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::test_support::install_defaults(cx);
            cx.set_global(GitCommand(git));
        });
        let root = root.to_path_buf();
        let (tree, cx) = cx.add_window_view(|_, cx| FileTree::new(root, cx));
        assert_eventually_in(&tree, cx, "the tree was not read", |tree| {
            matches!(tree.dirs.get(&tree.root), Some(DirState::Loaded(_)))
                && !tree.git_refresh.running
        });
        (tree, cx)
    }

    fn assert_label_color(cx: &mut VisualTestContext, name: &str, color: Color) {
        draw(cx);
        assert!(
            is_drawn(cx, format!("tree-label:{name}:{:06x}", color.hex())),
            "{name} is not drawn in {:06x}",
            color.hex()
        );
    }

    // Summary: Each row name is drawn in the color of its git status, and ignored and unchanged
    // files keep their colors.
    #[gpui::test]
    fn row_names_are_colored_by_git_status(cx: &mut TestAppContext) {
        // Arrange: Make a repository with a conflict, a change, an added file, an untracked file, a
        // deletion from the index, and an ignored file.
        let repo = TestRepo::new();
        repo.write(".gitignore", "ignored.txt\n");
        for name in ["clean.txt", "modified.txt", "removed.txt", "conflict.txt"] {
            repo.write(name, "base\n");
        }
        repo.commit_all();
        repo.run(&["checkout", "-q", "-b", "other"]);
        repo.write("conflict.txt", "other\n");
        repo.commit_all();
        repo.run(&["checkout", "-q", "main"]);
        repo.write("conflict.txt", "main\n");
        repo.commit_all();
        repo.run_failing(&["merge", "-q", "other"]);
        repo.write("modified.txt", "changed\n");
        repo.write("added.txt", "x\n");
        repo.run(&["add", "added.txt"]);
        repo.run(&["rm", "-q", "--cached", "removed.txt"]);
        repo.write("untracked.txt", "x\n");
        repo.write("ignored.txt", "x\n");

        // Act: Open the tree.
        let (_tree, cx) = open_tree_with_git(cx, repo.root(), repo.git());

        // Assert: Each name has its color.
        let theme = Theme::DUSK;
        for (name, color) in [
            ("added.txt", theme.git.created),
            ("untracked.txt", theme.git.created),
            ("modified.txt", theme.git.modified),
            ("removed.txt", theme.git.deleted),
            ("conflict.txt", theme.git.conflict),
            ("clean.txt", theme.text.primary),
            ("ignored.txt", theme.text.faint),
        ] {
            assert_label_color(cx, name, color);
        }
    }

    // Summary: `label_color` gives an ignored file the faint color even with a git status.
    #[test]
    fn ignored_wins_over_the_git_status() {
        // Arrange: Use the default theme.
        let theme = Theme::DUSK;

        // Act: Ask for the color of an ignored and modified file.
        let color = label_color(&theme, &RowKind::File, true, Some(GitStatus::Modified));

        // Assert: It is faint.
        assert_eq!(color, theme.text.faint);
    }

    // Summary: `label_color` gives an unreadable row the error color even with a git status.
    #[test]
    fn unreadable_wins_over_the_git_status() {
        // Arrange: Use the default theme.
        let theme = Theme::DUSK;

        // Act: Ask for the color of an unreadable row with a modified status.
        let color = label_color(
            &theme,
            &RowKind::Unreadable,
            false,
            Some(GitStatus::Modified),
        );

        // Assert: It is the error color.
        assert_eq!(color, theme.status.error);
    }

    // Summary: A read with the same result as the one before does not notify.
    #[gpui::test]
    fn an_unchanged_status_does_not_notify(cx: &mut TestAppContext) {
        // Arrange: Open a folder where git reports a change, and count the notifications.
        let (_dir, root) = project(&[("a.txt", "x"), (".git/HEAD", "")]);
        let fake = FakeGit::new();
        fake.set_status(" M a.txt\0");
        let (tree, cx) = open_tree_with_git(cx, &root, fake.git());
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = count.clone();
        let _subscription =
            cx.update(|_, cx| cx.observe(&tree, move |_, _| counted.set(counted.get() + 1)));
        let before = fake.runs();

        // Act: Read again.
        tree.update(cx, |tree, cx| tree.refresh_git_status(cx));
        assert_eventually_in(&tree, cx, "the status was not read", |tree| {
            !tree.git_refresh.running
        });

        // Assert: git ran and nothing was notified.
        assert_eq!(fake.runs() - before, 1);
        assert_eq!(count.get(), 0);
    }

    // Summary: A closed folder is drawn in the strongest status of the files below it, including a
    // deleted file that has no row.
    #[gpui::test]
    fn closed_folders_are_colored_by_their_contents(cx: &mut TestAppContext) {
        // Arrange: Change a deep file in `deep/`, create `deep/a/new.txt`, and delete the only
        // changed file of `gone/`.
        let repo = TestRepo::new();
        for name in ["deep/a/b/f.txt", "gone/kept.txt", "gone/removed.txt"] {
            repo.write(name, "base\n");
        }
        repo.commit_all();
        repo.write("deep/a/b/f.txt", "changed\n");
        repo.write("deep/a/new.txt", "x\n");
        fs::remove_file(repo.root().join("gone/removed.txt")).unwrap();

        // Act: Open the tree.
        let (_tree, cx) = open_tree_with_git(cx, repo.root(), repo.git());

        // Assert: The folders have the modified and the deleted colors.
        assert_label_color(cx, "deep", Theme::DUSK.git.modified);
        assert_label_color(cx, "gone", Theme::DUSK.git.deleted);
    }

    // Summary: A change inside `.git` reads the status again, and a change in git's objects alone
    // does not.
    #[gpui::test]
    fn changes_in_the_git_folder_read_the_status_again(cx: &mut TestAppContext) {
        // Arrange: Open a repository with an untracked file, then commit it.
        let repo = TestRepo::new();
        repo.write("a.txt", "x\n");
        let (tree, cx) = open_tree_with_git(cx, repo.root(), repo.git());
        assert_label_color(cx, "a.txt", Theme::DUSK.git.created);
        repo.commit_all();

        // Act: Pass a path under `.git/objects`.
        refresh(&tree, cx, &[repo.root().join(".git/objects/ab")]);

        // Assert: No run is scheduled.
        assert!(!tree.read_with(cx, |tree, _| tree.git_refresh.running));

        // Act: Pass the path of the index.
        refresh(&tree, cx, &[repo.root().join(".git/index")]);
        assert_eventually_in(&tree, cx, "the status was not read again", |tree| {
            !tree.git_refresh.running
        });

        // Assert: The name has the plain color.
        assert_label_color(cx, "a.txt", Theme::DUSK.text.primary);
    }

    // Summary: A file, the index, `HEAD` and the refs may change the status, while git's objects,
    // logs and file system monitor, and paths outside the root, do not.
    #[test]
    fn only_some_paths_may_change_the_git_status() {
        for (path, expected) in [
            ("/r/a.txt", true),
            ("/r/.git/index", true),
            ("/r/.git/HEAD", true),
            ("/r/.git/refs/heads/main", true),
            ("/r/.git/objects/ab/cd", false),
            ("/r/.git/logs/HEAD", false),
            ("/r/.git/fsmonitor--daemon/cookies/1", false),
            ("/elsewhere/a.txt", false),
        ] {
            // Act: Ask about the path under the root `/r`.
            let may_change = may_change_git_status(Path::new("/r"), Path::new(path));

            // Assert: It matches the case.
            assert_eq!(may_change, expected, "{path}");
        }
    }

    // Summary: Requests during a run make exactly one more run after it.
    #[test]
    fn requests_during_a_run_make_one_more_run() {
        // Arrange: Start a run.
        let mut schedule = RefreshSchedule::default();
        let mut runs = usize::from(schedule.request_starts_run());

        // Act: Request three times during it, then finish runs until none follows.
        for _ in 0..3 {
            runs += usize::from(schedule.request_starts_run());
        }
        while schedule.finish_starts_next() {
            runs += 1;
        }

        // Assert: There were two runs.
        assert_eq!(runs, 2);
    }

    // Summary: The tree runs git once more after a run with requests, and shows the latest result.
    #[gpui::test]
    fn the_tree_coalesces_status_reads(cx: &mut TestAppContext) {
        // Arrange: Open a folder with a git whose output changes after its next run.
        let (_dir, root) = project(&[("a.txt", "x"), (".git/HEAD", "")]);
        let fake = FakeGit::new();
        let (tree, cx) = open_tree_with_git(cx, &root, fake.git());
        fake.set_status("?? a.txt\0");
        fake.set_status_after_next_run(" M a.txt\0");
        let before = fake.runs();

        // Act: Ask for three reads before the first one can finish.
        tree.update(cx, |tree, cx| {
            for _ in 0..3 {
                tree.refresh_git_status(cx);
            }
        });
        assert_eventually_in(&tree, cx, "the status was not read", |tree| {
            !tree.git_refresh.running
        });

        // Assert: git ran twice and the name has the color of the second output.
        assert_eq!(fake.runs() - before, 2);
        assert_label_color(cx, "a.txt", Theme::DUSK.git.modified);
    }

    // Summary: When git fails, the colors of the last successful read stay.
    #[gpui::test]
    fn a_failed_read_keeps_the_colors(cx: &mut TestAppContext) {
        // Arrange: Open a folder where git reports a change, then make git fail.
        let (_dir, root) = project(&[("a.txt", "x"), (".git/HEAD", "")]);
        let fake = FakeGit::new();
        fake.set_status(" M a.txt\0");
        let (tree, cx) = open_tree_with_git(cx, &root, fake.git());
        fake.fail_status();
        let before = fake.runs();

        // Act: Read again.
        tree.update(cx, |tree, cx| tree.refresh_all(cx));
        assert_eventually_in(&tree, cx, "the status was not read", |tree| {
            !tree.git_refresh.running
        });

        // Assert: git ran and the name keeps its color.
        assert_eq!(fake.runs() - before, 1);
        assert_label_color(cx, "a.txt", Theme::DUSK.git.modified);
    }

    // Summary: When the folder is no longer in a repository, the colors are gone.
    #[gpui::test]
    fn leaving_the_repository_clears_the_colors(cx: &mut TestAppContext) {
        // Arrange: Open a folder where git reports a change, then remove its `.git`.
        let (_dir, root) = project(&[("a.txt", "x"), (".git/HEAD", "")]);
        let fake = FakeGit::new();
        fake.set_status(" M a.txt\0");
        let (tree, cx) = open_tree_with_git(cx, &root, fake.git());
        assert_label_color(cx, "a.txt", Theme::DUSK.git.modified);
        fs::remove_dir_all(root.join(".git")).unwrap();

        // Act: Read again.
        tree.update(cx, |tree, cx| tree.refresh_git_status(cx));
        assert_eventually_in(&tree, cx, "the status was not read", |tree| {
            !tree.git_refresh.running
        });

        // Assert: The name has the plain color.
        assert_label_color(cx, "a.txt", Theme::DUSK.text.primary);
    }
}
