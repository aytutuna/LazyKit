// The writers golden's form field cases: a text field, a multiline field, a comb field and a combo box set from the
// script font.

mod common;

use std::sync::Arc;

use common::writers::{blank, cases_of, dump};
use lazy_pdf_embed::FontSource;
use lazy_pdf_forms::model::flag;
use lazy_pdf_forms::{FieldKind, FieldOption, FieldSpec, Form};
use lazy_pdf_syntax::Rect;

fn field(op: &str, text: &str) -> Vec<String> {
    let mut doc = blank();
    let source: Arc<dyn FontSource> = Arc::new(common::writers::script_font());
    let mut form = Form::read_with_fonts(&mut doc, source);
    let tall = if op == "multiline" { 700.0 } else { 630.0 };
    let rect = Rect::new(50.0, 600.0, 250.0, tall);
    let mut spec = match op {
        "combo" => {
            let mut spec = FieldSpec::new(FieldKind::ComboBox, "f", 0, rect);
            spec.options = vec![FieldOption {
                export: text.into(),
                display: text.into(),
            }];
            spec
        }
        _ => FieldSpec::new(FieldKind::Text, "f", 0, rect),
    };
    match op {
        "multiline" => spec.flags = flag::MULTILINE,
        "comb" => {
            spec.max_length = 8;
            spec.flags = flag::COMB;
        }
        _ => {}
    }
    spec.value = Some(text.into());
    spec.font_size = 12.0;
    form.add_field(&mut doc, &spec).unwrap();
    dump(&mut doc)
}

#[test]
fn the_field_cases_are_the_golden_file() {
    let mut checked = 0;
    for op in ["field", "multiline", "comb", "combo"] {
        for (command, text, expected) in cases_of(op) {
            assert_eq!(field(op, &text), expected, "{command}");
            checked += 1;
        }
    }
    assert_eq!(checked, 7);
}
