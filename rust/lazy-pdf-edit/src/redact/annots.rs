//! The annotations under a mark go with their fields, and what they said is looked for in the output.

use std::collections::HashSet;

use lazy_pdf_annots::annotation::{self, AnnotationType};
use lazy_pdf_annots::pdf_text;
use lazy_pdf_syntax::{Dict, Document, Object, Page};

use super::geometry::{self, MarkArea};

const MIN_NEEDLE: usize = 3;
const MAX_CHAIN: usize = 64;
const MAX_FIELD_WORK: usize = 100_000;

/// Words of more than two letters only: shorter ones match too much to be looked for.
pub fn add_needle(needles: &mut HashSet<String>, text: Option<&str>) {
    if let Some(text) = text
        && text.chars().filter(|c| !c.is_whitespace()).count() >= MIN_NEEDLE
    {
        needles.insert(text.trim().to_string());
    }
}

fn is_field(doc: &mut Document, d: &Dict) -> bool {
    d.contains_key("T") || d.contains_key("FT") || {
        let _ = doc;
        false
    }
}

fn text_of(doc: &mut Document, d: &Dict, key: &str) -> Option<String> {
    let value = doc.lookup(d, key)?.into_shared();
    match &*value {
        Object::String(s) => Some(pdf_text::decode(&s.bytes)),
        Object::Name(n) => Some(n.text()),
        Object::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(
                    |i| match doc.resolve(i).map(|v| v.into_shared()).as_deref() {
                        Some(Object::String(s)) => Some(pdf_text::decode(&s.bytes)),
                        _ => None,
                    },
                )
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        _ => None,
    }
}

/// The value of a field, and its default, as it or the fields above it hold them.
fn field_texts(doc: &mut Document, mut number: u32, needles: &mut HashSet<String>) {
    for _ in 0..MAX_CHAIN {
        let Some(shared) = doc.get(number) else {
            return;
        };
        let Object::Dict(d) = &*shared else {
            return;
        };
        add_needle(needles, text_of(doc, d, "V").as_deref());
        add_needle(needles, text_of(doc, d, "DV").as_deref());
        add_needle(needles, text_of(doc, d, "RV").as_deref());
        match d.get("Parent") {
            Some(Object::Ref(r)) => number = r.number,
            _ => return,
        }
    }
}

/// The field a widget belongs to: its own object when it is merged with the field, else the nearest parent.
fn field_number(doc: &mut Document, widget: &Dict, own: Option<u32>) -> Option<u32> {
    if is_field(doc, widget) {
        return own;
    }
    match widget.get("Parent") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    }
}

/// Every annotation object a field is drawn with, and the field itself.
fn widgets_of(doc: &mut Document, number: u32, kill: &mut HashSet<u32>, work: &mut usize) {
    *work += 1;
    if *work > MAX_FIELD_WORK {
        return;
    }
    let Some(shared) = doc.get(number) else {
        return;
    };
    let Object::Dict(d) = &*shared else {
        return;
    };
    let kids: Vec<Object> = match d
        .get("Kids")
        .and_then(|k| doc.resolve(k))
        .map(|v| v.into_shared())
    {
        Some(k) => k.as_array().map(<[Object]>::to_vec).unwrap_or_default(),
        None => Vec::new(),
    };
    if kids.is_empty() {
        kill.insert(number);
    }
    for kid in kids {
        if let Object::Ref(r) = kid
            && kill.insert(r.number)
        {
            widgets_of(doc, r.number, kill, work);
        }
    }
}

/// Changes the dictionary of object `number`, which is written back where it is.
fn edit_dict<R>(
    doc: &mut Document,
    number: u32,
    change: impl FnOnce(&mut Document, &mut Dict) -> R,
) -> Option<R> {
    let Some(Object::Dict(mut d)) = doc.get(number).as_deref().cloned() else {
        return None;
    };
    let result = change(doc, &mut d);
    if let Some(slot) = doc.get_mut(number) {
        *slot = Object::Dict(d);
    }
    Some(result)
}

/// Changes the form's dictionary, whether the catalog holds it or names it.
pub fn edit_form(doc: &mut Document, change: impl FnOnce(&mut Document, &mut Dict)) {
    let Some(Object::Ref(root)) = doc.trailer().get("Root").cloned() else {
        return;
    };
    let form = match doc.get(root.number).as_deref() {
        Some(Object::Dict(c)) => c.get("AcroForm").cloned(),
        _ => return,
    };
    match form {
        Some(Object::Ref(r)) => {
            edit_dict(doc, r.number, change);
        }
        Some(Object::Dict(mut f)) => {
            change(doc, &mut f);
            if let Some(Object::Dict(c)) = doc.get_mut(root.number) {
                c.insert("AcroForm", Object::Dict(f));
            }
        }
        _ => {}
    }
}

/// The form's dictionary, read.
pub fn form_dict(doc: &mut Document) -> Option<Dict> {
    let catalog = doc.catalog()?;
    let form = catalog.as_dict()?.get("AcroForm")?.clone();
    match doc.resolve(&form)?.into_shared().as_ref() {
        Object::Dict(d) => Some(d.clone()),
        _ => None,
    }
}

