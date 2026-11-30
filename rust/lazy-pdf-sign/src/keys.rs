//! Identities: a certificate with its key, read from and written to PKCS#12, and the personal certificate "Make a certificate"
//! creates.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use cipher::block_padding::Pkcs7;
use cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use hmac::{Hmac, Mac};
use sha2::Digest;
use std::cell::Cell;
use zeroize::Zeroizing;

use crate::alg::{Hash, HashSigner, PrivateKey, RsaScheme, oids};
use crate::asn1::{self, Tlv};
use crate::cert::{self, Certificate};

const ITERATIONS: u32 = 100_000;
/// Bigger counts in a file are refused: the file would make opening it a long job.
const MAX_ITERATIONS: u32 = 5_000_000;
/// Key derivation rounds a whole file may ask for, in all its bags and its MAC together; a file that asks for more is refused
/// before it keeps the reader busy.
const MAX_TOTAL_WORK: u64 = 4_000_000;

const OID_DATA: &str = oids::DATA;
const OID_ENCRYPTED_DATA: &str = "1.2.840.113549.1.7.6";
const OID_KEY_BAG: &str = "1.2.840.113549.1.12.10.1.1";
const OID_SHROUDED_KEY_BAG: &str = "1.2.840.113549.1.12.10.1.2";
const OID_CERT_BAG: &str = "1.2.840.113549.1.12.10.1.3";
const OID_X509_CERT: &str = "1.2.840.113549.1.9.22.1";
const OID_LOCAL_KEY_ID: &str = "1.2.840.113549.1.9.21";
const OID_FRIENDLY_NAME: &str = "1.2.840.113549.1.9.20";
const OID_PBES2: &str = "1.2.840.113549.1.5.13";
const OID_PBKDF2: &str = "1.2.840.113549.1.5.12";
const OID_AES128_CBC: &str = "2.16.840.1.101.3.4.1.2";
const OID_AES256_CBC: &str = "2.16.840.1.101.3.4.1.42";
const OID_HMAC_SHA1: &str = "1.2.840.113549.2.7";
const OID_HMAC_SHA256: &str = "1.2.840.113549.2.9";
const OID_HMAC_SHA384: &str = "1.2.840.113549.2.10";
const OID_HMAC_SHA512: &str = "1.2.840.113549.2.11";
const KDF_KEY: u8 = 1;
const KDF_IV: u8 = 2;
const KDF_MAC: u8 = 3;
const OID_PBE_SHA1_3DES: &str = "1.2.840.113549.1.12.1.3";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    /// Not a PKCS#12 file, or damaged.
    Format,
    /// The password does not open it.
    Password,
    /// An encryption this reader does not have (RC2, RC4).
    Unsupported(String),
    /// The file holds no certificate with a key.
    NoKey,
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for KeyError {}

/// A certificate with its key and the other certificates the file carries.
pub struct Identity {
    pub certificate: Certificate,
    pub chain: Vec<Certificate>,
    pub key: PrivateKey,
}

