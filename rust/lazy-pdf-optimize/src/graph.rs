//! Walks over the objects of an open document without following references.

use std::sync::Arc;

use lazy_pdf_syntax::{Dict, Document, Name, Object, Ref};

pub const MAX_DEPTH: usize = 64;

/// The objects the document lists, as (number, value); free and unreadable ones are left out.
pub fn objects(doc: &mut Document) -> Vec<(u32, Arc<Object>)> {
    let mut list = Vec::new();
    for number in doc.object_numbers() {
        if let Some(value) = doc.get(number)
            && !matches!(*value, Object::Null)
        {
            list.push((number, value));
        }
    }
    list
}

/// The references written inside `root`.
pub fn references(root: &Object) -> Vec<Ref> {
    let mut found = Vec::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            continue;
        }
        match value {
            Object::Ref(r) => found.push(*r),
            Object::Stream(s) => stack.extend(s.dict.entries().iter().map(|(_, v)| (v, depth + 1))),
            Object::Dict(d) => stack.extend(d.entries().iter().map(|(_, v)| (v, depth + 1))),
            Object::Array(items) => stack.extend(items.iter().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    found
}

/// Calls `visit` on every dictionary inside `root`, a stream's own included, the root's first.
pub fn each_dict<'a>(root: &'a Object, visit: &mut dyn FnMut(&'a Dict)) {
    fn go<'a>(value: &'a Object, depth: usize, visit: &mut dyn FnMut(&'a Dict)) {
        if depth > MAX_DEPTH {
            return;
        }
        match value {
            Object::Stream(s) => {
                visit(&s.dict);
                for (_, v) in s.dict.entries() {
                    go(v, depth + 1, visit);
                }
            }
            Object::Dict(d) => {
                visit(d);
                for (_, v) in d.entries() {
                    go(v, depth + 1, visit);
                }
            }
            Object::Array(items) => {
                for v in items {
                    go(v, depth + 1, visit);
                }
            }
            _ => {}
        }
    }
    go(root, 0, visit);
}

/// A copy of `root` in which every dictionary inside it, a stream's own included, has been through `edit`; none when
/// no dictionary changed. `edit` returns the new dictionary, or none to leave it.
pub fn map_dicts(root: &Object, edit: &mut dyn FnMut(&Dict) -> Option<Dict>) -> Option<Object> {
    fn go(
        value: &Object,
        depth: usize,
        edit: &mut dyn FnMut(&Dict) -> Option<Dict>,
    ) -> Option<Object> {
        if depth > MAX_DEPTH {
            return None;
        }
        match value {
            Object::Stream(s) => {
                let dict = go_dict(&s.dict, depth, edit);
                dict.map(|dict| {
                    let mut copy = s.clone();
                    copy.dict = dict;
                    Object::Stream(copy)
                })
            }
            Object::Dict(d) => go_dict(d, depth, edit).map(Object::Dict),
            Object::Array(items) => {
                let mut changed = false;
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match go(item, depth + 1, edit) {
                        Some(new) => {
                            changed = true;
                            out.push(new);
                        }
                        None => out.push(item.clone()),
                    }
                }
                changed.then_some(Object::Array(out))
            }
            _ => None,
        }
    }
    fn go_dict(
        dict: &Dict,
        depth: usize,
        edit: &mut dyn FnMut(&Dict) -> Option<Dict>,
    ) -> Option<Dict> {
        let mut changed = false;
        let mut copy = Dict::new();
        for (key, value) in dict.live_entries() {
            match go(value, depth + 1, edit) {
                Some(new) => {
                    changed = true;
                    copy.add(key.clone(), new);
                }
                None => copy.add(key.clone(), value.clone()),
            }
        }
        match edit(if changed { &copy } else { dict }) {
            Some(new) => Some(new),
            None => changed.then_some(copy),
        }
    }
    go(root, 0, edit)
}

/// Points every reference to a key of `map` at its value, in every object and the trailer.
pub fn redirect(doc: &mut Document, map: &std::collections::HashMap<u32, u32>) {
    if map.is_empty() {
        return;
    }
    fn go(
        value: &Object,
        depth: usize,
        map: &std::collections::HashMap<u32, u32>,
    ) -> Option<Object> {
        if depth > MAX_DEPTH {
            return None;
        }
        match value {
            Object::Ref(r) => map.get(&r.number).map(|to| Object::reference(*to, 0)),
            Object::Array(items) => {
                let new: Vec<Option<Object>> =
                    items.iter().map(|i| go(i, depth + 1, map)).collect();
                if new.iter().all(Option::is_none) {
                    return None;
                }
                Some(Object::Array(
                    new.into_iter()
                        .zip(items)
                        .map(|(n, o)| n.unwrap_or_else(|| o.clone()))
                        .collect(),
                ))
            }
            Object::Dict(d) => redirect_dict(d, depth, map).map(Object::Dict),
            Object::Stream(s) => redirect_dict(&s.dict, depth, map).map(|dict| {
                let mut copy = s.clone();
                copy.dict = dict;
                Object::Stream(copy)
            }),
            _ => None,
        }
    }
    fn redirect_dict(
        d: &Dict,
        depth: usize,
        map: &std::collections::HashMap<u32, u32>,
    ) -> Option<Dict> {
        let mut changed = false;
        let mut copy = Dict::new();
        for (key, value) in d.live_entries() {
            match go(value, depth + 1, map) {
                Some(new) => {
                    changed = true;
                    copy.add(key.clone(), new);
                }
                None => copy.add(key.clone(), value.clone()),
            }
        }
        changed.then_some(copy)
    }
    for (number, value) in objects(doc) {
        if let Some(new) = go(&value, 0, map) {
            doc.set(number, new);
        }
    }
    let trailer = Object::Dict(doc.trailer().clone());
    if let Some(Object::Dict(new)) = go(&trailer, 0, map) {
        *doc.trailer_mut() = new;
    }
}

