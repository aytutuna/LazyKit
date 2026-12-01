//! Seed values (ISO 32000-1 12.7.4.5): only the ones that decide how a signature is made are obeyed; the rest (legal
//! attestation, the URL and policy tests of /Cert) are refused outright when the field marks them required.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use lazy_pdf_annots::util;
use lazy_pdf_syntax::{Dict, Document, Object};

use crate::alg::Hash;
use crate::cert::Certificate;
use crate::error::SignError;
use crate::sign::{Job, SignRequest};
use crate::types::{CertificationLevel, PadesLevel, SignatureFormat};

const SUPPORTED_FILTERS: [&str; 2] = ["ETSI.CAdES.detached", "adbe.pkcs7.detached"];

fn names(doc: &mut Document, array: &[Object]) -> Vec<String> {
    array.iter().filter_map(|i| util::name_of(doc, i)).collect()
}

pub(crate) fn apply(
    doc: &mut Document,
    field: &Dict,
    request: &SignRequest<'_>,
    job: &mut Job<'_>,
) -> Result<(), SignError> {
    let Some(sv) = util::dict(doc, field, "SV") else {
        return Ok(());
    };
    let flags = util::integer(doc, &sv, "Ff").unwrap_or(0);
    let required = |bit: u32| flags & (1i64 << (bit - 1)) != 0;

    if required(1)
        && let Some(filter) = util::name(doc, &sv, "Filter")
        && filter != "Adobe.PPKLite"
    {
        return Err(SignError::SeedUnsupported);
    }

    if let Some(sub_filters) = util::array(doc, &sv, "SubFilter") {
        let list = names(doc, &sub_filters);
        let current = if job.format == SignatureFormat::CadesDetached {
            "ETSI.CAdES.detached"
        } else {
            "adbe.pkcs7.detached"
        };
        if required(2) && !list.iter().any(|n| n == current) {
            let chosen = list
                .iter()
                .find(|n| SUPPORTED_FILTERS.contains(&n.as_str()))
                .ok_or(SignError::SeedFormat)?;
            job.format = if chosen == "ETSI.CAdES.detached" {
                SignatureFormat::CadesDetached
            } else {
                SignatureFormat::Pkcs7Detached
            };
        }
    }

    if let Some(reasons) = util::array(doc, &sv, "Reasons") {
        let list: Vec<String> = reasons
            .iter()
            .filter_map(|i| util::text_of(doc, i))
            .collect();
        if required(4) && !list.is_empty() {
            match &job.reason {
                None => job.reason = Some(list[0].clone()),
                Some(r) if !list.contains(r) => return Err(SignError::SeedReason),
                _ => {}
            }
        }
    }

    if required(5) && util::array(doc, &sv, "LegalAttestation").is_some_and(|a| !a.is_empty()) {
        return Err(SignError::SeedUnsupported);
    }

    if required(6) && doc.bool_of(&sv, "AddRevInfo") == Some(true) && job.level < PadesLevel::LT {
        if request.timestamp.is_none() {
            return Err(SignError::NoTimestampServer);
        }
        job.level = PadesLevel::LT;
    }

    if required(7)
        && let Some(digests) = util::array(doc, &sv, "DigestMethod")
    {
        let list = names(doc, &digests);
        let current = match job.hash {
            Hash::Sha1 => "SHA1",
            Hash::Sha256 => "SHA256",
            Hash::Sha384 => "SHA384",
            Hash::Sha512 => "SHA512",
        };
        if !list.iter().any(|n| n == current) {
            let chosen = list
                .iter()
                .find(|n| matches!(n.as_str(), "SHA256" | "SHA384" | "SHA512"))
                .ok_or(SignError::SeedDigest)?;
            job.hash = match chosen.as_str() {
                "SHA384" => Hash::Sha384,
                "SHA512" => Hash::Sha512,
                _ => Hash::Sha256,
            };
        }
    }

    if let Some(mdp) = util::dict(doc, &sv, "MDP")
        && let Some(p) = util::integer(doc, &mdp, "P")
    {
        if p == 0 && job.certify != CertificationLevel::None {
            return Err(SignError::SeedCertification);
        }
        if (1..=3).contains(&p) {
            if job.certify != CertificationLevel::None && job.certify as i64 != p {
                return Err(SignError::SeedCertification);
            }
            if job.certify == CertificationLevel::None && !request.accept_seed_certification {
                return Err(SignError::SeedCertifies(p));
            }
            job.certify = CertificationLevel::from_level(p);
        }
    }

    if let Some(stamp) = util::dict(doc, &sv, "TimeStamp") {
        let needed = util::integer(doc, &stamp, "Ff") == Some(1);
        if needed && request.timestamp.is_none() {
            return Err(SignError::NoTimestampServer);
        }
        if request.timestamp.is_some() && job.timestamp_url.is_none() {
            job.timestamp_url = util::text(doc, &stamp, "URL");
        }
    }

    if let Some(cert) = util::dict(doc, &sv, "Cert") {
        check_certificate(doc, &cert, request)?;
    }
    Ok(())
}

