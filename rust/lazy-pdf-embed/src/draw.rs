//! A font added to a document: its reference for a /Font resource, the encoding of text for `Tj`, and measurements for
//! laying text out.

use std::sync::{Arc, OnceLock};

use lazy_pdf_fonts::{EmbeddedFont, Standard14, win_ansi};
use lazy_pdf_syntax::{Document, Ref};
use lazy_pdf_text::BidiParagraph;

use crate::embedder::{add_standard, add_type0, win_ansi_code};
use crate::line::{BaseLevel, LineGlyph, LineShaper, ShapedLine};
use crate::scripts::{is_invisible, needs_bidi, needs_shaping};
use crate::text::{clusters, replace_line_endings};

enum Kind {
    Standard(&'static Standard14),
    Embedded {
        font: Box<EmbeddedFont>,
        lines: Box<LineShaper>,
    },
}

pub struct DrawFont {
    reference: OnceLock<Ref>,
    kind: Kind,
    /// In em; the descent is negative.
    pub ascent: f64,
    pub descent: f64,
}

impl DrawFont {
    pub(crate) fn standard(standard: &'static Standard14) -> DrawFont {
        DrawFont {
            reference: OnceLock::new(),
            kind: Kind::Standard(standard),
            ascent: standard.ascent as f64 / 1000.0,
            descent: standard.descent as f64 / 1000.0,
        }
    }

    pub(crate) fn embedded(font: EmbeddedFont, lines: LineShaper) -> DrawFont {
        DrawFont {
            reference: OnceLock::new(),
            ascent: font.descriptor.ascent as f64 / 1000.0,
            descent: font.descriptor.descent as f64 / 1000.0,
            kind: Kind::Embedded {
                font: Box::new(font),
                lines: Box::new(lines),
            },
        }
    }

    /// Writes the font's objects into the document, once; the later calls give the same reference. None when the
    /// document has no object numbers left.
    pub fn write_to(&self, doc: &mut Document) -> Option<Ref> {
        if let Some(done) = self.reference.get() {
            return Some(*done);
        }
        let reference = match &self.kind {
            Kind::Standard(standard) => add_standard(doc, standard)?,
            Kind::Embedded { font, .. } => add_type0(doc, font)?,
        };
        Some(*self.reference.get_or_init(|| reference))
    }

    /// The font object, to put in a /Font resource. Zero until `write_to` has put the font in a document.
    pub fn reference(&self) -> Ref {
        self.reference.get().copied().unwrap_or(Ref {
            number: 0,
            generation: 0,
        })
    }

    pub fn is_embedded(&self) -> bool {
        matches!(self.kind, Kind::Embedded { .. })
    }

    /// Code points of the text the font has no glyph for; they draw as .notdef.
    pub fn missing(&self) -> &[i64] {
        match &self.kind {
            Kind::Embedded { font, .. } => &font.missing,
            Kind::Standard(_) => &[],
        }
    }

    pub fn line_height(&self, size: f64) -> f64 {
        (self.ascent - self.descent) * size * 1.15
    }

