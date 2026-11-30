#![no_main]

use lazy_pdf_forms::functions::{calculate, check, format, parse_number};
use lazy_pdf_forms::{csv, script};
use libfuzzer_sys::fuzz_target;

// AF function scripts, the values they format and check, numbers and CSV text. The first line is the script, the
// rest the value.
fuzz_target!(|data: &[u8]| {
    let text: String = data.iter().map(|&b| b as char).collect();
    let (source, value) = text.split_once('\n').unwrap_or((&text, ""));
    if let Some(calls) = script::parse(source) {
        for call in &calls {
            let _ = format(call, value);
            let _ = check(call, value);
            let _ = calculate(call, |_| vec![Some(value.to_string())]);
        }
    }
    let _ = parse_number(&text);
    let rows = csv::read(&text);
    let _ = csv::write(&rows);
});
