mod common;

use std::rc::Rc;

use common::services::{Authority, Network, crl, ocsp_response};
use common::{DAY, SIGNING, open, pki, plain, sign};
use lazy_pdf_sign::alg::Hash;
use lazy_pdf_sign::dss;
use lazy_pdf_sign::sign::{SignRequest, add_document_timestamp};
use lazy_pdf_sign::types::{
    PadesLevel, Problem, SignatureKind, SignatureReport, TimestampSettings, Verdict, VerifyOptions,
};
use lazy_pdf_sign::verify::verify;

const TSA_URL: &str = "http://tsa.test/ts";

fn check(
    file: &[u8],
    anchors: &[&lazy_pdf_sign::cert::Certificate],
    now: i64,
) -> Vec<SignatureReport> {
    let mut options = VerifyOptions::new(now);
    options.trust_anchors = anchors.iter().map(|c| (*c).clone()).collect();
    verify(file, &options).unwrap()
}

fn tsa_network(authority: Rc<Authority>) -> Network {
    Network::default().on_post(TSA_URL, move |body| Some(authority.respond(body)))
}

#[test]
fn a_time_stamp_in_the_signature_gives_the_time_and_level_t() {
    let pki = pki::chain();
    let authority = Rc::new(Authority::under(&pki.root, SIGNING + 5));
    let net = tsa_network(authority);
    let mut request = SignRequest::new(&pki.leaf.certificate, &pki.leaf.key, SIGNING);
    request.chain = std::slice::from_ref(&pki.intermediate.certificate);
    request.timestamp = Some(TimestampSettings {
        transport: &net,
        url: TSA_URL.into(),
        hash: Hash::Sha256,
    });
    let signed = sign(plain(), &request);
    assert_eq!(
        net.log(),
        vec![format!("POST {TSA_URL}")],
        "only the server the app named is asked"
    );

    let r = &check(&signed, &[&pki.root.certificate], SIGNING + DAY)[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
    assert_eq!(r.level, PadesLevel::T);
    assert_eq!(r.timestamp_time, Some(SIGNING + 5));
    assert_eq!(r.time_used, Some(SIGNING + 5));

    // A token from an authority nobody trusts is not a time.
    let r = &check(&signed, &[], SIGNING + DAY)[0];
    assert_eq!(r.timestamp_time, None);
    assert!(r.problems.contains(&Problem::TimestampInvalid));
    assert_eq!(r.level, PadesLevel::B);
}

#[test]
fn the_time_stamp_keeps_a_signature_valid_after_its_certificate_expires() {
    let pki = pki::chain();
    let authority = Rc::new(Authority::under(&pki.root, SIGNING + 5));
    let net = tsa_network(authority);
    let mut request = SignRequest::new(&pki.leaf.certificate, &pki.leaf.key, SIGNING);
    request.chain = std::slice::from_ref(&pki.intermediate.certificate);
    request.timestamp = Some(TimestampSettings {
        transport: &net,
        url: TSA_URL.into(),
        hash: Hash::Sha256,
    });
    let signed = sign(plain(), &request);
    let long_after = SIGNING + 5 * 365 * DAY;
    let r = &check(&signed, &[&pki.root.certificate], long_after)[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
}

#[test]
fn a_signature_without_a_time_stamp_is_judged_by_the_signing_time_it_claims() {
    let pki = pki::chain();
    let signed = sign(
        plain(),
        &SignRequest::new(&pki.leaf.certificate, &pki.leaf.key, SIGNING),
    );
    let mut request = SignRequest::new(&pki.leaf.certificate, &pki.leaf.key, SIGNING);
    request.chain = std::slice::from_ref(&pki.intermediate.certificate);
    let signed_with_chain = sign(plain(), &request);
    // The chain is missing from the first one: the intermediate is unknown.
    let r = &check(&signed, &[&pki.root.certificate], SIGNING + DAY)[0];
    assert!(r.problems.contains(&Problem::UntrustedSigner));
    let r = &check(&signed_with_chain, &[&pki.root.certificate], SIGNING + DAY)[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
    // Long after, the certificate has expired, which the claimed time does not hide.
    let r = &check(
        &signed_with_chain,
        &[&pki.root.certificate],
        SIGNING + 3 * 365 * DAY,
    )[0];
    assert_eq!(r.verdict, Verdict::ValidButUntrusted);
    assert_eq!(r.problems, vec![Problem::CertificateExpired]);
}

#[test]
fn a_document_time_stamp_is_a_signature_without_a_signer() {
    let pki = pki::chain();
    let authority = Rc::new(Authority::under(&pki.root, SIGNING + 100));
    let net = tsa_network(authority);
    let mut request = SignRequest::new(&pki.leaf.certificate, &pki.leaf.key, SIGNING);
    request.chain = std::slice::from_ref(&pki.intermediate.certificate);
    let signed = sign(plain(), &request);

    let mut doc = open(signed.clone());
    let settings = TimestampSettings {
        transport: &net,
        url: TSA_URL.into(),
        hash: Hash::Sha384,
    };
    let stamped = add_document_timestamp(&mut doc, &settings).unwrap();
    assert!(stamped.starts_with(&signed));
    let reports = check(&stamped, &[&pki.root.certificate], SIGNING + DAY);
    assert_eq!(reports.len(), 2);
    assert_eq!(
        reports[0].verdict,
        Verdict::Valid,
        "{:?}",
        reports[0].changes
    );
    assert_eq!(reports[1].kind, SignatureKind::DocumentTimestamp);
    assert_eq!(
        reports[1].verdict,
        Verdict::Valid,
        "{:?}",
        reports[1].problems
    );
    assert_eq!(reports[1].timestamp_time, Some(SIGNING + 100));
    assert_eq!(reports[1].signer_name, None);
    assert_eq!(reports[1].field_name.as_deref(), Some("Timestamp1"));
}

#[test]
fn a_server_that_answers_for_another_digest_gives_no_time_stamp() {
    let pki = pki::chain();
    let authority = Rc::new(Authority::under(&pki.root, SIGNING));
    // Answers every request as if it were for different bytes.
    let net = Network::default().on_post(TSA_URL, move |body| {
        let mut changed = body.to_vec();
        let at = changed.len() - 10;
        changed[at] ^= 0xFF;
        Some(authority.respond(&changed))
    });
    let mut doc = open(plain());
    let settings = TimestampSettings {
        transport: &net,
        url: TSA_URL.into(),
        hash: Hash::Sha256,
    };
    assert!(add_document_timestamp(&mut doc, &settings).is_err());
}

struct Long {
    signed: Vec<u8>,
    pki: pki::Pki,
    net: Network,
}

fn long_term(revoked: bool) -> Long {
    let mut pki = pki::chain();
    // Responder and issuer links in the certificates.
    let inter_spec = pki::Spec {
        serial: 2,
        ocsp: Some("http://ocsp.test/root"),
        ..pki::Spec::authority("Test Intermediate")
    };
    pki.intermediate = pki::issue(Some(&pki.root), pki::rsa_key(1), &inter_spec);
    pki.leaf = pki::issue(
        Some(&pki.intermediate),
        pki::rsa_key(2),
        &pki::Spec {
            ocsp: Some("http://ocsp.test/inter"),
            issuers: Some("http://ca.test/inter.cer"),
            ..pki::Spec::leaf("Ada Lovelace")
        },
    );
    let authority = Rc::new(Authority::under(&pki.root, SIGNING + 5));
    let leaf_ocsp = ocsp_response(
        &pki.leaf.certificate,
        &pki.intermediate,
        revoked.then_some(SIGNING - DAY),
        SIGNING + 10,
        SIGNING + 10,
        Some(SIGNING + 7 * DAY),
    );
    let inter_ocsp = ocsp_response(
        &pki.intermediate.certificate,
        &pki.root,
        None,
        SIGNING + 10,
        SIGNING + 10,
        Some(SIGNING + 7 * DAY),
    );
    let net = Network::default()
        .on_post(TSA_URL, move |b| Some(authority.respond(b)))
        .on_post("http://ocsp.test/inter", move |_| Some(leaf_ocsp.clone()))
        .on_post("http://ocsp.test/root", move |_| Some(inter_ocsp.clone()));
    let mut request = SignRequest::new(&pki.leaf.certificate, &pki.leaf.key, SIGNING);
    request.chain = std::slice::from_ref(&pki.intermediate.certificate);
    request.timestamp = Some(TimestampSettings {
        transport: &net,
        url: TSA_URL.into(),
        hash: Hash::Sha256,
    });
    request.level = PadesLevel::LT;
    request.anchors = std::slice::from_ref(&pki.root.certificate);
    let signed = sign(plain(), &request);
    Long { signed, pki, net }
}

#[test]
fn long_term_validation_adds_the_chain_and_revocation_data() {
    let long = long_term(false);
    let calls = long.net.log();
    assert!(
        calls.contains(&"POST http://ocsp.test/inter".to_string()),
        "{calls:?}"
    );
    let r = &check(
        &long.signed,
        &[&long.pki.root.certificate],
        SIGNING + 30 * DAY,
    )[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
    assert_eq!(r.level, PadesLevel::LT);
    assert!(r.revocation_checked);
    // The validation data is in the file: it is read with no network.
    let mut doc = open(long.signed);
    let data = dss::read(&mut doc);
    assert!(data.certificates.len() >= 3);
    assert!(!data.ocsps.is_empty());
}

#[test]
fn a_revoked_certificate_is_reported_from_the_data_in_the_file() {
    let long = long_term(true);
    let r = &check(
        &long.signed,
        &[&long.pki.root.certificate],
        SIGNING + 30 * DAY,
    )[0];
    assert!(
        r.problems.contains(&Problem::CertificateRevoked),
        "{:?}",
        r.problems
    );
    assert_eq!(r.verdict, Verdict::ValidButUntrusted);
}

#[test]
fn level_lta_adds_a_document_time_stamp_after_the_validation_data() {
    let pki = pki::chain();
    let authority = Rc::new(Authority::under(&pki.root, SIGNING + 5));
    let net = tsa_network(authority);
    let mut request = SignRequest::new(&pki.leaf.certificate, &pki.leaf.key, SIGNING);
    request.chain = std::slice::from_ref(&pki.intermediate.certificate);
    request.timestamp = Some(TimestampSettings {
        transport: &net,
        url: TSA_URL.into(),
        hash: Hash::Sha256,
    });
    request.level = PadesLevel::LTA;
    request.anchors = std::slice::from_ref(&pki.root.certificate);
    let signed = sign(plain(), &request);
    let reports = check(&signed, &[&pki.root.certificate], SIGNING + 30 * DAY);
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[1].kind, SignatureKind::DocumentTimestamp);
    assert_eq!(reports[1].verdict, Verdict::Valid);
    assert!(reports[0].level >= PadesLevel::T);
}

#[test]
fn the_servers_validation_data_would_ask_are_listed_without_asking() {
    let long = long_term(false);
    let mut doc = open(long.signed);
    let numbers = dss::signature_numbers(&mut doc);
    let servers = dss::servers(
        &mut doc,
        std::slice::from_ref(&long.pki.root.certificate),
        &numbers,
    )
    .unwrap();
    assert!(
        servers
            .iter()
            .any(|s| s.url == "http://ocsp.test/inter" && s.host == "ocsp.test")
    );
}

#[test]
fn a_crl_from_the_issuer_tells_a_revoked_serial() {
    let pki = pki::chain();
    let list = crl(
        &pki.intermediate,
        &[(pki.leaf.certificate.serial(), SIGNING - DAY)],
        SIGNING,
        SIGNING + 7 * DAY,
    );
    let parsed = lazy_pdf_sign::revocation::Crl::parse(&list).unwrap();
    let (state, at) = parsed.about(
        &pki.leaf.certificate,
        &pki.intermediate.certificate,
        None,
        &std::cell::Cell::new(10),
    );
    assert_eq!(state, lazy_pdf_sign::revocation::RevocationState::Revoked);
    assert_eq!(at, Some(SIGNING - DAY));
    let other = pki::issue(
        Some(&pki.intermediate),
        pki::rsa_key(3),
        &pki::Spec {
            serial: 6,
            ..pki::Spec::leaf("Other")
        },
    );
    let (state, _) = parsed.about(
        &other.certificate,
        &pki.intermediate.certificate,
        Some(SIGNING),
        &std::cell::Cell::new(10),
    );
    assert_eq!(state, lazy_pdf_sign::revocation::RevocationState::Good);
    // A list from a different issuer says nothing.
    let (state, _) = parsed.about(
        &pki.leaf.certificate,
        &pki.root.certificate,
        None,
        &std::cell::Cell::new(10),
    );
    assert_eq!(state, lazy_pdf_sign::revocation::RevocationState::NoData);
}
