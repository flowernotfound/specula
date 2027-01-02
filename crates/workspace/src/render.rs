use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, ClickEvent, Context, DragMoveEvent, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::pane_tree::{Axis, Direction, PaneId, Rect};
use crate::tab_drag::{DropTarget, TabDrag, TabDragPreview, zone_at};
use settings::{Language, SettingsError};
use ui::assets::{Icon, file_icon, icon};
use ui::settings::{language, settings_errors};
use ui::theme::Theme;
use ui::tooltip::TextTooltip;

use super::closing::CloseMark;
use super::drag::end_of_bar_target;
use super::panes::Pane;
use super::tabs::{Tab, TabContent};
use super::texts::{settings_error, texts, texts_for};
use super::{
    CloseTab, CloseWindow, FocusFileTree, FocusPaneDown, FocusPaneLeft, FocusPaneRight,
    FocusPaneUp, FocusSearch, Minimize, NewTab, NextTab, OpenArchitecture, OpenPreviewToSide,
    OpenSettings, PreviousTab, SelectLastTab, SelectTab, SplitDown, SplitRight, TAB_BAR_HEIGHT_PX,
    TAB_FONT_SIZE_PX, TITLE_BAR_HEIGHT_PX, ToggleFileFinder, TogglePreview, ToggleSidebar,
    Workspace, Zoom,
};

const SETTINGS_BANNER_HEIGHT_PX: f32 = 28.0;
const SETTINGS_BANNER_FONT_SIZE_PX: f32 = 12.0;
const SETTINGS_BANNER_DISMISS_LABEL: &str = "×";

pub(super) const TAB_WIDTH_PX: f32 = 180.0;
const TAB_MIN_WIDTH_PX: f32 = 48.0;
const TAB_ICON_PX: f32 = 14.0;
const TAB_CLOSE_SLOT_PX: f32 = 16.0;
const TAB_CLOSE_ICON_PX: f32 = 12.0;
const TAB_DIRTY_DOT_PX: f32 = 7.0;
const TAB_ACCENT_LINE_PX: f32 = 2.0;
const NEW_TAB_ICON_PX: f32 = 14.0;

pub(super) fn content_top(banner_visible: bool) -> f32 {
    if banner_visible {
        TITLE_BAR_HEIGHT_PX + SETTINGS_BANNER_HEIGHT_PX
    } else {
        TITLE_BAR_HEIGHT_PX
    }
}

fn banner_message(errors: &[SettingsError], language: Language) -> String {
    let texts = texts_for(language);
    let Some(first) = errors.first() else {
        return String::new();
    };
    let place = first
        .line
        .map_or(String::new(), |line| (texts.banner_place)(line));
    let rest = match errors.len() - 1 {
        0 => String::new(),
        others => (texts.banner_rest)(others),
    };
    (texts.banner)(&settings_error(language, &first.kind), &place, &rest)
}

impl Workspace {
    pub(super) fn banner_visible(&self, cx: &App) -> bool {
        let errors = settings_errors(cx);
        !errors.is_empty() && self.dismissed_errors.as_deref() != Some(errors)
    }

    fn tab_icon(&self, tab: &Tab, cx: &App) -> Icon {
        match &tab.content {
            TabContent::Terminal(_) => Icon::Terminal,
            TabContent::File(file) => file_icon(file.read(cx).path()),
            TabContent::Image(image) => file_icon(image.read(cx).path()),
            TabContent::SidePreview(side) => {
                let source = self.locate_tab(side.source_tab);
                source
                    .and_then(|(pane, index)| self.panes[pane].tabs[index].file())
                    .map_or(Icon::File, |file| file_icon(file.read(cx).path()))
            }
            TabContent::Architecture(_) => Icon::Network,
            TabContent::Failed(_) => Icon::File,
        }
    }

