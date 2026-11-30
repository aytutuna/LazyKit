//! Digital signatures of PDF files: signing (CMS detached, adbe.pkcs7.detached and ETSI.CAdES.detached), RFC 3161 time
//! stamps, checking, validation data and personal certificates, on RustCrypto.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

pub mod alg;
pub mod asn1;
pub mod cert;
pub mod changes;
pub mod cms;
pub mod dss;
pub mod error;
pub mod gate;
#[cfg(feature = "http")]
pub mod http;
pub mod jobs;
pub mod keys;
pub mod perms;
pub mod revocation;
pub mod scan;
pub mod seed;
pub mod sign;
pub mod time;
pub mod trust;
pub mod tsa;
pub mod types;
pub mod verify;
