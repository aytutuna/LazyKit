//! Text strings (ISO 32000-1 7.9.2.2): PDFDocEncoding, UTF-16BE with a byte order mark, and UTF-8 with one. Every
//! title, author, label and description in a file is one.

use std::collections::HashMap;
use std::sync::OnceLock;

use lazy_pdf_fonts::{pdf_doc, unicode_of_glyph_name};
use lazy_pdf_syntax::PdfString;

struct Tables {
    decode: Vec<String>,
    encode: HashMap<char, u8>,
}

fn tables() -> &'static Tables {
    static CELL: OnceLock<Tables> = OnceLock::new();
    CELL.get_or_init(|| {
        let names = pdf_doc();
        let mut decode = Vec::with_capacity(256);
        let mut encode = HashMap::new();
        for code in 0..=255u8 {
            // Codes the encoding leaves out read as Latin-1, which is what most writers meant.
            let known = names[usize::from(code)]
                .and_then(unicode_of_glyph_name)
                .filter(|t| t.encode_utf16().count() == 1);
            let text = known
                .clone()
                .unwrap_or_else(|| char::from(code).to_string());
            if known.is_some() || matches!(code, 9 | 10 | 13) {
                encode.entry(text.chars().next().unwrap()).or_insert(code);
            }
            decode.push(text);
        }
        Tables { decode, encode }
    })
}

fn utf16(bytes: &[u8], big_endian: bool) -> String {
    let mut units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| {
            if big_endian {
                u16::from_be_bytes([p[0], p[1]])
            } else {
                u16::from_le_bytes([p[0], p[1]])
            }
        })
        .collect();
    if bytes.len() % 2 == 1 {
        units.push(0xFFFD);
    }
    String::from_utf16_lossy(&units)
}

/// The text of the bytes; a language escape (7.9.2.2) is dropped.
pub fn decode(bytes: &[u8]) -> String {
    let text = if bytes.starts_with(&[0xFE, 0xFF]) {
        utf16(&bytes[2..], true)
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        utf16(&bytes[2..], false)
    } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else {
        let table = &tables().decode;
        return bytes
            .iter()
            .map(|&b| table[usize::from(b)].as_str())
            .collect();
    };
    let mut out = String::new();
    let mut inside = false;
    for c in text.chars() {
        if c == '\u{1B}' {
            inside = !inside;
        } else if !inside {
            out.push(c);
        }
    }
    out
}

/// The smallest correct form: PDFDocEncoding when every character is in it, UTF-16BE with a byte order mark
/// otherwise.
pub fn encode(text: &str) -> Vec<u8> {
    let table = &tables().encode;
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        match table.get(&c) {
            Some(&b) => bytes.push(b),
            None => {
                let mut wide = vec![0xFE, 0xFF];
                for unit in text.encode_utf16() {
                    wide.extend_from_slice(&unit.to_be_bytes());
                }
                return wide;
            }
        }
    }
    bytes
}

/// A string object for the text, in hex when it holds bytes a literal would have to escape.
pub fn to_object(text: &str) -> PdfString {
    let bytes = encode(text);
    let hex = bytes.iter().any(|&b| !(0x20..0x7F).contains(&b));
    PdfString { bytes, hex }
}
