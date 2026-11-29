// The reference engines' writers golden (testdata/pdf/writers): one line of input puts a text on a blank page with the
// script font of the shaping golden for every family, and the output is every object of the file with streams
// decoded. The free text cases are run here; the other writers (the page editor's text boxes, stamps on pages, header
// and footer, redaction, signature appearances, form fields, text to PDF) are in other layers.

mod common;

use common::golden_bytes;
use lazy_pdf_annots::text_box::Fonts;
use lazy_pdf_annots::writer::{self, FreeTextStyle};
use lazy_pdf_embed::{Embedder, FontFile, FontSource, FontStyles};
use lazy_pdf_syntax::{Document, Object, Rect};

struct OneFont(Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

fn blank() -> Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

fn escape(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b if !(0x20..0x7F).contains(&b) => out.push_str(&format!("\\x{b:02x}")),
            b => out.push(b as char),
        }
    }
    out
}

// The subset tag and the annotation name are random; the stream length and whether a short stream is deflated at all
// depend on the deflate of each engine.
fn normalize(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/'
            && i + 7 < bytes.len()
            && bytes[i + 1..i + 7].iter().all(u8::is_ascii_uppercase)
            && bytes[i + 7] == b'+'
        {
            out.push_str("/AAAAAA+");
            i += 8;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    let mut out = out
        .replace(" /Filter /FlateDecode", "")
        .replace("/Filter /FlateDecode", "");
    while let Some(at) = out.find("/Length ") {
        let digits = out[at + 8..].bytes().take_while(u8::is_ascii_digit).count();
        let start = if at > 0 && out.as_bytes()[at - 1] == b' ' {
            at - 1
        } else {
            at
        };
        out.replace_range(start..at + 8 + digits, "");
    }
    out
}

fn dump(doc: &mut Document) -> Vec<String> {
    let mut lines = Vec::new();
    for number in doc.object_numbers() {
        let object = doc.get(number).map(|o| (*o).clone());
        let text = match &object {
            Some(Object::Stream(s)) if s.dict.contains_key("Length1") => {
                "stream font program".to_string()
            }
            Some(Object::Stream(s)) => {
                let data = doc.stream_data(s).unwrap();
                format!("stream {} | {}", s.dict, escape(&data))
            }
            None => "null".to_string(),
            Some(Object::Dict(d)) => {
                let mut copy = d.clone();
                if copy.contains_key("NM") && copy.contains_key("Subtype") {
                    copy.insert(
                        "NM",
                        Object::String(lazy_pdf_annots::pdf_text::to_object("id")),
                    );
                }
                Object::Dict(copy).to_string()
            }
            Some(other) => other.to_string(),
        };
        lines.push(format!("{number}: {}", normalize(&text)));
    }
    lines
}

fn free_text(text: &str) -> Vec<String> {
    let mut doc = blank();
    let page = doc.pages()[0].clone();
    let source = OneFont(golden_bytes("shaping/script.ttf"));
    let mut fonts = Fonts::new(Some(&source));
    writer::add_free_text(
        &mut doc,
        &page,
        Rect::new(50.0, 600.0, 250.0, 700.0),
        text,
        Some(&FreeTextStyle {
            family: "Script Sans".into(),
            size: 14.0,
            ..FreeTextStyle::default()
        }),
        None,
        None,
        None,
        &mut fonts,
    )
    .unwrap();
    dump(&mut doc)
}

fn sign(text: &str) -> Vec<String> {
    let mut doc = blank();
    let source = OneFont(golden_bytes("shaping/script.ttf"));
    let font = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Script Sans",
            FontStyles::REGULAR,
            &[text.to_string()],
            false,
        )
        .unwrap();
    lazy_pdf_annots::signature_appearance::draw(&mut doc, 200.0, 60.0, 0, text, Some(&font))
        .unwrap();
    dump(&mut doc)
}

#[test]
fn the_signature_text_cases_are_the_golden_file() {
    let mut checked = 0;
    for (command, expected) in cases() {
        if let Some(text) = command.strip_prefix("sign ") {
            assert_eq!(sign(text), expected, "{command}");
            checked += 1;
        }
    }
    assert_eq!(checked, 3);
}

fn cases() -> Vec<(String, Vec<String>)> {
    let output = common::golden("writers/writers-output.txt");
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    for line in output.lines() {
        match line.strip_prefix("> ") {
            Some(command) => blocks.push((command.to_string(), Vec::new())),
            None => blocks.last_mut().unwrap().1.push(line.to_string()),
        }
    }
    blocks
}

#[test]
fn the_free_text_cases_are_the_golden_file() {
    let mut checked = 0;
    for (command, expected) in cases() {
        let Some(text) = command.strip_prefix("freetext ") else {
            continue;
        };
        assert_eq!(free_text(text), expected, "{command}");
        checked += 1;
    }
    assert_eq!(checked, 4);
}
