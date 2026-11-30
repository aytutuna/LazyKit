//! A page read for editing: its text as `TextPage` lays it out, its glyphs with the operations they came from, and the
//! alignment of its blocks.

use std::collections::HashMap;
use std::sync::Arc;

use lazy_pdf_fonts::{
    ContentContext, ContentInterpreter, ContentOperation, ContentVisitor, GlyphInfo, MarkedContent,
    Matrix, PdfFont, RgbColor, parse_content_limited,
};
use lazy_pdf_syntax::{Dict, Document, Page};
use lazy_pdf_text::{TextPage, TextPageOptions, TextQuad, TextRange};

use super::batch::Conflict;
use super::states::OpStates;

/// More operations than this on a page are not edited: the scan keeps state for each of them.
const MAX_OPERATIONS: usize = 200_000;

/// A page whose content is longer than this is not edited either, whatever its operation count.
const MAX_CONTENT_BYTES: usize = 16 << 20;

/// The page's content as one piece, with its operations and the state before each.
pub struct PageUnit {
    pub data: Vec<u8>,
    pub ops: Vec<ContentOperation>,
    pub states: OpStates,
}

impl PageUnit {
    pub fn read(doc: &mut Document, page: &Page) -> Result<PageUnit, Conflict> {
        let data = page.contents(doc);
        if data.len() > MAX_CONTENT_BYTES {
            return Err(Conflict::new("The page is too large to change."));
        }
        let ops = parse_content_limited(&data, MAX_OPERATIONS)
            .map_err(|_| Conflict::new("The page has too many operations to change."))?;
        let states = OpStates::scan(&ops);
        Ok(PageUnit { data, ops, states })
    }

    /// A page that leaves state at its top level (a text mode, a clip, a dash) runs inside a q of its own, written
    /// first and closed before the added content. A stray Q would pop that q, and a page that leaves nothing needs none.
    pub fn wraps(&self) -> bool {
        !self.states.stray && self.states.sets_top_level
    }
}

/// Marked content with /ActualText: its glyphs stand for the text of the span, so they are cut and restyled together.
pub struct Span {
    /// The operation that opens the span.
    pub op: usize,
    pub properties: Dict,
    pub members: Vec<usize>,
}

/// A shown glyph with everything needed to find and rewrite its bytes.
#[derive(Clone)]
pub struct EditGlyph {
    pub op: usize,
    pub element: usize,
    pub offset: usize,
    pub length: usize,
    pub font: Arc<PdfFont>,
    pub text: String,
    pub matrix: Matrix,
    pub ctm: Matrix,
    pub text_matrix: Matrix,
    pub quad: TextQuad,
    pub font_size: f64,
    pub scale: f64,
    pub char_spacing: f64,
    pub word_spacing: f64,
    pub advance: f64,
    pub color: RgbColor,
    pub has_actual_text: bool,
    /// The /ActualText span the glyph is in, when the editor can take it as a unit.
    pub span: Option<usize>,
    /// The /ActualText spans inside `span` that also hold the glyph, outermost first.
    pub inner: Vec<usize>,
    /// The glyph is drawn by a form XObject, which is not edited here.
    pub in_form: bool,
    form: usize,
}

impl EditGlyph {
    /// The size in user space units the glyph is drawn at.
    pub fn user_size(&self) -> f64 {
        (self.matrix.c * self.matrix.c + self.matrix.d * self.matrix.d).sqrt()
    }

    /// Where text space lengths along the line become user space lengths.
    pub fn unit_x(&self) -> f64 {
        let m = self.text_matrix.multiply(&self.ctm);
        (m.a * m.a + m.b * m.b).sqrt()
    }

    pub fn origin(&self) -> (f64, f64) {
        (self.matrix.e, self.matrix.f)
    }

    /// The unit vector along the baseline in user space.
    pub fn direction(&self) -> (f64, f64) {
        let length = (self.matrix.a * self.matrix.a + self.matrix.b * self.matrix.b).sqrt();
        if length < 1e-12 {
            (1.0, 0.0)
        } else {
            (self.matrix.a / length, self.matrix.b / length)
        }
    }
}

#[derive(Default)]
struct Scan {
    glyphs: Vec<EditGlyph>,
    spans: Vec<Span>,
    by_marked: HashMap<usize, usize>,
}

