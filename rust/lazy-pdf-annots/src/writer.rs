//! Creates annotations on a page. Every annotation made gets an /AP /N that carries all of its look, because the
//! system renderer ignores /CA and /NeedAppearances. The document is edited in memory.
//!
//! File attachments are not made yet (see `builder`).

use lazy_pdf_syntax::{Dict, Document, Object, Page, Rect};

use crate::annotation::{AnnotationType, LineEnding};
use crate::builder::{self, RED, YELLOW};
use crate::cloud;
use crate::pdf_date::PdfDate;
use crate::pdf_text;
use crate::rich::TextFormat;
use crate::text_box::Fonts;
use crate::{default_appearance, rich};

#[derive(Debug, Clone, PartialEq)]
pub enum WriteError {
    /// The annotation has no area to draw, or its subtype is not drawn here.
    NoAppearance,
    /// The arguments do not make an annotation of that kind.
    Bad(&'static str),
    /// The file has no object numbers left.
    Full,
    /// No font can draw the text.
    NoFont,
}

/// Who wrote an annotation, what it says and when; the caller supplies the date.
#[derive(Debug, Clone, Default)]
pub struct Info {
    pub author: Option<String>,
    pub contents: Option<String>,
    pub subject: Option<String>,
    pub date: Option<PdfDate>,
    /// The /F bits; print when none.
    pub flags: Option<i64>,
}

/// How an annotation looks. Colours are 1, 3 or 4 numbers (gray, RGB, CMYK) from 0 to 1; no `color` takes the colour
/// the kind has by default. `cloud` is the cloud intensity, 1 or 2 (0 for a plain outline).
#[derive(Debug, Clone)]
pub struct Style {
    pub color: Option<Vec<f64>>,
    pub width: f64,
    pub dash: Option<Vec<f64>>,
    pub fill: Option<Vec<f64>>,
    pub opacity: f64,
    pub cloud: i64,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            color: None,
            width: 1.0,
            dash: None,
            fill: None,
            opacity: 1.0,
            cloud: 0,
        }
    }
}

type Point = (f64, f64);

fn numbers(values: &[f64]) -> Object {
    Object::Array(values.iter().map(|v| Object::real(*v)).collect())
}

// A name only has to differ from the others in the file.
fn guid() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let seed = std::ptr::addr_of!(bytes) as usize as u64;
        bytes[..8].copy_from_slice(&seed.to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        hex[0..4].concat(),
        hex[4..6].concat(),
        hex[6..8].concat(),
        hex[8..10].concat(),
        hex[10..16].concat()
    )
}

fn text_object(text: &Option<String>) -> Option<Object> {
    text.as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| Object::String(pdf_text::to_object(s)))
}

fn new_annotation(
    subtype: &str,
    rect: Rect,
    info: Option<&Info>,
    color: Option<&[f64]>,
    opacity: f64,
) -> Dict {
    let mut d = Dict::new();
    d.insert("Type", Object::name("Annot"));
    d.insert("Subtype", Object::name(subtype));
    d.insert(
        "Rect",
        numbers(&[rect.left, rect.bottom, rect.right, rect.top]),
    );
    d.insert("F", Object::int(info.and_then(|i| i.flags).unwrap_or(4)));
    d.insert("NM", Object::String(pdf_text::to_object(&guid())));
    if let Some(color) = color {
        d.insert("C", numbers(color));
    }
    if opacity < 1.0 {
        d.insert("CA", Object::real(opacity.clamp(0.0, 1.0)));
    }
    if let Some(info) = info {
        if let Some(v) = text_object(&info.author) {
            d.insert("T", v);
        }
        if let Some(v) = text_object(&info.contents) {
            d.insert("Contents", v);
        }
        if let Some(v) = text_object(&info.subject) {
            d.insert("Subj", v);
        }
        if let Some(date) = info.date {
            let value = Object::String(pdf_text::to_object(&date.format()));
            d.insert("CreationDate", value.clone());
            d.insert("M", value);
        }
    }
    d
}

