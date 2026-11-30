//! CMS SignedData (RFC 5652): a detached signature written for PDF, and read back for checking.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use crate::alg::{self, Check, Hash, HashSigner, KeyKind, RsaScheme, oids};
use crate::asn1::{self, Tlv};
use crate::cert::Certificate;
use crate::error::SignError;

/// Gets a signature value and returns an encoded time stamp token.
pub type TimestampFn<'a> = &'a mut dyn FnMut(&[u8]) -> Result<Vec<u8>, SignError>;

/// What the CMS needs besides the digest: who signs, with what, and in which flavour.
pub struct CmsSettings<'a> {
    pub certificate: &'a Certificate,
    pub chain: &'a [Certificate],
    pub hash: Hash,
    /// CAdES (PAdES): the signing time is left to /M. The older profile carries it in the signature.
    pub cades: bool,
    pub time: i64,
    pub signer: &'a dyn HashSigner,
}

fn attribute(oid: &str, value: &[u8]) -> Vec<u8> {
    asn1::seq(&[&asn1::oid(oid), &asn1::set_of(vec![value.to_vec()])])
}

/// ESSCertIDv2 (RFC 5035); the hash algorithm is left out when it is SHA-256, its DEFAULT.
fn signing_certificate_v2(certificate: &Certificate) -> Vec<u8> {
    let issuer_serial = asn1::seq(&[
        &asn1::seq(&[&asn1::tlv(0xA4, certificate.issuer_der())]),
        &asn1::tlv(asn1::INTEGER, certificate.serial()),
    ]);
    let id = asn1::seq(&[
        &asn1::octet_string(&Hash::Sha256.digest(&certificate.der)),
        &issuer_serial,
    ]);
    asn1::seq(&[&asn1::seq(&[&id])])
}

/// The DER of the signed attributes as a SET OF, which is what the signature covers.
pub fn signed_attributes(content_digest: &[u8], s: &CmsSettings<'_>) -> Vec<u8> {
    let mut attributes = vec![
        attribute(oids::CONTENT_TYPE, &asn1::oid(oids::DATA)),
        attribute(oids::MESSAGE_DIGEST, &asn1::octet_string(content_digest)),
        attribute(
            oids::SIGNING_CERTIFICATE_V2,
            &signing_certificate_v2(s.certificate),
        ),
    ];
    if !s.cades {
        attributes.push(attribute(
            oids::SIGNING_TIME,
            &crate::time::asn1_time(s.time),
        ));
    }
    asn1::set_of(attributes)
}

fn algorithm(oid: &str, with_null: bool) -> Vec<u8> {
    if with_null {
        asn1::seq(&[&asn1::oid(oid), &asn1::null()])
    } else {
        asn1::seq(&[&asn1::oid(oid)])
    }
}

fn ecdsa_with(hash: Hash) -> &'static str {
    match hash {
        Hash::Sha1 => "1.2.840.10045.4.1",
        Hash::Sha256 => "1.2.840.10045.4.3.2",
        Hash::Sha384 => "1.2.840.10045.4.3.3",
        Hash::Sha512 => "1.2.840.10045.4.3.4",
    }
}

