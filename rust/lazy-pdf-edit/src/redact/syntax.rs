//! The operators of ISO 32000-1 Annex A with the operands each takes, and nothing else. A viewer is free to read an
//! operator with other operands, or one it does not know, in its own way, and what it draws from them is never looked
//! at, so content that strays from this table is content that is not understood. The lexer below reads the bytes
//! again with none of the repairs the parser makes.

use std::collections::{HashMap, HashSet};

use lazy_pdf_fonts::{ContentOperation, InlineImage};
use lazy_pdf_syntax::{Dict, Document, Object};

const MAX_MOVE: f64 = (1u64 << 22) as f64;
const MAX_DEPTH: usize = 32;
const MAX_OPERANDS: usize = 256;
const MAX_DIGITS: usize = 10;

// n number, s string, N name, a array, d name or dictionary.
const SIGNATURES: &[(&str, &str)] = &[
    ("", "b B b* B* f F f* h n s S q Q BT ET T* W W* EMC"),
    ("n", "w J j M i Tc Tw Tz TL Tr Ts g G"),
    ("nn", "m l Td TD d0"),
    ("nnn", "rg RG"),
    ("nnnn", "v y re k K"),
    ("nnnnnn", "c cm Tm d1"),
    ("N", "ri gs Do sh cs CS BMC MP"),
    ("Nn", "Tf"),
    ("Nd", "BDC DP"),
    ("an", "d"),
    ("s", "Tj '"),
    ("nns", "\""),
    ("a", "TJ"),
];

/// What a Type 3 glyph procedure may hold: shapes, colours and the bitmaps of a bitmap font (9.6.5).
const GLYPH: &str =
    "d0 d1 q Q cm w J j M d i ri m l c v y h re S s f F f* B B* b b* n W W* g G rg RG k K BI";

/// Colour spaces a page uses without naming them (8.6.5.6).
pub const DEFAULTS: [(&str, &str); 3] = [
    ("ColorSpace", "DefaultGray"),
    ("ColorSpace", "DefaultRGB"),
    ("ColorSpace", "DefaultCMYK"),
];

fn signature(name: &str) -> Option<&'static str> {
    SIGNATURES
        .iter()
        .find(|(_, operators)| operators.split(' ').any(|o| o == name))
        .map(|(s, _)| *s)
}

pub fn in_glyph(name: &str) -> bool {
    GLYPH.split(' ').any(|o| o == name)
}

pub fn knows(name: &str) -> bool {
    signature(name).is_some() || matches!(name, "sc" | "scn" | "SC" | "SCN" | "BI")
}

fn is_number(o: &Object) -> bool {
    matches!(o, Object::Number(_))
}

fn reachable(moves: &[Object]) -> bool {
    moves.iter().all(|m| match m {
        Object::Number(n) => n.value() > -MAX_MOVE && n.value() < MAX_MOVE,
        _ => false,
    })
}

pub fn valid(op: &ContentOperation) -> bool {
    if op.operator == "BI" {
        return op.operands.is_empty() && op.image.is_some();
    }
    if matches!(op.operator.as_str(), "sc" | "scn" | "SC" | "SCN") {
        // Only scn and SCN take a pattern name (8.6.8).
        let pattern = matches!(op.operator.as_str(), "scn" | "SCN")
            && matches!(op.operands.last(), Some(Object::Name(_)));
        let numbers = op.operands.len() - usize::from(pattern);
        return !op.operands.is_empty() && op.operands.iter().take(numbers).all(is_number);
    }
    let Some(sig) = signature(&op.operator) else {
        return false;
    };
    if sig.len() != op.operands.len() {
        return false;
    }
    for (c, operand) in sig.chars().zip(&op.operands) {
        let fits = match c {
            'n' => is_number(operand),
            's' => matches!(operand, Object::String(_)),
            'N' => matches!(operand, Object::Name(_)),
            'd' => matches!(operand, Object::Name(_) | Object::Dict(_)),
            _ => matches!(operand, Object::Array(_)),
        };
        if !fits {
            return false;
        }
    }
    match op.operator.as_str() {
        "cm" | "Tm" => reachable(&op.operands[4..]),
        "Td" | "TD" => reachable(&op.operands),
        "TJ" => match &op.operands[0] {
            Object::Array(items) => items
                .iter()
                .all(|i| matches!(i, Object::Number(_) | Object::String(_))),
            _ => false,
        },
        "d" => match &op.operands[0] {
            Object::Array(items) => items.iter().all(is_number),
            _ => false,
        },
        _ => true,
    }
}

