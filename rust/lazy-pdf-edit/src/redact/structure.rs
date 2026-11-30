//! The tag tree after a redaction (ISO 32000-1 14.7): an element whose marked content or annotation is gone leaves the
//! tree, and an element that lost some of its content loses the /ActualText, /Alt and /E that may repeat it. The parent
//! and ID trees stop pointing at the elements that left.

use std::collections::{HashMap, HashSet};

use lazy_pdf_syntax::{Dict, Document, Object};

const MAX_DEPTH: usize = 64;
const MAX_ELEMENTS: i64 = 1_000_000;
const ALT_KEYS: [&str; 5] = ["ActualText", "Alt", "E", "T", "AF"];

/// Per page object number: how many items each marked content ID painted and how many of them were removed.
pub type Tagged = HashMap<u32, HashMap<i64, (i64, i64)>>;

struct Context<'a> {
    tagged: &'a Tagged,
    replaced: &'a HashSet<u32>,
    gone: HashSet<u32>,
    budget: i64,
    limited: bool,
}

/// False when the depth or element limit stopped the walk, so some of the tree was not checked.
pub fn prune(doc: &mut Document, tagged: &Tagged, replaced: &HashSet<u32>) -> bool {
    let Some(root_number) = struct_root(doc) else {
        return true;
    };
    let mut cx = Context {
        tagged,
        replaced,
        gone: HashSet::new(),
        budget: MAX_ELEMENTS,
        limited: false,
    };
    visit(doc, root_number, None, &mut cx, 0);
    if cx.gone.is_empty() {
        return !cx.limited;
    }
    let Some(Object::Dict(root)) = doc.get(root_number).as_deref().cloned() else {
        return !cx.limited;
    };
    if let Some(parents) = root.get("ParentTree").cloned() {
        clear_parents(doc, &parents, &cx.gone, 0);
    }
    if let Some(ids) = root.get("IDTree").cloned() {
        clear_ids(doc, &ids, &cx.gone, 0);
    }
    !cx.limited
}

fn struct_root(doc: &mut Document) -> Option<u32> {
    let catalog = doc.catalog()?;
    match catalog.as_dict()?.get("StructTreeRoot") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    }
}

fn is_gone(doc: &mut Document, value: &Object, gone: &HashSet<u32>) -> bool {
    match value {
        Object::Ref(r) => gone.contains(&r.number),
        other => {
            let _ = doc;
            let _ = other;
            false
        }
    }
}

fn clear_parents(doc: &mut Document, node: &Object, gone: &HashSet<u32>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(Object::Dict(d)) = doc
        .resolve(node)
        .map(|v| v.into_shared())
        .as_deref()
        .cloned()
    else {
        return;
    };
    if let Some(Object::Array(nums)) = d
        .get("Nums")
        .and_then(|n| doc.resolve(n))
        .map(|v| v.into_shared())
        .as_deref()
        .cloned()
    {
        // Pairs of a key and either an array of elements or one element.
        for pair in nums.chunks(2) {
            let Some(value) = pair.get(1) else {
                continue;
            };
            match value {
                Object::Ref(r) if gone.contains(&r.number) => {
                    // A single element that left: nothing else names this entry.
                }
                Object::Ref(r) => {
                    if let Some(Object::Array(list)) = doc.get(r.number).as_deref().cloned() {
                        let fixed: Vec<Object> = list
                            .into_iter()
                            .map(|i| {
                                if is_gone(doc, &i, gone) {
                                    Object::Null
                                } else {
                                    i
                                }
                            })
                            .collect();
                        if let Some(slot) = doc.get_mut(r.number) {
                            *slot = Object::Array(fixed);
                        }
                    }
                }
                _ => {}
            }
        }
        // The pairs of this node are written back with the left elements nulled.
        let fixed: Vec<Object> = nums
            .iter()
            .enumerate()
            .map(|(i, v)| {
                if i % 2 == 1 && is_gone(doc, v, gone) {
                    Object::Null
                } else if let Object::Array(list) = v {
                    Object::Array(
                        list.iter()
                            .map(|i| {
                                if is_gone(doc, i, gone) {
                                    Object::Null
                                } else {
                                    i.clone()
                                }
                            })
                            .collect(),
                    )
                } else {
                    v.clone()
                }
            })
            .collect();
        if let Object::Ref(r) = node
            && let Some(Object::Dict(slot)) = doc.get_mut(r.number)
        {
            slot.insert("Nums", Object::Array(fixed));
        }
    }
    if let Some(Object::Array(kids)) = d
        .get("Kids")
        .and_then(|k| doc.resolve(k))
        .map(|v| v.into_shared())
        .as_deref()
        .cloned()
    {
        for kid in kids {
            clear_parents(doc, &kid, gone, depth + 1);
        }
    }
}

fn clear_ids(doc: &mut Document, node: &Object, gone: &HashSet<u32>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(Object::Dict(d)) = doc
        .resolve(node)
        .map(|v| v.into_shared())
        .as_deref()
        .cloned()
    else {
        return;
    };
    if let Some(Object::Array(names)) = d
        .get("Names")
        .and_then(|n| doc.resolve(n))
        .map(|v| v.into_shared())
        .as_deref()
        .cloned()
    {
        let mut kept: Vec<Object> = Vec::new();
        for pair in names.chunks(2) {
            if pair.len() == 2 && !is_gone(doc, &pair[1], gone) {
                kept.extend_from_slice(pair);
            }
        }
        if let Object::Ref(r) = node
            && let Some(Object::Dict(slot)) = doc.get_mut(r.number)
        {
            slot.insert("Names", Object::Array(kept));
        }
    }
    if let Some(Object::Array(kids)) = d
        .get("Kids")
        .and_then(|k| doc.resolve(k))
        .map(|v| v.into_shared())
        .as_deref()
        .cloned()
    {
        for kid in kids {
            clear_ids(doc, &kid, gone, depth + 1);
        }
    }
}

