//! A small BER reader and DER writer for the CMS, time stamp and OCSP structures. The reader never panics and bounds its
//! depth; it takes definite lengths and the indefinite form of BER (constructed values closed by end-of-contents).
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use std::borrow::Cow;

const MAX_DEPTH: usize = 24;

pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;
pub const INTEGER: u8 = 0x02;
pub const OCTET_STRING: u8 = 0x04;
pub const OID: u8 = 0x06;
pub const NULL: u8 = 0x05;
pub const BOOLEAN: u8 = 0x01;
pub const BIT_STRING: u8 = 0x03;
pub const ENUMERATED: u8 = 0x0A;
pub const UTC_TIME: u8 = 0x17;
pub const GENERALIZED_TIME: u8 = 0x18;

/// One element: its tag byte, the whole encoding and the content.
#[derive(Clone, Copy, Debug)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub raw: &'a [u8],
    pub content: &'a [u8],
    pub indefinite: bool,
}

impl<'a> Tlv<'a> {
    pub fn constructed(&self) -> bool {
        self.tag & 0x20 != 0
    }

    pub fn children(&self) -> Reader<'a> {
        Reader::new(self.content)
    }

    /// The bytes of an OCTET STRING, or of an implicitly tagged one; the constructed form of BER is joined.
    pub fn octets(&self) -> Option<Cow<'a, [u8]>> {
        self.octets_at(0)
    }

    fn octets_at(&self, depth: usize) -> Option<Cow<'a, [u8]>> {
        if self.tag & 0xDF != OCTET_STRING && self.tag & 0xC0 == 0 {
            return None;
        }
        if !self.constructed() {
            return Some(Cow::Borrowed(self.content));
        }
        if depth > MAX_DEPTH {
            return None;
        }
        let mut out = Vec::new();
        let mut inner = self.children();
        while let Some(part) = inner.next() {
            let part = part?;
            let bytes = part.octets_at(depth + 1)?;
            out.extend_from_slice(&bytes);
        }
        Some(Cow::Owned(out))
    }

    pub fn oid(&self) -> Option<String> {
        if self.tag != OID || self.content.is_empty() {
            return None;
        }
        let mut parts: Vec<u64> = Vec::new();
        let mut value: u64 = 0;
        for (i, &b) in self.content.iter().enumerate() {
            if value > (u64::MAX >> 8) {
                return None;
            }
            value = (value << 7) | u64::from(b & 0x7F);
            if b & 0x80 == 0 {
                if parts.is_empty() {
                    let (a, rest) = if value < 40 {
                        (0, value)
                    } else if value < 80 {
                        (1, value - 40)
                    } else {
                        (2, value - 80)
                    };
                    parts.push(a);
                    parts.push(rest);
                } else {
                    parts.push(value);
                }
                value = 0;
            } else if i + 1 == self.content.len() {
                return None;
            }
        }
        Some(
            parts
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join("."),
        )
    }

    /// A non-negative INTEGER's magnitude without leading zeros; none for a negative one or another tag.
    pub fn uint_bytes(&self) -> Option<&'a [u8]> {
        if self.tag != INTEGER || self.content.is_empty() || self.content[0] & 0x80 != 0 {
            return None;
        }
        let mut c = self.content;
        while c.len() > 1 && c[0] == 0 {
            c = &c[1..];
        }
        Some(c)
    }

    pub fn small_int(&self) -> Option<i64> {
        if self.tag != INTEGER && self.tag != ENUMERATED {
            return None;
        }
        if self.content.is_empty() || self.content.len() > 8 {
            return None;
        }
        let mut v: i64 = if self.content[0] & 0x80 != 0 { -1 } else { 0 };
        for &b in self.content {
            v = (v << 8) | i64::from(b);
        }
        Some(v)
    }

    pub fn bit_string(&self) -> Option<&'a [u8]> {
        if self.tag != BIT_STRING || self.content.is_empty() || self.content[0] != 0 {
            return None;
        }
        Some(&self.content[1..])
    }

    pub fn is_context(&self, number: u8) -> bool {
        self.tag & 0xC0 == 0x80 && self.tag & 0x1F == number
    }
}

#[derive(Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    pub fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn peek_tag(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// The next element: none at the end, `Some(None)` for bytes that do not parse.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Option<Tlv<'a>>> {
        if self.at_end() {
            return None;
        }
        match parse(self.data, self.pos, 0) {
            Some(tlv) => {
                self.pos += tlv.raw.len();
                Some(Some(tlv))
            }
            None => {
                self.pos = self.data.len();
                Some(None)
            }
        }
    }

    /// The next element; none at the end or when the bytes do not parse.
    pub fn take(&mut self) -> Option<Tlv<'a>> {
        self.next().flatten()
    }

    /// The next element when it has this tag; otherwise nothing is consumed.
    pub fn take_if(&mut self, tag: u8) -> Option<Tlv<'a>> {
        let save = self.pos;
        match self.take() {
            Some(t) if t.tag == tag => Some(t),
            _ => {
                self.pos = save;
                None
            }
        }
    }
}