/// The resources an operation names, as (category, name).
pub fn names(op: &ContentOperation) -> Vec<(String, String)> {
    let need = if matches!(op.operator.as_str(), "BDC" | "DP") {
        2
    } else {
        1
    };
    if op.operands.len() < need && op.operator != "BI" {
        return Vec::new();
    }
    let found: Option<(&str, &Object)> = match op.operator.as_str() {
        "Do" => Some(("XObject", &op.operands[0])),
        "gs" => Some(("ExtGState", &op.operands[0])),
        "Tf" => Some(("Font", &op.operands[0])),
        "sh" => Some(("Shading", &op.operands[0])),
        "cs" | "CS" => match &op.operands[0] {
            Object::Name(n)
                if !matches!(
                    n.text().as_str(),
                    "DeviceGray" | "DeviceRGB" | "DeviceCMYK" | "Pattern"
                ) =>
            {
                Some(("ColorSpace", &op.operands[0]))
            }
            _ => None,
        },
        "sc" | "scn" | "SC" | "SCN" => op.operands.last().map(|o| ("Pattern", o)),
        "BDC" | "DP" => Some(("Properties", &op.operands[1])),
        _ => None,
    };
    let mut out = Vec::new();
    if let Some((category, Object::Name(name))) = found {
        out.push((category.to_string(), name.text()));
    }
    if op.operator == "BI"
        && let Some(image) = &op.image
        && let Some(name) = space(image)
    {
        out.push(("ColorSpace".to_string(), name));
    }
    out
}

fn image_value<'a>(d: &'a Dict, short: &str, long: &str) -> Option<&'a Object> {
    d.get(short).or_else(|| d.get(long))
}

/// The colour space an inline image names, when it is not one of the device spaces that have abbreviations.
fn space(image: &InlineImage) -> Option<String> {
    match image_value(&image.dictionary, "CS", "ColorSpace") {
        Some(Object::Name(n))
            if !matches!(
                n.text().as_str(),
                "G" | "RGB" | "CMYK" | "DeviceGray" | "DeviceRGB" | "DeviceCMYK"
            ) =>
        {
            Some(n.text())
        }
        _ => None,
    }
}

/// Whether the end of an inline image is the same in every reading. A filter is decoded to find the end, and the
/// parser does not decode, so only unfiltered data is accepted: a viewer counts the samples, and the data must be as
/// long as the dimensions say, with nothing but white space between it and the EI.
pub fn fits(
    doc: &mut Document,
    op: &ContentOperation,
    data: &[u8],
    named: &mut dyn FnMut(&str) -> Option<Object>,
) -> bool {
    let Some(image) = &op.image else {
        return false;
    };
    if op.end < 2 || data.get(op.end - 2) != Some(&b'E') || data.get(op.end - 1) != Some(&b'I') {
        return false;
    }
    let d = &image.dictionary;
    if d.contains_key("F") || d.contains_key("Filter") {
        return false;
    }
    let dim = |short: &str, long: &str| match image_value(d, short, long) {
        Some(Object::Number(n)) if n.value() > 0.0 && n.value() < 1e6 => Some(n.value()),
        _ => None,
    };
    let (Some(width), Some(height)) = (dim("W", "Width"), dim("H", "Height")) else {
        return false;
    };
    let (mut bits, mut parts) = (1i64, 1i64);
    if !matches!(image_value(d, "IM", "ImageMask"), Some(Object::Bool(true))) {
        match image_value(d, "BPC", "BitsPerComponent") {
            Some(Object::Number(n)) if n.value() > 0.0 && n.value() <= 16.0 => {
                bits = n.value() as i64;
            }
            _ => return false,
        }
        parts = components(doc, image_value(d, "CS", "ColorSpace"), named, 0);
    }
    let expected = (((width as i64) * parts * bits + 7) / 8) * height as i64;
    let len = image.data.len() as i64;
    parts > 0
        && len >= expected
        && len <= expected + 2
        && image.data[expected as usize..]
            .iter()
            .all(|b| matches!(b, 0 | 9 | 10 | 12 | 13 | 32))
        && !image.data.windows(2).any(|w| w == b"EI")
}

