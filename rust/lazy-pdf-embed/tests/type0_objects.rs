// The objects of an embedded font against the writers golden, which holds them for the free text cases: the font
// program, descriptor, /ToUnicode, CID font and Type0 font, numbered as the reference adds them.

mod common;

use common::{OneFont, assert_lines, blank, dump_object, script_font, writers_case};
use lazy_pdf_embed::{Embedder, FontStyles};

fn font_objects(text: &str) -> Vec<String> {
    let mut doc = blank();
    let source = OneFont(script_font());
    let font = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Script Sans",
            FontStyles::REGULAR,
            &[text.to_string()],
            false,
        )
        .unwrap();
    assert_eq!(font.reference().number, 8);
    (4..=8).map(|n| dump_object(&mut doc, n)).collect()
}

fn expected(case: &str) -> Vec<String> {
    writers_case(case)
        .into_iter()
        .filter(|l| {
            ["4: ", "5: ", "6: ", "7: ", "8: "]
                .iter()
                .any(|p| l.starts_with(p))
        })
        .collect()
}

#[test]
fn font_objects_match_the_writers_golden() {
    for text in ["abc def", "אבג דהו", "שלום עולם abc 12", "אב (גד) abc"] {
        assert_lines(
            &expected(&format!("freetext {text}")).join("\n"),
            &font_objects(text).join("\n"),
        );
    }
}
