#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_office::OfficeFontSource;
use lazy_pdf_office::model::*;

pub fn golden_path(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/pdf/office")
        .join(path)
}

pub fn golden(path: &str) -> String {
    let file = golden_path(path);
    std::fs::read_to_string(&file)
        .unwrap_or_else(|e| panic!("{}: {e}", file.display()))
        .replace("\r\n", "\n")
}

/// Panics with the first differing line.
pub fn assert_lines(expected: &str, actual: &str) {
    let e: Vec<&str> = expected.lines().collect();
    let a: Vec<&str> = actual.lines().collect();
    for i in 0..e.len().max(a.len()) {
        assert_eq!(
            e.get(i),
            a.get(i),
            "line {} differs\nexpected: {:?}\nactual:   {:?}",
            i + 1,
            e.get(i),
            a.get(i)
        );
    }
}

/// The bundled fonts, found by family and style as the apps do.
pub struct BundledFonts;

impl FontSource for BundledFonts {
    fn find(&self, family: &str, style: FontStyles) -> Option<FontFile> {
        let suffix = match (style.bold(), style.italic()) {
            (true, true) => "BoldItalic",
            (true, false) => "Bold",
            (false, true) => "Italic",
            _ => "Regular",
        };
        let file = format!("{}-{suffix}.ttf", family.replace(' ', ""));
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/pdf/fonts/office")
            .join(file);
        std::fs::read(path).ok().map(FontFile::trusted)
    }
}

pub fn fonts() -> OfficeFontSource {
    OfficeFontSource::new(None, Some(Box::new(BundledFonts))).without_shaping()
}

pub fn num(value: f64) -> String {
    format!("{:.2}", (value * 100.0).round() / 100.0 + 0.0)
}

pub fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn unescape(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut units: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' {
            let mut buf = [0u16; 2];
            units.extend_from_slice(chars[i].encode_utf16(&mut buf));
            i += 1;
            continue;
        }
        i += 1;
        match chars[i] {
            'n' => units.push(10),
            't' => units.push(9),
            'f' => units.push(12),
            'u' => {
                let hex: String = chars[i + 1..i + 5].iter().collect();
                units.push(u16::from_str_radix(&hex, 16).unwrap());
                i += 4;
            }
            c => {
                let mut buf = [0u16; 2];
                units.extend_from_slice(c.encode_utf16(&mut buf));
            }
        }
        i += 1;
    }
    String::from_utf16_lossy(&units)
}

/// Hex digits to bytes.
pub fn from_hex(text: &str) -> Vec<u8> {
    let t: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    t.chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

fn keys(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        match word.split_once('=') {
            Some((k, v)) => map.insert(k.to_string(), v.to_string()),
            None => map.insert(word.to_string(), String::new()),
        };
    }
    map
}

fn number(keys: &HashMap<String, String>, key: &str) -> f64 {
    keys.get(key).map_or(0.0, |v| v.parse().unwrap())
}

fn hex(text: &str) -> i32 {
    i32::from_str_radix(text, 16).unwrap()
}

fn border(keys: &HashMap<String, String>, side: &str) -> Option<Border> {
    let value = keys.get(side)?;
    let (w, c) = value.split_once(':').unwrap();
    Some(Border {
        width: w.parse().unwrap(),
        color: hex(c),
    })
}

// A picture file the writer reads without a codec: a JPEG header of 4 by 3 pixels.
fn picture(size: &str, crop: Option<&String>) -> Picture {
    let (w, h) = size.split_once('x').unwrap();
    let c: Vec<f64> = crop.map_or(vec![0.0; 4], |c| {
        c.split(',').map(|v| v.parse().unwrap()).collect()
    });
    let jpeg = vec![
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x03, 0x00, 0x04, 0x01, 0x01, 0x11, 0x00,
        0xFF, 0xD9,
    ];
    let mut p = Picture::new(Arc::new(jpeg), w.parse().unwrap(), h.parse().unwrap());
    (p.crop_left, p.crop_top, p.crop_right, p.crop_bottom) = (c[0], c[1], c[2], c[3]);
    p
}

