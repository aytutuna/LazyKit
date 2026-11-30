//! Finds blanks on a page that look like they are meant to be filled in: ruled lines and underscore runs with nothing
//! written on them, small empty squares and circles, empty boxes, rows of boxes (comb fields), and a gap after a label
//! that ends with a colon. It reads the page through the content interpreter, so lines and text inside form XObjects
//! count. Scanned pages with no vector content give nothing; reading their pixels is not done here.

use std::collections::HashSet;

use lazy_pdf_fonts::{
    ContentContext, ContentInterpreter, ContentVisitor, GlyphInfo, PathInfo, PathSegmentKind,
};
use lazy_pdf_syntax::{Document, Page, Rect};

use crate::model::{FieldKind, Form};

const MAX_ITEMS: usize = 200_000;
const THIN: f64 = 1.6;
const TOLERANCE: f64 = 0.6;
const MIN_BLANK: f64 = 36.0;
const LABEL_REACH: f64 = 150.0;
const OVERLAP: f64 = 0.3;

/// A field the detector suggests. Nothing is added until the caller accepts it.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldProposal {
    pub page_index: usize,
    pub rect: Rect,
    pub kind: FieldKind,
    /// A name from the label next to the blank, unique among the form's fields and the other proposals.
    pub name: String,
    pub label: Option<String>,
    /// The number of boxes of a comb field, 0 for any other.
    pub cells: usize,
    pub multiline: bool,
}

struct ScanGlyph {
    bounds: Rect,
    text: String,
}

struct ScanRun {
    bounds: Rect,
    text: String,
    glyphs: Vec<usize>,
}

#[derive(Default)]
struct PageScan {
    glyphs: Vec<ScanGlyph>,
    horizontal: Vec<(f64, f64, f64)>,
    vertical: Vec<(f64, f64, f64)>,
    boxes: Vec<Rect>,
    circles: Vec<Rect>,
}

fn rect(l: f64, b: f64, r: f64, t: f64) -> Rect {
    Rect::new(l, b, r, t)
}

impl ContentVisitor for PageScan {
    fn show_glyph(&mut self, context: &ContentContext, glyph: &GlyphInfo) {
        if self.glyphs.len() < MAX_ITEMS
            && context.state.render_mode != 3
            && !glyph.bounds.is_empty()
            && let Some(text) = glyph.character.unicode.as_ref().filter(|t| !t.is_empty())
        {
            self.glyphs.push(ScanGlyph {
                bounds: glyph.bounds,
                text: text.clone(),
            });
        }
    }

    fn paint_path(&mut self, context: &ContentContext, path: &PathInfo) {
        if !path.fill && !path.stroke {
            return;
        }
        // A filled shape that is not light is a bar or a picture, not an empty box.
        let rgb = context.state.fill_color.rgb();
        let average = (f64::from(rgb.r) + f64::from(rgb.g) + f64::from(rgb.b)) / 3.0;
        let light = !path.fill || path.stroke || average > 217.0;
        let curves = path
            .segments
            .iter()
            .filter(|s| s.kind == PathSegmentKind::Curve)
            .count();
        if (4..=8).contains(&curves)
            && path
                .segments
                .iter()
                .all(|s| s.kind != PathSegmentKind::Line)
        {
            self.circle(&path.bounds);
            return;
        }
        for points in subpaths(&path.segments) {
            if self.horizontal.len() + self.boxes.len() + self.vertical.len() >= MAX_ITEMS {
                return;
            }
            if points.len() == 2 && path.stroke {
                self.line(points[0], points[1]);
            } else if (points.len() == 4 || points.len() == 5)
                && let Some(b) = rectangle(&points)
            {
                self.shape(b, light);
            }
        }
    }
}

fn subpaths(segments: &[lazy_pdf_fonts::PathSegment]) -> Vec<Vec<(f64, f64)>> {
    let mut result: Vec<Vec<(f64, f64)>> = Vec::new();
    for s in segments {
        match s.kind {
            PathSegmentKind::Move => result.push(vec![(s.x1, s.y1)]),
            PathSegmentKind::Line => {
                if let Some(current) = result.last_mut() {
                    current.push((s.x1, s.y1));
                }
            }
            _ => {}
        }
    }
    result
}

