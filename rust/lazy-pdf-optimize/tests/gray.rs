// The gray golden of the reference engine (testdata/pdf/optimize/optimize-gray-output.txt): the files of the optimize
// corpus and the ones in optimize/gray, each run with only the Grayscale step on, with no codec, with a codec that answers
// every JPEG with a gradient, and (for the JPEG 2000 files) with one whose pixels have no alpha. What is compared is the
// step count, the notes, what the codec was asked, the content of every page and form as text, and every picture with its
// decoded samples. Pictures that stay coded are judged by what is stored.

mod common;

use std::cell::{Cell, RefCell};

use common::{escape, golden, golden_bytes, open};
use lazy_pdf_optimize::{ImageCodec, Note, Options, Rgba, Step, optimize};
use lazy_pdf_syntax::{Dict, Document, Object};
use sha2::{Digest, Sha256};

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Answers every JPEG with a gradient of the size its header gives, and writes down what it is asked to encode.
struct Fake {
    alpha: u8,
    decodes: Cell<usize>,
    encoded: RefCell<Vec<String>>,
}

impl ImageCodec for Fake {
    fn decode(&self, data: &[u8], _codec: &str, _components: usize) -> Option<Rgba> {
        self.decodes.set(self.decodes.get() + 1);
        let at = data.windows(2).position(|w| w == [0xFF, 0xC0])?;
        let height = usize::from(data[at + 5]) << 8 | usize::from(data[at + 6]);
        let width = usize::from(data[at + 7]) << 8 | usize::from(data[at + 8]);
        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let o = (y * width + x) * 4;
                rgba[o] = (x * 255 / (width - 1).max(1)) as u8;
                rgba[o + 1] = (y * 255 / (height - 1).max(1)) as u8;
                rgba[o + 2] = 128;
                rgba[o + 3] = self.alpha;
            }
        }
        Some(Rgba {
            width,
            height,
            rgba,
        })
    }

    fn encode_jpeg(&self, image: &Rgba, quality: u8) -> Option<Vec<u8>> {
        self.encoded.borrow_mut().push(format!(
            "{}x{} q{quality} {}",
            image.width,
            image.height,
            sha(&image.rgba)
        ));
        let mut data = vec![0u8; 24 + image.width * image.height * usize::from(quality) / 100];
        data[0] = 0xFF;
        data[1] = 0xD8;
        let end = data.len();
        data[end - 2] = 0xFF;
        data[end - 1] = 0xD9;
        Some(data)
    }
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

fn image_facts(doc: &mut Document, stream: &lazy_pdf_syntax::Stream) -> String {
    let dict: &Dict = &stream.dict;
    let filter = spell(doc, dict.get("Filter"));
    let data = if filter.contains("DCTDecode") || filter.contains("JPXDecode") {
        sha(&doc.raw_data(stream))
    } else {
        match doc.stream_data(stream) {
            Ok(data) => sha(&data),
            Err(_) => "unreadable".into(),
        }
    };
    let matte = match doc
        .lookup(dict, "Matte")
        .map(|v| v.into_shared())
        .as_deref()
    {
        Some(array @ Object::Array(_)) => format!(" matte {}", spell(doc, Some(array))),
        _ => String::new(),
    };
    let mut keys: Vec<String> = dict
        .entries()
        .iter()
        .map(|(k, _)| k.text())
        .filter(|k| k != "Length")
        .collect();
    keys.sort();
    let number = |doc: &mut Document, key: &str| {
        doc.integer_of(dict, key)
            .map_or(String::new(), |n| n.to_string())
    };
    format!(
        "image {}x{} bpc{} {} {filter} {data} keys {}{matte}",
        number(doc, "Width"),
        number(doc, "Height"),
        number(doc, "BitsPerComponent"),
        spell(doc, dict.get("ColorSpace")),
        keys.join(",")
    )
}

