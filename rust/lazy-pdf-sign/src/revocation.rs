//! OCSP responses (RFC 6960) and certificate revocation lists (RFC 5280), read far enough to say what they know of a
//! certificate.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use crate::alg::{Check, Digests, Hash, oids};
use crate::asn1::{self, Tlv};
use crate::cert::Certificate;
use crate::time;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RevocationState {
    /// The data says nothing about the certificate.
    NoData,
    Good,
    Revoked,
}

fn trim(mut v: &[u8]) -> &[u8] {
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    v
}

/// Takes one signature check from what a verification may still spend; false when nothing is left.
fn charge(budget: &Cell<usize>) -> bool {
    let left = budget.get();
    if left == 0 {
        return false;
    }
    budget.set(left - 1);
    true
}

fn key_bits(spki: &[u8]) -> Option<Vec<u8>> {
    let outer = asn1::parse_one(spki)?;
    let mut r = outer.children();
    r.take()?;
    Some(r.take()?.bit_string()?.to_vec())
}

fn general_time(t: Tlv<'_>) -> Option<i64> {
    match t.tag {
        asn1::GENERALIZED_TIME => time::parse_asn1(t.content, true),
        asn1::UTC_TIME => time::parse_asn1(t.content, false),
        _ => None,
    }
}

/// The digest a signature algorithm names.
fn digest_of(signature_oid: &str) -> Hash {
    match signature_oid {
        "1.2.840.113549.1.1.5" | "1.2.840.10045.4.1" => Hash::Sha1,
        "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3" => Hash::Sha384,
        "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4" => Hash::Sha512,
        _ => Hash::Sha256,
    }
}

fn verify_raw(
    issuer: &Certificate,
    sig_oid: &str,
    params: &[u8],
    signature: &[u8],
    digests: &Digests,
    signed: &[u8],
) -> bool {
    issuer.key_ref().is_some_and(|k| {
        k.verify_with(
            sig_oid,
            params,
            digest_of(sig_oid),
            digests,
            signed,
            signature,
        ) == Check::Ok
    })
}

/// A list or response this big is checked against only a few issuers.
const LARGE_SIGNED: usize = 16 * 1024 * 1024;
const LARGE_ISSUERS: usize = 8;

/// A status holds for `at` when it was issued then or later, or its validity (RFC 6960 2.4, RFC 5280 5.1.2.5) spans it.
pub fn covers(this_update: i64, next_update: Option<i64>, at: i64) -> bool {
    this_update >= at || next_update.is_some_and(|n| n >= at)
}

struct Single {
    hash: Hash,
    name_hash: Vec<u8>,
    key_hash: Vec<u8>,
    serial: Vec<u8>,
    good: bool,
    revoked: bool,
    revoked_at: Option<i64>,
    this_update: i64,
    next_update: Option<i64>,
}

pub struct OcspResponse {
    singles: Vec<Single>,
    tbs: Vec<u8>,
    digests: Digests,
    signature_oid: String,
    signature_params: Vec<u8>,
    signature: Vec<u8>,
    certificates: Vec<Certificate>,
    /// Whether each issuer (by its thumbprint) signed this response, so that a response is checked once per issuer.
    signed: RefCell<HashMap<Vec<u8>, bool>>,
    pub produced_at: i64,
    pub raw: Vec<u8>,
}

impl OcspResponse {
    pub fn build_request(certificate: &Certificate, issuer: &Certificate) -> Option<Vec<u8>> {
        let issuer_name = issuer.subject_der();
        let bits = key_bits(issuer.spki())?;
        let id = asn1::seq(&[
            &asn1::seq(&[&asn1::oid(oids::SHA1), &asn1::null()]),
            &asn1::octet_string(&Hash::Sha1.digest(issuer_name)),
            &asn1::octet_string(&Hash::Sha1.digest(&bits)),
            &asn1::tlv(asn1::INTEGER, certificate.serial()),
        ]);
        Some(asn1::seq(&[&asn1::seq(&[&asn1::seq(&[&asn1::seq(&[
            &id,
        ])])])]))
    }

