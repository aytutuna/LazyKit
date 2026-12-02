//! Text a reader cannot see: white on a page that is blank under it, covered by a picture painted later, fully
//! transparent, too small to read or outside the page or the clip (reported only), and text in render mode 3, which may
//! be an OCR layer and goes only on request.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use lazy_pdf_fonts::{
    ContentContext, ContentVisitor, GlyphInfo, ImageInfo, PathInfo, ShadingInfo, parse_content,
};
use lazy_pdf_syntax::{Document, Object, ReadError, Rect};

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
}

struct Paint {
    bounds: Rect,
    light: bool,
    image: bool,
    order: usize,
}

#[derive(Default)]
struct Scan {
    glyphs: Vec<Glyph>,
    paints: Vec<Paint>,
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
        });
    }

    fn paint_path(&mut self, context: &ContentContext, path: &PathInfo) {
        if !path.fill || self.paints.len() >= MAX_PAINTS {
            return;
        }
        let rgb = context.state.fill_color.rgb();
        let order = self.order;
        self.order += 1;
        self.paints.push(Paint {
            bounds: path.bounds,
            light: rgb.r >= LIGHT && rgb.g >= LIGHT && rgb.b >= LIGHT,
            image: false,
            order,
        });
    }

    fn paint_image(&mut self, _: &ContentContext, image: &ImageInfo) {
        if self.paints.len() < MAX_PAINTS {
            let order = self.order;
            self.order += 1;
            self.paints.push(Paint {
                bounds: image.bounds,
                light: false,
                image: !image.is_mask && !image.dictionary.contains_key("SMask"),
                order,
            });
        }
    }

    fn paint_shading(&mut self, _: &ContentContext, shading: &ShadingInfo) {
        if self.paints.len() < MAX_PAINTS {
            let order = self.order;
            self.order += 1;
            self.paints.push(Paint {
                bounds: shading.bounds,
                light: false,
                image: false,
                order,
            });
        }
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

fn scan_pages(doc: &mut Document, budget: &Budget) -> Vec<Scan> {
    let scan = Rc::new(RefCell::new(Scan::default()));
    let mut pages: Vec<Scan> = Vec::new();
    run_pages(
        doc,
        false,
        &scan,
        budget,
        |_, _, _| {},
        |visitor, _| pages.push(std::mem::take(visitor)),
    );
    pages
}

/// The runs of text a reader cannot see (hidden) and the runs in render mode 3 (invisible); a run is one text-showing
/// operator. A page is only judged when its glyph and paint lists fit; past the caps the rest is not looked at.
pub fn count(doc: &mut Document, budget: &Budget) -> (usize, usize) {
    let mut hidden: HashSet<(usize, (u32, usize))> = HashSet::new();
    let mut invisible: HashSet<(usize, (u32, usize))> = HashSet::new();
    let mut shown: HashSet<(usize, (u32, usize))> = HashSet::new();
    let pages = scan_pages(doc, budget);
    for (index, scan) in pages.iter().enumerate() {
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

/// The shows whose every glyph is hidden: covered by a picture painted later, white where nothing is under it, fully
/// transparent, too small to read or outside the page or the clip. A show with one glyph a reader can see stays, as
/// does text in render modes 3 and 7, vertical text, and a show in a form that is hidden where it is drawn once and not
/// where it is drawn again. The value is the kerning number that stands in the place of the show.
fn hidden_runs(doc: &mut Document, budget: &Budget) -> HashMap<RunKey, Option<f64>> {
    let mut runs: HashMap<RunKey, Option<f64>> = HashMap::new();
    let pages = scan_pages(doc, budget);
    for (index, scan) in pages.iter().enumerate() {
        let images: Vec<&Paint> = scan.paints.iter().filter(|p| p.image).collect();
        for show in shows(&scan.glyphs) {
            let (form, op) = show[0].run;
            let mut removable = true;
            let mut total = 0.0;
            let mut scale = 0.0;
            for glyph in show {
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
                if glyph.mode == 3
                    || glyph.mode == 7
                    || glyph.vertical
                    || !(covered || blank || glyph.unseen)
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