fn set_border(d: &mut Dict, style: &Style) {
    let mut bs = Dict::new();
    bs.insert("Type", Object::name("Border"));
    bs.insert("W", Object::real(style.width));
    match style.dash.as_deref().filter(|d| !d.is_empty()) {
        Some(dash) => {
            bs.insert("S", Object::name("D"));
            bs.insert("D", numbers(dash));
        }
        None => bs.insert("S", Object::name("S")),
    }
    d.insert("BS", Object::Dict(bs));
}

fn decorate(d: &mut Dict, style: &Style) {
    set_border(d, style);
    if let Some(fill) = &style.fill {
        d.insert("IC", numbers(fill));
    }
    if style.cloud > 0 {
        let mut be = Dict::new();
        be.insert("S", Object::name("C"));
        be.insert("I", Object::int(style.cloud.clamp(1, 2)));
        d.insert("BE", Object::Dict(be));
    }
}

fn inflate(r: Rect, by: f64) -> Rect {
    Rect::new(r.left - by, r.bottom - by, r.right + by, r.top + by)
}

fn bounds_of(points: &[Point]) -> Rect {
    let min = |f: fn(&Point) -> f64| points.iter().map(f).fold(f64::MAX, f64::min);
    let max = |f: fn(&Point) -> f64| points.iter().map(f).fold(f64::MIN, f64::max);
    Rect::new(min(|p| p.0), min(|p| p.1), max(|p| p.0), max(|p| p.1))
}

fn margin(style: &Style, endings: bool) -> f64 {
    if endings {
        builder::ending_size(style.width) + style.width
    } else {
        style.width / 2.0 + 1.0
    }
}

fn endings(start: LineEnding, end: LineEnding) -> Object {
    Object::Array(vec![Object::name(start.name()), Object::name(end.name())])
}

fn flat(points: &[Point]) -> Vec<f64> {
    points.iter().flat_map(|p| [p.0, p.1]).collect()
}

fn default_color(style: &Style) -> Vec<f64> {
    style.color.clone().unwrap_or_else(|| RED.to_vec())
}

/// Draws the appearance, adds the annotation to the page and returns its object number.
fn place(doc: &mut Document, page: &Page, mut d: Dict) -> Result<u32, WriteError> {
    if !builder::apply(doc, &mut d) {
        return Err(WriteError::NoAppearance);
    }
    attach(doc, page, d)
}

/// Adds the annotation to the page as it is and returns its object number.
fn attach(doc: &mut Document, page: &Page, d: Dict) -> Result<u32, WriteError> {
    let reference = doc.add(Object::Dict(d)).map_err(|_| WriteError::Full)?;
    let page_dict = page.dict(doc);
    match page_dict.get("Annots") {
        Some(Object::Array(items)) => {
            let mut items = items.clone();
            items.push(Object::Ref(reference));
            crate::util::edit(doc, page.reference.number, |p| {
                p.insert("Annots", Object::Array(items))
            });
        }
        Some(Object::Ref(r)) if matches!(doc.get(r.number).as_deref(), Some(Object::Array(_))) => {
            if let Some(Object::Array(items)) = doc.get_mut(r.number) {
                items.push(Object::Ref(reference));
            }
        }
        _ => {
            crate::util::edit(doc, page.reference.number, |p| {
                p.insert("Annots", Object::Array(vec![Object::Ref(reference)]))
            });
        }
    }
    Ok(reference.number)
}

