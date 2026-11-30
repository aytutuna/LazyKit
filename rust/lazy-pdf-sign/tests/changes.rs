mod common;

use common::{DAY, SIGNING, form, open, pki, plain, sign};
use lazy_pdf_annots::util;
use lazy_pdf_forms::Form;
use lazy_pdf_sign::sign::SignRequest;
use lazy_pdf_sign::types::{
    CertificationLevel, ChangeKind, Problem, SignatureKind, SignatureReport, Verdict, VerifyOptions,
};
use lazy_pdf_sign::verify::verify;
use lazy_pdf_syntax::{Object, Rect};

fn check(file: &[u8]) -> Vec<SignatureReport> {
    verify(file, &VerifyOptions::new(SIGNING + DAY)).unwrap()
}

fn signed_form(level: CertificationLevel) -> Vec<u8> {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.field_name = Some("Approval".into());
    request.certify = level;
    request.reason = Some("I approve".into());
    sign(form(), &request)
}

fn fill(file: &[u8], name: &str, value: &str) -> Vec<u8> {
    let mut doc = open(file.to_vec());
    let mut form = Form::read(&mut doc);
    form.set_value(&mut doc, name, Some(value)).unwrap();
    doc.save_incremental().unwrap()
}

fn annotate(file: &[u8]) -> Vec<u8> {
    let mut doc = open(file.to_vec());
    let pages = doc.pages();
    lazy_pdf_annots::writer::add_square(
        &mut doc,
        &pages[0],
        Rect::new(10.0, 10.0, 100.0, 100.0),
        None,
        None,
    )
    .unwrap();
    doc.save_incremental().unwrap()
}

fn edit(file: &[u8], number: u32, change: impl FnOnce(&mut lazy_pdf_syntax::Dict)) -> Vec<u8> {
    let mut doc = open(file.to_vec());
    assert!(util::edit(&mut doc, number, change));
    doc.save_incremental().unwrap()
}

fn only(reports: Vec<SignatureReport>) -> SignatureReport {
    assert_eq!(reports.len(), 1);
    reports.into_iter().next().unwrap()
}

#[test]
fn a_form_field_is_signed_in_place_and_the_signature_checks() {
    let signed = signed_form(CertificationLevel::None);
    let r = only(check(&signed));
    assert_eq!(r.verdict, Verdict::ValidButUntrusted);
    assert_eq!(r.field_name.as_deref(), Some("Approval"));
    assert_eq!(r.reason.as_deref(), Some("I approve"));
    assert_eq!(r.kind, SignatureKind::Approval);
    let mut doc = open(signed);
    let form = Form::read(&mut doc);
    assert!(form.find("Approval").unwrap().is_signed());
}

#[test]
fn filling_a_form_after_a_form_fill_certification_is_allowed_and_other_changes_are_not() {
    let signed = signed_form(CertificationLevel::FormFill);
    let r = only(check(&signed));
    assert_eq!(r.kind, SignatureKind::Certification);
    assert_eq!(r.certification, CertificationLevel::FormFill);

    let filled = fill(&signed, "city", "London");
    let r = only(check(&filled));
    assert_eq!(r.verdict, Verdict::ValidButUntrusted, "{:?}", r.changes);
    assert!(!r.changes.is_empty());
    assert!(
        r.changes
            .changes
            .iter()
            .all(|c| c.kind == ChangeKind::FormFill && c.allowed),
        "{:?}",
        r.changes
    );
    assert_eq!(r.changes.changes[0].field.as_deref(), Some("city"));
    assert!(!r.problems.contains(&Problem::ChangedAfterSigning));

    let annotated = annotate(&signed);
    let r = only(check(&annotated));
    assert_eq!(r.verdict, Verdict::ChangedAfterSigning);
    assert!(r.problems.contains(&Problem::ChangedAfterSigning));
    assert!(
        r.changes
            .changes
            .iter()
            .any(|c| c.kind == ChangeKind::Comment && !c.allowed)
    );
}

#[test]
fn a_certification_that_allows_comments_allows_them_and_one_that_allows_nothing_allows_nothing() {
    let r = only(check(&annotate(&signed_form(CertificationLevel::Annotate))));
    assert_eq!(r.verdict, Verdict::ValidButUntrusted, "{:?}", r.changes);
    assert!(r.changes.changes.iter().all(|c| c.allowed));

    let r = only(check(&fill(
        &signed_form(CertificationLevel::NoChanges),
        "city",
        "Paris",
    )));
    assert_eq!(r.verdict, Verdict::ChangedAfterSigning);
}

#[test]
fn an_approval_signature_lets_only_signatures_and_validation_data_follow() {
    let signed = signed_form(CertificationLevel::None);
    let r = only(check(&fill(&signed, "city", "Rome")));
    assert_eq!(r.verdict, Verdict::ChangedAfterSigning);
}

#[test]
fn a_changed_page_is_a_change_after_signing_whatever_the_level() {
    let signed = signed_form(CertificationLevel::Annotate);
    let changed = edit(&signed, 3, |d| d.insert("Rotate", Object::int(90)));
    let r = only(check(&changed));
    assert_eq!(r.verdict, Verdict::ChangedAfterSigning);
    assert!(
        r.changes
            .changes
            .iter()
            .any(|c| c.kind == ChangeKind::PageStructure && !c.allowed)
    );
}

#[test]
fn a_byte_changed_inside_the_signed_range_breaks_the_signature() {
    let mut signed = signed_form(CertificationLevel::None);
    let at = signed.windows(5).position(|w| w == b"(Ada)").unwrap();
    signed[at + 2] = b'x';
    let r = only(check(&signed));
    assert_eq!(r.verdict, Verdict::Broken);
    assert_eq!(r.problems, vec![Problem::DigestMismatch]);
}

#[test]
fn a_second_signature_leaves_the_first_valid() {
    let first = pki::self_signed("First", pki::rsa_key(3));
    let second = pki::self_signed("Second", pki::p256_key());
    let once = sign(
        plain(),
        &SignRequest::new(&first.certificate, &first.key, SIGNING),
    );
    let twice = sign(
        once.clone(),
        &SignRequest::new(&second.certificate, &second.key, SIGNING + 60),
    );
    assert!(twice.starts_with(&once));
    let reports = check(&twice);
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0].verdict, Verdict::ValidButUntrusted);
    assert!(!reports[0].covers_whole_file);
    assert!(
        reports[0]
            .changes
            .changes
            .iter()
            .any(|c| c.kind == ChangeKind::Signature && c.allowed),
        "{:?}",
        reports[0].changes
    );
    assert!(!reports[0].problems.contains(&Problem::ChangedAfterSigning));
    assert_eq!(reports[1].verdict, Verdict::ValidButUntrusted);
    assert!(reports[1].covers_whole_file);
    assert_eq!(reports[1].signer_name.as_deref(), Some("Second"));
    assert_eq!(reports[1].field_name.as_deref(), Some("Signature2"));
}
