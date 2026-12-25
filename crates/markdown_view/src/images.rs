//! Loads the images of the preview, and keeps the finished ones per `MarkdownView`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Asset as _, AvailableSpace, Context, ImageAssetLoader, ImageSource, IntoElement as _,
    Pixels, RenderImage, Resource, Size, Task, Window, img, px, size,
};
use markdown::{BlockKind, Image, Svg};

use super::MarkdownView;
use super::diagram_image;
use super::link::{normalize, percent_decode, scheme};

pub(super) type OpenLink = Rc<dyn Fn(&str, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum ImageKey {
    /// A local image: a normalized absolute path, resolved against the directory of the Markdown
    /// file.
    Path(PathBuf),
    /// A remote image over https.
    Url(String),
    /// An SVG made from a Mermaid diagram.
    Svg(Svg),
}

#[derive(Clone)]
pub(super) enum ImageState {
    Loading,
    Loaded {
        image: Arc<RenderImage>,
        /// The original size. A diagram is built at `PIXEL_SCALE` times the pixel detail, so it is
        /// not decided by the pixel count.
        size: Option<Size<Pixels>>,
    },
    Failed,
}

/// The load target decided from `src`; `None` for something that is not loaded.
pub(super) fn key_of(src: &str, directory: Option<&Path>) -> Option<ImageKey> {
    let src = src.trim();
    if src.starts_with("//") {
        return None;
    }
    if let Some(scheme) = scheme(src) {
        return scheme
            .eq_ignore_ascii_case("https")
            .then(|| ImageKey::Url(src.split('#').next().unwrap_or(src).to_owned()));
    }
    let path = src.split(['#', '?']).next().unwrap_or(src);
    let path = percent_decode(path);
    if path.is_empty() {
        return None;
    }
    Some(ImageKey::Path(normalize(&directory?.join(path))))
}

#[derive(Default)]
struct Shared {
    states: HashMap<ImageKey, ImageState>,
    directory: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct ImageStore {
    shared: Rc<RefCell<Shared>>,
    tasks: HashMap<ImageKey, Task<()>>,
    pub(super) loads: usize,
    pub(super) atlas_drops: Rc<std::cell::Cell<usize>>,
}

impl ImageStore {
    pub(super) fn view(&self, open: OpenLink) -> ImageView {
        ImageView {
            shared: self.shared.clone(),
            open: Some(open),
        }
    }

    #[cfg(test)]
    pub(super) fn state_of(&self, src: &str) -> ImageState {
        ImageView {
            shared: self.shared.clone(),
            open: None,
        }
        .state(src)
    }

    #[cfg(test)]
    pub(super) fn svg_state_of(&self, svg: &Svg) -> ImageState {
        ImageView {
            shared: self.shared.clone(),
            open: None,
        }
        .svg_state(svg)
    }

    #[cfg(test)]
    pub(super) fn loaded_images(&self) -> Vec<Arc<RenderImage>> {
        self.shared
            .borrow()
            .states
            .values()
            .filter_map(|state| match state {
                ImageState::Loaded { image, .. } => Some(image.clone()),
                _ => None,
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.shared.borrow().states.len()
    }

    fn release(&self, key: &ImageKey, cx: &mut App) {
        if let Some(ImageState::Loaded { image, .. }) = self.shared.borrow_mut().states.remove(key)
        {
            self.atlas_drops.set(self.atlas_drops.get() + 1);
            cx.drop_image(image, None);
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct ImageView {
    shared: Rc<RefCell<Shared>>,
    open: Option<OpenLink>,
}

impl ImageView {
    /// An image not yet in the table is loading; a `src` whose `key_of` is `None` is a failure.
    pub(super) fn state(&self, src: &str) -> ImageState {
        let shared = self.shared.borrow();
        match key_of(src, shared.directory.as_deref()) {
            Some(key) => shared
                .states
                .get(&key)
                .cloned()
                .unwrap_or(ImageState::Loading),
            None => ImageState::Failed,
        }
    }

    /// A diagram not yet in the table is loading.
    pub(super) fn svg_state(&self, svg: &Svg) -> ImageState {
        self.shared
            .borrow()
            .states
            .get(&ImageKey::Svg(svg.clone()))
            .cloned()
            .unwrap_or(ImageState::Loading)
    }

    /// Among the images of `kind`, measures those whose original size is not yet measured, as the
    /// size of an `img` element.
    pub(super) fn measure(&self, kind: &BlockKind, window: &mut Window, cx: &mut App) {
        let mut keys = Vec::new();
        keys_of(kind, self.shared.borrow().directory.as_deref(), &mut keys);
        for key in keys {
            let unmeasured = match self.shared.borrow().states.get(&key) {
                Some(ImageState::Loaded { image, size: None }) => image.clone(),
                _ => continue,
            };
            let natural = img(ImageSource::Render(unmeasured.clone()))
                .into_any_element()
                .layout_as_root(
                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                    window,
                    cx,
                );
            let state = if natural.width > px(0.0) && natural.height > px(0.0) {
                ImageState::Loaded {
                    image: unmeasured,
                    size: Some(natural),
                }
            } else {
                ImageState::Failed
            };
            self.shared.borrow_mut().states.insert(key, state);
        }
    }

    pub(super) fn open_handler(&self) -> Option<OpenLink> {
        self.open.clone()
    }
}

/// The load targets of the images `kind` uses and of the Mermaid diagrams that were drawn.
fn keys_of(kind: &BlockKind, directory: Option<&Path>, out: &mut Vec<ImageKey>) {
    match kind {
        BlockKind::Images { images, .. } => {
            out.extend(
                images
                    .iter()
                    .filter_map(|image| key_of(&image.src, directory)),
            );
        }
        BlockKind::Mermaid {
            diagram: Ok(svg), ..
        } => out.push(ImageKey::Svg(svg.clone())),
        BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => {
            blocks.iter().for_each(|kind| keys_of(kind, directory, out));
        }
        BlockKind::List { items, .. } => items
            .iter()
            .flat_map(|item| &item.blocks)
            .for_each(|kind| keys_of(kind, directory, out)),
        _ => {}
    }
}

/// The display size that reflects `width` and `height`; with only one of them, the other is decided
/// from the original ratio.
pub(super) fn specified_size(natural: Size<Pixels>, image: &Image) -> Size<Pixels> {
    let ratio = natural.height / natural.width;
    match (image.width, image.height) {
        (Some(width), Some(height)) => size(px(width), px(height)),
        (Some(width), None) => size(px(width), px(width) * ratio),
        (None, Some(height)) => size(px(height) / ratio, px(height)),
        (None, None) => natural,
    }
}

type Loaded = Result<(Arc<RenderImage>, Option<Size<Pixels>>), String>;

fn load_resource(
    resource: Resource,
    cx: &mut App,
) -> impl Future<Output = Loaded> + Send + 'static {
    let load = ImageAssetLoader::load(resource, cx);
    async move {
        load.await
            .map(|image| (image, None))
            .map_err(|error| error.to_string())
    }
}

impl MarkdownView {
    pub(super) fn sync_images_if_moved(&mut self, cx: &mut Context<Self>) {
        let directory = self
            .file
            .upgrade()
            .and_then(|file| file.read(cx).path().parent().map(Path::to_path_buf));
        if self.images.shared.borrow().directory != directory {
            self.sync_images(cx);
            cx.notify();
        }
    }

    /// Starts loading the images and diagrams the current document uses that are not in the table,
    /// and releases those no longer used.
    pub(super) fn sync_images(&mut self, cx: &mut Context<Self>) {
        let Some(rendered) = self.rendered.clone() else {
            return;
        };
        let directory = self
            .file
            .upgrade()
            .and_then(|file| file.read(cx).path().parent().map(Path::to_path_buf));
        self.images.shared.borrow_mut().directory = directory.clone();
        let mut keys = Vec::new();
        rendered
            .blocks
            .iter()
            .for_each(|block| keys_of(&block.kind, directory.as_deref(), &mut keys));
        let used: HashSet<ImageKey> = keys.into_iter().collect();
        let unused: Vec<ImageKey> = self
            .images
            .shared
            .borrow()
            .states
            .keys()
            .filter(|key| !used.contains(*key))
            .cloned()
            .collect();
        for key in unused {
            self.images.tasks.remove(&key);
            self.images.release(&key, cx);
        }
        for key in used {
            if !self.images.shared.borrow().states.contains_key(&key) {
                self.start_loading(key, cx);
            }
        }
    }

    fn start_loading(&mut self, key: ImageKey, cx: &mut Context<Self>) {
        self.images.loads += 1;
        self.images
            .shared
            .borrow_mut()
            .states
            .insert(key.clone(), ImageState::Loading);
        let load: Pin<Box<dyn Future<Output = Loaded> + Send>> = match &key {
            ImageKey::Path(path) => {
                Box::pin(load_resource(Resource::Path(path.as_path().into()), cx))
            }
            ImageKey::Url(url) => Box::pin(load_resource(Resource::Uri(url.clone().into()), cx)),
            ImageKey::Svg(svg) => {
                let svg = svg.clone();
                Box::pin(async move {
                    diagram_image::rasterize(&svg)
                        .map(|diagram| (diagram.image, Some(diagram.size)))
                })
            }
        };
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let loaded = cx.background_executor().spawn(load).await;
                this.update(cx, |view, cx| view.image_loaded(key, loaded, cx))
                    .ok();
            }
        });
        self.images.tasks.insert(key, task);
    }

    fn image_loaded(&mut self, key: ImageKey, loaded: Loaded, cx: &mut Context<Self>) {
        let state = match loaded {
            Ok((image, size)) => {
                let pixels = image.size(0);
                if pixels.width.0 > 0 && pixels.height.0 > 0 {
                    ImageState::Loaded { image, size }
                } else {
                    ImageState::Failed
                }
            }
            Err(error) => {
                match &key {
                    ImageKey::Svg(_) => {
                        log::warn!("failed to turn the diagram into an image: {error}")
                    }
                    _ => log::warn!("failed to load the image: {error}"),
                }
                ImageState::Failed
            }
        };
        self.images
            .shared
            .borrow_mut()
            .states
            .insert(key.clone(), state);
        if let Some(rendered) = self.rendered.clone() {
            let directory = self.images.shared.borrow().directory.clone();
            for (index, block) in rendered.blocks.iter().enumerate() {
                let mut keys = Vec::new();
                keys_of(&block.kind, directory.as_deref(), &mut keys);
                if keys.contains(&key) {
                    self.list.remeasure_items(index..index + 1);
                }
            }
        }
        cx.notify();
    }

    /// Also removes the images held from the GPU cache.
    pub(super) fn release_images(&mut self, cx: &mut App) {
        let keys: Vec<ImageKey> = self.images.shared.borrow().states.keys().cloned().collect();
        self.images.tasks.clear();
        for key in keys {
            self.images.release(&key, cx);
        }
    }
}
