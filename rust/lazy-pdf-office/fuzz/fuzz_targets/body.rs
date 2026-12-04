#![no_main]
//! The inside of word/document.xml, then styles and numbering after 0xFF bytes, in a package of its own, so that the
//! zip checks do not stand between the fuzzer and the reader.

use lazy_office_zip::Entry;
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

const NAMESPACES: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
    xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\" \
    xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\"";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
const MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.";

fn part(root: &str, inside: &[u8]) -> String {
    format!(
        "<?xml version=\"1.0\"?><{root} {NAMESPACES}>{}</{root}>",
        String::from_utf8_lossy(inside)
    )
}

fuzz_target!(|data: &[u8]| {
    if data.len() > 1 << 18 {
        return;
    }
    let mut pieces = data.split(|&b| b == 0xFF);
    let body = pieces.next().unwrap_or_default();
    let styles = pieces.next();
    let numbering = pieces.next();
    let mut entries = vec![
        Entry::new(
            "word/document.xml",
            part("w:document", &[b"<w:body>", body, b"</w:body>"].concat()),
        ),
        Entry::new(
            "[Content_Types].xml",
            format!(
                "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"{MAIN}document.main+xml\"/></Types>"
            ),
        ),
    ];
    let mut relationships = String::new();
    for (name, root, kind, bytes) in [
        ("styles", "w:styles", "styles", styles),
        ("numbering", "w:numbering", "numbering", numbering),
    ] {
        if let Some(bytes) = bytes {
            entries.push(Entry::new(format!("word/{name}.xml"), part(root, bytes)));
            relationships.push_str(&format!(
                "<Relationship Id=\"r{name}\" Type=\"{REL}{kind}\" Target=\"{name}.xml\"/>"
            ));
        }
    }
    entries.push(Entry::new(
        "_rels/.rels",
        format!(
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"{REL}officeDocument\" Target=\"word/document.xml\"/></Relationships>"
        ),
    ));
    entries.push(Entry::new(
        "word/_rels/document.xml.rels",
        format!("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{relationships}</Relationships>"),
    ));
    let Ok(package) = lazy_office_zip::make(&entries) else {
        return;
    };
    let fonts = OfficeFontSource::new(None, Some(Box::new(Carlito)));
    let _ = from_word(&package, &fonts);
});
