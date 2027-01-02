//! The view that shows an image file, a PDF file or an SVG being edited, with zoom and panning.

mod draw;
mod load;
mod paged;
#[cfg(test)]
mod pdf_tests;
mod svg;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
mod texts;
mod viewport;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, DispatchPhase, Entity, EntityId, FocusHandle,
    ImageSource, InteractiveElement, IntoElement, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, PinchEvent, Pixels, Point, Render,
    RenderImage, ScrollEvent, SharedString, Size, Styled, StyledImage as _, Task, Window, actions,
    canvas, div, img, point, px, size,
};
use ui::theme::{PAGE_PAPER, Theme};

use crate::load::{LoadError, Loaded, Loading, Picture, capped_pixel_size, load_file};
use crate::paged::{Pages, draw_page};
use crate::texts::texts;
use crate::viewport::{Fit, Viewport};

const KEY_CONTEXT: &str = "ImageView";
const EXTENSIONS: [&str; 9] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico",
];
const ZOOM_STEP: f32 = 1.2;
const SCROLL_PER_DOUBLING: f32 = 200.0;
const SCROLL_LINE_PX: f32 = 20.0;
const BAR_HEIGHT_PX: f32 = 28.0;
const FONT_SIZE_PX: f32 = 12.0;
const SCALE_SETTLE_DELAY: Duration = Duration::from_millis(150);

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

/// Whether the file at `path` is shown as a PDF, judged by its extension in any case.
pub fn is_pdf(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

type Loader = Rc<dyn Fn(PathBuf, &mut App) -> Loading>;

enum Source {
    File(Loader),
    SvgText(SvgText),
    Pdf(Redraw),
}

impl Source {
    fn redraw_mut(&mut self) -> Option<&mut Redraw> {
        match self {
            Source::File(_) => None,
            Source::SvgText(svg) => Some(&mut svg.redraw),
            Source::Pdf(redraw) => Some(redraw),
        }
    }
}

#[derive(Default)]
struct Redraw {
    seen_scale: Option<f32>,
    settled_scale: Option<f32>,
    settle_task: Option<Task<()>>,
    on_screen: Option<EntityId>,
}

struct SvgText {
    latest: Arc<str>,
    latest_version: u64,
    parsed_version: u64,
    last_parsed: Option<Arc<usvg::Tree>>,
    error: Option<SharedString>,
    redraw: Redraw,
    rendering: bool,
}

impl Default for SvgText {
    fn default() -> Self {
        SvgText {
            latest: Arc::from(""),
            latest_version: 0,
            parsed_version: 0,
            last_parsed: None,
            error: None,
            redraw: Redraw {
                seen_scale: Some(1.0),
                settled_scale: Some(1.0),
                ..Redraw::default()
            },
            rendering: false,
        }
    }
}

/// Element state that GPUI drops after a frame that does not have the view.
struct OnScreen;

enum SvgInput {
    Text(Arc<str>),
    Tree(Arc<usvg::Tree>),
}

type Rasterized = Result<(Arc<usvg::Tree>, Arc<RenderImage>), String>;

fn rasterize_svg(input: SvgInput, scale: f32) -> Rasterized {
    svg::on_deep_stack(move || {
        let tree = match input {
            SvgInput::Text(text) => Arc::new(svg::parse(&text)?),
            SvgInput::Tree(tree) => tree,
        };
        let image = svg::rasterize(&tree, scale)?;
        Ok((tree, image))
    })
}

enum State {
    Loading,
    Loaded(Picture),
    Pages(Pages),
    Failed(Failure),
}

#[derive(Clone)]
enum Failure {
    UnsupportedFormat,
    Unreadable { reason: SharedString },
    NoText { reason: Rc<dyn Fn(&App) -> String> },
    Pdf(pdf::OpenError),
}

enum PdfLoadError {
    Missing(String),
    Open(pdf::OpenError),
}

fn open_pdf(path: &Path) -> Result<pdf::Document, PdfLoadError> {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(PdfLoadError::Missing(error.to_string()))
        }
        _ => pdf::Document::open(path).map_err(PdfLoadError::Open),
    }
}

fn release_pictures(state: State, cx: &mut App) {
    match state {
        State::Loaded(picture) => cx.drop_image(picture.paintable_image, None),
        State::Pages(mut pages) => {
            for (_, image) in pages.drawn.drain() {
                cx.drop_image(image, None);
            }
        }
        State::Loading | State::Failed(_) => {}
    }
}

