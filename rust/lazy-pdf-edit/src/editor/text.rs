//! Changes the text of a `PageModel` into an `EditBatch`; nothing is written until the batch is applied.

use lazy_pdf_fonts::ContentWriter;
use lazy_pdf_syntax::{Document, Object, Page};
use lazy_pdf_text::TextRange;

use super::batch::{Conflict, EditBatch};
use super::builder::{self, EditPiece, FontSubstitution, TextBuilder};
use super::model::{Alignment, EditGlyph, PageModel};
use super::patch::{ShowItem, ShowPatch};

pub struct TextEditor<'a> {
    pub doc: &'a mut Document,
    pub page: &'a Page,
    pub model: &'a PageModel,
    pub batch: &'a mut EditBatch,
    pub builder: TextBuilder<'a>,
    pub overlaps: bool,
}

type Result<T> = std::result::Result<T, Conflict>;

impl TextEditor<'_> {
    pub fn substitutions(&self) -> Vec<FontSubstitution> {
        self.builder.substitutions(self.batch)
    }

    fn glyph(&self, i: usize) -> &EditGlyph {
        &self.model.glyphs[i]
    }

    fn patch(&mut self, glyph: usize) -> Result<&mut ShowPatch> {
        let g = &self.model.glyphs[glyph];
        if g.in_form {
            return Err(Conflict::new("Text in a form XObject is not changed."));
        }
        Ok(self.batch.patch(&self.model.unit, g.op))
    }

    // With `whole`, glyphs under /ActualText pass: the caller has taken in every glyph of their span.
    fn check(&self, glyphs: &[usize], whole: bool) -> Result<()> {
        for &i in glyphs {
            let g = self.glyph(i);
            if g.in_form {
                return Err(Conflict::new("Text in a form XObject is not changed."));
            }
            if g.font.is_vertical {
                return Err(Conflict::new("Vertical text cannot be changed."));
            }
            if g.has_actual_text && !(whole && g.span.is_some()) {
                return Err(Conflict::new("This text has replacement text."));
            }
        }
        Ok(())
    }

    // A span's text is one character of the page text, so its glyphs are edited together; the glyph that carries the
    // text comes first.
    fn whole(&self, glyphs: &[usize]) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for &g in glyphs {
            let mut add = |i: usize| {
                if !out.contains(&i) {
                    out.push(i);
                }
            };
            add(g);
            if let Some(span) = self.glyph(g).span {
                for &m in &self.model.spans[span].members {
                    add(m);
                }
            }
        }
        out
    }

    // New text goes where the old was, which is inside the span, so the span stops claiming it. The marked content
    // stays with what it carried besides the text (a structure tree points at its MCID), and an inner span goes with the
    // outer one.
    fn unwrap_spans(&mut self, glyphs: &[usize]) -> Result<()> {
        let mut spans: Vec<usize> = Vec::new();
        for &g in glyphs {
            let glyph = self.glyph(g);
            for s in glyph.span.iter().chain(glyph.inner.iter()) {
                if !spans.contains(s) {
                    spans.push(*s);
                }
            }
        }
        for s in spans {
            let span = &self.model.spans[s];
            let op = &self.model.unit.ops[span.op];
            let mut rest = span.properties.clone();
            rest.remove("ActualText");
            let mut w = ContentWriter::new();
            let tag = op.operands.first().cloned().unwrap_or(Object::Null);
            if rest.is_empty() {
                w.op("BMC", &[tag]);
            } else if matches!(op.operands.last(), Some(Object::Name(_))) {
                let name =
                    self.batch
                        .add_resource(self.doc, self.page, "Properties", Object::Dict(rest));
                w.op("BDC", &[tag, Object::name(&name)]);
            } else {
                w.op("BDC", &[tag, Object::Dict(rest)]);
            }
            let mut text = w.into_bytes();
            while text.last().is_some_and(|b| b.is_ascii_whitespace()) {
                text.pop();
            }
            self.batch
                .replace_operation(&self.model.unit, span.op, &text);
        }
        Ok(())
    }

    // Text after a cut keeps its place, by a move forward of the width cut, except in the run the new text goes into
    // (the run of flow), where it follows the new text.
    fn cut_all(&mut self, glyphs: &[usize], flow: Option<usize>) -> Result<()> {
        for &g in glyphs {
            let (element, offset, length) = {
                let glyph = self.glyph(g);
                (glyph.element, glyph.offset, glyph.length)
            };
            self.patch(g)?.cut(element, offset, offset + length);
        }
        let mut flows: Vec<usize> = Vec::new();
        if let Some(f) = flow {
            flows.push(f);
            if let Some(span) = self.glyph(f).span {
                flows.extend(self.model.spans[span].members.iter().copied());
            }
        }
        let rest: Vec<usize> = glyphs
            .iter()
            .copied()
            .filter(|&g| !flows.iter().any(|&f| self.same_run(f, g)))
            .collect();
        for group in self.runs(&rest) {
            let first = self.glyph(group[0]);
            let moved: f64 = group.iter().map(|&g| self.glyph(g).advance).sum();
            let amount = -moved * 1000.0 / (first.font_size * first.scale);
            let (element, offset) = (first.element, first.offset);
            if amount.is_finite() && amount.abs() > 1e-6 {
                self.patch(group[0])?
                    .insert(element, offset, vec![ShowItem::Shift(amount)]);
            }
        }
        Ok(())
    }

    // Glyphs sit in the stream in display order, which for right-to-left characters is not the order of the characters;
    // a range with such characters is taken left to right so that its first glyph is where the range starts on the page.
    fn ordered(&self, range: TextRange, glyphs: Vec<usize>) -> Vec<usize> {
        let chars = &self.model.text.chars;
        let end = range.end.min(self.model.char_glyphs.len());
        let rtl = (range.start.min(end)..end)
            .any(|i| self.model.char_glyphs[i].is_some() && chars[i].is_rtl);
        if !rtl || glyphs.is_empty() {
            return glyphs;
        }
        let (ux, uy) = self.glyph(self.anchor_of(&glyphs)).direction();
        let mut sorted = glyphs;
        sorted.sort_by(|&a, &b| {
            let (oa, ob) = (self.glyph(a).origin(), self.glyph(b).origin());
            (oa.0 * ux + oa.1 * uy).total_cmp(&(ob.0 * ux + ob.1 * uy))
        });
        sorted
    }

    fn anchor_of(&self, glyphs: &[usize]) -> usize {
        glyphs
            .iter()
            .copied()
            .find(|&g| self.glyph(g).text.chars().any(|c| !c.is_whitespace()))
            .unwrap_or(glyphs[0])
    }

    /// Replaces the glyphs of a range of characters with `text` in their font, at the place of the first of them.
    pub fn replace(&mut self, range: TextRange, text: &str) -> Result<()> {
        let logical = {
            let found = self.model.glyphs_in(range);
            self.whole(&found)
        };
        let glyphs = self.ordered(range, logical.clone());
        if glyphs.is_empty() {
            return Err(Conflict::new("There is no text there."));
        }
        self.check(&glyphs, true)?;
        self.unwrap_spans(&glyphs)?;
        let groups = self.style_groups(&logical);
        if groups.len() > 1 {
            return self.replace_by_style(range, &glyphs, groups, text);
        }
        let anchor = self.anchor_of(&glyphs);
        let rtl = self.line_rtl(self.first_char(range));
        let pieces = self.pieces(anchor, text, rtl)?;
        let new_width = pieces.iter().map(|p| p.advance).sum::<f64>() * self.glyph(anchor).unit_x();
        let (kind, old_width) = self.alignment_of(range, &glyphs);
        let shift = match kind {
            Some(Alignment::Right) => old_width - new_width,
            Some(_) => (old_width - new_width) / 2.0,
            None => 0.0,
        };
        self.put_text(glyphs[0], false, &pieces, shift)?;
        self.cut_all(&glyphs, Some(glyphs[0]))?;
        self.check_room(range, &glyphs, new_width);
        Ok(())
    }

    // A word set partly in another size, font or colour (a drop cap, a changed letter) takes its new letters in the same
    // parts. The groups are in logical order, like the new text; each is put at its own left edge on the page.
    fn replace_by_style(
        &mut self,
        range: TextRange,
        glyphs: &[usize],
        groups: Vec<Vec<usize>>,
        text: &str,
    ) -> Result<()> {
        let runes: Vec<String> = text.chars().map(|c| c.to_string()).collect();
        let mut next = 0;
        let mut width = 0.0;
        let rtl = self.line_rtl(self.first_char(range));
        let count = groups.len();
        for (i, group) in groups.into_iter().enumerate() {
            let take = if i == count - 1 {
                runes.len() - next
            } else {
                group.len().min(runes.len() - next)
            };
            let part: String = runes[next..next + take].concat();
            next += take;
            if part.is_empty() {
                self.cut_all(&group, None)?;
                continue;
            }
            let group = self.ordered(range, group);
            let anchor = self.anchor_of(&group);
            let pieces = self.pieces(anchor, &part, rtl)?;
            self.put_text(group[0], false, &pieces, 0.0)?;
            self.cut_all(&group, Some(group[0]))?;
            width += pieces.iter().map(|p| p.advance).sum::<f64>() * self.glyph(anchor).unit_x();
        }
        self.check_room(range, glyphs, width);
        Ok(())
    }

    fn style_groups(&self, glyphs: &[usize]) -> Vec<Vec<usize>> {
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for &i in glyphs {
            let g = self.glyph(i);
            let joins = groups.last().and_then(|l| l.last()).is_some_and(|&l| {
                let last = self.glyph(l);
                std::sync::Arc::ptr_eq(&last.font, &g.font)
                    && last.color == g.color
                    && (last.user_size() - g.user_size()).abs() < 0.01 * last.user_size()
            });
            if joins {
                groups.last_mut().expect("a group was found").push(i);
            } else {
                groups.push(vec![i]);
            }
        }
        groups
    }

    /// Adds text before the character `index`, or after the last one when it is past the end.
    pub fn insert(&mut self, index: usize, text: &str) -> Result<()> {
        let chars = self.model.text.chars.len();
        let mut found: Option<(usize, usize, bool)> = None;
        for i in (0..=index.min(chars.saturating_sub(1))).rev() {
            if chars == 0 {
                break;
            }
            if let Some(g) = self.model.char_glyphs[i] {
                found = Some((g, i, i < index));
                break;
            }
        }
        if found.is_none() {
            let from = index.min(chars);
            if let Some((i, g)) = self.model.char_glyphs[from..]
                .iter()
                .enumerate()
                .find_map(|(i, g)| g.map(|g| (from + i, g)))
            {
                found = Some((g, i, false));
            }
        }
        let Some((glyph, at, after)) = found else {
            return Err(Conflict::new("There is no text there."));
        };
        self.check(&[glyph], false)?;
        let rtl = self.line_rtl(Some(at));
        let pieces = self.pieces(glyph, text, rtl)?;
        self.put_text(glyph, after, &pieces, 0.0)
    }

    /// Removes the glyphs and moves what follows them in the same string back to where it was.
    pub fn delete(&mut self, range: TextRange) -> Result<()> {
        let found = self.model.glyphs_in(range);
        let whole = self.whole(&found);
        let glyphs = self.ordered(range, whole);
        if glyphs.is_empty() {
            return Err(Conflict::new("There is no text there."));
        }
        self.check(&glyphs, true)?;
        self.unwrap_spans(&glyphs)?;
        self.cut_all(&glyphs, None)
    }

    // Glyphs that are neighbours in one string.
    fn runs(&self, glyphs: &[usize]) -> Vec<Vec<usize>> {
        let mut runs: Vec<Vec<usize>> = Vec::new();
        for &i in glyphs {
            let g = self.glyph(i);
            let joins = runs.last().and_then(|r| r.last()).is_some_and(|&l| {
                let last = self.glyph(l);
                last.op == g.op
                    && last.element == g.element
                    && last.offset + last.length == g.offset
            });
            if joins {
                runs.last_mut().expect("a run was found").push(i);
            } else {
                runs.push(vec![i]);
            }
        }
        runs
    }

    fn put_text(&mut self, at: usize, after: bool, pieces: &[EditPiece], shift: f64) -> Result<()> {
        let g = self.glyph(at);
        let amount = if shift == 0.0 {
            0.0
        } else {
            shift / g.unit_x() * 1000.0 / (g.font_size * g.scale)
        };
        let (element, offset) = (g.element, g.offset + if after { g.length } else { 0 });
        let items = builder::items(&self.model.unit, g, pieces, amount)?;
        self.patch(at)?.insert(element, offset, items);
        Ok(())
    }

    fn pieces(&mut self, anchor: usize, text: &str, rtl: Option<bool>) -> Result<Vec<EditPiece>> {
        let model = self.model;
        let g = &model.glyphs[anchor];
        let built = self
            .builder
            .build(self.doc, self.page, self.batch, &model.unit, g, text)?;
        Ok(builder::shape(built, g, None, rtl))
    }

    // New text is laid out the way the line reads, not the way its own first letter does.
    fn line_rtl(&self, index: Option<usize>) -> Option<bool> {
        let c = &self.model.text.chars[index?];
        Some(self.model.text.lines[c.line].is_rtl)
    }

    // The alignment of the line the range is the whole of, and how wide the range is now.
    fn alignment_of(&self, range: TextRange, glyphs: &[usize]) -> (Option<Alignment>, f64) {
        let mut old_width = 0.0;
        let mut kind: Option<Alignment> = None;
        if let Some(first) = self.first_char(range) {
            let line = &self.model.text.lines[self.model.text.chars[first].line];
            let in_line = self.whole(&self.model.glyphs_in(line.range));
            if in_line.len() == glyphs.len()
                && let Some(a) = self.model.alignment_of_line(line.index)
                && !matches!(a, Alignment::Left | Alignment::Justify)
            {
                old_width = self.extent(glyphs);
                kind = Some(a);
            }
        }
        (kind, old_width)
    }

    fn first_char(&self, range: TextRange) -> Option<usize> {
        let end = range.end.min(self.model.char_glyphs.len());
        (range.start.min(end)..end).find(|&i| self.model.char_glyphs[i].is_some())
    }

    /// Length along the first glyph's baseline from its origin to the end of the last glyph.
    fn extent(&self, glyphs: &[usize]) -> f64 {
        let first = self.glyph(glyphs[0]);
        let (ux, uy) = first.direction();
        let last = self.glyph(glyphs[glyphs.len() - 1]);
        (last.origin().0 - first.origin().0) * ux
            + (last.origin().1 - first.origin().1) * uy
            + last.advance * last.unit_x()
    }

    // Later text on the line that is not part of the run does not move, so new text that grows can run into it.
    fn check_room(&mut self, range: TextRange, glyphs: &[usize], new_width: f64) {
        let old_width = self.extent(glyphs);
        if new_width <= old_width + 0.01 {
            return;
        }
        let first = self.glyph(glyphs[0]);
        let last = glyphs[glyphs.len() - 1];
        let (ux, uy) = first.direction();
        let (fx, fy, fsize) = (first.origin().0, first.origin().1, first.user_size());
        let start = fx * ux + fy * uy;
        let end = start + new_width;
        let n = self.model.char_glyphs.len();
        // The characters after a right-to-left range are on its left, so the neighbour that matters is the nearest one
        // on the right.
        let rtl = (range.start.min(n)..range.end.min(n))
            .any(|i| self.model.char_glyphs[i].is_some() && self.model.text.chars[i].is_rtl);
        let mut neighbour: Option<usize> = None;
        let mut neighbour_start = 0.0;
        let from = if rtl {
            range.start.saturating_sub(400)
        } else {
            range.end
        };
        for i in from..n.min(range.end + 400) {
            let Some(next) = self.model.char_glyphs[i] else {
                continue;
            };
            let candidate = self.glyph(next);
            if candidate.text.chars().all(char::is_whitespace) || glyphs.contains(&next) {
                continue;
            }
            let across =
                ((candidate.origin().0 - fx) * -uy + (candidate.origin().1 - fy) * ux).abs();
            let next_start = candidate.origin().0 * ux + candidate.origin().1 * uy;
            let floor = if rtl {
                start + old_width - 0.05 * fsize
            } else {
                start
            };
            if across > 0.3 * fsize || next_start < floor {
                continue;
            }
            if neighbour.is_none() || next_start < neighbour_start {
                neighbour = Some(next);
                neighbour_start = next_start;
            }
            if !rtl {
                break;
            }
        }
        if let Some(n) = neighbour {
            if self.same_run(last, n) {
                return;
            }
            if end > neighbour_start - 0.05 * fsize {
                self.overlaps = true;
            }
            return;
        }
        let bounds = self.page.crop_box(self.doc);
        let (ex, ey) = (fx + ux * new_width, fy + uy * new_width);
        if ex > bounds.right || ex < bounds.left || ey > bounds.top || ey < bounds.bottom {
            self.overlaps = true;
        }
    }

    // Both are shown one after the other with no new position set between them.
    fn same_run(&self, a: usize, b: usize) -> bool {
        let (a, b) = (self.glyph(a), self.glyph(b));
        if b.op < a.op || a.in_form != b.in_form {
            return false;
        }
        let ops = &self.model.unit.ops;
        for i in a.op + 1..=b.op {
            let Some(op) = ops.get(i) else {
                break;
            };
            if matches!(
                op.operator.as_str(),
                "Td" | "TD" | "Tm" | "T*" | "'" | "\"" | "BT" | "ET"
            ) {
                return false;
            }
        }
        true
    }
}
