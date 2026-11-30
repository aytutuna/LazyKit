mod common;

use common::{DAY, SIGNING, form, open, opener, pki, plain, sign};
use lazy_pdf_forms::Form;
use lazy_pdf_sign::error::SignError;
use lazy_pdf_sign::perms;
use lazy_pdf_sign::sign::{Opener, SignRequest, SignatureLook};
use lazy_pdf_sign::types::{
    CertificationLevel, ChangeKind, FieldLock, FieldLockAction, SignatureReport, Verdict,
    VerifyOptions,
};
use lazy_pdf_sign::verify::verify;
use lazy_pdf_syntax::{Object, Rect};

fn check(file: &[u8]) -> Vec<SignatureReport> {
    verify(file, &VerifyOptions::new(SIGNING + DAY)).unwrap()
}

fn try_sign(pdf: Vec<u8>, request: &SignRequest<'_>) -> Result<Vec<u8>, SignError> {
    let mut doc = open(pdf);
    let open_again = opener();
    let opener: Opener<'_> = &open_again;
    lazy_pdf_sign::sign::sign(&mut doc, request, opener)
}

#[test]
fn a_new_visible_field_gets_a_widget_an_appearance_and_a_place_in_the_form() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.rect = Some(Rect::new(100.0, 100.0, 300.0, 160.0));
    request.reason = Some("Checked".into());
    request.location = Some("Kingston".into());
    request.look = Some(SignatureLook {
        text: None,
        font_family: None,
    });
    let signed = sign(plain(), &request);

    let mut doc = open(signed.clone());
    let form = Form::read(&mut doc);
    let field = form
        .find("Signature1")
        .expect("the new field is in the form");
    assert!(field.is_signed());
    let widget = &field.widgets[0];
    assert_eq!(widget.page_index, 0);
    assert_eq!((widget.rect.left, widget.rect.top), (100.0, 160.0));
    let ap = field.dict.get("AP").expect("an appearance");
    let Object::Dict(ap) = ap else {
        panic!("{ap:?}")
    };
    let Some(Object::Ref(normal)) = ap.get("N") else {
        panic!("{ap:?}")
    };
    let Some(Object::Stream(stream)) = doc.get(normal.number).as_deref().cloned() else {
        panic!("not a stream")
    };
    let text = String::from_utf8_lossy(&doc.stream_data(&stream).unwrap()).into_owned();
    assert!(text.contains("BT"), "{text}");
    let catalog = doc.catalog().unwrap();
    let Some(Object::Dict(acro)) = catalog.as_dict().and_then(|c| c.get("AcroForm")).cloned()
    else {
        panic!("no form")
    };
    assert_eq!(
        acro.get("SigFlags")
            .and_then(|n| n.as_number())
            .and_then(|n| n.integer()),
        Some(3)
    );

    let r = &check(&signed)[0];
    assert_eq!(r.verdict, Verdict::ValidButUntrusted);
    assert_eq!(r.location.as_deref(), Some("Kingston"));
}

#[test]
fn a_signed_field_cannot_be_signed_again_and_another_signature_may_follow_an_approval() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.field_name = Some("Approval".into());
    let once = sign(form(), &request);
    assert_eq!(
        try_sign(once.clone(), &request).err(),
        Some(SignError::FieldTaken)
    );
    let mut next = SignRequest::new(&id.certificate, &id.key, SIGNING + 60);
    next.field_name = Some("Countersign".into());
    let twice = sign(once, &next);
    assert_eq!(check(&twice).len(), 2);
}

#[test]
fn only_the_first_signature_certifies_and_a_certification_that_allows_nothing_closes_the_file() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut first = SignRequest::new(&id.certificate, &id.key, SIGNING);
    first.certify = CertificationLevel::NoChanges;
    let certified = sign(plain(), &first);
    let next = SignRequest::new(&id.certificate, &id.key, SIGNING + 60);
    assert_eq!(
        try_sign(certified, &next).err(),
        Some(SignError::CertifiedClosed)
    );

    let approved = sign(
        plain(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    );
    let mut late = SignRequest::new(&id.certificate, &id.key, SIGNING + 60);
    late.certify = CertificationLevel::FormFill;
    assert_eq!(
        try_sign(approved, &late).err(),
        Some(SignError::NotCertifiable)
    );
}