    /// The string as the bytes a `Tj` shows: one byte a character, or two a glyph for an embedded font. Text with
    /// right-to-left characters comes out in display order; the line's own first strong character sets the base
    /// direction.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        match &self.kind {
            Kind::Embedded { font, .. } => match self.shaped(text, BaseLevel::Auto) {
                None => self.encode_plain(font, text),
                Some(line) => line
                    .glyphs
                    .iter()
                    .flat_map(|g| self.code_of(&line, g))
                    .collect(),
            },
            Kind::Standard(_) => text
                .chars()
                .filter(|&c| c as u32 >= 0x20)
                .map(win_ansi_code)
                .collect(),
        }
    }

    /// The width of the text set in `size` points, kerning not applied.
    pub fn width(&self, text: &str, size: f64) -> f64 {
        if let Some(line) = self.shaped(text, BaseLevel::Auto) {
            return line.width * size / 1000.0;
        }
        let embedded = self.is_embedded();
        let mut units = 0.0;
        for c in text.chars() {
            if c as u32 >= 0x20 && !(embedded && is_invisible(c as i32)) {
                units += self.advance(c);
            }
        }
        units * size / 1000.0
    }

    // One glyph a character from the cmap. Joiners take no space, as with the shaper.
    fn encode_plain(&self, font: &EmbeddedFont, text: &str) -> Vec<u8> {
        let Kind::Embedded { lines, .. } = &self.kind else {
            return Vec::new();
        };
        let measure = lines.font();
        let mut bytes = Vec::with_capacity(text.len() * 2);
        for c in text.chars() {
            if (c as u32) < 0x20 || is_invisible(c as i32) {
                continue;
            }
            let gid = measure.glyph_for_code_point(i64::from(c as u32));
            let code = if gid < measure.glyph_count {
                font.glyph_codes.get(&gid).copied().unwrap_or(0)
            } else {
                0
            };
            bytes.push((code >> 8) as u8);
            bytes.push(code as u8);
        }
        bytes
    }

    /// The line shaped and in display order; none when the font is not embedded or the text is plain and needs no
    /// shaping.
    pub fn shaped(&self, text: &str, base: BaseLevel) -> Option<Arc<ShapedLine>> {
        let Kind::Embedded { lines, .. } = &self.kind else {
            return None;
        };
        if base != BaseLevel::Rtl && !needs_shaping(text) {
            return None;
        }
        Some(lines.shape(text, base))
    }

    /// One run in a direction the caller resolved; none when it is plain and needs no shaping.
    pub fn run(&self, text: &str, right_to_left: bool) -> Option<Arc<ShapedLine>> {
        let Kind::Embedded { lines, .. } = &self.kind else {
            return None;
        };
        if !right_to_left && !needs_shaping(text) {
            return None;
        }
        Some(lines.shape_run(text, right_to_left))
    }

    pub fn run_width(&self, text: &str, right_to_left: bool, size: f64) -> f64 {
        match self.run(text, right_to_left) {
            Some(line) => line.width * size / 1000.0,
            None => self.width(text, size),
        }
    }

    /// The width in 1/1000 em that /W gives the code; a shaped advance that differs is made up in the `TJ`
    /// adjustments.
    pub fn code_width(&self, glyph: i64) -> f64 {
        match &self.kind {
            Kind::Embedded { lines, .. } => {
                let m = lines.font();
                (m.advance(glyph) as f64 * 1000.0 / m.units_per_em as f64).round_ties_even()
            }
            Kind::Standard(_) => 0.0,
        }
    }

    /// Whether copying the line's glyphs through /ToUnicode gives back its text. A glyph several letters share (the
    /// dotless form of an Arabic letter whose dots are marks of their own) or a form chosen by its neighbours may not;
    /// the writer then wraps the line in /ActualText.
    pub(crate) fn maps_back(&self, line: &ShapedLine) -> bool {
        let Kind::Embedded { font, .. } = &self.kind else {
            return true;
        };
        let units: Vec<u16> = line.text.encode_utf16().collect();
        line.glyphs.iter().all(|g| {
            let code = u16::from_be_bytes(self.code_of(line, g));
            // The glyph the font lacks is drawn as .notdef, and copied as nothing: that is not for /ActualText to mend.
            if code == 0 {
                return true;
            }
            let got = font.unicode_of_code.get(&i64::from(code));
            let stands_for =
                String::from_utf16_lossy(&units[g.start.min(units.len())..g.end.min(units.len())]);
            let stands_for: String = stands_for
                .chars()
                .filter(|&c| !is_invisible(c as i32))
                .collect();
            got.is_some_and(|got| *got == stands_for)
        })
    }

    /// The character code of a glyph of the shaped text. A glyph the font was not built with (a mirrored bracket in text
    /// that had no right-to-left character, or the end form of a piece of a word too long to be shaped ahead) is drawn
    /// with the glyph the character itself has, when the font holds it, rather than as .notdef.
    pub fn code_of(&self, line: &ShapedLine, glyph: &LineGlyph) -> [u8; 2] {
        let mut code = self.exact_code(glyph);
        if code == 0
            && let Some(c) = char_at_unit(&line.text, glyph.start)
        {
            code = self.char_code(c);
        }
        [(code >> 8) as u8, code as u8]
    }

    fn exact_code(&self, glyph: &LineGlyph) -> i64 {
        match &self.kind {
            Kind::Embedded { font, .. } => font
                .glyph_codes
                .get(&glyph.shaped.glyph)
                .copied()
                .unwrap_or(0),
            Kind::Standard(_) => 0,
        }
    }

    fn char_code(&self, c: char) -> i64 {
        let Kind::Embedded { font, lines } = &self.kind else {
            return 0;
        };
        let gid = lines.font().glyph_for_code_point(i64::from(c as u32));
        font.glyph_codes.get(&gid).copied().unwrap_or(0)
    }

    fn advance(&self, c: char) -> f64 {
        match &self.kind {
            Kind::Embedded { lines, .. } => {
                let m = lines.font();
                m.advance(m.glyph_for_code_point(i64::from(c as u32))) as f64 * 1000.0
                    / m.units_per_em as f64
            }
            Kind::Standard(standard) => win_ansi()[win_ansi_code(c) as usize]
                .and_then(|name| standard.width_of(name))
                .unwrap_or(0) as f64,
        }
    }

    /// Breaks the text into lines no wider than `max_width`: at spaces, a word wider than the box at the character,
    /// and at every newline. A line keeps no trailing space. Lines are broken on the logical text. When a line would
    /// start in another direction than its paragraph, which is the first strong character's unless `right_to_left`
    /// says, it gets a direction mark in front so that it is laid out the paragraph's way.
    pub fn wrap(
        &self,
        text: &str,
        size: f64,
        max_width: f64,
        right_to_left: Option<bool>,
    ) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        for paragraph in replace_line_endings(text, "\n").split('\n') {
            let first = lines.len();
            if paragraph.len() > LONG_PARAGRAPH {
                // The width of shaped text is the sum of its glyphs' too, whatever the order they are drawn in.
                lines.extend(wrap_sums(
                    paragraph,
                    size,
                    max_width,
                    |t| self.width(t, 1000.0),
                    true,
                ));
                self.direct_paragraph(&mut lines, first, paragraph, right_to_left);
                continue;
            }
            let mut line = String::new();
            for word in paragraph.split(' ') {
                let joined = if line.is_empty() {
                    word.to_string()
                } else {
                    format!("{line} {word}")
                };
                if self.width(&joined, size) <= max_width {
                    line = joined;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(line.trim_end().to_string());
                    line.clear();
                }
                for piece in clusters(word) {
                    let mut next = line.clone();
                    next.push_str(piece);
                    if !line.is_empty() && self.width(&next, size) > max_width {
                        lines.push(std::mem::take(&mut line));
                    }
                    line.push_str(piece);
                }
            }
            lines.push(line.trim_end().to_string());
            self.direct_paragraph(&mut lines, first, paragraph, right_to_left);
        }
        lines
    }

    fn direct_paragraph(
        &self,
        lines: &mut [String],
        first: usize,
        paragraph: &str,
        right_to_left: Option<bool>,
    ) {
        if self.is_embedded() && (right_to_left.is_some() || needs_bidi(paragraph)) {
            let rtl = right_to_left.unwrap_or_else(|| self.is_right_to_left(paragraph));
            self.direct(lines, first, rtl);
        }
    }

    fn direct(&self, lines: &mut [String], first: usize, right_to_left: bool) {
        for line in &mut lines[first..] {
            if self.is_right_to_left(line) != right_to_left {
                let mark = if right_to_left {
                    '\u{200F}'
                } else {
                    '\u{200E}'
                };
                line.insert(0, mark);
            }
        }
    }

    /// Whether the font, built for earlier texts, has a glyph for every character of this one (or knew it had none), so
    /// that the text can be drawn with it as it is.
    pub fn covers(&self, text: &str) -> bool {
        let Kind::Embedded { font, lines } = &self.kind else {
            return false;
        };
        let measure = lines.font();
        let known = |c: char| {
            let gid = measure.glyph_for_code_point(i64::from(c as u32));
            font.glyph_codes.contains_key(&gid) || font.missing.contains(&i64::from(c as u32))
        };
        match self.shaped(text, BaseLevel::Auto) {
            Some(line) => {
                // A glyph the font was not built with is covered only when its character is one the font knew it lacks,
                // which is then reported as undrawn. A contextual form, ligature or conjunct the subset does not hold
                // would draw as .notdef, so the text needs a new subset; a mirrored bracket is drawn (by `code_of`)
                // with the glyph the character itself has.
                line.glyphs.iter().all(|g| {
                    let c = char_at_unit(&line.text, g.start);
                    if g.shaped.glyph <= 0 {
                        return c.is_some_and(|c| font.missing.contains(&i64::from(c as u32)));
                    }
                    self.exact_code(g) != 0
                        || g.mirrored && c.is_some_and(|c| self.char_code(c) != 0)
                        || c.is_some_and(|c| font.missing.contains(&i64::from(c as u32)))
                })
            }
            None => text
                .chars()
                .all(|c| (c as u32) < 0x20 || is_invisible(c as i32) || known(c)),
        }
    }

    /// Whether the first strong character of the text is right to left, which makes it a right-to-left paragraph.
    pub fn is_right_to_left(&self, text: &str) -> bool {
        needs_bidi(text) && BidiParagraph::new(text, None).level == 1
    }
}

