//! Tree that represents the pane splits.

use std::mem;

pub type PaneId = u64;

const EDGE_TOLERANCE: f32 = 1e-4;

/// `Horizontal` lays out the children from left to right, and `Vertical` from top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn start(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Horizontal => self.x,
            Axis::Vertical => self.y,
        }
    }

    fn length(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Horizontal => self.width,
            Axis::Vertical => self.height,
        }
    }

    fn slice(&self, axis: Axis, start: f32, length: f32) -> Rect {
        match axis {
            Axis::Horizontal => Rect::new(start, self.y, length, self.height),
            Axis::Vertical => Rect::new(self.x, start, self.width, length),
        }
    }

    fn right(&self) -> f32 {
        self.x + self.width
    }

    fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

/// Minimum size of a pane (in pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinSize {
    pub width: f32,
    pub height: f32,
}

impl MinSize {
    fn along(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Horizontal => self.width,
            Axis::Vertical => self.height,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    /// Index among the children, counted from the root, of a split that has dividers.
    pub path: Vec<usize>,
    /// A divider sits between the child at this index and the next child.
    pub index: usize,
    pub axis: Axis,
    pub line: Rect,
    container: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub panes: Vec<(PaneId, Rect)>,
    pub dividers: Vec<Divider>,
}

impl Layout {
    pub fn pane(&self, id: PaneId) -> Option<Rect> {
        self.panes
            .iter()
            .find_map(|(pane, rect)| (*pane == id).then_some(*rect))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Leaf(PaneId),
    Split(Split),
}

/// `ratios` has one share per child, and the shares add up to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    pub axis: Axis,
    pub children: Vec<Node>,
    pub ratios: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaneTree {
    root: Node,
}

impl PaneTree {
    pub fn new(id: PaneId) -> PaneTree {
        PaneTree {
            root: Node::Leaf(id),
        }
    }

    /// Builds a tree from `root`. Every split must have as many ratios as children.
    pub fn from_root(mut root: Node) -> PaneTree {
        normalize(&mut root);
        PaneTree { root }
    }

    pub fn root(&self) -> &Node {
        &self.root
    }

    pub fn panes(&self) -> Vec<PaneId> {
        let mut panes = Vec::new();
        collect_leaves(&self.root, &mut panes);
        panes
    }

    /// If `target` does not exist, does nothing and returns `false`. `new` goes to the right of
    /// `target` (`Horizontal`) or below it (`Vertical`). If the parent of `target` is a split in
    /// the same direction, `new` is placed inside that parent and the space of `target` is divided
    /// in half.
    pub fn split(&mut self, target: PaneId, axis: Axis, new: PaneId) -> bool {
        split_node(&mut self.root, target, axis, new, false)
    }

    /// `new` goes on the `side` of `target`. If `target` does not exist, does nothing and returns
    /// `false`.
    pub fn split_toward(&mut self, target: PaneId, side: Direction, new: PaneId) -> bool {
        let (axis, before) = match side {
            Direction::Left => (Axis::Horizontal, true),
            Direction::Right => (Axis::Horizontal, false),
            Direction::Up => (Axis::Vertical, true),
            Direction::Down => (Axis::Vertical, false),
        };
        split_node(&mut self.root, target, axis, new, before)
    }

    /// Closes `id`, and a neighbor takes the freed space. The return value is the pane that
    /// receives focus in place of the closed pane. For the last remaining pane, or when `id` does
    /// not exist, does nothing and returns `None`.
    pub fn close(&mut self, id: PaneId) -> Option<PaneId> {
        let focus = remove_node(&mut self.root, id)?;
        normalize(&mut self.root);
        Some(focus)
    }

