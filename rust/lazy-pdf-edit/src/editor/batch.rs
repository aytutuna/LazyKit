//! The changes of one edit, gathered and then written to the document together: cuts in the page's content stream, new
//! resources, content added at the end of the page. Content streams of the page are rewritten one by one, so a stream the
//! edit does not touch stays the object it was. Text inside a form XObject is not edited here.

use std::collections::{BTreeMap, HashSet};

use lazy_pdf_annots::util;
use lazy_pdf_fonts::{ContentOperation, ContentWriter};
use lazy_pdf_syntax::{Dict, Document, Object, Page, Stream};

use super::model::PageUnit;
use super::patch::{ShowPatch, Splice, apply as apply_splices};
use crate::resources;

/// A change that cannot be made as asked, found before anything was written.
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict(pub String);

impl Conflict {
    pub fn new(message: &str) -> Conflict {
        Conflict(message.to_string())
    }
}

struct Resource {
    category: String,
    name: String,
    value: Object,
}

struct Part {
    item: usize,
    stream: Stream,
    start: usize,
    end: usize,
}

pub struct EditBatch {
    first_object: u32,
    patches: BTreeMap<usize, ShowPatch>,
    splices: Vec<Splice>,
    resources: Vec<Resource>,
    appended: Vec<Vec<u8>>,
    names: Option<HashSet<String>>,
}

