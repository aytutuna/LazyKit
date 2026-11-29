// Which font a text gets: the family asked for, the families that carry its script, then the fallbacks; the first that
// covers all the text, else the one that misses least.

mod common;

use std::collections::HashMap;

use common::{blank, golden_bytes, script_font};
use lazy_pdf_embed::{Embedder, FontFile, FontSource, FontStyles};

struct Fonts(HashMap<&'static str, Vec<u8>>);

impl FontSource for Fonts {
    fn find(&self, family: &str, _style: FontStyles) -> Option<FontFile> {
        self.0.get(family).map(|d| FontFile::new(d.clone()))
    }
}

fn fonts() -> Fonts {
    Fonts(HashMap::from([
        ("Carlito", golden_bytes("fonts/carlito/Carlito-Regular.ttf")),
        ("Script Sans", script_font()),
    ]))
}

fn missing(family: &str, text: &str) -> Option<Vec<i64>> {
    let mut doc = blank();
    let source = fonts();
    Embedder::new(Some(&source))
        .add_covering(&mut doc, family, FontStyles::REGULAR, &[text.to_string()])
        .map(|f| f.missing().to_vec())
}

#[test]
fn a_family_that_covers_the_text_is_taken() {
    assert_eq!(missing("Carlito", "\u{130}zmir \u{15F}"), Some(vec![]));
}

#[test]
fn text_that_fits_win_ansi_gets_a_standard_font_without_a_source() {
    let mut doc = blank();
    let font = Embedder::new(None)
        .add_covering(
            &mut doc,
            "Arial",
            FontStyles::REGULAR,
            &["caf\u{e9}".to_string()],
        )
        .unwrap();
    assert!(!font.is_embedded());
}

#[test]
fn the_font_that_misses_least_wins_when_none_covers() {
    // Carlito has no Hebrew and the script font no Turkish letters; the text has three Hebrew letters and one Turkish.
    let text = "\u{15F} \u{5D0}\u{5D1}\u{5D2}";
    assert_eq!(missing("Carlito", text), Some(vec![0x5D0, 0x5D1, 0x5D2]));
    // Asked for in the script font the miss is one letter; the fallbacks are tried after the family and do not exist.
    assert_eq!(missing("Script Sans", text), Some(vec![0x15F]));
}

#[test]
fn hebrew_text_tries_the_families_that_carry_hebrew() {
    let source = Fonts(HashMap::from([("Segoe UI", script_font())]));
    let texts = ["\u{5D0}\u{5D1}".to_string()];
    let mut doc = blank();
    let embedder = Embedder::new(Some(&source));
    // Nothing is found for the family asked for, but the first Hebrew family has a file.
    let font = embedder
        .add_covering(&mut doc, "Nothing", FontStyles::REGULAR, &texts)
        .unwrap();
    assert!(font.missing().is_empty());
    // Text without Hebrew gets no such search.
    let latin = ["abc".to_string()];
    assert!(
        embedder
            .add(&mut doc, "Nothing", FontStyles::REGULAR, &latin, false)
            .is_none()
    );
}

#[test]
fn arabic_text_gets_no_embedded_font() {
    let arabic = "\u{645}\u{631}\u{62D}";
    assert_eq!(missing("Carlito", arabic), None);
    assert_eq!(missing("Script Sans", &format!("{arabic} \u{5D0}")), None);
    // Hebrew, which needs no joining, is embedded.
    assert_eq!(missing("Script Sans", "\u{5D0}\u{5D1}"), Some(vec![]));
}

#[test]
fn text_with_a_byte_order_mark_or_arabic_digits_is_embedded() {
    assert_eq!(missing("Script Sans", "ab\u{FEFF}c"), Some(vec![]));
    // The digits of Arabic do not join; the script font has no glyph for them, which is reported, not refused.
    assert_eq!(missing("Script Sans", "a\u{661}"), Some(vec![0x661]));
}

#[test]
fn text_of_the_other_joining_scripts_gets_no_embedded_font() {
    for c in [
        '\u{710}',
        '\u{7CA}',
        '\u{840}',
        '\u{10D00}',
        '\u{1E900}',
        '\u{1820}',
        '\u{870}',
        '\u{10EC0}',
    ] {
        assert_eq!(missing("Script Sans", &format!("ab{c}")), None, "{c:?}");
    }
}
