// The writers golden's page editor cases: text boxes, replacing a word in a Helvetica line, and replacing a whole line
// or a word of a Hebrew line made by the text box writer.

mod common;

use common::pdf::TestPdf;
use common::writers::{blank, cases_of, commit, dump, open, script_font};
use lazy_pdf_edit::editor::{PageEditor, TextBoxStyle};
use lazy_pdf_embed::FontStyles;
use lazy_pdf_syntax::{Document, Rect};
use lazy_pdf_text::TextRange;

fn style() -> TextBoxStyle {
    TextBoxStyle {
        family: "Script Sans".into(),
        style: FontStyles::REGULAR,
        size: 14.0,
        ..TextBoxStyle::default()
    }
}

fn area() -> Rect {
    Rect::new(50.0, 600.0, 250.0, 700.0)
}

// A one page file, 600 by 800, with Helvetica as /F1 and Times as /F2.
fn hello() -> Document {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R /F2 6 0 R>>>>>>",
    );
    pdf.stream(4, "", b"BT /F1 12 Tf 50 700 Td (Hello world) Tj ET");
    pdf.obj(
        5,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    pdf.obj(
        6,
        "<</Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding>>",
    );
    open(pdf.finish())
}

// The characters of the page, to find a word in.
fn find(doc: &mut Document, editor: &PageEditor, word: &str) -> TextRange {
    let page = editor.text(doc, 0).unwrap();
    let chars: Vec<String> = page.chars.iter().map(|c| c.text.clone()).collect();
    let all: String = chars.concat();
    let at = all.find(word).unwrap_or_else(|| panic!("{word} in {all}"));
    let start = all[..at].chars().count();
    TextRange::new(start, start + word.chars().count())
}

fn whole(doc: &mut Document, editor: &PageEditor) -> TextRange {
    let page = editor.text(doc, 0).unwrap();
    TextRange::new(
        page.lines.first().unwrap().range.start,
        page.lines.last().unwrap().range.end,
    )
}

#[test]
fn the_textbox_cases_are_the_golden_file() {
    let source = script_font();
    let editor = PageEditor::new(Some(&source));
    let mut checked = 0;
    for (command, text, expected) in cases_of("textbox") {
        let mut doc = blank();
        let result = editor.add_text_box(&mut doc, 0, area(), &text, &style());
        assert!(result.done, "{command}: {result:?}");
        assert_eq!(dump(&mut commit(&mut doc)), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 4);
}

#[test]
fn the_edit_cases_are_the_golden_file() {
    let source = script_font();
    let editor = PageEditor::new(Some(&source));
    let mut checked = 0;
    for (command, text, expected) in cases_of("edit") {
        let mut doc = hello();
        let range = find(&mut doc, &editor, "world");
        let result = editor.replace_text(&mut doc, 0, range, &text);
        assert!(result.done, "{command}: {result:?}");
        assert_eq!(dump(&mut commit(&mut doc)), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 3);
}

fn line_of_hebrew(editor: &PageEditor) -> Document {
    let mut doc = blank();
    let result = editor.add_text_box(&mut doc, 0, area(), "אבג דהו", &style());
    assert!(result.done, "{result:?}");
    commit(&mut doc)
}

#[test]
fn the_editrtl_cases_are_the_golden_file() {
    let source = script_font();
    let editor = PageEditor::new(Some(&source));
    let mut checked = 0;
    for (command, text, expected) in cases_of("editrtl") {
        let mut doc = line_of_hebrew(&editor);
        let range = whole(&mut doc, &editor);
        let result = editor.replace_text(&mut doc, 0, range, &text);
        assert!(result.done, "{command}: {result:?}");
        assert_eq!(dump(&mut commit(&mut doc)), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 4);
}

#[test]
fn the_editpart_cases_are_the_golden_file() {
    let source = script_font();
    let editor = PageEditor::new(Some(&source));
    let mut checked = 0;
    for (command, text, expected) in cases_of("editpart") {
        let mut doc = line_of_hebrew(&editor);
        let range = find(&mut doc, &editor, "דהו");
        let result = editor.replace_text(&mut doc, 0, range, &text);
        assert!(result.done, "{command}: {result:?}");
        assert_eq!(dump(&mut commit(&mut doc)), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 2);
}
