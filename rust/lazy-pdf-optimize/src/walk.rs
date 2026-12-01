//! A walk of every page and its current appearances that remembers which resource dictionaries it reached. What a
//! dictionary lists but the walk never reached may be used by content nobody ran (soft mask groups, other appearance
//! states, Type 3 glyph procedures, forms past the interpreter's limits), so callers must treat it as unseen. A
//! dictionary shared with content that did not run counts as unseen too. `complete` is false when no such reading can
//! be trusted.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use lazy_pdf_fonts::{
    ContentContext, ContentInterpreter, ContentVisitor, FormInfo, GlyphInfo, ImageInfo, Matrix,
    PathInfo, parse_content_limited,
};
use lazy_pdf_syntax::{Dict, Document, Object, Stream};
use lazy_pdf_text::appearances;

use crate::budget::Budget;
use crate::edit::name;
use crate::graph::objects;
use crate::locate::{Loc, each_located, page_resources, resources_of};

/// The interpreter runs nothing of a form past these.
const MAX_FORM_SIZE: usize = 64 << 20;
const MAX_FORM_OPERATIONS: usize = 1_000_000;
/// What a page's contents are read up to.
const MAX_CONTENT_SIZE: usize = 256 << 20;

/// The lowest resolution an image has anywhere it is painted, in pixels per inch along each side: the use that
/// stretches it most decides how many pixels it needs.
#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub dpi_x: f64,
    pub dpi_y: f64,
}

#[derive(Default)]
pub struct Walk {
    pub complete: bool,
    reached: HashSet<Loc>,
    unrun: HashSet<Loc>,
    forms: HashSet<u32>,
    /// Where each image XObject (by object number) is painted.
    pub images: HashMap<u32, Placement>,
    /// The codes each font dictionary (as written) shows, the CID for a composite font.
    pub codes: Vec<(Dict, HashSet<i64>)>,
}

#[derive(Default)]
struct Collector {
    user_unit: f64,
    bases: Vec<Matrix>,
    pattern_bases: HashMap<u32, Option<Matrix>>,
    entered: Vec<u32>,
    withheld: Vec<Arc<Object>>,
    images: HashMap<u32, Placement>,
    codes: HashMap<Vec<u8>, (Dict, HashSet<i64>)>,
}

fn same_scale(a: &Option<Matrix>, b: &Option<Matrix>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => {
            (x.a - y.a).abs() < 1e-6
                && (x.b - y.b).abs() < 1e-6
                && (x.c - y.c).abs() < 1e-6
                && (x.d - y.d).abs() < 1e-6
        }
        (None, None) => true,
        _ => false,
    }
}

impl Collector {
    // The interpreter runs a tiling pattern's cell once per run, against the base matrix of the first stream that
    // paints with it (8.7.3).
    fn note_pattern(&mut self, pattern: &Option<Arc<Object>>) {
        let Some(shared) = pattern else {
            return;
        };
        let Object::Stream(stream) = &**shared else {
            return;
        };
        if stream
            .dict
            .get("PatternType")
            .and_then(Object::as_number)
            .and_then(|n| n.whole())
            != Some(1)
        {
            return;
        }
        let from = self.bases.last().copied();
        match self.pattern_bases.get(&stream.number) {
            None => {
                self.pattern_bases.insert(stream.number, from);
            }
            Some(first) => {
                if !same_scale(first, &from) {
                    self.withheld.push(shared.clone());
                }
            }
        }
    }
}

// The visitor the interpreter holds for the whole walk, while the walk changes the collector between pages.
struct Shared(Rc<RefCell<Collector>>);

impl ContentVisitor for Shared {
    fn show_glyph(&mut self, context: &ContentContext, glyph: &GlyphInfo) {
        self.0.borrow_mut().show_glyph(context, glyph);
    }

    fn paint_path(&mut self, context: &ContentContext, path: &PathInfo) {
        self.0.borrow_mut().paint_path(context, path);
    }

