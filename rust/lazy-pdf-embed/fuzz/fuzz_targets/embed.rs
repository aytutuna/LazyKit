#![no_main]

use lazy_pdf_embed::{BaseLevel, Embedder, FontFile, FontSource, FontStyles};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::Document;
use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../tests/common/layout.rs"]
mod layout;

struct OneFont(Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

const BLANK: &[u8] = b"%PDF-1.4\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>\nendobj\n3 0 obj\n<</Type /Page /Parent 2 0 R>>\nendobj\ntrailer\n<</Size 4 /Root 1 0 R>>\n";

const SCRIPT_FONT: &[u8] = include_bytes!("../../../../testdata/pdf/shaping/script.ttf");

// Text of every script the shaper builds, so that the layout tables of the font are reached whatever the fuzz text is.
const SCRIPTS: &str = " \u{5D0}\u{5D1}\u{5B0} \u{645}\u{631}\u{62D}\u{628}\u{627} \u{644}\u{627} \u{915}\u{94D}\u{937}\u{93F} \u{9B8}\u{9CD}\u{9B0} \u{E19}\u{E49}\u{E33}";

// The first byte says how long the text is, and its top bit that the rest are not a font file but two lookup lists (two
// bytes say where the second starts), put into a font of the script test font's shapes. A font program is hostile
// input: embedding it, shaping and measuring text with it must end, and never panic.
fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let layout_only = first & 0x80 != 0;
    let (text, font) = rest.split_at(usize::from(first & 0x7F).min(rest.len()));
    let mut text = String::from_utf8_lossy(text).into_owned();
    let font = if layout_only {
        text.push_str(SCRIPTS);
        let split = font
            .get(..2)
            .map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
        let lists = font.get(2..).unwrap_or_default();
        let (gsub, gpos) = lists.split_at(split.min(lists.len()));
        let list = |bytes: &[u8]| {
            let mut list = bytes.to_vec();
            list.resize(list.len().max(2), 0);
            list
        };
        layout::with_layout(SCRIPT_FONT, &list(gsub), &list(gpos))
    } else {
        font.to_vec()
    };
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
    let _ = font.wrap(&text, 12.0, 40.0, None);
    let _ = font.wrap(&text, 12.0, 40.0, Some(true));
    let _ = font.is_right_to_left(&text);
    let _ = font.shaped(&text, BaseLevel::Auto);
});
