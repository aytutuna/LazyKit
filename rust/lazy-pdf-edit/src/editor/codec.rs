//! What a font already in the file can show: the bytes and width of each character it has a glyph for, read back from its
//! encoding or CMap. A font cut down to a subset has glyphs for the characters the file uses and no more.

use std::collections::HashMap;

use lazy_pdf_embed::FontStyles;
use lazy_pdf_fonts::{FontChar, PdfFont};

/// The bytes a character is shown with, its width in 1/1000 em, and whether word spacing applies to it.
#[derive(Debug, Clone)]
pub struct FontCode {
    pub bytes: Vec<u8>,
    pub width: f64,
    pub is_space: bool,
}

pub struct FontCodec {
    codes: HashMap<String, FontCode>,
}

impl FontCodec {
    pub fn new(font: &PdfFont) -> FontCodec {
        let mut codes = HashMap::new();
        let mut add = |ch: &FontChar| {
            let Some(unicode) = ch.unicode.as_ref().filter(|u| !u.is_empty()) else {
                return;
            };
            if unicode.chars().any(char::is_control) {
                return;
            }
            let blank = unicode.chars().all(char::is_whitespace);
            if ch.width <= 0.0 && !blank {
                return;
            }
            if !font.can_draw(ch) {
                return;
            }
            let bytes: Vec<u8> = (0..ch.length)
                .map(|i| (ch.code >> (8 * (ch.length - 1 - i))) as u8)
                .collect();
            codes.entry(unicode.clone()).or_insert(FontCode {
                bytes,
                width: ch.width,
                is_space: ch.is_space,
            });
        };
        if !font.is_composite() {
            for c in 0..=255u8 {
                add(&font.read(&[c]).1);
            }
        } else {
            for hi in 0..=255u8 {
                let (used, ch) = font.read(&[hi, 0, 0, 0]);
                if used == 1 {
                    add(&ch);
                    continue;
                }
                if used != 2 {
                    continue;
                }
                for lo in 0..=255u8 {
                    let (used, ch) = font.read(&[hi, lo, 0, 0]);
                    if used == 2 {
                        add(&ch);
                    }
                }
            }
        }
        FontCodec { codes }
    }

    pub fn get(&self, text: &str) -> Option<&FontCode> {
        self.codes.get(text)
    }
}

/// Picks a system font for characters the file's font cannot show, by the names and flags of the one that is there.
/// Family names to try, best first, and the style.
pub fn font_match(font: &PdfFont) -> (Vec<String>, FontStyles) {
    let name = &font.name;
    let cut = name.find(['-', ',']).filter(|&c| c > 0);
    let mut family = cut.map_or(name.as_str(), |c| &name[..c]).to_string();
    for suffix in ["PSMT", "MT", "PS"] {
        if family.len() > suffix.len() + 2 && family.ends_with(suffix) {
            family.truncate(family.len() - suffix.len());
            break;
        }
    }
    let spaced = split(&family);
    let style = FontStyles::new(font.is_bold, font.is_italic);
    let narrow = name.to_lowercase().contains("narrow")
        || name.to_lowercase().contains("condensed")
        || name.contains("Cond");
    let mut families: Vec<String> = Vec::new();
    if narrow && !spaced.contains("Narrow") {
        families.push(format!("{spaced} Narrow"));
    }
    families.push(spaced);
    families.push(
        if font.is_fixed_pitch() {
            "Courier New"
        } else if font.is_serif() {
            "Times New Roman"
        } else {
            "Arial"
        }
        .to_string(),
    );
    let mut distinct: Vec<String> = Vec::new();
    for f in families {
        if !distinct.contains(&f) {
            distinct.push(f);
        }
    }
    (distinct, style)
}

fn split(name: &str) -> String {
    let mut out = String::new();
    let mut previous: Option<char> = None;
    for c in name.chars() {
        if c.is_uppercase() && previous.is_some_and(char::is_lowercase) {
            out.push(' ');
        }
        out.push(c);
        previous = Some(c);
    }
    out
}