fn parse(data: &[u8], pos: usize, depth: usize) -> Option<Tlv<'_>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let tag = *data.get(pos)?;
    if tag & 0x1F == 0x1F {
        return None;
    }
    let first = *data.get(pos + 1)?;
    let (header, length, indefinite) = if first < 0x80 {
        (2usize, usize::from(first), false)
    } else if first == 0x80 {
        if tag & 0x20 == 0 {
            return None;
        }
        (2, 0, true)
    } else {
        let n = usize::from(first & 0x7F);
        if n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | usize::from(*data.get(pos + 2 + i)?);
        }
        (2 + n, len, false)
    };
    let start = pos.checked_add(header)?;
    if !indefinite {
        let end = start.checked_add(length)?;
        if end > data.len() {
            return None;
        }
        return Some(Tlv {
            tag,
            raw: &data[pos..end],
            content: &data[start..end],
            indefinite: false,
        });
    }
    // Children until the end-of-contents octets.
    let mut at = start;
    loop {
        if data.get(at) == Some(&0) && data.get(at + 1) == Some(&0) {
            return Some(Tlv {
                tag,
                raw: &data[pos..at + 2],
                content: &data[start..at],
                indefinite: true,
            });
        }
        let child = parse(data, at, depth + 1)?;
        at += child.raw.len();
    }
}

/// The first element of `data`.
pub fn parse_one(data: &[u8]) -> Option<Tlv<'_>> {
    parse(data, 0, 0)
}

// ---- writer ----

pub fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes = n.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(content);
    out
}

pub fn concat(parts: &[&[u8]]) -> Vec<u8> {
    parts.iter().flat_map(|p| p.iter().copied()).collect()
}

pub fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(SEQUENCE, &concat(parts))
}

/// A SET OF with its elements in DER order.
pub fn set_of(mut parts: Vec<Vec<u8>>) -> Vec<u8> {
    parts.sort();
    tlv(SET, &parts.concat())
}

pub fn explicit(number: u8, content: &[u8]) -> Vec<u8> {
    tlv(0xA0 | number, content)
}

pub fn octet_string(bytes: &[u8]) -> Vec<u8> {
    tlv(OCTET_STRING, bytes)
}

pub fn null() -> Vec<u8> {
    vec![NULL, 0]
}

/// An OBJECT IDENTIFIER from the constants in this crate, which are all well formed.
pub fn oid(text: &str) -> Vec<u8> {
    let parts: Vec<u64> = text.split('.').filter_map(|p| p.parse().ok()).collect();
    let mut content = Vec::new();
    let mut push = |mut v: u64| {
        let mut tmp = vec![(v & 0x7F) as u8];
        v >>= 7;
        while v > 0 {
            tmp.push((v & 0x7F) as u8 | 0x80);
            v >>= 7;
        }
        tmp.reverse();
        content.extend(tmp);
    };
    if parts.len() >= 2 {
        push(parts[0] * 40 + parts[1]);
        for &p in &parts[2..] {
            push(p);
        }
    }
    tlv(OID, &content)
}

pub fn uint(magnitude: &[u8]) -> Vec<u8> {
    let mut m = magnitude;
    while m.len() > 1 && m[0] == 0 {
        m = &m[1..];
    }
    let mut c = Vec::new();
    if m.is_empty() {
        c.push(0);
    } else {
        if m[0] & 0x80 != 0 {
            c.push(0);
        }
        c.extend_from_slice(m);
    }
    tlv(INTEGER, &c)
}

pub fn int(value: i64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let mut start = 0;
    while start < 7
        && ((bytes[start] == 0 && bytes[start + 1] & 0x80 == 0)
            || (bytes[start] == 0xFF && bytes[start + 1] & 0x80 != 0))
    {
        start += 1;
    }
    tlv(INTEGER, &bytes[start..])
}

pub fn utc_time(text: &str) -> Vec<u8> {
    tlv(UTC_TIME, text.as_bytes())
}

pub fn generalized_time(text: &str) -> Vec<u8> {
    tlv(GENERALIZED_TIME, text.as_bytes())
}

pub fn bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut c = vec![0];
    c.extend_from_slice(bytes);
    tlv(BIT_STRING, &c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oids_round_trip() {
        for text in [
            "1.2.840.113549.1.7.2",
            "2.16.840.1.101.3.4.2.1",
            "2.5.29.37.0",
            "1.3.132.0.34",
        ] {
            let encoded = oid(text);
            assert_eq!(parse_one(&encoded).unwrap().oid().unwrap(), text);
        }
    }

    #[test]
    fn integers_round_trip() {
        for v in [
            0i64,
            1,
            127,
            128,
            255,
            256,
            -1,
            -128,
            -129,
            i64::MAX,
            i64::MIN,
        ] {
            assert_eq!(parse_one(&int(v)).unwrap().small_int().unwrap(), v);
        }
        assert_eq!(
            parse_one(&uint(&[0xFF, 0x01]))
                .unwrap()
                .uint_bytes()
                .unwrap(),
            &[0xFF, 0x01]
        );
    }

    #[test]
    fn indefinite_lengths_and_junk() {
        let data = [0x30, 0x80, 0x04, 0x01, 0xAA, 0x00, 0x00];
        let t = parse_one(&data).unwrap();
        assert!(t.indefinite);
        assert_eq!(
            t.children().take().unwrap().octets().unwrap().as_ref(),
            &[0xAA]
        );
        assert!(parse_one(&[0x30, 0x80, 0x04, 0x01]).is_none());
        assert!(parse_one(&[0x04, 0x80]).is_none());
        assert!(parse_one(&[0x30, 0x84, 0xFF, 0xFF, 0xFF, 0xFF, 0]).is_none());
        let mut deep = Vec::new();
        for _ in 0..100 {
            deep.extend_from_slice(&[0x30, 0x80]);
        }
        assert!(parse_one(&deep).is_none());
    }
}
