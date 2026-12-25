use gpui::prelude::FluentBuilder;
use gpui::{
    App, ClickEvent, Context, Global, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowOptions, div, point, px,
};
use std::path::Path;

use ui::theme::Theme;
use ui::update::{UpdateState, state as update_state};

use super::texts::texts;
use super::{DEFAULT_TITLE, RestartToUpdate, TAB_FONT_SIZE_PX, TITLE_BAR_HEIGHT_PX, Workspace};

const TITLE_BAR_TITLE_MARGIN_PX: f32 = 80.0;
const TRAFFIC_LIGHT_POSITION_PX: (f32, f32) = (12.0, 9.0);
const UPDATE_BUTTON_MARGIN_PX: f32 = 8.0;
const UPDATE_BUTTON_HEIGHT_PX: f32 = 22.0;

pub(super) fn title_for(folder: Option<&Path>) -> String {
    match folder {
        None => DEFAULT_TITLE.to_owned(),
        Some(folder) => folder.file_name().map_or_else(
            || folder.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TitleBarPress {
    MoveWindow,
    DoubleClick,
}

pub(super) struct OnTitleBarPress(pub(super) fn(TitleBarPress));

impl Global for OnTitleBarPress {}

fn press_title_bar(press: TitleBarPress, window: &Window, cx: &App) {
    if let Some(handler) = cx.try_global::<OnTitleBarPress>().map(|handler| handler.0) {
        return handler(press);
    }
    match press {
        TitleBarPress::MoveWindow => window.start_window_move(),
        TitleBarPress::DoubleClick => window.titlebar_double_click(),
    }
}

pub(crate) fn window_options(folder: Option<&Path>) -> WindowOptions {
    WindowOptions {
        app_owns_titlebar_drag: true,
        titlebar: Some(TitlebarOptions {
            title: Some(title_for(folder).into()),
            appears_transparent: true,
            traffic_light_position: Some(point(
                px(TRAFFIC_LIGHT_POSITION_PX.0),
                px(TRAFFIC_LIGHT_POSITION_PX.1),
            )),
        }),
        ..WindowOptions::default()
    }
}

/// The label of the button that restarts into an installed update.
pub fn restart_to_update_label(cx: &App) -> &'static str {
    texts(cx).update_restart
}

enum UpdateClick {
    OpenNotes(String),
    Restart,
}

impl Workspace {
    fn render_update_button(cx: &App) -> Option<impl IntoElement + use<>> {
        let texts = texts(cx);
        let (label, click): (String, Option<UpdateClick>) = match update_state(cx).clone() {
            UpdateState::Idle => return None,
            UpdateState::Available { version, notes_url } => (
                (texts.update_available)(&version),
                Some(UpdateClick::OpenNotes(notes_url)),
            ),
            UpdateState::Downloading { version } => ((texts.update_downloading)(&version), None),
            UpdateState::Ready { .. } => {
                (texts.update_restart.to_owned(), Some(UpdateClick::Restart))
            }
        };
        let theme = *Theme::of(cx);
        let clickable = click.is_some();
        Some(
            div()
                .id("title-bar-update")
                .debug_selector(|| "title-bar-update".into())
                .flex_none()
                .mr(px(UPDATE_BUTTON_MARGIN_PX))
                .whitespace_nowrap()
                .flex()
                .items_center()
                .px(px(8.0))
                .h(px(UPDATE_BUTTON_HEIGHT_PX))
                .rounded(px(theme.radius.small))
                .bg(theme.surface.raised)
                .text_color(theme.text.primary)
                .when(clickable, |button| {
                    button
                        .hover(|style| style.bg(theme.surface.hover))
                        .cursor_pointer()
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_: &ClickEvent, window, cx| match &click {
                    Some(UpdateClick::OpenNotes(url)) => cx.open_url(url),
                    Some(UpdateClick::Restart) => {
                        window.dispatch_action(Box::new(RestartToUpdate), cx)
                    }
                    None => {}
                })
                .child(label),
        )
    }

    pub(super) fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let update_button = Self::render_update_button(cx);
        div()
            .id("title-bar")
            .debug_selector(|| "title-bar".into())
            .absolute()
            .left_0()
            .top_0()
            .w_full()
            .h(px(TITLE_BAR_HEIGHT_PX))
            .flex()
            .items_center()
            .bg(theme.surface.panel)
            .text_size(px(TAB_FONT_SIZE_PX))
            .text_color(theme.text.muted)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if event.click_count == 2 {
                        this.title_bar_pressed = false;
                        press_title_bar(TitleBarPress::DoubleClick, window, cx);
                    } else {
                        this.title_bar_pressed = true;
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if this.title_bar_pressed && event.dragging() {
                    this.title_bar_pressed = false;
                    press_title_bar(TitleBarPress::MoveWindow, window, cx);
                }
            }))
            .child(div().flex_1().min_w(px(TITLE_BAR_TITLE_MARGIN_PX)))
            .child(
                div()
                    .debug_selector(|| "title-bar-title".into())
                    .min_w_0()
                    .truncate()
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .when(update_button.is_none(), |side| {
                        side.min_w(px(TITLE_BAR_TITLE_MARGIN_PX))
                    })
                    .children(update_button),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{
        Modifiers, MouseButton, MouseDownEvent, TestAppContext, VisualTestContext, point, px,
    };

    use super::super::test_support::*;
    use super::*;

    // Summary: The window title is the folder name, and "Specula" when there is no folder.
    #[test]
    fn title_is_folder_name_or_app_name() {
        // Act & Assert: The title is the folder name, and "Specula" for no folder.
        assert_eq!(title_for(Some(Path::new("/a/proj"))), "proj");
        assert_eq!(title_for(None), "Specula");
    }

    // Summary: The window opens with the standard macOS title bar removed, the traffic lights
    // placed at the given position, and the app handling the drag of the band.
    #[test]
    fn window_hides_native_title_bar() {
        // Act: Pass a folder and build the window options.
        let options = window_options(Some(Path::new("/a/proj")));

        // Assert: The title bar is transparent, the title and traffic-light position are set, and
        // the app owns dragging.
        assert!(options.app_owns_titlebar_drag);
        let titlebar = options.titlebar.unwrap();
        assert!(titlebar.appears_transparent);
        assert_eq!(titlebar.title.as_deref(), Some("proj"));
        assert_eq!(
            titlebar.traffic_light_position,
            Some(point(px(12.0), px(9.0)))
        );
    }

    // Summary: A new window is opened with the options built from the folder.
    #[gpui::test]
    fn new_window_opens_with_window_options(cx: &mut TestAppContext) {
        // Arrange: Prepare a folder.
        let _fixture = setup(cx);
        let (_dir, path) = folder("proj");

        // Act: Open the folder.
        open(cx, Some(&path));

        // Assert: The options passed when opening the window equal the options built from the
        // folder.
        let opened = OPENED_WINDOW_OPTIONS.with(|opened| opened.borrow().clone());
        assert_eq!(opened, format!("{:?}", window_options(Some(&path))));
    }

    fn title_bar_center(cx: &mut TestAppContext) -> gpui::Point<gpui::Pixels> {
        debug_bounds_of(cx, "title-bar").center()
    }

    fn take_title_bar_operations() -> Vec<TitleBarPress> {
        TITLE_BAR_OPERATIONS.with(|operations| std::mem::take(&mut *operations.borrow_mut()))
    }

    // Summary: Pressing and releasing the title bar alone does not call the window-move operation.
    #[gpui::test]
    fn pressing_title_bar_without_moving_does_nothing(cx: &mut TestAppContext) {
        // Arrange: Open a window and find the center position of the band.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let center = title_bar_center(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();

        // Act: Press the left button at the center of the band and release it without moving.
        visual.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());

        // Assert: Nothing is called.
        assert_eq!(take_title_bar_operations(), []);
    }

    // Summary: If the mouse moves while the title bar is held down, the window-move operation is
    // called exactly once.
    #[gpui::test]
    fn dragging_title_bar_moves_window_once(cx: &mut TestAppContext) {
        // Arrange: Open a window and find the center position of the band.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let center = title_bar_center(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();

        // Act: Press the left button at the center of the band and move twice while holding.
        visual.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
        for dx in [1.0, 2.0] {
            let moved = center + gpui::point(px(dx), px(0.0));
            visual.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
        }

        // Assert: The move operation is called exactly once.
        assert_eq!(take_title_bar_operations(), [TitleBarPress::MoveWindow]);
    }

    // Summary: A double-click on the title bar calls only the double-click operation, without
    // moving.
    #[gpui::test]
    fn double_clicking_title_bar_does_not_move_window(cx: &mut TestAppContext) {
        // Arrange: Open a window and find the center position of the band.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let center = title_bar_center(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();

        // Act: Press the center of the band for the first and then the second click, and move after
        // the second.
        for click_count in [1, 2] {
            visual.simulate_event(MouseDownEvent {
                position: center,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count,
                first_mouse: false,
            });
            visual.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
        }
        let moved = center + gpui::point(px(3.0), px(0.0));
        visual.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());

        // Assert: Only the double-click operation is called.
        assert_eq!(take_title_bar_operations(), [TitleBarPress::DoubleClick]);
    }

    // Summary: Even if the mouse moves after the button is released, the window-move operation is
    // not called.
    #[gpui::test]
    fn moving_after_release_does_not_move_window(cx: &mut TestAppContext) {
        // Arrange: Open a window and find the center position of the band.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let center = title_bar_center(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();

        // Act: Press and release the left button at the center of the band, then move.
        visual.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
        let moved = center + gpui::point(px(3.0), px(0.0));
        visual.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());

        // Assert: Nothing is called.
        assert_eq!(take_title_bar_operations(), []);
    }

    fn available(version: &str) -> UpdateState {
        UpdateState::Available {
            version: version.to_owned(),
            notes_url: format!("https://example.test/notes/{version}"),
        }
    }

    fn update_button_drawn(cx: &mut TestAppContext, window: usize) -> bool {
        let handle = cx.windows()[window];
        let visual = VisualTestContext::from_window(handle, cx).into_mut();
        ui::test_support::draw(visual);
        ui::test_support::is_drawn(visual, "title-bar-update".to_owned())
    }

    // Summary: The update button is drawn in the title bar of every window while a newer release
    // is available, and is not drawn when the state is idle.
    #[gpui::test]
    fn update_button_follows_the_state_in_every_window(cx: &mut TestAppContext) {
        // Arrange: Open two windows.
        let _fixture = setup(cx);
        open(cx, None);
        open(cx, None);

        // Act & Assert: Idle draws no button in either window.
        assert!(!update_button_drawn(cx, 0));
        assert!(!update_button_drawn(cx, 1));

        // Act: Report an available release.
        cx.update(|cx| ui::update::set_state(available("0.1.0"), cx));

        // Assert: Both windows draw the button.
        assert!(update_button_drawn(cx, 0));
        assert!(update_button_drawn(cx, 1));

        // Act: Report that the app is up to date.
        cx.update(|cx| ui::update::set_state(UpdateState::Idle, cx));

        // Assert: The button is gone from both windows.
        assert!(!update_button_drawn(cx, 0));
        assert!(!update_button_drawn(cx, 1));
    }

    // Summary: Clicking the update button opens the notes URL of the available release.
    #[gpui::test]
    fn clicking_the_update_button_opens_the_notes_url(cx: &mut TestAppContext) {
        // Arrange: Open a window and report an available release.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        cx.update(|cx| ui::update::set_state(available("0.1.0"), cx));
        assert!(update_button_drawn(cx, 0));
        assert_eq!(cx.opened_url(), None);
        let button = debug_bounds_of(cx, "title-bar-update").center();

        // Act: Click the button.
        click(cx, f32::from(button.x), f32::from(button.y), 1);

        // Assert: The notes URL is opened.
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://example.test/notes/0.1.0")
        );
    }

    fn click_update_button(cx: &mut TestAppContext) {
        assert!(update_button_drawn(cx, 0));
        let button = debug_bounds_of(cx, "title-bar-update").center();
        click(cx, f32::from(button.x), f32::from(button.y), 1);
    }

    fn count_restart_requests(cx: &mut TestAppContext) -> std::rc::Rc<std::cell::Cell<usize>> {
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = count.clone();
        cx.update(|cx| {
            cx.on_action(move |_: &RestartToUpdate, _| counted.set(counted.get() + 1));
        });
        count
    }

    // Summary: Clicking the button while the update downloads does nothing, and clicking it once
    // the update is ready sends `RestartToUpdate` and opens no URL.
    #[gpui::test]
    fn clicking_follows_the_state_of_the_install(cx: &mut TestAppContext) {
        // Arrange: Open a window, count the restart requests, and report a download.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let restarts = count_restart_requests(cx);
        cx.update(|cx| {
            ui::update::set_state(
                UpdateState::Downloading {
                    version: "0.1.0".to_owned(),
                },
                cx,
            )
        });

        // Act: Click the button.
        click_update_button(cx);

        // Assert: Nothing happened.
        assert_eq!((restarts.get(), cx.opened_url()), (0, None));

        // Act: Report that the update is ready, and click the button.
        cx.update(|cx| {
            ui::update::set_state(
                UpdateState::Ready {
                    version: "0.1.0".to_owned(),
                    notes_url: "https://example.test/notes/0.1.0".to_owned(),
                },
                cx,
            )
        });
        click_update_button(cx);

        // Assert: One restart was requested and no URL was opened.
        assert_eq!((restarts.get(), cx.opened_url()), (1, None));
    }

    // Summary: The button is drawn while the update downloads and once it is ready.
    #[gpui::test]
    fn the_button_is_drawn_while_downloading_and_when_ready(cx: &mut TestAppContext) {
        // Arrange: Open a window.
        let _fixture = setup(cx);
        open_active_window(cx, None);

        // Act & Assert: Each state draws the button, and idle does not.
        for (state, drawn) in [
            (UpdateState::Idle, false),
            (
                UpdateState::Downloading {
                    version: "0.1.0".to_owned(),
                },
                true,
            ),
            (
                UpdateState::Ready {
                    version: "0.1.0".to_owned(),
                    notes_url: "https://example.test/notes/0.1.0".to_owned(),
                },
                true,
            ),
        ] {
            cx.update(|cx| ui::update::set_state(state.clone(), cx));
            assert_eq!(update_button_drawn(cx, 0), drawn, "{state:?}");
        }
    }

    // Summary: The labels of the downloading and ready states are in the table of each language.
    #[gpui::test]
    fn install_labels_follow_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a window.
        let _fixture = setup(cx);
        open_active_window(cx, None);

        // Act: Read the labels in English and then in Japanese.
        let english = cx.update(|cx| {
            let table = texts(cx);
            ((table.update_downloading)("0.1.0"), table.update_restart)
        });
        cx.update(|cx| ui::test_support::use_language(cx, settings::Language::Ja));
        let japanese = cx.update(|cx| {
            let table = texts(cx);
            ((table.update_downloading)("0.1.0"), table.update_restart)
        });

        // Assert: Each label is the wording of its language.
        assert_eq!(
            english,
            ("Downloading 0.1.0…".to_owned(), "Restart to update")
        );
        assert_eq!(
            japanese,
            ("0.1.0 をダウンロード中…".to_owned(), "再起動して更新")
        );
    }

    // Summary: The update button is inside the title bar and on the right of the title.
    #[gpui::test]
    fn update_button_sits_on_the_right_of_the_title(cx: &mut TestAppContext) {
        // Arrange: Open a window and report an available release.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        cx.update(|cx| ui::update::set_state(available("0.1.0"), cx));

        // Act: Read the positions.
        assert!(update_button_drawn(cx, 0));
        let bar = debug_bounds_of(cx, "title-bar");
        let title = debug_bounds_of(cx, "title-bar-title");
        let button = debug_bounds_of(cx, "title-bar-update");

        // Assert: The button is inside the bar and right of the title.
        assert!(button.right() <= bar.right());
        assert!(button.left() > title.right());
    }

    // Summary: The label of the update button comes from the texts of the language of the
    // settings.
    #[gpui::test]
    fn update_button_label_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a window.
        let _fixture = setup(cx);
        open_active_window(cx, None);

        // Act: Read the label in English and then in Japanese.
        let english = cx.update(|cx| (texts(cx).update_available)("0.1.0"));
        cx.update(|cx| ui::test_support::use_language(cx, settings::Language::Ja));
        let japanese = cx.update(|cx| (texts(cx).update_available)("0.1.0"));

        // Assert: Each label is the wording of the table of its language.
        assert_eq!(english, "Update available: 0.1.0");
        assert_eq!(japanese, "アップデートあり：0.1.0");
    }

    // Summary: A long folder name is truncated before the left edge of the update button.
    #[gpui::test]
    fn long_title_does_not_run_under_the_update_button(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder whose name is 200 characters long, and report an
        // available release.
        let _fixture = setup(cx);
        let (_dir, path) = folder(&"x".repeat(200));
        open_active_window(cx, Some(&path));
        cx.update(|cx| ui::update::set_state(available("0.1.0"), cx));
        assert!(update_button_drawn(cx, 0));

        // Act: Read the positions of the title and the button.
        let title = debug_bounds_of(cx, "title-bar-title");
        let button = debug_bounds_of(cx, "title-bar-update");

        // Assert: The title ends before the button begins, and the button keeps its place.
        assert!(title.right() <= button.left());
        assert!(button.left() > px(0.0));
    }

    // Summary: The title bar is drawn at the top edge of the window, full width and 34px high.
    #[gpui::test]
    fn title_bar_spans_window_top(cx: &mut TestAppContext) {
        // Arrange: Open a window.
        let _fixture = setup(cx);
        open_active_window(cx, None);

        // Act: Check the size of the title bar and the width of the window.
        let bar = debug_bounds_of(cx, "title-bar");
        let width = with_workspace(cx, |_, window, _| f32::from(window.viewport_size().width));

        // Assert: It is 34px high from the top edge 0, and its width equals the window width.
        assert_eq!(f32::from(bar.top()), 0.0);
        assert_eq!(f32::from(bar.size.height), 34.0);
        assert_eq!(f32::from(bar.size.width), width);
    }

    // Summary: The title is drawn at the center of the title bar, as "Specula" without a folder and
    // as the folder name once a folder is reopened.
    #[gpui::test]
    fn title_bar_shows_window_title(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let fixture = setup(cx);
        let (_dir, path) = folder("proj");
        open_active_window(cx, None);

        // Act: Check the title and its position inside the bar.
        let title = with_workspace(cx, |workspace, _, _| workspace.title.clone());
        let bar = debug_bounds_of(cx, "title-bar");
        let text = debug_bounds_of(cx, "title-bar-title");

        // Assert: The title is "Specula" and is drawn at the center of the bar.
        assert_eq!(title, "Specula");
        assert!((text.center().x - bar.center().x).abs() < px(2.0));

        // Act: Reopen a folder.
        with_workspace(cx, |workspace, window, cx| {
            workspace.replace_with_folder(path.clone(), window, cx)
        });
        cx.run_until_parked();
        drop(fixture);

        // Assert: The title becomes the folder name.
        assert_eq!(
            with_workspace(cx, |workspace, _, _| workspace.title.clone()),
            "proj"
        );
    }

    // Summary: The text drawn in the band is the window title, and its width also changes with
    // folder names of different lengths.
    #[gpui::test]
    fn title_bar_draws_the_folder_name(cx: &mut TestAppContext) {
        // Arrange: Prepare folders with a short name and a long name, and open with the short one.
        let _fixture = setup(cx);
        let (_short_dir, short) = folder("a");
        let (_long_dir, long) = folder("abcdefghijklmnopqrstuvwxyz");
        open_active_window(cx, Some(&short));

        // Act: Check the text width for the short name and the width after reopening with the long
        // name.
        let short_width = debug_bounds_of(cx, "title-bar-title").size.width;
        with_workspace(cx, |workspace, window, cx| {
            workspace.replace_with_folder(long.clone(), window, cx)
        });
        cx.run_until_parked();
        let long_width = debug_bounds_of(cx, "title-bar-title").size.width;

        // Assert: The text is wider for the long name.
        assert!(long_width > short_width);
    }

    // Summary: A long folder name is truncated inside the left and right margins of the band.
    #[gpui::test]
    fn long_title_stays_inside_title_bar_margins(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder whose name is 200 characters long.
        let _fixture = setup(cx);
        let (_dir, path) = folder(&"x".repeat(200));
        open_active_window(cx, Some(&path));

        // Act: Check the positions of the band and the title.
        let bar = debug_bounds_of(cx, "title-bar");
        let text = debug_bounds_of(cx, "title-bar-title");

        // Assert: The left and right edges of the title are inside the left and right margins.
        assert!(f32::from(text.left()) >= TITLE_BAR_TITLE_MARGIN_PX);
        assert!(f32::from(text.right()) <= f32::from(bar.right()) - TITLE_BAR_TITLE_MARGIN_PX);
    }
}
