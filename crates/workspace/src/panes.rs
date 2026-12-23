use std::collections::HashMap;
use std::ops::Index;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{App, Entity};

use crate::pane_tree::{Axis, Direction, Layout, MinSize, PaneId, PaneTree, Rect};
use file_view::FileView;
#[cfg(any(test, feature = "test-support"))]
use terminal_view::TerminalView;

use super::tabs::Tab;

static NEXT_PANE_ID: AtomicU64 = AtomicU64::new(0);

pub(super) struct Pane {
    pub(super) tabs: Vec<Tab>,
    pub(super) active: usize,
}

pub(super) fn next_pane_id() -> PaneId {
    NEXT_PANE_ID.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn cycled_index(active: usize, len: usize, forward: bool) -> usize {
    if forward {
        (active + 1) % len
    } else {
        (active + len - 1) % len
    }
}

pub(super) fn active_after_close(active: usize, closed: usize, len_after: usize) -> usize {
    if closed < active {
        active - 1
    } else if closed == active {
        active.min(len_after.saturating_sub(1))
    } else {
        active
    }
}

impl Pane {
    fn empty() -> Pane {
        Pane {
            tabs: Vec::new(),
            active: 0,
        }
    }

    pub(super) fn single(tab: Tab) -> Pane {
        Pane {
            tabs: vec![tab],
            active: 0,
        }
    }

    pub(super) fn push_tab(&mut self, tab: Tab) {
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn active_terminal(&self) -> Option<&Entity<TerminalView>> {
        self.tabs.get(self.active).and_then(Tab::terminal)
    }

    pub(super) fn has_foreground_job(&self, cx: &App) -> bool {
        self.tabs.iter().any(|tab| tab.has_foreground_job(cx))
    }

    pub(super) fn dirty_files(&self, cx: &App) -> impl Iterator<Item = Entity<FileView>> {
        self.tabs.iter().filter_map(|tab| tab.dirty_file(cx))
    }
}

/// Layout of the panes. It combines the split tree, the contents of the panes, and the focus into
/// one, and keeps the following promises.
/// - The set of leaves of the tree equals the set of keys of `panes`
/// - `focused` is in `panes`
/// - `last_file_pane` is `None` or in `panes`
pub(super) struct Panes {
    tree: PaneTree,
    panes: HashMap<PaneId, Pane>,
    focused: PaneId,
    last_file_pane: Option<PaneId>,
}

/// Returns the pane for `id`. Panics if there is no such pane.
impl Index<PaneId> for Panes {
    type Output = Pane;

    fn index(&self, id: PaneId) -> &Pane {
        &self.panes[&id]
    }
}

impl Panes {
    pub(super) fn new(pane: Pane) -> Panes {
        let id = next_pane_id();
        Panes {
            tree: PaneTree::new(id),
            panes: HashMap::from([(id, pane)]),
            focused: id,
            last_file_pane: None,
        }
    }

    /// Builds the layout of a restored window. `tree` and the keys of `panes` must have the same
    /// leaves, and `focused` must be one of them.
    pub(super) fn restored(tree: PaneTree, panes: HashMap<PaneId, Pane>, focused: PaneId) -> Panes {
        Panes {
            tree,
            panes,
            focused,
            last_file_pane: None,
        }
    }

    pub(super) fn tree(&self) -> &PaneTree {
        &self.tree
    }

    pub(super) fn focused(&self) -> PaneId {
        self.focused
    }

    pub(super) fn focused_pane(&self) -> &Pane {
        &self.panes[&self.focused]
    }

    pub(super) fn get(&self, id: PaneId) -> Option<&Pane> {
        self.panes.get(&id)
    }

    pub(super) fn get_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.get_mut(&id)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&PaneId, &Pane)> {
        self.panes.iter()
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &Pane> {
        self.panes.values()
    }

    /// Returns the IDs of the leaf panes of the tree, in tree order.
    pub(super) fn leaves(&self) -> Vec<PaneId> {
        self.tree.panes()
    }

    /// Returns the pane adjacent to `from` in the direction `direction`, or `None` if there is
    /// none.
    pub(super) fn neighbor(&self, from: PaneId, direction: Direction) -> Option<PaneId> {
        self.tree.neighbor(from, direction)
    }

    /// Places the panes and dividers inside `area`. One divider of thickness `divider_width` goes
    /// between each pair of children.
    pub(super) fn layout(&self, area: Rect, divider_width: f32) -> Layout {
        self.tree.layout(area, divider_width)
    }

    /// Splits `at` along `axis`, adds an empty pane, and returns its ID. When the tree refuses the
    /// split, returns `None` without changing anything.
    pub(super) fn split(&mut self, at: PaneId, axis: Axis) -> Option<PaneId> {
        let id = next_pane_id();
        self.tree.split(at, axis, id).then(|| self.add_empty(id))
    }

    /// Splits a new pane off the `side` edge of `at`, adds an empty pane, and returns its ID. When
    /// the tree refuses the split, returns `None` without changing anything.
    pub(super) fn split_toward(&mut self, at: PaneId, side: Direction) -> Option<PaneId> {
        let id = next_pane_id();
        self.tree
            .split_toward(at, side, id)
            .then(|| self.add_empty(id))
    }

    fn add_empty(&mut self, id: PaneId) -> PaneId {
        self.panes.insert(id, Pane::empty());
        id
    }

    /// Closes `pane` and returns true when it has no tabs and the tree allows closing it (it is not
    /// the last one). If the closed pane had focus, moves focus to the next pane the tree returns.
    pub(super) fn close_if_empty(&mut self, pane: PaneId) -> bool {
        if !self.panes.get(&pane).is_some_and(|p| p.tabs.is_empty()) {
            return false;
        }
        let Some(next) = self.tree.close(pane) else {
            return false;
        };
        self.panes.remove(&pane);
        if self.focused == pane {
            self.focused = next;
        }
        if self.last_file_pane == Some(pane) {
            self.last_file_pane = None;
        }
        true
    }

    /// Moves focus to `id` and returns true. When there is no pane for `id`, does nothing and
    /// returns false.
    pub(super) fn focus(&mut self, id: PaneId) -> bool {
        let exists = self.panes.contains_key(&id);
        if exists {
            self.focused = id;
        }
        exists
    }

    /// Remembers `id` as the pane where a file was last opened. When there is no pane for `id`,
    /// does nothing.
    pub(super) fn set_last_file_pane(&mut self, id: PaneId) {
        if self.panes.contains_key(&id) {
            self.last_file_pane = Some(id);
        }
    }

    /// Returns the pane that has file tabs. It is `last_file_pane` if that has a file tab,
    /// otherwise the first pane in leaf order that has a file tab, otherwise `None`.
    pub(super) fn file_pane(&self) -> Option<PaneId> {
        let has_file = |id: &PaneId| {
            self.panes
                .get(id)
                .is_some_and(|pane| pane.tabs.iter().any(|tab| tab.file().is_some()))
        };
        self.last_file_pane
            .filter(has_file)
            .or_else(|| self.leaves().into_iter().find(has_file))
    }

    /// Resets the children of the split at the tree's `path` to equal sizes and returns true. When
    /// `path` does not point to a split, returns false without changing anything.
    pub(super) fn equalize(&mut self, path: &[usize]) -> bool {
        self.tree.equalize(path)
    }

    /// Moves divider number `index` of the split at the tree's `path` to the pointer position
    /// `pointer` and returns true. When there is no such divider, or the neighbors on both sides
    /// cannot satisfy `min`, returns false without moving.
    pub(super) fn drag_divider(
        &mut self,
        path: &[usize],
        index: usize,
        pointer: f32,
        area: Rect,
        divider_width: f32,
        min: MinSize,
    ) -> bool {
        self.tree
            .drag_divider(path, index, pointer, area, divider_width, min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(panes: &Panes) -> Vec<PaneId> {
        let mut leaves = panes.tree.panes();
        leaves.sort_unstable();
        leaves
    }

    fn keys(panes: &Panes) -> Vec<PaneId> {
        let mut keys: Vec<PaneId> = panes.panes.keys().copied().collect();
        keys.sort_unstable();
        keys
    }

    fn assert_consistent(panes: &Panes) {
        assert_eq!(leaves(panes), keys(panes));
        assert!(panes.panes.contains_key(&panes.focused));
        assert!(
            panes
                .last_file_pane
                .is_none_or(|id| panes.panes.contains_key(&id))
        );
    }

    fn two_panes() -> (Panes, PaneId, PaneId) {
        let mut panes = Panes::new(Pane::empty());
        let first = panes.focused();
        let second = panes.split(first, Axis::Horizontal).unwrap();
        (panes, first, second)
    }

    // Summary: A freshly created layout has only one pane, and it has focus.
    #[test]
    fn new_makes_a_single_focused_pane() {
        // Act: Create a layout with one empty pane.
        let panes = Panes::new(Pane::empty());

        // Assert: There is exactly one leaf and one pane, and it has focus.
        assert_eq!(panes.panes.len(), 1);
        assert_eq!(leaves(&panes), vec![panes.focused()]);
        assert_consistent(&panes);
    }

    // Summary: Splitting adds a new empty pane to both the tree and the panes, and focus does not
    // move.
    #[test]
    fn split_adds_an_empty_pane_to_the_tree_and_the_map() {
        // Arrange: Create a layout with one empty pane.
        let mut panes = Panes::new(Pane::empty());
        let first = panes.focused();

        // Act: Split the first pane horizontally.
        let second = panes.split(first, Axis::Horizontal).unwrap();

        // Assert: A new empty pane exists, focus stays on the first pane, and the tree and panes
        // agree.
        assert_ne!(first, second);
        assert!(panes[second].tabs.is_empty());
        assert_eq!(panes[second].active, 0);
        assert_eq!(panes.focused(), first);
        assert_consistent(&panes);
    }

    // Summary: Splitting by an edge puts a new empty pane next to that side.
    #[test]
    fn split_toward_adds_an_empty_pane_on_that_side() {
        // Arrange: Create a layout with one empty pane.
        let mut panes = Panes::new(Pane::empty());
        let first = panes.focused();

        // Act: Split at the left edge of the first pane.
        let second = panes.split_toward(first, Direction::Left).unwrap();

        // Assert: The new pane is the left neighbor, its contents are empty, and the tree and panes
        // agree.
        assert_eq!(panes.neighbor(first, Direction::Left), Some(second));
        assert!(panes[second].tabs.is_empty());
        assert_consistent(&panes);
    }

    // Summary: Splitting a nonexistent pane is refused and nothing changes.
    #[test]
    fn split_of_a_missing_pane_changes_nothing() {
        // Arrange: Prepare a layout with one empty pane and the ID of a nonexistent pane.
        let mut panes = Panes::new(Pane::empty());
        let missing = panes.focused() + 1000;

        // Act: Split the nonexistent pane.
        let split = panes.split(missing, Axis::Horizontal);
        let split_toward = panes.split_toward(missing, Direction::Right);

        // Assert: Both return None, and there is still one pane.
        assert_eq!(split, None);
        assert_eq!(split_toward, None);
        assert_eq!(panes.panes.len(), 1);
        assert_consistent(&panes);
    }

    // Summary: Closing a pane with no tabs removes it from both the tree and the panes.
    #[test]
    fn close_if_empty_removes_the_pane_from_the_tree_and_the_map() {
        // Arrange: Create a layout with two empty panes.
        let (mut panes, first, second) = two_panes();

        // Act: Close the second pane.
        let closed = panes.close_if_empty(second);

        // Assert: It closes and returns true, and only the first pane remains in both the tree and
        // the panes.
        assert!(closed);
        assert!(panes.get(second).is_none());
        assert_eq!(leaves(&panes), vec![first]);
        assert_consistent(&panes);
    }

    // Summary: Passing the ID of a nonexistent pane closes nothing.
    #[test]
    fn close_if_empty_ignores_a_missing_pane() {
        // Arrange: Prepare a layout with two empty panes and the ID of a nonexistent pane.
        let (mut panes, _, _) = two_panes();
        let missing = panes.focused() + 1000;

        // Act: Close the nonexistent pane.
        let closed = panes.close_if_empty(missing);

        // Assert: It returns false, and there are still two panes.
        assert!(!closed);
        assert_eq!(panes.panes.len(), 2);
        assert_consistent(&panes);
    }

    // Summary: The last remaining pane is not closed even when it is empty.
    #[test]
    fn close_if_empty_keeps_the_last_pane() {
        // Arrange: Create a layout with one empty pane.
        let mut panes = Panes::new(Pane::empty());
        let only = panes.focused();

        // Act: Close the only pane.
        let closed = panes.close_if_empty(only);

        // Assert: It returns false, and the pane remains.
        assert!(!closed);
        assert!(panes.get(only).is_some());
        assert_consistent(&panes);
    }

    // Summary: When the focused pane closes, focus moves to the next pane the tree returns.
    #[test]
    fn close_if_empty_moves_the_focus_when_the_focused_pane_closes() {
        // Arrange: Create a layout with two empty panes and move focus to the second.
        let (mut panes, first, second) = two_panes();
        assert!(panes.focus(second));

        // Act: Close the focused second pane.
        let closed = panes.close_if_empty(second);

        // Assert: It closes, and focus moves to the first pane.
        assert!(closed);
        assert_eq!(panes.focused(), first);
        assert_consistent(&panes);
    }

    // Summary: Closing a pane without focus does not move focus.
    #[test]
    fn close_if_empty_keeps_the_focus_when_another_pane_closes() {
        // Arrange: Create a layout with two empty panes. Focus is on the first pane.
        let (mut panes, first, second) = two_panes();

        // Act: Close the second pane, which has no focus.
        panes.close_if_empty(second);

        // Assert: Focus stays on the first pane.
        assert_eq!(panes.focused(), first);
    }

    // Summary: When the pane where a file was last opened closes, that record is also cleared.
    #[test]
    fn close_if_empty_forgets_the_last_file_pane_that_closes() {
        // Arrange: Create a layout with two empty panes and make the second the pane where a file
        // was last opened.
        let (mut panes, _, second) = two_panes();
        panes.set_last_file_pane(second);
        assert_eq!(panes.last_file_pane, Some(second));

        // Act: Close the second pane.
        panes.close_if_empty(second);

        // Assert: The record of the pane where a file was last opened becomes None.
        assert_eq!(panes.last_file_pane, None);
        assert_consistent(&panes);
    }

    // Summary: Closing a pane other than the one where a file was last opened keeps that record.
    #[test]
    fn close_if_empty_keeps_the_last_file_pane_that_stays() {
        // Arrange: Create a layout with two empty panes and make the first the pane where a file
        // was last opened.
        let (mut panes, first, second) = two_panes();
        panes.set_last_file_pane(first);

        // Act: Close the second pane.
        panes.close_if_empty(second);

        // Assert: The pane where a file was last opened is still the first pane.
        assert_eq!(panes.last_file_pane, Some(first));
    }

    // Summary: Moving focus to a pane gives that pane the focus.
    #[test]
    fn focus_moves_to_an_existing_pane() {
        // Arrange: Create a layout with two empty panes.
        let (mut panes, _, second) = two_panes();

        // Act: Move focus to the second pane.
        let moved = panes.focus(second);

        // Assert: It returns true, and focus is on the second pane.
        assert!(moved);
        assert_eq!(panes.focused(), second);
    }

    // Summary: Focus does not move to a nonexistent pane.
    #[test]
    fn focus_ignores_a_missing_pane() {
        // Arrange: Create a layout with two empty panes.
        let (mut panes, first, _) = two_panes();

        // Act: Move focus to a nonexistent pane.
        let moved = panes.focus(first + 1000);

        // Assert: It returns false, and focus stays on the first pane.
        assert!(!moved);
        assert_eq!(panes.focused(), first);
        assert_consistent(&panes);
    }

    // Summary: A nonexistent pane is not remembered as the pane where a file was last opened.
    #[test]
    fn set_last_file_pane_ignores_a_missing_pane() {
        // Arrange: Create a layout with two empty panes.
        let (mut panes, first, _) = two_panes();

        // Act: Make a nonexistent pane the pane where a file was last opened.
        panes.set_last_file_pane(first + 1000);

        // Assert: The pane where a file was last opened stays None.
        assert_eq!(panes.last_file_pane, None);
    }
}