#[test]
fn a_lock_on_a_field_stops_filling_it_and_leaves_the_others() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.field_name = Some("Approval".into());
    request.certify = CertificationLevel::FormFill;
    request.lock = Some(FieldLock {
        action: FieldLockAction::Include,
        fields: vec!["name".into()],
    });
    let signed = sign(form(), &request);

    let mut doc = open(signed.clone());
    assert!(perms::is_field_locked(&mut doc, "name"));
    assert!(!perms::is_field_locked(&mut doc, "city"));
    assert_eq!(perms::field_locks(&mut doc).len(), 1);

    let fill = |name: &str| {
        let mut doc = open(signed.clone());
        let mut form = Form::read(&mut doc);
        form.set_value(&mut doc, name, Some("changed")).unwrap();
        doc.save_incremental().unwrap()
    };
    let ok = &check(&fill("city"))[0];
    assert_eq!(ok.verdict, Verdict::ValidButUntrusted, "{:?}", ok.changes);
    let locked = &check(&fill("name"))[0];
    assert_eq!(locked.verdict, Verdict::ChangedAfterSigning);
    assert!(
        locked
            .changes
            .changes
            .iter()
            .any(|c| c.kind == ChangeKind::FormFill
                && !c.allowed
                && c.field.as_deref() == Some("name"))
    );

    // And a later signature of a locked field is refused.
    let mut other = SignRequest::new(&id.certificate, &id.key, SIGNING + 60);
    other.field_name = Some("name".into());
    assert!(try_sign(signed, &other).is_err());
}

#[test]
fn an_exclude_lock_covers_every_field_but_the_listed_ones() {
    let lock = FieldLock {
        action: FieldLockAction::Exclude,
        fields: vec!["city".into()],
    };
    assert!(lock.covers("name"));
    assert!(!lock.covers("city"));
    let all = FieldLock {
        action: FieldLockAction::All,
        fields: vec![],
    };
    assert!(all.covers("anything"));
}

fn seeded(sv: &str) -> Vec<u8> {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /AcroForm 5 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Annots [4 0 R]>>");
    pdf.obj(4, &format!("<</Type /Annot /Subtype /Widget /FT /Sig /T (Approval) /Rect [50 500 250 560] /P 3 0 R /F 132 /SV {sv}>>"));
    pdf.obj(5, "<</Fields [4 0 R]>>");
    pdf.finish()
}

#[test]
fn seed_values_decide_the_reason_the_digest_and_the_certification() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.field_name = Some("Approval".into());

    let reasons = seeded("<</Ff 8 /Reasons [(I approve) (I wrote it)]>>");
    let signed = try_sign(reasons.clone(), &request).unwrap();
    assert_eq!(check(&signed)[0].reason.as_deref(), Some("I approve"));
    request.reason = Some("Because".into());
    assert_eq!(
        try_sign(reasons, &request).err(),
        Some(SignError::SeedReason)
    );
    request.reason = None;

    let digest = seeded("<</Ff 64 /DigestMethod [/SHA512]>>");
    let signed = try_sign(digest, &request).unwrap();
    assert_eq!(check(&signed)[0].verdict, Verdict::ValidButUntrusted);

    let mdp = seeded("<</MDP <</P 2>>>>");
    // A hidden entry in the field does not make the signature certify the file unless the caller agrees.
    assert_eq!(
        try_sign(mdp.clone(), &request).err(),
        Some(SignError::SeedCertifies(2))
    );
    request.accept_seed_certification = true;
    let signed = try_sign(mdp, &request).unwrap();
    request.accept_seed_certification = false;
    assert_eq!(
        check(&signed)[0].certification,
        CertificationLevel::FormFill
    );

    let format = seeded("<</Ff 2 /SubFilter [/adbe.pkcs7.detached]>>");
    let signed = try_sign(format, &request).unwrap();
    assert_eq!(check(&signed)[0].sub_filter, "adbe.pkcs7.detached");

    let other = pki::self_signed("Someone Else", pki::rsa_key(2));
    let by_subject = seeded("<</Cert <</Ff 1 /Subject [<00>]>>>>");
    let mut wrong = SignRequest::new(&other.certificate, &other.key, SIGNING);
    wrong.field_name = Some("Approval".into());
    assert_eq!(
        try_sign(by_subject, &wrong).err(),
        Some(SignError::SeedCertificate)
    );
}

#[test]
fn a_page_that_does_not_exist_and_a_font_that_cannot_draw_are_refused() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.page_index = 4;
    assert_eq!(try_sign(plain(), &request).err(), Some(SignError::NoPage));

    let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    request.rect = Some(Rect::new(10.0, 10.0, 200.0, 80.0));
    request.look = Some(SignatureLook {
        text: Some("\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}".into()),
        font_family: None,
    });
    assert_eq!(try_sign(plain(), &request).err(), Some(SignError::NoFont));
}
