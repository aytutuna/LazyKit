//! Digests, public keys, signature checks and signing keys, all on RustCrypto.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Sign, Pss};
use sha2::Digest;
use std::cell::Cell;
use std::sync::OnceLock;

use crate::asn1::{self, Reader};

pub mod oids {
    pub const DATA: &str = "1.2.840.113549.1.7.1";
    pub const SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
    pub const CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
    pub const MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
    pub const SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
    pub const SIGNING_CERTIFICATE_V2: &str = "1.2.840.113549.1.9.16.2.47";
    pub const SIGNING_CERTIFICATE: &str = "1.2.840.113549.1.9.16.2.12";
    pub const TIMESTAMP_TOKEN: &str = "1.2.840.113549.1.9.16.2.14";
    pub const REVOCATION_ARCHIVAL: &str = "1.2.840.113583.1.1.8";
    pub const TST_INFO: &str = "1.2.840.113549.1.9.16.1.4";
    pub const RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";
    pub const RSA_PSS: &str = "1.2.840.113549.1.1.10";
    pub const MGF1: &str = "1.2.840.113549.1.1.8";
    pub const EC_PUBLIC_KEY: &str = "1.2.840.10045.2.1";
    pub const P256: &str = "1.2.840.10045.3.1.7";
    pub const P384: &str = "1.3.132.0.34";
    pub const SHA1: &str = "1.3.14.3.2.26";
    pub const SHA256: &str = "2.16.840.1.101.3.4.2.1";
    pub const SHA384: &str = "2.16.840.1.101.3.4.2.2";
    pub const SHA512: &str = "2.16.840.1.101.3.4.2.3";
    pub const TIME_STAMPING: &str = "1.3.6.1.5.5.7.3.8";
    pub const OCSP_SIGNING: &str = "1.3.6.1.5.5.7.3.9";
    pub const EMAIL_PROTECTION: &str = "1.3.6.1.5.5.7.3.4";
    pub const PDF_SIGNING: &str = "1.2.840.113583.1.1.5";
    pub const MS_DOCUMENT_SIGNING: &str = "1.3.6.1.4.1.311.10.3.12";
    pub const ANY_PURPOSE: &str = "2.5.29.37.0";
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub fn oid(self) -> &'static str {
        match self {
            Hash::Sha1 => oids::SHA1,
            Hash::Sha256 => oids::SHA256,
            Hash::Sha384 => oids::SHA384,
            Hash::Sha512 => oids::SHA512,
        }
    }

    pub fn from_oid(oid: &str) -> Option<Hash> {
        match oid {
            oids::SHA1 => Some(Hash::Sha1),
            oids::SHA256 => Some(Hash::Sha256),
            oids::SHA384 => Some(Hash::Sha384),
            oids::SHA512 => Some(Hash::Sha512),
            _ => None,
        }
    }

    pub fn len(self) -> usize {
        match self {
            Hash::Sha1 => 20,
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        }
    }

    pub fn is_empty(self) -> bool {
        false
    }

    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        let mut h = Hasher::new(self);
        h.update(data);
        h.finish()
    }
}

thread_local! {
    static HASHED: Cell<usize> = const { Cell::new(0) };
}

/// The bytes this thread has hashed so far; tests count them to bound the work a check does.
pub fn hash_work() -> usize {
    HASHED.with(Cell::get)
}

/// Digests of one message, each made at most once.
#[derive(Debug, Default)]
pub struct Digests {
    slots: [OnceLock<Vec<u8>>; 4],
}

impl Digests {
    pub fn get(&self, hash: Hash, message: &[u8]) -> &[u8] {
        let i = match hash {
            Hash::Sha1 => 0,
            Hash::Sha256 => 1,
            Hash::Sha384 => 2,
            Hash::Sha512 => 3,
        };
        self.slots[i].get_or_init(|| hash.digest(message))
    }
}

pub enum Hasher {
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha384(sha2::Sha384),
    Sha512(sha2::Sha512),
}

