//! Gives every object of a file to the kind of content it serves. An object met from several places belongs to the
//! first of the seeds below that reaches it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lazy_pdf_syntax::{Dict, Document, Object};

use crate::graph::size_of;
use crate::types::{SpaceAudit, SpaceKind};

const BACK_LINKS: [&str; 3] = ["Parent", "P", "Pg"];

struct Audit<'a> {
    doc: &'a mut Document,
    assigned: HashMap<u32, SpaceKind>,
    bytes: BTreeMap<SpaceKind, u64>,
}

pub fn run(doc: &mut Document) -> SpaceAudit {
    let mut audit = Audit {
        doc,
        assigned: HashMap::new(),
        bytes: SpaceKind::ALL.iter().map(|k| (*k, 0)).collect(),
    };
    let catalog = audit.doc.catalog();
    let catalog: Dict = catalog
        .as_deref()
        .and_then(Object::as_dict)
        .cloned()
        .unwrap_or_default();
    if let Some(info) = audit.doc.trailer().get("Info").cloned() {
        audit.walk(&info, SpaceKind::Metadata, None);
    }
    if let Some(meta) = catalog.get("Metadata") {
        audit.walk(meta, SpaceKind::Metadata, None);
    }
    let names = audit.doc.dict_of(&catalog, "Names");
    if let Some(files) = names.as_ref().and_then(|n| n.get("EmbeddedFiles")) {
        audit.walk(files, SpaceKind::Attachments, None);
    }
    if let Some(af) = catalog.get("AF") {
        audit.walk(af, SpaceKind::Attachments, None);
    }
    if let Some(form) = catalog.get("AcroForm") {
        audit.walk(form, SpaceKind::Forms, None);
    }
    if let Some(pages) = catalog.get("Pages") {
        audit.walk(pages, SpaceKind::Content, Some("Annots"));
    }
    for page in audit.doc.pages().iter() {
        let dict = page.dict(audit.doc);
        if let Some(annots) = dict.get("Annots") {
            audit.walk(annots, SpaceKind::Annotations, None);
        }
    }
    if let Some(root) = audit.doc.trailer().get("Root").cloned() {
        audit.walk(&root, SpaceKind::Structure, None);
    }
    for number in audit.doc.object_numbers() {
        if audit.assigned.contains_key(&number) {
            continue;
        }
        if let Some(value) = audit.doc.get(number) {
            let size = size_of(audit.doc, &value);
            *audit.bytes.entry(SpaceKind::Unreferenced).or_default() += size;
        }
    }
    let accounted: u64 = audit.bytes.values().sum();
    let length = audit.doc.length() as u64;
    audit
        .bytes
        .insert(SpaceKind::Overhead, length.saturating_sub(accounted));
    SpaceAudit {
        file_size: length,
        bytes: audit.bytes,
    }
}

impl Audit<'_> {
    fn walk(&mut self, start: &Object, kind: SpaceKind, skip: Option<&str>) {
        let mut stack: Vec<(Arc<Object>, SpaceKind, usize)> =
            vec![(Arc::new(start.clone()), kind, 0)];
        while let Some((value, mut current, depth)) = stack.pop() {
            if depth > 200 {
                continue;
            }
            if let Object::Ref(reference) = &*value {
                if self.assigned.contains_key(&reference.number) {
                    continue;
                }
                let Some(target) = self.doc.get(reference.number) else {
                    continue;
                };
                current = self.override_kind(&target, current);
                self.assigned.insert(reference.number, current);
                let size = size_of(self.doc, &target);
                *self.bytes.entry(current).or_default() += size;
                stack.push((target, current, depth + 1));
                continue;
            }
            if let Object::Dict(direct) = &*value
                && depth > 0
                && direct.contains_key("EF")
            {
                current = SpaceKind::Attachments;
            }
            let inner = match &*value {
                Object::Stream(s) => Some(&s.dict),
                Object::Dict(d) => Some(d),
                _ => None,
            };
            if let Some(dict) = inner {
                for (key, item) in dict.entries() {
                    if BACK_LINKS.iter().any(|b| key.is(b)) || skip.is_some_and(|s| key.is(s)) {
                        continue;
                    }
                    stack.push((Arc::new(item.clone()), current, depth + 1));
                }
            } else if let Object::Array(items) = &*value {
                for item in items {
                    stack.push((Arc::new(item.clone()), current, depth + 1));
                }
            }
        }
    }

    fn override_kind(&mut self, target: &Object, kind: SpaceKind) -> SpaceKind {
        let dict = match target {
            Object::Dict(d) => d,
            Object::Stream(s) => &s.dict,
            _ => return kind,
        };
        if matches!(target, Object::Stream(_))
            && self.doc.name_of(dict, "Subtype").as_deref() == Some(b"Image")
        {
            return SpaceKind::Images;
        }
        if matches!(
            self.doc.name_of(dict, "Type").as_deref(),
            Some(b"Font" | b"FontDescriptor")
        ) {
            return SpaceKind::Fonts;
        }
        if dict.contains_key("EF") {
            return SpaceKind::Attachments;
        }
        kind
    }
}
