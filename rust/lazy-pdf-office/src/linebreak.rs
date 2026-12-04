//! Where a line may end: a subset of UAX 14 that covers spaces, hyphens, dashes, slashes, no-break characters,
//! quotes and brackets, and Chinese, Japanese text with the usual closing and opening marks kept off the line
//! edges. Hangul and everything else breaks only at spaces. No hyphenation.

/// The code point a picture takes in the text; it breaks like an ideograph.
pub const OBJECT_CODE: i32 = 0xFFFC;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Letter,
    Digit,
    Space,
    Tab,
    Newline,
    ZeroWidth,
    Glue,
    Hyphen,
    After,
    Dash,
    Slash,
    Open,
    Close,
    Quote,
    Currency,
    Ideo,
    IdeoOpen,
    IdeoClose,
    Object,
}

/// Entry i is true when a line may end before code point i. Entry 0 is never true.
pub fn opportunities(text: &[i32]) -> Vec<bool> {
    let kinds: Vec<Kind> = text.iter().map(|&c| kind_of(c)).collect();
    let mut result = vec![false; text.len()];
    // Opening marks keep the word after them even across spaces, so the last solid kind is tracked.
    let mut solid = Kind::Letter;
    for i in 1..text.len() {
        if !matches!(
            kinds[i - 1],
            Kind::Space | Kind::Tab | Kind::ZeroWidth | Kind::Newline
        ) {
            solid = kinds[i - 1];
        }
        result[i] = allowed(&kinds, i, solid);
    }
    result
}

fn allowed(kinds: &[Kind], i: usize, solid: Kind) -> bool {
    let (before, after) = (kinds[i - 1], kinds[i]);
    if before == Kind::Newline {
        return true;
    }
    if after == Kind::Newline || after == Kind::ZeroWidth {
        return false;
    }
    if before == Kind::ZeroWidth {
        return true;
    }
    if matches!(after, Kind::Space | Kind::Tab) {
        return false;
    }
    if before == Kind::Glue || after == Kind::Glue {
        return false;
    }
    if matches!(
        after,
        Kind::Close | Kind::Slash | Kind::Hyphen | Kind::After | Kind::IdeoClose | Kind::Quote
    ) {
        return false;
    }
    if matches!(before, Kind::Space | Kind::Tab) {
        return !matches!(solid, Kind::Open | Kind::IdeoOpen);
    }
    if matches!(
        before,
        Kind::Open | Kind::IdeoOpen | Kind::Currency | Kind::Quote
    ) {
        return false;
    }
    if before == Kind::Object || after == Kind::Object {
        return true;
    }
    if before == Kind::Hyphen {
        // C# precedence: (i >= 2 && kinds[i-2] is Letter or Digit or Ideo) && after != Digit
        return i >= 2
            && matches!(kinds[i - 2], Kind::Letter | Kind::Digit | Kind::Ideo)
            && after != Kind::Digit;
    }
    if before == Kind::After {
        return true;
    }
    if before == Kind::Slash {
        return after != Kind::Digit;
    }
    if before == Kind::Dash || after == Kind::Dash {
        return before != after;
    }
    is_ideographic(before) || is_ideographic(after)
}

fn is_ideographic(kind: Kind) -> bool {
    matches!(kind, Kind::Ideo | Kind::IdeoOpen | Kind::IdeoClose)
}

fn kind_of(c: i32) -> Kind {
    match c {
        0x20 | 0x1680 | 0x2000..=0x2006 | 0x2008..=0x200A | 0x205F => return Kind::Space,
        0x09 => return Kind::Tab,
        0x0A => return Kind::Newline,
        0x200B => return Kind::ZeroWidth,
        OBJECT_CODE => return Kind::Object,
        0xA0 | 0x2007 | 0x202F | 0x2011 | 0x2060 | 0xFEFF => return Kind::Glue,
        0x2D => return Kind::Hyphen,
        0x2010 | 0x2012 | 0x2013 => return Kind::After,
        0x2014 => return Kind::Dash,
        0x2F => return Kind::Slash,
        0x28 | 0x5B | 0x7B | 0x201C | 0x2018 | 0xAB | 0x2039 | 0xA1 | 0xBF => return Kind::Open,
        0x29 | 0x5D | 0x7D | 0x2C | 0x2E | 0x3A | 0x3B | 0x21 | 0x3F | 0x25 | 0x201D | 0x2019
        | 0xBB | 0x203A | 0x2030 | 0x2026 => return Kind::Close,
        0x22 | 0x27 => return Kind::Quote,
        0x24 | 0xA3 | 0xA5 | 0x20AC => return Kind::Currency,
        _ => {}
    }
    if (0x30..=0x39).contains(&c) {
        return Kind::Digit;
    }
    if !is_ideograph(c) {
        return Kind::Letter;
    }
    if IDEO_OPENERS.contains(&c) {
        return Kind::IdeoOpen;
    }
    if IDEO_CLOSERS.contains(&c) {
        return Kind::IdeoClose;
    }
    Kind::Ideo
}

fn is_ideograph(c: i32) -> bool {
    matches!(
        c,
        0x2E80..=0x303F
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF01..=0xFF60
            | 0xFF61..=0xFF9F
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFF
    )
}

const IDEO_OPENERS: &[i32] = &[
    0x3008, 0x300A, 0x300C, 0x300E, 0x3010, 0x3014, 0x3016, 0x3018, 0x301A, 0x301D, 0xFF08, 0xFF3B,
    0xFF5B, 0xFF5F, 0xFF62,
];

// Closing marks, small kana, the prolonged sound mark and iteration marks cannot start a line.
const IDEO_CLOSERS: &[i32] = &[
    0x3001, 0x3002, 0x3005, 0x3009, 0x300B, 0x300D, 0x300F, 0x3011, 0x3015, 0x3017, 0x3019, 0x301B,
    0x301E, 0x301F, 0x303B, 0x309B, 0x309C, 0x309D, 0x309E, 0x30FB, 0x30FC, 0x30FD, 0x30FE, 0x3041,
    0x3043, 0x3045, 0x3047, 0x3049, 0x3063, 0x3083, 0x3085, 0x3087, 0x308E, 0x3095, 0x3096, 0x30A1,
    0x30A3, 0x30A5, 0x30A7, 0x30A9, 0x30C3, 0x30E3, 0x30E5, 0x30E7, 0x30EE, 0x30F5, 0x30F6, 0xFF01,
    0xFF09, 0xFF0C, 0xFF0E, 0xFF1A, 0xFF1B, 0xFF1F, 0xFF3D, 0xFF5D, 0xFF60, 0xFF63, 0xFF64, 0xFF9E,
    0xFF9F,
];
