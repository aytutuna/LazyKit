// The sanitizer golden of the reference engine (testdata/pdf/sanitize): files with something of every kind in them, each
// marked, run through "Clean for sharing" with three sets of options. What is compared is what the reference read back
// from each result (structure, decoded contents, the form's values), and the markers still in the bytes of the file.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{golden, golden_bytes, open};
use lazy_pdf_annots::layers;
use lazy_pdf_forms::Form;
use lazy_pdf_optimize::sanitize::{self, Finding, Options};
use lazy_pdf_syntax::{Dict, Document, Object};
use sha2::{Digest, Sha256};

const CASES: [&str; 50] = [
    "dirty",
    "actions",
    "layers",
    "forms",
    "signed",
    "hidden-text",
    "attachments",
    "comments",
    "paths",
    "metadata",
    "other",
    "actions-kept",
    "layers-reach",
    "layers-unreadable",
    "field-no-default",
    "wide-paths",
    "names-form",
    "names-hidden-form",
    "names-mixed",
    "names-glyph",
    "actions-deep",
    "button-hidden-look",
    "smask-group",
    "mk-icon",
    "state-font",
    "no-caller",
    "scan-damaged-form",
    "opt-labels",
    "opt-alt",
    "opt-form",
    "opt-hidden",
    "hid-alpha",
    "hid-annotated",
    "hid-background",
    "hid-capped",
    "hid-clipmode",
    "hid-cropped",
    "hid-cropped-shape",
    "hid-form-annotation",
    "hid-layer-picture",
    "hid-mask",
    "hid-multiply",
    "hid-oc-around",
    "hid-spacing",
    "hid-spot",
    "hid-stroke-background",
    "opt-form-ap",
    "opt-usage",
    "opt-form-held",
    "hid-form-look",
];

