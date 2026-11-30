// The writers golden's redaction cases: the cover and its overlay text on a blank page.

mod common;

use common::writers::{blank, cases_of, dump, open, script_font};
use lazy_pdf_edit::redact::{RedactionMark, RedactionOptions, cover};
use lazy_pdf_syntax::Rect;

#[test]
fn the_redact_cases_are_the_golden_file() {
    let source = script_font();
    let mut checked = 0;
    for op in ["redact", "redactrepeat"] {
        for (command, text, expected) in cases_of(op) {
            let mut doc = blank();
            let mark =
                RedactionMark::from_rect(0, Rect::new(100.0, 690.0, 300.0, 720.0), None, None);
            let options = RedactionOptions {
                overlay_text: Some(text),
                repeat_overlay: op == "redactrepeat",
                font_family: "Script Sans".into(),
                ..RedactionOptions::default()
            };
            let covered = cover(&mut doc, &[mark], &options, Some(&source)).unwrap();
            assert_eq!(dump(&mut open(covered.bytes)), expected, "{command}");
            checked += 1;
        }
    }
    assert_eq!(checked, 5);
}
