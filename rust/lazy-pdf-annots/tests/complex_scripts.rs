// Free text and stamps in Arabic and Devanagari, set by rustybuzz in a Noto font (testdata/pdf/fonts/noto): the
// annotation is written and its appearance reads back as the text that was typed.

mod common;

use lazy_pdf_annots::text_box::Fonts;
use lazy_pdf_annots::writer::{self, FreeTextStyle};
use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Rect};
use lazy_pdf_text::{TextPage, TextPageOptions};

struct OneFont(Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

fn blank() -> Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    Document::open(pdf.finish(), Box::new(StandardFilters)).unwrap()
}

const ARABIC: &str =
    "\u{644}\u{627} \u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{650}\u{633}\u{652}\u{645}\u{650}";
const DEVANAGARI: &str = "\u{915}\u{94D}\u{937}\u{924}\u{94D}\u{930}\u{93F}\u{92F} \u{915}\u{930}\u{94D}\u{92E} \u{915}\u{93F}\u{924}\u{93E}\u{92C}";

fn source(font: &str) -> OneFont {
    OneFont(common::golden_bytes(&format!(
        "fonts/noto/Noto{font}-Regular.ttf"
    )))
}

// What the page's annotations show, read from the saved file.
fn annotation_text(mut doc: Document) -> String {
    let saved = doc.save_incremental().unwrap();
    let mut doc = Document::open(saved, Box::new(StandardFilters)).unwrap();
    let pages = doc.pages();
    let options = TextPageOptions {
        include_annotations: true,
        ..TextPageOptions::default()
    };
    TextPage::create(&mut doc, &pages[0], &options)
        .text()
        .trim()
        .to_string()
}

fn free_text(font: &str, text: &str, rich: Option<&str>) -> String {
    let mut doc = blank();
    let page = doc.pages()[0].clone();
    let source = source(font);
    let mut fonts = Fonts::new(Some(&source));
    writer::add_free_text(
        &mut doc,
        &page,
        Rect::new(50.0, 600.0, 450.0, 700.0),
        text,
        Some(&FreeTextStyle {
            rich_text: rich.map(String::from),
            ..FreeTextStyle::default()
        }),
        Some(&writer::Style::default()),
        None,
        None,
        &mut fonts,
    )
    .unwrap();
    annotation_text(doc)
}

#[test]
fn free_text_in_arabic_and_devanagari_is_drawn_and_reads_back() {
    assert_eq!(free_text("SansArabic", ARABIC, None), ARABIC);
    assert_eq!(free_text("SansDevanagari", DEVANAGARI, None), DEVANAGARI);
}

#[test]
fn rich_free_text_in_arabic_and_devanagari_is_drawn_and_reads_back() {
    for (font, text) in [("SansArabic", ARABIC), ("SansDevanagari", DEVANAGARI)] {
        let rich =
            format!("<body xmlns=\"http://www.w3.org/1999/xhtml\"><p><b>{text}</b></p></body>");
        assert_eq!(free_text(font, "", Some(&rich)), text, "{font}");
    }
}

#[test]
fn a_long_devanagari_free_text_breaks_between_words() {
    let long = vec![DEVANAGARI; 8].join(" ");
    let copied = free_text("SansDevanagari", &long, None);
    assert!(copied.lines().count() > 1, "{copied:?}");
    assert_eq!(
        copied.split_whitespace().collect::<Vec<_>>().join(" "),
        long
    );
}

#[test]
fn a_stamp_in_arabic_is_drawn_and_reads_back() {
    let mut doc = blank();
    let page = doc.pages()[0].clone();
    let source = source("SansArabic");
    let mut fonts = Fonts::new(Some(&source));
    writer::add_stamp(
        &mut doc,
        &page,
        Rect::new(100.0, 600.0, 400.0, 660.0),
        ARABIC,
        None,
        None,
        &mut fonts,
    )
    .unwrap();
    assert_eq!(annotation_text(doc), ARABIC);
}
