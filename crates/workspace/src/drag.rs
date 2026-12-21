use gpui::{
    Context, DragMoveEvent, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Styled, Window, div, px,
};

use crate::pane_tree::{Axis, Divider, MinSize, PaneId, Rect};
use crate::tab_drag::{DropTarget, TabDrag, Zone, zone_highlight_rect};
use ui::theme::Theme;

use super::panes::active_after_close;
use super::tabs::Tab;
use super::{DIVIDER_GRAB_PX, DIVIDER_PX, MIN_PANE_WIDTH_PX, TAB_BAR_HEIGHT_PX, Workspace};

const DROP_LINE_WIDTH_PX: f32 = 2.0;

const MIN_PANE_HEIGHT_PX: f32 = TAB_BAR_HEIGHT_PX + 64.0;

pub(super) struct DividerDrag {
    path: Vec<usize>,
    index: usize,
    axis: Axis,
}

impl Workspace {
    fn detach_tab(&mut self, pane: PaneId, index: usize) -> Tab {
        let source = self.panes.get_mut(pane).expect("pane exists");
        let tab = source.tabs.remove(index);
        source.active = active_after_close(source.active, index, source.tabs.len());
        tab
    }

    pub(super) fn set_drop_target(&mut self, target: Option<DropTarget>, cx: &mut Context<Self>) {
        if self.drop_target != target {
            self.drop_target = target;
            cx.notify();
        }
    }

    fn drop_tab(&mut self, drag: &TabDrag, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.drop_target.take() {
            self.move_tab(drag.tab, target, window, cx);
        }
        cx.notify();
    }

