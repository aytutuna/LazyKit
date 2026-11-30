// Shared by the redaction tests: small files with text on them, the bytes of every stream decoded, and a search that
// looks in the places a leftover could be.

use lazy_pdf_edit::redact::RedactMark;
use lazy_pdf_syntax::{Document, Object, Rect};
use lazy_pdf_text::{TextPage, TextPageOptions};

use super::pdf::TestPdf;
use super::writers::open;

pub const HELVETICA: &str =
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>";

/// One page, Helvetica as /F1, the content as given.
pub fn page_with(content: &str) -> Vec<u8> {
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
    let bytes: Vec<u8> = content.chars().map(|c| c as u8).collect();
    pdf.stream(4, "", &bytes);
    pdf.obj(5, HELVETICA);
    pdf.finish()
}

pub fn mark(page: usize, left: f64, bottom: f64, right: f64, top: f64) -> RedactMark {
    RedactMark::from_rect(page, Rect::new(left, bottom, right, top), None, None)
}

/// Every place the bytes of an object could be read from: the file as it is, each object written out, and each stream
/// decoded as well as stored. Object streams are covered because the document is opened and every object read.
pub fn everything(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut found: Vec<Vec<u8>> = vec![bytes.to_vec()];
    let mut doc = open(bytes.to_vec());
    for number in doc.object_numbers() {
        let Some(object) = doc.get(number) else {
            continue;
        };
        let mut written = Vec::new();
        object.write_to(&mut written);
        found.push(written);
        if let Object::Stream(s) = &*object {
            found.push(doc.raw_data(s));
            if let Ok(data) = doc.stream_data(s) {
                found.push(data);
            }
        }
    }
    found
}

/// The text a needle is made of, as Latin-1, UTF-8 and UTF-16 in both orders.
pub fn forms(text: &str) -> Vec<Vec<u8>> {
    vec![
        text.chars().map(|c| c as u8).collect(),
        text.as_bytes().to_vec(),
        text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
    ]
}

pub fn contains(bytes: &[u8], needle: &str) -> bool {
    let forms = forms(needle);
    everything(bytes).iter().any(|data| {
        forms
            .iter()
            .any(|f| data.windows(f.len()).any(|w| w == f.as_slice()))
    })
}

/// The text of page `index` and the box of each word, by the text layer.
pub fn words(bytes: &[u8], index: usize) -> Vec<(String, Rect)> {
    let mut doc = open(bytes.to_vec());
    let page = doc.pages()[index].clone();
    let text = TextPage::create(&mut doc, &page, &TextPageOptions::default());
    text.words
        .iter()
        .map(|w| (w.text.clone(), w.bounds))
        .collect()
}

pub fn document(bytes: &[u8]) -> Document {
    open(bytes.to_vec())
}

/// Each character of page `index` and its box.
pub fn letters(bytes: &[u8], index: usize) -> Vec<(String, Rect)> {
    let mut doc = open(bytes.to_vec());
    let page = doc.pages()[index].clone();
    let text = TextPage::create(&mut doc, &page, &TextPageOptions::default());
    text.chars
        .iter()
        .map(|c| (c.text.clone(), c.quad.bounds()))
        .collect()
}
