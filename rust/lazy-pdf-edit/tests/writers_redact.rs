// The writers golden's redaction cases through the redaction itself: on a blank page it writes what the cover writes, so
// the overlay text cases of the reference come out byte for byte.

mod common;

use common::writers::{blank, cases_of, dump, open, script_font};
use lazy_pdf_edit::redact::{RedactMark, RedactOptions, apply};
use lazy_pdf_syntax::Rect;

#[test]
fn the_redact_cases_are_the_golden_file() {
    let source = script_font();
    let mut checked = 0;
    for op in ["redact", "redactrepeat"] {
        for (command, text, expected) in cases_of(op) {
            let mut doc = blank();
            let mark = RedactMark::from_rect(0, Rect::new(100.0, 690.0, 300.0, 720.0), None, None);
            let options = RedactOptions {
                overlay_text: Some(text),
                repeat_overlay: op == "redactrepeat",
                font_family: "Script Sans".into(),
                ..RedactOptions::default()
            };
            let done = apply(&mut doc, &[mark], &options, Some(&source)).unwrap();
            assert_eq!(dump(&mut open(done.bytes)), expected, "{command}");
            checked += 1;
        }
    }
    assert_eq!(checked, 5);
}
