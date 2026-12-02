//! What a file carries besides what it shows: attachments, comments, entered form data, descriptive metadata,
//! application data, web capture data and file names. Each function counts what it finds and, when asked, takes it out.

use std::collections::HashSet;

use lazy_pdf_annots::pdf_text;
use lazy_pdf_forms::{FieldKind, Form};
use lazy_pdf_syntax::{Dict, Document, Object, PdfString};

use crate::edit::name;
use crate::graph::{detach, map_dicts, objects};
use crate::locate::{Loc, Node, catalog, dict_at, each_located};
use crate::sanitize::actions;

const MAX_PARENTS: usize = 64;
const MAX_ANNOTATIONS: usize = 50_000;
const STREAM_KEYS: [&str; 5] = ["UF", "F", "DOS", "Mac", "Unix"];

// Annotations that are the reader's own marks; links, widgets and media belong to the page.
const NOT_COMMENTS: [&str; 10] = [
    "Link",
    "Widget",
    "Screen",
    "Movie",
    "3D",
    "RichMedia",
    "PrinterMark",
    "TrapNet",
    "Watermark",
    "FileAttachment",
];

/// Counts the dictionaries that have each of `keys` (one per key a dictionary has), the trailer's included, and takes
/// the keys out when `remove` is set.
pub fn strip_keys(doc: &mut Document, keys: &[&str], remove: bool) -> usize {
    let mut count = 0;
    let mut edit = |d: &Dict| {
        let present = keys.iter().filter(|k| d.contains_key(k)).count();
        if present == 0 {
            return None;
        }
        count += present;
        if !remove {
            return None;
        }
        let mut copy = Dict::new();
        for (k, v) in d.live_entries() {
            if !keys.iter().any(|key| k.is(key)) {
                copy.add(k.clone(), v.clone());
            }
        }
        Some(copy)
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

fn embedded_stream(doc: &mut Document, spec: &Dict) -> bool {
    let Some(files) = doc.dict_of(spec, "EF") else {
        return false;
    };
    STREAM_KEYS.iter().any(|key| {
        matches!(
            doc.lookup(&files, key).map(|v| v.into_shared()).as_deref(),
            Some(Object::Stream(_))
        )
    })
}

/// The leaves of a name tree: key bytes and the value as written.
pub fn name_tree(doc: &mut Document, root: &Object) -> Vec<(Vec<u8>, Object)> {
    const MAX_DEPTH: usize = 32;
    const MAX_ENTRIES: usize = 1_000_000;
    let mut found = Vec::new();
    let mut visited = HashSet::new();
    let mut stack: Vec<(Object, usize)> = vec![(root.clone(), 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_DEPTH || found.len() >= MAX_ENTRIES {
            continue;
        }
        if let Object::Ref(r) = &node
            && !visited.insert(r.number)
        {
            continue;
        }
        let Some(resolved) = doc.resolve(&node).map(|v| v.into_shared()) else {
            continue;
        };
        let Object::Dict(dict) = &*resolved else {
            continue;
        };
        if let Some(Object::Array(leaves)) = doc
            .lookup(dict, "Names")
            .map(|v| v.into_shared())
            .as_deref()
        {
            let mut i = 0;
            while i + 1 < leaves.len() && found.len() < MAX_ENTRIES {
                if let Some(Object::String(s)) =
                    doc.resolve(&leaves[i]).map(|v| v.into_shared()).as_deref()
                {
                    found.push((s.bytes.clone(), leaves[i + 1].clone()));
                }
                i += 2;
            }
        }
        if let Some(Object::Array(kids)) =
            doc.lookup(dict, "Kids").map(|v| v.into_shared()).as_deref()
        {
            // The first kid is read first.
            for kid in kids.iter().rev() {
                stack.push((kid.clone(), depth + 1));
            }
        }
    }
    found
}

fn attachment_annotations(doc: &mut Document) -> Vec<Dict> {
    let mut found = Vec::new();
    let mut seen = 0;
    let pages = doc.pages();
    for page in pages.iter() {
        let dict = page.dict(doc);
        let Some(Object::Array(annots)) = doc
            .lookup(&dict, "Annots")
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            continue;
        };
        for item in &annots {
            seen += 1;
            if seen > MAX_ANNOTATIONS {
                return found;
            }
            if let Some(Object::Dict(a)) = doc.resolve(item).map(|v| v.into_shared()).as_deref()
                && name(doc, a, "Subtype").as_deref() == Some("FileAttachment")
            {
                found.push(a.clone());
            }
        }
    }
    found
}

pub fn embedded_files(doc: &mut Document, remove: bool) -> usize {
    let mut listed = 0;
    let names = catalog(doc).and_then(|c| c.child(doc, "Names"));
    let tree = names
        .as_ref()
        .and_then(|n| n.dict.get("EmbeddedFiles").cloned());
    if let Some(tree) = tree {
        for (_, value) in name_tree(doc, &tree) {
            if let Some(Object::Dict(spec)) =
                doc.resolve(&value).map(|v| v.into_shared()).as_deref()
                && embedded_stream(doc, spec)
            {
                listed += 1;
            }
        }
    }
    for annotation in attachment_annotations(doc) {
        if let Some(fs) = annotation.get("FS")
            && let Some(Object::Dict(spec)) = doc.resolve(fs).map(|v| v.into_shared()).as_deref()
            && embedded_stream(doc, spec)
        {
            listed += 1;
        }
    }
    let mut specs = 0;
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, _| {
            if d.contains_key("EF") || d.contains_key("RF") {
                specs += 1;
            }
        });
    }
    let trailer = Object::Dict(doc.trailer().clone());
    each_located(0, &trailer, &mut |d, _| {
        if d.contains_key("EF") || d.contains_key("RF") {
            specs += 1;
        }
    });
    if remove {
        if let Some(names) = catalog(doc).and_then(|c| c.child(doc, "Names")) {
            names.edit(doc, |d| {
                d.remove("EmbeddedFiles");
            });
        }
        remove_annotations(doc, &mut |doc, a, _| {
            name(doc, a, "Subtype").as_deref() == Some("FileAttachment")
        });
        strip_keys(doc, &["EF", "RF", "AF"], true);
        if let Some(root) = catalog(doc) {
            root.edit(doc, |d| {
                d.remove("Collection");
            });
        }
    }
    listed.max(specs)
}