    /// Reads an OCSPResponse that carries a BasicOCSPResponse; none for anything else, including one that is not "successful".
    pub fn parse(der: &[u8]) -> Option<OcspResponse> {
        let top = asn1::parse_one(der)?;
        let mut r = top.children();
        if r.take()?.small_int()? != 0 {
            return None;
        }
        let bytes = r.take()?.children().take()?;
        let mut b = bytes.children();
        b.take()?.oid()?;
        let basic_der = b.take()?.octets()?.into_owned();
        let basic = asn1::parse_one(&basic_der)?;
        let mut parts = basic.children();
        let tbs = parts.take()?;
        let (signature_oid, signature_params) = crate::alg::algorithm_identifier(&mut parts)?;
        let signature = parts.take()?.bit_string()?.to_vec();
        let mut certificates = Vec::new();
        if let Some(c) = parts.take()
            && c.is_context(0)
            && let Some(list) = c.children().take()
        {
            let mut items = list.children();
            while let Some(Some(item)) = items.next() {
                if let Some(cert) = Certificate::from_der(item.raw) {
                    certificates.push(cert);
                }
            }
        }

        let mut data = tbs.children();
        if data.peek_tag() == Some(0xA0) {
            data.take()?;
        }
        data.take()?; // responderID
        let produced_at = general_time(data.take()?)?;
        let responses = data.take()?;
        let mut singles = Vec::new();
        let mut list = responses.children();
        while let Some(single) = list.next() {
            let single = single?;
            let mut s = single.children();
            let id = s.take()?;
            let mut i = id.children();
            let hash = Hash::from_oid(&i.take()?.children().take()?.oid()?);
            let name_hash = i.take()?.octets()?.into_owned();
            let key_hash = i.take()?.octets()?.into_owned();
            let serial = trim(i.take()?.content).to_vec();
            let status = s.take()?;
            let (good, revoked) = (status.is_context(0), status.is_context(1));
            let revoked_at = if revoked {
                status.children().take().and_then(general_time)
            } else {
                None
            };
            let this_update = general_time(s.take()?)?;
            let next_update = s
                .take_if(0xA0)
                .and_then(|n| n.children().take())
                .and_then(general_time);
            if let Some(hash) = hash {
                singles.push(Single {
                    hash,
                    name_hash,
                    key_hash,
                    serial,
                    good,
                    revoked,
                    revoked_at,
                    this_update,
                    next_update,
                });
            }
        }
        Some(OcspResponse {
            singles,
            tbs: tbs.raw.to_vec(),
            digests: Digests::default(),
            signature_oid,
            signature_params,
            signature,
            certificates,
            signed: RefCell::new(HashMap::new()),
            produced_at,
            raw: der.to_vec(),
        })
    }

    /// What the response says of `certificate` if `issuer`, or a responder it authorised, signed it. With a time, "good"
    /// counts only when the response says so for that time.
    pub fn about(
        &self,
        certificate: &Certificate,
        issuer: &Certificate,
        at: Option<i64>,
        budget: &Cell<usize>,
    ) -> (RevocationState, Option<i64>) {
        let serial = trim(certificate.serial());
        let Some(bits) = key_bits(issuer.spki()) else {
            return (RevocationState::NoData, None);
        };
        for r in &self.singles {
            if r.serial != serial
                || r.name_hash != r.hash.digest(issuer.subject_der())
                || r.key_hash != r.hash.digest(&bits)
            {
                continue;
            }
            if !self.signed_by(issuer, budget) {
                return (RevocationState::NoData, None);
            }
            let mut state = if r.revoked {
                RevocationState::Revoked
            } else if r.good {
                RevocationState::Good
            } else {
                RevocationState::NoData
            };
            // A "good" newer than the response that carries it was not known when the responder signed (RFC 6960 4.2.2.1).
            if state == RevocationState::Good
                && (r.this_update > self.produced_at
                    || at.is_some_and(|t| !covers(r.this_update, r.next_update, t)))
            {
                state = RevocationState::NoData;
            }
            return (state, r.revoked_at);
        }
        (RevocationState::NoData, None)
    }

