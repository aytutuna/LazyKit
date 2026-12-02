//! Objects that say the same thing are written once. Streams count as equal when their dictionaries and stored bytes
//! are; a few kinds of plain dictionaries (fonts, descriptors, graphics states) too. Pages, annotations and the like
//! never merge, because their identity matters.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use lazy_pdf_syntax::{Document, Object};
use sha2::{Digest, Sha256};

use crate::edit::name;
use crate::graph::{canonical, objects, redirect, references};

const ROUNDS: usize = 8;

pub fn run(doc: &mut Document) -> usize {
    let mut merged = 0;
    let mut hashes: HashMap<u32, Vec<u8>> = HashMap::new();
    for _ in 0..ROUNDS {
        let mut groups: HashMap<Vec<u8>, Vec<u32>> = HashMap::new();
        let mut order: Vec<Vec<u8>> = Vec::new();
        let live = reachable(doc);
        for (number, value) in objects(doc) {
            if !live.contains(&number) || !mergeable(doc, &value) {
                continue;
            }
            let mut key = canonical(&value, &|n| n, true).into_bytes();
            if let Object::Stream(stream) = &*value {
                let hash = hashes
                    .entry(number)
                    .or_insert_with(|| Sha256::digest(doc.raw_data(stream)).to_vec());
                key.extend_from_slice(hash);
            }
            let list = groups.entry(key.clone()).or_default();
            if list.is_empty() {
                order.push(key);
            }
            list.push(number);
        }
        let mut map: HashMap<u32, u32> = HashMap::new();
        for key in &order {
            let list = &groups[key];
            if list.len() < 2 {
                continue;
            }
            let keep = list[0];
            for &other in &list[1..] {
                if same(doc, keep, other) {
                    map.insert(other, keep);
                }
            }
        }
        if map.is_empty() {
            break;
        }
        redirect(doc, &map);
        merged += map.len();
    }
    merged
}

fn reachable(doc: &mut Document) -> HashSet<u32> {
    let mut reached = HashSet::new();
    let mut queue: VecDeque<Arc<Object>> = VecDeque::new();
    queue.push_back(Arc::new(Object::Dict(doc.trailer().clone())));
    for page in doc.pages().iter() {
        if let Some(object) = doc.get(page.reference.number) {
            queue.push_back(object);
        }
    }
    while let Some(item) = queue.pop_front() {
        for r in references(&item) {
            if reached.insert(r.number)
                && let Some(next) = doc.get(r.number)
            {
                queue.push_back(next);
            }
        }
    }
    reached
}

fn same(doc: &mut Document, a: u32, b: u32) -> bool {
    match (doc.get(a), doc.get(b)) {
        (Some(x), Some(y)) => match (&*x, &*y) {
            (Object::Stream(x), Object::Stream(y)) => doc.raw_data(x) == doc.raw_data(y),
            _ => true,
        },
        _ => true,
    }
}

fn mergeable(doc: &mut Document, value: &Object) -> bool {
    match value {
        Object::Stream(s) => !matches!(
            name(doc, &s.dict, "Type").as_deref(),
            Some("Metadata" | "XRef" | "ObjStm")
        ),
        Object::Dict(d) => {
            matches!(
                name(doc, d, "Type").as_deref(),
                Some("Font" | "FontDescriptor" | "ExtGState")
            ) || matches!(
                name(doc, d, "Subtype").as_deref(),
                Some("Type1" | "TrueType" | "Type0" | "CIDFontType0" | "CIDFontType2" | "MMType1")
            ) || d.contains_key("FunctionType")
        }
        _ => false,
    }
}