fn is_comment(doc: &mut Document, annotation: &Dict) -> bool {
    name(doc, annotation, "Subtype").is_some_and(|t| !NOT_COMMENTS.contains(&t.as_str()))
}

pub fn comments(doc: &mut Document, remove: bool) -> usize {
    let mut found = 0;
    let pages = doc.pages();
    for page in pages.iter() {
        let dict = page.dict(doc);
        let Some(Object::Array(annots)) = doc
            .lookup(&dict, "Annots")
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            continue;
        };
        for item in &annots {
            if let Some(Object::Dict(a)) = doc.resolve(item).map(|v| v.into_shared()).as_deref()
                && is_comment(doc, a)
                && name(doc, a, "Subtype").as_deref() != Some("Popup")
            {
                found += 1;
            }
        }
    }
    if remove {
        remove_annotations(doc, &mut |doc, a, _| is_comment(doc, a));
    }
    found
}

fn number_of(item: &Object) -> Option<u32> {
    match item {
        Object::Ref(r) => Some(r.number),
        _ => None,
    }
}

/// Takes the annotations `remove` picks out of every page, and every reference to them. The structure tree names
/// annotations too (OBJR), and the rewrite keeps whatever is reachable.
pub fn remove_annotations(
    doc: &mut Document,
    remove: &mut dyn FnMut(&mut Document, &Dict, Option<u32>) -> bool,
) {
    let mut gone: HashSet<u32> = HashSet::new();
    let pages = doc.pages();
    for page in pages.iter() {
        let number = page.reference.number;
        let dict = page.dict(doc);
        let Some(entry) = dict.get("Annots").cloned() else {
            continue;
        };
        let Some(Object::Array(items)) = doc
            .resolve(&entry)
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            continue;
        };
        let mut kept = Vec::with_capacity(items.len());
        for item in items {
            let annotation = match doc.resolve(&item).map(|v| v.into_shared()).as_deref() {
                Some(Object::Dict(a)) => Some(a.clone()),
                _ => None,
            };
            match annotation {
                Some(a) if remove(doc, &a, number_of(&item)) => {
                    if let Object::Ref(r) = &item {
                        gone.insert(r.number);
                    }
                }
                _ => kept.push(item),
            }
        }
        let now_empty = kept.is_empty();
        if let Object::Ref(r) = &entry {
            doc.set(r.number, Object::Array(kept));
        } else {
            Node {
                loc: Loc::object(number),
                dict: dict.clone(),
            }
            .edit(doc, |d| {
                d.insert("Annots", Object::Array(kept));
            });
        }
        if now_empty {
            Node {
                loc: Loc::object(number),
                dict: Dict::new(),
            }
            .edit(doc, |d| {
                d.remove("Annots");
            });
        }
    }
    detach(doc, &gone);
    if !gone.is_empty() {
        drop_empty_object_refs(doc);
    }
}

