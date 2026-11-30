//! Opens the output again and looks for what should be gone: text extracted from inside any mark (apart from the overlay
//! texts drawn there), and the removed strings, in every object and every decoded stream, in Latin-1, UTF-8 and UTF-16.
//! The glyphs of page content are checked by the first test only, since they are coded by the font and the same words
//! may be shown elsewhere. The problems say where, not what.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lazy_pdf_fonts::{
    ContentContext, ContentInterpreter, ContentVisitor, GlyphInfo, StandardFilters, parse_content,
};
use lazy_pdf_syntax::{Dict, Document, Object, ReadError, Security, SecurityOpener};
use lazy_pdf_text::{TextPage, TextPageOptions};

use super::archive;
use super::geometry::MarkArea;
use super::metadata::{OBJECT_DEPTH, is_free_text, name_text};
use super::reach;
use super::scan;
use super::walk::Walker;

const MAX_VERIFIED_STRINGS: usize = 50_000;
const MAX_STREAM: usize = 256 << 20;

#[derive(Debug, Default)]
pub struct Verification {
    /// Removed text that is still in the file, or a page that could not be followed.
    pub problems: Vec<String>,
    /// Places that could not be read, so that nothing is known of what they hold.
    pub unchecked: Vec<String>,
}

pub struct Same(pub Arc<dyn Security>);

impl SecurityOpener for Same {
    fn open(&self, _: &Dict, _: &[u8]) -> Result<Option<Arc<dyn Security>>, ReadError> {
        Ok(Some(self.0.clone()))
    }
}

/// One marked page and the areas on it.
pub struct Marked {
    pub page: usize,
    pub areas: Vec<MarkArea>,
    /// The overlay text lines drawn on the page, one for each quad they went on.
    pub drawn: Vec<String>,
}

pub fn verify(
    output: &[u8],
    security: Option<Arc<dyn Security>>,
    marked: &[Marked],
    removed: &HashSet<String>,
) -> Verification {
    let mut v = Verification::default();
    let opener = security.map(|s| Box::new(Same(s)) as Box<dyn SecurityOpener>);
    let Ok(mut doc) = Document::open_with(output.to_vec(), Box::new(StandardFilters), opener)
    else {
        v.problems.push("The output does not open.".into());
        return v;
    };
    let tree = reach::skeleton(&mut doc);
    let pages = doc.pages();
    for m in marked {
        let Some(page) = pages.get(m.page) else {
            continue;
        };
        let mut seen = InsideMarks {
            areas: &m.areas,
            chars: HashMap::new(),
        };
        let truncated = {
            let mut interpreter = ContentInterpreter::new(&mut doc, &mut seen);
            interpreter.run_page(page);
            interpreter.is_truncated()
        };
        // What the cover drew is what may be inside, exactly as many times as it was drawn and in no order: the
        // characters in the marks must be a part of those of the overlay lines.
        let mut allowed: HashMap<char, i64> = HashMap::new();
        for line in &m.drawn {
            for ch in line.chars().filter(|c| !c.is_whitespace()) {
                *allowed.entry(ch).or_insert(0) += 1;
            }
        }
        let leftover = seen
            .chars
            .iter()
            .any(|(ch, n)| *n > allowed.get(ch).copied().unwrap_or(0));
        if leftover || truncated {
            v.problems.push(format!(
                "Text is still inside a mark on page {}.",
                m.page + 1
            ));
        }
        let dict = page.dict(&mut doc);
        let mut walker = Walker::new(&mut doc, &tree);
        if !walker.page(&dict, None) || !walker.annotations(&dict) {
            v.problems.push(format!(
                "Page {} could not be followed to its end, so it was not fully checked.",
                m.page + 1
            ));
        }
    }
    if removed.len() > MAX_VERIFIED_STRINGS {
        v.problems
            .push("Not every removed string could be checked.".into());
    }
    let strings: Vec<&String> = removed.iter().take(MAX_VERIFIED_STRINGS).collect();
    look_for_strings(&mut doc, &strings, &mut v);
    v
}

