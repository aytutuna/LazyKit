//! X.509 certificates, read by hand from DER: names, validity, extensions, and the check that one certificate issued another.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::sync::{Arc, OnceLock};

use crate::alg::{self, Check, Hash, PublicKey, oids};
use crate::asn1::{self, Tlv};
use crate::time;

pub const KU_DIGITAL_SIGNATURE: u16 = 0x80;
pub const KU_NON_REPUDIATION: u16 = 0x40;
pub const KU_KEY_CERT_SIGN: u16 = 0x04;

/// The largest certificate read; real ones are a few KB, and each one is hashed and parsed.
const MAX_CERTIFICATE: usize = 64 * 1024;

#[derive(Debug)]
struct Parts {
    digests: alg::Digests,
    key: OnceLock<Option<PublicKey>>,
    tbs: Vec<u8>,
    serial: Vec<u8>,
    sig_oid: String,
    sig_params: Vec<u8>,
    signature: Vec<u8>,
    issuer: Vec<u8>,
    subject: Vec<u8>,
    not_before: i64,
    not_after: i64,
    spki: Vec<u8>,
    extensions: Vec<(String, bool, Vec<u8>)>,
}

/// A certificate, parsed once.
#[derive(Clone, Debug)]
pub struct Certificate {
    pub der: Arc<Vec<u8>>,
    parts: Arc<Parts>,
}

impl PartialEq for Certificate {
    fn eq(&self, other: &Self) -> bool {
        self.der == other.der
    }
}

fn time_of(t: Tlv<'_>) -> Option<i64> {
    match t.tag {
        asn1::UTC_TIME => time::parse_asn1(t.content, false),
        asn1::GENERALIZED_TIME => time::parse_asn1(t.content, true),
        _ => None,
    }
}

impl Certificate {
    /// One certificate and nothing after it.
    pub fn from_der(der: &[u8]) -> Option<Certificate> {
        if der.len() > MAX_CERTIFICATE {
            return None;
        }
        let outer = asn1::parse_one(der)?;
        if outer.tag != asn1::SEQUENCE || outer.raw.len() != der.len() {
            return None;
        }
        let mut top = outer.children();
        let tbs = top.take()?;
        let (sig_oid, sig_params) = alg::algorithm_identifier(&mut top)?;
        let signature = top.take()?.bit_string()?.to_vec();

        let mut f = tbs.children();
        if f.peek_tag() == Some(0xA0) {
            f.take()?;
        }
        let serial = f.take_if(asn1::INTEGER)?.content.to_vec();
        f.take()?; // the signature algorithm again
        let issuer = f.take_if(asn1::SEQUENCE)?.raw.to_vec();
        let validity = f.take_if(asn1::SEQUENCE)?;
        let mut v = validity.children();
        let not_before = time_of(v.take()?)?;
        let not_after = time_of(v.take()?)?;
        let subject = f.take_if(asn1::SEQUENCE)?.raw.to_vec();
        let spki = f.take_if(asn1::SEQUENCE)?.raw.to_vec();
        let mut extensions = Vec::new();
        while let Some(t) = f.take() {
            if !t.is_context(3) {
                continue;
            }
            let list = t.children().take()?;
            let mut items = list.children();
            while let Some(item) = items.take() {
                let mut e = item.children();
                let id = e.take()?.oid()?;
                let critical = e
                    .take_if(asn1::BOOLEAN)
                    .is_some_and(|b| b.content.first().is_some_and(|c| *c != 0));
                let value = e.take()?.octets()?.into_owned();
                extensions.push((id, critical, value));
            }
        }
        Some(Certificate {
            der: Arc::new(der.to_vec()),
            parts: Arc::new(Parts {
                tbs: tbs.raw.to_vec(),
                digests: alg::Digests::default(),
                key: OnceLock::new(),
                serial,
                sig_oid,
                sig_params,
                signature,
                issuer,
                subject,
                not_before,
                not_after,
                spki,
                extensions,
            }),
        })
    }

    pub fn serial(&self) -> &[u8] {
        &self.parts.serial
    }

    pub fn issuer_der(&self) -> &[u8] {
        &self.parts.issuer
    }

    pub fn subject_der(&self) -> &[u8] {
        &self.parts.subject
    }

    pub fn spki(&self) -> &[u8] {
        &self.parts.spki
    }

    pub fn not_before(&self) -> i64 {
        self.parts.not_before
    }

    pub fn not_after(&self) -> i64 {
        self.parts.not_after
    }

    pub fn is_self_issued(&self) -> bool {
        self.parts.subject == self.parts.issuer
    }

    pub fn public_key(&self) -> Option<PublicKey> {
        self.key_ref().cloned()
    }

    /// The certificate's key, read once.
    pub fn key_ref(&self) -> Option<&PublicKey> {
        self.parts
            .key
            .get_or_init(|| PublicKey::from_spki(&self.parts.spki))
            .as_ref()
    }

    pub fn thumbprint(&self) -> Vec<u8> {
        Hash::Sha256.digest(&self.der)
    }

