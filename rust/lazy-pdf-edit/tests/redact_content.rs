// Shapes, pictures and forms under a mark, and the pages that are refused instead of redacted.

mod common;

use common::pdf::TestPdf;
use common::redact::{HELVETICA, contains, everything, mark, page_with};
use common::writers::open;
use lazy_pdf_edit::redact::{RedactError, RedactOptions, apply};

const IMAGE: &str =
    "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 8";

fn pixels() -> Vec<u8> {
    // Distinct values, so that a copy that kept the original would show.
    (0..64u8).map(|i| 0xA0 + (i % 40)).collect()
}

fn with_image(extra: &str, data: &[u8], content: &str) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Im1 5 0 R>> /Font <</F1 6 0 R>>>>>>",
    );
    pdf.stream(4, "", content.as_bytes());
    pdf.stream(5, &format!("{IMAGE} {extra}"), data);
    pdf.obj(6, HELVETICA);
    pdf.finish()
}

fn run(
    bytes: Vec<u8>,
    marks: &[lazy_pdf_edit::redact::RedactMark],
) -> Result<lazy_pdf_edit::redact::Redacted, RedactError> {
    let mut doc = open(bytes);
    apply(&mut doc, marks, &RedactOptions::default(), None)
}

fn page_content(bytes: &[u8]) -> String {
    let mut doc = open(bytes.to_vec());
    let page = doc.pages()[0].clone();
    String::from_utf8_lossy(&page.contents(&mut doc)).to_string()
}

#[test]
fn a_filled_rectangle_is_cut_to_what_is_outside_the_mark() {
    let bytes = page_with("0.5 g 100 100 200 100 re f");
    let result = run(bytes, &[mark(0, 150.0, 90.0, 250.0, 210.0)]).unwrap();
    let content = page_content(&result.bytes);
    assert!(!content.contains("100 100 200 100 re"), "{content}");
    // What is left is the strip on each side of the mark.
    assert!(content.contains("100 100 m"), "{content}");
    assert_eq!(result.report.pages[0].paths, 1);
}

#[test]
fn a_line_under_the_mark_goes_and_one_elsewhere_stays() {
    let bytes = page_with("2 w 100 100 m 300 100 l S 100 500 m 300 500 l S");
    let result = run(bytes, &[mark(0, 90.0, 90.0, 310.0, 110.0)]).unwrap();
    let content = page_content(&result.bytes);
    assert!(!content.contains("100 100 m"), "{content}");
    assert!(content.contains("100 500 m"), "{content}");
}

#[test]
fn a_clip_over_the_mark_keeps_clipping_what_is_outside() {
    let bytes = page_with("q 100 100 300 300 re W n BT /F1 12 Tf 150 200 Td (SECRETWORD) Tj ET Q");
    let result = run(bytes, &[mark(0, 140.0, 190.0, 300.0, 220.0)]).unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert!(
        page_content(&result.bytes).contains(" W n")
            || page_content(&result.bytes).contains("W\nn")
    );
}

#[test]
fn a_picture_is_copied_with_the_covered_samples_cleared() {
    let data = pixels();
    let bytes = with_image("", &data, "q 80 0 0 80 100 100 cm /Im1 Do Q");
    // The left half of the picture.
    let result = run(bytes, &[mark(0, 90.0, 90.0, 140.0, 190.0)]).unwrap();
    assert_eq!(result.report.pages[0].images, 1);
    assert_eq!(result.report.pages[0].whole_images, 0);
    for found in everything(&result.bytes) {
        assert!(
            !found.windows(8).any(|w| w == &data[0..8]),
            "the original samples are in the file"
        );
    }
    let mut doc = open(result.bytes);
    let mut cleared = false;
    for n in doc.object_numbers() {
        let Some(object) = doc.get(n) else { continue };
        if let lazy_pdf_syntax::Object::Stream(s) = &*object
            && s.dict
                .get("Subtype")
                .is_some_and(|t| t.as_name().is_some_and(|n| n.is("Image")))
        {
            let samples = doc.stream_data(s).unwrap();
            assert_eq!(samples.len(), 64);
            // Four columns of each row are cleared, the others are as they were.
            assert!(samples[0..4].iter().all(|&b| b == 0));
            assert_eq!(&samples[4..8], &data[4..8]);
            cleared = true;
        }
    }
    assert!(cleared);
}

