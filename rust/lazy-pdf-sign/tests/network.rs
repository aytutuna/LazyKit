//! What the crate may ask of the network, and when: only through a transport the caller passes to a call that can use one.

mod common;

use common::services::{Network, ocsp_response};
use common::{DAY, SIGNING, open, pki, plain, sign};
use lazy_pdf_sign::dss;
use lazy_pdf_sign::sign::SignRequest;
use lazy_pdf_sign::types::{PadesLevel, Problem, Verdict, VerifyOptions};
use lazy_pdf_sign::verify::verify;

struct Setup {
    pki: pki::Pki,
}

fn setup() -> Setup {
    let mut pki = pki::chain();
    pki.intermediate = pki::issue(
        Some(&pki.root),
        pki::rsa_key(1),
        &pki::Spec {
            serial: 2,
            ocsp: Some("http://ocsp.test/root"),
            ..pki::Spec::authority("Test Intermediate")
        },
    );
    pki.leaf = pki::issue(
        Some(&pki.intermediate),
        pki::rsa_key(2),
        &pki::Spec {
            ocsp: Some("http://ocsp.test/inter"),
            issuers: Some("http://ca.test/inter.cer"),
            ..pki::Spec::leaf("Ada Lovelace")
        },
    );
    Setup { pki }
}

#[test]
fn checking_never_touches_the_network_and_fetches_an_issuer_only_when_given_a_transport() {
    let s = setup();
    // Signed without the intermediate in the file: the leaf's link says where it is.
    let signed = sign(
        plain(),
        &SignRequest::new(&s.pki.leaf.certificate, &s.pki.leaf.key, SIGNING),
    );
    let net = Network::default().on_get(
        "http://ca.test/inter.cer",
        s.pki.intermediate.certificate.der.to_vec(),
    );

    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = vec![s.pki.root.certificate.clone()];
    let without = verify(&signed, &options).unwrap();
    assert_eq!(without[0].problems, vec![Problem::UntrustedSigner]);
    assert!(net.log().is_empty());

    options.transport = Some(&net);
    let with = verify(&signed, &options).unwrap();
    assert_eq!(with[0].verdict, Verdict::Valid, "{:?}", with[0].problems);
    assert_eq!(
        net.log(),
        vec!["GET http://ca.test/inter.cer".to_string()],
        "one fetch, for the one issuer that was missing"
    );
}

#[test]
fn adding_validation_data_asks_only_the_servers_the_certificates_name() {
    let s = setup();
    let mut request = SignRequest::new(&s.pki.leaf.certificate, &s.pki.leaf.key, SIGNING);
    request.chain = std::slice::from_ref(&s.pki.intermediate.certificate);
    let signed = sign(plain(), &request);

    let leaf_ocsp = ocsp_response(
        &s.pki.leaf.certificate,
        &s.pki.intermediate,
        None,
        SIGNING + 10,
        SIGNING + 10,
        Some(SIGNING + 7 * DAY),
    );
    let inter_ocsp = ocsp_response(
        &s.pki.intermediate.certificate,
        &s.pki.root,
        None,
        SIGNING + 10,
        SIGNING + 10,
        Some(SIGNING + 7 * DAY),
    );
    let net = Network::default()
        .on_post("http://ocsp.test/inter", move |_| Some(leaf_ocsp.clone()))
        .on_post("http://ocsp.test/root", move |_| Some(inter_ocsp.clone()));

    // The list comes first, from the file alone.
    let mut doc = open(signed.clone());
    let numbers = dss::signature_numbers(&mut doc);
    let listed = dss::servers(
        &mut doc,
        std::slice::from_ref(&s.pki.root.certificate),
        &numbers,
    )
    .unwrap();
    let urls: Vec<&str> = listed.iter().map(|x| x.url.as_str()).collect();
    assert!(
        urls.contains(&"http://ocsp.test/inter") && urls.contains(&"http://ocsp.test/root"),
        "{urls:?}"
    );
    assert!(net.log().is_empty());

    let mut doc = open(signed.clone());
    let numbers = dss::signature_numbers(&mut doc);
    let updated = dss::add_validation_data(
        &mut doc,
        &net,
        SIGNING + 20,
        std::slice::from_ref(&s.pki.root.certificate),
        &numbers,
    )
    .unwrap();
    assert!(updated.starts_with(&signed));
    let mut log = net.log();
    log.sort();
    assert_eq!(
        log,
        vec![
            "POST http://ocsp.test/inter".to_string(),
            "POST http://ocsp.test/root".to_string()
        ]
    );

    // With a time stamp's worth of time the data gives level LT only when the signature has the stamp; here it adds the
    // revocation answer for every certificate.
    // The answers hold for a week, so they say "good" for a check made within it and nothing for one made later.
    let mut options = VerifyOptions::new(SIGNING + 5 * DAY);
    options.trust_anchors = vec![s.pki.root.certificate.clone()];
    let r = &verify(&updated, &options).unwrap()[0];
    assert_eq!(r.verdict, Verdict::Valid, "{:?}", r.problems);
    assert!(r.revocation_checked);
    assert_eq!(r.level, PadesLevel::B);
    options.now = SIGNING + 30 * DAY;
    assert!(!verify(&updated, &options).unwrap()[0].revocation_checked);
}

