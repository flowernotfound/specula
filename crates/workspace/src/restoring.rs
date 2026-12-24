//! Saving the layout of a window and building a window from a saved layout.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use file_view::SavedPosition;
use gpui::{App, Context, Window};
use highlight::Language;

use crate::pane_tree::{Axis, Node, PaneId, PaneTree, Rect, Split};
use crate::panes::{Pane, Panes, next_pane_id};
use crate::tabs::{
    Showing, Tab, TabContent, new_file_tab, new_side_preview_tab, start_tab_or_failure,
};
use crate::watching::{Watch, watched_by_folder};
use crate::{DIVIDER_PX, Workspace, terminal_area};

const SUM_TOLERANCE: f32 = 1e-4;
const MIN_SHARE: f32 = 0.01;

/// What a restored window holds, before any terminal is started.
pub(super) struct Plan {
    root: Node,
    leaves: Vec<LeafPlan>,
    focused: PaneId,
}

struct LeafPlan {
    id: PaneId,
    /// Empty for a window that has to start with one default terminal.
    tabs: Vec<TabPlan>,
    active: usize,
}

#[derive(Debug, PartialEq)]
enum TabPlan {
    Terminal { cwd: PathBuf },
    File(restore::FileTab),
    SidePreview { path: PathBuf },
}

impl Plan {
    /// Drops the tabs of files that are gone, the side previews of files that have no tab left, and
    /// the panes without tabs, and repairs values a file can get wrong. When no pane stays, the
    /// plan is one pane that starts one default terminal.
    pub(super) fn of(window: &restore::Window) -> Plan {
        let mut leaves = Vec::new();
        let mut counted = 0;
        let mut focused = None;
        let mut files = HashSet::new();
        existing_files(&window.root, &mut files);
        let root = plan_node(
            &window.root,
            &files,
            window.focused,
            &mut counted,
            &mut leaves,
            &mut focused,
        );
        match root {
            Some(root) => {
                let focused = focused.unwrap_or(leaves[0].id);
                Plan {
                    root,
                    leaves,
                    focused,
                }
            }
            None => {
                let id = next_pane_id();
                Plan {
                    root: Node::Leaf(id),
                    leaves: vec![LeafPlan {
                        id,
                        tabs: Vec::new(),
                        active: 0,
                    }],
                    focused: id,
                }
            }
        }
    }