impl ContentVisitor for Scan {
    fn begin_marked(&mut self, context: &ContentContext, marked: &MarkedContent) {
        if !context.forms.is_empty() {
            return;
        }
        if let Some(properties) = &marked.properties
            && properties.contains_key("ActualText")
        {
            self.by_marked
                .insert(marked as *const MarkedContent as usize, self.spans.len());
            self.spans.push(Span {
                op: context.operator_index,
                properties: properties.clone(),
                members: Vec::new(),
            });
        }
    }

    fn show_glyph(&mut self, context: &ContentContext, glyph: &GlyphInfo) {
        let in_form = !context.forms.is_empty();
        let spans: Vec<usize> = if in_form {
            Vec::new()
        } else {
            context
                .marked
                .iter()
                .filter_map(|m| self.by_marked.get(&(Arc::as_ptr(m) as usize)).copied())
                .collect()
        };
        let span = spans.first().copied();
        let inner: Vec<usize> = if span.is_some() {
            spans[1..].to_vec()
        } else {
            Vec::new()
        };
        let state = &context.state;
        let m = glyph.matrix;
        let ascent = if glyph.font.ascent > 0.0 {
            (glyph.font.ascent / 1000.0).min(1.1)
        } else {
            0.8
        };
        let descent = if glyph.font.descent < 0.0 {
            (glyph.font.descent / 1000.0).max(-0.4)
        } else {
            -0.2
        };
        let ascent = ascent.max(0.5);
        let width = (glyph.character.width / 1000.0).max(0.0);
        let (x0, y0) = m.transform(0.0, descent);
        let (x1, y1) = m.transform(width, descent);
        let (x2, y2) = m.transform(width, ascent);
        let (x3, y3) = m.transform(0.0, ascent);
        let color = if state.render_mode == 1 {
            &state.stroke_color
        } else {
            &state.fill_color
        };
        let shown = EditGlyph {
            op: context.operator_index,
            element: glyph.element,
            offset: glyph.offset,
            length: glyph.character.length,
            font: glyph.font.clone(),
            text: glyph.character.unicode.clone().unwrap_or_default(),
            matrix: m,
            ctm: state.ctm,
            text_matrix: context.text_matrix,
            quad: TextQuad::new(x0, y0, x1, y1, x2, y2, x3, y3),
            font_size: state.font_size,
            scale: state.horizontal_scale,
            char_spacing: state.char_spacing,
            word_spacing: state.word_spacing,
            advance: glyph.advance,
            color: color.rgb(),
            has_actual_text: context.marked.iter().any(|x| {
                x.properties
                    .as_ref()
                    .is_some_and(|p| p.contains_key("ActualText"))
            }),
            span,
            inner,
            in_form,
            form: context.forms.last().map_or(0, |f| Arc::as_ptr(f) as usize),
        };
        let index = self.glyphs.len();
        if let Some(s) = span {
            self.spans[s].members.push(index);
        }
        self.glyphs.push(shown);
    }
}

/// The page as the editor sees it.
pub struct PageModel {
    pub unit: PageUnit,
    pub glyphs: Vec<EditGlyph>,
    pub spans: Vec<Span>,
    pub text: TextPage,
    /// The glyph behind each character of `text.chars`; none for an implied space or a character the content does not
    /// show as such.
    pub char_glyphs: Vec<Option<usize>>,
    line_alignment: HashMap<usize, Alignment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    Left,
    Center,
    Right,
    Justify,
}

impl PageModel {
    pub fn load(doc: &mut Document, page: &Page) -> Result<PageModel, Conflict> {
        let unit = PageUnit::read(doc, page)?;
        let mut scan = Scan::default();
        {
            let mut interpreter = ContentInterpreter::new(doc, &mut scan);
            interpreter.walk_patterns = false;
            interpreter.run_page(page);
            if interpreter.is_truncated() {
                return Err(Conflict::new("The page is too complex to change."));
            }
        }
        let text = TextPage::create(doc, page, &TextPageOptions::default());
        let mut model = PageModel {
            unit,
            glyphs: scan.glyphs,
            spans: scan.spans,
            char_glyphs: vec![None; text.chars.len()],
            text,
            line_alignment: HashMap::new(),
        };
        model.map_chars();
        model.detect_alignment();
        Ok(model)
    }

