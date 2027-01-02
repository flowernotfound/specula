//! Saving the layout of a window and building a window from a saved layout.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use architecture_view::{Scope, Selection};
use file_view::SavedPosition;
use gpui::{
    App, Bounds, Context, DisplayId, Pixels, PlatformDisplay, Window, WindowBounds, WindowOptions,
    point, px, size,
};

use crate::pane_tree::{Axis, Node, PaneId, PaneTree, Rect, Split};
use crate::panes::{Pane, Panes, next_pane_id};
use crate::tabs::{
    RenderedKind, Showing, Tab, TabContent, new_architecture_tab, new_file_tab,
    new_side_preview_tab, start_tab_or_failure,
};
use crate::watching::{Watch, watched_by_folder};
use crate::{DIVIDER_PX, Workspace, terminal_area};

const SUM_TOLERANCE: f32 = 1e-4;
const MIN_SHARE: f32 = 0.01;

fn saved_scope(scope: Scope) -> restore::Scope {
    match scope {
        Scope::Code => restore::Scope::Code,
        Scope::Environment(environment) => restore::Scope::Environment(environment),
    }
}

fn shown_scope(scope: restore::Scope) -> Scope {
    match scope {
        restore::Scope::Code => Scope::Code,
        restore::Scope::Environment(environment) => Scope::Environment(environment),
    }
}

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
    Terminal {
        cwd: PathBuf,
    },
    File(restore::FileTab),
    SidePreview {
        path: PathBuf,
    },
    Architecture {
        folder: PathBuf,
        selection: Selection,
    },
}

