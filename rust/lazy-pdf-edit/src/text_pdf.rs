//! Plain text set on pages: wrapped at the margin, a form feed starting a new page, tabs as four spaces.

use lazy_pdf_embed::{Embedder, FontSource, FontStyles, replace_line_endings, show};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Dict, Document, Object, ReadError, SaveOptions, Stream};

use crate::resources;

const MIN_SIDE: f64 = 3.0;
const MAX_SIDE: f64 = 14400.0;
const MIN_BOX: f64 = 36.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paper {
    A4,
    Letter,
    A3,
    A5,
    Legal,
    /// The setup's custom width by height, each clamped to 3..14400 points.
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Portrait for text.
    Auto,
    Portrait,
    Landscape,
}

/// Page size, orientation and margin (points) of a PDF made from text.
#[derive(Debug, Clone, Copy)]
pub struct PageSetup {
    pub paper: Paper,
    pub orientation: Orientation,
    pub margin: f64,
    pub custom_width: f64,
    pub custom_height: f64,
}

impl Default for PageSetup {
    fn default() -> Self {
        PageSetup {
            paper: Paper::A4,
            orientation: Orientation::Auto,
            margin: 36.0,
            custom_width: 595.276,
            custom_height: 841.89,
        }
    }
}

fn side(value: f64) -> f64 {
    if value.is_nan() {
        MIN_SIDE
    } else {
        value.clamp(MIN_SIDE, MAX_SIDE)
    }
}

/// The paper in portrait, turned when landscape.
pub fn paper_size(setup: &PageSetup, landscape: bool) -> (f64, f64) {
    let (w, h) = match setup.paper {
        Paper::Letter => (612.0, 792.0),
        Paper::A3 => (841.89, 1190.551),
        Paper::A5 => (419.528, 595.276),
        Paper::Legal => (612.0, 1008.0),
        Paper::Custom => (
            side(setup.custom_width).min(side(setup.custom_height)),
            side(setup.custom_width).max(side(setup.custom_height)),
        ),
        Paper::A4 => (595.276, 841.89),
    };
    let landscape = match setup.orientation {
        Orientation::Portrait => false,
        Orientation::Landscape => true,
        Orientation::Auto => landscape,
    };
    if landscape { (h, w) } else { (w, h) }
}

/// A made PDF: its bytes, page count and the code points the font had no glyph for.
#[derive(Debug, Clone)]
pub struct TextPdf {
    pub bytes: Vec<u8>,
    pub pages: usize,
    pub missing: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TextPdfError {
    /// The margin or size leaves no room on the page.
    NoRoom,
    /// No font can draw the text.
    NoFont,
    /// The file has no object numbers left, or cannot be written.
    Full,
}

impl From<ReadError> for TextPdfError {
    fn from(_: ReadError) -> Self {
        TextPdfError::Full
    }
}

// A file of a catalog and an empty tree, with a proper table so that opening it needs no repair.
fn new_document() -> Result<Document, ReadError> {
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

/// Text outside Latin-1 (Turkish ğ ş ı included) is drawn with an embedded subset of the family's font from `fonts`;
/// text a Standard 14 font can draw needs no source. When no font can draw the text nothing is made.
pub fn from_text(
    text: &str,
    fonts: Option<&dyn FontSource>,
    setup: &PageSetup,
    family: &str,
    size: f64,
) -> Result<TextPdf, TextPdfError> {
    let (width, height) = paper_size(setup, setup.orientation == Orientation::Landscape);
    let (inside, inside_height) = (width - 2.0 * setup.margin, height - 2.0 * setup.margin);
    let bad = |v: f64, least: f64| v.is_nan() || v < least;
    if bad(setup.margin, 0.0)
        || size.is_nan()
        || size <= 0.0
        || bad(inside, MIN_BOX)
        || bad(inside_height, MIN_BOX)
    {
        return Err(TextPdfError::NoRoom);
    }

    // A form feed would pass for a line ending, so the text is cut at them first.
    let mut parts: Vec<String> = text
        .split('\u{c}')
        .map(|p| {
            replace_line_endings(p, "\n")
                .replace('\t', "    ")
                .chars()
                .filter(|&c| c == '\n' || !c.is_control())
                .collect()
        })
        .collect();
    if parts.len() > 1 && parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    let mut doc = new_document()?;
    let font = Embedder::new(fonts)
        .add(&mut doc, family, FontStyles::REGULAR, &parts, false)
        .ok_or(TextPdfError::NoFont)?;

    let line_height = font.line_height(size);
    let per_page = ((inside_height / line_height).floor() as usize).max(1);
    let mut pages: Vec<Vec<String>> = Vec::new();
    for part in &parts {
        let lines = font.wrap(part, size, inside, None);
        let mut at = 0;
        while at < lines.len() || at == 0 {
            pages.push(lines.iter().skip(at).take(per_page).cloned().collect());
            at += per_page;
        }
    }

    let mut kids = Vec::new();
    let area = Object::Array(
        [0.0, 0.0, width, height]
            .iter()
            .map(|v| Object::real(*v))
            .collect(),
    );
    for lines in &pages {
        let mut resource = Dict::new();
        let name = resources::add(
            &mut doc,
            &mut resource,
            "Font",
            Object::Ref(font.reference()),
            "F",
        );
        let mut content = lazy_pdf_fonts::ContentWriter::new();
        content
            .begin_text()
            .font(&name, size)
            .move_text(setup.margin, height - setup.margin - font.ascent * size);
        let mut first = true;
        let mut at = 0.0;
        for line in lines {
            // Right-to-left lines end at the right margin; each move is relative to the start of the line before.
            let x = if font.is_right_to_left(line) {
                inside - font.width(line, size)
            } else {
                0.0
            };
            if x != at || !first {
                content.move_text(x - at, if first { 0.0 } else { -line_height });
            }
            at = x;
            first = false;
            if !line.is_empty() {
                show(&mut content, &font, line, size);
            }
        }
        content.end_text();
        let stream = doc.add(Object::Stream(Stream::in_memory(
            Dict::new(),
            content.into_bytes(),
        )))?;
        let mut page = Dict::new();
        page.insert("Type", Object::name("Page"));
        page.insert("MediaBox", area.clone());
        page.insert("CropBox", area.clone());
        page.insert("Rotate", Object::int(0));
        page.insert("Resources", Object::Dict(resource));
        page.insert("Parent", Object::reference(2, 0));
        page.insert("Contents", Object::Ref(stream));
        kids.push(Object::Ref(doc.add(Object::Dict(page))?));
    }
    lazy_pdf_annots::util::edit(&mut doc, 2, |tree| {
        tree.insert("Kids", Object::Array(kids.clone()));
        tree.insert("Count", Object::int(kids.len() as i64));
    });
    doc.refresh_pages();
    let rewritten = doc.save_rewrite(&SaveOptions::default())?;
    Ok(TextPdf {
        bytes: rewritten.bytes,
        pages: pages.len(),
        missing: font.missing().to_vec(),
    })
}
