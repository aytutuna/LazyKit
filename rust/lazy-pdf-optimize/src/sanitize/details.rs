//! What a file says about itself in words: bookmark titles, alternative text, tooltips and choice lists, page labels and
//! the names of layers. Each function counts what it finds and, when asked, makes it empty or generic so that the file
//! still works: a bookmark keeps its place in the tree and loses its title, alt text goes, a choice list keeps only what
//! the field now holds, page numbering falls back to the plain one, and a layer is called "Layer 1", "Layer 2" and so on.

use std::collections::HashSet;

use lazy_pdf_annots::pdf_text;
use lazy_pdf_fonts::parse_content;
use lazy_pdf_syntax::{Dict, Document, Object, PdfString, ReadError};

use crate::budget::Budget;
use crate::graph::objects;
use crate::locate::{Loc, Node, dict_at, each_located, replace_at};
use crate::sanitize::data::strip_keys;
use crate::sanitize::{page_data, replace_contents, set_data};

const MAX_OUTLINE: usize = 1_000_000;
const MAX_DEPTH: usize = 16;

pub fn outline_titles(doc: &mut Document, remove: bool) -> usize {
    let mut count = 0;
    let Some(root) = crate::locate::catalog(doc).and_then(|c| c.child(doc, "Outlines")) else {
        return 0;
    };
    let mut seen: HashSet<Loc> = HashSet::new();
    seen.insert(root.loc.clone());
    let mut pending: Vec<Node> = Vec::new();
    if let Some(first) = root.child(doc, "First")
        && seen.insert(first.loc.clone())
    {
        pending.push(first);
    }
    while let Some(item) = pending.pop() {
        if seen.len() > MAX_OUTLINE {
            break;
        }
        if let Some(Object::String(title)) = doc
            .lookup(&item.dict, "Title")
            .map(|v| v.into_shared())
            .as_deref()
            && !title.bytes.is_empty()
        {
            count += 1;
            if remove {
                item.edit(doc, |d| {
                    d.insert(
                        "Title",
                        Object::String(PdfString {
                            bytes: Vec::new(),
                            hex: false,
                        }),
                    );
                });
            }
        }
        for key in ["Next", "First"] {
            if let Some(next) = item.child(doc, key)
                && seen.insert(next.loc.clone())
            {
                pending.push(next);
            }
        }
    }
    count
}

const ALT_KEYS: [&str; 2] = ["Alt", "ActualText"];

/// Takes /Alt and /ActualText out of every dictionary, and out of the property lists written inside content streams.
pub fn alt_text(doc: &mut Document, remove: bool, budget: &Budget) -> Result<usize, ReadError> {
    let mut count = strip_keys(doc, &ALT_KEYS, remove);
    let pages = doc.pages();
    for page in pages.iter() {
        let data = match page_data(doc, page, budget) {
            Ok(data) => data,
            Err(_) if !remove => continue,
            Err(e) => return Err(e),
        };
        let Some((rebuilt, found)) = rewrite(&data) else {
            continue;
        };
        count += found;
        if remove {
            replace_contents(doc, page.reference.number, &rebuilt);
        }
    }
    for (number, value) in objects(doc) {
        let Object::Stream(stream) = &*value else {
            continue;
        };
        if !crate::walk::is_form(doc, stream) {
            continue;
        }
        let Some(data) = budget.data(doc, stream) else {
            // Counting goes on without a form it cannot read; taking text out does not.
            if !remove {
                continue;
            }
            return Err(ReadError::new(
                lazy_pdf_syntax::Problem::Unsupported,
                "A form could not be read, so its alternative text could not be removed; nothing was removed.",
            ));
        };
        let Some((rebuilt, found)) = rewrite(&data) else {
            continue;
        };
        count += found;
        if remove {
            set_data(doc, number, stream, &rebuilt);
        }
    }
    Ok(count)
}

