//! Building a certificate path to the anchors the app trusts, and judging it at a time.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::collections::HashMap;

use crate::alg::{Check, oids};
use crate::cert::{
    Certificate, KU_DIGITAL_SIGNATURE, KU_KEY_CERT_SIGN, KU_NON_REPUDIATION,
    digest_signing_purposes,
};

const MAX_PATH: usize = 10;
const MAX_FETCHES: usize = 4;

#[derive(Clone, Debug)]
pub struct TrustResult {
    /// The path ends in one of the anchors and each link holds.
    pub trusted: bool,
    /// Every certificate of the path was valid at the time asked about.
    pub time_valid: bool,
    pub chain: Vec<Certificate>,
    /// No issuer was found for the last certificate, and it is no anchor.
    pub partial: bool,
}

/// Fetches an issuer by the links of a certificate; the app's transport answers.
pub type IssuerFetch<'a> = &'a mut dyn FnMut(&Certificate) -> Option<Certificate>;

/// What a certificate is for: a signature on a document, or a time stamp.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Signing,
    TimeStamp,
}

/// The path of `certificate` up to `anchors`, using `extra` as intermediates, trusted only when the certificate is also meant for
/// the job. `fetched` holds the issuers fetched so far by the certificate they were fetched for.
pub fn evaluate(
    certificate: &Certificate,
    extra: &[Certificate],
    at: i64,
    anchors: &[Certificate],
    purpose: Purpose,
    mut fetch: Option<IssuerFetch<'_>>,
    fetched: &mut HashMap<Vec<u8>, Option<Certificate>>,
) -> TrustResult {
    let mut pool: Vec<Certificate> = extra.to_vec();
    let mut result = settle(certificate, &pool, at, anchors);
    let mut rounds = 0;
    while !result.trusted && result.partial && rounds < MAX_FETCHES {
        rounds += 1;
        let Some(fetch) = fetch.as_deref_mut() else {
            break;
        };
        let Some(last) = result.chain.last().cloned() else {
            break;
        };
        let key = last.thumbprint();
        // Kept by the caller across the whole verify, a miss included, so a signer repeated in a file is not fetched for again.
        let issuer = match fetched.get(&key) {
            Some(known) => known.clone(),
            None => {
                let got = fetch(&last);
                fetched.insert(key, got.clone());
                got
            }
        };
        match issuer {
            Some(i) if !pool.contains(&i) => pool.push(i),
            _ => break,
        }
        result = settle(certificate, &pool, at, anchors);
    }
    if suits(certificate, purpose) {
        result
    } else {
        TrustResult {
            trusted: false,
            ..result
        }
    }
}

fn settle(
    certificate: &Certificate,
    pool: &[Certificate],
    at: i64,
    anchors: &[Certificate],
) -> TrustResult {
    // A signer the caller trusts by itself ends the path at once.
    if anchors.contains(certificate) {
        return TrustResult {
            trusted: true,
            time_valid: valid_at(certificate, at),
            chain: vec![certificate.clone()],
            partial: false,
        };
    }
    let mut chain = vec![certificate.clone()];
    if extend(&mut chain, pool, anchors) {
        let time_valid = chain.iter().all(|c| valid_at(c, at));
        return TrustResult {
            trusted: true,
            time_valid,
            chain,
            partial: false,
        };
    }
    // Not trusted: report the longest path the pool gives, to ask for the missing issuer.
    let mut path = vec![certificate.clone()];
    loop {
        let last = path.last().cloned().unwrap_or_else(|| certificate.clone());
        if last.is_self_issued() || path.len() >= MAX_PATH {
            let time_valid = path.iter().all(|c| valid_at(c, at));
            return TrustResult {
                trusted: false,
                time_valid,
                chain: path,
                partial: false,
            };
        }
        let next = pool.iter().find(|c| {
            !path.contains(c) && last.verify_issued_by(c) == Check::Ok && is_ca(c, path.len() - 1)
        });
        match next {
            Some(n) => path.push(n.clone()),
            None => {
                let time_valid = path.iter().all(|c| valid_at(c, at));
                return TrustResult {
                    trusted: false,
                    time_valid,
                    chain: path,
                    partial: true,
                };
            }
        }
    }
}

/// Appends issuers until an anchor ends the path; depth-first over the pool, so a cross-certified authority with two
/// issuers is tried both ways.
fn extend(chain: &mut Vec<Certificate>, pool: &[Certificate], anchors: &[Certificate]) -> bool {
    if chain.len() >= MAX_PATH {
        return false;
    }
    let last = chain[chain.len() - 1].clone();
    // Anchors first.
    for a in anchors {
        if !chain.contains(a)
            && last.verify_issued_by(a) == Check::Ok
            && is_ca(a, chain.len() - 1)
            && !a.has_unknown_critical()
        {
            chain.push(a.clone());
            return true;
        }
    }
    for c in pool {
        if chain.contains(c)
            || last.verify_issued_by(c) != Check::Ok
            || !is_ca(c, chain.len() - 1)
            || c.has_unknown_critical()
        {
            continue;
        }
        chain.push(c.clone());
        if extend(chain, pool, anchors) {
            return true;
        }
        chain.pop();
    }
    false
}

/// Whether `c` may issue certificates, with `below` certificates between it and the end of the path.
fn is_ca(c: &Certificate, below: usize) -> bool {
    let Some((ca, limit)) = c.basic_constraints() else {
        return false;
    };
    // A version 1 root has no extensions at all and is a CA by being trusted; the others must say so.
    if !ca && (c.has_basic_constraints() || !c.is_self_issued()) {
        return false;
    }
    if let Some(l) = limit
        && (l as usize) < below
    {
        return false;
    }
    match c.key_usage() {
        None => false,
        Some(Some(bits)) => bits & KU_KEY_CERT_SIGN != 0,
        Some(None) => true,
    }
}

pub fn valid_at(c: &Certificate, at: i64) -> bool {
    c.not_before() <= at && at <= c.not_after()
}

// RFC 5280 4.2.1.3 and 4.2.1.12; RFC 3161 2.3 asks a time stamp authority for the one purpose. The extensions decode when
// read, and a certificate in a file may carry one that does not: it suits nothing.
fn suits(c: &Certificate, purpose: Purpose) -> bool {
    match c.key_usage() {
        None => return false,
        Some(Some(bits)) if bits & (KU_DIGITAL_SIGNATURE | KU_NON_REPUDIATION) == 0 => {
            return false;
        }
        _ => {}
    }
    match c.extended_key_usage() {
        None => false,
        Some(None) => purpose == Purpose::Signing,
        Some(Some(oids_)) => match purpose {
            Purpose::TimeStamp => oids_.iter().any(|o| o == oids::TIME_STAMPING),
            Purpose::Signing => oids_
                .iter()
                .any(|o| digest_signing_purposes().contains(&o.as_str())),
        },
    }
}
