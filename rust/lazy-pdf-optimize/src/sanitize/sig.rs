//! A rewrite breaks every signature (the byte ranges no longer match), and what stays behind still names the signer: the
//! CMS blob with the certificate chain, the reason and place, the appearance, the validation data of /DSS and the
//! permissions of /Perms.

use std::collections::HashSet;

use lazy_pdf_syntax::{Dict, Document, Object};

use crate::edit::name;
use crate::graph::objects;
use crate::locate::{Loc, Node, catalog, each_located};

const MAX_DEPTH: usize = 16;

/// Takes signature values, their appearances, /DSS, /Perms and /SigFlags out of the file; returns how many signatures
/// there were.
pub fn strip(doc: &mut Document) -> usize {
    let mut fields: Vec<(Loc, Dict)> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, loc| {
            if d.contains_key("V") {
                fields.push((loc.clone(), d.clone()));
            }
        });
    }
    let mut count = 0;
    for (loc, dict) in fields {
        if !is_signature(doc, &dict) {
            continue;
        }
        let node = Node { loc, dict };
        node.edit(doc, |d| {
            d.remove("V");
        });
        clear_appearances(doc, &node);
        count += 1;
    }
    let mut left = false;
    if let Some(root) = catalog(doc) {
        left = root.dict.contains_key("Perms") || root.dict.contains_key("DSS");
        if let Some(form) = root.child(doc, "AcroForm") {
            left |= form.dict.contains_key("SigFlags");
            form.edit(doc, |d| {
                d.remove("SigFlags");
            });
        }
        if let Some(root) = catalog(doc) {
            root.edit(doc, |d| {
                d.remove("Perms");
                d.remove("DSS");
            });
        }
    }
    if count == 0 && left { 1 } else { count }
}

// The kids of a field, however deep, are its widgets and sub-fields; none of them has a value of its own to be known by.
fn clear_appearances(doc: &mut Document, field: &Node) {
    let mut seen: HashSet<Loc> = HashSet::from([field.loc.clone()]);
    let mut pending = vec![Node {
        loc: field.loc.clone(),
        dict: field.dict.clone(),
    }];
    while let Some(node) = pending.pop() {
        let Some(current) = crate::locate::dict_at(doc, &node.loc) else {
            continue;
        };
        if current.contains_key("AP") {
            node.edit(doc, |d| {
                d.remove("AP");
            });
        }
        let Some(Object::Array(kids)) = doc
            .lookup(&current, "Kids")
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            continue;
        };
        let holder = match current.get("Kids") {
            Some(Object::Ref(r)) => Loc::object(r.number),
            _ => node.loc.key("Kids"),
        };
        for (i, kid) in kids.iter().enumerate() {
            let found = match kid {
                Object::Ref(_) => doc.resolve(kid).and_then(|v| match &*v {
                    Object::Dict(d) => Some(d.clone()),
                    _ => None,
                }),
                Object::Dict(d) => Some(d.clone()),
                _ => None,
            };
            let loc = match kid {
                Object::Ref(r) => Loc::object(r.number),
                _ => holder.index(i),
            };
            if let Some(dict) = found
                && seen.insert(loc.clone())
            {
                pending.push(Node { loc, dict });
            }
        }
    }
}

// /Type of the value is optional (12.8.1), so a signature field is also known by its inherited /FT.
fn is_signature(doc: &mut Document, field: &Dict) -> bool {
    let Some(value) = doc.dict_of(field, "V") else {
        return false;
    };
    if matches!(
        name(doc, &value, "Type").as_deref(),
        Some("Sig" | "DocTimeStamp")
    ) || value.contains_key("ByteRange")
    {
        return true;
    }
    let mut node = Some(field.clone());
    for _ in 0..MAX_DEPTH {
        let Some(current) = node else { break };
        if let Some(kind) = name(doc, &current, "FT") {
            return kind == "Sig";
        }
        node = doc.dict_of(&current, "Parent");
    }
    false
}
