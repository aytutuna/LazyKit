//! Walks a page and records what meets the marks, per content stream and operator index: glyphs, paths, images,
//! shadings and the marked content that held them. What it meets under a soft mask, with a pattern, in optional
//! content or in a Type 3 font it does not take out: `unhandled` says so, and the page is refused.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lazy_pdf_fonts::{
    ContentContext, ContentVisitor, FormInfo, GlyphInfo, GraphicsState, ImageInfo, Ink,
    MarkedContent, Matrix, PathInfo, PdfColor, ShadingInfo,
};
use lazy_pdf_syntax::{Dict, Object, Rect};

use super::geometry::{self, MarkArea, Pt};
use super::paths;

pub enum Edit {
    Delete,
    /// Text around the operation, which stays in place: a clip with a hole in it for a shading.
    Surround {
        before: String,
        after: String,
    },
    /// Glyphs to cut out of the strings of one show operator: (element, offset) to (length, kerning that stands in).
    Text(BTreeMap<(usize, usize), (usize, f64)>),
    Image {
        image: Arc<Object>,
        areas: Vec<MarkArea>,
        matrix: Matrix,
    },
    /// A painted or clipping path to remove, and the polygons left of it outside the marks (none for a path that
    /// goes whole).
    Path {
        clips: bool,
        ctm: Matrix,
        remains: Vec<Vec<Pt>>,
    },
}

/// One content stream in use: the page, or a form as it is painted at one place.
#[derive(Default)]
pub struct Node {
    pub form: Option<Arc<Object>>,
    pub edits: BTreeMap<usize, Edit>,
    pub children: BTreeMap<usize, usize>,
    pub dirty_marked: BTreeMap<usize, Dict>,
}

struct Open {
    node: usize,
    op: usize,
    tag: String,
    properties: Option<Dict>,
    mcid: Option<i64>,
}

pub struct Scan {
    areas: Vec<MarkArea>,
    pub nodes: Vec<Node>,
    stack: Vec<usize>,
    open: Vec<Open>,
    pub glyphs: usize,
    pub images: usize,
    pub paths: usize,
    /// Something under a mark is painted through a soft mask, a pattern, optional content or a Type 3 font.
    pub unhandled: bool,
    /// A glyph whose ink could not be placed: its outline could not be read whole.
    pub unknown_ink: bool,
    /// How many times each form or picture (by object number) has something cut out of it.
    pub edited: HashMap<u32, i64>,
    /// Painted items per page-level MCID, and how many of them were removed.
    pub marked: HashMap<i64, (i64, i64)>,
}

impl Scan {
    pub fn new(areas: Vec<MarkArea>) -> Scan {
        Scan {
            areas,
            nodes: vec![Node::default()],
            stack: vec![0],
            open: Vec::new(),
            glyphs: 0,
            images: 0,
            paths: 0,
            unhandled: false,
            unknown_ink: false,
            edited: HashMap::new(),
            marked: HashMap::new(),
        }
    }

    fn current(&self) -> usize {
        *self.stack.last().unwrap_or(&0)
    }

    pub fn has_edits(&self, node: usize) -> bool {
        let n = &self.nodes[node];
        !n.edits.is_empty()
            || !n.dirty_marked.is_empty()
            || n.children.values().any(|&c| self.has_edits(c))
    }

    // A soft mask (11.6.5.2) or a pattern (8.7) paints through a shape the scan does not enter, and optional content
    // (8.11) can hide what is under a mark from the viewer while it stays in the file. Taking the shape out would not
    // take out what they hold.
    fn guard(&mut self, context: &ContentContext, fill: bool, stroke: bool, optional: bool) {
        let state: &GraphicsState = &context.state;
        let risky = |c: &PdfColor| c.pattern.is_some() || c.pattern_name.is_some();
        if state.soft_mask.is_some()
            || (fill && risky(&state.fill_color))
            || (stroke && risky(&state.stroke_color))
            || optional
            || context.optional_content().is_some()
        {
            self.unhandled = true;
        }
    }