impl Hasher {
    pub fn new(hash: Hash) -> Hasher {
        match hash {
            Hash::Sha1 => Hasher::Sha1(Digest::new()),
            Hash::Sha256 => Hasher::Sha256(Digest::new()),
            Hash::Sha384 => Hasher::Sha384(Digest::new()),
            Hash::Sha512 => Hasher::Sha512(Digest::new()),
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        HASHED.with(|c| c.set(c.get().saturating_add(data.len())));
        match self {
            Hasher::Sha1(h) => h.update(data),
            Hasher::Sha256(h) => h.update(data),
            Hasher::Sha384(h) => h.update(data),
            Hasher::Sha512(h) => h.update(data),
        }
    }

    pub fn finish(self) -> Vec<u8> {
        match self {
            Hasher::Sha1(h) => h.finalize().to_vec(),
            Hasher::Sha256(h) => h.finalize().to_vec(),
            Hasher::Sha384(h) => h.finalize().to_vec(),
            Hasher::Sha512(h) => h.finalize().to_vec(),
        }
    }
}

/// The scheme an RSA key signs with. ECDSA has one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RsaScheme {
    #[default]
    Pkcs1v15,
    Pss,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyKind {
    Rsa,
    P256,
    P384,
}

/// A key that signs a digest. The key may live elsewhere (a smart card, a platform key store, a remote service), so
/// the signing is a call the app can answer.
pub trait HashSigner {
    fn kind(&self) -> KeyKind;

    /// The scheme for RSA keys; ignored for EC keys.
    fn rsa_scheme(&self) -> RsaScheme {
        RsaScheme::Pkcs1v15
    }

    /// Signs `digest`, made with `hash`. An RSA signature as the scheme gives it; an ECDSA one as r followed by s, each
    /// as wide as the curve (IEEE P1363).
    fn sign_hash(&self, digest: &[u8], hash: Hash) -> Result<Vec<u8>, String>;
}

/// A key held in memory.
pub enum PrivateKey {
    Rsa(Box<rsa::PrivateKey>, RsaScheme),
    P256(p256::ecdsa::SigningKey),
    P384(p384::ecdsa::SigningKey),
}

impl PrivateKey {
    /// PKCS#8, PKCS#1 (RSA) or SEC1 (EC) in DER.
    pub fn from_der(der: &[u8]) -> Option<PrivateKey> {
        if let Ok(k) = rsa::PrivateKey::from_pkcs8_der(der) {
            return Some(PrivateKey::Rsa(Box::new(k), RsaScheme::Pkcs1v15));
        }
        if let Ok(k) = p256::ecdsa::SigningKey::from_pkcs8_der(der) {
            return Some(PrivateKey::P256(k));
        }
        if let Ok(k) = p384::ecdsa::SigningKey::from_pkcs8_der(der) {
            return Some(PrivateKey::P384(k));
        }
        if let Ok(k) = rsa::PrivateKey::from_pkcs1_der(der) {
            return Some(PrivateKey::Rsa(Box::new(k), RsaScheme::Pkcs1v15));
        }
        if let Ok(k) = p256::SecretKey::from_sec1_der(der) {
            return Some(PrivateKey::P256(k.into()));
        }
        if let Ok(k) = p384::SecretKey::from_sec1_der(der) {
            return Some(PrivateKey::P384(k.into()));
        }
        None
    }

    pub fn with_scheme(self, scheme: RsaScheme) -> PrivateKey {
        match self {
            PrivateKey::Rsa(k, _) => PrivateKey::Rsa(k, scheme),
            other => other,
        }
    }

    /// The SubjectPublicKeyInfo of this key.
    pub fn public_spki(&self) -> Vec<u8> {
        match self {
            PrivateKey::Rsa(k, _) => {
                use rsa::pkcs1::EncodeRsaPublicKey;
                let public = rsa::PublicKey::from(&**k);
                let bits = public
                    .to_pkcs1_der()
                    .map(|d| d.as_bytes().to_vec())
                    .unwrap_or_default();
                asn1::seq(&[
                    &asn1::seq(&[&asn1::oid(oids::RSA_ENCRYPTION), &asn1::null()]),
                    &asn1::bit_string(&bits),
                ])
            }
            PrivateKey::P256(k) => ec_spki(
                oids::P256,
                k.verifying_key().to_sec1_point(false).as_bytes(),
            ),
            PrivateKey::P384(k) => ec_spki(
                oids::P384,
                k.verifying_key().to_sec1_point(false).as_bytes(),
            ),
        }
    }

