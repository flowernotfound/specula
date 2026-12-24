//! Saving the layout of a window and building a window from a saved layout.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{App, Context, Window};

use crate::pane_tree::{Axis, Node, PaneId, PaneTree, Rect, Split};
use crate::panes::{Pane, Panes, next_pane_id};
use crate::tabs::start_tab_or_failure;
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
    /// The directory of each terminal tab. Empty for a window that has to start with one default
    /// terminal.
    cwds: Vec<PathBuf>,
    active: usize,
}

impl Plan {
    /// Drops panes without tabs and repairs values a file can get wrong. When no pane stays, the
    /// plan is one pane that starts one default terminal.
    pub(super) fn of(window: &restore::Window) -> Plan {
        let mut leaves = Vec::new();
        let mut counted = 0;
        let mut focused = None;
        let root = plan_node(
            &window.root,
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
                        cwds: Vec::new(),
                        active: 0,
                    }],
                    focused: id,
                }
            }
        }
    }

    /// Starts the terminals. `folder` is where a terminal starts when its saved directory is gone
    /// (or when there is none).
    pub(super) fn start(
        self,
        folder: Option<&Path>,
        area: Rect,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Panes {
        let tree = PaneTree::from_root(self.root);
        let layout = tree.layout(area, DIVIDER_PX);
        let mut panes = HashMap::new();
        for leaf in self.leaves {
            let size = layout
                .pane(leaf.id)
                .map_or((1.0, 1.0), |rect| terminal_area(&rect));
            let dirs: Vec<Option<&Path>> = if leaf.cwds.is_empty() {
                vec![folder]
            } else {
                leaf.cwds
                    .iter()
                    .map(|cwd| {
                        if cwd.is_dir() {
                            Some(cwd.as_path())
                        } else {
                            folder
                        }
                    })
                    .collect()
            };
            let tabs = dirs
                .into_iter()
                .map(|dir| start_tab_or_failure(dir, size, window, cx))
                .collect();
            panes.insert(
                leaf.id,
                Pane {
                    tabs,
                    active: leaf.active,
                },
            );
        }
        Panes::restored(tree, panes, self.focused)
    }
}

fn plan_node(
    node: &restore::Node,
    focused_index: usize,
    counted: &mut usize,
    leaves: &mut Vec<LeafPlan>,
    focused: &mut Option<PaneId>,
) -> Option<Node> {
    match node {
        restore::Node::Pane(pane) => {
            let index = *counted;
            *counted += 1;
            let cwds: Vec<PathBuf> = pane
                .tabs
                .iter()
                .map(|restore::Tab::Terminal { cwd }| cwd.clone())
                .collect();
            if cwds.is_empty() {
                return None;
            }
            let id = next_pane_id();
            if index == focused_index {
                *focused = Some(id);
            }
            leaves.push(LeafPlan {
                id,
                active: pane.active.min(cwds.len() - 1),
                cwds,
            });
            Some(Node::Leaf(id))
        }
        restore::Node::Split(split) => {
            let (ratios, as_saved) = sane_ratios(&split.ratios, split.children.len());
            let mut children = Vec::new();
            let mut kept = Vec::new();
            for (child, ratio) in split.children.iter().zip(ratios) {
                if let Some(child) = plan_node(child, focused_index, counted, leaves, focused) {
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
    /// The layout to save, with the directory each shell is in now. Tabs that are not terminals are
    /// left out, and so are panes with no terminal left.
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
                    if let Some(terminal) = tab.terminal() {
                        let cwd = terminal.update(cx, |terminal, cx| terminal.current_dir(cx));
                        tabs.push(restore::Tab::Terminal { cwd });
                    }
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
        assert_eq!(plan.leaves[0].cwds, vec![PathBuf::from("/a")]);
        assert_eq!(plan.leaves[1].cwds, vec![PathBuf::from("/b")]);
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
        assert!(plan.leaves[0].cwds.is_empty());
        assert_eq!(plan.focused, plan.leaves[0].id);
    }

    // Summary: When a snapshot leaves out a pane of a split that keeps other panes, the shares of
    // the others are scaled to add up to 1.
    #[gpui::test]
    fn snapshot_scales_the_shares_when_a_pane_is_left_out(cx: &mut TestAppContext) {
        // Arrange: Three terminal panes with shares 1/4, 1/8 and 1/8, beside a file pane and a
        // preview pane with 1/4 each.
        let (_fixture, _, _) = open_side_by_side(cx);
        let terminal_pane = pane_ids(cx)[0];
        focus_pane_now(cx, terminal_pane);
        dispatch(cx, crate::SplitRight);
        dispatch(cx, crate::SplitRight);
        assert_eq!(pane_ids(cx).len(), 5);

        // Act: Take the snapshot.
        let saved = with_workspace(cx, |workspace, _, cx| workspace.snapshot(cx));

        // Assert: Three panes remain with shares 1/2, 1/4 and 1/4.
        let restore::Node::Split(split) = &saved.root else {
            panic!("not split: {saved:?}");
        };
        assert_eq!(split.children.len(), 3);
        assert_eq!(split.ratios, vec![0.5, 0.25, 0.25]);
    }

    // Summary: A snapshot leaves out tabs that are not terminals and panes with only such tabs, so
    // a window with a markdown file and its side preview saves as one pane with one terminal.
    #[gpui::test]
    fn snapshot_leaves_out_file_tabs_and_panes_without_terminals(cx: &mut TestAppContext) {
        // Arrange: A window whose source pane holds a terminal and a file, beside a pane that only
        // holds the preview of the file.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        assert_ne!(source_pane, side_pane);
        assert!(pane_ids(cx).len() > 1);
        let folder = with_workspace(cx, |workspace, _, _| workspace.folder.clone());

        // Act: Take the snapshot.
        let saved = with_workspace(cx, |workspace, _, cx| workspace.snapshot(cx));

        // Assert: One pane with the terminal, in the start directory of the window.
        assert_eq!(saved.folder, folder);
        assert_eq!(
            saved.root,
            pane(&[folder.unwrap().to_str().unwrap()], 0),
            "{saved:?}"
        );
        assert_eq!(saved.focused, 0);
    }
}
