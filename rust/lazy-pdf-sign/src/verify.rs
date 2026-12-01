//! Checks every signature in a file: the byte range, the digest, the CMS signature, the signer's certificate and chain at the
//! time of signing, an embedded time stamp, revocation data from the signature and /DSS, and what changed after the signature.
//! Nothing here touches the network unless the options carry a transport, and then only to fetch a missing issuer.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use lazy_pdf_annots::util;
use lazy_pdf_forms::{FieldKind, Form};
use lazy_pdf_syntax::{Dict, Document, EntryKind, Object, ReadError};

use crate::alg::{Hash, PublicKey, oids};
use crate::cert::Certificate;
use crate::changes;
use crate::cms::{self, CmsCheck, CmsSignature};
use crate::dss;
use crate::perms;
use crate::revocation::{RevocationState, ValidationData};
use crate::scan::{self, Found, Revision, SignedRanges};
use crate::sign::certificate_name;
use crate::time;
use crate::trust::{self, Purpose};
use crate::tsa;
use crate::types::{
    CertificationLevel, PadesLevel, Problem, SignatureKind, SignatureReport, Verdict, VerifyOptions,
};

/// Opens a file with the standard handlers; a password in the options opens an encrypted one.
pub fn open_with_password(bytes: Vec<u8>, password: Option<&str>) -> Result<Document, ReadError> {
    Document::open_with(
        bytes,
        Box::new(lazy_pdf_fonts::StandardFilters),
        Some(Box::new(lazy_pdf_crypt::PasswordOpener(
            password.map(str::to_string),
        ))),
    )
}

/// Checks every signature in the file.
pub fn verify(pdf: &[u8], options: &VerifyOptions<'_>) -> Result<Vec<SignatureReport>, ReadError> {
    let mut doc = open_with_password(pdf.to_vec(), options.password.as_deref())?;
    Ok(verify_document(&mut doc, options))
}

pub fn verify_document(doc: &mut Document, options: &VerifyOptions<'_>) -> Vec<SignatureReport> {
    let file = doc.source().to_vec();
    let mut found = scan::find_signatures(&file);
    found.sort_by_key(|f| f.offset);
    let revisions = scan::revisions(&file);
    let dss_revision = dss::last_revision(doc, &revisions);
    let mut checker = Checker::new(doc, &file, &revisions, options, &found);
    let mut reports: Vec<SignatureReport> = found
        .iter()
        .enumerate()
        .map(|(i, f)| checker.check(i, f))
        .collect();
    // Long term validation archives data in the file; a trusted time stamp over it, later, keeps that data trustworthy.
    for i in 0..reports.len() {
        if reports[i].level == PadesLevel::LT
            && reports[i + 1..].iter().any(|r| {
                // A time stamp that checks out and is trusted, written after the last of the validation data it is to keep.
                r.kind == SignatureKind::DocumentTimestamp
                    && r.verdict == Verdict::Valid
                    && r.revision > dss_revision
            })
        {
            reports[i].level = PadesLevel::LTA;
        }
    }
    reports
}

struct Checker<'a, 'o> {
    doc: &'a mut Document,
    file: &'a [u8],
    revisions: &'a [Revision],
    options: &'a VerifyOptions<'o>,
    dss: ValidationData,
    signatures: HashSet<usize>,
    fetched: HashMap<Vec<u8>, Option<Certificate>>,
    budget: usize,
    /// The first signature when it checks, which is what a /DocMDP may name; found once.
    first_sound: Option<u32>,
    field_names: Option<HashMap<u32, String>>,
}

fn fail(mut report: SignatureReport, verdict: Verdict, problem: Problem) -> SignatureReport {
    report.verdict = verdict;
    report.problems = vec![problem];
    report
}

