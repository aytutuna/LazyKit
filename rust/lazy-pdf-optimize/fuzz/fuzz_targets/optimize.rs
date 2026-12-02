#![no_main]
//! Whole files: opened and optimized with every preset, the JPEG codec on.

use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_optimize::{JpegCodec, Options, Preset, optimize};
use lazy_pdf_syntax::Document;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 1 << 20 {
        return;
    }
    let Ok(mut doc) = Document::open(data.to_vec(), Box::new(StandardFilters)) else {
        return;
    };
    for preset in [Preset::Small, Preset::Balanced, Preset::HighQuality] {
        let _ = optimize(&mut doc, &Options::preset(preset), Some(&JpegCodec));
    }
});