    /// Starts the terminals and opens the files. `folder` is where a terminal starts when its saved
    /// directory is gone (or when there is none).
    pub(super) fn start(
        self,
        folder: Option<&Path>,
        folder_watch: Option<&Watch>,
        area: Rect,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Panes {
        let tree = PaneTree::from_root(self.root);
        let layout = tree.layout(area, DIVIDER_PX);
        // The first file tab of each path, from the left pane and the front tab.
        let mut sources = HashMap::new();
        let mut leaves = Vec::new();
        for leaf in self.leaves {
            let size = layout
                .pane(leaf.id)
                .map_or((1.0, 1.0), |rect| terminal_area(&rect));
            let mut tabs = Vec::new();
            if leaf.tabs.is_empty() {
                tabs.push(Ok(start_tab_or_failure(folder, size, window, cx)));
            }
            for planned in leaf.tabs {
                tabs.push(match planned {
                    TabPlan::Terminal { cwd } => {
                        let dir = if cwd.is_dir() {
                            Some(cwd.as_path())
                        } else {
                            folder
                        };
                        Ok(start_tab_or_failure(dir, size, window, cx))
                    }
                    TabPlan::File(saved) => {
                        let needs_own_watch = !watched_by_folder(folder, folder_watch, &saved.path);
                        let tab = restored_file_tab(&saved, needs_own_watch, window, cx);
                        if let Some(file) = tab.file() {
                            sources
                                .entry(saved.path)
                                .or_insert_with(|| (tab.id, file.clone()));
                        }
                        Ok(tab)
                    }
                    TabPlan::SidePreview { path } => Err(path),
                });
            }
            leaves.push((leaf.id, tabs, leaf.active));
        }
        let mut panes = HashMap::new();
        for (id, tabs, active) in leaves {
            let tabs = tabs
                .into_iter()
                .map(|tab| {
                    tab.unwrap_or_else(|path| {
                        let (source_tab, file) = &sources[&path];
                        new_side_preview_tab(*source_tab, file, window, cx)
                    })
                })
                .collect();
            panes.insert(id, Pane { tabs, active });
        }
        Panes::restored(tree, panes, self.focused)
    }
}

fn restored_file_tab(
    saved: &restore::FileTab,
    needs_own_watch: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Tab {
    let mut tab = new_file_tab(
        saved.path.clone(),
        saved.preview,
        needs_own_watch,
        window,
        cx,
    );
    if let Some(file) = tab.file() {
        let position = SavedPosition {
            line: saved.cursor.line,
            byte: saved.cursor.byte,
            top_line: saved.top_line,
        };
        file.update(cx, |file, _| file.restore_position(position));
    }
    if let Some(markdown) = tab.markdown.as_mut() {
        if saved.showing == Some(restore::Showing::Source) {
            markdown.showing = Showing::Source;
        }
        if let Some(line) = saved.preview_top_line {
            markdown
                .view
                .update(cx, |view, cx| view.sync_to_top_line(line, cx));
        }
    }
    tab
}

fn existing_files<'a>(node: &'a restore::Node, files: &mut HashSet<&'a Path>) {
    match node {
        restore::Node::Pane(pane) => {
            files.extend(pane.tabs.iter().filter_map(|tab| match tab {
                restore::Tab::File(file) if file.path.is_file() => Some(file.path.as_path()),
                _ => None,
            }));
        }
        restore::Node::Split(split) => {
            for child in &split.children {
                existing_files(child, files);
            }
        }
    }
}

fn plan_tab(tab: &restore::Tab, files: &HashSet<&Path>) -> Option<TabPlan> {
    match tab {
        restore::Tab::Terminal { cwd } => Some(TabPlan::Terminal { cwd: cwd.clone() }),
        restore::Tab::File(file) => files
            .contains(file.path.as_path())
            .then(|| TabPlan::File(file.clone())),
        restore::Tab::SidePreview { path } => (files.contains(path.as_path())
            && Language::from_path(path) == Some(Language::Markdown))
        .then(|| TabPlan::SidePreview { path: path.clone() }),
    }
}

fn plan_node(
    node: &restore::Node,
    files: &HashSet<&Path>,
    focused_index: usize,
    counted: &mut usize,
    leaves: &mut Vec<LeafPlan>,
    focused: &mut Option<PaneId>,
) -> Option<Node> {
    match node {
        restore::Node::Pane(pane) => {
            let index = *counted;
            *counted += 1;
            let selected = pane.active.min(pane.tabs.len().saturating_sub(1));
            let mut tabs = Vec::new();
            let mut active = 0;
            for (position, tab) in pane.tabs.iter().enumerate() {
                if let Some(tab) = plan_tab(tab, files) {
                    // The selected tab, or else the nearest one before it that stays.
                    if position <= selected {
                        active = tabs.len();
                    }
                    tabs.push(tab);
                }
            }
            if tabs.is_empty() {
                return None;
            }
            let id = next_pane_id();
            if index == focused_index {
                *focused = Some(id);
            }
            leaves.push(LeafPlan { id, tabs, active });
            Some(Node::Leaf(id))
        }
        restore::Node::Split(split) => {
            let (ratios, as_saved) = sane_ratios(&split.ratios, split.children.len());
            let mut children = Vec::new();
            let mut kept = Vec::new();
            for (child, ratio) in split.children.iter().zip(ratios) {
                if let Some(child) =
                    plan_node(child, files, focused_index, counted, leaves, focused)
                {
                    children.push(child);
                    kept.push(ratio);
                }
            }
            if children.is_empty() {
                return None;
            }
            let total: f32 = kept.iter().sum();
            let scale = if as_saved && (total - 1.0).abs() < SUM_TOLERANCE {
                1.0
            } else {
                total
            };
            Some(Node::Split(Split {
                axis: match split.axis {
                    restore::Axis::Horizontal => Axis::Horizontal,
                    restore::Axis::Vertical => Axis::Vertical,
                },
                ratios: kept.into_iter().map(|ratio| ratio / scale).collect(),
                children,
            }))
        }
    }
}

fn sane_ratios(ratios: &[f32], children: usize) -> (Vec<f32>, bool) {
    let total: f32 = ratios.iter().sum();
    let usable = ratios.len() == children
        && ratios
            .iter()
            .all(|ratio| *ratio > 0.0 && ratio / total >= MIN_SHARE);
    if usable {
        (ratios.to_vec(), true)
    } else {
        (vec![1.0; children], false)
    }
}

impl Workspace {
    /// The layout to save, with the directory each shell is in now and the position of each file.
    /// Tabs of terminals that failed to start are left out, and so are panes with no tab left.
    pub fn snapshot(&self, cx: &mut App) -> restore::Window {
        let mut counted = 0;
        let mut focused = None;
        let root = self.snapshot_node(self.panes.tree().root(), &mut counted, &mut focused, cx);
        restore::Window {
            folder: self.folder.clone(),
            root: root.unwrap_or(restore::Node::Pane(restore::Pane {
                tabs: Vec::new(),
                active: 0,
            })),
            focused: focused.unwrap_or(0),
        }
    }

