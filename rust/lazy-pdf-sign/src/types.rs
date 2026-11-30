//! What a signature request asks for and what a check reports. Wording for people is the app's to write and translate.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use crate::cert::Certificate;

/// What a person should make of a signature.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// Intact, the signer is trusted, and the file is unchanged or changed only as the signer allowed.
    Valid,
    /// Intact, but the signer's certificate does not lead to a trusted root, was not valid at signing time or is revoked.
    ValidButUntrusted,
    /// The signed part is intact, but the file was changed afterwards in ways that are not allowed.
    ChangedAfterSigning,
    /// The digest or the signature does not match, or the signature does not cover the file as it must.
    Broken,
    /// It could not be checked: a format or algorithm that is not read, or a file that makes no sense.
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignatureKind {
    Approval,
    /// The first signature, with a /DocMDP rule on what may change afterwards.
    Certification,
    /// A time stamp over the document (ETSI.RFC3161) with no signer.
    DocumentTimestamp,
}

/// The /SubFilter of a signature.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SignatureFormat {
    Pkcs7Detached,
    #[default]
    CadesDetached,
}

/// The /DocMDP access permission (ISO 32000-1 12.8.2.2) a certification signature grants.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CertificationLevel {
    #[default]
    None = 0,
    NoChanges = 1,
    FormFill = 2,
    Annotate = 3,
}

impl CertificationLevel {
    pub fn from_level(level: i64) -> CertificationLevel {
        match level {
            1 => CertificationLevel::NoChanges,
            2 => CertificationLevel::FormFill,
            3 => CertificationLevel::Annotate,
            _ => CertificationLevel::None,
        }
    }
}

/// PAdES baseline level (ETSI EN 319 142-1).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum PadesLevel {
    /// Not a CAdES signature, or one that does not reach B-B.
    #[default]
    None,
    B,
    T,
    LT,
    LTA,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Problem {
    UnsupportedFormat,
    BadByteRange,
    DigestMismatch,
    BadSignature,
    NoCertificate,
    UntrustedSigner,
    CertificateNotValid,
    CertificateExpired,
    CertificateRevoked,
    ChangedAfterSigning,
    DamagedStructure,
    TimestampInvalid,
    WeakDigest,
    WeakKey,
}

/// Posting and fetching bytes, which this crate never does itself: time stamps, OCSP, CRLs, issuer certificates. The app
/// decides which servers it talks to and how.
pub trait Transport {
    /// The response body of a POST, or none when the request failed.
    fn post(&self, url: &str, content_type: &str, body: &[u8]) -> Option<Vec<u8>>;
    /// The body of a GET, or none when the request failed.
    fn get(&self, url: &str) -> Option<Vec<u8>>;
}

/// Where to get an RFC 3161 time stamp.
#[derive(Clone)]
pub struct TimestampSettings<'a> {
    pub transport: &'a dyn Transport,
    pub url: String,
    pub hash: crate::alg::Hash,
}

/// What the signer of a field is bound to when a later signature fills it in (ISO 32000-1 12.7.4.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldLockAction {
    All,
    Include,
    Exclude,
}

impl FieldLockAction {
    pub fn name(self) -> &'static str {
        match self {
            FieldLockAction::All => "All",
            FieldLockAction::Include => "Include",
            FieldLockAction::Exclude => "Exclude",
        }
    }
}

/// Fields locked once this signature is applied; `fields` are field names.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FieldLock {
    pub action: FieldLockAction,
    pub fields: Vec<String>,
}

impl FieldLock {
    /// Whether the lock covers the field of this name.
    pub fn covers(&self, name: &str) -> bool {
        match self.action {
            FieldLockAction::All => true,
            FieldLockAction::Include => self.fields.iter().any(|f| f == name),
            FieldLockAction::Exclude => !self.fields.iter().any(|f| f == name),
        }
    }
}

/// What changed since a signature, by kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChangeKind {
    FormFill,
    Signature,
    ValidationData,
    Comment,
    Metadata,
    PageContent,
    PageStructure,
    Form,
    Other,
    /// What follows the signed bytes cannot be read exactly, so nothing about it can be judged.
    Unreadable,
}

/// One difference between the signed revision and a later one. `page` is 0-based, -1 when no page is involved.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Change {
    pub kind: ChangeKind,
    pub object: u32,
    pub page: i64,
    pub field: Option<String>,
    pub allowed: bool,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ChangeReport {
    pub changes: Vec<Change>,
    pub revisions_after: usize,
}

impl ChangeReport {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    pub fn all_allowed(&self) -> bool {
        self.changes.iter().all(|c| c.allowed)
    }
}

/// One signature (or document time stamp) found in a file and what is known of it.
#[derive(Clone, Debug)]
pub struct SignatureReport {
    pub index: usize,
    /// The form field the signature sits in, none when no field of the current file holds it.
    pub field_name: Option<String>,
    pub kind: SignatureKind,
    pub sub_filter: String,
    pub verdict: Verdict,
    pub problems: Vec<Problem>,
    /// The signer's common name; the /Name entry when the certificate has none. None for a time stamp.
    pub signer_name: Option<String>,
    pub certificate: Option<Certificate>,
    pub reason: Option<String>,
    pub location: Option<String>,
    /// When the signer says it was signed (the signing-time attribute, else /M). Not proof of anything without a time stamp.
    pub signing_time: Option<i64>,
    /// The time of a valid RFC 3161 token, in the signature or, for a document time stamp, the token itself.
    pub timestamp_time: Option<i64>,
    /// The time used to judge the certificates: the time stamp, else the signer's claim, else the time the caller gave.
    pub time_used: Option<i64>,
    pub certification: CertificationLevel,
    pub level: PadesLevel,
    /// The byte range covers the file to its end.
    pub covers_whole_file: bool,
    /// The revision (from 1) the signature closes; 0 when that is not known.
    pub revision: usize,
    pub changes: ChangeReport,
    /// OCSP or CRL data from the signature or the /DSS shows no certificate of the chain revoked.
    pub revocation_checked: bool,
}

impl SignatureReport {
    pub(crate) fn new(index: usize, kind: SignatureKind) -> SignatureReport {
        SignatureReport {
            index,
            field_name: None,
            kind,
            sub_filter: String::new(),
            verdict: Verdict::Unknown,
            problems: Vec::new(),
            signer_name: None,
            certificate: None,
            reason: None,
            location: None,
            signing_time: None,
            timestamp_time: None,
            time_used: None,
            certification: CertificationLevel::None,
            level: PadesLevel::None,
            covers_whole_file: false,
            revision: 0,
            changes: ChangeReport::default(),
            revocation_checked: false,
        }
    }
}

/// What to trust when verifying.
pub struct VerifyOptions<'a> {
    /// Roots (or intermediates) the app trusts; none by default, so every signer shows as not trusted.
    pub trust_anchors: Vec<Certificate>,
    /// The caller's clock, in seconds since 1970: the time certificates are judged at when a signature carries no time
    /// of its own, and the time revocation data has to be fresh for.
    pub now: i64,
    /// When given, asked for the certificate of an issuer a chain lacks; without it verifying never touches the network.
    pub transport: Option<&'a dyn Transport>,
    pub password: Option<String>,
}

impl VerifyOptions<'_> {
    pub fn new(now: i64) -> VerifyOptions<'static> {
        VerifyOptions {
            trust_anchors: Vec::new(),
            now,
            transport: None,
            password: None,
        }
    }
}