// Detach takes the /Obj out of an OBJR but leaves the dictionary, which is invalid without it (14.7.4.3).
fn drop_empty_object_refs(doc: &mut Document) {
    fn empty(doc: &mut Document, item: &Object) -> bool {
        matches!(doc.resolve(item).map(|v| v.into_shared()).as_deref(), Some(Object::Dict(d))
            if name(doc, d, "Type").as_deref() == Some("OBJR") && !d.contains_key("Obj"))
    }
    for (number, value) in objects(doc) {
        let mut edit = |d: &Dict| {
            let kids = d.get("K")?.clone();
            let resolved = doc.resolve(&kids).map(|v| v.into_shared())?;
            let mut replacement: Option<Object> = None;
            let drop_key = if let Object::Array(list) = &*resolved {
                let kept: Vec<Object> = list.iter().filter(|i| !empty(doc, i)).cloned().collect();
                if kept.len() != list.len() {
                    match &kids {
                        // The array is an object of its own and is written back.
                        Object::Ref(r) => doc.set(r.number, Object::Array(kept.clone())),
                        _ => replacement = Some(Object::Array(kept.clone())),
                    }
                }
                kept.is_empty()
            } else {
                empty(doc, &kids)
            };
            if !drop_key && replacement.is_none() {
                return None;
            }
            let mut copy = Dict::new();
            for (k, v) in d.live_entries() {
                if !k.is("K") {
                    copy.add(k.clone(), v.clone());
                } else if !drop_key && let Some(new) = &replacement {
                    copy.add(k.clone(), new.clone());
                }
            }
            Some(copy)
        };
        if let Some(new) = map_dicts(&value, &mut edit) {
            doc.set(number, new);
        }
    }
}

fn parents(doc: &mut Document, dict: &Dict) -> Vec<u32> {
    let mut found = Vec::new();
    let mut current = dict.clone();
    for _ in 0..MAX_PARENTS {
        let Some(Object::Ref(r)) = current.get("Parent").cloned() else {
            break;
        };
        found.push(r.number);
        let Some(next) = doc.dict_of(&current, "Parent") else {
            break;
        };
        current = next;
    }
    found
}

fn remove_from_object(doc: &mut Document, number: u32, keys: &[&str]) {
    Node {
        loc: Loc::object(number),
        dict: Dict::new(),
    }
    .edit(doc, |d| {
        for key in keys {
            d.remove(key);
        }
    });
}

// The value also sits in the appearance, the rich text and the selected state or index of a widget, which may be a kid
// of the field.
fn blank(doc: &mut Document, node: &Node, depth: usize) {
    node.edit(doc, |d| {
        for key in ["V", "RV", "AP", "AS", "I"] {
            d.remove(key);
        }
    });
    if depth >= 8 {
        return;
    }
    let Some(current) = dict_at(doc, &node.loc) else {
        return;
    };
    let Some(Object::Array(kids)) = doc
        .lookup(&current, "Kids")
        .map(|v| v.into_shared())
        .as_deref()
        .cloned()
    else {
        return;
    };
    let holder = match current.get("Kids") {
        Some(Object::Ref(r)) => Loc::object(r.number),
        _ => node.loc.key("Kids"),
    };
    for (i, kid) in kids.iter().enumerate() {
        let found = match kid {
            Object::Ref(r) => (
                Loc::object(r.number),
                doc.resolve(kid).map(|v| v.into_shared()),
            ),
            other => (holder.index(i), Some(std::sync::Arc::new(other.clone()))),
        };
        if let (loc, Some(shared)) = found
            && let Object::Dict(widget) = &*shared
            && !widget.contains_key("T")
        {
            blank(
                doc,
                &Node {
                    loc,
                    dict: widget.clone(),
                },
                depth + 1,
            );
        }
    }
}

