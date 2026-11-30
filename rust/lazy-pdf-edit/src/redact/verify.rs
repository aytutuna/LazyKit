//! Opens the output again and looks for what should be gone: text extracted from inside any mark (apart from the overlay
//! texts drawn there), and the removed strings, in every object and every decoded stream, in Latin-1, UTF-8 and UTF-16.
//! The glyphs of page content are checked by the first test only, since they are coded by the font and the same words
//! may be shown elsewhere. The problems say where, not what.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lazy_pdf_fonts::{StandardFilters, parse_content};
use lazy_pdf_syntax::{Dict, Document, Object, ReadError, Security, SecurityOpener};
use lazy_pdf_text::{TextPage, TextPageOptions};

use super::geometry::{self, MarkArea};
use super::metadata::{OBJECT_DEPTH, is_free_text, name_text};
use super::reach;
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
}

pub fn verify(
    output: &[u8],
    security: Option<Arc<dyn Security>>,
    marked: &[Marked],
    removed: &HashSet<String>,
    overlay: &[String],
) -> Verification {
    let mut v = Verification::default();
    let opener = security.map(|s| Box::new(Same(s)) as Box<dyn SecurityOpener>);
    let Ok(mut doc) = Document::open_with(output.to_vec(), Box::new(StandardFilters), opener)
    else {
        v.problems.push("The output does not open.".into());
        return v;
    };
    let shown: Vec<String> = overlay
        .iter()
        .map(|t| t.split_whitespace().collect::<String>())
        .filter(|t| !t.is_empty())
        .collect();
    let tree = reach::skeleton(&mut doc);
    let pages = doc.pages();
    for m in marked {
        let Some(page) = pages.get(m.page) else {
            continue;
        };
        let options = TextPageOptions {
            include_artifacts: true,
            remove_duplicates: false,
            include_annotations: true,
        };
        let text = TextPage::create(&mut doc, page, &options);
        let mut inside = String::new();
        for c in &text.chars {
            let corners = geometry::quad_corners(&c.quad);
            if m.areas.iter().any(|a| geometry::glyph_meets(&corners, a)) {
                inside.extend(c.text.chars().filter(|x| !x.is_whitespace()));
            }
        }
        let mut sorted = shown.clone();
        sorted.sort_by_key(|t| std::cmp::Reverse(t.len()));
        for t in &sorted {
            inside = inside.replace(t.as_str(), "");
        }
        if !inside.is_empty() {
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
        let where_ = format!("object {n}");
        let dict_object;
        let object = match &*value {
            Object::Stream(s) => {
                dict_object = Object::Dict(s.dict.clone());
                &dict_object
            }
            other => other,
        };
        let mut found = holds(object, &needles, 0);
        let mut unread = false;
        if !found && let Object::Stream(stream) = &*value {
            let subtype = match stream.dict.get("Subtype") {
                Some(Object::Name(nm)) => nm.text(),
                _ => String::new(),
            };
            let attached = files.contains(&n)
                || matches!(stream.dict.get("Type"), Some(Object::Name(t)) if t.is("EmbeddedFile"));
            if !programs.contains(&n) && subtype != "Image" {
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
                    operands_hold(&data, &needles, &mut unread)
                } else if attached {
                    attached_holds(&data, &needles, &mut unread)
                } else {
                    needles.find(&data) || packet_holds(&data, &needles)
                };
            }
        }
        if found {
            v.problems
                .push(format!("Removed text is still in {where_}."));
        } else if unread {
            v.unchecked.push(format!(
                "{where_} could not be opened, so it was not checked."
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

// Text is searched as it is. A container the byte search cannot see into, and a file that is not plain text, is not
// known to be clean, whatever its size.
fn attached_holds(data: &[u8], needles: &Needles, unread: &mut bool) -> bool {
    if needles.find(data) {
        return true;
    }
    let plain = data
        .iter()
        .all(|&b| !(b < 9 || matches!(b, 11) || (14..32).contains(&b) || b == 127));
    if !plain {
        *unread = true;
    }
    false
}
