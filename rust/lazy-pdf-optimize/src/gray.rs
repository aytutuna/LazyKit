//! Turns colour into gray: the colour operators of every content stream and the pixels of the image XObjects. Shadings,
//! spot colours, Lab and patterns have no gray twin that keeps their look, so they stay and are counted.
//!
//! A form takes its colour space from whoever paints it, so the content is simulated twice. The first pass rewrites
//! nothing and learns which spaces reach each form; where a form has to keep its operands (a caller's space is a Lab or
//! DeviceN one), the callers that would turn their cs gray hold it back.
//!
//! A stream is identified by its object number; the resources of a page by where they sit, as the reference compares the
//! dictionaries themselves.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use lazy_pdf_filters::encode;
use lazy_pdf_fonts::{ContentOperation, InlineImage, parse_content_limited};
use lazy_pdf_syntax::{Dict, Document, Number, Object, Stream};

use crate::budget::Budget;
use crate::codec::{ImageCodec, Rgba, coded_size};
use crate::edit::{name, set_dict, set_stream};
use crate::graph::{each_dict, objects};
use crate::imaging::{Family, describe, to_rgba};
use crate::locate::{Loc, page_resources};
use crate::sanitize::set_data;
use crate::streams::LEVEL;
use crate::walk::is_form;

const MAX_PIXELS: usize = 32_000_000;

/// A content stream with more operations than this is left as it is.
const MAX_OPERATIONS: usize = 1_000_000;

/// The most the streams of a page may add up to for them to be read together.
const MAX_JOINED: usize = 64 << 20;

/// Alien is a space of three or more components that gray cannot stand in for, or one that was not found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Space {
    Gray,
    Rgb,
    Cmyk,
    Alien,
    Other,
    Inherited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Origin {
    stream: u32,
    at: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Slot {
    space: Space,
    at: Option<Origin>,
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    resources: Option<Loc>,
    fill: Slot,
    stroke: Slot,
}

struct State {
    fill: Slot,
    stroke: Slot,
    saved: Vec<(Slot, Slot)>,
}

impl State {
    fn new(space: Space) -> State {
        let slot = Slot { space, at: None };
        State {
            fill: slot,
            stroke: slot,
            saved: Vec::new(),
        }
    }
}

struct PageRun {
    resources: Option<(Loc, Dict)>,
    streams: Vec<u32>,
    /// The page stays as it is: an operator straddles two of its streams, or one of them cannot be read.
    skip: bool,
}

/// What a stream's rewrite is made of while it runs.
struct Rewrite {
    out: Vec<u8>,
    copied: usize,
    changed: bool,
    live: bool,
}

impl Rewrite {
    fn replace(&mut self, data: &[u8], op: &ContentOperation, text: &str) {
        if !self.live {
            return;
        }
        self.out.extend_from_slice(&data[self.copied..op.start]);
        self.out.extend_from_slice(text.as_bytes());
        self.copied = op.end;
        self.changed = true;
    }
}

pub struct Gray<'a> {
    budget: &'a Budget,
    codec: Option<&'a dyn ImageCodec>,
    jpeg_quality: u8,
    /// Component counts of the Lab and DeviceN spaces in the file that an operand count could be mistaken for RGB or
    /// CMYK.
    alien: HashSet<usize>,
    /// Colour operators that stay as written, because a form or a shared stream needs the space they set.
    held: HashSet<Origin>,
    frozen: HashSet<u32>,
    simulated: HashSet<u32>,
    entries: HashMap<u32, Entry>,
    output: HashMap<u32, Vec<u8>>,
    mask_users: HashMap<u32, usize>,
    /// Learned by the first pass. An edge is a form painted while its own colour was still its caller's; a paint is a
    /// form painted in a space some operator set. Callers hold the spaces that reach a form, for fill or stroke.
    edges: HashSet<(u32, u32, bool)>,
    paints: HashSet<(u32, bool, Slot)>,
    consumers: HashSet<(u32, bool)>,
    callers: HashMap<(u32, bool), HashSet<Space>>,
    analysing: bool,
    data: HashMap<u32, Option<Rc<Vec<u8>>>>,
    /// Whether a stream decodes and has few enough operations to be read, judged once.
    parseable: HashMap<u32, bool>,
    /// Whether an operator straddles the streams of a page, by the list of them; none when they cannot be joined.
    joins: HashMap<Vec<u32>, Option<bool>>,
    pub streams: usize,
    pub images: usize,
    pub left: usize,
    pub needs_codec: bool,
}

