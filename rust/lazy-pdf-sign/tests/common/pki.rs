//! A small certificate authority for the tests: keys made once, certificates written by hand.

use std::sync::OnceLock;

use lazy_pdf_sign::alg::{Hash, HashSigner, PrivateKey, RsaScheme, oids};
use lazy_pdf_sign::asn1;
use lazy_pdf_sign::cert::{Certificate, name_of};
use lazy_pdf_sign::keys::Identity;

/// A key pair for the tests, made once per process.
fn rsa_keys() -> &'static [Vec<u8>] {
    static KEYS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        (0..4)
            .map(|_| {
                let k = PrivateKey::Rsa(
                    Box::new(rsa::PrivateKey::new(&mut lazy_pdf_sign::alg::rng(), 2048).unwrap()),
                    RsaScheme::Pkcs1v15,
                );
                k.to_pkcs8().unwrap()
            })
            .collect()
    })
}

/// The nth shared RSA key.
pub fn rsa_key(n: usize) -> PrivateKey {
    PrivateKey::from_der(&rsa_keys()[n % 4]).unwrap()
}

/// A fresh 1024-bit RSA key, the smallest the library makes.
pub fn small_rsa_key() -> PrivateKey {
    PrivateKey::Rsa(
        Box::new(rsa::PrivateKey::new(&mut lazy_pdf_sign::alg::rng(), 1024).unwrap()),
        RsaScheme::Pkcs1v15,
    )
}

pub fn p256_key() -> PrivateKey {
    PrivateKey::P256(
        <p256::ecdsa::SigningKey as p256::elliptic_curve::Generate>::generate_from_rng(
            &mut lazy_pdf_sign::alg::rng(),
        ),
    )
}

pub fn p384_key() -> PrivateKey {
    PrivateKey::P384(
        <p384::ecdsa::SigningKey as p384::elliptic_curve::Generate>::generate_from_rng(
            &mut lazy_pdf_sign::alg::rng(),
        ),
    )
}

pub struct Spec<'a> {
    pub name: &'a str,
    pub serial: u8,
    pub not_before: i64,
    pub not_after: i64,
    pub ca: bool,
    pub path_len: Option<u32>,
    /// None leaves the extension out.
    pub key_usage: Option<u8>,
    pub eku: Vec<&'a str>,
    pub ocsp: Option<&'a str>,
    pub issuers: Option<&'a str>,
    pub crl: Option<&'a str>,
    pub sha1: bool,
}

