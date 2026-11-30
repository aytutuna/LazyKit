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
