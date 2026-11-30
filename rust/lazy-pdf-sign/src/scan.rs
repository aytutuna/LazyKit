//! Finding signatures in the bytes of a file, and checking their byte ranges: the first range from 0, the gap exactly the hex
//! string of /Contents in the signature's own object, the second range running to the end of a revision.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use lazy_pdf_syntax::{Dict, Lexer, Object};

use crate::alg::{Hash, Hasher};

const MAX_FOUND: usize = 512;
const HEADER_REACH: usize = 1 << 20;
const MAX_REVISIONS: usize = 100_000;
/// Blank bytes around a "%%EOF" that another tool leaves or this reader leaves out.
const BLANK_SLACK: usize = 8;

/// A signature dictionary as it stands in the file bytes at `offset`, the start of its "n g obj".
#[derive(Clone, Debug)]
pub struct Found {
    pub number: u32,
    pub offset: usize,
    pub dict: Dict,
}

fn is_space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

// Signature dictionaries are found by their /ByteRange in the bytes themselves, not through the form, so a signature a
// later revision unhooked from its field is still seen. They are never in object streams (12.8.1).
pub fn find_signatures(file: &[u8]) -> Vec<Found> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut from = 0;
    while found.len() < MAX_FOUND {
        let Some(at) = find(&file[from..], b"/ByteRange") else {
            break;
        };
        let pos = from + at;
        from = pos + b"/ByteRange".len();
        let Some(start) = object_start(file, pos) else {
            continue;
        };
        if !seen.insert(start) {
            continue;
        }
        let mut lexer = Lexer::new(file, start);
        let Ok((number, _)) = lexer.read_object_header() else {
            continue;
        };
        // A "/ByteRange" inside stream data or a broken object is not a signature.
        if let Ok(Object::Dict(dict)) = lexer.read_object(false)
            && lexer.pos > pos
            && matches!(dict.get("ByteRange"), Some(Object::Array(_)))
            && matches!(dict.get("Contents"), Some(Object::String(s)) if s.hex)
        {
            found.push(Found {
                number,
                offset: start,
                dict,
            });
        }
    }
    found
}

/// The last "n g obj" before the dictionary.
fn object_start(file: &[u8], pos: usize) -> Option<usize> {
    let low = pos.saturating_sub(HEADER_REACH);
    let mut window = &file[low..pos];
    loop {
        let obj = rfind(window, b"obj")?;
        let mut i = obj;
        if i > 0 && window[i - 1] == b'd' {
            window = &window[..obj];
            continue;
        }
        while i > 0 && is_space(window[i - 1]) {
            i -= 1;
        }
        let generation_end = i;
        while i > 0 && window[i - 1].is_ascii_digit() {
            i -= 1;
        }
        if i == generation_end {
            window = &window[..obj];
            continue;
        }
        while i > 0 && is_space(window[i - 1]) {
            i -= 1;
        }
        let number_end = i;
        while i > 0 && window[i - 1].is_ascii_digit() {
            i -= 1;
        }
        if i == number_end {
            window = &window[..obj];
            continue;
        }
        return Some(low + i);
    }
}

/// One saved state of a file: the bytes up to `end` are a complete PDF as it stood then. `number` counts from 1.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Revision {
    pub number: usize,
    pub end: usize,
}

