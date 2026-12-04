//! Writes laid-out pages as a PDF with embedded subset fonts, so the text stays selectable.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use lazy_pdf_embed::{DrawFont, Embedder, FontStyles, show, show_run};
use lazy_pdf_fonts::{ContentWriter, StandardFilters};
use lazy_pdf_syntax::{Dict, Document, Object, ReadError, Ref, SaveOptions, Stream};

use crate::error::{Error, Result};
use crate::fonts::OfficeFontSource;
use crate::model::{
    Layout, Page, PathCommand, PlacedBox, PlacedImage, PlacedPath, PlacedText, Skipped,
    UNREADABLE_PICTURE,
};

/// Pixels of all pictures in one document that are read; later pictures are skipped.
pub const MAX_PICTURE_PIXELS: u64 = 1 << 27;

pub struct OfficePdf {
    pub bytes: Vec<u8>,
    pub pages: usize,
    pub skipped: Vec<Skipped>,
    /// Code points no font could draw.
    pub missing: Vec<i32>,
}

type FontKey = (String, FontStyles);

struct Image {
    reference: Ref,
    width: usize,
    height: usize,
}

fn full(_: ReadError) -> Error {
    Error::unsupported("The PDF has no object numbers left.")
}

// A file of a catalog and an empty tree, with a proper table so that opening it needs no repair.
fn new_document() -> std::result::Result<Document, ReadError> {
    let head = "%PDF-1.7\n%\u{e2}\u{e3}\u{cf}\u{d3}\n";
    let catalog = "1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n";
    let tree = "2 0 obj\n<</Type /Pages /Kids [] /Count 0>>\nendobj\n";
    let first = head.chars().count();
    let second = first + catalog.len();
    let table = second + tree.len();
    let end = format!(
        "xref\n0 3\n0000000000 65535 f \n{first:010} 00000 n \n{second:010} 00000 n \ntrailer\n<</Size 3 /Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n"
    );
    let bytes: Vec<u8> = [head, catalog, tree, end.as_str()]
        .concat()
        .chars()
        .map(|c| c as u8)
        .collect();
    Document::open(bytes, Box::new(StandardFilters))
}