    /// The key as PKCS#8 DER.
    pub fn to_pkcs8(&self) -> Option<Vec<u8>> {
        use rsa::pkcs8::EncodePrivateKey;
        match self {
            PrivateKey::Rsa(k, _) => k.to_pkcs8_der().ok().map(|d| d.as_bytes().to_vec()),
            PrivateKey::P256(k) => k.to_pkcs8_der().ok().map(|d| d.as_bytes().to_vec()),
            PrivateKey::P384(k) => k.to_pkcs8_der().ok().map(|d| d.as_bytes().to_vec()),
        }
    }
}

fn ec_spki(curve: &str, point: &[u8]) -> Vec<u8> {
    asn1::seq(&[
        &asn1::seq(&[&asn1::oid(oids::EC_PUBLIC_KEY), &asn1::oid(curve)]),
        &asn1::bit_string(point),
    ])
}

impl HashSigner for PrivateKey {
    fn kind(&self) -> KeyKind {
        match self {
            PrivateKey::Rsa(..) => KeyKind::Rsa,
            PrivateKey::P256(_) => KeyKind::P256,
            PrivateKey::P384(_) => KeyKind::P384,
        }
    }

    fn rsa_scheme(&self) -> RsaScheme {
        match self {
            PrivateKey::Rsa(_, s) => *s,
            _ => RsaScheme::Pkcs1v15,
        }
    }

    fn sign_hash(&self, digest: &[u8], hash: Hash) -> Result<Vec<u8>, String> {
        match self {
            PrivateKey::Rsa(k, scheme) => {
                let mut rng = getrandom::SysRng;
                let result = match (scheme, hash) {
                    (RsaScheme::Pkcs1v15, Hash::Sha1) => {
                        k.sign_with_rng(&mut rng, Pkcs1v15Sign::new::<sha1::Sha1>(), digest)
                    }
                    (RsaScheme::Pkcs1v15, Hash::Sha256) => {
                        k.sign_with_rng(&mut rng, Pkcs1v15Sign::new::<sha2::Sha256>(), digest)
                    }
                    (RsaScheme::Pkcs1v15, Hash::Sha384) => {
                        k.sign_with_rng(&mut rng, Pkcs1v15Sign::new::<sha2::Sha384>(), digest)
                    }
                    (RsaScheme::Pkcs1v15, Hash::Sha512) => {
                        k.sign_with_rng(&mut rng, Pkcs1v15Sign::new::<sha2::Sha512>(), digest)
                    }
                    (RsaScheme::Pss, Hash::Sha1) => {
                        k.sign_with_rng(&mut rng, Pss::<sha1::Sha1>::new_with_salt(20), digest)
                    }
                    (RsaScheme::Pss, Hash::Sha256) => {
                        k.sign_with_rng(&mut rng, Pss::<sha2::Sha256>::new_with_salt(32), digest)
                    }
                    (RsaScheme::Pss, Hash::Sha384) => {
                        k.sign_with_rng(&mut rng, Pss::<sha2::Sha384>::new_with_salt(48), digest)
                    }
                    (RsaScheme::Pss, Hash::Sha512) => {
                        k.sign_with_rng(&mut rng, Pss::<sha2::Sha512>::new_with_salt(64), digest)
                    }
                };
                result.map_err(|e| e.to_string())
            }
            PrivateKey::P256(_) if digest.len() < 16 => {
                Err("digest too short for the curve".into())
            }
            PrivateKey::P384(_) if digest.len() < 24 => {
                Err("digest too short for the curve".into())
            }
            PrivateKey::P256(k) => {
                let sig: p256::ecdsa::Signature =
                    k.sign_prehash(digest).map_err(|e| e.to_string())?;
                Ok(sig.to_bytes().to_vec())
            }
            PrivateKey::P384(k) => {
                let sig: p384::ecdsa::Signature =
                    k.sign_prehash(digest).map_err(|e| e.to_string())?;
                Ok(sig.to_bytes().to_vec())
            }
        }
    }
}

/// A signature in P1363 form (r then s) as the DER SEQUENCE of two INTEGERs CMS carries.
pub fn ecdsa_der(p1363: &[u8]) -> Vec<u8> {
    let half = p1363.len() / 2;
    asn1::seq(&[&asn1::uint(&p1363[..half]), &asn1::uint(&p1363[half..])])
}

/// What a signature check found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Check {
    Ok,
    Bad,
    Unsupported,
}

