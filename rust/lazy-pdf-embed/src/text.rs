//! Text helpers of the writers.

use unicode_segmentation::UnicodeSegmentation;

/// .NET's ReplaceLineEndings: CRLF, CR, LF, FF, NEL, LS and PS become `with` each.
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

/// The pieces of the text a line may be broken between: extended grapheme clusters, so that a letter keeps its marks
/// and a conjunct its virama.
pub fn clusters(text: &str) -> impl Iterator<Item = &str> {
    UnicodeSegmentation::graphemes(text, true)
}
