#![no_main]
//! Whole files: every signature found in them is read and checked, with every anchor and no network.

use libfuzzer_sys::fuzz_target;
use lazy_pdf_sign::types::VerifyOptions;

fuzz_target!(|data: &[u8]| {
    if data.len() > 4 << 20 {
        return;
    }
    let _ = lazy_pdf_sign::verify::verify(data, &VerifyOptions::new(1_772_704_800));
});
