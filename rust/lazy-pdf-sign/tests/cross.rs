//! Files signed by the C# engine check here as they check there, and the files this engine signs check there as they
//! check here. testdata/pdf/signatures/cross holds the files and expected.txt, which the C# engine wrote
//! (tools/sigcross, run over the same directory by tools/regen-cross.sh); the files marked rs- and the changed copies are made
//! here when LAZY_SIGN_WRITE_CROSS names a directory.

mod common;

use std::path::PathBuf;
use std::rc::Rc;

use common::services::{Authority, Network, ocsp_response};
use common::{DAY, SIGNING, form, open, pki, plain, sign};
use lazy_pdf_forms::Form;
use lazy_pdf_sign::alg::Hash;
use lazy_pdf_sign::cert::Certificate;
use lazy_pdf_sign::keys::{CertificateRequest, Identity, NewKey, make_identity};
use lazy_pdf_sign::sign::{SignRequest, SignatureLook};
use lazy_pdf_sign::types::{
    CertificationLevel, FieldLock, FieldLockAction, PadesLevel, SignatureFormat, SignatureReport,
    TimestampSettings, VerifyOptions,
};
use lazy_pdf_sign::verify::verify;
use lazy_pdf_syntax::{Object, Rect};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf/signatures/cross")
}

fn summary(file: &str, label: &str, reports: &[SignatureReport]) -> String {
    let mut out = format!("{file} {label} count={}\n", reports.len());
    for r in reports {
        let mut changes: Vec<String> = r
            .changes
            .changes
            .iter()
            .map(|c| {
                format!(
                    "{:?}:{}",
                    c.kind,
                    if c.allowed { "allowed" } else { "denied" }
                )
            })
            .collect();
        changes.sort();
        changes.dedup();
        let mut problems: Vec<String> = r.problems.iter().map(|p| format!("{p:?}")).collect();
        problems.sort();
        problems.dedup();
        out.push_str(&format!(
            "  #{} kind={:?} sub={} verdict={:?} problems=[{}] level={:?} cert={} whole={} field={} name={} reason={} changes=[{}]\n",
            r.index,
            r.kind,
            r.sub_filter,
            r.verdict,
            problems.join(","),
            r.level,
            r.certification as i32,
            if r.covers_whole_file { "True" } else { "False" },
            r.field_name.clone().unwrap_or_default(),
            r.signer_name.clone().unwrap_or_default(),
            r.reason.clone().unwrap_or_default(),
            changes.join(",")
        ));
    }
    out
}

fn summaries(dir: &std::path::Path) -> String {
    let anchors: Vec<Certificate> = {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with("-anchor.der"))
            .collect();
        names.sort();
        names
            .iter()
            .map(|n| Certificate::from_der(&std::fs::read(dir.join(n)).unwrap()).unwrap())
            .collect()
    };
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".pdf"))
        .collect();
    names.sort();
    let mut out = String::new();
    for name in names {
        let bytes = std::fs::read(dir.join(&name)).unwrap();
        for (label, list) in [("untrusted", Vec::new()), ("trusted", anchors.clone())] {
            let mut options = VerifyOptions::new(SIGNING + DAY);
            options.trust_anchors = list;
            match verify(&bytes, &options) {
                Ok(reports) => out.push_str(&summary(&name, label, &reports)),
                Err(_) => out.push_str(&format!("{name} {label} error\n")),
            }
        }
    }
    out
}

#[test]
fn every_file_checks_as_the_csharp_engine_checks_it() {
    let expected = std::fs::read_to_string(dir().join("expected.txt"))
        .unwrap()
        .replace("\r\n", "\n");
    let got = summaries(&dir());
    let (mut want_lines, mut got_lines): (Vec<&str>, Vec<&str>) =
        (expected.lines().collect(), got.lines().collect());
    // Report the first difference, with its file, rather than the whole text.
    let mut file = String::new();
    while !want_lines.is_empty() || !got_lines.is_empty() {
        let (w, g) = (want_lines.first().copied(), got_lines.first().copied());
        if let Some(l) = w.filter(|l| !l.starts_with(' ')) {
            file = l.to_string();
        }
        assert_eq!(g, w, "after {file}");
        want_lines.remove(0);
        got_lines.remove(0);
    }
}

fn request(id: &Identity) -> SignRequest<'_> {
    SignRequest::new(&id.certificate, &id.key, SIGNING)
}

