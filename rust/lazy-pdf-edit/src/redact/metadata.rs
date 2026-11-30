//! Looks for removed text in the document information, the XMP packets, bookmark titles and the other text strings of the
//! file (descriptions in the tag tree, link addresses, page label prefixes, names); replaces it when asked. Copies of
//! whole pages and of earlier versions (XMP thumbnails and history, /PieceInfo) are removed whatever is asked, since no
//! search can find a picture in them.

use std::collections::HashSet;

use lazy_pdf_annots::pdf_text;
use lazy_pdf_syntax::{Dict, Document, Object, Stream};

pub const REPLACED_BY: &str = "[redacted]";

/// The depth of objects held inside objects.
pub const OBJECT_DEPTH: usize = 256;

const MAX_PACKET: usize = 16 << 20;
const MAX_OUTLINE: usize = 1_000_000;

// Binary strings and font data that a few letters match by chance, and the bookmark titles, which have their own pass.
const SKIPPED: [&str; 10] = [
    "ID",
    "O",
    "U",
    "OE",
    "UE",
    "Perms",
    "DA",
    "CharSet",
    "ByteRange",
    "Title",
];

// Thumbnails and page images, history and what a page was made from, in whatever namespace the producer used.
const PAGE_COPIES: [&str; 12] = [
    "thumbnails",
    "xmpgimg",
    "history",
    "ingredients",
    "derivedfrom",
    "managedfrom",
    "renditionof",
    "manifest",
    "pantry",
    "pageinfo",
    "versions",
    "documentancestors",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub place: String,
    pub changed: bool,
}

/// The phrases to look for, longest first, compared with their white space folded and without regard to case.
pub struct Matcher {
    phrases: Vec<String>,
}

fn spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Matcher {
    pub fn new(needles: &HashSet<String>) -> Matcher {
        let mut phrases: Vec<String> = needles.iter().map(|n| spaced(n).to_lowercase()).collect();
        phrases.sort_by_key(|p| std::cmp::Reverse(p.len()));
        phrases.dedup();
        Matcher { phrases }
    }

    pub fn is_empty(&self) -> bool {
        self.phrases.is_empty()
    }

    pub fn holds(&self, text: &str) -> bool {
        if self.phrases.is_empty() {
            return false;
        }
        let folded = spaced(text).to_lowercase();
        self.phrases.iter().any(|p| folded.contains(p.as_str()))
    }

    pub fn clean(&self, text: &str) -> String {
        let mut out = spaced(text);
        for phrase in &self.phrases {
            out = replace_folded(&out, phrase);
        }
        out
    }
}

// Case-insensitive replacement; where lower-casing changes the length of the text the match is made on the text as it is.
fn replace_folded(text: &str, phrase: &str) -> String {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return text.replace(phrase, REPLACED_BY);
    }
    let mut out = String::new();
    let mut at = 0;
    while let Some(found) = lower[at..].find(phrase) {
        out.push_str(&text[at..at + found]);
        out.push_str(REPLACED_BY);
        at += found + phrase.len();
    }
    out.push_str(&text[at..]);
    out
}

/// Whether the name is text a person wrote, not one of the names the format defines.
pub fn is_free_text(name: &str) -> bool {
    name.chars()
        .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+')))
}

fn is_font_name(key: &str, value: &Object) -> bool {
    matches!(value, Object::Name(_)) && matches!(key, "BaseFont" | "FontName")
}

/// The text a name stands for: its bytes are UTF-8 (ISO 32000-1 7.3.5).
pub fn name_text(name: &[u8]) -> String {
    String::from_utf8(name.to_vec()).unwrap_or_else(|_| name.iter().map(|&b| b as char).collect())
}

