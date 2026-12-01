// The corpus golden of the reference engine (testdata/pdf/optimize/corpus): small files, each run through the three
// presets, and what the reference read back from the result. Deflate output differs between implementations, so what is
// compared is the decoded data of every picture, form and font program, the sizes and the structure, and not the bytes
// of the file. Pictures are shrunk by the same averaging, so their decoded samples match exactly.

mod common;

use std::collections::BTreeMap;

use common::{golden, golden_bytes, open};
use lazy_pdf_optimize::{JpegCodec, Options, Preset, optimize};
use lazy_pdf_syntax::{Dict, Document, Object, Stream};
use sha2::{Digest, Sha256};

const CASES: [&str; 14] = [
    "images",
    "font-simple",
    "font-unused",
    "font-composite",
    "font-form-dr",
    "streams",
    "resources",
    "duplicates",
    "strip",
    "inherited",
    "dr-shared",
    "appearance-bare",
    "type3",
    "multipage",
];

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn spell(doc: &mut Document, value: Option<&Object>) -> String {
    let Some(value) = value.and_then(|v| doc.resolve(v)).map(|v| v.into_shared()) else {
        return "-".into();
    };
    match &*value {
        Object::Name(n) => n.text(),
        Object::Array(items) => {
            let parts: Vec<String> = items.iter().map(|i| spell(doc, Some(i))).collect();
            format!("[{}]", parts.join(" "))
        }
        Object::Number(n) => format!("{}", n.value()),
        _ => "?".into(),
    }
}

fn image_facts(doc: &mut Document, stream: &Stream) -> String {
    let data = match doc.stream_data(stream) {
        Ok(d) => sha(&d),
        Err(_) => "unreadable".into(),
    };
    let d = &stream.dict;
    let colour = spell(doc, d.get("ColorSpace"));
    let colour = colour.split(' ').next().unwrap().to_string();
    format!(
        "{}x{} bpc{} {} {} {}",
        doc.integer_of(d, "Width").unwrap_or(0),
        doc.integer_of(d, "Height").unwrap_or(0),
        doc.integer_of(d, "BitsPerComponent").unwrap_or(0),
        colour,
        spell(doc, d.get("Filter")),
        data
    )
}

