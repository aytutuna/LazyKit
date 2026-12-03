//! Linearized output (ISO 32000-1 Annex F). In file order: header, the linearization dictionary, the first-page
//! cross-reference section, the catalog, the hint stream, the first page's objects, the other pages one after the
//! other, shared objects, everything else, and the main cross-reference section. Objects are numbered in file order,
//! the main section's first, so that each section is one run of numbers.
//!
//! An object only one page reaches goes in that page's section; one that several pages reach goes in the shared
//! section, or in the first page's when page one is among them. Page objects end a walk, so a link to another page
//! does not pull it in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::document::Document;
use crate::error::{Problem, ReadError};
use crate::object::{Dict, Name, Number, Object, Ref, Stream};
use crate::save::{SaveOptions, drop_crypt_filters, first_id_for, raised};
use crate::writer::{ObjectWriter, digest16, id_pair};

/// The fields written last (lengths, offsets) take this many characters whatever their value, so that sizes are
/// known before the numbers are.
const FIELD_WIDTH: usize = 10;

/// The file is built in one array, and the hint stream and cross-reference sections come on top of the objects.
const MAX_SIZE: usize = i32::MAX as usize - (64 << 20);

/// The cap on object visits over all walks. A page's walk sees everything it uses, shared or not, so the total is about
/// the size of the hint tables.
const MAX_VISITS: u64 = 100_000_000;
const MAX_DEPTH: usize = 256;

/// Page tree attributes a page takes from its ancestors (7.7.3.4). Hint tables describe a page by the objects it
/// reaches, so they have to be on the page itself.
const INHERITED: [&str; 4] = ["Resources", "MediaBox", "CropBox", "Rotate"];

const OPEN_KEYS: [&str; 5] = [
    "ViewerPreferences",
    "PageMode",
    "Threads",
    "OpenAction",
    "AcroForm",
];

/// Where in a page its first reference to a shared object lies is not tracked: every fraction is 0 of 4.
const FRACTION_DENOMINATOR: i64 = 4;

fn too_large() -> ReadError {
    ReadError::new(Problem::Unsupported, "The file is too large to linearize.")
}

impl Document {
    /// A new file of the objects reachable from the trailer, laid out for page-at-a-time viewing (ISO 32000-1 Annex
    /// F): the first page's objects up front with their own cross-reference section, the hint tables that locate every
    /// other page, then the rest. Numbered afresh, no history, signatures do not survive. `options` is read as by
    /// [`Document::save_rewrite`] for its handler and id; object streams are never used, since the cross-reference
    /// sections of a linearized file are tables. A change to the result by [`Document::save_incremental`] leaves a
    /// valid file that is no longer linearized.
    pub fn save_linearized(&mut self, options: &SaveOptions) -> Result<Vec<u8>, ReadError> {
        self.require_encryption_rights(options)?;
        let mut linearizer = Linearizer {
            doc: self,
            options,
            items: Vec::new(),
            old_numbers: Vec::new(),
            children: Vec::new(),
            index: HashMap::new(),
            page_numbers: HashSet::new(),
            made: HashMap::new(),
            promoted: HashMap::new(),
            stack: Vec::new(),
            followed: 0,
            next_made: 0,
            visits: 0,
            page_item: Vec::new(),
            root: 0,
            info: None,
            encrypt: None,
            part4: Vec::new(),
            outlines: Vec::new(),
            part8: Vec::new(),
            part9: Vec::new(),
            page_objects: Vec::new(),
            page_shared: Vec::new(),
            blob: Vec::new(),
            start: Vec::new(),
            length: Vec::new(),
            number: Vec::new(),
            lin_number: 0,
            hint_number: 0,
            size: 0,
            id: Object::Null,
        };
        linearizer.run()
    }
}

struct Linearizer<'a> {
    doc: &'a mut Document,
    options: &'a SaveOptions,

    items: Vec<Arc<Object>>,
    /// The number each item had in the file; -1 for a direct object.
    old_numbers: Vec<i64>,
    children: Vec<Vec<usize>>,
    index: HashMap<u32, usize>,
    page_numbers: HashSet<u32>,
    /// Objects the layout changes: pages with what they inherit, nodes without it, a flattened tree.
    made: HashMap<u32, Arc<Object>>,
    /// A resource dictionary a node holds directly, by node and key, as the object the pages inheriting it share.
    promoted: HashMap<(u32, Vec<u8>), Object>,
    stack: Vec<usize>,
    followed: usize,
    next_made: u32,
    visits: u64,

    page_item: Vec<usize>,
    root: usize,
    info: Option<usize>,
    encrypt: Option<usize>,
    part4: Vec<usize>,
    outlines: Vec<usize>,
    part8: Vec<usize>,
    part9: Vec<usize>,
    /// The objects each page's section holds, in order; the first page's is the first-page section.
    page_objects: Vec<Vec<usize>>,
    page_shared: Vec<Vec<u32>>,

    blob: Vec<u8>,
    start: Vec<usize>,
    length: Vec<usize>,
    number: Vec<u32>,
    lin_number: u32,
    hint_number: u32,
    size: u32,
    id: Object,
}

