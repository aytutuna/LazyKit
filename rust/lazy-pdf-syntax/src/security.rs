//! What the document layer needs from the crypt layer, which lives in its own crate. The caller hands an opener in
//! when it opens a document; the handler it makes decrypts what is read and encrypts what is written.

use std::fmt;
use std::sync::Arc;

use crate::error::ReadError;
use crate::object::{Dict, Name, Object, PdfString};

/// A security handler that has been opened with its password, or made for a new file. Numbers and generations are
/// those of the object the data is stored in. The stream dictionary a method gets has /Type, /Filter, /DecodeParms
/// and /DP resolved (a /Crypt filter and the metadata and cross-reference rules read them); the rest of it may be
/// left out.
pub trait Security: Send + Sync + fmt::Debug {
    /// The /Encrypt dictionary, which is never encrypted itself.
    fn dictionary(&self) -> &Dict;

    /// The revision of the standard handler. A file with 4 is written as PDF 1.6 at least, with 5 or more as 1.7.
    fn revision(&self) -> i32;

    /// The first /ID string the handler's key was made with, for a handler whose key depends on it (the older
    /// revisions); a rewrite with it writes this string as the first /ID, ahead of `SaveOptions::document_id` and the
    /// file's own, or nobody could open the file. None when the key does not depend on the id.
    fn document_id(&self) -> Option<&[u8]> {
        None
    }

    /// Whether the password that opened the file leaves its permissions binding: the user's, with /P restricting
    /// something, or a /Perms that does not agree with /P. Changing or removing the encryption of such a file is
    /// refused, and so is an update that edits the /Encrypt entries.
    fn restricts_reader(&self) -> bool {
        false
    }

    /// The /P permission bits of the file (ISO 32000-1 table 22); none for a handler without any.
    fn permission_flags(&self) -> Option<u32> {
        None
    }

    /// Whether the password that opened the file was the owner's, so that the permissions do not bind this reader.
    fn is_owner(&self) -> bool {
        false
    }

    fn decrypt_string(&self, number: u32, generation: u16, data: &[u8]) -> Vec<u8>;

    fn decrypt_stream(&self, number: u32, generation: u16, data: &[u8], dict: &Dict) -> Vec<u8>;

    fn encrypt_string(&self, number: u32, generation: u16, data: &[u8]) -> Vec<u8>;

    fn encrypt_stream(&self, number: u32, generation: u16, data: &[u8], dict: &Dict) -> Vec<u8>;
}

/// Opens the /Encrypt dictionary of a file: `encrypt` with its references followed, and the first /ID string (empty
/// when there is none). Gives none when the password does not open it; a handler or value that is not supported or
/// is damaged is an error.
pub trait SecurityOpener {
    fn open(&self, encrypt: &Dict, first_id: &[u8])
    -> Result<Option<Arc<dyn Security>>, ReadError>;
}

/// The value with its strings encrypted as the strings of object `number` (written in hex, as readers take them
/// best). A signature's /Contents is the signature, not text (ISO 32000-1 7.6.1).
pub(crate) fn encrypt_strings(
    security: &dyn Security,
    value: &Object,
    number: u32,
    generation: u16,
) -> Object {
    match value {
        Object::String(text) => Object::String(PdfString {
            bytes: security.encrypt_string(number, generation, &text.bytes),
            hex: true,
        }),
        Object::Array(items) => Object::Array(
            items
                .iter()
                .map(|i| encrypt_strings(security, i, number, generation))
                .collect(),
        ),
        Object::Dict(dict) => Object::Dict(encrypt_dict(security, dict, number, generation)),
        other => other.clone(),
    }
}

pub(crate) fn encrypt_dict(
    security: &dyn Security,
    dict: &Dict,
    number: u32,
    generation: u16,
) -> Dict {
    let signature = is_signature(dict);
    let mut copy = Dict::new();
    for (key, item) in dict.live_entries() {
        let value = if signature && key.is("Contents") {
            item.clone()
        } else {
            encrypt_strings(security, item, number, generation)
        };
        copy.add(Name(key.0.clone()), value);
    }
    copy
}

/// Decrypts the strings of a value read from object `number`, in place.
pub(crate) fn decrypt_strings(
    security: &dyn Security,
    value: &mut Object,
    number: u32,
    generation: u16,
) {
    match value {
        Object::String(text) => {
            text.bytes = security.decrypt_string(number, generation, &text.bytes);
        }
        Object::Array(items) => {
            for item in items {
                decrypt_strings(security, item, number, generation);
            }
        }
        Object::Dict(dict) => decrypt_dict(security, dict, number, generation),
        Object::Stream(stream) => decrypt_dict(security, &mut stream.dict, number, generation),
        _ => {}
    }
}

fn decrypt_dict(security: &dyn Security, dict: &mut Dict, number: u32, generation: u16) {
    let signature = is_signature(dict);
    for item in dict.values_mut() {
        if signature && item.0.is("Contents") {
            continue;
        }
        decrypt_strings(security, &mut item.1, number, generation);
    }
}

pub(crate) fn is_signature(dict: &Dict) -> bool {
    matches!(dict.get("Type"), Some(Object::Name(n)) if n.is("Sig") || n.is("DocTimeStamp"))
        || dict.contains_key("ByteRange")
}

/// A cross-reference stream is never encrypted, strings of its dictionary (the /ID) included.
pub(crate) fn is_xref_stream(value: &Object) -> bool {
    matches!(value, Object::Stream(s) if matches!(s.dict.get("Type"), Some(Object::Name(n)) if n.is("XRef")))
}