/// Looks up every position of the data by its first two bytes, so that many strings cost no more than a few.
struct Needles {
    by_start: HashMap<[u8; 2], Vec<Vec<u8>>>,
}

impl Needles {
    fn new(strings: &[&String]) -> Needles {
        let mut by_start: HashMap<[u8; 2], Vec<Vec<u8>>> = HashMap::new();
        for s in strings {
            let mut forms: Vec<Vec<u8>> = Vec::new();
            if s.chars().all(|c| (c as u32) < 256) {
                forms.push(s.chars().map(|c| c as u8).collect());
            }
            forms.push(s.as_bytes().to_vec());
            forms.push(s.encode_utf16().flat_map(u16::to_be_bytes).collect());
            forms.push(s.encode_utf16().flat_map(u16::to_le_bytes).collect());
            for f in forms {
                if f.len() < 2 {
                    continue;
                }
                let list = by_start.entry([f[0], f[1]]).or_default();
                if !list.contains(&f) {
                    list.push(f);
                }
            }
        }
        Needles { by_start }
    }

    fn is_empty(&self) -> bool {
        self.by_start.is_empty()
    }

    fn find(&self, data: &[u8]) -> bool {
        if self.is_empty() {
            return false;
        }
        for i in 0..data.len().saturating_sub(1) {
            if let Some(list) = self.by_start.get(&[data[i], data[i + 1]])
                && list.iter().any(|n| data[i..].starts_with(n))
            {
                return true;
            }
        }
        false
    }
}

// The keys of a font hold programs and a character set that are exempt; the same keys anywhere else are data like any other.
fn is_font(d: &Dict) -> bool {
    let name = |key: &str| match d.get(key) {
        Some(Object::Name(n)) => n.text(),
        _ => String::new(),
    };
    matches!(name("Type").as_str(), "Font" | "FontDescriptor")
        || matches!(
            name("Subtype").as_str(),
            "Type1" | "MMType1" | "TrueType" | "Type3" | "Type0" | "CIDFontType0" | "CIDFontType2"
        )
}

fn holds(value: &Object, needles: &Needles, depth: usize) -> bool {
    if depth > OBJECT_DEPTH {
        return false;
    }
    match value {
        Object::String(s) => {
            if needles.find(&s.bytes) {
                return true;
            }
            let text = lazy_pdf_annots::pdf_text::decode(&s.bytes);
            let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
            needles.find(&utf16) || needles.find(text.as_bytes())
        }
        Object::Name(n) => spelled(&n.text(), n.as_bytes(), needles),
        Object::Array(a) => a.iter().any(|i| holds(i, needles, depth + 1)),
        Object::Dict(d) => dict_holds(d, needles, depth),
        _ => false,
    }
}

fn dict_holds(d: &Dict, needles: &Needles, depth: usize) -> bool {
    let font = is_font(d);
    d.entries().iter().any(|(k, v)| {
        let key = k.text();
        if key == "CharSet" && font {
            return false;
        }
        if matches!(v, Object::Name(_)) && matches!(key.as_str(), "BaseFont" | "FontName") {
            return spelled(&key, k.as_bytes(), needles);
        }
        spelled(&key, k.as_bytes(), needles) || holds(v, needles, depth + 1)
    })
}

// Names that hold words, such as the keys of the old-style destinations, as opposed to the names the format defines.
fn spelled(text: &str, bytes: &[u8], needles: &Needles) -> bool {
    is_free_text(text) && needles.find(name_text(bytes).as_bytes())
}

fn look_for_strings(doc: &mut Document, strings: &[&String], v: &mut Verification) {
    let needles = Needles::new(strings);
    if needles.is_empty() {
        return;
    }
    search(doc, &needles, 0, v);
}

const MAX_NESTED: usize = 2;
const MAX_REVISIONS: usize = 8;

