//! Trims fully embedded TrueType programs to the glyphs the document shows. A program is trimmed only when every font
//! that uses it is listed in page, form or pattern resources and nowhere else (the form's /DR, a field's /DA, anything
//! later editing could use), and every table that lists it was walked to the end. A program shared with a
//! subset-tagged font is left alone.

use std::collections::{HashMap, HashSet};

use lazy_pdf_filters::encode;
use lazy_pdf_fonts::{TrueTypeFont, code_of, mac_roman, standard, unicode_of_glyph_name, win_ansi};
use lazy_pdf_syntax::{Dict, Document, Object, Stream};

use crate::budget::Budget;
use crate::edit::{name, set_stream};
use crate::graph::objects;
use crate::locate::{Loc, each_located, each_ref, table_of};
use crate::streams::LEVEL;
use crate::truetrim;
use crate::walk::Walk;

struct Program {
    fonts: Vec<Dict>,
    blocked: bool,
    tagged: bool,
}

fn has_subset_tag(base: &str) -> bool {
    let b = base.as_bytes();
    b.len() > 6 && b[..6].iter().all(u8::is_ascii_uppercase) && b[6] == b'+'
}

/// Returns how many programs were trimmed, and whether some were left whole because their uses could not be traced.
pub fn run(doc: &mut Document, budget: &Budget) -> (usize, bool) {
    let mut partial = false;
    let (listed, outside) = listed_fonts(doc);
    let mut fonts: Vec<(Loc, Dict, Stream)> = Vec::new();
    let mut seen: HashSet<Loc> = HashSet::new();
    for (number, value) in objects(doc) {
        let mut found: Vec<(Loc, Dict)> = Vec::new();
        each_located(number, &value, &mut |d, loc| {
            if d.get("Subtype").is_some() {
                found.push((loc.clone(), d.clone()));
            }
        });
        for (loc, dict) in found {
            if !matches!(
                name(doc, &dict, "Subtype").as_deref(),
                Some("TrueType" | "Type0")
            ) || !seen.insert(loc.clone())
            {
                continue;
            }
            if let Some(program) = program_of(doc, &dict) {
                fonts.push((loc, dict, program));
            }
        }
    }
    if fonts.is_empty() {
        return (0, false);
    }
    let walk = Walk::run(doc, budget);
    let mut programs: Vec<(u32, Program)> = Vec::new();
    let mut index: HashMap<u32, usize> = HashMap::new();
    for (loc, font, stream) in &fonts {
        let at = *index.entry(stream.number).or_insert_with(|| {
            programs.push((
                stream.number,
                Program {
                    fonts: Vec::new(),
                    blocked: false,
                    tagged: false,
                },
            ));
            programs.len() - 1
        });
        let program = &mut programs[at].1;
        program.fonts.push(font.clone());
        if has_subset_tag(&name(doc, font, "BaseFont").unwrap_or_default()) {
            program.tagged = true;
        }
        let number = if loc.path.is_empty() { loc.number } else { 0 };
        let all_reached = listed
            .get(loc)
            .is_some_and(|owners| owners.iter().all(|o| walk.reached(o)));
        if !walk.complete || outside.contains(&number) || !all_reached {
            program.blocked = true;
        }
    }
    let mut codes: HashMap<Vec<u8>, &HashSet<i64>> = HashMap::new();
    for (dict, set) in &walk.codes {
        let mut key = Vec::new();
        dict.write_to(&mut key);
        codes.insert(key, set);
    }
    let mut trimmed = 0;
    for (number, program) in &programs {
        if program.tagged {
            continue;
        }
        if program.blocked {
            partial = true;
        } else if trim(doc, *number, program, &codes, budget) {
            trimmed += 1;
        }
    }
    (trimmed, partial)
}