    fn paint_image(&mut self, context: &ContentContext, image: &ImageInfo) {
        self.0.borrow_mut().paint_image(context, image);
    }

    fn begin_form(&mut self, context: &ContentContext, form: &FormInfo) {
        self.0.borrow_mut().begin_form(context, form);
    }

    fn end_form(&mut self, context: &ContentContext, form: &FormInfo) {
        self.0.borrow_mut().end_form(context, form);
    }
}

impl ContentVisitor for Collector {
    fn show_glyph(&mut self, _: &ContentContext, glyph: &GlyphInfo) {
        let mut key = Vec::new();
        glyph.font.dictionary.write_to(&mut key);
        let entry = self
            .codes
            .entry(key)
            .or_insert_with(|| (glyph.font.dictionary.clone(), HashSet::new()));
        entry.1.insert(if glyph.font.is_composite() {
            glyph.character.cid
        } else {
            glyph.character.code
        });
    }

    fn paint_path(&mut self, context: &ContentContext, path: &PathInfo) {
        if path.fill {
            self.note_pattern(&context.state.fill_color.pattern.clone());
        }
        if path.stroke {
            self.note_pattern(&context.state.stroke_color.pattern.clone());
        }
    }

    fn paint_image(&mut self, _: &ContentContext, image: &ImageInfo) {
        let Some(shared) = &image.stream else {
            return;
        };
        let Object::Stream(stream) = &**shared else {
            return;
        };
        if image.is_mask {
            return;
        }
        let m = image.matrix;
        let across = m.a.hypot(m.b) * self.user_unit;
        let down = m.c.hypot(m.d) * self.user_unit;
        if across < 1e-6 || down < 1e-6 {
            return;
        }
        let entry = self.images.entry(stream.number).or_insert(Placement {
            dpi_x: f64::MAX,
            dpi_y: f64::MAX,
        });
        entry.dpi_x = entry.dpi_x.min(image.width as f64 * 72.0 / across);
        entry.dpi_y = entry.dpi_y.min(image.height as f64 * 72.0 / down);
    }

    fn begin_form(&mut self, _: &ContentContext, form: &FormInfo) {
        self.bases.push(form.matrix);
        if let Object::Stream(stream) = &*form.stream
            && !self.entered.contains(&stream.number)
        {
            self.entered.push(stream.number);
        }
    }

    fn end_form(&mut self, _: &ContentContext, _: &FormInfo) {
        self.bases.pop();
    }
}

/// Whether the interpreter runs the stream as content of its own: a form (a stream with a /BBox and no /Subtype
/// counts as one) or a tiling pattern.
pub fn is_form(doc: &mut Document, stream: &Stream) -> bool {
    let subtype = name(doc, &stream.dict, "Subtype");
    subtype.as_deref() == Some("Form")
        || (subtype.is_none() && stream.dict.contains_key("BBox"))
        || doc.integer_of(&stream.dict, "PatternType") == Some(1)
}

impl Walk {
    pub fn reached(&self, resources: &Loc) -> bool {
        self.reached.contains(resources) && !self.unrun.contains(resources)
    }

