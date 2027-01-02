//! Reads and decodes an image file.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use gpui::{App, Asset as _, ImageAssetLoader, ImageCacheError, RenderImage, Resource};

#[derive(Debug)]
pub(crate) enum LoadError {
    /// There is no file at the path.
    Missing(String),
    Unreadable(String),
}

pub(crate) type Loaded = Result<Arc<RenderImage>, LoadError>;

pub(crate) type Loading = Pin<Box<dyn Future<Output = Loaded> + Send>>;

/// Decodes without the asset cache, which is keyed by the path and would return the old image
/// after the file is rewritten.
pub(crate) fn load_file(path: PathBuf, cx: &mut App) -> Loading {
    let load = ImageAssetLoader::load(Resource::Path(path.into()), cx);
    Box::pin(async move {
        load.await.map_err(|error| match &error {
            ImageCacheError::Io(io) if io.kind() == io::ErrorKind::NotFound => {
                LoadError::Missing(error.to_string())
            }
            _ => LoadError::Unreadable(error.to_string()),
        })
    })
}
