mod common;

use lazy_pdf_sign::alg::PrivateKey;
use lazy_pdf_sign::cert::Certificate;
use lazy_pdf_sign::keys::{CertificateRequest, Identity, KeyError, NewKey, make_identity};

const START: i64 = 1_772_323_200; // 2026-03-01

#[test]
fn the_pfx_the_swift_engine_wrote_opens_with_its_key() {
    let id = Identity::from_pkcs12(
        &common::golden_bytes("signatures/swift-export.pfx"),
        "pass word",
    )
    .unwrap();
    let want = Certificate::from_der(&common::golden_bytes("signatures/id-cert.der")).unwrap();
    assert_eq!(id.certificate, want);
    let key = PrivateKey::from_der(&common::golden_bytes("signatures/id-key.pkcs1")).unwrap();
    assert_eq!(id.key.public_spki(), key.public_spki());
    assert_eq!(
        id.certificate.common_name().as_deref(),
        Some("Ada Lovelace")
    );
    assert_eq!(
        Identity::from_pkcs12(
            &common::golden_bytes("signatures/swift-export.pfx"),
            "wrong"
        )
        .err(),
        Some(KeyError::Password)
    );
}

#[test]
fn a_made_certificate_is_self_signed_for_signing_and_survives_a_pfx() {
    let request = CertificateRequest {
        name: "Doğan, \"Şık\" Ü.",
        email: Some("ada@example.org"),
        not_before: START,
        years: 5,
        key: NewKey::Rsa(2048),
        encipher: false,
    };
    let id = make_identity(&request).unwrap();
    let c = &id.certificate;
    assert_eq!(c.common_name().as_deref(), Some("Doğan, \"Şık\" Ü."));
    assert_eq!(c.email().as_deref(), Some("ada@example.org"));
    assert!(c.is_self_issued());
    assert_eq!(c.not_before(), START);
    assert_eq!(c.not_after(), START + 1826 * 86_400);
    assert_eq!(c.key_usage(), Some(Some(0xC0)));
    assert_eq!(c.basic_constraints(), Some((false, None)));
    assert_eq!(c.verify_issued_by(c), lazy_pdf_sign::alg::Check::Ok);

    let pfx = id.to_pkcs12("pass word").unwrap();
    // For checking the files with other tools by hand.
    if let Some(dir) = std::env::var_os("LAZY_SIGN_DUMP") {
        std::fs::write(std::path::Path::new(&dir).join("made.pfx"), &pfx).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join("made.der"),
            &*id.certificate.der,
        )
        .unwrap();
    }
    let back = Identity::from_pkcs12(&pfx, "pass word").unwrap();
    assert_eq!(back.certificate, id.certificate);
    assert_eq!(back.key.public_spki(), id.key.public_spki());
    assert_eq!(
        Identity::from_pkcs12(&pfx, "wrong").err(),
        Some(KeyError::Password)
    );
}

#[test]
fn an_ec_certificate_is_made_and_checked_too() {
    let request = CertificateRequest {
        name: "Ec",
        email: None,
        not_before: START,
        years: 1,
        key: NewKey::P256,
        encipher: true,
    };
    let id = make_identity(&request).unwrap();
    assert_eq!(id.certificate.key_usage(), Some(Some(0xE0)));
    assert_eq!(
        id.certificate.verify_issued_by(&id.certificate),
        lazy_pdf_sign::alg::Check::Ok
    );
}

#[test]
fn a_pfx_with_the_older_triple_des_encryption_opens() {
    let bytes = common::golden_bytes("signatures/openssl-3des.pfx");
    let id = Identity::from_pkcs12(&bytes, "pass word").unwrap();
    let want = Certificate::from_der(&common::golden_bytes("signatures/id-cert.der")).unwrap();
    assert_eq!(id.certificate, want);
    assert_eq!(
        Identity::from_pkcs12(&bytes, "wrong").err(),
        Some(KeyError::Password)
    );
}