    pub fn run(doc: &mut Document, budget: &Budget) -> Walk {
        let mut walk = Walk {
            complete: true,
            ..Walk::default()
        };
        if !charge_font_streams(doc, budget) {
            walk.complete = false;
            return walk;
        }
        // What each run needs from the document is read first, so that one interpreter, with the fonts it has read,
        // serves every page.
        struct Job {
            page: lazy_pdf_syntax::Page,
            user_unit: f64,
            forms: Vec<(Arc<Object>, Matrix)>,
        }
        let mut jobs = Vec::new();
        let pages = doc.pages();
        for page in pages.iter() {
            let page_loc = page_resources(doc, page.reference.number);
            if let Some((loc, _)) = &page_loc {
                walk.reached.insert(loc.clone());
            }
            if !readable(doc, page, budget) {
                walk.complete = false;
            }
            let forms = appearances(doc, page)
                .into_iter()
                .map(|(form, matrix)| {
                    (
                        borrow_resources(&form, page_loc.as_ref().map(|(_, d)| d)),
                        matrix,
                    )
                })
                .collect();
            jobs.push(Job {
                page: page.clone(),
                user_unit: page.user_unit(doc),
                forms,
            });
            if budget.limit() == 0 {
                walk.complete = false;
                break;
            }
        }
        let shared = Rc::new(RefCell::new(Collector::default()));
        let mut visitor = Shared(shared.clone());
        let mut truncated = false;
        {
            let mut interpreter = ContentInterpreter::new(doc, &mut visitor);
            for job in &jobs {
                {
                    let mut collector = shared.borrow_mut();
                    collector.user_unit = job.user_unit;
                    collector.pattern_bases.clear();
                }
                interpreter.run_page(&job.page);
                truncated |= interpreter.is_truncated();
                for (form, matrix) in &job.forms {
                    shared.borrow_mut().pattern_bases.clear();
                    interpreter.run_form(form, Some(*matrix));
                    truncated |= interpreter.is_truncated();
                }
            }
        }
        if truncated {
            walk.complete = false;
        }
        let mut collector = std::mem::take(&mut *shared.borrow_mut());
        walk.forms = collector.entered.iter().copied().collect();
        walk.images = std::mem::take(&mut collector.images);
        walk.codes = collector.codes.into_values().collect();
        for number in &collector.entered {
            let Some(form) = doc.get(*number) else {
                continue;
            };
            let Object::Stream(stream) = &*form else {
                continue;
            };
            if let Some((loc, _)) = resources_of(doc, &Loc::object(*number), &stream.dict) {
                walk.reached.insert(loc);
            }
            match form_data(doc, stream, budget) {
                Some(data) => {
                    if parse_content_limited(&data, MAX_FORM_OPERATIONS).is_err() {
                        walk.complete = false;
                    }
                }
                None => walk.complete = false,
            }
        }
        for shared in std::mem::take(&mut collector.withheld) {
            walk.withhold(doc, &shared, budget);
        }

        let groups = soft_mask_groups(doc);
        for (number, value) in objects(doc) {
            if let Object::Stream(stream) = &*value
                && is_form(doc, stream)
                && (!walk.forms.contains(&number) || groups.contains(&number))
            {
                walk.withhold(doc, &value, budget);
            }
        }
        // Glyph procedures are never run, so their resources and their caller's are both unseen.
        let mut type3: Vec<(Loc, Dict)> = Vec::new();
        for (number, value) in objects(doc) {
            each_located(number, &value, &mut |d, loc| {
                if d.get("Subtype").is_some() {
                    type3.push((loc.clone(), d.clone()));
                }
            });
        }
        for (loc, dict) in type3 {
            if name(doc, &dict, "Subtype").as_deref() != Some("Type3") {
                continue;
            }
            if let Some((own, _)) = resources_of(doc, &loc, &dict) {
                walk.unrun.insert(own);
            } else if let Some(procs) = doc.dict_of(&dict, "CharProcs") {
                for (_, entry) in procs.live_entries() {
                    let Some(proc) = doc.resolve(entry).map(|v| v.into_shared()) else {
                        continue;
                    };
                    if let Object::Stream(s) = &*proc
                        && uses_resources(doc, s, budget)
                    {
                        walk.complete = false;
                    }
                }
            }
        }
        walk
    }

    fn withhold(&mut self, doc: &mut Document, value: &Object, budget: &Budget) {
        let Object::Stream(stream) = value else {
            return;
        };
        let owner = Loc::object(stream.number);
        if let Some((loc, _)) = resources_of(doc, &owner, &stream.dict) {
            self.unrun.insert(loc);
        } else if uses_resources(doc, stream, budget) {
            self.complete = false;
        }
    }
}