fn push_name(out: &mut String, name: &Name) {
    out.push('/');
    out.push_str(&String::from_utf8_lossy(name.as_bytes()));
    out.push(' ');
}

/// The dictionary's text with references named by `name`, entries sorted, /Length left out for a stream.
pub fn canonical(value: &Object, name: &dyn Fn(u32) -> u32, skip_length: bool) -> String {
    let mut text = String::new();
    write(&mut text, value, name, skip_length, 0);
    text
}

fn write(
    text: &mut String,
    value: &Object,
    name: &dyn Fn(u32) -> u32,
    skip_length: bool,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        text.push('~');
        return;
    }
    match value {
        Object::Ref(r) => {
            text.push('R');
            text.push_str(&name(r.number).to_string());
            text.push(' ');
        }
        Object::Stream(s) => write_dict(text, &s.dict, name, true, depth),
        Object::Dict(d) => write_dict(text, d, name, skip_length, depth),
        Object::Array(items) => {
            text.push('[');
            for item in items {
                write(text, item, name, false, depth + 1);
            }
            text.push(']');
        }
        Object::String(s) => {
            text.push('(');
            for b in &s.bytes {
                text.push_str(&format!("{b:02X}"));
            }
            text.push(')');
        }
        other => {
            let mut bytes = Vec::new();
            other.write_to(&mut bytes);
            text.push_str(&bytes.iter().map(|b| *b as char).collect::<String>());
            text.push(' ');
        }
    }
}

fn write_dict(
    text: &mut String,
    dict: &Dict,
    name: &dyn Fn(u32) -> u32,
    skip_length: bool,
    depth: usize,
) {
    text.push_str("<<");
    let mut keys: Vec<&Name> = dict.live_entries().map(|(k, _)| k).collect();
    keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    for key in keys {
        if skip_length && key.is("Length") {
            continue;
        }
        push_name(text, key);
        if let Some(v) = dict.get_bytes(key.as_bytes()) {
            write(text, v, name, false, depth + 1);
        }
    }
    text.push_str(">>");
}

/// Bytes an object takes in a file, near enough for counting: its text, and a stream's stored data.
pub fn size_of(doc: &mut Document, value: &Object) -> u64 {
    let mut text = String::new();
    match value {
        Object::Stream(s) => write_dict(&mut text, &s.dict, &|n| n, false, 0),
        other => write(&mut text, other, &|n| n, false, 0),
    }
    let mut size = text.chars().count() as u64 + 20;
    if let Object::Stream(s) = value {
        size += doc.raw_data(s).len() as u64 + 18;
    }
    size
}

/// Takes the references to `numbers` out of every dictionary (the entry goes) and array (the item goes) of every object.
pub fn detach(doc: &mut Document, numbers: &std::collections::HashSet<u32>) {
    if numbers.is_empty() {
        return;
    }
    fn go(
        value: &Object,
        depth: usize,
        numbers: &std::collections::HashSet<u32>,
    ) -> Option<Object> {
        if depth > MAX_DEPTH {
            return None;
        }
        let gone = |o: &Object| matches!(o, Object::Ref(r) if numbers.contains(&r.number));
        match value {
            Object::Array(items) => {
                let mut changed = false;
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    if gone(item) {
                        changed = true;
                    } else if let Some(new) = go(item, depth + 1, numbers) {
                        changed = true;
                        out.push(new);
                    } else {
                        out.push(item.clone());
                    }
                }
                changed.then_some(Object::Array(out))
            }
            Object::Dict(d) => detach_dict(d, depth, numbers).map(Object::Dict),
            Object::Stream(s) => detach_dict(&s.dict, depth, numbers).map(|dict| {
                let mut copy = s.clone();
                copy.dict = dict;
                Object::Stream(copy)
            }),
            _ => None,
        }
    }
    fn detach_dict(
        d: &Dict,
        depth: usize,
        numbers: &std::collections::HashSet<u32>,
    ) -> Option<Dict> {
        let mut changed = false;
        let mut copy = Dict::new();
        for (key, value) in d.live_entries() {
            if matches!(value, Object::Ref(r) if numbers.contains(&r.number)) {
                changed = true;
            } else if let Some(new) = go(value, depth + 1, numbers) {
                changed = true;
                copy.add(key.clone(), new);
            } else {
                copy.add(key.clone(), value.clone());
            }
        }
        changed.then_some(copy)
    }
    for (number, value) in objects(doc) {
        if let Some(new) = go(&value, 0, numbers) {
            doc.set(number, new);
        }
    }
}
