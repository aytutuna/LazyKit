//! Text a reader cannot see: white on a page that is blank under it, covered by a picture painted later, fully
//! transparent, too small to read or outside the page or the clip (reported only), and text in render mode 3, which may
//! be an OCR layer and goes only on request.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use lazy_pdf_fonts::{
    ContentContext, ContentVisitor, GlyphInfo, ImageInfo, PathInfo, ShadingInfo, parse_content,
};
use lazy_pdf_syntax::{Dict, Document, Object, ReadError, Rect};

use crate::budget::Budget;
use crate::edit::name;
use crate::graph::objects;
use crate::sanitize::pages::run_pages;
use crate::sanitize::replace_contents;

const MAX_GLYPHS: usize = 100_000;
const MAX_PAINTS: usize = 20_000;
const LIGHT: u8 = 247;
const LEGIBLE: f64 = 1.0;

struct Glyph {
    run: (u32, usize),
    bounds: Rect,
    white: bool,
    unseen: bool,
    mode: i64,
    order: usize,
    advance: f64,
    scale: f64,
    vertical: bool,
    element: usize,
    offset: usize,
    plain_white: bool,
}

struct Paint {
    bounds: Rect,
    light: bool,
    image: bool,
    order: usize,
}

// Everything that puts ink on the page, for the judging that removal depends on: what a picture covers (only a picture
// that is fully opaque, upright and not clipped by anything but rectangles covers anything) and what a light glyph could be
// seen against.
struct Solid {
    bounds: Rect,
    light: bool,
    order: usize,
    cover: Option<Rect>,
}

const PLAIN_SPACES: [&str; 6] = [
    "DeviceGray",
    "DeviceRGB",
    "DeviceCMYK",
    "CalGray",
    "CalRGB",
    "ICCBased",
];

fn plain_light(color: &lazy_pdf_fonts::PdfColor) -> bool {
    let rgb = color.rgb();
    PLAIN_SPACES.contains(&color.space.family.as_str())
        && rgb.r >= LIGHT
        && rgb.g >= LIGHT
        && rgb.b >= LIGHT
}

#[derive(Default)]
struct Scan {
    glyphs: Vec<Glyph>,
    paints: Vec<Paint>,
    solids: Vec<Solid>,
    /// Set when a cap was reached, so that the lists are not the whole page.
    capped: bool,
    /// The first glyph in a clipping render mode: what it clips is not known, so no picture after it counts as covering.
    clip_text: Option<usize>,
    order: usize,
}

fn form_of(context: &ContentContext) -> u32 {
    match context.forms.last().map(|f| &**f) {
        Some(Object::Stream(s)) => s.number,
        _ => 0,
    }
}

impl ContentVisitor for Scan {
    fn show_glyph(&mut self, context: &ContentContext, glyph: &GlyphInfo) {
        if self.glyphs.len() >= MAX_GLYPHS {
            self.capped = true;
            return;
        }
        let state = &context.state;
        let paint = state.render_mode & 3;
        let color = if paint == 1 {
            &state.stroke_color
        } else {
            &state.fill_color
        };
        let rgb = color.rgb();
        let white = rgb.r >= LIGHT && rgb.g >= LIGHT && rgb.b >= LIGHT;
        let alpha = match paint {
            1 => state.stroke_alpha,
            2 => state.fill_alpha.max(state.stroke_alpha),
            _ => state.fill_alpha,
        };
        let bounds = glyph.bounds;
        let clip = state.clip;
        let unseen = alpha <= 0.0
            || bounds.width().max(bounds.height()) < LEGIBLE
            || clip.is_empty()
            || bounds.right < clip.left
            || bounds.left > clip.right
            || bounds.top < clip.bottom
            || bounds.bottom > clip.top;
        let order = self.order;
        self.order += 1;
        if state.render_mode >= 4 && self.clip_text.is_none() {
            self.clip_text = Some(order);
        }
        self.glyphs.push(Glyph {
            run: (form_of(context), context.operator_index),
            bounds,
            white,
            unseen,
            mode: state.render_mode,
            order,
            advance: glyph.advance,
            scale: state.font_size * state.horizontal_scale,
            vertical: glyph.font.is_vertical,
            element: glyph.element,
            offset: glyph.offset,
            plain_white: white && PLAIN_SPACES.contains(&color.space.family.as_str()),
        });
    }

