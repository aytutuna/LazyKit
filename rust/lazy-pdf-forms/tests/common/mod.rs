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
