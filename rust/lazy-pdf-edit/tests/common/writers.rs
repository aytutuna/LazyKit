// What the writers golden cases share: the script font, the blank page and the object dump of the reference.

use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_syntax::{Document, Object};

pub struct OneFont(pub Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

pub fn script_font() -> OneFont {
    OneFont(super::golden_bytes("shaping/script.ttf"))
}

pub fn open(bytes: Vec<u8>) -> Document {
    Document::open(bytes, Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

pub fn blank_bytes() -> Vec<u8> {
    let mut pdf = super::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.finish()
}

pub fn blank() -> Document {
    open(blank_bytes())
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

pub fn dump(doc: &mut Document) -> Vec<String> {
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

/// Saves what changed as an update and reads the file again, as the reference's edit session does after a commit.
pub fn commit(doc: &mut Document) -> Document {
    open(doc.save_incremental().unwrap())
}

pub fn cases() -> Vec<(String, Vec<String>)> {
    let output = super::golden("writers/writers-output.txt");
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    for line in output.lines() {
        match line.strip_prefix("> ") {
            Some(command) => blocks.push((command.to_string(), Vec::new())),
            None => blocks.last_mut().unwrap().1.push(line.to_string()),
        }
    }
    blocks
}

/// The cases of one writer, with the text of the input line (a `\n` in it is a line break).
pub fn cases_of(writer: &str) -> Vec<(String, String, Vec<String>)> {
    let prefix = format!("{writer} ");
    cases()
        .into_iter()
        .filter_map(|(command, expected)| {
            let text = command.strip_prefix(&prefix)?.replace("\\n", "\n");
            Some((command, text, expected))
        })
        .collect()
}
