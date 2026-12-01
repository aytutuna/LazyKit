#![allow(dead_code)]

pub mod forge;
pub mod pdf;
pub mod pki;
pub mod services;

use std::path::PathBuf;

use lazy_pdf_sign::sign::{Opener, SignRequest};
use lazy_pdf_syntax::Document;

/// The bytes of a file in testdata/pdf, after checking its hash against that directory's SHA256SUMS.
pub fn golden_bytes(path: &str) -> Vec<u8> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf");
    let bytes = std::fs::read(dir.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    let sums = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    let line = sums
        .lines()
        .find(|l| l.ends_with(&format!("*{path}")))
        .unwrap_or_else(|| panic!("{path} is not in SHA256SUMS"));
    let want = line.split_whitespace().next().unwrap();
    let got: String = lazy_pdf_sign::alg::Hash::Sha256
        .digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(got, want, "{path} is not what SHA256SUMS lists");
    bytes
}

/// A one-page file with a text field and a second field, the kind of form a signer meets.
pub fn plain() -> Vec<u8> {
    let mut pdf = pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.finish()
}

/// A form with two text fields and a signature field, on one page.
pub fn form() -> Vec<u8> {
    let mut pdf = pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /AcroForm 6 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 7 0 R]>>",
    );
    pdf.obj(4, "<</Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [50 700 250 720] /P 3 0 R /V (Ada) /F 4>>");
    pdf.obj(
        5,
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (city) /Rect [50 650 250 670] /P 3 0 R /F 4>>",
    );
    pdf.obj(
        6,
        "<</Fields [4 0 R 5 0 R 7 0 R] /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 8 0 R>>>>>>",
    );
    pdf.obj(8, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
    pdf.obj(7, "<</Type /Annot /Subtype /Widget /FT /Sig /T (Approval) /Rect [50 500 250 560] /P 3 0 R /F 132>>");
    pdf.finish()
}

pub fn open(bytes: Vec<u8>) -> Document {
    Document::open(bytes, Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

pub fn opener() -> impl Fn(Vec<u8>) -> Result<Document, lazy_pdf_syntax::ReadError> {
    |bytes| Document::open(bytes, Box::new(lazy_pdf_fonts::StandardFilters))
}

/// Signs a file once with the request's settings.
pub fn sign(pdf: Vec<u8>, request: &SignRequest<'_>) -> Vec<u8> {
    let mut doc = open(pdf);
    let open_again = opener();
    let opener: Opener<'_> = &open_again;
    lazy_pdf_sign::sign::sign(&mut doc, request, opener).unwrap()
}

/// 2026-03-04 10:00 UTC, the clock the signing tests use.
pub const SIGNING: i64 = 1_772_618_400;
pub const DAY: i64 = 86_400;