#[derive(Clone, Debug)]
pub enum PublicKey {
    Rsa(Box<rsa::PublicKey>),
    P256(p256::ecdsa::VerifyingKey),
    P384(p384::ecdsa::VerifyingKey),
    /// A curve or key type nothing here checks; `weak` marks the small curves.
    Other {
        weak: bool,
    },
}

/// The largest RSA modulus a signature is checked against; a bigger key costs more to use than it is worth.
const MAX_RSA_BITS: usize = 4096;

/// An RSA public key of any size: a modulus over [`MAX_RSA_BITS`] is a key nothing here checks, and a small one loads
/// so that it reports as weak instead of failing.
fn rsa_key(pkcs1: &[u8]) -> Option<PublicKey> {
    let outer = asn1::parse_one(pkcs1)?;
    if outer.tag != asn1::SEQUENCE || outer.raw.len() != pkcs1.len() {
        return None;
    }
    let mut r = outer.children();
    let n = r.take()?.uint_bytes()?;
    let e = r.take()?.uint_bytes()?;
    if r.take().is_some() {
        return None;
    }
    if n.len() > MAX_RSA_BITS / 8 + 1 {
        return Some(PublicKey::Other { weak: false });
    }
    let n = rsa::BoxedUint::from_be_slice(n, n.len() as u32 * 8).ok()?;
    let e = rsa::BoxedUint::from_be_slice(e, e.len() as u32 * 8).ok()?;
    match rsa::PublicKey::new_with_size_limits(n, e, 1..=MAX_RSA_BITS) {
        Ok(k) => Some(PublicKey::Rsa(Box::new(k))),
        Err(rsa::Error::ModulusTooLarge) => Some(PublicKey::Other { weak: false }),
        Err(_) => None,
    }
}

const SMALL_CURVES: [&str; 24] = [
    "1.2.840.10045.3.1.1",
    "1.2.840.10045.3.1.2",
    "1.2.840.10045.3.1.3",
    "1.3.132.0.1",
    "1.3.132.0.2",
    "1.3.132.0.4",
    "1.3.132.0.5",
    "1.3.132.0.6",
    "1.3.132.0.7",
    "1.3.132.0.8",
    "1.3.132.0.9",
    "1.3.132.0.15",
    "1.3.132.0.22",
    "1.3.132.0.23",
    "1.3.132.0.24",
    "1.3.132.0.25",
    "1.3.132.0.28",
    "1.3.132.0.29",
    "1.3.132.0.30",
    "1.3.132.0.31",
    "1.3.36.3.3.2.8.1.1.1",
    "1.3.36.3.3.2.8.1.1.2",
    "1.3.36.3.3.2.8.1.1.3",
    "1.3.36.3.3.2.8.1.1.4",
];

impl PublicKey {
    /// Reads a SubjectPublicKeyInfo.
    pub fn from_spki(spki: &[u8]) -> Option<PublicKey> {
        let outer = asn1::parse_one(spki)?;
        let mut r = outer.children();
        let alg = r.take()?;
        let bits = r.take()?.bit_string()?;
        let mut a = alg.children();
        let key_oid = a.take()?.oid()?;
        match key_oid.as_str() {
            oids::RSA_ENCRYPTION => rsa_key(bits),
            oids::EC_PUBLIC_KEY => {
                let curve = a.take()?.oid()?;
                match curve.as_str() {
                    oids::P256 => p256::ecdsa::VerifyingKey::from_sec1_bytes(bits)
                        .ok()
                        .map(PublicKey::P256),
                    oids::P384 => p384::ecdsa::VerifyingKey::from_sec1_bytes(bits)
                        .ok()
                        .map(PublicKey::P384),
                    other => Some(PublicKey::Other {
                        weak: SMALL_CURVES.contains(&other),
                    }),
                }
            }
            _ => Some(PublicKey::Other { weak: false }),
        }
    }

    /// A key too small to rely on: RSA under 2048 bits, or a small curve.
    pub fn is_weak(&self) -> bool {
        match self {
            PublicKey::Rsa(k) => k.n().bit_width() < 2048,
            PublicKey::Other { weak } => *weak,
            _ => false,
        }
    }

