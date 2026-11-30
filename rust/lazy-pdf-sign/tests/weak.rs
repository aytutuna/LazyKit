//! SHA-1 and MD5 anywhere in what a verdict rests on are reported, whichever part carries them.

mod common;

use common::services::{crl_signed, ocsp_response_signed};
use common::{DAY, SIGNING, pki, sign};
use lazy_pdf_sign::alg::Hash;
use lazy_pdf_sign::revocation::{Crl, OcspResponse, RevocationState, ValidationData};
use lazy_pdf_sign::sign::SignRequest;
use lazy_pdf_sign::types::{Problem, Verdict, VerifyOptions};
use lazy_pdf_sign::verify::verify;
use std::cell::Cell;

fn signed_under(sha1: bool) -> Vec<lazy_pdf_sign::types::SignatureReport> {
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Weak Root"));
    let leaf = pki::issue(
        Some(&root),
        pki::rsa_key(2),
        &pki::Spec {
            sha1,
            ..pki::Spec::leaf("Ada Lovelace")
        },
    );
    let chain = [root.certificate.clone()];
    let mut request = SignRequest::new(&leaf.certificate, &leaf.key, SIGNING);
    request.chain = &chain;
    let signed = sign(common::plain(), &request);
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = vec![root.certificate.clone()];
    verify(&signed, &options).unwrap()
}

#[test]
fn a_certificate_signed_with_sha1_is_reported() {
    let r = &signed_under(true)[0];
    assert!(
        r.problems.contains(&Problem::WeakDigest),
        "{:?}",
        r.problems
    );
    assert_eq!(r.verdict, Verdict::ValidButUntrusted);
    let r = &signed_under(false)[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
}

#[test]
fn a_status_signed_with_sha1_is_flagged() {
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Weak Root"));
    let leaf = pki::issue(Some(&root), pki::rsa_key(2), &pki::Spec::leaf("Ada"));
    let at = Some(SIGNING + 20);
    let ocsp = |hash| {
        let der = ocsp_response_signed(
            &leaf.certificate,
            &root,
            None,
            SIGNING + 10,
            SIGNING + 10,
            Some(SIGNING + DAY),
            hash,
        );
        ValidationData {
            ocsps: vec![OcspResponse::parse(&der).unwrap()],
            ..Default::default()
        }
    };
    let list = |hash| {
        let der = crl_signed(&root, &[], SIGNING + 10, SIGNING + DAY, hash);
        ValidationData {
            crls: vec![Crl::parse(&der).unwrap()],
            ..Default::default()
        }
    };
    for (data, weak) in [
        (ocsp(Hash::Sha1), true),
        (ocsp(Hash::Sha256), false),
        (list(Hash::Sha1), true),
        (list(Hash::Sha256), false),
    ] {
        let budget = Cell::new(10);
        let (state, _) = data.check(&leaf.certificate, &root.certificate, at, &budget);
        assert_eq!(state, RevocationState::Good);
        assert_eq!(data.weak.get(), weak);
    }
}

#[test]
fn a_weak_status_for_one_signature_does_not_mark_the_next() {
    use common::services::Network;
    use lazy_pdf_sign::dss;
    use lazy_pdf_syntax::Rect;
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Weak Root"));
    let first = pki::issue(
        Some(&root),
        pki::rsa_key(1),
        &pki::Spec {
            ocsp: Some("http://ocsp.test/first"),
            ..pki::Spec::leaf("First Signer")
        },
    );
    let second = pki::issue(
        Some(&root),
        pki::rsa_key(2),
        &pki::Spec {
            serial: 6,
            ..pki::Spec::leaf("Second Signer")
        },
    );
    let mut pdf = common::form();
    for (i, id) in [&first, &second].into_iter().enumerate() {
        let mut request = SignRequest::new(&id.certificate, &id.key, SIGNING);
        request.field_name = Some(format!("Sig{i}"));
        request.rect = Some(Rect {
            left: 50.0,
            bottom: 300.0 - 60.0 * i as f64,
            right: 250.0,
            top: 340.0 - 60.0 * i as f64,
        });
        pdf = sign(pdf, &request);
    }
    let status = ocsp_response_signed(
        &first.certificate,
        &root,
        None,
        SIGNING + 10,
        SIGNING + 10,
        Some(SIGNING + 3 * DAY),
        Hash::Sha1,
    );
    let net = Network::default().on_post("http://ocsp.test/first", move |_| Some(status.clone()));
    let mut doc = common::open(pdf);
    let numbers = dss::signature_numbers(&mut doc);
    let anchors = [root.certificate.clone()];
    let with_data =
        dss::add_validation_data(&mut doc, &net, SIGNING + 20, &anchors, &numbers).unwrap();
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = anchors.to_vec();
    let reports = verify(&with_data, &options).unwrap();
    assert!(
        reports[0].problems.contains(&Problem::WeakDigest),
        "{:?}",
        reports[0].problems
    );
    assert!(
        !reports[1].problems.contains(&Problem::WeakDigest),
        "{:?}",
        reports[1].problems
    );
}

#[test]
fn a_small_key_anywhere_in_the_chain_is_reported() {
    let run = |root_key: lazy_pdf_sign::alg::PrivateKey| {
        let root = pki::issue(None, root_key, &pki::Spec::authority("Small Root"));
        let leaf = pki::issue(Some(&root), pki::rsa_key(2), &pki::Spec::leaf("Ada"));
        let chain = [root.certificate.clone()];
        let mut request = SignRequest::new(&leaf.certificate, &leaf.key, SIGNING);
        request.chain = &chain;
        let signed = sign(common::plain(), &request);
        let mut options = VerifyOptions::new(SIGNING + DAY);
        options.trust_anchors = vec![root.certificate.clone()];
        verify(&signed, &options).unwrap().remove(0)
    };
    let r = run(pki::small_rsa_key());
    assert!(r.problems.contains(&Problem::WeakKey), "{:?}", r.problems);
    let r = run(pki::rsa_key(0));
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
}
