//! The view that shows an image file, with zoom and panning.

mod draw;
mod load;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
mod texts;
mod viewport;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AvailableSpace, Bounds, Context, DispatchPhase, Entity, FocusHandle, ImageSource,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, ParentElement, PinchEvent, Pixels, Point, Render, RenderImage,
    ScrollEvent, SharedString, Size, Styled, StyledImage as _, Task, Window, actions, canvas, div,
    img, point, px, size,
};
use ui::theme::Theme;

use crate::load::{LoadError, Loaded, Loading, Picture, load_file};
use crate::texts::texts;
use crate::viewport::Viewport;

const KEY_CONTEXT: &str = "ImageView";
const EXTENSIONS: [&str; 9] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico",
];
const ZOOM_STEP: f32 = 1.2;
const SCROLL_PER_DOUBLING: f32 = 200.0;
const SCROLL_LINE_PX: f32 = 20.0;
const BAR_HEIGHT_PX: f32 = 28.0;
const FONT_SIZE_PX: f32 = 12.0;

actions!(specula, [ImageZoomIn, ImageZoomOut, ImageResetZoom]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-=", ImageZoomIn, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd--", ImageZoomOut, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-0", ImageResetZoom, Some(KEY_CONTEXT)),
    ]);
}

/// Whether the file at `path` is shown as an image, judged by its extension in any case.
pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

type Loader = Rc<dyn Fn(PathBuf, &mut App) -> Loading>;

enum State {
    Loading,
    Loaded(Picture),
    Failed(Failure),
}

#[derive(Clone)]
enum Failure {
    UnsupportedFormat,
    /// With what the reader or the decoder said.
    Unreadable(SharedString),
}

#[derive(Clone, Copy)]
struct Placement {
    /// The original size of the image the viewport was made for.
    image: Size<f32>,
    viewport: Viewport,
    /// Whether the user zoomed or moved the image. Until then the viewport follows the area.
    chosen_by_user: bool,
}

pub struct ImageView {
    path: PathBuf,
    state: State,
    /// `None` until the image is first drawn.
    placement: Option<Placement>,
    has_loaded: bool,
    deleted: bool,
    /// Where the pointer was last, while the left button drags the image.
    drag: Option<Point<Pixels>>,
    area: Bounds<Pixels>,
    focus_handle: FocusHandle,
    loader: Loader,
    load_task: Option<Task<()>>,
}

/// The size that zoom and position work on, whatever size the image is held at.
fn original_size(picture: &Picture) -> Size<f32> {
    let pixels = picture.original;
    size(pixels.width.0 as f32, pixels.height.0 as f32)
}