fn components(
    doc: &mut Document,
    space: Option<&Object>,
    named: &mut dyn FnMut(&str) -> Option<Object>,
    depth: usize,
) -> i64 {
    if depth > 3 {
        return 0;
    }
    let Some(space) = space else {
        return 0;
    };
    let Some(resolved) = doc.resolve(space).map(|v| v.into_shared()) else {
        return 0;
    };
    match &*resolved {
        Object::Name(n) => match n.text().as_str() {
            "G" | "DeviceGray" => 1,
            "RGB" | "DeviceRGB" => 3,
            "CMYK" | "DeviceCMYK" => 4,
            other => match named(other) {
                Some(found) => components(doc, Some(&found), named, depth + 1),
                None => 0,
            },
        },
        Object::Array(items) if !items.is_empty() => {
            let Some(kind) = doc
                .resolve(&items[0])
                .and_then(|v| v.as_name().map(|n| n.text()))
            else {
                return 0;
            };
            match kind.as_str() {
                "I" | "Indexed" | "CalGray" | "Separation" => 1,
                "CalRGB" | "Lab" => 3,
                "ICCBased" if items.len() > 1 => {
                    match doc.resolve(&items[1]).map(|v| v.into_shared()) {
                        Some(icc) => match &*icc {
                            Object::Stream(s) => doc.integer_of(&s.dict, "N").unwrap_or(0),
                            _ => 0,
                        },
                        None => 0,
                    }
                }
                "DeviceN" if items.len() > 1 => {
                    match doc.resolve(&items[1]).map(|v| v.into_shared()) {
                        Some(names) => names.as_array().map_or(0, |a| a.len() as i64),
                        None => 0,
                    }
                }
                _ => 0,
            }
        }
        _ => 0,
    }
}

/// Whether `key` is absent or holds exactly six numbers (8.3.3): any other array is read as the identity by one viewer
/// and cut short by another.
pub fn is_matrix(doc: &mut Document, dict: &Dict, key: &str) -> bool {
    if !dict.contains_key(key) {
        return true;
    }
    let Some(value) = dict
        .get(key)
        .and_then(|v| doc.resolve(v))
        .map(|v| v.into_shared())
    else {
        return false;
    };
    let Some(items) = value.as_array() else {
        return false;
    };
    if items.len() != 6 {
        return false;
    }
    items.iter().all(|i| {
        matches!(
            doc.resolve(i).map(|v| v.into_shared()).as_deref(),
            Some(Object::Number(_))
        )
    })
}

// ---------------------------------------------------------------------------------------------------------------