fn rewrite(data: &[u8]) -> Option<(Vec<u8>, usize)> {
    let has = |word: &[u8]| data.windows(word.len()).any(|w| w == word);
    if !has(b"Alt") && !has(b"ActualText") {
        return None;
    }
    let mut output = Vec::with_capacity(data.len());
    let mut position = 0;
    let mut count = 0;
    for op in parse_content(data) {
        if op.operator != "BDC" && op.operator != "DP" {
            continue;
        }
        let [Object::Name(tag), Object::Dict(properties)] = op.operands.as_slice() else {
            continue;
        };
        let found = ALT_KEYS
            .iter()
            .filter(|k| properties.contains_key(k))
            .count();
        if found == 0 || op.start < position {
            continue;
        }
        count += found;
        let mut kept = Dict::new();
        for (key, value) in properties.live_entries() {
            if !ALT_KEYS.iter().any(|k| key.is(k)) {
                kept.add(key.clone(), value.clone());
            }
        }
        output.extend_from_slice(&data[position..op.start]);
        tag.write_to(&mut output);
        output.push(b' ');
        kept.write_to(&mut output);
        output.push(b' ');
        output.extend_from_slice(op.operator.as_bytes());
        position = op.end;
    }
    if count == 0 {
        return None;
    }
    output.extend_from_slice(&data[position..]);
    Some((output, count))
}

/// Takes /TU (tooltips) out of every field, and the choices of a choice field that it does not hold now. With the form
/// data going too, a list cut to the held value would give that value away as its only entry, so lists stay whole (the
/// full list tells nothing) and only their selection marks go. Returns what the file holds and how much of it went.
pub fn form_hints(doc: &mut Document, remove: bool, form_data_goes: bool) -> (usize, usize) {
    let mut count = 0;
    let mut gone = 0;
    let mut places: Vec<(Loc, Dict)> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, loc| {
            if d.contains_key("TU") || d.contains_key("Opt") {
                places.push((loc.clone(), d.clone()));
            }
        });
    }
    for (loc, field) in places {
        let tip = field.contains_key("TU");
        if tip {
            count += 1;
            if remove {
                gone += 1;
            }
        }
        let mut choices: Option<Vec<Object>> = None;
        let mut whole_list = false;
        if field.contains_key("Opt")
            && matches!(inherited(doc, &field, "FT"), Some(Object::Name(n)) if n.is("Ch"))
            && let Some(Object::Array(options)) = doc
                .lookup(&field, "Opt")
                .map(|v| v.into_shared())
                .as_deref()
        {
            whole_list = form_data_goes;
            let held = held(doc, &field);
            let kept: Vec<Object> = options
                .iter()
                .filter(|o| held.contains(&export(doc, o)))
                .cloned()
                .collect();
            if kept.len() != options.len() {
                count += 1;
                if remove && !form_data_goes {
                    gone += 1;
                    choices = Some(kept);
                }
            }
        }
        let drop_look = choices.is_some();
        if !remove || (!tip && choices.is_none() && !whole_list) {
            continue;
        }
        replace_at(doc, &loc, |d| {
            let mut copy = d.clone();
            if tip {
                copy.remove("TU");
            }
            if whole_list {
                copy.remove("I");
                copy.remove("TI");
            }
            if let Some(kept) = choices {
                // What the field shows now stays in the list; the indices of the selected entries and the top entry no
                // longer mean anything.
                if kept.is_empty() {
                    copy.remove("Opt");
                } else {
                    copy.insert("Opt", Object::Array(kept));
                }
                copy.remove("I");
                copy.remove("TI");
            }
            copy
        });
        if drop_look {
            // The old look of a list box still draws the entries that went.
            drop_appearances(doc, &loc, 0);
        }
    }
    (count, gone)
}

