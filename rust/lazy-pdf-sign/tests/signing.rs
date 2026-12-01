mod common;

use common::{DAY, SIGNING, pki, plain, sign};
use lazy_pdf_sign::alg::{Hash, HashSigner, KeyKind, RsaScheme};
use lazy_pdf_sign::sign::SignRequest;
use lazy_pdf_sign::types::{PadesLevel, Problem, SignatureFormat, Verdict, VerifyOptions};
use lazy_pdf_sign::verify::verify;

fn check(
    file: &[u8],
    anchors: Vec<lazy_pdf_sign::cert::Certificate>,
) -> Vec<lazy_pdf_sign::types::SignatureReport> {
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.trust_anchors = anchors;
    verify(file, &options).unwrap()
}

// For checking the files with other tools by hand.
fn dump(name: &str, bytes: &[u8]) {
    if let Some(dir) = std::env::var_os("LAZY_SIGN_DUMP") {
        std::fs::write(
            std::path::Path::new(&dir).join(format!("{name}.pdf")),
            bytes,
        )
        .unwrap();
    }
}

#[test]
fn a_signature_by_a_self_signed_certificate_is_valid_but_not_trusted_until_the_caller_trusts_it() {
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let original = plain();
    let signed = sign(
        original.clone(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    );
    assert!(
        signed.starts_with(&original),
        "earlier bytes stay as they were"
    );

    let reports = check(&signed, vec![]);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].verdict, Verdict::ValidButUntrusted);
    assert_eq!(reports[0].problems, vec![Problem::UntrustedSigner]);
    assert_eq!(reports[0].signer_name.as_deref(), Some("Ada Lovelace"));
    assert_eq!(reports[0].level, PadesLevel::B);
    assert!(reports[0].covers_whole_file);
    assert!(reports[0].changes.is_empty());
    assert_eq!(reports[0].field_name.as_deref(), Some("Signature1"));
    assert_eq!(reports[0].signing_time, Some(SIGNING));

    let trusted = check(&signed, vec![id.certificate.clone()]);
    assert_eq!(trusted[0].verdict, Verdict::Valid);
    assert!(trusted[0].problems.is_empty());
}

#[test]
fn every_format_digest_and_key_signs_and_checks() {
    let rsa = pki::self_signed("Rsa", pki::rsa_key(3));
    let ec256 = pki::self_signed("P256", pki::p256_key());
    let ec384 = pki::self_signed("P384", pki::p384_key());
    let pss_key = pki::rsa_key(3).with_scheme(RsaScheme::Pss);
    let pss = pki::self_signed("Pss", pki::rsa_key(3));

    let mut cases: Vec<(&str, SignRequest<'_>)> = Vec::new();
    for format in [
        SignatureFormat::CadesDetached,
        SignatureFormat::Pkcs7Detached,
    ] {
        for hash in [Hash::Sha256, Hash::Sha384, Hash::Sha512] {
            for (name, id) in [("rsa", &rsa), ("p256", &ec256), ("p384", &ec384)] {
                let mut r = SignRequest::new(&id.certificate, &id.key, SIGNING);
                r.format = format;
                r.hash = hash;
                cases.push((name, r));
            }
        }
    }
    let mut r = SignRequest::new(&pss.certificate, &pss_key, SIGNING);
    r.hash = Hash::Sha384;
    cases.push(("pss", r));

    for (name, request) in &cases {
        let signed = sign(plain(), request);
        dump(
            &format!("{name}-{:?}-{:?}", request.format, request.hash),
            &signed,
        );
        let reports = check(&signed, vec![request.certificate.clone()]);
        assert_eq!(reports.len(), 1, "{name}");
        assert_eq!(
            reports[0].verdict,
            Verdict::Valid,
            "{name} {:?} {:?}: {:?}",
            request.format,
            request.hash,
            reports[0].problems
        );
    }
}

#[test]
fn a_key_behind_a_callback_signs() {
    struct Remote(lazy_pdf_sign::alg::PrivateKey);
    impl HashSigner for Remote {
        fn kind(&self) -> KeyKind {
            self.0.kind()
        }
        fn sign_hash(&self, digest: &[u8], hash: Hash) -> Result<Vec<u8>, String> {
            self.0.sign_hash(digest, hash)
        }
    }
    let id = pki::self_signed("Remote", pki::p256_key());
    let remote = Remote(pki::p256_key());
    // A different key behind the callback: the signature does not fit the certificate.
    let wrong = sign(
        plain(),
        &SignRequest::new(&id.certificate, &remote, SIGNING),
    );
    assert_eq!(check(&wrong, vec![])[0].verdict, Verdict::Broken);
    let right = sign(
        plain(),
        &SignRequest::new(&id.certificate, &id.key, SIGNING),
    );
    assert_eq!(check(&right, vec![])[0].verdict, Verdict::ValidButUntrusted);
}

#[test]
fn an_encrypted_file_is_signed_and_checked_with_its_password() {
    use lazy_pdf_crypt::PasswordOpener;
    use lazy_pdf_syntax::Document;
    let open = |bytes: Vec<u8>| {
        Document::open_with(
            bytes,
            Box::new(lazy_pdf_fonts::StandardFilters),
            Some(Box::new(PasswordOpener(Some("secret".into())))),
        )
    };
    let original = common::golden_bytes("crypt/crypt-aes256.pdf");
    let id = pki::self_signed("Ada Lovelace", pki::rsa_key(3));
    let request = SignRequest::new(&id.certificate, &id.key, SIGNING);
    let mut doc = open(original.clone()).unwrap();
    let opener: lazy_pdf_sign::sign::Opener<'_> = &open;
    let signed = lazy_pdf_sign::sign::sign(&mut doc, &request, opener).unwrap();
    assert!(signed.starts_with(&original));

    // Without the password the file cannot be read; with it the signature is found and checks.
    assert!(verify(&signed, &VerifyOptions::new(SIGNING + DAY)).is_err());
    let mut options = VerifyOptions::new(SIGNING + DAY);
    options.password = Some("secret".into());
    let reports = verify(&signed, &options).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].verdict, Verdict::ValidButUntrusted);
    assert_eq!(reports[0].problems, vec![Problem::UntrustedSigner]);
}