impl Identity {
    /// Reads a PKCS#12 file; its MAC is checked first, so a wrong password is told from a damaged file.
    pub fn from_pkcs12(data: &[u8], password: &str) -> Result<Identity, KeyError> {
        let pfx = asn1::parse_one(data).ok_or(KeyError::Format)?;
        let mut r = pfx.children();
        if r.take_if(asn1::INTEGER).and_then(|v| v.small_int()) != Some(3) {
            return Err(KeyError::Format);
        }
        let auth = r.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
        let mut a = auth.children();
        if a.take().and_then(|t| t.oid()).as_deref() != Some(OID_DATA) {
            return Err(KeyError::Format);
        }
        let wrapped = a.take().ok_or(KeyError::Format)?;
        let work = Cell::new(MAX_TOTAL_WORK);
        let safe_bytes = wrapped
            .children()
            .take()
            .and_then(|t| t.octets().map(|o| o.into_owned()))
            .ok_or(KeyError::Format)?;
        if let Some(mac) = r.take_if(asn1::SEQUENCE) {
            check_mac(mac, &safe_bytes, password, &work)?;
        }

        let safe = asn1::parse_one(&safe_bytes).ok_or(KeyError::Format)?;
        let mut contents = safe.children();
        let mut key: Option<(PrivateKey, Vec<u8>)> = None;
        let mut certificates: Vec<(Certificate, Vec<u8>)> = Vec::new();
        while let Some(info) = contents.next() {
            let info = info.ok_or(KeyError::Format)?;
            let mut i = info.children();
            let kind = i.take().and_then(|t| t.oid()).ok_or(KeyError::Format)?;
            let body = i.take().ok_or(KeyError::Format)?;
            let inner = body.children().take().ok_or(KeyError::Format)?;
            let bags_bytes = match kind.as_str() {
                OID_DATA => Zeroizing::new(inner.octets().ok_or(KeyError::Format)?.into_owned()),
                OID_ENCRYPTED_DATA => {
                    let mut e = inner.children();
                    e.take_if(asn1::INTEGER).ok_or(KeyError::Format)?;
                    let eci = e.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
                    let mut c = eci.children();
                    c.take().ok_or(KeyError::Format)?;
                    let alg = c.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
                    let encrypted = c.take().ok_or(KeyError::Format)?;
                    let bytes = encrypted.octets().ok_or(KeyError::Format)?;
                    decrypt(alg, &bytes, password, &work)?
                }
                _ => continue,
            };
            let bags = asn1::parse_one(&bags_bytes).ok_or(KeyError::Format)?;
            let mut list = bags.children();
            while let Some(bag) = list.next() {
                let bag = bag.ok_or(KeyError::Format)?;
                let mut b = bag.children();
                let id = b.take().and_then(|t| t.oid()).ok_or(KeyError::Format)?;
                let value = b.take().ok_or(KeyError::Format)?;
                let local_id = b.take().map(local_key_id).unwrap_or_default();
                let inner = value.children().take().ok_or(KeyError::Format)?;
                match id.as_str() {
                    OID_KEY_BAG => {
                        key = Some((
                            PrivateKey::from_der(inner.raw).ok_or(KeyError::Format)?,
                            local_id,
                        ));
                    }
                    OID_SHROUDED_KEY_BAG => {
                        let mut s = inner.children();
                        let alg = s.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
                        let encrypted = s
                            .take()
                            .and_then(|t| t.octets().map(|o| o.into_owned()))
                            .ok_or(KeyError::Format)?;
                        let plain = decrypt(alg, &encrypted, password, &work)?;
                        key = Some((
                            PrivateKey::from_der(&plain).ok_or(KeyError::Format)?,
                            local_id,
                        ));
                    }
                    OID_CERT_BAG => {
                        let mut c = inner.children();
                        if c.take().and_then(|t| t.oid()).as_deref() != Some(OID_X509_CERT) {
                            continue;
                        }
                        let der = c
                            .take()
                            .and_then(|t| t.children().take())
                            .and_then(|t| t.octets().map(|o| o.into_owned()));
                        if let Some(cert) = der.and_then(|d| Certificate::from_der(&d)) {
                            certificates.push((cert, local_id));
                        }
                    }
                    _ => {}
                }
            }
        }
        let (key, key_id) = key.ok_or(KeyError::NoKey)?;
        let spki = key.public_spki();
        let position = certificates
            .iter()
            .position(|(c, id)| {
                c.spki() == spki.as_slice() || (!key_id.is_empty() && *id == key_id)
            })
            .ok_or(KeyError::NoKey)?;
        let (certificate, _) = certificates.remove(position);
        let chain = certificates.into_iter().map(|(c, _)| c).collect();
        Ok(Identity {
            certificate,
            chain,
            key,
        })
    }