    fn signed_by(&self, issuer: &Certificate, budget: &Cell<usize>) -> bool {
        let key = issuer.thumbprint();
        if let Some(known) = self.signed.borrow().get(&key) {
            return *known;
        }
        // Out of checks is no answer, and is not remembered as one.
        let Some(result) = self.check_signature(issuer, budget) else {
            return false;
        };
        self.signed.borrow_mut().insert(key, result);
        result
    }

    fn check_signature(&self, issuer: &Certificate, budget: &Cell<usize>) -> Option<bool> {
        if self.tbs.len() > LARGE_SIGNED && self.signed.borrow().len() >= LARGE_ISSUERS {
            return Some(false);
        }
        if !charge(budget) {
            return None;
        }
        if verify_raw(
            issuer,
            &self.signature_oid,
            &self.signature_params,
            &self.signature,
            &self.digests,
            &self.tbs,
        ) {
            return Some(true);
        }
        // A certificate the issuer made for answering OCSP (RFC 6960 4.2.2.2) that came with the response; it has to hold
        // when it answered, whatever the clock says now. Each one costs two checks.
        for c in &self.certificates {
            if c.issuer_der() != issuer.subject_der()
                || self.produced_at < c.not_before()
                || self.produced_at > c.not_after()
            {
                continue;
            }
            let may_sign = matches!(c.extended_key_usage(), Some(Some(e)) if e.iter().any(|o| o == oids::OCSP_SIGNING));
            if !may_sign {
                continue;
            }
            if !charge(budget) || !charge(budget) {
                return None;
            }
            if c.verify_issued_by(issuer) == Check::Ok
                && verify_raw(
                    c,
                    &self.signature_oid,
                    &self.signature_params,
                    &self.signature,
                    &self.digests,
                    &self.tbs,
                )
            {
                return Some(true);
            }
        }
        Some(false)
    }
}

struct Scope {
    points: Vec<String>,
    only_user: bool,
    only_ca: bool,
    other: bool,
}

pub struct Crl {
    issuer: Vec<u8>,
    tbs: Vec<u8>,
    digests: Digests,
    signature_oid: String,
    signature_params: Vec<u8>,
    signature: Vec<u8>,
    /// The serials of the list, one after the other, and where each is, sorted so that a serial is looked up by bisection.
    serials: Vec<u8>,
    revoked: Vec<(u32, u32, i64)>,
    /// Whether each issuer (by its thumbprint) signed this list.
    signed: RefCell<HashMap<Vec<u8>, bool>>,
    scope: Option<Scope>,
    delta: bool,
    pub this_update: i64,
    pub next_update: Option<i64>,
    pub raw: Vec<u8>,
}

/// A list with more entries than this is not read; it says nothing rather than something cut short.
const MAX_REVOKED: usize = 2_000_000;