impl Linearizer<'_> {
    fn run(&mut self) -> Result<Vec<u8>, ReadError> {
        self.collect()?;
        self.classify()?;
        self.assign_numbers();
        self.serialize()?;
        self.assemble()
    }

    fn part6(&self) -> &[usize] {
        &self.page_objects[0]
    }

    fn assign_numbers(&mut self) {
        self.number = vec![0; self.items.len()];
        let mut next = 1u32;
        for p in 1..self.page_objects.len() {
            for &o in &self.page_objects[p] {
                self.number[o] = next;
                next += 1;
            }
        }
        for &o in self.part8.iter().chain(&self.part9) {
            self.number[o] = next;
            next += 1;
        }
        self.lin_number = next;
        next += 1;
        for &o in &self.part4 {
            self.number[o] = next;
            next += 1;
        }
        self.hint_number = next;
        next += 1;
        for &o in &self.page_objects[0] {
            self.number[o] = next;
            next += 1;
        }
        self.size = next;
    }

    // The object graph

    fn load(&mut self, number: u32) -> Option<Arc<Object>> {
        match self.made.get(&number) {
            Some(made) => Some(made.clone()),
            None => self.doc.get(number),
        }
    }

    fn collect(&mut self) -> Result<(), ReadError> {
        self.next_made = self.doc.next_object_number();
        let mut pages: Vec<Ref> = Vec::new();
        let mut distinct = Vec::new();
        for page in self.doc.pages().iter() {
            if !self.page_numbers.insert(page.reference.number) {
                continue;
            }
            pages.push(page.reference);
            distinct.push(page.clone());
        }
        for page in &distinct {
            self.push_down(page);
        }
        if pages.is_empty() {
            return Err(ReadError::damaged("The document has no pages."));
        }
        if !self.tree_is_clean(&pages) {
            self.flatten(&distinct);
        }

        let root_entry = self.doc.trailer().get("Root").cloned();
        let root = self.intern(root_entry.as_ref());
        match root {
            Some(root) if matches!(&*self.items[root], Object::Dict(_)) => self.root = root,
            _ => return Err(ReadError::damaged("The catalog is missing.")),
        }
        if self.doc.info().is_some() {
            let info_entry = self.doc.trailer().get("Info").cloned();
            self.info = self.intern(info_entry.as_ref());
        }
        self.follow();
        let mut page_item = Vec::new();
        for page in &pages {
            if let Some(item) = self.intern(Some(&Object::Ref(*page))) {
                page_item.push(item);
            }
        }
        if page_item.is_empty() {
            return Err(ReadError::damaged("No page of the document has an object."));
        }
        self.page_item = page_item;
        self.follow();
        if let Some(security) = &self.options.security {
            self.encrypt = Some(self.items.len());
            self.items
                .push(Arc::new(Object::Dict(security.dictionary().clone())));
            self.old_numbers.push(-1);
            self.children.push(Vec::new());
        }
        Ok(())
    }

    /// The index of the object `entry` names or is; none for nothing there.
    fn intern(&mut self, entry: Option<&Object>) -> Option<usize> {
        let entry = entry?;
        if let Object::Ref(reference) = entry {
            if let Some(&known) = self.index.get(&reference.number) {
                return Some(known);
            }
            let value = self.load(reference.number)?;
            if matches!(*value, Object::Null) {
                return None;
            }
            self.items.push(value);
            self.old_numbers.push(i64::from(reference.number));
            self.index.insert(reference.number, self.items.len() - 1);
            return Some(self.items.len() - 1);
        }
        let direct = self.doc.resolve(entry)?.into_shared();
        self.items.push(direct);
        self.old_numbers.push(-1);
        Some(self.items.len() - 1)
    }

    fn follow(&mut self) {
        while self.followed < self.items.len() {
            let item = self.items[self.followed].clone();
            let mut edges = Vec::new();
            let page = self.is_page(self.followed);
            match &*item {
                Object::Stream(stream) => self.visit_entries(&stream.dict, true, page, &mut edges),
                Object::Dict(dict) => self.visit_entries(dict, false, page, &mut edges),
                other => self.visit(other, &mut edges),
            }
            self.children.push(edges);
            self.followed += 1;
        }
    }

    /// A page keeps its /Parent out of the edges (the tree above is not the page's) and so does its thumbnail
    /// (F.3.3 sets thumbnails apart), and it lists /Contents first, so that the content streams come right after the
    /// page object.
    fn visit_entries(&mut self, dict: &Dict, stream: bool, page: bool, edges: &mut Vec<usize>) {
        if page {
            for (key, item) in dict.entries() {
                if key.is("Contents") {
                    self.visit(item, edges);
                }
            }
        }
        for (key, item) in dict.entries() {
            if stream && key.is("Length") {
                continue;
            }
            if page && key.is("Contents") {
                continue;
            }
            // Interned all the same, so that the reference written for it has an object behind it.
            if page && (key.is("Parent") || key.is("Thumb")) {
                self.visit(item, &mut Vec::new());
            } else {
                self.visit(item, edges);
            }
        }
    }

    fn visit(&mut self, value: &Object, edges: &mut Vec<usize>) {
        match value {
            Object::Ref(_) => {
                if let Some(child) = self.intern(Some(value))
                    && !self.is_page(child)
                {
                    edges.push(child);
                }
            }
            Object::Array(items) => {
                for item in items {
                    self.visit(item, edges);
                }
            }
            Object::Dict(dict) => {
                for (_, item) in dict.entries() {
                    self.visit(item, edges);
                }
            }
            _ => {}
        }
    }

    fn dict_of(&self, item: usize) -> Dict {
        self.items[item].as_dict().cloned().unwrap_or_default()
    }

    fn is_page(&self, item: usize) -> bool {
        let old = self.old_numbers[item];
        old >= 0 && self.page_numbers.contains(&(old as u32))
    }

    fn push_down(&mut self, page: &crate::pages::Page) {
        let dictionary = page.dict(self.doc);
        let mut copy: Option<Dict> = None;
        let mut link = dictionary.get("Parent").cloned();
        let mut depth = 0;
        while depth < MAX_DEPTH {
            let Some(Object::Ref(reference)) = &link else {
                break;
            };
            let reference = *reference;
            let found = self.doc.get(reference.number);
            let Some(Object::Dict(node)) = found.as_deref() else {
                break;
            };
            for key in INHERITED {
                let Some(value) = node.get(key) else { continue };
                if copy.as_ref().unwrap_or(&dictionary).contains_key(key) {
                    continue;
                }
                let promoted = self.promote(reference.number, key, value);
                copy.get_or_insert_with(|| dictionary.clone())
                    .insert(key, promoted);
            }
            // The node is stripped once for all the pages under it.
            if !self.made.contains_key(&reference.number)
                && INHERITED.iter().any(|k| node.contains_key(k))
            {
                let mut stripped = node.clone();
                for key in INHERITED {
                    stripped.remove(key);
                }
                self.made
                    .insert(reference.number, Arc::new(Object::Dict(stripped)));
            }
            link = node.get("Parent").cloned();
            depth += 1;
        }
        // Resources are required (7.7.3.3); a page that has none is given an empty set rather than left for a reader
        // to repair.
        if !copy
            .as_ref()
            .unwrap_or(&dictionary)
            .contains_key("Resources")
        {
            copy.get_or_insert_with(|| dictionary.clone())
                .insert("Resources", Object::Dict(Dict::new()));
        }
        if let Some(copy) = copy {
            self.made
                .insert(page.reference.number, Arc::new(Object::Dict(copy)));
        }
    }

    /// The tree under the catalog reaches exactly these pages, once each, with the right /Count in every node. The
    /// hint tables count pages the way a strict reader counts them from the tree.
    fn tree_is_clean(&mut self, pages: &[Ref]) -> bool {
        let mut leaves = Vec::new();
        let mut seen = HashSet::new();
        let root = self.doc.catalog_dict().get("Pages").cloned();
        let clean = self
            .tree_node(root.as_ref(), 0, &mut seen, &mut leaves)
            .is_some();
        clean && leaves.iter().copied().eq(pages.iter().map(|p| p.number))
    }

    /// The number of pages under `link`; none when the node is not clean.
    fn tree_node(
        &mut self,
        link: Option<&Object>,
        depth: usize,
        seen: &mut HashSet<u32>,
        leaves: &mut Vec<u32>,
    ) -> Option<i64> {
        let Some(Object::Ref(reference)) = link else {
            return None;
        };
        if depth > MAX_DEPTH || !seen.insert(reference.number) {
            return None;
        }
        let found = self.doc.get(reference.number);
        let Some(Object::Dict(node)) = found.as_deref() else {
            return None;
        };
        if self.page_numbers.contains(&reference.number) {
            leaves.push(reference.number);
            return Some(1);
        }
        let Some(Object::Array(kids)) = node.get("Kids") else {
            return None;
        };
        let mut count = 0;
        for kid in kids {
            count += self.tree_node(Some(kid), depth + 1, seen, leaves)?;
        }
        (self.doc.integer_of(node, "Count") == Some(count)).then_some(count)
    }

    /// One node over all the pages, for a tree that is not clean.
    fn flatten(&mut self, pages: &[crate::pages::Page]) {
        let Some(Object::Ref(root)) = self.doc.catalog_dict().get("Pages").cloned() else {
            return;
        };
        let mut node = Dict::new();
        node.add(Name::new("Type"), Object::name("Pages"));
        node.add(
            Name::new("Kids"),
            Object::Array(pages.iter().map(|p| Object::Ref(p.reference)).collect()),
        );
        node.add(Name::new("Count"), Object::int(pages.len() as i64));
        self.made.insert(root.number, Arc::new(Object::Dict(node)));
        for page in pages {
            let mut copy = match self.made.get(&page.reference.number).map(|a| &**a) {
                Some(Object::Dict(made)) => made.clone(),
                _ => page.dict(self.doc),
            };
            copy.insert("Parent", Object::Ref(root));
            self.made
                .insert(page.reference.number, Arc::new(Object::Dict(copy)));
        }
    }

    /// A direct dictionary (the resources of a node) becomes one object, so that the pages inheriting it share it.
    fn promote(&mut self, node: u32, key: &str, value: &Object) -> Object {
        if !matches!(value, Object::Dict(_)) {
            return value.clone();
        }
        let at = (node, key.as_bytes().to_vec());
        if let Some(known) = self.promoted.get(&at) {
            return known.clone();
        }
        let reference = Object::reference(self.next_made, 0);
        self.made.insert(self.next_made, Arc::new(value.clone()));
        self.next_made += 1;
        self.promoted.insert(at, reference.clone());
        reference
    }

    // The sections

    fn classify(&mut self) -> Result<(), ReadError> {
        let count = self.page_item.len();
        let catalog = self.dict_of(self.root);
        let n = self.items.len();
        let mut mark = vec![0u32; n];
        let mut token = 0u32;

        // What the document-level keys reach belongs to the first section whichever page uses it: a viewer reads that
        // before anything else, so no page's hint entry lists it (the rule qpdf's check applies).
        let mut open = vec![false; n];
        open[self.root] = true;
        for (key, value) in catalog.entries() {
            if !OPEN_KEYS.iter().any(|k| key.is(k)) {
                continue;
            }
            let mut starts = Vec::new();
            self.references(Some(value), &mut starts);
            for start in starts {
                token += 1;
                self.walk(start, &mut mark, token, |o| {
                    if open[o] {
                        return false;
                    }
                    open[o] = true;
                    true
                })?;
            }
        }

        // What a page's thumbnail reaches. An object only that page and its thumbnail use goes with the thumbnails.
        let mut thumbs = vec![false; n];
        for p in 0..count {
            let mut starts = Vec::new();
            let thumb = self.dict_of(self.page_item[p]).get("Thumb").cloned();
            self.references(thumb.as_ref(), &mut starts);
            for start in starts {
                token += 1;
                self.walk(start, &mut mark, token, |o| {
                    if thumbs[o] {
                        return false;
                    }
                    thumbs[o] = true;
                    true
                })?;
            }
        }

        let mut owner = vec![-1i64; n];
        let mut shared = vec![false; n];
        for p in 0..count {
            token += 1;
            let start = self.page_item[p];
            self.walk(start, &mut mark, token, |o| {
                if open[o] {
                    return false;
                }
                if owner[o] < 0 {
                    owner[o] = p as i64;
                } else if owner[o] != p as i64 {
                    shared[o] = true;
                }
                true
            })?;
        }

        let mut placed = vec![false; n];
        self.page_objects = Vec::with_capacity(count);
        self.page_shared = Vec::with_capacity(count);
        let mut part8 = Vec::new();
        // Each page lists the shared objects it uses, so the lists can add up to pages times shared objects: they are
        // limited by what the file could hold of them.
        let max_references = (1 << 20) + self.doc.length().saturating_mul(4).min(7 << 20);
        let mut references = 0usize;
        for p in 0..count {
            token += 1;
            let start = self.page_item[p];
            let mut own = Vec::new();
            let mut uses: Vec<u32> = Vec::new();
            self.walk(start, &mut mark, token, |o| {
                if open[o] {
                    return false;
                }
                if !shared[o] && thumbs[o] {
                    return true;
                }
                if p == 0 || !shared[o] {
                    placed[o] = true;
                    own.push(o);
                } else {
                    if owner[o] != 0 && !placed[o] {
                        placed[o] = true;
                        part8.push(o);
                    }
                    if references < max_references {
                        references += 1;
                        uses.push(o as u32);
                    }
                }
                true
            })?;
            if references >= max_references {
                return Err(too_large());
            }
            self.page_objects.push(own);
            self.page_shared.push(uses);
        }
        self.part8 = part8;
        if self.page_objects[0].is_empty() {
            return Err(ReadError::damaged("The first page has no objects."));
        }

        // The bookmarks are kept together, in the first page's section when the file opens on them (F.3.3).
        let mut bookmarks = Vec::new();
        self.references(catalog.get("Outlines"), &mut bookmarks);
        let mut outlines = Vec::new();
        for start in bookmarks {
            token += 1;
            self.walk(start, &mut mark, token, |o| {
                if open[o] || placed[o] || owner[o] >= 0 {
                    return false;
                }
                placed[o] = true;
                outlines.push(o);
                true
            })?;
        }
        if self.doc.name_of(&catalog, "PageMode").as_deref() == Some(b"UseOutlines") {
            self.page_objects[0].extend(&outlines);
        } else {
            self.part9.extend(&outlines);
        }
        self.outlines = outlines;

        self.part4 = vec![self.root];
        self.part4.extend(self.encrypt);
        let root = self.root;
        self.part4.extend((0..n).filter(|&o| open[o] && o != root));
        for &o in &self.part4 {
            placed[o] = true;
        }
        self.part9.extend((0..n).filter(|&o| !placed[o]));
        Ok(())
    }

    fn references(&self, value: Option<&Object>, into: &mut Vec<usize>) {
        match value {
            Some(Object::Ref(reference)) => {
                if let Some(&item) = self.index.get(&reference.number)
                    && !self.is_page(item)
                {
                    into.push(item);
                }
            }
            Some(Object::Array(entries)) => {
                for entry in entries {
                    self.references(Some(entry), into);
                }
            }
            Some(Object::Dict(dict)) => {
                for (_, entry) in dict.entries() {
                    self.references(Some(entry), into);
                }
            }
            _ => {}
        }
    }

    /// A depth-first walk in the order the objects are written; `visit` says whether to go on below an object.
    fn walk(
        &mut self,
        start: usize,
        mark: &mut [u32],
        token: u32,
        mut visit: impl FnMut(usize) -> bool,
    ) -> Result<(), ReadError> {
        self.stack.clear();
        self.stack.push(start);
        while let Some(o) = self.stack.pop() {
            if mark[o] == token {
                continue;
            }
            mark[o] = token;
            self.visits += 1;
            if self.visits > MAX_VISITS {
                return Err(too_large());
            }
            if !visit(o) {
                continue;
            }
            for &below in self.children[o].iter().rev() {
                if mark[below] != token {
                    self.stack.push(below);
                }
            }
        }
        Ok(())
    }

    // The objects

    fn serialize(&mut self) -> Result<(), ReadError> {
        let security = self.options.security.clone();
        let same = match (&security, &self.doc.security) {
            (Some(new), Some(old)) => std::ptr::addr_eq(Arc::as_ptr(new), Arc::as_ptr(old)),
            _ => false,
        };
        let mut writer = ObjectWriter::new(0, security.clone());
        self.start = vec![0; self.items.len()];
        self.length = vec![0; self.items.len()];
        // Streams that end where the next begins share bytes, so a small file could ask for a huge one. Streams that
        // are apart never store more than the file holds.
        let mut read = 0usize;
        for o in 0..self.items.len() {
            self.start[o] = writer.out.len();
            let item = self.items[o].clone();
            match &*item {
                Object::Stream(stream) => {
                    let mut dict = self.remap_dict(&stream.dict, true);
                    let dropped =
                        !same && self.doc.security.is_some() && self.drop_crypt(stream, &mut dict);
                    let view = match &security {
                        Some(_) if dropped => Some(dict.clone()),
                        Some(_) => Some(self.doc.crypt_view(&stream.dict)),
                        None => None,
                    };
                    if stream.data.is_none() {
                        read = read.saturating_add(self.doc.raw_length(stream));
                        if read > self.doc.data.len() {
                            return Err(ReadError::damaged(
                                "The streams store more than the file holds.",
                            ));
                        }
                    }
                    let data = self.doc.raw_data(stream);
                    if writer.out.len() + data.len() > MAX_SIZE {
                        return Err(too_large());
                    }
                    writer.write_stream(self.number[o], 0, &dict, &data, view.as_ref());
                }
                other => {
                    let mapped = remap_through(&self.index, &self.number, other);
                    writer.write_object(self.number[o], 0, &mapped, Some(o) != self.encrypt);
                }
            }
            self.length[o] = writer.out.len() - self.start[o];
        }
        self.blob = writer.out;
        Ok(())
    }

    fn remap_dict(&self, source: &Dict, stream: bool) -> Dict {
        remap_dict_through(&self.index, &self.number, source, stream)
    }

    /// As in the plain rewrite: a new handler has no crypt filter of the old one's names, and the data is already
    /// decrypted.
    fn drop_crypt(&mut self, stream: &Stream, dict: &mut Dict) -> bool {
        let index = std::mem::take(&mut self.index);
        let number = std::mem::take(&mut self.number);
        let dropped = drop_crypt_filters(self.doc, stream, dict, &|v| {
            remap_through(&index, &number, v)
        });
        self.index = index;
        self.number = number;
        dropped
    }

    // The file

    fn assemble(&mut self) -> Result<Vec<u8>, ReadError> {
        let first = first_id_for(
            self.doc,
            self.options,
            &self.blob,
            self.options
                .security
                .as_ref()
                .zip(self.doc.security.as_ref())
                .is_some_and(|(new, old)| std::ptr::addr_eq(Arc::as_ptr(new), Arc::as_ptr(old))),
        );
        let second = digest16(&[b"second", &first, &self.blob]);
        self.id = id_pair(first, second);

        let header = self.header();
        let lin_length = self.linearization(0, 0, 0, 0, 0, 0, 0).len();
        let first_count = (self.part4.len() + self.part6().len() + 2) as u64;
        let first_head = format!("xref\n{} {first_count}\n", self.lin_number);
        let first_xref = (header.len() + lin_length) as u64;
        let mut position = first_xref
            + first_head.len() as u64
            + 20 * first_count
            + self.first_trailer(0).len() as u64;

        let mut at = vec![0u64; self.items.len()];
        for &o in &self.part4 {
            at[o] = position;
            position += self.length[o] as u64;
        }
        // Offsets in the hint tables count the file as if the hint stream were not in it (F.3.3), so the layout is
        // made without it first and moved by its length once that is known.
        let hint_at = position;
        let behind = self.behind();
        for &o in &behind {
            at[o] = position;
            position += self.length[o] as u64;
        }
        let hint = self.hint_stream(&at)?;
        for &o in &behind {
            at[o] += hint.len() as u64;
        }
        let first_page_end = hint_at
            + hint.len() as u64
            + self
                .part6()
                .iter()
                .map(|&o| self.length[o] as u64)
                .sum::<u64>();
        let main_at = position + hint.len() as u64;

        let mut offsets = vec![0u64; self.size as usize];
        for o in 0..self.items.len() {
            offsets[self.number[o] as usize] = at[o];
        }
        offsets[self.lin_number as usize] = header.len() as u64;
        offsets[self.hint_number as usize] = hint_at;
        let main = self.main_section(&offsets, first_xref);
        let length = main_at + main.len() as u64;
        if length > i32::MAX as u64 {
            return Err(too_large());
        }
        let lin = self.linearization(
            length,
            hint_at,
            hint.len() as u64,
            u64::from(self.number[self.part6()[0]]),
            first_page_end,
            self.page_item.len() as u64,
            main_at + "xref\n".len() as u64 + format!("0 {}", self.lin_number).len() as u64,
        );

        let mut output = Vec::with_capacity(length as usize);
        output.extend_from_slice(&header);
        output.extend_from_slice(&lin);
        output.extend_from_slice(first_head.as_bytes());
        for n in self.lin_number..self.size {
            output.extend_from_slice(entry(offsets[n as usize]).as_bytes());
        }
        output.extend_from_slice(&self.first_trailer(main_at));
        for &o in &self.part4 {
            self.append(&mut output, o);
        }
        output.extend_from_slice(&hint);
        for &o in &behind {
            self.append(&mut output, o);
        }
        output.extend_from_slice(&main);
        Ok(output)
    }

    /// The objects after the hint stream, in file order.
    fn behind(&self) -> Vec<usize> {
        let mut order = self.part6().to_vec();
        for objects in &self.page_objects[1..] {
            order.extend(objects);
        }
        order.extend(&self.part8);
        order.extend(&self.part9);
        order
    }

    fn append(&self, output: &mut Vec<u8>, item: usize) {
        output
            .extend_from_slice(&self.blob[self.start[item]..self.start[item] + self.length[item]]);
    }

    fn header(&mut self) -> Vec<u8> {
        let mut writer = ObjectWriter::new(0, None);
        writer.write_header(&self.header_version());
        writer.out
    }

    fn header_version(&mut self) -> String {
        let mut version = raised(&self.doc.version(), [1, 2]);
        match self.options.security.as_ref().map(|s| s.revision()) {
            Some(5..) => version = raised(&version, [1, 7]),
            Some(4) => version = raised(&version, [1, 6]),
            _ => {}
        }
        version
    }

    /// The linearization parameter dictionary (F.3.2), padded to the size it has with the widest values.
    #[allow(clippy::too_many_arguments)]
    fn linearization(
        &self,
        length: u64,
        hint_at: u64,
        hint_length: u64,
        first_page: u64,
        end: u64,
        pages: u64,
        main_first: u64,
    ) -> Vec<u8> {
        let text = |l: u64, h0: u64, h1: u64, o: u64, e: u64, n: u64, t: u64| {
            format!(
                "{} 0 obj\n<< /Linearized 1 /L {l} /H [ {h0} {h1} ] /O {o} /E {e} /N {n} /T {t}",
                self.lin_number
            )
        };
        const WIDEST: u64 = 9_999_999_999;
        let text_now = text(
            length,
            hint_at,
            hint_length,
            first_page,
            end,
            pages,
            main_first,
        );
        let widest = text(WIDEST, WIDEST, WIDEST, WIDEST, WIDEST, WIDEST, WIDEST);
        let room = widest.len().saturating_sub(text_now.len());
        let mut bytes = text_now.into_bytes();
        bytes.extend(std::iter::repeat_n(b' ', room));
        bytes.extend_from_slice(b" >>\nendobj\n");
        bytes
    }

    fn first_trailer(&self, previous: u64) -> Vec<u8> {
        let mut text = format!(
            "trailer\n<< /Size {} /Root {} 0 R",
            self.size, self.number[self.root]
        );
        if let Some(info) = self.info {
            text.push_str(&format!(" /Info {} 0 R", self.number[info]));
        }
        if let Some(encrypt) = self.encrypt {
            text.push_str(&format!(" /Encrypt {} 0 R", self.number[encrypt]));
        }
        let mut bytes = text.into_bytes();
        bytes.extend_from_slice(b" /ID ");
        self.id.write_to(&mut bytes);
        let tail = format!(
            " /Prev {:<width$} >>\nstartxref\n0\n%%EOF\n",
            previous,
            width = FIELD_WIDTH
        );
        bytes.extend_from_slice(tail.as_bytes());
        bytes
    }

    fn main_section(&self, offsets: &[u64], first_xref: u64) -> Vec<u8> {
        let mut text = format!("xref\n0 {}\n0000000000 65535 f \n", self.lin_number);
        for n in 1..self.lin_number {
            text.push_str(&entry(offsets[n as usize]));
        }
        text.push_str(&format!("trailer\n<< /Size {} /ID ", self.lin_number));
        let mut bytes = text.into_bytes();
        self.id.write_to(&mut bytes);
        bytes.extend_from_slice(format!(" >>\nstartxref\n{first_xref}\n%%EOF\n").as_bytes());
        bytes
    }

    // The primary hint stream (F.4): the page offset table, then the shared object table. The first page's objects
    // are each a group of the shared table, ahead of the groups of the shared section, so that the groups cover the
    // file from the first page's object onward without a gap.

    /// The hint stream object, from offsets that do not count the stream itself.
    fn hint_stream(&self, at: &[u64]) -> Result<Vec<u8>, ReadError> {
        let part6 = self.part6();
        let mut entry_of: HashMap<u32, u32> = HashMap::new();
        for (i, &o) in part6.iter().enumerate() {
            entry_of.insert(o as u32, i as u32);
        }
        for (i, &o) in self.part8.iter().enumerate() {
            entry_of.insert(o as u32, (part6.len() + i) as u32);
        }

        let mut pages = Vec::with_capacity(self.page_item.len());
        for p in 0..self.page_item.len() {
            let objects = &self.page_objects[p];
            let (offset, length) = self.content_span(p);
            let mut shared = Vec::with_capacity(self.page_shared[p].len());
            for o in &self.page_shared[p] {
                match entry_of.get(o) {
                    Some(&entry) => shared.push(entry),
                    None => return Err(ReadError::damaged("A shared object has no group.")),
                }
            }
            shared.sort_unstable();
            pages.push(PageHint {
                objects: objects.len() as i64,
                length: objects.iter().map(|&o| self.length[o] as i64).sum(),
                shared,
                content_offset: offset,
                content_length: length,
            });
        }
        let groups: Vec<i64> = part6
            .iter()
            .chain(&self.part8)
            .map(|&o| self.length[o] as i64)
            .collect();
        let shared_first_at = self.part8.first().map_or(0, |&o| at[o] as i64);
        let shared_first = self.part8.first().map_or(0, |&o| i64::from(self.number[o]));
        let outline = self.outlines.first().map(|&first| {
            [
                i64::from(self.number[first]),
                at[first] as i64,
                self.outlines.len() as i64,
                self.outlines.iter().map(|&o| self.length[o] as i64).sum(),
            ]
        });
        let tables = tables(
            &pages,
            at[part6[0]] as i64,
            &groups,
            part6.len() as i64,
            shared_first,
            shared_first_at,
            outline.as_ref(),
        );

        let mut dictionary = Dict::new();
        dictionary.add(Name::new("S"), Object::int(tables.shared_at as i64));
        if outline.is_some() {
            dictionary.add(Name::new("O"), Object::int(tables.outline_at as i64));
        }
        let mut writer = ObjectWriter::new(0, self.options.security.clone());
        let view = self.options.security.as_ref().map(|_| &dictionary);
        writer.write_stream(self.hint_number, 0, &dictionary, &tables.bytes, view);
        Ok(writer.out)
    }

    /// Where the page's content streams start in its section and how long they run; 0 and 0 when they are not in it.
    fn content_span(&self, page: usize) -> (i64, i64) {
        let mut wanted = HashSet::new();
        let mut add = |value: Option<&Object>| {
            if let Some(Object::Ref(reference)) = value
                && let Some(&item) = self.index.get(&reference.number)
            {
                wanted.insert(item);
            }
        };
        let dict = self.dict_of(self.page_item[page]);
        let contents = dict.get("Contents");
        add(contents);
        let listed = match contents {
            Some(Object::Ref(reference)) => self
                .index
                .get(&reference.number)
                .map(|&at| self.items[at].clone()),
            _ => None,
        };
        let array = match (&listed, contents) {
            (Some(item), _) => item.as_array().map(<[Object]>::to_vec),
            (None, Some(Object::Array(items))) => Some(items.clone()),
            _ => None,
        };
        for item in array.iter().flatten() {
            add(Some(item));
        }

        let mut position = 0i64;
        let mut start = -1i64;
        let mut end = 0i64;
        for &o in &self.page_objects[page] {
            if wanted.contains(&o) {
                if start < 0 {
                    start = position;
                }
                end = position + self.length[o] as i64;
            }
            position += self.length[o] as i64;
        }
        if start < 0 {
            (0, 0)
        } else {
            (start, end - start)
        }
    }
}

