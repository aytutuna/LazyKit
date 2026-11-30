#![no_main]

use lazy_pdf_edit::redact::{RedactMark, RedactOptions, apply};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Rect};
use libfuzzer_sys::fuzz_target;

// The page, a form it paints and a picture it shows; `shape` picks which of them holds the hostile bytes.
fn file(shape: u8, hostile: &[u8]) -> Option<Document> {
    let (page, form, image): (&[u8], &[u8], &[u8]) = match shape % 3 {
        0 => (hostile, b"BT /F1 12 Tf 10 10 Td (form) Tj ET", &[0u8; 16]),
        1 => (
            b"q /Fm1 Do Q BT /F1 12 Tf 100 700 Td (page) Tj ET",
            hostile,
            &[0u8; 16],
        ),
        _ => (b"q 40 0 0 40 100 100 cm /Im1 Do Q", b"0 0 m", hostile),
    };
    let mut file = b"%PDF-1.4\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>\nendobj\n3 0 obj\n<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>> /XObject <</Fm1 6 0 R /Im1 7 0 R>>>>>>\nendobj\n5 0 obj\n<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>\nendobj\n"
        .to_vec();
    let mut stream = |number: u32, entries: &str, data: &[u8]| {
        file.extend_from_slice(
            format!(
                "{number} 0 obj\n<<{entries}/Length {}>>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        file.extend_from_slice(data);
        file.extend_from_slice(b"\nendstream\nendobj\n");
    };
    stream(4, "", page);
    stream(
        6,
        "/Type /XObject /Subtype /Form /BBox [0 0 600 800] ",
        form,
    );
    stream(
        7,
        "/Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 8 ",
        image,
    );
    file.extend_from_slice(b"trailer\n<</Size 8 /Root 1 0 R>>\n");
    Document::open(file, Box::new(StandardFilters)).ok()
}

// The first bytes pick the shape and the mark; the rest is the hostile content. A call must end and never panic, and
// what it writes must open again.
fuzz_target!(|data: &[u8]| {
    let Some((head, hostile)) = data.split_at_checked(5) else {
        return;
    };
    let Some(mut doc) = file(head[0], hostile) else {
        return;
    };
    let rect = Rect::new(
        f64::from(head[1]) * 2.0,
        f64::from(head[2]) * 3.0,
        f64::from(head[1]) * 2.0 + f64::from(head[3]) + 1.0,
        f64::from(head[2]) * 3.0 + f64::from(head[4]) + 1.0,
    );
    let mark = RedactMark::from_rect(0, rect, None, None);
    if let Ok(done) = apply(&mut doc, &[mark], &RedactOptions::default(), None) {
        assert!(Document::open(done.bytes, Box::new(StandardFilters)).is_ok());
    }
});
