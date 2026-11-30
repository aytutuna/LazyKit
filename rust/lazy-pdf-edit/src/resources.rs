//! Registering what new page content refers to by name.

use lazy_pdf_annots::util;
use lazy_pdf_syntax::{Dict, Document, Object, Page};

/// Runs `change` on the page's own /Resources dictionary, made when the page has none: an inherited one is copied onto
/// the page first (ISO 32000-1 7.8.3), so adding to it leaves the other pages alone. Whatever `change` leaves in the
/// dictionary is written back, into the shared object when the page's /Resources is a reference.
pub fn edit(doc: &mut Document, page: &Page, change: impl FnOnce(&mut Document, &mut Dict)) {
    let page_dict = page.dict(doc);
    match page_dict.get("Resources") {
        Some(Object::Ref(r)) => {
            let mut resources = util::resolve_dict(doc, &Object::Ref(*r)).unwrap_or_default();
            change(doc, &mut resources);
            util::edit(doc, r.number, |d| *d = resources);
        }
        Some(Object::Dict(d)) => {
            let mut resources = d.clone();
            change(doc, &mut resources);
            util::edit(doc, page.reference.number, |p| {
                p.insert("Resources", Object::Dict(resources))
            });
        }
        _ => {
            let mut resources = page.resources(doc).unwrap_or_default();
            change(doc, &mut resources);
            util::edit(doc, page.reference.number, |p| {
                p.insert("Resources", Object::Dict(resources))
            });
        }
    }
}

/// Puts `value` under `name` in the `category` of the resources; a category that is an indirect object is changed
/// where it is.
pub fn register(
    doc: &mut Document,
    resources: &mut Dict,
    category: &str,
    name: &str,
    value: Object,
) {
    match resources.get(category).cloned() {
        Some(Object::Ref(r)) => {
            if let Some(mut entries) = util::resolve_dict(doc, &Object::Ref(r)) {
                entries.insert(name, value);
                util::edit(doc, r.number, |d| *d = entries);
                return;
            }
        }
        Some(Object::Dict(mut entries)) => {
            entries.insert(name, value);
            resources.insert(category, Object::Dict(entries));
            return;
        }
        _ => {}
    }
    let mut entries = Dict::new();
    entries.insert(name, value);
    resources.insert(category, Object::Dict(entries));
}

/// Puts `value` in the `category` under a name starting with `prefix` that is not in use, and returns the name.
pub fn add(
    doc: &mut Document,
    resources: &mut Dict,
    category: &str,
    value: Object,
    prefix: &str,
) -> String {
    util::add_resource(doc, resources, category, value, prefix)
}

/// Where the unfinished end of a content stream starts: a string, array or operands that no operator closes would
/// swallow whatever is joined after the stream. None when the stream ends after a complete operation (white space and
/// comments may follow).
pub fn unfinished_tail(data: &[u8]) -> Option<usize> {
    let end = lazy_pdf_fonts::parse_content(data)
        .last()
        .map_or(0, |o| o.end);
    let end = end.min(data.len());
    let mut at = end;
    for line in data[end..].split_inclusive(|&b| b == b'\n' || b == b'\r') {
        let text = line.trim_ascii_start();
        if !(text.is_empty() || text.starts_with(b"%")) {
            return Some(at);
        }
        at += line.len();
    }
    None
}