    fn saved_tab(&self, tab: &Tab, cx: &mut App) -> Option<restore::Tab> {
        match &tab.content {
            TabContent::Terminal(terminal) => {
                let cwd = terminal.update(cx, |terminal, cx| terminal.current_dir(cx));
                Some(restore::Tab::Terminal { cwd })
            }
            TabContent::File(file) => {
                let file = file.read(cx);
                let position = file.saved_position();
                Some(restore::Tab::File(restore::FileTab {
                    path: file.path().to_path_buf(),
                    preview: tab.preview,
                    showing: tab
                        .markdown
                        .as_ref()
                        .map(|markdown| match markdown.showing {
                            Showing::Preview => restore::Showing::Preview,
                            Showing::Source => restore::Showing::Source,
                        }),
                    cursor: restore::Cursor {
                        line: position.line,
                        byte: position.byte,
                    },
                    top_line: position.top_line,
                    preview_top_line: tab
                        .markdown
                        .as_ref()
                        .and_then(|markdown| markdown.view.read(cx).line_to_save()),
                }))
            }
            TabContent::SidePreview(side) => {
                let (pane, index) = self.locate_tab(side.source_tab)?;
                let path = self.panes[pane].tabs[index].file()?.read(cx).path();
                Some(restore::Tab::SidePreview {
                    path: path.to_path_buf(),
                })
            }
            TabContent::Failed(_) => None,
        }
    }