    fn extension(&self, id: &str) -> Option<&(String, bool, Vec<u8>)> {
        self.parts.extensions.iter().find(|e| e.0 == id)
    }

    /// The first value of an attribute type in the subject, e.g. "2.5.4.3" for the common name.
    pub fn subject_attribute(&self, oid: &str) -> Option<String> {
        name_attribute(&self.parts.subject, oid)
    }

    pub fn common_name(&self) -> Option<String> {
        self.subject_attribute("2.5.4.3").filter(|s| !s.is_empty())
    }

    pub fn email(&self) -> Option<String> {
        self.subject_attribute("1.2.840.113549.1.9.1")
    }

    /// The key usage bits with bit 0 as 0x80, none when the extension is missing or unreadable.
    pub fn key_usage(&self) -> Option<Option<u16>> {
        let Some(e) = self.extension("2.5.29.15") else {
            return Some(None);
        };
        let t = asn1::parse_one(&e.2)?;
        if t.tag != asn1::BIT_STRING || t.content.len() < 2 {
            return None;
        }
        let b0 = u16::from(t.content[1]);
        let b1 = t.content.get(2).copied().map_or(0, u16::from);
        Some(Some(b0 | (b1 << 8)))
    }

    /// The extended key usages; the outer none when the extension does not read, the inner none when absent.
    pub fn extended_key_usage(&self) -> Option<Option<Vec<String>>> {
        let Some(e) = self.extension("2.5.29.37") else {
            return Some(None);
        };
        let t = asn1::parse_one(&e.2)?;
        let mut out = Vec::new();
        let mut r = t.children();
        while let Some(i) = r.next() {
            out.push(i?.oid()?);
        }
        Some(Some(out))
    }

    /// Whether the extended key usage extension is marked critical.
    pub fn extended_key_usage_critical(&self) -> bool {
        self.extension("2.5.29.37").is_some_and(|e| e.1)
    }

    /// (is a CA, path length limit); none when the extension is damaged.
    pub fn basic_constraints(&self) -> Option<(bool, Option<u32>)> {
        let Some(e) = self.extension("2.5.29.19") else {
            return Some((false, None));
        };
        let t = asn1::parse_one(&e.2)?;
        let mut r = t.children();
        let ca = r
            .take_if(asn1::BOOLEAN)
            .is_some_and(|b| b.content.first().is_some_and(|c| *c != 0));
        let len = r
            .take_if(asn1::INTEGER)
            .and_then(|i| i.small_int())
            .and_then(|v| u32::try_from(v).ok());
        Some((ca, len))
    }

    pub fn has_basic_constraints(&self) -> bool {
        self.extension("2.5.29.19").is_some()
    }

    /// Critical extensions this reader does not understand.
    pub fn has_unknown_critical(&self) -> bool {
        // Name constraints, policy constraints and mappings, inhibit-any-policy and certificate policies are not applied
        // here, so a certificate that marks one critical is refused rather than trusted without it (RFC 5280 4.2).
        const KNOWN: [&str; 9] = [
            "2.5.29.15",
            "2.5.29.19",
            "2.5.29.37",
            "2.5.29.14",
            "2.5.29.35",
            "2.5.29.17",
            "2.5.29.31",
            "1.3.6.1.5.5.7.1.1",
            "2.5.29.46",
        ];
        self.parts
            .extensions
            .iter()
            .any(|e| e.1 && !KNOWN.contains(&e.0.as_str()))
    }

    pub fn subject_key_id(&self) -> Option<Vec<u8>> {
        let e = self.extension("2.5.29.14")?;
        Some(asn1::parse_one(&e.2)?.octets()?.into_owned())
    }

    pub fn authority_key_id(&self) -> Option<Vec<u8>> {
        let e = self.extension("2.5.29.35")?;
        let t = asn1::parse_one(&e.2)?;
        let mut r = t.children();
        while let Some(i) = r.take() {
            if i.is_context(0) {
                return Some(i.content.to_vec());
            }
        }
        None
    }

    /// URLs of the Authority Information Access entries with this access method (OCSP "1.3.6.1.5.5.7.48.1",
    /// CA issuers "1.3.6.1.5.5.7.48.2").
    pub fn access_urls(&self, method: &str) -> Vec<String> {
        let mut out = Vec::new();
        let Some(e) = self.extension("1.3.6.1.5.5.7.1.1") else {
            return out;
        };
        let Some(t) = asn1::parse_one(&e.2) else {
            return out;
        };
        let mut r = t.children();
        while let Some(item) = r.take() {
            let mut i = item.children();
            let (Some(m), Some(loc)) = (i.take(), i.take()) else {
                continue;
            };
            if m.oid().as_deref() == Some(method)
                && loc.is_context(6)
                && let Ok(s) = std::str::from_utf8(loc.content)
            {
                out.push(s.to_string());
            }
        }
        out
    }

    pub fn ocsp_urls(&self) -> Vec<String> {
        self.access_urls("1.3.6.1.5.5.7.48.1")
    }