fn drop_appearances(doc: &mut Document, loc: &Loc, depth: usize) {
    let Some(dict) = dict_at(doc, loc) else {
        return;
    };
    let node = Node {
        loc: loc.clone(),
        dict,
    };
    node.edit(doc, |d| {
        d.remove("AP");
    });
    if depth >= MAX_DEPTH {
        return;
    }
    if let Some((array, kids)) = array_at(doc, &node, "Kids") {
        for (index, kid) in kids.iter().enumerate() {
            if let Some(widget) = entry_node(doc, &array, index, kid) {
                drop_appearances(doc, &widget.loc, depth + 1);
            }
        }
    }
}

fn inherited(doc: &mut Document, field: &Dict, key: &str) -> Option<Object> {
    let mut node = field.clone();
    for _ in 0..MAX_DEPTH {
        if let Some(value) = doc.lookup(&node, key) {
            return Some(value.into_shared().as_ref().clone());
        }
        node = doc.dict_of(&node, "Parent")?;
    }
    None
}

// The values the field holds: its /V, or the one of the parent it takes it from.
fn held(doc: &mut Document, field: &Dict) -> HashSet<String> {
    let mut held = HashSet::new();
    let mut add = |doc: &mut Document, value: &Object| match doc
        .resolve(value)
        .map(|v| v.into_shared())
        .as_deref()
    {
        Some(Object::String(s)) => {
            held.insert(pdf_text::decode(&s.bytes));
        }
        Some(Object::Name(n)) => {
            held.insert(n.text());
        }
        _ => {}
    };
    match inherited(doc, field, "V") {
        Some(Object::Array(items)) => {
            for item in &items {
                add(doc, item);
            }
        }
        Some(other) => add(doc, &other),
        None => {}
    }
    held
}

// The value an entry of /Opt stands for: the string, or the first of a pair of strings.
fn export(doc: &mut Document, entry: &Object) -> String {
    match doc.resolve(entry).map(|v| v.into_shared()).as_deref() {
        Some(Object::String(s)) => pdf_text::decode(&s.bytes),
        Some(Object::Array(pair)) if !pair.is_empty() => {
            match doc.resolve(&pair[0]).map(|v| v.into_shared()).as_deref() {
                Some(Object::String(first)) => pdf_text::decode(&first.bytes),
                _ => "\0".into(),
            }
        }
        _ => "\0".into(),
    }
}

pub fn page_labels(doc: &mut Document, remove: bool) -> usize {
    let Some(catalog) = crate::locate::catalog(doc) else {
        return 0;
    };
    if !catalog.dict.contains_key("PageLabels") {
        return 0;
    }
    if remove {
        catalog.edit(doc, |d| {
            d.remove("PageLabels");
        });
    }
    1
}