impl Plan {
    pub(super) fn of(window: &restore::Window) -> Plan {
        let mut leaves = Vec::new();
        let mut counted = 0;
        let mut focused = None;
        let mut files = HashSet::new();
        existing_files(&window.root, &mut files);
        let root = plan_node(
            &window.root,
            window.folder.as_deref(),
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

    /// `folder` is where a terminal starts when its saved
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
        let mut first_file_tab_by_path = HashMap::new();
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
                            first_file_tab_by_path
                                .entry(saved.path)
                                .or_insert_with(|| (tab.id, file.clone()));
                        }
                        Ok(tab)
                    }
                    TabPlan::SidePreview { path } => Err(path),
                    TabPlan::Architecture { folder, selection } => {
                        Ok(new_architecture_tab(folder, selection, cx))
                    }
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
                        let (source_tab, file) = &first_file_tab_by_path[&path];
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
    let position = SavedPosition {
        line: saved.cursor.line,
        byte: saved.cursor.byte,
        top_line: saved.top_line,
    };
    let mut tab = new_file_tab(
        saved.path.clone(),
        saved.preview,
        Some(position),
        needs_own_watch,
        window,
        cx,
    );
    if let Some(rendered) = tab.rendered.as_mut() {
        if let Some(showing) = saved.showing {
            rendered.showing = match showing {
                restore::Showing::Preview => Showing::Preview,
                restore::Showing::Source => Showing::Source,
            };
        }
        if let (Some(line), Some(view)) = (saved.preview_top_line, rendered.view.markdown()) {
            view.update(cx, |view, cx| view.sync_to_top_line(line, cx));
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

fn stays(tab: &restore::Tab, folder: Option<&Path>, files: &HashSet<&Path>) -> bool {
    match tab {
        restore::Tab::Terminal { .. } => true,
        restore::Tab::File(file) => files.contains(file.path.as_path()),
        restore::Tab::SidePreview { path } => {
            files.contains(path.as_path()) && RenderedKind::of(path).is_some()
        }
        restore::Tab::Architecture { .. } => folder.is_some(),
    }
}

/// `None` for a diagram in a window without a folder.
fn planned_tab(tab: restore::Tab, folder: Option<&Path>) -> Option<TabPlan> {
    Some(match tab {
        restore::Tab::Terminal { cwd } => TabPlan::Terminal { cwd },
        restore::Tab::File(file) => TabPlan::File(file),
        restore::Tab::SidePreview { path } => TabPlan::SidePreview { path },
        restore::Tab::Architecture { scope, directory } => TabPlan::Architecture {
            folder: folder?.to_path_buf(),
            selection: Selection {
                scope: scope.map(shown_scope),
                directory,
            },
        },
    })
}

fn plan_node(
    node: &restore::Node,
    folder: Option<&Path>,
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
            let mut kept = pane.clone();
            kept.retain_tabs(|tab| stays(tab, folder, files));
            let active = kept.active;
            let tabs: Vec<_> = kept
                .tabs
                .into_iter()
                .filter_map(|tab| planned_tab(tab, folder))
                .collect();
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
                if let Some(child) = plan_node(
                    child,
                    folder,
                    files,
                    focused_index,
                    counted,
                    leaves,
                    focused,
                ) {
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

/// Makes `options` open a restored window where `saved` says. When `saved` gives no place, the
/// window opens windowed in the default frame of the primary display, and `options` stay as they
/// are only when there is no primary display. Naming the frame keeps GPUI from taking over the kind
/// of the active window's bounds, fullscreen included.
pub(super) fn place_window(options: &mut WindowOptions, saved: Option<&restore::Bounds>, cx: &App) {
    let placed = saved
        .and_then(|saved| placement(saved, &cx.displays()))
        .or_else(|| {
            let primary = cx.primary_display()?;
            let frame = WindowBounds::Windowed(primary.default_bounds());
            Some((primary.id(), frame))
        });
    if let Some((display, bounds)) = placed {
        options.display_id = Some(display);
        options.window_bounds = Some(bounds);
    }
}

/// The display `saved` names and the saved frame, moved and shrunk into the visible area of that
/// display. `None` when that display is not among `displays` or `saved` holds no usable frame.
fn placement(
    saved: &restore::Bounds,
    displays: &[Rc<dyn PlatformDisplay>],
) -> Option<(DisplayId, WindowBounds)> {
    let display = displays.iter().find(|display| {
        display
            .uuid()
            .is_ok_and(|uuid| uuid.to_string() == saved.display)
    })?;
    let frame = fit(saved_frame(saved)?, display.visible_bounds());
    let bounds = if saved.fullscreen {
        WindowBounds::Fullscreen(frame)
    } else {
        WindowBounds::Windowed(frame)
    };
    Some((display.id(), bounds))
}

fn saved_frame(saved: &restore::Bounds) -> Option<Bounds<Pixels>> {
    let placed = saved.x.is_finite() && saved.y.is_finite();
    let sized = [saved.width, saved.height]
        .iter()
        .all(|side| side.is_finite() && *side > 0.0);
    (placed && sized).then(|| {
        Bounds::new(
            point(px(saved.x), px(saved.y)),
            size(px(saved.width), px(saved.height)),
        )
    })
}

fn fit(saved: Bounds<Pixels>, visible: Bounds<Pixels>) -> Bounds<Pixels> {
    let width = saved.size.width.min(visible.size.width);
    let height = saved.size.height.min(visible.size.height);
    let x = saved
        .origin
        .x
        .min(visible.right() - width)
        .max(visible.left());
    let y = saved
        .origin
        .y
        .min(visible.bottom() - height)
        .max(visible.top());
    Bounds::new(point(x, y), size(width, height))
}

fn saved_bounds(window: &Window, cx: &App) -> Option<restore::Bounds> {
    let display = window.display(cx)?.uuid().ok()?.to_string();
    let frame = window.window_bounds().get_bounds();
    Some(restore::Bounds {
        display,
        x: f32::from(frame.origin.x),
        y: f32::from(frame.origin.y),
        width: f32::from(frame.size.width),
        height: f32::from(frame.size.height),
        fullscreen: window.is_fullscreen(),
    })
}

impl Workspace {
    /// The layout to save, with the directory each shell is in now and the position of each file.
    /// Tabs of terminals that failed to start are left out, and so are panes with no tab left.
    pub fn snapshot(&self, window: &Window, cx: &mut App) -> restore::Window {
        let mut counted = 0;
        let mut focused = None;
        let root = self.snapshot_node(self.panes.tree().root(), &mut counted, &mut focused, cx);
        restore::Window {
            folder: self.folder.clone(),
            bounds: saved_bounds(window, cx),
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
                        .rendered
                        .as_ref()
                        .map(|rendered| match rendered.showing {
                            Showing::Preview => restore::Showing::Preview,
                            Showing::Source => restore::Showing::Source,
                        }),
                    cursor: restore::Cursor {
                        line: position.line,
                        byte: position.byte,
                    },
                    top_line: position.top_line,
                    preview_top_line: tab
                        .rendered
                        .as_ref()
                        .and_then(|rendered| rendered.view.markdown())
                        .and_then(|view| view.read(cx).line_to_save()),
                }))
            }
            TabContent::Image(image) => Some(restore::Tab::File(restore::FileTab {
                path: image.read(cx).path().to_path_buf(),
                preview: tab.preview,
                showing: None,
                cursor: restore::Cursor::default(),
                top_line: 0.0,
                preview_top_line: None,
            })),
            TabContent::SidePreview(side) => {
                let (pane, index) = self.locate_tab(side.source_tab)?;
                let path = self.panes[pane].tabs[index].file()?.read(cx).path();
                Some(restore::Tab::SidePreview {
                    path: path.to_path_buf(),
                })
            }
            TabContent::Architecture(view) => {
                let selection = view.read(cx).selection();
                Some(restore::Tab::Architecture {
                    scope: selection.scope.map(saved_scope),
                    directory: selection.directory,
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
    use std::time::Duration;

    use gpui::TestAppContext;
    use uuid::Uuid;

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
            bounds: None,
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

    // Summary: The code, the unnamed environment and a named one are each saved as themselves.
    #[test]
    fn each_scope_is_saved_as_itself() {
        let dev = || Some("dev".to_string());
        for (scope, expected) in [
            (Scope::Code, restore::Scope::Code),
            (Scope::Environment(None), restore::Scope::Environment(None)),
            (
                Scope::Environment(dev()),
                restore::Scope::Environment(dev()),
            ),
        ] {
            // Act: Save the scope and read it back.
            let saved = saved_scope(scope.clone());
            let found = shown_scope(saved.clone());

            // Assert: It is saved as its own kind, and read as the same scope.
            assert_eq!(saved, expected);
            assert_eq!(found, scope);
        }
    }

    // Summary: The diagram is planned in a window with a folder and left out of a window without,
    // which starts one terminal when nothing else stays and keeps its selected tab otherwise.
    #[test]
    fn plan_keeps_the_diagram_only_in_a_window_with_a_folder() {
        // Arrange: A pane with only a diagram, in a window with and without a folder.
        let diagram = restore::Tab::Architecture {
            scope: Some(restore::Scope::Environment(Some("dev".to_string()))),
            directory: Some("infra".into()),
        };
        let mut saved = window(tabs(vec![diagram], 0), 0);
        let without_folder = Plan::of(&saved);
        saved.folder = Some("/proj".into());

        // Act: Plan the window with a folder.
        let with_folder = Plan::of(&saved);

        // Assert: Only the window with a folder has the diagram, with its folder and selection.
        assert_eq!(
            with_folder.leaves[0].tabs,
            vec![TabPlan::Architecture {
                folder: "/proj".into(),
                selection: Selection {
                    scope: Some(Scope::Environment(Some("dev".to_string()))),
                    directory: Some("infra".into()),
                },
            }]
        );
        assert_eq!(without_folder.leaves.len(), 1);
        assert!(without_folder.leaves[0].tabs.is_empty());

        // Act: Plan a window without a folder whose selected tab follows the diagram.
        let terminal = |cwd: &str| restore::Tab::Terminal { cwd: cwd.into() };
        let diagram = restore::Tab::Architecture {
            scope: None,
            directory: None,
        };
        let saved = window(tabs(vec![diagram, terminal("/a"), terminal("/b")], 1), 0);
        let plan = Plan::of(&saved);

        // Assert: The same tab is selected among the two that stay.
        assert_eq!(
            plan.leaves[0].tabs,
            [
                TabPlan::Terminal { cwd: "/a".into() },
                TabPlan::Terminal { cwd: "/b".into() },
            ]
        );
        assert_eq!(plan.leaves[0].active, 0);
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
    // nearest tab before it that stays, or to the first one when none before it stays.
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

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    // Summary: A frame is moved and shrunk only as far as it takes to lie in the visible area.
    #[test]
    fn fit_keeps_a_frame_in_the_visible_area() {
        let screen = frame(0.0, 0.0, 1920.0, 1080.0);
        let below_menu_bar = frame(0.0, 25.0, 1920.0, 1000.0);
        let right_of_dock = frame(70.0, 0.0, 1850.0, 1080.0);
        let cases = [
            (
                "inside",
                screen,
                frame(100.0, 50.0, 800.0, 600.0),
                frame(100.0, 50.0, 800.0, 600.0),
            ),
            (
                "past the bottom right",
                screen,
                frame(1500.0, 900.0, 800.0, 600.0),
                frame(1120.0, 480.0, 800.0, 600.0),
            ),
            (
                "past the top left",
                screen,
                frame(-300.0, -40.0, 800.0, 600.0),
                frame(0.0, 0.0, 800.0, 600.0),
            ),
            (
                "larger than the area",
                screen,
                frame(100.0, 50.0, 2500.0, 1400.0),
                frame(0.0, 0.0, 1920.0, 1080.0),
            ),
            (
                "above an area that does not start at 0",
                below_menu_bar,
                frame(100.0, 0.0, 800.0, 600.0),
                frame(100.0, 25.0, 800.0, 600.0),
            ),
            (
                "below an area that does not start at 0",
                below_menu_bar,
                frame(100.0, 900.0, 800.0, 600.0),
                frame(100.0, 425.0, 800.0, 600.0),
            ),
            (
                "taller than an area that does not start at 0",
                below_menu_bar,
                frame(100.0, 0.0, 800.0, 1080.0),
                frame(100.0, 25.0, 800.0, 1000.0),
            ),
            (
                "left of an area that does not start at x 0",
                right_of_dock,
                frame(0.0, 50.0, 800.0, 600.0),
                frame(70.0, 50.0, 800.0, 600.0),
            ),
            (
                "right of an area that does not start at x 0",
                right_of_dock,
                frame(1500.0, 50.0, 800.0, 600.0),
                frame(1120.0, 50.0, 800.0, 600.0),
            ),
        ];

        for (name, visible, saved, expected) in cases {
            // Act: Fit the frame.
            let fitted = fit(saved, visible);

            // Assert: It is the expected frame.
            assert_eq!(fitted, expected, "{name}");
        }
    }

    #[derive(Debug)]
    struct FakeDisplay {
        id: u64,
        bounds: Bounds<Pixels>,
        visible: Bounds<Pixels>,
    }

    impl PlatformDisplay for FakeDisplay {
        fn id(&self) -> DisplayId {
            DisplayId::new(self.id)
        }

        fn uuid(&self) -> gpui::Result<Uuid> {
            Ok(Uuid::from_u128(u128::from(self.id)))
        }

        fn bounds(&self) -> Bounds<Pixels> {
            self.bounds
        }

        fn visible_bounds(&self) -> Bounds<Pixels> {
            self.visible
        }

        fn refresh_interval(&self) -> Option<Duration> {
            None
        }
    }

    // Summary: A saved frame is placed on the display with its UUID, inside the visible area of that
    // display, and no place is given for a UUID that no display has.
    #[test]
    fn placement_fits_into_the_visible_area_of_the_saved_display() {
        // Arrange: Two displays whose visible areas start right of and below their full areas, and
        // saved bounds at the top left of the second one and on a display that is not there.
        let displays: [Rc<dyn PlatformDisplay>; 2] = [
            Rc::new(FakeDisplay {
                id: 1,
                bounds: frame(0.0, 0.0, 1920.0, 1080.0),
                visible: frame(40.0, 30.0, 1880.0, 1050.0),
            }),
            Rc::new(FakeDisplay {
                id: 2,
                bounds: frame(0.0, 0.0, 2560.0, 1440.0),
                visible: frame(70.0, 25.0, 2490.0, 1380.0),
            }),
        ];
        let saved = |uuid: u128| restore::Bounds {
            display: Uuid::from_u128(uuid).to_string(),
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
            fullscreen: false,
        };

        // Act: Place both.
        let placed = placement(&saved(2), &displays);
        let missing = placement(&saved(3), &displays);

        // Assert: The first is moved into the visible area of the second display, and the other
        // has no place.
        let expected = WindowBounds::Windowed(frame(70.0, 25.0, 800.0, 600.0));
        assert_eq!(placed, Some((DisplayId::new(2), expected)));
        assert_eq!(missing, None);
    }

    // Summary: Saved values give no frame when a side is not a positive finite number or the
    // position is not finite.
    #[test]
    fn saved_values_that_are_no_frame_are_refused() {
        let cases = [
            ("zero width", [10.0, 10.0, 0.0, 600.0]),
            ("zero height", [10.0, 10.0, 800.0, 0.0]),
            ("negative width", [10.0, 10.0, -800.0, 600.0]),
            ("infinite height", [10.0, 10.0, 800.0, f32::INFINITY]),
            ("width that is no number", [10.0, 10.0, f32::NAN, 600.0]),
            ("infinite x", [f32::INFINITY, 10.0, 800.0, 600.0]),
            ("y that is no number", [10.0, f32::NAN, 800.0, 600.0]),
        ];

        for (name, [x, y, width, height]) in cases {
            // Arrange: Saved bounds with those values.
            let saved = restore::Bounds {
                display: String::new(),
                x,
                y,
                width,
                height,
                fullscreen: false,
            };

            // Act: Take their frame.
            let taken = saved_frame(&saved);

            // Assert: There is none.
            assert_eq!(taken, None, "{name}");
        }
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
        let saved = with_workspace(cx, |workspace, window, cx| workspace.snapshot(window, cx));

        // Assert: Three panes remain with shares 1/2, 1/4 and 1/4.
        let restore::Node::Split(split) = &saved.root else {
            panic!("not split: {saved:?}");
        };
        assert_eq!(split.children.len(), 3);
        assert_eq!(split.ratios, vec![0.5, 0.25, 0.25]);
    }
}