impl Crl {
    pub fn parse(der: &[u8]) -> Option<Crl> {
        let top = asn1::parse_one(der)?;
        let mut r = top.children();
        let tbs = r.take()?;
        let (signature_oid, signature_params) = crate::alg::algorithm_identifier(&mut r)?;
        let signature = r.take()?.bit_string()?.to_vec();
        let mut f = tbs.children();
        f.take_if(asn1::INTEGER);
        f.take_if(asn1::SEQUENCE)?;
        let issuer = f.take_if(asn1::SEQUENCE)?.raw.to_vec();
        let this_update = general_time(f.take()?)?;
        let mut next_update = None;
        if matches!(f.peek_tag(), Some(asn1::UTC_TIME | asn1::GENERALIZED_TIME)) {
            next_update = general_time(f.take()?);
        }
        let mut serials: Vec<u8> = Vec::new();
        let mut revoked: Vec<(u32, u32, i64)> = Vec::new();
        if f.peek_tag() == Some(asn1::SEQUENCE) {
            let entries = f.take()?;
            let mut list = entries.children();
            while let Some(entry) = list.next() {
                let entry = entry?;
                let mut e = entry.children();
                let serial = trim(e.take_if(asn1::INTEGER)?.content);
                let at = general_time(e.take()?)?;
                if revoked.len() >= MAX_REVOKED {
                    return None;
                }
                revoked.push((
                    u32::try_from(serials.len()).ok()?,
                    u32::try_from(serial.len()).ok()?,
                    at,
                ));
                serials.extend_from_slice(serial);
            }
        }
        let slice = |e: &(u32, u32, i64)| &serials[e.0 as usize..(e.0 + e.1) as usize];
        // A serial listed twice counts as listed at its first time.
        revoked.sort_by(|a, b| slice(a).cmp(slice(b)));
        revoked.dedup_by(|b, a| slice(a) == slice(b));
        let mut scope = None;
        let mut delta = false;
        if let Some(ext) = f.take_if(0xA0)
            && let Some(list) = ext.children().take()
        {
            let mut items = list.children();
            while let Some(item) = items.take() {
                let mut e = item.children();
                let oid = e.take()?.oid()?;
                e.take_if(asn1::BOOLEAN);
                let value = e.take()?.octets()?.into_owned();
                if oid == "2.5.29.27" {
                    delta = true;
                } else if oid == "2.5.29.28" {
                    scope = Some(read_scope(&value));
                }
            }
        }
        Some(Crl {
            issuer,
            tbs: tbs.raw.to_vec(),
            digests: Digests::default(),
            signature_oid,
            signature_params,
            signature,
            serials,
            revoked,
            signed: RefCell::new(HashMap::new()),
            scope,
            delta,
            this_update,
            next_update,
            raw: der.to_vec(),
        })
    }

    /// The list is by `issuer`, carries its signature and covers `certificate`; the status of the certificate on it. A
    /// list is complete for the certificate or says nothing: a delta list or one for other certificates never makes a
    /// certificate good. With a time, "good" counts only when the list holds for it.
    pub fn about(
        &self,
        certificate: &Certificate,
        issuer: &Certificate,
        at: Option<i64>,
        budget: &Cell<usize>,
    ) -> (RevocationState, Option<i64>) {
        const NONE: (RevocationState, Option<i64>) = (RevocationState::NoData, None);
        if self.issuer != issuer.subject_der() || certificate.issuer_der() != self.issuer {
            return NONE;
        }
        // The issuer may sign lists: no key usage extension, or one with cRLSign (bit 6).
        match issuer.key_usage() {
            None => return NONE,
            Some(Some(bits)) if bits & 0x02 == 0 => return NONE,
            _ => {}
        }
        if !self.signed_by(issuer, budget) {
            return NONE;
        }
        // A name on any list its issuer signed is revoked; only a complete list can clear it.
        let wanted = trim(certificate.serial());
        let found = self
            .revoked
            .binary_search_by(|e| self.serials[e.0 as usize..(e.0 + e.1) as usize].cmp(wanted));
        if let Ok(index) = found {
            return (RevocationState::Revoked, Some(self.revoked[index].2));
        }
        if self.delta || !self.in_scope(certificate) {
            return NONE;
        }
        match at {
            Some(t) if !covers(self.this_update, self.next_update, t) => NONE,
            _ => (RevocationState::Good, None),
        }
    }

    fn signed_by(&self, issuer: &Certificate, budget: &Cell<usize>) -> bool {
        let key = issuer.thumbprint();
        if let Some(known) = self.signed.borrow().get(&key) {
            return *known;
        }
        if self.tbs.len() > LARGE_SIGNED && self.signed.borrow().len() >= LARGE_ISSUERS {
            return false;
        }
        if !charge(budget) {
            return false;
        }
        let ok = verify_raw(
            issuer,
            &self.signature_oid,
            &self.signature_params,
            &self.signature,
            &self.digests,
            &self.tbs,
        );
        self.signed.borrow_mut().insert(key, ok);
        ok
    }

