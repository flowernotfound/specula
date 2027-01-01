use architecture_view::Selection;
use gpui::{Context, Window};

use super::Workspace;
use super::tabs::{TabContent, new_architecture_tab};

impl Workspace {
    /// Selects the diagram tab of the window, or adds one to the focused pane. A window without a
    /// folder has no diagram.
    pub(super) fn open_architecture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let existing = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .find(|tab| matches!(tab.content, TabContent::Architecture(_)))
            .map(|tab| tab.id);
        if let Some(existing) = existing {
            self.select_tab_with_id(existing, window, cx);
            return;
        }
        let pane = self.panes.focused();
        self.cancel_selection_drag_in(pane, cx);
        let tab = new_architecture_tab(folder, Selection::default(), cx);
        self.panes.get_mut(pane).expect("pane exists").push_tab(tab);
        self.focus_active(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext};

    use architecture_view::ArchitectureView;
    use ui::assets::Icon;
    use ui::test_support::{assert_eventually, draw_frame};

    use super::super::test_support::*;
    use super::super::*;

    fn zoom(cx: &mut TestAppContext, view: &Entity<ArchitectureView>) -> f32 {
        cx.update(|cx| view.read(cx).zoom()).expect("drawn")
    }

    fn open_diagram_window(cx: &mut TestAppContext) -> (Fixture, tempfile::TempDir) {
        let fixture = setup(cx);
        let (dir, root) = architecture_project();
        open_active_window(cx, Some(&root));
        draw_frame(cx);
        (fixture, dir)
    }

    // Summary: Cmd+Shift+A adds a selected diagram tab to the focused pane, with its title, its
    // icon and the focus.
    #[gpui::test]
    fn the_key_opens_a_focused_diagram_tab(cx: &mut TestAppContext) {
        // Arrange: A window with a folder, split so that the second pane has the focus.
        let (_fixture, _dir) = open_diagram_window(cx);
        dispatch(cx, SplitRight);
        let second = focused_pane_id(cx);
        assert_eq!(pane_ids(cx).last(), Some(&second));

        // Act: Press the key, and wait for the diagram.
        type_keys(cx, "cmd-shift-a");
        wait_for_diagrams(cx);

        // Assert: The second tab of the pane is the selected diagram, with its title and icon.
        assert_eq!(tab_count(cx, second), 2);
        assert_eq!(tab_titles(cx).len(), 2);
        assert_eq!(tab_titles(cx)[1], "Architecture Diagram");
        assert_eq!(active_tab(cx), 1);
        let pane = focused_pane_id(cx);
        let id = tab_id(cx, pane, 1);
        let icon = format!("tab-icon-{id}-{}", Icon::Network.path());
        debug_bounds_of(cx, Box::leak(icon.into_boxed_str()));
        let view = architecture_views(cx)[0].clone();
        let before = zoom(cx, &view);

        // Act: Press the zoom-in key of the diagram.
        type_keys(cx, "cmd-=");

        // Assert: The diagram has the focus, so it zooms in.
        assert!(zoom(cx, &view) > before);
    }

    // Summary: Opening the diagram again selects the tab that is already there, also from another
    // pane.
    #[gpui::test]
    fn opening_again_selects_the_same_tab(cx: &mut TestAppContext) {
        // Arrange: A diagram tab with the terminal tab of its pane selected, and a second pane
        // that has the focus.
        let (_fixture, _dir) = open_diagram_window(cx);
        let first = focused_pane_id(cx);
        dispatch(cx, OpenArchitecture);
        let view = architecture_views(cx)[0].clone();
        dispatch(cx, SelectTab(0));
        dispatch(cx, SplitRight);
        assert_ne!(focused_pane_id(cx), first);

        // Act: Open the diagram.
        dispatch(cx, OpenArchitecture);

        // Assert: The focus is back on the first pane with its diagram tab, and there is no other.
        assert_eq!(focused_pane_id(cx), first);
        assert_eq!(active_tab(cx), 1);
        assert_eq!(architecture_views(cx), vec![view]);
        let second = pane_ids(cx)[1];
        assert_eq!(tab_count(cx, second), 1);
    }

