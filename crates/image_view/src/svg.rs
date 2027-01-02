//! Parses the text of an SVG and turns it into pixels.

use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, LazyLock};
use std::thread;

use gpui::{RenderImage, swap_rgba_pa_to_bgra};
use image::{Frame, ImageBuffer};

use crate::load::capped_pixel_size;

const PANICKED: &str = "the conversion of the SVG into an image terminated abnormally";

// With its memmap-fonts feature, fontdb maps system font files instead of reading them onto the heap.
static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

fn options_without_external_images() -> usvg::Options<'static> {
    usvg::Options {
        fontdb: FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn catching_panic<T>(convert: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(convert)).unwrap_or_else(|_| Err(PANICKED.to_owned()))
}

/// usvg and resvg recurse once for each level of nesting, and usvg accepts 1024 levels.
const STACK_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn on_deep_stack<T: Send>(
    convert: impl FnOnce() -> Result<T, String> + Send,
) -> Result<T, String> {
    thread::scope(|scope| {
        thread::Builder::new()
            .name("svg".to_owned())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, convert)
            .map_err(|error| error.to_string())?
            .join()
            .unwrap_or_else(|_| Err(PANICKED.to_owned()))
    })
}

pub(crate) fn parse(text: &str) -> Result<usvg::Tree, String> {
    catching_panic(|| {
        usvg::Tree::from_str(text, &options_without_external_images())
            .map_err(|error| error.to_string())
    })
}

pub(crate) fn rasterize(tree: &usvg::Tree, scale: f32) -> Result<Arc<RenderImage>, String> {
    catching_panic(|| {
        let size = tree.size();
        let (width, height) = capped_pixel_size(size.width(), size.height(), scale);
        let invalid_size = || usvg::Error::InvalidSize.to_string();
        let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).ok_or_else(invalid_size)?;
        let transform = resvg::tiny_skia::Transform::from_scale(
            width as f32 / tree.size().width(),
            height as f32 / tree.size().height(),
        );
        resvg::render(tree, transform, &mut pixmap.as_mut());

        let mut pixels = pixmap.take();
        pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|pixel| swap_rgba_pa_to_bgra(pixel));
        let buffer = ImageBuffer::from_raw(width, height, pixels).ok_or_else(invalid_size)?;
        Ok(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
    })
}