/// A detached SignedData over a digest of the content. `timestamp` gets the signature value and returns a time stamp
/// token, added as an unsigned attribute.
pub fn build(
    content_digest: &[u8],
    s: &CmsSettings<'_>,
    timestamp: Option<TimestampFn<'_>>,
) -> Result<Vec<u8>, SignError> {
    let signed = signed_attributes(content_digest, s);
    let hash = s.hash.digest(&signed);
    let raw = s
        .signer
        .sign_hash(&hash, s.hash)
        .map_err(SignError::Signer)?;
    let (signature, signature_algorithm) = match s.signer.kind() {
        KeyKind::Rsa => match s.signer.rsa_scheme() {
            RsaScheme::Pkcs1v15 => (raw, algorithm(oids::RSA_ENCRYPTION, true)),
            RsaScheme::Pss => (raw, alg::pss_algorithm(s.hash)),
        },
        KeyKind::P256 | KeyKind::P384 => {
            (alg::ecdsa_der(&raw), algorithm(ecdsa_with(s.hash), false))
        }
    };
    let token = match timestamp {
        Some(get) => Some(get(&signature)?),
        None => None,
    };

    let digest_algorithm = algorithm(s.hash.oid(), true);
    // The signed attributes go in with a context tag in place of the SET tag.
    let mut implicit = signed.clone();
    implicit[0] = 0xA0;
    let mut signer_info = vec![
        asn1::int(1),
        asn1::seq(&[
            s.certificate.issuer_der(),
            &asn1::tlv(asn1::INTEGER, s.certificate.serial()),
        ]),
        digest_algorithm.clone(),
        implicit,
        signature_algorithm,
        asn1::octet_string(&signature),
    ];
    if let Some(token) = token {
        let unsigned = asn1::set_of(vec![attribute(oids::TIMESTAMP_TOKEN, &token)]);
        let mut u = unsigned;
        u[0] = 0xA1;
        signer_info.push(u);
    }
    let signer_info = asn1::seq(&signer_info.iter().map(Vec::as_slice).collect::<Vec<_>>());

    let mut certificates = vec![s.certificate.der.to_vec()];
    for c in s.chain {
        if !certificates.iter().any(|x| x == &*c.der) {
            certificates.push(c.der.to_vec());
        }
    }
    let mut cert_set = asn1::set_of(certificates);
    cert_set[0] = 0xA0;

    let signed_data = asn1::seq(&[
        &asn1::int(1),
        &asn1::set_of(vec![digest_algorithm]),
        &asn1::seq(&[&asn1::oid(oids::DATA)]),
        &cert_set,
        &asn1::set_of(vec![signer_info]),
    ]);
    Ok(asn1::seq(&[
        &asn1::oid(oids::SIGNED_DATA),
        &asn1::explicit(0, &signed_data),
    ]))
}

/// The first signer of a SignedData, as far as checking needs it.
#[derive(Debug, Default)]
pub struct CmsSignature {
    /// The length of the ContentInfo in the bytes it was read from.
    pub length: usize,
    pub certificates: Vec<Certificate>,
    pub digest_oid: String,
    /// The signed attributes with the SET tag, as the signature covers them.
    pub signed_attributes: Option<Vec<u8>>,
    pub attributes: Vec<(String, Vec<Vec<u8>>)>,
    pub unsigned_attributes: Vec<(String, Vec<Vec<u8>>)>,
    pub signature_oid: String,
    pub signature_params: Vec<u8>,
    pub signature: Vec<u8>,
    pub issuer: Option<Vec<u8>>,
    pub serial: Option<Vec<u8>>,
    pub key_id: Option<Vec<u8>>,
    pub content_type: String,
    pub content: Option<Vec<u8>>,
}

fn read_attributes(set: Tlv<'_>) -> Option<Vec<(String, Vec<Vec<u8>>)>> {
    let mut out: Vec<(String, Vec<Vec<u8>>)> = Vec::new();
    let mut items = set.children();
    while let Some(a) = items.next() {
        let a = a?;
        let mut parts = a.children();
        let oid = parts.take()?.oid()?;
        let values = parts.take()?;
        let mut list = Vec::new();
        let mut v = values.children();
        while let Some(value) = v.next() {
            list.push(value?.raw.to_vec());
        }
        match out.iter_mut().find(|e| e.0 == oid) {
            Some(e) => e.1.extend(list),
            None => out.push((oid, list)),
        }
    }
    Some(out)
}