    // Summary: The diagram can be opened only in a window with a folder, which is what enables its
    // menu item.
    #[gpui::test]
    fn a_window_without_a_folder_cannot_open_the_diagram(cx: &mut TestAppContext) {
        // Arrange: A window without a folder.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        draw_frame(cx);

        // Act: Ask whether the action is available, and press its key.
        let available = cx.update(|cx| cx.is_action_available(&OpenArchitecture));
        type_keys(cx, "cmd-shift-a");

        // Assert: It is not available, and there is no diagram.
        assert!(!available);
        assert!(architecture_views(cx).is_empty());

        // Act: Give the window a folder, and ask again.
        let (_dir, root) = architecture_project();
        with_workspace(cx, |workspace, window, cx| {
            workspace.replace_with_folder(root, window, cx)
        });
        draw_frame(cx);
        let available = cx.update(|cx| cx.is_action_available(&OpenArchitecture));

        // Assert: It is available.
        assert!(available);
    }

    // Summary: The diagram tab can be dragged to another pane and into a new split, and closing it
    // frees its view.
    #[gpui::test]
    fn the_diagram_tab_moves_splits_and_closes(cx: &mut TestAppContext) {
        // Arrange: A loaded diagram tab beside a second pane.
        let (_fixture, _dir) = open_diagram_window(cx);
        let first = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        let second = focused_pane_id(cx);
        focus_pane_now(cx, first);
        dispatch(cx, OpenArchitecture);
        wait_for_diagrams(cx);
        let view = architecture_views(cx)[0].clone();

        // Act: Drag the tab into the second pane.
        let from = tab_point(cx, first, 1, 0.5);
        let to = body_point(cx, second, 0.5, 0.5);
        drag_tab(cx, from, to);
        draw_frame(cx);

        // Assert: The same view is the second tab there.
        assert_eq!(tab_count(cx, first), 1);
        assert_eq!(tab_titles(cx)[1], "Architecture Diagram");
        assert_eq!(focused_pane_id(cx), second);
        assert_eq!(architecture_views(cx), vec![view.clone()]);

        // Act: Drag it to the bottom edge of that pane.
        let from = tab_point(cx, second, 1, 0.5);
        let to = body_point(cx, second, 0.5, 0.95);
        drag_tab(cx, from, to);
        draw_frame(cx);

        // Assert: It is alone in a third pane.
        assert_eq!(pane_ids(cx).len(), 3);
        let third = focused_pane_id(cx);
        assert_eq!(tab_count(cx, third), 1);
        assert_eq!(tab_titles(cx), ["Architecture Diagram"]);

        // Act: Close the tab.
        let weak = view.downgrade();
        drop(view);
        dispatch(cx, CloseTab);

        // Assert: Its pane is gone and the view is freed.
        assert_eq!(pane_ids(cx).len(), 2);
        assert!(architecture_views(cx).is_empty());
        assert_eventually(cx, "the view is not freed", |cx| {
            draw_frame(cx);
            weak.upgrade().is_none()
        });
    }

    // Summary: Splitting beside a diagram, closing it at once and opening it again leave the window
    // working.
    #[gpui::test]
    fn a_loading_diagram_can_be_split_and_closed(cx: &mut TestAppContext) {
        // Arrange: A diagram tab that was just opened.
        let (_fixture, _dir) = open_diagram_window(cx);
        let first = focused_pane_id(cx);
        dispatch(cx, OpenArchitecture);

        // Act: Split the pane, go back, and close the diagram tab at once.
        dispatch(cx, SplitDown);
        focus_pane_now(cx, first);
        dispatch(cx, CloseTab);
        dispatch(cx, OpenArchitecture);
        wait_for_diagrams(cx);

        // Assert: A new diagram loads, and both panes stay.
        assert_eq!(pane_ids(cx).len(), 2);
        assert_eq!(architecture_views(cx).len(), 1);
        let view = architecture_views(cx)[0].clone();
        let names = cx.update(|cx| view.read(cx).component_names());
        assert_eq!(names.len(), 3);
    }
}
