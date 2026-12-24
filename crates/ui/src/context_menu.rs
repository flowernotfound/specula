//! The right-click menu shared by the screens.

use gpui::prelude::FluentBuilder;
use gpui::{
    App, ClickEvent, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement,
    KeyBinding, MouseButton, ParentElement, Pixels, Point, Render, StatefulInteractiveElement,
    Styled, Subscription, Window, actions, anchored, deferred, div, px,
};

use crate::overlay::overlay_surface;
use crate::theme::{SELECTION_MARGIN_PX, Theme};

const KEY_CONTEXT: &str = "ContextMenu";
const WIDTH_PX: f32 = 200.0;
const ITEM_HEIGHT_PX: f32 = 26.0;
const ITEM_PADDING_PX: f32 = 6.0;
const FONT_SIZE_PX: f32 = 13.0;
const SEPARATOR_HEIGHT_PX: f32 = 1.0;
const SEPARATOR_MARGIN_PX: f32 = 4.0;
const WINDOW_MARGIN_PX: f32 = 8.0;

actions!(
    specula,
    [
        SelectPreviousMenuItem,
        SelectNextMenuItem,
        ConfirmMenuItem,
        CancelMenu
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPreviousMenuItem, Some(KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextMenuItem, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", ConfirmMenuItem, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", CancelMenu, Some(KEY_CONTEXT)),
    ]);
}

pub struct MenuItem<T> {
    /// Names the element of the item. The label is also found as `{id}-label:{label}`.
    pub id: &'static str,
    pub label: &'static str,
    pub enabled: bool,
    pub value: T,
}

pub enum MenuEntry<T> {
    Item(MenuItem<T>),
    Separator,
}

/// The owner drops the menu on either event. Dropping it while it has the focus gives the focus
/// back to what had it before.
pub enum ContextMenuEvent<T> {
    Chosen(T),
    Dismissed,
}

pub struct ContextMenu<T> {
    id: &'static str,
    position: Point<Pixels>,
    entries: Vec<MenuEntry<T>>,
    highlighted: Option<usize>,
    focus_handle: FocusHandle,
    previous_focus: Option<FocusHandle>,
    _subscriptions: [Subscription; 2],
}

impl<T: Copy + 'static> EventEmitter<ContextMenuEvent<T>> for ContextMenu<T> {}