// Every field node under /AcroForm /Fields, the kids of fields included, with the place it sits at.
fn field_tree(doc: &mut Document) -> Vec<Node> {
    let mut found: Vec<Node> = Vec::new();
    let Some(form) = catalog(doc).and_then(|c| c.child(doc, "AcroForm")) else {
        return found;
    };
    let mut seen: HashSet<Loc> = HashSet::new();
    let mut pending: Vec<(Loc, Object, usize)> = Vec::new();
    if let Some(Object::Array(items)) = doc
        .lookup(&form.dict, "Fields")
        .map(|v| v.into_shared())
        .as_deref()
    {
        let base = match form.dict.get("Fields") {
            Some(Object::Ref(r)) => Loc::object(r.number),
            _ => form.loc.key("Fields"),
        };
        for (i, item) in items.iter().enumerate() {
            pending.push((base.index(i), item.clone(), 0));
        }
    }
    while let Some((slot, item, depth)) = pending.pop() {
        if depth > MAX_PARENTS || found.len() >= MAX_ANNOTATIONS {
            continue;
        }
        let (loc, dict) = match &item {
            Object::Ref(r) => match doc.resolve(&item).map(|v| v.into_shared()).as_deref() {
                Some(Object::Dict(d)) => (Loc::object(r.number), d.clone()),
                _ => continue,
            },
            Object::Dict(d) => (slot, d.clone()),
            _ => continue,
        };
        if !seen.insert(loc.clone()) {
            continue;
        }
        if let Some(Object::Array(kids)) = doc
            .lookup(&dict, "Kids")
            .map(|v| v.into_shared())
            .as_deref()
        {
            let base = match dict.get("Kids") {
                Some(Object::Ref(r)) => Loc::object(r.number),
                _ => loc.key("Kids"),
            };
            for (i, kid) in kids.iter().enumerate() {
                pending.push((base.index(i), kid.clone(), depth + 1));
            }
        }
        found.push(Node { loc, dict });
    }
    found
}

// Where a field sits: its own object, or the node of the tree that is the same dictionary.
fn field_place(field: &lazy_pdf_forms::Field, tree: &[Node]) -> Option<Loc> {
    match field.number {
        Some(n) => Some(Loc::object(n)),
        None => tree
            .iter()
            .find(|n| n.dict == field.dict)
            .map(|n| n.loc.clone()),
    }
}

// The places of a field's widgets; a field that is its own widget has its own.
fn widget_places(field: &lazy_pdf_forms::Field, tree: &[Node]) -> Vec<Loc> {
    let mut places: Vec<Loc> = field
        .widgets
        .iter()
        .filter_map(|w| match w.number {
            Some(n) => Some(Loc::object(n)),
            None => tree
                .iter()
                .find(|n| n.dict == w.dict)
                .map(|n| n.loc.clone()),
        })
        .collect();
    if places.is_empty()
        && let Some(own) = field_place(field, tree)
    {
        places.push(own);
    }
    places
}