impl<'a> Gray<'a> {
    pub fn new(
        budget: &'a Budget,
        codec: Option<&'a dyn ImageCodec>,
        jpeg_quality: u8,
    ) -> Gray<'a> {
        Gray {
            budget,
            codec,
            jpeg_quality,
            alien: HashSet::new(),
            held: HashSet::new(),
            frozen: HashSet::new(),
            simulated: HashSet::new(),
            entries: HashMap::new(),
            output: HashMap::new(),
            mask_users: HashMap::new(),
            edges: HashSet::new(),
            paints: HashSet::new(),
            consumers: HashSet::new(),
            callers: HashMap::new(),
            analysing: false,
            data: HashMap::new(),
            parseable: HashMap::new(),
            joins: HashMap::new(),
            streams: 0,
            images: 0,
            left: 0,
            needs_codec: false,
        }
    }

    pub fn run(&mut self, doc: &mut Document) {
        self.find_alien(doc);
        let mut pages = Vec::new();
        let mut used: HashSet<u32> = HashSet::new();
        for page in doc.pages().iter() {
            let dict = page.dict(doc);
            let streams = content_streams(doc, &dict);
            let skip =
                !self.all_parseable(doc, &streams) || self.straddles(doc, &streams) != Some(false);
            if skip {
                self.frozen.extend(&streams);
            }
            used.extend(&streams);
            pages.push(PageRun {
                resources: page_resources(doc, page.reference.number),
                streams,
                skip,
            });
        }
        let all: Vec<(u32, Arc<Object>)> = objects(doc)
            .into_iter()
            .filter(|(_, o)| matches!(**o, Object::Stream(_)))
            .collect();
        let mut forms = Vec::new();
        for (number, object) in &all {
            let Object::Stream(stream) = &**object else {
                continue;
            };
            if !used.contains(number)
                && is_form(doc, stream)
                && doc.integer_of(&stream.dict, "PaintType") != Some(2)
            {
                forms.push(*number);
            }
            let soft = doc.lookup(&stream.dict, "SMask").map(|v| v.into_shared());
            if let Some(Object::Stream(soft)) = soft.as_deref() {
                *self.mask_users.entry(soft.number).or_insert(0) += 1;
            }
        }

        if self.affordable(doc, &pages, &forms) {
            self.analysing = true;
            self.pass(doc, &pages, &forms);
            self.settle();
            self.analysing = false;
            self.left = 0;
            self.pass(doc, &pages, &forms);
            let output = std::mem::take(&mut self.output);
            for (number, data) in output {
                let Some(object) = doc.get(number) else {
                    continue;
                };
                if let Object::Stream(stream) = &*object {
                    set_data(doc, number, stream, &data);
                    self.streams += 1;
                }
            }
        } else {
            self.left += 1;
        }
        for (number, _) in &all {
            let Some(object) = doc.get(*number) else {
                continue;
            };
            let Object::Stream(stream) = &*object else {
                continue;
            };
            if doc.integer_of(&stream.dict, "PatternType") == Some(2) {
                self.left += 1;
            } else if name(doc, &stream.dict, "Subtype").as_deref() == Some("Image")
                && doc.bool_of(&stream.dict, "ImageMask") != Some(true)
            {
                self.gray_image(doc, *number, stream);
            }
        }
    }

    fn find_alien(&mut self, doc: &mut Document) {
        for (_, value) in objects(doc) {
            each_dict(&value, &mut |dict| {
                let Some(table) = doc.dict_of(dict, "ColorSpace") else {
                    return;
                };
                for (_, space) in table.entries() {
                    let (family, components) = describe(doc, Some(space));
                    if matches!(family, Family::Lab | Family::Spot) && components >= 3 {
                        self.alien.insert(components);
                    }
                }
            });
        }
    }

    /// The decoded data of a stream, charged once; none when it does not decode or does not fit.
    fn decoded(&mut self, doc: &mut Document, number: u32) -> Option<Rc<Vec<u8>>> {
        if let Some(known) = self.data.get(&number) {
            return known.clone();
        }
        let stream = match doc.get(number).as_deref() {
            Some(Object::Stream(s)) => Some(s.clone()),
            _ => None,
        };
        let got = stream.and_then(|s| self.budget.data(doc, &s)).map(Rc::new);
        self.data.insert(number, got.clone());
        got
    }

    /// Both passes read every stream once for each time a page or form runs it. Past what the run may read the content
    /// is left as it is, since half a rewrite would leave a form with operands for a space its callers dropped.
    fn affordable(&mut self, doc: &mut Document, pages: &[PageRun], forms: &[u32]) -> bool {
        let mut work = 0usize;
        for page in pages.iter().filter(|p| !p.skip) {
            for &stream in &page.streams {
                work = work.saturating_add(self.decoded(doc, stream).map_or(0, |d| d.len()));
            }
        }
        for &form in forms {
            work = work.saturating_add(self.decoded(doc, form).map_or(0, |d| d.len()));
        }
        self.budget.take(work.saturating_mul(2))
    }

    /// Whether a stream decodes and has no more operations than are read; each stream is judged once and the parse is
    /// charged to the run.
    fn is_parseable(&mut self, doc: &mut Document, number: u32) -> bool {
        if let Some(known) = self.parseable.get(&number) {
            return *known;
        }
        let ok = match self.decoded(doc, number) {
            Some(data) => {
                self.budget.take(data.len()) && parse_content_limited(&data, MAX_OPERATIONS).is_ok()
            }
            None => false,
        };
        self.parseable.insert(number, ok);
        ok
    }

    fn all_parseable(&mut self, doc: &mut Document, streams: &[u32]) -> bool {
        let mut all = true;
        for &stream in streams {
            all &= self.is_parseable(doc, stream);
        }
        all
    }

    // An operator may sit in a later stream than its operands (7.8.2), and each stream is rewritten on its own. The
    // streams are joined once for each list of them, and the join is charged before it is made; none when it is
    // too long to make.
    fn straddles(&mut self, doc: &mut Document, streams: &[u32]) -> Option<bool> {
        if streams.len() < 2 {
            return Some(false);
        }
        if let Some(known) = self.joins.get(streams) {
            return *known;
        }
        let found = self.join(doc, streams);
        self.joins.insert(streams.to_vec(), found);
        found
    }

    fn join(&mut self, doc: &mut Document, streams: &[u32]) -> Option<bool> {
        let mut parts = Vec::with_capacity(streams.len());
        let mut total = 0usize;
        for &stream in streams {
            let data = self.decoded(doc, stream)?;
            total = total.saturating_add(data.len() + 1);
            parts.push(data);
        }
        if total > MAX_JOINED || !self.budget.take(total) {
            return None;
        }
        let mut joined: Vec<u8> = Vec::with_capacity(total);
        let mut ends: Vec<usize> = Vec::with_capacity(streams.len());
        for data in &parts {
            joined.extend_from_slice(data);
            ends.push(joined.len());
            joined.push(b'\n');
        }
        let operations = parse_content_limited(&joined, MAX_OPERATIONS).ok()?;
        for op in &operations {
            let at = match ends.binary_search(&op.start) {
                Ok(found) => found + 1,
                Err(insert) => insert,
            };
            if at < ends.len() && op.end > ends[at] {
                return Some(true);
            }
        }
        Some(false)
    }

    fn pass(&mut self, doc: &mut Document, pages: &[PageRun], forms: &[u32]) {
        for page in pages {
            if page.skip {
                self.left += 1;
                continue;
            }
            let mut state = State::new(Space::Gray);
            let resources = page.resources.as_ref().map(|(_, d)| d);
            for &stream in &page.streams {
                if self.analysing {
                    let entry = Entry {
                        resources: page.resources.as_ref().map(|(l, _)| l.clone()),
                        fill: state.fill,
                        stroke: state.stroke,
                    };
                    self.note_context(stream, entry);
                }
                let again = !self.analysing && !self.simulated.insert(stream);
                let before = self.left;
                self.convert(doc, stream, resources, &mut state);
                // A stream on several pages is run for each page's state but counted once.
                if again {
                    self.left = before;
                }
            }
        }
        for &form in forms {
            if !self.is_parseable(doc, form) {
                self.left += 1;
                continue;
            }
            let resources = match doc.get(form).as_deref() {
                Some(Object::Stream(s)) => doc.dict_of(&s.dict, "Resources"),
                _ => None,
            };
            let mut state = State::new(Space::Inherited);
            self.convert(doc, form, resources.as_ref(), &mut state);
        }
    }

    // A stream shared by pages is rewritten once, so it must read the same on each: the same resources and the same
    // colour spaces coming in. Otherwise it stays as it is, and so do the operators that set what it takes in.
    fn note_context(&mut self, stream: u32, entry: Entry) {
        match self.entries.get(&stream).cloned() {
            None => {
                self.entries.insert(stream, entry.clone());
            }
            Some(known) => {
                if known != entry && self.frozen.insert(stream) {
                    self.hold(&known);
                }
            }
        }
        if self.frozen.contains(&stream) {
            self.hold(&entry);
        }
    }

    fn hold(&mut self, entry: &Entry) {
        if let Some(at) = entry.fill.at {
            self.held.insert(at);
        }
        if let Some(at) = entry.stroke.at {
            self.held.insert(at);
        }
    }

    fn settle(&mut self) {
        let mut calls: HashMap<(u32, bool), Vec<u32>> = HashMap::new();
        for &(from, to, stroke) in &self.edges {
            calls.entry((from, stroke)).or_default().push(to);
        }
        let mut work: Vec<(u32, bool, Space)> = self
            .paints
            .iter()
            .map(|(form, stroke, slot)| (*form, *stroke, slot.space))
            .collect();
        while let Some((form, stroke, space)) = work.pop() {
            if !self
                .callers
                .entry((form, stroke))
                .or_default()
                .insert(space)
            {
                continue;
            }
            if let Some(next) = calls.get(&(form, stroke)) {
                work.extend(next.iter().map(|n| (*n, stroke, space)));
            }
        }
        // A form that keeps its operands holds back every caller on the way to it that would rewrite its cs.
        let mut by_target: HashMap<(u32, bool), Vec<u32>> = HashMap::new();
        for &(from, to, stroke) in &self.edges {
            by_target.entry((to, stroke)).or_default().push(from);
        }
        let mut keeping: Vec<(u32, bool)> = self
            .consumers
            .iter()
            .filter(|c| {
                self.callers
                    .get(c)
                    .is_some_and(|spaces| spaces.contains(&Space::Alien))
            })
            .copied()
            .collect();
        let mut reaching: HashSet<(u32, bool)> = HashSet::new();
        while let Some((form, stroke)) = keeping.pop() {
            if !reaching.insert((form, stroke)) {
                continue;
            }
            if let Some(from) = by_target.get(&(form, stroke)) {
                keeping.extend(from.iter().map(|f| (*f, stroke)));
            }
        }
        for (form, stroke, slot) in &self.paints {
            if let Some(at) = slot.at
                && matches!(slot.space, Space::Rgb | Space::Cmyk)
                && reaching.contains(&(*form, *stroke))
            {
                self.held.insert(at);
            }
        }
    }

    // Whether an operand-counted colour in a form stays: its callers include a Lab or DeviceN space, or none is known and
    // the file holds one that size.
    fn keeps(&self, form: u32, stroke: bool, operands: usize) -> bool {
        let none = HashSet::new();
        let spaces = self.callers.get(&(form, stroke)).unwrap_or(&none);
        spaces.contains(&Space::Alien)
            || (!spaces.contains(&Space::Rgb)
                && !spaces.contains(&Space::Cmyk)
                && self.alien.contains(&operands))
    }

    #[allow(clippy::too_many_arguments)]
    fn set(
        &mut self,
        rewrite: &mut Rewrite,
        data: &[u8],
        op: &ContentOperation,
        stream: u32,
        frozen: bool,
        space: Space,
        replacement: Option<String>,
    ) -> Slot {
        let at = Origin {
            stream,
            at: op.start,
        };
        if matches!(space, Space::Rgb | Space::Cmyk)
            && !self.analysing
            && (replacement.is_none() || frozen || self.held.contains(&at))
        {
            self.left += 1;
            return Slot {
                space: Space::Alien,
                at: Some(at),
            };
        }
        if let Some(text) = replacement {
            rewrite.replace(data, op, &text);
        }
        Slot {
            space,
            at: Some(at),
        }
    }

    fn convert(
        &mut self,
        doc: &mut Document,
        stream: u32,
        resources: Option<&Dict>,
        state: &mut State,
    ) {
        let Some(data) = self.decoded(doc, stream) else {
            return;
        };
        let Ok(operations) = parse_content_limited(&data, MAX_OPERATIONS) else {
            return;
        };
        let frozen = self.frozen.contains(&stream);
        let mut rewrite = Rewrite {
            out: Vec::new(),
            copied: 0,
            changed: false,
            live: !self.analysing && !frozen,
        };
        for op in &operations {
            match op.operator.as_str() {
                "q" => state.saved.push((state.fill, state.stroke)),
                "Q" => {
                    if let Some((fill, stroke)) = state.saved.pop() {
                        state.fill = fill;
                        state.stroke = stroke;
                    }
                }
                "g" | "rg" | "k" | "G" | "RG" | "K" => {
                    let stroke = op.operator.starts_with(|c: char| c.is_ascii_uppercase());
                    let kind = op.operator.as_bytes()[0].to_ascii_lowercase();
                    let model = match kind {
                        b'g' => Space::Gray,
                        b'r' => Space::Rgb,
                        _ => Space::Cmyk,
                    };
                    let level = match model {
                        Space::Gray => None,
                        Space::Rgb => gray(op, 3),
                        _ => gray(op, 4),
                    };
                    let replacement = level
                        .map(|y| format!("{} {}", format_level(y), if stroke { "G" } else { "g" }));
                    let slot =
                        self.set(&mut rewrite, &data, op, stream, frozen, model, replacement);
                    if stroke {
                        state.stroke = slot;
                    } else {
                        state.fill = slot;
                    }
                }
                "cs" | "CS" => {
                    let space = self.space_of(doc, op, resources);
                    let replacement = matches!(space, Space::Rgb | Space::Cmyk)
                        .then(|| format!("/DeviceGray {}", op.operator));
                    let slot =
                        self.set(&mut rewrite, &data, op, stream, frozen, space, replacement);
                    if op.operator == "cs" {
                        state.fill = slot;
                    } else {
                        state.stroke = slot;
                    }
                }
                "sc" | "scn" | "SC" | "SCN" => {
                    let upper = op.operator.starts_with(|c: char| c.is_ascii_uppercase());
                    let current = if upper { state.stroke } else { state.fill }.space;
                    let inherited = current == Space::Inherited;
                    let count = op.operands.len();
                    let needed = if current == Space::Rgb || (inherited && count == 3) {
                        3
                    } else if current == Space::Cmyk || (inherited && count == 4) {
                        4
                    } else {
                        0
                    };
                    if needed == 0 || !op.operands.iter().all(|o| matches!(o, Object::Number(_))) {
                        continue;
                    }
                    let Some(shade) = gray(op, needed) else {
                        continue;
                    };
                    let level = format_level(shade);
                    if !inherited {
                        rewrite.replace(&data, op, &format!("{level} {}", op.operator));
                    } else if self.analysing {
                        self.consumers.insert((stream, upper));
                    } else if self.keeps(stream, upper, needed) {
                        self.left += 1;
                    } else {
                        // g and G set their own space; the state stays inherited so the next colour is judged the
                        // same way.
                        let own = if upper { "G" } else { "g" };
                        rewrite.replace(&data, op, &format!("{level} {own}"));
                    }
                }
                "Do" if self.analysing => {
                    if let Some(form) = self.form_named(doc, op, resources) {
                        for stroke in [false, true] {
                            let held = if stroke { state.stroke } else { state.fill };
                            if held.space == Space::Inherited {
                                self.edges.insert((stream, form, stroke));
                            } else {
                                self.paints.insert((form, stroke, held));
                            }
                        }
                    }
                }
                "sh" => self.left += 1,
                "BI" => {
                    if let Some(image) = &op.image
                        && !is_gray_inline(image)
                    {
                        self.left += 1;
                    }
                }
                _ => {}
            }
        }
        if !rewrite.changed {
            return;
        }
        rewrite.out.extend_from_slice(&data[rewrite.copied..]);
        self.output.entry(stream).or_insert(rewrite.out);
    }

    fn form_named(
        &mut self,
        doc: &mut Document,
        op: &ContentOperation,
        resources: Option<&Dict>,
    ) -> Option<u32> {
        let Some(Object::Name(xobject)) = op.operands.first() else {
            return None;
        };
        let table = doc.dict_of(resources?, "XObject")?;
        match doc
            .resolve(table.get_bytes(xobject.as_bytes())?)?
            .into_shared()
            .as_ref()
        {
            Object::Stream(form) => Some(form.number),
            _ => None,
        }
    }

    fn space_of(
        &mut self,
        doc: &mut Document,
        op: &ContentOperation,
        resources: Option<&Dict>,
    ) -> Space {
        let Some(Object::Name(space_name)) = op.operands.first() else {
            return Space::Other;
        };
        let text = space_name.text();
        let mut definition = Object::Name(space_name.clone());
        if !matches!(
            text.as_str(),
            "DeviceGray" | "DeviceRGB" | "DeviceCMYK" | "Pattern"
        ) {
            let found = resources
                .and_then(|r| doc.dict_of(r, "ColorSpace"))
                .and_then(|table| table.get_bytes(space_name.as_bytes()).cloned())
                .and_then(|v| doc.resolve(&v).map(|r| r.into_shared()));
            match found {
                Some(object) => definition = (*object).clone(),
                None => {
                    // The colour stays whatever space the caller meant by the name.
                    self.left += 1;
                    return Space::Alien;
                }
            }
        }
        if text == "Pattern" {
            return Space::Other;
        }
        if let Object::Array(items) = &definition
            && let Some(first) = items.first()
            && matches!(doc.resolve(first).as_deref(), Some(Object::Name(n)) if n.is("Pattern"))
        {
            return Space::Other;
        }
        let (family, components) = describe(doc, Some(&definition));
        if matches!(family, Family::Spot | Family::Lab) {
            self.left += 1;
        }
        match family {
            Family::Gray => Space::Gray,
            Family::Rgb => Space::Rgb,
            Family::Cmyk => Space::Cmyk,
            Family::Unknown => Space::Alien,
            _ if components >= 3 => Space::Alien,
            _ => Space::Other,
        }
    }

    // The matte is a colour in the image's space, so it follows the image to gray. Looked up before the image changes: an
    // indexed image's matte is a palette index (11.6.5.3).
    fn matte_gray(
        &mut self,
        doc: &mut Document,
        image: &Dict,
        family: Family,
        components: usize,
    ) -> Option<f64> {
        let soft = match doc.lookup(image, "SMask").as_deref() {
            Some(Object::Stream(s)) => s.clone(),
            _ => return None,
        };
        let matte = match doc
            .lookup(&soft.dict, "Matte")
            .map(|v| v.into_shared())
            .as_deref()
        {
            Some(Object::Array(items)) if items.len() == components => items.clone(),
            _ => return None,
        };
        let values: Vec<f64> = matte
            .iter()
            .map(|i| match doc.resolve(i).as_deref() {
                Some(Object::Number(n)) => n.value(),
                _ => 0.0,
            })
            .collect();
        if family != Family::Indexed {
            let clamped: Vec<f64> = values.iter().map(|v| v.clamp(0.0, 1.0)).collect();
            return Some(luminance(&clamped));
        }
        let mut entry = Dict::new();
        for (key, value) in image.live_entries() {
            if !matches!(key.as_bytes(), b"SMask" | b"Mask" | b"Decode") {
                entry.add(key.clone(), value.clone());
            }
        }
        entry.insert("Width", Object::int(1));
        entry.insert("Height", Object::int(1));
        entry.insert("BitsPerComponent", Object::int(8));
        let index = values[0].clamp(0.0, 255.0) as u8;
        let pixel = to_rgba(doc, &entry, &[index], 1, 1)?;
        Some(f64::from(luminance8(pixel.rgba[0], pixel.rgba[1], pixel.rgba[2])) / 255.0)
    }

    /// The matte has one value per component of the image it belongs to, so a mask that two images use cannot follow just
    /// one of them.
    fn shares_matte(&mut self, doc: &mut Document, image: &Dict) -> bool {
        match doc.lookup(image, "SMask").as_deref() {
            Some(Object::Stream(soft)) => {
                soft.dict.contains_key("Matte")
                    && self.mask_users.get(&soft.number).copied().unwrap_or(0) > 1
            }
            _ => false,
        }
    }

    // Pixels of a JPEG 2000 picture stand for it only in a space they can be read as, and without alpha: the JPEG written
    // back has none. One that drops its alpha under /SMaskInData 0 is left too when the codec's pixels have any. A DCT
    // picture in a space the pixels cannot show, or a CMYK one the codec shows as its inverse, is left as stored too.
    fn decodable(&mut self, doc: &mut Document, dict: &Dict, coded: &str, data: &[u8]) -> bool {
        if coded == "JPXDecode" {
            return mask_in_data(doc, dict) <= 0 && codec_space_readable(doc, dict);
        }
        codec_space_readable(doc, dict)
            && (describe(doc, dict.get("ColorSpace")).0 != Family::Cmyk
                || cmyk_as_shown(doc, dict, data))
    }

    fn gray_image(&mut self, doc: &mut Document, number: u32, stream: &Stream) {
        let dict = &stream.dict;
        let (family, components) = describe(doc, dict.get("ColorSpace"));
        if matches!(family, Family::Gray | Family::Unknown) {
            return;
        }
        let width = doc.integer_of(dict, "Width").unwrap_or(0);
        let height = doc.integer_of(dict, "Height").unwrap_or(0);
        let too_big = width < 1
            || height < 1
            || (width as u64).saturating_mul(height as u64) > MAX_PIXELS as u64;
        let masked = matches!(doc.lookup(dict, "Mask").as_deref(), Some(Object::Array(_)));
        if matches!(family, Family::Spot | Family::Lab)
            || too_big
            || masked
            || self.shares_matte(doc, dict)
        {
            self.left += 1;
            return;
        }
        let (width, height) = (width as usize, height as usize);
        let Some(decoded) = self.budget.data_to_codec(doc, stream) else {
            self.left += 1;
            return;
        };
        let coded = decoded.codec.as_ref().map(|stage| {
            match String::from_utf8_lossy(&stage.filter).as_ref() {
                "DCT" | "DCTDecode" => "DCTDecode".to_string(),
                other => other.to_string(),
            }
        });
        let pixels: Rgba;
        match coded.as_deref() {
            None => {
                let mut plain = Dict::new();
                for (key, value) in dict.live_entries() {
                    if !key.is("SMask") && !key.is("Mask") {
                        plain.add(key.clone(), value.clone());
                    }
                }
                if !self.budget.take(width * height * 4) {
                    self.left += 1;
                    return;
                }
                match to_rgba(doc, &plain, &decoded.data, width, height) {
                    Some(found) => pixels = found,
                    None => {
                        self.left += 1;
                        return;
                    }
                }
            }
            Some(kind @ ("DCTDecode" | "JPXDecode")) => {
                let readable = self.codec.is_some()
                    && !dict.contains_key("Decode")
                    && self.decodable(doc, dict, kind, &decoded.data);
                // The pixels are charged by the size the data declares when that is bigger than the dictionary's.
                let declared = coded_size(&decoded.data, kind).map_or(width * height, |(w, h)| {
                    (w.saturating_mul(h)).max(width * height)
                });
                let image = match self.codec {
                    Some(codec)
                        if readable && declared <= MAX_PIXELS && self.budget.take(declared * 4) =>
                    {
                        codec
                            .decode(
                                &decoded.data,
                                kind,
                                if kind == "JPXDecode" { components } else { 0 },
                            )
                            .filter(|image| kind != "JPXDecode" || opaque(image))
                    }
                    _ => None,
                };
                match image {
                    Some(image) => pixels = image,
                    None => {
                        if self.codec.is_none() {
                            self.needs_codec = true;
                        }
                        self.left += 1;
                        return;
                    }
                }
            }
            Some(_) => {
                self.left += 1;
                return;
            }
        }
        if pixels.width < 1
            || pixels.height < 1
            || pixels.rgba.len() < pixels.width.saturating_mul(pixels.height).saturating_mul(4)
            || pixels.width.saturating_mul(pixels.height) > MAX_PIXELS
        {
            self.left += 1;
            return;
        }
        let count = pixels.width * pixels.height;
        // The gray samples, and for a coded picture the pixels and the JPEG written from them.
        if !self
            .budget
            .take(count * if coded.is_some() { 5 } else { 1 })
        {
            self.left += 1;
            return;
        }
        let matte = self.matte_gray(doc, dict, family, components);
        let gray: Vec<u8> = (0..count)
            .map(|i| {
                luminance8(
                    pixels.rgba[4 * i],
                    pixels.rgba[4 * i + 1],
                    pixels.rgba[4 * i + 2],
                )
            })
            .collect();
        let mut new = Dict::new();
        for (key, value) in dict.live_entries() {
            if !matches!(key.as_bytes(), b"DecodeParms" | b"Decode") {
                new.add(key.clone(), value.clone());
            }
        }
        let data;
        if coded.is_none() {
            data = encode::flate(&gray, LEVEL);
            new.insert("Filter", Object::name("FlateDecode"));
            new.insert("ColorSpace", Object::name("DeviceGray"));
        } else {
            let mut rgba = vec![255u8; count * 4];
            for (i, level) in gray.iter().enumerate() {
                rgba[4 * i..4 * i + 3].fill(*level);
            }
            let Some(codec) = self.codec else {
                return;
            };
            let quality = self.jpeg_quality.clamp(1, 100);
            let Some(jpeg) = codec.encode_jpeg(
                &Rgba {
                    width: pixels.width,
                    height: pixels.height,
                    rgba,
                },
                quality,
            ) else {
                self.left += 1;
                return;
            };
            data = jpeg;
            new.insert("Filter", Object::name("DCTDecode"));
            new.insert("ColorSpace", Object::name("DeviceRGB"));
            new.insert("Width", Object::int(pixels.width as i64));
            new.insert("Height", Object::int(pixels.height as i64));
        }
        new.insert("BitsPerComponent", Object::int(8));
        set_stream(doc, number, new, data);
        if let Some(level) = matte {
            self.set_matte(doc, dict, level, if coded.is_none() { 1 } else { 3 });
        }
        self.images += 1;
    }

    fn set_matte(&mut self, doc: &mut Document, image: &Dict, level: f64, components: usize) {
        let found = doc.lookup(image, "SMask").map(|v| v.into_shared());
        let Some(Object::Stream(soft)) = found.as_deref() else {
            return;
        };
        let soft = soft.clone();
        let mut dict = soft.dict.clone();
        dict.insert(
            "Matte",
            Object::Array(vec![Object::Number(Number::from_f64(level)); components]),
        );
        set_dict(doc, soft.number, &Object::Stream(soft.clone()), dict);
    }
}

