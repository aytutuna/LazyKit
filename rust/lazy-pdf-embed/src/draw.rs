//! A font added to a document: its reference for a /Font resource, the encoding of text for `Tj`, and measurements for
//! laying text out.

use std::sync::Arc;

use lazy_pdf_fonts::{EmbeddedFont, Standard14, win_ansi};
use lazy_pdf_syntax::Ref;
use lazy_pdf_text::BidiParagraph;

use crate::embedder::win_ansi_code;
use crate::line::{BaseLevel, LineGlyph, LineShaper, ShapedLine};
use crate::scripts::{is_invisible, needs_bidi};
use crate::text::replace_line_endings;

enum Kind {
    Standard(&'static Standard14),
    Embedded {
        font: Box<EmbeddedFont>,
        lines: Box<LineShaper>,
    },
}

pub struct DrawFont {
    reference: Ref,
    kind: Kind,
    /// In em; the descent is negative.
    pub ascent: f64,
    pub descent: f64,
}

impl DrawFont {
    pub(crate) fn standard(reference: Ref, standard: &'static Standard14) -> DrawFont {
        DrawFont {
            reference,
            kind: Kind::Standard(standard),
            ascent: standard.ascent as f64 / 1000.0,
            descent: standard.descent as f64 / 1000.0,
        }
    }

    pub(crate) fn embedded(reference: Ref, font: EmbeddedFont, lines: LineShaper) -> DrawFont {
        DrawFont {
            reference,
            ascent: font.descriptor.ascent as f64 / 1000.0,
            descent: font.descriptor.descent as f64 / 1000.0,
            kind: Kind::Embedded {
                font: Box::new(font),
                lines: Box::new(lines),
            },
        }
    }

    /// The font object, to put in a /Font resource.
    pub fn reference(&self) -> Ref {
        self.reference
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
        if base != BaseLevel::Rtl && !needs_bidi(text) {
            return None;
        }
        Some(lines.shape(text, base))
    }

    /// One run in a direction the caller resolved; none when it is plain and needs no shaping.
    pub fn run(&self, text: &str, right_to_left: bool) -> Option<Arc<ShapedLine>> {
        let Kind::Embedded { lines, .. } = &self.kind else {
            return None;
        };
        if !right_to_left && !needs_bidi(text) {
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

    /// The character code of a glyph of the shaped text. A mirrored bracket the font was not built with, because the
    /// text had no right-to-left character, is drawn with the glyph the character itself has.
    pub fn code_of(&self, line: &ShapedLine, glyph: &LineGlyph) -> [u8; 2] {
        let Kind::Embedded { font, lines } = &self.kind else {
            return [0, 0];
        };
        let mut code = font
            .glyph_codes
            .get(&glyph.shaped.glyph)
            .copied()
            .unwrap_or(0);
        if code == 0
            && glyph.mirrored
            && let Some(c) = char_at_unit(&line.text, glyph.start)
        {
            let gid = lines.font().glyph_for_code_point(i64::from(c as u32));
            code = font.glyph_codes.get(&gid).copied().unwrap_or(0);
        }
        [(code >> 8) as u8, code as u8]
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
                for c in word.chars() {
                    let mut next = line.clone();
                    next.push(c);
                    if !line.is_empty() && self.width(&next, size) > max_width {
                        lines.push(std::mem::take(&mut line));
                    }
                    line.push(c);
                }
            }
            lines.push(line.trim_end().to_string());
            if self.is_embedded() && (right_to_left.is_some() || needs_bidi(paragraph)) {
                let rtl = right_to_left.unwrap_or_else(|| self.is_right_to_left(paragraph));
                self.direct(&mut lines, first, rtl);
            }
        }
        lines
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

    /// Whether the first strong character of the text is right to left, which makes it a right-to-left paragraph.
    pub fn is_right_to_left(&self, text: &str) -> bool {
        needs_bidi(text) && BidiParagraph::new(text, None).level == 1
    }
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
