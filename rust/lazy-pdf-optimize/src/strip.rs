//! Page thumbnails and the data other applications keep in a file for their own use.

use lazy_pdf_syntax::{Dict, Document, Object};

use crate::edit::{dict_of, name, root_number, set_dict};
use crate::graph::{map_dicts, objects};

pub fn thumbnails(doc: &mut Document) -> usize {
    let mut count = 0;
    for page in doc.pages().iter() {
        let number = page.reference.number;
        let Some(object) = doc.get(number) else {
            continue;
        };
        let Some(dict) = dict_of(&object) else {
            continue;
        };
        if dict.contains_key("Thumb") {
            let mut copy = dict.clone();
            copy.remove("Thumb");
            set_dict(doc, number, &object, copy);
            count += 1;
        }
    }
    count
}

/// Removes `key` from every dictionary in the file, the trailer's included; how many had it.
pub fn remove_key_everywhere(doc: &mut Document, key: &str) -> usize {
    let mut count = 0;
    let mut edit = |d: &Dict| {
        if d.contains_key(key) {
            count += 1;
            let mut copy = Dict::new();
            for (k, v) in d.live_entries() {
                if !k.is(key) {
                    copy.add(k.clone(), v.clone());
                }
            }
            Some(copy)
        } else {
            None
        }
    };
    for (number, value) in objects(doc) {
        if let Some(new) = map_dicts(&value, &mut edit) {
            doc.set(number, new);
        }
    }
    let trailer = Object::Dict(doc.trailer().clone());
    if let Some(Object::Dict(new)) = map_dicts(&trailer, &mut edit) {
        *doc.trailer_mut() = new;
    }
    count
}

pub fn piece_info(doc: &mut Document) -> usize {
    remove_key_everywhere(doc, "PieceInfo")
}

// Second-class names (ISO 32000-1 Annex E) start with a registered prefix and a separator.
fn is_private_name(key: &[u8]) -> bool {
    if key.starts_with(b"GTS_") || key.len() < 3 || !key[0].is_ascii_alphabetic() {
        return false;
    }
    let tail = key.iter().skip(1).take(10);
    let mut run = 0;
    for &c in tail {
        if c.is_ascii_alphanumeric() {
            run += 1;
        } else {
            return run >= 1 && (c == b'_' || c == b':');
        }
    }
    false
}

/// Removes /LastModified and the keys with second-class names from the catalog, the pages and the streams that are
/// forms or images.
pub fn private_data(doc: &mut Document) -> usize {
    let mut count = 0;
    let root = root_number(doc);
    for (number, value) in objects(doc) {
        let Some(dict) = dict_of(&value) else {
            continue;
        };
        let carrier = Some(number) == root
            || name(doc, dict, "Type").as_deref() == Some("Page")
            || matches!(
                name(doc, dict, "Subtype").as_deref(),
                Some("Form" | "Image")
            );
        if !carrier {
            continue;
        }
        let mut copy = Dict::new();
        let mut removed = 0;
        for (key, v) in dict.live_entries() {
            if key.is("LastModified") || is_private_name(key.as_bytes()) {
                removed += 1;
            } else {
                copy.add(key.clone(), v.clone());
            }
        }
        if removed > 0 {
            count += removed;
            set_dict(doc, number, &value, copy);
        }
    }
    count
}
