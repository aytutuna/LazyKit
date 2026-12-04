#![no_main]
//! Whole files: a .docx package read, laid out and written as a PDF.

use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_office::{OfficeFontSource, from_word};
use libfuzzer_sys::fuzz_target;

struct Carlito;

impl FontSource for Carlito {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::trusted(
            include_bytes!("../../../../testdata/pdf/fonts/office/Carlito-Regular.ttf").to_vec(),
        ))
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() > 1 << 20 {
        return;
    }
    let fonts = OfficeFontSource::new(None, Some(Box::new(Carlito)));
    let _ = from_word(data, &fonts);
});
