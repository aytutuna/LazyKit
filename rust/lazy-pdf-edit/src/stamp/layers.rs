//! The optional content group of a stamp run, tagged with the run's id so it can be found again (ISO 32000-1 8.11).

use lazy_pdf_annots::{pdf_text, util};
use lazy_pdf_syntax::{Dict, Document, Object, ReadError, Ref};

use super::streams::KEY;

fn catalog_number(doc: &Document) -> Option<u32> {
    match doc.trailer().get("Root") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    }
}

pub fn add(doc: &mut Document, id: i64, name: &str) -> Result<Ref, ReadError> {
    let mut print = Dict::new();
    print.insert("PrintState", Object::name("ON"));
    print.insert("Subtype", Object::name("Watermark"));
    let mut view = Dict::new();
    view.insert("ViewState", Object::name("ON"));
    let mut usage = Dict::new();
    usage.insert("Print", Object::Dict(print));
    usage.insert("View", Object::Dict(view));
    let mut group = Dict::new();
    group.insert("Type", Object::name("OCG"));
    group.insert("Name", Object::String(pdf_text::to_object(name)));
    group.insert("Usage", Object::Dict(usage));
    group.insert(KEY, Object::int(id));
    let reference = doc.add(Object::Dict(group))?;

    if let Some(root) = catalog_number(doc) {
        util::edit_path(doc, root, &["OCProperties"], |p| push(p, "OCGs", reference));
        util::edit_path(doc, root, &["OCProperties", "D"], |d| {
            push(d, "Order", reference)
        });
    }
    Ok(reference)
}

fn push(dict: &mut Dict, key: &str, reference: Ref) {
    let mut items = match dict.get(key) {
        Some(Object::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    items.push(Object::Ref(reference));
    dict.insert(key, Object::Array(items));
}

pub fn remove(doc: &mut Document, id: i64) {
    let Some(root) = catalog_number(doc) else {
        return;
    };
    let Some(catalog) = util::resolve_dict(
        doc,
        &Object::Ref(Ref {
            number: root,
            generation: 0,
        }),
    ) else {
        return;
    };
    let Some(properties) = util::dict(doc, &catalog, "OCProperties") else {
        return;
    };
    let Some(groups) = util::array(doc, &properties, "OCGs") else {
        return;
    };
    let mut mine = Vec::new();
    for item in &groups {
        if let Object::Ref(r) = item
            && let Some(group) = util::resolve_dict(doc, item)
            && doc.integer_of(&group, KEY) == Some(id)
        {
            mine.push(r.number);
        }
    }
    if mine.is_empty() {
        return;
    }
    let left = groups
        .iter()
        .filter(|i| !matches!(i, Object::Ref(r) if mine.contains(&r.number)))
        .count();
    util::edit_path(doc, root, &["OCProperties"], |p| {
        if let Some(Object::Array(g)) = p.get("OCGs").cloned() {
            p.insert("OCGs", Object::Array(strip(g, &mine, 0)));
        }
    });
    // The configuration names a layer in more places than /Order.
    util::edit_path(doc, root, &["OCProperties", "D"], |d| {
        for key in ["Order", "ON", "OFF", "Locked", "RBGroups"] {
            if let Some(Object::Array(a)) = d.get(key).cloned() {
                d.insert(key, Object::Array(strip(a, &mine, 0)));
            }
        }
    });
    for number in &mine {
        doc.delete(*number);
    }
    if left == 0 {
        util::edit(doc, root, |c| {
            c.remove("OCProperties");
        });
    }
}

fn strip(items: Vec<Object>, numbers: &[u32], depth: usize) -> Vec<Object> {
    items
        .into_iter()
        .filter(|i| !matches!(i, Object::Ref(r) if numbers.contains(&r.number)))
        .map(|i| match i {
            Object::Array(inner) if depth < 8 => Object::Array(strip(inner, numbers, depth + 1)),
            other => other,
        })
        .collect()
}