fn rsa_identity() -> Identity {
    Identity::from_pkcs12(
        &common::golden_bytes("signatures/swift-export.pfx"),
        "pass word",
    )
    .unwrap()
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

fn rotate(file: &[u8]) -> Vec<u8> {
    let mut doc = open(file.to_vec());
    let page = doc.pages()[0].reference.number;
    lazy_pdf_annots::util::edit(&mut doc, page, |d| d.insert("Rotate", Object::int(90)));
    doc.save_incremental().unwrap()
}

fn add_info(file: &[u8], entries: &[(&str, &str)]) -> Vec<u8> {
    let mut doc = open(file.to_vec());
    let mut info = lazy_pdf_syntax::Dict::new();
    for (k, v) in entries {
        info.insert(
            k,
            Object::String(lazy_pdf_syntax::PdfString {
                bytes: v.as_bytes().to_vec(),
                hex: false,
            }),
        );
    }
    let reference = doc.add(Object::Dict(info)).unwrap();
    doc.trailer_mut().insert("Info", Object::Ref(reference));
    doc.save_incremental().unwrap()
}

fn drop_first_annotation(file: &[u8]) -> Vec<u8> {
    let mut doc = open(file.to_vec());
    let page = doc.pages()[0].reference.number;
    lazy_pdf_annots::util::edit(&mut doc, page, |d| {
        if let Some(Object::Array(items)) = d.get("Annots").cloned() {
            d.insert("Annots", Object::Array(items[1..].to_vec()));
        }
    });
    doc.save_incremental().unwrap()
}

fn add_contents(file: &[u8]) -> Vec<u8> {
    let mut doc = open(file.to_vec());
    let page = doc.pages()[0].reference.number;
    let stream = lazy_pdf_syntax::Stream::in_memory(
        lazy_pdf_syntax::Dict::new(),
        b"q 0 0 10 10 re f Q".to_vec(),
    );
    let reference = doc.add(Object::Stream(stream)).unwrap();
    lazy_pdf_annots::util::edit(&mut doc, page, |d| {
        d.insert("Contents", Object::Ref(reference))
    });
    doc.save_incremental().unwrap()
}

/// Writes the files this engine makes into the directory: not part of the tests, run to make the vectors again.
#[test]
fn write_the_vectors_when_asked() {
    let Some(target) = std::env::var_os("LAZY_SIGN_WRITE_CROSS") else {
        return;
    };
    let out = PathBuf::from(target);
    std::fs::create_dir_all(&out).unwrap();
    let save = |name: &str, bytes: &[u8]| std::fs::write(out.join(name), bytes).unwrap();
    save("base-plain.pdf.txt", &plain());
    save("base-form.pdf.txt", &form());

    let rsa = rsa_identity();
    let ec = make_identity(&CertificateRequest {
        name: "Grace Hopper",
        email: None,
        not_before: SIGNING - 30 * DAY,
        years: 10,
        key: NewKey::P256,
        encipher: false,
    })
    .unwrap();
    save("rs-ec-anchor.der", &ec.certificate.der);

    let plain_pdf = plain();
    let form_pdf = form();
    save(
        "rs-rsa-cades-sha256.pdf",
        &sign(plain_pdf.clone(), &request(&rsa)),
    );
    let mut r = request(&rsa);
    r.format = SignatureFormat::Pkcs7Detached;
    r.hash = Hash::Sha384;
    save("rs-rsa-pkcs7-sha384.pdf", &sign(plain_pdf.clone(), &r));
    let mut r = request(&rsa);
    r.hash = Hash::Sha512;
    save("rs-rsa-cades-sha512.pdf", &sign(plain_pdf.clone(), &r));
    let pss_key =
        lazy_pdf_sign::alg::PrivateKey::from_der(&common::golden_bytes("signatures/id-key.pkcs1"))
            .unwrap()
            .with_scheme(lazy_pdf_sign::alg::RsaScheme::Pss);
    save(
        "rs-rsa-pss-cades-sha256.pdf",
        &sign(
            plain_pdf.clone(),
            &SignRequest::new(&rsa.certificate, &pss_key, SIGNING),
        ),
    );
    save(
        "rs-ec-cades-sha256.pdf",
        &sign(plain_pdf.clone(), &request(&ec)),
    );
    let mut r = request(&ec);
    r.format = SignatureFormat::Pkcs7Detached;
    r.hash = Hash::Sha512;
    save("rs-ec-pkcs7-sha512.pdf", &sign(plain_pdf.clone(), &r));
    let mut r = request(&rsa);
    r.rect = Some(Rect::new(100.0, 100.0, 300.0, 160.0));
    r.reason = Some("Checked".into());
    r.location = Some("Kingston".into());
    r.look = Some(SignatureLook::default());
    save("rs-visible.pdf", &sign(plain_pdf.clone(), &r));
    let mut r = request(&rsa);
    r.field_name = Some("Approval".into());
    r.reason = Some("I approve".into());
    save("rs-form-field.pdf", &sign(form_pdf.clone(), &r));
    for (name, level) in [
        ("formfill", CertificationLevel::FormFill),
        ("annotate", CertificationLevel::Annotate),
        ("nochanges", CertificationLevel::NoChanges),
    ] {
        let mut r = request(&rsa);
        r.field_name = Some("Approval".into());
        r.certify = level;
        save(
            &format!("rs-form-certified-{name}.pdf"),
            &sign(form_pdf.clone(), &r),
        );
    }
    let mut r = request(&rsa);
    r.field_name = Some("Approval".into());
    r.certify = CertificationLevel::FormFill;
    r.lock = Some(FieldLock {
        action: FieldLockAction::Include,
        fields: vec!["name".into()],
    });
    save("rs-form-lock-include-name.pdf", &sign(form_pdf.clone(), &r));
    let once = sign(plain_pdf.clone(), &request(&rsa));
    save(
        "rs-two-signatures.pdf",
        &sign(
            once,
            &SignRequest::new(&ec.certificate, &ec.key, SIGNING + 60),
        ),
    );

    // A chain, a time stamp and validation data, with the root as an anchor.
    let pki = pki::chain();
    save("rs-pki-anchor.der", &pki.root.certificate.der);
    let authority = Rc::new(Authority::under(&pki.root, SIGNING + 5));
    let intermediate = common::pki::issue(
        Some(&pki.root),
        common::pki::rsa_key(1),
        &common::pki::Spec {
            serial: 2,
            ocsp: Some("http://ocsp.test/root"),
            ..common::pki::Spec::authority("Test Intermediate")
        },
    );
    let leaf = common::pki::issue(
        Some(&intermediate),
        common::pki::rsa_key(2),
        &common::pki::Spec {
            ocsp: Some("http://ocsp.test/inter"),
            ..common::pki::Spec::leaf("Ada Lovelace")
        },
    );
    let inter_ocsp = ocsp_response(
        &intermediate.certificate,
        &pki.root,
        None,
        SIGNING + 10,
        SIGNING + 10,
        Some(SIGNING + 7 * DAY),
    );
    let leaf_ocsp = ocsp_response(
        &leaf.certificate,
        &intermediate,
        None,
        SIGNING + 10,
        SIGNING + 10,
        Some(SIGNING + 7 * DAY),
    );
    let net = Network::default()
        .on_post("http://tsa.test/ts", move |b| Some(authority.respond(b)))
        .on_post("http://ocsp.test/root", move |_| Some(inter_ocsp.clone()))
        .on_post("http://ocsp.test/inter", move |_| Some(leaf_ocsp.clone()));
    for (name, level) in [
        ("t", PadesLevel::T),
        ("lt", PadesLevel::LT),
        ("lta", PadesLevel::LTA),
    ] {
        let mut r = SignRequest::new(&leaf.certificate, &leaf.key, SIGNING);
        r.chain = std::slice::from_ref(&intermediate.certificate);
        r.timestamp = Some(TimestampSettings {
            transport: &net,
            url: "http://tsa.test/ts".into(),
            hash: Hash::Sha256,
        });
        r.level = level;
        r.anchors = std::slice::from_ref(&pki.root.certificate);
        save(&format!("rs-pki-{name}.pdf"), &sign(plain_pdf.clone(), &r));
    }
}

/// The changed copies of the signed files, made after the C# files exist (they are read from the directory).
#[test]
fn write_the_changed_copies_when_asked() {
    let Some(target) = std::env::var_os("LAZY_SIGN_WRITE_CROSS") else {
        return;
    };
    let out = PathBuf::from(target);
    let read =
        |name: &str| std::fs::read(out.join(name)).unwrap_or_else(|_| panic!("{name} first"));
    let save = |name: &str, bytes: &[u8]| std::fs::write(out.join(name), bytes).unwrap();
    for prefix in ["cs", "rs"] {
        let formfill = read(&format!("{prefix}-form-certified-formfill.pdf"));
        save(
            &format!("{prefix}-formfill-then-fill-city.pdf"),
            &fill(&formfill, "city", "London"),
        );
        save(
            &format!("{prefix}-formfill-then-fill-name.pdf"),
            &fill(&formfill, "name", "Grace"),
        );
        save(
            &format!("{prefix}-formfill-then-annotate.pdf"),
            &annotate(&formfill),
        );
        save(
            &format!("{prefix}-formfill-then-rotate.pdf"),
            &rotate(&formfill),
        );
        save(
            &format!("{prefix}-formfill-then-info.pdf"),
            &add_info(&formfill, &[("Title", "Changed")]),
        );
        save(
            &format!("{prefix}-formfill-then-info-dates.pdf"),
            &add_info(
                &formfill,
                &[("ModDate", "D:20260305000000Z"), ("Producer", "Other")],
            ),
        );
        save(
            &format!("{prefix}-formfill-then-drop-annotation.pdf"),
            &drop_first_annotation(&formfill),
        );
        save(
            &format!("{prefix}-formfill-then-contents.pdf"),
            &add_contents(&formfill),
        );
        let rsa_id = rsa_identity();
        save(
            &format!("{prefix}-formfill-then-sign.pdf"),
            &sign(
                formfill.clone(),
                &SignRequest::new(&rsa_id.certificate, &rsa_id.key, SIGNING + 600),
            ),
        );
        let annotate_level = read(&format!("{prefix}-form-certified-annotate.pdf"));
        save(
            &format!("{prefix}-annotate-then-annotate.pdf"),
            &annotate(&annotate_level),
        );
        save(
            &format!("{prefix}-annotate-then-fill-city.pdf"),
            &fill(&annotate_level, "city", "Rome"),
        );
        let none = read(&format!("{prefix}-form-certified-nochanges.pdf"));
        save(
            &format!("{prefix}-nochanges-then-info-dates.pdf"),
            &add_info(&none, &[("ModDate", "D:20260305000000Z")]),
        );
        save(
            &format!("{prefix}-nochanges-then-info.pdf"),
            &add_info(&none, &[("Title", "Changed")]),
        );
        save(
            &format!("{prefix}-nochanges-then-fill-city.pdf"),
            &fill(&none, "city", "Rome"),
        );
        let lock = read(&format!("{prefix}-form-lock-include-name.pdf"));
        save(
            &format!("{prefix}-lock-then-fill-city.pdf"),
            &fill(&lock, "city", "Oslo"),
        );
        save(
            &format!("{prefix}-lock-then-fill-name.pdf"),
            &fill(&lock, "name", "Oslo"),
        );
        let field = read(&format!("{prefix}-form-field.pdf"));
        save(
            &format!("{prefix}-approval-then-info-dates.pdf"),
            &add_info(
                &field,
                &[("ModDate", "D:20260305000000Z"), ("Producer", "x")],
            ),
        );
        save(
            &format!("{prefix}-approval-then-info.pdf"),
            &add_info(&field, &[("Title", "Changed")]),
        );
        save(
            &format!("{prefix}-approval-then-drop-annotation.pdf"),
            &drop_first_annotation(&field),
        );
        save(
            &format!("{prefix}-approval-then-contents.pdf"),
            &add_contents(&field),
        );
        save(
            &format!("{prefix}-approval-then-fill-city.pdf"),
            &fill(&field, "city", "Rome"),
        );
        save(
            &format!("{prefix}-approval-then-annotate.pdf"),
            &annotate(&field),
        );
        let rsa = read(&format!("{prefix}-rsa-cades-sha256.pdf"));
        let mut flipped = rsa.clone();
        let at = flipped.windows(7).position(|w| w == b"/Type /").unwrap() + 3;
        flipped[at] ^= 0x01;
        save(&format!("{prefix}-flipped-byte.pdf"), &flipped);
        let mut cut = rsa.clone();
        cut.truncate(cut.len() - 40);
        save(&format!("{prefix}-cut-short.pdf"), &cut);
        let mut tail = rsa.clone();
        tail.extend_from_slice(b"\n% appended\n");
        save(&format!("{prefix}-junk-after.pdf"), &tail);
    }
}