// Formats that are packed and not opened here, whatever stream holds them.
const UNOPENED: [&[u8]; 9] = [
    b"BZh",
    b"\xFD7zXZ\0",
    b"7z\xBC\xAF",
    b"Rar!",
    b"\x28\xB5\x2F\xFD",
    b"\x04\x22\x4D\x18",
    b"\x1F\x9D",
    b"LZIP",
    b"MSCF",
];

/// Whether the data is something `attached_holds` opens or knows it cannot, wherever it is held.
fn is_container(data: &[u8]) -> bool {
    archive::has_zip_signature(data)
        || data.starts_with(&[0x1F, 0x8B])
        || UNOPENED.iter().any(|m| data.starts_with(m))
        || data[..data.len().min(1024)]
            .windows(5)
            .any(|w| w == b"%PDF-")
}

fn search(doc: &mut Document, needles: &Needles, nested: usize, v: &mut Verification) {
    let pages = doc.pages();
    let mut content: HashSet<u32> = HashSet::new();
    for page in pages.iter() {
        let dict = page.dict(doc);
        if let Some(c) = dict
            .get("Contents")
            .and_then(|c| doc.resolve(c))
            .map(|c| c.into_shared())
        {
            let items = c
                .as_array()
                .map(<[Object]>::to_vec)
                .unwrap_or_else(|| vec![dict.get("Contents").cloned().unwrap_or(Object::Null)]);
            for item in items {
                if let Object::Ref(r) = item {
                    content.insert(r.number);
                }
            }
        }
    }
    // A page of an attached file is read as a viewer would, with its own fonts.
    if nested > 0 {
        for page in pages.iter() {
            let text = TextPage::create(doc, page, &TextPageOptions::default());
            if text.is_truncated {
                v.unchecked.push(format!(
                    "page {} could not be read, so it was not checked.",
                    page.index + 1
                ));
            }
            if needles.find(text.text().as_bytes()) {
                v.problems
                    .push(format!("Removed text is still in page {}.", page.index + 1));
            }
        }
    }
    // Font programs and their code maps stay by design; a few letters of text turn up by chance in their binary data
    // and boilerplate. Attached files are named by /EF whether or not their stream says what it is.
    let mut programs: HashSet<u32> = HashSet::new();
    let mut files: HashSet<u32> = HashSet::new();
    let numbers = doc.object_numbers();
    for &n in &numbers {
        if let Some(value) = doc.get(n) {
            let d = match &*value {
                Object::Stream(s) => Some(&s.dict),
                other => other.as_dict(),
            };
            if let Some(d) = d {
                if is_font(d) {
                    for key in ["FontFile", "FontFile2", "FontFile3", "ToUnicode"] {
                        if let Some(Object::Ref(r)) = d.get(key) {
                            programs.insert(r.number);
                        }
                    }
                }
                if let Some(ef) = d
                    .get("EF")
                    .and_then(|e| doc.resolve(e))
                    .map(|e| e.into_shared())
                    && let Some(held) = ef.as_dict()
                {
                    for (_, f) in held.entries() {
                        if let Object::Ref(r) = f {
                            files.insert(r.number);
                        }
                    }
                }
            }
        }
    }
    for &n in &numbers {
        let Some(value) = doc.get(n) else {
            continue;
        };
        let in_attachment = files.contains(&n)
            || matches!(&*value, Object::Stream(s) if matches!(s.dict.get("Type"), Some(Object::Name(t)) if t.is("EmbeddedFile")));
        let place = if in_attachment {
            format!("an attached file (object {n})")
        } else if nested == 0 {
            format!("object {n}")
        } else {
            format!("object {n} of an attached file")
        };
        let dict_object;
        let object = match &*value {
            Object::Stream(s) => {
                dict_object = Object::Dict(s.dict.clone());
                &dict_object
            }
            other => other,
        };
        let mut found = holds(object, needles, 0);
        let mut unread = false;
        if !found && let Object::Stream(stream) = &*value {
            let subtype = match stream.dict.get("Subtype") {
                Some(Object::Name(nm)) => nm.text(),
                _ => String::new(),
            };
            let attached = files.contains(&n)
                || matches!(stream.dict.get("Type"), Some(Object::Name(t)) if t.is("EmbeddedFile"));
            let binary = stream.dict.contains_key("N") || stream.dict.contains_key("Length1");
            if !programs.contains(&n) && subtype != "Image" && !binary {
                let is_content = content.contains(&n)
                    || subtype == "Form"
                    || stream.dict.contains_key("PatternType");
                let data = match doc.stream_data_limited(stream, MAX_STREAM, false) {
                    Ok(d) => d,
                    Err(_) => {
                        unread = true;
                        doc.raw_data(stream)
                    }
                };
                found = if is_content {
                    operands_hold(&data, needles, &mut unread)
                } else if attached || is_container(&data) {
                    attached_holds(&data, needles, nested, &mut unread)
                } else {
                    needles.find(&data) || packet_holds(&data, needles)
                };
            }
        }
        if found {
            v.problems
                .push(format!("Removed text is still in {place}."));
        } else if unread {
            v.unchecked.push(format!(
                "{place} could not be opened, so it was not checked."
            ));
        }
    }
}