impl<T: Copy + 'static> ContextMenu<T> {
    /// Takes the focus. `position` is in window coordinates.
    pub fn new(
        id: &'static str,
        position: Point<Pixels>,
        entries: Vec<MenuEntry<T>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let previous_focus = window.focused(cx);
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        // GPUI focuses a focusable element under a mouse press unless the default is prevented.
        window.prevent_default();
        let blur = cx.on_blur(&focus_handle, window, |menu, window, cx| {
            menu.dismiss(window, cx)
        });
        let release = cx.on_release_in(window, |menu, window, cx| menu.restore_focus(window, cx));
        ContextMenu {
            id,
            position,
            entries,
            highlighted: None,
            focus_handle,
            previous_focus,
            _subscriptions: [blur, release],
        }
    }

    fn restore_focus(&self, window: &mut Window, cx: &mut App) {
        if !self.focus_handle.is_focused(window) {
            return;
        }
        match &self.previous_focus {
            Some(previous) => window.focus(previous, cx),
            None => window.blur(cx),
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_focus(window, cx);
        cx.emit(ContextMenuEvent::Dismissed);
    }

    fn enabled_item(&self, index: usize) -> Option<&MenuItem<T>> {
        match self.entries.get(index) {
            Some(MenuEntry::Item(item)) if item.enabled => Some(item),
            _ => None,
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(value) = self.enabled_item(index).map(|item| item.value) else {
            return;
        };
        self.restore_focus(window, cx);
        cx.emit(ContextMenuEvent::Chosen(value));
    }

    fn highlight_adjacent(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.entries.len();
        let start = self
            .highlighted
            .unwrap_or(if forward { count.wrapping_sub(1) } else { 0 });
        let step = if forward { 1 } else { count.wrapping_sub(1) };
        let next = (1..=count)
            .map(|offset| (start + offset * step) % count)
            .find(|&index| self.enabled_item(index).is_some());
        if next.is_some() {
            self.highlighted = next;
            cx.notify();
        }
    }

    fn render_entry(
        &self,
        index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let item = match &self.entries[index] {
            MenuEntry::Item(item) => item,
            MenuEntry::Separator => {
                let id = self.id;
                return div()
                    .debug_selector(move || format!("{id}-separator"))
                    .h(px(SEPARATOR_HEIGHT_PX))
                    .mx(px(SELECTION_MARGIN_PX + ITEM_PADDING_PX))
                    .my(px(SEPARATOR_MARGIN_PX))
                    .bg(theme.border.overlay)
                    .into_any_element();
            }
        };
        let (id, label, enabled) = (item.id, item.label, item.enabled);
        let highlighted = self.highlighted == Some(index);
        div()
            .id(id)
            .debug_selector(|| id.into())
            .h(px(ITEM_HEIGHT_PX))
            .px(px(SELECTION_MARGIN_PX))
            .when(enabled, |element| {
                element
                    .cursor_pointer()
                    .on_hover(cx.listener(move |menu, hovered: &bool, _, cx| {
                        if *hovered {
                            menu.highlighted = Some(index);
                        } else if menu.highlighted == Some(index) {
                            menu.highlighted = None;
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |menu, _: &ClickEvent, window, cx| {
                        menu.choose(index, window, cx)
                    }))
            })
            .child(
                div()
                    .debug_selector(move || format!("{id}-label:{label}"))
                    .size_full()
                    .px(px(ITEM_PADDING_PX))
                    .rounded(px(theme.radius.medium))
                    .flex()
                    .items_center()
                    .text_size(px(FONT_SIZE_PX))
                    .text_color(if enabled {
                        theme.text.primary
                    } else {
                        theme.text.faint
                    })
                    .when(highlighted, |content| {
                        content
                            .debug_selector(move || format!("{id}-highlighted"))
                            .bg(theme.selection.row)
                    })
                    .child(label),
            )
            .into_any_element()
    }
}

impl<T: Copy + 'static> Render for ContextMenu<T> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let id = self.id;
        let entries: Vec<_> = (0..self.entries.len())
            .map(|index| self.render_entry(index, &theme, cx).into_any_element())
            .collect();
        deferred(
            anchored()
                .position(self.position)
                .snap_to_window_with_margin(px(WINDOW_MARGIN_PX))
                .child(
                    overlay_surface(&theme)
                        .id(id)
                        .debug_selector(|| id.into())
                        .key_context(KEY_CONTEXT)
                        .track_focus(&self.focus_handle)
                        .w(px(WIDTH_PX))
                        .cursor_default()
                        .block_mouse_except_scroll()
                        .on_action(cx.listener(|menu, _: &SelectPreviousMenuItem, _, cx| {
                            menu.highlight_adjacent(false, cx)
                        }))
                        .on_action(cx.listener(|menu, _: &SelectNextMenuItem, _, cx| {
                            menu.highlight_adjacent(true, cx)
                        }))
                        .on_action(cx.listener(|menu, _: &ConfirmMenuItem, window, cx| {
                            if let Some(index) = menu.highlighted {
                                menu.choose(index, window, cx)
                            }
                        }))
                        .on_action(
                            cx.listener(|menu, _: &CancelMenu, window, cx| {
                                menu.dismiss(window, cx)
                            }),
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down_out(
                            cx.listener(|menu, _, window, cx| menu.dismiss(window, cx)),
                        )
                        .children(entries),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::test_support::draw;

    struct Harness {
        base: FocusHandle,
        other: FocusHandle,
        menu: Option<Entity<ContextMenu<u8>>>,
        events: Option<Subscription>,
        chosen: Vec<u8>,
        dismissed: usize,
    }

    impl Harness {
        fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let item = |id, enabled, value| {
                MenuEntry::Item(MenuItem {
                    id,
                    label: id,
                    enabled,
                    value,
                })
            };
            let entries = vec![
                item("first", true, 1),
                item("disabled", false, 2),
                MenuEntry::Separator,
                item("last", true, 3),
            ];
            let menu = cx.new(|cx| {
                ContextMenu::new("menu", point(px(200.0), px(100.0)), entries, window, cx)
            });
            self.events = Some(cx.subscribe(&menu, |harness, _, event, cx| {
                harness.menu = None;
                match event {
                    ContextMenuEvent::Chosen(value) => harness.chosen.push(*value),
                    ContextMenuEvent::Dismissed => harness.dismissed += 1,
                }
                cx.notify();
            }));
            self.menu = Some(menu);
            cx.notify();
        }
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(div().track_focus(&self.base).size(px(50.0)))
                .child(div().track_focus(&self.other).size(px(50.0)))
                .children(self.menu.clone())
        }
    }

    fn open_menu(cx: &mut TestAppContext) -> (Entity<Harness>, &mut VisualTestContext) {
        cx.update(crate::test_support::install_defaults);
        cx.update(bind_keys);
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let base = cx.focus_handle();
            window.focus(&base, cx);
            Harness {
                base,
                other: cx.focus_handle(),
                menu: None,
                events: None,
                chosen: Vec::new(),
                dismissed: 0,
            }
        });
        cx.update(|window, _| window.activate_window());
        draw(cx);
        harness.update_in(cx, |harness, window, cx| harness.open(window, cx));
        draw(cx);
        (harness, cx)
    }

    fn base_has_focus(harness: &Entity<Harness>, cx: &mut VisualTestContext) -> bool {
        harness.update_in(cx, |harness, window, _| harness.base.is_focused(window))
    }

    fn keys(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        draw(cx);
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let center = cx.debug_bounds(selector).expect("drawn").center();
        cx.simulate_click(center, Modifiers::default());
        draw(cx);
    }

    // Summary: The arrow keys move over the enabled items only, wrapping at both ends.
    #[gpui::test]
    fn arrows_skip_disabled_items_and_separators(cx: &mut TestAppContext) {
        // Arrange: Open a menu with an enabled, a disabled, a separator and an enabled entry.
        let (harness, cx) = open_menu(cx);
        let mut highlighted = |pressed: &str| {
            keys(cx, pressed);
            harness.read_with(cx, |harness, cx| {
                harness.menu.as_ref().unwrap().read(cx).highlighted
            })
        };

        // Act: Press down three times, then up.
        let visited = ["down", "down", "down", "up"].map(&mut highlighted);

        // Assert: Only the first and the last entry are visited.
        assert_eq!(visited, [Some(0), Some(3), Some(0), Some(3)]);
    }

    // Summary: Up without a highlight starts at the last item, and Enter runs it and gives the
    // focus back.
    #[gpui::test]
    fn enter_runs_the_highlighted_item(cx: &mut TestAppContext) {
        // Arrange: Open the menu.
        let (harness, cx) = open_menu(cx);

        // Act: Press Enter before anything is highlighted.
        keys(cx, "enter");

        // Assert: The menu stays open and nothing runs.
        assert!(cx.debug_bounds("menu").is_some());
        assert!(harness.read_with(cx, |harness, _| harness.chosen.is_empty()));

        // Act: Press up and Enter.
        keys(cx, "up enter");

        // Assert: The last item runs, the menu closes and the focus is back.
        assert_eq!(harness.read_with(cx, |h, _| h.chosen.clone()), [3]);
        assert!(cx.debug_bounds("menu").is_none());
        assert!(base_has_focus(&harness, cx));
    }

    // Summary: Escape closes the menu without running anything and gives the focus back.
    #[gpui::test]
    fn escape_dismisses_and_restores_focus(cx: &mut TestAppContext) {
        // Arrange: Open the menu, which takes the focus.
        let (harness, cx) = open_menu(cx);
        assert!(!base_has_focus(&harness, cx));

        // Act: Press Escape.
        keys(cx, "escape");

        // Assert: The menu closes and the focus is back.
        assert!(cx.debug_bounds("menu").is_none());
        assert_eq!(harness.read_with(cx, |h, _| h.dismissed), 1);
        assert!(base_has_focus(&harness, cx));
    }

    // Summary: A press outside closes the menu and gives the focus back.
    #[gpui::test]
    fn a_press_outside_dismisses(cx: &mut TestAppContext) {
        // Arrange: Open the menu.
        let (harness, cx) = open_menu(cx);

        // Act: Click far from the menu.
        cx.simulate_click(point(px(600.0), px(500.0)), Modifiers::default());
        draw(cx);

        // Assert: The menu closes and the focus is back.
        assert!(cx.debug_bounds("menu").is_none());
        assert!(base_has_focus(&harness, cx));
    }

    // Summary: A click on a disabled item keeps the menu, and a click on an enabled one runs it.
    #[gpui::test]
    fn only_enabled_items_can_be_clicked(cx: &mut TestAppContext) {
        // Arrange: Open the menu.
        let (harness, cx) = open_menu(cx);

        // Act: Click the disabled item.
        click(cx, "disabled");

        // Assert: The menu stays and nothing runs.
        assert!(cx.debug_bounds("menu").is_some());
        assert!(harness.read_with(cx, |harness, _| harness.chosen.is_empty()));

        // Act: Click the first item.
        click(cx, "first");

        // Assert: It runs, the menu closes and the focus is back.
        assert_eq!(harness.read_with(cx, |h, _| h.chosen.clone()), [1]);
        assert!(cx.debug_bounds("menu").is_none());
        assert!(base_has_focus(&harness, cx));
    }

    // Summary: When the owner drops the menu that has the focus, the focus goes back.
    #[gpui::test]
    fn dropping_the_menu_restores_focus(cx: &mut TestAppContext) {
        // Arrange: Open the menu.
        let (harness, cx) = open_menu(cx);

        // Act: Drop it from the owner.
        harness.update(cx, |harness, cx| {
            harness.menu = None;
            cx.notify();
        });
        draw(cx);

        // Assert: The focus is back.
        assert!(base_has_focus(&harness, cx));
    }

    // Summary: When the focus moves elsewhere, the menu closes and leaves the focus there.
    #[gpui::test]
    fn losing_focus_dismisses_without_taking_it_back(cx: &mut TestAppContext) {
        // Arrange: Open the menu.
        let (harness, cx) = open_menu(cx);

        // Act: Focus another element.
        harness.update_in(cx, |harness, window, cx| window.focus(&harness.other, cx));
        draw(cx);

        // Assert: The menu closes and the other element keeps the focus.
        assert!(cx.debug_bounds("menu").is_none());
        assert!(harness.update_in(cx, |h, window, _| h.other.is_focused(window)));
    }
}