    pub(super) fn cancel_tab_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_active_drag(window);
        self.set_drop_target(None, cx);
    }

    pub(super) fn move_tab(
        &mut self,
        tab_id: u64,
        target: DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((source, from)) = self.locate_tab(tab_id) else {
            return;
        };
        let dest = target.pane();
        let Some(dest_len) = self.panes.get(dest).map(|pane| pane.tabs.len()) else {
            return;
        };
        let index = match target {
            DropTarget::Tab { index, .. } => Some(index.min(dest_len)),
            DropTarget::Zone {
                zone: Zone::Center, ..
            } => Some(dest_len),
            DropTarget::Zone {
                zone: Zone::Edge(_),
                ..
            } => None,
        };
        if index.is_none() && source == dest && dest_len == 1 {
            return;
        }
        self.cancel_selection_drag_in(source, cx);
        self.cancel_selection_drag_in(dest, cx);
        let landed = match (index, target) {
            (Some(index), _) if source == dest => {
                let pane = self.panes.get_mut(dest).expect("pane exists");
                let tab = pane.tabs.remove(from);
                let at = if from < index { index - 1 } else { index };
                pane.tabs.insert(at, tab);
                pane.active = at;
                dest
            }
            (Some(index), _) => {
                let tab = self.detach_tab(source, from);
                let pane = self.panes.get_mut(dest).expect("pane exists");
                pane.tabs.insert(index, tab);
                pane.active = index;
                self.close_pane_if_empty(source);
                dest
            }
            (
                None,
                DropTarget::Zone {
                    zone: Zone::Edge(side),
                    ..
                },
            ) => {
                let Some(new) = self.panes.split_toward(dest, side) else {
                    return;
                };
                let tab = self.detach_tab(source, from);
                self.panes.get_mut(new).expect("pane exists").push_tab(tab);
                self.close_pane_if_empty(source);
                new
            }
            (None, _) => return,
        };
        self.focus_pane(landed, window, cx);
    }

    fn start_divider_drag(
        &mut self,
        divider: &Divider,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        if click_count >= 2 {
            self.panes.equalize(&divider.path);
        } else {
            self.divider_drag = Some(DividerDrag {
                path: divider.path.clone(),
                index: divider.index,
                axis: divider.axis,
            });
        }
        cx.notify();
    }

    fn drag_divider_to(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.divider_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.divider_drag = None;
            cx.notify();
            return;
        }
        let pointer = match drag.axis {
            Axis::Horizontal => f32::from(event.position.x),
            Axis::Vertical => f32::from(event.position.y),
        };
        let min = MinSize {
            width: MIN_PANE_WIDTH_PX,
            height: MIN_PANE_HEIGHT_PX,
        };
        if self.panes.drag_divider(
            &drag.path,
            drag.index,
            pointer,
            self.pane_area(window, cx),
            DIVIDER_PX,
            min,
        ) {
            cx.notify();
        }
    }

    pub(super) fn render_drop_overlay(
        &self,
        pane_id: PaneId,
        rect: &Rect,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let body = Rect::new(
            0.0,
            TAB_BAR_HEIGHT_PX,
            rect.width,
            (rect.height - TAB_BAR_HEIGHT_PX).max(0.0),
        );
        let mut overlay = div()
            .id(("pane-drop", pane_id))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_drop::<TabDrag>(
                cx.listener(|this, drag: &TabDrag, window, cx| this.drop_tab(drag, window, cx)),
            );
        match self.drop_target.filter(|target| target.pane() == pane_id) {
            Some(DropTarget::Tab { line_x, .. }) => {
                overlay = overlay.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(line_x - rect.x - DROP_LINE_WIDTH_PX / 2.0))
                        .w(px(DROP_LINE_WIDTH_PX))
                        .h(px(TAB_BAR_HEIGHT_PX))
                        .bg(theme.accent.primary),
                );
            }
            Some(DropTarget::Zone { zone, .. }) => {
                let area = zone_highlight_rect(&body, zone);
                overlay = overlay.child(
                    div()
                        .absolute()
                        .left(px(area.x))
                        .top(px(area.y))
                        .w(px(area.width))
                        .h(px(area.height))
                        .bg(theme.accent.primary_soft),
                );
            }
            None => {}
        }
        overlay
    }

    pub(super) fn render_divider(
        &self,
        number: usize,
        divider: &Divider,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let grab = (DIVIDER_GRAB_PX - DIVIDER_PX) / 2.0;
        let line = divider.line;
        let element = div().id(("divider", number as u64)).absolute().occlude();
        let element = match divider.axis {
            Axis::Horizontal => element
                .left(px(line.x - grab))
                .top(px(line.y))
                .w(px(line.width + 2.0 * grab))
                .h(px(line.height))
                .cursor_col_resize(),
            Axis::Vertical => element
                .left(px(line.x))
                .top(px(line.y - grab))
                .w(px(line.width))
                .h(px(line.height + 2.0 * grab))
                .cursor_row_resize(),
        };
        let divider = divider.clone();
        element.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.start_divider_drag(&divider, event.click_count, cx)
            }),
        )
    }

    pub(super) fn render_drag_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let axis = match &self.divider_drag {
            Some(drag) => drag.axis,
            None if self.sidebar_drag => Axis::Horizontal,
            None => return None,
        };
        let overlay = div()
            .id("divider-drag")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude();
        let overlay = match axis {
            Axis::Horizontal => overlay.cursor_col_resize(),
            Axis::Vertical => overlay.cursor_row_resize(),
        };
        Some(
            overlay
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                    this.drag_divider_to(event, window, cx);
                    this.drag_sidebar_to(event, window, cx);
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.divider_drag = None;
                        this.sidebar_drag = false;
                        cx.notify();
                    }),
                ),
        )
    }
}