    fn render_tab_bar(
        &self,
        pane_id: PaneId,
        pane: &Pane,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let close_tooltip = SharedString::from(texts(cx).close_tab_tooltip);
        let new_tab_tooltip = SharedString::from(texts(cx).new_tab_tooltip);
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .w_full()
            .h(px(TAB_BAR_HEIGHT_PX))
            .debug_selector(|| "tab-bar".into())
            .bg(theme.surface.panel)
            .text_size(px(TAB_FONT_SIZE_PX));
        let mut tabs = div().flex().flex_row().flex_1().min_w(px(0.0)).h_full();
        let workspace = cx.entity();
        for (index, tab) in pane.tabs.iter().enumerate() {
            let active = index == pane.active;
            let id = tab.id;
            let drag = TabDrag {
                tab: id,
                title: tab.title(cx).into(),
            };
            let mark = self.close_mark(tab, active, cx);
            let slot = div()
                .id(("tab-close", id))
                .debug_selector(|| format!("tab-close-slot-{id}"))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .size(px(TAB_CLOSE_SLOT_PX))
                .rounded(px(theme.radius.small));
            let close = match mark {
                CloseMark::Close => slot
                    .hover(|style| style.bg(theme.surface.hover))
                    .cursor_pointer()
                    .tooltip({
                        let close_tooltip = close_tooltip.clone();
                        move |_, cx| TextTooltip::build(close_tooltip.clone(), cx)
                    })
                    .child(
                        icon(Icon::Close)
                            .debug_selector(|| format!("tab-close-icon-{id}"))
                            .size(px(TAB_CLOSE_ICON_PX))
                            .text_color(theme.text.muted),
                    ),
                CloseMark::Dirty => slot.cursor_pointer().child(
                    div()
                        .debug_selector(|| format!("tab-dirty-dot-{id}"))
                        .size(px(TAB_DIRTY_DOT_PX))
                        .rounded_full()
                        .bg(self.dirty_color(tab, cx)),
                ),
                CloseMark::Hidden => slot,
            }
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.close_tab_with_id(id, window, cx);
            }));
            let text_color = if active {
                theme.text.strong
            } else {
                theme.text.muted
            };
            let tooltip = SharedString::from(tab.tooltip(cx));
            let focused_selected = active && pane_id == self.panes.focused();
            tabs = tabs.child(
                div()
                    .id(("tab", id))
                    .debug_selector(|| format!("tab-{id}"))
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .max_w(px(TAB_WIDTH_PX))
                    .min_w(px(TAB_MIN_WIDTH_PX))
                    .flex_shrink(1.0)
                    .h_full()
                    .cursor_pointer()
                    .bg(if active {
                        theme.surface.base
                    } else {
                        theme.surface.panel
                    })
                    .text_color(text_color)
                    .when(focused_selected, |tab_element| {
                        tab_element.child(
                            div()
                                .debug_selector(|| format!("tab-accent-{id}"))
                                .absolute()
                                .top_0()
                                .left_0()
                                .w_full()
                                .h(px(TAB_ACCENT_LINE_PX))
                                .bg(theme.accent.primary),
                        )
                    })
                    .child({
                        let kind = self.tab_icon(tab, cx);
                        icon(kind)
                            .debug_selector(|| format!("tab-icon-{id}-{}", kind.path()))
                            .flex_none()
                            .size(px(TAB_ICON_PX))
                            .text_color(text_color)
                    })
                    .child({
                        let title = div().min_w(px(0.0)).truncate().child(tab.title(cx));
                        if tab.preview { title.italic() } else { title }
                    })
                    .child(close)
                    .tooltip(move |_, cx| TextTooltip::build(tooltip.clone(), cx))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.hovered_tab = Some(id);
                        } else if this.hovered_tab == Some(id) {
                            this.hovered_tab = None;
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            this.pin_tab(id, cx);
                        }
                        this.select_tab_with_id(id, window, cx)
                    }))
                    .on_drag(drag, {
                        let workspace = workspace.clone();
                        move |drag, _, _, cx| {
                            workspace.update(cx, |workspace, cx| workspace.pin_tab(id, cx));
                            cx.new(|_| TabDragPreview::new(drag))
                        }
                    })
                    .on_drag_move::<TabDrag>(cx.listener(
                        move |this, event: &DragMoveEvent<TabDrag>, _, cx| {
                            let position = event.event.position;
                            if !event.bounds.contains(&position) {
                                return;
                            }
                            let (index, line_x) = if position.x > event.bounds.center().x {
                                (index + 1, event.bounds.right())
                            } else {
                                (index, event.bounds.left())
                            };
                            let target = DropTarget::Tab {
                                pane: pane_id,
                                index,
                                line_x: f32::from(line_x),
                            };
                            this.set_drop_target(Some(target), cx);
                        },
                    )),
            );
        }
        let tabs = tabs.child(
            div()
                .flex_1()
                .h_full()
                .on_drag_move::<TabDrag>(cx.listener(end_of_bar_target(pane_id))),
        );
        let new_tab = div()
            .id(("tab-new", pane_id))
            .debug_selector(|| format!("tab-new-{pane_id}"))
            .flex_none()
            .px_3()
            .h_full()
            .flex()
            .items_center()
            .hover(|style| style.bg(theme.surface.hover))
            .cursor_pointer()
            .tooltip(move |_, cx| TextTooltip::build(new_tab_tooltip.clone(), cx))
            .child({
                let kind = Icon::Plus;
                icon(kind)
                    .debug_selector(|| format!("tab-new-icon-{pane_id}-{}", kind.path()))
                    .size(px(NEW_TAB_ICON_PX))
                    .text_color(theme.text.muted)
            })
            .on_drag_move::<TabDrag>(cx.listener(end_of_bar_target(pane_id)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.new_tab(pane_id, window, cx)
            }));
        bar = bar.child(tabs).child(new_tab);
        bar
    }

    fn render_pane(
        &self,
        pane_id: PaneId,
        rect: &Rect,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let pane = &self.panes[pane_id];
        let active = pane.tabs.get(pane.active);
        let body = match active.map(|tab| &tab.content) {
            Some(TabContent::Terminal(terminal)) => div().size_full().child(terminal.clone()),
            Some(TabContent::File(file)) => match active.and_then(Tab::previewing) {
                Some(view) => div().size_full().child(view.element()),
                None => div().size_full().child(file.clone()),
            },
            Some(TabContent::Image(image)) => div().size_full().child(image.clone()),
            Some(TabContent::SidePreview(side)) => div().size_full().child(side.view.element()),
            Some(TabContent::Architecture(view)) => div().size_full().child(view.clone()),
            Some(TabContent::Failed(failure)) => {
                let message = failure.message(texts(cx));
                div()
                    .size_full()
                    .p_4()
                    .bg(theme.surface.base)
                    .text_color(theme.text.strong)
                    .child(
                        div()
                            .debug_selector(|| format!("failed-tab-message:{message}"))
                            .child(message.clone()),
                    )
            }
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.surface.base)
                .text_color(theme.text.muted)
                .child(
                    div()
                        .debug_selector(|| format!("no-tabs-message:{}", texts(cx).no_tabs_message))
                        .child(texts(cx).no_tabs_message),
                ),
        };
        let mut element = div()
            .id(("pane", pane_id))
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .flex()
            .flex_col()
            .capture_any_mouse_down(cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                this.focus_pane(pane_id, window, cx)
            }))
            .on_drag_move::<TabDrag>(cx.listener(
                move |this, event: &DragMoveEvent<TabDrag>, _, cx| {
                    let position = event.event.position;
                    if !event.bounds.contains(&position) {
                        return;
                    }
                    let left = f32::from(event.bounds.origin.x);
                    let top = f32::from(event.bounds.origin.y);
                    let target = if f32::from(position.y) < top + TAB_BAR_HEIGHT_PX {
                        let len = this.panes.get(pane_id).map_or(0, |pane| pane.tabs.len());
                        DropTarget::Tab {
                            pane: pane_id,
                            index: len,
                            line_x: left,
                        }
                    } else {
                        let body = Rect::new(
                            left,
                            top + TAB_BAR_HEIGHT_PX,
                            f32::from(event.bounds.size.width),
                            f32::from(event.bounds.size.height) - TAB_BAR_HEIGHT_PX,
                        );
                        DropTarget::Zone {
                            pane: pane_id,
                            zone: zone_at(&body, f32::from(position.x), f32::from(position.y)),
                        }
                    };
                    this.set_drop_target(Some(target), cx);
                },
            ))
            .child(self.render_tab_bar(pane_id, pane, cx))
            .child(div().flex_1().min_h(px(0.0)).child(body));
        if cx.has_active_drag() {
            element = element.child(self.render_drop_overlay(pane_id, rect, cx));
        }
        if pane_id != self.panes.focused() {
            element = element.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(theme.surface.dim),
            );
        }
        element
    }

    fn render_settings_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let message = banner_message(settings_errors(cx), language(cx));
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(|| id.into())
                .flex()
                .flex_none()
                .items_center()
                .px(px(8.0))
                .h(px(SETTINGS_BANNER_HEIGHT_PX - 8.0))
                .rounded(px(theme.radius.small))
                .bg(theme.surface.raised)
                .hover(|style| style.bg(theme.surface.hover))
                .cursor_pointer()
                .child(label)
        };
        div()
            .id("settings-banner")
            .debug_selector(|| "settings-banner".into())
            .absolute()
            .left_0()
            .top(px(TITLE_BAR_HEIGHT_PX))
            .w_full()
            .h(px(SETTINGS_BANNER_HEIGHT_PX))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .bg(theme.status.conflict_surface)
            .text_size(px(SETTINGS_BANNER_FONT_SIZE_PX))
            .text_color(theme.text.primary)
            .occlude()
            .child(
                div()
                    .debug_selector(|| "settings-banner-message".into())
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .child(message),
            )
            .child(
                button("settings-banner-open", texts(cx).banner_open).on_click(cx.listener(
                    |_, _: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(OpenSettings), cx)
                    },
                )),
            )
            .child(
                button("settings-banner-dismiss", SETTINGS_BANNER_DISMISS_LABEL).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.dismissed_errors = Some(settings_errors(cx).to_vec());
                        cx.notify();
                    }),
                ),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.perf_on_render(window, cx);
        if settings_errors(cx).is_empty() {
            self.dismissed_errors = None;
        }
        let layout = self.layout(window, cx);
        self.fit_hidden_tabs(&layout, cx);
        let mut root =
            div()
                .size_full()
                .relative()
                .bg(Theme::of(cx).border.subtle)
                .track_focus(&self.focus_handle)
                .on_drag_move::<TabDrag>(cx.listener(|this, _: &DragMoveEvent<TabDrag>, _, cx| {
                    this.set_drop_target(None, cx)
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.title_bar_pressed = false;
                        this.set_drop_target(None, cx)
                    }),
                )
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.perf_on_key_down(window, cx);
                    if event.keystroke.key == "escape" && cx.has_active_drag() {
                        this.cancel_tab_drag(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_action(
                    cx.listener(|this, _: &CloseWindow, window, cx| this.close_window(window, cx)),
                )
                .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
                .on_action(cx.listener(|_, _: &Zoom, window, _| window.zoom_window()))
                .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                    this.new_tab(this.panes.focused(), window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &CloseTab, window, cx| this.close_active_tab(window, cx)),
                )
                .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                    this.select_adjacent_tab(true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                    this.select_adjacent_tab(false, window, cx)
                }))
                .on_action(cx.listener(|this, action: &SelectTab, window, cx| {
                    this.select_tab(this.panes.focused(), action.0, window, cx)
                }))
                .on_action(cx.listener(|this, _: &SelectLastTab, window, cx| {
                    this.select_last_tab(window, cx)
                }))
                .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                    this.split(Axis::Horizontal, window, cx)
                }))
                .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                    this.split(Axis::Vertical, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                    this.toggle_sidebar(window, cx)
                }))
                .on_action(cx.listener(|this, _: &TogglePreview, window, cx| {
                    this.toggle_preview(window, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenPreviewToSide, window, cx| {
                    this.open_preview_to_side(window, cx)
                }))
                // GPUI disables a menu item whose action no element on the focus path handles.
                .when(self.folder.is_some(), |root| {
                    root.on_action(cx.listener(|this, _: &OpenArchitecture, window, cx| {
                        this.open_architecture(window, cx)
                    }))
                })
                .on_action(cx.listener(|this, _: &FocusFileTree, window, cx| {
                    this.focus_tree(true, window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &FocusSearch, window, cx| this.focus_search(window, cx)),
                )
                .on_action(cx.listener(|this, _: &ToggleFileFinder, window, cx| {
                    this.toggle_finder(window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneLeft, window, cx| {
                    this.focus_neighbor(Direction::Left, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneRight, window, cx| {
                    this.focus_neighbor(Direction::Right, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneUp, window, cx| {
                    this.focus_neighbor(Direction::Up, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneDown, window, cx| {
                    this.focus_neighbor(Direction::Down, window, cx)
                }));
        let top = content_top(self.banner_visible(cx));
        for (id, rect) in &layout.panes {
            root = root.child(self.render_pane(*id, rect, cx));
        }
        for (number, divider) in layout.dividers.iter().enumerate() {
            root = root.child(self.render_divider(number, divider, cx));
        }
        if let Some(sidebar) = self.sidebar.as_ref().filter(|sidebar| sidebar.visible) {
            let width = sidebar.width_in(f32::from(window.viewport_size().width));
            root = root
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(top))
                        .bottom_0()
                        .w(px(width))
                        .debug_selector(|| "sidebar".into())
                        .child(self.render_sidebar(sidebar, cx)),
                )
                .child(self.render_sidebar_divider(width, top, cx));
        }
        root = root.child(self.render_title_bar(cx));
        if self.banner_visible(cx) {
            root = root.child(self.render_settings_banner(cx));
        }
        root = root.children(ui::toast::render_toasts(window, cx));
        if let Some(open) = &self.finder {
            root = root.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .size_full()
                    .child(open.finder.clone()),
            );
        }
        root.children(self.render_drag_overlay(cx))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::Duration;

    use gpui::{AppContext, CursorStyle, Hsla, TestAppContext, VisualTestContext, px};

    use crate::pane_tree::PaneId;
    use settings::{SettingsError, SettingsErrorKind};
    use ui::assets::Icon;
    use ui::mono_font::Metrics;
    use ui::test_support::{
        assert_eventually, draw, draw_frame, install_settings, is_drawn_in_first_window,
    };
    use ui::theme::Theme;

    use super::super::sidebar_frame::{SIDEBAR_DEFAULT_WIDTH_PX, SIDEBAR_MODE_BAR_HEIGHT_PX};
    use super::super::tabs::TabContent;
    use super::super::test_support::*;
    use super::super::*;
    use super::*;

    // Summary: The pane area, the sidebar, and the grab handle at their border start below the
    // title bar, and the terminal row count is determined by the remaining height.
    #[gpui::test]
    fn panes_and_sidebar_start_below_title_bar(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder (with a sidebar).
        let _fixture = setup(cx);
        let (_dir, path) = folder("proj");
        open_active_window(cx, Some(&path));
        draw_frame(cx);
        let pane = focused_pane_id(cx);

        // Act: Check the pane area, the sidebar, the border handle, and the terminal row count.
        let rect = pane_rect(cx, pane);
        let sidebar = debug_bounds_of(cx, "sidebar");
        let divider = debug_bounds_of(cx, "sidebar-divider");
        let height = with_workspace(cx, |_, window, _| f32::from(window.viewport_size().height));
        let rows = terminal_grid(cx, pane).1;
        let expected_rows = with_workspace(cx, |_, window, cx| {
            Metrics::measure(window.text_system(), Theme::of(cx))
                .grid_size(rect.width, height - TITLE_BAR_HEIGHT_PX - TAB_BAR_HEIGHT_PX)
                .1
        });

        // Assert: The top edge of the pane is at 34px, and its height is all the remainder.
        assert_eq!(rect.y, 34.0);
        assert_eq!(rect.height, height - 34.0);

        // Assert: The top edges of the sidebar and the border handle are also at 34px.
        assert_eq!(f32::from(sidebar.top()), 34.0);
        assert_eq!(f32::from(divider.top()), 34.0);

        // Assert: The row count is determined by the height excluding the title bar and the tab
        // bar.
        assert_eq!(rows, expected_rows);
    }

    // Summary: A pane after its last tab is closed shows a hint to open a new terminal, at the
    // center of the pane.
    #[gpui::test]
    fn empty_pane_shows_hint_at_center(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder and close its tab.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        dispatch(cx, CloseTab);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();

        // Act: Read the display area of the hint and the window size.
        let hint = visual
            .debug_bounds("no-tabs-message:Press ⌘T to open a new terminal")
            .unwrap();
        let viewport = visual.update(|window, _| window.viewport_size());

        // Assert: The hint is not empty, is horizontally centered, and appears below the tab bar.
        assert!(hint.size.width > px(0.0) && hint.size.height > px(0.0));
        assert!((hint.center().x - viewport.width / 2.0).abs() < px(2.0));
        assert!(hint.origin.y >= px(TAB_BAR_HEIGHT_PX));
    }

    fn focused_tab_selector(cx: &mut TestAppContext, index: usize) -> &'static str {
        let pane = with_workspace(cx, |workspace, _, _| workspace.panes.focused());
        tab_selector(cx, pane, index)
    }

    // Summary: The accent line is drawn at the top edge of the selected tab, the full width of the
    // tab and `TAB_ACCENT_LINE_PX` high.
    #[gpui::test]
    fn accent_line_is_at_the_top_edge_of_the_tab(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` pinned in the focused pane.
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        let pane = only_file_pane(cx);
        let id = tab_id(cx, pane, 0);

        // Act: Read the bounds of the line and the tab.
        let tab_selector = tab_selector(cx, pane, 0);
        let tab = debug_bounds_of(cx, tab_selector);
        let accent = debug_bounds_of(cx, Box::leak(format!("tab-accent-{id}").into_boxed_str()));

        // Assert: The top of the line is the top of the tab, its width equals the tab's, and its
        // height is `TAB_ACCENT_LINE_PX`.
        assert_eq!(accent.top(), tab.top());
        assert_eq!(accent.size.width, tab.size.width);
        assert_eq!(f32::from(accent.size.height), TAB_ACCENT_LINE_PX);
    }

    // Summary: When the pointer is over the x of the close box itself, the box background becomes
    // `surface.hover`, and it disappears when the pointer leaves.
    #[gpui::test]
    fn pointer_on_the_close_mark_highlights_its_slot(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` pinned, and put the pointer in the middle of the tab, outside the
        // box.
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        let pane = only_file_pane(cx);
        let slot = Box::leak(format!("tab-close-slot-{}", tab_id(cx, pane, 0)).into_boxed_str());
        move_pointer_to_tab(cx, pane, 0);
        draw_frame(cx);

        // Assert: The box has no background.
        assert_eq!(backgrounds_at(cx, slot), []);

        // Act: Move the pointer to the center of the box.
        let center = debug_bounds_of(cx, slot).center();
        mouse_move(cx, f32::from(center.x), f32::from(center.y), false);
        draw_frame(cx);

        // Assert: The box background becomes `surface.hover`.
        assert_all_painted_with(
            &backgrounds_at(cx, slot),
            Hsla::from(Theme::DUSK.surface.hover),
        );

        // Act: Move the pointer back to the middle of the tab, outside the box.
        move_pointer_to_tab(cx, pane, 0);
        draw_frame(cx);

        // Assert: The box background is gone again.
        assert_eq!(backgrounds_at(cx, slot), []);
    }

    // Summary: The new-tab button is drawn with the `Plus` icon.
    #[gpui::test]
    fn new_tab_button_draws_the_plus_icon(cx: &mut TestAppContext) {
        // Arrange: Open a file tab.
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        let pane = only_file_pane(cx);

        // Act & Assert: The new-tab button has the `Plus` icon.
        assert!(is_drawn_in_first_window(
            cx,
            format!("tab-new-icon-{pane}-{}", Icon::Plus.path())
        ));
    }

    // Summary: A side-by-side preview tab is drawn with the icon of the original file type.
    #[gpui::test]
    fn side_preview_tab_draws_the_icon_of_its_source_file(cx: &mut TestAppContext) {
        // Arrange: Open the Markdown `note.md` side by side.
        let (_fixture, _source_pane, _side_pane) = open_side_by_side(cx);
        let (_, side_tab, _) = side_tabs(cx).remove(0);

        // Act & Assert: The preview tab has the `FileText` icon.
        assert!(is_drawn_in_first_window(
            cx,
            format!("tab-icon-{side_tab}-{}", Icon::FileText.path())
        ));
    }

    // Summary: A tab that failed to start is drawn with the `File` icon.
    #[gpui::test]
    fn failed_tab_draws_the_file_icon(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder and make that folder impossible to enter.
        let _fixture = setup(cx);
        let (_dir, path) = folder("a");
        open_active_window(cx, Some(&path));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = LockedDir {
            path: path.clone(),
            _dir: tempfile::tempdir().unwrap(),
        };

        // Act: Send the new-tab action.
        dispatch(cx, NewTab);

        // Assert: The failed tab has the `File` icon.
        let failed = with_workspace(cx, |workspace, _, _| {
            let tab = &workspace.panes.focused_pane().tabs[1];
            assert!(matches!(tab.content, TabContent::Failed(_)));
            tab.id
        });
        assert!(is_drawn_in_first_window(
            cx,
            format!("tab-icon-{failed}-{}", Icon::File.path())
        ));
    }

    // Summary: The summary and the title of a failed tab, as drawn, follow the language of the
    // settings, and the cause stays as the lower layers report it.
    #[gpui::test]
    fn failed_tab_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Make a failed tab by starting a terminal in a folder that cannot be entered.
        let _fixture = setup(cx);
        let (_dir, path) = folder("a");
        open_active_window(cx, Some(&path));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = LockedDir {
            path: path.clone(),
            _dir: tempfile::tempdir().unwrap(),
        };
        dispatch(cx, NewTab);
        let read = |cx: &mut TestAppContext| {
            with_workspace(cx, |workspace, _, cx| {
                let tab = &workspace.panes.focused_pane().tabs[1];
                let TabContent::Failed(failure) = &tab.content else {
                    panic!("the tab did not fail");
                };
                (
                    failure.message(texts(cx)),
                    tab.title(cx),
                    failure.detail.clone(),
                )
            })
        };

        // Act: Read the tab in English, draw it, switch to Japanese, and read and draw it again.
        let english = read(cx);
        let english_drawn =
            is_drawn_in_first_window(cx, format!("failed-tab-message:{}", english.0));
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        let japanese = read(cx);
        let japanese_drawn =
            is_drawn_in_first_window(cx, format!("failed-tab-message:{}", japanese.0));

        // Assert: Only the summary and the title change, the cause is the same, and the summary
        // that is drawn is the one of the language.
        assert!(english.0.starts_with("Couldn't start the command: "));
        assert_eq!(english.1, "Failed to Start");
        assert!(japanese.0.starts_with("コマンドを起動できませんでした: "));
        assert_eq!(japanese.1, "起動に失敗");
        assert_eq!(english.2, japanese.2);
        assert!(english.0.ends_with(&english.2));
        assert!(english_drawn);
        assert!(japanese_drawn);
    }

    // Summary: The hint of an empty pane and the tooltips of the tab bar, as drawn, follow the
    // language.
    #[gpui::test]
    fn tab_bar_texts_follow_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a window with a pinned tab.
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        let pane = only_file_pane(cx);
        let slot = Box::leak(format!("tab-close-slot-{}", tab_id(cx, pane, 0)).into_boxed_str());
        let new_tab = Box::leak(format!("tab-new-{pane}").into_boxed_str());

        // Act: Switch to Japanese, hover the close box and the new-tab button, and close the tabs.
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        let center = debug_bounds_of(cx, slot).center();
        show_tooltip_at(cx, (f32::from(center.x), f32::from(center.y)));
        let close_drawn = is_drawn_in_first_window(cx, "text-tooltip-閉じる（⌘W）".to_owned());
        let center = debug_bounds_of(cx, new_tab).center();
        show_tooltip_at(cx, (f32::from(center.x), f32::from(center.y)));
        let new_tab_drawn =
            is_drawn_in_first_window(cx, "text-tooltip-新しいタブ（⌘T）".to_owned());
        while with_workspace(cx, |workspace, _, _| {
            !workspace.panes.focused_pane().tabs.is_empty()
        }) {
            dispatch(cx, CloseTab);
        }

        // Assert: The tooltips and the hint that are drawn are the Japanese ones.
        assert!(close_drawn);
        assert!(new_tab_drawn);
        assert!(is_drawn_in_first_window(
            cx,
            "no-tabs-message:Cmd+T で新しいターミナルを開く".to_owned()
        ));
    }

    // Summary: Each kind of settings error reads as a sentence in each language.
    #[test]
    fn banner_message_speaks_each_language() {
        // Arrange: One error of each of the six kinds, the first with a line.
        let theme = settings::Setting::Theme;
        let kinds = [
            SettingsErrorKind::UnknownValue {
                setting: theme,
                value: "nope".to_owned(),
                allowed: vec!["dusk", "dawn"],
            },
            SettingsErrorKind::NotAString {
                setting: settings::Setting::Language,
            },
            SettingsErrorKind::Syntax {
                message: "expected `=`".to_owned(),
            },
            SettingsErrorKind::UnknownKey {
                name: "colour".to_owned(),
            },
            SettingsErrorKind::Unreadable {
                reason: "permission denied".to_owned(),
            },
            SettingsErrorKind::NotABoolean { key: "auto_update" },
        ];
        let errors: Vec<SettingsError> = kinds
            .iter()
            .enumerate()
            .map(|(index, kind)| SettingsError {
                line: (index == 0).then_some(3),
                kind: kind.clone(),
            })
            .collect();

        // Act & Assert: The banner is in the chosen language, and the keys and values are shown
        // as they are.
        assert_eq!(
            banner_message(&errors, Language::En),
            "The settings file has errors: theme: unknown theme \"nope\". Use \"dusk\" or \"dawn\" (line 3) and 5 more"
        );
        assert_eq!(
            banner_message(&errors, Language::Ja),
            "設定ファイルに誤りがあります：theme：知らないテーマ「nope」。使えるのは \"dusk\"・\"dawn\"（3 行目） ほか 5 件"
        );

        // Act & Assert: Every kind reads in each language.
        let english = [
            "theme: unknown theme \"nope\". Use \"dusk\" or \"dawn\"",
            "language: write it as a string",
            "syntax error: expected `=`",
            "unknown setting \"colour\"",
            "can't read the settings file: permission denied",
            "auto_update: write it as true or false",
        ];
        let japanese = [
            "theme：知らないテーマ「nope」。使えるのは \"dusk\"・\"dawn\"",
            "language：文字列で書く",
            "書式の誤り：expected `=`",
            "知らない項目「colour」",
            "設定ファイルを読めない：permission denied",
            "auto_update：true か false で書く",
        ];
        for (index, kind) in kinds.iter().enumerate() {
            assert_eq!(settings_error(Language::En, kind), english[index]);
            assert_eq!(settings_error(Language::Ja, kind), japanese[index]);
        }
    }

    // Summary: The tooltip of a terminal tab has two lines, the name and the current folder.
    #[gpui::test]
    fn terminal_tab_tooltip_is_name_and_folder(cx: &mut TestAppContext) {
        // Arrange: Start, in the window with a folder, a shell that sets its title and then waits.
        let _fixture = setup_with_script(cx, "printf '\\033]2;my-title\\007'; exec sleep 60");
        let (_dir, path) = folder("proj");
        open_active_window(cx, Some(&path));
        let pane = with_workspace(cx, |workspace, _, _| workspace.panes.focused());

        // Act: Reread the tooltip until the name becomes the title.

        // Assert: Once the name becomes the title, the tooltip is two lines, that name and the
        // folder.
        assert_eventually(cx, "the condition was not met", |cx| {
            with_workspace(cx, |workspace, _, cx| {
                workspace.panes[pane].tabs[0].tooltip(cx) == format!("my-title\n{}", path.display())
            })
        });
    }

    fn show_tooltip_at(cx: &mut TestAppContext, (x, y): (f32, f32)) {
        mouse_move(cx, x, y, false);
        draw_frame(cx);
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }

    // Summary: Putting the pointer over a tab shows the tab's full name in the tooltip.
    #[gpui::test]
    fn hovering_a_tab_shows_its_tooltip(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` pinned.
        let _fixture = open_tab_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned_and_loaded(cx, "a.txt");
        let pane = only_file_pane(cx);
        let expected = format!("text-tooltip-{}", path.join("a.txt").display());

        // Assert: Before the pointer is placed, no tooltip is shown.
        assert!(!is_drawn_in_first_window(cx, expected.clone()));

        // Act: Put the pointer in the middle of the tab and wait.
        let point = tab_point(cx, pane, 0, 0.4);
        show_tooltip_at(cx, point);

        // Assert: A tooltip with the file's absolute path appears.
        assert!(is_drawn_in_first_window(cx, expected));
    }

    // Summary: Putting the pointer over the close box and the new-tab button shows their names in
    // tooltips.
    #[gpui::test]
    fn close_mark_and_new_tab_button_show_their_names(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` pinned.
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        let pane = only_file_pane(cx);
        let slot = Box::leak(format!("tab-close-slot-{}", tab_id(cx, pane, 0)).into_boxed_str());
        let new_tab = Box::leak(format!("tab-new-{pane}").into_boxed_str());

        // Act: Put the pointer at the center of the close box and wait.
        let center = debug_bounds_of(cx, slot).center();
        show_tooltip_at(cx, (f32::from(center.x), f32::from(center.y)));

        // Assert: The tooltip of the close box appears.
        assert!(is_drawn_in_first_window(
            cx,
            "text-tooltip-Close (⌘W)".to_string()
        ));

        // Act: Move the pointer to the center of the new-tab button and wait.
        let center = debug_bounds_of(cx, new_tab).center();
        show_tooltip_at(cx, (f32::from(center.x), f32::from(center.y)));

        // Assert: The tooltip of the new-tab button appears.
        assert!(is_drawn_in_first_window(
            cx,
            "text-tooltip-New Tab (⌘T)".to_string()
        ));
    }

    /// The background of a rectangle (a solid color one) that lies inside the element and covers at
    /// least half of its area.
    fn backgrounds_filling(cx: &mut TestAppContext, selector: &'static str) -> Vec<Hsla> {
        let [x, y, width, height] = scaled_rect(cx, selector);
        solid_backgrounds(cx, |rect| {
            rect[0] >= x - 0.5
                && rect[1] >= y - 0.5
                && rect[0] + rect[2] <= x + width + 0.5
                && rect[1] + rect[3] <= y + height + 0.5
                && rect[2] * rect[3] * 2.0 >= width * height
        })
    }

    // Summary: Content surfaces (file, preview) are drawn on `surface.base` and frames (title bar,
    // tab bar, switcher band) on `surface.panel`, and the selected tab and the switcher box are
    // `surface.base`.
    #[gpui::test]
    fn surfaces_use_the_role_of_each_area(cx: &mut TestAppContext) {
        // Arrange: Open two tabs, `note.md` in preview and `main.rs` as source (the later-opened
        // `main.rs` is selected).
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");
        open_pinned_and_loaded(cx, "main.rs");
        draw_frame(cx);
        let theme = Theme::DUSK;
        let panel = Hsla::from(theme.surface.panel);
        let base = Hsla::from(theme.surface.base);

        // Assert: The frame is `panel`, the selected tab and the switcher box are `base`, and the
        // unselected tab is `panel`.
        assert_all_painted_with(&backgrounds_at(cx, "title-bar"), panel);
        assert_all_painted_with(&backgrounds_at(cx, "tab-bar"), panel);
        assert_all_painted_with(&backgrounds_at(cx, "sidebar-mode-bar"), panel);
        let (selected, other) = (focused_tab_selector(cx, 1), focused_tab_selector(cx, 0));
        assert_all_painted_with(&backgrounds_at(cx, selected), base);
        assert_all_painted_with(&backgrounds_at(cx, other), panel);
        assert_all_painted_with(&backgrounds_at(cx, "sidebar-mode-frame"), base);

        // Assert: The source surface is painted with `base` only.
        assert_all_painted_with(&backgrounds_at(cx, "file-view"), base);
        assert_all_painted_with(&backgrounds_filling(cx, "file-view"), base);

        // Act: Switch to the preview tab.
        let pane = with_workspace(cx, |workspace, _, _| workspace.panes.focused());
        let (tab_x, tab_y) = tab_point(cx, pane, 0, 0.3);
        click(cx, tab_x, tab_y, 1);
        draw_frame(cx);

        // Assert: The preview surface is painted with `base` only.
        assert_all_painted_with(&backgrounds_at(cx, "markdown-view"), base);
        assert_all_painted_with(&backgrounds_filling(cx, "markdown-view"), base);
    }

    // Summary: There is no line under the title bar, and the separator between the sidebar and the
    // panes remains with width `DIVIDER_PX`.
    #[gpui::test]
    fn title_bar_has_no_bottom_line_but_pane_divider_remains(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder and draw it.
        let (_fixture, _dir, _path) = open_search_window(cx);
        draw_frame(cx);
        let scale = cx
            .update_window(cx.windows()[0], |_, window, _| window.scale_factor())
            .unwrap();
        let [_, title_y, _, title_height] = scaled_rect(cx, "title-bar");
        let [mode_x, _, mode_width, _] = scaled_rect(cx, "sidebar-mode-bar");
        let [tab_x, tab_y, _, _] = scaled_rect(cx, "tab-bar");

        // Act: Read the background of the rectangle drawn over the same bounds as the title bar.
        let title_rect = scaled_rect(cx, "title-bar");
        let backgrounds: Vec<Hsla> = painted_quads(cx)
            .iter()
            .filter(|quad| {
                quad_rect(quad)
                    .iter()
                    .zip(title_rect)
                    .all(|(a, b)| (a - b).abs() < 0.5)
            })
            .filter_map(|quad| quad.background.as_solid())
            .collect();

        // Assert: The whole bounds are the `surface.panel` background, there is no `border.subtle`
        // background that would represent a bottom line, and the top of the tab bar touches the
        // bottom of the title bar.
        assert_eq!(backgrounds, [Hsla::from(Theme::DUSK.surface.panel)]);
        assert!((tab_y - (title_y + title_height)).abs() < 0.5);

        // Assert: There is a gap of width `DIVIDER_PX` between the right edge of the sidebar and
        // the left edge of the tab bar.
        assert!((tab_x - (mode_x + mode_width) - DIVIDER_PX * scale).abs() < 0.5);
    }

    // Summary: The tab width follows the length of the name, so a short-named tab is narrower than
    // `TAB_WIDTH_PX` and a long-named tab fits within `TAB_WIDTH_PX`.
    #[gpui::test]
    fn tab_width_follows_the_name_up_to_the_maximum(cx: &mut TestAppContext) {
        // Arrange: Open files with a short name and a long name, pinned.
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        open_pinned_and_loaded(cx, LONG_FILE_NAME);
        let pane = only_file_pane(cx);

        // Act: Measure the widths of the two tabs.
        let short = tab_width(cx, pane, 0);
        let long = tab_width(cx, pane, 1);

        // Assert: The short-named tab is narrower than `TAB_WIDTH_PX`, and the long-named tab
        // equals `TAB_WIDTH_PX` within half a pixel.
        assert!(short < TAB_WIDTH_PX - 20.0, "{short}");
        assert!((long - TAB_WIDTH_PX).abs() < 0.5, "{long}");
    }

    // Summary: A tab shows the icon for the extension's type if it is a file, and the `Terminal`
    // icon if it is a terminal.
    #[gpui::test]
    fn tabs_draw_the_icon_of_their_kind(cx: &mut TestAppContext) {
        // Arrange: Open a non-Markdown `a.txt` pinned (a terminal tab is in another pane).
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        let file_pane = only_file_pane(cx);
        let terminal_pane = pane_ids(cx)
            .into_iter()
            .find(|pane| *pane != file_pane)
            .unwrap();
        let file_tab = tab_id(cx, file_pane, 0);
        let terminal_tab = tab_id(cx, terminal_pane, 0);

        // Act: Draw.
        draw_frame(cx);

        // Assert: The file tab shows `FileText` and the terminal tab shows the `Terminal` icon.
        assert!(is_drawn_in_first_window(
            cx,
            format!("tab-icon-{file_tab}-{}", Icon::FileText.path())
        ));
        assert!(is_drawn_in_first_window(
            cx,
            format!("tab-icon-{terminal_tab}-{}", Icon::Terminal.path())
        ));
    }

    // Summary: The accent line is drawn only on the selected tab of the focused pane.
    #[gpui::test]
    fn accent_line_marks_only_the_selected_tab_of_the_focused_pane(cx: &mut TestAppContext) {
        // Arrange: The file pane and the terminal pane each have tabs, and the file pane has focus.
        let _fixture = open_tab_window(cx);
        open_pinned_and_loaded(cx, "a.txt");
        open_pinned_and_loaded(cx, "b.txt");
        let file_pane = only_file_pane(cx);
        let terminal_pane = pane_ids(cx)
            .into_iter()
            .find(|pane| *pane != file_pane)
            .unwrap();
        assert_eq!(focused_pane_id(cx), file_pane);
        let accent = |cx: &mut TestAppContext, pane: PaneId, index: usize| {
            let id = tab_id(cx, pane, index);
            is_drawn_in_first_window(cx, format!("tab-accent-{id}"))
        };

        // Assert: In the focused pane, only the selected `b.txt` has the line.
        assert!(!accent(cx, file_pane, 0));
        assert!(accent(cx, file_pane, 1));
        assert!(!accent(cx, terminal_pane, 0));

        // Act: Move focus to the terminal pane.
        focus_pane_now(cx, terminal_pane);

        // Assert: The line moves to the selected tab of the terminal pane and disappears from the
        // file pane.
        assert!(accent(cx, terminal_pane, 0));
        assert!(!accent(cx, file_pane, 0));
        assert!(!accent(cx, file_pane, 1));
    }

    // Summary: The tooltip of a file tab is the absolute path with the home directory shortened to
    // `~`.
    #[gpui::test]
    fn file_tab_tooltip_is_the_absolute_path_with_home_shortened(cx: &mut TestAppContext) {
        // Arrange: Make the home directory the parent of the folder, and open `a.txt`.
        let _fixture = open_tab_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        cx.update(|cx| cx.global_mut::<Launch>().home = path.parent().map(Path::to_path_buf));
        open_pinned_and_loaded(cx, "a.txt");
        let pane = only_file_pane(cx);

        // Act: Read the tooltip of the opened tab.
        let tooltip = with_workspace(cx, |workspace, _, cx| {
            workspace.panes[pane].tabs[0].tooltip(cx)
        });

        // Assert: The home part becomes `~`.
        assert_eq!(tooltip, "~/proj/a.txt");
    }

    fn cursor_at(cx: &mut TestAppContext, x: f32, y: f32) -> CursorStyle {
        draw_frame(cx);
        mouse_move(cx, x, y, false);
        current_cursor(cx)
    }

    fn current_cursor(cx: &mut TestAppContext) -> CursorStyle {
        let state = cx.update(|cx| cx.debug_state());
        match state["windows"][0]["cursor_style"].as_str() {
            None | Some("Arrow") => CursorStyle::Arrow,
            Some("IBeam") => CursorStyle::IBeam,
            Some("PointingHand") => CursorStyle::PointingHand,
            Some("ResizeColumn") => CursorStyle::ResizeColumn,
            Some("ResizeRow") => CursorStyle::ResizeRow,
            Some(other) => panic!("unexpected shape: {other}"),
        }
    }

    fn open_file_beside_terminal(cx: &mut TestAppContext) -> (PaneId, PaneId) {
        let terminal = focused_pane_id(cx);
        open_pinned(cx, "a.txt");
        wait_for_files_loaded(cx);
        (terminal, only_file_pane(cx))
    }

    // Summary: The terminal body gets an I-beam, tabs, the tab-close x, and the add-tab + get a
    // hand, and the empty area of the tab bar gets an arrow.
    #[gpui::test]
    fn cursor_over_terminal_pane_follows_the_place(cx: &mut TestAppContext) {
        // Arrange: Open a window with one terminal tab.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let pane = focused_pane_id(cx);
        let rect = pane_rect(cx, pane);
        let bar_y = rect.y + TAB_BAR_HEIGHT_PX / 2.0;

        // Act & Assert: Over the body it is an I-beam.
        let body = body_point(cx, pane, 0.5, 0.5);
        assert_eq!(cursor_at(cx, body.0, body.1), CursorStyle::IBeam);

        // Act & Assert: Over a tab, the x, and the + it is a hand.
        let tab = tab_point(cx, pane, 0, 0.3);
        assert_eq!(cursor_at(cx, tab.0, tab.1), CursorStyle::PointingHand);
        let close = tab_point(cx, pane, 0, 0.9);
        assert_eq!(cursor_at(cx, close.0, close.1), CursorStyle::PointingHand);
        assert_eq!(
            cursor_at(cx, rect.x + rect.width - 8.0, bar_y),
            CursorStyle::PointingHand
        );

        // Act & Assert: Over the empty area of the tab bar it is an arrow.
        assert_eq!(
            cursor_at(cx, rect.x + rect.width / 2.0, bar_y),
            CursorStyle::Arrow
        );
    }

    // Summary: The file body gets an I-beam, and the line-number gutter gets an arrow.
    #[gpui::test]
    fn cursor_over_file_view_is_ibeam_in_text_and_arrow_in_gutter(cx: &mut TestAppContext) {
        // Arrange: Open a file next to the terminal.
        let _fixture = open_viewer_window(cx);
        let (_, file_pane) = open_file_beside_terminal(cx);
        let rect = pane_rect(cx, file_pane);
        let y = rect.y + TAB_BAR_HEIGHT_PX + 20.0;

        // Act & Assert: Over the body it is an I-beam.
        assert_eq!(cursor_at(cx, rect.x + 200.0, y), CursorStyle::IBeam);

        // Act & Assert: Over the line-number gutter it is an arrow.
        assert_eq!(cursor_at(cx, rect.x + 8.0, y), CursorStyle::Arrow);
    }

    // Summary: Tree items and the sidebar switcher get a hand, and the empty area of the tree gets
    // an arrow.
    #[gpui::test]
    fn cursor_over_sidebar_tree_follows_the_place(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = open_viewer_window(cx);

        // Act & Assert: Over a tree item it is a hand.
        assert_eq!(cursor_at(cx, 60.0, row_y(1)), CursorStyle::PointingHand);

        // Act & Assert: Over the "Files" and "Search" switcher entries it is a hand.
        assert_eq!(
            cursor_at(cx, 20.0, TITLE_BAR_HEIGHT_PX + 10.0),
            CursorStyle::PointingHand
        );
        assert_eq!(
            cursor_at(cx, mode_button_center_x(1), TITLE_BAR_HEIGHT_PX + 10.0),
            CursorStyle::PointingHand
        );

        // Act & Assert: Over the empty area below the tree items it is an arrow.
        assert_eq!(cursor_at(cx, 60.0, 600.0), CursorStyle::Arrow);
    }

    // Summary: The border with the sidebar and the gap between side-by-side panes get a horizontal
    // resize cursor, and the gap between stacked panes gets a vertical resize cursor.
    #[gpui::test]
    fn cursor_over_dividers_is_resize_in_their_direction(cx: &mut TestAppContext) {
        // Arrange: Open a folder, split to the right, and then split the right pane downward.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();
        open_active_window(cx, Some(&path));
        let left = focused_pane_id(cx);
        dispatch(cx, SplitRight);
        dispatch(cx, SplitDown);
        let bottom = focused_pane_id(cx);
        let left_rect = pane_rect(cx, left);
        let bottom_rect = pane_rect(cx, bottom);

        // Act & Assert: The border with the sidebar and the gap between the left and right panes
        // get a horizontal resize cursor.
        assert_eq!(
            cursor_at(cx, SIDEBAR_DEFAULT_WIDTH_PX + DIVIDER_PX / 2.0, 200.0),
            CursorStyle::ResizeColumn
        );
        assert_eq!(
            cursor_at(cx, left_rect.x + left_rect.width + DIVIDER_PX / 2.0, 200.0),
            CursorStyle::ResizeColumn
        );

        // Act & Assert: The gap between the upper and lower panes gets a vertical resize cursor.
        assert_eq!(
            cursor_at(
                cx,
                bottom_rect.x + bottom_rect.width / 2.0,
                bottom_rect.y - DIVIDER_PX / 2.0
            ),
            CursorStyle::ResizeRow
        );
    }

    // Summary: While dragging a border the resize cursor stays, and on release it returns to the
    // cursor of the place underneath.
    #[gpui::test]
    fn cursor_keeps_its_shape_while_dragging_a_divider(cx: &mut TestAppContext) {
        // Arrange: Open a file next to the terminal.
        let _fixture = open_viewer_window(cx);
        let (terminal, _) = open_file_beside_terminal(cx);
        let right_edge = with_workspace(cx, |_, window, _| f32::from(window.viewport_size().width));

        // Act: Grab the border between the panes and move it to the right edge.
        let rect = pane_rect(cx, terminal);
        let divider_x = rect.x + rect.width + DIVIDER_PX / 2.0;
        mouse_move(cx, divider_x, 200.0, false);
        mouse_down(cx, divider_x, 200.0);
        mouse_move(cx, right_edge - 2.0, 200.0, true);

        // Assert: During the drag it stays a horizontal resize cursor, and on release it becomes
        // the I-beam of the file body.
        assert_eq!(current_cursor(cx), CursorStyle::ResizeColumn);
        mouse_up(cx, right_edge - 2.0, 200.0);
        assert_eq!(current_cursor(cx), CursorStyle::IBeam);
    }

    // Summary: While dragging a tab it stays a hand over any body, and on release it returns to the
    // cursor of the place underneath.
    #[gpui::test]
    fn cursor_keeps_its_shape_while_dragging_a_tab(cx: &mut TestAppContext) {
        // Arrange: Open a file next to the terminal.
        let _fixture = open_viewer_window(cx);
        let (terminal, file_pane) = open_file_beside_terminal(cx);
        let terminal_body = body_point(cx, terminal, 0.2, 0.5);
        let file_body = body_point(cx, file_pane, 0.5, 0.5);

        // Act: Grab the file tab and move it over the terminal body.
        let file_tab = tab_point(cx, file_pane, 0, 0.3);
        start_tab_drag(cx, file_tab);
        mouse_move(cx, terminal_body.0, terminal_body.1, true);

        // Assert: During the drag it stays a hand, and on release it becomes the I-beam of the
        // terminal body.
        assert!(dragging(cx));
        assert_eq!(current_cursor(cx), CursorStyle::PointingHand);
        mouse_up(cx, terminal_body.0, terminal_body.1);
        assert_eq!(current_cursor(cx), CursorStyle::IBeam);

        // Act: Grab the terminal tab and move it over the file body.
        let terminal_tab = tab_point(cx, terminal, 0, 0.3);
        start_tab_drag(cx, terminal_tab);
        mouse_move(cx, file_body.0, file_body.1, true);

        // Assert: During the drag it stays a hand, and on release it becomes the I-beam of the file
        // body.
        assert!(dragging(cx));
        assert_eq!(current_cursor(cx), CursorStyle::PointingHand);
        mouse_up(cx, file_body.0, file_body.1);
        assert_eq!(current_cursor(cx), CursorStyle::IBeam);
    }

    // Summary: In the fuzzy file-name search, the field gets an I-beam, the candidates get a hand,
    // and outside the panel gets an arrow.
    #[gpui::test]
    fn cursor_over_file_finder_follows_the_place(cx: &mut TestAppContext) {
        // Arrange: Open a folder, show the fuzzy search, and show the candidates.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        open_finder_now(cx);
        wait_for_file_list(
            cx,
            &[
                ".gitignore",
                "a.txt",
                "b.txt",
                "c.txt",
                "docs/main/notes.txt",
                "src/main.rs",
                "設計.md",
            ],
        );
        type_keys(cx, "m a i n");
        assert_finder_paths(cx, &["src/main.rs", "docs/main/notes.txt"]);
        let center =
            with_workspace(cx, |_, window, _| f32::from(window.viewport_size().width)) / 2.0;

        // Act & Assert: Over the field it is an I-beam.
        assert_eq!(cursor_at(cx, center, 75.0), CursorStyle::IBeam);

        // Act & Assert: Over the first candidate it is a hand.
        assert_eq!(cursor_at(cx, center, 114.0), CursorStyle::PointingHand);

        // Act & Assert: Outside the panel it is an arrow.
        assert_eq!(cursor_at(cx, 5.0, 300.0), CursorStyle::Arrow);
    }

    // Summary: In the full-text search, the field gets an I-beam, and the option buttons and the
    // result items get a hand.
    #[gpui::test]
    fn cursor_over_search_panel_follows_the_place(cx: &mut TestAppContext) {
        // Arrange: Open the search and show results.
        let (_fixture, _dir, _path) = open_search_window(cx);
        search_for(cx, "needle");
        let input_y = TITLE_BAR_HEIGHT_PX
            + SIDEBAR_MODE_BAR_HEIGHT_PX
            + sidebar::search_panel::HEADER_PADDING_PX
            + sidebar::search_panel::INPUT_ROW_HEIGHT_PX / 2.0;

        // Act & Assert: Over the field it is an I-beam.
        assert_eq!(cursor_at(cx, 40.0, input_y), CursorStyle::IBeam);

        // Act & Assert: Over the option buttons it is a hand.
        let button = option_button_x(0);
        assert_eq!(cursor_at(cx, button, input_y), CursorStyle::PointingHand);

        // Act & Assert: Over a result item it is a hand.
        assert_eq!(cursor_at(cx, 120.0, result_y(0)), CursorStyle::PointingHand);
    }

    // Summary: In the in-file search bar, the input gets an I-beam, the buttons get a hand, and the
    // margin gets an arrow.
    #[gpui::test]
    fn cursor_over_find_bar_follows_the_place(cx: &mut TestAppContext) {
        // Arrange: Open a file and show the in-file search bar with Cmd+F.
        let _fixture = open_viewer_window(cx);
        open_file_beside_terminal(cx);
        type_keys(cx, "cmd-f");
        draw_frame(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();
        let input = visual.debug_bounds("text-input-line").unwrap().center();
        let button = visual.debug_bounds("find-case").unwrap();

        // Act & Assert: Over the input it is an I-beam.
        assert_eq!(
            cursor_at(cx, f32::from(input.x), f32::from(input.y)),
            CursorStyle::IBeam
        );

        // Act & Assert: Over the buttons it is a hand.
        let center = button.center();
        assert_eq!(
            cursor_at(cx, f32::from(center.x), f32::from(center.y)),
            CursorStyle::PointingHand
        );

        // Act & Assert: Over the margin of the bar it is an arrow.
        assert_eq!(
            cursor_at(cx, f32::from(center.x), f32::from(button.top()) - 2.0),
            CursorStyle::Arrow
        );
    }

    // Summary: A drag that selects text in the file body continues while passing over the in-file
    // search bar.
    #[gpui::test]
    fn selection_drag_continues_over_the_find_bar(cx: &mut TestAppContext) {
        // Arrange: Open a file, show the in-file search bar with Cmd+F, and drag to select partway
        // through line 1 (1-based) of the body.
        let _fixture = open_viewer_window(cx);
        let (_, file_pane) = open_file_beside_terminal(cx);
        type_keys(cx, "cmd-f");
        draw_frame(cx);
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();
        let button = visual.debug_bounds("find-case").unwrap().center();
        let rect = pane_rect(cx, file_pane);
        let line_y = f32::from(button.y);
        mouse_move(cx, rect.x + 60.0, line_y, false);
        mouse_down(cx, rect.x + 60.0, line_y);
        mouse_move(cx, rect.x + 100.0, line_y, true);
        let before = selected_text_of_active_file(cx);
        assert!(before.is_some());

        // Act: Move the pointer over a button of the search bar.
        mouse_move(cx, f32::from(button.x), line_y, true);

        // Assert: The selection extends to the position of the button.
        assert!(selected_text_of_active_file(cx).unwrap().len() > before.unwrap().len());
    }

    // Summary: Over the buttons of the conflict bar it is a hand, and over the margin of the bar it
    // is an arrow.
    #[gpui::test]
    fn cursor_over_conflict_bar_follows_the_place(cx: &mut TestAppContext) {
        // Arrange: Show the conflict bar.
        let _fixture = open_viewer_window(cx);
        let dir = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        make_first_tab_conflicted(cx, &dir);
        let button = conflict_button_center(cx, "conflict-keep");

        // Act & Assert: Over a button it is a hand.
        assert_eq!(cursor_at(cx, button.0, button.1), CursorStyle::PointingHand);

        // Act & Assert: Over the margin of the bar it is an arrow.
        assert_eq!(cursor_at(cx, button.0, button.1 - 14.0), CursorStyle::Arrow);
    }

    fn banner_bounds(cx: &mut TestAppContext, window: usize) -> Option<gpui::Bounds<gpui::Pixels>> {
        let handle = cx.windows()[window];
        let visual = VisualTestContext::from_window(handle, cx).into_mut();
        draw(visual);
        visual.debug_bounds("settings-banner")
    }

    fn pane_top_and_viewport_in(cx: &mut TestAppContext, window: usize) -> (f32, f32, f32) {
        let handle = cx.windows()[window].downcast::<Workspace>().unwrap();
        cx.update(|cx| {
            handle
                .update(cx, |workspace, window, cx| {
                    let rect = workspace
                        .layout(window, cx)
                        .pane(workspace.panes.focused())
                        .unwrap();
                    (
                        rect.y,
                        rect.height,
                        f32::from(window.viewport_size().height),
                    )
                })
                .unwrap()
        })
    }

    fn banner_count(cx: &mut TestAppContext) -> usize {
        (0..cx.windows().len())
            .filter(|window| banner_bounds(cx, *window).is_some())
            .count()
    }

    // Summary: The settings-error band appears below the title bar of every window, pushes the
    // panes down, is hidden by the "x", reappears when the content of the errors changes, and
    // disappears when the errors are gone.
    #[gpui::test]
    fn settings_banner_shows_pushes_panes_hides_and_returns(cx: &mut TestAppContext) {
        // Arrange: Open two windows with settings that have two errors loaded.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, Some("colour = \"x\"\ntheme = \"nope\"\n"));
        open(cx, None);
        open(cx, None);
        activate_first_window(cx);

        // Assert: In both windows a band 28px high appears below the title bar (top edge 34px), and
        // the top edge of the panes is at 62px.
        for window in 0..2 {
            let banner = banner_bounds(cx, window).unwrap();
            assert_eq!(f32::from(banner.origin.y), 34.0);
            assert_eq!(f32::from(banner.size.height), 28.0);
            let (top, height, viewport) = pane_top_and_viewport_in(cx, window);
            assert_eq!(top, 62.0);
            assert_eq!(height, viewport - 62.0);
        }
        assert_eq!(
            banner_message(&cx.update(|cx| settings_errors(cx).to_vec()), Language::En),
            "The settings file has errors: unknown setting \"colour\" (line 1) and 1 more"
        );

        // Act: Press the "x" of the first window.
        let dismiss = debug_bounds_of(cx, "settings-banner-dismiss").center();
        click(cx, f32::from(dismiss.x), f32::from(dismiss.y), 1);
        draw_frame(cx);

        // Assert: The band of the first window disappears and the panes return, while the band of
        // the second remains.
        assert!(banner_bounds(cx, 0).is_none());
        assert!(banner_bounds(cx, 1).is_some());
        assert_eq!(pane_top_and_viewport_in(cx, 0).0, 34.0);

        // Act: Change the content of the errors and save.
        fs::write(&config, "colour = \"x\"\n").unwrap();

        // Assert: The band appears again, even in the first window where it was hidden.
        assert_eventually(cx, "the condition was not met", |cx| banner_count(cx) == 2);

        // Act: Remove the errors and save.
        fs::write(&config, "theme = \"dusk\"\n").unwrap();

        // Assert: All the bands disappear.
        assert_eventually(cx, "the condition was not met", |cx| banner_count(cx) == 0);
        assert_eq!(pane_top_and_viewport_in(cx, 1).0, 34.0);
    }

    // Summary: For a band hidden with the "x", the memory of hiding is cleared once the errors are
    // gone, and the band appears when the same error is written again.
    #[gpui::test]
    fn dismissed_banner_returns_for_the_same_errors_after_they_clear(cx: &mut TestAppContext) {
        // Arrange: Open a window with settings that have errors, and hide the band with the "x".
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, Some("colour = \"x\"\n"));
        open_active_window(cx, None);
        let dismiss = debug_bounds_of(cx, "settings-banner-dismiss").center();
        click(cx, f32::from(dismiss.x), f32::from(dismiss.y), 1);
        draw_frame(cx);
        assert!(banner_bounds(cx, 0).is_none());

        // Act: Fix the errors and see the band disappear, then write the same error again.
        fs::write(&config, "theme = \"dusk\"\n").unwrap();
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.update(|cx| settings_errors(cx).is_empty())
        });
        assert!(banner_bounds(cx, 0).is_none());
        fs::write(&config, "colour = \"x\"\n").unwrap();

        // Assert: The band appears again.
        assert_eventually(cx, "the condition was not met", |cx| banner_count(cx) == 1);
    }

    // Summary: The text of an error band for an error with no line does not get the line-number
    // suffix.
    #[test]
    fn banner_message_omits_the_line_when_unknown() {
        // Arrange: Create one error that has no location.
        let errors = [SettingsError {
            line: None,
            kind: SettingsErrorKind::Unreadable {
                reason: "permission denied".to_owned(),
            },
        }];

        // Act & Assert: The text does not contain the line-number marker.
        assert_eq!(
            banner_message(&errors, Language::En),
            "The settings file has errors: can't read the settings file: permission denied"
        );
    }

    // Summary: The band is drawn on the `status.conflict_surface` background, and the top of the
    // sidebar in a window with a folder moves down by the height of the band.
    #[gpui::test]
    fn banner_is_painted_with_the_conflict_surface_and_pushes_the_sidebar(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder, with settings that have errors.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, Some("colour = \"x\"\n"));
        let (_dir, project) = folder("project");
        open_active_window(cx, Some(&project));

        // Assert: The background of the band is `conflict_surface`, and the top of the sidebar is
        // at 62px.
        let expected = Hsla::from(Theme::DUSK.status.conflict_surface);
        assert_all_painted_with(&backgrounds_at(cx, "settings-banner"), expected);
        assert_eq!(f32::from(debug_bounds_of(cx, "sidebar").origin.y), 62.0);

        // Act: Remove the errors and save.
        fs::write(&config, "theme = \"dusk\"\n").unwrap();
        assert_eventually(cx, "the condition was not met", |cx| banner_count(cx) == 0);

        // Assert: The top of the sidebar returns to 34px.
        assert_eq!(f32::from(debug_bounds_of(cx, "sidebar").origin.y), 34.0);
    }

    // Summary: A toast takes the clicks on it from the pane below, and the file finder above it
    // takes the click at the place of a toast button.
    #[gpui::test]
    fn toast_is_layered_above_panes_and_below_the_finder(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder, and make a toast that counts its button.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let show = |cx: &mut TestAppContext| {
            let counted = calls.clone();
            let button =
                ui::toast::ToastButton::new(|_| "Go", move |_, _| counted.set(counted.get() + 1));
            let toast = ui::toast::Toast {
                id: ui::toast::ToastId("layer"),
                message: Box::new(|_| "message".into()),
                buttons: vec![button],
            };
            cx.update(|cx| ui::toast::show(toast, cx));
            draw_frame(cx);
        };
        show(cx);
        let button = debug_bounds_of(cx, "toast-layer-button:Go").center();
        let (x, y) = (f32::from(button.x), f32::from(button.y));
        let message = debug_bounds_of(cx, "toast-layer-message:message").center();
        dispatch(cx, FocusFileTree);
        assert!(tree_has_focus_now(cx));

        // Act: Click the message, which is over the terminal pane.
        click(cx, f32::from(message.x), f32::from(message.y), 1);

        // Assert: The focus did not move to the pane.
        assert!(tree_has_focus_now(cx));

        // Act: Click the button over the pane.
        click(cx, x, y, 1);

        // Assert: The button was called.
        assert_eq!(calls.get(), 1);

        // Act: Show the toast again, open the finder, and click at the same place.
        show(cx);
        open_finder_now(cx);
        draw_frame(cx);
        click(cx, x, y, 1);

        // Assert: The finder closed, and the button was not called again.
        assert!(!finder_is_open(cx));
        assert_eq!(calls.get(), 1);
    }
}
