#![no_main]
//! Whole files: opened, scanned and cleaned with the default options and with invisible text removed too.

use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_optimize::sanitize::{Options, sanitize, scan};
use lazy_pdf_syntax::Document;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 1 << 20 {
        return;
    }
    let Ok(mut doc) = Document::open(data.to_vec(), Box::new(StandardFilters)) else {
        return;
    };
    let _ = scan(&mut doc);
    let _ = sanitize(&mut doc, &Options::default());
    let _ = sanitize(
        &mut doc,
        &Options {
            invisible_text: true,
            ..Options::default()
        },
    );
});
