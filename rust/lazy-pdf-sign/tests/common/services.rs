//! Servers for the tests: a time stamp authority, an OCSP responder and a CRL, answering through a recording transport.

use std::cell::RefCell;

use lazy_pdf_sign::alg::{Hash, HashSigner, oids};
use lazy_pdf_sign::asn1;
use lazy_pdf_sign::cert::Certificate;
use lazy_pdf_sign::keys::Identity;
use lazy_pdf_sign::types::Transport;

use super::pki::{self, Spec};

pub struct Authority {
    pub tsa: Identity,
    pub time: i64,
    /// Leaves the nonce of the request out of the answer.
    pub omit_nonce: bool,
}

fn attribute(oid: &str, value: &[u8]) -> Vec<u8> {
    asn1::seq(&[&asn1::oid(oid), &asn1::set_of(vec![value.to_vec()])])
}

/// A CMS SignedData over `content` with eContentType `content_type`, signed by `id`.
fn signed_data(
    id: &Identity,
    content_type: &str,
    content: &[u8],
    extra: &[&Certificate],
) -> Vec<u8> {
    let issuer_serial = asn1::seq(&[
        &asn1::seq(&[&asn1::tlv(0xA4, id.certificate.issuer_der())]),
        &asn1::tlv(asn1::INTEGER, id.certificate.serial()),
    ]);
    let cert_id = asn1::seq(&[
        &asn1::octet_string(&Hash::Sha256.digest(&id.certificate.der)),
        &issuer_serial,
    ]);
    let ess = asn1::seq(&[&asn1::seq(&[&cert_id])]);
    let attrs = vec![
        attribute(oids::CONTENT_TYPE, &asn1::oid(content_type)),
        attribute(
            oids::MESSAGE_DIGEST,
            &asn1::octet_string(&Hash::Sha256.digest(content)),
        ),
        attribute(oids::SIGNING_CERTIFICATE_V2, &ess),
    ];
    let signed = asn1::set_of(attrs);
    let raw = id
        .key
        .sign_hash(&Hash::Sha256.digest(&signed), Hash::Sha256)
        .unwrap();
    let mut implicit = signed.clone();
    implicit[0] = 0xA0;
    let digest_alg = asn1::seq(&[&asn1::oid(oids::SHA256), &asn1::null()]);
    let signer_info = asn1::seq(&[
        &asn1::int(1),
        &asn1::seq(&[
            id.certificate.issuer_der(),
            &asn1::tlv(asn1::INTEGER, id.certificate.serial()),
        ]),
        &digest_alg,
        &implicit,
        &asn1::seq(&[&asn1::oid(oids::RSA_ENCRYPTION), &asn1::null()]),
        &asn1::octet_string(&raw),
    ]);
    let mut certs = vec![id.certificate.der.to_vec()];
    certs.extend(extra.iter().map(|c| c.der.to_vec()));
    let mut cert_set = asn1::set_of(certs);
    cert_set[0] = 0xA0;
    let encapsulated = asn1::seq(&[
        &asn1::oid(content_type),
        &asn1::explicit(0, &asn1::octet_string(content)),
    ]);
    let data = asn1::seq(&[
        &asn1::int(3),
        &asn1::set_of(vec![digest_alg]),
        &encapsulated,
        &cert_set,
        &asn1::set_of(vec![signer_info]),
    ]);
    asn1::seq(&[&asn1::oid(oids::SIGNED_DATA), &asn1::explicit(0, &data)])
}

impl Authority {
    pub fn new(time: i64) -> Authority {
        let spec = Spec {
            eku: vec![oids::TIME_STAMPING],
            ..Spec::leaf("Test Time Stamp Authority")
        };
        Authority {
            tsa: pki::issue(None, pki::rsa_key(1), &spec),
            time,
            omit_nonce: false,
        }
    }

    pub fn under(issuer: &Identity, time: i64) -> Authority {
        let spec = Spec {
            eku: vec![oids::TIME_STAMPING],
            serial: 9,
            ..Spec::leaf("Test Time Stamp Authority")
        };
        Authority {
            tsa: pki::issue(Some(issuer), pki::rsa_key(2), &spec),
            time,
            omit_nonce: false,
        }
    }