    pub fn issuer_urls(&self) -> Vec<String> {
        self.access_urls("1.3.6.1.5.5.7.48.2")
    }

    /// The URLs of the CRL distribution points.
    pub fn crl_urls(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Some(e) = self.extension("2.5.29.31") else {
            return out;
        };
        let Some(t) = asn1::parse_one(&e.2) else {
            return out;
        };
        let mut r = t.children();
        while let Some(point) = r.take() {
            let mut p = point.children();
            while let Some(f) = p.take() {
                if !f.is_context(0) {
                    continue;
                }
                // distributionPoint [0] { fullName [0] { GeneralName [6] uri } }
                let Some(full) = f.children().take() else {
                    continue;
                };
                let mut names = full.children();
                while let Some(n) = names.take() {
                    if n.is_context(6)
                        && let Ok(s) = std::str::from_utf8(n.content)
                    {
                        out.push(s.to_string());
                    }
                }
            }
        }
        out
    }

    /// Whether `issuer`'s key made this certificate's signature.
    pub fn verify_issued_by(&self, issuer: &Certificate) -> Check {
        if self.parts.issuer != issuer.parts.subject {
            return Check::Bad;
        }
        let Some(key) = issuer.key_ref() else {
            return Check::Bad;
        };
        key.verify_with(
            &self.parts.sig_oid,
            &self.parts.sig_params,
            Hash::Sha256,
            &self.parts.digests,
            &self.parts.tbs,
            &self.parts.signature,
        )
    }

    /// The signature algorithm the certificate is signed with has a digest weaker than SHA-256 (SHA-1, MD5).
    pub fn signed_weakly(&self) -> bool {
        matches!(
            self.parts.sig_oid.as_str(),
            "1.2.840.113549.1.1.5"
                | "1.2.840.10045.4.1"
                | "1.2.840.113549.1.1.4"
                | "1.2.840.113549.1.1.2"
        )
    }

    pub fn subject_string(&self) -> String {
        name_string(&self.parts.subject)
    }
}

fn string_value(t: Tlv<'_>) -> Option<String> {
    match t.tag {
        0x0C | 0x13 | 0x16 | 0x14 | 0x12 | 0x1A => {
            if t.tag == 0x14 {
                Some(t.content.iter().map(|&b| b as char).collect())
            } else {
                std::str::from_utf8(t.content).ok().map(str::to_string)
            }
        }
        0x1E => {
            let units: Vec<u16> = t
                .content
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            String::from_utf16(&units).ok()
        }
        0x1C => t
            .content
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| char::from_u32(u32::from_be_bytes(*c)))
            .collect(),
        _ => None,
    }
}

fn name_attribute(name: &[u8], oid: &str) -> Option<String> {
    let top = asn1::parse_one(name)?;
    let mut rdns = top.children();
    while let Some(rdn) = rdns.take() {
        let mut atvs = rdn.children();
        while let Some(atv) = atvs.take() {
            let mut p = atv.children();
            let (Some(o), Some(v)) = (p.take(), p.take()) else {
                continue;
            };
            if o.oid().as_deref() == Some(oid) {
                return string_value(v);
            }
        }
    }
    None
}

fn name_string(name: &[u8]) -> String {
    let mut parts = Vec::new();
    if let Some(top) = asn1::parse_one(name) {
        let mut rdns = top.children();
        while let Some(rdn) = rdns.take() {
            let mut atvs = rdn.children();
            while let Some(atv) = atvs.take() {
                let mut p = atv.children();
                let (Some(o), Some(v)) = (p.take(), p.take()) else {
                    continue;
                };
                let label = match o.oid().as_deref() {
                    Some("2.5.4.3") => "CN".to_string(),
                    Some("2.5.4.6") => "C".into(),
                    Some("2.5.4.7") => "L".into(),
                    Some("2.5.4.8") => "ST".into(),
                    Some("2.5.4.10") => "O".into(),
                    Some("2.5.4.11") => "OU".into(),
                    Some("1.2.840.113549.1.9.1") => "E".into(),
                    Some(other) => other.to_string(),
                    None => continue,
                };
                parts.push(format!("{label}={}", string_value(v).unwrap_or_default()));
            }
        }
    }
    parts.join(", ")
}

/// Names for the Subject Alternative Name email and `Name` building.
pub fn name_of(common_name: &str, email: Option<&str>) -> Vec<u8> {
    let atv = |oid: &str, tag: u8, value: &str| {
        asn1::set_of(vec![asn1::seq(&[
            &asn1::oid(oid),
            &asn1::tlv(tag, value.as_bytes()),
        ])])
    };
    let mut parts = vec![atv("2.5.4.3", 0x0C, common_name)];
    if let Some(e) = email {
        parts.push(atv("1.2.840.113549.1.9.1", 0x16, e));
    }
    asn1::seq(&parts.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

pub fn digest_signing_purposes() -> [&'static str; 4] {
    [
        oids::EMAIL_PROTECTION,
        oids::PDF_SIGNING,
        oids::MS_DOCUMENT_SIGNING,
        oids::ANY_PURPOSE,
    ]
}