    fn snapshot_node(
        &self,
        node: &Node,
        counted: &mut usize,
        focused: &mut Option<usize>,
        cx: &mut App,
    ) -> Option<restore::Node> {
        match node {
            Node::Leaf(id) => {
                let pane = self.panes.get(*id)?;
                let mut tabs = Vec::new();
                let mut active = None;
                for (index, tab) in pane.tabs.iter().enumerate() {
                    if index == pane.active {
                        active = Some(tabs.len());
                    }
                    tabs.extend(self.saved_tab(tab, cx));
                }
                if tabs.is_empty() {
                    return None;
                }
                if *id == self.panes.focused() {
                    *focused = Some(*counted);
                }
                *counted += 1;
                Some(restore::Node::Pane(restore::Pane {
                    active: active.unwrap_or(0).min(tabs.len() - 1),
                    tabs,
                }))
            }
            Node::Split(split) => {
                let mut children = Vec::new();
                let mut ratios = Vec::new();
                for (child, ratio) in split.children.iter().zip(&split.ratios) {
                    if let Some(child) = self.snapshot_node(child, counted, focused, cx) {
                        children.push(child);
                        ratios.push(*ratio);
                    }
                }
                if children.len() <= 1 {
                    return children.pop();
                }
                if children.len() < split.children.len() {
                    let total: f32 = ratios.iter().sum();
                    ratios.iter_mut().for_each(|ratio| *ratio /= total);
                }
                Some(restore::Node::Split(restore::Split {
                    axis: match split.axis {
                        Axis::Horizontal => restore::Axis::Horizontal,
                        Axis::Vertical => restore::Axis::Vertical,
                    },
                    ratios,
                    children,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::tabs::{StartFailure, StartFailureKind};
    use crate::test_support::*;

    fn pane(cwds: &[&str], active: usize) -> restore::Node {
        restore::Node::Pane(restore::Pane {
            tabs: cwds
                .iter()
                .map(|cwd| restore::Tab::Terminal { cwd: (*cwd).into() })
                .collect(),
            active,
        })
    }

    fn split(ratios: &[f32], children: Vec<restore::Node>) -> restore::Node {
        restore::Node::Split(restore::Split {
            axis: restore::Axis::Horizontal,
            ratios: ratios.to_vec(),
            children,
        })
    }

    fn window(root: restore::Node, focused: usize) -> restore::Window {
        restore::Window {
            folder: None,
            root,
            focused,
        }
    }

    fn planned_terminal(cwd: &str) -> TabPlan {
        TabPlan::Terminal { cwd: cwd.into() }
    }

    fn file_tab(path: &Path) -> restore::FileTab {
        restore::FileTab {
            path: path.to_path_buf(),
            preview: false,
            showing: None,
            cursor: restore::Cursor::default(),
            top_line: 0.0,
            preview_top_line: None,
        }
    }

    fn tabs(tabs: Vec<restore::Tab>, active: usize) -> restore::Node {
        restore::Node::Pane(restore::Pane { tabs, active })
    }

    fn close(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-6
    }

    // Summary: A pane without tabs is left out of the plan, the shares of the others are scaled to
    // add up to 1, and the focused number still points at the same pane.
    #[test]
    fn plan_drops_empty_panes_and_scales_the_shares() {
        // Arrange: Three panes where the first has no tabs, and the third is focused.
        let saved = window(
            split(
                &[0.2, 0.3, 0.5],
                vec![pane(&[], 0), pane(&["/a"], 0), pane(&["/b"], 0)],
            ),
            2,
        );

        // Act: Plan the window.
        let plan = Plan::of(&saved);

        // Assert: Two panes remain with shares 3/8 and 5/8, and the focus is on the one with `/b`.
        let Node::Split(split) = &plan.root else {
            panic!("not split: {:?}", plan.root);
        };
        assert!(close(split.ratios[0], 0.375) && close(split.ratios[1], 0.625));
        assert_eq!(plan.leaves.len(), 2);
        assert_eq!(plan.leaves[0].tabs, vec![planned_terminal("/a")]);
        assert_eq!(plan.leaves[1].tabs, vec![planned_terminal("/b")]);
        assert_eq!(plan.focused, plan.leaves[1].id);
    }

    // Summary: Shares that cannot be used become equal, a split with one pane left is that pane, and
    // a selected tab out of range is the last tab.
    #[test]
    fn plan_repairs_what_a_file_can_get_wrong() {
        // Arrange: A split with the wrong number of shares, whose second child is a split that
        // keeps one pane, with a selected tab out of range.
        let saved = window(
            split(
                &[1.0],
                vec![
                    pane(&["/a"], 0),
                    restore::Node::Split(restore::Split {
                        axis: restore::Axis::Vertical,
                        ratios: vec![0.5, 0.5],
                        children: vec![pane(&[], 0), pane(&["/b", "/c"], 9)],
                    }),
                ],
            ),
            7,
        );

        // Act: Plan the window, and build the tree of the plan.
        let plan = Plan::of(&saved);
        let tree = PaneTree::from_root(plan.root);

        // Assert: Two panes share the space equally, the second selects its last tab, and a
        // focused number out of range leaves the focus on the first pane.
        let Node::Split(split) = tree.root() else {
            panic!("not split: {:?}", tree.root());
        };
        assert_eq!(
            split.children,
            vec![Node::Leaf(plan.leaves[0].id), Node::Leaf(plan.leaves[1].id)]
        );
        assert!(close(split.ratios[0], 0.5) && close(split.ratios[1], 0.5));
        assert_eq!(plan.leaves[1].active, 1);
        assert_eq!(plan.focused, plan.leaves[0].id);
    }

    // Summary: Shares that would leave a pane under 0.01 of the split, or whose sum overflows,
    // become equal shares.
    #[test]
    fn plan_replaces_shares_that_would_hide_a_pane() {
        for ratios in [[0.001, 0.999], [1e-30, 1.0], [1.0, 1e30], [3e38, 3e38]] {
            // Arrange: Two panes with those shares.
            let saved = window(split(&ratios, vec![pane(&["/a"], 0), pane(&["/b"], 0)]), 0);

            // Act: Plan the window.
            let plan = Plan::of(&saved);

            // Assert: Both panes have half.
            let Node::Split(split) = &plan.root else {
                panic!("not split: {:?}", plan.root);
            };
            assert_eq!(split.ratios, vec![0.5, 0.5], "{ratios:?}");
        }
    }

    // Summary: A narrow share that still shows its pane is kept.
    #[test]
    fn plan_keeps_a_narrow_share() {
        // Arrange: Two panes, the first with 0.04 of the split.
        let saved = window(
            split(&[0.04, 0.96], vec![pane(&["/a"], 0), pane(&["/b"], 0)]),
            0,
        );

        // Act: Plan the window.
        let plan = Plan::of(&saved);

        // Assert: The shares are as saved.
        let Node::Split(split) = &plan.root else {
            panic!("not split: {:?}", plan.root);
        };
        assert_eq!(split.ratios, vec![0.04, 0.96]);
    }

    // Summary: A window with no pane that has a tab is planned as one pane that starts the default
    // terminal.
    #[test]
    fn plan_of_a_window_without_tabs_is_one_default_pane() {
        // Arrange: A split of two panes without tabs.
        let saved = window(split(&[0.5, 0.5], vec![pane(&[], 0), pane(&[], 0)]), 0);

        // Act: Plan the window.
        let plan = Plan::of(&saved);

        // Assert: One leaf without saved directories.
        assert!(matches!(plan.root, Node::Leaf(id) if id == plan.leaves[0].id));
        assert_eq!(plan.leaves.len(), 1);
        assert!(plan.leaves[0].tabs.is_empty());
        assert_eq!(plan.focused, plan.leaves[0].id);
    }

    // Summary: A file tab whose file is gone is left out, a pane left without tabs is left out with
    // the shares of the others scaled, and a selected tab that is gone gives the selection to the
    // nearest tab before it that stays.
    #[test]
    fn plan_drops_the_tabs_of_missing_files() {
        // Arrange: A pane with only a missing file, a pane whose selected third tab is missing
        // between files that exist, and a pane whose selected first tab is missing.
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("c"),
        );
        for path in [&a, &b, &c] {
            std::fs::write(path, "").unwrap();
        }
        let gone = dir.path().join("gone");
        let file = |path: &Path| restore::Tab::File(file_tab(path));
        let saved = window(
            split(
                &[0.2, 0.3, 0.5],
                vec![
                    tabs(vec![file(&gone)], 0),
                    tabs(vec![file(&a), file(&b), file(&gone), file(&c)], 2),
                    tabs(vec![file(&gone), file(&c)], 0),
                ],
            ),
            1,
        );

        // Act: Plan the window.
        let plan = Plan::of(&saved);

        // Assert: Two panes with shares 3/8 and 5/8, the selections on `b` and on `c`, and the
        // focus on the first of the two.
        let Node::Split(split) = &plan.root else {
            panic!("not split: {:?}", plan.root);
        };
        assert!(close(split.ratios[0], 0.375) && close(split.ratios[1], 0.625));
        let planned = |path: &Path| TabPlan::File(file_tab(path));
        assert_eq!(
            plan.leaves[0].tabs,
            vec![planned(&a), planned(&b), planned(&c)]
        );
        assert_eq!(plan.leaves[0].active, 1);
        assert_eq!(plan.leaves[1].tabs, vec![planned(&c)]);
        assert_eq!(plan.leaves[1].active, 0);
        assert_eq!(plan.focused, plan.leaves[0].id);
    }

    // Summary: A side preview stays only when the window keeps a file tab of its Markdown file.
    #[test]
    fn plan_drops_side_previews_without_a_file_tab() {
        // Arrange: Previews of a Markdown file with a tab in another pane, of an existing file
        // without a tab, of a missing file that has a tab, and of a file that is not Markdown.
        let dir = tempfile::tempdir().unwrap();
        let (open, closed, code) = (
            dir.path().join("open.md"),
            dir.path().join("closed.md"),
            dir.path().join("code.rs"),
        );
        for path in [&open, &closed, &code] {
            std::fs::write(path, "").unwrap();
        }
        let gone = dir.path().join("gone.md");
        let preview = |path: &Path| restore::Tab::SidePreview { path: path.into() };
        let saved = window(
            split(
                &[0.5, 0.5],
                vec![
                    tabs(
                        vec![
                            preview(&open),
                            preview(&closed),
                            preview(&gone),
                            preview(&code),
                        ],
                        0,
                    ),
                    tabs(
                        vec![
                            restore::Tab::File(file_tab(&open)),
                            restore::Tab::File(file_tab(&gone)),
                            restore::Tab::File(file_tab(&code)),
                        ],
                        0,
                    ),
                ],
            ),
            0,
        );

        // Act: Plan the window.
        let plan = Plan::of(&saved);

        // Assert: Only the preview of the open Markdown file is left.
        assert_eq!(
            plan.leaves[0].tabs,
            vec![TabPlan::SidePreview { path: open }]
        );
    }

    fn fail_the_tabs_of(cx: &mut TestAppContext, pane: PaneId) {
        with_workspace(cx, |workspace, _, _| {
            for tab in &mut workspace.panes.get_mut(pane).unwrap().tabs {
                tab.content = TabContent::Failed(StartFailure {
                    kind: StartFailureKind::Command,
                    detail: String::new(),
                });
            }
        });
    }

    // Summary: When a snapshot leaves out a pane of a split that keeps other panes, the shares of
    // the others are scaled to add up to 1.
    #[gpui::test]
    fn snapshot_scales_the_shares_when_a_pane_is_left_out(cx: &mut TestAppContext) {
        // Arrange: Terminal panes with shares 1/4, 1/8 and 1/8, beside a file pane and a preview
        // pane with 1/4 each, where the file and preview panes hold failed tabs.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        let terminal_pane = pane_ids(cx)[0];
        focus_pane_now(cx, terminal_pane);
        dispatch(cx, crate::SplitRight);
        dispatch(cx, crate::SplitRight);
        assert_eq!(pane_ids(cx).len(), 5);
        fail_the_tabs_of(cx, source_pane);
        fail_the_tabs_of(cx, side_pane);

        // Act: Take the snapshot.
        let saved = with_workspace(cx, |workspace, _, cx| workspace.snapshot(cx));

        // Assert: Three panes remain with shares 1/2, 1/4 and 1/4.
        let restore::Node::Split(split) = &saved.root else {
            panic!("not split: {saved:?}");
        };
        assert_eq!(split.children.len(), 3);
        assert_eq!(split.ratios, vec![0.5, 0.25, 0.25]);
    }
}