/// The value with its references renumbered; one to an object that is not there is dropped from a dictionary and null
/// in an array.
fn remap_through(index: &HashMap<u32, usize>, number: &[u32], value: &Object) -> Object {
    match value {
        Object::Ref(reference) => match index.get(&reference.number) {
            Some(&item) => Object::reference(number[item], 0),
            None => Object::Null,
        },
        Object::Array(items) => Object::Array(
            items
                .iter()
                .map(|i| remap_through(index, number, i))
                .collect(),
        ),
        Object::Dict(dict) => Object::Dict(remap_dict_through(index, number, dict, false)),
        // A stream the flattened parameters met (/JBIG2Globals) is written as the reference it came from.
        Object::Stream(stream) => match index.get(&stream.number) {
            Some(&item) => Object::reference(number[item], 0),
            None => Object::Null,
        },
        // An integer too big for 64 bits is a real as far as a strict reader is concerned.
        Object::Number(n)
            if n.integer().is_none()
                && !n.text().contains('.')
                && n.value() != 0.0
                && n.value().is_finite() =>
        {
            Object::Number(Number::from_text(format!("{}.0", n.text())))
        }
        other => other.clone(),
    }
}

fn remap_dict_through(
    index: &HashMap<u32, usize>,
    number: &[u32],
    source: &Dict,
    stream: bool,
) -> Dict {
    let mut copy = Dict::new();
    for (key, item) in source.live_entries() {
        if stream && key.is("Length") {
            continue;
        }
        let mapped = remap_through(index, number, item);
        if mapped != Object::Null {
            copy.add(key.clone(), mapped);
        }
    }
    copy
}