// The array under `key` of a node, with the place it sits at: the entries of an array that is an object of its own are
// at the object, those of a direct one under the node.
fn array_at(doc: &mut Document, node: &Node, key: &str) -> Option<(Loc, Vec<Object>)> {
    match node.dict.get(key)? {
        Object::Array(items) => Some((node.loc.key(key), items.clone())),
        Object::Ref(r) => {
            let mut at = *r;
            for _ in 0..8 {
                match &*doc.get(at.number)? {
                    Object::Array(items) => return Some((Loc::object(at.number), items.clone())),
                    Object::Ref(next) => at = *next,
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}

// The dictionary an entry of the array at `array` is, with its place.
fn entry_node(doc: &mut Document, array: &Loc, index: usize, entry: &Object) -> Option<Node> {
    match entry {
        Object::Dict(d) => Some(Node {
            loc: array.index(index),
            dict: d.clone(),
        }),
        Object::Ref(r) => {
            let mut at = *r;
            for _ in 0..8 {
                match &*doc.get(at.number)? {
                    Object::Dict(d) => {
                        return Some(Node {
                            loc: Loc::object(at.number),
                            dict: d.clone(),
                        });
                    }
                    Object::Ref(next) => at = *next,
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}

/// Calls every layer "Layer 1", "Layer 2" and so on in the order of /OCGs, and takes the names, creators and group labels
/// out of the configurations.
pub fn layer_names(doc: &mut Document, remove: bool) -> usize {
    let mut count = 0;
    let Some(properties) = crate::locate::catalog(doc).and_then(|c| c.child(doc, "OCProperties"))
    else {
        return 0;
    };
    let mut number = 0;
    if let Some((array, items)) = array_at(doc, &properties, "OCGs") {
        for (index, item) in items.iter().enumerate() {
            let Some(group) = entry_node(doc, &array, index, item) else {
                continue;
            };
            number += 1;
            let generic = format!("Layer {number}");
            // The names a layer carries in its usage: who it is for and who made it.
            if let Some(usage) = group.child(doc, "Usage") {
                for (part, key) in [("User", "Name"), ("CreatorInfo", "Creator")] {
                    let Some(details) = usage.child(doc, part) else {
                        continue;
                    };
                    if !details.dict.contains_key(key) {
                        continue;
                    }
                    count += 1;
                    if remove {
                        details.edit(doc, |d| {
                            d.remove(key);
                        });
                    }
                }
            }
            if let Some(Object::String(current)) = doc
                .lookup(&group.dict, "Name")
                .map(|v| v.into_shared())
                .as_deref()
                && pdf_text::decode(&current.bytes) == generic
            {
                continue;
            }
            count += 1;
            if remove {
                group.edit(doc, |d| {
                    d.insert("Name", Object::String(pdf_text::to_object(&generic)));
                });
            }
        }
    }
    let mut configurations: Vec<Loc> = Vec::new();
    if let Some(main) = properties.child(doc, "D") {
        configurations.push(main.loc);
    }
    if let Some((array, items)) = array_at(doc, &properties, "Configs") {
        for (index, item) in items.iter().enumerate() {
            if let Some(configuration) = entry_node(doc, &array, index, item) {
                configurations.push(configuration.loc);
            }
        }
    }
    for loc in configurations {
        let Some(dict) = dict_at(doc, &loc) else {
            continue;
        };
        let node = Node { loc, dict };
        let mut names = 0;
        for key in ["Name", "Creator"] {
            if node.dict.contains_key(key) {
                names += 1;
            }
        }
        count += names;
        let mut order: Option<(Loc, Vec<Object>)> = array_at(doc, &node, "Order");
        let mut cleaned = None;
        if let Some((place, items)) = order.take() {
            let (kept, labels) = labels(&items, 0);
            count += labels;
            if labels > 0 {
                cleaned = Some((place, kept));
            }
        }
        if !remove {
            continue;
        }
        let direct = matches!(&cleaned, Some((place, _)) if place.number == node.loc.number && place.path.len() > node.loc.path.len());
        if names > 0 || direct {
            let replacement = if direct {
                cleaned.as_ref().map(|(_, kept)| kept.clone())
            } else {
                None
            };
            node.edit(doc, |d| {
                d.remove("Name");
                d.remove("Creator");
                if let Some(kept) = replacement {
                    d.insert("Order", Object::Array(kept));
                }
            });
        }
        if let Some((place, kept)) = cleaned
            && !direct
        {
            doc.set(place.number, Object::Array(kept));
        }
    }
    count
}

// The strings in an /Order array are labels of groups of layers.
fn labels(items: &[Object], depth: usize) -> (Vec<Object>, usize) {
    if depth > MAX_DEPTH {
        return (items.to_vec(), 0);
    }
    let mut kept = Vec::with_capacity(items.len());
    let mut count = 0;
    for item in items {
        match item {
            Object::String(_) => count += 1,
            Object::Array(inner) => {
                let (cleaned, found) = labels(inner, depth + 1);
                count += found;
                kept.push(Object::Array(cleaned));
            }
            other => kept.push(other.clone()),
        }
    }
    (kept, count)
}
