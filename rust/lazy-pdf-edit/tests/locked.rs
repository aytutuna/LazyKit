// Encrypted files: the Modify bit is respected, and what is written is encrypted again with the file's own handler.

mod common;

use common::writers::{blank, blank_bytes};
use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
use lazy_pdf_edit::redact::{RedactError, RedactionMark, RedactionOptions, cover};
use lazy_pdf_edit::stamp::{StampError, Stamper, WatermarkSpec};
use lazy_pdf_syntax::{Document, Rect, SaveOptions};

fn locked(permissions: Permissions) -> Vec<u8> {
    let mut doc = blank();
    let id: Vec<u8> = (1..=16).collect();
    let security = Standard::create("user", "owner", permissions, Strength::Aes256, &id);
    doc.save_rewrite(&SaveOptions {
        security: Some(std::sync::Arc::new(security)),
        ..SaveOptions::default()
    })
    .unwrap()
    .bytes
}

fn open_locked(bytes: Vec<u8>, password: &str) -> Document {
    Document::open_with(
        bytes,
        Box::new(lazy_pdf_fonts::StandardFilters),
        Some(Box::new(PasswordOpener(Some(password.into())))),
    )
    .unwrap()
}

fn mark() -> RedactionMark {
    RedactionMark::from_rect(0, Rect::new(100.0, 690.0, 300.0, 720.0), None, None)
}

#[test]
fn without_the_modify_bit_nothing_is_changed_for_a_user() {
    let bytes = locked(Permissions::PRINT);
    let mut doc = open_locked(bytes.clone(), "user");
    let stamper = Stamper::new(None);
    let spec = WatermarkSpec {
        text: "DRAFT".into(),
        ..WatermarkSpec::default()
    };
    assert_eq!(
        stamper.add_watermark(&mut doc, &spec).err(),
        Some(StampError::Permission)
    );
    assert_eq!(stamper.remove_all(&mut doc), Err(StampError::Permission));
    assert_eq!(
        cover(&mut doc, &[mark()], &RedactionOptions::default(), None).err(),
        Some(RedactError::Permission)
    );
    assert_eq!(doc.save_incremental().unwrap(), bytes);

    let mut owner = open_locked(bytes, "owner");
    assert!(stamper.add_watermark(&mut owner, &spec).is_ok());
}

#[test]
fn a_stamped_or_covered_file_is_encrypted_again() {
    let bytes = locked(Permissions::ALL);
    let mut doc = open_locked(bytes, "user");
    let stamper = Stamper::new(None);
    let spec = WatermarkSpec {
        text: "DRAFT".into(),
        ..WatermarkSpec::default()
    };
    stamper.add_watermark(&mut doc, &spec).unwrap();
    let saved = doc.save_incremental().unwrap();
    assert!(Document::open(saved.clone(), Box::new(lazy_pdf_fonts::StandardFilters)).is_err());
    let mut again = open_locked(saved, "user");
    assert_eq!(stamper.list(&mut again).len(), 1);

    let covered = cover(&mut again, &[mark()], &RedactionOptions::default(), None);
    // The page now has the stamp's content: it is not blank, so the cover refuses.
    assert_eq!(covered.err(), Some(RedactError::NeedsRemoval(0)));

    let mut fresh = open_locked(locked(Permissions::ALL), "user");
    let covered = cover(&mut fresh, &[mark()], &RedactionOptions::default(), None).unwrap();
    assert!(
        Document::open(
            covered.bytes.clone(),
            Box::new(lazy_pdf_fonts::StandardFilters)
        )
        .is_err()
    );
    let mut reopened = open_locked(covered.bytes, "user");
    assert_eq!(reopened.pages().len(), 1);
    let page = reopened.pages()[0].clone();
    assert!(String::from_utf8_lossy(&page.contents(&mut reopened)).contains("100 690 m"));
}

#[test]
fn a_page_with_content_or_annotations_is_refused_and_the_document_kept() {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>");
    pdf.stream(4, "", b"0 0 10 10 re f");
    pdf.obj(5, "<</Type /Page /Parent 2 0 R /Annots [6 0 R]>>");
    pdf.obj(6, "<</Type /Annot /Subtype /Square /Rect [0 0 5 5]>>");
    let bytes = pdf.finish();
    for page in [0, 1] {
        let mut doc = common::writers::open(bytes.clone());
        let mark = RedactionMark::from_rect(page, Rect::new(0.0, 0.0, 50.0, 50.0), None, None);
        let result = cover(&mut doc, &[mark], &RedactionOptions::default(), None);
        assert_eq!(result.err(), Some(RedactError::NeedsRemoval(page)));
        assert_eq!(doc.save_incremental().unwrap(), bytes);
    }
}

#[test]
fn marks_off_the_page_or_not_finite_cover_nothing_and_text_is_bounded() {
    let mut doc = common::writers::open(blank_bytes());
    let off = RedactionMark::from_rect(9, Rect::new(0.0, 0.0, 50.0, 50.0), None, None);
    let mut bad = mark();
    bad.quads[0].x0 = f64::NAN;
    let covered = cover(&mut doc, &[off, bad], &RedactionOptions::default(), None).unwrap();
    assert!(covered.pages.is_empty());

    let wide = RedactionMark::from_rect(0, Rect::new(0.0, 0.0, 1e9, 1e6), None, None);
    let options = RedactionOptions {
        overlay_text: Some("x".into()),
        repeat_overlay: true,
        ..RedactionOptions::default()
    };
    let covered = cover(&mut doc, &[wide], &options, None).unwrap();
    assert!(covered.bytes.len() < 2_000_000);
}