impl CmsSignature {
    /// Reads the ContentInfo at the start of `data`; none when it is not a SignedData with a signer.
    pub fn parse(data: &[u8]) -> Option<CmsSignature> {
        let info = asn1::parse_one(data)?;
        if info.tag != asn1::SEQUENCE {
            return None;
        }
        let mut r = info.children();
        if r.take()?.oid()? != oids::SIGNED_DATA {
            return None;
        }
        let wrapper = r.take()?;
        if !wrapper.is_context(0) {
            return None;
        }
        let signed = wrapper.children().take()?;
        let mut s = signed.children();
        s.take_if(asn1::INTEGER)?;
        s.take_if(asn1::SET)?;
        let encapsulated = s.take_if(asn1::SEQUENCE)?;
        let mut result = CmsSignature {
            length: info.raw.len(),
            ..Default::default()
        };
        let mut e = encapsulated.children();
        result.content_type = e.take()?.oid()?;
        if let Some(c) = e.take() {
            if !c.is_context(0) {
                return None;
            }
            result.content = Some(c.children().take()?.octets()?.into_owned());
        }
        if s.peek_tag() == Some(0xA0) {
            let set = s.take()?;
            let mut certs = set.children();
            while let Some(c) = certs.next() {
                let c = c?;
                if c.tag == asn1::SEQUENCE
                    && let Some(cert) = Certificate::from_der(c.raw)
                {
                    result.certificates.push(cert);
                }
            }
        }
        if s.peek_tag() == Some(0xA1) {
            s.take()?;
        }
        let signers = s.take_if(asn1::SET)?;
        let mut list = signers.children();
        let signer = list.take_if(asn1::SEQUENCE)?;
        // One signer, never the first of several read as if it were the only one.
        if !list.at_end() {
            return None;
        }
        result.read_signer(signer)?;
        Some(result)
    }

    fn read_signer(&mut self, signer: Tlv<'_>) -> Option<()> {
        let mut r = signer.children();
        r.take_if(asn1::INTEGER)?;
        let id = r.take()?;
        if id.is_context(0) {
            self.key_id = Some(id.octets()?.into_owned());
        } else if id.tag == asn1::SEQUENCE {
            let mut p = id.children();
            self.issuer = Some(p.take()?.raw.to_vec());
            self.serial = Some(p.take_if(asn1::INTEGER)?.uint_bytes()?.to_vec());
        } else {
            return None;
        }
        self.digest_oid = r.take_if(asn1::SEQUENCE)?.children().take()?.oid()?;
        if r.peek_tag() == Some(0xA0) {
            let attrs = r.take()?;
            let mut der = attrs.raw.to_vec();
            if attrs.indefinite {
                // The signature covers the definite DER of the set.
                der = asn1::tlv(asn1::SET, attrs.content);
            } else {
                der[0] = 0x31;
            }
            self.signed_attributes = Some(der);
            self.attributes = read_attributes(attrs)?;
        }
        let alg = r.take_if(asn1::SEQUENCE)?;
        let mut a = alg.children();
        self.signature_oid = a.take()?.oid()?;
        self.signature_params = a.take().map(|t| t.raw.to_vec()).unwrap_or_default();
        self.signature = r.take()?.octets()?.into_owned();
        if r.peek_tag() == Some(0xA1) {
            self.unsigned_attributes = read_attributes(r.take()?)?;
        }
        Some(())
    }

    /// The content is plain data both in the encapsulated content info and in the signed content-type attribute, as a PDF
    /// signature's is (RFC 5652 11.1).
    pub fn content_is_data(&self) -> bool {
        if self.content_type != oids::DATA {
            return false;
        }
        match self.attribute(oids::CONTENT_TYPE) {
            Some(values) => {
                values.len() == 1
                    && asn1::parse_one(&values[0]).and_then(|t| t.oid()).as_deref()
                        == Some(oids::DATA)
            }
            None => self.signed_attributes.is_none(),
        }
    }

    pub fn attribute(&self, oid: &str) -> Option<&Vec<Vec<u8>>> {
        self.attributes.iter().find(|a| a.0 == oid).map(|a| &a.1)
    }

    pub fn unsigned_attribute(&self, oid: &str) -> Option<&Vec<Vec<u8>>> {
        self.unsigned_attributes
            .iter()
            .find(|a| a.0 == oid)
            .map(|a| &a.1)
    }

