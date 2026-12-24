//! The right-click menu shared by the screens.

use gpui::prelude::FluentBuilder;
use gpui::{
    App, ClickEvent, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement,
    KeyBinding, MouseButton, MouseDownEvent, NoAction, ParentElement, Pixels, Point, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, actions, anchored, deferred, div, px,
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
const BUTTONS: [MouseButton; 3] = [MouseButton::Left, MouseButton::Middle, MouseButton::Right];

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
        KeyBinding::new("left", NoAction, Some(KEY_CONTEXT)),
        KeyBinding::new("right", NoAction, Some(KEY_CONTEXT)),
    ]);
}

pub struct MenuItem<T> {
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
    /// The button of a press outside, from the press until its release.
    pressed_outside: Option<MouseButton>,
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
            pressed_outside: None,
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

    /// The menu closes on the release, so that neither half of the click reaches what is under it.
    fn press_outside(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.pressed_outside = Some(event.button);
        cx.stop_propagation();
    }

    fn release(&mut self, button: MouseButton, window: &mut Window, cx: &mut Context<Self>) {
        if self.pressed_outside == Some(button) {
            cx.stop_propagation();
            self.dismiss(window, cx);
        }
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
                    .when(highlighted, |content| content.bg(theme.selection.row))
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
        let mut surface = overlay_surface(&theme)
            .id(id)
            .on_mouse_down_out(cx.listener(|menu, event, _, cx| menu.press_outside(event, cx)));
        for button in BUTTONS {
            surface = surface
                .on_mouse_up(
                    button,
                    cx.listener(move |menu, _, window, cx| menu.release(button, window, cx)),
                )
                .on_mouse_up_out(
                    button,
                    cx.listener(move |menu, _, window, cx| menu.release(button, window, cx)),
                );
        }
        deferred(
            anchored()
                .position(self.position)
                .snap_to_window_with_margin(px(WINDOW_MARGIN_PX))
                .child(
                    surface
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
        position: Point<Pixels>,
        /// Presses and releases that reached the element under the menu.
        presses: usize,
        releases: usize,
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
            let menu = cx.new(|cx| ContextMenu::new("menu", self.position, entries, window, cx));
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
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut root = div().size_full();
            for button in [MouseButton::Left, MouseButton::Right] {
                root = root
                    .on_mouse_down(button, cx.listener(|harness, _, _, _| harness.presses += 1))
                    .on_mouse_up(
                        button,
                        cx.listener(|harness, _, _, _| harness.releases += 1),
                    );
            }
            root.child(div().track_focus(&self.base).size(px(50.0)))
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
                position: point(px(200.0), px(100.0)),
                presses: 0,
                releases: 0,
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

    // Summary: Enter does nothing without a highlight, and after Up it runs the last item and
    // gives the focus back.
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
        assert!(harness.read_with(cx, |h, _| h.chosen.is_empty()));
        assert!(base_has_focus(&harness, cx));
    }

    // Summary: A click outside closes the menu, gives the focus back and does not reach what is
    // under it.
    #[gpui::test]
    fn a_press_outside_dismisses(cx: &mut TestAppContext) {
        // Arrange: Show the element under the menu, with no menu open yet.
        let (harness, cx) = open_menu(cx);
        cx.simulate_keystrokes("escape");
        draw(cx);

        for button in [MouseButton::Left, MouseButton::Right] {
            harness.update_in(cx, |harness, window, cx| harness.open(window, cx));
            draw(cx);

            // Act: Click far from the menu.
            let outside = point(px(600.0), px(500.0));
            cx.simulate_mouse_down(outside, button, Modifiers::default());
            cx.simulate_mouse_up(outside, button, Modifiers::default());
            draw(cx);

            // Assert: The menu closes, the focus is back and the click stops at the menu.
            assert!(cx.debug_bounds("menu").is_none(), "{button:?}");
            assert!(base_has_focus(&harness, cx), "{button:?}");
            harness.read_with(cx, |harness, _| {
                assert_eq!((harness.presses, harness.releases), (0, 0), "{button:?}");
            });
        }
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

    // Summary: A menu opened near the bottom right corner keeps a margin to the window edges.
    #[gpui::test]
    fn the_menu_stays_inside_the_window(cx: &mut TestAppContext) {
        // Arrange: Show the window.
        let (harness, cx) = open_menu(cx);
        let viewport = cx.update(|window, _| window.viewport_size());

        // Act: Open the menu next to the bottom right corner.
        harness.update_in(cx, |harness, window, cx| {
            harness.position = point(viewport.width - px(2.0), viewport.height - px(2.0));
            harness.open(window, cx);
        });
        draw(cx);

        // Assert: The menu ends at least the margin before both edges.
        let menu = cx.debug_bounds("menu").unwrap();
        let margin = px(WINDOW_MARGIN_PX);
        assert!(menu.right() <= viewport.width - margin, "{menu:?}");
        assert!(menu.bottom() <= viewport.height - margin, "{menu:?}");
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