pub fn form_data(doc: &mut Document, remove: bool) -> usize {
    let mut form = Form::read(doc);
    let entered: Vec<usize> = form
        .fields
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            !matches!(f.kind, FieldKind::Signature | FieldKind::PushButton)
                && f.value
                    .as_deref()
                    .is_some_and(|v| !v.is_empty() && v != "Off")
        })
        .map(|(i, _)| i)
        .collect();
    if !remove {
        return entered.len();
    }
    let tree = field_tree(doc);
    // The default values of every field and widget go, whether they are objects of their own or written inside another.
    for node in &tree {
        node.edit(doc, |d| {
            d.remove("DV");
        });
    }
    for field in &form.fields {
        if let Some(n) = field.number {
            remove_from_object(doc, n, &["DV"]);
        }
        for parent in parents(doc, &field.dict) {
            remove_from_object(doc, parent, &["DV"]);
        }
    }
    form.refresh(doc);
    // Where each field with a value draws it now, to see whether the reset drew something else.
    let mut drawn: Vec<(Loc, Option<Object>)> = Vec::new();
    for &i in &entered {
        // A button keeps its drawings for every state; the reset only picks one.
        if matches!(form.fields[i].kind, FieldKind::CheckBox | FieldKind::Radio) {
            continue;
        }
        for loc in widget_places(&form.fields[i], &tree) {
            let ap = dict_at(doc, &loc).and_then(|d| d.get("AP").cloned());
            drawn.push((loc, ap));
        }
    }
    if form.reset(doc, None).is_err() {
        for &i in &entered {
            if let Some(loc) = field_place(&form.fields[i], &tree)
                && let Some(dict) = dict_at(doc, &loc)
            {
                blank(doc, &Node { loc, dict }, 0);
            }
        }
    } else {
        // A field the reset could not redraw (it has no default appearance to draw with) still shows its old value.
        for (loc, before) in drawn {
            let Some(now) = dict_at(doc, &loc) else {
                continue;
            };
            if before.is_some() && now.get("AP") == before.as_ref() {
                Node { loc, dict: now }.edit(doc, |d| {
                    d.remove("AP");
                    d.remove("AS");
                });
            }
        }
    }
    // Reset and Blank work down from the field; a value a parent passes on to its kids is only reachable from here.
    for field in &form.fields {
        let dict = match field.number.and_then(|n| dict_at(doc, &Loc::object(n))) {
            Some(d) => d,
            None => field.dict.clone(),
        };
        for parent in parents(doc, &dict) {
            remove_from_object(doc, parent, &["V"]);
        }
    }
    if let Some(form_node) = catalog(doc).and_then(|c| c.child(doc, "AcroForm")) {
        form_node.edit(doc, |d| {
            d.remove("XFA");
        });
    }
    entered.len()
}

pub fn metadata(doc: &mut Document, remove: bool) -> usize {
    let mut count = usize::from(doc.trailer().contains_key("Info"));
    count += strip_keys(doc, &["Metadata", "LastModified"], remove);
    if remove {
        doc.trailer_mut().remove("Info");
    }
    count
}

pub fn piece_info(doc: &mut Document, remove: bool) -> usize {
    strip_keys(doc, &["PieceInfo"], remove)
}

pub fn thumbnails(doc: &mut Document, remove: bool) -> usize {
    let pages = doc.pages();
    let mut count = 0;
    for page in pages.iter() {
        if page.dict(doc).contains_key("Thumb") {
            count += 1;
        }
    }
    if remove {
        crate::strip::thumbnails(doc);
    }
    count
}

// Web capture keeps its own indexes of pages and addresses.
pub fn search_indexes(doc: &mut Document, remove: bool) -> usize {
    let mut count = 0;
    if let Some(root) = catalog(doc) {
        if root.dict.contains_key("SpiderInfo") {
            count += 1;
            if remove {
                root.edit(doc, |d| {
                    d.remove("SpiderInfo");
                });
            }
        }
        if let Some(names) = root.child(doc, "Names") {
            for key in ["IDS", "URLS"] {
                if names.dict.contains_key(key) {
                    count += 1;
                    if remove {
                        let fresh = catalog(doc).and_then(|c| c.child(doc, "Names"));
                        if let Some(fresh) = fresh {
                            fresh.edit(doc, |d| {
                                d.remove(key);
                            });
                        }
                    }
                }
            }
        }
    }
    let pages = doc.pages();
    for page in pages.iter() {
        if matches!(page.dict(doc).get("ID"), Some(Object::String(_))) {
            count += 1;
            if remove {
                remove_from_object(doc, page.reference.number, &["ID"]);
            }
        }
    }
    count
}