    /// The signer's certificate among the embedded ones.
    pub fn find_signer(&self) -> Option<&Certificate> {
        self.certificates.iter().find(|c| {
            if let (Some(issuer), Some(serial)) = (&self.issuer, &self.serial) {
                c.issuer_der() == issuer.as_slice() && trim(c.serial()) == trim(serial)
            } else if let Some(id) = &self.key_id {
                c.subject_key_id().as_deref() == Some(id.as_slice())
            } else {
                false
            }
        })
    }

    /// The signing-certificate attribute, when there is one, names the signer's certificate by hash; false when it names
    /// another, which would let a signature be moved to a different certificate.
    pub fn signing_certificate_matches(&self, signer: &Certificate) -> bool {
        for (oid, default) in [
            (oids::SIGNING_CERTIFICATE_V2, Hash::Sha256),
            (oids::SIGNING_CERTIFICATE, Hash::Sha1),
        ] {
            let Some(values) = self.attribute(oid) else {
                continue;
            };
            // The attribute binds the signature to one certificate: none or two of them bind it to nothing.
            if values.len() != 1 {
                return false;
            }
            let ok = (|| {
                let attr = asn1::parse_one(&values[0])?;
                let certs = attr.children().take()?;
                let id = certs.children().take()?;
                let mut f = id.children();
                let mut hash = default;
                if oid == oids::SIGNING_CERTIFICATE_V2 && f.peek_tag() == Some(asn1::SEQUENCE) {
                    let alg = f.take()?.children().take()?.oid()?;
                    hash = Hash::from_oid(&alg)?;
                }
                let want = f.take()?.octets()?.into_owned();
                Some(hash.digest(&signer.der) == want)
            })();
            return ok.unwrap_or(false);
        }
        true
    }

    /// The content digest the signer's attributes name.
    pub fn message_digest(&self) -> Option<Vec<u8>> {
        let values = self.attribute(oids::MESSAGE_DIGEST)?;
        if values.len() != 1 {
            return None;
        }
        Some(asn1::parse_one(&values[0])?.octets()?.into_owned())
    }

    pub fn signing_time(&self) -> Option<i64> {
        let values = self.attribute(oids::SIGNING_TIME)?;
        if values.len() != 1 {
            return None;
        }
        let t = asn1::parse_one(&values[0])?;
        match t.tag {
            asn1::UTC_TIME => crate::time::parse_asn1(t.content, false),
            asn1::GENERALIZED_TIME => crate::time::parse_asn1(t.content, true),
            _ => None,
        }
    }
}

fn trim(mut v: &[u8]) -> &[u8] {
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    v
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CmsCheck {
    Ok,
    DigestMismatch,
    BadSignature,
    Unsupported,
}

/// Checks the message digest against the content digest (made with the signer's own digest algorithm) and the
/// signature with the certificate's key.
pub fn check(
    cms: &CmsSignature,
    signer: &Certificate,
    content_digest: &dyn Fn(Hash) -> Vec<u8>,
) -> CmsCheck {
    let Some(hash) = Hash::from_oid(&cms.digest_oid) else {
        return CmsCheck::Unsupported;
    };
    let Some(key) = signer.public_key() else {
        return CmsCheck::BadSignature;
    };
    let digest = if let Some(attrs) = &cms.signed_attributes {
        match cms.message_digest() {
            Some(expected) if ct_eq(&expected, &content_digest(hash)) => {}
            _ => return CmsCheck::DigestMismatch,
        }
        hash.digest(attrs)
    } else {
        // Without signed attributes the signature is over the content itself (RFC 5652 5.4).
        content_digest(hash)
    };
    match key.verify_prehashed(
        &cms.signature_oid,
        &cms.signature_params,
        hash,
        &digest,
        &cms.signature,
    ) {
        Check::Ok => CmsCheck::Ok,
        Check::Bad => CmsCheck::BadSignature,
        Check::Unsupported => CmsCheck::Unsupported,
    }
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
}