/// Writes the pages. When `contents` is given it receives the content stream of every page as written.
pub fn create(
    layout: &Layout,
    fonts: &OfficeFontSource,
    mut contents: Option<&mut Vec<Vec<u8>>>,
) -> Result<OfficePdf> {
    let mut doc = new_document().map_err(full)?;
    let embedder = Embedder::new(Some(fonts)).without_script_check();

    let mut texts: Vec<(FontKey, Vec<String>)> = Vec::new();
    let mut slot: HashMap<FontKey, usize> = HashMap::new();
    for page in &layout.pages {
        for b in &page.boxes {
            if let PlacedBox::Text(t) = b {
                let key = (t.family.clone(), style_of(t));
                let at = match slot.get(&key) {
                    Some(&at) => at,
                    None => {
                        slot.insert(key.clone(), texts.len());
                        texts.push((key, Vec::new()));
                        texts.len() - 1
                    }
                };
                // A mark in front makes the embedder collect the glyphs of the text as a right-to-left run, brackets
                // mirrored.
                texts[at].1.push(if t.rtl {
                    format!("\u{200F}{}", t.text)
                } else {
                    t.text.clone()
                });
            }
        }
    }

    let mut pictures: HashMap<usize, Option<Image>> = HashMap::new();
    let mut unreadable = 0;
    let mut pixels = 0u64;
    for page in &layout.pages {
        for b in &page.boxes {
            if let PlacedBox::Image(i) = b {
                let key = Arc::as_ptr(&i.source.data) as usize;
                if let Entry::Vacant(slot) = pictures.entry(key) {
                    // Pictures come from an untrusted document: past the budget the rest are counted as unreadable,
                    // undecoded.
                    let image = if pixels > MAX_PICTURE_PIXELS {
                        None
                    } else {
                        add_jpeg(&mut doc, &i.source.data)?
                    };
                    if let Some(image) = &image {
                        pixels += image.width as u64 * image.height as u64;
                    }
                    slot.insert(image);
                }
                if pictures[&key].is_none() {
                    unreadable += 1;
                }
            }
        }
    }
    let mut drawn: HashMap<FontKey, DrawFont> = HashMap::new();
    for (key, list) in &texts {
        let font = embedder
            .add(&mut doc, &key.0, key.1, list, true)
            .ok_or_else(|| Error::unsupported("No font can draw the text."))?;
        drawn.insert(key.clone(), font);
    }

    let mut kids = Vec::new();
    for page in &layout.pages {
        let mut resources = Dict::new();
        let content = content(&mut resources, page, &drawn, &pictures);
        if let Some(out) = contents.as_deref_mut() {
            out.push(content.clone());
        }
        let mut dictionary = Dict::new();
        dictionary.insert("Filter", Object::name("FlateDecode"));
        let stream = doc
            .add(Object::Stream(Stream::in_memory(
                dictionary,
                lazy_pdf_filters::encode::flate(&content, 6),
            )))
            .map_err(full)?;
        let area = Object::Array(
            [0.0, 0.0, page.width, page.height]
                .iter()
                .map(|v| Object::real(*v))
                .collect(),
        );
        let mut entry = Dict::new();
        entry.insert("Type", Object::name("Page"));
        entry.insert("MediaBox", area.clone());
        entry.insert("CropBox", area);
        entry.insert("Rotate", Object::int(0));
        entry.insert("Resources", Object::Dict(resources));
        entry.insert("Parent", Object::reference(2, 0));
        entry.insert("Contents", Object::Ref(stream));
        kids.push(Object::Ref(doc.add(Object::Dict(entry)).map_err(full)?));
    }
    let mut tree = Dict::new();
    tree.insert("Type", Object::name("Pages"));
    tree.insert("Count", Object::int(kids.len() as i64));
    tree.insert("Kids", Object::Array(kids));
    doc.set(2, Object::Dict(tree));
    doc.refresh_pages();
    let rewritten = doc.save_rewrite(&SaveOptions::default()).map_err(full)?;

    let mut skipped = layout.skipped.clone();
    if unreadable > 0 {
        skipped.push(Skipped {
            kind: UNREADABLE_PICTURE.to_string(),
            count: unreadable,
        });
    }
    Ok(OfficePdf {
        bytes: rewritten.bytes,
        pages: layout.pages.len(),
        skipped,
        missing: layout.missing.clone(),
    })
}

fn style_of(t: &PlacedText) -> FontStyles {
    FontStyles::new(t.bold, t.italic)
}

// Everything is rounded to 1/100 point, so that both engines write the same numbers.
fn r(value: f64) -> f64 {
    (value * 100.0).round() / 100.0 + 0.0
}

fn channel(value: i32) -> f64 {
    (value as f64 / 255.0 * 1000.0).round() / 1000.0
}

fn content(
    resources: &mut Dict,
    page: &Page,
    fonts: &HashMap<FontKey, DrawFont>,
    pictures: &HashMap<usize, Option<Image>>,
) -> Vec<u8> {
    let mut writer = ContentWriter::new();
    let mut names: HashMap<FontKey, String> = HashMap::new();
    let mut image_names: HashMap<usize, String> = HashMap::new();
    let mut color = -1;
    let mut set_color = |writer: &mut ContentWriter, rgb: i32| {
        if rgb == color {
            return;
        }
        color = rgb;
        writer.fill_rgb(
            channel((rgb >> 16) & 0xFF),
            channel((rgb >> 8) & 0xFF),
            channel(rgb & 0xFF),
        );
    };
    for b in &page.boxes {
        match b {
            PlacedBox::Rect(rect) => {
                set_color(&mut writer, rect.color);
                writer
                    .rect(
                        r(rect.x),
                        r(page.height - rect.y - rect.height),
                        r(rect.width),
                        r(rect.height),
                    )
                    .fill();
            }
            PlacedBox::Image(picture) => {
                let key = Arc::as_ptr(&picture.source.data) as usize;
                let Some(Some(image)) = pictures.get(&key) else {
                    continue;
                };
                let name = image_names.entry(key).or_insert_with(|| {
                    add_resource(resources, "XObject", Object::Ref(image.reference), "Im")
                });
                draw(&mut writer, name, picture, page.height);
            }
            PlacedBox::Path(path) => outline(&mut writer, path, page.height),
            PlacedBox::Text(text) => {
                let key = (text.family.clone(), style_of(text));
                let font = &fonts[&key];
                let name = names.entry(key).or_insert_with(|| {
                    add_resource(resources, "Font", Object::Ref(font.reference()), "F")
                });
                set_color(&mut writer, text.color);
                writer
                    .begin_text()
                    .font(name, r(text.size))
                    .move_text(r(text.x), r(page.height - text.baseline));
                if text.space_extra > 0.0 {
                    justified(&mut writer, font, text);
                } else if text.rtl {
                    show_run(&mut writer, font, &text.text, true, r(text.size));
                } else {
                    show(&mut writer, font, &text.text, r(text.size));
                }
                writer.end_text();
            }
        }
    }
    writer.into_bytes()
}