    fn map_chars(&mut self) {
        let mut by_key: HashMap<(usize, usize, usize, usize), Vec<usize>> = HashMap::new();
        for (i, g) in self.glyphs.iter().enumerate() {
            by_key
                .entry((g.form, g.op, g.element, g.offset))
                .or_default()
                .push(i);
        }
        let mut claimed = vec![false; self.glyphs.len()];
        for c in &self.text.chars {
            if c.operator_index < 0 {
                continue;
            }
            let form = c.form.as_ref().map_or(0, |f| Arc::as_ptr(f) as usize);
            let Some(list) = by_key.get(&(form, c.operator_index as usize, c.element, c.offset))
            else {
                continue;
            };
            let center = c.quad.center();
            let mut best: Option<usize> = None;
            let mut distance = f64::MAX;
            for &i in list {
                let gc = self.glyphs[i].quad.center();
                let d = (gc.0 - center.0).abs() + (gc.1 - center.1).abs();
                if d < distance && !claimed[i] {
                    distance = d;
                    best = Some(i);
                }
            }
            if let Some(i) = best {
                claimed[i] = true;
                self.char_glyphs[c.index] = Some(i);
            }
        }
    }

    /// The glyphs behind the characters of a range.
    pub fn glyphs_in(&self, range: TextRange) -> Vec<usize> {
        let end = range.end.min(self.char_glyphs.len());
        (range.start.min(end)..end)
            .filter_map(|i| self.char_glyphs[i])
            .collect()
    }

    pub fn alignment_of_line(&self, line: usize) -> Option<Alignment> {
        self.line_alignment.get(&line).copied()
    }

    fn block_chars(&self, block: &lazy_pdf_text::TextBlock) -> TextRange {
        if block.lines.is_empty() {
            return TextRange::new(0, 0);
        }
        TextRange::new(
            self.text.lines[block.lines.start].range.start,
            self.text.lines[block.lines.end - 1].range.end,
        )
    }

    // The alignment a block shows, read from where its lines start and end.
    fn detect_alignment(&mut self) {
        let blocks = self.text.blocks.clone();
        for block in &blocks {
            let glyphs = self.glyphs_in(self.block_chars(block));
            if glyphs.is_empty() {
                continue;
            }
            let first = glyphs
                .iter()
                .copied()
                .find(|&i| {
                    !self.glyphs[i]
                        .text
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace)
                })
                .unwrap_or(glyphs[0]);
            let alignment = self.block_alignment(block, first);
            for i in block.lines.start..block.lines.end {
                self.line_alignment.insert(i, alignment);
            }
        }
    }

    fn block_alignment(&self, block: &lazy_pdf_text::TextBlock, first: usize) -> Alignment {
        let anchor = &self.glyphs[first];
        if block.lines.is_empty() {
            return Alignment::Left;
        }
        let (ux, uy) = anchor.direction();
        let size = anchor.user_size().max(1.0);
        let mut starts = Vec::new();
        let mut ends = Vec::new();
        for line in &self.text.lines[block.lines.start..block.lines.end] {
            let q = &line.quad;
            starts.push(q.x0 * ux + q.y0 * uy);
            ends.push(q.x1 * ux + q.y1 * uy);
        }
        // A lone right-to-left line is set from the right edge, as the writers set it.
        if starts.len() < 2 {
            return if self.text.lines[block.lines.start].is_rtl {
                Alignment::Right
            } else {
                Alignment::Left
            };
        }
        let tol = 0.6 * size;
        let same = |values: &[f64], within: f64| {
            let max = values.iter().copied().fold(f64::MIN, f64::max);
            let min = values.iter().copied().fold(f64::MAX, f64::min);
            max - min <= within
        };
        let centers: Vec<f64> = starts
            .iter()
            .zip(&ends)
            .map(|(a, b)| (a + b) / 2.0)
            .collect();
        if same(&starts, tol) {
            // The last line of a justified paragraph is short.
            if starts.len() >= 3 && same(&ends[..ends.len() - 1], 0.15 * size) {
                return Alignment::Justify;
            }
            return Alignment::Left;
        }
        if same(&ends, tol) {
            return Alignment::Right;
        }
        if same(&centers, tol) {
            return Alignment::Center;
        }
        Alignment::Left
    }
}