fn string_text(bytes: &[u8]) -> Option<String> {
    let marked = (bytes.len() >= 2
        && ((bytes[0] == 0xFE && bytes[1] == 0xFF) || (bytes[0] == 0xFF && bytes[1] == 0xFE)))
        || (bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF);
    if !marked && bytes.iter().any(|&b| b < 0x20 && !matches!(b, 9 | 10 | 13)) {
        return None;
    }
    Some(pdf_text::decode(bytes))
}

// A packet is UTF-8, UTF-16 or UTF-32 (XMP specification, 7.3).
fn decode_packet(bytes: &[u8]) -> String {
    let utf16 = |data: &[u8], big: bool| {
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if big {
                    u16::from_be_bytes([c[0], c[1]])
                } else {
                    u16::from_le_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    let utf32 = |data: &[u8], big: bool| {
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                let v = if big {
                    u32::from_be_bytes([c[0], c[1], c[2], c[3]])
                } else {
                    u32::from_le_bytes([c[0], c[1], c[2], c[3]])
                };
                char::from_u32(v).unwrap_or('\u{FFFD}')
            })
            .collect::<String>()
    };
    match bytes {
        [0xFF, 0xFE, 0, 0, rest @ ..] => utf32(rest, false),
        [0, 0, 0xFE, 0xFF, rest @ ..] => utf32(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, true),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).to_string(),
        [0, 0, 0, b, ..] if *b > 0 => utf32(bytes, true),
        [b, 0, 0, 0, ..] if *b > 0 => utf32(bytes, false),
        [0, b, ..] if *b > 0 => utf16(bytes, true),
        [b, 0, ..] if *b > 0 => utf16(bytes, false),
        _ => String::from_utf8_lossy(bytes).to_string(),
    }
}

/// The character data of an XMP packet with the character references resolved, tags and comments left out.
pub fn packet_text(text: &str) -> String {
    let mut plain = String::new();
    let mut in_tag = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            '&' if !in_tag => {
                let mut entity = String::new();
                while let Some(&n) = chars.peek() {
                    chars.next();
                    if n == ';' || entity.len() > 10 {
                        break;
                    }
                    entity.push(n);
                }
                plain.push_str(&entity_text(&entity));
            }
            c if !in_tag => plain.push(c),
            _ => {}
        }
    }
    plain
}