fn rectangle(points: &[(f64, f64)]) -> Option<Rect> {
    if points.len() == 5
        && ((points[4].0 - points[0].0).abs() > TOLERANCE
            || (points[4].1 - points[0].1).abs() > TOLERANCE)
    {
        return None;
    }
    let four = &points[..4];
    let min = |f: fn(&(f64, f64)) -> f64| four.iter().map(f).fold(f64::MAX, f64::min);
    let max = |f: fn(&(f64, f64)) -> f64| four.iter().map(f).fold(f64::MIN, f64::max);
    let b = rect(min(|p| p.0), min(|p| p.1), max(|p| p.0), max(|p| p.1));
    let corners = four.iter().all(|p| {
        ((p.0 - b.left).abs() <= TOLERANCE || (p.0 - b.right).abs() <= TOLERANCE)
            && ((p.1 - b.bottom).abs() <= TOLERANCE || (p.1 - b.top).abs() <= TOLERANCE)
    });
    corners.then_some(b)
}

impl PageScan {
    fn line(&mut self, a: (f64, f64), b: (f64, f64)) {
        if (a.1 - b.1).abs() <= TOLERANCE && (a.0 - b.0).abs() >= 8.0 {
            self.horizontal
                .push(((a.1 + b.1) / 2.0, a.0.min(b.0), a.0.max(b.0)));
        } else if (a.0 - b.0).abs() <= TOLERANCE && (a.1 - b.1).abs() >= 8.0 {
            self.vertical
                .push(((a.0 + b.0) / 2.0, a.1.min(b.1), a.1.max(b.1)));
        }
    }

    fn shape(&mut self, b: Rect, light: bool) {
        if b.height() <= THIN && b.width() >= 8.0 {
            self.horizontal
                .push(((b.bottom + b.top) / 2.0, b.left, b.right));
        } else if b.width() <= THIN && b.height() >= 8.0 {
            self.vertical
                .push(((b.left + b.right) / 2.0, b.bottom, b.top));
        } else if light && b.width() >= 5.0 && b.height() >= 5.0 {
            self.boxes.push(b);
        }
    }

    fn circle(&mut self, b: &Rect) {
        if (5.0..=24.0).contains(&b.width()) && (b.width() - b.height()).abs() <= 0.15 * b.width() {
            self.circles.push(*b);
        }
    }

    /// Glyphs in drawing order cut into runs: a new run starts on another line or after a gap wider than half the line
    /// height.
    fn runs(&self) -> Vec<ScanRun> {
        let mut runs = Vec::new();
        let mut current: Vec<usize> = Vec::new();
        let flush = |current: &mut Vec<usize>, runs: &mut Vec<ScanRun>, glyphs: &[ScanGlyph]| {
            if current.is_empty() {
                return;
            }
            let min = |f: fn(&Rect) -> f64| {
                current
                    .iter()
                    .map(|&i| f(&glyphs[i].bounds))
                    .fold(f64::MAX, f64::min)
            };
            let max = |f: fn(&Rect) -> f64| {
                current
                    .iter()
                    .map(|&i| f(&glyphs[i].bounds))
                    .fold(f64::MIN, f64::max)
            };
            let bounds = rect(
                min(|r| r.left),
                min(|r| r.bottom),
                max(|r| r.right),
                max(|r| r.top),
            );
            runs.push(ScanRun {
                bounds,
                text: current.iter().map(|&i| glyphs[i].text.as_str()).collect(),
                glyphs: std::mem::take(current),
            });
        };
        for (index, g) in self.glyphs.iter().enumerate() {
            if let Some(&last_index) = current.last() {
                let last = &self.glyphs[last_index].bounds;
                let height = last.height().max(g.bounds.height());
                let same_line =
                    ((last.bottom + last.top) / 2.0 - (g.bounds.bottom + g.bounds.top) / 2.0).abs()
                        <= 0.4 * height;
                let gap = g.bounds.left - last.right;
                if !same_line || gap > 0.5 * height || gap < -height {
                    flush(&mut current, &mut runs, &self.glyphs);
                }
            }
            current.push(index);
        }
        flush(&mut current, &mut runs, &self.glyphs);
        runs
    }
}

struct Candidate {
    rect: Rect,
    kind: FieldKind,
    label_right: bool,
    label: Option<String>,
    cells: usize,
    multiline: bool,
}

impl Candidate {
    fn new(rect: Rect, kind: FieldKind, label_right: bool) -> Candidate {
        Candidate {
            rect,
            kind,
            label_right,
            label: None,
            cells: 0,
            multiline: false,
        }
    }
}