    /// The identity as a PKCS#12 file protected by `password`: AES-256 with PBKDF2 and SHA-256, and a SHA-256 MAC.
    pub fn to_pkcs12(&self, password: &str) -> Option<Vec<u8>> {
        let key_der = Zeroizing::new(self.key.to_pkcs8()?);
        let local_id = Hash::Sha1.digest(&self.certificate.der);
        let attributes = |name: &str| {
            let utf16: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
            asn1::set_of(vec![
                asn1::seq(&[
                    &asn1::oid(OID_LOCAL_KEY_ID),
                    &asn1::set_of(vec![asn1::octet_string(&local_id)]),
                ]),
                asn1::seq(&[
                    &asn1::oid(OID_FRIENDLY_NAME),
                    &asn1::set_of(vec![asn1::tlv(0x1E, &utf16)]),
                ]),
            ])
        };
        let name = self.certificate.common_name().unwrap_or_default();

        let mut cert_bags = Vec::new();
        for (i, c) in std::iter::once(&self.certificate)
            .chain(self.chain.iter())
            .enumerate()
        {
            let cert_bag = asn1::seq(&[
                &asn1::oid(OID_X509_CERT),
                &asn1::explicit(0, &asn1::octet_string(&c.der)),
            ]);
            let mut parts = vec![asn1::oid(OID_CERT_BAG), asn1::explicit(0, &cert_bag)];
            if i == 0 {
                parts.push(attributes(&name));
            }
            cert_bags.push(asn1::seq(
                &parts.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            ));
        }
        let cert_safe = asn1::seq(&cert_bags.iter().map(Vec::as_slice).collect::<Vec<_>>());
        let (params, encrypted) = encrypt_pbes2(&cert_safe, password)?;
        let encrypted_content =
            asn1::seq(&[&asn1::oid(OID_DATA), &params, &asn1::tlv(0x80, &encrypted)]);
        let encrypted_data = asn1::seq(&[&asn1::int(0), &encrypted_content]);
        let cert_info = asn1::seq(&[
            &asn1::oid(OID_ENCRYPTED_DATA),
            &asn1::explicit(0, &encrypted_data),
        ]);

        let (key_params, key_encrypted) = encrypt_pbes2(&key_der, password)?;
        let shrouded = asn1::seq(&[&key_params, &asn1::octet_string(&key_encrypted)]);
        let key_bag = asn1::seq(&[
            &asn1::oid(OID_SHROUDED_KEY_BAG),
            &asn1::explicit(0, &shrouded),
            &attributes(&name),
        ]);
        let key_safe = asn1::seq(&[&key_bag]);
        let key_info = asn1::seq(&[
            &asn1::oid(OID_DATA),
            &asn1::explicit(0, &asn1::octet_string(&key_safe)),
        ]);

        let auth_safe = asn1::seq(&[&cert_info, &key_info]);
        let auth_info = asn1::seq(&[
            &asn1::oid(OID_DATA),
            &asn1::explicit(0, &asn1::octet_string(&auth_safe)),
        ]);

        let mut salt = [0u8; 16];
        crate::alg::random_bytes(&mut salt);
        let mac_key = kdf(Hash::Sha256, password, &salt, KDF_MAC, ITERATIONS, 32);
        let digest = {
            let mut mac = <Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(&mac_key).ok()?;
            mac.update(&auth_safe);
            mac.finalize().into_bytes()
        };
        let mac_data = asn1::seq(&[
            &asn1::seq(&[
                &asn1::seq(&[&asn1::oid(oids::SHA256), &asn1::null()]),
                &asn1::octet_string(&digest),
            ]),
            &asn1::octet_string(&salt),
            &asn1::int(i64::from(ITERATIONS)),
        ]);
        Some(asn1::seq(&[&asn1::int(3), &auth_info, &mac_data]))
    }
}

/// Takes `rounds` from the file's allowance of key derivation work.
fn spend(work: &Cell<u64>, rounds: u32) -> Result<(), KeyError> {
    let left = work
        .get()
        .checked_sub(u64::from(rounds))
        .ok_or(KeyError::Format)?;
    work.set(left);
    Ok(())
}

fn local_key_id(attributes: Tlv<'_>) -> Vec<u8> {
    let mut r = attributes.children();
    while let Some(Some(attr)) = r.next() {
        let mut p = attr.children();
        if p.take().and_then(|t| t.oid()).as_deref() == Some(OID_LOCAL_KEY_ID)
            && let Some(values) = p.take()
            && let Some(v) = values
                .children()
                .take()
                .and_then(|t| t.octets().map(|o| o.into_owned()))
        {
            return v;
        }
    }
    Vec::new()
}

