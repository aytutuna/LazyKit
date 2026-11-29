//! A font a field's text is set in: one of the form's /DR fonts. Text its characters cannot show needs a font added
//! to the file, which this layer does not do yet; the callers refuse such text.

use std::collections::HashMap;

use lazy_pdf_annots::util;
use lazy_pdf_fonts::{ContentWriter, PdfFont};
use lazy_pdf_syntax::{Dict, Document, Object, Ref};

pub struct FormFont {
    pub name: String,
    pub reference: Ref,
    /// In em; the descent is negative.
    pub ascent: f64,
    pub descent: f64,
    codes: HashMap<char, (u8, f64)>,
}

impl FormFont {
    pub fn line_height(&self, size: f64) -> f64 {
        (self.ascent - self.descent) * size
    }

    /// A simple font of the form's resources, or none for one the text cannot be encoded for: Type0 and Type3
    /// fonts, and one written as a direct dictionary. The characters it can show are those its encoding gives a
    /// Unicode value.
    pub fn from_resource(doc: &mut Document, name: &str, resources: &Dict) -> Option<FormFont> {
        let fonts = util::dict(doc, resources, "Font")?;
        let entry = fonts.get(name)?;
        let Object::Ref(reference) = entry else {
            return None;
        };
        let dictionary = util::resolve_dict(doc, entry)?;
        let font = PdfFont::new(doc, &dictionary);
        if font.is_composite() || font.is_type3() {
            return None;
        }
        let mut codes = HashMap::new();
        for code in 32u8..=255 {
            let (_, c) = font.read(&[code]);
            if let Some(text) = &c.unicode {
                let mut chars = text.chars();
                if let (Some(rune), None) = (chars.next(), chars.next()) {
                    codes.entry(rune).or_insert((code, c.width));
                }
            }
        }
        if !codes.contains_key(&'\u{A0}')
            && let Some(space) = codes.get(&' ').copied()
        {
            codes.insert('\u{A0}', space);
        }
        Some(FormFont {
            name: name.to_string(),
            reference: *reference,
            ascent: if font.ascent > 0.0 {
                font.ascent / 1000.0
            } else {
                0.8
            },
            descent: if font.descent < 0.0 {
                font.descent / 1000.0
            } else {
                -0.2
            },
            codes,
        })
    }

    pub fn can_show(&self, text: &str) -> bool {
        text.chars()
            .all(|c| (c as u32) < 0x20 || self.codes.contains_key(&c))
    }

    pub fn show(&self, writer: &mut ContentWriter, text: &str) {
        if !text.is_empty() {
            writer.show(&self.encode(text));
        }
    }

    pub fn encode(&self, text: &str) -> Vec<u8> {
        text.chars()
            .filter(|c| (*c as u32) >= 0x20)
            .filter_map(|c| self.codes.get(&c).map(|(code, _)| *code))
            .collect()
    }

    pub fn width(&self, text: &str, size: f64) -> f64 {
        let units: f64 = text
            .chars()
            .filter(|c| (*c as u32) >= 0x20)
            .filter_map(|c| self.codes.get(&c).map(|(_, w)| *w))
            .sum();
        units * size / 1000.0
    }

    /// Lines no wider than `max_width`: broken at spaces and newlines, a word wider than the box at the character.
    /// Widths add up character by character, so each word is measured once.
    pub fn wrap(&self, text: &str, size: f64, max_width: f64) -> Vec<String> {
        let space = self.width(" ", size);
        let mut lines = Vec::new();
        for paragraph in line_ends_to_lf(text).split('\n') {
            let mut line = String::new();
            let mut line_width = 0.0;
            for word in paragraph.split(' ') {
                let word_width = self.width(word, size);
                let joined = if line.is_empty() {
                    word_width
                } else {
                    line_width + space + word_width
                };
                if joined <= max_width {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(word);
                    line_width = joined;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                    line_width = 0.0;
                }
                for c in word.chars() {
                    let w = self.width(c.encode_utf8(&mut [0; 4]), size);
                    if !line.is_empty() && line_width + w > max_width {
                        lines.push(std::mem::take(&mut line));
                        line_width = 0.0;
                    }
                    line.push(c);
                    line_width += w;
                }
            }
            lines.push(line);
        }
        lines
    }
}

/// .NET's ReplaceLineEndings: CRLF, CR, LF, FF, NEL, LS and PS become one line feed each.
pub fn replace_line_endings(text: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str(with);
            }
            '\n' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push_str(with),
            c => out.push(c),
        }
    }
    out
}

fn line_ends_to_lf(text: &str) -> String {
    replace_line_endings(text, "\n")
}

/// Whether the text has characters of a right-to-left script, which a kept simple font would show in logical order.
pub fn needs_bidi(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32,
            0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF
            | 0x200F | 0x202B | 0x202E | 0x2067)
    })
}