impl EditBatch {
    pub fn new(doc: &Document) -> EditBatch {
        EditBatch {
            first_object: doc.next_object_number(),
            patches: BTreeMap::new(),
            splices: Vec::new(),
            resources: Vec::new(),
            appended: Vec::new(),
            names: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.patches.is_empty() && self.splices.is_empty() && self.appended.is_empty()
    }

    /// Takes back everything the batch added to the document, for an edit that is given up.
    pub fn discard(&self, doc: &mut Document) {
        delete_objects(doc, self.first_object);
    }

    /// Whether a resource called `name` is still waiting to be written.
    pub fn has_resource(&self, name: &str) -> bool {
        self.resources.iter().any(|r| r.name == name)
    }

    /// The patch for the text-showing operation `op`.
    pub fn patch(&mut self, unit: &PageUnit, op: usize) -> &mut ShowPatch {
        self.patches
            .entry(op)
            .or_insert_with(|| ShowPatch::new(unit.ops[op].clone()))
    }

    pub fn replace(&mut self, start: usize, end: usize, bytes: Vec<u8>) {
        self.splices.push(Splice { start, end, bytes });
    }

    /// Replaces the operation `op` with `text`.
    pub fn replace_operation(&mut self, unit: &PageUnit, op: usize, text: &[u8]) {
        let o: &ContentOperation = &unit.ops[op];
        self.replace(o.start, o.end, text.to_vec());
    }

    /// Registers a resource under a name not used anywhere on the page and returns it.
    pub fn add_resource(
        &mut self,
        doc: &mut Document,
        page: &Page,
        category: &str,
        value: Object,
    ) -> String {
        let name = self.new_name(doc, page);
        self.resources.push(Resource {
            category: category.into(),
            name: name.clone(),
            value,
        });
        name
    }

    pub fn append(&mut self, content: Vec<u8>, resources: Vec<(&str, String, Object)>) {
        self.appended.push(content);
        for (category, name, value) in resources {
            self.resources.push(Resource {
                category: category.into(),
                name,
                value,
            });
        }
    }

    /// A name for a resource of appended content, free on the page.
    pub fn new_name(&mut self, doc: &mut Document, page: &Page) -> String {
        if self.names.is_none() {
            let mut names = HashSet::new();
            if let Some(res) = page.resources(doc) {
                for (_, value) in res.entries() {
                    if let Some(category) = util::resolve_dict(doc, value) {
                        names.extend(category.entries().iter().map(|(k, _)| k.text()));
                    }
                }
            }
            self.names = Some(names);
        }
        let names = self.names.as_mut().expect("names are set above");
        let mut n = 1;
        loop {
            let name = format!("LzE{n}");
            if names.insert(name.clone()) {
                return name;
            }
            n += 1;
        }
    }

    // Sorted and checked for overlap: two changes may not touch the same operators.
    fn compile(&self) -> Result<Vec<Splice>, Conflict> {
        let mut all: Vec<Splice> = self.splices.clone();
        all.extend(self.patches.values().map(ShowPatch::compile));
        let mut indexed: Vec<(usize, Splice)> = all.into_iter().enumerate().collect();
        indexed.sort_by_key(|(i, s)| (s.start, s.end, *i));
        let sorted: Vec<Splice> = indexed.into_iter().map(|(_, s)| s).collect();
        for pair in sorted.windows(2) {
            if pair[0].end > pair[1].start {
                return Err(Conflict::new("Two changes touch the same operators."));
            }
        }
        Ok(sorted)
    }

    /// Writes the changes to the document. Conflicts are found first and thrown before any object is touched.
    pub fn apply(
        &mut self,
        doc: &mut Document,
        page: &Page,
        unit: &PageUnit,
    ) -> Result<(), Conflict> {
        // A string or operation the page never finishes would swallow what is added after it, so it is cut off.
        if !self.appended.is_empty()
            && let Some(from) = crate::resources::unfinished_tail(&unit.data)
        {
            self.replace(from, unit.data.len(), Vec::new());
        }
        let splices = self.compile()?;
        let parts = read_parts(doc, page);
        let groups = plan_groups(&parts, &splices, unit.data.len())?;
        let items = content_items(doc, page);

        let mut replaced: BTreeMap<usize, (usize, Object)> = BTreeMap::new();
        for (lo, hi) in &groups {
            let (from, to) = (parts[*lo].start, parts[*hi].end);
            let inside: Vec<Splice> = splices
                .iter()
                .filter(|s| s.start >= from && s.end <= to)
                .map(|s| Splice {
                    start: s.start - from,
                    end: s.end - from,
                    bytes: s.bytes.clone(),
                })
                .collect();
            let bytes = apply_splices(&unit.data[from..to], &inside);
            let stream = new_stream(Some(&parts[*lo].stream.dict), &bytes);
            let reference = doc
                .add(Object::Stream(stream))
                .map_err(|_| Conflict::new("The file has no object numbers left."))?;
            replaced.insert(parts[*lo].item, (parts[*hi].item, Object::Ref(reference)));
        }

        let mut list: Vec<Object> = Vec::new();
        let mut i = 0;
        while i < items.len() {
            if let Some((hi, reference)) = replaced.get(&i) {
                list.push(reference.clone());
                i = *hi + 1;
            } else {
                list.push(items[i].clone());
                i += 1;
            }
        }
        let wraps = unit.wraps();
        if !self.appended.is_empty() {
            let mut all = self.prefix(doc, page, unit);
            for bytes in &self.appended {
                all.extend_from_slice(bytes);
            }
            let reference = doc
                .add(Object::Stream(new_stream(None, &all)))
                .map_err(|_| Conflict::new("The file has no object numbers left."))?;
            list.push(Object::Ref(reference));
            if wraps {
                let open = doc
                    .add(Object::Stream(new_stream(None, b"q\n")))
                    .map_err(|_| Conflict::new("The file has no object numbers left."))?;
                list.insert(0, Object::Ref(open));
            }
        }
        if !list.is_empty() {
            let value = if list.len() == 1 && items.len() <= 1 {
                list.remove(0)
            } else {
                Object::Array(list)
            };
            util::edit(doc, page.reference.number, |p| p.insert("Contents", value));
        }
        if !self.resources.is_empty() {
            let entries = std::mem::take(&mut self.resources);
            resources::edit(doc, page, |doc, res| {
                for entry in entries {
                    resources::register(doc, res, &entry.category, &entry.name, entry.value);
                }
            });
        }
        Ok(())
    }

    // A page that leaves state at its top level (a text mode, a clip, a dash) runs inside a q of its own, written first
    // and closed here, so none of it reaches the added content (8.4.2). A stray Q would pop that q and change the page
    // itself, and a page that leaves nothing needs none.
    fn prefix(&mut self, doc: &mut Document, page: &Page, unit: &PageUnit) -> Vec<u8> {
        let states = &unit.states;
        let wraps = unit.wraps();
        let mut w = ContentWriter::new();
        if states.end.in_text {
            w.op("ET", &[]);
        }
        for _ in (if wraps { 0 } else { 1 })..=states.end.depth {
            w.restore();
        }
        if !wraps
            && states.base_ctm != lazy_pdf_fonts::Matrix::IDENTITY
            && let Some(inverse) = states.base_ctm.invert()
        {
            w.concat([
                inverse.a, inverse.b, inverse.c, inverse.d, inverse.e, inverse.f,
            ]);
        }
        if states.stray && states.sets_top_level {
            self.reset(doc, page, &mut w, states.end.has_gs);
        }
        w.into_bytes()
    }

    // With a stray Q there is no q of ours to close, so the state the page left is put back to its initial values
    // (tables 52, 53 and 57). A clip it left cannot be undone.
    fn reset(&mut self, doc: &mut Document, page: &Page, w: &mut ContentWriter, has_gs: bool) {
        w.text_render_mode(0).char_spacing(0.0).word_spacing(0.0);
        w.numbers("Tz", &[100.0])
            .numbers("Ts", &[0.0])
            .raw(b"[] 0 d");
        w.line_width(1.0).numbers("J", &[0.0]).numbers("j", &[0.0]);
        w.numbers("M", &[10.0]);
        if !has_gs {
            return;
        }
        let mut initial = Dict::new();
        initial.insert("Type", Object::name("ExtGState"));
        initial.insert("CA", Object::int(1));
        initial.insert("ca", Object::int(1));
        initial.insert("BM", Object::name("Normal"));
        initial.insert("SMask", Object::name("None"));
        let name = self.new_name(doc, page);
        self.resources.push(Resource {
            category: "ExtGState".into(),
            name: name.clone(),
            value: Object::Dict(initial),
        });
        w.graphics_state(&name);
    }
}

fn delete_objects(doc: &mut Document, from: u32) {
    for number in from..doc.next_object_number() {
        doc.delete(number);
    }
}

fn new_stream(like: Option<&Dict>, decoded: &[u8]) -> Stream {
    let mut dict = like.cloned().unwrap_or_default();
    for key in ["Length", "DecodeParms", "DP", "F"] {
        dict.remove(key);
    }
    dict.insert("Filter", Object::name("FlateDecode"));
    Stream::in_memory(dict, miniz_oxide::deflate::compress_to_vec_zlib(decoded, 6))
}

fn content_items(doc: &mut Document, page: &Page) -> Vec<Object> {
    let Some(value) = page.dict(doc).get("Contents").cloned() else {
        return Vec::new();
    };
    match doc.resolve(&value).map(|v| v.into_shared()).as_deref() {
        Some(Object::Array(items)) => items.clone(),
        Some(Object::Stream(_)) => vec![value],
        _ => Vec::new(),
    }
}

// The streams as `Page::contents` joins them: decoded, a newline between, unreadable ones left out.
fn read_parts(doc: &mut Document, page: &Page) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let items = content_items(doc, page);
    let mut at = 0usize;
    for (i, item) in items.iter().enumerate() {
        let Some(shared) = doc.resolve(item).map(|v| v.into_shared()) else {
            continue;
        };
        let Object::Stream(stream) = &*shared else {
            continue;
        };
        let Ok(data) = doc.stream_data(stream) else {
            continue;
        };
        if !parts.is_empty() {
            at += 1;
        }
        parts.push(Part {
            item: i,
            stream: stream.clone(),
            start: at,
            end: at + data.len(),
        });
        at += data.len();
    }
    parts
}

fn part_at(parts: &[Part], position: usize) -> Option<usize> {
    parts
        .iter()
        .position(|p| position >= p.start && position <= p.end)
}

// Groups of neighbouring parts, merged when a change spans the break between them.
fn plan_groups(
    parts: &[Part],
    splices: &[Splice],
    length: usize,
) -> Result<Vec<(usize, usize)>, Conflict> {
    let outside = || Conflict::new("A change lies outside the page content.");
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for s in splices {
        let a = part_at(parts, s.start).ok_or_else(outside)?;
        let b = part_at(parts, s.end).ok_or_else(outside)?;
        let mut merged = (a, b);
        groups.retain(|g| {
            let touches = g.0 <= merged.1 && merged.0 <= g.1;
            if touches {
                merged = (merged.0.min(g.0), merged.1.max(g.1));
            }
            !touches
        });
        groups.push(merged);
    }
    for (lo, hi) in &groups {
        if parts[*hi].end > length || parts[*lo].start > parts[*hi].end {
            return Err(outside());
        }
    }
    Ok(groups)
}