impl<'a, 'o> Checker<'a, 'o> {
    fn new(
        doc: &'a mut Document,
        file: &'a [u8],
        revisions: &'a [Revision],
        options: &'a VerifyOptions<'o>,
        found: &[Found],
    ) -> Self {
        let dss = dss::read(doc);
        let signatures = found
            .iter()
            .filter(|f| {
                SignedRanges::check(file, f, revisions)
                    .is_some_and(|r| CmsSignature::parse(&r.contents).is_some())
            })
            .map(|f| f.offset)
            .collect();
        Checker {
            doc,
            file,
            revisions,
            options,
            dss,
            signatures,
            fetched: HashMap::new(),
            budget: trust::MAX_TOTAL_CHECKS,
            first_sound: perms::first_sound_signature(file),
            field_names: None,
        }
    }

    fn check(&mut self, index: usize, found: &Found) -> SignatureReport {
        let dict = self.dictionary_of(found);
        let sub_filter = util::name(self.doc, &dict, "SubFilter").unwrap_or_default();
        let stamp = util::name(self.doc, &dict, "Type").as_deref() == Some("DocTimeStamp")
            || sub_filter == "ETSI.RFC3161";
        let mut report = SignatureReport::new(
            index,
            if stamp {
                SignatureKind::DocumentTimestamp
            } else {
                SignatureKind::Approval
            },
        );
        report.field_name = self.field_names().get(&found.number).cloned();
        report.sub_filter = sub_filter.clone();
        report.signer_name = if stamp {
            None
        } else {
            util::text(self.doc, &dict, "Name")
        };
        report.reason = util::text(self.doc, &dict, "Reason");
        report.location = util::text(self.doc, &dict, "Location");
        report.signing_time =
            util::text(self.doc, &dict, "M").and_then(|m| time::parse_pdf_date(&m));

        let Some(ranges) = SignedRanges::check(self.file, found, self.revisions) else {
            return fail(report, Verdict::Broken, Problem::BadByteRange);
        };
        report.revision = ranges.revision.number;
        report.covers_whole_file = is_blank(&self.file[ranges.end..]);

        let outcome = if stamp {
            self.check_timestamp(report, &ranges)
        } else {
            self.check_signature(report, &ranges, &sub_filter)
        };
        if matches!(outcome.verdict, Verdict::Broken | Verdict::Unknown) {
            return outcome;
        }
        self.with_changes(outcome, &ranges, found)
    }

