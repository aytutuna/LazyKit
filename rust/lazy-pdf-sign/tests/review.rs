//! Attacks found in review: each test fails without the fix it names.

mod common;

use common::pdf::TestPdf;
use common::{DAY, SIGNING, open, pki, sign};
use lazy_pdf_sign::sign::SignRequest;
use lazy_pdf_sign::types::{CertificationLevel, SignatureKind, Verdict, VerifyOptions};
use lazy_pdf_sign::verify::verify;
use lazy_pdf_syntax::Rect;

// A document an attacker prepares: a /Perms /DocMDP that points at a plain dictionary, no signature at all.
fn prepared() -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /Perms <</DocMDP 4 0 R>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.obj(
        4,
        "<</Type /Sig /Reference [<</TransformMethod /DocMDP /TransformParams <</P 3>>>>]>>",
    );
    pdf.finish()
}

#[test]
fn a_certification_nobody_signed_does_not_widen_an_approval_signature() {
    let id = pki::self_signed("Victim", pki::rsa_key(1));
    let signed = sign(
        prepared(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    );
    let mut doc = open(signed.clone());
    let pages = doc.pages();
    lazy_pdf_annots::writer::add_square(
        &mut doc,
        &pages[0],
        Rect::new(0.0, 0.0, 600.0, 800.0),
        None,
        None,
    )
    .unwrap();
    let annotated = doc.save_incremental().unwrap();
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = vec![id.certificate.clone()];
    let r = &verify(&annotated, &options).unwrap()[0];
    assert_eq!(r.kind, SignatureKind::Approval);
    assert_eq!(r.certification, CertificationLevel::None);
    assert_eq!(r.verdict, Verdict::ChangedAfterSigning);
}

#[test]
fn a_file_with_a_made_up_certification_is_not_closed_to_signing() {
    // /DocMDP level 1 would forbid every later signature; with no real signature behind it nothing is closed.
    let mut pdf = TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /Perms <</DocMDP 4 0 R>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.obj(
        4,
        "<</Type /Sig /Reference [<</TransformMethod /DocMDP /TransformParams <</P 1>>>>]>>",
    );
    let mut doc = open(pdf.finish());
    assert!(!lazy_pdf_sign::perms::is_closed_by_certification(&mut doc));
}
