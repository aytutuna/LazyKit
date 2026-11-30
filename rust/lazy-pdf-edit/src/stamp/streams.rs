//! How a stamp sits in a page's /Contents. Each run adds one stream per page carrying a /LazyPDF dictionary (the run's
//! id, kind, label and whether it is behind). A stamp in front of the page is kept apart from the page's own content by
//! a pair of marked streams around it, built from how unbalanced the content is: the first opens as many q as the
//! content may pop and the second closes what it leaves open, so the stamp starts and ends in a clean graphics state
//! whatever the page does (ISO 32000-1 8.4.2). Stamps behind the page need none, they close themselves.

use std::collections::{BTreeSet, HashMap};

use lazy_pdf_annots::{pdf_text, util};
use lazy_pdf_fonts::{ContentWriter, parse_content};
use lazy_pdf_syntax::{Dict, Document, Object, Page, ReadError, Ref, Stream};

use super::StampKind;

pub const KEY: &str = "LazyPDF";
const MAX_DEPTH: usize = 1000;

pub fn prefix(id: i64) -> String {
    format!("LPS{id}_")
}

pub fn font_name(id: i64) -> String {
    prefix(id) + "F"
}

pub fn state_name(id: i64) -> String {
    prefix(id) + "G"
}

pub fn layer_resource_name(id: i64) -> String {
    prefix(id) + "P"
}

