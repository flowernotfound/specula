//! Toasts: small cards at the bottom right of every window that stay until they are dismissed.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, Div, Global, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::assets::{Icon, icon};
use crate::overlay::overlay_surface;
use crate::texts::texts;
use crate::theme::Theme;

const MARGIN_PX: f32 = 16.0;
const GAP_PX: f32 = 8.0;
const WIDTH_PX: f32 = 340.0;
const PADDING_PX: f32 = 12.0;
const FONT_SIZE_PX: f32 = 13.0;
const BUTTON_HEIGHT_PX: f32 = 24.0;
const BUTTON_PADDING_PX: f32 = 10.0;
const CLOSE_SIZE_PX: f32 = 20.0;
const CLOSE_ICON_PX: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToastId(pub &'static str);

/// A wording that is looked up every time it is drawn, so that it is in the current language.
pub type ToastText = Box<dyn Fn(&App) -> SharedString>;

type OnClick = dyn Fn(&mut Window, &mut App);

pub struct ToastButton {
    label: ToastText,
    primary: bool,
    on_click: Rc<OnClick>,
}

impl ToastButton {
    pub fn new<L: Into<SharedString>>(
        label: impl Fn(&App) -> L + 'static,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> ToastButton {
        ToastButton {
            label: Box::new(move |cx| label(cx).into()),
            primary: false,
            on_click: Rc::new(on_click),
        }
    }

    pub fn primary<L: Into<SharedString>>(
        label: impl Fn(&App) -> L + 'static,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> ToastButton {
        ToastButton {
            primary: true,
            ..ToastButton::new(label, on_click)
        }
    }
}

/// Pressing a button dismisses the toast and then calls its `on_click`.
pub struct Toast {
    pub id: ToastId,
    pub message: ToastText,
    pub buttons: Vec<ToastButton>,
}

#[derive(Default)]
struct Toasts(Vec<Toast>);

impl Global for Toasts {}

/// Shows `toast` in every window, including windows opened later. A toast with the same id is
/// replaced in place.
pub fn show(toast: Toast, cx: &mut App) {
    let toasts = &mut cx.default_global::<Toasts>().0;
    match toasts.iter_mut().find(|shown| shown.id == toast.id) {
        Some(shown) => *shown = toast,
        None => toasts.push(toast),
    }
    cx.refresh_windows();
}

/// Removes the toast from every window. Does nothing when no toast has that id.
pub fn dismiss(id: ToastId, cx: &mut App) {
    let toasts = &mut cx.default_global::<Toasts>().0;
    let before = toasts.len();
    toasts.retain(|toast| toast.id != id);
    if toasts.len() != before {
        cx.refresh_windows();
    }
}

/// The toasts stacked upward from the bottom right corner, or `None` when none is up. The caller
/// makes it a child of the window's top element.
pub fn render_toasts(window: &Window, cx: &App) -> Option<impl IntoElement + use<>> {
    let toasts = &cx.try_global::<Toasts>()?.0;
    if toasts.is_empty() {
        return None;
    }
    let theme = *Theme::of(cx);
    let close_label = texts(cx).close_toast;
    let viewport = f32::from(window.viewport_size().width);
    let width = WIDTH_PX.min(viewport - 2.0 * MARGIN_PX);
    Some(
        div()
            .absolute()
            .right(px(MARGIN_PX))
            .bottom(px(MARGIN_PX))
            .flex()
            .flex_col_reverse()
            .gap(px(GAP_PX))
            .children(
                toasts
                    .iter()
                    .map(|toast| render_toast(toast, width, close_label, &theme, cx)),
            ),
    )
}

fn render_toast(
    toast: &Toast,
    width: f32,
    close_label: &'static str,
    theme: &Theme,
    cx: &App,
) -> Stateful<Div> {
    let id = toast.id;
    let message = (toast.message)(cx);
    let close = div()
        .id("toast-close")
        .debug_selector(move || format!("toast-{}-close", id.0))
        .role(Role::Button)
        .aria_label(close_label)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(CLOSE_SIZE_PX))
        .rounded(px(theme.radius.small))
        .cursor_pointer()
        .hover({
            let hover = theme.surface.hover;
            move |style| style.bg(hover)
        })
        .child(
            icon(Icon::Close)
                .size(px(CLOSE_ICON_PX))
                .text_color(theme.text.muted),
        )
        .on_click(move |_: &ClickEvent, _, cx| dismiss(id, cx));
    let buttons = toast.buttons.iter().enumerate().map(|(index, button)| {
        let label = (button.label)(cx);
        let on_click = button.on_click.clone();
        let element = div()
            .id(("toast-button", index))
            .debug_selector({
                let label = label.clone();
                move || format!("toast-{}-button:{label}", id.0)
            })
            .role(Role::Button)
            .aria_label(label.clone())
            .flex()
            .flex_none()
            .items_center()
            .h(px(BUTTON_HEIGHT_PX))
            .px(px(BUTTON_PADDING_PX))
            .rounded(px(theme.radius.small))
            .border_1()
            .cursor_pointer();
        let element = if button.primary {
            element
                .bg(theme.accent.primary_soft)
                .border_color(theme.accent.primary)
                .hover(|style| style.opacity(0.85))
        } else {
            let hover = theme.surface.hover;
            element
                .border_color(theme.border.overlay)
                .hover(move |style| style.bg(hover))
        };
        element
            .child(label)
            .on_click(move |_: &ClickEvent, window, cx| {
                dismiss(id, cx);
                on_click(window, cx);
            })
    });
    overlay_surface(theme)
        .id(id.0)
        .debug_selector(move || format!("toast-{}", id.0))
        .block_mouse_except_scroll()
        .cursor_default()
        .flex()
        .flex_col()
        .gap(px(GAP_PX))
        .w(px(width))
        .p(px(PADDING_PX))
        .text_size(px(FONT_SIZE_PX))
        .text_color(theme.text.primary)
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(GAP_PX))
                .child(
                    div()
                        .debug_selector({
                            let message = message.clone();
                            move || format!("toast-{}-message:{message}", id.0)
                        })
                        .flex_1()
                        .min_w(px(0.0))
                        .child(message),
                )
                .child(close),
        )
        .child(div().flex().justify_end().gap(px(GAP_PX)).children(buttons))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Duration;

    use gpui::{Context, Modifiers, Render, TestAppContext, VisualTestContext, size};
    use settings::Language;

    use super::*;
    use crate::test_support::{advance, draw, install_defaults, is_drawn, use_language};

    const FIRST: ToastId = ToastId("first");
    const SECOND: ToastId = ToastId("second");

    struct Screen;

    impl Render for Screen {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(render_toasts(window, cx))
        }
    }

    fn open_screen(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(install_defaults);
        cx.add_window_view(|_, _| Screen).1
    }

    fn toast(id: ToastId, message: &'static str) -> Toast {
        Toast {
            id,
            message: Box::new(move |_| message.into()),
            buttons: Vec::new(),
        }
    }

    fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
        draw(cx);
        is_drawn(cx, selector.to_owned())
    }

    fn top_of(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
        draw(cx);
        f32::from(cx.debug_bounds(selector).unwrap().top())
    }

    fn click_on(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let center = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(center, Modifiers::none());
        cx.run_until_parked();
    }

    // Summary: A later toast is stacked above an earlier one, and a toast shown again under the same
    // id is replaced in place.
    #[gpui::test]
    fn toasts_stack_upward_and_are_replaced_by_id(cx: &mut TestAppContext) {
        // Arrange: Show two toasts.
        let cx = open_screen(cx);
        cx.update(|_, cx| {
            show(toast(FIRST, "one"), cx);
            show(toast(SECOND, "two"), cx);
        });

        // Assert: The first one is below the second one.
        assert!(top_of(cx, "toast-first") > top_of(cx, "toast-second"));

        // Act: Show the first one again with another message.
        cx.update(|_, cx| show(toast(FIRST, "three"), cx));

        // Assert: Only the new message is drawn, and the toast stays below the second one.
        assert!(drawn(cx, "toast-first-message:three"));
        assert!(!drawn(cx, "toast-first-message:one"));
        assert!(top_of(cx, "toast-first") > top_of(cx, "toast-second"));
    }

    // Summary: Dismissing by id removes that toast and leaves the others.
    #[gpui::test]
    fn dismiss_removes_only_that_toast(cx: &mut TestAppContext) {
        // Arrange: Show two toasts.
        let cx = open_screen(cx);
        cx.update(|_, cx| {
            show(toast(FIRST, "one"), cx);
            show(toast(SECOND, "two"), cx);
        });
        assert!(drawn(cx, "toast-first"));

        // Act: Dismiss the first one.
        cx.update(|_, cx| dismiss(FIRST, cx));

        // Assert: Only the second one is drawn.
        assert!(!drawn(cx, "toast-first"));
        assert!(drawn(cx, "toast-second"));
    }

    // Summary: Pressing a button calls it once, after its toast is dismissed.
    #[gpui::test]
    fn a_button_dismisses_the_toast_and_is_called(cx: &mut TestAppContext) {
        // Arrange: Show a toast whose button shows a toast with the same id.
        let cx = open_screen(cx);
        let calls = Rc::new(RefCell::new(0));
        let counted = calls.clone();
        cx.update(|_, cx| {
            let button = ToastButton::new(
                |_| "Again",
                move |_, cx| {
                    *counted.borrow_mut() += 1;
                    show(toast(FIRST, "again"), cx);
                },
            );
            show(
                Toast {
                    buttons: vec![button],
                    ..toast(FIRST, "one")
                },
                cx,
            );
        });

        // Act: Press the button.
        click_on(cx, "toast-first-button:Again");

        // Assert: It was called once, and the toast that it showed stays.
        assert_eq!(*calls.borrow(), 1);
        assert!(drawn(cx, "toast-first-message:again"));
    }

    // Summary: Pressing a button dismisses its own toast and leaves the others.
    #[gpui::test]
    fn a_button_leaves_the_other_toasts(cx: &mut TestAppContext) {
        // Arrange: Show two toasts, the first one with a button.
        let cx = open_screen(cx);
        cx.update(|_, cx| {
            let button = ToastButton::new(|_| "Go", |_, _| {});
            show(
                Toast {
                    buttons: vec![button],
                    ..toast(FIRST, "one")
                },
                cx,
            );
            show(toast(SECOND, "two"), cx);
        });

        // Act: Press the button.
        click_on(cx, "toast-first-button:Go");

        // Assert: Only the second one is drawn.
        assert!(!drawn(cx, "toast-first"));
        assert!(drawn(cx, "toast-second"));
    }

    // Summary: A toast is 340px wide, 16px from the right and bottom edges of the window.
    #[gpui::test]
    fn a_toast_is_at_the_bottom_right(cx: &mut TestAppContext) {
        // Arrange: A window 800px wide and 600px high.
        let cx = open_screen(cx);
        cx.simulate_resize(size(px(800.0), px(600.0)));

        // Act: Show a toast.
        cx.update(|_, cx| show(toast(FIRST, "one"), cx));
        draw(cx);

        // Assert: Its width and its distance from the edges.
        let bounds = cx.debug_bounds("toast-first").unwrap();
        assert_eq!(f32::from(bounds.size.width), 340.0);
        assert_eq!(f32::from(bounds.right()), 784.0);
        assert_eq!(f32::from(bounds.bottom()), 584.0);
    }

    // Summary: In a window too narrow for 340px, a toast keeps 16px on both sides.
    #[gpui::test]
    fn a_toast_shrinks_in_a_narrow_window(cx: &mut TestAppContext) {
        // Arrange: A window 300px wide.
        let cx = open_screen(cx);
        cx.simulate_resize(size(px(300.0), px(600.0)));

        // Act: Show a toast.
        cx.update(|_, cx| show(toast(FIRST, "one"), cx));
        draw(cx);

        // Assert: It spans the window except for the margins.
        let bounds = cx.debug_bounds("toast-first").unwrap();
        assert_eq!(f32::from(bounds.left()), 16.0);
        assert_eq!(f32::from(bounds.right()), 284.0);
    }

    // Summary: Showing and dismissing a toast redraw the window by themselves.
    #[gpui::test]
    fn show_and_dismiss_redraw_the_window(cx: &mut TestAppContext) {
        // Arrange: A window.
        let cx = open_screen(cx);

        // Act: Show a toast.
        cx.update(|_, cx| show(toast(FIRST, "one"), cx));
        cx.run_until_parked();

        // Assert: It is drawn.
        assert!(cx.debug_bounds("toast-first").is_some());

        // Act: Dismiss it.
        cx.update(|_, cx| dismiss(FIRST, cx));
        cx.run_until_parked();

        // Assert: It is not drawn.
        assert!(cx.debug_bounds("toast-first").is_none());
    }

    // Summary: A toast stays up as time passes.
    #[gpui::test]
    fn a_toast_does_not_go_away_on_its_own(cx: &mut TestAppContext) {
        // Arrange: Show a toast.
        let cx = open_screen(cx);
        cx.update(|_, cx| show(toast(FIRST, "one"), cx));

        // Act: Let ten minutes pass.
        advance(cx, Duration::from_secs(600));

        // Assert: It is drawn.
        assert!(drawn(cx, "toast-first"));
    }

    // Summary: The message and the button of a toast that is up are looked up again after the
    // language changes.
    #[gpui::test]
    fn the_wording_of_a_toast_follows_a_language_switch(cx: &mut TestAppContext) {
        // Arrange: Show a toast whose wording depends on the language.
        let cx = open_screen(cx);
        cx.update(|_, cx| {
            let button = ToastButton::new(|cx| texts(cx).close_toast, |_, _| {});
            let toast = Toast {
                id: FIRST,
                message: Box::new(|cx| texts(cx).language_noun.into()),
                buttons: vec![button],
            };
            show(toast, cx);
        });
        assert!(drawn(cx, "toast-first-message:language"));
        assert!(drawn(cx, "toast-first-button:Close"));

        // Act: Switch to Japanese.
        cx.update(|_, cx| use_language(cx, Language::Ja));

        // Assert: Both are Japanese.
        assert!(drawn(cx, "toast-first-message:言語"));
        assert!(drawn(cx, "toast-first-button:閉じる"));
    }

    // Summary: The close button is named in the language of the settings.
    #[gpui::test]
    fn the_close_button_is_named_in_the_language(cx: &mut TestAppContext) {
        // Arrange: Show a toast, with assistive technology active.
        let cx = open_screen(cx);
        cx.simulate_accessibility_activation();
        cx.update(|_, cx| show(toast(FIRST, "one"), cx));

        for (language, label) in [(Language::En, "Close"), (Language::Ja, "閉じる")] {
            // Act: Switch the language, draw, and read the accessibility tree.
            cx.update(|_, cx| use_language(cx, language));
            draw(cx);
            let tree = cx
                .update(|window, _| window.debug_a11y_tree_json())
                .unwrap();

            // Assert: The tree has a node with that label.
            assert!(tree.contains(&format!("\"label\": \"{label}\"")), "{tree}");
        }
    }
}