/// The streams a page's /Contents names, by object number.
fn content_streams(doc: &mut Document, page: &Dict) -> Vec<u32> {
    let Some(contents) = doc.lookup(page, "Contents").map(|v| v.into_shared()) else {
        return Vec::new();
    };
    let items: Vec<Object> = match &*contents {
        Object::Array(list) => list.clone(),
        other => vec![other.clone()],
    };
    items
        .iter()
        .filter_map(|item| match doc.resolve(item).as_deref() {
            Some(Object::Stream(s)) => Some(s.number),
            _ => None,
        })
        .collect()
}

fn is_gray_inline(image: &InlineImage) -> bool {
    let space = image
        .dictionary
        .get("CS")
        .or_else(|| image.dictionary.get("ColorSpace"));
    matches!(space, Some(Object::Name(n)) if n.is("G") || n.is("DeviceGray"))
        || matches!(image.dictionary.get("IM"), Some(Object::Bool(true)))
        || matches!(image.dictionary.get("ImageMask"), Some(Object::Bool(true)))
}

fn format_level(value: f64) -> String {
    Number::from_f64(value.clamp(0.0, 1.0)).text().to_string()
}

// Luminance of the last n operands as RGB, or of CMYK taken the way the filters do (1 - c)(1 - k).
fn gray(op: &ContentOperation, n: usize) -> Option<f64> {
    if op.operands.len() < n {
        return None;
    }
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        match &op.operands[op.operands.len() - n + i] {
            Object::Number(number) => v.push(number.value().clamp(0.0, 1.0)),
            _ => return None,
        }
    }
    Some(luminance(&v))
}

