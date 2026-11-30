//! What can stop a signature or a request for validation data. The texts are the app's to word and translate.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignError {
    NoPrivateKey,
    NotCertifiable,
    CertifiedClosed,
    FieldLocked,
    FieldTaken,
    NoFont,
    NoPage,
    NoTimestamp,
    NoTimestampServer,
    NoRoom,
    SeedFormat,
    SeedDigest,
    SeedReason,
    SeedCertificate,
    SeedCertification,
    SeedUnsupported,
    /// The field asks that the signature certify the file at this level (1 to 3); say so to the person and sign again with
    /// `accept_seed_certification` set if they agree.
    SeedCertifies(i64),
    NotSigned,
    /// The key behind the signer callback refused or failed.
    Signer(String),
    /// The file cannot take an update: an encrypted file that was not opened, a file read by repair.
    Document(String),
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignError::Signer(m) | SignError::Document(m) => write!(f, "{m}"),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for SignError {}
