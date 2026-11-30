//! Painting a cover over marked areas: the fill, the overlay text and the page written again. THIS IS NOT REDACTION.
//! Nothing is taken out of a page's content, so only pages that have none are painted; a marked page with content,
//! annotations or anything else to remove is refused (`CoverError::NeedsRemoval`). Removing the text, pictures and
//! shapes under a mark is `redact`'s job; nothing may offer this as Redact.

use std::sync::Arc;

use lazy_pdf_annots::annotation::can_modify;
use lazy_pdf_embed::{DrawFont, Embedder, FontSource, FontStyles, show};
use lazy_pdf_fonts::{ContentWriter, StandardFilters, parse_content};
use lazy_pdf_syntax::{
    Dict, Document, Number, Object, Page, ReadError, Rect, SaveOptions, Security, SecurityOpener,
    Stream,
};
use lazy_pdf_text::TextQuad;

use crate::resources;

const MIN_SIZE: f64 = 3.0;
const MAX_SIZE: f64 = 16.0;
const MAX_OPEN_Q: usize = 1000;

// What a viewer takes from a page dictionary (table 30). The rest, the thumbnail and the private keys among it, is data
// the page has no use for.
const PAGE_KEYS: [&str; 20] = [
    "Type",
    "Parent",
    "Contents",
    "Resources",
    "MediaBox",
    "CropBox",
    "BleedBox",
    "TrimBox",
    "ArtBox",
    "BoxColorInfo",
    "Rotate",
    "UserUnit",
    "Group",
    "Annots",
    "B",
    "Dur",
    "Trans",
    "AA",
    "StructParents",
    "Tabs",
];

/// An area to cover on one page, in user space. `fill` is the colour (gray, RGB or CMYK, 0 to 1; black when none) and
/// `overlay_text` the text drawn on it, such as a reason code.
#[derive(Debug, Clone)]
pub struct CoverMark {
    pub page: usize,
    pub quads: Vec<TextQuad>,
    pub fill: Option<Vec<f64>>,
    pub overlay_text: Option<String>,
}