fn is_white(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delimiter(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn is_regular(c: u8) -> bool {
    !is_white(c) && !is_delimiter(c)
}

fn image_key(key: &str) -> Option<&'static str> {
    Some(match key {
        "BPC" | "BitsPerComponent" => "BitsPerComponent",
        "CS" | "ColorSpace" => "ColorSpace",
        "D" | "Decode" => "Decode",
        "DP" | "DecodeParms" => "DecodeParms",
        "F" | "Filter" => "Filter",
        "H" | "Height" => "Height",
        "IM" | "ImageMask" => "ImageMask",
        "I" | "Interpolate" => "Interpolate",
        "W" | "Width" => "Width",
        "Intent" => "Intent",
        _ => return None,
    })
}

#[derive(PartialEq)]
enum Read {
    Value,
    Keyword,
    Bad,
}

struct Lexer<'a> {
    data: &'a [u8],
    ends: &'a HashMap<usize, usize>,
    breaks: HashSet<usize>,
    at: usize,
}

/// Whether `data` is made only of whole tokens: no comments, no stray delimiters, numbers spelled as ISO 32000-1 7.3.3
/// spells them, no operands left over at the end, and an inline image dictionary with nothing in it but its own keys.
/// `breaks` are the offsets of the separators put between content streams (7.8.2): a token, a string or an image may
/// not run across one, nor may two characters that a viewer reading the streams end to end would join into one token.
pub fn whole(data: &[u8], operations: &[ContentOperation], breaks: &[usize]) -> bool {
    let ends: HashMap<usize, usize> = operations
        .iter()
        .filter(|o| o.operator == "BI")
        .map(|o| (o.start, o.end))
        .collect();
    Lexer {
        data,
        ends: &ends,
        breaks: breaks.iter().copied().collect(),
        at: 0,
    }
    .run()
}

