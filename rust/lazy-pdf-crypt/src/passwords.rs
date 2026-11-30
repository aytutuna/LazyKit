//! How typed passwords become the bytes the security handler hashes.

use unicode_normalization::UnicodeNormalization;

/// A password is at most this many bytes once prepared (ISO 32000-2 7.6.4.3.3).
const MAX_BYTES: usize = 127;

/// R 5 and 6: SASLprep (RFC 4013). Other spaces become U+0020, characters mapped to nothing are dropped, the rest is
/// NFKC normalized and cut at 127 bytes of UTF-8.
pub fn prepare(password: &str) -> Vec<u8> {
    cut(mapped(password).nfkc().collect())
}

/// What Apple's PDFKit passes on: [`prepare`] with NFKD in place of NFKC, so files made on a Mac can need it.
pub fn decompose(password: &str) -> Vec<u8> {
    cut(mapped(password).nfkd().collect())
}

/// R 2 to 4 take the password as PDFDocEncoding bytes; Latin-1 stands for it, UTF-8 for text outside it.
pub fn legacy(password: &str) -> Vec<u8> {
    if password.chars().all(|c| (c as u32) < 256) {
        password.chars().map(|c| c as u8).collect()
    } else {
        password.as_bytes().to_vec()
    }
}

fn mapped(password: &str) -> String {
    password
        .chars()
        .filter(|&c| !maps_to_nothing(c))
        .map(|c| if is_non_ascii_space(c) { ' ' } else { c })
        .collect()
}

fn cut(text: String) -> Vec<u8> {
    let mut bytes = text.into_bytes();
    bytes.truncate(MAX_BYTES);
    bytes
}

fn is_non_ascii_space(c: char) -> bool {
    matches!(
        c as u32,
        0x00A0 | 0x1680 | 0x2000..=0x200B | 0x202F | 0x205F | 0x3000
    )
}

fn maps_to_nothing(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD | 0x034F | 0x1806 | 0x180B..=0x180D | 0x200C | 0x200D | 0x2060 | 0xFE00..=0xFE0F | 0xFEFF
    )
}
