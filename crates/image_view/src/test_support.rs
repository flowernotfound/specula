//! Image and PDF files for the tests of this crate and of the layers above.

use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};
pub use pdf::test_support::{Page, document as pdf, encrypted as encrypted_pdf};

pub fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    RgbaImage::from_pixel(width, height, Rgba([200, 30, 30, 255]))
        .write_to(&mut bytes, ImageFormat::Png)
        .expect("a PNG can be written to memory");
    bytes.into_inner()
}
