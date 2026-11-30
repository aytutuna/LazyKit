// Every case of the writers golden has a runner: the free text and signature cases are in lazy-pdf-annots, the others in
// the writers_* tests of this crate. This counts them, so that a case added to the golden without a runner fails here.

mod common;

use std::collections::BTreeMap;

use common::writers::cases;

#[test]
fn every_case_of_the_golden_has_a_runner() {
    let runners: BTreeMap<&str, usize> = BTreeMap::from([
        ("freetext", 4),
        ("sign", 3),
        ("textbox", 4),
        ("edit", 3),
        ("editrtl", 4),
        ("editpart", 2),
        ("watermark", 2),
        ("header", 2),
        ("bates", 3),
        ("redact", 3),
        ("redactrepeat", 2),
        ("field", 2),
        ("multiline", 2),
        ("comb", 2),
        ("combo", 1),
        ("plain", 3),
    ]);
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    for (command, _) in cases() {
        let op = command.split(' ').next().unwrap().to_string();
        *found.entry(op).or_default() += 1;
    }
    let expected: BTreeMap<String, usize> = runners
        .iter()
        .map(|(op, count)| (op.to_string(), *count))
        .collect();
    assert_eq!(found, expected);
    assert_eq!(found.values().sum::<usize>(), 42);
}
