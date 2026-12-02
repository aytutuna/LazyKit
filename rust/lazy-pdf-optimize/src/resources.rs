//! Drops the resources a page or form lists but its content never names. A resource dictionary shared by several
//! owners keeps what any of them uses; one whose content cannot be read is left whole.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lazy_pdf_fonts::{ContentOperation, parse_content};
use lazy_pdf_syntax::{Dict, Document, Name, Object, Stream};

use crate::budget::Budget;
use crate::edit::name;
use crate::graph::objects;
use crate::locate::{Loc, each_located, page_resources, replace_at, resources_of, table_of};
use crate::walk::is_form;

const CATEGORIES: [&str; 7] = [
    "Font",
    "XObject",
    "ExtGState",
    "ColorSpace",
    "Pattern",
    "Shading",
    "Properties",
];
const MAX_DEPTH: usize = 8;

#[derive(Default)]
struct Usage {
    names: HashMap<&'static str, HashSet<Vec<u8>>>,
    unsafe_: bool,
}

impl Usage {
    fn add(&mut self, category: &'static str, name: &[u8]) {
        self.names
            .entry(category)
            .or_default()
            .insert(name.to_vec());
    }
}

type Owner = (Loc, Dict, HashMap<&'static str, HashSet<Vec<u8>>>, bool);

struct Pruner<'a> {
    doc: &'a mut Document,
    budget: &'a Budget,
    usage: HashMap<Loc, (Dict, Usage)>,
}

pub fn run(doc: &mut Document, budget: &Budget) -> usize {
    let mut pruner = Pruner {
        doc,
        budget,
        usage: HashMap::new(),
    };
    pruner.run()
}

fn first_name(op: &ContentOperation, index: usize) -> Option<Vec<u8>> {
    match op.operands.get(index) {
        Some(Object::Name(n)) => Some(n.0.clone()),
        _ => None,
    }
}