/// A Highlight, Underline, StrikeOut or Squiggly over the quads the caller found for the text. The default colour is
/// yellow for a highlight and red for the rest. Each quad is top left, top right, bottom left, bottom right.
pub fn add_text_markup(
    doc: &mut Document,
    page: &Page,
    kind: AnnotationType,
    quads: &[[f64; 8]],
    info: Option<&Info>,
    style: Option<&Style>,
) -> Result<u32, WriteError> {
    if !matches!(
        kind,
        AnnotationType::Highlight
            | AnnotationType::Underline
            | AnnotationType::StrikeOut
            | AnnotationType::Squiggly
    ) {
        return Err(WriteError::Bad("Not a text markup kind."));
    }
    if quads.is_empty() {
        return Err(WriteError::Bad("A text markup needs at least one quad."));
    }
    let style = style.cloned().unwrap_or_default();
    let all: Vec<Point> = quads
        .iter()
        .flat_map(|q| [(q[0], q[1]), (q[2], q[3]), (q[4], q[5]), (q[6], q[7])])
        .collect();
    let subtype = format!("{kind:?}");
    let default: &[f64] = if kind == AnnotationType::Highlight {
        &YELLOW
    } else {
        &RED
    };
    let color = style.color.as_deref().unwrap_or(default);
    let mut d = new_annotation(
        &subtype,
        inflate(bounds_of(&all), 1.0),
        info,
        Some(color),
        style.opacity,
    );
    let flat_quads: Vec<f64> = quads.iter().flatten().copied().collect();
    d.insert("QuadPoints", numbers(&flat_quads));
    place(doc, page, d)
}

fn add_box(
    doc: &mut Document,
    page: &Page,
    subtype: &str,
    rect: Rect,
    style: Option<&Style>,
    info: Option<&Info>,
) -> Result<u32, WriteError> {
    let style = style.cloned().unwrap_or_default();
    let color = default_color(&style);
    let mut d = new_annotation(subtype, rect, info, Some(&color), style.opacity);
    decorate(&mut d, &style);
    if style.cloud > 0 {
        let inset = cloud::bulge(style.cloud) + style.width / 2.0;
        d.insert("RD", numbers(&[inset, inset, inset, inset]));
    }
    place(doc, page, d)
}

pub fn add_square(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    style: Option<&Style>,
    info: Option<&Info>,
) -> Result<u32, WriteError> {
    add_box(doc, page, "Square", rect, style, info)
}

pub fn add_circle(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    style: Option<&Style>,
    info: Option<&Info>,
) -> Result<u32, WriteError> {
    add_box(doc, page, "Circle", rect, style, info)
}

#[allow(clippy::too_many_arguments)]
pub fn add_line(
    doc: &mut Document,
    page: &Page,
    from: Point,
    to: Point,
    style: Option<&Style>,
    info: Option<&Info>,
    start: LineEnding,
    end: LineEnding,
) -> Result<u32, WriteError> {
    let style = style.cloned().unwrap_or_default();
    let m = margin(&style, start != LineEnding::None || end != LineEnding::None);
    let color = default_color(&style);
    let mut d = new_annotation(
        "Line",
        inflate(bounds_of(&[from, to]), m),
        info,
        Some(&color),
        style.opacity,
    );
    d.insert("L", numbers(&[from.0, from.1, to.0, to.1]));
    d.insert("LE", endings(start, end));
    decorate(&mut d, &style);
    place(doc, page, d)
}

/// A line with an open arrow head at `to`, marked /IT /LineArrow as Acrobat's arrow tool does.
pub fn add_arrow(
    doc: &mut Document,
    page: &Page,
    from: Point,
    to: Point,
    style: Option<&Style>,
    info: Option<&Info>,
) -> Result<u32, WriteError> {
    let style = style.cloned().unwrap_or_default();
    let m = margin(&style, true);
    let color = default_color(&style);
    let mut d = new_annotation(
        "Line",
        inflate(bounds_of(&[from, to]), m),
        info,
        Some(&color),
        style.opacity,
    );
    d.insert("L", numbers(&[from.0, from.1, to.0, to.1]));
    d.insert("LE", endings(LineEnding::None, LineEnding::OpenArrow));
    d.insert("IT", Object::name("LineArrow"));
    decorate(&mut d, &style);
    place(doc, page, d)
}

pub fn add_poly_line(
    doc: &mut Document,
    page: &Page,
    points: &[Point],
    style: Option<&Style>,
    info: Option<&Info>,
    start: LineEnding,
    end: LineEnding,
) -> Result<u32, WriteError> {
    if points.len() < 2 {
        return Err(WriteError::Bad("A polyline needs two points."));
    }
    let style = style.cloned().unwrap_or_default();
    let m = margin(&style, start != LineEnding::None || end != LineEnding::None);
    let color = default_color(&style);
    let mut d = new_annotation(
        "PolyLine",
        inflate(bounds_of(points), m),
        info,
        Some(&color),
        style.opacity,
    );
    d.insert("Vertices", numbers(&flat(points)));
    d.insert("LE", endings(start, end));
    decorate(&mut d, &style);
    place(doc, page, d)
}