    /// Returns the pane adjacent to `from` in the direction `direction`. If there are several, the
    /// one with the longest shared edge.
    pub fn neighbor(&self, from: PaneId, direction: Direction) -> Option<PaneId> {
        let layout = self.layout(Rect::new(0.0, 0.0, 1.0, 1.0), 0.0);
        let source = layout.pane(from)?;
        let mut best: Option<(PaneId, f32)> = None;
        for (id, rect) in &layout.panes {
            if *id == from {
                continue;
            }
            let (adjacent, overlap) = match direction {
                Direction::Left => (
                    (rect.right() - source.x).abs(),
                    vertical_overlap(&source, rect),
                ),
                Direction::Right => (
                    (rect.x - source.right()).abs(),
                    vertical_overlap(&source, rect),
                ),
                Direction::Up => (
                    (rect.bottom() - source.y).abs(),
                    horizontal_overlap(&source, rect),
                ),
                Direction::Down => (
                    (rect.y - source.bottom()).abs(),
                    horizontal_overlap(&source, rect),
                ),
            };
            if adjacent < EDGE_TOLERANCE
                && overlap > EDGE_TOLERANCE
                && best.is_none_or(|(_, best_overlap)| overlap > best_overlap)
            {
                best = Some((*id, overlap));
            }
        }
        best.map(|(id, _)| id)
    }

    /// Places the panes and dividers inside `area`. One divider of thickness `divider_width` goes
    /// between each pair of children.
    pub fn layout(&self, area: Rect, divider_width: f32) -> Layout {
        let mut layout = Layout {
            panes: Vec::new(),
            dividers: Vec::new(),
        };
        layout_node(
            &self.root,
            area,
            divider_width,
            &mut Vec::new(),
            &mut layout,
        );
        layout
    }

    /// Divides the children of the split at `path` equally. When `path` does not point to a split
    /// (it points to a pane or does not exist), does nothing and returns `false`.
    pub fn equalize(&mut self, path: &[usize]) -> bool {
        let Some(Node::Split(split)) = node_at_mut(&mut self.root, path) else {
            return false;
        };
        let share = 1.0 / split.children.len() as f32;
        split.ratios.fill(share);
        true
    }