    fn count(&mut self, removed: bool) {
        let current = self.current();
        let _ = current;
        if removed {
            // A description of the text in a sequence that lost some of it would give it away.
            for o in &self.open {
                // Whatever else the properties hold, a description among it is not known to be free of the removed
                // text; /OC is a layer and means nothing else.
                if let Some(p) = &o.properties
                    && o.tag != "OC"
                {
                    self.nodes[o.node].dirty_marked.insert(o.op, p.clone());
                }
            }
        }
        // The structure tree names the sequences of the page itself; what a form paints belongs to the one that
        // calls it.
        if let Some(mcid) = self
            .open
            .iter()
            .rev()
            .find(|o| o.node == 0 && o.mcid.is_some())
            .and_then(|o| o.mcid)
        {
            let e = self.marked.entry(mcid).or_insert((0, 0));
            e.0 += 1;
            e.1 += i64::from(removed);
        }
    }

    // A stroke reaches the width of the line times the largest stretch of the matrix, further at a miter join and
    // past a square cap (8.4.3).
    fn grown(path: &PathInfo, state: &GraphicsState) -> lazy_pdf_syntax::Rect {
        let m = &state.ctm;
        let sum = m.a * m.a + m.b * m.b + m.c * m.c + m.d * m.d;
        let det = m.a * m.d - m.b * m.c;
        let stretch = ((sum + (sum * sum - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt();
        let join = if state.line_join == 0 && path.segments.len() > 2 {
            state.miter_limit.max(1.0)
        } else {
            1.0
        };
        let grow = state.line_width.max(0.0) * stretch / 2.0 * join.max(std::f64::consts::SQRT_2);
        let b = path.bounds;
        lazy_pdf_syntax::Rect {
            left: b.left - grow,
            bottom: b.bottom - grow,
            right: b.right + grow,
            top: b.top + grow,
        }
    }
}

fn covers(outer: &lazy_pdf_syntax::Rect, inner: &lazy_pdf_syntax::Rect) -> bool {
    outer.left <= inner.left
        && outer.bottom <= inner.bottom
        && outer.right >= inner.right
        && outer.top >= inner.top
}

impl ContentVisitor for Scan {
    fn show_glyph(&mut self, context: &ContentContext, glyph: &GlyphInfo) {
        let font = &glyph.font;
        // A procedure paints where it pleases (9.6.5), so its glyphs are not told apart by their boxes.
        if font.is_type3() {
            self.unhandled = true;
            self.count(false);
            return;
        }
        match glyph_hit(glyph, &self.areas, stroke_reach(&context.state)) {
            Some(true) => {}
            Some(false) => {
                self.count(false);
                return;
            }
            // The embedded program gives no ink for it and the font states no box: where it paints is not known.
            None => {
                self.unknown_ink = true;
                self.count(false);
                return;
            }
        }
        self.count(true);
        self.glyphs += 1;
        let state = &context.state;
        self.guard(
            context,
            matches!(state.render_mode, 0 | 2 | 4 | 6),
            matches!(state.render_mode, 1 | 2 | 5 | 6),
            false,
        );
        let scale = if font.is_vertical {
            state.font_size
        } else {
            state.font_size * state.horizontal_scale
        };
        let adjust = if scale == 0.0 {
            0.0
        } else {
            -glyph.advance * 1000.0 / scale
        };
        let node = self.current();
        let edit = self.nodes[node]
            .edits
            .entry(context.operator_index)
            .or_insert_with(|| Edit::Text(BTreeMap::new()));
        if let Edit::Text(removed) = edit {
            removed.insert(
                (glyph.element, glyph.offset),
                (glyph.character.length, adjust),
            );
        }
    }

    fn paint_path(&mut self, context: &ContentContext, path: &PathInfo) {
        let paints = path.fill || path.stroke;
        if !(paints || path.clips) {
            return;
        }
        let mut path = path.clone();
        if path.stroke {
            path.ink_bounds = Scan::grown(&path, &context.state);
        }
        let hit: Vec<&MarkArea> = self
            .areas
            .iter()
            .filter(|a| paths::meets(&path, a))
            .collect();
        if hit.is_empty() {
            if paints {
                self.count(false);
            }
            return;
        }
        // A rectangle that only clips and holds every mark shows no shape; one with an edge inside a mark, or the
        // clip of anything else, can be the marked shape itself.
        if !paints
            && let Some(clip) = paths::axis_rectangle(&path)
            && hit.iter().all(|a| covers(&clip, &a.bounds))
        {
            return;
        }
        let hit: Vec<MarkArea> = hit.into_iter().cloned().collect();
        self.count(true);
        self.paths += 1;
        let state = &context.state;
        if paints {
            self.guard(context, path.fill, path.stroke, false);
        }
        let refs: Vec<&MarkArea> = hit.iter().collect();
        let mut remains: Vec<Vec<Pt>> = Vec::new();
        if state.ctm.invert().is_some() {
            if path.clips {
                remains = paths::outside(&path, &refs);
            } else if path.fill
                && !path.stroke
                && state.fill_color.pattern.is_none()
                && state.fill_color.pattern_name.is_none()
                && state.soft_mask.is_none()
                && let Some(rect) = paths::axis_rectangle(&path)
            {
                remains = paths::around(&rect, &refs);
            }
        }
        let node = self.current();
        self.nodes[node].edits.insert(
            context.operator_index,
            Edit::Path {
                clips: path.clips,
                ctm: state.ctm,
                remains,
            },
        );
    }

    fn paint_image(&mut self, context: &ContentContext, image: &ImageInfo) {
        let square = geometry::corners(&image.matrix, 0.0, 0.0, 1.0, 1.0);
        let hit: Vec<MarkArea> = self
            .areas
            .iter()
            .filter(|a| geometry::overlaps(&square, a))
            .cloned()
            .collect();
        if hit.is_empty() {
            self.count(false);
            return;
        }
        self.count(true);
        self.images += 1;
        self.guard(
            context,
            image.is_mask,
            false,
            image.optional_content.is_some(),
        );
        let node = self.current();
        let Some(stream) = image.stream.clone() else {
            self.nodes[node]
                .edits
                .insert(context.operator_index, Edit::Delete);
            return;
        };
        // The cut makes copies of the masks too, so a second holder of one still names the original.
        if let Object::Stream(s) = &*stream {
            *self.edited.entry(s.number).or_insert(0) += 1;
        }
        // The masks are counted by the caller that has the document (see `count_masks`).
        self.nodes[node].edits.insert(
            context.operator_index,
            Edit::Image {
                image: stream,
                areas: hit,
                matrix: image.matrix,
            },
        );
    }

    fn paint_shading(&mut self, context: &ContentContext, shading: &ShadingInfo) {
        if !self
            .areas
            .iter()
            .any(|a| geometry::meets(&shading.bounds, a))
        {
            return;
        }
        self.guard(context, false, false, false);
        let node = self.current();
        let kind = shading
            .shading
            .as_dict()
            .and_then(|d| d.get("ShadingType"))
            .and_then(|t| t.as_number())
            .and_then(|n| n.whole());
        // Mesh and function shadings carry their samples in the file, and the clip hole hides them without removing
        // them.
        if !matches!(kind, Some(2) | Some(3)) {
            self.count(true);
            self.paths += 1;
            self.nodes[node]
                .edits
                .insert(context.operator_index, Edit::Delete);
            return;
        }
        let Some(back) = context.state.ctm.invert() else {
            return;
        };
        self.count(true);
        let everything = geometry::corners(&back, -1e6, -1e6, 1e6, 1e6);
        let mut path = String::from("q\n");
        paths::polygon_text(&mut path, &everything);
        for a in &self.areas {
            let hole: Vec<Pt> = a.points.iter().map(|p| back.transform(p.0, p.1)).collect();
            paths::polygon_text(&mut path, &hole);
        }
        path.push_str("W* n\n");
        self.nodes[node].edits.insert(
            context.operator_index,
            Edit::Surround {
                before: path,
                after: "\nQ".to_string(),
            },
        );
    }

    fn begin_marked(&mut self, context: &ContentContext, marked: &MarkedContent) {
        self.open.push(Open {
            node: self.current(),
            op: context.operator_index,
            tag: marked.tag.clone(),
            properties: marked.properties.clone(),
            mcid: marked.mcid,
        });
    }

    fn end_marked(&mut self, _: &ContentContext, _: &MarkedContent) {
        self.open.pop();
    }

    fn begin_form(&mut self, context: &ContentContext, form: &FormInfo) {
        let child = self.nodes.len();
        self.nodes.push(Node {
            form: Some(form.stream.clone()),
            ..Node::default()
        });
        let parent = self.current();
        self.nodes[parent]
            .children
            .insert(context.operator_index, child);
        self.stack.push(child);
    }

    fn end_form(&mut self, _: &ContentContext, form: &FormInfo) {
        let Some(child) = self.stack.pop() else {
            return;
        };
        if self.stack.is_empty() {
            self.stack.push(0);
            return;
        }
        if !self.has_edits(child) {
            return;
        }
        if let Object::Stream(s) = &*form.stream {
            *self.edited.entry(s.number).or_insert(0) += 1;
        }
        if form.optional_content.is_some() {
            self.unhandled = true;
        }
    }
}

/// Whether a glyph is under a mark: where any of its ink falls, or any of its advance box (the font's ascent to
/// descent by the width, as the text layer reads it).
///
/// - A font with its program in the file: the ink is the outline, composites resolved, carried through the program's
///   matrix. A glyph whose outline cannot be had whole (a limit reached, damaged data) is not known: `None`. A glyph
///   the program lacks is told by the font's /FontBBox when that is a box that holds the advance box, else `None`.
/// - A font the file does not embed is drawn by the viewer from a font of its own, and what that draws is only known
///   to lie within a box round the origin: the AFM box of a Standard 14 font, the descriptor's /FontBBox when it is
///   finite and holds the advance box, else a generous fixed one.
pub fn glyph_hit(glyph: &GlyphInfo, areas: &[MarkArea], reach: f64) -> Option<bool> {
    let font = &glyph.font;
    let ascent = (if font.ascent > 0.0 {
        (font.ascent / 1000.0).min(1.1)
    } else {
        0.8
    })
    .max(0.5);
    let descent = if font.descent < 0.0 {
        (font.descent / 1000.0).max(-0.4)
    } else {
        -0.2
    };
    let width = glyph.character.width / 1000.0;
    let advance = grown(
        &geometry::corners(&glyph.matrix, 0.0, descent, width, ascent),
        reach,
    );
    if areas.iter().any(|a| geometry::overlaps(&advance, a)) {
        return Some(true);
    }
    let holds_advance = |b: &Rect| {
        [b.left, b.bottom, b.right, b.top]
            .iter()
            .all(|v| v.is_finite())
            && b.left <= 0.0
            && b.right >= width
            && b.bottom <= descent
            && b.top >= ascent
    };
    let described = font.font_bbox.map(|b| {
        Rect::new(
            b.left / 1000.0,
            b.bottom / 1000.0,
            b.right / 1000.0,
            b.top / 1000.0,
        )
    });
    let ink = match font.ink(&glyph.character) {
        Ink::Box(r) => r,
        Ink::Blank => return Some(false),
        Ink::Unknown => return None,
        Ink::Missing => described.filter(holds_advance)?,
        Ink::NotEmbedded => font
            .standard_box()
            .or(described.filter(holds_advance))
            .unwrap_or(Rect::new(-0.25, -0.35, width.max(1.0) + 0.25, 1.25)),
    };
    let poly = grown(
        &geometry::corners(&glyph.matrix, ink.left, ink.bottom, ink.right, ink.top),
        reach,
    );
    Some(areas.iter().any(|a| geometry::overlaps(&poly, a)))
}

/// How far stroked text reaches past its outline, in page space: half the line width through the largest stretch of
/// the matrix, times the miter limit (a stroke may join at a miter, past a square cap too). Zero for text that is
/// only filled.
pub fn stroke_reach(state: &GraphicsState) -> f64 {
    if !matches!(state.render_mode, 1 | 2 | 5 | 6) {
        return 0.0;
    }
    let m = &state.ctm;
    let sum = m.a * m.a + m.b * m.b + m.c * m.c + m.d * m.d;
    let det = m.a * m.d - m.b * m.c;
    let stretch = ((sum + (sum * sum - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt();
    state.line_width.max(0.0) * stretch / 2.0
        * state.miter_limit.max(1.0).max(std::f64::consts::SQRT_2)
}

// The box round a polygon, grown by `reach` on every side.
fn grown(poly: &[Pt], reach: f64) -> Vec<Pt> {
    if reach <= 0.0 {
        return poly.to_vec();
    }
    let min = |f: fn(&Pt) -> f64| poly.iter().map(f).fold(f64::MAX, f64::min);
    let max = |f: fn(&Pt) -> f64| poly.iter().map(f).fold(f64::MIN, f64::max);
    let (l, b, r, t) = (
        min(|p| p.0) - reach,
        min(|p| p.1) - reach,
        max(|p| p.0) + reach,
        max(|p| p.1) + reach,
    );
    vec![(l, b), (r, b), (r, t), (l, t)]
}
