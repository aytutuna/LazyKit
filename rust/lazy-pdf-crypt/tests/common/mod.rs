#![allow(dead_code)]

pub mod files;
pub mod synthetic;

use std::path::PathBuf;

use lazy_pdf_syntax::{DecodeError, Filters, Parm};

/// The bytes of a file in testdata/pdf.
pub fn data(path: &str) -> Vec<u8> {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/pdf")
        .join(path);
    std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

pub fn text(path: &str) -> String {
    String::from_utf8(data(path)).unwrap()
}

/// The bytes a golden input word stands for: \n \r \t \\ and \xHH.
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

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

pub fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

/// Flate through miniz_oxide, and no other filter.
pub struct TestFilters;

impl Filters for TestFilters {
    fn decode(
        &self,
        filter: &[u8],
        _parms: &[(Vec<u8>, Parm)],
        data: &[u8],
        max_size: usize,
        _strict: bool,
    ) -> Result<Vec<u8>, DecodeError> {
        match filter {
            b"FlateDecode" | b"Fl" => miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(
                data, max_size,
            )
            .map_err(|e| match e.status {
                miniz_oxide::inflate::TINFLStatus::HasMoreOutput => {
                    DecodeError::TooLarge("The data passes the size limit.".into())
                }
                status => DecodeError::Damaged(format!("{status:?}")),
            }),
            other => Err(DecodeError::Unsupported(format!(
                "The /{} filter is not supported.",
                String::from_utf8_lossy(other)
            ))),
        }
    }

    fn flate(&self, data: &[u8]) -> Vec<u8> {
        miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
    }
}