#[test]
fn a_file_without_a_signature_has_no_validation_data_to_add() {
    let net = Network::default();
    let mut doc = open(plain());
    assert!(dss::add_validation_data(&mut doc, &net, SIGNING, &[], &[1]).is_err());
    assert!(dss::servers(&mut open(plain()), &[], &[1]).is_err());
    assert!(net.log().is_empty());
}

#[test]
fn validation_data_is_fetched_only_for_the_signature_chosen() {
    let s = setup();
    let mut first = SignRequest::new(&s.pki.leaf.certificate, &s.pki.leaf.key, SIGNING);
    first.chain = std::slice::from_ref(&s.pki.intermediate.certificate);
    let once = sign(plain(), &first);
    // A second signer whose certificate names a responder of its own.
    let other = pki::issue(
        Some(&s.pki.intermediate),
        pki::rsa_key(3),
        &pki::Spec {
            serial: 7,
            ocsp: Some("http://ocsp.test/other"),
            ..pki::Spec::leaf("Grace Hopper")
        },
    );
    let mut second = SignRequest::new(&other.certificate, &other.key, SIGNING + 60);
    second.chain = std::slice::from_ref(&s.pki.intermediate.certificate);
    let twice = sign(once, &second);

    let other_ocsp = ocsp_response(
        &other.certificate,
        &s.pki.intermediate,
        None,
        SIGNING + 70,
        SIGNING + 70,
        Some(SIGNING + 7 * DAY),
    );
    let inter_ocsp = ocsp_response(
        &s.pki.intermediate.certificate,
        &s.pki.root,
        None,
        SIGNING + 70,
        SIGNING + 70,
        Some(SIGNING + 7 * DAY),
    );
    let net = Network::default()
        .on_post("http://ocsp.test/other", move |_| Some(other_ocsp.clone()))
        .on_post("http://ocsp.test/root", move |_| Some(inter_ocsp.clone()));
    let mut doc = open(twice);
    let numbers = dss::signature_numbers(&mut doc);
    assert_eq!(numbers.len(), 2);
    let anchors = std::slice::from_ref(&s.pki.root.certificate);
    let listed = dss::servers(&mut doc, anchors, &numbers[1..]).unwrap();
    assert!(
        listed.iter().all(|x| x.url != "http://ocsp.test/inter"),
        "{listed:?}"
    );
    dss::add_validation_data(&mut doc, &net, SIGNING + 80, anchors, &numbers[1..]).unwrap();
    let mut log = net.log();
    log.sort();
    log.dedup();
    assert_eq!(
        log,
        vec![
            "POST http://ocsp.test/other".to_string(),
            "POST http://ocsp.test/root".to_string()
        ],
        "the first signer's responder was not asked"
    );
}
