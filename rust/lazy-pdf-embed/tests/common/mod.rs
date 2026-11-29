#![allow(dead_code)]

pub mod layout;
pub mod pdf;

use std::path::PathBuf;

use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Number};

pub fn golden_bytes(path: &str) -> Vec<u8> {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/pdf")
        .join(path);
    std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

pub fn golden(path: &str) -> String {
    String::from_utf8(golden_bytes(path)).unwrap()
}

/// Every family and style resolves to the one font file.
pub struct OneFont(pub Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

pub fn script_font() -> Vec<u8> {
    golden_bytes("shaping/script.ttf")
}

/// A one-page, 600 by 800 document to add fonts to.
pub fn blank() -> Document {
    let mut pdf = pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    Document::open(pdf.finish(), Box::new(StandardFilters)).unwrap()
}

/// A number as the reference writes it.
pub fn n(v: f64) -> String {
    Number::from_f64(v).text().to_string()
}

pub fn points(text: &str) -> String {
    text.chars()
        .map(|c| format!("{:04X}", c as u32))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Panics with the first differing line.
pub fn assert_lines(expected: &str, actual: &str) {
    let e: Vec<&str> = expected.lines().collect();
    let a: Vec<&str> = actual.lines().collect();
    for i in 0..e.len().max(a.len()) {
        assert_eq!(
            e.get(i),
            a.get(i),
            "line {} differs\nexpected: {:?}\nactual:   {:?}",
            i + 1,
            e.get(i),
            a.get(i)
        );
    }
}

/// The reference's escaping of bytes: a byte outside printable ASCII is \x and two hex digits.
pub fn escape_bytes(bytes: &[u8]) -> String {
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

/// "N: value" for an object, as the writers golden shows it: a font program only named, the subset tag, /Length and
/// /Filter /FlateDecode left out.
pub fn dump_object(doc: &mut Document, number: u32) -> String {
    use lazy_pdf_syntax::Object;
    let object = doc.get(number).unwrap().clone();
    let text = match &*object {
        Object::Stream(s) if s.dict.contains_key("Length1") => "stream font program".to_string(),
        Object::Stream(s) => {
            let data = doc.stream_data(s).unwrap();
            format!("stream {} | {}", s.dict, escape_bytes(&data))
        }
        other => other.to_string(),
    };
    let text = strip(&text, "/Filter /FlateDecode");
    let text = strip_length(&text);
    format!("{number}: {}", subset_tag(&text))
}

fn strip(text: &str, what: &str) -> String {
    text.replace(&format!(" {what}"), "").replace(what, "")
}

fn strip_length(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("/Length ") {
        let before = &rest[..at];
        out.push_str(before.strip_suffix(' ').unwrap_or(before));
        let digits = rest[at + 8..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        rest = &rest[at + 8 + digits..];
    }
    out.push_str(rest);
    out
}

fn subset_tag(text: &str) -> String {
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
    out
}

/// The lines of one case of the writers golden.
pub fn writers_case(case: &str) -> Vec<String> {
    let all = golden("writers/writers-output.txt");
    let head = format!("> {case}");
    let mut lines = all.lines();
    lines.find(|l| *l == head).unwrap();
    lines
        .take_while(|l| !l.starts_with("> "))
        .map(String::from)
        .collect()
}

pub fn noto(name: &str) -> Vec<u8> {
    golden_bytes(&format!("fonts/noto/Noto{name}-Regular.ttf"))
}

/// A page that shows each line in the font, one under the other, as saved bytes.
pub fn page_with(
    mut doc: Document,
    font: &lazy_pdf_embed::DrawFont,
    lines: &[&str],
    size: f64,
) -> Vec<u8> {
    use lazy_pdf_fonts::ContentWriter;
    use lazy_pdf_syntax::{Dict, Object, Stream};

    let reference = font.write_to(&mut doc).unwrap();
    let mut writer = ContentWriter::new();
    for (i, line) in lines.iter().enumerate() {
        writer
            .begin_text()
            .font("F1", size)
            .move_text(20.0, 760.0 - i as f64 * size * 2.0);
        lazy_pdf_embed::show(&mut writer, font, line, size);
        writer.end_text();
    }
    let content = doc
        .add(Object::Stream(Stream::in_memory(
            Dict::new(),
            writer.into_bytes(),
        )))
        .unwrap();
    let mut fonts = Dict::new();
    fonts.insert("F1", Object::Ref(reference));
    let mut resources = Dict::new();
    resources.insert("Font", Object::Dict(fonts));
    let mut page = Dict::new();
    page.insert("Type", Object::name("Page"));
    page.insert(
        "Parent",
        Object::Ref(lazy_pdf_syntax::Ref {
            number: 2,
            generation: 0,
        }),
    );
    page.insert("Resources", Object::Dict(resources));
    page.insert("Contents", Object::Ref(content));
    doc.set(3, Object::Dict(page));
    doc.save_incremental().unwrap()
}
