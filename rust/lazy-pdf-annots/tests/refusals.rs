// Text no font can be had for is refused with the file as it was: nothing written, not even a font the text before it
// needed. Arabic is refused when the font has no Arabic substitution tables: unjoined letters would be broken Arabic.

mod common;

use lazy_pdf_annots::text_box::Fonts;
use lazy_pdf_annots::writer::{self, FreeTextStyle, WriteError};
use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_syntax::{Document, Rect};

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
    Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

const ARABIC: &str = "\u{645}\u{631}\u{62D}\u{628}\u{627}";

fn source() -> OneFont {
    // A font that has the Arabic letters but no tables to join them is not used.
    OneFont(common::golden_bytes("shaping/script.ttf"))
}

fn free_text(text: &str, rich: Option<&str>) -> (Result<u32, WriteError>, Vec<u8>, Vec<u8>) {
    let mut doc = blank();
    let page = doc.pages()[0].clone();
    let before = doc.save_incremental().unwrap();
    let source = source();
    let mut fonts = Fonts::new(Some(&source));
    let result = writer::add_free_text(
        &mut doc,
        &page,
        Rect::new(50.0, 600.0, 250.0, 700.0),
        text,
        Some(&FreeTextStyle {
            rich_text: rich.map(String::from),
            ..FreeTextStyle::default()
        }),
        Some(&writer::Style {
            width: 2.0,
            color: Some(vec![1.0, 0.0, 0.0]),
            opacity: 0.5,
            ..writer::Style::default()
        }),
        None,
        None,
        &mut fonts,
    );
    (result, before, doc.save_incremental().unwrap())
}

#[test]
fn arabic_free_text_is_refused_and_the_file_is_as_it_was() {
    let (result, before, after) = free_text(ARABIC, None);
    assert_eq!(result, Err(WriteError::NoFont));
    assert_eq!(before, after);
}

#[test]
fn a_later_run_no_font_can_show_leaves_no_font_of_the_earlier_runs() {
    let rich = format!(
        "<body xmlns=\"http://www.w3.org/1999/xhtml\"><p style=\"font-family:Courier\">plain</p><p style=\"font-family:Times New Roman\">more</p><p>{ARABIC}</p></body>"
    );
    let (result, before, after) = free_text("", Some(&rich));
    assert_eq!(result, Err(WriteError::NoFont));
    assert_eq!(before, after);
}

#[test]
fn an_arabic_stamp_is_refused_and_the_file_is_as_it_was() {
    let mut doc = blank();
    let page = doc.pages()[0].clone();
    let before = doc.save_incremental().unwrap();
    let source = source();
    let mut fonts = Fonts::new(Some(&source));
    let result = writer::add_stamp(
        &mut doc,
        &page,
        Rect::new(100.0, 600.0, 300.0, 660.0),
        ARABIC,
        None,
        None,
        &mut fonts,
    );
    assert_eq!(result, Err(WriteError::NoFont));
    assert_eq!(before, doc.save_incremental().unwrap());
}

#[test]
fn hebrew_free_text_is_still_drawn() {
    let (result, _, _) = free_text("\u{5D0}\u{5D1}\u{5D2}", None);
    assert!(result.is_ok());
}