    fn paint_path(&mut self, context: &ContentContext, path: &PathInfo) {
        if !path.fill && !path.stroke {
            return;
        }
        let order = self.order;
        self.order += 1;
        if path.fill {
            if self.paints.len() < MAX_PAINTS {
                let rgb = context.state.fill_color.rgb();
                self.paints.push(Paint {
                    bounds: path.bounds,
                    light: rgb.r >= LIGHT && rgb.g >= LIGHT && rgb.b >= LIGHT,
                    image: false,
                    order,
                });
            } else {
                self.capped = true;
            }
        }
        if self.solids.len() >= MAX_PAINTS {
            self.capped = true;
            return;
        }
        let light = (!path.fill || plain_light(&context.state.fill_color))
            && (!path.stroke || plain_light(&context.state.stroke_color));
        self.solids.push(Solid {
            bounds: if path.stroke {
                path.ink_bounds
            } else {
                path.bounds
            },
            light,
            order,
            cover: None,
        });
    }

    fn paint_image(&mut self, context: &ContentContext, image: &ImageInfo) {
        if self.paints.len() >= MAX_PAINTS || self.solids.len() >= MAX_PAINTS {
            self.capped = true;
            return;
        }
        let order = self.order;
        self.order += 1;
        self.paints.push(Paint {
            bounds: image.bounds,
            light: false,
            image: !image.is_mask && !image.dictionary.contains_key("SMask"),
            order,
        });
        let state = &context.state;
        let opaque = context.forms.is_empty()
            && !image.is_mask
            && state.fill_alpha >= 1.0
            && matches!(state.blend_mode.as_str(), "Normal" | "Compatible")
            && state.soft_mask.is_none()
            && state.clip_exact
            && image.matrix.is_upright()
            && image.optional_content.is_none()
            && !context
                .marked
                .iter()
                .any(|m| m.optional_content.is_some() || m.tag == "OC")
            && !["Mask", "SMask", "SMaskInData"]
                .iter()
                .any(|k| image.dictionary.contains_key(k));
        self.solids.push(Solid {
            bounds: image.bounds,
            light: false,
            order,
            cover: opaque.then(|| image.bounds.intersect(&state.clip)),
        });
    }

    fn paint_shading(&mut self, _: &ContentContext, shading: &ShadingInfo) {
        if self.paints.len() >= MAX_PAINTS || self.solids.len() >= MAX_PAINTS {
            self.capped = true;
            return;
        }
        let order = self.order;
        self.order += 1;
        self.paints.push(Paint {
            bounds: shading.bounds,
            light: false,
            image: false,
            order,
        });
        self.solids.push(Solid {
            bounds: shading.bounds,
            light: false,
            order,
            cover: None,
        });
    }
}

fn contains(b: &Rect, x: f64, y: f64) -> bool {
    x >= b.left && x <= b.right && y >= b.bottom && y <= b.top
}

fn holds(outer: &Rect, inner: &Rect) -> bool {
    inner.left >= outer.left - 0.5
        && inner.right <= outer.right + 0.5
        && inner.bottom >= outer.bottom - 0.5
        && inner.top <= outer.top + 0.5
}

// What each page and, when asked, the appearances shown on it paint, with whether any of those runs was cut short.
fn scan_pages(doc: &mut Document, budget: &Budget, with_appearances: bool) -> Vec<(Scan, bool)> {
    let scan = Rc::new(RefCell::new(Scan::default()));
    let mut pages: Vec<(Scan, bool)> = Vec::new();
    run_pages(
        doc,
        with_appearances,
        &scan,
        budget,
        |_, _, _| {},
        |visitor, _, cut| pages.push((std::mem::take(visitor), cut)),
    );
    pages
}