// A web address is not a path on this machine, but a file: address is one (7.11.5).
fn is_address(text: &str, declared: bool) -> bool {
    if text
        .as_bytes()
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case(b"file:"))
    {
        return false;
    }
    let colon = text.find(':');
    declared
        || colon.is_some_and(|c| {
            c > 1
                && text.as_bytes()[0].is_ascii_alphabetic()
                && text[..c]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        })
}

fn cut(doc: &mut Document, node: &Node, remove: bool) -> bool {
    let mut changed = false;
    let url = name(doc, &node.dict, "FS").as_deref() == Some("URL");
    let mut replaced: Vec<(&str, Object, Option<u32>)> = Vec::new();
    for key in ["F", "UF"] {
        let Some(entry) = node.dict.get(key) else {
            continue;
        };
        let Some(Object::String(text)) = doc
            .resolve(entry)
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            continue;
        };
        let shown = pdf_text::decode(&text.bytes);
        if is_address(&shown, url) {
            continue;
        }
        let Some(at) = shown.rfind(['/', '\\']) else {
            continue;
        };
        changed = true;
        let tail = &shown[at + 1..];
        let new = Object::String(PdfString {
            bytes: pdf_text::encode(tail),
            hex: text.hex,
        });
        replaced.push((
            key,
            new,
            if let Object::Ref(r) = entry {
                Some(r.number)
            } else {
                None
            },
        ));
    }
    let platform: Vec<&str> = ["DOS", "Mac", "Unix"]
        .into_iter()
        .filter(|k| node.dict.contains_key(k))
        .collect();
    if !platform.is_empty() {
        changed = true;
    }
    if remove && changed {
        for (_, new, indirect) in &replaced {
            if let Some(n) = indirect {
                doc.set(*n, new.clone());
            }
        }
        node.edit(doc, |d| {
            for (key, new, indirect) in replaced {
                if indirect.is_none() {
                    d.insert(key, new);
                }
            }
            for key in platform {
                d.remove(key);
            }
        });
    }
    changed
}

/// Cuts file specifications down to a bare file name and drops their platform variants.
pub fn file_paths(doc: &mut Document, remove: bool) -> usize {
    let mut count = 0;
    let mut seen: HashSet<Loc> = HashSet::new();
    let mut holders: Vec<(Loc, Dict)> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, loc| {
            holders.push((loc.clone(), d.clone()))
        });
    }
    let mut visit = |doc: &mut Document, start: Option<Node>, window: bool, count: &mut usize| {
        let mut window = window;
        let mut spec = start;
        // A file specification may hold another as its /F (7.11.3).
        while let Some(node) = spec {
            if !seen.insert(node.loc.clone()) {
                break;
            }
            let mut changed = cut(doc, &node, remove);
            if window {
                for key in ["D", "P"] {
                    if node.dict.contains_key(key) {
                        changed = true;
                        if remove {
                            let fresh = Node {
                                loc: node.loc.clone(),
                                dict: node.dict.clone(),
                            };
                            fresh.edit(doc, |d| {
                                d.remove(key);
                            });
                        }
                    }
                }
            }
            if changed {
                *count += 1;
            }
            let current = dict_at(doc, &node.loc).unwrap_or_else(|| node.dict.clone());
            spec = Node {
                loc: node.loc.clone(),
                dict: current,
            }
            .child(doc, "F");
            window = false;
        }
    };
    for (loc, dict) in holders {
        let node = Node { loc, dict };
        let launch = actions::kind(doc, &node.dict) == actions::Kind::Launch;
        if launch
            || name(doc, &node.dict, "Type").as_deref() == Some("Filespec")
            || node.dict.contains_key("EF")
            || node.dict.contains_key("RF")
        {
            visit(doc, Some(node.clone()), false, &mut count);
        }
        if launch {
            let win = node.child(doc, "Win");
            visit(doc, win, true, &mut count);
        }
        if let Some(opi) = node.child(doc, "OPI") {
            let (old, new) = (opi.child(doc, "1.3"), opi.child(doc, "2.0"));
            visit(doc, old, false, &mut count);
            visit(doc, new, false, &mut count);
        }
    }
    count
}