    /// Moves a divider so that the center of its line is at `pointer_along_axis` (the coordinate
    /// along the axis the children are laid out on). Neither neighbor becomes smaller than `min`.
    /// When there is no such divider, or the neighbors on both sides cannot satisfy `min`, returns
    /// `false` without moving.
    pub fn drag_divider(
        &mut self,
        path: &[usize],
        index: usize,
        pointer_along_axis: f32,
        area: Rect,
        divider_width: f32,
        min: MinSize,
    ) -> bool {
        let layout = self.layout(area, divider_width);
        let Some(target) = layout
            .dividers
            .iter()
            .find(|candidate| candidate.path == path && candidate.index == index)
        else {
            return false;
        };
        let axis = target.axis;
        let Some(Node::Split(split)) = node_at_mut(&mut self.root, path) else {
            return false;
        };
        let gaps = (split.children.len() - 1) as f32 * divider_width;
        let available = target.container.length(axis) - gaps;
        if available <= 0.0 {
            return false;
        }
        let before: f32 = split.ratios[..index]
            .iter()
            .map(|ratio| ratio * available + divider_width)
            .sum();
        let left_start = target.container.start(axis) + before;
        let total = (split.ratios[index] + split.ratios[index + 1]) * available;
        let min_left = min_extent(&split.children[index], axis, min, divider_width);
        let min_right = min_extent(&split.children[index + 1], axis, min, divider_width);
        if total < min_left + min_right {
            return false;
        }
        let left = (pointer_along_axis - divider_width / 2.0 - left_start)
            .clamp(min_left, total - min_right);
        let share = split.ratios[index] + split.ratios[index + 1];
        split.ratios[index] = left / available;
        split.ratios[index + 1] = share - split.ratios[index];
        true
    }
}

fn collect_leaves(node: &Node, out: &mut Vec<PaneId>) {
    match node {
        Node::Leaf(id) => out.push(*id),
        Node::Split(split) => {
            for child in &split.children {
                collect_leaves(child, out);
            }
        }
    }
}

fn is_leaf(node: &Node, id: PaneId) -> bool {
    matches!(node, Node::Leaf(leaf) if *leaf == id)
}

fn split_node(node: &mut Node, target: PaneId, axis: Axis, new: PaneId, before: bool) -> bool {
    if is_leaf(node, target) {
        let children = if before {
            vec![Node::Leaf(new), Node::Leaf(target)]
        } else {
            vec![Node::Leaf(target), Node::Leaf(new)]
        };
        *node = Node::Split(Split {
            axis,
            children,
            ratios: vec![0.5, 0.5],
        });
        return true;
    }
    let Node::Split(split) = node else {
        return false;
    };
    if split.axis == axis
        && let Some(index) = split.children.iter().position(|c| is_leaf(c, target))
    {
        let half = split.ratios[index] / 2.0;
        split.ratios[index] = half;
        let at = if before { index } else { index + 1 };
        split.ratios.insert(at, half);
        split.children.insert(at, Node::Leaf(new));
        return true;
    }
    split
        .children
        .iter_mut()
        .any(|child| split_node(child, target, axis, new, before))
}

fn edge_leaf(node: &Node, first: bool) -> PaneId {
    match node {
        Node::Leaf(id) => *id,
        Node::Split(split) => {
            let index = if first { 0 } else { split.children.len() - 1 };
            edge_leaf(&split.children[index], first)
        }
    }
}

fn remove_node(node: &mut Node, id: PaneId) -> Option<PaneId> {
    let Node::Split(split) = node else {
        return None;
    };
    if let Some(index) = split.children.iter().position(|c| is_leaf(c, id)) {
        let after = index + 1 < split.children.len();
        let neighbor = if after { index + 1 } else { index - 1 };
        let focus = edge_leaf(&split.children[neighbor], after);
        let freed = split.ratios.remove(index);
        split.children.remove(index);
        split.ratios[if after { index } else { index - 1 }] += freed;
        return Some(focus);
    }
    split
        .children
        .iter_mut()
        .find_map(|child| remove_node(child, id))
}

fn normalize(node: &mut Node) {
    let Node::Split(split) = node else {
        return;
    };
    for child in &mut split.children {
        normalize(child);
    }
    let axis = split.axis;
    let mut children = Vec::new();
    let mut ratios = Vec::new();
    for (child, ratio) in mem::take(&mut split.children)
        .into_iter()
        .zip(mem::take(&mut split.ratios))
    {
        match child {
            Node::Split(inner) if inner.axis == axis => {
                for (grandchild, inner_ratio) in inner.children.into_iter().zip(inner.ratios) {
                    children.push(grandchild);
                    ratios.push(ratio * inner_ratio);
                }
            }
            other => {
                children.push(other);
                ratios.push(ratio);
            }
        }
    }
    if children.len() == 1 {
        *node = children.remove(0);
        return;
    }
    split.children = children;
    split.ratios = ratios;
}

fn node_at_mut<'a>(node: &'a mut Node, path: &[usize]) -> Option<&'a mut Node> {
    let Some((first, rest)) = path.split_first() else {
        return Some(node);
    };
    match node {
        Node::Split(split) => node_at_mut(split.children.get_mut(*first)?, rest),
        Node::Leaf(_) => None,
    }
}

fn min_extent(node: &Node, axis: Axis, min: MinSize, divider_width: f32) -> f32 {
    match node {
        Node::Leaf(_) => min.along(axis),
        Node::Split(split) => {
            let extents = split
                .children
                .iter()
                .map(|child| min_extent(child, axis, min, divider_width));
            if split.axis == axis {
                extents.sum::<f32>() + (split.children.len() - 1) as f32 * divider_width
            } else {
                extents.fold(0.0, f32::max)
            }
        }
    }
}