/// The runs of text a reader cannot see (hidden) and the runs in render mode 3 (invisible); a run is one text-showing
/// operator. A page is only judged when its glyph and paint lists fit; past the caps the rest is not looked at.
pub fn count(doc: &mut Document, budget: &Budget) -> (usize, usize) {
    let mut hidden: HashSet<(usize, (u32, usize))> = HashSet::new();
    let mut invisible: HashSet<(usize, (u32, usize))> = HashSet::new();
    let mut shown: HashSet<(usize, (u32, usize))> = HashSet::new();
    let pages = scan_pages(doc, budget, false);
    for (index, (scan, _)) in pages.iter().enumerate() {
        let images: Vec<&Paint> = scan.paints.iter().filter(|p| p.image).collect();
        for glyph in &scan.glyphs {
            let key = (index, glyph.run);
            if glyph.mode == 3 {
                invisible.insert(key);
                continue;
            }
            if glyph.mode == 7 {
                continue;
            }
            if !glyph.unseen {
                shown.insert(key);
            }
            if hidden.contains(&key) {
                continue;
            }
            let cx = (glyph.bounds.left + glyph.bounds.right) / 2.0;
            let cy = (glyph.bounds.bottom + glyph.bounds.top) / 2.0;
            let covered = images
                .iter()
                .any(|p| p.order > glyph.order && holds(&p.bounds, &glyph.bounds));
            let blank = !covered
                && glyph.white
                && !scan
                    .paints
                    .iter()
                    .any(|p| p.order < glyph.order && !p.light && contains(&p.bounds, cx, cy));
            if covered || blank {
                hidden.insert(key);
            }
        }
        for glyph in &scan.glyphs {
            let key = (index, glyph.run);
            if glyph.unseen && glyph.mode != 3 && glyph.mode != 7 && !shown.contains(&key) {
                hidden.insert(key);
            }
        }
    }
    (hidden.len(), invisible.len())
}

// The distance a hidden show covered, as the kerning number that moves the text by as much (positive moves left, in
// thousandths of the size).
fn distance(advance: f64, scale: f64) -> f64 {
    round4(-advance * 1000.0 / scale)
}

fn round4(value: f64) -> f64 {
    (value * 1e4).round() / 1e4
}

// What stands in the place of a hidden show so that the text after it does not move; a TJ also moved by its own numbers.
fn advance_text(mut n: f64, op: &lazy_pdf_fonts::ContentOperation) -> String {
    if op.operator == "TJ"
        && let [Object::Array(items)] = op.operands.as_slice()
    {
        let sum: f64 = items
            .iter()
            .filter_map(|i| i.as_number())
            .fold(0.0, |total, i| total + i.value());
        n += sum;
    }
    n = round4(n);
    if n == 0.0 || !n.is_finite() {
        return String::new();
    }
    let text = format!("{n:.4}");
    format!("[{}] TJ", text.trim_end_matches('0').trim_end_matches('.'))
}

type RunKey = (u32, usize, usize);

// The glyphs of each show: one operator's glyphs follow each other, and a form drawn twice shows the same operator
// twice, so a run of glyphs ends where the position in the operator's strings does not go on.
fn shows(glyphs: &[Glyph]) -> Vec<&[Glyph]> {
    let mut shows = Vec::new();
    let mut start = 0;
    for i in 1..=glyphs.len() {
        let goes_on = i < glyphs.len()
            && glyphs[i].run == glyphs[i - 1].run
            && (glyphs[i].element, glyphs[i].offset)
                > (glyphs[i - 1].element, glyphs[i - 1].offset);
        if !goes_on && i > start {
            shows.push(&glyphs[start..i]);
            start = i;
        }
    }
    shows
}