impl Lexer<'_> {
    fn run(&mut self) -> bool {
        let data = self.data;
        for &b in &self.breaks {
            if b > 0 && b + 1 < data.len() && is_regular(data[b - 1]) && is_regular(data[b + 1]) {
                return false;
            }
        }
        let mut pending = 0usize;
        loop {
            self.skip();
            if self.at >= data.len() {
                return pending == 0;
            }
            let start = self.at;
            match self.value(0) {
                Read::Bad => return false,
                Read::Value => {
                    pending += 1;
                    if pending > MAX_OPERANDS {
                        return false;
                    }
                }
                Read::Keyword => {
                    let word = self.word();
                    if !knows(&word) {
                        return false;
                    }
                    if word == "BI" {
                        let Some(&end) = self.ends.get(&start) else {
                            return false;
                        };
                        if pending > 0
                            || !self.dictionary()
                            || end < self.at + 1
                            || end > data.len()
                        {
                            return false;
                        }
                        if self.breaks.iter().any(|&b| b >= self.at && b < end) {
                            return false;
                        }
                        self.at = end;
                    }
                    pending = 0;
                }
            }
        }
    }

    fn skip(&mut self) {
        while self.at < self.data.len() && is_white(self.data[self.at]) {
            self.at += 1;
        }
    }

    fn word(&mut self) -> String {
        let start = self.at;
        while self.at < self.data.len() && is_regular(self.data[self.at]) {
            self.at += 1;
        }
        self.data[start..self.at]
            .iter()
            .map(|&b| b as char)
            .collect()
    }

    fn value(&mut self, depth: usize) -> Read {
        if depth > MAX_DEPTH {
            return Read::Bad;
        }
        let data = self.data;
        let c = data[self.at];
        match c {
            b'/' => {
                self.at += 1;
                while self.at < data.len() && is_regular(data[self.at]) {
                    self.at += 1;
                }
                return Read::Value;
            }
            b'(' => {
                return if self.literal() {
                    Read::Value
                } else {
                    Read::Bad
                };
            }
            b'<' if self.at + 1 < data.len() && data[self.at + 1] == b'<' => {
                return if self.container(depth, true) {
                    Read::Value
                } else {
                    Read::Bad
                };
            }
            b'<' => return if self.hex() { Read::Value } else { Read::Bad },
            b'[' => {
                return if self.container(depth, false) {
                    Read::Value
                } else {
                    Read::Bad
                };
            }
            _ => {}
        }
        if is_delimiter(c) {
            return Read::Bad;
        }
        let save = self.at;
        let word = self.word();
        if matches!(word.as_str(), "true" | "false" | "null") {
            return Read::Value;
        }
        if c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.') {
            return if number(&word) {
                Read::Value
            } else {
                Read::Bad
            };
        }
        self.at = save;
        Read::Keyword
    }

    fn literal(&mut self) -> bool {
        let mut depth = 0;
        while self.at < self.data.len() {
            if self.breaks.contains(&self.at) {
                return false;
            }
            match self.data[self.at] {
                b'\\' => self.at += 1,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        self.at += 1;
                        return true;
                    }
                }
                _ => {}
            }
            self.at += 1;
        }
        false
    }

    fn hex(&mut self) -> bool {
        self.at += 1;
        while self.at < self.data.len() {
            let c = self.data[self.at];
            if c == b'>' {
                self.at += 1;
                return true;
            }
            if self.breaks.contains(&self.at) || !(is_white(c) || c.is_ascii_hexdigit()) {
                return false;
            }
            self.at += 1;
        }
        false
    }

    // An array holds values; a dictionary holds a name and a value in turn.
    fn container(&mut self, depth: usize, dictionary: bool) -> bool {
        self.at += if dictionary { 2 } else { 1 };
        loop {
            self.skip();
            if self.at >= self.data.len() {
                return false;
            }
            if self.data[self.at] == if dictionary { b'>' } else { b']' } {
                if dictionary && !(self.at + 1 < self.data.len() && self.data[self.at + 1] == b'>')
                {
                    return false;
                }
                self.at += if dictionary { 2 } else { 1 };
                return true;
            }
            if dictionary {
                if self.data[self.at] != b'/' || self.value(depth + 1) != Read::Value {
                    return false;
                }
                self.skip();
                if self.at >= self.data.len() || self.value(depth + 1) != Read::Value {
                    return false;
                }
            } else if self.value(depth + 1) != Read::Value {
                return false;
            }
        }
    }

    // The keys of the image, once each under either spelling, up to ID and the single white space byte after it.
    fn dictionary(&mut self) -> bool {
        let mut seen: HashSet<&'static str> = HashSet::new();
        loop {
            self.skip();
            if self.at >= self.data.len() {
                return false;
            }
            if self.data[self.at] != b'/' {
                if self.word() != "ID" {
                    return false;
                }
                return self.at < self.data.len() && is_white(self.data[self.at]);
            }
            self.at += 1;
            let key = self.word();
            let Some(canonical) = image_key(&key) else {
                return false;
            };
            if !seen.insert(canonical) {
                return false;
            }
            self.skip();
            if self.at >= self.data.len() || self.value(0) != Read::Value {
                return false;
            }
        }
    }
}

// Digits with at most one point and one leading sign; no exponent, and an integer part that fits 32 bits (Annex C).
fn number(text: &str) -> bool {
    let t = text.as_bytes();
    let mut i = usize::from(!t.is_empty() && matches!(t[0], b'+' | b'-'));
    let (mut digits, mut points, mut whole) = (0usize, 0, 0usize);
    while i < t.len() {
        if t[i] == b'.' {
            points += 1;
            if points == 1 {
                i += 1;
                continue;
            }
        }
        if !t[i].is_ascii_digit() {
            return false;
        }
        digits += 1;
        if points == 0 {
            whole += 1;
        }
        i += 1;
    }
    if digits == 0 || whole > MAX_DIGITS {
        return false;
    }
    if whole < MAX_DIGITS {
        return true;
    }
    let integer: String = text
        .trim_start_matches(['+', '-'])
        .split('.')
        .next()
        .unwrap_or("")
        .to_string();
    integer.parse::<u64>().is_ok_and(|v| v <= i32::MAX as u64)
}

/// The number of colour components of an image's colour space; 0 when it is not known without the page's resources.
pub fn component_count(doc: &mut Document, space: &Object) -> i64 {
    components(doc, Some(space), &mut |_| None, 0)
}
