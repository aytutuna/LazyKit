#![no_main]

use lazy_pdf_annots::rich::{TextFormat, parse, to_plain};
use lazy_pdf_annots::{default_appearance, xml};
use libfuzzer_sys::fuzz_target;

// Rich text, CSS styles, default appearance strings and XML of any shape.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = to_plain(&text);
    let _ = parse(&text, &TextFormat::default());
    let _ = TextFormat::default().with_css(Some(&text));
    let parsed = default_appearance::parse(Some(&text));
    let _ = default_appearance::build(&TextFormat::default().with_css(Some(&text)));
    let _ = (parsed.font, parsed.size, parsed.color);
    let _ = xml::parse_document(&text);
    let _ = xml::parse_fragment(&text);
    let _ = xml::decode(data);
});