impl ImageView {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::with_loader(path, Rc::new(load_file), cx)
    }

    fn with_loader(path: PathBuf, loader: Loader, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let State::Loaded(picture) = std::mem::replace(&mut this.state, State::Loading) {
                cx.drop_image(picture.image, None);
            }
        })
        .detach();
        let mut view = Self {
            path,
            state: State::Loading,
            placement: None,
            has_loaded: false,
            deleted: false,
            drag: None,
            area: Bounds::default(),
            focus_handle: cx.focus_handle(),
            loader,
            load_task: None,
        };
        view.reload(cx);
        view
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// The file name, with a suffix when the file was deleted after the image was shown.
    pub fn title(&self, cx: &App) -> String {
        let name = self
            .path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        if self.deleted {
            format!("{name}{}", texts(cx).deleted_suffix)
        } else {
            name
        }
    }

    /// Follows a rename of the file.
    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = path;
        self.deleted = false;
        self.reload(cx);
        cx.notify();
    }

    /// Reads the file again. The image shown stays until the new one is decoded, and only the
    /// latest call takes effect.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let loading = (self.loader)(self.path.clone(), cx);
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let loaded = cx.background_executor().spawn(loading).await;
            this.update(cx, |this, cx| this.finish_load(loaded, cx))
                .ok();
        }));
    }

    fn finish_load(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        let state = match loaded {
            Ok(picture) => {
                self.has_loaded = true;
                self.deleted = false;
                Some(State::Loaded(picture))
            }
            Err(LoadError::Missing(_)) if self.has_loaded => {
                self.deleted = true;
                None
            }
            Err(LoadError::Missing(reason) | LoadError::Unreadable(reason)) => {
                Some(self.fail(Failure::Unreadable(reason.into())))
            }
            Err(LoadError::UnsupportedFormat) => Some(self.fail(Failure::UnsupportedFormat)),
        };
        if let Some(state) = state
            && let State::Loaded(old) = std::mem::replace(&mut self.state, state)
        {
            cx.drop_image(old.image, None);
        }
        cx.notify();
    }

    fn fail(&mut self, failure: Failure) -> State {
        match &failure {
            Failure::UnsupportedFormat => {
                log::warn!("failed to load the image: unsupported format")
            }
            Failure::Unreadable(reason) => log::warn!("failed to load the image: {reason}"),
        }
        self.deleted = false;
        State::Failed(failure)
    }

    /// `None` until the image has been drawn.
    pub fn zoom(&self) -> Option<f32> {
        self.placement().map(|placement| placement.viewport.zoom)
    }

    fn placement(&self) -> Option<Placement> {
        let State::Loaded(picture) = &self.state else {
            return None;
        };
        self.placement
            .filter(|placement| placement.image == original_size(picture))
    }

    fn area_size(&self) -> Size<f32> {
        size(
            f32::from(self.area.size.width),
            f32::from(self.area.size.height),
        )
    }

    fn in_area(&self, position: Point<Pixels>) -> Point<f32> {
        let relative = position - self.area.origin;
        point(f32::from(relative.x), f32::from(relative.y))
    }

    /// A change that leaves the viewport as it was does not count as the user's.
    fn change_viewport(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(Viewport, Size<f32>, Size<f32>) -> Viewport,
    ) {
        let area = self.area_size();
        if let Some(placement) = self.placement() {
            let viewport = change(placement.viewport, placement.image, area);
            if viewport != placement.viewport {
                self.placement = Some(Placement {
                    viewport,
                    chosen_by_user: true,
                    ..placement
                });
                cx.notify();
            }
        }
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.placement = None;
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f32, anchor: Point<f32>, cx: &mut Context<Self>) {
        self.change_viewport(cx, |viewport, image, area| {
            viewport.zoomed(viewport.zoom * factor, anchor, image, area)
        });
    }

    fn zoom_at_center(&mut self, factor: f32, cx: &mut Context<Self>) {
        let area = self.area_size();
        self.zoom_by(factor, point(area.width / 2.0, area.height / 2.0), cx);
    }

    fn pan(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        let delta = point(f32::from(delta.x), f32::from(delta.y));
        self.change_viewport(cx, |viewport, image, area| {
            viewport.panned(delta, image, area)
        });
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.drag = Some(event.position);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(last) = self.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        self.drag = Some(event.position);
        self.pan(event.position - last, cx);
    }

    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(SCROLL_LINE_PX));
        if event.modifiers.platform {
            let factor = (f32::from(delta.y) / SCROLL_PER_DOUBLING).exp2();
            self.zoom_by(factor, self.in_area(event.position), cx);
        } else {
            self.pan(delta, cx);
        }
    }

    fn pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
        let factor = (1.0 + event.delta).max(0.0);
        self.zoom_by(factor, self.in_area(event.position), cx);
    }

    /// Takes the size of the area for this frame and returns the image and where it goes.
    fn place(
        &mut self,
        area: Bounds<Pixels>,
        window: &mut Window,
    ) -> Option<(Arc<RenderImage>, Bounds<Pixels>)> {
        self.area = area;
        let State::Loaded(picture) = &self.state else {
            return None;
        };
        let image = picture.image.clone();
        let pixels = original_size(picture);
        let area_size = self.area_size();
        let shown = self.placement();
        let chosen_by_user = shown.is_some_and(|placement| placement.chosen_by_user);
        let viewport = match shown {
            Some(placement) if chosen_by_user => placement.viewport.clamped(pixels, area_size),
            _ => Viewport::initial(pixels, area_size),
        };
        // The bar is rendered before the area is known, so a new zoom needs another frame.
        if shown.is_none_or(|placement| placement.viewport.zoom != viewport.zoom) {
            window.request_animation_frame();
        }
        self.placement = Some(Placement {
            image: pixels,
            viewport,
            chosen_by_user,
        });
        let drawn = Bounds::new(
            area.origin + point(px(viewport.offset.x), px(viewport.offset.y)),
            size(
                px(pixels.width * viewport.zoom),
                px(pixels.height * viewport.zoom),
            ),
        );
        Some((image, drawn))
    }

    fn follow_pointer(view: &Entity<Self>, window: &mut Window) {
        let moved = view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                moved.update(cx, |view, cx| view.mouse_move(event, cx));
            }
        });
        let released = view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                released.update(cx, |view, _| view.drag = None);
            }
        });
    }

    fn render_picture(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let pointer_view = view.clone();
        div()
            .id("image-view-area")
            .debug_selector(|| "image-view-area".to_string())
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.mouse_down(event, window, cx)),
            )
            .on_scroll(cx.listener(|this, event, _, cx| this.scroll(event, cx)))
            .on_pinch(cx.listener(|this, event, _, cx| this.pinch(event, cx)))
            .child(
                canvas(
                    move |area, window, cx| {
                        let placed = view.update(cx, |view, _| view.place(area, window));
                        placed.map(|(image, picture)| {
                            let mut element = img(ImageSource::Render(image))
                                .id("image-view-picture")
                                .debug_selector(|| "image-view-picture".to_string())
                                .w(picture.size.width)
                                .h(picture.size.height)
                                .object_fit(ObjectFit::Fill)
                                .into_any_element();
                            let available = picture.size.map(AvailableSpace::Definite);
                            element.prepaint_as_root(picture.origin, available, window, cx);
                            (element, picture)
                        })
                    },
                    move |area, prepared, window, cx| {
                        Self::follow_pointer(&pointer_view, window);
                        if let Some((mut element, picture)) = prepared {
                            draw::checkerboard(picture, area, &theme, window);
                            element.paint(window, cx);
                        }
                    },
                )
                .size_full(),
            )
    }

    fn render_bar(&self, picture: &Picture, theme: &Theme) -> impl IntoElement {
        let pixels = picture.original;
        let dimensions = format!("{} × {}", pixels.width.0, pixels.height.0);
        let zoom = self
            .zoom()
            .map(|zoom| format!("{}%", (zoom * 100.0).round() as u32));
        let label = |name: &str, text: String| {
            let selector = format!("{name}:{text}");
            div().debug_selector(move || selector).child(text)
        };
        div()
            .h(px(BAR_HEIGHT_PX))
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .justify_end()
            .gap_3()
            .bg(theme.surface.panel)
            .border_t_1()
            .border_color(theme.border.subtle)
            .text_size(px(FONT_SIZE_PX))
            .text_color(theme.text.muted)
            .child(label("image-view-size", dimensions))
            .children(zoom.map(|zoom| label("image-view-zoom", zoom)))
    }

    fn message_area() -> gpui::Div {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .px_4()
            .text_size(px(FONT_SIZE_PX))
    }
}

