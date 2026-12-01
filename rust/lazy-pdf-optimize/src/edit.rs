//! Small helpers over the document's mutable side.

use std::sync::Arc;

use lazy_pdf_syntax::{Dict, Document, Object, Parm, Stream};

/// The dictionary of an object that has one: a dictionary itself, or a stream's.
pub fn dict_of(object: &Object) -> Option<&Dict> {
    match object {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Gives object `number` the dictionary `dict`, keeping a stream's data.
pub fn set_dict(doc: &mut Document, number: u32, old: &Object, dict: Dict) {
    match old {
        Object::Stream(s) => {
            let mut copy = s.clone();
            copy.dict = dict;
            doc.set(number, Object::Stream(copy));
        }
        _ => doc.set(number, Object::Dict(dict)),
    }
}

/// Gives object `number` new stored data, which `dict` describes.
pub fn set_stream(doc: &mut Document, number: u32, dict: Dict, data: Vec<u8>) {
    doc.set(number, Object::Stream(Stream::in_memory(dict, data)));
}

/// A name's text; the dictionary's value resolved.
pub fn name(doc: &mut Document, dict: &Dict, key: &str) -> Option<String> {
    doc.name_of(dict, key)
        .map(|n| String::from_utf8_lossy(&n).into_owned())
}

pub fn root_number(doc: &Document) -> Option<u32> {
    match doc.trailer().get("Root") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    }
}

pub fn shared(object: &Object) -> Arc<Object> {
    Arc::new(object.clone())
}

pub fn parm_to_object(parm: &Parm) -> Object {
    match parm {
        Parm::Null | Parm::Bytes(_) => Object::Null,
        Parm::Bool(b) => Object::Bool(*b),
        Parm::Int(i) => Object::int(*i),
        Parm::Real(r) => Object::real(*r),
        Parm::Name(n) => Object::Name(lazy_pdf_syntax::Name(n.clone())),
        Parm::String(s) => Object::String(lazy_pdf_syntax::PdfString {
            bytes: s.clone(),
            hex: false,
        }),
        Parm::Array(items) => Object::Array(items.iter().map(parm_to_object).collect()),
        Parm::Dict(entries) => {
            let mut dict = Dict::new();
            for (key, value) in entries {
                dict.add(lazy_pdf_syntax::Name(key.clone()), parm_to_object(value));
            }
            Object::Dict(dict)
        }
    }
}