// The font dictionaries named by a /Resources /Font dictionary with the resource dictionaries that hold it, and the
// numbers of objects referred to from anywhere else.
fn listed_fonts(doc: &mut Document) -> (HashMap<Loc, Vec<Loc>>, HashSet<u32>) {
    let all = objects(doc);
    let mut tables: HashMap<Loc, (Vec<Loc>, Dict)> = HashMap::new();
    let mut owners: Vec<(Loc, Dict)> = Vec::new();
    for (number, value) in &all {
        each_located(*number, value, &mut |d, loc| {
            if d.contains_key("Resources") || d.contains_key("DR") {
                owners.push((loc.clone(), d.clone()));
            }
        });
    }
    for (loc, dict) in owners {
        // A /DR is never reached by a page, so the fonts of its table are never trimmed.
        for key in ["Resources", "DR"] {
            let Some((rloc, resources)) = table_of(doc, &loc, &dict, key) else {
                continue;
            };
            let Some((table_loc, table)) = table_of(doc, &rloc, &resources, "Font") else {
                continue;
            };
            tables
                .entry(table_loc)
                .or_insert_with(|| (Vec::new(), table))
                .0
                .push(rloc);
        }
    }
    let mut listed: HashMap<Loc, Vec<Loc>> = HashMap::new();
    let mut outside: HashSet<u32> = HashSet::new();
    for (number, value) in &all {
        let mut refs: Vec<(Loc, u32)> = Vec::new();
        each_ref(*number, value, &mut |container, r| {
            refs.push((container.clone(), r.number))
        });
        for (container, target) in refs {
            match tables.get(&container) {
                Some((owners, _))
                    if matches!(doc.get(target).as_deref(), Some(Object::Dict(_))) =>
                {
                    listed
                        .entry(Loc::object(target))
                        .or_default()
                        .extend(owners.iter().cloned());
                }
                _ => {
                    outside.insert(target);
                }
            }
        }
    }
    for (table_loc, (owners, table)) in &tables {
        for (key, item) in table.live_entries() {
            if matches!(item, Object::Dict(_)) {
                listed
                    .entry(table_loc.key(&String::from_utf8_lossy(key.as_bytes())))
                    .or_default()
                    .extend(owners.iter().cloned());
            }
        }
    }
    (listed, outside)
}

fn program_of(doc: &mut Document, font: &Dict) -> Option<Stream> {
    let mut holder = font.clone();
    if name(doc, font, "Subtype").as_deref() == Some("Type0") {
        let descendants = doc
            .lookup(font, "DescendantFonts")
            .map(|v| v.into_shared())?;
        let first = descendants.as_array()?.first()?.clone();
        holder = match doc.resolve(&first).map(|v| v.into_shared()).as_deref() {
            Some(Object::Dict(d)) => d.clone(),
            _ => return None,
        };
        if name(doc, &holder, "Subtype").as_deref() != Some("CIDFontType2") {
            return None;
        }
    }
    let descriptor = doc.dict_of(&holder, "FontDescriptor")?;
    match doc
        .lookup(&descriptor, "FontFile2")
        .map(|v| v.into_shared())
        .as_deref()
    {
        Some(Object::Stream(s)) => Some(s.clone()),
        _ => None,
    }
}

fn trim(
    doc: &mut Document,
    number: u32,
    program: &Program,
    codes: &HashMap<Vec<u8>, &HashSet<i64>>,
    budget: &Budget,
) -> bool {
    let Some(shared) = doc.get(number) else {
        return false;
    };
    let Object::Stream(stream) = &*shared else {
        return false;
    };
    let Some(data) = budget.data(doc, stream) else {
        return false;
    };
    if data.len() < 12 || data.starts_with(b"ttc") {
        return false;
    }
    let Some(font) = TrueTypeFont::parse(&data, 0) else {
        return false;
    };
    if font.is_cff()
        || !font.has_table("glyf")
        || !font.subsetting_allowed()
        || !font.embedding_allowed()
    {
        return false;
    }
    let none = HashSet::new();
    let mut glyphs: HashSet<i64> = HashSet::new();
    for dict in &program.fonts {
        let mut key = Vec::new();
        dict.write_to(&mut key);
        let used = codes.get(&key).copied().unwrap_or(&none);
        if name(doc, dict, "Subtype").as_deref() == Some("Type0") {
            if !composite(doc, dict, used, &mut glyphs, budget) {
                return false;
            }
        } else {
            simple(doc, dict, &font, used, &mut glyphs);
        }
    }
    let Some(trimmed) = truetrim::trim(&data, &glyphs) else {
        return false;
    };
    if trimmed.len() as f64 > data.len() as f64 * 0.9 {
        return false;
    }
    let packed = encode::flate(&trimmed, LEVEL);
    if packed.len() >= doc.raw_data(stream).len() {
        return false;
    }
    let mut dict = Dict::new();
    for (k, v) in stream.dict.live_entries() {
        if !k.is("Filter") && !k.is("DecodeParms") && !k.is("Length1") {
            dict.add(k.clone(), v.clone());
        }
    }
    dict.insert("Filter", Object::name("FlateDecode"));
    dict.insert("Length1", Object::int(trimmed.len() as i64));
    set_stream(doc, number, dict, packed);
    true
}

