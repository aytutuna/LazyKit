//! Digital signatures of PDF files: signing (CMS detached, adbe.pkcs7.detached and ETSI.CAdES.detached), RFC 3161 time
//! stamps, checking, validation data and personal certificates, on RustCrypto.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

pub mod alg;
pub mod asn1;
pub mod cert;
pub mod cms;
pub mod error;
pub mod keys;
pub mod time;
