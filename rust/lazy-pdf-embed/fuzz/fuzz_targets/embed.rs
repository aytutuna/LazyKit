#![no_main]

use lazy_pdf_embed::{BaseLevel, Embedder, FontFile, FontSource, FontStyles};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::Document;
use libfuzzer_sys::fuzz_target;

struct OneFont(Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

const BLANK: &[u8] = b"%PDF-1.4\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>\nendobj\n3 0 obj\n<</Type /Page /Parent 2 0 R>>\nendobj\ntrailer\n<</Size 4 /Root 1 0 R>>\n";

// The first byte says how long the text is; the rest is a font file. A font program is hostile input: embedding it,
// shaping and measuring text with it must end, and never panic.
fuzz_target!(|data: &[u8]| {
    let Some((&length, rest)) = data.split_first() else {
        return;
    };
    let (text, font) = rest.split_at(usize::from(length).min(rest.len()));
    let text = String::from_utf8_lossy(text).into_owned();
    let Ok(mut doc) = Document::open(BLANK.to_vec(), Box::new(StandardFilters)) else {
        return;
    };
    let source = OneFont(font.to_vec());
    let texts = [text.clone()];
    let Some(font) =
        Embedder::new(Some(&source)).add_covering(&mut doc, "Fuzz", FontStyles::REGULAR, &texts)
    else {
        return;
    };
    let _ = font.encode(&text);
    let _ = font.width(&text, 12.0);
    let _ = font.wrap(&text, 12.0, 40.0, None);
    let _ = font.wrap(&text, 12.0, 40.0, Some(true));
    let _ = font.is_right_to_left(&text);
    let _ = font.shaped(&text, BaseLevel::Auto);
});