pub(super) fn end_of_bar_target(
    pane: PaneId,
) -> impl Fn(&mut Workspace, &DragMoveEvent<TabDrag>, &mut Window, &mut Context<Workspace>) + 'static
{
    move |workspace, event, _, cx| {
        if !event.bounds.contains(&event.event.position) {
            return;
        }
        let Some(len) = workspace.panes.get(pane).map(|pane| pane.tabs.len()) else {
            return;
        };
        let target = DropTarget::Tab {
            pane,
            index: len,
            line_x: f32::from(event.bounds.left()),
        };
        workspace.set_drop_target(Some(target), cx);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use gpui::{EntityId, Modifiers, MouseDownEvent, TestAppContext, point, px};

    use crate::pane_tree::{Direction, PaneId};
    use crate::tab_drag::DropTarget;
    use ui::test_support::{assert_eventually, draw_frame};

    use super::super::test_support::*;
    use super::super::*;
    use super::*;

    // Summary: Dragging a divider changes the sizes of both neighboring panes and the terminal
    // column counts, and the drag ends.
    #[gpui::test]
    fn dragging_divider_resizes_panes_and_grids(cx: &mut TestAppContext) {
        // Arrange: Split to the right so the left and right panes are half each.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        let divider_x = pane_rect(cx, left).x + pane_rect(cx, left).width + DIVIDER_PX / 2.0;
        let half = pane_rect(cx, left).width;

        // Act: Drag the divider 100 to the left.
        drag_divider_to_x(cx, divider_x, divider_x - 100.0, 200.0);

        // Assert: The left pane becomes 100 narrower and the right 100 wider, the terminal column
        // counts follow, and the drag has ended.
        assert!((pane_rect(cx, left).width - (half - 100.0)).abs() < 1.0);
        assert!((pane_rect(cx, right).width - (half + 100.0)).abs() < 1.0);
        for pane in [left, right] {
            let rect = pane_rect(cx, pane);
            assert_eq!(terminal_grid(cx, pane), expected_grid(cx, rect));
        }
        assert!(with_workspace(cx, |w, _, _| w.divider_drag.is_none()));
    }

    // Summary: Double-clicking a divider makes the panes of the same parent equal in width.
    #[gpui::test]
    fn double_clicking_divider_equalizes_panes(cx: &mut TestAppContext) {
        // Arrange: Split to the right and move the divider 100 to the left to make them uneven.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        let divider_x = pane_rect(cx, left).x + pane_rect(cx, left).width + DIVIDER_PX / 2.0;
        drag_divider_to_x(cx, divider_x, divider_x - 100.0, 200.0);
        assert!((pane_rect(cx, left).width - pane_rect(cx, right).width).abs() > 100.0);
        let moved_x = pane_rect(cx, left).x + pane_rect(cx, left).width + DIVIDER_PX / 2.0;

        // Act: Double-click the divider.
        click(cx, moved_x, 200.0, 2);

        // Assert: The left and right panes have the same width.
        assert!((pane_rect(cx, left).width - pane_rect(cx, right).width).abs() < 1.0);
    }

    // Summary: A divider cannot be moved to where a pane would be smaller than the minimum size.
    #[gpui::test]
    fn dragging_divider_stops_at_minimum_pane_width(cx: &mut TestAppContext) {
        // Arrange: Split to the right.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let divider_x = pane_rect(cx, left).x + pane_rect(cx, left).width + DIVIDER_PX / 2.0;

        // Act: Drag the divider to the left edge.
        drag_divider_to_x(cx, divider_x, 1.0, 200.0);

        // Assert: The width of the left pane stops at the minimum.
        assert!((pane_rect(cx, left).width - MIN_PANE_WIDTH_PX).abs() < 1.0);
    }

    // Summary: Pressing the pane side of the divider's grab margin only starts a divider drag, and
    // focus does not move to the pane underneath.
    #[gpui::test]
    fn pressing_divider_grab_area_keeps_focus(cx: &mut TestAppContext) {
        // Arrange: Split to the right (the right pane has focus).
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        let divider_x = pane_rect(cx, left).x + pane_rect(cx, left).width;

        // Act: Press the side of the divider's grab margin that overlaps the left pane.
        send_mouse(
            cx,
            MouseDownEvent {
                position: point(px(divider_x - 1.5), px(200.0)),
                modifiers: Modifiers::none(),
                button: gpui::MouseButton::Left,
                click_count: 1,
                first_mouse: false,
            },
        );

        // Assert: A divider drag starts, and focus stays on the right pane.
        assert!(with_workspace(cx, |w, _, _| w.divider_drag.is_some()));
        assert_eq!(focused_pane_id(cx), right);
    }

    // Summary: If a pane closes while a divider is being dragged, the drag ends.
    #[gpui::test]
    fn closing_pane_ends_divider_drag(cx: &mut TestAppContext) {
        // Arrange: Split to the right and keep holding the divider.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let divider_x = pane_rect(cx, left).x + pane_rect(cx, left).width;
        send_mouse(
            cx,
            MouseDownEvent {
                position: point(px(divider_x), px(200.0)),
                modifiers: Modifiers::none(),
                button: gpui::MouseButton::Left,
                click_count: 1,
                first_mouse: false,
            },
        );
        assert!(with_workspace(cx, |w, _, _| w.divider_drag.is_some()));

        // Act: Close the last tab of the focused pane to close the pane.
        dispatch(cx, CloseTab);

        // Assert: There is one pane, and the divider drag has ended.
        assert_eq!(pane_ids(cx).len(), 1);
        assert!(with_workspace(cx, |w, _, _| w.divider_drag.is_none()));
    }

    fn pane_terminals(cx: &mut TestAppContext, pane: PaneId) -> Vec<EntityId> {
        with_workspace(cx, |workspace, _, _| {
            workspace.panes[pane]
                .tabs
                .iter()
                .map(|tab| tab.terminal().unwrap().entity_id())
                .collect()
        })
    }

    fn pane_active(cx: &mut TestAppContext, pane: PaneId) -> usize {
        with_workspace(cx, |workspace, _, _| workspace.panes[pane].active)
    }

    fn open_tabs(cx: &mut TestAppContext, fixture: &Fixture, count: usize) -> Vec<String> {
        open_active_window(cx, None);
        started(fixture, 1);
        for opened in 2..=count {
            dispatch(cx, NewTab);
            started(fixture, opened);
        }
        started(fixture, count)
            .into_iter()
            .map(|(pid, _)| pid)
            .collect()
    }

    fn open_left_with_two_tabs_and_right_with_one(
        cx: &mut TestAppContext,
        fixture: &Fixture,
    ) -> (PaneId, PaneId, Vec<String>) {
        let mut pids = open_tabs(cx, fixture, 2);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        pids.push(started(fixture, 3)[2].0.clone());
        (left, right, pids)
    }

    // Summary: Dropping a tab at another position in the same pane reorders it, and the shells keep
    // running as the same processes.
    #[gpui::test]
    fn dropping_tab_in_same_bar_reorders_and_keeps_shells(cx: &mut TestAppContext) {
        // Arrange: Open three tabs.
        let fixture = setup(cx);
        let pids = open_tabs(cx, &fixture, 3);
        let pane = focused_pane_id(cx);
        let ids = pane_terminals(cx, pane);

        // Act: Drag the first tab and drop it on the left half of the third tab.
        let from = tab_point(cx, pane, 0, 0.3);
        let to = tab_point(cx, pane, 2, 0.2);
        drag_tab(cx, from, to);

        // Assert: The first tab moves to the second position and that tab is selected.
        assert_eq!(pane_terminals(cx, pane), [ids[1], ids[0], ids[2]]);
        assert_eq!(pane_active(cx, pane), 1);
        assert!(!dragging(cx));

        // Assert: The three shells keep running as the same processes.
        assert!(pids.iter().all(|pid| is_alive(pid)));
        assert_eq!(started(&fixture, 3).len(), 3);
    }

    // Summary: Dropping on an empty area of the tab bar moves the tab to the end of that pane's
    // tabs.
    #[gpui::test]
    fn dropping_tab_on_empty_part_of_bar_moves_it_to_the_end(cx: &mut TestAppContext) {
        // Arrange: Open three tabs.
        let fixture = setup(cx);
        open_tabs(cx, &fixture, 3);
        let pane = focused_pane_id(cx);
        let ids = pane_terminals(cx, pane);

        // Act: Drop the first tab on the empty area to the right of the three tabs.
        let from = tab_point(cx, pane, 0, 0.3);
        let to = tab_point(cx, pane, 3, 0.5);
        drag_tab(cx, from, to);

        // Assert: The first tab moves to the end.
        assert_eq!(pane_terminals(cx, pane), [ids[1], ids[2], ids[0]]);
    }

    // Summary: Dropping on the tab bar of another pane moves the tab to that position, and focus
    // moves to the destination pane.
    #[gpui::test]
    fn dropping_tab_on_other_bar_moves_it_there_and_focuses_that_pane(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right, and return focus
        // to the left.
        let fixture = setup(cx);
        let (left, right, pids) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        dispatch(cx, FocusPaneLeft);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);

        // Act: Drag the first tab on the left and drop it on the left half of the right tab.
        let from = tab_point(cx, left, 0, 0.3);
        let to = tab_point(cx, right, 0, 0.2);
        drag_tab(cx, from, to);

        // Assert: The right tabs are in the order [moved tab, original tab], and the moved tab is
        // selected.
        assert_eq!(pane_terminals(cx, right), [left_ids[0], right_ids[0]]);
        assert_eq!(pane_active(cx, right), 0);
        assert_eq!(pane_terminals(cx, left), [left_ids[1]]);

        // Assert: Focus is on the right pane, its terminal receives input, and the shell is
        // running.
        assert_eq!(focused_pane_id(cx), right);
        assert!(focused_terminal_has_focus(cx));
        assert!(pids.iter().all(|pid| is_alive(pid)));
    }

    // Summary: Moving the last tab of a pane to the tab bar of another pane closes the original
    // pane, and the shell keeps running.
    #[gpui::test]
    fn dropping_last_tab_of_a_pane_closes_that_pane(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, pids) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);

        // Act: Drop the only tab on the right on the right half of the second tab in the left tab
        // bar.
        let from = tab_point(cx, right, 0, 0.3);
        let to = tab_point(cx, left, 1, 0.8);
        drag_tab(cx, from, to);

        // Assert: The right pane closes, the left has three tabs, and the moved tab is at the end
        // and selected.
        assert_eq!(pane_ids(cx), [left]);
        assert_eq!(
            pane_terminals(cx, left),
            [left_ids[0], left_ids[1], right_ids[0]]
        );
        assert_eq!(pane_active(cx, left), 2);
        assert_eq!(focused_pane_id(cx), left);

        // Assert: The three shells are running.
        assert!(pids.iter().all(|pid| is_alive(pid)));
    }

    // Summary: Dropping on the center of a pane moves the tab to the end of that pane's tabs.
    #[gpui::test]
    fn dropping_tab_on_pane_center_appends_it(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, _) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);

        // Act: Drop the first tab on the left onto the center of the right pane.
        let from = tab_point(cx, left, 0, 0.3);
        let to = body_point(cx, right, 0.5, 0.5);
        drag_tab(cx, from, to);

        // Assert: It moves to the end of the right tabs and the moved tab is selected.
        assert_eq!(pane_terminals(cx, right), [right_ids[0], left_ids[0]]);
        assert_eq!(pane_active(cx, right), 1);

        // Assert: There are still two panes, and the right has focus.
        assert_eq!(pane_ids(cx).len(), 2);
        assert_eq!(focused_pane_id(cx), right);
    }

    // Summary: Dropping on the top, bottom, left, or right edge of a pane splits in that direction
    // and puts the tab in the new pane.
    #[gpui::test]
    fn dropping_tab_on_edge_splits_toward_that_side(cx: &mut TestAppContext) {
        // Arrange: A table of directions and drop positions (as ratios of the pane body's width and
        // height).
        let cases = [
            ("左", Direction::Left, 0.05, 0.5),
            ("右", Direction::Right, 0.95, 0.5),
            ("上", Direction::Up, 0.5, 0.05),
            ("下", Direction::Down, 0.5, 0.95),
        ];
        for (name, side, fx, fy) in cases {
            // Arrange: Open two tabs.
            let fixture = setup(cx);
            open_tabs(cx, &fixture, 2);
            let pane = focused_pane_id(cx);
            let ids = pane_terminals(cx, pane);
            let before = pane_rect(cx, pane);

            // Act: Drop the first tab on that edge of the pane.
            let from = tab_point(cx, pane, 0, 0.3);
            let to = body_point(cx, pane, fx, fy);
            drag_tab(cx, from, to);

            // Assert: There are two panes, and the new pane holds that tab and has focus.
            assert_eq!(pane_ids(cx).len(), 2, "{name}");
            let created = focused_pane_id(cx);
            assert_ne!(created, pane, "{name}");
            assert_eq!(pane_terminals(cx, created), [ids[0]], "{name}");
            assert_eq!(pane_terminals(cx, pane), [ids[1]], "{name}");
            assert!(focused_terminal_has_focus(cx), "{name}");

            // Assert: The new pane is placed in that direction of the original pane, at a smaller
            // size.
            let new_rect = pane_rect(cx, created);
            let old_rect = pane_rect(cx, pane);
            match side {
                Direction::Left => {
                    assert!(new_rect.x + new_rect.width <= old_rect.x + 1.0, "{name}")
                }
                Direction::Right => {
                    assert!(old_rect.x + old_rect.width <= new_rect.x + 1.0, "{name}")
                }
                Direction::Up => {
                    assert!(new_rect.y + new_rect.height <= old_rect.y + 1.0, "{name}")
                }
                Direction::Down => {
                    assert!(old_rect.y + old_rect.height <= new_rect.y + 1.0, "{name}")
                }
            }
            assert!(
                new_rect.width * new_rect.height < before.width * before.height,
                "{name}"
            );
            close_first_window(cx);
        }
    }

    // Summary: Dropping the last tab of another pane on that pane's edge splits in that direction,
    // and the original pane closes.
    #[gpui::test]
    fn dropping_last_tab_on_other_panes_edge_splits_it_and_closes_source(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, pids) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);

        // Act: Drop the only tab on the right onto the bottom edge of the left pane.
        let from = tab_point(cx, right, 0, 0.3);
        let to = body_point(cx, left, 0.5, 0.95);
        drag_tab(cx, from, to);

        // Assert: The right pane closes, and a new pane with only that tab appears below the left
        // pane.
        let created = focused_pane_id(cx);
        assert_eq!(pane_ids(cx).len(), 2);
        assert!(!pane_ids(cx).contains(&right));
        assert_eq!(pane_terminals(cx, created), [right_ids[0]]);
        assert_eq!(pane_terminals(cx, left), left_ids);
        assert!(pane_rect(cx, created).y > pane_rect(cx, left).y);

        // Assert: The shell is running.
        assert!(pids.iter().all(|pid| is_alive(pid)));
    }

    // Summary: Dropping a pane that has one tab onto its own edge does not change the layout.
    #[gpui::test]
    fn dropping_only_tab_on_own_edge_changes_nothing(cx: &mut TestAppContext) {
        // Arrange: Open one pane that has one tab.
        let fixture = setup(cx);
        open_tabs(cx, &fixture, 1);
        let pane = focused_pane_id(cx);
        let ids = pane_terminals(cx, pane);

        // Act: Drop that tab onto the right edge of its own pane.
        let from = tab_point(cx, pane, 0, 0.3);
        let to = body_point(cx, pane, 0.95, 0.5);
        drag_tab(cx, from, to);

        // Assert: It is still the same single pane, with the same tab.
        assert_eq!(pane_ids(cx), [pane]);
        assert_eq!(pane_terminals(cx, pane), ids);
        assert_eq!(focused_pane_id(cx), pane);
    }

    // Summary: Releasing outside the window changes nothing.
    #[gpui::test]
    fn releasing_outside_window_changes_nothing(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, _) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);

        // Act: Drag a left tab outside the window and release.
        let from = tab_point(cx, left, 0, 0.3);
        drag_tab(cx, from, (-50.0, -50.0));

        // Assert: The drag has ended.
        assert!(!dragging(cx));

        // Assert: The tab layout is unchanged.
        assert_eq!(pane_terminals(cx, left), left_ids);
        assert_eq!(pane_terminals(cx, right), right_ids);
    }

    // Summary: Releasing over a pane without moving, after leaving the drop target, changes
    // nothing.
    #[gpui::test]
    fn releasing_without_a_target_changes_nothing(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, _) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);
        let from = tab_point(cx, left, 0, 0.3);
        let inside = body_point(cx, right, 0.5, 0.5);

        // Act: Move a left tab to the center of the right pane, take it outside the window, and
        // then release at the center position of the right pane.
        start_tab_drag(cx, from);
        mouse_move(cx, inside.0, inside.1, true);
        mouse_move(cx, -50.0, -50.0, true);
        mouse_up(cx, inside.0, inside.1);

        // Assert: The tab layout is unchanged.
        assert_eq!(pane_terminals(cx, left), left_ids);
        assert_eq!(pane_terminals(cx, right), right_ids);
    }

    // Summary: Pressing Escape cancels the drag, and releasing afterward changes nothing.
    #[gpui::test]
    fn escape_cancels_tab_drag(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, _) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);

        // Arrange: Drag a left tab and move it over the right pane.
        let from = tab_point(cx, left, 0, 0.3);
        let inside = body_point(cx, right, 0.5, 0.5);
        start_tab_drag(cx, from);
        mouse_move(cx, inside.0, inside.1, true);
        assert!(dragging(cx));

        // Act: Press Escape.
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "escape");

        // Assert: The drag has ended.
        assert!(!dragging(cx));

        // Act: Release the mouse button.
        mouse_up(cx, inside.0, inside.1);

        // Assert: The tab layout is unchanged.
        assert_eq!(pane_terminals(cx, left), left_ids);
        assert_eq!(pane_terminals(cx, right), right_ids);
    }

    // Summary: Escape when not dragging is not a cancel and reaches the terminal.
    #[gpui::test]
    fn escape_without_drag_reaches_terminal(cx: &mut TestAppContext) {
        // Arrange: Open a shell that puts the terminal in raw mode and writes out the first byte in
        // hexadecimal.
        let fixture = setup_with_script(
            cx,
            "stty raw -echo; echo \"$$ $(pwd -P)\" >> \"$LOG\"; dd bs=1 count=1 2>/dev/null | od -An -tx1 > \"$LOG.byte\"; sleep 60",
        );
        open_active_window(cx, None);
        started(&fixture, 1);
        let output = PathBuf::from(format!("{}.byte", fixture.log.display()));

        // Act: Press Escape without dragging.
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "escape");

        // Assert: The shell receives 1b (ESC).
        assert_eventually(cx, "the condition was not met", |_| {
            fs::read_to_string(&output).is_ok_and(|text| text.trim() == "1b")
        });
    }

    // Summary: If the shell of the dragged tab ends during the drag, releasing does nothing and the
    // other tabs remain as they are.
    #[gpui::test]
    fn releasing_after_dragged_shell_exits_changes_nothing_else(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, pids) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);
        let from = tab_point(cx, left, 0, 0.3);
        let inside = body_point(cx, right, 0.5, 0.5);

        // Arrange: Move the first left tab to the center of the right pane.
        start_tab_drag(cx, from);
        mouse_move(cx, inside.0, inside.1, true);

        // Act: End the shell of the tab being dragged.
        kill(&pids[0]);
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            tab_count(cx, left) == 1
        });

        // Assert: The left has one tab.
        assert_eq!(pane_terminals(cx, left), [left_ids[1]]);

        // Act: Release the mouse button.
        mouse_up(cx, inside.0, inside.1);

        // Assert: The right pane is unchanged, and there are still two panes.
        assert_eq!(pane_terminals(cx, right), right_ids);
        assert_eq!(pane_ids(cx).len(), 2);
    }

    // Summary: If the drop-target pane closes during the drag, releasing does not move the tab, and
    // it stays in the original pane.
    #[gpui::test]
    fn releasing_after_target_pane_closed_changes_nothing(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, _) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let from = tab_point(cx, left, 0, 0.3);
        let inside = body_point(cx, right, 0.5, 0.5);

        // Arrange: Move the first left tab to the center of the right pane.
        start_tab_drag(cx, from);
        mouse_move(cx, inside.0, inside.1, true);

        // Act: Close the tab of the right pane to remove the right pane.
        with_workspace(cx, |workspace, window, cx| {
            workspace.remove_tab(right, 0, window, cx)
        });
        draw_frame(cx);
        assert_eq!(pane_ids(cx), [left]);

        // Act: Release the mouse button.
        mouse_up(cx, inside.0, inside.1);

        // Assert: The tabs of the left pane are unchanged.
        assert_eq!(pane_terminals(cx, left), left_ids);
        assert_eq!(pane_ids(cx), [left]);
    }

    // Summary: Pressing a button inside the terminal and moving does not become a tab drag but a
    // selection drag.
    #[gpui::test]
    fn dragging_inside_terminal_selects_text_not_tab(cx: &mut TestAppContext) {
        // Arrange: Build two panes with two tabs on the left and one on the right.
        let fixture = setup(cx);
        let (left, right, _) = open_left_with_two_tabs_and_right_with_one(cx, &fixture);
        let left_ids = pane_terminals(cx, left);
        let right_ids = pane_terminals(cx, right);
        let from = body_point(cx, right, 0.3, 0.3);
        let to = body_point(cx, left, 0.5, 0.5);

        // Act: Press inside the terminal of the right pane and move a little.
        mouse_down(cx, from.0, from.1);
        mouse_move(cx, from.0 + 20.0, from.1 + 20.0, true);

        // Assert: A selection drag starts, and it is not a tab drag.
        let selecting = with_workspace(cx, |workspace, _, cx| {
            workspace.panes[right]
                .active_terminal()
                .unwrap()
                .read(cx)
                .is_dragging_selection()
        });
        assert!(selecting);
        assert!(!dragging(cx));

        // Act: Move to the left pane and release.
        mouse_move(cx, to.0, to.1, true);
        mouse_up(cx, to.0, to.1);

        // Assert: The tab layout is unchanged.
        assert_eq!(pane_terminals(cx, left), left_ids);
        assert_eq!(pane_terminals(cx, right), right_ids);
    }

    // Summary: Pressing a tab and releasing without moving selects that tab and does not become a
    // drag.
    #[gpui::test]
    fn clicking_tab_without_moving_selects_it(cx: &mut TestAppContext) {
        // Arrange: Open two tabs.
        let fixture = setup(cx);
        open_tabs(cx, &fixture, 2);
        let pane = focused_pane_id(cx);
        let ids = pane_terminals(cx, pane);

        // Act: Press the first tab and release without moving.
        let point = tab_point(cx, pane, 0, 0.3);
        click(cx, point.0, point.1, 1);

        // Assert: The first tab is selected, the order is unchanged, and it does not become a drag.
        assert_eq!(pane_active(cx, pane), 0);
        assert_eq!(pane_terminals(cx, pane), ids);
        assert!(!dragging(cx));
    }

    // Summary: Wherever the cursor is over the tab bar, the insertion line for the end does not
    // appear at the left edge of the pane.
    #[gpui::test]
    fn append_line_in_tab_bar_is_never_at_pane_left_edge(cx: &mut TestAppContext) {
        // Arrange: Open two tabs and start dragging the first tab.
        let fixture = setup(cx);
        open_tabs(cx, &fixture, 2);
        let pane = focused_pane_id(cx);
        let rect = pane_rect(cx, pane);
        let from = tab_point(cx, pane, 0, 0.3);
        start_tab_drag(cx, from);
        let mut x = rect.x + 20.0;
        while x < rect.x + rect.width - 1.0 {
            // Act: Move to positions over the tab bar.
            mouse_move(cx, x, rect.y + 1.0, true);

            // Assert: For an insertion at the end, the line is to the right of the left edge of the
            // pane.
            let target = with_workspace(cx, |workspace, _, _| workspace.drop_target);
            let Some(DropTarget::Tab { index, line_x, .. }) = target else {
                panic!("x = {x}: {target:?}");
            };
            if index == 2 {
                assert!(line_x > rect.x, "x = {x}: {line_x}");
            }
            x += 37.0;
        }
    }

    // Summary: Dragging a file tab to the center of another pane makes it a tab of that pane, and
    // the file's pane closes.
    #[gpui::test]
    fn dragging_file_tab_to_terminal_pane_moves_it(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in a regular tab.
        let _fixture = open_viewer_window(cx);
        let terminal_pane = focused_pane_id(cx);
        open_pinned(cx, "a.txt");
        let file_pane = only_file_pane(cx);
        wait_for_files_loaded(cx);

        // Act: Drag the file tab to the center of the terminal pane.
        let from = tab_point(cx, file_pane, 0, 0.3);
        let to = body_point(cx, terminal_pane, 0.5, 0.5);
        drag_tab(cx, from, to);

        // Assert: There is one pane, the file tab is placed after the terminal tab, and it has
        // focus.
        assert_eq!(pane_ids(cx), [terminal_pane]);
        assert_eq!(tab_count(cx, terminal_pane), 2);
        assert!(with_workspace(cx, |workspace, _, _| {
            workspace.panes[terminal_pane]
                .tabs
                .last()
                .is_some_and(|tab| tab.file().is_some())
        }));
        assert_eq!(file_tabs(cx, terminal_pane), [("a.txt".to_owned(), false)]);
        assert_eq!(active_file(cx, terminal_pane).as_deref(), Some("a.txt"));
        assert!(file_view_has_focus(cx));
    }

    // Summary: Dragging a file tab to the right edge of a pane splits it and makes it a tab of the
    // new pane.
    #[gpui::test]
    fn dragging_file_tab_to_edge_splits_pane(cx: &mut TestAppContext) {
        // Arrange: Open two files in regular tabs.
        let _fixture = open_viewer_window(cx);
        open_pinned(cx, "a.txt");
        open_pinned(cx, "b.txt");
        let file_pane = only_file_pane(cx);

        // Act: Drag the first tab to the right edge of the same pane.
        let from = tab_point(cx, file_pane, 0, 0.3);
        let to = body_point(cx, file_pane, 0.95, 0.5);
        drag_tab(cx, from, to);

        // Assert: The panes increase, with `b.txt` in the original pane and `a.txt` in the new
        // pane.
        assert_eq!(pane_ids(cx).len(), 3);
        assert_eq!(file_tabs(cx, file_pane), [("b.txt".to_owned(), false)]);
        let moved = focused_pane_id(cx);
        assert_ne!(moved, file_pane);
        assert_eq!(file_tabs(cx, moved), [("a.txt".to_owned(), false)]);
    }

    // Summary: Between two panes split to the right there is a separator of width `DIVIDER_PX`.
    #[gpui::test]
    fn split_panes_are_separated_by_the_divider_width(cx: &mut TestAppContext) {
        // Arrange: Split to the right.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);

        // Act & Assert: The gap between the right edge of the left pane and the left edge of the
        // right pane is `DIVIDER_PX`.
        let (left_rect, right_rect) = (pane_rect(cx, left), pane_rect(cx, right));
        assert_eq!(right_rect.x - (left_rect.x + left_rect.width), DIVIDER_PX);
    }
}
