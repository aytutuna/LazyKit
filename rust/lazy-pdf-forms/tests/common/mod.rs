#![allow(dead_code)]

pub mod fixtures;
pub mod pdf;

use std::path::PathBuf;

/// The bytes of a file in testdata/pdf.
pub fn golden_bytes(path: &str) -> Vec<u8> {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/pdf")
        .join(path);
    std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

pub fn golden(path: &str) -> String {
    String::from_utf8(golden_bytes(path)).unwrap()
}

/// The bytes a golden input line stands for: \n \r \t \\ and \xHH.
pub fn unescape(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        match bytes[i] {
            b'n' => out.push(10),
            b'r' => out.push(13),
            b't' => out.push(9),
            b'x' => {
                out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap());
                i += 2;
            }
            other => out.push(other),
        }
        i += 1;
    }
    out
}

/// The text of an input line read as Latin-1, as the reference tests read it.
pub fn latin_text(rest: &str) -> String {
    unescape(rest).iter().map(|&b| b as char).collect()
}

/// The reference's escaping of a string: a character outside printable ASCII is \x and the low byte.
pub fn escape_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) >= 0x7F => {
                out.push_str(&format!("\\x{:02x}", c as u32 & 0xFF))
            }
            c => out.push(c),
        }
    }
    out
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

/// Every object of the file as "N: value" lines, as the reference dumps it: streams decoded, a font program only
/// named, the subset tag, /Length and /Filter /FlateDecode left out.
pub fn dump_all(doc: &mut lazy_pdf_syntax::Document) -> String {
    use lazy_pdf_syntax::Object;
    let mut out = String::new();
    for number in doc.object_numbers() {
        let object = doc.get(number).map(|o| (*o).clone());
        let text = match &object {
            Some(Object::Stream(s)) if s.dict.contains_key("Length1") => {
                "stream font program".to_string()
            }
            Some(Object::Stream(s)) => {
                let data = doc.stream_data(s).unwrap();
                let latin: String = data.iter().map(|&b| b as char).collect();
                format!("stream {} | {}", s.dict, escape_text(&latin))
            }
            None => "null".to_string(),
            Some(other) => other.to_string(),
        };
        let text = text
            .replace(" /Filter /FlateDecode", "")
            .replace("/Filter /FlateDecode", "");
        out += &format!("{number}: {}\n", subset_tag(&strip_length(&text)));
    }
    out
}