fn entry(offset: u64) -> String {
    format!("{offset:010} 00000 n \n")
}

struct PageHint {
    objects: i64,
    length: i64,
    shared: Vec<u32>,
    content_offset: i64,
    content_length: i64,
}

struct Tables {
    bytes: Vec<u8>,
    shared_at: usize,
    outline_at: usize,
}

fn tables(
    pages: &[PageHint],
    first_page_at: i64,
    groups: &[i64],
    first_groups: i64,
    shared_first: i64,
    shared_first_at: i64,
    outline: Option<&[i64; 4]>,
) -> Tables {
    let min = |f: fn(&PageHint) -> i64| pages.iter().map(f).min().unwrap_or(0);
    let max = |f: fn(&PageHint) -> i64| pages.iter().map(f).max().unwrap_or(0);
    let min_objects = min(|p| p.objects);
    let min_length = min(|p| p.length);
    let min_offset = min(|p| p.content_offset);
    let min_content = min(|p| p.content_length);
    let bits_objects = bits(max(|p| p.objects) - min_objects);
    let bits_length = bits(max(|p| p.length) - min_length);
    let bits_offset = bits(max(|p| p.content_offset) - min_offset);
    let bits_content = bits(max(|p| p.content_length) - min_content);
    let bits_count = bits(
        pages
            .iter()
            .map(|p| p.shared.len() as i64)
            .max()
            .unwrap_or(0),
    );
    let bits_id = bits(
        pages
            .iter()
            .map(|p| i64::from(p.shared.last().copied().unwrap_or(0)))
            .max()
            .unwrap_or(0),
    );

    let mut w = BitWriter::default();
    w.write(min_objects, 32);
    w.write(first_page_at, 32);
    w.write(bits_objects, 16);
    w.write(min_length, 32);
    w.write(bits_length, 16);
    w.write(min_offset, 32);
    w.write(bits_offset, 16);
    w.write(min_content, 32);
    w.write(bits_content, 16);
    w.write(bits_count, 16);
    w.write(bits_id, 16);
    w.write(0, 16);
    w.write(FRACTION_DENOMINATOR, 16);
    for p in pages {
        w.write(p.objects - min_objects, bits_objects);
    }
    w.align();
    for p in pages {
        w.write(p.length - min_length, bits_length);
    }
    w.align();
    for p in pages {
        w.write(p.shared.len() as i64, bits_count);
    }
    w.align();
    for p in pages {
        for &id in &p.shared {
            w.write(i64::from(id), bits_id);
        }
    }
    w.align();
    // The numerators take no bits: every fraction is 0.
    for p in pages {
        w.write(p.content_offset - min_offset, bits_offset);
    }
    w.align();
    for p in pages {
        w.write(p.content_length - min_content, bits_content);
    }
    w.align();
    let shared_at = w.len();

    let min_group = groups.iter().copied().min().unwrap_or(0);
    let bits_group = bits(groups.iter().copied().max().unwrap_or(0) - min_group);
    w.write(shared_first, 32);
    w.write(shared_first_at, 32);
    w.write(first_groups, 32);
    w.write(groups.len() as i64, 32);
    w.write(0, 16);
    w.write(min_group, 32);
    w.write(bits_group, 16);
    for &g in groups {
        w.write(g - min_group, bits_group);
    }
    w.align();
    // No group has a signature, and each is a single object (its count less one takes no bits).
    for _ in groups {
        w.write(0, 1);
    }
    w.align();
    let outline_at = w.len();
    if let Some(values) = outline {
        for &value in values {
            w.write(value, 32);
        }
    }
    Tables {
        bytes: w.bytes,
        shared_at,
        outline_at,
    }
}

fn bits(value: i64) -> i64 {
    if value <= 0 {
        0
    } else {
        i64::from(64 - (value as u64).leading_zeros())
    }
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    used: u32,
}

impl BitWriter {
    fn len(&self) -> usize {
        self.bytes.len()
    }

    fn write(&mut self, value: i64, bits: i64) {
        for b in (0..bits).rev() {
            if self.used == 0 {
                self.bytes.push(0);
            }
            if (value >> b) & 1 != 0 {
                *self.bytes.last_mut().unwrap() |= 0x80 >> self.used;
            }
            self.used = (self.used + 1) & 7;
        }
    }

    fn align(&mut self) {
        self.used = 0;
    }
}
