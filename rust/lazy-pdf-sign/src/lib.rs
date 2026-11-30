//! Digital signatures of PDF files: signing (CMS detached, adbe.pkcs7.detached and ETSI.CAdES.detached), RFC 3161 time
//! stamps, checking, validation data and personal certificates, on RustCrypto.
//!
//! Signing is [`sign::sign`]: one incremental update with a zeroed /Contents and /ByteRange, the byte range filled in, the
//! digest of everything outside /Contents signed through a [`alg::HashSigner`] (a key in memory, or any key the app can reach:
//! a smart card, a platform key store, a remote service), and the CMS put in the gap. RSA PKCS#1 v1.5 and PSS and ECDSA on P-256
//! and P-384 sign with SHA-256, SHA-384 or SHA-512. [`sign::add_document_timestamp`] writes a document time stamp, and
//! [`dss::add`] the validation data of levels LT and LTA. Checking is [`verify::verify`]: the byte ranges, the digest, the
//! signature, the chain to the anchors the app names, the time stamp, the revocation data in the signature and in /DSS, and
//! what changed after the signature, judged by [`changes`] with the reference's rules.
//!
//! The crate reads the clock only through the times it is given, and the network only through a [`types::Transport`] that the
//! caller passes to the calls that may use it: signing with a time stamp, adding validation data, and checking when issuers
//! are to be fetched. [`http::HttpTransport`] is such a transport. Nothing is ever fetched on the crate's own account.
//!
//! Differences from the reference engine (LazyPDF.Core, Signatures):
//! - There is no system certificate store: trust is the anchors in [`types::VerifyOptions`] and nothing else. The chain is
//!   built here (names, signatures, basic constraints, path length, key usage, critical extensions the reader does not know);
//!   name constraints and policy constraints are not read.
//! - A visible signature draws its text; the picture and the ink of the reference are not drawn yet.
//! - The lock names of a field are the ones its own /T chain spells; the names of the fields below a locked parent are not
//!   added as the reference does.
//! - PKCS#12 reads PBES2 with AES and the 3DES encryption of older tools; RC2 and RC4 files are refused.
//! - The time zone of the date in a visible signature is the one in the request, not the system's.
//! - A seed value /Cert with a URL or a policy test is refused when required, as in the reference; /SubjectDN compares the
//!   first value of each attribute.
//!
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
pub mod url;
pub mod verify;