/// The shows that are certainly hidden, which is less than the shows [`count`] reports: every glyph is fully
/// transparent, too small to read or outside the page or the clip; or covered by a picture painted later that is fully
/// opaque, upright, not masked, in the normal blend, not on a layer and clipped by nothing but rectangles; or white in a
/// plain colour space with nothing inked under it on a page without annotations. Text in the render modes 3 to 7,
/// vertical text, a page that hit a cap or was cut short, and a form unless every drawing of it on every page and
/// annotation was walked (and the file has no Type 3 font) are left. A show in a form that is hidden in one drawing and
/// not in another stays. The value is the kerning number that stands in the place of the show.
fn hidden_runs(doc: &mut Document, budget: &Budget) -> HashMap<RunKey, Option<f64>> {
    let mut runs: HashMap<RunKey, Option<f64>> = HashMap::new();
    let pages = doc.pages();
    let scans = scan_pages(doc, budget, true);
    let mut annotated = Vec::new();
    for page in pages.iter().take(scans.len()) {
        let dict = page.dict(doc);
        annotated.push(matches!(
            doc.lookup(&dict, "Annots").map(|v| v.into_shared()).as_deref(),
            Some(Object::Array(items)) if !items.is_empty()
        ));
    }
    let mut has_type3 = false;
    for (_, value) in crate::graph::objects(doc) {
        crate::graph::each_dict(&value, &mut |d| {
            has_type3 |= matches!(d.get("Subtype"), Some(Object::Name(n)) if n.is("Type3"));
        });
    }
    let complete = scans.len() == pages.len()
        && scans.iter().all(|(scan, cut)| !scan.capped && !cut)
        && !has_type3;
    let unwalked = unwalked_forms(doc);
    for (index, (scan, cut)) in scans.iter().enumerate() {
        let page_ok = !scan.capped && !cut;
        for show in shows(&scan.glyphs) {
            let (form, op) = show[0].run;
            let mut removable = if form == 0 {
                page_ok
            } else {
                complete && !unwalked.contains(&form)
            };
            let mut total = 0.0;
            let mut scale = 0.0;
            for glyph in show {
                if !certain(scan, glyph, annotated[index])
                    || glyph.scale.is_nan()
                    || glyph.scale <= 0.0
                {
                    removable = false;
                }
                total += glyph.advance;
                scale = glyph.scale;
            }
            // A show of a page is judged once; a show of a form on every page and every time the form is drawn.
            let key = (form, if form == 0 { index } else { 0 }, op);
            let moved = removable.then(|| distance(total, scale));
            match runs.get(&key) {
                None => {
                    runs.insert(key, moved);
                }
                Some(known) if *known != moved => {
                    runs.insert(key, None);
                }
                _ => {}
            }
        }
    }
    runs
}

// The forms an annotation keeps for a look that is not shown (its down and rollover looks, the other states) are never
// walked, and neither are the forms they draw.
fn unwalked_forms(doc: &mut Document) -> HashSet<u32> {
    let mut annotations: Vec<Dict> = Vec::new();
    for (_, value) in crate::graph::objects(doc) {
        crate::graph::each_dict(&value, &mut |d| {
            if d.contains_key("AP") {
                annotations.push(d.clone());
            }
        });
    }
    let mut found: HashSet<u32> = HashSet::new();
    let mut queue: Vec<u32> = Vec::new();
    fn add(doc: &mut Document, value: &Object, found: &mut HashSet<u32>, queue: &mut Vec<u32>) {
        if let Some(resolved) = doc.resolve(value).map(|v| v.into_shared())
            && let Object::Stream(s) = &*resolved
            && found.insert(s.number)
        {
            queue.push(s.number);
        }
    }
    for annotation in &annotations {
        let Some(looks) = doc.dict_of(annotation, "AP") else {
            continue;
        };
        let normal = looks
            .get("N")
            .and_then(|n| doc.resolve(n))
            .map(|v| v.into_shared());
        let shown = match normal.as_deref() {
            Some(Object::Stream(s)) => Some(s.number),
            Some(Object::Dict(states)) => doc.name_of(annotation, "AS").and_then(|state| {
                let state = String::from_utf8_lossy(&state).into_owned();
                let entry = states.get(&state)?;
                match doc.resolve(entry).map(|v| v.into_shared()).as_deref() {
                    Some(Object::Stream(s)) => Some(s.number),
                    _ => None,
                }
            }),
            _ => None,
        };
        for (_, value) in looks.entries() {
            let Some(entry) = doc.resolve(value).map(|v| v.into_shared()) else {
                continue;
            };
            match &*entry {
                Object::Dict(many) => {
                    for (_, member) in many.entries() {
                        let number = match doc.resolve(member).map(|v| v.into_shared()).as_deref() {
                            Some(Object::Stream(s)) => Some(s.number),
                            _ => None,
                        };
                        if number.is_none() || number != shown {
                            add(doc, member, &mut found, &mut queue);
                        }
                    }
                }
                Object::Stream(s) if Some(s.number) != shown => {
                    add(doc, value, &mut found, &mut queue)
                }
                _ => {}
            }
        }
    }
    while let Some(number) = queue.pop() {
        let Some(form) = doc.get(number) else {
            continue;
        };
        let Object::Stream(stream) = &*form else {
            continue;
        };
        let Some(resources) = doc.dict_of(&stream.dict, "Resources") else {
            continue;
        };
        let Some(xobjects) = doc.dict_of(&resources, "XObject") else {
            continue;
        };
        for (_, value) in xobjects.entries() {
            add(doc, value, &mut found, &mut queue);
        }
    }
    found
}

