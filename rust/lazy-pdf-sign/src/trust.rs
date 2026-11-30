//! Building a certificate path to the anchors the app trusts, and judging it at a time.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::collections::{HashMap, HashSet};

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
    /// How many signature checks the search made.
    pub checks: usize,
}

/// Fetches an issuer by the links of a certificate; the app's transport answers.
pub type IssuerFetch<'a> = &'a mut dyn FnMut(&Certificate) -> Option<Certificate>;

/// What a certificate is for: a signature on a document, or a time stamp.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Signing,
    TimeStamp,
}

/// Signature checks one search may make; a pool built to waste them ends untrusted.
const MAX_CHECKS: usize = 1000;
/// Signature checks all searches of one verification may make.
pub const MAX_TOTAL_CHECKS: usize = 100_000;

/// The path of `certificate` up to `anchors`, using `extra` as intermediates, trusted only when the certificate is also meant for
/// the job. `fetched` holds the issuers fetched so far by the certificate they were fetched for; `budget` is what is left of the
/// signature checks the whole verification may make.
#[allow(clippy::too_many_arguments)]
pub fn evaluate(
    certificate: &Certificate,
    extra: &[Certificate],
    at: i64,
    anchors: &[Certificate],
    purpose: Purpose,
    mut fetch: Option<IssuerFetch<'_>>,
    fetched: &mut HashMap<Vec<u8>, Option<Certificate>>,
    budget: &mut usize,
) -> TrustResult {
    let mut pool: Vec<Certificate> = extra.to_vec();
    let mut result = settle(certificate, &pool, at, anchors, budget);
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
        result = settle(certificate, &pool, at, anchors, budget);
    }
    // The certificate itself has to be one this reader can judge in full.
    if suits(certificate, purpose) && !certificate.has_unknown_critical() {
        result
    } else {
        TrustResult {
            trusted: false,
            ..result
        }
    }
}

/// The certificates a search walks: the one to judge, the pool without look-alikes, then the anchors. Two pool certificates
/// with one subject and one key are the same authority as far as a path goes, so only the first is kept.
struct Search<'a> {
    nodes: Vec<&'a Certificate>,
    pool_end: usize,
    checks: usize,
    limit: usize,
    cache: HashMap<(usize, usize), bool>,
    dead: HashSet<usize>,
}

impl<'a> Search<'a> {
    fn new(
        certificate: &'a Certificate,
        pool: &'a [Certificate],
        anchors: &'a [Certificate],
        limit: usize,
    ) -> Search<'a> {
        let mut nodes = vec![certificate];
        let mut seen: HashSet<(&[u8], &[u8])> =
            HashSet::from([(certificate.subject_der(), certificate.spki())]);
        for a in anchors {
            seen.insert((a.subject_der(), a.spki()));
        }
        for c in pool {
            if !nodes.contains(&c) && seen.insert((c.subject_der(), c.spki())) {
                nodes.push(c);
            }
        }
        let pool_end = nodes.len();
        nodes.extend(anchors.iter().filter(|a| *a != certificate));
        Search {
            nodes,
            pool_end,
            checks: 0,
            limit,
            cache: HashMap::new(),
            dead: HashSet::new(),
        }
    }

    fn exhausted(&self) -> bool {
        self.checks >= self.limit
    }

    /// Whether `issuer` made `child`'s signature; each pair is checked once and each check counts.
    fn issued(&mut self, child: usize, issuer: usize) -> bool {
        if let Some(known) = self.cache.get(&(child, issuer)) {
            return *known;
        }
        if self.exhausted() {
            return false;
        }
        self.checks += 1;
        let ok = self.nodes[child].verify_issued_by(self.nodes[issuer]) == Check::Ok;
        self.cache.insert((child, issuer), ok);
        ok
    }

    /// Appends issuers until an anchor ends the path; depth-first, with a node that led nowhere not tried again.
    fn extend(&mut self, chain: &mut Vec<usize>) -> bool {
        if chain.len() >= MAX_PATH {
            return false;
        }
        let last = chain[chain.len() - 1];
        for a in self.pool_end..self.nodes.len() {
            if !chain.contains(&a)
                && is_ca(self.nodes[a], chain.len() - 1, true)
                && !self.nodes[a].has_unknown_critical()
                && self.issued(last, a)
            {
                chain.push(a);
                return true;
            }
        }
        for c in 1..self.pool_end {
            if chain.contains(&c)
                || self.dead.contains(&c)
                || !is_ca(self.nodes[c], chain.len() - 1, false)
                || self.nodes[c].has_unknown_critical()
                || !self.issued(last, c)
            {
                continue;
            }
            chain.push(c);
            if self.extend(chain) {
                return true;
            }
            chain.pop();
            if !self.exhausted() {
                self.dead.insert(c);
            }
        }
        false
    }

    /// The longest path the pool gives, to ask for the missing issuer, and whether it ended at a self-issued certificate.
    fn longest(&mut self) -> (Vec<usize>, bool) {
        let mut path = vec![0usize];
        loop {
            let last = path[path.len() - 1];
            if self.nodes[last].is_self_issued() || path.len() >= MAX_PATH {
                return (path, true);
            }
            let mut next = None;
            for c in 1..self.pool_end {
                if !path.contains(&c)
                    && is_ca(self.nodes[c], path.len() - 1, false)
                    && self.issued(last, c)
                {
                    next = Some(c);
                    break;
                }
            }
            match next {
                Some(n) => path.push(n),
                None => return (path, false),
            }
        }
    }
}

fn settle(
    certificate: &Certificate,
    pool: &[Certificate],
    at: i64,
    anchors: &[Certificate],
    budget: &mut usize,
) -> TrustResult {
    // A signer the caller trusts by itself ends the path at once.
    if anchors.contains(certificate) {
        return TrustResult {
            trusted: true,
            time_valid: valid_at(certificate, at),
            chain: vec![certificate.clone()],
            partial: false,
            checks: 0,
        };
    }
    let mut search = Search::new(certificate, pool, anchors, MAX_CHECKS.min(*budget));
    let mut chain = vec![0usize];
    let found = search.extend(&mut chain);
    let exhausted = search.exhausted();
    let (path, ended) = if found {
        (chain, true)
    } else {
        search.longest()
    };
    *budget = budget.saturating_sub(search.checks);
    let certs: Vec<Certificate> = path.iter().map(|i| search.nodes[*i].clone()).collect();
    let time_valid = certs.iter().all(|c| valid_at(c, at));
    TrustResult {
        trusted: found,
        time_valid,
        chain: certs,
        // A search that ran out of checks is not told to fetch more: the answer is no.
        partial: !found && !ended && !exhausted,
        checks: search.checks,
    }
}

/// Whether `c` may issue certificates, with `below` certificates between it and the end of the path. Only a trusted anchor may
/// be a version 1 root without extensions.
fn is_ca(c: &Certificate, below: usize, anchor: bool) -> bool {
    let Some((ca, limit)) = c.basic_constraints() else {
        return false;
    };
    // A version 1 root has no extensions at all and is a CA by being trusted; the others must say so.
    if !ca && (c.has_basic_constraints() || !c.is_self_issued() || !anchor) {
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