    /// The response to a TimeStampReq.
    pub fn respond(&self, request: &[u8]) -> Vec<u8> {
        let req = asn1::parse_one(request).unwrap();
        let mut r = req.children();
        r.take().unwrap(); // version
        let imprint = r.take().unwrap();
        let nonce = r.take_if(asn1::INTEGER).map(|n| n.content.to_vec());
        let (y, mo, d, h, mi, s) = lazy_pdf_sign::time::broken_down(self.time);
        let mut info = vec![
            asn1::int(1),
            asn1::oid("1.2.3.4.1"),
            imprint.raw.to_vec(),
            asn1::int(77),
            asn1::generalized_time(&format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z")),
        ];
        if let Some(n) = nonce.filter(|_| !self.omit_nonce) {
            info.push(asn1::tlv(asn1::INTEGER, &n));
        }
        let info = asn1::seq(&info.iter().map(Vec::as_slice).collect::<Vec<_>>());
        let token = signed_data(&self.tsa, oids::TST_INFO, &info, &[]);
        asn1::seq(&[&asn1::seq(&[&asn1::int(0)]), &token])
    }
}

/// An OCSP response saying `status` for `certificate`, signed by `issuer`.
pub fn ocsp_response(
    certificate: &Certificate,
    issuer: &Identity,
    revoked_at: Option<i64>,
    produced: i64,
    this_update: i64,
    next: Option<i64>,
) -> Vec<u8> {
    ocsp_response_signed(
        certificate,
        issuer,
        revoked_at,
        produced,
        this_update,
        next,
        Hash::Sha256,
    )
}

pub fn ocsp_response_signed(
    certificate: &Certificate,
    issuer: &Identity,
    revoked_at: Option<i64>,
    produced: i64,
    this_update: i64,
    next: Option<i64>,
    hash: Hash,
) -> Vec<u8> {
    let mut spki = asn1::parse_one(issuer.certificate.spki())
        .unwrap()
        .children();
    spki.take();
    let key_bits = spki.take().unwrap().bit_string().unwrap().to_vec();
    let cert_id = asn1::seq(&[
        &asn1::seq(&[&asn1::oid(oids::SHA1), &asn1::null()]),
        &asn1::octet_string(&Hash::Sha1.digest(issuer.certificate.subject_der())),
        &asn1::octet_string(&Hash::Sha1.digest(&key_bits)),
        &asn1::tlv(asn1::INTEGER, certificate.serial()),
    ]);
    let time = |t: i64| {
        let (y, mo, d, h, mi, s) = lazy_pdf_sign::time::broken_down(t);
        asn1::generalized_time(&format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z"))
    };
    let status = match revoked_at {
        Some(t) => asn1::tlv(0xA1, &time(t)),
        None => vec![0x80, 0],
    };
    let mut single = vec![cert_id, status, time(this_update)];
    if let Some(n) = next {
        single.push(asn1::explicit(0, &time(n)));
    }
    let single = asn1::seq(&single.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let data = asn1::seq(&[
        &asn1::tlv(0xA2, &asn1::octet_string(&Hash::Sha1.digest(&key_bits))),
        &time(produced),
        &asn1::seq(&[&single]),
    ]);
    let raw = issuer.key.sign_hash(&hash.digest(&data), hash).unwrap();
    let basic = asn1::seq(&[
        &data,
        &asn1::seq(&[&asn1::oid(rsa_oid(hash)), &asn1::null()]),
        &asn1::bit_string(&raw),
    ]);
    let bytes = asn1::seq(&[
        &asn1::oid("1.3.6.1.5.5.7.48.1.1"),
        &asn1::octet_string(&basic),
    ]);
    asn1::seq(&[
        &asn1::tlv(asn1::ENUMERATED, &[0]),
        &asn1::explicit(0, &bytes),
    ])
}

/// A CRL by `issuer` that lists the serials given.
pub fn crl(issuer: &Identity, revoked: &[(&[u8], i64)], this_update: i64, next: i64) -> Vec<u8> {
    crl_signed(issuer, revoked, this_update, next, Hash::Sha256)
}

fn rsa_oid(hash: Hash) -> &'static str {
    match hash {
        Hash::Sha1 => "1.2.840.113549.1.1.5",
        _ => "1.2.840.113549.1.1.11",
    }
}

pub fn crl_signed(
    issuer: &Identity,
    revoked: &[(&[u8], i64)],
    this_update: i64,
    next: i64,
    hash: Hash,
) -> Vec<u8> {
    let alg = asn1::seq(&[&asn1::oid(rsa_oid(hash)), &asn1::null()]);
    let entries: Vec<Vec<u8>> = revoked
        .iter()
        .map(|(serial, at)| {
            asn1::seq(&[
                &asn1::tlv(asn1::INTEGER, serial),
                &lazy_pdf_sign::time::asn1_time(*at),
            ])
        })
        .collect();
    let mut parts = vec![
        asn1::int(1),
        alg.clone(),
        issuer.certificate.subject_der().to_vec(),
        lazy_pdf_sign::time::asn1_time(this_update),
        lazy_pdf_sign::time::asn1_time(next),
    ];
    if !entries.is_empty() {
        parts.push(asn1::seq(
            &entries.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        ));
    }
    let tbs = asn1::seq(&parts.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let raw = issuer.key.sign_hash(&hash.digest(&tbs), hash).unwrap();
    asn1::seq(&[&tbs, &alg, &asn1::bit_string(&raw)])
}

type Handler = Box<dyn Fn(&[u8]) -> Option<Vec<u8>>>;

/// Answers by URL and remembers what it was asked.
#[derive(Default)]
pub struct Network {
    posts: Vec<(String, Handler)>,
    gets: Vec<(String, Vec<u8>)>,
    pub calls: RefCell<Vec<String>>,
}

impl Network {
    pub fn on_post(
        mut self,
        url: &str,
        handler: impl Fn(&[u8]) -> Option<Vec<u8>> + 'static,
    ) -> Network {
        self.posts.push((url.to_string(), Box::new(handler)));
        self
    }

    pub fn on_get(mut self, url: &str, body: Vec<u8>) -> Network {
        self.gets.push((url.to_string(), body));
        self
    }

    pub fn log(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

impl Transport for Network {
    fn post(&self, url: &str, _content_type: &str, body: &[u8]) -> Option<Vec<u8>> {
        self.calls.borrow_mut().push(format!("POST {url}"));
        self.posts
            .iter()
            .find(|(u, _)| u == url)
            .and_then(|(_, h)| h(body))
    }

    fn get(&self, url: &str) -> Option<Vec<u8>> {
        self.calls.borrow_mut().push(format!("GET {url}"));
        self.gets
            .iter()
            .find(|(u, _)| u == url)
            .map(|(_, b)| b.clone())
    }
}