fn add_closed(
    doc: &mut Document,
    page: &Page,
    points: &[Point],
    style: &Style,
    info: Option<&Info>,
    intent: Option<&str>,
) -> Result<u32, WriteError> {
    if points.len() < 3 {
        return Err(WriteError::Bad("A polygon needs three points."));
    }
    let m = style.width
        + if style.cloud > 0 {
            cloud::bulge(style.cloud)
        } else {
            0.0
        };
    let color = default_color(style);
    let mut d = new_annotation(
        "Polygon",
        inflate(bounds_of(points), m),
        info,
        Some(&color),
        style.opacity,
    );
    d.insert("Vertices", numbers(&flat(points)));
    if let Some(intent) = intent {
        d.insert("IT", Object::name(intent));
    }
    decorate(&mut d, style);
    place(doc, page, d)
}

pub fn add_polygon(
    doc: &mut Document,
    page: &Page,
    points: &[Point],
    style: Option<&Style>,
    info: Option<&Info>,
) -> Result<u32, WriteError> {
    add_closed(
        doc,
        page,
        points,
        &style.cloned().unwrap_or_default(),
        info,
        None,
    )
}

/// A polygon with a cloud border (/IT /PolygonCloud); the style's cloud intensity is 1 when it has none.
pub fn add_cloud(
    doc: &mut Document,
    page: &Page,
    points: &[Point],
    style: Option<&Style>,
    info: Option<&Info>,
) -> Result<u32, WriteError> {
    let mut style = style.cloned().unwrap_or_default();
    if style.cloud == 0 {
        style.cloud = 1;
    }
    add_closed(doc, page, points, &style, info, Some("PolygonCloud"))
}

/// Freehand strokes, each a list of sampled points; they are drawn smoothed.
pub fn add_ink(
    doc: &mut Document,
    page: &Page,
    strokes: &[Vec<Point>],
    style: Option<&Style>,
    info: Option<&Info>,
) -> Result<u32, WriteError> {
    let all: Vec<Point> = strokes.iter().flatten().copied().collect();
    if all.is_empty() {
        return Err(WriteError::Bad("There are no points."));
    }
    let style = style.cloned().unwrap_or_default();
    let color = default_color(&style);
    let mut d = new_annotation(
        "Ink",
        inflate(bounds_of(&all), style.width / 2.0 + 1.0),
        info,
        Some(&color),
        style.opacity,
    );
    d.insert(
        "InkList",
        Object::Array(
            strokes
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| numbers(&flat(s)))
                .collect(),
        ),
    );
    set_border(&mut d, &style);
    place(doc, page, d)
}

fn place_link(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    key: &str,
    target: Object,
    style: Option<&Style>,
) -> Result<u32, WriteError> {
    let mut d = Dict::new();
    d.insert("Type", Object::name("Annot"));
    d.insert("Subtype", Object::name("Link"));
    d.insert(
        "Rect",
        numbers(&[rect.left, rect.bottom, rect.right, rect.top]),
    );
    d.insert("F", Object::int(4));
    d.insert(key, target);
    if let Some(style) =
        style.filter(|s| s.width > 0.0 && s.color.as_ref().is_some_and(|c| !c.is_empty()))
    {
        d.insert("C", numbers(style.color.as_deref().unwrap_or(&[])));
        set_border(&mut d, style);
        return place(doc, page, d);
    }
    d.insert("Border", numbers(&[0.0, 0.0, 0.0]));
    attach(doc, page, d)
}