fn entity_text(entity: &str) -> String {
    match entity {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" => "'".into(),
        _ => entity
            .strip_prefix("#x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
            .and_then(char::from_u32)
            .map(String::from)
            .unwrap_or_default(),
    }
}

// Private data of the producing program can hold the whole page or document as it was.
fn drop_private_data(doc: &mut Document) {
    if let Some(Object::Ref(root)) = doc.trailer().get("Root").cloned()
        && let Some(Object::Dict(c)) = doc.get_mut(root.number)
    {
        c.remove("PieceInfo");
    }
    let pages = doc.pages();
    for page in pages.iter() {
        if let Some(Object::Dict(p)) = doc.get(page.reference.number).as_deref()
            && p.contains_key("PieceInfo")
            && let Some(Object::Dict(p)) = doc.get_mut(page.reference.number)
        {
            p.remove("PieceInfo");
        }
    }
    for number in doc.object_numbers() {
        let is_form = matches!(doc.get(number).as_deref(), Some(Object::Stream(s)) if s.dict.contains_key("PieceInfo") && matches!(s.dict.get("Subtype"), Some(Object::Name(n)) if n.is("Form")));
        if is_form && let Some(Object::Stream(s)) = doc.get_mut(number) {
            s.dict.remove("PieceInfo");
        }
    }
}

fn packets(doc: &mut Document) -> Vec<u32> {
    let mut found: Vec<u32> = Vec::new();
    for number in doc.object_numbers() {
        let Some(value) = doc.get(number) else {
            continue;
        };
        if let Object::Stream(s) = &*value
            && (matches!(s.dict.get("Type"), Some(Object::Name(n)) if n.is("Metadata"))
                || matches!(s.dict.get("Subtype"), Some(Object::Name(n)) if n.is("XML")))
            && !found.contains(&number)
        {
            found.push(number);
        }
        if let Some(d) = value.as_dict()
            && let Some(Object::Ref(r)) = d.get("Metadata")
            && matches!(doc.get(r.number).as_deref(), Some(Object::Stream(_)))
            && !found.contains(&r.number)
        {
            found.push(r.number);
        }
    }
    found
}

fn empty_packet(doc: &mut Document, number: u32) {
    let mut d = Dict::new();
    d.insert("Type", Object::name("Metadata"));
    d.insert("Subtype", Object::name("XML"));
    doc.set(number, Object::Stream(Stream::in_memory(d, Vec::new())));
}

pub fn scan(doc: &mut Document, needles: &HashSet<String>, change: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    drop_private_data(doc);
    let matcher = Matcher::new(needles);

    // The document information.
    let info_number = match doc.trailer().get("Info") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    };
    if let Some(n) = info_number
        && !matcher.is_empty()
    {
        let mut found = false;
        if let Some(Object::Dict(info)) = doc.get_mut(n) {
            let keys: Vec<(String, Object)> = info
                .entries()
                .iter()
                .map(|(k, v)| (k.text(), v.clone()))
                .collect();
            for (key, value) in keys {
                let Object::String(s) = value else {
                    continue;
                };
                let text = pdf_text::decode(&s.bytes);
                if !matcher.holds(&text) {
                    continue;
                }
                found = true;
                if change {
                    info.insert(
                        &key,
                        Object::String(pdf_text::to_object(&matcher.clean(&text))),
                    );
                }
            }
        }
        if found {
            findings.push(Finding {
                place: "The document information".into(),
                changed: change,
            });
        }
    }

    // The XMP packets.
    let mut xmp = false;
    for number in packets(doc) {
        let Some(shared) = doc.get(number) else {
            continue;
        };
        let Object::Stream(stream) = &*shared else {
            continue;
        };
        let data = match doc.stream_data_limited(stream, MAX_PACKET, false) {
            Ok(d) => d,
            Err(_) => {
                empty_packet(doc, number);
                findings.push(Finding {
                    place: "An XMP packet that could not be read".into(),
                    changed: true,
                });
                continue;
            }
        };
        let text = decode_packet(&data);
        let lower = text.to_lowercase();
        let copies = PAGE_COPIES.iter().any(|c| lower.contains(c));
        let holds = matcher.holds(&text) || matcher.holds(&packet_text(&text));
        if copies || (holds && change) {
            empty_packet(doc, number);
            if holds || copies {
                findings.push(Finding {
                    place: "The XMP metadata".into(),
                    changed: true,
                });
            }
            continue;
        }
        xmp |= holds;
    }
    if xmp {
        findings.push(Finding {
            place: "The XMP metadata".into(),
            changed: false,
        });
    }

    if matcher.is_empty() {
        return findings;
    }
    if titles(doc, &matcher, change) {
        findings.push(Finding {
            place: "A bookmark title".into(),
            changed: change,
        });
    }
    let mut found = false;
    for number in doc.object_numbers() {
        if Some(number) == info_number {
            continue;
        }
        let Some(shared) = doc.get(number) else {
            continue;
        };
        let item = match &*shared {
            Object::Stream(s) => Object::Dict(s.dict.clone()),
            other => other.clone(),
        };
        if !object_holds(&item, &matcher, 0) {
            continue;
        }
        found = true;
        if change && let Some(slot) = doc.get_mut(number) {
            match slot {
                Object::Stream(s) => replace_dict(&mut s.dict, &matcher, 0),
                other => replace_object(other, &matcher, 0),
            }
        }
    }
    if found {
        findings.push(Finding {
            place: "Descriptions, links and names".into(),
            changed: change,
        });
    }
    findings
}

