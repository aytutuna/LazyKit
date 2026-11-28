//! PDF encryption: the standard security handler, revisions 2 to 6 (RC4 40 and 128 bit, AES-128, AES-256), on
//! RustCrypto. It plugs into lazy-pdf-syntax as a [`lazy_pdf_syntax::Security`], so strings and streams are decrypted
//! as a document reads them and encrypted as it writes. The public-key handler and signatures are not here yet.
//!
//! The same gaps as Lazy PDF's C# engine, kept so that both open and lock the same files:
//! - Passwords for R 2 to 4 are Latin-1 (UTF-8 outside it), not PDFDocEncoding.
//! - SASLprep maps and normalizes but does not refuse prohibited characters or check bidirectional text.
//! - An R 6 file is written as PDF 1.7 without the ADBE extension level 8 entry.
//! - An indirect /ID in an encrypted file reads back garbled through `Document::id()`; saves use the string the key
//!   was made with.
//!
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

mod ciphers;
/// The password and key algorithms. They expect the lengths [`Standard::open`] has checked (/O and /U of 32 bytes, 48 for
/// R 5 and 6, /OE and /UE of 32, key lengths 5 to 16) and panic on shorter input; use [`Standard`] for anything read from
/// a file.
#[doc(hidden)]
pub mod keys;
mod passwords;
mod standard;

pub use passwords::{decompose, legacy, prepare};
pub use standard::{PasswordOpener, Permissions, Standard, Strength};