fn packet_holds(data: &[u8], needles: &Needles) -> bool {
    let text = String::from_utf8_lossy(data);
    if !text.contains("<x:xmpmeta") && !text.contains("<rdf:RDF") {
        return false;
    }
    needles.find(super::metadata::packet_text(&text).as_bytes())
}

// What a content stream says besides the text it shows (marked content properties, the names of a description). The
// text shown by a page is checked on the page.
fn operands_hold(data: &[u8], needles: &Needles, _unread: &mut bool) -> bool {
    for op in parse_content(data) {
        if matches!(op.operator.as_str(), "Tj" | "TJ" | "'" | "\"") {
            continue;
        }
        if op.operands.iter().any(|o| holds(o, needles, 0)) {
            return true;
        }
    }
    false
}

// Text a reader sees as it is: no byte that a text file does not hold. Compressed and encrypted data has such bytes in
// the first few dozen.
fn is_plain(data: &[u8]) -> bool {
    data.iter()
        .all(|&b| !(b < 9 || b == 11 || (14..32).contains(&b) || b == 127))
}

// An attachment can wrap the original in a container the byte search cannot see into. It counts as checked only when
// everything in it is read: text is searched as it is, a zip or gzip file is read whole and strictly, wherever the zip
// starts, and a PDF is read in every revision. Compressed data, a format not opened here and a file that is not plain
// text are not known to be clean, whatever their size, and nor is a container deeper than is followed.
fn attached_holds(data: &[u8], needles: &Needles, nested: usize, unread: &mut bool) -> bool {
    if needles.find(data) {
        return true;
    }
    let zip = archive::has_zip_signature(data);
    let gzip = data.starts_with(&[0x1F, 0x8B]);
    let pdf = !zip
        && data[..data.len().min(1024)]
            .windows(5)
            .any(|w| w == b"%PDF-");
    if nested >= MAX_NESTED {
        *unread |= !is_plain(data);
        return false;
    }
    if zip || gzip {
        let entries = if zip {
            archive::unzip(data, MAX_STREAM)
        } else {
            archive::gunzip(data, MAX_STREAM).map(|joined| vec![joined])
        };
        let Some(entries) = entries else {
            *unread = true;
            return false;
        };
        return entries
            .iter()
            .any(|e| attached_holds(e, needles, nested + 1, unread));
    }
    if pdf {
        return revisions_hold(data, needles, nested, unread);
    }
    *unread |= !is_plain(data);
    false
}