fn certain(scan: &Scan, glyph: &Glyph, annotated: bool) -> bool {
    if !(0..=2).contains(&glyph.mode) || glyph.vertical {
        return false;
    }
    if glyph.unseen {
        return true;
    }
    let b = &glyph.bounds;
    let covered = scan.solids.iter().any(|p| {
        p.cover.is_some_and(|c| {
            p.order > glyph.order
                && scan.clip_text.is_none_or(|clip| p.order < clip)
                && b.left >= c.left
                && b.right <= c.right
                && b.bottom >= c.bottom
                && b.top <= c.top
        })
    });
    covered
        || (glyph.plain_white
            && !annotated
            && !scan.solids.iter().any(|p| {
                p.order < glyph.order
                    && !p.light
                    && p.bounds.left <= b.right
                    && p.bounds.right >= b.left
                    && p.bounds.bottom <= b.top
                    && p.bounds.top >= b.bottom
            }))
}

/// Takes the hidden shows out of pages and forms; returns how many went.
pub fn strip_hidden(doc: &mut Document, budget: &Budget) -> Result<usize, ReadError> {
    let runs = hidden_runs(doc, budget);
    let mut by_place: BTreeMap<(u32, usize), Vec<(usize, f64)>> = BTreeMap::new();
    for ((form, page, op), moved) in runs {
        if let Some(moved) = moved {
            by_place
                .entry((form, if form == 0 { page } else { 0 }))
                .or_default()
                .push((op, moved));
        }
    }
    let mut removed = 0;
    let pages = doc.pages();
    let pages: Vec<_> = pages.iter().collect();
    for ((form, page), mut shows) in by_place {
        shows.sort_by_key(|s| s.0);
        let stream = if form == 0 {
            None
        } else {
            match doc.get(form).as_deref() {
                Some(Object::Stream(s)) => Some(s.clone()),
                _ => continue,
            }
        };
        let data = match &stream {
            None => {
                let Some(page) = pages.get(page) else {
                    continue;
                };
                crate::sanitize::page_data(doc, page, budget)?
            }
            Some(s) => budget.data(doc, s).ok_or_else(|| {
                ReadError::new(
                    lazy_pdf_syntax::Problem::Unsupported,
                    "A form could not be read, so the hidden text could not be removed; nothing was removed.",
                )
            })?,
        };
        let operations = parse_content(&data);
        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        for (index, moved) in shows {
            let Some(op) = operations.get(index) else {
                continue;
            };
            let advance = advance_text(moved, op);
            let text = match op.operator.as_str() {
                "'" if advance.is_empty() => "T*".to_string(),
                "'" => format!("T* {advance}"),
                "\"" if advance.is_empty() => replacement(op),
                "\"" => format!("{} {advance}", replacement(op)),
                _ => advance,
            };
            edits.push((op.start, op.end, text));
        }
        if edits.is_empty() {
            continue;
        }
        let mut output = Vec::with_capacity(data.len());
        let mut position = 0;
        for (start, end, text) in &edits {
            output.extend_from_slice(&data[position..*start]);
            output.extend(text.chars().map(|c| c as u8));
            position = *end;
        }
        output.extend_from_slice(&data[position..]);
        match &stream {
            None => {
                let number = pages[page].reference.number;
                replace_contents(doc, number, &output);
            }
            Some(s) => crate::sanitize::set_data(doc, form, s, &output),
        }
        removed += edits.len();
    }
    Ok(removed)
}

