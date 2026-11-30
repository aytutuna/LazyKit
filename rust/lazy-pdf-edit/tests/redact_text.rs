// Text under a mark: the glyphs are cut out of the strings, the rest stays where it was, and the removed words are in no
// stream of the output.

mod common;

use common::redact::{contains, letters, mark, page_with, words};
use lazy_pdf_edit::redact::{RedactError, RedactOptions, apply};

fn doc(content: &str) -> (Vec<u8>, lazy_pdf_syntax::Document) {
    let bytes = page_with(content);
    let doc = common::writers::open(bytes.clone());
    (bytes, doc)
}

#[test]
fn a_whole_word_is_removed_and_the_rest_stays_in_place() {
    let (bytes, mut doc) = doc("BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj 0 -30 Td (KEEPWORD) Tj ET");
    assert!(contains(&bytes, "SECRETWORD"));
    let before = words(&bytes, 0);
    let result = apply(
        &mut doc,
        &[mark(0, 90.0, 695.0, 200.0, 715.0)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    let after = words(&result.bytes, 0);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].0, "KEEPWORD");
    let kept = before.iter().find(|w| w.0 == "KEEPWORD").unwrap();
    assert_eq!(after[0].1, kept.1);
    assert_eq!(result.report.pages[0].glyphs, 10);
    assert!(result.report.swept_by_text_layer);
    assert!(result.unchecked.is_empty());
}

#[test]
fn part_of_a_string_goes_and_the_glyphs_after_it_keep_their_places() {
    let (bytes, mut doc) = doc("BT /F1 12 Tf 100 700 Td (before     SECRETWORD     after) Tj ET");
    let before = words(&bytes, 0);
    let secret = before.iter().find(|w| w.0 == "SECRETWORD").unwrap().1;
    let mark = mark(
        0,
        secret.left + 1.0,
        secret.bottom,
        secret.right - 1.0,
        secret.top,
    );
    let result = apply(&mut doc, &[mark], &RedactOptions::default(), None).unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    let after = words(&result.bytes, 0);
    let names: Vec<&str> = after.iter().map(|w| w.0.as_str()).collect();
    assert_eq!(names, ["before", "after"]);
    for w in &after {
        let was = before.iter().find(|b| b.0 == w.0).unwrap();
        assert!((was.1.left - w.1.left).abs() < 1e-6, "{} moved", w.0);
    }
}

#[test]
fn a_word_split_over_a_kerned_array_is_removed_too() {
    let (bytes, mut doc) =
        doc("BT /F1 12 Tf 100 700 Td [(SEC) -20 (RET) 30 (WORD) -2500 (tail)] TJ ET");
    assert!(!contains(&bytes, "SECRETWORD"));
    let before = letters(&bytes, 0);
    let tail = before.iter().find(|w| w.0 == "t").unwrap().1;
    let result = apply(
        &mut doc,
        &[mark(0, 90.0, 695.0, tail.left - 20.0, 715.0)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    for part in ["SEC", "RET", "WORD"] {
        assert!(!contains(&result.bytes, part), "{part}");
    }
    let after = letters(&result.bytes, 0);
    assert_eq!(after.len(), 4);
    assert_eq!(
        after.iter().map(|c| c.0.as_str()).collect::<String>(),
        "tail"
    );
    assert!((after[0].1.left - tail.left).abs() < 1e-6);
}

#[test]
fn text_in_hex_and_quote_operators_goes_as_well() {
    let (bytes, mut doc) = doc(
        "BT /F1 12 Tf 14 TL 100 700 Td <534543524554574F5244> Tj (KEEPWORD) ' (SECRETTWO) ' ET",
    );
    let result = apply(
        &mut doc,
        &[mark(0, 90.0, 660.0, 300.0, 715.0)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    assert!(contains(&bytes, "KEEPWORD"));
    assert!(!contains(&result.bytes, "KEEPWORD"));
    assert!(!contains(&result.bytes, "SECRETTWO"));
    assert!(words(&result.bytes, 0).is_empty());
}

#[test]
fn a_mark_with_nothing_under_it_still_writes_a_file_and_says_so() {
    let (_, mut doc) = doc("BT /F1 12 Tf 100 700 Td (KEEPWORD) Tj ET");
    let result = apply(
        &mut doc,
        &[mark(0, 300.0, 300.0, 400.0, 400.0)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    assert_eq!(result.report.pages[0].glyphs, 0);
    assert_eq!(words(&result.bytes, 0)[0].0, "KEEPWORD");
}

#[test]
fn the_document_is_left_as_it_was() {
    let (bytes, mut doc) = doc("BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj ET");
    apply(
        &mut doc,
        &[mark(0, 90.0, 695.0, 300.0, 715.0)],
        &RedactOptions::default(),
        None,
    )
    .unwrap();
    assert_eq!(doc.save_incremental().unwrap(), bytes);
}

#[test]
fn a_mark_on_a_missing_page_is_refused() {
    let (_, mut doc) = doc("BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj ET");
    let result = apply(
        &mut doc,
        &[mark(3, 0.0, 0.0, 10.0, 10.0)],
        &RedactOptions::default(),
        None,
    );
    assert_eq!(result.err(), Some(RedactError::Unplaceable(0)));
}