fn strip(doc: &mut Document, number: u32) {
    let mut open = vec![number];
    let mut seen: HashSet<u32> = HashSet::new();
    while let Some(current) = open.pop() {
        if !seen.insert(current) {
            continue;
        }
        let kids: Vec<Object> = match doc.get(current).as_deref() {
            Some(Object::Dict(d)) => match d.get("K") {
                Some(Object::Array(a)) => a.clone(),
                Some(other) => vec![other.clone()],
                None => Vec::new(),
            },
            _ => continue,
        };
        if let Some(Object::Dict(d)) = doc.get_mut(current) {
            for key in ALT_KEYS {
                d.remove(key);
            }
        }
        for kid in kids {
            if let Object::Ref(r) = kid {
                open.push(r.number);
            }
        }
    }
}

// The type is required, but a writer that leaves it out still has a content item when there is no structure type.
fn is_content_item(d: &Dict, type_: &str, key: &str) -> bool {
    matches!(d.get("Type"), Some(Object::Name(n)) if n.is(type_))
        || (!d.contains_key("S") && !d.contains_key("Type") && d.contains_key(key))
}

/// True when the content lost something; it stays in the tree unless every item it painted is gone.
fn content(
    page: Option<u32>,
    mcid: i64,
    cx: &Context,
    kept: &mut Vec<Object>,
    kid: &Object,
) -> bool {
    let Some(p) = page else {
        // With no page to match, the number is taken on every page.
        kept.push(kid.clone());
        return cx
            .tagged
            .values()
            .any(|c| c.get(&mcid).is_some_and(|m| m.1 > 0));
    };
    if let Some(counts) = cx.tagged.get(&p)
        && let Some(&(total, removed)) = counts.get(&mcid)
        && removed > 0
    {
        if removed < total {
            kept.push(kid.clone());
        }
        return true;
    }
    kept.push(kid.clone());
    false
}

/// Whether the element still has content; elements that have none are added to `gone` by their parent. The second
/// result says the element lost something.
fn visit(
    doc: &mut Document,
    number: u32,
    page: Option<u32>,
    cx: &mut Context,
    depth: usize,
) -> (bool, bool) {
    if depth > MAX_DEPTH {
        strip(doc, number);
        cx.limited = true;
        return (true, true);
    }
    cx.budget -= 1;
    if cx.budget < 0 {
        strip(doc, number);
        cx.limited = true;
        return (true, true);
    }
    let Some(Object::Dict(element)) = doc.get(number).as_deref().cloned() else {
        return (true, false);
    };
    let page = match element.get("Pg") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => page,
    };
    let kids: Vec<Object> = match element.get("K") {
        Some(k) => match doc.resolve(k).map(|v| v.into_shared()).as_deref() {
            Some(Object::Array(items)) => items.clone(),
            Some(_) => vec![k.clone()],
            None => vec![k.clone()],
        },
        None => Vec::new(),
    };
    let mut kept: Vec<Object> = Vec::new();
    let mut touched = false;
    for kid in &kids {
        let resolved = doc.resolve(kid).map(|v| v.into_shared());
        match resolved.as_deref() {
            // A kid that is not there, such as one a split left out, took its content with it.
            None => touched = true,
            Some(Object::Number(n)) => {
                touched |= content(page, n.value() as i64, cx, &mut kept, kid);
            }
            Some(Object::Dict(d)) if is_content_item(d, "MCR", "MCID") => {
                let at = match d.get("Pg") {
                    Some(Object::Ref(r)) => Some(r.number),
                    _ => page,
                };
                if d.contains_key("Stm") {
                    let stm = match d
                        .get("Stm")
                        .and_then(|s| doc.resolve(s))
                        .map(|v| v.into_shared())
                        .as_deref()
                    {
                        Some(Object::Stream(s)) => Some(s.number),
                        _ => None,
                    };
                    if stm.is_some_and(|n| cx.replaced.contains(&n)) {
                        touched = true;
                    } else {
                        kept.push(kid.clone());
                    }
                } else {
                    let mcid = doc.integer_of(d, "MCID").unwrap_or(-1);
                    touched |= content(at, mcid, cx, &mut kept, kid);
                }
            }
            Some(Object::Dict(d)) if is_content_item(d, "OBJR", "Obj") => {
                let target = d
                    .get("Obj")
                    .and_then(|o| doc.resolve(o))
                    .map(|v| v.into_shared());
                match target.as_deref() {
                    None => touched = true,
                    Some(Object::Stream(s)) if cx.replaced.contains(&s.number) => touched = true,
                    Some(_) => kept.push(kid.clone()),
                }
            }
            Some(Object::Dict(_)) => {
                if let Object::Ref(r) = kid {
                    let (alive, inner) = visit(doc, r.number, page, cx, depth + 1);
                    touched |= inner;
                    if alive {
                        kept.push(kid.clone());
                    } else {
                        cx.gone.insert(r.number);
                        touched = true;
                    }
                } else {
                    kept.push(kid.clone());
                }
            }
            Some(_) => kept.push(kid.clone()),
        }
    }
    if (kept.len() != kids.len() || touched)
        && let Some(Object::Dict(d)) = doc.get_mut(number)
    {
        if kept.len() != kids.len() {
            if kept.is_empty() {
                d.remove("K");
            } else {
                d.insert("K", Object::Array(kept.clone()));
            }
        }
        if touched {
            for key in ALT_KEYS {
                d.remove(key);
            }
        }
    }
    // The root has no content of its own and stays.
    (!kept.is_empty() || kids.is_empty(), touched)
}