/// The blanks of every page.
pub fn detect(doc: &mut Document) -> Vec<FieldProposal> {
    let form = Form::read(doc);
    let mut names: HashSet<String> = form.fields.iter().map(|f| f.name.clone()).collect();
    let pages = doc.pages();
    let mut all = Vec::new();
    for page in pages.iter() {
        all.extend(detect_page(doc, page, &form, &mut names));
    }
    all
}

/// The blanks of one page.
pub fn detect_one(doc: &mut Document, page_index: usize) -> Vec<FieldProposal> {
    let form = Form::read(doc);
    let mut names: HashSet<String> = form.fields.iter().map(|f| f.name.clone()).collect();
    let pages = doc.pages();
    match pages.get(page_index) {
        Some(page) => detect_page(doc, page, &form, &mut names),
        None => Vec::new(),
    }
}

fn detect_page(
    doc: &mut Document,
    page: &Page,
    form: &Form,
    names: &mut HashSet<String>,
) -> Vec<FieldProposal> {
    let mut scan = PageScan::default();
    ContentInterpreter::new(doc, &mut scan).run_page(page);
    let runs = scan.runs();
    let crop = page.crop_box(doc);
    let taken: Vec<Rect> = form
        .fields
        .iter()
        .flat_map(|f| f.widgets.iter())
        .filter(|w| w.page_index == page.index as i64)
        .map(|w| w.rect)
        .collect();

    let mut candidates: Vec<Candidate> = Vec::new();
    boxes(&scan, &crop, &mut candidates);
    let mut lines = scan.horizontal.clone();
    lines.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (y, x1, x2) in lines {
        if x2 - x1 < MIN_BLANK || x2 - x1 > 0.95 * crop.width() || closed(&scan, y, x1, x2) {
            continue;
        }
        let label = label_for(&runs, &rect(x1, y, x2, y + 14.0), false);
        if label.is_none() && x2 - x1 > 300.0 {
            continue;
        }
        let height = match label {
            None => 16.0,
            Some(l) => (l.bounds.height() * 1.3).clamp(14.0, 22.0),
        };
        candidates.push(Candidate::new(
            rect(x1, y + 1.0, x2, y + 1.0 + height),
            FieldKind::Text,
            false,
        ));
    }
    underscores(&scan, &runs, &mut candidates);
    colons(&runs, &crop, &mut candidates);

    let mut accepted: Vec<FieldProposal> = Vec::new();
    let mut rects = taken;
    for c in candidates {
        if rects.iter().any(|r| covers(r, &c.rect)) || occupied(&scan, &c.rect) {
            continue;
        }
        rects.push(c.rect);
        let label = c
            .label
            .clone()
            .or_else(|| label_for(&runs, &c.rect, c.label_right).map(|r| r.text.clone()));
        accepted.push(FieldProposal {
            page_index: page.index,
            rect: c.rect,
            kind: c.kind,
            name: unique(names, label.as_deref(), c.kind),
            label: clean(label.as_deref()),
            cells: c.cells,
            multiline: c.multiline,
        });
    }
    accepted.sort_by(|a, b| {
        b.rect
            .top
            .total_cmp(&a.rect.top)
            .then(a.rect.left.total_cmp(&b.rect.left))
    });
    accepted
}

fn boxes(scan: &PageScan, crop: &Rect, candidates: &mut Vec<Candidate>) {
    let all: Vec<Rect> = scan
        .boxes
        .iter()
        .filter(|b| b.width() <= 0.95 * crop.width() && b.height() <= 0.6 * crop.height())
        .copied()
        .collect();
    let combs = comb_rows(&all);
    let mut used: Vec<Rect> = Vec::new();
    for (r, cells, members) in combs {
        let mut c = Candidate::new(r, FieldKind::Text, false);
        c.cells = cells;
        candidates.push(c);
        used.extend(members);
    }
    for b in all.iter().filter(|b| !used.contains(b)) {
        let max = b.width().max(b.height());
        if max <= 30.0 && (b.width() - b.height()).abs() <= 0.3 * max {
            candidates.push(Candidate::new(*b, FieldKind::CheckBox, true));
        } else if b.width() >= 24.0 && b.height() >= 9.0 {
            let mut c = Candidate::new(*b, FieldKind::Text, false);
            c.cells = inner_cells(scan, b);
            c.multiline = b.height() >= 36.0;
            candidates.push(c);
        }
    }
    for circle in &scan.circles {
        candidates.push(Candidate::new(*circle, FieldKind::Radio, true));
    }
}