    fn in_scope(&self, certificate: &Certificate) -> bool {
        let Some(scope) = &self.scope else {
            return true;
        };
        let Some((authority, _)) = certificate.basic_constraints() else {
            return false;
        };
        if scope.other || (scope.only_user && authority) || (scope.only_ca && !authority) {
            return false;
        }
        scope.points.is_empty()
            || certificate
                .crl_urls()
                .iter()
                .any(|u| scope.points.contains(u))
    }
}

/// The issuingDistributionPoint extension (RFC 5280 5.2.5): the part of the issuer's certificates the list speaks for.
fn read_scope(der: &[u8]) -> Scope {
    let mut scope = Scope {
        points: Vec::new(),
        only_user: false,
        only_ca: false,
        other: false,
    };
    let Some(top) = asn1::parse_one(der) else {
        scope.other = true;
        return scope;
    };
    let mut r = top.children();
    while let Some(field) = r.take() {
        if field.tag & 0xC0 != 0x80 {
            scope.other = true;
            continue;
        }
        match field.tag & 0x1F {
            0 => match field.children().take() {
                Some(names) if names.is_context(0) => {
                    let mut n = names.children();
                    while let Some(name) = n.take() {
                        if name.is_context(6) {
                            scope
                                .points
                                .push(String::from_utf8_lossy(name.content).into_owned());
                        } else {
                            scope.other = true;
                        }
                    }
                }
                _ => scope.other = true,
            },
            1 => scope.only_user = field.content.first().is_some_and(|b| *b != 0),
            2 => scope.only_ca = field.content.first().is_some_and(|b| *b != 0),
            _ => scope.other = true,
        }
    }
    scope
}

/// Certificates and revocation data a file carries for its signatures.
#[derive(Default)]
pub struct ValidationData {
    pub certificates: Vec<Certificate>,
    pub ocsps: Vec<OcspResponse>,
    pub crls: Vec<Crl>,
    /// A response or list that decided something was signed with SHA-1 or MD5.
    pub weak: Cell<bool>,
}

impl ValidationData {
    /// adbe-revocationInfoArchival: CRLs and OCSP responses the signer put in the signature itself.
    pub fn read_archival(&mut self, values: &[Vec<u8>]) {
        for value in values {
            let Some(info) = asn1::parse_one(value) else {
                continue;
            };
            let mut r = info.children();
            while let Some(Some(group)) = r.next() {
                let Some(list) = group.children().take() else {
                    continue;
                };
                let mut items = list.children();
                while let Some(Some(item)) = items.next() {
                    match group.tag & 0x1F {
                        0 => self.crls.extend(Crl::parse(item.raw)),
                        1 => self.ocsps.extend(OcspResponse::parse(item.raw)),
                        _ => {}
                    }
                }
            }
        }
    }

    /// What the data says of `certificate`; a revocation comes with its time.
    pub fn check(
        &self,
        certificate: &Certificate,
        issuer: &Certificate,
        at: Option<i64>,
        budget: &Cell<usize>,
    ) -> (RevocationState, Option<i64>) {
        let mut state = RevocationState::NoData;
        for ocsp in &self.ocsps {
            let (s, when) = ocsp.about(certificate, issuer, at, budget);
            if s != RevocationState::NoData && crate::alg::is_weak_signature(&ocsp.signature_oid) {
                self.weak.set(true);
            }
            if s == RevocationState::Revoked {
                return (s, when);
            }
            if s == RevocationState::Good {
                state = s;
            }
        }
        for crl in &self.crls {
            let (s, when) = crl.about(certificate, issuer, at, budget);
            if s != RevocationState::NoData && crate::alg::is_weak_signature(&crl.signature_oid) {
                self.weak.set(true);
            }
            if s == RevocationState::Revoked {
                return (s, when);
            }
            if s == RevocationState::Good && state == RevocationState::NoData {
                state = s;
            }
        }
        (state, None)
    }
}
