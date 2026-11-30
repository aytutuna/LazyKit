#![allow(dead_code)]

pub mod pdf;
pub mod redact;
pub mod writers;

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

/// A string with every character outside printable ASCII as \uXXXX of its UTF-16 unit.
pub fn show(text: &str) -> String {
    let mut out = String::new();
    for unit in text.encode_utf16() {
        match unit {
            0x5C => out.push_str("\\\\"),
            0x0A => out.push_str("\\n"),
            0x0D => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            u if !(0x20..0x7F).contains(&u) => out.push_str(&format!("\\u{u:04x}")),
            u => out.push(u as u8 as char),
        }
    }
    out
}

/// The blocks of a golden output file: the command line and the lines under it.
pub fn blocks(output: &str) -> Vec<(String, Vec<String>)> {
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    for line in output.split('\n') {
        if let Some(command) = line.strip_prefix("> ") {
            blocks.push((command.to_string(), Vec::new()));
        } else if let Some(result) = line.strip_prefix("< ") {
            blocks.last_mut().unwrap().1.push(result.to_string());
        } else if line == "<" {
            blocks.last_mut().unwrap().1.push(String::new());
        } else if !line.is_empty() {
            panic!("{line}");
        }
    }
    blocks
}