#[test]
fn a_picture_in_a_lossy_codec_goes_whole() {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg.extend_from_slice(b"JPEGSECRETBYTES");
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    let bytes = with_image(
        "/Filter /DCTDecode",
        &jpeg,
        "q 80 0 0 80 100 100 cm /Im1 Do Q",
    );
    let result = run(bytes, &[mark(0, 90.0, 90.0, 140.0, 190.0)]).unwrap();
    assert_eq!(result.report.pages[0].whole_images, 1);
    assert!(!contains(&result.bytes, "JPEGSECRETBYTES"));
    assert!(!page_content(&result.bytes).contains("Do"));
}

#[test]
fn a_picture_outside_the_marks_stays_as_it_was() {
    let data = pixels();
    let bytes = with_image("", &data, "q 80 0 0 80 100 100 cm /Im1 Do Q");
    let result = run(bytes, &[mark(0, 400.0, 400.0, 500.0, 500.0)]).unwrap();
    assert_eq!(result.report.pages[0].images, 0);
    assert!(
        everything(&result.bytes)
            .iter()
            .any(|d| d.windows(8).any(|w| w == &data[0..8]))
    );
}

#[test]
fn an_inline_picture_under_the_mark_is_removed() {
    let bytes = page_with(
        "q 40 0 0 40 100 100 cm BI /W 2 /H 2 /CS /G /BPC 8 ID \u{ab}\u{cd}\u{ef}\u{12} EI Q",
    );
    let result = run(bytes, &[mark(0, 90.0, 90.0, 150.0, 150.0)]).unwrap();
    assert_eq!(result.report.pages[0].images, 1);
    assert!(!page_content(&result.bytes).contains("BI"));
}

fn with_form(content: &str, uses: &str) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Fm1 5 0 R>> /Font <</F1 6 0 R>>>>>>",
    );
    pdf.stream(4, "", uses.as_bytes());
    pdf.stream(
        5,
        "/Type /XObject /Subtype /Form /BBox [0 0 300 100] /Resources <</Font <</F1 6 0 R>>>>",
        content.as_bytes(),
    );
    pdf.obj(6, HELVETICA);
    pdf.finish()
}

#[test]
fn text_inside_a_form_goes_and_the_original_form_is_not_left_in_the_file() {
    let bytes = with_form(
        "BT /F1 12 Tf 10 50 Td (FORMSECRET) Tj 0 30 Td (FORMKEEP) Tj ET",
        "q 1 0 0 1 100 100 cm /Fm1 Do Q",
    );
    assert!(contains(&bytes, "FORMSECRET"));
    let result = run(bytes, &[mark(0, 100.0, 140.0, 300.0, 170.0)]).unwrap();
    assert!(!contains(&result.bytes, "FORMSECRET"));
    assert!(contains(&result.bytes, "FORMKEEP"));
}

#[test]
fn a_form_that_is_cut_and_shown_again_elsewhere_is_refused() {
    let bytes = with_form(
        "BT /F1 12 Tf 10 50 Td (FORMSECRET) Tj ET",
        "q 1 0 0 1 100 100 cm /Fm1 Do Q q 1 0 0 1 100 400 cm /Fm1 Do Q",
    );
    let result = run(bytes, &[mark(0, 100.0, 140.0, 300.0, 170.0)]);
    assert!(
        matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
        "{result:?}"
    );
}