    /// Checks `signature` over `message`. `signature_oid` and its parameters are the algorithm of the SignerInfo or the
    /// certificate; a bare key algorithm takes its digest from `fallback`.
    pub fn verify(
        &self,
        signature_oid: &str,
        params: &[u8],
        fallback: Hash,
        message: &[u8],
        signature: &[u8],
    ) -> Check {
        self.verify_with(
            signature_oid,
            params,
            fallback,
            &Digests::default(),
            message,
            signature,
        )
    }

    /// Like [`PublicKey::verify`], taking the digest of `message` from `digests`, which must belong to `message`.
    pub fn verify_with(
        &self,
        signature_oid: &str,
        params: &[u8],
        fallback: Hash,
        digests: &Digests,
        message: &[u8],
        signature: &[u8],
    ) -> Check {
        let (scheme, hash, pss_salt) = match signature_algorithm(signature_oid, params, fallback) {
            Some(x) => x,
            None => return Check::Unsupported,
        };
        let digest = digests.get(hash, message);
        self.verify_digest(scheme, hash, pss_salt, digest, signature)
    }

    /// Like [`PublicKey::verify`], over a digest already made with `fallback` (or with the digest the algorithm names,
    /// which must then be `fallback`).
    pub fn verify_prehashed(
        &self,
        signature_oid: &str,
        params: &[u8],
        fallback: Hash,
        digest: &[u8],
        signature: &[u8],
    ) -> Check {
        match signature_algorithm(signature_oid, params, fallback) {
            Some((scheme, hash, salt)) if hash == fallback && digest.len() == hash.len() => {
                self.verify_digest(scheme, hash, salt, digest, signature)
            }
            _ => Check::Unsupported,
        }
    }