/// The revisions of a file found by their "%%EOF" lines, not by following the cross-reference chain: a "startxref" that
/// names the start of a cross-reference table or stream and is closed by "%%EOF" ends a revision. The first-page section
/// of a linearized file (offset 0) and such lines inside stream data do not count.
pub fn revisions(file: &[u8]) -> Vec<Revision> {
    let mut ends: Vec<usize> = Vec::new();
    let mut from = 0;
    while ends.len() < MAX_REVISIONS {
        let Some(at) = find(&file[from..], b"startxref") else {
            break;
        };
        let mut pos = from + at + b"startxref".len();
        from = pos;
        while pos < file.len() && is_space(file[pos]) {
            pos += 1;
        }
        let mut offset: usize = 0;
        let mut digits = 0;
        while pos < file.len() && file[pos].is_ascii_digit() && digits < 12 {
            offset = offset * 10 + usize::from(file[pos] - b'0');
            pos += 1;
            digits += 1;
        }
        while pos < file.len() && is_space(file[pos]) {
            pos += 1;
        }
        if digits == 0 || offset == 0 || offset >= file.len() || !file[pos..].starts_with(b"%%EOF")
        {
            continue;
        }
        if !starts_section(file, offset) {
            continue;
        }
        pos += b"%%EOF".len();
        if pos < file.len() && file[pos] == 13 {
            pos += 1;
        }
        if pos < file.len() && file[pos] == 10 {
            pos += 1;
        }
        if ends.last().is_none_or(|last| pos > *last) {
            ends.push(pos);
        }
    }
    ends.into_iter()
        .enumerate()
        .map(|(i, end)| Revision { number: i + 1, end })
        .collect()
}

// A table starts with "xref", a stream with "n g obj".
fn starts_section(file: &[u8], offset: usize) -> bool {
    let mut at = offset;
    while at < file.len() && is_space(file[at]) {
        at += 1;
    }
    if file[at..].starts_with(b"xref") {
        return true;
    }
    let mut lexer = Lexer::new(file, at);
    if lexer.read_object_header().is_err() {
        return false;
    }
    match lexer.read_object(false) {
        Ok(Object::Dict(d)) => matches!(d.get("Type"), Some(Object::Name(n)) if n.is("XRef")),
        _ => false,
    }
}

/// The ranges of a signature that a check can rest on.
#[derive(Clone, Debug)]
pub struct SignedRanges {
    pub gap_start: usize,
    pub gap_end: usize,
    pub end: usize,
    pub revision: Revision,
    pub contents: Vec<u8>,
}

impl SignedRanges {
    pub fn digest(&self, file: &[u8], hash: Hash) -> Vec<u8> {
        let mut h = Hasher::new(hash);
        h.update(&file[..self.gap_start]);
        h.update(&file[self.gap_end..self.end]);
        h.finish()
    }

    /// The ranges, or none when they are not what a signature may cover.
    pub fn check(file: &[u8], found: &Found, revisions: &[Revision]) -> Option<SignedRanges> {
        let Some(Object::Array(array)) = found.dict.get("ByteRange") else {
            return None;
        };
        if array.len() != 4 {
            return None;
        }
        let mut numbers = [0usize; 4];
        for (i, item) in array.iter().enumerate() {
            let Object::Number(n) = item else {
                return None;
            };
            numbers[i] = usize::try_from(n.integer()?).ok()?;
            if numbers[i] > file.len() {
                return None;
            }
        }
        let (a, b) = (numbers[1], numbers[2]);
        let end = b.checked_add(numbers[3])?;
        if numbers[0] != 0 || a <= found.offset || b <= a + 1 || end > file.len() || end < b {
            return None;
        }
        if file[a] != b'<' || file[b - 1] != b'>' {
            return None;
        }
        let decoded = decode_hex(&file[a + 1..b - 1])?;
        match found.dict.get("Contents") {
            Some(Object::String(s)) if s.bytes == decoded => {}
            _ => return None,
        }
        find(&file[b..], b"endobj")?;

        // The second range ends where a revision does, give or take the blank bytes around its "%%EOF", and the
        // signature's object is inside that revision and not an earlier one.
        for (i, revision) in revisions.iter().enumerate() {
            let (low, high) = (end.min(revision.end), end.max(revision.end));
            if high - low > BLANK_SLACK || !file[low..high].iter().all(|c| is_space(*c)) {
                continue;
            }
            let start = if i == 0 { 0 } else { revisions[i - 1].end };
            if found.offset < start || found.offset >= end {
                return None;
            }
            return Some(SignedRanges {
                gap_start: a,
                gap_end: b,
                end,
                revision: *revision,
                contents: decoded,
            });
        }
        None
    }
}

fn decode_hex(hex: &[u8]) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    hex.chunks(2)
        .map(|p| Some(nibble(p[0])? << 4 | nibble(p[1])?))
        .collect()
}