// An appearance without /Resources runs in the page's (7.8.3), which the interpreter does not know for a form run on
// its own.
pub(crate) fn borrow_resources(form: &Arc<Object>, page: Option<&Dict>) -> Arc<Object> {
    let Object::Stream(stream) = &**form else {
        return form.clone();
    };
    let Some(borrowed) = page else {
        return form.clone();
    };
    if stream.dict.contains_key("Resources") {
        return form.clone();
    }
    let mut copy = stream.clone();
    copy.dict
        .insert("Resources", Object::Dict(borrowed.clone()));
    Arc::new(Object::Stream(copy))
}

fn readable(doc: &mut Document, page: &lazy_pdf_syntax::Page, budget: &Budget) -> bool {
    let dict = page.dict(doc);
    let Some(contents) = doc.lookup(&dict, "Contents").map(|v| v.into_shared()) else {
        return true;
    };
    let items: Vec<Object> = match &*contents {
        Object::Array(list) => list.clone(),
        other => vec![other.clone()],
    };
    let mut room = MAX_CONTENT_SIZE.min(budget.limit());
    for item in &items {
        let Some(part) = doc.resolve(item).map(|v| v.into_shared()) else {
            continue;
        };
        let Object::Stream(stream) = &*part else {
            continue;
        };
        match doc.stream_data_limited(stream, room, false) {
            Ok(data) => {
                budget.spend(data.len());
                room = room.saturating_sub(data.len() + 1);
            }
            Err(_) => return false,
        }
    }
    true
}

// A soft mask group is never run, so a form that is also painted may be drawn in this other use at a size nobody
// measured.
fn soft_mask_groups(doc: &mut Document) -> HashSet<u32> {
    let mut groups = HashSet::new();
    let mut masks: Vec<Dict> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, _| {
            if d.contains_key("SMask") {
                masks.push(d.clone());
            }
        });
    }
    for dict in masks {
        let Some(mask) = doc.dict_of(&dict, "SMask") else {
            continue;
        };
        if let Some(Object::Ref(r)) = mask.get("G")
            && let Some(group) = doc.get(r.number)
            && matches!(&*group, Object::Stream(_))
        {
            groups.insert(r.number);
        }
    }
    groups
}

// Whether content that never ran names a font, XObject or graphics state, which it would look up in its caller's
// resources.
fn uses_resources(doc: &mut Document, stream: &Stream, budget: &Budget) -> bool {
    let Some(data) = form_data(doc, stream, budget) else {
        return true;
    };
    match parse_content_limited(&data, MAX_FORM_OPERATIONS) {
        Ok(ops) => ops
            .iter()
            .any(|op| matches!(op.operator.as_str(), "Tf" | "Do" | "gs")),
        Err(_) => true,
    }
}

fn form_data(doc: &mut Document, stream: &Stream, budget: &Budget) -> Option<Vec<u8>> {
    let data = doc
        .stream_data_limited(stream, MAX_FORM_SIZE.min(budget.limit()), false)
        .ok()?;
    budget.spend(data.len());
    Some(data)
}

// The interpreter reads every font's program, ToUnicode map and encoding itself, once for each font it meets. Charging
// those streams here, once each, bounds that work by the budget: a file of many fonts that expand cannot ask for more.
pub(crate) fn charge_font_streams(doc: &mut Document, budget: &Budget) -> bool {
    const KEYS: [&str; 6] = [
        "ToUnicode",
        "FontFile",
        "FontFile2",
        "FontFile3",
        "CIDToGIDMap",
        "Encoding",
    ];
    let mut numbers: Vec<u32> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, _| {
            for key in KEYS {
                if let Some(Object::Ref(r)) = d.get(key) {
                    numbers.push(r.number);
                }
            }
        });
    }
    let mut seen = HashSet::new();
    for number in numbers {
        if !seen.insert(number) {
            continue;
        }
        if let Some(shared) = doc.get(number)
            && let Object::Stream(stream) = &*shared
        {
            let _ = budget.data(doc, stream);
        }
        if budget.limit() == 0 {
            return false;
        }
    }
    true
}