// The newest revision of a PDF is what a reader opens; the ones before it are in the same bytes, and a file cut after
// an earlier end-of-file marker is a PDF that shows what the later ones took out. Each is read, and one that does not
// read counts as unread.
fn revisions_hold(data: &[u8], needles: &Needles, nested: usize, unread: &mut bool) -> bool {
    let mut ends: Vec<usize> = Vec::new();
    let mut from = 0;
    while let Some(at) = data[from..].windows(5).position(|w| w == b"%%EOF") {
        let mut end = from + at + 5;
        from = end;
        while end < data.len() && matches!(data[end], 10 | 13) {
            end += 1;
        }
        if end < data.len() {
            ends.push(end);
        }
    }
    if ends.len() > MAX_REVISIONS {
        *unread = true;
        ends.truncate(MAX_REVISIONS);
    }
    let mut parts: Vec<&[u8]> = ends.iter().map(|&e| &data[..e]).collect();
    parts.push(data);
    for part in parts {
        match Document::open(part.to_vec(), Box::new(StandardFilters)) {
            Ok(mut inner) => {
                let mut found = Verification::default();
                search(&mut inner, needles, nested + 1, &mut found);
                if !found.problems.is_empty() {
                    return true;
                }
                if !found.unchecked.is_empty() {
                    *unread = true;
                }
            }
            Err(_) => *unread = true,
        }
    }
    false
}

// The characters of every glyph on a page that is under a mark by the rule the removal uses (its ink, or its box).
struct InsideMarks<'a> {
    areas: &'a [MarkArea],
    chars: HashMap<char, i64>,
}

impl ContentVisitor for InsideMarks<'_> {
    fn show_glyph(&mut self, context: &ContentContext, glyph: &GlyphInfo) {
        // A glyph whose ink cannot be placed counts as under the mark.
        if !scan::glyph_hit(glyph, self.areas, scan::stroke_reach(&context.state)).unwrap_or(true) {
            return;
        }
        let text = glyph.character.unicode.clone().unwrap_or_default();
        let mut any = false;
        for ch in text.chars().filter(|c| !c.is_whitespace()) {
            *self.chars.entry(ch).or_insert(0) += 1;
            any = true;
        }
        // A glyph that gives no text is still in the mark.
        if !any && !text.chars().any(char::is_whitespace) {
            *self.chars.entry('\u{FFFD}').or_insert(0) += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 12 Tf 100 700 Td ({text}) Tj ET");
        format!(
            "%PDF-1.4\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>\nendobj\n3 0 obj\n<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>\nendobj\n4 0 obj\n<</Length {}>>\nstream\n{content}\nendstream\nendobj\n5 0 obj\n<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>\nendobj\ntrailer\n<</Size 6 /Root 1 0 R>>\n",
            content.len()
        )
        .into_bytes()
    }

    fn problems(text: &str, drawn: &[&str]) -> usize {
        let area = MarkArea::new(&[(90.0, 690.0), (300.0, 690.0), (300.0, 720.0), (90.0, 720.0)]);
        let marked = [Marked {
            page: 0,
            areas: vec![area],
            drawn: drawn.iter().map(|s| s.to_string()).collect(),
        }];
        verify(&page(text), None, &marked, &HashSet::new())
            .problems
            .len()
    }

    #[test]
    fn only_the_overlay_that_was_drawn_may_be_inside_a_mark() {
        assert_eq!(problems("AB", &["AB"]), 0);
        // The same characters in another order are what the overlay reads as in a line of mixed directions.
        assert_eq!(problems("BA", &["AB"]), 0);
        assert_eq!(problems("ABAB", &["AB", "AB"]), 0);
        assert_eq!(problems("AB", &[]), 1);
    }

    #[test]
    fn the_overlay_does_not_excuse_a_leftover_made_of_its_characters() {
        // AB was drawn once; BA is left over from the page.
        assert_eq!(problems("ABBA", &["AB"]), 1);
        assert_eq!(problems("ABAB", &["AB"]), 1);
    }
}