impl<'a> Spec<'a> {
    pub fn leaf(name: &'a str) -> Spec<'a> {
        Spec {
            name,
            serial: 5,
            not_before: super::SIGNING - 365 * super::DAY,
            not_after: super::SIGNING + 365 * super::DAY,
            ca: false,
            path_len: None,
            key_usage: Some(0xC0),
            eku: vec![oids::EMAIL_PROTECTION],
            ocsp: None,
            issuers: None,
            crl: None,
            sha1: false,
        }
    }

    pub fn authority(name: &'a str) -> Spec<'a> {
        Spec {
            ca: true,
            key_usage: Some(0x06),
            eku: vec![],
            serial: 1,
            ..Spec::leaf(name)
        }
    }
}

/// A certificate for `key`, signed by `issuer` (or by `key` itself when there is none).
pub fn issue(issuer: Option<&Identity>, key: PrivateKey, spec: &Spec<'_>) -> Identity {
    let spki = key.public_spki();
    let subject = name_of(spec.name, None);
    let issuer_name =
        issuer.map_or_else(|| subject.clone(), |i| i.certificate.subject_der().to_vec());
    let signer: &dyn HashSigner =
        issuer.map_or(&key as &dyn HashSigner, |i| &i.key as &dyn HashSigner);
    let rsa_signer = signer.kind() == lazy_pdf_sign::alg::KeyKind::Rsa;
    let sig_alg = match (rsa_signer, spec.sha1) {
        (true, false) => asn1::seq(&[&asn1::oid("1.2.840.113549.1.1.11"), &asn1::null()]),
        (true, true) => asn1::seq(&[&asn1::oid("1.2.840.113549.1.1.5"), &asn1::null()]),
        (false, _) => asn1::seq(&[&asn1::oid("1.2.840.10045.4.3.2")]),
    };

    let mut extensions = Vec::new();
    if spec.ca {
        let mut body = vec![asn1::tlv(asn1::BOOLEAN, &[0xFF])];
        if let Some(l) = spec.path_len {
            body.push(asn1::int(i64::from(l)));
        }
        let body = asn1::seq(&body.iter().map(Vec::as_slice).collect::<Vec<_>>());
        extensions.push(asn1::seq(&[
            &asn1::oid("2.5.29.19"),
            &asn1::tlv(asn1::BOOLEAN, &[0xFF]),
            &asn1::octet_string(&body),
        ]));
    } else {
        extensions.push(asn1::seq(&[
            &asn1::oid("2.5.29.19"),
            &asn1::tlv(asn1::BOOLEAN, &[0xFF]),
            &asn1::octet_string(&asn1::seq(&[])),
        ]));
    }
    if let Some(bits) = spec.key_usage {
        let unused = bits.trailing_zeros().min(7) as u8;
        extensions.push(asn1::seq(&[
            &asn1::oid("2.5.29.15"),
            &asn1::tlv(asn1::BOOLEAN, &[0xFF]),
            &asn1::octet_string(&asn1::tlv(asn1::BIT_STRING, &[unused, bits])),
        ]));
    }
    if !spec.eku.is_empty() {
        let list: Vec<Vec<u8>> = spec.eku.iter().map(|o| asn1::oid(o)).collect();
        let body = asn1::seq(&list.iter().map(Vec::as_slice).collect::<Vec<_>>());
        // A time stamp authority's key usage has to be critical (RFC 3161 2.3).
        let flag = if spec.eku == [oids::TIME_STAMPING] {
            asn1::tlv(asn1::BOOLEAN, &[0xFF])
        } else {
            Vec::new()
        };
        extensions.push(asn1::seq(&[
            &asn1::oid("2.5.29.37"),
            &flag,
            &asn1::octet_string(&body),
        ]));
    }
    let mut access = Vec::new();
    if let Some(url) = spec.ocsp {
        access.push(asn1::seq(&[
            &asn1::oid("1.3.6.1.5.5.7.48.1"),
            &asn1::tlv(0x86, url.as_bytes()),
        ]));
    }
    if let Some(url) = spec.issuers {
        access.push(asn1::seq(&[
            &asn1::oid("1.3.6.1.5.5.7.48.2"),
            &asn1::tlv(0x86, url.as_bytes()),
        ]));
    }
    if !access.is_empty() {
        let body = asn1::seq(&access.iter().map(Vec::as_slice).collect::<Vec<_>>());
        extensions.push(asn1::seq(&[
            &asn1::oid("1.3.6.1.5.5.7.1.1"),
            &asn1::octet_string(&body),
        ]));
    }
    if let Some(url) = spec.crl {
        let name = asn1::tlv(0xA0, &asn1::tlv(0xA0, &asn1::tlv(0x86, url.as_bytes())));
        let point = asn1::seq(&[&name]);
        let body = asn1::seq(&[&point]);
        extensions.push(asn1::seq(&[
            &asn1::oid("2.5.29.31"),
            &asn1::octet_string(&body),
        ]));
    }
    let list = asn1::seq(&extensions.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let tbs = asn1::seq(&[
        &asn1::explicit(0, &asn1::int(2)),
        &asn1::int(i64::from(spec.serial)),
        &sig_alg,
        &issuer_name,
        &asn1::seq(&[
            &lazy_pdf_sign::time::asn1_time(spec.not_before),
            &lazy_pdf_sign::time::asn1_time(spec.not_after),
        ]),
        &subject,
        &spki,
        &asn1::explicit(3, &list),
    ]);
    let hash = if spec.sha1 { Hash::Sha1 } else { Hash::Sha256 };
    let raw = signer.sign_hash(&hash.digest(&tbs), hash).unwrap();
    let signature = if rsa_signer {
        raw
    } else {
        lazy_pdf_sign::alg::ecdsa_der(&raw)
    };
    let der = asn1::seq(&[&tbs, &sig_alg, &asn1::bit_string(&signature)]);
    let certificate = Certificate::from_der(&der).unwrap();
    Identity {
        certificate,
        chain: Vec::new(),
        key,
    }
}

/// A root, an intermediate under it and a leaf under that: the chain a signing test uses.
pub struct Pki {
    pub root: Identity,
    pub intermediate: Identity,
    pub leaf: Identity,
}

pub fn chain() -> Pki {
    let root = issue(None, rsa_key(0), &Spec::authority("Test Root"));
    let intermediate = issue(
        Some(&root),
        rsa_key(1),
        &Spec {
            serial: 2,
            ..Spec::authority("Test Intermediate")
        },
    );
    let leaf = issue(Some(&intermediate), rsa_key(2), &Spec::leaf("Ada Lovelace"));
    Pki {
        root,
        intermediate,
        leaf,
    }
}

/// A self-signed signing certificate on its own.
pub fn self_signed(name: &str, key: PrivateKey) -> Identity {
    issue(
        None,
        key,
        &Spec {
            ca: false,
            ..Spec::leaf(name)
        },
    )
}

/// An extension, critical or not.
pub fn ext(oid: &str, critical: bool, value: &[u8]) -> Vec<u8> {
    let flag = if critical {
        asn1::tlv(asn1::BOOLEAN, &[0xFF])
    } else {
        Vec::new()
    };
    asn1::seq(&[&asn1::oid(oid), &flag, &asn1::octet_string(value)])
}

/// A certificate with exactly the extensions given, signed by `signer` under `issuer_name`.
pub fn raw_cert(
    issuer_name: &[u8],
    signer: &dyn HashSigner,
    subject: &str,
    spki: &[u8],
    exts: Vec<Vec<u8>>,
    serial: i64,
) -> Certificate {
    Certificate::from_der(&raw_cert_der(
        issuer_name,
        signer,
        subject,
        spki,
        exts,
        serial,
    ))
    .unwrap()
}

pub fn raw_cert_der(
    issuer_name: &[u8],
    signer: &dyn HashSigner,
    subject: &str,
    spki: &[u8],
    exts: Vec<Vec<u8>>,
    serial: i64,
) -> Vec<u8> {
    let sig_alg = asn1::seq(&[&asn1::oid("1.2.840.113549.1.1.11"), &asn1::null()]);
    let list = asn1::seq(&exts.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let tbs = asn1::seq(&[
        &asn1::explicit(0, &asn1::int(2)),
        &asn1::int(serial),
        &sig_alg,
        issuer_name,
        &asn1::seq(&[
            &lazy_pdf_sign::time::asn1_time(super::SIGNING - 300 * super::DAY),
            &lazy_pdf_sign::time::asn1_time(super::SIGNING + 300 * super::DAY),
        ]),
        &name_of(subject, None),
        spki,
        &asn1::explicit(3, &list),
    ]);
    let raw = signer
        .sign_hash(&Hash::Sha256.digest(&tbs), Hash::Sha256)
        .unwrap();
    asn1::seq(&[&tbs, &sig_alg, &asn1::bit_string(&raw)])
}

/// The extensions of a plain signing leaf and of an authority.
pub fn leaf_exts() -> Vec<Vec<u8>> {
    vec![
        ext("2.5.29.19", true, &asn1::seq(&[])),
        ext("2.5.29.15", true, &asn1::tlv(asn1::BIT_STRING, &[6, 0xC0])),
    ]
}

pub fn authority_exts() -> Vec<Vec<u8>> {
    vec![
        ext(
            "2.5.29.19",
            true,
            &asn1::seq(&[&asn1::tlv(asn1::BOOLEAN, &[0xFF])]),
        ),
        ext("2.5.29.15", true, &asn1::tlv(asn1::BIT_STRING, &[1, 0x06])),
    ]
}