fn check_mac(
    mac: Tlv<'_>,
    safe_bytes: &[u8],
    password: &str,
    work: &Cell<u64>,
) -> Result<(), KeyError> {
    let mut m = mac.children();
    let digest_info = m.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
    let salt = m
        .take()
        .and_then(|t| t.octets().map(|o| o.into_owned()))
        .ok_or(KeyError::Format)?;
    let iterations = m
        .take_if(asn1::INTEGER)
        .and_then(|t| t.small_int())
        .unwrap_or(1);
    if !(1..=i64::from(MAX_ITERATIONS)).contains(&iterations) {
        return Err(KeyError::Format);
    }
    let mut d = digest_info.children();
    let alg = d.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
    let expected = d
        .take()
        .and_then(|t| t.octets().map(|o| o.into_owned()))
        .ok_or(KeyError::Format)?;
    let hash = Hash::from_oid(
        &alg.children()
            .take()
            .and_then(|t| t.oid())
            .ok_or(KeyError::Format)?,
    )
    .ok_or_else(|| KeyError::Unsupported("MAC".into()))?;
    let iterations = iterations as u32;
    spend(work, iterations)?;
    let computed = mac_of(hash, password, &salt, iterations, safe_bytes).ok_or(KeyError::Format)?;
    if crate::cms::ct_eq(&computed, &expected) {
        Ok(())
    } else {
        Err(KeyError::Password)
    }
}

macro_rules! hmac_over {
    ($hash:expr, $digest:ty, $password:expr, $salt:expr, $iterations:expr, $data:expr) => {{
        let key = kdf(
            $hash,
            $password,
            $salt,
            KDF_MAC,
            $iterations,
            <$digest as Digest>::output_size(),
        );
        let mut mac = <Hmac<$digest> as hmac::KeyInit>::new_from_slice(&key).ok()?;
        mac.update($data);
        Some(mac.finalize().into_bytes().to_vec())
    }};
}

fn mac_of(
    hash: Hash,
    password: &str,
    salt: &[u8],
    iterations: u32,
    data: &[u8],
) -> Option<Vec<u8>> {
    match hash {
        Hash::Sha1 => hmac_over!(Hash::Sha1, sha1::Sha1, password, salt, iterations, data),
        Hash::Sha256 => hmac_over!(Hash::Sha256, sha2::Sha256, password, salt, iterations, data),
        Hash::Sha384 => hmac_over!(Hash::Sha384, sha2::Sha384, password, salt, iterations, data),
        Hash::Sha512 => hmac_over!(Hash::Sha512, sha2::Sha512, password, salt, iterations, data),
    }
}

/// PBES2 or the PKCS#12 3DES encryption, read from an AlgorithmIdentifier.
fn decrypt(
    alg: Tlv<'_>,
    data: &[u8],
    password: &str,
    work: &Cell<u64>,
) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    let mut a = alg.children();
    let oid = a.take().and_then(|t| t.oid()).ok_or(KeyError::Format)?;
    let params = a.take().ok_or(KeyError::Format)?;
    match oid.as_str() {
        OID_PBES2 => decrypt_pbes2(params, data, password, work),
        OID_PBE_SHA1_3DES => {
            let mut p = params.children();
            let salt = p
                .take()
                .and_then(|t| t.octets().map(|o| o.into_owned()))
                .ok_or(KeyError::Format)?;
            let iterations = p
                .take_if(asn1::INTEGER)
                .and_then(|t| t.small_int())
                .ok_or(KeyError::Format)?;
            if !(1..=i64::from(MAX_ITERATIONS)).contains(&iterations) {
                return Err(KeyError::Format);
            }
            // The key (24 bytes, two blocks of SHA-1) and the starting value (one block).
            spend(work, (iterations as u32).saturating_mul(3))?;
            let key = kdf(Hash::Sha1, password, &salt, KDF_KEY, iterations as u32, 24);
            let iv = kdf(Hash::Sha1, password, &salt, KDF_IV, iterations as u32, 8);
            use cipher::{BlockModeDecrypt, KeyIvInit};
            let cipher = cbc::Decryptor::<des::TdesEde3>::new_from_slices(&key, &iv)
                .map_err(|_| KeyError::Format)?;
            // A wrong password mostly shows as bad padding, which the MAC has already caught when there is one.
            cipher
                .decrypt_padded_vec::<Pkcs7>(data)
                .map(Zeroizing::new)
                .map_err(|_| KeyError::Password)
        }
        other => Err(KeyError::Unsupported(other.to_string())),
    }
}