/// A paragraph longer than this is broken by adding up the widths of its words, which is linear in its length; shorter
/// ones are measured as the reference does, each joined line as one text.
pub const LONG_PARAGRAPH: usize = 4000;

/// Breaks one paragraph at spaces, a word wider than `max_width` at the character, adding the widths of words and
/// spaces up instead of measuring each joined line again. `width_of(text)` is the width of the text at size 1000, that
/// is in 1/1000 em; only for text that needs no shaping, whose widths are sums.
pub fn wrap_sums(
    paragraph: &str,
    size: f64,
    max_width: f64,
    width_of: impl Fn(&str) -> f64,
    trim: bool,
) -> Vec<String> {
    let space = width_of(" ");
    let fits = |units: f64| units * size / 1000.0 <= max_width;
    let ended = |line: String| {
        if trim {
            line.trim_end().to_string()
        } else {
            line
        }
    };
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_units = 0.0;
    for word in paragraph.split(' ') {
        let word_units = width_of(word);
        let joined = if line.is_empty() {
            word_units
        } else {
            line_units + space + word_units
        };
        if fits(joined) {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            line_units = joined;
            continue;
        }
        if !line.is_empty() {
            lines.push(ended(std::mem::take(&mut line)));
            line_units = 0.0;
        }
        for piece in clusters(word) {
            let w = width_of(piece);
            if !line.is_empty() && !fits(line_units + w) {
                lines.push(std::mem::take(&mut line));
                line_units = 0.0;
            }
            line.push_str(piece);
            line_units += w;
        }
    }
    lines.push(ended(line));
    lines
}

fn char_at_unit(text: &str, unit: usize) -> Option<char> {
    let mut index = 0;
    for c in text.chars() {
        if index == unit {
            return Some(c);
        }
        index += c.len_utf16();
    }
    None
}