/// Takes `number` out of the /Kids of its parent, or out of the form's /Fields; a parent left with no kids goes too.
fn detach(doc: &mut Document, number: u32, gone: &mut Vec<u32>) {
    let mut current = number;
    for _ in 0..MAX_CHAIN {
        let parent = match doc.get(current).as_deref() {
            Some(Object::Dict(d)) => match d.get("Parent") {
                Some(Object::Ref(r)) => Some(r.number),
                _ => None,
            },
            _ => None,
        };
        match parent {
            Some(p) => {
                let empty = edit_dict(doc, p, |doc, pd| {
                    remove_from_array(doc, pd, "Kids", current)
                })
                .unwrap_or(false);
                if !empty {
                    return;
                }
                gone.push(p);
                current = p;
            }
            None => {
                edit_form(doc, |doc, form| {
                    remove_from_array(doc, form, "Fields", current);
                });
                return;
            }
        }
    }
}

// Whether the array is empty once the reference is out. An array held in an object of its own is changed there.
fn remove_from_array(doc: &mut Document, d: &mut Dict, key: &str, number: u32) -> bool {
    let keep = |items: Vec<Object>| -> Vec<Object> {
        items
            .into_iter()
            .filter(|i| !matches!(i, Object::Ref(r) if r.number == number))
            .collect()
    };
    match d.get(key).cloned() {
        Some(Object::Array(items)) => {
            let kept = keep(items);
            let empty = kept.is_empty();
            d.insert(key, Object::Array(kept));
            empty
        }
        Some(Object::Ref(r)) => {
            let Some(Object::Array(items)) = doc.get(r.number).as_deref().cloned() else {
                return false;
            };
            let kept = keep(items);
            let empty = kept.is_empty();
            if let Some(slot) = doc.get_mut(r.number) {
                *slot = Object::Array(kept);
            }
            empty
        }
        _ => false,
    }
}

/// Removes the entries of the page's /Annots that `drop` says go, and returns how many went. The list may be an object
/// of its own.
fn filter_annots(
    doc: &mut Document,
    page: &Page,
    mut drop: impl FnMut(&mut Document, &Object, usize) -> bool,
) -> usize {
    let dict = page.dict(doc);
    let Some(raw) = dict.get("Annots") else {
        return 0;
    };
    let (items, holder) = match raw {
        Object::Ref(r) => match doc.get(r.number).as_deref() {
            Some(Object::Array(a)) => (a.clone(), Some(r.number)),
            _ => return 0,
        },
        Object::Array(a) => (a.clone(), None),
        _ => return 0,
    };
    let mut kept = Vec::new();
    let mut removed = 0;
    for (i, item) in items.iter().enumerate() {
        if drop(doc, item, i) {
            removed += 1;
        } else {
            kept.push(item.clone());
        }
    }
    if removed == 0 {
        return 0;
    }
    match holder {
        Some(number) => {
            if let Some(slot) = doc.get_mut(number) {
                *slot = Object::Array(kept);
            }
        }
        None => {
            if let Some(Object::Dict(p)) = doc.get_mut(page.reference.number) {
                p.insert("Annots", Object::Array(kept));
            }
        }
    }
    removed
}

/// Takes out the annotations of the page that touch a mark, with their fields and pop-ups. Returns how many
/// annotations and how many fields went. What they said goes into `needles`.
pub fn remove_under(
    doc: &mut Document,
    page: &Page,
    areas: &[MarkArea],
    needles: &mut HashSet<String>,
) -> (usize, usize) {
    let index = page.index as i64;
    let mut kill: HashSet<u32> = HashSet::new();
    let mut fields: Vec<u32> = Vec::new();
    let mut direct = 0usize;
    // The hits first, so that the fields they belong to are known before anything is taken out.
    let dict = page.dict(doc);
    let items: Vec<Object> = match dict
        .get("Annots")
        .and_then(|a| doc.resolve(a))
        .map(|v| v.into_shared())
    {
        Some(a) => a.as_array().map(<[Object]>::to_vec).unwrap_or_default(),
        None => Vec::new(),
    };
    let mut hits: Vec<usize> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let number = match item {
            Object::Ref(r) => Some(r.number),
            _ => None,
        };
        let Some(Object::Dict(d)) = doc
            .resolve(item)
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            continue;
        };
        let Some(a) = annotation::parse(doc, &d, number, index) else {
            continue;
        };
        if !areas.iter().any(|ar| geometry::touches(&a.rect, ar)) {
            continue;
        }
        hits.push(i);
        add_needle(needles, a.contents.as_deref());
        if let Some(n) = number {
            kill.insert(n);
            if let Some(p) = a.popup {
                kill.insert(p);
            }
        } else {
            direct += 1;
        }
        if a.kind == AnnotationType::Widget
            && let Some(field) = field_number(doc, &d, number)
            && !fields.contains(&field)
        {
            fields.push(field);
        }
    }
    let mut work = 0usize;
    for &field in &fields {
        field_texts(doc, field, needles);
        widgets_of(doc, field, &mut kill, &mut work);
    }
    let mut gone: Vec<u32> = Vec::new();
    for &field in &fields {
        detach(doc, field, &mut gone);
    }
    kill.extend(gone);
    kill.extend(fields.iter().copied());
    // A killed field may have widgets on other pages.
    let mut removed = 0;
    let pages = doc.pages();
    for p in pages.iter() {
        let own = p.index == page.index;
        if !own && fields.is_empty() {
            continue;
        }
        let hit_here = hits.clone();
        let count = filter_annots(doc, p, |_, item, i| match item {
            Object::Ref(r) => kill.contains(&r.number),
            _ => own && hit_here.contains(&i),
        });
        if own {
            removed = count;
        }
    }
    let _ = direct;
    for number in &kill {
        doc.set(*number, Object::Null);
    }
    (removed.max(hits.len()), fields.len())
}
