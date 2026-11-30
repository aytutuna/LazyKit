#![no_main]

use lazy_pdf_embed::{BaseLevel, Embedder, FontFile, FontSource, FontStyles};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::Document;
use libfuzzer_sys::fuzz_target;

struct OneFont(&'static [u8]);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.to_vec()))
    }
}

const BLANK: &[u8] = b"%PDF-1.4\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>\nendobj\n3 0 obj\n<</Type /Page /Parent 2 0 R>>\nendobj\ntrailer\n<</Size 4 /Root 1 0 R>>\n";

// A font of the test data and the code point range of its script, with the space and the joiners.
const FONTS: [(&[u8], u32, u32); 6] = [
    (
        include_bytes!("../../../../testdata/pdf/fonts/noto/NotoSansArabic-Regular.ttf"),
        0x600,
        0x700,
    ),
    (
        include_bytes!("../../../../testdata/pdf/fonts/noto/NotoSansDevanagari-Regular.ttf"),
        0x900,
        0x980,
    ),
    (
        include_bytes!("../../../../testdata/pdf/fonts/noto/NotoSansBengali-Regular.ttf"),
        0x980,
        0xA00,
    ),
    (
        include_bytes!("../../../../testdata/pdf/fonts/noto/NotoSansTamil-Regular.ttf"),
        0xB80,
        0xC00,
    ),
    (
        include_bytes!("../../../../testdata/pdf/fonts/noto/NotoSansThai-Regular.ttf"),
        0xE00,
        0xE80,
    ),
    (
        include_bytes!("../../../../testdata/pdf/fonts/noto/NotoSansHebrew-Regular.ttf"),
        0x590,
        0x600,
    ),
];

// The first byte picks the font, and every two bytes after it a character of its script (or a space, a joiner or a
// non-joiner). The fonts are the real ones, so the text, not a damaged file, is what varies: shaping, embedding and
// breaking random complex text must end and never panic.
fuzz_target!(|data: &[u8]| {
    let Some((&pick, rest)) = data.split_first() else {
        return;
    };
    let (font, first, last) = FONTS[usize::from(pick) % FONTS.len()];
    let text: String = rest
        .chunks(2)
        .take(400)
        .filter_map(|pair| {
            let n = u32::from(u16::from_le_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
            match n % 16 {
                0 => Some(' '),
                1 => Some('\u{200D}'),
                2 => Some('\u{200C}'),
                _ => char::from_u32(first + n % (last - first)),
            }
        })
        .collect();
    let Ok(mut doc) = Document::open(BLANK.to_vec(), Box::new(StandardFilters)) else {
        return;
    };
    let source = OneFont(font);
    let texts = [text.clone()];
    let Some(font) =
        Embedder::new(Some(&source)).add_covering(&mut doc, "Fuzz", FontStyles::REGULAR, &texts)
    else {
        return;
    };
    let _ = font.encode(&text);
    let _ = font.width(&text, 12.0);
    for line in font.wrap(&text, 12.0, 40.0, None) {
        let _ = font.encode(&line);
    }
    let _ = font.shaped(&text, BaseLevel::Rtl);
    let _ = font.covers(&text);
});