fn decrypt_pbes2(
    params: Tlv<'_>,
    data: &[u8],
    password: &str,
    work: &Cell<u64>,
) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    let mut p = params.children();
    let kdf = p.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
    let scheme = p.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
    let mut k = kdf.children();
    if k.take().and_then(|t| t.oid()).as_deref() != Some(OID_PBKDF2) {
        return Err(KeyError::Unsupported("key derivation".into()));
    }
    let kp = k.take_if(asn1::SEQUENCE).ok_or(KeyError::Format)?;
    let mut f = kp.children();
    let salt = f
        .take()
        .and_then(|t| t.octets().map(|o| o.into_owned()))
        .ok_or(KeyError::Format)?;
    let iterations = f
        .take_if(asn1::INTEGER)
        .and_then(|t| t.small_int())
        .ok_or(KeyError::Format)?;
    if !(1..=i64::from(MAX_ITERATIONS)).contains(&iterations) {
        return Err(KeyError::Format);
    }
    let mut key_length = None;
    let mut prf = OID_HMAC_SHA1.to_string();
    while let Some(t) = f.take() {
        if t.tag == asn1::INTEGER {
            key_length = t.small_int();
        } else if t.tag == asn1::SEQUENCE {
            prf = t
                .children()
                .take()
                .and_then(|o| o.oid())
                .ok_or(KeyError::Format)?;
        }
    }
    let mut s = scheme.children();
    let cipher_oid = s.take().and_then(|t| t.oid()).ok_or(KeyError::Format)?;
    let iv = s
        .take()
        .and_then(|t| t.octets().map(|o| o.into_owned()))
        .ok_or(KeyError::Format)?;
    let length = match cipher_oid.as_str() {
        OID_AES128_CBC => 16,
        OID_AES256_CBC => 32,
        other => return Err(KeyError::Unsupported(other.to_string())),
    };
    if key_length.is_some_and(|l| l != length as i64) {
        return Err(KeyError::Format);
    }
    spend(work, pbkdf2_cost(&prf, length, iterations as u32))?;
    let key = pbkdf2_key(&prf, password.as_bytes(), &salt, iterations as u32, length)?;
    let plain = if length == 16 {
        cbc::Decryptor::<aes::Aes128>::new_from_slices(&key, &iv)
            .map_err(|_| KeyError::Format)?
            .decrypt_padded_vec::<Pkcs7>(data)
    } else {
        cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &iv)
            .map_err(|_| KeyError::Format)?
            .decrypt_padded_vec::<Pkcs7>(data)
    };
    plain.map(Zeroizing::new).map_err(|_| KeyError::Password)
}

/// The rounds PBKDF2 does for a key of `length` bytes: all of them again for each block of output the hash gives.
fn pbkdf2_cost(prf: &str, length: usize, rounds: u32) -> u32 {
    let block = match prf {
        OID_HMAC_SHA1 => 20,
        OID_HMAC_SHA384 => 48,
        OID_HMAC_SHA512 => 64,
        _ => 32,
    };
    rounds.saturating_mul(length.div_ceil(block) as u32)
}

fn pbkdf2_key(
    prf: &str,
    password: &[u8],
    salt: &[u8],
    rounds: u32,
    length: usize,
) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    let mut out = Zeroizing::new(vec![0u8; length]);
    let ok = match prf {
        OID_HMAC_SHA1 => pbkdf2::pbkdf2::<Hmac<sha1::Sha1>>(password, salt, rounds, &mut out),
        OID_HMAC_SHA256 => pbkdf2::pbkdf2::<Hmac<sha2::Sha256>>(password, salt, rounds, &mut out),
        OID_HMAC_SHA384 => pbkdf2::pbkdf2::<Hmac<sha2::Sha384>>(password, salt, rounds, &mut out),
        OID_HMAC_SHA512 => pbkdf2::pbkdf2::<Hmac<sha2::Sha512>>(password, salt, rounds, &mut out),
        other => return Err(KeyError::Unsupported(other.to_string())),
    };
    ok.map_err(|_| KeyError::Format)?;
    Ok(out)
}