fn composite(
    doc: &mut Document,
    font: &Dict,
    cids: &HashSet<i64>,
    glyphs: &mut HashSet<i64>,
    budget: &Budget,
) -> bool {
    let descendant = doc
        .lookup(font, "DescendantFonts")
        .map(|v| v.into_shared())
        .and_then(|d| d.as_array().and_then(|a| a.first().cloned()))
        .and_then(
            |first| match doc.resolve(&first).map(|v| v.into_shared()).as_deref() {
                Some(Object::Dict(d)) => Some(d.clone()),
                _ => None,
            },
        );
    // A map that is there but cannot be read leaves no way to say which glyphs the codes stand for.
    let map = match descendant.and_then(|d| {
        doc.lookup(&d, "CIDToGIDMap")
            .map(|v| v.into_shared())
            .and_then(|m| match &*m {
                Object::Stream(s) => Some(budget.data(doc, s)),
                _ => None,
            })
    }) {
        Some(None) => return false,
        Some(Some(map)) => Some(map),
        None => None,
    };
    for &cid in cids {
        match &map {
            None => {
                glyphs.insert(cid);
            }
            Some(map) => {
                if let Some(at) = usize::try_from(cid).ok().and_then(|c| c.checked_mul(2))
                    && at + 1 < map.len()
                {
                    glyphs.insert(i64::from(u16::from_be_bytes([map[at], map[at + 1]])));
                }
            }
        }
    }
    true
}

// Every glyph any reading of the encoding could pick for a code: more than needed, never fewer.
fn simple(
    doc: &mut Document,
    font: &Dict,
    tt: &TrueTypeFont,
    codes: &HashSet<i64>,
    glyphs: &mut HashSet<i64>,
) {
    let mut differences: HashMap<i64, String> = HashMap::new();
    if let Some(Object::Dict(encoding)) = doc
        .lookup(font, "Encoding")
        .map(|v| v.into_shared())
        .as_deref()
        && let Some(list) = doc.lookup(encoding, "Differences").map(|v| v.into_shared())
        && let Some(items) = list.as_array()
    {
        let mut at = 0i64;
        for item in items.iter().take(4096) {
            match doc.resolve(item).map(|v| v.into_shared()).as_deref() {
                Some(Object::Number(n)) => at = n.value() as i64,
                Some(Object::Name(n)) => {
                    differences.insert(at, n.text());
                    at = at.saturating_add(1);
                }
                _ => {}
            }
        }
    }
    let tables = [win_ansi(), mac_roman(), standard()];
    for &code in codes {
        let mut names: Vec<String> = Vec::new();
        if let Some(named) = differences.get(&code) {
            names.push(named.clone());
        }
        for table in tables {
            if (0..256).contains(&code)
                && let Some(glyph_name) = table[code as usize]
            {
                names.push(glyph_name.to_string());
            }
        }
        let mut found = vec![
            tt.glyph_for_cmap(3, 0, code),
            tt.glyph_for_cmap(3, 0, 0xF000 + code),
            tt.glyph_for_cmap(3, 0, 0xF100 + code),
            tt.glyph_for_cmap(3, 0, 0xF200 + code),
            tt.glyph_for_cmap(1, 0, code),
            tt.glyph_for_code_point(code),
        ];
        for glyph_name in &names {
            found.push(tt.glyph_for_name(glyph_name));
            let mac = code_of(mac_roman(), glyph_name);
            if mac >= 0 {
                found.push(tt.glyph_for_cmap(1, 0, mac));
            }
            if let Some(text) = unicode_of_glyph_name(glyph_name)
                && let Some(c) = text.chars().next()
            {
                found.push(tt.glyph_for_code_point(c as i64));
            }
        }
        glyphs.extend(found.into_iter().filter(|g| *g > 0));
    }
}
