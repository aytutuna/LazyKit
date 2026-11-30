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

fn options_for(root: &lazy_pdf_sign::cert::Certificate) -> VerifyOptions<'static> {
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = vec![root.clone()];
    options
}

#[test]
fn authorities_that_look_alike_cost_a_bounded_number_of_checks() {
    use lazy_pdf_sign::asn1;
    use lazy_pdf_sign::cert::name_of;
    use lazy_pdf_sign::trust::{self, Purpose};
    let ca_key = pki::rsa_key(0);
    let ca_name = name_of("Loop CA", None);
    let k = 12;
    let cas: Vec<_> = (0..k)
        .map(|i| {
            pki::raw_cert(
                &ca_name,
                &ca_key,
                "Loop CA",
                &ca_key.public_spki(),
                pki::authority_exts(),
                100 + i,
            )
        })
        .collect();
    let leaf_key = pki::rsa_key(2);
    let leaf = pki::raw_cert(
        &ca_name,
        &ca_key,
        "Leaf",
        &leaf_key.public_spki(),
        pki::leaf_exts(),
        7,
    );
    let _ = asn1::null();
    // No anchor at the end of the path: the search has to try everything the pool offers, and gives up.
    let mut fetched = std::collections::HashMap::new();
    let mut budget = trust::MAX_TOTAL_CHECKS;
    let started = std::time::Instant::now();
    let result = trust::evaluate(
        &leaf,
        &cas,
        SIGNING,
        &[],
        Purpose::Signing,
        None,
        &mut fetched,
        &mut budget,
    );
    assert!(!result.trusted);
    assert!(result.checks <= 1000, "{} checks", result.checks);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_critical_extension_nobody_reads_makes_a_signer_untrusted() {
    let root_key = pki::rsa_key(0);
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Probe Root"));
    let leaf_key = pki::rsa_key(2);
    let mut exts = pki::leaf_exts();
    exts.push(pki::ext(
        "1.2.3.4.5.6.7",
        true,
        &lazy_pdf_sign::asn1::null(),
    ));
    let leaf = pki::raw_cert(
        root.certificate.subject_der(),
        &root_key,
        "Leaf Crit",
        &leaf_key.public_spki(),
        exts,
        9,
    );
    let file = sign(
        common::plain(),
        &SignRequest::new(&leaf, &leaf_key, SIGNING),
    );
    let r = &verify(&file, &options_for(&root.certificate)).unwrap()[0];
    assert_eq!(r.verdict, Verdict::ValidButUntrusted);
    assert!(
        r.problems
            .contains(&lazy_pdf_sign::types::Problem::UntrustedSigner)
    );
}

#[test]
fn constraints_that_are_not_applied_fail_closed() {
    use lazy_pdf_sign::asn1;
    use lazy_pdf_sign::cert::name_of;
    let root_key = pki::rsa_key(0);
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Probe Root"));
    let ca_key = pki::rsa_key(1);
    let permitted = asn1::seq(&[&asn1::tlv(
        0xA0,
        &asn1::seq(&[&asn1::tlv(0xA4, &name_of("Only This Name", None))]),
    )]);
    let mut exts = pki::authority_exts();
    exts.push(pki::ext("2.5.29.30", true, &permitted));
    let ca = pki::raw_cert(
        root.certificate.subject_der(),
        &root_key,
        "Constrained CA",
        &ca_key.public_spki(),
        exts,
        10,
    );
    let mallory_key = pki::rsa_key(3);
    let mallory = pki::raw_cert(
        ca.subject_der(),
        &ca_key,
        "Mallory",
        &mallory_key.public_spki(),
        pki::leaf_exts(),
        11,
    );
    let chain = [ca];
    let mut request = SignRequest::new(&mallory, &mallory_key, SIGNING);
    request.chain = &chain;
    let file = sign(common::plain(), &request);
    let r = &verify(&file, &options_for(&root.certificate)).unwrap()[0];
    assert!(
        r.problems
            .contains(&lazy_pdf_sign::types::Problem::UntrustedSigner),
        "{:?}",
        r.problems
    );
}

#[test]
fn only_an_anchor_may_be_a_root_without_extensions() {
    use lazy_pdf_sign::cert::name_of;
    // X has the root's own name, as issuer and as subject, but another key and the root's signature: a cross-certificate with
    // no extensions, carried in the file's chain.
    let root_key = pki::rsa_key(0);
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Probe Root"));
    let x_key = pki::rsa_key(1);
    let x_name = name_of("Probe Root", None);
    let x = pki::raw_cert(
        &x_name,
        &root_key,
        "Probe Root",
        &x_key.public_spki(),
        vec![],
        20,
    );
    let leaf_key = pki::rsa_key(2);
    let leaf = pki::raw_cert(
        &x_name,
        &x_key,
        "Leaf",
        &leaf_key.public_spki(),
        pki::leaf_exts(),
        21,
    );
    let chain = [x];
    let mut request = SignRequest::new(&leaf, &leaf_key, SIGNING);
    request.chain = &chain;
    let file = sign(common::plain(), &request);
    let r = &verify(&file, &options_for(&root.certificate)).unwrap()[0];
    assert!(
        r.problems
            .contains(&lazy_pdf_sign::types::Problem::UntrustedSigner)
    );
}