// Three or more boxes of one size side by side are the cells of one comb field.
fn comb_rows(boxes: &[Rect]) -> Vec<(Rect, usize, Vec<Rect>)> {
    let mut rows = Vec::new();
    let mut small: Vec<Rect> = boxes
        .iter()
        .filter(|b| (6.0..=30.0).contains(&b.width()) && (8.0..=40.0).contains(&b.height()))
        .copied()
        .collect();
    small.sort_by(|a, b| {
        a.bottom
            .total_cmp(&b.bottom)
            .then(a.left.total_cmp(&b.left))
    });
    let mut run: Vec<Rect> = Vec::new();
    let end = |run: &mut Vec<Rect>, rows: &mut Vec<(Rect, usize, Vec<Rect>)>| {
        if run.len() >= 3 {
            rows.push((
                rect(
                    run[0].left,
                    run[0].bottom,
                    run[run.len() - 1].right,
                    run[0].top,
                ),
                run.len(),
                run.clone(),
            ));
        }
        run.clear();
    };
    for b in small {
        if let Some(last) = run.last() {
            let next = (b.bottom - last.bottom).abs() <= 0.8
                && (b.top - last.top).abs() <= 0.8
                && (b.width() - last.width()).abs() <= 1.0
                && (-1.5..=3.0).contains(&(b.left - last.right));
            if !next {
                end(&mut run, &mut rows);
            }
        }
        run.push(b);
    }
    end(&mut run, &mut rows);
    rows
}

// Vertical rules standing evenly inside a wide box divide it into cells.
fn inner_cells(scan: &PageScan, b: &Rect) -> usize {
    let mut inside: Vec<f64> = scan
        .vertical
        .iter()
        .filter(|v| {
            v.0 > b.left + 2.0 && v.0 < b.right - 2.0 && v.1 <= b.bottom + 2.0 && v.2 >= b.top - 2.0
        })
        .map(|v| v.0)
        .collect();
    inside.sort_by(f64::total_cmp);
    if inside.len() < 2 {
        return 0;
    }
    let cell = b.width() / (inside.len() + 1) as f64;
    let even = inside
        .iter()
        .enumerate()
        .all(|(i, x)| (x - (b.left + cell * (i + 1) as f64)).abs() <= 0.15 * cell);
    if even { inside.len() + 1 } else { 0 }
}

// A ruled line closed in on both sides is the bottom of a cell, not an underline.
fn closed(scan: &PageScan, y: f64, x1: f64, x2: f64) -> bool {
    scan.vertical
        .iter()
        .any(|v| (v.0 - x1).abs() <= 2.0 && v.1 <= y + 2.0 && v.2 >= y + 8.0)
        && scan
            .vertical
            .iter()
            .any(|v| (v.0 - x2).abs() <= 2.0 && v.1 <= y + 2.0 && v.2 >= y + 8.0)
}

fn underscores(scan: &PageScan, runs: &[ScanRun], candidates: &mut Vec<Candidate>) {
    for run in runs {
        let mut i = 0;
        while i < run.glyphs.len() {
            let first_text = &scan.glyphs[run.glyphs[i]].text;
            let mark = first_text.chars().next().unwrap_or(' ');
            let mut j = i;
            while j < run.glyphs.len() && scan.glyphs[run.glyphs[j]].text == *first_text {
                j += 1;
            }
            if (mark == '_' && j - i >= 4) || (mark == '.' && j - i >= 8) {
                let first = scan.glyphs[run.glyphs[i]].bounds;
                let last = scan.glyphs[run.glyphs[j - 1]].bounds;
                let r = rect(
                    first.left,
                    first.bottom,
                    last.right,
                    first.bottom + 14.0f64.max(first.height()),
                );
                let before: String = run.glyphs[..i]
                    .iter()
                    .map(|&g| scan.glyphs[g].text.as_str())
                    .collect();
                let mut c = Candidate::new(r, FieldKind::Text, false);
                c.label = (!before.trim().is_empty()).then_some(before);
                candidates.push(c);
            }
            i = j;
        }
    }
}