fn luminance(v: &[f64]) -> f64 {
    match v.len() {
        1 => v[0],
        3 => 0.299 * v[0] + 0.587 * v[1] + 0.114 * v[2],
        _ => (1.0 - v[3]) * (1.0 - (0.299 * v[0] + 0.587 * v[1] + 0.114 * v[2])),
    }
}

fn luminance8(r: u8, g: u8, b: u8) -> u8 {
    ((299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) + 500) / 1000) as u8
}

/// The /SMaskInData of the image: 0 leaves the codestream's alpha out, 1 takes it as straight alpha, 2 as premultiplied.
fn mask_in_data(doc: &mut Document, dict: &Dict) -> i64 {
    doc.integer_of(dict, "SMaskInData").unwrap_or(0)
}

/// Whether the colour space is one the codec's pixels can stand for: absent, or a device, Cal or ICC based space of one,
/// three or four components.
fn codec_space_readable(doc: &mut Document, dict: &Dict) -> bool {
    if doc.lookup(dict, "ColorSpace").is_none() {
        return true;
    }
    matches!(
        describe(doc, dict.get("ColorSpace")).0,
        Family::Gray | Family::Rgb | Family::Cmyk
    )
}

/// True when no pixel has any transparency. With /SMaskInData 0 the alpha is dropped, which only shows the picture as the
/// codecs give it when it has none.
fn opaque(image: &Rgba) -> bool {
    image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| pixel[3] == 255)
}