fn facts(bytes: Vec<u8>) -> Vec<String> {
    let mut doc = open(bytes);
    let pages = doc.pages();
    let mut lines = vec![format!("pages {}", pages.len())];
    for (index, page) in pages.iter().enumerate() {
        let contents = page.contents(&mut doc);
        lines.push(format!("p{index} contents {}", escape(&contents)));
    }
    let mut found = Vec::new();
    for number in doc.object_numbers() {
        let Some(object) = doc.get(number) else {
            continue;
        };
        let Object::Stream(stream) = &*object else {
            continue;
        };
        match common::name(&mut doc, &stream.dict, "Subtype").as_deref() {
            Some("Image") => found.push(image_facts(&mut doc, stream)),
            Some("Form") => {
                let text = match doc.stream_data(stream) {
                    Ok(data) => escape(&data),
                    Err(_) => "unreadable".into(),
                };
                found.push(format!("form {text}"));
            }
            _ => {}
        }
    }
    found.sort();
    lines.extend(found);
    lines
}

fn gray_only() -> Options {
    Options {
        object_streams: false,
        recompress_streams: false,
        convert_old_filters: false,
        remove_duplicates: false,
        strip_thumbnails: false,
        strip_piece_info: false,
        strip_private_data: false,
        prune_resources: false,
        grayscale: true,
        ..Options::default()
    }
}

fn blocks() -> Vec<(String, Vec<String>)> {
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    for line in golden("optimize/optimize-gray-output.txt").lines() {
        if let Some(command) = line.strip_prefix("> ") {
            blocks.push((command.to_string(), Vec::new()));
        } else if let Some(output) = line.strip_prefix("< ") {
            blocks.last_mut().unwrap().1.push(output.to_string());
        }
    }
    blocks
}

fn file_of(name: &str) -> Vec<u8> {
    match name.strip_prefix("corpus-") {
        Some(corpus) => golden_bytes(&format!("optimize/corpus/{corpus}.pdf")),
        None => golden_bytes(&format!("optimize/gray/{name}.pdf")),
    }
}

fn run(name: &str, mode: &str) -> Vec<String> {
    let fake = Fake {
        alpha: if mode == "alpha0" { 0 } else { 255 },
        decodes: Cell::new(0),
        encoded: RefCell::new(Vec::new()),
    };
    let codec: Option<&dyn ImageCodec> = (mode != "none").then_some(&fake);
    let mut doc = open(file_of(name));
    let result = optimize(&mut doc, &gray_only(), codec).unwrap();
    let count = result
        .steps
        .iter()
        .find(|(step, _)| *step == Step::Grayscale)
        .map_or(0, |(_, n)| *n);
    let notes: Vec<String> = result
        .notes
        .iter()
        .map(|note| match note {
            Note::LeftColor => "LeftColor".to_string(),
            Note::NeedsCodec => "NeedsCodec".to_string(),
            other => format!("{other:?}"),
        })
        .collect();
    let mut lines = vec![
        format!("steps Grayscale={count}"),
        format!(
            "notes {}",
            if notes.is_empty() {
                "-".to_string()
            } else {
                notes.join(",")
            }
        ),
    ];
    if mode != "none" {
        lines.push(format!("decodes {}", fake.decodes.get()));
        lines.extend(fake.encoded.borrow().iter().map(|e| format!("encoded {e}")));
    }
    lines.extend(facts(result.bytes));
    lines
}

#[test]
fn the_gray_golden_matches() {
    let blocks = blocks();
    assert!(blocks.len() > 120, "{}", blocks.len());
    let mut failures = Vec::new();
    for (command, expected) in &blocks {
        let (name, mode) = command.split_once(' ').unwrap();
        let actual = run(name, mode);
        if &actual != expected {
            let at = actual
                .iter()
                .zip(expected)
                .position(|(a, e)| a != e)
                .unwrap_or(actual.len().min(expected.len()));
            failures.push(format!(
                "{command}\n  expected {:?}\n  actual   {:?}",
                expected.get(at),
                actual.get(at)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