/// Reads layout-input.txt style cases into documents.
#[allow(clippy::type_complexity)]
pub fn read_layout_cases(input: &str) -> Vec<(String, Document)> {
    let mut cases: Vec<(String, Document)> = Vec::new();
    let mut band = "body".to_string();
    let mut paragraph: Option<(HashMap<String, String>, Vec<Arc<Run>>)> = None;
    let mut in_cell = false;
    let mut next_column = 0usize;

    fn flush(
        cases: &mut [(String, Document)],
        band: &str,
        paragraph: &mut Option<(HashMap<String, String>, Vec<Arc<Run>>)>,
        in_cell: bool,
    ) {
        let Some((k, runs)) = paragraph.take() else {
            return;
        };
        let Some((_, document)) = cases.last_mut() else {
            return;
        };
        let Some(section) = document.sections.last_mut() else {
            return;
        };
        let made = Paragraph {
            runs,
            align: match k.get("align").map(String::as_str) {
                Some("center") => Align::Center,
                Some("right") => Align::Right,
                Some("justify") => Align::Justify,
                _ => Align::Left,
            },
            left: number(&k, "left"),
            right: number(&k, "right"),
            first_line: number(&k, "first"),
            before: number(&k, "before"),
            after: number(&k, "after"),
            line_spacing: if k.contains_key("line") {
                number(&k, "line")
            } else {
                1.0
            },
            rule: match k.get("rule").map(String::as_str) {
                Some("exact") => LineRule::Exact,
                Some("atleast") => LineRule::AtLeast,
                _ => LineRule::Multiple,
            },
            keep_with_next: k.contains_key("keep"),
            page_break_before: k.contains_key("break"),
            widow_control: !k.contains_key("nowidow"),
            right_to_left: k.contains_key("rtl"),
            label_tab: None,
        };
        if in_cell {
            if let Some(Block::Table(t)) = section.blocks.last_mut() {
                t.rows
                    .last_mut()
                    .unwrap()
                    .cells
                    .last_mut()
                    .unwrap()
                    .paragraphs
                    .push(made);
            }
            return;
        }
        match band {
            "header" => Arc::make_mut(&mut section.header).push(made),
            "footer" => Arc::make_mut(&mut section.footer).push(made),
            "header-first" => Arc::make_mut(&mut section.first_header).push(made),
            "footer-first" => Arc::make_mut(&mut section.first_footer).push(made),
            "header-even" => Arc::make_mut(&mut section.even_header).push(made),
            "footer-even" => Arc::make_mut(&mut section.even_footer).push(made),
            _ => section.blocks.push(Block::Paragraph(made)),
        }
    }

    for line in input.split('\n') {
        if line.is_empty() || line.starts_with("# ") {
            continue;
        }
        let command = line.split(' ').next().unwrap();
        let rest = if line.len() > command.len() {
            &line[command.len() + 1..]
        } else {
            ""
        };
        match command {
            "case" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                cases.push((rest.to_string(), Document::default()));
            }
            "section" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                in_cell = false;
                let flags: Vec<&str> = rest.split(' ').filter(|w| !w.is_empty()).collect();
                cases.last_mut().unwrap().1.sections.push(Section {
                    title_page: flags.contains(&"titlepg"),
                    even_and_odd: flags.contains(&"evenodd"),
                    ..Section::default()
                });
                band = "body".into();
            }
            "page" => {
                let n: Vec<f64> = rest.split(' ').map(|s| s.parse().unwrap()).collect();
                cases
                    .last_mut()
                    .unwrap()
                    .1
                    .sections
                    .last_mut()
                    .unwrap()
                    .page = Geometry {
                    width: n[0],
                    height: n[1],
                    top: n[2],
                    right: n[3],
                    bottom: n[4],
                    left: n[5],
                    header_distance: n.get(6).copied().unwrap_or(36.0),
                    footer_distance: n.get(7).copied().unwrap_or(36.0),
                };
            }
            "band" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                band = rest.to_string();
            }
            "p" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                paragraph = Some((keys(rest), Vec::new()));
            }
            "r" => {
                let bar = rest.find('|').unwrap();
                let k = keys(&rest[..bar]);
                let mut text = &rest[bar + 1..];
                if let Some(t) = text.strip_prefix(' ') {
                    text = t;
                }
                let run = Run {
                    text: unescape(text),
                    family: k
                        .get("font")
                        .map_or("Carlito".to_string(), |f| f.replace('_', " ")),
                    size: if k.contains_key("size") {
                        number(&k, "size")
                    } else {
                        11.0
                    },
                    bold: k.contains_key("b"),
                    italic: k.contains_key("i"),
                    underline: k.contains_key("u"),
                    strike: k.contains_key("s"),
                    color: k.get("color").map_or(0, |c| hex(c)),
                    highlight: k.get("hl").map(|c| hex(c)),
                    shift: number(&k, "shift"),
                    rtl: k.contains_key("rtl"),
                    field: match k.get("field").map(String::as_str) {
                        Some("page") => Field::PageNumber,
                        Some("pages") => Field::PageCount,
                        _ => Field::None,
                    },
                    picture: k.get("pic").map(|s| picture(s, k.get("crop"))),
                };
                paragraph.as_mut().unwrap().1.push(Arc::new(run));
            }
            "table" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                let t = keys(rest);
                cases
                    .last_mut()
                    .unwrap()
                    .1
                    .sections
                    .last_mut()
                    .unwrap()
                    .blocks
                    .push(Block::Table(Table {
                        columns: t["cols"].split(',').map(|w| w.parse().unwrap()).collect(),
                        indent: number(&t, "indent"),
                        align: match t.get("align").map(String::as_str) {
                            Some("center") => Align::Center,
                            Some("right") => Align::Right,
                            _ => Align::Left,
                        },
                        right_to_left: t.contains_key("rtl"),
                        rows: Vec::new(),
                    }));
                in_cell = false;
                next_column = 0;
            }
            "row" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                let rk = keys(rest);
                if let Some(Block::Table(t)) = cases
                    .last_mut()
                    .unwrap()
                    .1
                    .sections
                    .last_mut()
                    .unwrap()
                    .blocks
                    .last_mut()
                {
                    t.rows.push(Row {
                        cells: Vec::new(),
                        header: rk.contains_key("header"),
                        cant_split: rk.contains_key("cantsplit"),
                        height: number(&rk, "height"),
                        height_exact: rk.contains_key("exact"),
                    });
                }
                in_cell = false;
                next_column = 0;
            }
            "cell" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                let ck = keys(rest);
                let column = if ck.contains_key("col") {
                    number(&ck, "col") as usize
                } else {
                    next_column
                };
                let span = if ck.contains_key("span") {
                    number(&ck, "span") as usize
                } else {
                    1
                };
                next_column = column + span;
                let margin: Vec<f64> = ck.get("margin").map_or(vec![0.0, 5.4, 0.0, 5.4], |m| {
                    m.split(',').map(|w| w.parse().unwrap()).collect()
                });
                let cell = Cell {
                    column,
                    span,
                    row_span: if ck.contains_key("rowspan") {
                        number(&ck, "rowspan") as usize
                    } else {
                        1
                    },
                    paragraphs: Vec::new(),
                    fill: ck.get("fill").map(|f| hex(f)),
                    margin_top: margin[0],
                    margin_right: margin[1],
                    margin_bottom: margin[2],
                    margin_left: margin[3],
                    valign: match ck.get("valign").map(String::as_str) {
                        Some("center") => VAlign::Center,
                        Some("bottom") => VAlign::Bottom,
                        _ => VAlign::Top,
                    },
                    top: border(&ck, "top"),
                    right: border(&ck, "right"),
                    bottom: border(&ck, "bottom"),
                    left: border(&ck, "left"),
                };
                if let Some(Block::Table(t)) = cases
                    .last_mut()
                    .unwrap()
                    .1
                    .sections
                    .last_mut()
                    .unwrap()
                    .blocks
                    .last_mut()
                {
                    t.rows.last_mut().unwrap().cells.push(cell);
                }
                in_cell = true;
            }
            "endtable" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                if let Some(Block::Table(t)) = cases
                    .last_mut()
                    .unwrap()
                    .1
                    .sections
                    .last_mut()
                    .unwrap()
                    .blocks
                    .last_mut()
                    && t.right_to_left
                {
                    t.mirror();
                }
                in_cell = false;
            }
            "pagebreak" => {
                flush(&mut cases, &band, &mut paragraph, in_cell);
                cases
                    .last_mut()
                    .unwrap()
                    .1
                    .sections
                    .last_mut()
                    .unwrap()
                    .blocks
                    .push(Block::PageBreak);
            }
            "skip" => {
                let w: Vec<&str> = rest.split(' ').collect();
                cases.last_mut().unwrap().1.skipped.push(Skipped {
                    kind: w[0].to_string(),
                    count: w[1].parse().unwrap(),
                });
            }
            _ => panic!("{line}"),
        }
    }
    flush(&mut cases, &band, &mut paragraph, in_cell);
    cases
}