// Names count up from 1 on each page, in the order the page first uses them.
fn add_resource(resources: &mut Dict, category: &str, value: Object, prefix: &str) -> String {
    let mut entries = match resources.get(category) {
        Some(Object::Dict(d)) => d.clone(),
        _ => Dict::new(),
    };
    let name = format!("{prefix}{}", entries.len() + 1);
    entries.insert(name.as_str(), value);
    resources.insert(category, Object::Dict(entries));
    name
}

fn outline(writer: &mut ContentWriter, path: &PlacedPath, page_height: f64) {
    writer.save();
    if let Some(fill) = path.fill {
        writer.fill_rgb(
            channel((fill >> 16) & 0xFF),
            channel((fill >> 8) & 0xFF),
            channel(fill & 0xFF),
        );
    }
    if let Some(stroke) = &path.stroke {
        let color = stroke.color;
        writer
            .stroke_rgb(
                channel((color >> 16) & 0xFF),
                channel((color >> 8) & 0xFF),
                channel(color & 0xFF),
            )
            .line_width(r(stroke.width));
        if !stroke.dash.is_empty() {
            let pattern = Object::Array(stroke.dash.iter().map(|d| Object::real(r(*d))).collect());
            writer.op("d", &[pattern, Object::int(0)]);
        }
    }
    for c in &path.commands {
        match *c {
            PathCommand::Move(x, y) => writer.move_to(r(x), r(page_height - y)),
            PathCommand::Line(x, y) => writer.line_to(r(x), r(page_height - y)),
            PathCommand::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => writer.curve_to([
                r(x1),
                r(page_height - y1),
                r(x2),
                r(page_height - y2),
                r(x),
                r(page_height - y),
            ]),
            PathCommand::Close => writer.close(),
        };
    }
    match (path.fill.is_some(), path.stroke.is_some()) {
        (true, true) => writer.fill_and_stroke(),
        (true, false) => writer.fill(),
        (false, true) => writer.stroke(),
        (false, false) => writer.end_path(),
    };
    writer.restore();
}

fn r4(value: f64) -> f64 {
    (value * 10000.0).round() / 10000.0 + 0.0
}

fn draw(writer: &mut ContentWriter, name: &str, b: &PlacedImage, page_height: f64) {
    if b.rotation == 0.0 && !b.flip_h {
        draw_upright(writer, name, b, page_height);
        return;
    }
    // Mirror about the center, then turn; the page runs up, so a clockwise turn is a negative angle.
    let cx = b.x + b.width / 2.0;
    let cy = page_height - b.y - b.height / 2.0;
    let angle = -b.rotation * std::f64::consts::PI / 180.0;
    let (sin, cos) = angle.sin_cos();
    let fx = if b.flip_h { -1.0 } else { 1.0 };
    writer.save().concat([
        r4(cos * fx),
        r4(sin * fx),
        r4(-sin),
        r4(cos),
        r(cx - cos * fx * cx + sin * cy),
        r(cy - sin * fx * cx - cos * cy),
    ]);
    draw_upright(writer, name, b, page_height);
    writer.restore();
}

