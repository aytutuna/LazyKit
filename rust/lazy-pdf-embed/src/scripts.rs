//! The right-to-left scripts the writers lay out.

use lazy_pdf_text::{BidiType, bidi_type_of};

pub fn is_hebrew(cp: i32) -> bool {
    matches!(cp, 0x0590..=0x05FF | 0xFB1D..=0xFB4F)
}

pub fn is_arabic(cp: i32) -> bool {
    matches!(cp, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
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
