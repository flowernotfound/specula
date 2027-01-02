//! Opens PDF files and draws their pages with CoreGraphics.

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
mod thread;

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGPDFBox, CGPDFDocument, CGPDFPage,
};

use crate::thread::{Documents, on_pdf_thread, send_to_pdf_thread};

const BYTES_PER_PIXEL: usize = 4;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The file cannot be read, is not a PDF, or has no pages. Holds the message of the system
    /// when reading a regular file failed.
    Unreadable(Option<String>),
    /// A password is needed to read the pages.
    Encrypted,
}

/// An open PDF. The whole file is held in memory, so rewriting the file does not change it.
pub struct Document {
    id: u64,
    page_sizes: Vec<(f32, f32)>,
}

/// Opaque pixels, row by row from the top, 4 bytes for each pixel in the order B, G, R, A.
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Document {
    /// Blocks while a document is read or drawn.
    pub fn open(path: &Path) -> Result<Document, OpenError> {
        // Opening a named pipe for reading can block forever, so check the file type first.
        if !fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
            return Err(OpenError::Unreadable(None));
        }
        let bytes =
            fs::read(path).map_err(|error| OpenError::Unreadable(Some(error.to_string())))?;
        on_pdf_thread(move |documents| open_on_pdf_thread(&bytes, documents))
    }

    pub fn page_count(&self) -> usize {
        self.page_sizes.len()
    }

    /// The width and height in points of the page at `index` (0-based): those of the
    /// intersection of its crop box and media box, swapped by a quarter turn of its rotation,
    /// each at least 1.
    ///
    /// # Panics
    ///
    /// Panics if `index` is not below `page_count`.
    pub fn page_size(&self, index: usize) -> (f32, f32) {
        self.page_sizes[index]
    }

    /// Draws the whole page at `index` (0-based) over white into `width` by `height` pixels.
    /// Blocks while a document is read or drawn.
    ///
    /// # Panics
    ///
    /// Panics if `index` is not below `page_count`, or `width` or `height` is 0.
    pub fn render(&self, index: usize, width: u32, height: u32) -> Bitmap {
        assert!(
            width > 0 && height > 0,
            "a bitmap needs a width and a height"
        );
        let (id, size) = (self.id, self.page_sizes[index]);
        on_pdf_thread(move |documents| {
            let page = page_of(&documents[&id], index).expect("the page was there at open");
            draw(&page, size, width, height)
        })
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        let id = self.id;
        send_to_pdf_thread(move |documents| {
            documents.remove(&id);
        });
    }
}

fn open_on_pdf_thread(bytes: &[u8], documents: &mut Documents) -> Result<Document, OpenError> {
    let data = CFData::from_bytes(bytes);
    let pdf = CGDataProvider::with_cf_data(Some(&data))
        .and_then(|provider| CGPDFDocument::with_provider(Some(&provider)))
        .ok_or(OpenError::Unreadable(None))?;
    if CGPDFDocument::is_encrypted(Some(&pdf)) && !CGPDFDocument::is_unlocked(Some(&pdf)) {
        return Err(OpenError::Encrypted);
    }
    let count = CGPDFDocument::number_of_pages(Some(&pdf));
    let page_sizes = (0..count)
        .map(|index| page_of(&pdf, index).map(|page| cropped_size_after_rotation(&page)))
        .collect::<Option<Vec<_>>>()
        .ok_or(OpenError::Unreadable(None))?;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    documents.insert(id, pdf);
    Ok(Document { id, page_sizes })
}

fn page_of(pdf: &CGPDFDocument, index: usize) -> Option<CFRetained<CGPDFPage>> {
    // CoreGraphics numbers the pages from 1.
    CGPDFDocument::page(Some(pdf), index + 1)
}

fn cropped_size_after_rotation(page: &CGPDFPage) -> (f32, f32) {
    let media = CGPDFPage::box_rect(Some(page), CGPDFBox::MediaBox);
    let crop = CGPDFPage::box_rect(Some(page), CGPDFBox::CropBox);
    let overlap = |start: f64, length: f64, other: f64, other_length: f64| {
        ((start + length).min(other + other_length) - start.max(other)).max(1.0) as f32
    };
    let width = overlap(
        media.origin.x,
        media.size.width,
        crop.origin.x,
        crop.size.width,
    );
    let height = overlap(
        media.origin.y,
        media.size.height,
        crop.origin.y,
        crop.size.height,
    );
    if CGPDFPage::rotation_angle(Some(page)) % 180 == 0 {
        (width, height)
    } else {
        (height, width)
    }
}

fn draw(page: &CGPDFPage, size: (f32, f32), width: u32, height: u32) -> Bitmap {
    let row = width as usize * BYTES_PER_PIXEL;
    let mut bgra = vec![0u8; row * height as usize];
    let space = CGColorSpace::new_device_rgb().expect("the device RGB color space exists");
    let bgra_layout =
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: `bgra` holds `height` rows of `row` bytes and outlives the context.
    let context = unsafe {
        CGBitmapContextCreate(
            bgra.as_mut_ptr().cast(),
            width as usize,
            height as usize,
            8,
            row,
            Some(&space),
            bgra_layout,
        )
    }
    .expect("a bitmap context can be made for a BGRA buffer");
    let context = Some(&*context);
    let whole = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(f64::from(width), f64::from(height)),
    );
    CGContext::set_rgb_fill_color(context, 1.0, 1.0, 1.0, 1.0);
    CGContext::fill_rect(context, whole);
    // `CGPDFPageGetDrawingTransform` scales a page down to the rectangle but never up.
    CGContext::scale_ctm(
        context,
        f64::from(width) / f64::from(size.0),
        f64::from(height) / f64::from(size.1),
    );
    let page_rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(f64::from(size.0), f64::from(size.1)),
    );
    CGContext::concat_ctm(
        context,
        CGPDFPage::drawing_transform(Some(page), CGPDFBox::CropBox, page_rect, 0, true),
    );
    CGContext::draw_pdf_page(context, Some(page));
    CGContext::flush(context);
    Bitmap {
        width,
        height,
        bgra,
    }
}
