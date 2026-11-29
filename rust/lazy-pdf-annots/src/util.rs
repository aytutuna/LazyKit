//! Reading values out of a document's objects tolerantly, as the annotation and form code does: a value of the wrong
//! type is the same as a missing one.

use lazy_pdf_syntax::{Dict, Document, Object};

use crate::pdf_text;

/// A dictionary value of `dict`, resolved; a stream counts as its dictionary.
pub fn dict(doc: &mut Document, dict: &Dict, key: &str) -> Option<Dict> {
    let value = dict.get(key)?;
    resolve_dict(doc, value)
}

pub fn resolve_dict(doc: &mut Document, value: &Object) -> Option<Dict> {
    let shared = doc.resolve(value)?.into_shared();
    shared.as_dict().cloned()
}

pub fn array(doc: &mut Document, dict: &Dict, key: &str) -> Option<Vec<Object>> {
    let value = dict.get(key)?;
    let shared = doc.resolve(value)?.into_shared();
    shared.as_array().map(<[Object]>::to_vec)
}

pub fn resolved(doc: &mut Document, value: &Object) -> Option<Object> {
    doc.resolve(value).map(|v| (*v.into_shared()).clone())
}

/// The name under a key, as text.
pub fn name(doc: &mut Document, dict: &Dict, key: &str) -> Option<String> {
    doc.name_of(dict, key)
        .map(|n| String::from_utf8_lossy(&n).into_owned())
}

pub fn name_of(doc: &mut Document, value: &Object) -> Option<String> {
    let shared = doc.resolve(value)?.into_shared();
    shared.as_name().map(|n| n.text())
}

pub fn number(doc: &mut Document, dict: &Dict, key: &str) -> Option<f64> {
    doc.number_of(dict, key)
}

pub fn integer(doc: &mut Document, dict: &Dict, key: &str) -> Option<i64> {
    doc.integer_of(dict, key)
}

/// The numbers of an array value; an entry that is not a finite number reads as 0. Empty for anything else.
pub fn numbers(doc: &mut Document, value: Option<&Object>) -> Vec<f64> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(shared) = doc.resolve(value).map(|v| v.into_shared()) else {
        return Vec::new();
    };
    let Some(items) = shared.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .take(4_000_000)
        .map(|item| {
            doc.resolve(item)
                .and_then(|v| v.as_number().map(|n| n.value()))
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
        })
        .collect()
}

/// The text a string value stands for, or a stream's decoded data.
pub fn text_of(doc: &mut Document, value: &Object) -> Option<String> {
    let shared = doc.resolve(value)?.into_shared();
    match &*shared {
        Object::String(s) => Some(pdf_text::decode(&s.bytes)),
        Object::Stream(stream) => doc
            .stream_data(stream)
            .ok()
            .map(|data| pdf_text::decode(&data)),
        _ => None,
    }
}

pub fn text(doc: &mut Document, dict: &Dict, key: &str) -> Option<String> {
    let value = dict.get(key)?;
    text_of(doc, value)
}

/// Replaces object `number`'s dictionary entries through `change`; false when it is not a dictionary.
pub fn edit(doc: &mut Document, number: u32, change: impl FnOnce(&mut Dict)) -> bool {
    match doc.get_mut(number) {
        Some(Object::Dict(d)) => {
            change(d);
            true
        }
        Some(Object::Stream(s)) => {
            change(&mut s.dict);
            true
        }
        _ => false,
    }
}

/// Registers `value` in the `category` (Font, XObject, ExtGState...) of the resources under a name starting with
/// `prefix` that is not in use, and returns the name. The category dictionary is made when the resources have none;
/// one that is an indirect object is changed where it is, through `doc`.
pub fn add_resource(
    doc: &mut Document,
    resources: &mut Dict,
    category: &str,
    value: Object,
    prefix: &str,
) -> String {
    let existing = resources.get(category).cloned();
    let (mut entries, holder) = match existing {
        Some(Object::Ref(r)) => match resolve_dict(doc, &Object::Ref(r)) {
            Some(d) => (d, Some(r.number)),
            None => (Dict::new(), None),
        },
        Some(Object::Dict(d)) => (d, None),
        _ => (Dict::new(), None),
    };
    let mut n = 1;
    let name = loop {
        let candidate = format!("{prefix}{n}");
        if !entries.contains_key(&candidate) {
            break candidate;
        }
        n += 1;
    };
    entries.insert(&name, value);
    match holder {
        Some(number) => {
            edit(doc, number, |d| *d = entries);
        }
        None => resources.insert(category, Object::Dict(entries)),
    }
    name
}

fn rewrite(
    doc: &mut Document,
    mut dict: Dict,
    path: &[&str],
    change: &mut dyn FnMut(&mut Dict),
) -> Dict {
    let Some((key, rest)) = path.split_first() else {
        change(&mut dict);
        return dict;
    };
    match dict.get(key).cloned() {
        Some(Object::Ref(r)) => {
            let child = resolve_dict(doc, &Object::Ref(r)).unwrap_or_default();
            let new = rewrite(doc, child, rest, change);
            edit(doc, r.number, |d| *d = new);
        }
        Some(Object::Dict(child)) => {
            let new = rewrite(doc, child, rest, change);
            dict.insert(key, Object::Dict(new));
        }
        _ => {
            let new = rewrite(doc, Dict::new(), rest, change);
            dict.insert(key, Object::Dict(new));
        }
    }
    dict
}

/// Changes the dictionary at `path` below object `number`, following references and writing direct dictionaries
/// back into their holders; dictionaries missing on the way are made.
pub fn edit_path(
    doc: &mut Document,
    number: u32,
    path: &[&str],
    mut change: impl FnMut(&mut Dict),
) -> bool {
    let Some(Object::Dict(start)) = doc.get(number).as_deref().cloned() else {
        return false;
    };
    let new = rewrite(doc, start, path, &mut change);
    edit(doc, number, |d| *d = new)
}

/// Adds many entries to one category of a resource dictionary with one read and one write, so that the names are found
/// in linear time however many are added.
pub struct ResourceAdder {
    category: String,
    entries: Dict,
    holder: Option<u32>,
    next: usize,
}

impl ResourceAdder {
    pub fn new(doc: &mut Document, resources: &Dict, category: &str) -> ResourceAdder {
        let (entries, holder) = match resources.get(category).cloned() {
            Some(Object::Ref(r)) => match resolve_dict(doc, &Object::Ref(r)) {
                Some(d) => (d, Some(r.number)),
                None => (Dict::new(), None),
            },
            Some(Object::Dict(d)) => (d, None),
            _ => (Dict::new(), None),
        };
        ResourceAdder {
            category: category.to_string(),
            entries,
            holder,
            next: 1,
        }
    }

    /// Puts `value` under a name starting with `prefix` that is not in use, and returns the name.
    pub fn add(&mut self, value: Object, prefix: &str) -> String {
        loop {
            let name = format!("{prefix}{}", self.next);
            self.next += 1;
            if !self.entries.contains_key(&name) {
                self.entries.insert(&name, value);
                return name;
            }
        }
    }

    pub fn finish(self, doc: &mut Document, resources: &mut Dict) {
        match self.holder {
            Some(number) => {
                edit(doc, number, |d| *d = self.entries);
            }
            None => resources.insert(&self.category, Object::Dict(self.entries)),
        }
    }
}
