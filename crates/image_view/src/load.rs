//! Reads and decodes an image file.

use std::fs::{self, File};
use std::future::Future;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use gpui::{App, Asset as _, ImageAssetLoader, ImageCacheError, RenderImage, Resource, Size, size};
use image::{Frame, ImageBuffer, Rgba, imageops};

#[derive(Debug)]
pub(crate) enum LoadError {
    UnsupportedFormat,
    Missing(String),
    Unreadable(String),
}

/// Longer than the signature of any format that `image::guess_format` knows.
const HEADER_BYTES: u64 = 32;

/// The longest side GPUI can paint. It is `MAX_ATLAS_SIZE` in `metal_atlas.rs` of
/// `gpui_platform_apple` 0.3.0, which GPUI does not expose.
pub(crate) const MAX_SIDE_PX: u32 = 16_384;

const MAX_TOTAL_PX: u32 = 32_000_000;

/// The pixels for `width` by `height` units at `scale` pixels per unit, within the largest side
/// and the largest total.
pub(crate) fn capped_pixel_size(width: f32, height: f32, scale: f32) -> (u32, u32) {
    let scale = scale.min(MAX_SIDE_PX as f32 / width.max(height));
    let side = |pixels: f32| (pixels as u32).clamp(1, MAX_SIDE_PX);
    let rounded_up = (side((width * scale).ceil()), side((height * scale).ceil()));
    if u64::from(rounded_up.0) * u64::from(rounded_up.1) <= u64::from(MAX_TOTAL_PX) {
        return rounded_up;
    }
    let (width, height) = (f64::from(width), f64::from(height));
    let capped = (f64::from(MAX_TOTAL_PX) / (width * height)).sqrt();
    (
        side((width * capped) as f32),
        side((height * capped) as f32),
    )
}

pub(crate) struct Picture {
    pub(crate) paintable_image: Arc<RenderImage>,
    /// The size before zoom: the pixels of a file after its orientation is applied, or the size
    /// an SVG declares.
    pub(crate) original_size: Size<f32>,
}

pub(crate) type Loaded = Result<Picture, LoadError>;

pub(crate) type Loading = Pin<Box<dyn Future<Output = Loaded> + Send>>;

fn has_unsupported_format(path: &Path) -> bool {
    // Opening a named pipe can block forever, so check the file type first.
    if !fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let mut header = Vec::new();
    let read = File::open(path).and_then(|file| file.take(HEADER_BYTES).read_to_end(&mut header));
    read.is_ok() && image::guess_format(&header).is_err()
}

fn within_max_side(image: Arc<RenderImage>) -> Picture {
    let pixels = image.size(0);
    let original_size = size(pixels.width.0 as f32, pixels.height.0 as f32);
    let longer = pixels.width.0.max(pixels.height.0) as u64;
    if longer <= u64::from(MAX_SIDE_PX) {
        return Picture {
            paintable_image: image,
            original_size,
        };
    }
    let scaled = |side: i32| {
        let rounded = (side as u64 * u64::from(MAX_SIDE_PX) + longer / 2) / longer;
        (rounded as u32).max(1)
    };
    let frames: Vec<Frame> = (0..image.frame_count())
        .filter_map(|index| {
            let size = image.size(index);
            let pixels = ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(
                size.width.0 as u32,
                size.height.0 as u32,
                image.as_bytes(index)?,
            )?;
            let small = imageops::thumbnail(&pixels, scaled(size.width.0), scaled(size.height.0));
            Some(Frame::from_parts(small, 0, 0, image.delay(index)))
        })
        .collect();
    Picture {
        paintable_image: Arc::new(RenderImage::new(frames)),
        original_size,
    }
}

// GPUI's asset cache is keyed by the path, so it returns the old image after the file is rewritten.
// GPUI's image loader hands bytes of no raster format to its SVG decoder.
pub(crate) fn load_file(path: PathBuf, cx: &mut App) -> Loading {
    let load = ImageAssetLoader::load(Resource::Path(path.clone().into()), cx);
    Box::pin(async move {
        if has_unsupported_format(&path) {
            return Err(LoadError::UnsupportedFormat);
        }
        load.await
            .map(within_max_side)
            .map_err(|error| match &error {
                ImageCacheError::Io(io) if io.kind() == io::ErrorKind::NotFound => {
                    LoadError::Missing(error.to_string())
                }
                _ => LoadError::Unreadable(error.to_string()),
            })
    })
}
