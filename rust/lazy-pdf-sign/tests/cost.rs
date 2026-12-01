//! What one check costs: each signed part is hashed once, however many issuers it is tried against.

mod common;

use common::{SIGNING, pki};
use lazy_pdf_sign::alg::{Check, Hash, HashSigner, PublicKey, hash_work};
use lazy_pdf_sign::asn1;
use lazy_pdf_sign::cert::{Certificate, name_of};
use lazy_pdf_sign::revocation::Crl;
use lazy_pdf_sign::trust::{self, Purpose};
use std::cell::Cell;

#[test]
fn a_big_certificate_is_hashed_once_across_a_thousand_issuers() {
    let ca_key = pki::rsa_key(0);
    let ca_name = name_of("Cost CA", None);
    let impostors: Vec<_> = (0..1000)
        .map(|i| {
            pki::raw_cert(
                &ca_name,
                &ca_key,
                "Cost CA",
                &pki::p256_key().public_spki(),
                pki::authority_exts(),
                100 + i,
            )
        })
        .collect();
    let leaf_key = pki::rsa_key(2);
    let mut exts = pki::leaf_exts();
    exts.push(pki::ext(
        "1.2.3.4.5.6.7.8",
        false,
        &asn1::tlv(asn1::OCTET_STRING, &vec![7u8; 60_000]),
    ));
    let leaf = pki::raw_cert(
        &ca_name,
        &ca_key,
        "Cost Leaf",
        &leaf_key.public_spki(),
        exts,
        7,
    );
    assert!(leaf.der.len() > 60_000);

    let before = hash_work();
    let mut fetched = std::collections::HashMap::new();
    let mut budget = trust::MAX_TOTAL_CHECKS;
    let result = trust::evaluate(
        &leaf,
        &impostors,
        SIGNING,
        &[],
        Purpose::Signing,
        None,
        &mut fetched,
        &mut budget,
    );
    let hashed = hash_work() - before;
    assert!(!result.trusted);
    assert!(result.checks > 100, "{} checks", result.checks);
    // The leaf's signed part once, and nothing like a copy of it per issuer.
    assert!(hashed < 2 * leaf.der.len(), "{hashed} bytes hashed");
}

#[test]
fn a_big_crl_is_hashed_once_across_a_thousand_issuers() {
    let root = pki::issue(None, pki::rsa_key(0), &pki::Spec::authority("Cost CRL CA"));
    let revoked: Vec<([u8; 4], i64)> = (0..350_000u32)
        .map(|i| ((i + 1000).to_be_bytes(), SIGNING - 1000))
        .collect();
    let entries: Vec<(&[u8], i64)> = revoked.iter().map(|(s, t)| (&s[..], *t)).collect();
    let der = common::services::crl(&root, &entries, SIGNING - 100, SIGNING + 1000);
    assert!(der.len() > 7_000_000, "{} bytes", der.len());
    let crl = Crl::parse(&der).unwrap();

    let leaf = pki::issue(
        Some(&root),
        pki::rsa_key(2),
        &pki::Spec::leaf("Cost CRL Leaf"),
    );
    let ca_name = root.certificate.subject_der().to_vec();
    let impostors: Vec<_> = (0..1000)
        .map(|i| {
            pki::raw_cert(
                &ca_name,
                &root.key,
                "Cost CRL CA",
                &pki::p256_key().public_spki(),
                pki::authority_exts(),
                100 + i,
            )
        })
        .collect();

    let budget = Cell::new(trust::MAX_TOTAL_CHECKS);
    let before = hash_work();
    for issuer in &impostors {
        crl.about(&leaf.certificate, issuer, Some(SIGNING), &budget);
    }
    let hashed = hash_work() - before;
    assert!(budget.get() <= trust::MAX_TOTAL_CHECKS - 900);
    assert!(hashed < 2 * der.len(), "{hashed} bytes hashed");
}

#[test]
fn a_certificate_over_64_kb_is_not_read() {
    let key = pki::rsa_key(0);
    let name = name_of("Huge", None);
    let ext = |n: usize| {
        let mut exts = pki::leaf_exts();
        exts.push(pki::ext(
            "1.2.3.4.5.6.7.8",
            false,
            &asn1::tlv(asn1::OCTET_STRING, &vec![1u8; n]),
        ));
        exts
    };
    let small = pki::raw_cert_der(&name, &key, "Huge", &key.public_spki(), ext(60_000), 1);
    assert!(Certificate::from_der(&small).is_some());
    let big = pki::raw_cert_der(&name, &key, "Huge", &key.public_spki(), ext(70_000), 1);
    assert!(Certificate::from_der(&big).is_none());
}

/// An RSA SubjectPublicKeyInfo with an odd modulus of `bits` bits and exponent 65537.
fn rsa_spki(bits: usize) -> Vec<u8> {
    let mut n = vec![0xA5u8; bits / 8];
    n[0] = 0xC0;
    *n.last_mut().unwrap() |= 1;
    let key = asn1::seq(&[&asn1::uint(&n), &asn1::uint(&[1, 0, 1])]);
    asn1::seq(&[
        &asn1::seq(&[&asn1::oid("1.2.840.113549.1.1.1"), &asn1::null()]),
        &asn1::bit_string(&key),
    ])
}

const RSA_SHA256: &str = "1.2.840.113549.1.1.11";

#[test]
fn an_rsa_key_over_4096_bits_is_not_checked() {
    let key = PublicKey::from_spki(&rsa_spki(4224)).unwrap();
    assert!(!key.is_weak());
    assert_eq!(
        key.verify(RSA_SHA256, &asn1::null(), Hash::Sha256, b"m", &[1; 528]),
        Check::Unsupported
    );
    let key = PublicKey::from_spki(&rsa_spki(4096)).unwrap();
    assert_eq!(
        key.verify(RSA_SHA256, &asn1::null(), Hash::Sha256, b"m", &[1; 512]),
        Check::Bad
    );
}

#[test]
fn an_rsa_key_under_1024_bits_is_weak_not_unreadable() {
    let key = PublicKey::from_spki(&rsa_spki(512)).unwrap();
    assert!(key.is_weak());
    let key = PublicKey::from_spki(&rsa_spki(1024)).unwrap();
    assert!(key.is_weak());
}

#[test]
fn sha1_is_refused_on_p384() {
    use p384::ecdsa::signature::hazmat::PrehashSigner;
    let key = pki::p384_key();
    assert!(key.sign_hash(&Hash::Sha1.digest(b"m"), Hash::Sha1).is_err());
    assert!(
        key.sign_hash(&Hash::Sha384.digest(b"m"), Hash::Sha384)
            .is_ok()
    );
    // A signature made over a short digest by other code is not accepted.
    let raw = p384::ecdsa::SigningKey::from_bytes(&[7u8; 48].into()).unwrap();
    let sig: p384::ecdsa::Signature = raw.sign_prehash(&[3u8; 20]).unwrap();
    let public = PublicKey::from_spki(&p384_spki(&raw)).unwrap();
    assert_eq!(
        public.verify_prehashed(
            "1.2.840.10045.4.1",
            &[],
            Hash::Sha1,
            &[3u8; 20],
            sig.to_der().as_bytes()
        ),
        Check::Bad
    );
}

fn p384_spki(key: &p384::ecdsa::SigningKey) -> Vec<u8> {
    let point = key.verifying_key().to_sec1_point(false);
    asn1::seq(&[
        &asn1::seq(&[&asn1::oid("1.2.840.10045.2.1"), &asn1::oid("1.3.132.0.34")]),
        &asn1::bit_string(point.as_bytes()),
    ])
}
