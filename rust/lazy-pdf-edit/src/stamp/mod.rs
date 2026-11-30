//! Watermarks, backgrounds, headers, footers and Bates numbers added to a document as page content, and found again.
//! Everything a run adds is marked as an artifact (ISO 32000-1 14.8.2.2) and as that run's own through a /LazyPDF key
//! in the content streams, so `list`, `update` and `remove` work on it later, in the same session or after a save. A
//! run is one id across the pages it covers. Nothing is saved here; the caller saves the document.

mod canvas;
mod date;
mod layers;
mod streams;
mod tokens;

use std::collections::BTreeSet;

use lazy_pdf_annots::pdf_date::PdfDate;
use lazy_pdf_embed::{DrawFont, Embedder, FontSource, FontStyles, replace_line_endings, show};
use lazy_pdf_syntax::{Dict, Document, Object, Page, ReadError};

use crate::resources;
use canvas::Canvas;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StampColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl StampColor {
    pub const BLACK: StampColor = StampColor {
        r: 0.0,
        g: 0.0,
        b: 0.0,
    };

    pub fn gray(level: f64) -> StampColor {
        StampColor {
            r: level,
            g: level,
            b: level,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampAnchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampKind {
    Watermark,
    Background,
    HeaderFooter,
    Bates,
}

impl StampKind {
    pub fn name(self) -> &'static str {
        match self {
            StampKind::Watermark => "Watermark",
            StampKind::Background => "Background",
            StampKind::HeaderFooter => "HeaderFooter",
            StampKind::Bates => "Bates",
        }
    }

    // The name as written; a number or a list is not one.
    fn from_name(name: &str) -> Option<StampKind> {
        [
            StampKind::Watermark,
            StampKind::Background,
            StampKind::HeaderFooter,
            StampKind::Bates,
        ]
        .into_iter()
        .find(|k| k.name() == name)
    }
}

/// A text laid over or under the page. Sizes and offsets are display points of the page as shown (rotation applied, y
/// down); `pages` are 0-based indices, none for every page.
#[derive(Debug, Clone)]
pub struct WatermarkSpec {
    /// The text, lines separated by a line ending.
    pub text: String,
    pub font_family: String,
    pub font_style: FontStyles,
    pub color: StampColor,
    pub opacity: f64,
    /// Degrees counter-clockwise as seen, about the centre of the watermark.
    pub rotation: f64,
    /// The width of the watermark, unrotated, as a fraction of the page width.
    pub scale: f64,
    pub anchor: StampAnchor,
    /// Moves it right and down from the anchor.
    pub offset_x: f64,
    pub offset_y: f64,
    pub behind: bool,
    /// When set, the watermark is optional content under this name, so a viewer can switch it off.
    pub layer_name: Option<String>,
    pub pages: Option<Vec<usize>>,
}

impl Default for WatermarkSpec {
    fn default() -> Self {
        WatermarkSpec {
            text: String::new(),
            font_family: "Helvetica".into(),
            font_style: FontStyles::new(true, false),
            color: StampColor::gray(0.5),
            opacity: 0.3,
            rotation: 0.0,
            scale: 0.6,
            anchor: StampAnchor::Center,
            offset_x: 0.0,
            offset_y: 0.0,
            behind: false,
            layer_name: None,
            pages: None,
        }
    }
}

/// A colour behind the page content.
#[derive(Debug, Clone)]
pub struct BackgroundSpec {
    pub color: StampColor,
    pub opacity: f64,
    pub layer_name: Option<String>,
    pub pages: Option<Vec<usize>>,
}

impl BackgroundSpec {
    pub fn new(color: StampColor) -> BackgroundSpec {
        BackgroundSpec {
            color,
            opacity: 1.0,
            layer_name: None,
            pages: None,
        }
    }
}

/// Bates numbers (a running number with a prefix and suffix) for the pages of a batch of documents. The number of
/// the first page stamped is `start`.
#[derive(Debug, Clone)]
pub struct BatesSpec {
    pub prefix: String,
    pub suffix: String,
    pub digits: i64,
    pub start: i64,
}

impl BatesSpec {
    pub fn new(prefix: &str, suffix: &str, digits: i64, start: i64) -> BatesSpec {
        BatesSpec {
            prefix: prefix.into(),
            suffix: suffix.into(),
            digits,
            start,
        }
    }

    pub fn format(&self, number: i64) -> String {
        let digits = self.digits.clamp(1, 18) as usize;
        let sign = if number < 0 { "-" } else { "" };
        format!(
            "{}{sign}{:0digits$}{}",
            self.prefix,
            number.unsigned_abs(),
            self.suffix
        )
    }
}

/// The three slots of a header or a footer. Text may hold {page}, {pages}, {date} or {date:format}, {file} and
/// {bates}; anything else, a brace included, stays as typed.
#[derive(Debug, Clone, Default)]
pub struct HeaderFooterBand {
    pub left: String,
    pub center: String,
    pub right: String,
}

impl HeaderFooterBand {
    pub fn new(left: &str, center: &str, right: &str) -> HeaderFooterBand {
        HeaderFooterBand {
            left: left.into(),
            center: center.into(),
            right: right.into(),
        }
    }

    fn slots(&self) -> [&str; 3] {
        [&self.left, &self.center, &self.right]
    }
}

#[derive(Debug, Clone)]
pub struct HeaderFooterSpec {
    pub header: HeaderFooterBand,
    pub footer: HeaderFooterBand,
    /// Used on even pages (the 2nd, 4th...) in place of the header; none means the same as `header`.
    pub even_header: Option<HeaderFooterBand>,
    pub even_footer: Option<HeaderFooterBand>,
    pub font_family: String,
    pub font_style: FontStyles,
    pub font_size: f64,
    pub color: StampColor,
    pub margin_x: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    /// The number {page} shows on the first page of the document.
    pub start_number: i64,
    /// The date {date} shows; there is no clock here, the app passes it in. Without one it reads 0001-01-01.
    pub date: Option<PdfDate>,
    pub date_format: String,
    /// What {file} shows.
    pub file_name: String,
    /// What {bates} shows; the stamped pages are numbered in document order.
    pub bates: Option<BatesSpec>,
    pub pages: Option<Vec<usize>>,
}

impl Default for HeaderFooterSpec {
    fn default() -> Self {
        HeaderFooterSpec {
            header: HeaderFooterBand::default(),
            footer: HeaderFooterBand::default(),
            even_header: None,
            even_footer: None,
            font_family: "Helvetica".into(),
            font_style: FontStyles::REGULAR,
            font_size: 10.0,
            color: StampColor::BLACK,
            margin_x: 36.0,
            margin_top: 36.0,
            margin_bottom: 36.0,
            start_number: 1,
            date: None,
            date_format: "yyyy-MM-dd".into(),
            file_name: String::new(),
            bates: None,
            pages: None,
        }
    }
}

/// What one stamp run did. `next_bates` is where the next document of a batch starts, 0 without Bates numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct StampRun {
    pub id: i64,
    pub pages: usize,
    pub next_bates: i64,
    pub missing: Vec<i64>,
}

/// A run found in the file. `pages` are the 0-based pages carrying it.
#[derive(Debug, Clone, PartialEq)]
pub struct StampInfo {
    pub id: i64,
    pub kind: StampKind,
    pub label: Option<String>,
    pub behind: bool,
    pub pages: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StampError {
    /// No font can draw the text.
    NoFont,
    /// The stamp has no text.
    NeedsContent,
    /// The file has no object numbers left.
    Full,
    /// A page's content ends inside a string or an operation, which would swallow the stamp.
    Unfinished(usize),
    /// The file's permissions do not let the user change its contents.
    Permission,
}

impl From<ReadError> for StampError {
    fn from(_: ReadError) -> Self {
        StampError::Full
    }
}

/// Stamps a document. `fonts` is where font files come from for text a Standard 14 font cannot draw.
pub struct Stamper<'a> {
    fonts: Option<&'a dyn FontSource>,
}

impl<'a> Stamper<'a> {
    pub fn new(fonts: Option<&'a dyn FontSource>) -> Stamper<'a> {
        Stamper { fonts }
    }

    pub fn add_watermark(
        &self,
        doc: &mut Document,
        spec: &WatermarkSpec,
    ) -> Result<StampRun, StampError> {
        let id = next_id(doc);
        self.watermark(doc, id, spec)
    }

    pub fn add_background(
        &self,
        doc: &mut Document,
        spec: &BackgroundSpec,
    ) -> Result<StampRun, StampError> {
        let id = next_id(doc);
        self.background(doc, id, spec)
    }

    pub fn add_header_footer(
        &self,
        doc: &mut Document,
        spec: &HeaderFooterSpec,
    ) -> Result<StampRun, StampError> {
        let id = next_id(doc);
        self.header_footer(doc, id, spec)
    }

    /// Replaces run `id` with a new one under the same id; adds it when there is no such run.
    pub fn update_watermark(
        &self,
        doc: &mut Document,
        id: i64,
        spec: &WatermarkSpec,
    ) -> Result<StampRun, StampError> {
        self.replace(doc, id, |s, d, i| s.watermark(d, i, spec))
    }

    pub fn update_background(
        &self,
        doc: &mut Document,
        id: i64,
        spec: &BackgroundSpec,
    ) -> Result<StampRun, StampError> {
        self.replace(doc, id, |s, d, i| s.background(d, i, spec))
    }

    pub fn update_header_footer(
        &self,
        doc: &mut Document,
        id: i64,
        spec: &HeaderFooterSpec,
    ) -> Result<StampRun, StampError> {
        self.replace(doc, id, |s, d, i| s.header_footer(d, i, spec))
    }

    /// The runs on the document, by id.
    pub fn list(&self, doc: &mut Document) -> Vec<StampInfo> {
        let pages = doc.pages();
        collect(doc, &pages)
    }

    pub fn list_page(&self, doc: &mut Document, page: &Page) -> Vec<StampInfo> {
        collect(doc, std::slice::from_ref(page))
    }

    /// Takes a run off every page; returns the number of pages it was on.
    pub fn remove(&self, doc: &mut Document, id: i64) -> Result<usize, StampError> {
        permitted(doc)?;
        Ok(remove(doc, id))
    }

    /// Removes every run; returns how many there were.
    pub fn remove_all(&self, doc: &mut Document) -> Result<usize, StampError> {
        permitted(doc)?;
        let ids: Vec<i64> = self.list(doc).iter().map(|s| s.id).collect();
        for id in &ids {
            remove(doc, *id);
        }
        Ok(ids.len())
    }

    // The new run is tried under a spare id first, so that a spec that cannot be drawn leaves the old run alone.
    fn replace(
        &self,
        doc: &mut Document,
        id: i64,
        add: impl Fn(&Self, &mut Document, i64) -> Result<StampRun, StampError>,
    ) -> Result<StampRun, StampError> {
        let probe = next_id(doc);
        if let Err(e) = add(self, doc, probe) {
            remove(doc, probe);
            return Err(e);
        }
        remove(doc, probe);
        remove(doc, id);
        add(self, doc, id)
    }

    fn font(
        &self,
        doc: &mut Document,
        family: &str,
        style: FontStyles,
        texts: &[String],
    ) -> Result<DrawFont, StampError> {
        Embedder::new(self.fonts)
            .add(doc, family, style, texts, false)
            .ok_or(StampError::NoFont)
    }

    fn watermark(
        &self,
        doc: &mut Document,
        id: i64,
        spec: &WatermarkSpec,
    ) -> Result<StampRun, StampError> {
        permitted(doc)?;
        if spec.text.is_empty() {
            return Err(StampError::NeedsContent);
        }
        let targets = targets(doc, spec.pages.as_deref());
        if !spec.behind {
            check_ends(doc, &targets)?;
        }
        let font = if targets.is_empty() {
            None
        } else {
            Some(self.font(
                doc,
                &spec.font_family,
                spec.font_style,
                std::slice::from_ref(&spec.text),
            )?)
        };
        let layer = match spec.layer_name.as_deref().filter(|n| !n.is_empty()) {
            Some(name) => Some(layers::add(doc, id, name)?),
            None => None,
        };
        let state = opacity(doc, spec.opacity)?;
        let normal = replace_line_endings(&spec.text, "\n");
        let lines: Vec<&str> = normal.split('\n').collect();
        let one_line = replace_line_endings(&spec.text, " ");
        let units: Vec<u16> = one_line.encode_utf16().take(64).collect();
        let label = String::from_utf16_lossy(&units);

        let pages = doc.pages();
        for &index in &targets {
            let page = &pages[index];
            let mut canvas = Canvas::new(doc, page, id, layer.is_some());
            let mut width = spec.scale * canvas.width;
            let mut size = 0.0;
            let mut height = 0.0;
            if let Some(font) = &font {
                let widest = lines
                    .iter()
                    .map(|l| font.width(l, 100.0))
                    .fold(f64::MIN, f64::max);
                size = if widest > 0.0 {
                    (width / widest * 100.0).clamp(1.0, 1000.0)
                } else {
                    12.0
                };
                width = widest * size / 100.0;
                height = (lines.len() as f64 - 1.0) * font.line_height(size)
                    + (font.ascent - font.descent) * size;
            }
            let (x, y) = anchored(spec.anchor, &canvas, width, height);
            let (x, y) = (x + spec.offset_x, y - spec.offset_y);

            canvas.begin_artifact("Pagination", Some("Watermark"), None);
            canvas
                .writer
                .save()
                .concat(canvas::place(x, y, width, height, spec.rotation));
            if state.is_some() {
                canvas.writer.graphics_state(&streams::state_name(id));
            }
            if let Some(font) = &font {
                canvas
                    .writer
                    .fill_rgb(spec.color.r, spec.color.g, spec.color.b)
                    .begin_text()
                    .font(&streams::font_name(id), size);
                for (i, line) in lines.iter().enumerate() {
                    let baseline = height - font.ascent * size - i as f64 * font.line_height(size);
                    let left = (width - font.width(line, size)) / 2.0;
                    canvas
                        .writer
                        .text_matrix([1.0, 0.0, 0.0, 1.0, left, baseline]);
                    show(&mut canvas.writer, font, line, size);
                }
                canvas.writer.end_text();
            }
            canvas.writer.restore();
            canvas.end_artifact();
            finish(
                doc,
                page,
                canvas,
                id,
                StampKind::Watermark,
                Some(&label),
                spec.behind,
                Resources {
                    font: font.as_ref().map(|f| f.reference()),
                    state,
                    layer,
                },
            )?;
        }
        Ok(StampRun {
            id,
            pages: targets.len(),
            next_bates: 0,
            missing: font.map(|f| f.missing().to_vec()).unwrap_or_default(),
        })
    }

    fn background(
        &self,
        doc: &mut Document,
        id: i64,
        spec: &BackgroundSpec,
    ) -> Result<StampRun, StampError> {
        permitted(doc)?;
        let targets = targets(doc, spec.pages.as_deref());
        let layer = match spec.layer_name.as_deref().filter(|n| !n.is_empty()) {
            Some(name) => Some(layers::add(doc, id, name)?),
            None => None,
        };
        let state = opacity(doc, spec.opacity)?;
        let pages = doc.pages();
        for &index in &targets {
            let page = &pages[index];
            let mut canvas = Canvas::new(doc, page, id, layer.is_some());
            let (w, h) = (canvas.width, canvas.height);
            let bounds = page.crop_box(doc);
            canvas.begin_artifact("Background", None, Some(bounds));
            canvas.writer.save();
            if state.is_some() {
                canvas.writer.graphics_state(&streams::state_name(id));
            }
            let c = spec.color;
            canvas
                .writer
                .fill_rgb(c.r, c.g, c.b)
                .rect(0.0, 0.0, w, h)
                .fill();
            canvas.writer.restore();
            canvas.end_artifact();
            finish(
                doc,
                page,
                canvas,
                id,
                StampKind::Background,
                None,
                true,
                Resources {
                    font: None,
                    state,
                    layer,
                },
            )?;
        }
        Ok(StampRun {
            id,
            pages: targets.len(),
            next_bates: 0,
            missing: Vec::new(),
        })
    }

    fn header_footer(
        &self,
        doc: &mut Document,
        id: i64,
        spec: &HeaderFooterSpec,
    ) -> Result<StampRun, StampError> {
        permitted(doc)?;
        let targets = targets(doc, spec.pages.as_deref());
        check_ends(doc, &targets)?;
        let page_count = doc.pages().len() as i64;
        let mut slots: Vec<(usize, Vec<String>)> = Vec::new();
        for &index in &targets {
            let even = index % 2 == 1;
            let header = if even {
                spec.even_header.as_ref().unwrap_or(&spec.header)
            } else {
                &spec.header
            };
            let footer = if even {
                spec.even_footer.as_ref().unwrap_or(&spec.footer)
            } else {
                &spec.footer
            };
            let values = tokens::Values {
                page: spec.start_number + index as i64,
                pages: spec.start_number + page_count - 1,
                bates: spec
                    .bates
                    .as_ref()
                    .map(|b| b.format(b.start.saturating_add(slots.len() as i64)))
                    .unwrap_or_default(),
                spec,
            };
            let texts: Vec<String> = header
                .slots()
                .into_iter()
                .chain(footer.slots())
                .map(|t| tokens::expand(t, &values))
                .collect();
            if texts.iter().any(|t| !t.is_empty()) {
                slots.push((index, texts));
            }
        }
        if slots.is_empty() {
            return Ok(StampRun {
                id,
                pages: 0,
                next_bates: spec.bates.as_ref().map_or(0, |b| b.start),
                missing: Vec::new(),
            });
        }

        let all: Vec<String> = slots.iter().flat_map(|s| s.1.iter().cloned()).collect();
        let font = self.font(doc, &spec.font_family, spec.font_style, &all)?;
        let size = spec.font_size;
        let label: Vec<&str> = spec
            .header
            .slots()
            .into_iter()
            .chain(spec.footer.slots())
            .filter(|t| !t.is_empty())
            .collect();
        let label = label.join(" | ");
        let kind = if spec.bates.is_none() {
            StampKind::HeaderFooter
        } else {
            StampKind::Bates
        };

        let pages = doc.pages();
        for (index, texts) in &slots {
            let page = &pages[*index];
            let mut canvas = Canvas::new(doc, page, id, false);
            canvas
                .writer
                .fill_rgb(spec.color.r, spec.color.g, spec.color.b);
            let top = canvas.height - spec.margin_top - font.ascent * size;
            let bottom = spec.margin_bottom - font.descent * size;
            draw_band(
                &mut canvas,
                id,
                &font,
                size,
                spec.margin_x,
                top,
                &texts[..3],
                "Header",
            );
            draw_band(
                &mut canvas,
                id,
                &font,
                size,
                spec.margin_x,
                bottom,
                &texts[3..],
                "Footer",
            );
            finish(
                doc,
                page,
                canvas,
                id,
                kind,
                Some(&label),
                false,
                Resources {
                    font: Some(font.reference()),
                    state: None,
                    layer: None,
                },
            )?;
        }
        Ok(StampRun {
            id,
            pages: slots.len(),
            next_bates: spec
                .bates
                .as_ref()
                .map_or(0, |b| b.start.saturating_add(slots.len() as i64)),
            missing: font.missing().to_vec(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_band(
    canvas: &mut Canvas,
    id: i64,
    font: &DrawFont,
    size: f64,
    margin_x: f64,
    baseline: f64,
    texts: &[String],
    subtype: &str,
) {
    if texts.iter().all(|t| t.is_empty()) {
        return;
    }
    canvas.begin_artifact("Pagination", Some(subtype), None);
    canvas
        .writer
        .begin_text()
        .font(&streams::font_name(id), size);
    for (i, text) in texts.iter().enumerate() {
        if text.is_empty() {
            continue;
        }
        let width = font.width(text, size);
        let x = match i {
            0 => margin_x,
            1 => (canvas.width - width) / 2.0,
            _ => canvas.width - margin_x - width,
        };
        canvas.writer.text_matrix([1.0, 0.0, 0.0, 1.0, x, baseline]);
        show(&mut canvas.writer, font, text, size);
    }
    canvas.writer.end_text();
    canvas.end_artifact();
}

fn anchored(anchor: StampAnchor, canvas: &Canvas, width: f64, height: f64) -> (f64, f64) {
    let at = anchor as usize;
    let (column, row) = (at % 3, at / 3);
    let x = match column {
        0 => 0.0,
        1 => (canvas.width - width) / 2.0,
        _ => canvas.width - width,
    };
    let y = match row {
        0 => canvas.height - height,
        1 => (canvas.height - height) / 2.0,
        _ => 0.0,
    };
    (x, y)
}

struct Resources {
    font: Option<lazy_pdf_syntax::Ref>,
    state: Option<lazy_pdf_syntax::Ref>,
    layer: Option<lazy_pdf_syntax::Ref>,
}

// Puts what the page's content refers to under the run's names and adds the content.
#[allow(clippy::too_many_arguments)]
fn finish(
    doc: &mut Document,
    page: &Page,
    canvas: Canvas,
    id: i64,
    kind: StampKind,
    label: Option<&str>,
    behind: bool,
    used: Resources,
) -> Result<(), StampError> {
    resources::edit(doc, page, |doc, res| {
        if let Some(font) = used.font {
            resources::register(doc, res, "Font", &streams::font_name(id), Object::Ref(font));
        }
        if let Some(state) = used.state {
            resources::register(
                doc,
                res,
                "ExtGState",
                &streams::state_name(id),
                Object::Ref(state),
            );
        }
        if let Some(layer) = used.layer {
            resources::register(
                doc,
                res,
                "Properties",
                &streams::layer_resource_name(id),
                Object::Ref(layer),
            );
        }
    });
    streams::add(doc, page, canvas.into_bytes(), id, kind, label, behind)?;
    Ok(())
}

fn opacity(doc: &mut Document, opacity: f64) -> Result<Option<lazy_pdf_syntax::Ref>, StampError> {
    if opacity >= 1.0 {
        return Ok(None);
    }
    let mut state = Dict::new();
    state.insert("Type", Object::name("ExtGState"));
    let level = Object::real(opacity.max(0.0));
    state.insert("CA", level.clone());
    state.insert("ca", level);
    Ok(Some(doc.add(Object::Dict(state))?))
}

fn check_ends(doc: &mut Document, targets: &[usize]) -> Result<(), StampError> {
    let pages = doc.pages();
    for &index in targets {
        let data = pages[index].contents(doc);
        if crate::resources::unfinished_tail(&data).is_some() {
            return Err(StampError::Unfinished(index));
        }
    }
    Ok(())
}

fn targets(doc: &mut Document, pages: Option<&[usize]>) -> Vec<usize> {
    let count = doc.pages().len();
    match pages {
        None => (0..count).collect(),
        Some(list) => {
            let set: BTreeSet<usize> = list.iter().copied().filter(|&i| i < count).collect();
            set.into_iter().collect()
        }
    }
}

fn next_id(doc: &mut Document) -> i64 {
    let mut used = BTreeSet::new();
    for page in doc.pages().iter() {
        used.extend(streams::scan(doc, page).into_iter().map(|f| f.id));
    }
    streams::spare(&used)
}

fn collect(doc: &mut Document, pages: &[Page]) -> Vec<StampInfo> {
    let mut runs: std::collections::BTreeMap<i64, StampInfo> = std::collections::BTreeMap::new();
    for page in pages {
        for found in streams::scan(doc, page) {
            runs.entry(found.id)
                .or_insert_with(|| StampInfo {
                    id: found.id,
                    kind: found.kind,
                    label: found.label.clone(),
                    behind: found.behind,
                    pages: Vec::new(),
                })
                .pages
                .push(page.index);
        }
    }
    runs.into_values().collect()
}

fn remove(doc: &mut Document, id: i64) -> usize {
    let mut count = 0;
    let mut uses = streams::count_uses(doc);
    let pages = doc.pages();
    for page in pages.iter() {
        if !streams::remove(doc, page, id, &mut uses) {
            continue;
        }
        streams::remove_resources(doc, page, id);
        count += 1;
    }
    layers::remove(doc, id);
    count
}

fn permitted(doc: &Document) -> Result<(), StampError> {
    if lazy_pdf_annots::annotation::can_modify(doc) {
        Ok(())
    } else {
        Err(StampError::Permission)
    }
}
