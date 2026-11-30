// Text to PDF: the writers golden's plain cases, and the refusals and limits around them.

mod common;

use common::writers::{cases_of, dump, open, script_font};
use lazy_pdf_edit::text_pdf::{Orientation, PageSetup, TextPdfError, from_text};

#[test]
fn the_plain_cases_are_the_golden_file() {
    let source = script_font();
    let mut checked = 0;
    for (command, text, expected) in cases_of("plain") {
        let made = from_text(
            &text,
            Some(&source),
            &PageSetup::default(),
            "Script Sans",
            11.0,
        )
        .unwrap();
        assert_eq!(made.pages, 1);
        assert_eq!(dump(&mut open(made.bytes)), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 3);
}

#[test]
fn a_form_feed_starts_a_page_and_a_long_text_runs_over_pages() {
    let made = from_text(
        "one\u{c}two\u{c}",
        None,
        &PageSetup::default(),
        "Helvetica",
        11.0,
    )
    .unwrap();
    assert_eq!(made.pages, 2);
    let lines = "line\n".repeat(200);
    let made = from_text(&lines, None, &PageSetup::default(), "Helvetica", 11.0).unwrap();
    assert!(made.pages > 2);
    let mut doc = open(made.bytes);
    assert_eq!(doc.pages().len(), made.pages);
}

#[test]
fn text_no_font_can_draw_is_refused() {
    let result = from_text("אבג", None, &PageSetup::default(), "Helvetica", 11.0);
    assert_eq!(result.err(), Some(TextPdfError::NoFont));
}

#[test]
fn a_margin_with_no_room_is_refused() {
    let setup = PageSetup {
        margin: 400.0,
        ..PageSetup::default()
    };
    assert_eq!(
        from_text("a", None, &setup, "Helvetica", 11.0).err(),
        Some(TextPdfError::NoRoom)
    );
    for size in [0.0, -1.0, f64::NAN] {
        assert_eq!(
            from_text("a", None, &PageSetup::default(), "Helvetica", size).err(),
            Some(TextPdfError::NoRoom)
        );
    }
    let setup = PageSetup {
        margin: f64::NAN,
        ..PageSetup::default()
    };
    assert!(from_text("a", None, &setup, "Helvetica", 11.0).is_err());
}

#[test]
fn landscape_and_controls_are_handled() {
    let setup = PageSetup {
        orientation: Orientation::Landscape,
        ..PageSetup::default()
    };
    let made = from_text("a\tb\u{1}c\u{85}d", None, &setup, "Helvetica", 11.0).unwrap();
    let mut doc = open(made.bytes);
    let page = doc.pages()[0].clone();
    assert_eq!(page.media_box(&mut doc).width(), 841.89);
    let content = String::from_utf8_lossy(&page.contents(&mut doc)).into_owned();
    assert!(content.contains("<61202020206263> Tj"), "{content}");
    assert!(content.contains("<64> Tj"), "{content}");
}
