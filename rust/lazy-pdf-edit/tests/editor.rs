// The page editor beyond the golden cases: what it refuses and leaves alone, what it does to marked content, and hostile
// pages.

mod common;

use common::pdf::TestPdf;
use common::writers::{blank, commit, dump, open, script_font};
use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
use lazy_pdf_edit::editor::{PageEditor, TextBoxStyle};
use lazy_pdf_syntax::{Document, Rect, SaveOptions};
use lazy_pdf_text::TextRange;

fn page_with(content: &str) -> Document {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", content.as_bytes());
    pdf.obj(
        5,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    open(pdf.finish())
}

fn hello() -> Document {
    page_with("BT /F1 12 Tf 50 700 Td (Hello world) Tj ET")
}

fn all_text(doc: &mut Document, editor: &PageEditor) -> String {
    let page = editor.text(doc, 0).unwrap();
    page.chars.iter().map(|c| c.text.as_str()).collect()
}

fn range_of(doc: &mut Document, editor: &PageEditor, word: &str) -> TextRange {
    let all = all_text(doc, editor);
    let at = all.find(word).unwrap_or_else(|| panic!("{word} in {all}"));
    let start = all[..at].chars().count();
    TextRange::new(start, start + word.chars().count())
}

fn text_after_commit(doc: &mut Document, editor: &PageEditor) -> String {
    let mut again = commit(doc);
    all_text(&mut again, editor)
}

#[test]
fn text_no_font_can_show_is_refused_and_nothing_changes() {
    let mut doc = hello();
    let before = dump(&mut doc);
    let none = PageEditor::new(None);
    let range = range_of(&mut doc, &none, "world");
    let result = none.replace_text(&mut doc, 0, range, "אבג");
    assert!(!result.done);
    assert_eq!(
        result.problem.as_deref(),
        Some("No font has these letters.")
    );
    assert_eq!(dump(&mut doc), before);

    // A font that has none of the letters: refused whole.
    let source = script_font();
    let editor = PageEditor::new(Some(&source));
    let result = editor.replace_text(&mut doc, 0, range, "αβγ");
    assert!(!result.done);
    assert!(result.problem.unwrap().starts_with("No font has"));
    assert_eq!(dump(&mut doc), before);
}

#[test]
fn a_text_box_with_text_no_font_can_show_is_refused() {
    let mut doc = blank();
    let before = dump(&mut doc);
    let editor = PageEditor::new(None);
    let area = Rect::new(50.0, 600.0, 250.0, 700.0);
    let result = editor.add_text_box(&mut doc, 0, area, "אבג", &TextBoxStyle::default());
    assert!(!result.done);
    assert_eq!(dump(&mut doc), before);
    for (area, text) in [
        (Rect::new(1.0, 1.0, 1.0, 9.0), "a"),
        (Rect::new(0.0, 0.0, 10.0, 10.0), ""),
    ] {
        let result = editor.add_text_box(&mut doc, 0, area, text, &TextBoxStyle::default());
        assert_eq!(result.problem.as_deref(), Some("The area is empty."));
    }
    let result = editor.add_text_box(&mut doc, 3, area, "a", &TextBoxStyle::default());
    assert!(!result.done);
    assert_eq!(dump(&mut doc), before);
}

#[test]
fn a_text_box_that_is_too_tall_for_its_area_says_so() {
    let mut doc = blank();
    let editor = PageEditor::new(None);
    let area = Rect::new(50.0, 700.0, 80.0, 712.0);
    let text = "one two three four five six seven eight nine ten";
    let result = editor.add_text_box(&mut doc, 0, area, text, &TextBoxStyle::default());
    assert!(result.done);
    assert!(result.overlaps);
}

#[test]
fn the_modify_bit_decides_for_a_user() {
    let mut plain = hello();
    let id: Vec<u8> = (1..=16).collect();
    let security = Standard::create("user", "owner", Permissions::PRINT, Strength::Aes256, &id);
    let locked = plain
        .save_rewrite(&SaveOptions {
            security: Some(std::sync::Arc::new(security)),
            ..SaveOptions::default()
        })
        .unwrap()
        .bytes;
    let open_with = |bytes: Vec<u8>, password: &str| {
        Document::open_with(
            bytes,
            Box::new(lazy_pdf_fonts::StandardFilters),
            Some(Box::new(PasswordOpener(Some(password.into())))),
        )
        .unwrap()
    };
    let editor = PageEditor::new(None);
    let mut user = open_with(locked.clone(), "user");
    let range = range_of(&mut user, &editor, "world");
    assert!(!editor.replace_text(&mut user, 0, range, "there").done);
    let area = Rect::new(0.0, 0.0, 99.0, 99.0);
    let result = editor.add_text_box(&mut user, 0, area, "a", &TextBoxStyle::default());
    assert!(!result.done);
    assert_eq!(user.save_incremental().unwrap(), locked);

    let mut owner = open_with(locked, "owner");
    let result = editor.replace_text(&mut owner, 0, range, "there");
    assert!(result.done, "{result:?}");
    let saved = owner.save_incremental().unwrap();
    assert!(Document::open(saved.clone(), Box::new(lazy_pdf_fonts::StandardFilters)).is_err());
    let mut again = open_with(saved, "owner");
    assert_eq!(all_text(&mut again, &editor), "Hello there");
}

#[test]
fn deleting_and_inserting_keep_the_rest_of_the_line_in_place() {
    let editor = PageEditor::new(None);
    let mut doc = hello();
    let range = range_of(&mut doc, &editor, "Hello ");
    assert!(editor.delete_text(&mut doc, 0, range).done);
    assert_eq!(text_after_commit(&mut doc, &editor), "world");

    let mut doc = hello();
    let result = editor.insert_text(&mut doc, 0, 6, "big ");
    assert!(result.done, "{result:?}");
    assert_eq!(text_after_commit(&mut doc, &editor), "Hello big world");

    let mut doc = hello();
    assert!(!editor.delete_text(&mut doc, 0, TextRange::new(50, 60)).done);
    assert!(
        !editor
            .replace_text(&mut doc, 0, TextRange::new(0, 0), "x")
            .done
    );
}

#[test]
fn marked_content_with_actual_text_is_edited_whole() {
    let editor = PageEditor::new(None);
    let mut doc = page_with(
        "BT /F1 12 Tf 50 700 Td /Span <</ActualText (Hi)>> BDC (Hello) Tj EMC ( there) Tj ET",
    );
    let all = all_text(&mut doc, &editor);
    assert!(all.starts_with("Hi"), "{all}");
    let range = range_of(&mut doc, &editor, "Hi");
    let result = editor.replace_text(&mut doc, 0, range, "Yo");
    assert!(result.done, "{result:?}");
    let mut again = commit(&mut doc);
    let page = again.pages()[0].clone();
    let content = String::from_utf8_lossy(&page.contents(&mut again)).into_owned();
    assert!(!content.contains("ActualText"), "{content}");
    assert!(content.contains("BMC"), "{content}");
}

#[test]
fn text_in_a_form_is_refused_and_a_page_with_too_many_operations_is_not_edited() {
    let editor = PageEditor::new(None);
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Fm 6 0 R>>>>>>",
    );
    pdf.stream(4, "", b"/Fm Do");
    pdf.stream(
        6,
        "/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources <</Font <</F1 7 0 R>>>>",
        b"BT /F1 12 Tf 50 700 Td (Hello world) Tj ET",
    );
    pdf.obj(
        7,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    let mut doc = open(pdf.finish());
    let before = dump(&mut doc);
    let result = editor.replace_text(&mut doc, 0, TextRange::new(0, 5), "x");
    assert!(!result.done);
    assert_eq!(dump(&mut doc), before);

    let mut doc = page_with(&"q\n".repeat(200_002));
    let result = editor.replace_text(&mut doc, 0, TextRange::new(0, 1), "x");
    assert!(!result.done);
    let area = Rect::new(0.0, 0.0, 99.0, 99.0);
    let result = editor.add_text_box(&mut doc, 0, area, "a", &TextBoxStyle::default());
    assert!(!result.done);
}

#[test]
fn hostile_content_does_not_panic() {
    let editor = PageEditor::new(None);
    let contents = [
        "BT /F1 12 Tf (abc) Tj Q Q Q ET ET BT",
        "BT /F1 0 Tf (abc) Tj ET",
        "BT /F1 1e30 Tf 1e30 0 0 1e30 0 0 Tm (abc) Tj ET",
        "BT /F1 12 Tf (abc",
        "BT /F1 12 Tf [(a) -1e308 (b) 1e308 (c)] TJ ET",
        "BT /F1 12 Tf /Span <</ActualText (x)>> BDC (abc) Tj BDC (def) Tj EMC ET",
        "q q q q q q q q q q BT /F1 12 Tf (abc) Tj",
        "BT /Nope 12 Tf (abc) Tj ET",
        "BT /F1 12 Tf 0 0 0 0 0 0 Tm (abc) Tj ET",
    ];
    for content in contents {
        let mut doc = page_with(content);
        for range in [
            TextRange::new(0, 3),
            TextRange::new(1, 2),
            TextRange::new(0, 1000),
        ] {
            let _ = editor.replace_text(&mut doc, 0, range, "x y");
            let _ = editor.delete_text(&mut doc, 0, range);
            let _ = editor.insert_text(&mut doc, 0, range.start, "z");
        }
        let area = Rect::new(0.0, 0.0, 99.0, 99.0);
        let _ = editor.add_text_box(&mut doc, 0, area, "abc", &TextBoxStyle::default());
        assert!(doc.save_incremental().is_ok(), "{content}");
    }
}

#[test]
fn a_page_over_the_byte_cap_is_refused_before_anything_is_scanned() {
    let editor = PageEditor::new(None);
    let mut doc = page_with(&format!("%{}\nBT ET", " ".repeat(17 << 20)));
    let before = dump(&mut doc);
    let result = editor.replace_text(&mut doc, 0, TextRange::new(0, 1), "x");
    assert_eq!(
        result.problem.as_deref(),
        Some("The page is too large to change.")
    );
    let area = Rect::new(0.0, 0.0, 99.0, 99.0);
    assert!(
        !editor
            .add_text_box(&mut doc, 0, area, "a", &TextBoxStyle::default())
            .done
    );
    assert_eq!(dump(&mut doc), before);
}

#[test]
fn a_text_box_is_drawn_on_a_page_that_ends_inside_a_string() {
    let editor = PageEditor::new(None);
    let mut doc = page_with("BT /F1 12 Tf 50 700 Td (Hello) Tj (never closed");
    let area = Rect::new(50.0, 100.0, 250.0, 200.0);
    let result = editor.add_text_box(&mut doc, 0, area, "Added", &TextBoxStyle::default());
    assert!(result.done, "{result:?}");
    let mut again = commit(&mut doc);
    let text = all_text(&mut again, &editor);
    assert!(text.contains("Hello") && text.contains("Added"), "{text}");
}
