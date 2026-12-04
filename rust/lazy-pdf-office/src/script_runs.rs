//! Cuts text into the stretches Word and PowerPoint format apart: Hebrew and Arabic letters (complex script) and the
//! rest.

use lazy_pdf_embed::{is_arabic, is_hebrew};

/// The stretches of `text` in order. Digits, spaces and punctuation go with the letters before them, or with the
/// first letter after them when the text starts with some.
pub fn split(text: &str) -> Vec<(String, bool)> {
    let chars: Vec<char> = text.chars().collect();
    let first = chars.iter().find_map(|&c| kind(c as i32));
    let any_complex = chars
        .iter()
        .any(|&c| is_hebrew(c as i32) || is_arabic(c as i32));
    let Some(first) = first.filter(|_| any_complex) else {
        return vec![(text.to_string(), false)];
    };
    let mut parts = Vec::new();
    let mut current = first;
    let mut piece = String::new();
    for c in chars {
        let k = kind(c as i32).unwrap_or(current);
        if k != current && !piece.is_empty() {
            parts.push((std::mem::take(&mut piece), current == 1));
        }
        current = k;
        piece.push(c);
    }
    parts.push((piece, current == 1));
    parts
}

// 1 for a complex-script letter, 0 for a letter of another script, none for a character that has no script of its own.
fn kind(cp: i32) -> Option<i32> {
    if is_hebrew(cp) || is_arabic(cp) {
        return Some(1);
    }
    let neutral = cp < 0x41
        || (0x5B..=0x60).contains(&cp)
        || (0x7B..=0xBF).contains(&cp)
        || (0x2000..=0x2BFF).contains(&cp)
        || (0xFE00..=0xFE0F).contains(&cp)
        || cp == 0x200F;
    if neutral { None } else { Some(0) }
}