fn certificates(doc: &mut Document, array: Option<&Object>) -> Vec<Certificate> {
    let Some(items) = array.and_then(|a| util::resolved(doc, a)) else {
        return Vec::new();
    };
    let Object::Array(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match util::resolved(doc, item)? {
            Object::String(s) => Certificate::from_der(&s.bytes),
            _ => None,
        })
        .collect()
}

fn check_certificate(
    doc: &mut Document,
    cert: &Dict,
    request: &SignRequest<'_>,
) -> Result<(), SignError> {
    let flags = util::integer(doc, cert, "Ff").unwrap_or(0);
    let required = |bit: u32| flags & (1i64 << (bit - 1)) != 0;
    let certificate = request.certificate;

    if required(1)
        && !certificates(doc, cert.get("Subject"))
            .iter()
            .any(|c| c == certificate)
    {
        return Err(SignError::SeedCertificate);
    }
    if required(2) {
        let issuers: Vec<Vec<u8>> = certificates(doc, cert.get("Issuer"))
            .iter()
            .map(|c| c.subject_der().to_vec())
            .collect();
        let issued_by_wanted = std::iter::once(certificate)
            .chain(request.chain.iter())
            .any(|c| issuers.iter().any(|i| i == c.issuer_der()));
        if !issued_by_wanted {
            return Err(SignError::SeedCertificate);
        }
    }
    if required(3) || required(6) {
        return Err(SignError::SeedUnsupported);
    }
    if required(4)
        && let Some(dns) = util::array(doc, cert, "SubjectDN")
    {
        let mut any = false;
        for d in &dns {
            if let Some(d) = util::resolve_dict(doc, d) {
                any |= matches_name(doc, &d, certificate);
            }
        }
        if !any {
            return Err(SignError::SeedCertificate);
        }
    }
    if required(5)
        && let Some(usages) = util::array(doc, cert, "KeyUsage")
    {
        let any = usages
            .iter()
            .filter_map(|i| util::text_of(doc, i))
            .any(|u| matches_usage(&u, certificate));
        if !any {
            return Err(SignError::SeedCertificate);
        }
    }
    Ok(())
}

fn matches_name(doc: &mut Document, wanted: &Dict, certificate: &Certificate) -> bool {
    for (key, value) in wanted.live_entries() {
        let key = key.text();
        let oid = match key.as_str() {
            "C" => "2.5.4.6",
            "O" => "2.5.4.10",
            "OU" => "2.5.4.11",
            "CN" => "2.5.4.3",
            "L" => "2.5.4.7",
            "ST" => "2.5.4.8",
            "E" => "1.2.840.113549.1.9.1",
            other => other,
        };
        match util::text_of(doc, value) {
            Some(text) if certificate.subject_attribute(oid).as_deref() == Some(text.as_str()) => {}
            _ => return false,
        }
    }
    true
}

// Nine characters, one per key usage bit from digitalSignature: 1 must be set, 0 must be clear, X does not matter.
fn matches_usage(pattern: &str, certificate: &Certificate) -> bool {
    let usage = certificate.key_usage().flatten().unwrap_or(0);
    for (i, c) in pattern.chars().take(9).enumerate() {
        let set = if i < 8 {
            usage & (0x80 >> i) != 0
        } else {
            usage & 0x8000 != 0
        };
        if (c == '1' && !set) || (c == '0' && set) {
            return false;
        }
    }
    true
}
