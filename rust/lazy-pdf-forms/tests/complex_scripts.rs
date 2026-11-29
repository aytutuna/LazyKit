// Fields filled and flattened in Arabic and Devanagari, set by rustybuzz in a Noto font (testdata/pdf/fonts/noto): the
// text is drawn joined or built, and what a reader copies back is the text that was typed.

mod common;

use std::sync::Arc;

use common::{dump_all, fixtures, golden_bytes};
use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_forms::Form;
use lazy_pdf_syntax::Document;
use lazy_pdf_text::{TextPage, TextPageOptions};

struct OneFont(Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

fn noto(name: &str) -> Arc<dyn FontSource> {
    Arc::new(OneFont(golden_bytes(&format!(
        "fonts/noto/Noto{name}-Regular.ttf"
    ))))
}

const ARABIC: &str =
    "\u{644}\u{627} \u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{650}\u{633}\u{652}\u{645}\u{650}";
const DEVANAGARI: &str =
    "\u{915}\u{94D}\u{937}\u{924}\u{94D}\u{930}\u{93F}\u{92F} \u{915}\u{930}\u{94D}\u{92E}";

fn page_text(doc: &mut Document, annotations: bool) -> String {
    let pages = doc.pages();
    let options = TextPageOptions {
        include_annotations: annotations,
        ..TextPageOptions::default()
    };
    TextPage::create(doc, &pages[0], &options)
        .text()
        .to_string()
}

#[test]
fn a_field_filled_in_arabic_or_devanagari_draws_and_reads_back() {
    for (font, text) in [("SansArabic", ARABIC), ("SansDevanagari", DEVANAGARI)] {
        let mut doc = fixtures::open_standard();
        let mut form = Form::read_with_fonts(&mut doc, noto(font));
        let result = form.set_value(&mut doc, "name", Some(text)).unwrap();
        assert!(result.undrawn.is_empty(), "{font}");
        assert!(dump_all(&mut doc).contains("/Subtype /Type0"), "{font}");
        assert_eq!(form.find("name").unwrap().value.as_deref(), Some(text));
        assert!(page_text(&mut doc, true).contains(text), "{font}");
    }
}

#[test]
fn flattening_burns_the_shaped_text_into_the_page() {
    for (font, text) in [("SansArabic", ARABIC), ("SansDevanagari", DEVANAGARI)] {
        let mut doc = fixtures::open_standard();
        let mut form = Form::read_with_fonts(&mut doc, noto(font));
        form.set_value(&mut doc, "name", Some(text)).unwrap();
        form.set_value(&mut doc, "bio", Some(text)).unwrap();
        assert!(form.flatten(&mut doc, None).unwrap() >= 2);
        let copied = page_text(&mut doc, false);
        assert_eq!(copied.matches(text).count(), 2, "{font}: {copied:?}");
    }
}

#[test]
fn a_multiline_field_breaks_a_long_text_between_words_and_clusters() {
    // Typed with a font size set, so that the text has to wrap.
    let long = [DEVANAGARI; 12].join(" ");
    let mut doc = fixtures::open(fixtures::standard("/NeedAppearances true"));
    let mut form = Form::read_with_fonts(&mut doc, noto("SansDevanagari"));
    let result = form.set_value(&mut doc, "bio", Some(&long)).unwrap();
    assert!(result.undrawn.is_empty());
    let copied = page_text(&mut doc, true);
    assert!(copied.lines().count() > 1, "{copied:?}");
    let words: Vec<&str> = copied.split_whitespace().collect();
    assert_eq!(words.join(" "), long, "{copied:?}");
}

// A form font built for earlier text holds the isolated letters; a ligature or conjunct typed next needs glyphs it does
// not hold, so the field gets a new font and shows the text, never boxes.
#[test]
fn a_later_ligature_or_conjunct_gets_its_own_glyphs_not_boxes() {
    for (font, first, second) in [
        ("SansArabic", "\u{644} \u{627}", "\u{644}\u{627}"),
        (
            "SansDevanagari",
            "\u{915} \u{937} \u{94D}",
            "\u{915}\u{94D}\u{937}",
        ),
    ] {
        let mut doc = fixtures::open_standard();
        let mut form = Form::read_with_fonts(&mut doc, noto(font));
        form.set_value(&mut doc, "name", Some(first)).unwrap();
        let result = form.set_value(&mut doc, "name", Some(second)).unwrap();
        assert!(result.undrawn.is_empty(), "{font}");
        assert!(page_text(&mut doc, true).contains(second), "{font}");
    }
}
