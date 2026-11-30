//! The right-to-left scripts the writers lay out.

use lazy_pdf_text::{BidiType, bidi_type_of};

pub fn is_hebrew(cp: i32) -> bool {
    matches!(cp, 0x0590..=0x05FF | 0xFB1D..=0xFB4F)
}

pub fn is_arabic(cp: i32) -> bool {
    matches!(cp, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Whether the character belongs to a script whose letters join (Arabic and its supplements, Syriac, N'Ko, Mandaic,
/// Hanifi Rohingya, Adlam, Mongolian), so that its form depends on its neighbours. The digits, Thaana (which does not
/// join) and the byte order mark are not counted.
pub fn needs_joining(cp: i32) -> bool {
    match cp {
        0x0660..=0x0669 | 0x06F0..=0x06F9 | 0x0780..=0x07BF | 0xFEFF => false,
        0x0600..=0x07FF
        | 0x0840..=0x085F
        | 0x0870..=0x08FF
        | 0x1800..=0x18AF
        | 0xFB50..=0xFDFF
        | 0xFE70..=0xFEFE
        | 0x10D00..=0x10D3F
        | 0x10EC0..=0x10EFF
        | 0x1E900..=0x1E95F => true,
        _ => false,
    }
}

pub fn has_hebrew<S: AsRef<str>>(texts: &[S]) -> bool {
    texts
        .iter()
        .any(|t| t.as_ref().chars().any(|c| is_hebrew(c as i32)))
}

pub fn has_arabic<S: AsRef<str>>(texts: &[S]) -> bool {
    texts
        .iter()
        .any(|t| t.as_ref().chars().any(|c| is_arabic(c as i32)))
}

/// Whether the text needs the bidi algorithm: a right-to-left letter, or a mark or embedding that sets a direction.
pub fn needs_bidi(text: &str) -> bool {
    text.chars().any(|c| needs_bidi_cp(c as i32))
}

/// Whether the text needs the shaper: the bidi algorithm, or letters that are built from several characters or placed
/// by their neighbours (Indic scripts, Thai, Lao, Tibetan, Myanmar, Khmer and the other Brahmic scripts). Latin,
/// Greek, Cyrillic and the CJK scripts are drawn from the cmap alone.
pub fn needs_shaping(text: &str) -> bool {
    text.chars()
        .any(|c| needs_bidi_cp(c as i32) || is_complex(c as i32))
}

/// A character of a script whose letters the font must build or position.
pub fn is_complex(cp: i32) -> bool {
    matches!(
        cp,
        0x0900..=0x0DFF
            | 0x0E00..=0x0FFF
            | 0x1000..=0x109F
            | 0x1780..=0x17FF
            | 0x1800..=0x18AF
            | 0x1A20..=0x1AAF
            | 0x1B00..=0x1CFF
            | 0xA800..=0xABFF
            | 0x11000..=0x11FFF
    )
}

pub fn needs_bidi_cp(cp: i32) -> bool {
    is_hebrew(cp)
        || is_arabic(cp)
        || is_bidi_control(cp)
        || cp >= 0x0700 && matches!(bidi_type_of(cp), BidiType::R | BidiType::Al | BidiType::An)
}

/// A direction mark or embedding control: it sets a direction but has no glyph.
pub fn is_bidi_control(cp: i32) -> bool {
    matches!(cp, 0x200E | 0x200F | 0x061C | 0x202A..=0x202E | 0x2066..=0x2069)
}

/// Marks and joiners that carry direction or joining only; the cmap has no glyph for them.
pub fn is_invisible(cp: i32) -> bool {
    matches!(cp, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x2069 | 0x061C | 0xFEFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scripts_that_join_are_counted_block_by_block() {
        for (name, cp) in [
            ("Arabic", 0x0645),
            ("Arabic Supplement", 0x0750),
            ("Arabic Extended-A", 0x08A0),
            ("Arabic Extended-B", 0x0870),
            ("Arabic Extended-C", 0x10EC0),
            ("Arabic presentation forms A", 0xFB50),
            ("Arabic presentation forms B", 0xFE70),
            ("Syriac", 0x0710),
            ("N'Ko", 0x07CA),
            ("Mandaic", 0x0840),
            ("Hanifi Rohingya", 0x10D00),
            ("Adlam", 0x1E900),
            ("Mongolian", 0x1820),
        ] {
            assert!(needs_joining(cp), "{name}");
        }
    }

    #[test]
    fn what_does_not_join_is_not_counted() {
        for cp in [
            0x0660, 0x0669, 0x06F0, 0x06F9, 0xFEFF, 0x05D0, 0x0780, 0x0061, 0x0041,
        ] {
            assert!(!needs_joining(cp), "{cp:X}");
        }
    }
}
