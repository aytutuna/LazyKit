// Hostile input: limits, loops and damaged content end in an error or in a file that holds nothing removed, and never
// in a panic.

mod common;

use std::time::Instant;

use common::pdf::TestPdf;
use common::redact::{HELVETICA, contains, letters, mark, page_with};
use common::writers::open;
use lazy_pdf_edit::redact::{RedactError, RedactOptions, apply};

fn run(bytes: Vec<u8>) -> Result<lazy_pdf_edit::redact::Redacted, RedactError> {
    let mut doc = open(bytes);
    apply(
        &mut doc,
        &[mark(0, 90.0, 695.0, 300.0, 715.0)],
        &RedactOptions::default(),
        None,
    )
}

// A page with text, a path, a picture and a form, written as the test says.
fn busy(content: &str, form: &str) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>> /XObject <</Fm1 6 0 R /Im1 7 0 R>>>>>>",
    );
    let bytes: Vec<u8> = content.chars().map(|c| c as u8).collect();
    pdf.stream(4, "", &bytes);
    pdf.obj(5, HELVETICA);
    pdf.stream(
        6,
        "/Type /XObject /Subtype /Form /BBox [0 0 600 800]",
        form.as_bytes(),
    );
    pdf.stream(
        7,
        "/Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &[7; 16],
    );
    pdf.finish()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn damaged_content_never_panics_and_never_leaves_the_words() {
    let base = "q 1 0 0 1 0 0 cm 0.5 g 100 690 200 30 re f BT /F1 12 Tf 100 700 Td [(SECRET) -20 (WORD)] TJ ET q 40 0 0 40 100 650 cm /Im1 Do Q /Fm1 Do 100 100 m 300 100 l S Q"
        .as_bytes()
        .to_vec();
    let form = "BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj ET";
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut refused, mut done) = (0, 0);
    for _ in 0..600 {
        let mut content = base.clone();
        for _ in 0..1 + rng.next() % 3 {
            let at = (rng.next() as usize) % content.len();
            match rng.next() % 3 {
                0 => content[at] = (rng.next() % 256) as u8,
                1 => {
                    content.remove(at);
                }
                _ => content.insert(at, b"()<>[]/% 0123456789 qQ"[(rng.next() % 22) as usize]),
            }
        }
        let text: String = content.iter().map(|&b| b as char).collect();
        let bytes = busy(&text, form);
        let mut doc = open(bytes.clone());
        match apply(
            &mut doc,
            &[mark(0, 90.0, 685.0, 320.0, 720.0)],
            &RedactOptions::default(),
            None,
        ) {
            Ok(result) => {
                done += 1;
                assert!(open_ok(&result.bytes));
                assert!(
                    !letters(&result.bytes, 0).iter().any(|c| {
                        let (x, y) = ((c.1.left + c.1.right) / 2.0, (c.1.bottom + c.1.top) / 2.0);
                        x > 90.0 && x < 320.0 && y > 685.0 && y < 720.0
                    }),
                    "{text}"
                );
            }
            Err(_) => refused += 1,
        }
        assert_eq!(doc.save_incremental().unwrap(), bytes);
    }
    assert!(done > 0 && refused > 0, "{done} done, {refused} refused");
}

fn open_ok(bytes: &[u8]) -> bool {
    lazy_pdf_syntax::Document::open(bytes.to_vec(), Box::new(lazy_pdf_fonts::StandardFilters))
        .is_ok()
}

#[test]
fn a_page_of_more_operations_than_the_limit_is_refused() {
    let content = "q Q ".repeat(600_000);
    let started = Instant::now();
    let result = run(page_with(&content));
    assert!(
        matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
        "{result:?}"
    );
    assert!(started.elapsed().as_secs() < 30);
}

#[test]
fn forms_that_nest_too_deep_or_reach_themselves_are_refused() {
    // A chain of 25 forms, each painting the next.
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Fm 10 0 R>> /Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", b"BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj ET /Fm Do");
    pdf.obj(5, HELVETICA);
    for i in 0..25u32 {
        let next = if i == 24 { 10 } else { 11 + i };
        pdf.stream(
            10 + i,
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources <</XObject <</Fm {next} 0 R>>>>"),
            b"/Fm Do",
        );
    }
    let result = run(pdf.finish());
    assert!(
        matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
        "{result:?}"
    );
}

#[test]
fn a_picture_with_enormous_dimensions_goes_whole() {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Im1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", b"q 100 0 0 100 100 650 cm /Im1 Do Q");
    pdf.stream(
        5,
        "/Type /XObject /Subtype /Image /Width 100000 /Height 100000 /ColorSpace /DeviceGray /BitsPerComponent 8",
        b"SECRETPIXELS",
    );
    let result = run(pdf.finish()).unwrap();
    assert_eq!(result.report.pages[0].whole_images, 1);
    assert!(!contains(&result.bytes, "SECRETPIXELS"));
}

#[test]
fn thousands_of_marks_on_one_page_finish_in_reasonable_time() {
    let mut doc = open(page_with(
        "BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj 0 -14 Td (KEEPWORD) Tj ET",
    ));
    let marks: Vec<_> = (0..3000)
        .map(|i| {
            mark(
                0,
                f64::from(i % 50) * 10.0,
                695.0,
                f64::from(i % 50) * 10.0 + 60.0,
                715.0,
            )
        })
        .collect();
    let started = Instant::now();
    let result = apply(&mut doc, &marks, &RedactOptions::default(), None).unwrap();
    assert!(started.elapsed().as_secs() < 60);
    assert!(!contains(&result.bytes, "SECRETWORD"));
}