fn vertical(a: &Rect, b: &Rect) -> bool {
    a.top.min(b.top) - a.bottom.max(b.bottom) >= 0.4 * a.height().min(b.height())
}

fn colons(runs: &[ScanRun], crop: &Rect, candidates: &mut Vec<Candidate>) {
    for run in runs {
        let text = run.text.trim();
        if !text.ends_with(':') || text.chars().count() > 32 || text.matches(' ').count() > 3 {
            continue;
        }
        let next = runs
            .iter()
            .filter(|r| r.bounds.left > run.bounds.right && vertical(&r.bounds, &run.bounds))
            .min_by(|a, b| a.bounds.left.total_cmp(&b.bounds.left));
        let start = run.bounds.right + 4.0;
        let end = match next {
            None => (crop.right - 24.0).min(start + 200.0),
            Some(n) => n.bounds.left - 4.0,
        };
        if end - start < MIN_BLANK {
            continue;
        }
        let height = 14.0f64.max(run.bounds.height() + 2.0);
        let mut c = Candidate::new(
            rect(
                start,
                run.bounds.bottom - 1.0,
                end,
                run.bounds.bottom - 1.0 + height,
            ),
            FieldKind::Text,
            false,
        );
        c.label = Some(run.text.clone());
        candidates.push(c);
    }
}

// The text a blank belongs to: on its own line before it (after it for a check box or radio button), else just above
// it.
fn label_for<'a>(runs: &'a [ScanRun], r: &Rect, to_right: bool) -> Option<&'a ScanRun> {
    let beside = runs
        .iter()
        .filter(|run| {
            vertical(&run.bounds, r) && !run.text.trim().is_empty() && !run.text.contains("____")
        })
        .map(|run| {
            (
                run,
                if to_right {
                    run.bounds.left - r.right
                } else {
                    r.left - run.bounds.right
                },
            )
        })
        .filter(|(_, gap)| (-2.0..=LABEL_REACH).contains(gap))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(run, _)| run);
    if beside.is_some() {
        return beside;
    }
    runs.iter()
        .filter(|run| {
            run.bounds.bottom >= r.top - 2.0
                && run.bounds.bottom - r.top <= 18.0
                && run.bounds.left >= r.left - 10.0
                && run.bounds.left <= r.right
                && !run.text.trim().is_empty()
        })
        .min_by(|a, b| a.bounds.bottom.total_cmp(&b.bounds.bottom))
}

fn covers(existing: &Rect, candidate: &Rect) -> bool {
    let common = existing.intersect(candidate);
    if common.is_empty() {
        return false;
    }
    common.width() * common.height()
        > OVERLAP
            * (existing.width() * existing.height()).min(candidate.width() * candidate.height())
}

// Text printed in the blank means it is already filled, or that this is not a blank at all.
fn occupied(scan: &PageScan, r: &Rect) -> bool {
    let inner = Rect {
        left: r.left + 1.0,
        bottom: r.bottom + 1.0,
        right: r.right - 1.0,
        top: r.top - 1.0,
    };
    if inner.is_empty() {
        return false;
    }
    scan.glyphs.iter().any(|g| {
        let first = g.text.trim().chars().next();
        let (cx, cy) = (
            (g.bounds.left + g.bounds.right) / 2.0,
            (g.bounds.bottom + g.bounds.top) / 2.0,
        );
        first.is_some_and(|c| c != '_' && c != '.')
            && inner.left <= cx
            && cx <= inner.right
            && inner.bottom <= cy
            && cy <= inner.top
    })
}

fn clean(label: Option<&str>) -> Option<String> {
    let label = label?;
    let replaced = label.replace('_', " ");
    let trimmed = replaced.trim().trim_matches([':', '.', ' ']);
    let text = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        None
    } else {
        Some(text.chars().take(60).collect())
    }
}

fn unique(names: &mut HashSet<String>, label: Option<&str>, kind: FieldKind) -> String {
    let base = clean(label)
        .map(|c| c.replace('.', " "))
        .unwrap_or_else(|| {
            match kind {
                FieldKind::CheckBox => "Check",
                FieldKind::Radio => "Radio",
                _ => "Text",
            }
            .to_string()
        });
    let mut name = base.clone();
    let mut n = 2;
    while !names.insert(name.clone()) {
        name = format!("{base}{n}");
        n += 1;
    }
    name
}
