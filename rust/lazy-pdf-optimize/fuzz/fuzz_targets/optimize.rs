#![no_main]
//! Whole files: opened and optimized with every preset and then made gray, the JPEG codec on, and linearized.

use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_optimize::{JpegCodec, Options, Preset, optimize};
use lazy_pdf_syntax::{Document, SaveOptions};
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
    let gray = Options {
        grayscale: true,
        ..Options::default()
    };
    let _ = optimize(&mut doc, &gray, Some(&JpegCodec));
    let _ = doc.save_linearized(&SaveOptions::default());
});
