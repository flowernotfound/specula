//! PDF files for the tests of this crate and of the layers above.

use std::fmt::Write as _;

use objc2_core_foundation::{CFDictionary, CFMutableData, CFString, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGDataConsumer, CGPDFContextBeginPage, CGPDFContextClose, CGPDFContextCreate,
    CGPDFContextEndPage, kCGPDFContextOwnerPassword, kCGPDFContextUserPassword,
};

#[derive(Clone)]
pub struct Page {
    width: u32,
    height: u32,
    rotation: u32,
    crop_box: Option<[u32; 4]>,
    content: String,
}

impl Page {
    /// A page of `width` by `height` points with nothing on it, so its background is transparent.
    pub fn new(width: u32, height: u32) -> Page {
        Page {
            width,
            height,
            rotation: 0,
            crop_box: None,
            content: String::new(),
        }
    }

    /// The page with `/Rotate degrees`.
    pub fn rotated(self, degrees: u32) -> Page {
        Page {
            rotation: degrees,
            ..self
        }
    }

    /// The page with a `/CropBox` whose bottom left corner is at `x` and `y`.
    pub fn cropped(self, x: u32, y: u32, width: u32, height: u32) -> Page {
        Page {
            crop_box: Some([x, y, x + width, y + height]),
            ..self
        }
    }

    pub fn with_black_rect(mut self, x: u32, y: u32, width: u32, height: u32) -> Page {
        let _ = writeln!(self.content, "0 0 0 rg {x} {y} {width} {height} re f");
        self
    }
}

pub fn document(pages: &[Page]) -> Vec<u8> {
    let kids = (0..pages.len())
        .map(|index| format!("{} 0 R", 3 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
    ];
    for (index, page) in pages.iter().enumerate() {
        let crop_box = page
            .crop_box
            .map_or_else(String::new, |[left, bottom, right, top]| {
                format!("/CropBox [{left} {bottom} {right} {top}] ")
            });
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] {crop_box}/Rotate {} /Resources << >> \
             /Contents {} 0 R >>",
            page.width,
            page.height,
            page.rotation,
            4 + index * 2,
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            page.content.len(),
            page.content
        ));
    }
    let mut file = "%PDF-1.7\n".to_owned();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(file.len());
        let _ = write!(file, "{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let table = file.len();
    let size = objects.len() + 1;
    let _ = write!(file, "xref\n0 {size}\n0000000000 65535 f \n");
    for offset in offsets {
        let _ = writeln!(file, "{offset:010} 00000 n ");
    }
    let _ = write!(
        file,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n"
    );
    file.into_bytes()
}

/// A one-page document encrypted with an owner password, and with `user_password` to read it
/// when it is not empty.
pub fn encrypted(user_password: &str) -> Vec<u8> {
    let data = CFMutableData::new(None, 0).expect("data can be made");
    let consumer = CGDataConsumer::with_cf_data(Some(&data)).expect("a consumer can be made");
    let owner = CFString::from_static_str("owner");
    let user = CFString::from_str(user_password);
    // SAFETY: The keys are constant strings of CoreGraphics.
    let (owner_key, user_key) = unsafe { (kCGPDFContextOwnerPassword, kCGPDFContextUserPassword) };
    let passwords = CFDictionary::from_slices(&[owner_key, user_key], &[&*owner, &*user]);
    let media_box = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(100.0, 100.0));
    // SAFETY: `media_box` is a valid rectangle, and the dictionary maps strings to strings.
    let context =
        unsafe { CGPDFContextCreate(Some(&consumer), &media_box, Some(passwords.as_opaque())) }
            .expect("a PDF context can be made");
    // SAFETY: No page information is passed.
    unsafe { CGPDFContextBeginPage(Some(&context), None) };
    CGPDFContextEndPage(Some(&context));
    CGPDFContextClose(Some(&context));
    data.to_vec()
}