fn sorted(table: Option<Dict>) -> Vec<(String, Object)> {
    let mut list: Vec<(String, Object)> = table
        .map(|t| {
            t.live_entries()
                .map(|(k, v)| (k.text(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list
}

fn resolve_stream(doc: &mut Document, value: &Object) -> Option<Stream> {
    match doc.resolve(value).map(|v| v.into_shared()).as_deref() {
        Some(Object::Stream(s)) => Some(s.clone()),
        _ => None,
    }
}

fn names_of(doc: &mut Document, resources: Option<&Dict>, category: &str) -> String {
    let mut list: Vec<String> = resources
        .and_then(|r| doc.dict_of(r, category))
        .map(|t| t.live_entries().map(|(k, _)| k.text()).collect())
        .unwrap_or_default();
    list.sort();
    list.join(",")
}

// The decoded content streams of a page, each followed by a newline.
fn contents(doc: &mut Document, page_dict: &Dict) -> Vec<u8> {
    let mut all = Vec::new();
    let Some(value) = doc.lookup(page_dict, "Contents").map(|v| v.into_shared()) else {
        return all;
    };
    let items: Vec<Object> = match &*value {
        Object::Array(list) => list.clone(),
        other => vec![other.clone()],
    };
    for item in &items {
        if let Some(part) = resolve_stream(doc, item) {
            all.extend(doc.stream_data(&part).unwrap_or_default());
            all.push(b'\n');
        }
    }
    all
}

fn facts(bytes: Vec<u8>) -> Vec<String> {
    let mut doc = open(bytes);
    let mut lines = Vec::new();
    let pages = doc.pages();
    lines.push(format!("pages {}", pages.len()));
    for (index, page) in pages.iter().enumerate() {
        let at = format!("p{index} ");
        let page_dict = page.dict(&mut doc);
        let resources = page.resources(&mut doc);
        let data = contents(&mut doc, &page_dict);
        lines.push(format!("{at}contents {}", sha(&data)));
        for category in [
            "Font",
            "XObject",
            "ExtGState",
            "ColorSpace",
            "Pattern",
            "Shading",
            "Properties",
        ] {
            let names = names_of(&mut doc, resources.as_ref(), category);
            if !names.is_empty() {
                lines.push(format!("{at}res {category} {names}"));
            }
        }
        let xobjects = resources.as_ref().and_then(|r| doc.dict_of(r, "XObject"));
        for (name, value) in sorted(xobjects) {
            let Some(stream) = resolve_stream(&mut doc, &value) else {
                continue;
            };
            if common::name(&mut doc, &stream.dict, "Subtype").as_deref() == Some("Image") {
                let line = image_facts(&mut doc, &stream);
                lines.push(format!("{at}image {name} {line}"));
                if let Some(mask) = stream
                    .dict
                    .get("SMask")
                    .and_then(|m| resolve_stream(&mut doc, m))
                {
                    let line = image_facts(&mut doc, &mask);
                    lines.push(format!("{at}mask {name} {line}"));
                }
            } else {
                let data = doc.stream_data(&stream).unwrap_or_default();
                lines.push(format!("{at}form {name} {}", sha(&data)));
                let inner = doc
                    .dict_of(&stream.dict, "Resources")
                    .and_then(|r| doc.dict_of(&r, "XObject"));
                for (inner_name, inner_value) in sorted(inner) {
                    if let Some(image) = resolve_stream(&mut doc, &inner_value) {
                        let line = image_facts(&mut doc, &image);
                        lines.push(format!("{at}formimage {inner_name} {line}"));
                    }
                }
            }
        }
        let fonts = resources.as_ref().and_then(|r| doc.dict_of(r, "Font"));
        for (name, value) in sorted(fonts) {
            let Some(font) = doc.resolve(&value).map(|v| v.into_shared()) else {
                continue;
            };
            let Object::Dict(font) = &*font else {
                continue;
            };
            let subtype = common::name(&mut doc, font, "Subtype");
            let holder = if subtype.as_deref() == Some("Type0") {
                let first = doc
                    .lookup(font, "DescendantFonts")
                    .and_then(|d| d.as_array().and_then(|a| a.first().cloned()));
                first
                    .and_then(
                        |f| match doc.resolve(&f).map(|v| v.into_shared()).as_deref() {
                            Some(Object::Dict(d)) => Some(d.clone()),
                            _ => None,
                        },
                    )
                    .unwrap_or_default()
            } else {
                font.clone()
            };
            let descriptor = doc.dict_of(&holder, "FontDescriptor");
            let program = descriptor
                .and_then(|d| d.get("FontFile2").cloned())
                .and_then(|p| resolve_stream(&mut doc, &p));
            let mut detail = String::new();
            if let Some(program) = program {
                let bytes = doc.stream_data(&program).unwrap_or_default();
                let length1 = doc.integer_of(&program.dict, "Length1").unwrap_or(0);
                detail = format!(" program {} {} length1 {length1}", bytes.len(), sha(&bytes));
            }
            if subtype.as_deref() == Some("Type3") {
                let own = doc.dict_of(font, "Resources");
                let xobjects = own.and_then(|r| doc.dict_of(&r, "XObject"));
                let listed: Vec<String> = sorted(xobjects).into_iter().map(|e| e.0).collect();
                detail = format!(" type3 {}", listed.join(","));
            }
            let base = common::name(&mut doc, font, "BaseFont").unwrap_or_default();
            lines.push(format!("{at}font {name} {base}{detail}"));
        }
        let private = |d: &Dict, prefix: &str| {
            d.live_entries()
                .filter(|(k, _)| k.as_bytes().starts_with(prefix.as_bytes()))
                .count()
        };
        lines.push(format!(
            "{at}page Thumb={} PieceInfo={} Private={}",
            title(page_dict.contains_key("Thumb")),
            title(page_dict.contains_key("PieceInfo")),
            private(&page_dict, "ACME_")
        ));
        if let Some(Object::Array(items)) = doc
            .lookup(&page_dict, "Annots")
            .map(|v| v.into_shared())
            .as_deref()
        {
            for item in items {
                let Some(Object::Dict(a)) = doc
                    .resolve(item)
                    .map(|v| v.into_shared())
                    .as_deref()
                    .cloned()
                else {
                    continue;
                };
                let normal = doc
                    .dict_of(&a, "AP")
                    .and_then(|ap| ap.get("N").cloned())
                    .and_then(|n| resolve_stream(&mut doc, &n));
                let appearance = match normal {
                    Some(form) => {
                        let resources = doc.dict_of(&form.dict, "Resources");
                        format!(
                            "{} Font={}",
                            spell(&mut doc, form.dict.get("Filter")),
                            names_of(&mut doc, resources.as_ref(), "Font")
                        )
                    }
                    None => "-".into(),
                };
                lines.push(format!("{at}annot {appearance}"));
            }
        }
    }
    let catalog = doc
        .catalog()
        .and_then(|c| c.as_dict().cloned())
        .unwrap_or_default();
    let count = |prefix: &str| {
        catalog
            .live_entries()
            .filter(|(k, _)| k.as_bytes().starts_with(prefix.as_bytes()))
            .count()
    };
    lines.push(format!(
        "catalog PieceInfo={} Private={} LastModified={}",
        title(catalog.contains_key("PieceInfo")),
        count("Co_"),
        title(catalog.contains_key("LastModified"))
    ));
    if let Some(form) = doc.dict_of(&catalog, "AcroForm") {
        let dr = doc.dict_of(&form, "DR");
        lines.push(format!(
            "dr Font={}",
            names_of(&mut doc, dr.as_ref(), "Font")
        ));
    }
    let mut streams = 0;
    for number in doc.object_numbers() {
        if let Some(Object::Stream(s)) = doc.get(number).as_deref()
            && !matches!(
                common::name(&mut doc, &s.dict, "Type").as_deref(),
                Some("XRef" | "ObjStm")
            )
            && !s.dict.contains_key("Width")
        {
            streams += 1;
        }
    }
    lines.push(format!("objects {streams}"));
    lines
}

fn title(flag: bool) -> &'static str {
    if flag { "True" } else { "False" }
}

fn expected() -> BTreeMap<String, Vec<String>> {
    let mut blocks = BTreeMap::new();
    let mut current = String::new();
    for line in golden("optimize/optimize-corpus-output.txt").lines() {
        if let Some(command) = line.strip_prefix("> ") {
            current = command.to_string();
            blocks.insert(current.clone(), Vec::new());
        } else if let Some(output) = line.strip_prefix("< ") {
            blocks.get_mut(&current).unwrap().push(output.to_string());
        }
    }
    blocks
}

#[test]
fn the_corpus_matches() {
    let blocks = expected();
    assert_eq!(blocks.len(), CASES.len() * 3);
    let mut failures = Vec::new();
    for case in CASES {
        let file = golden_bytes(&format!("optimize/corpus/{case}.pdf"));
        for (label, preset) in [
            ("Small", Preset::Small),
            ("Balanced", Preset::Balanced),
            ("HighQuality", Preset::HighQuality),
        ] {
            let mut doc = open(file.clone());
            let result = optimize(&mut doc, &Options::preset(preset), Some(&JpegCodec)).unwrap();
            let mut got = vec![
                format!(
                    "steps {}",
                    result
                        .steps
                        .iter()
                        .map(|(s, n)| format!("{}={n}", s.name()))
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
                format!("notes {}", result.notes.len()),
                format!("smaller {}", title(result.size_after < result.size_before)),
            ];
            got.extend(facts(result.bytes));
            let key = format!("{case} {label}");
            if got != blocks[&key] {
                let diff: Vec<String> = got
                    .iter()
                    .zip(&blocks[&key])
                    .filter(|(a, b)| a != b)
                    .map(|(a, b)| format!("  got  {a}\n  want {b}"))
                    .collect();
                failures.push(format!(
                    "{key} ({} lines against {})\n{}",
                    got.len(),
                    blocks[&key].len(),
                    diff.join("\n")
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