fn layout_node(
    node: &Node,
    rect: Rect,
    divider_width: f32,
    path: &mut Vec<usize>,
    out: &mut Layout,
) {
    let split = match node {
        Node::Leaf(id) => {
            out.panes.push((*id, rect));
            return;
        }
        Node::Split(split) => split,
    };
    let axis = split.axis;
    let gaps = (split.children.len() - 1) as f32 * divider_width;
    let available = (rect.length(axis) - gaps).max(0.0);
    let mut position = rect.start(axis);
    for (index, (child, ratio)) in split.children.iter().zip(&split.ratios).enumerate() {
        let length = ratio * available;
        path.push(index);
        layout_node(
            child,
            rect.slice(axis, position, length),
            divider_width,
            path,
            out,
        );
        path.pop();
        position += length;
        if index + 1 < split.children.len() {
            out.dividers.push(Divider {
                path: path.clone(),
                index,
                axis,
                line: rect.slice(axis, position, divider_width),
                container: rect,
            });
            position += divider_width;
        }
    }
}

fn vertical_overlap(a: &Rect, b: &Rect) -> f32 {
    a.bottom().min(b.bottom()) - a.y.max(b.y)
}

fn horizontal_overlap(a: &Rect, b: &Rect) -> f32 {
    a.right().min(b.right()) - a.x.max(b.x)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1000.0,
        height: 600.0,
    };
    const MIN: MinSize = MinSize {
        width: 100.0,
        height: 60.0,
    };

    fn rect_of(tree: &PaneTree, id: PaneId) -> Rect {
        tree.layout(AREA, 0.0).pane(id).unwrap()
    }

    fn assert_close_to(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
    }

    fn split(tree: &mut PaneTree, target: PaneId, axis: Axis, new: PaneId) {
        assert!(tree.split(target, axis, new));
    }

    // Summary: Splitting one pane horizontally gives two panes, each taking half, left and right.
    #[test]
    fn splitting_a_single_pane_makes_two_halves() {
        // Arrange: Build a tree with only pane 1.
        let mut tree = PaneTree::new(1);

        // Act: Split 1 to the right to create 2.
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Assert: 1 is the left half and 2 is the right half.
        assert_eq!(tree.panes(), [1, 2]);
        assert_eq!(rect_of(&tree, 1), Rect::new(0.0, 0.0, 500.0, 600.0));
        assert_eq!(rect_of(&tree, 2), Rect::new(500.0, 0.0, 500.0, 600.0));
    }

    // Summary: Whichever of the four directions it is split in, the split direction and the
    // position of the new pane (before or after) follow the given direction.
    #[test]
    fn splitting_toward_a_side_places_new_pane_on_that_side() {
        // Arrange: Expected values per direction: the split direction and the position of the new
        // pane (left or top for before).
        let cases = [
            (Direction::Left, Axis::Horizontal, true),
            (Direction::Right, Axis::Horizontal, false),
            (Direction::Up, Axis::Vertical, true),
            (Direction::Down, Axis::Vertical, false),
        ];
        for (side, axis, new_first) in cases {
            // Arrange: Build a tree with only pane 1.
            let mut tree = PaneTree::new(1);

            // Act: Split 1 in that direction to create 2.
            assert!(tree.split_toward(1, side, 2), "{side:?}");

            // Assert: 2 goes before or after 1, at half the size.
            let (first, second) = if new_first { (2, 1) } else { (1, 2) };
            assert_eq!(tree.panes(), [first, second], "{side:?}");
            let first_rect = rect_of(&tree, first);
            let second_rect = rect_of(&tree, second);
            match axis {
                Axis::Horizontal => {
                    assert_eq!(first_rect, Rect::new(0.0, 0.0, 500.0, 600.0), "{side:?}");
                    assert_eq!(second_rect, Rect::new(500.0, 0.0, 500.0, 600.0), "{side:?}");
                }
                Axis::Vertical => {
                    assert_eq!(first_rect, Rect::new(0.0, 0.0, 1000.0, 300.0), "{side:?}");
                    assert_eq!(
                        second_rect,
                        Rect::new(0.0, 300.0, 1000.0, 300.0),
                        "{side:?}"
                    );
                }
            }
        }
    }

    // Summary: Splitting toward the front inside a parent in the same direction places the new pane
    // before the target, and only that spot is halved.
    #[test]
    fn splitting_toward_start_in_same_parent_inserts_before_target() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Split 3 in on the left of 2.
        assert!(tree.split_toward(2, Direction::Left, 3));

        // Assert: They line up as 1, 3, 2 from the left, and 3 and 2 share the right half.
        assert_eq!(tree.panes(), [1, 3, 2]);
        assert_eq!(rect_of(&tree, 1), Rect::new(0.0, 0.0, 500.0, 600.0));
        assert_eq!(rect_of(&tree, 3), Rect::new(500.0, 0.0, 250.0, 600.0));
        assert_eq!(rect_of(&tree, 2), Rect::new(750.0, 0.0, 250.0, 600.0));
    }

    // Summary: Splitting a nonexistent pane changes nothing and returns false.
    #[test]
    fn splitting_unknown_pane_changes_nothing() {
        // Arrange: Build a tree with only pane 1.
        let mut tree = PaneTree::new(1);

        // Act: Split the nonexistent 9.
        let split = tree.split(9, Axis::Horizontal, 2);

        // Assert: false is returned and the tree is unchanged.
        assert!(!split);
        assert_eq!(tree, PaneTree::new(1));
    }

    // Summary: Splitting repeatedly in the same direction lines them up in the same parent, and
    // only the split pane's spot is halved.
    #[test]
    fn splitting_same_axis_again_stays_in_same_parent() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Split 1 to the right once more to create 3.
        split(&mut tree, 1, Axis::Horizontal, 3);

        // Assert: They are 1, 3, 2 from the left, 1 and 3 use half of the original spot of 1 each,
        // and 2 is unchanged.
        assert_eq!(tree.panes(), [1, 3, 2]);
        assert_eq!(rect_of(&tree, 1).width, 250.0);
        assert_eq!(rect_of(&tree, 3).width, 250.0);
        assert_eq!(rect_of(&tree, 2).width, 500.0);
        assert_eq!(tree.layout(AREA, 0.0).dividers.len(), 2);
    }

    // Summary: Splitting in a different direction nests, and only the split pane's spot is divided
    // vertically.
    #[test]
    fn splitting_other_axis_nests() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Split 2 downward to create 3.
        split(&mut tree, 2, Axis::Vertical, 3);

        // Assert: 1 takes the full height of the left half, and 2 and 3 divide the right half top
        // and bottom.
        assert_eq!(rect_of(&tree, 1), Rect::new(0.0, 0.0, 500.0, 600.0));
        assert_eq!(rect_of(&tree, 2), Rect::new(500.0, 0.0, 500.0, 300.0));
        assert_eq!(rect_of(&tree, 3), Rect::new(500.0, 300.0, 500.0, 300.0));
    }

    // Summary: The panes' total is smaller than the area by the thickness of the dividers, and a
    // divider sits between adjacent panes.
    #[test]
    fn dividers_sit_between_panes() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Lay out with thickness 1.
        let layout = tree.layout(AREA, 1.0);

        // Assert: 1 has width 499.5, the divider has width 1 at x = 499.5, and 2 starts at x =
        // 500.5.
        assert_eq!(layout.pane(1).unwrap(), Rect::new(0.0, 0.0, 499.5, 600.0));
        assert_eq!(layout.dividers[0].line, Rect::new(499.5, 0.0, 1.0, 600.0));
        assert_eq!(layout.pane(2).unwrap(), Rect::new(500.5, 0.0, 499.5, 600.0));
    }

    // Summary: Closing a pane lets a neighbor take the freed space.
    #[test]
    fn closing_pane_gives_space_to_neighbor() {
        // Arrange: Line them up as 1, 3, 2 from the left.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 1, Axis::Horizontal, 3);

        // Act: Close the middle 3.
        let focus = tree.close(3);

        // Assert: Focus goes to 2 on the right, 1 stays at 250, and 2 takes the freed space and
        // becomes 750.
        assert_eq!(focus, Some(2));
        assert_eq!(tree.panes(), [1, 2]);
        assert_eq!(rect_of(&tree, 1).width, 250.0);
        assert_eq!(rect_of(&tree, 2).width, 750.0);
    }

    // Summary: Closing the rightmost pane moves focus to its left neighbor.
    #[test]
    fn closing_last_child_focuses_previous() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Close 2.
        let focus = tree.close(2);

        // Assert: Focus is on 1, and 1 takes the whole area.
        assert_eq!(focus, Some(1));
        assert_eq!(tree, PaneTree::new(1));
    }

    // Summary: A vertical split left with one child after closing is collapsed into its parent, and
    // horizontal splits in the same direction merge into one.
    #[test]
    fn closing_collapses_parent_and_merges_same_axis() {
        // Arrange: Line them up as 1 | ((2 | 4) / 3) (the right side is a vertical split with 2 and
        // 4 on top and 3 below).
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);
        split(&mut tree, 2, Axis::Horizontal, 4);
        assert_eq!(tree.panes(), [1, 2, 4, 3]);

        // Act: Close 3, the counterpart in the vertical split.
        tree.close(3);

        // Assert: The vertical split is gone, the horizontal splits merge into one, and 1, 2, 4
        // line up horizontally.
        let layout = tree.layout(AREA, 0.0);
        assert_eq!(layout.dividers.len(), 2);
        assert!(layout.dividers.iter().all(|d| d.path.is_empty()));
        assert!(layout.panes.iter().all(|(_, rect)| rect.height == 600.0));
        assert_eq!(layout.pane(1).unwrap().width, 500.0);
        assert_eq!(layout.pane(2).unwrap().width, 250.0);
        assert_eq!(layout.pane(4).unwrap().width, 250.0);
    }

    // Summary: When the neighbor of the closed pane is a nested split, the edge pane on the side
    // nearer the closed pane receives focus.
    #[test]
    fn closing_below_a_split_focuses_its_last_pane() {
        // Arrange: Line them up as 1 | ((2 | 4) / 3).
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);
        split(&mut tree, 2, Axis::Horizontal, 4);

        // Act: Close 3, at the bottom of the vertical split.
        let focus = tree.close(3);

        // Assert: 4, at the end of the upper horizontal row, receives focus.
        assert_eq!(focus, Some(4));
    }

    // Summary: The last remaining pane and nonexistent panes cannot be closed.
    #[test]
    fn closing_only_or_unknown_pane_does_nothing() {
        // Arrange: Build a tree with only pane 1, and a tree with two panes.
        let mut single = PaneTree::new(1);
        let mut pair = PaneTree::new(1);
        split(&mut pair, 1, Axis::Horizontal, 2);
        let before = pair.clone();

        // Act: Close 1 in the single-pane tree, and the nonexistent 9 in the two-pane tree.
        let closed_single = single.close(1);
        let closed_unknown = pair.close(9);

        // Assert: Both return None and the trees are unchanged.
        assert_eq!(closed_single, None);
        assert_eq!(closed_unknown, None);
        assert_eq!(single, PaneTree::new(1));
        assert_eq!(pair, before);
    }

    // Summary: When the neighbor of the closed pane is a split, the pane on the side nearer the
    // closed pane receives focus.
    #[test]
    fn closing_before_a_split_focuses_its_nearest_pane() {
        // Arrange: Line them up as 1 | (2 / 3).
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);

        // Act: Close 1 on the left.
        let focus = tree.close(1);

        // Assert: 2, the first in the right split, receives focus, and 2 and 3 take the whole area.
        assert_eq!(focus, Some(2));
        assert_eq!(rect_of(&tree, 2), Rect::new(0.0, 0.0, 1000.0, 300.0));
        assert_eq!(rect_of(&tree, 3), Rect::new(0.0, 300.0, 1000.0, 300.0));
    }

    // Summary: A neighbor lookup returns only panes that touch in the given direction.
    #[test]
    fn neighbor_follows_direction() {
        // Arrange: Line them up as 1 | (2 / 3).
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);

        // Act: Look up the neighbors of each pane, per direction.
        let right_of_1 = tree.neighbor(1, Direction::Right);
        let below_2 = tree.neighbor(2, Direction::Down);
        let above_3 = tree.neighbor(3, Direction::Up);
        let left_of_2 = tree.neighbor(2, Direction::Left);
        let left_of_3 = tree.neighbor(3, Direction::Left);

        // Assert: To the right of 1 is 2 (the upper one first), below 2 is 3, above 3 is 2, and to
        // the left of 2 and 3 is 1.
        assert_eq!(right_of_1, Some(2));
        assert_eq!(below_2, Some(3));
        assert_eq!(above_3, Some(2));
        assert_eq!(left_of_2, Some(1));
        assert_eq!(left_of_3, Some(1));
    }

    // Summary: When there is no neighbor in that direction, the result is None.
    #[test]
    fn neighbor_is_none_at_edge() {
        // Arrange: Line them up as 1 | (2 / 3).
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);

        // Act: Look for neighbors going outward from the edge panes. Also look in a tree with only
        // one pane.
        let outside = [
            tree.neighbor(1, Direction::Left),
            tree.neighbor(1, Direction::Up),
            tree.neighbor(2, Direction::Up),
            tree.neighbor(3, Direction::Down),
        ];
        let in_single = PaneTree::new(1).neighbor(1, Direction::Right);

        // Assert: None of them has a neighbor.
        assert_eq!(outside, [None; 4]);
        assert_eq!(in_single, None);
    }

    // Summary: When there are several neighbors, the pane with the longest shared edge is chosen.
    #[test]
    fn neighbor_prefers_longest_contact() {
        // Arrange: Build 1 on the left, and 2 (top 3/4) and 3 (bottom 1/4) stacked vertically on
        // the right.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);
        tree.drag_divider(&[1], 0, 450.0, AREA, 0.0, MIN);

        // Act: Look up the neighbor to the right of 1.
        let neighbor = tree.neighbor(1, Direction::Right);

        // Assert: Upper pane 2 touches for 450 and lower pane 3 for 150, so it is 2.
        assert_close_to(rect_of(&tree, 2).height, 450.0);
        assert_eq!(neighbor, Some(2));
    }

    // Summary: When there are several neighbors, a later pane is chosen if it touches for a longer
    // length.
    #[test]
    fn neighbor_prefers_later_pane_with_longer_contact() {
        // Arrange: Build 1 on the left, and 2 (top 150) and 3 (bottom 450) stacked vertically on
        // the right.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);
        tree.drag_divider(&[1], 0, 150.0, AREA, 0.0, MIN);
        assert_close_to(rect_of(&tree, 2).height, 150.0);

        // Act: Look up the neighbor to the right of 1.
        let neighbor = tree.neighbor(1, Direction::Right);

        // Assert: It is lower pane 3, which touches for longer.
        assert_eq!(neighbor, Some(3));
    }

    // Summary: Dragging a divider changes the widths of both neighbors, and their total does not
    // change.
    #[test]
    fn dragging_divider_moves_boundary() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Move the divider to x = 300 (divider thickness 0).
        let moved = tree.drag_divider(&[], 0, 300.0, AREA, 0.0, MIN);

        // Assert: It moves, and 1 has width 300 and 2 has width 700 (total 1000).
        assert!(moved);
        assert_close_to(rect_of(&tree, 1).width, 300.0);
        assert_close_to(rect_of(&tree, 2).width, 700.0);
        assert_close_to(rect_of(&tree, 1).width + rect_of(&tree, 2).width, 1000.0);
    }

    // Summary: A divider moves to the position where the pointer is at the center of the divider's
    // thickness.
    #[test]
    fn dragging_divider_centers_on_pointer() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Move a divider of thickness 2 to x = 301.
        tree.drag_divider(&[], 0, 301.0, AREA, 2.0, MIN);

        // Assert: 1 has width 300, and the divider line spans x = 300 to 302.
        let layout = tree.layout(AREA, 2.0);
        assert_close_to(layout.pane(1).unwrap().width, 300.0);
        assert_close_to(layout.dividers[0].line.x, 300.0);
    }

    // Summary: A divider cannot be moved to a position where either neighbor would be smaller than
    // its minimum size.
    #[test]
    fn dragging_divider_respects_minimum_size() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Move the divider beyond the left edge.
        tree.drag_divider(&[], 0, -50.0, AREA, 0.0, MIN);

        // Assert: 1 stops at its minimum width of 100.
        assert_close_to(rect_of(&tree, 1).width, 100.0);

        // Act: Move the divider beyond the right edge.
        tree.drag_divider(&[], 0, 5000.0, AREA, 0.0, MIN);

        // Assert: 2 stops at its minimum width of 100.
        assert_close_to(rect_of(&tree, 2).width, 100.0);
    }

    // Summary: The minimum size of a side that contains a nested split becomes the sum or the
    // maximum, depending on how the inner splits are arranged.
    #[test]
    fn dragging_divider_counts_nested_minimum() {
        // Arrange: Line them up as 1 | (2 / (3 | 4)) (the right side has 2 on top and a horizontal
        // row of 3 and 4 below).
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Vertical, 3);
        split(&mut tree, 3, Axis::Horizontal, 4);
        assert_eq!(tree.panes(), [1, 2, 3, 4]);

        // Act: Move the divider between 1 and the right side beyond the right edge.
        tree.drag_divider(&[], 0, 5000.0, AREA, 0.0, MIN);

        // Assert: The right side keeps the sum of the minimums of 3 and 4, 200.
        assert_close_to(rect_of(&tree, 1).width, 800.0);
    }

    // Summary: The divider of a vertical split also stops at the minimum height.
    #[test]
    fn dragging_vertical_divider_respects_minimum_height() {
        // Arrange: Split 1 downward to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Vertical, 2);

        // Act: Move the divider beyond the top edge.
        tree.drag_divider(&[], 0, -10.0, AREA, 0.0, MIN);

        // Assert: 1 stops at its minimum height of 60.
        assert_close_to(rect_of(&tree, 1).height, 60.0);
    }

    // Summary: A divider that does not exist cannot be moved.
    #[test]
    fn dragging_unknown_divider_does_nothing() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        let before = tree.clone();

        // Act: Move the divider at the nonexistent index 3.
        let moved = tree.drag_divider(&[], 3, 300.0, AREA, 0.0, MIN);

        // Assert: false is returned and the tree is unchanged.
        assert!(!moved);
        assert_eq!(tree, before);
    }

    // Summary: Equalizing makes all the children's widths of that parent equal, and does not change
    // heights inside nested splits.
    #[test]
    fn equalize_makes_siblings_equal() {
        // Arrange: Line them up as 1 | 2 | (3 / 4), and move the divider between 1 and 2 to make
        // them uneven.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);
        split(&mut tree, 2, Axis::Horizontal, 3);
        split(&mut tree, 3, Axis::Vertical, 4);
        tree.drag_divider(&[], 0, 100.0, AREA, 0.0, MIN);
        assert_ne!(rect_of(&tree, 1).width, rect_of(&tree, 2).width);

        // Act: Equalize the root split.
        let equalized = tree.equalize(&[]);

        // Assert: true is returned, the widths of 1, 2, and 3 are the area divided into three, and
        // 3 and 4 stay split vertically.
        assert!(equalized);
        let third = 1000.0 / 3.0;
        for id in [1, 2, 3] {
            assert_close_to(rect_of(&tree, id).width, third);
        }
        assert_close_to(rect_of(&tree, 4).height, 300.0);
    }

    // Summary: Equalizing something that is not a split does nothing.
    #[test]
    fn equalize_on_leaf_does_nothing() {
        // Arrange: Split 1 to the right to create 2.
        let mut tree = PaneTree::new(1);
        split(&mut tree, 1, Axis::Horizontal, 2);

        // Act: Equalize, pointing at index 0, a child that is a pane.
        let equalized = tree.equalize(&[0]);

        // Assert: false is returned.
        assert!(!equalized);
    }
}
