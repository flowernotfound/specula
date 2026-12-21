//! Turns the SVG of a Mermaid diagram into an image to draw in the preview.

use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, LazyLock};

use gpui::{Pixels, RenderImage, Size, px, size, swap_rgba_pa_to_bgra};
use image::{Frame, ImageBuffer};

const PIXEL_SCALE: f32 = 2.0;
const MAX_SIDE_PIXELS: f32 = 8192.0;
const PANICKED: &str = "the conversion of the diagram into an image terminated abnormally";

/// System font files are only opened with mmap and not read onto the heap.
static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

pub(super) struct DiagramImage {
    pub image: Arc<RenderImage>,
    /// The logical size of the SVG. The pixel count of the image is `PIXEL_SCALE` times this; when
    /// a side exceeds `MAX_SIDE_PIXELS`, the scale is lowered.
    pub size: Size<Pixels>,
}

/// Turns `svg` into an image at `PIXEL_SCALE` times the detail. Returns `Err` for an unreadable
/// SVG, an SVG of size 0, and when the processing panics.
pub(super) fn rasterize(svg: &str) -> Result<DiagramImage, String> {
    panic::catch_unwind(AssertUnwindSafe(|| draw(svg))).unwrap_or_else(|_| Err(PANICKED.to_owned()))
}

/// A setting that reads no `<image href>`, whether a file or a string from outside.
fn options() -> usvg::Options<'static> {
    usvg::Options {
        fontdb: FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

fn draw(svg: &str) -> Result<DiagramImage, String> {
    let tree = usvg::Tree::from_str(svg, &options()).map_err(|error| error.to_string())?;
    let logical = tree.size();
    let scale = PIXEL_SCALE.min(MAX_SIDE_PIXELS / logical.width().max(logical.height()));
    let width = (logical.width() * scale).ceil() as u32;
    let height = (logical.height() * scale).ceil() as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| usvg::Error::InvalidSize.to_string())?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        width as f32 / logical.width(),
        height as f32 / logical.height(),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let mut pixels = pixmap.take();
    pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|pixel| swap_rgba_pa_to_bgra(pixel));
    let buffer = ImageBuffer::from_raw(width, height, pixels)
        .ok_or_else(|| usvg::Error::InvalidSize.to_string())?;
    Ok(DiagramImage {
        image: Arc::new(RenderImage::new(vec![Frame::new(buffer)])),
        size: size(px(logical.width()), px(logical.height())),
    })
}

#[cfg(test)]
#[path = "diagram_image_tests.rs"]
mod tests;