impl Render for ImageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::of(cx);
        let texts = texts(cx);
        let root =
            div()
                .size_full()
                .flex()
                .flex_col()
                .bg(theme.surface.base)
                .key_context(KEY_CONTEXT)
                .track_focus(&self.focus_handle)
                .on_action(
                    cx.listener(|this, _: &ImageZoomIn, _, cx| this.zoom_at_center(ZOOM_STEP, cx)),
                )
                .on_action(cx.listener(|this, _: &ImageZoomOut, _, cx| {
                    this.zoom_at_center(1.0 / ZOOM_STEP, cx)
                }))
                .on_action(cx.listener(|this, _: &ImageResetZoom, _, cx| this.reset_zoom(cx)));
        match &self.state {
            State::Loading => root.child(
                Self::message_area()
                    .text_color(theme.text.muted)
                    .child(texts.loading),
            ),
            State::Failed(failure) => {
                let message = texts.failed;
                let reason = match failure {
                    Failure::UnsupportedFormat => SharedString::from(texts.unsupported_format),
                    Failure::Unreadable(reason) => reason.clone(),
                };
                let selector = format!("image-view-error:{reason}");
                root.child(
                    Self::message_area()
                        .text_color(theme.text.muted)
                        .child(
                            div()
                                .debug_selector(move || format!("image-view-failed:{message}"))
                                .text_color(theme.text.strong)
                                .child(message),
                        )
                        .child(div().debug_selector(move || selector).child(reason)),
                )
            }
            State::Loaded(picture) => {
                let bar = self.render_bar(picture, &theme);
                root.child(self.render_picture(theme, cx)).child(bar)
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ImageView {
    pub fn is_loading(&self) -> bool {
        matches!(self.state, State::Loading)
    }

    pub fn loaded_image(&self) -> Option<Arc<RenderImage>> {
        match &self.state {
            State::Loaded(picture) => Some(picture.image.clone()),
            _ => None,
        }
    }
}