fn titles(doc: &mut Document, matcher: &Matcher, change: bool) -> bool {
    let root = match doc
        .catalog()
        .as_deref()
        .and_then(|c| c.as_dict())
        .and_then(|d| d.get("Outlines"))
    {
        Some(Object::Ref(r)) => r.number,
        _ => return false,
    };
    let mut found = false;
    let mut seen: HashSet<u32> = HashSet::new();
    let mut open: Vec<u32> = Vec::new();
    if let Some(Object::Dict(d)) = doc.get(root).as_deref()
        && let Some(Object::Ref(first)) = d.get("First")
    {
        open.push(first.number);
    }
    while let Some(number) = open.pop() {
        if !seen.insert(number) || seen.len() > MAX_OUTLINE {
            continue;
        }
        let Some(Object::Dict(item)) = doc.get(number).as_deref().cloned() else {
            continue;
        };
        if let Some(Object::String(s)) = item.get("Title") {
            let text = pdf_text::decode(&s.bytes);
            if matcher.holds(&text) {
                found = true;
                if change && let Some(Object::Dict(slot)) = doc.get_mut(number) {
                    slot.insert(
                        "Title",
                        Object::String(pdf_text::to_object(&matcher.clean(&text))),
                    );
                }
            }
        }
        for key in ["First", "Next"] {
            if let Some(Object::Ref(r)) = item.get(key) {
                open.push(r.number);
            }
        }
    }
    found
}

fn object_holds(value: &Object, matcher: &Matcher, depth: usize) -> bool {
    if depth > OBJECT_DEPTH {
        return false;
    }
    match value {
        Object::String(s) => string_text(&s.bytes).is_some_and(|t| matcher.holds(&t)),
        Object::Name(n) => is_free_text(&n.text()) && matcher.holds(&name_text(n.as_bytes())),
        Object::Array(items) => items.iter().any(|i| object_holds(i, matcher, depth + 1)),
        Object::Dict(d) => dict_holds(d, matcher, depth),
        _ => false,
    }
}

fn dict_holds(d: &Dict, matcher: &Matcher, depth: usize) -> bool {
    d.entries().iter().any(|(k, v)| {
        let key = k.text();
        if SKIPPED.contains(&key.as_str()) || is_font_name(&key, v) {
            return false;
        }
        (is_free_text(&key) && matcher.holds(&name_text(k.as_bytes())))
            || object_holds(v, matcher, depth + 1)
    })
}

fn replace_object(value: &mut Object, matcher: &Matcher, depth: usize) {
    if depth > OBJECT_DEPTH {
        return;
    }
    match value {
        Object::String(s) => {
            if let Some(t) = string_text(&s.bytes)
                && matcher.holds(&t)
            {
                *s = pdf_text::to_object(&matcher.clean(&t));
            }
        }
        Object::Name(n) => {
            if is_free_text(&n.text()) && matcher.holds(&name_text(n.as_bytes())) {
                *n = lazy_pdf_syntax::Name::new(&matcher.clean(&name_text(n.as_bytes())));
            }
        }
        Object::Array(items) => {
            for i in items {
                replace_object(i, matcher, depth + 1);
            }
        }
        Object::Dict(d) => replace_dict(d, matcher, depth),
        _ => {}
    }
}

fn replace_dict(d: &mut Dict, matcher: &Matcher, depth: usize) {
    if depth > OBJECT_DEPTH {
        return;
    }
    let entries: Vec<(String, Object)> = d
        .entries()
        .iter()
        .map(|(k, v)| (k.text(), v.clone()))
        .collect();
    for (key, mut value) in entries {
        if SKIPPED.contains(&key.as_str()) || is_font_name(&key, &value) {
            continue;
        }
        replace_object(&mut value, matcher, depth + 1);
        if is_free_text(&key) && matcher.holds(&name_text(key.as_bytes())) {
            let mut renamed = matcher.clean(&name_text(key.as_bytes()));
            while d.contains_key(&renamed) {
                renamed.push('_');
            }
            d.remove(&key);
            d.insert(&renamed, value);
        } else {
            d.insert(&key, value);
        }
    }
}