/// AES-256-CBC under PBKDF2 with SHA-256: the AlgorithmIdentifier and the encrypted bytes.
fn encrypt_pbes2(data: &[u8], password: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut salt = [0u8; 16];
    let mut iv = [0u8; 16];
    crate::alg::random_bytes(&mut salt);
    crate::alg::random_bytes(&mut iv);
    let key = pbkdf2_key(OID_HMAC_SHA256, password.as_bytes(), &salt, ITERATIONS, 32).ok()?;
    let encrypted = cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, &iv)
        .ok()?
        .encrypt_padded_vec::<Pkcs7>(data);
    let kdf = asn1::seq(&[
        &asn1::oid(OID_PBKDF2),
        &asn1::seq(&[
            &asn1::octet_string(&salt),
            &asn1::int(i64::from(ITERATIONS)),
            &asn1::seq(&[&asn1::oid(OID_HMAC_SHA256), &asn1::null()]),
        ]),
    ]);
    let scheme = asn1::seq(&[&asn1::oid(OID_AES256_CBC), &asn1::octet_string(&iv)]);
    Some((
        asn1::seq(&[&asn1::oid(OID_PBES2), &asn1::seq(&[&kdf, &scheme])]),
        encrypted,
    ))
}

/// What "Make a certificate" asks for.
pub struct CertificateRequest<'a> {
    pub name: &'a str,
    pub email: Option<&'a str>,
    /// The caller's clock: the certificate is valid from here.
    pub not_before: i64,
    pub years: i64,
    pub key: NewKey,
    /// Adds the key usage that lets others encrypt files for this certificate.
    pub encipher: bool,
}

pub enum NewKey {
    Rsa(usize),
    P256,
}