/// A link that opens an address. With a border in `style` (width above 0 and a colour) the link gets an appearance
/// that draws it.
pub fn add_link_uri(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    uri: &str,
    style: Option<&Style>,
) -> Result<u32, WriteError> {
    let mut action = Dict::new();
    action.insert("Type", Object::name("Action"));
    action.insert("S", Object::name("URI"));
    action.insert(
        "URI",
        Object::String(lazy_pdf_syntax::PdfString {
            bytes: uri.bytes().collect(),
            hex: false,
        }),
    );
    place_link(doc, page, rect, "A", Object::Dict(action), style)
}

/// A link to a page of the document, shown whole (/Fit).
pub fn add_link_page(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    target: &Page,
    style: Option<&Style>,
) -> Result<u32, WriteError> {
    let destination = Object::Array(vec![Object::Ref(target.reference), Object::name("Fit")]);
    place_link(doc, page, rect, "Dest", destination, style)
}

/// A note: a text annotation with an icon (Note, Comment, Help, Insert, Key, NewParagraph or Paragraph). It keeps its
/// size under zoom and turning, as in Acrobat.
pub fn add_note(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    info: &Info,
    icon: &str,
    color: Option<&[f64]>,
) -> Result<u32, WriteError> {
    let mut with_flags = info.clone();
    with_flags.flags = Some(info.flags.unwrap_or(4) | 8 | 16);
    let mut d = new_annotation(
        "Text",
        rect,
        Some(&with_flags),
        Some(color.unwrap_or(&builder::NOTE_YELLOW)),
        1.0,
    );
    d.insert("Name", Object::name(icon));
    d.insert("Open", Object::Bool(false));
    place(doc, page, d)
}

/// An insertion mark.
pub fn add_caret(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    info: Option<&Info>,
    style: Option<&Style>,
) -> Result<u32, WriteError> {
    let style = style.cloned().unwrap_or_default();
    let color = style
        .color
        .clone()
        .unwrap_or_else(|| builder::BLACK.to_vec());
    let mut d = new_annotation("Caret", rect, info, Some(&color), style.opacity);
    d.insert("Sy", Object::name("P"));
    place(doc, page, d)
}

/// The mark for a redaction over the quads (ISO 32000-2 12.5.6.23); the content under it stays until a later step
/// removes it. `fill` is the colour the area gets then and `overlay_text` the text drawn on it.
pub fn add_redact(
    doc: &mut Document,
    page: &Page,
    quads: &[[f64; 8]],
    info: Option<&Info>,
    fill: Option<&[f64]>,
    overlay_text: Option<&str>,
) -> Result<u32, WriteError> {
    if quads.is_empty() {
        return Err(WriteError::Bad("A redaction needs at least one quad."));
    }
    let all: Vec<Point> = quads
        .iter()
        .flat_map(|q| [(q[0], q[1]), (q[2], q[3]), (q[4], q[5]), (q[6], q[7])])
        .collect();
    let mut d = new_annotation(
        "Redact",
        inflate(bounds_of(&all), 2.0),
        info,
        Some(&RED),
        1.0,
    );
    let flat_quads: Vec<f64> = quads.iter().flatten().copied().collect();
    d.insert("QuadPoints", numbers(&flat_quads));
    d.insert("IC", numbers(fill.unwrap_or(&builder::BLACK)));
    if let Some(text) = overlay_text.filter(|t| !t.is_empty()) {
        d.insert("OverlayText", Object::String(pdf_text::to_object(text)));
    }
    place(doc, page, d)
}

/// The text of a free text annotation: font, colour, alignment and optional XHTML rich text (/RC).
#[derive(Debug, Clone)]
pub struct FreeTextStyle {
    pub family: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub text_color: Option<Vec<f64>>,
    pub alignment: i64,
    pub rich_text: Option<String>,
}

impl Default for FreeTextStyle {
    fn default() -> Self {
        FreeTextStyle {
            family: "Helvetica".into(),
            size: 12.0,
            bold: false,
            italic: false,
            text_color: None,
            alignment: 0,
            rich_text: None,
        }
    }
}

// The appearance drawn with fonts from `fonts`, then the annotation added to the page.
fn place_with(
    doc: &mut Document,
    page: &Page,
    mut d: Dict,
    fonts: &mut Fonts,
) -> Result<u32, WriteError> {
    match builder::apply_with(doc, &mut d, fonts) {
        Err(_) => Err(WriteError::NoFont),
        Ok(false) => Err(WriteError::NoAppearance),
        Ok(true) => attach(doc, page, d),
    }
}