// A cropped picture is drawn at the size the whole picture would have and clipped to the visible part.
fn draw_upright(writer: &mut ContentWriter, name: &str, b: &PlacedImage, page_height: f64) {
    let s = &b.source;
    let visible_x = 1.0 - s.crop_left - s.crop_right;
    let visible_y = 1.0 - s.crop_top - s.crop_bottom;
    let bottom = page_height - b.y - b.height;
    if s.crop_left + s.crop_top + s.crop_right + s.crop_bottom == 0.0
        || visible_x < 0.05
        || visible_y < 0.05
    {
        writer.paint_placed(name, [r(b.width), 0.0, 0.0, r(b.height), r(b.x), r(bottom)]);
        return;
    }
    let width = b.width / visible_x;
    let height = b.height / visible_y;
    writer
        .save()
        .rect(r(b.x), r(bottom), r(b.width), r(b.height))
        .clip();
    writer.paint_placed(
        name,
        [
            r(width),
            0.0,
            0.0,
            r(height),
            r(b.x - s.crop_left * width),
            r(bottom - s.crop_bottom * height),
        ],
    );
    writer.restore();
}

// Tw only works on one-byte codes, so the gap after each space is a TJ adjustment between the shown pieces.
fn justified(writer: &mut ContentWriter, font: &DrawFont, text: &PlacedText) {
    let mut pieces: Vec<&str> = Vec::new();
    let mut start = 0;
    for (k, c) in text.text.char_indices() {
        if c == ' ' && k + 1 < text.text.len() {
            pieces.push(&text.text[start..=k]);
            start = k + 1;
        }
    }
    pieces.push(&text.text[start..]);
    if text.rtl {
        pieces.reverse();
    }
    let gap = Object::Array(vec![Object::real(
        r(-text.space_extra * 1000.0 / text.size),
    )]);
    let size = r(text.size);
    for (k, piece) in pieces.iter().enumerate() {
        if k > 0 {
            writer.op("TJ", std::slice::from_ref(&gap));
        }
        if text.rtl {
            show_run(writer, font, piece, true, size);
        } else {
            show(writer, font, piece, size);
        }
    }
}

// The JPEG is embedded as it is; none when its header cannot be read or it has an unusual number of components.
fn add_jpeg(doc: &mut Document, d: &[u8]) -> Result<Option<Image>> {
    let Some((width, height, components, adobe)) = read_jpeg_header(d) else {
        return Ok(None);
    };
    let space = match components {
        1 => "DeviceGray",
        3 => "DeviceRGB",
        _ => "DeviceCMYK",
    };
    let mut dict = Dict::new();
    dict.insert("Type", Object::name("XObject"));
    dict.insert("Subtype", Object::name("Image"));
    dict.insert("Width", Object::int(width as i64));
    dict.insert("Height", Object::int(height as i64));
    dict.insert("ColorSpace", Object::name(space));
    dict.insert("BitsPerComponent", Object::int(8));
    dict.insert("Filter", Object::name("DCTDecode"));
    // Adobe writes CMYK JPEGs inverted.
    if components == 4 && adobe {
        dict.insert(
            "Decode",
            Object::Array(
                (0..8)
                    .map(|i| Object::int(if i % 2 == 0 { 1 } else { 0 }))
                    .collect(),
            ),
        );
    }
    let reference = doc
        .add(Object::Stream(Stream::in_memory(dict, d.to_vec())))
        .map_err(full)?;
    Ok(Some(Image {
        reference,
        width,
        height,
    }))
}

fn read_jpeg_header(d: &[u8]) -> Option<(usize, usize, usize, bool)> {
    if d.len() < 4 || d[0] != 0xFF || d[1] != 0xD8 {
        return None;
    }
    let mut adobe = false;
    let mut p = 2;
    while p + 4 <= d.len() {
        if d[p] != 0xFF {
            p += 1;
            continue;
        }
        let marker = d[p + 1];
        if matches!(marker, 0xFF | 0x00 | 0xD0..=0xD8 | 0x01) {
            p += if marker == 0xFF { 1 } else { 2 };
            continue;
        }
        let length = (d[p + 2] as usize) << 8 | d[p + 3] as usize;
        if marker == 0xEE && length >= 7 && p + 9 <= d.len() && d[p + 4] == b'A' && d[p + 5] == b'd'
        {
            adobe = true;
        }
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            if p + 10 > d.len() {
                return None;
            }
            let height = (d[p + 5] as usize) << 8 | d[p + 6] as usize;
            let width = (d[p + 7] as usize) << 8 | d[p + 8] as usize;
            let components = d[p + 9] as usize;
            return (width > 0 && height > 0 && matches!(components, 1 | 3 | 4))
                .then_some((width, height, components, adobe));
        }
        p += 2 + length;
    }
    None
}