/// Takes the text objects whose every show is in render mode 3 out of pages and forms; returns how many shows went.
pub fn strip(doc: &mut Document, budget: &Budget) -> Result<usize, ReadError> {
    let mut removed = 0;
    let pages = doc.pages();
    for page in pages.iter() {
        let data = crate::sanitize::page_data(doc, page, budget)?;
        if let Some((rebuilt, n)) = rewrite(&data) {
            removed += n;
            replace_contents(doc, page.reference.number, &rebuilt);
        }
    }
    for (number, value) in objects(doc) {
        let Object::Stream(stream) = &*value else {
            continue;
        };
        if name(doc, &stream.dict, "Subtype").as_deref() != Some("Form") {
            continue;
        }
        let Some(data) = budget.data(doc, stream) else {
            return Err(ReadError::new(
                lazy_pdf_syntax::Problem::Unsupported,
                "A form could not be read, so the invisible text could not be removed; nothing was removed.",
            ));
        };
        if let Some((rebuilt, n)) = rewrite(&data) {
            removed += n;
            crate::sanitize::set_data(doc, number, stream, &rebuilt);
        }
    }
    Ok(removed)
}

fn rewrite(data: &[u8]) -> Option<(Vec<u8>, usize)> {
    if !data.windows(2).any(|w| w == b"Tr") {
        return None;
    }
    let operations = parse_content(data);
    let mut saved: Vec<i64> = Vec::new();
    let mut mode = 0i64;
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut segment: Vec<(usize, usize, String, i64)> = Vec::new();
    let mut in_text = false;
    for op in &operations {
        match op.operator.as_str() {
            "q" => saved.push(mode),
            "Q" if !saved.is_empty() => mode = saved.pop().unwrap_or(0),
            "Tr" => {
                if let Some(m) = op.number(0) {
                    mode = m as i64;
                }
            }
            "BT" => {
                in_text = true;
                segment.clear();
            }
            "Tj" | "TJ" | "'" | "\"" if in_text => {
                segment.push((op.start, op.end, replacement(op), mode));
            }
            "ET" => {
                in_text = false;
                if !segment.is_empty() && segment.iter().all(|s| s.3 == 3) {
                    for (start, end, text, _) in &segment {
                        edits.push((*start, *end, text.clone()));
                    }
                }
                segment.clear();
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return None;
    }
    let mut output = Vec::with_capacity(data.len());
    let mut position = 0;
    for (start, end, text) in &edits {
        if *start < position || *end > data.len() {
            continue;
        }
        output.extend_from_slice(&data[position..*start]);
        output.extend(text.chars().map(|c| c as u8));
        position = *end;
    }
    output.extend_from_slice(&data[position..]);
    Some((output, edits.len()))
}

// The line moves of ' and " stay, so text that follows is placed where it was.
fn replacement(op: &lazy_pdf_fonts::ContentOperation) -> String {
    match op.operator.as_str() {
        "'" => "T*".into(),
        "\"" if op.operands.len() >= 3 => {
            let n = op.operands.len();
            format!("{} Tw {} Tc T*", op.operands[n - 3], op.operands[n - 2])
        }
        "\"" => "T*".into(),
        _ => String::new(),
    }
}
