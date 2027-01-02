//! Reads and decodes an image file.

use std::fs::{self, File};
use std::future::Future;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use gpui::{App, Asset as _, ImageAssetLoader, ImageCacheError, RenderImage, Resource};

#[derive(Debug)]
pub(crate) enum LoadError {
    UnsupportedFormat,
    /// There is no file at the path.
    Missing(String),
    Unreadable(String),
}

/// Longer than the signature of any format that `image::guess_format` knows.
const HEADER_BYTES: u64 = 32;

pub(crate) type Loaded = Result<Arc<RenderImage>, LoadError>;

pub(crate) type Loading = Pin<Box<dyn Future<Output = Loaded> + Send>>;

/// False also when the file cannot be read, which is left to the loader to report.
fn has_unsupported_format(path: &Path) -> bool {
    // Opening a named pipe can block forever, so check the file type first.
    if !fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let mut header = Vec::new();
    let read = File::open(path).and_then(|file| file.take(HEADER_BYTES).read_to_end(&mut header));
    read.is_ok() && image::guess_format(&header).is_err()
}

/// Decodes without the asset cache, which is keyed by the path and would return the old image
/// after the file is rewritten. GPUI's loader hands bytes of no raster format to its SVG decoder, so
/// those are refused first.
pub(crate) fn load_file(path: PathBuf, cx: &mut App) -> Loading {
    let load = ImageAssetLoader::load(Resource::Path(path.clone().into()), cx);
    Box::pin(async move {
        if has_unsupported_format(&path) {
            return Err(LoadError::UnsupportedFormat);
        }
        load.await.map_err(|error| match &error {
            ImageCacheError::Io(io) if io.kind() == io::ErrorKind::NotFound => {
                LoadError::Missing(error.to_string())
            }
            _ => LoadError::Unreadable(error.to_string()),
        })
    })
}