// The run id in a marker; one outside the range of an int is not one this code wrote, and is left alone.
fn id_of(doc: &mut Document, marker: &Dict) -> Option<i64> {
    doc.integer_of(marker, "Id")
        .filter(|id| (i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(id))
}

/// An id above every one in use, or the lowest free one when there is none above.
pub fn spare(used: &BTreeSet<i64>) -> i64 {
    let max = used.iter().next_back().copied().unwrap_or(0).max(0);
    if max < i64::from(i32::MAX) {
        return max + 1;
    }
    let mut id = 1;
    while used.contains(&id) {
        id += 1;
    }
    id
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub id: i64,
    pub kind: StampKind,
    pub label: Option<String>,
    pub behind: bool,
}

pub fn contents(doc: &mut Document, page: &Page) -> Vec<Object> {
    let Some(value) = page.dict(doc).get("Contents").cloned() else {
        return Vec::new();
    };
    match doc.resolve(&value).map(|v| v.into_shared()).as_deref() {
        Some(Object::Stream(_)) => vec![value],
        Some(Object::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn marker_of(doc: &mut Document, item: &Object) -> Option<Dict> {
    let shared = doc.resolve(item)?.into_shared();
    let Object::Stream(stream) = &*shared else {
        return None;
    };
    doc.dict_of(&stream.dict, KEY)
}

/// The runs on the page in content order.
pub fn scan(doc: &mut Document, page: &Page) -> Vec<Found> {
    let mut found = Vec::new();
    for item in contents(doc, page) {
        let Some(marker) = marker_of(doc, &item) else {
            continue;
        };
        let Some(id) = id_of(doc, &marker) else {
            continue;
        };
        let kind = doc
            .name_of(&marker, "Kind")
            .and_then(|n| StampKind::from_name(&String::from_utf8_lossy(&n)))
            .unwrap_or(StampKind::Watermark);
        let label = marker
            .get("Label")
            .and_then(|l| doc.resolve(l).map(|v| v.into_shared()))
            .and_then(|l| match &*l {
                Object::String(s) => Some(pdf_text::decode(&s.bytes)),
                _ => None,
            });
        found.push(Found {
            id,
            kind,
            label,
            behind: doc.bool_of(&marker, "Back") == Some(true),
        });
    }
    found
}

pub fn add(
    doc: &mut Document,
    page: &Page,
    content: Vec<u8>,
    id: i64,
    kind: StampKind,
    label: Option<&str>,
    behind: bool,
) -> Result<(), ReadError> {
    let mut marker = Dict::new();
    marker.insert("Id", Object::int(id));
    marker.insert("Kind", Object::name(kind.name()));
    if let Some(label) = label.filter(|l| !l.is_empty()) {
        marker.insert("Label", Object::String(pdf_text::to_object(label)));
    }
    if behind {
        marker.insert("Back", Object::Bool(true));
    }
    let reference = add_stream(doc, content, marker)?;

    let mut items = contents(doc, page);
    if behind {
        let at = leading_back(doc, &items);
        items.insert(at, Object::Ref(reference));
    } else {
        let wrapped = items
            .iter()
            .any(|i| marker_of(doc, i).is_some_and(|m| m.contains_key("Wrap")));
        if !wrapped {
            wrap(doc, page, &mut items)?;
        }
        items.push(Object::Ref(reference));
    }
    util::edit(doc, page.reference.number, |p| {
        p.insert("Contents", Object::Array(items))
    });
    Ok(())
}

/// Takes the run off the page; false when it was not there.
pub fn remove(doc: &mut Document, page: &Page, id: i64, uses: &mut HashMap<u32, usize>) -> bool {
    let items = contents(doc, page);
    let before = items.len();
    let mut kept = Vec::new();
    for item in items {
        if !drop_stream(doc, &item, Some(id), uses) {
            kept.push(item);
        }
    }
    if kept.len() == before {
        return false;
    }
    // Without a stamp in front the wrapper has nothing to keep apart.
    let mut front = false;
    for item in &kept {
        if let Some(m) = marker_of(doc, item)
            && id_of(doc, &m).is_some()
            && doc.bool_of(&m, "Back") != Some(true)
        {
            front = true;
        }
    }
    if !front {
        let mut rest = Vec::new();
        for item in kept {
            if !drop_stream(doc, &item, None, uses) {
                rest.push(item);
            }
        }
        kept = rest;
    }
    util::edit(doc, page.reference.number, |p| {
        p.insert("Contents", Object::Array(kept))
    });
    true
}

// Deletes the stream when it belongs to the run (the wrapper when `id` is none).
fn drop_stream(
    doc: &mut Document,
    item: &Object,
    id: Option<i64>,
    uses: &mut HashMap<u32, usize>,
) -> bool {
    let Some(marker) = marker_of(doc, item) else {
        return false;
    };
    let Object::Ref(reference) = item else {
        return false;
    };
    let mine = match id {
        None => marker.contains_key("Wrap"),
        Some(id) => id_of(doc, &marker) == Some(id),
    };
    // A duplicated page shares its stamp streams: they are freed with the last page that lists them.
    if !mine {
        return false;
    }
    let left = uses
        .get(&reference.number)
        .copied()
        .unwrap_or(1)
        .saturating_sub(1);
    if left == 0 {
        doc.delete(reference.number);
    } else {
        uses.insert(reference.number, left);
    }
    true
}

/// How many pages list each stamp stream.
pub fn count_uses(doc: &mut Document) -> HashMap<u32, usize> {
    let mut uses = HashMap::new();
    for page in doc.pages().iter() {
        let mut seen = BTreeSet::new();
        for item in contents(doc, page) {
            if let Object::Ref(r) = &item
                && seen.insert(r.number)
                && marker_of(doc, &item).is_some()
            {
                *uses.entry(r.number).or_insert(0) += 1;
            }
        }
    }
    uses
}

/// Takes what the run registered off the page's resources.
pub fn remove_resources(doc: &mut Document, page: &Page, id: i64) {
    let prefix = prefix(id);
    let has_resources = page.dict(doc).get("Resources").is_some();
    if !has_resources {
        return;
    }
    crate::resources::edit(doc, page, |doc, resources| {
        for category in ["Font", "XObject", "ExtGState", "Properties"] {
            let Some(mut entries) = resources
                .get(category)
                .cloned()
                .and_then(|e| util::resolve_dict(doc, &e))
            else {
                continue;
            };
            let names: Vec<String> = entries
                .entries()
                .iter()
                .map(|(k, _)| k.text())
                .filter(|k| k.starts_with(&prefix))
                .collect();
            if names.is_empty() {
                continue;
            }
            for name in names {
                entries.remove(&name);
            }
            match resources.get(category) {
                Some(Object::Ref(r)) => {
                    util::edit(doc, r.number, |d| *d = entries);
                }
                _ => resources.insert(category, Object::Dict(entries)),
            }
        }
    });
}

fn add_stream(doc: &mut Document, content: Vec<u8>, marker: Dict) -> Result<Ref, ReadError> {
    let mut dict = Dict::new();
    dict.insert(KEY, Object::Dict(marker));
    doc.add(Object::Stream(Stream::in_memory(dict, content)))
}

fn leading_back(doc: &mut Document, items: &[Object]) -> usize {
    let mut n = 0;
    while n < items.len()
        && marker_of(doc, &items[n]).is_some_and(|m| doc.bool_of(&m, "Back") == Some(true))
    {
        n += 1;
    }
    n
}

fn wrap(doc: &mut Document, page: &Page, items: &mut Vec<Object>) -> Result<(), ReadError> {
    let (mut depth, mut lowest, mut marked) = (0i64, 0i64, 0usize);
    let mut text = false;
    for operation in parse_content(&page.contents(doc)) {
        match operation.operator.as_str() {
            "q" => depth += 1,
            "Q" => {
                depth -= 1;
                lowest = lowest.min(depth);
            }
            "BT" => text = true,
            "ET" => text = false,
            "BMC" | "BDC" => marked += 1,
            "EMC" => marked = marked.saturating_sub(1),
            _ => {}
        }
    }
    // A Q the content has no q for pops ours, so open enough that none of them can run dry.
    let opened = (1 - lowest).clamp(1, MAX_DEPTH as i64);
    let mut close = ContentWriter::new();
    if text {
        close.end_text();
    }
    for _ in 0..marked.min(MAX_DEPTH) {
        close.end_marked();
    }
    for _ in 0..(opened + depth).clamp(0, MAX_DEPTH as i64) {
        close.restore();
    }
    let mut open = ContentWriter::new();
    for _ in 0..opened {
        open.save();
    }
    let open = add_stream(doc, open.into_bytes(), wrap_marker("Open"))?;
    let at = leading_back(doc, items);
    items.insert(at, Object::Ref(open));
    let close = add_stream(doc, close.into_bytes(), wrap_marker("Close"))?;
    items.push(Object::Ref(close));
    Ok(())
}

fn wrap_marker(part: &str) -> Dict {
    let mut marker = Dict::new();
    marker.insert("Wrap", Object::name(part));
    marker
}
