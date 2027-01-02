use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use tempfile::TempDir;

use super::*;
use crate::test_support::{Page, document, encrypted};

fn file(bytes: &[u8]) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    fs::write(&path, bytes).unwrap();
    (dir, path)
}

fn pixel(bitmap: &Bitmap, x: u32, y: u32) -> [u8; 4] {
    let start = (y * bitmap.width + x) as usize * BYTES_PER_PIXEL;
    bitmap.bgra[start..start + BYTES_PER_PIXEL]
        .try_into()
        .unwrap()
}

const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

// Summary: Opening tells the number of pages and the size of each one in points.
#[test]
fn the_pages_and_their_sizes_are_read() {
    // Arrange: Three pages of different sizes.
    let (_dir, path) = file(&document(&[
        Page::new(200, 100),
        Page::new(400, 300),
        Page::new(100, 500),
    ]));

    // Act: Open it.
    let document = Document::open(&path).unwrap();

    // Assert: The count and the sizes are those written.
    assert_eq!(document.page_count(), 3);
    let sizes: Vec<_> = (0..3).map(|index| document.page_size(index)).collect();
    assert_eq!(sizes, [(200.0, 100.0), (400.0, 300.0), (100.0, 500.0)]);
}

// Summary: A quarter turn swaps the width and height of a page, and a half turn keeps them.
#[test]
fn the_rotation_of_a_page_applies_to_its_size() {
    let cases = [
        (90, (100.0, 200.0)),
        (180, (200.0, 100.0)),
        (270, (100.0, 200.0)),
    ];
    for (degrees, expected) in cases {
        // Arrange: A page with the rotation of the case.
        let (_dir, path) = file(&document(&[Page::new(200, 100).rotated(degrees)]));

        // Act: Open it.
        let document = Document::open(&path).unwrap();

        // Assert: The size is that of the case.
        assert_eq!(document.page_size(0), expected, "{degrees}");
    }
}

// Summary: A page is drawn over white, enlarged to the pixels asked for, with its top in the first
// row.
#[test]
fn a_page_is_drawn_over_white_at_the_asked_size() {
    // Arrange: A transparent page with a black square in its top left quarter.
    let (_dir, path) = file(&document(&[
        Page::new(100, 100).with_black_rect(0, 50, 50, 50)
    ]));
    let document = Document::open(&path).unwrap();

    // Act: Draw it at twice the size.
    let bitmap = document.render(0, 200, 200);

    // Assert: The square fills the top left quarter, and the rest is white.
    assert_eq!(bitmap.bgra.len(), 200 * 200 * 4);
    assert_eq!(pixel(&bitmap, 5, 5), BLACK);
    assert_eq!(pixel(&bitmap, 95, 95), BLACK);
    assert_eq!(pixel(&bitmap, 105, 5), WHITE);
    assert_eq!(pixel(&bitmap, 5, 105), WHITE);
    assert_eq!(pixel(&bitmap, 199, 199), WHITE);
}

// Summary: A rotated page is drawn turned clockwise.
#[test]
fn a_rotated_page_is_drawn_turned() {
    // Arrange: A wide page turned by 90 degrees, with a black square at its bottom left.
    let (_dir, path) = file(&document(&[Page::new(200, 100)
        .with_black_rect(0, 0, 50, 50)
        .rotated(90)]));
    let document = Document::open(&path).unwrap();

    // Act: Draw it.
    let bitmap = document.render(0, 100, 200);

    // Assert: The square is at the top left.
    assert_eq!(pixel(&bitmap, 5, 5), BLACK);
    assert_eq!(pixel(&bitmap, 95, 195), WHITE);
    assert_eq!(pixel(&bitmap, 5, 195), WHITE);
}

// Summary: A page with a crop box takes its size, and only what is inside it is drawn, from its
// own corner.
#[test]
fn the_crop_box_bounds_the_size_and_the_drawing() {
    // Arrange: A page cropped away from its corner, with a black square at the bottom left of the
    // crop box.
    let (_dir, path) = file(&document(&[Page::new(200, 200)
        .cropped(40, 20, 100, 50)
        .with_black_rect(40, 20, 10, 10)]));

    // Act: Open it and draw it.
    let document = Document::open(&path).unwrap();
    let bitmap = document.render(0, 100, 50);

    // Assert: The size is that of the crop box, and the square is at the bottom left.
    assert_eq!(document.page_size(0), (100.0, 50.0));
    assert_eq!(pixel(&bitmap, 5, 45), BLACK);
    assert_eq!(pixel(&bitmap, 15, 45), WHITE);
    assert_eq!(pixel(&bitmap, 5, 35), WHITE);
}

// Summary: A dropped document is no longer held by the PDF thread.
#[test]
fn a_dropped_document_is_removed() {
    // Arrange: An open document that the thread holds.
    let (_dir, path) = file(&document(&[Page::new(100, 100)]));
    let document = Document::open(&path).unwrap();
    let id = document.id;
    let is_held = move || on_pdf_thread(move |documents| documents.contains_key(&id));
    assert!(is_held());

    // Act: Drop it.
    drop(document);

    // Assert: The thread no longer holds it.
    assert!(!is_held());
}

// Summary: A file that cannot be read fails with the message of the system.
#[test]
fn a_file_without_read_permission_tells_why() {
    // Arrange: A document that nobody may read.
    let (_dir, path) = file(&document(&[Page::new(100, 100)]));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let reason = fs::read(&path).unwrap_err().to_string();

    // Act: Open it.
    let opened = Document::open(&path);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    // Assert: The error holds the message.
    assert_eq!(opened.err(), Some(OpenError::Unreadable(Some(reason))));
}

// Summary: A document that needs a password fails as encrypted, and a broken file, a document
// without pages and a missing file fail as unreadable.
#[test]
fn unreadable_documents_say_why() {
    let cases = [
        ("text", b"not a PDF\n".to_vec(), OpenError::Unreadable(None)),
        ("password", encrypted("secret"), OpenError::Encrypted),
        ("no page", document(&[]), OpenError::Unreadable(None)),
    ];
    for (name, bytes, expected) in cases {
        // Arrange: A file with the bytes of the case.
        let (_dir, path) = file(&bytes);

        // Act: Open it.
        let opened = Document::open(&path);

        // Assert: The error is that of the case.
        assert_eq!(opened.err(), Some(expected), "{name}");
    }

    // Act & Assert: A missing file cannot be read.
    let missing = Document::open(Path::new("/nonexistent/a.pdf"));
    assert_eq!(missing.err(), Some(OpenError::Unreadable(None)));
}

// Summary: An encrypted document that needs no password to be read opens.
#[test]
fn an_owner_password_alone_does_not_block_reading() {
    // Arrange: A document with only an owner password.
    let (_dir, path) = file(&encrypted(""));

    // Act: Open it.
    let opened = Document::open(&path);

    // Assert: It has its page.
    assert_eq!(opened.map(|document| document.page_count()), Ok(1));
}