/// A self-signed certificate for people who have none, with its new key. Signatures made with it show as not trusted
/// everywhere but where it is added as trusted by hand.
pub fn make_identity(request: &CertificateRequest<'_>) -> Result<Identity, String> {
    let key = match request.key {
        NewKey::Rsa(bits) => {
            if !(2048..=8192).contains(&bits) {
                return Err("RSA keys are 2048 to 8192 bits".into());
            }
            PrivateKey::Rsa(
                Box::new(
                    rsa::PrivateKey::new(&mut crate::alg::rng(), bits)
                        .map_err(|e| e.to_string())?,
                ),
                RsaScheme::Pkcs1v15,
            )
        }
        NewKey::P256 => PrivateKey::P256(
            <p256::ecdsa::SigningKey as p256::elliptic_curve::Generate>::generate_from_rng(
                &mut crate::alg::rng(),
            ),
        ),
    };
    let spki = key.public_spki();
    let name = cert::name_of(request.name, request.email);
    let sig_alg = match key {
        PrivateKey::Rsa(..) => asn1::seq(&[&asn1::oid("1.2.840.113549.1.1.11"), &asn1::null()]),
        _ => asn1::seq(&[&asn1::oid("1.2.840.10045.4.3.2")]),
    };

    let mut serial = [0u8; 16];
    crate::alg::random_bytes(&mut serial);
    serial[0] &= 0x7F;
    if serial[0] == 0 {
        serial[0] = 1;
    }
    let (y, m, d, h, mi, s) = crate::time::broken_down(request.not_before);
    let end =
        crate::time::from_parts(y + request.years, m, d.min(28), h, mi, s).ok_or("bad dates")?;

    let key_bits = PublicKeyBits::of(&spki).ok_or("key")?;
    let mut usage = 0xC0u8;
    let mut unused = 6u8;
    if request.encipher {
        usage |= 0x20;
        unused = 5;
    }
    let mut extensions = vec![
        asn1::seq(&[
            &asn1::oid("2.5.29.19"),
            &asn1::tlv(asn1::BOOLEAN, &[0xFF]),
            &asn1::octet_string(&asn1::seq(&[])),
        ]),
        asn1::seq(&[
            &asn1::oid("2.5.29.15"),
            &asn1::tlv(asn1::BOOLEAN, &[0xFF]),
            &asn1::octet_string(&asn1::tlv(asn1::BIT_STRING, &[unused, usage])),
        ]),
        asn1::seq(&[
            &asn1::oid("2.5.29.37"),
            &asn1::octet_string(&asn1::seq(&[
                &asn1::oid(oids::EMAIL_PROTECTION),
                &asn1::oid(oids::PDF_SIGNING),
            ])),
        ]),
        asn1::seq(&[
            &asn1::oid("2.5.29.14"),
            &asn1::octet_string(&asn1::octet_string(&Hash::Sha1.digest(&key_bits.0))),
        ]),
    ];
    if let Some(e) = request.email {
        extensions.push(asn1::seq(&[
            &asn1::oid("2.5.29.17"),
            &asn1::octet_string(&asn1::seq(&[&asn1::tlv(0x81, e.as_bytes())])),
        ]));
    }
    let extension_list = asn1::seq(&extensions.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let tbs = asn1::seq(&[
        &asn1::explicit(0, &asn1::int(2)),
        &asn1::uint(&serial),
        &sig_alg,
        &name,
        &asn1::seq(&[
            &crate::time::asn1_time(request.not_before),
            &crate::time::asn1_time(end),
        ]),
        &name,
        &spki,
        &asn1::explicit(3, &extension_list),
    ]);
    let digest = Hash::Sha256.digest(&tbs);
    let raw = key.sign_hash(&digest, Hash::Sha256)?;
    let signature = match key {
        PrivateKey::Rsa(..) => raw,
        _ => crate::alg::ecdsa_der(&raw),
    };
    let der = asn1::seq(&[&tbs, &sig_alg, &asn1::bit_string(&signature)]);
    let certificate = Certificate::from_der(&der).ok_or("certificate")?;
    Ok(Identity {
        certificate,
        chain: Vec::new(),
        key,
    })
}

/// The key bits of a SubjectPublicKeyInfo, for the key identifier.
struct PublicKeyBits(Vec<u8>);

impl PublicKeyBits {
    fn of(spki: &[u8]) -> Option<PublicKeyBits> {
        let outer = asn1::parse_one(spki)?;
        let mut r = outer.children();
        r.take()?;
        Some(PublicKeyBits(r.take()?.bit_string()?.to_vec()))
    }
}

/// The key derivation of PKCS#12 (RFC 7292 appendix B.2) with the password as a BMPString and its terminator.
fn kdf(
    hash: Hash,
    password: &str,
    salt: &[u8],
    id: u8,
    iterations: u32,
    length: usize,
) -> Zeroizing<Vec<u8>> {
    let (u, v) = match hash {
        Hash::Sha1 => (20, 64),
        Hash::Sha256 => (32, 64),
        Hash::Sha384 => (48, 128),
        Hash::Sha512 => (64, 128),
    };
    let mut bmp: Zeroizing<Vec<u8>> =
        Zeroizing::new(password.encode_utf16().flat_map(u16::to_be_bytes).collect());
    bmp.extend_from_slice(&[0, 0]);
    let repeat = |data: &[u8]| -> Vec<u8> {
        if data.is_empty() {
            return Vec::new();
        }
        let size = v * data.len().div_ceil(v);
        data.iter().cycle().take(size).copied().collect()
    };
    let diversifier = vec![id; v];
    let mut input = repeat(salt);
    input.extend(repeat(&bmp));
    let mut out = Vec::with_capacity(length + u);
    while out.len() < length {
        let mut a = hash.digest(&[diversifier.as_slice(), &input].concat());
        for _ in 1..iterations {
            a = hash.digest(&a);
        }
        out.extend_from_slice(&a);
        if out.len() >= length {
            break;
        }
        let b: Vec<u8> = a.iter().cycle().take(v).copied().collect();
        for block in input.chunks_mut(v) {
            // block = block + b + 1, as big-endian numbers of v bytes.
            let mut carry = 1u16;
            for i in (0..v).rev() {
                let sum = u16::from(block[i]) + u16::from(b[i]) + carry;
                block[i] = sum as u8;
                carry = sum >> 8;
            }
        }
    }
    out.truncate(length);
    Zeroizing::new(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_work_is_counted_in_output_blocks() {
        assert_eq!(pbkdf2_cost(OID_HMAC_SHA256, 32, 1000), 1000);
        // A 32-byte key from SHA-1 takes two blocks, and SHA-512 one.
        assert_eq!(pbkdf2_cost(OID_HMAC_SHA1, 32, 1000), 2000);
        assert_eq!(pbkdf2_cost(OID_HMAC_SHA512, 32, 1000), 1000);
        assert_eq!(pbkdf2_cost(OID_HMAC_SHA1, 16, 1000), 1000);
        assert_eq!(pbkdf2_cost(OID_HMAC_SHA384, 64, u32::MAX), u32::MAX);
    }
}