fn spell(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(|f| format!("{}={}", f.item.name(), f.count))
        .collect::<Vec<_>>()
        .join(" ")
}

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn find(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

// Every MARKER token in the bytes of a file and in its decoded streams.
fn markers_of(bytes: &[u8]) -> BTreeSet<String> {
    fn take(found: &mut BTreeSet<String>, data: &[u8]) {
        let mut at = 0;
        while let Some(i) = data[at..].windows(6).position(|w| w == b"MARKER") {
            let start = at + i;
            let mut end = start + 6;
            while end < data.len() && (data[end].is_ascii_uppercase() || data[end].is_ascii_digit())
            {
                end += 1;
            }
            found.insert(String::from_utf8_lossy(&data[start..end]).into_owned());
            at = end;
        }
    }
    let mut found = BTreeSet::new();
    take(&mut found, bytes);
    let mut doc = open(bytes.to_vec());
    for number in doc.object_numbers() {
        if let Some(Object::Stream(s)) = doc.get(number).as_deref()
            && let Ok(data) = doc.stream_data(s)
        {
            take(&mut found, &data);
        }
    }
    found
}

// Whether the marker is in the bytes of the file, or in the data of any stream once decoded.
fn everywhere(bytes: &[u8], marker: &str) -> bool {
    let wide: Vec<u8> = marker.bytes().flat_map(|b| [0, b]).collect();
    if find(bytes, marker.as_bytes()) || find(bytes, &wide) {
        return true;
    }
    let mut doc = open(bytes.to_vec());
    for number in doc.object_numbers() {
        if let Some(Object::Stream(s)) = doc.get(number).as_deref()
            && let Ok(data) = doc.stream_data(s)
            && (find(&data, marker.as_bytes()) || find(&data, &wide))
        {
            return true;
        }
    }
    false
}

fn names(dict: &Dict) -> String {
    let mut list: Vec<String> = dict.live_entries().map(|(k, _)| k.text()).collect();
    list.sort();
    list.join(",")
}

fn all_dicts(doc: &mut Document) -> Vec<Dict> {
    let mut found = Vec::new();
    for number in doc.object_numbers() {
        if let Some(value) = doc.get(number) {
            lazy_pdf_optimize::graph::each_dict(&value, &mut |d| found.push(d.clone()));
        }
    }
    let trailer = Object::Dict(doc.trailer().clone());
    lazy_pdf_optimize::graph::each_dict(&trailer, &mut |d| found.push(d.clone()));
    found
}

fn facts(bytes: &[u8], markers: &BTreeSet<String>) -> Vec<String> {
    let mut lines = Vec::new();
    let leaks: Vec<&String> = markers.iter().filter(|m| everywhere(bytes, m)).collect();
    lines.push(format!(
        "leaks {}",
        leaks
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(",")
    ));
    let mut doc = open(bytes.to_vec());
    let pages = doc.pages();
    lines.push(format!("pages {}", pages.len()));
    let catalog = doc
        .catalog()
        .and_then(|c| c.as_dict().cloned())
        .unwrap_or_default();
    lines.push(format!("catalog {}", names(&catalog)));
    let names_dict = doc.dict_of(&catalog, "Names");
    lines.push(format!(
        "names {}",
        names_dict.as_ref().map(names).unwrap_or_default()
    ));
    let acro = doc.dict_of(&catalog, "AcroForm");
    // /DR is left out: the reference adds a font to it when it draws a field again, this port does not draw a field it
    // has no default appearance for.
    let acro_keys = acro.as_ref().map(|a| {
        let mut list: Vec<String> = a
            .live_entries()
            .map(|(k, _)| k.text())
            .filter(|k| k != "DR")
            .collect();
        list.sort();
        list.join(",")
    });
    lines.push(format!("acroform {}", acro_keys.unwrap_or_default()));
    let found = layers::read(&mut doc);
    lines.push(format!(
        "ocproperties {} layers {}",
        flag(catalog.contains_key("OCProperties")),
        found.layers.len()
    ));
    let trailer = doc.trailer().clone();
    let mut kept: Vec<String> = trailer
        .live_entries()
        .map(|(k, _)| k.text())
        .filter(|k| k == "Info" || k == "Encrypt")
        .collect();
    kept.sort();
    lines.push(format!(
        "layer names {}",
        found
            .layers
            .iter()
            .map(|l| l.name.as_str())
            .collect::<Vec<_>>()
            .join("|")
    ));
    let mut titles: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut pending: Vec<Dict> = Vec::new();
    if let Some(outlines) = doc.dict_of(&catalog, "Outlines")
        && let Some(first) = doc.dict_of(&outlines, "First")
    {
        pending.push(first);
    }
    while let Some(item) = pending.pop() {
        if !seen.insert(format!("{item:?}")) {
            continue;
        }
        let title = match doc
            .lookup(&item, "Title")
            .map(|v| v.into_shared())
            .as_deref()
        {
            Some(Object::String(s)) => Some(lazy_pdf_annots::pdf_text::decode(&s.bytes)),
            _ => None,
        };
        titles.push(title.unwrap_or_else(|| "-".into()));
        if let Some(next) = doc.dict_of(&item, "Next") {
            pending.push(next);
        }
        if let Some(child) = doc.dict_of(&item, "First") {
            pending.push(child);
        }
    }
    lines.push(format!("outlines {}", titles.join("|")));
    lines.push(format!("trailer {}", kept.join(",")));
    for (index, page) in pages.iter().enumerate() {
        let dict = page.dict(&mut doc);
        let mut contents = Vec::new();
        if let Some(value) = doc.lookup(&dict, "Contents").map(|v| v.into_shared()) {
            let items: Vec<Object> = match &*value {
                Object::Array(list) => list.clone(),
                other => vec![other.clone()],
            };
            for item in &items {
                if let Some(Object::Stream(part)) =
                    doc.resolve(item).map(|v| v.into_shared()).as_deref()
                {
                    contents.extend(doc.stream_data(part).unwrap_or_default());
                    contents.push(b'\n');
                }
            }
        }
        lines.push(format!("p{index} contents {}", sha(&contents)));
        lines.push(format!("p{index} keys {}", names(&dict)));
        let mut kinds = Vec::new();
        if let Some(Object::Array(items)) = doc
            .lookup(&dict, "Annots")
            .map(|v| v.into_shared())
            .as_deref()
        {
            for item in items {
                let kind = match doc.resolve(item).map(|v| v.into_shared()).as_deref() {
                    Some(Object::Dict(a)) => common::name(&mut doc, a, "Subtype"),
                    _ => None,
                };
                kinds.push(kind.unwrap_or_else(|| "-".into()));
            }
        }
        lines.push(format!("p{index} annots {}", kinds.join(",")));
        let resources = doc.dict_of(&dict, "Resources");
        let xobjects = resources.and_then(|r| doc.dict_of(&r, "XObject"));
        let mut forms: Vec<(String, Object)> = xobjects
            .map(|x| {
                x.live_entries()
                    .map(|(k, v)| (k.text(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        forms.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        for (key, value) in forms {
            if let Some(Object::Stream(form)) =
                doc.resolve(&value).map(|v| v.into_shared()).as_deref()
                && common::name(&mut doc, &form.dict, "Subtype").as_deref() == Some("Form")
            {
                let hash = match doc.stream_data(form) {
                    Ok(data) => sha(&data),
                    Err(_) => "unreadable".into(),
                };
                lines.push(format!("p{index} form {key} {hash}"));
            }
        }
    }
    let form = Form::read(&mut doc);
    let mut fields: Vec<&lazy_pdf_forms::Field> = form.fields.iter().collect();
    fields.sort_by(|a, b| a.name.cmp(&b.name));
    for field in fields {
        lines.push(format!(
            "field {} {} value={} dv={} opt={}",
            field.name,
            field.kind.name(),
            field.value.as_deref().unwrap_or("-"),
            field.default_value.as_deref().unwrap_or("-"),
            field
                .options
                .iter()
                .map(|o| o.export.as_str())
                .collect::<Vec<_>>()
                .join("|")
        ));
    }
    let mut actions = Vec::new();
    let mut files = 0;
    for d in all_dicts(&mut doc) {
        if let Some(Object::Name(s)) = d.get("S")
            && ["Next", "JS", "F", "URI", "N", "D", "R", "OP"]
                .iter()
                .any(|k| d.contains_key(k))
        {
            actions.push(s.text());
        }
        if d.contains_key("EF") {
            files += 1;
        }
    }
    actions.sort();
    lines.push(format!("actions {}", actions.join(",")));
    lines.push(format!("files {files}"));
    lines
}

fn flag(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

fn expected() -> BTreeMap<String, Vec<String>> {
    let mut blocks = BTreeMap::new();
    let mut current = String::new();
    for line in golden("sanitize/sanitize-corpus-output.txt").lines() {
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
    assert_eq!(blocks.len(), CASES.len() * 6);
    let mut failures = Vec::new();
    for case in CASES {
        let file = golden_bytes(&format!("sanitize/corpus/{case}.pdf"));
        let markers = markers_of(&file);
        let mut doc = open(file.clone());
        let scanned = vec![spell(&sanitize::scan(&mut doc).unwrap())];
        if scanned != blocks[&format!("{case} scan")] {
            failures.push(format!(
                "{case} scan\n  got  {}\n  want {}",
                scanned[0],
                blocks[&format!("{case} scan")][0]
            ));
        }
        let keep = Options {
            java_script: false,
            launch_actions: false,
            embedded_files: false,
            hidden_layers: false,
            comments: false,
            form_data: false,
            metadata: false,
            piece_info: false,
            thumbnails: false,
            search_indexes: false,
            external_links: false,
            file_paths: false,
            ..Options::default()
        };
        for (label, options) in [
            ("default", Options::default()),
            (
                "text",
                Options {
                    invisible_text: true,
                    ..Options::default()
                },
            ),
            (
                "more",
                Options {
                    hidden_text: true,
                    outline_titles: true,
                    alt_text: true,
                    form_hints: true,
                    page_labels: true,
                    layer_names: true,
                    ..Options::default()
                },
            ),
            (
                "hints",
                Options {
                    form_data: false,
                    form_hints: true,
                    ..Options::default()
                },
            ),
            ("keep", keep),
        ] {
            let mut doc = open(file.clone());
            let got = match sanitize::sanitize(&mut doc, &options) {
                Ok(result) => {
                    let mut got = vec![
                        format!("removed {}", spell(&result.removed)),
                        format!("kept {}", spell(&result.kept)),
                    ];
                    got.extend(facts(&result.bytes, &markers));
                    got
                }
                Err(_) => vec!["error".to_string()],
            };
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