impl Pruner<'_> {
    fn usage_of(&mut self, loc: Loc, dict: Dict) -> &mut Usage {
        &mut self
            .usage
            .entry(loc)
            .or_insert_with(|| (dict, Usage::default()))
            .1
    }

    fn run(&mut self) -> usize {
        let all = objects(self.doc);
        // A Type 3 font's glyphs run in resources the walk below never reaches.
        let mut type3: Vec<(Loc, Dict)> = Vec::new();
        for (number, value) in &all {
            let mut found = Vec::new();
            each_located(*number, value, &mut |d, loc| {
                if d.get("Subtype").is_some() {
                    found.push((loc.clone(), d.clone()));
                }
            });
            type3.extend(found);
        }
        for (loc, dict) in type3 {
            if name(self.doc, &dict, "Subtype").as_deref() != Some("Type3") {
                continue;
            }
            let Some((own, resources)) = resources_of(self.doc, &loc, &dict) else {
                return 0;
            };
            self.usage_of(own, resources).unsafe_ = true;
        }
        let pages = self.doc.pages();
        for page in pages.iter() {
            let number = page.reference.number;
            let Some((loc, resources)) = page_resources(self.doc, number) else {
                continue;
            };
            let page_dict = page.dict(self.doc);
            self.usage_of(loc.clone(), resources.clone());
            let mut usage = std::mem::take(&mut self.usage.get_mut(&loc).unwrap().1);
            self.collect_page(&page_dict, &resources, &mut usage);
            for stream in self.appearances_without_resources(&page_dict) {
                self.collect_stream(&stream, &resources, &mut usage);
            }
            self.usage.get_mut(&loc).unwrap().1 = usage;
        }
        for (number, value) in &all {
            let Object::Stream(stream) = &**value else {
                continue;
            };
            let owner = Loc::object(*number);
            let Some((loc, resources)) = resources_of(self.doc, &owner, &stream.dict) else {
                continue;
            };
            if !is_form(self.doc, stream) {
                continue;
            }
            self.usage_of(loc.clone(), resources.clone());
            let mut usage = std::mem::take(&mut self.usage.get_mut(&loc).unwrap().1);
            self.collect_stream(stream, &resources, &mut usage);
            self.usage.get_mut(&loc).unwrap().1 = usage;
        }
        // Resources nobody here reads (a form's /DR, a field's or annotation's own) may be used by what they say; they and
        // every table they share with another dictionary are left whole.
        for (number, value) in &all {
            let mut holders: Vec<(Loc, Dict)> = Vec::new();
            each_located(*number, value, &mut |d, loc| {
                if d.contains_key("Resources") || d.contains_key("DR") {
                    holders.push((loc.clone(), d.clone()));
                }
            });
            for (loc, dict) in holders {
                for key in ["Resources", "DR"] {
                    if let Some((held, resources)) = table_of(self.doc, &loc, &dict, key)
                        && !self.usage.contains_key(&held)
                    {
                        self.usage_of(held, resources).unsafe_ = true;
                    }
                }
            }
        }
        self.remove()
    }

    // The tables of the resource dictionaries, each with every name any dictionary that holds it uses.
    fn remove(&mut self) -> usize {
        struct Table {
            dict: Dict,
            keep: HashSet<Vec<u8>>,
            unsafe_: bool,
            category: &'static str,
        }
        let mut tables: Vec<(Loc, Table)> = Vec::new();
        let mut index: HashMap<Loc, usize> = HashMap::new();
        let owners: Vec<Owner> = self
            .usage
            .iter()
            .map(|(loc, (dict, usage))| {
                (
                    loc.clone(),
                    dict.clone(),
                    usage.names.clone(),
                    usage.unsafe_,
                )
            })
            .collect();
        for (loc, dict, names, unsafe_) in owners {
            for category in CATEGORIES {
                let Some((table_loc, table)) = table_of(self.doc, &loc, &dict, category) else {
                    continue;
                };
                let at = *index.entry(table_loc.clone()).or_insert_with(|| {
                    tables.push((
                        table_loc,
                        Table {
                            dict: table,
                            keep: HashSet::new(),
                            unsafe_: false,
                            category,
                        },
                    ));
                    tables.len() - 1
                });
                let entry = &mut tables[at].1;
                entry.unsafe_ |= unsafe_;
                if let Some(used) = names.get(category) {
                    entry.keep.extend(used.iter().cloned());
                }
            }
        }
        let mut removed = 0;
        for (loc, table) in tables {
            if table.unsafe_ {
                continue;
            }
            let drop: Vec<&Name> = table
                .dict
                .live_entries()
                .map(|(k, _)| k)
                .filter(|k| {
                    !table.keep.contains(k.as_bytes())
                        && !(table.category == "ColorSpace" && k.as_bytes().starts_with(b"Default"))
                })
                .collect();
            if drop.is_empty() {
                continue;
            }
            removed += drop.len();
            let gone: HashSet<Vec<u8>> = drop.iter().map(|k| k.0.clone()).collect();
            replace_at(self.doc, &loc, |d| {
                let mut copy = Dict::new();
                for (k, v) in d.live_entries() {
                    if !gone.contains(k.as_bytes()) {
                        copy.add(k.clone(), v.clone());
                    }
                }
                copy
            });
        }
        removed
    }

    fn collect_stream(&mut self, stream: &Stream, resources: &Dict, usage: &mut Usage) {
        match self.budget.data(self.doc, stream) {
            Some(data) => self.collect(&data, resources, usage, 0, &mut HashSet::new()),
            None => usage.unsafe_ = true,
        }
    }

    // An operator may sit in a later stream than its operands (7.8.2), so the streams are read as one.
    fn collect_page(&mut self, page: &Dict, resources: &Dict, usage: &mut Usage) {
        let contents = self.doc.lookup(page, "Contents").map(|v| v.into_shared());
        let list: Vec<Object> = match contents.as_deref() {
            Some(Object::Array(items)) => items.clone(),
            Some(other) => vec![other.clone()],
            None => vec![],
        };
        let mut joined = Vec::new();
        for item in &list {
            let Some(part) = self.doc.resolve(item).map(|v| v.into_shared()) else {
                continue;
            };
            let Object::Stream(part) = &*part else {
                continue;
            };
            match self.budget.data(self.doc, part) {
                Some(data) => {
                    joined.extend_from_slice(&data);
                    joined.push(b'\n');
                }
                None => {
                    usage.unsafe_ = true;
                    return;
                }
            }
        }
        self.collect(&joined, resources, usage, 0, &mut HashSet::new());
    }

    // Appearance streams written without /Resources borrow the page's.
    fn appearances_without_resources(&mut self, page: &Dict) -> Vec<Stream> {
        let mut found = Vec::new();
        let Some(annots) = self.doc.lookup(page, "Annots").map(|v| v.into_shared()) else {
            return found;
        };
        let Object::Array(items) = &*annots else {
            return found;
        };
        for item in items {
            let Some(annotation) = self.doc.resolve(item).map(|v| v.into_shared()) else {
                continue;
            };
            let Object::Dict(annotation) = &*annotation else {
                continue;
            };
            let Some(ap) = self.doc.dict_of(annotation, "AP") else {
                continue;
            };
            for (_, state) in ap.live_entries() {
                let Some(resolved) = self.doc.resolve(state).map(|v| v.into_shared()) else {
                    continue;
                };
                let candidates: Vec<Arc<Object>> = match &*resolved {
                    Object::Dict(states) => states
                        .live_entries()
                        .filter_map(|(_, v)| self.doc.resolve(v).map(|v| v.into_shared()))
                        .collect(),
                    _ => vec![resolved.clone()],
                };
                for candidate in candidates {
                    if let Object::Stream(s) = &*candidate
                        && self.doc.dict_of(&s.dict, "Resources").is_none()
                    {
                        found.push(s.clone());
                    }
                }
            }
        }
        found
    }

    fn collect(
        &mut self,
        content: &[u8],
        resources: &Dict,
        usage: &mut Usage,
        depth: usize,
        seen: &mut HashSet<u32>,
    ) {
        for op in parse_content(content) {
            match op.operator.as_str() {
                "Do" => {
                    let Some(xobject) = first_name(&op, 0) else {
                        continue;
                    };
                    usage.add("XObject", &xobject);
                    // A form with no resources of its own runs in its caller's.
                    let Some(table) = self.doc.dict_of(resources, "XObject") else {
                        continue;
                    };
                    let Some(entry) = table.get_bytes(&xobject) else {
                        continue;
                    };
                    let Some(form) = self.doc.resolve(entry).map(|v| v.into_shared()) else {
                        continue;
                    };
                    let Object::Stream(form) = &*form else {
                        continue;
                    };
                    if name(self.doc, &form.dict, "Subtype").as_deref() == Some("Form")
                        && self.doc.dict_of(&form.dict, "Resources").is_none()
                        && seen.insert(form.number)
                    {
                        if depth >= MAX_DEPTH {
                            usage.unsafe_ = true;
                            continue;
                        }
                        match self.budget.data(self.doc, form) {
                            Some(data) => self.collect(&data, resources, usage, depth + 1, seen),
                            None => usage.unsafe_ = true,
                        }
                    }
                }
                "Tf" => {
                    if let Some(n) = first_name(&op, 0) {
                        usage.add("Font", &n);
                    }
                }
                "gs" => {
                    if let Some(n) = first_name(&op, 0) {
                        usage.add("ExtGState", &n);
                    }
                }
                "cs" | "CS" => {
                    if let Some(n) = first_name(&op, 0) {
                        usage.add("ColorSpace", &n);
                    }
                }
                "sc" | "scn" | "SC" | "SCN" => {
                    if let Some(Object::Name(n)) = op.operands.last() {
                        usage.add("Pattern", n.as_bytes());
                    }
                }
                "sh" => {
                    if let Some(n) = first_name(&op, 0) {
                        usage.add("Shading", &n);
                    }
                }
                "BDC" | "DP" => {
                    if op.operands.len() >= 2
                        && let Some(Object::Name(n)) = op.operands.last()
                    {
                        usage.add("Properties", n.as_bytes());
                    }
                }
                "BI" => {
                    if let Some(image) = &op.image {
                        let mut space = image
                            .dictionary
                            .get("CS")
                            .or_else(|| image.dictionary.get("ColorSpace"));
                        // An indexed inline image names its base space in the array (8.9.7).
                        if let Some(Object::Array(items)) = space
                            && items.len() > 1
                        {
                            space = Some(&items[1]);
                        }
                        if let Some(Object::Name(n)) = space {
                            usage.add("ColorSpace", n.as_bytes());
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