    fn check_signature(
        &mut self,
        mut report: SignatureReport,
        ranges: &SignedRanges,
        sub_filter: &str,
    ) -> SignatureReport {
        if !matches!(sub_filter, "adbe.pkcs7.detached" | "ETSI.CAdES.detached") {
            return fail(report, Verdict::Unknown, Problem::UnsupportedFormat);
        }
        let Some(cms) = CmsSignature::parse(&ranges.contents) else {
            return fail(report, Verdict::Broken, Problem::BadSignature);
        };
        if ranges.contents[cms.length..].iter().any(|b| *b != 0) {
            return fail(report, Verdict::Broken, Problem::BadSignature);
        }
        let Some(signer) = cms.find_signer().cloned() else {
            return fail(report, Verdict::Unknown, Problem::NoCertificate);
        };
        if !cms.content_is_data() || !cms.signing_certificate_matches(&signer) {
            return fail(report, Verdict::Broken, Problem::BadSignature);
        }

        // What the file's data says is judged per signature; weakness found for an earlier one does not carry over.
        self.dss.weak.set(false);
        let mut problems: Vec<Problem> = Vec::new();
        let digests: std::cell::RefCell<HashMap<Hash, Vec<u8>>> =
            std::cell::RefCell::new(HashMap::new());
        let file = self.file;
        let check = cms::check(&cms, &signer, &|h| {
            digests
                .borrow_mut()
                .entry(h)
                .or_insert_with(|| ranges.digest(file, h))
                .clone()
        });
        match check {
            CmsCheck::DigestMismatch => {
                return fail(report, Verdict::Broken, Problem::DigestMismatch);
            }
            CmsCheck::BadSignature => return fail(report, Verdict::Broken, Problem::BadSignature),
            CmsCheck::Unsupported => {
                return fail(report, Verdict::Unknown, Problem::UnsupportedFormat);
            }
            CmsCheck::Ok => {}
        }
        if cms.digest_oid == oids::SHA1 {
            problems.push(Problem::WeakDigest);
        }

        let mut extra: Vec<Certificate> = cms.certificates.clone();
        extra.extend(self.dss.certificates.iter().cloned());
        let mut stamped = None;
        if let Some(tokens) = cms.unsigned_attribute(oids::TIMESTAMP_TOKEN)
            && let Some(first) = tokens.first()
        {
            stamped = self.check_token(first, &cms.signature, &extra, &mut problems);
        }
        let signing_time = cms.signing_time().or(report.signing_time);
        // Without a trusted time stamp the signer's claim sets the time the chain is judged at; revocation is still judged now.
        let at = stamped.or(signing_time).unwrap_or(self.options.now);

        let anchors = self.options.trust_anchors.clone();
        let trust = self.evaluate(&signer, &extra, at, &anchors, Purpose::Signing);
        if !trust.trusted {
            problems.push(Problem::UntrustedSigner);
        }
        let claimed_outside = stamped.is_none()
            && signing_time.is_some_and(|c| c < signer.not_before() || c > signer.not_after());
        if !trust.time_valid || claimed_outside {
            problems.push(Problem::CertificateNotValid);
        } else if stamped.is_none()
            && signing_time.is_some()
            && at != self.options.now
            && !self
                .evaluate(
                    &signer,
                    &extra,
                    self.options.now,
                    &anchors,
                    Purpose::Signing,
                )
                .time_valid
        {
            problems.push(Problem::CertificateExpired);
        }

        let mut evidence = ValidationData::default();
        if let Some(values) = cms.attribute(oids::REVOCATION_ARCHIVAL) {
            evidence.read_archival(values);
        }
        evidence
            .certificates
            .extend(self.dss.certificates.iter().cloned());
        let revocation_time = stamped.unwrap_or(self.options.now);
        let mut checked_all = trust.chain.len() > 1;
        for pair in trust.chain.windows(2) {
            let (state, when) = self.revocation_of(&evidence, &pair[0], &pair[1], revocation_time);
            if state == RevocationState::Revoked && when.is_none_or(|w| w <= revocation_time) {
                problems.push(Problem::CertificateRevoked);
            }
            checked_all &= state == RevocationState::Good;
        }

        if signer.key_ref().is_none_or(PublicKey::is_weak) || weak_keys(&trust.chain) {
            problems.push(Problem::WeakKey);
        }
        if weak_chain(&trust.chain) || evidence.weak.get() || self.dss.weak.get() {
            problems.push(Problem::WeakDigest);
        }

        let mut level = PadesLevel::None;
        if report.sub_filter == "ETSI.CAdES.detached"
            && cms.attribute(oids::SIGNING_CERTIFICATE_V2).is_some()
        {
            level = PadesLevel::B;
            if stamped.is_some() && !problems.contains(&Problem::TimestampInvalid) {
                level = PadesLevel::T;
            }
            if level == PadesLevel::T && checked_all {
                level = PadesLevel::LT;
            }
        }

        let name = certificate_name(&signer);
        if !name.is_empty() {
            report.signer_name = Some(name);
        }
        report.certificate = Some(signer);
        report.signing_time = signing_time;
        report.timestamp_time = stamped;
        report.time_used = Some(at);
        report.level = level;
        report.revocation_checked = checked_all;
        let mut unique = Vec::new();
        for p in problems {
            if !unique.contains(&p) {
                unique.push(p);
            }
        }
        report.verdict = if unique.is_empty() {
            Verdict::Valid
        } else {
            Verdict::ValidButUntrusted
        };
        report.problems = unique;
        report
    }

