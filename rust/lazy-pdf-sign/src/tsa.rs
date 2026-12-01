//! RFC 3161 time stamps: the request, the response and the token's own checks.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use crate::alg::{Hash, oids};
use crate::asn1;
use crate::cert::Certificate;
use crate::cms::{self, CmsCheck, CmsSignature};
use crate::error::SignError;
use crate::time;

/// Posts a body to a URL with a content type, as the app's transport does.
pub type PostFn<'a> = &'a dyn Fn(&str, &str, &[u8]) -> Option<Vec<u8>>;

/// What a token says once its signature is checked.
pub struct Token {
    pub hash: Hash,
    pub imprint: Vec<u8>,
    pub time: i64,
    pub nonce: Option<Vec<u8>>,
    /// The time stamp authority's certificate, found among the token's own and the extra ones.
    pub tsa: Certificate,
    pub certificates: Vec<Certificate>,
    /// The token or its imprint rests on SHA-1 or MD5.
    pub weak: bool,
    pub length: usize,
}

/// A TimeStampReq for a digest, with a random nonce, asking for the authority's certificates.
pub fn request(hash: Hash, digest: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut nonce = [0u8; 8];
    crate::alg::random_bytes(&mut nonce);
    nonce[0] &= 0x7F;
    let imprint = asn1::seq(&[
        &asn1::seq(&[&asn1::oid(hash.oid()), &asn1::null()]),
        &asn1::octet_string(digest),
    ]);
    let der = asn1::seq(&[
        &asn1::int(1),
        &imprint,
        &asn1::uint(&nonce),
        &asn1::tlv(asn1::BOOLEAN, &[0xFF]),
    ]);
    (der, nonce.to_vec())
}

/// The token in a TimeStampResp, when the status is granted (0) or granted with modifications (1).
pub fn token_of_response(response: &[u8]) -> Option<Vec<u8>> {
    let top = asn1::parse_one(response)?;
    let mut r = top.children();
    let status = r.take()?;
    if status.tag != asn1::SEQUENCE {
        return None;
    }
    let code = status.children().take()?.small_int()?;
    if code != 0 && code != 1 {
        return None;
    }
    Some(r.take()?.raw.to_vec())
}

/// Asks the server named by the app for a token over `digest` and returns the token encoded; its own signature is
/// checked when a file is verified, here only that it answers the question that was asked.
pub fn fetch(post: PostFn<'_>, url: &str, hash: Hash, digest: &[u8]) -> Result<Vec<u8>, SignError> {
    let (req, nonce) = request(hash, digest);
    let response = post(url, "application/timestamp-query", &req).ok_or(SignError::NoTimestamp)?;
    let token = token_of_response(&response).ok_or(SignError::NoTimestamp)?;
    match check(&token, &[]) {
        Some(t)
            if t.hash == hash
                && t.imprint == digest
                && t.nonce.as_deref().is_some_and(|n| trim(n) == trim(&nonce)) =>
        {
            Ok(token)
        }
        _ => Err(SignError::NoTimestamp),
    }
}

fn trim(mut v: &[u8]) -> &[u8] {
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    v
}

/// Reads a token (a CMS SignedData over a TSTInfo) and checks its signature, with `extra` certificates when it carries
/// too few. The imprint is for the caller to compare.
pub fn check(encoded: &[u8], extra: &[Certificate]) -> Option<Token> {
    let cms = CmsSignature::parse(encoded)?;
    if cms.content_type != oids::TST_INFO {
        return None;
    }
    let content = cms.content.clone()?;
    let info = asn1::parse_one(&content)?;
    let mut f = info.children();
    f.take_if(asn1::INTEGER)?; // version
    f.take_if(asn1::OID)?; // policy
    let imprint = f.take_if(asn1::SEQUENCE)?;
    let mut i = imprint.children();
    let hash = Hash::from_oid(&i.take_if(asn1::SEQUENCE)?.children().take()?.oid()?)?;
    let digest = i.take_if(asn1::OCTET_STRING)?.content.to_vec();
    f.take_if(asn1::INTEGER)?; // serial
    let generated = f.take_if(asn1::GENERALIZED_TIME)?;
    let time = time::parse_asn1(generated.content, true)?;
    let mut nonce = None;
    while let Some(t) = f.take() {
        if t.tag == asn1::INTEGER {
            nonce = Some(t.content.to_vec());
        }
    }

    let mut pool = cms.certificates.clone();
    pool.extend_from_slice(extra);
    let signer = pool.iter().find(|c| {
        if let (Some(issuer), Some(serial)) = (&cms.issuer, &cms.serial) {
            c.issuer_der() == issuer.as_slice() && trim(c.serial()) == trim(serial)
        } else if let Some(id) = &cms.key_id {
            c.subject_key_id().as_deref() == Some(id.as_slice())
        } else {
            false
        }
    })?;
    // RFC 3161 2.3: the authority's certificate holds a critical extended key usage with the time stamping purpose alone,
    // and is valid at the time of the token.
    let purposes = signer.extended_key_usage().flatten()?;
    if purposes != [oids::TIME_STAMPING]
        || !signer.extended_key_usage_critical()
        || time < signer.not_before()
        || time > signer.not_after()
    {
        return None;
    }
    // The signed content is the TSTInfo itself.
    let result = cms::check(&cms, signer, &|h| h.digest(&content));
    if result != CmsCheck::Ok || !cms.signing_certificate_matches(signer) {
        return None;
    }
    Some(Token {
        hash,
        imprint: digest,
        time,
        nonce,
        tsa: signer.clone(),
        weak: hash == Hash::Sha1
            || cms.digest_oid == oids::SHA1
            || crate::alg::is_weak_signature(&cms.signature_oid),
        certificates: cms.certificates,
        length: asn1::parse_one(encoded)?.raw.len(),
    })
}
