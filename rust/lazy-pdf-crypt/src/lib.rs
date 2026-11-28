//! PDF encryption: the standard security handler, revisions 2 to 6 (RC4 40 and 128 bit, AES-128, AES-256), on
//! RustCrypto. It plugs into lazy-pdf-syntax as a [`lazy_pdf_syntax::Security`], so strings and streams are decrypted
//! as a document reads them and encrypted as it writes. The public-key handler and signatures are not here yet.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

mod ciphers;
pub mod keys;
mod passwords;
mod standard;

pub use passwords::{decompose, legacy, prepare};
pub use standard::{PasswordOpener, Permissions, Standard, Strength};