    fn evaluate(
        &mut self,
        certificate: &Certificate,
        extra: &[Certificate],
        at: i64,
        anchors: &[Certificate],
        purpose: Purpose,
    ) -> trust::TrustResult {
        let transport = self.options.transport;
        let mut fetch = |last: &Certificate| -> Option<Certificate> {
            let t = transport?;
            last.issuer_urls()
                .into_iter()
                .find_map(|url| t.get(&url).and_then(|b| Certificate::from_der(&b)))
        };
        let fetcher: Option<trust::IssuerFetch<'_>> = if transport.is_some() {
            Some(&mut fetch)
        } else {
            None
        };
        trust::evaluate(
            certificate,
            extra,
            at,
            anchors,
            purpose,
            fetcher,
            &mut self.fetched,
            &mut self.budget,
        )
    }

    fn revocation_of(
        &mut self,
        evidence: &ValidationData,
        certificate: &Certificate,
        issuer: &Certificate,
        at: i64,
    ) -> (RevocationState, Option<i64>) {
        // The signature's own archive and the file's /DSS, read as one: a revocation anywhere counts, a good only with data for the time.
        // Every signature check of the lists and responses comes out of what the whole verification may spend.
        let budget = Cell::new(self.budget);
        let own = evidence.check(certificate, issuer, Some(at), &budget);
        if own.0 == RevocationState::Revoked {
            self.budget = budget.get();
            return own;
        }
        let file = self.dss.check(certificate, issuer, Some(at), &budget);
        self.budget = budget.get();
        if file.0 == RevocationState::Revoked {
            return file;
        }
        if own.0 == RevocationState::Good || file.0 == RevocationState::Good {
            (RevocationState::Good, None)
        } else {
            (RevocationState::NoData, None)
        }
    }

    fn check_timestamp(
        &mut self,
        mut report: SignatureReport,
        ranges: &SignedRanges,
    ) -> SignatureReport {
        let extra = self.dss.certificates.clone();
        let Some(token) = tsa::check(&ranges.contents, &extra) else {
            // A token that parses but does not verify is broken; one that does not parse is too.
            return fail(report, Verdict::Broken, Problem::BadSignature);
        };
        if ranges.contents[token.length..].iter().any(|b| *b != 0) {
            return fail(report, Verdict::Broken, Problem::BadSignature);
        }
        if ranges.digest(self.file, token.hash) != token.imprint {
            return fail(report, Verdict::Broken, Problem::DigestMismatch);
        }
        let mut pool = extra;
        pool.extend(token.certificates.iter().cloned());
        let anchors = self.options.trust_anchors.clone();
        let trust = self.evaluate(&token.tsa, &pool, token.time, &anchors, Purpose::TimeStamp);
        let mut problems = Vec::new();
        if !trust.trusted {
            problems.push(Problem::UntrustedSigner);
        }
        if !trust.time_valid {
            problems.push(Problem::CertificateNotValid);
        }
        report.certificate = Some(token.tsa.clone());
        report.signing_time = Some(token.time);
        report.timestamp_time = Some(token.time);
        report.time_used = Some(token.time);
        report.verdict = if problems.is_empty() {
            Verdict::Valid
        } else {
            Verdict::ValidButUntrusted
        };
        report.problems = problems;
        report
    }

    fn check_token(
        &mut self,
        encoded: &[u8],
        signature: &[u8],
        extra: &[Certificate],
        problems: &mut Vec<Problem>,
    ) -> Option<i64> {
        let Some(token) = tsa::check(encoded, extra) else {
            problems.push(Problem::TimestampInvalid);
            return None;
        };
        if token.hash.digest(signature) != token.imprint {
            problems.push(Problem::TimestampInvalid);
            return None;
        }
        let mut pool = extra.to_vec();
        pool.extend(token.certificates.iter().cloned());
        let anchors = self.options.trust_anchors.clone();
        let trust = self.evaluate(&token.tsa, &pool, token.time, &anchors, Purpose::TimeStamp);
        if !trust.trusted || !trust.time_valid {
            problems.push(Problem::TimestampInvalid);
            return None;
        }
        if token.weak || weak_chain(&trust.chain) {
            problems.push(Problem::WeakDigest);
        }
        if weak_keys(&trust.chain) {
            problems.push(Problem::WeakKey);
        }
        Some(token.time)
    }

    // The signature is intact; what is left is whether the file stayed as signed.
    fn with_changes(
        &mut self,
        mut report: SignatureReport,
        ranges: &SignedRanges,
        found: &Found,
    ) -> SignatureReport {
        let mut level = 0;
        let mut changes = crate::types::ChangeReport::default();
        let mut kind = report.kind;
        if !is_blank(&self.file[ranges.end..]) {
            let signed = match open_with_password(
                self.file[..ranges.end].to_vec(),
                self.options.password.as_deref(),
            ) {
                Ok(d) => d,
                Err(_) => return fail(report, Verdict::Unknown, Problem::DamagedStructure),
            };
            let mut signed = signed;
            if signed.xref_rebuilt() {
                return fail(report, Verdict::Unknown, Problem::DamagedStructure);
            }
            let (l, certification) =
                perms::doc_mdp_level_with(&mut signed, found.number, self.first_sound);
            level = l;
            if certification && kind == SignatureKind::Approval {
                kind = SignatureKind::Certification;
            }
            let later = self
                .revisions
                .iter()
                .filter(|r| r.end > ranges.revision.end)
                .count();
            changes = changes::compare(&mut signed, self.doc, level, &self.signatures);
            changes.revisions_after = later;
        } else if kind == SignatureKind::Approval {
            let (l, certification) =
                perms::doc_mdp_level_with(self.doc, found.number, self.first_sound);
            level = l;
            if certification {
                kind = SignatureKind::Certification;
            }
        }
        if !changes.all_allowed() {
            report.problems.push(Problem::ChangedAfterSigning);
            report.verdict = Verdict::ChangedAfterSigning;
        }
        report.kind = kind;
        report.certification = CertificationLevel::from_level(level);
        report.changes = changes;
        report
    }

    // The final file's own copy of the signature object when it is the one in the bytes: decrypted, with references usable.
    fn dictionary_of(&mut self, found: &Found) -> Dict {
        if let Some(entry) = self.doc.entry(found.number)
            && entry.kind == EntryKind::InUse
            && entry.offset == found.offset as u64
            && let Some(Object::Dict(d)) = self.doc.get(found.number).as_deref()
        {
            return d.clone();
        }
        found.dict.clone()
    }

    fn field_names(&mut self) -> &HashMap<u32, String> {
        if self.field_names.is_none() {
            let form = Form::read(self.doc);
            let mut names = HashMap::new();
            for field in &form.fields {
                if field.kind == FieldKind::Signature
                    && let Some(Object::Ref(r)) = field.dict.get("V")
                {
                    names.entry(r.number).or_insert_with(|| field.name.clone());
                }
            }
            self.field_names = Some(names);
        }
        self.field_names.as_ref().expect("filled above")
    }
}

// At most one end-of-line follows the last %%EOF; any more is a tail for the change rules to read, whatever it holds.
fn is_blank(tail: &[u8]) -> bool {
    matches!(tail, [] | [b'\n'] | [b'\r'] | [b'\r', b'\n'])
}

/// A link of the path that rests on SHA-1 or MD5; a root's own signature on itself does not count.
fn weak_chain(chain: &[Certificate]) -> bool {
    chain
        .iter()
        .any(|c| !c.is_self_issued() && c.signed_weakly())
}

/// A key anywhere on the path too small to rely on, or one that cannot be read.
fn weak_keys(chain: &[Certificate]) -> bool {
    chain
        .iter()
        .any(|c| c.key_ref().is_none_or(PublicKey::is_weak))
}