fn numbers(doc: &mut Document, dict: &Dict, key: &str) -> Option<Vec<f64>> {
    let found = doc.lookup(dict, key)?.into_shared();
    let Object::Array(items) = &*found else {
        return None;
    };
    items
        .iter()
        .map(|i| {
            doc.resolve(i)
                .and_then(|v| v.as_number().map(|n| n.value()))
        })
        .collect()
}

fn inverts(decode: Option<&[f64]>) -> bool {
    decode.is_some_and(|d| d.len() >= 8 && d.chunks(2).take(4).all(|pair| pair == [1.0, 0.0]))
}

// The Adobe marker (APP14) tells a codec that the stored inks are inverted.
fn has_adobe_marker(jpeg: &[u8]) -> bool {
    let mut p = 2;
    while p + 4 <= jpeg.len() && jpeg[p] == 0xFF && jpeg[p + 1] != 0xDA {
        let length = usize::from(jpeg[p + 2]) << 8 | usize::from(jpeg[p + 3]);
        if jpeg[p + 1] == 0xEE
            && length >= 7
            && p + 9 <= jpeg.len()
            && jpeg[p + 4] == b'A'
            && jpeg[p + 5] == b'd'
        {
            return true;
        }
        p += 2 + length;
    }
    false
}

/// True when the codec's pixels of a CMYK picture are what the page shows. A codec shows an Adobe-marked file the way a
/// JPEG file looks and an unmarked one as stored, while the page shows the stored inks after /Decode: the two agree when
/// the marker and a reversing /Decode agree, and are inverses of each other otherwise.
fn cmyk_as_shown(doc: &mut Document, dict: &Dict, jpeg: &[u8]) -> bool {
    let decode = numbers(doc, dict, "Decode");
    let marked = has_adobe_marker(jpeg);
    if inverts(decode.as_deref()) {
        return marked;
    }
    !marked
        && match &decode {
            None => true,
            Some(decode) => default_decode(doc, dict, decode),
        }
}