    fn verify_digest(
        &self,
        scheme: Scheme,
        hash: Hash,
        salt: usize,
        digest: &[u8],
        signature: &[u8],
    ) -> Check {
        match (self, scheme) {
            (PublicKey::Rsa(k), Scheme::Pkcs1) => {
                let ok = match hash {
                    Hash::Sha1 => k.verify(Pkcs1v15Sign::new::<sha1::Sha1>(), digest, signature),
                    Hash::Sha256 => {
                        k.verify(Pkcs1v15Sign::new::<sha2::Sha256>(), digest, signature)
                    }
                    Hash::Sha384 => {
                        k.verify(Pkcs1v15Sign::new::<sha2::Sha384>(), digest, signature)
                    }
                    Hash::Sha512 => {
                        k.verify(Pkcs1v15Sign::new::<sha2::Sha512>(), digest, signature)
                    }
                };
                if ok.is_ok() { Check::Ok } else { Check::Bad }
            }
            (PublicKey::Rsa(k), Scheme::Pss) => {
                let ok = match hash {
                    Hash::Sha1 => {
                        k.verify(Pss::<sha1::Sha1>::new_with_salt(salt), digest, signature)
                    }
                    Hash::Sha256 => {
                        k.verify(Pss::<sha2::Sha256>::new_with_salt(salt), digest, signature)
                    }
                    Hash::Sha384 => {
                        k.verify(Pss::<sha2::Sha384>::new_with_salt(salt), digest, signature)
                    }
                    Hash::Sha512 => {
                        k.verify(Pss::<sha2::Sha512>::new_with_salt(salt), digest, signature)
                    }
                };
                if ok.is_ok() { Check::Ok } else { Check::Bad }
            }
            (PublicKey::P256(_), Scheme::Ecdsa) if digest.len() < 16 => Check::Bad,
            (PublicKey::P384(_), Scheme::Ecdsa) if digest.len() < 24 => Check::Bad,
            (PublicKey::P256(k), Scheme::Ecdsa) => {
                match p256::ecdsa::Signature::from_der(signature) {
                    Ok(s) if k.verify_prehash(digest, &s).is_ok() => Check::Ok,
                    _ => Check::Bad,
                }
            }
            (PublicKey::P384(k), Scheme::Ecdsa) => {
                match p384::ecdsa::Signature::from_der(signature) {
                    Ok(s) if k.verify_prehash(digest, &s).is_ok() => Check::Ok,
                    _ => Check::Bad,
                }
            }
            (PublicKey::Other { .. }, _) => Check::Unsupported,
            _ => Check::Bad,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Pkcs1,
    Pss,
    Ecdsa,
}

/// A signature algorithm made with SHA-1 or MD5.
pub fn is_weak_signature(oid: &str) -> bool {
    matches!(
        oid,
        "1.2.840.113549.1.1.5"
            | "1.2.840.10045.4.1"
            | "1.2.840.113549.1.1.4"
            | "1.2.840.113549.1.1.2"
    )
}

/// The scheme, the digest and the PSS salt length a signature algorithm names.
fn signature_algorithm(oid: &str, params: &[u8], fallback: Hash) -> Option<(Scheme, Hash, usize)> {
    let table = [
        ("1.2.840.113549.1.1.5", Scheme::Pkcs1, Hash::Sha1),
        ("1.2.840.113549.1.1.11", Scheme::Pkcs1, Hash::Sha256),
        ("1.2.840.113549.1.1.12", Scheme::Pkcs1, Hash::Sha384),
        ("1.2.840.113549.1.1.13", Scheme::Pkcs1, Hash::Sha512),
        ("1.2.840.10045.4.1", Scheme::Ecdsa, Hash::Sha1),
        ("1.2.840.10045.4.3.2", Scheme::Ecdsa, Hash::Sha256),
        ("1.2.840.10045.4.3.3", Scheme::Ecdsa, Hash::Sha384),
        ("1.2.840.10045.4.3.4", Scheme::Ecdsa, Hash::Sha512),
    ];
    if let Some((_, s, h)) = table.iter().find(|(o, _, _)| *o == oid) {
        return Some((*s, *h, 0));
    }
    match oid {
        oids::RSA_ENCRYPTION => Some((Scheme::Pkcs1, fallback, 0)),
        oids::EC_PUBLIC_KEY => Some((Scheme::Ecdsa, fallback, 0)),
        oids::RSA_PSS => pss_parameters(params).map(|(h, s)| (Scheme::Pss, h, s)),
        _ => None,
    }
}

/// RSASSA-PSS-params (RFC 4055): the digest, an MGF1 over the same digest, and the salt length (default 20).
fn pss_parameters(params: &[u8]) -> Option<(Hash, usize)> {
    let mut hash = Hash::Sha1;
    let mut mgf = Hash::Sha1;
    let mut salt = 20usize;
    if let Some(top) = asn1::parse_one(params) {
        let mut fields = top.children();
        while let Some(f) = fields.take() {
            let inner = f.children().take();
            match f.tag & 0x1F {
                0 => hash = Hash::from_oid(&inner?.children().take()?.oid()?)?,
                1 => {
                    let mut m = inner?.children();
                    if m.take()?.oid()? != oids::MGF1 {
                        return None;
                    }
                    mgf = Hash::from_oid(&m.take()?.children().take()?.oid()?)?;
                }
                2 => salt = usize::try_from(inner?.small_int()?).ok()?,
                _ => {}
            }
        }
    }
    if mgf != hash || salt > 1024 {
        return None;
    }
    Some((hash, salt))
}

/// The parameters of a PSS signature for the SignerInfo: SHA-n, MGF1 with SHA-n, a salt as long as the digest.
pub fn pss_algorithm(hash: Hash) -> Vec<u8> {
    let h = asn1::seq(&[&asn1::oid(hash.oid()), &asn1::null()]);
    let mgf = asn1::seq(&[&asn1::oid(oids::MGF1), &h]);
    let params = asn1::seq(&[
        &asn1::explicit(0, &h),
        &asn1::explicit(1, &mgf),
        &asn1::explicit(2, &asn1::int(hash.len() as i64)),
    ]);
    asn1::seq(&[&asn1::oid(oids::RSA_PSS), &params])
}

/// Reads the AlgorithmIdentifier at the front of `r`: its OID and the raw bytes of its parameters.
pub fn algorithm_identifier(r: &mut Reader<'_>) -> Option<(String, Vec<u8>)> {
    let alg = r.take()?;
    let mut inner = alg.children();
    let oid = inner.take()?.oid()?;
    let params = inner.take().map(|t| t.raw.to_vec()).unwrap_or_default();
    Some((oid, params))
}

/// The system's random numbers, as the generator the RSA and curve crates take.
pub fn rng() -> rand_core::UnwrapErr<getrandom::SysRng> {
    rand_core::UnwrapErr(getrandom::SysRng)
}

/// Fills `buf` from the system's random numbers.
pub fn random_bytes(buf: &mut [u8]) {
    getrandom::fill(buf).expect("the system has random numbers");
}