enum Placed {
    Picture(Arc<RenderImage>, Bounds<Pixels>),
    Pages(Vec<(usize, Bounds<Pixels>, Option<Arc<RenderImage>>)>),
}

#[derive(Clone, Copy)]
struct Placement {
    original_size: Size<f32>,
    viewport: Viewport,
    chosen_by_user: bool,
}

pub struct ImageView {
    path: PathBuf,
    state: State,
    placement: Option<Placement>,
    has_loaded: bool,
    deleted: bool,
    last_drag_position: Option<Point<Pixels>>,
    area: Bounds<Pixels>,
    focus_handle: FocusHandle,
    source: Source,
    load_task: Option<Task<()>>,
}

impl ImageView {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::with_loader(path, Rc::new(load_file), cx)
    }

    pub fn pdf(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut view = Self::with_source(path, Source::Pdf(Redraw::default()), cx);
        view.reload(cx);
        view
    }

    pub fn shows_pdf(&self) -> bool {
        matches!(self.source, Source::Pdf(_))
    }

    /// A view of the SVG text given by `set_svg_text`. The file at `path` is never read.
    pub fn svg(path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::with_source(path, Source::SvgText(SvgText::default()), cx)
    }

    fn with_loader(path: PathBuf, loader: Loader, cx: &mut Context<Self>) -> Self {
        let mut view = Self::with_source(path, Source::File(loader), cx);
        view.reload(cx);
        view
    }

    fn with_source(path: PathBuf, source: Source, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            release_pictures(std::mem::replace(&mut this.state, State::Loading), cx);
        })
        .detach();
        Self {
            path,
            state: State::Loading,
            placement: None,
            has_loaded: false,
            deleted: false,
            last_drag_position: None,
            area: Bounds::default(),
            focus_handle: cx.focus_handle(),
            source,
            load_task: None,
        }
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

    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = path;
        self.deleted = false;
        self.reload(cx);
        cx.notify();
    }

    /// What is shown stays until the file is read again, and only the latest call takes effect.
    /// Does nothing on a view of SVG text.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match &self.source {
            Source::File(loader) => {
                let loading = loader(self.path.clone(), cx);
                self.load_task = Some(cx.spawn(async move |this, cx| {
                    let loaded = cx.background_executor().spawn(loading).await;
                    this.update(cx, |this, cx| this.finish_load(loaded, cx))
                        .ok();
                }));
            }
            Source::Pdf(_) => {
                let path = self.path.clone();
                self.load_task = Some(cx.spawn(async move |this, cx| {
                    let opened = cx
                        .background_executor()
                        .spawn(async move { open_pdf(&path) })
                        .await;
                    this.update(cx, |this, cx| this.finish_pdf(opened, cx)).ok();
                }));
            }
            Source::SvgText(_) => {}
        }
    }

    fn finish_pdf(&mut self, opened: Result<pdf::Document, PdfLoadError>, cx: &mut Context<Self>) {
        let state = match opened {
            Ok(document) => {
                self.has_loaded = true;
                self.deleted = false;
                let pages = Pages::new(document);
                if matches!(&self.state, State::Pages(old) if old.layout != pages.layout) {
                    self.placement = None;
                }
                Some(State::Pages(pages))
            }
            Err(PdfLoadError::Missing(_)) if self.has_loaded => {
                self.deleted = true;
                None
            }
            Err(PdfLoadError::Missing(reason)) => {
                log::warn!("failed to load the PDF: {reason}");
                Some(self.fail(Failure::Pdf(pdf::OpenError::Unreadable(None))))
            }
            Err(PdfLoadError::Open(error)) => Some(self.fail(Failure::Pdf(error))),
        };
        if let Some(state) = state {
            self.replace_state(state, cx);
        }
        cx.notify();
    }

    fn render_pages(&mut self, cx: &mut Context<Self>) {
        let Source::Pdf(redraw) = &self.source else {
            return;
        };
        if redraw.on_screen.is_none() {
            return;
        }
        let Some(scale) = redraw.settled_scale else {
            return;
        };
        let State::Pages(pages) = &mut self.state else {
            return;
        };
        if pages.render_task.is_some() {
            return;
        }
        let Some((index, width, height)) = pages.next_page_to_draw(scale) else {
            return;
        };
        let document = pages.document.clone();
        pages.render_task = Some(cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { draw_page(&document, index, width, height) })
                .await;
            this.update(cx, |this, cx| this.finish_page(index, image, cx))
                .ok();
        }));
    }

    fn finish_page(
        &mut self,
        index: usize,
        image: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        let State::Pages(pages) = &mut self.state else {
            return;
        };
        pages.render_task = None;
        let Some(image) = image else {
            log::warn!("failed to draw a page of the PDF");
            return;
        };
        if pages.pages_with_pixels.contains(&index)
            && let Some(old) = pages.drawn.insert(index, image)
        {
            cx.drop_image(old, None);
        }
        cx.notify();
        self.render_pages(cx);
    }

    fn redraw_pixels(&mut self, cx: &mut Context<Self>) {
        match self.source {
            Source::File(_) => {}
            Source::SvgText(_) => self.render_svg(cx),
            Source::Pdf(_) => self.render_pages(cx),
        }
    }

    /// The picture is drawn in the background and only while the view is on screen, and only the
    /// latest text is shown. The last picture, if any, stays when the text cannot be parsed. Does
    /// nothing on a view of a file.
    pub fn set_svg_text(&mut self, text: String, cx: &mut Context<Self>) {
        let Source::SvgText(svg) = &mut self.source else {
            return;
        };
        svg.latest = text.into();
        svg.latest_version += 1;
        if matches!(self.state, State::Failed(Failure::NoText { .. })) {
            self.state = State::Loading;
            cx.notify();
        }
        self.render_svg(cx);
    }

    /// Replaces the picture with a failure showing `reason`, until the next `set_svg_text`.
    /// `reason` is called on each draw. Does nothing on a view of a file.
    pub fn set_svg_unavailable(
        &mut self,
        reason: impl Fn(&App) -> String + 'static,
        cx: &mut Context<Self>,
    ) {
        let Source::SvgText(svg) = &mut self.source else {
            return;
        };
        svg.latest_version += 1;
        svg.parsed_version = svg.latest_version;
        svg.last_parsed = None;
        svg.error = None;
        self.replace_state(
            State::Failed(Failure::NoText {
                reason: Rc::new(reason),
            }),
            cx,
        );
        cx.notify();
    }

    fn render_svg(&mut self, cx: &mut Context<Self>) {
        let Source::SvgText(svg) = &mut self.source else {
            return;
        };
        if svg.rendering || svg.redraw.on_screen.is_none() {
            return;
        }
        let Some(scale) = svg.redraw.settled_scale else {
            return;
        };
        let input = if svg.parsed_version != svg.latest_version {
            SvgInput::Text(svg.latest.clone())
        } else {
            let Some(tree) = &svg.last_parsed else {
                return;
            };
            if let State::Loaded(picture) = &self.state {
                let shown = picture.paintable_image.size(0);
                let declared = tree.size();
                let (width, height) = capped_pixel_size(declared.width(), declared.height(), scale);
                if (shown.width.0 as u32, shown.height.0 as u32) == (width, height) {
                    return;
                }
            }
            SvgInput::Tree(tree.clone())
        };
        svg.rendering = true;
        let parses_text = matches!(input, SvgInput::Text(_));
        let version = svg.latest_version;
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let rasterized = cx
                .background_executor()
                .spawn(async move { rasterize_svg(input, scale) })
                .await;
            this.update(cx, |this, cx| {
                this.finish_svg(version, scale, parses_text, rasterized, cx)
            })
            .ok();
        }));
    }

    fn finish_svg(
        &mut self,
        version: u64,
        scale: f32,
        parses_text: bool,
        rasterized: Rasterized,
        cx: &mut Context<Self>,
    ) {
        let Source::SvgText(svg) = &mut self.source else {
            return;
        };
        svg.rendering = false;
        if version != svg.latest_version {
            self.render_svg(cx);
            return;
        }
        svg.parsed_version = version;
        let mut draws_again = svg.redraw.settled_scale != Some(scale);
        match rasterized {
            Ok((tree, paintable_image)) => {
                if parses_text {
                    svg.error = None;
                }
                let original_size = size(tree.size().width(), tree.size().height());
                svg.last_parsed = Some(tree);
                if svg.redraw.on_screen.is_some() {
                    self.replace_state(
                        State::Loaded(Picture {
                            paintable_image,
                            original_size,
                        }),
                        cx,
                    );
                }
            }
            Err(reason)
                if matches!(self.state, State::Loaded(_))
                    || parses_text && svg.last_parsed.is_some() =>
            {
                svg.error = Some(reason.into());
                draws_again |= parses_text;
            }
            Err(reason) => {
                let failed = self.fail(Failure::Unreadable {
                    reason: reason.into(),
                });
                self.replace_state(failed, cx);
            }
        }
        cx.notify();
        if draws_again {
            self.render_svg(cx);
        }
    }

    fn draw_while_on_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.source, Source::File(_)) {
            return;
        }
        let marker = window.use_keyed_state("image-view-on-screen", cx, |_, _| OnScreen);
        let marker_id = marker.entity_id();
        let Some(redraw) = self.source.redraw_mut() else {
            return;
        };
        if redraw.on_screen == Some(marker_id) {
            return;
        }
        redraw.on_screen = Some(marker_id);
        cx.observe_release(&marker, move |this, _, cx| {
            this.release_hidden_pixels(marker_id, cx)
        })
        .detach();
        self.redraw_pixels(cx);
    }

    fn release_hidden_pixels(&mut self, marker_id: EntityId, cx: &mut Context<Self>) {
        let Some(redraw) = self.source.redraw_mut() else {
            return;
        };
        if redraw.on_screen != Some(marker_id) {
            return;
        }
        redraw.on_screen = None;
        match &mut self.state {
            State::Loaded(_) => self.replace_state(State::Loading, cx),
            State::Pages(pages) => {
                pages.render_task = None;
                for (_, image) in pages.drawn.drain() {
                    cx.drop_image(image, None);
                }
            }
            State::Loading | State::Failed(_) => {}
        }
    }

    fn follow_shown_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let Some(redraw) = self.source.redraw_mut() else {
            return;
        };
        if redraw.seen_scale == Some(scale) {
            return;
        }
        let first = redraw.seen_scale.is_none();
        redraw.seen_scale = Some(scale);
        if first {
            redraw.settled_scale = Some(scale);
            return;
        }
        redraw.settle_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SCALE_SETTLE_DELAY).await;
            this.update(cx, |this, cx| {
                if let Some(redraw) = this.source.redraw_mut() {
                    redraw.settled_scale = Some(scale);
                }
                this.redraw_pixels(cx);
            })
            .ok();
        }));
    }

    fn replace_state(&mut self, state: State, cx: &mut Context<Self>) {
        release_pictures(std::mem::replace(&mut self.state, state), cx);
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
                Some(self.fail(Failure::Unreadable {
                    reason: reason.into(),
                }))
            }
            Err(LoadError::UnsupportedFormat) => Some(self.fail(Failure::UnsupportedFormat)),
        };
        if let Some(state) = state {
            self.replace_state(state, cx);
        }
        cx.notify();
    }

    fn fail(&mut self, failure: Failure) -> State {
        match &failure {
            Failure::UnsupportedFormat => {
                log::warn!("failed to load the image: unsupported format")
            }
            Failure::Unreadable { reason } => log::warn!("failed to load the image: {reason}"),
            Failure::Pdf(error) => log::warn!("failed to load the PDF: {error:?}"),
            Failure::NoText { .. } => {}
        }
        self.deleted = false;
        State::Failed(failure)
    }

    /// `None` while the current image is not placed: before it is drawn, and after a reset or a
    /// new size until the next frame.
    pub fn zoom(&self) -> Option<f32> {
        self.placement().map(|placement| placement.viewport.zoom)
    }

    fn placement(&self) -> Option<Placement> {
        let (content, _) = self.content_size_and_fit()?;
        self.placement
            .filter(|placement| placement.original_size == content)
    }

    fn content_size_and_fit(&self) -> Option<(Size<f32>, Fit)> {
        match &self.state {
            State::Loaded(picture) => Some((picture.original_size, Fit::Contain)),
            State::Pages(pages) => Some((pages.layout.size, Fit::Width)),
            State::Loading | State::Failed(_) => None,
        }
    }

    fn page_at_middle(&self) -> Option<usize> {
        let State::Pages(pages) = &self.state else {
            return None;
        };
        let viewport = self.placement()?.viewport;
        let middle = self.area_size().height / 2.0;
        Some(
            pages
                .layout
                .page_at((middle - viewport.top_left_in_area.y) / viewport.zoom),
        )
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

    fn change_viewport_by_user(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(Viewport, Fit, Size<f32>, Size<f32>) -> Viewport,
    ) {
        let area = self.area_size();
        if let Some((_, fit)) = self.content_size_and_fit()
            && let Some(placement) = self.placement()
        {
            let viewport = change(placement.viewport, fit, placement.original_size, area);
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
        self.change_viewport_by_user(cx, |viewport, fit, image, area| {
            viewport.zoomed(viewport.zoom * factor, anchor, fit, image, area)
        });
    }

    fn zoom_at_center(&mut self, factor: f32, cx: &mut Context<Self>) {
        let area = self.area_size();
        self.zoom_by(factor, point(area.width / 2.0, area.height / 2.0), cx);
    }

    fn pan(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        let delta = point(f32::from(delta.x), f32::from(delta.y));
        self.change_viewport_by_user(cx, |viewport, _, image, area| {
            viewport.panned(delta, image, area)
        });
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.last_drag_position = Some(event.position);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(last) = self.last_drag_position else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.last_drag_position = None;
            return;
        }
        self.last_drag_position = Some(event.position);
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

    fn place(
        &mut self,
        area: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Placed> {
        let shown_page = self.page_at_middle();
        self.area = area;
        let (content, fit) = self.content_size_and_fit()?;
        let area_size = self.area_size();
        let shown = self.placement();
        let chosen_by_user = shown.is_some_and(|placement| placement.chosen_by_user);
        let viewport = match shown {
            Some(placement) if chosen_by_user => placement.viewport.clamped(content, area_size),
            _ => Viewport::initial(fit, content, area_size),
        };
        self.placement = Some(Placement {
            original_size: content,
            viewport,
            chosen_by_user,
        });
        // GPUI calls `render` before layout.
        if shown.is_none_or(|placement| placement.viewport.zoom != viewport.zoom)
            || shown_page != self.page_at_middle()
        {
            window.request_animation_frame();
        }
        self.follow_shown_scale(viewport.zoom * window.scale_factor(), cx);
        let top_left = viewport.top_left_in_area;
        let in_window = |x: f32, y: f32, width: f32, height: f32| {
            Bounds::new(
                area.origin + point(px(x), px(y)),
                size(px(width), px(height)),
            )
        };
        let placed = match &mut self.state {
            State::Loaded(picture) => Placed::Picture(
                picture.paintable_image.clone(),
                in_window(
                    top_left.x,
                    top_left.y,
                    content.width * viewport.zoom,
                    content.height * viewport.zoom,
                ),
            ),
            State::Pages(pages) => {
                let visible = pages.layout.pages_between(
                    -top_left.y / viewport.zoom,
                    (area_size.height - top_left.y) / viewport.zoom,
                );
                for image in pages.show(visible.clone()) {
                    cx.drop_image(image, Some(&mut *window));
                }
                Placed::Pages(
                    visible
                        .map(|index| {
                            let page = pages.layout.page_in_area(index, top_left, viewport.zoom);
                            let bounds = in_window(
                                page.origin.x,
                                page.origin.y,
                                page.size.width,
                                page.size.height,
                            );
                            (index, bounds, pages.drawn.get(&index).cloned())
                        })
                        .collect(),
                )
            }
            State::Loading | State::Failed(_) => return None,
        };
        self.render_pages(cx);
        Some(placed)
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
                released.update(cx, |view, _| view.last_drag_position = None);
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
                        let placed = view.update(cx, |view, cx| view.place(area, window, cx));
                        placed.map(|placed| match placed {
                            Placed::Picture(image, picture) => {
                                let element = img(ImageSource::Render(image))
                                    .id("image-view-picture")
                                    .debug_selector(|| "image-view-picture".to_string())
                                    .w(picture.size.width)
                                    .h(picture.size.height)
                                    .object_fit(ObjectFit::Fill)
                                    .into_any_element();
                                let element = prepaint_at(element, picture, window, cx);
                                (Some(picture), vec![element])
                            }
                            Placed::Pages(pages) => {
                                let elements = pages
                                    .into_iter()
                                    .map(|(index, page, image)| {
                                        let element = page_element(index, page.size, image);
                                        prepaint_at(element, page, window, cx)
                                    })
                                    .collect();
                                (None, elements)
                            }
                        })
                    },
                    move |area, prepared, window, cx| {
                        Self::follow_pointer(&pointer_view, window);
                        if let Some((transparent, elements)) = prepared {
                            if let Some(picture) = transparent {
                                draw::checkerboard(picture, area, &theme, window);
                            }
                            for mut element in elements {
                                element.paint(window, cx);
                            }
                        }
                    },
                )
                .size_full(),
            )
    }

    fn render_bar(
        &self,
        extent: Option<(&'static str, String)>,
        theme: &Theme,
    ) -> impl IntoElement {
        let error = match &self.source {
            Source::SvgText(svg) => svg.error.clone(),
            Source::File(_) | Source::Pdf(_) => None,
        };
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
            .children(error.map(|reason| {
                let selector = format!("image-view-svg-error:{reason}");
                div()
                    .debug_selector(move || selector)
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .child(reason)
            }))
            .children(extent.map(|(name, text)| label(name, text)))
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

fn prepaint_at(
    mut element: AnyElement,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let available = bounds.size.map(AvailableSpace::Definite);
    element.prepaint_as_root(bounds.origin, available, window, cx);
    element
}

fn page_element(index: usize, page: Size<Pixels>, image: Option<Arc<RenderImage>>) -> AnyElement {
    div()
        .debug_selector(move || format!("image-view-page:{index}"))
        .w(page.width)
        .h(page.height)
        .bg(PAGE_PAPER)
        .children(image.map(|image| {
            img(ImageSource::Render(image))
                .id(("image-view-page-picture", index))
                .size_full()
                .object_fit(ObjectFit::Fill)
        }))
        .into_any_element()
}

impl Render for ImageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draw_while_on_screen(window, cx);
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
                let message = match failure {
                    Failure::Pdf(_) => texts.failed_pdf,
                    _ => texts.failed,
                };
                let reason = match failure {
                    Failure::UnsupportedFormat => SharedString::from(texts.unsupported_format),
                    Failure::Unreadable { reason } => reason.clone(),
                    Failure::NoText { reason } => reason(cx).into(),
                    Failure::Pdf(pdf::OpenError::Unreadable(reason)) => reason
                        .as_ref()
                        .map_or_else(|| texts.unreadable_pdf.into(), |reason| reason.into()),
                    Failure::Pdf(pdf::OpenError::Encrypted) => texts.encrypted_pdf.into(),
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
                let original = picture.original_size;
                let dimensions =
                    format!("{} × {}", original.width.round(), original.height.round());
                let bar = self.render_bar(Some(("image-view-size", dimensions)), &theme);
                root.child(self.render_picture(theme, cx)).child(bar)
            }
            State::Pages(pages) => {
                let count = pages.layout.pages.len();
                let position = self.page_at_middle().map(|page| {
                    (
                        "image-view-page-position",
                        (texts.page_position)(page + 1, count),
                    )
                });
                let bar = self.render_bar(position, &theme);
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

    /// The size before zoom: the pixels of a file, the size an SVG declares, or the points of
    /// the column of the pages of a PDF.
    pub fn original_size(&self) -> Option<Size<f32>> {
        self.content_size_and_fit().map(|(size, _)| size)
    }

    /// The indices (0-based) of the pages of a PDF that have pixels, in order.
    pub fn drawn_pages(&self) -> Vec<usize> {
        let State::Pages(pages) = &self.state else {
            return Vec::new();
        };
        let mut drawn: Vec<usize> = pages.drawn.keys().copied().collect();
        drawn.sort_unstable();
        drawn
    }

    /// `None` while the page (0-based) has no pixels.
    pub fn page_picture(&self, index: usize) -> Option<Arc<RenderImage>> {
        match &self.state {
            State::Pages(pages) => pages.drawn.get(&index).cloned(),
            _ => None,
        }
    }

    /// The text last given by `set_svg_text`.
    pub fn svg_text(&self) -> Option<Arc<str>> {
        match &self.source {
            Source::SvgText(svg) => Some(svg.latest.clone()),
            Source::File(_) | Source::Pdf(_) => None,
        }
    }

    pub fn loaded_image(&self) -> Option<Arc<RenderImage>> {
        match &self.state {
            State::Loaded(picture) => Some(picture.paintable_image.clone()),
            _ => None,
        }
    }
}