/// True when `decode` is the /Decode the image's colour space has by default (ISO 32000-1 Table 90): 0 to 1 for every
/// component, 0 to 2^bpc - 1 for an Indexed space, for Lab 0 to 100 and then the /Range of its dictionary, and for
/// ICCBased the profile's /Range when it has 2N numbers.
fn default_decode(doc: &mut Document, image: &Dict, decode: &[f64]) -> bool {
    let (family, components) = describe(doc, image.get("ColorSpace"));
    if let Some(Object::Array(space)) = doc
        .lookup(image, "ColorSpace")
        .map(|v| v.into_shared())
        .as_deref()
        && space.len() > 1
        && matches!(doc.resolve(&space[0]).as_deref(), Some(Object::Name(n)) if n.is("ICCBased"))
        && let Some(Object::Stream(profile)) =
            doc.resolve(&space[1]).map(|v| v.into_shared()).as_deref()
        && let Some(own) = numbers(doc, &profile.dict, "Range")
        && own.len() == 2 * components
    {
        return decode == own.as_slice();
    }
    if family == Family::Indexed {
        let bpc = doc.integer_of(image, "BitsPerComponent").unwrap_or(8);
        return matches!(decode, [low, top] if *low == 0.0 && *top == ((1i64 << bpc.clamp(1, 16)) - 1) as f64);
    }
    if family == Family::Lab
        && let Some(Object::Array(lab)) = doc
            .lookup(image, "ColorSpace")
            .map(|v| v.into_shared())
            .as_deref()
        && lab.len() > 1
    {
        let range = match doc.resolve(&lab[1]).map(|v| v.into_shared()).as_deref() {
            Some(Object::Dict(labs)) => numbers(doc, labs, "Range"),
            _ => None,
        }
        .unwrap_or_else(|| vec![-100.0, 100.0, -100.0, 100.0]);
        return decode.len() == 6
            && decode[0] == 0.0
            && decode[1] == 100.0
            && range.len() >= 4
            && decode[2..] == range[..4];
    }
    decode.chunks(2).all(|pair| pair == [0.0, 1.0])
}
