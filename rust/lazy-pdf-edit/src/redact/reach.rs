//! The objects of the file as the redaction sees them: what an object leads to, and the last sweep that empties what a
//! redacted page reached and nothing painted reaches. Emptying is done where the object is, so whoever still names it
//! (structure elements, private data, thumbnails, page-level keys) holds an empty one.

use std::collections::HashSet;

use lazy_pdf_syntax::{Document, Object, Stream};

const MAX_DEPTH: usize = 256;
const MAX_VISITED: usize = 4_000_000;

/// The catalog, the page tree and every page, by their place in the tree and not by a /Type that anything can claim.
pub fn skeleton(doc: &mut Document) -> HashSet<u32> {
    let mut nodes: HashSet<u32> = HashSet::new();
    if let Some(Object::Ref(root)) = doc.trailer().get("Root") {
        nodes.insert(root.number);
    }
    let pages_root = doc
        .catalog()
        .as_deref()
        .and_then(|c| c.as_dict())
        .and_then(|d| d.get("Pages").cloned());
    let mut open: Vec<(Object, usize)> = pages_root.into_iter().map(|p| (p, 0)).collect();
    while let Some((node, depth)) = open.pop() {
        let Object::Ref(r) = node else {
            continue;
        };
        if depth > MAX_DEPTH || !nodes.insert(r.number) {
            continue;
        }
        if let Some(Object::Dict(d)) = doc.get(r.number).as_deref()
            && let Some(kids) = d.get("Kids").cloned()
            && let Some(shared) = doc.resolve(&kids).map(|v| v.into_shared())
            && let Some(items) = shared.as_array()
        {
            for kid in items {
                open.push((kid.clone(), depth + 1));
            }
        }
    }
    let pages = doc.pages();
    for p in pages.iter() {
        nodes.insert(p.reference.number);
    }
    nodes
}

/// Adds the number of every object `root` leads to, whatever the key. Pages, page tree nodes and the catalog are not part
/// of what a page holds, whatever names them (destinations, annotations, tags). `apart` are keys of the root itself
/// that are left out. False when the walk was cut short.
pub fn collect(
    doc: &mut Document,
    root: &Object,
    tree: &HashSet<u32>,
    into: &mut HashSet<u32>,
    apart: &[&str],
) -> bool {
    let mut pending: Vec<Object> = Vec::new();
    match root {
        Object::Dict(d) => {
            for (k, v) in d.entries() {
                if !apart.contains(&k.text().as_str()) {
                    pending.push(v.clone());
                }
            }
        }
        other => pending.push(other.clone()),
    }
    let mut visited = 0usize;
    while let Some(item) = pending.pop() {
        visited += 1;
        if visited > MAX_VISITED {
            return false;
        }
        match item {
            Object::Ref(r) => {
                if tree.contains(&r.number) || !into.insert(r.number) {
                    continue;
                }
                match doc.get(r.number).as_deref() {
                    Some(Object::Dict(d)) => {
                        pending.extend(d.entries().iter().map(|(_, v)| v.clone()))
                    }
                    Some(Object::Stream(s)) => {
                        pending.extend(s.dict.entries().iter().map(|(_, v)| v.clone()))
                    }
                    Some(Object::Array(a)) => pending.extend(a.iter().cloned()),
                    _ => {}
                }
            }
            Object::Dict(d) => pending.extend(d.entries().iter().map(|(_, v)| v.clone())),
            Object::Array(a) => pending.extend(a),
            _ => {}
        }
    }
    true
}

/// Empties every object in `reached` that is not in `painted`, where it is.
pub fn sweep(doc: &mut Document, reached: &HashSet<u32>, painted: &HashSet<u32>) {
    let mut numbers: Vec<u32> = reached.difference(painted).copied().collect();
    numbers.sort_unstable();
    for number in numbers {
        match doc.get(number).as_deref() {
            Some(Object::Stream(_)) => doc.set(
                number,
                Object::Stream(Stream::in_memory(Default::default(), Vec::new())),
            ),
            Some(Object::Dict(_)) => doc.set(number, Object::Dict(Default::default())),
            Some(Object::Array(_)) => doc.set(number, Object::Array(Vec::new())),
            Some(Object::Null) | None => {}
            Some(_) => doc.set(number, Object::Null),
        }
    }
}