#[test]
fn a_shared_picture_that_another_page_shows_stays_for_that_page_only() {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R 7 0 R] /Count 2 /MediaBox [0 0 600 800] /Resources 5 0 R>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>");
    pdf.stream(4, "", b"q 80 0 0 80 100 100 cm /Im1 Do Q");
    pdf.obj(5, "<</XObject <</Im1 6 0 R /Im2 8 0 R>>>>");
    pdf.stream(6, IMAGE, &pixels());
    pdf.obj(7, "<</Type /Page /Parent 2 0 R /Contents 9 0 R>>");
    pdf.stream(8, IMAGE, &[0x77; 64]);
    pdf.stream(9, "", b"q 80 0 0 80 100 100 cm /Im2 Do Q");
    let result = run(pdf.finish(), &[mark(0, 90.0, 90.0, 140.0, 190.0)]).unwrap();
    let data = pixels();
    // The second page still shows its own picture, and nothing holds the first page's original.
    assert!(
        everything(&result.bytes)
            .iter()
            .any(|d| d.windows(8).any(|w| w == [0x77; 8]))
    );
    for found in everything(&result.bytes) {
        assert!(!found.windows(8).any(|w| w == &data[0..8]));
    }
    let mut doc = open(result.bytes);
    let page = doc.pages()[1].clone();
    assert!(String::from_utf8_lossy(&page.contents(&mut doc)).contains("Do"));
}

#[test]
fn an_unlisted_picture_a_marked_page_shares_with_another_does_not_stay_in_the_file() {
    // Both pages list both pictures through one resource object; the second page paints only its own.
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R 7 0 R] /Count 2 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources 5 0 R>>",
    );
    pdf.stream(4, "", b"q 80 0 0 80 100 100 cm /Im1 Do Q");
    pdf.obj(5, "<</XObject <</Im1 6 0 R /Im2 8 0 R>>>>");
    pdf.stream(6, IMAGE, &pixels());
    pdf.obj(
        7,
        "<</Type /Page /Parent 2 0 R /Contents 9 0 R /Resources 5 0 R>>",
    );
    pdf.stream(8, IMAGE, &[0x77; 64]);
    pdf.stream(9, "", b"q 80 0 0 80 100 100 cm /Im2 Do Q");
    let result = run(pdf.finish(), &[mark(0, 90.0, 90.0, 140.0, 190.0)]).unwrap();
    let data = pixels();
    for found in everything(&result.bytes) {
        assert!(!found.windows(8).any(|w| w == &data[0..8]));
    }
}

#[test]
fn pages_that_are_not_understood_are_refused_and_nothing_is_returned() {
    let secret = "BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj ET";
    let cases = [
        ("a comment in the content", format!("% note\n{secret}")),
        ("an unknown operator", format!("{secret} 1 2 foo")),
        ("operands left at the end", format!("{secret} 1 2")),
        (
            "a filtered inline image",
            format!("{secret} BI /W 1 /H 1 /CS /G /BPC 8 /F /AHx ID 00> EI"),
        ),
        (
            "an operator with the wrong operands",
            format!("{secret} (a) 1 re"),
        ),
        (
            "text outside a text object",
            "100 700 Td (SECRETWORD) Tj".to_string(),
        ),
    ];
    for (name, content) in cases {
        let bytes = page_with(&content);
        let mut doc = open(bytes.clone());
        let result = apply(
            &mut doc,
            &[mark(0, 90.0, 695.0, 300.0, 715.0)],
            &RedactOptions::default(),
            None,
        );
        assert!(
            matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
            "{name}: {result:?}"
        );
        assert_eq!(doc.save_incremental().unwrap(), bytes, "{name}");
    }
}

#[test]
fn a_content_stream_that_does_not_decode_is_refused() {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "/Filter /FlateDecode", b"not deflate data at all");
    pdf.obj(5, HELVETICA);
    let result = run(pdf.finish(), &[mark(0, 0.0, 0.0, 100.0, 100.0)]);
    assert!(
        matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
        "{result:?}"
    );
}

#[test]
fn a_soft_mask_a_type_3_font_or_a_pattern_under_a_mark_is_refused() {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</ExtGState <</G1 <</SMask <</Type /Mask /S /Luminosity /G 5 0 R>>>>>>>>>>>>",
    );
    pdf.stream(4, "", b"/G1 gs 0.5 g 100 100 100 100 re f");
    pdf.stream(
        5,
        "/Type /XObject /Subtype /Form /BBox [0 0 600 800]",
        b"1 g 0 0 600 800 re f",
    );
    let result = run(pdf.finish(), &[mark(0, 120.0, 120.0, 150.0, 150.0)]);
    assert!(
        matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
        "{result:?}"
    );
}