fn set_text_keys(d: &mut Dict, font: &FreeTextStyle) {
    let format = TextFormat {
        family: font.family.clone(),
        size: font.size,
        bold: font.bold,
        italic: font.italic,
        underline: false,
        color: font.text_color.clone().unwrap_or_else(|| vec![0.0]),
    };
    let alignment = font.alignment.clamp(0, 2);
    d.insert(
        "DA",
        Object::String(pdf_text::to_object(&default_appearance::build(&format))),
    );
    d.insert(
        "DS",
        Object::String(pdf_text::to_object(&default_appearance::build_style(
            &format,
            alignment as i32,
        ))),
    );
    d.insert("Q", Object::int(alignment));
    match font.rich_text.as_deref().filter(|r| !r.is_empty()) {
        Some(rich) => d.insert("RC", Object::String(pdf_text::to_object(rich))),
        None => {
            d.remove("RC");
        }
    }
}

/// A text box. With `callout` (two or three points, the first at what it points to) the annotation grows to hold
/// the callout line and /RD marks where the box sits in it.
#[allow(clippy::too_many_arguments)]
pub fn add_free_text(
    doc: &mut Document,
    page: &Page,
    area: Rect,
    text: &str,
    font: Option<&FreeTextStyle>,
    style: Option<&Style>,
    info: Option<&Info>,
    callout: Option<&[Point]>,
    fonts: &mut Fonts,
) -> Result<u32, WriteError> {
    let font = font.cloned().unwrap_or_default();
    let style = style.cloned().unwrap_or(Style {
        width: 0.0,
        ..Style::default()
    });
    if callout.is_some_and(|c| !(2..=3).contains(&c.len())) {
        return Err(WriteError::Bad("A callout has two or three points."));
    }
    let plain = match font.rich_text.as_deref() {
        Some(rich) if text.is_empty() => rich::to_plain(rich),
        _ => text.to_string(),
    };
    let mut contents = info.cloned().unwrap_or_default();
    contents.contents = Some(plain);

    let mut rect = area;
    if let Some(points) = callout {
        let margin = builder::ending_size(style.width.max(1.0)) + style.width.max(1.0);
        let bounds = bounds_of(points);
        rect = Rect {
            left: area.left.min(bounds.left - margin),
            bottom: area.bottom.min(bounds.bottom - margin),
            right: area.right.max(bounds.right + margin),
            top: area.top.max(bounds.top + margin),
        };
    }
    let mut d = new_annotation(
        "FreeText",
        rect,
        Some(&contents),
        style.color.as_deref(),
        style.opacity,
    );
    if let Some(fill) = &style.fill {
        d.insert("IC", numbers(fill));
    }
    set_border(&mut d, &style);
    match callout {
        Some(points) => {
            d.insert("IT", Object::name("FreeTextCallout"));
            d.insert("CL", numbers(&flat(points)));
            d.insert("LE", Object::name("OpenArrow"));
        }
        None => d.insert("IT", Object::name("FreeText")),
    }
    if rect != area {
        d.insert(
            "RD",
            numbers(&[
                area.left - rect.left,
                area.bottom - rect.bottom,
                rect.right - area.right,
                rect.top - area.top,
            ]),
        );
    }
    set_text_keys(&mut d, &font);
    place_with(doc, page, d, fonts)
}

/// A stamp drawn as bold text in a box. `name` is a standard name (`text_box::stamp_label` knows them) or the words to
/// show.
pub fn add_stamp(
    doc: &mut Document,
    page: &Page,
    rect: Rect,
    name: &str,
    info: Option<&Info>,
    color: Option<&[f64]>,
    fonts: &mut Fonts,
) -> Result<u32, WriteError> {
    let mut d = new_annotation("Stamp", rect, info, color, 1.0);
    d.insert("Name", Object::name(name));
    place_with(doc, page, d, fonts)
}
