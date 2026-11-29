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
/// and a conjunct its virama, and a Thai or Lao leading vowel stays with the consonant it is written before. Thai has no
/// spaces between words and breaking it at words needs a dictionary; this only keeps its clusters whole.
pub fn clusters(text: &str) -> impl Iterator<Item = &str> {
    let mut pieces: Vec<&str> = Vec::new();
    let mut from: Option<usize> = None;
    let mut offset = 0;
    for piece in UnicodeSegmentation::graphemes(text, true) {
        let start = from.unwrap_or(offset);
        offset += piece.len();
        let leading = piece
            .chars()
            .next_back()
            .is_some_and(|c| matches!(c, '\u{E40}'..='\u{E44}' | '\u{EC0}'..='\u{EC4}'));
        if leading {
            from = Some(start);
        } else {
            pieces.push(&text[start..offset]);
            from = None;
        }
    }
    if let Some(start) = from {
        pieces.push(&text[start..]);
    }
    pieces.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_vowel_stays_with_its_consonant() {
        let thai = "\u{E40}\u{E01}\u{E44}\u{E02}\u{E49}\u{E32}";
        assert_eq!(
            clusters(thai).collect::<Vec<_>>(),
            ["\u{E40}\u{E01}", "\u{E44}\u{E02}\u{E49}", "\u{E32}"]
        );
        let lao = "\u{EC0}\u{E81}";
        assert_eq!(clusters(lao).collect::<Vec<_>>(), [lao]);
        assert_eq!(clusters("ab").collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(clusters("a\u{E40}").collect::<Vec<_>>(), ["a", "\u{E40}"]);
    }

    #[test]
    fn a_conjunct_is_one_cluster() {
        assert_eq!(clusters("\u{915}\u{94D}\u{937}\u{93F}").count(), 1);
    }
}