impl CoverMark {
    pub fn from_rect(
        page: usize,
        rect: Rect,
        fill: Option<Vec<f64>>,
        overlay_text: Option<String>,
    ) -> CoverMark {
        CoverMark {
            page,
            quads: vec![TextQuad::new(
                rect.left,
                rect.bottom,
                rect.right,
                rect.bottom,
                rect.right,
                rect.top,
                rect.left,
                rect.top,
            )],
            fill,
            overlay_text,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoverOptions {
    /// Colour for marks that give none; black when none.
    pub fill: Option<Vec<f64>>,
    /// Text drawn on marks that give none.
    pub overlay_text: Option<String>,
    /// Repeat the overlay text across the mark instead of drawing it once.
    pub repeat_overlay: bool,
    pub font_family: String,
}

impl Default for CoverOptions {
    fn default() -> Self {
        CoverOptions {
            fill: None,
            overlay_text: None,
            repeat_overlay: false,
            font_family: "Helvetica".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoverError {
    /// The file's permissions do not let the user change its contents.
    Permission,
    /// The overlay text needs a font that cannot be found.
    NoFont,
    /// The page has content, annotations or form fields to take out first; this layer only covers.
    NeedsRemoval(usize),
    /// The mark (by position in the list) is on a page the file does not have, or has no quad or a quad that is not a
    /// finite shape, so nothing was covered.
    Unplaceable(usize),
    /// The file has no object numbers left, or cannot be written.
    Full,
}

impl From<ReadError> for CoverError {
    fn from(_: ReadError) -> Self {
        CoverError::Full
    }
}

/// The output: always a new file written whole, with no earlier revision in it.
#[derive(Debug, Clone)]
pub struct Covered {
    pub bytes: Vec<u8>,
    /// The pages (from 0) that were covered.
    pub pages: Vec<usize>,
    /// Code points of the overlay text the font has no glyph for; they are drawn blank.
    pub missing: Vec<i64>,
}

// Hands the first document's own handler to the copy made from it, which was written with that handler.
struct Same(Arc<dyn Security>);

impl SecurityOpener for Same {
    fn open(&self, _: &Dict, _: &[u8]) -> Result<Option<Arc<dyn Security>>, ReadError> {
        Ok(Some(self.0.clone()))
    }
}

/// The corners of a quad in order round their centre, which is the polygon the cover is drawn as.
pub fn area_points(q: &TextQuad) -> [(f64, f64); 4] {
    let mut corners = [(q.x0, q.y0), (q.x1, q.y1), (q.x2, q.y2), (q.x3, q.y3)];
    let cx = corners.iter().map(|p| p.0).sum::<f64>() / 4.0;
    let cy = corners.iter().map(|p| p.1).sum::<f64>() / 4.0;
    corners.sort_by(|a, b| {
        (a.1 - cy)
            .atan2(a.0 - cx)
            .total_cmp(&(b.1 - cy).atan2(b.0 - cx))
    });
    corners
}

fn fill_of(mark: &CoverMark, options: &CoverOptions) -> Vec<f64> {
    let usable = |c: &Option<Vec<f64>>| c.clone().filter(|c| matches!(c.len(), 1 | 3 | 4));
    usable(&mark.fill)
        .or_else(|| usable(&options.fill))
        .unwrap_or_else(|| vec![0.0])
}

fn is_dark(c: &[f64]) -> bool {
    match c.len() {
        1 => c[0] < 0.5,
        3 => 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2] < 0.5,
        _ => 1.0 - (0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2] + c[3]).min(1.0) < 0.5,
    }
}

fn color(w: &mut ContentWriter, c: &[f64]) {
    match c.len() {
        1 => w.fill_gray(c[0]),
        3 => w.fill_rgb(c[0], c[1], c[2]),
        _ => w.fill_cmyk(c[0], c[1], c[2], c[3]),
    };
}

fn polygon(points: &[(f64, f64)]) -> String {
    let mut path = String::new();
    for (i, p) in points.iter().enumerate() {
        path.push_str(&format!(
            "{} {} {}\n",
            Number::from_f64(p.0).text(),
            Number::from_f64(p.1).text(),
            if i == 0 { "m" } else { "l" }
        ));
    }
    path.push_str("h\n");
    path
}

/// What goes on a page in place of what was removed: the fill, and the overlay text.
pub fn overlay(
    marks: &[&CoverMark],
    options: &CoverOptions,
    font: Option<&DrawFont>,
    font_name: &str,
) -> Vec<u8> {
    overlay_drawn(marks, options, font, font_name).0
}

/// As `overlay`, and the text of each line of overlay text that was drawn, one for each quad it went on.
pub fn overlay_drawn(
    marks: &[&CoverMark],
    options: &CoverOptions,
    font: Option<&DrawFont>,
    font_name: &str,
) -> (Vec<u8>, Vec<String>) {
    let mut drawn = Vec::new();
    let mut w = ContentWriter::new();
    w.save();
    for mark in marks {
        let fill = fill_of(mark, options);
        color(&mut w, &fill);
        for q in &mark.quads {
            w.raw((polygon(&area_points(q)) + "f").as_bytes());
        }
        let text = mark.overlay_text.as_ref().or(options.overlay_text.as_ref());
        let (Some(font), Some(text)) = (font, text.filter(|t| !t.is_empty())) else {
            continue;
        };
        for q in &mark.quads {
            drawn.extend(draw_text(
                &mut w,
                q,
                text,
                options.repeat_overlay,
                font,
                font_name,
                is_dark(&fill),
            ));
        }
    }
    w.restore();
    (w.into_bytes(), drawn)
}

fn draw_text(
    w: &mut ContentWriter,
    q: &TextQuad,
    text: &str,
    repeat: bool,
    font: &DrawFont,
    font_name: &str,
    on_dark: bool,
) -> Option<String> {
    let width = ((q.x1 - q.x0).powi(2) + (q.y1 - q.y0).powi(2)).sqrt();
    let height = ((q.x3 - q.x0).powi(2) + (q.y3 - q.y0).powi(2)).sqrt();
    if width < 1.0 || height < 1.0 {
        return None;
    }
    let mut size = (height * 0.6).clamp(1.0, MAX_SIZE);
    let natural = font.width(text, size);
    if natural > width * 0.98 {
        size *= width * 0.98 / natural;
    }
    if size < MIN_SIZE {
        return None;
    }
    let mut line = text.to_string();
    if repeat {
        let times = (width * 0.98 / font.width(&format!("{text} "), size)) as usize;
        if times > 1 {
            line = vec![text; times.min(100_000)].join(" ");
        }
    }
    let drawn = font.width(&line, size);
    let (ux, uy) = ((q.x1 - q.x0) / width, (q.y1 - q.y0) / width);
    let dx = (width - drawn) / 2.0;
    let dy = height / 2.0 - size * (font.ascent + font.descent) / 2.0;
    w.begin_text().font(font_name, size);
    w.fill_gray(if on_dark { 1.0 } else { 0.0 });
    w.text_matrix([
        ux,
        uy,
        -uy,
        ux,
        q.x0 + dx * ux - dy * uy,
        q.y0 + dx * uy + dy * ux,
    ]);
    show(w, font, &line, size);
    w.end_text();
    Some(line)
}

// The overlay goes after the page in a clean state, whatever the page leaves open (ISO 32000-1 8.4.2).
pub(crate) fn enclose(content: &[u8], overlay: &[u8]) -> Vec<u8> {
    let operations = parse_content(content);
    // Operands with no operator after them, or a string never closed, would swallow what follows.
    let content = &content[..operations.last().map_or(0, |o| o.end)];
    let (mut depth, mut lowest, mut marked) = (0i64, 0i64, 0usize);
    let mut text = false;
    for op in &operations {
        match op.operator.as_str() {
            "q" => depth += 1,
            "Q" => {
                depth -= 1;
                lowest = lowest.min(depth);
            }
            "BT" => text = true,
            "ET" => text = false,
            "BMC" | "BDC" => marked += 1,
            "EMC" => marked = marked.saturating_sub(1),
            _ => {}
        }
    }
    let opened = (1 - lowest).clamp(1, MAX_OPEN_Q as i64);
    let mut head = ContentWriter::new();
    for _ in 0..opened {
        head.save();
    }
    let mut tail = ContentWriter::new();
    if text {
        tail.end_text();
    }
    for _ in 0..marked.min(MAX_OPEN_Q) {
        tail.end_marked();
    }
    for _ in 0..(opened + depth).clamp(0, MAX_OPEN_Q as i64) {
        tail.restore();
    }
    let mut out = head.into_bytes();
    out.extend_from_slice(content);
    out.push(b'\n');
    out.extend(tail.into_bytes());
    out.extend_from_slice(overlay);
    out
}

// A page with nothing to take out: no content that paints, no annotations.
fn is_blank(work: &mut Document, page: &Page) -> bool {
    if !parse_content(&page.contents(work)).is_empty() {
        return false;
    }
    let dict = page.dict(work);
    match dict
        .get("Annots")
        .and_then(|a| work.resolve(a).map(|v| v.into_shared()))
        .as_deref()
    {
        Some(Object::Array(items)) => items.is_empty(),
        Some(_) | None => true,
    }
}

/// Covers the marks and returns the new file. The document is not changed in any case: a refused call, and an
/// accepted one, leave it as it was, and the result is written whole (`Document::save_rewrite`), since an earlier
/// revision of the same file would still hold what was covered. An encrypted file is written with its own encryption.
pub fn paint(
    doc: &mut Document,
    marks: &[CoverMark],
    options: &CoverOptions,
    fonts: Option<&dyn FontSource>,
) -> Result<Covered, CoverError> {
    if !can_modify(doc) {
        return Err(CoverError::Permission);
    }
    let count = doc.pages().len();
    // A mark that cannot be placed is an error: dropping it would leave something the person marked uncovered while the
    // call says it is done.
    for (i, m) in marks.iter().enumerate() {
        let finite = m.quads.iter().all(|q| {
            [q.x0, q.y0, q.x1, q.y1, q.x2, q.y2, q.x3, q.y3]
                .iter()
                .all(|v| v.is_finite())
        });
        if m.page >= count || m.quads.is_empty() || !finite {
            return Err(CoverError::Unplaceable(i));
        }
    }
    let chosen: Vec<CoverMark> = marks.to_vec();

    let security = doc.security().cloned();
    let copy = doc.save_rewrite(&SaveOptions {
        security: security.clone(),
        ..SaveOptions::default()
    })?;
    let opener = security
        .clone()
        .map(|s| Box::new(Same(s)) as Box<dyn SecurityOpener>);
    let mut work = Document::open_with(copy.bytes, Box::new(StandardFilters), opener)?;

    let mut pages: Vec<usize> = chosen.iter().map(|m| m.page).collect();
    pages.sort_unstable();
    pages.dedup();
    let list = work.pages();
    for &index in &pages {
        if !is_blank(&mut work, &list[index]) {
            return Err(CoverError::NeedsRemoval(index));
        }
    }

    let mut texts: Vec<String> = chosen
        .iter()
        .filter_map(|m| {
            m.overlay_text
                .clone()
                .or_else(|| options.overlay_text.clone())
        })
        .filter(|t| !t.is_empty())
        .collect();
    let mut font = None;
    if !texts.is_empty() {
        // The repeats are joined with a space that may not be in any text.
        if options.repeat_overlay {
            texts.push(" ".into());
        }
        font = Some(
            Embedder::new(fonts)
                .add(
                    &mut work,
                    &options.font_family,
                    FontStyles::BOLD,
                    &texts,
                    false,
                )
                .ok_or(CoverError::NoFont)?,
        );
    }

    for &index in &pages {
        let page = &list[index];
        let here: Vec<&CoverMark> = chosen.iter().filter(|m| m.page == index).collect();
        let wants_text = here.iter().any(|m| {
            m.overlay_text
                .as_ref()
                .or(options.overlay_text.as_ref())
                .is_some_and(|t| !t.is_empty())
        });
        let mut name = String::new();
        let mut fresh = Dict::new();
        if let (true, Some(font)) = (wants_text, &font) {
            name = resources::add(
                &mut work,
                &mut fresh,
                "Font",
                Object::Ref(font.reference()),
                "RdF",
            );
        }
        let content = enclose(&[], &overlay(&here, options, font.as_ref(), &name));
        let stored = work.add(Object::Stream(Stream::in_memory(
            {
                let mut d = Dict::new();
                d.insert("Filter", Object::name("FlateDecode"));
                d
            },
            miniz_oxide::deflate::compress_to_vec_zlib(&content, 6),
        )))?;
        let number = page.reference.number;
        let mut dict = page.dict(&mut work);
        // Everything the blank page listed is gone, so what it keeps is what the cover paints.
        dict.insert("Resources", Object::Dict(fresh));
        dict.insert("Contents", Object::Ref(stored));
        let keep: Vec<_> = dict
            .entries()
            .iter()
            .map(|(k, _)| k.text())
            .filter(|k| !PAGE_KEYS.contains(&k.as_str()))
            .collect();
        for key in keep {
            dict.remove(&key);
        }
        if let Some(Object::Dict(slot)) = work.get_mut(number) {
            *slot = dict;
        }
    }

    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|_| CoverError::Full)?;
    let bytes = work
        .save_rewrite(&SaveOptions {
            security: work.security().cloned(),
            // An open file gets an /ID of its own, so that it is not tied to the original; an encrypted one keeps its
            // own, which its keys are made from.
            document_id: security.is_none().then(|| id.to_vec()),
            ..SaveOptions::default()
        })?
        .bytes;
    Ok(Covered {
        bytes,
        pages,
        missing: font.map(|f| f.missing().to_vec()).unwrap_or_default(),
    })
}