/// What the layout put on its pages, as text, each page followed by its content stream as lines starting with "| ".
pub fn dump_layout(layout: &Layout, contents: &[Vec<u8>]) -> String {
    let mut out = String::new();
    for (i, page) in layout.pages.iter().enumerate() {
        out.push_str(&format!(
            "page {} {} {}\n",
            i + 1,
            num(page.width),
            num(page.height)
        ));
        for b in &page.boxes {
            match b {
                PlacedBox::Text(t) => {
                    let style = match (t.bold, t.italic) {
                        (true, true) => "Bold, Italic",
                        (true, false) => "Bold",
                        (false, true) => "Italic",
                        _ => "Regular",
                    };
                    out.push_str(&format!(
                        "text {} {} {}/{} {} {:06x} +{}{} \"{}\"\n",
                        num(t.x),
                        num(t.baseline),
                        t.family,
                        style,
                        num(t.size),
                        t.color,
                        num(t.space_extra),
                        if t.rtl { " rtl" } else { "" },
                        escape(&t.text)
                    ));
                }
                PlacedBox::Image(img) => out.push_str(&format!(
                    "image {} {} {} {}\n",
                    num(img.x),
                    num(img.y),
                    num(img.width),
                    num(img.height)
                )),
                PlacedBox::Rect(r) => out.push_str(&format!(
                    "rect {} {} {} {} {:06x}\n",
                    num(r.x),
                    num(r.y),
                    num(r.width),
                    num(r.height),
                    r.color
                )),
                PlacedBox::Path(_) => unreachable!("a Word document has no outlines"),
            }
        }
        let stream: String = contents[i].iter().map(|&b| b as char).collect();
        for line in stream.trim_end_matches('\n').split('\n') {
            out.push_str(&format!("| {line}\n"));
        }
    }
    for s in &layout.skipped {
        out.push_str(&format!("skipped {} {}\n", s.kind, s.count));
    }
    if !layout.missing.is_empty() {
        let list: Vec<String> = layout.missing.iter().map(|c| format!("{c:x}")).collect();
        out.push_str(&format!("missing {}\n", list.join(" ")));
    }
    out
}

/// Every family is the script font; each family gets a copy of its own, so that the layout keeps the names apart.
pub struct ScriptFont(pub Vec<u8>);

impl FontSource for ScriptFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::trusted(self.0.clone()))
    }
}

pub fn script_fonts() -> OfficeFontSource {
    let data = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf/shaping/script.ttf"),
    )
    .unwrap();
    OfficeFontSource::new(None, Some(Box::new(ScriptFont(data)))).without_shaping()
}
