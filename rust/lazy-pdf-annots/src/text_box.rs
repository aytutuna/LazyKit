//! Free text boxes and text stamps: the appearance drawn from the annotation's keys, with the text broken into lines by
//! the fonts that draw it. The fonts come from the font source of `Fonts`; text no Standard 14 font shows is set in an
//! embedded font.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use lazy_pdf_embed::{DrawFont, Embedder, FontSource, FontStyles, needs_bidi, show, show_run};
use lazy_pdf_syntax::{Document, Rect};
use lazy_pdf_text::BidiParagraph;

use crate::annotation::Annotation;
use crate::border::BorderStyle;
use crate::builder::{self, BLACK, draw_ending, points};
use crate::canvas::Canvas;
use crate::default_appearance;
use crate::rich::{self, TextFormat, TextRun};

const TEXT_PADDING: f64 = 2.0;
const MAX_LINES: usize = 5_000;

/// No font can draw the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoFont;

/// Where fonts for text that Standard 14 cannot draw (Turkish ğ, ş, ı) come from, and the characters no font could
/// draw since they were last taken.
pub struct Fonts<'a> {
    source: Option<&'a dyn FontSource>,
    undrawn: BTreeSet<u32>,
}

impl<'a> Fonts<'a> {
    pub fn new(source: Option<&'a dyn FontSource>) -> Fonts<'a> {
        Fonts {
            source,
            undrawn: BTreeSet::new(),
        }
    }

    /// The characters no font could draw in the free text, stamps and redraws since the last call, once each in code
    /// point order; they are left blank. Clears them.
    pub fn take_undrawn(&mut self) -> String {
        std::mem::take(&mut self.undrawn)
            .into_iter()
            .filter_map(char::from_u32)
            .collect()
    }

    // The font for a format, chosen and built but not written into the document, so that text no font can show leaves
    // the file as it was. The fonts of a call are kept in the order they were first asked for.
    fn font_for(
        &mut self,
        format: &TextFormat,
        texts: &[String],
        cache: &mut FontCache,
    ) -> Result<Arc<DrawFont>, NoFont> {
        let style = FontStyles::new(format.bold, format.italic);
        let key = (format.family.clone(), style);
        if let Some((_, known)) = cache.iter().find(|(k, _)| *k == key) {
            return Ok(known.clone());
        }
        let embedder = Embedder::new(self.source);
        let prepared = embedder
            .prepare_covering(&format.family, style, texts)
            .or_else(|| embedder.prepare("Helvetica", style, texts, false))
            .ok_or(NoFont)?;
        self.undrawn.extend(
            prepared
                .missing()
                .iter()
                .filter_map(|m| u32::try_from(*m).ok()),
        );
        let font = Arc::new(prepared.into_draw_font());
        cache.push((key, font.clone()));
        Ok(font)
    }
}

type FontCache = Vec<((String, FontStyles), Arc<DrawFont>)>;

// A stretch of one run set in one font. `offset` is where it starts in the paragraph's text, in UTF-16 units; with
// `right_to_left` it is a right-to-left run of the line and is drawn as one.
#[derive(Clone)]
struct Piece {
    run: TextRun,
    font: Arc<DrawFont>,
    text: String,
    width: f64,
    offset: usize,
    right_to_left: bool,
}

// A line of pieces in display order; `right_to_left`: the paragraph runs right to left, so the line starts on the right.
struct TextLine {
    pieces: Vec<Piece>,
    width: f64,
    ascent: f64,
    height: f64,
    right_to_left: bool,
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn slice(text: &str, from: usize, to: usize) -> String {
    let all: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&all[from.min(all.len())..to.min(all.len())])
}

// Breaks paragraphs of formatted runs into lines no wider than a box, measuring with the fonts that will draw them.
// Lines are broken on the logical text; a paragraph with right-to-left characters then gets its bidi levels resolved
// (the base direction is the first strong character's) and each line cut into directional pieces in display order.
fn layout(
    paragraphs: &[Vec<TextRun>],
    max_width: f64,
    blank: &TextFormat,
    font_for: &mut dyn FnMut(&TextFormat) -> Result<Arc<DrawFont>, NoFont>,
) -> Result<Vec<TextLine>, NoFont> {
    let mut lines: Vec<TextLine> = Vec::new();
    for paragraph in paragraphs {
        if lines.len() >= MAX_LINES {
            break;
        }
        if paragraph.is_empty() {
            let font = font_for(blank)?;
            lines.push(TextLine {
                pieces: Vec::new(),
                width: 0.0,
                ascent: font.ascent * blank.size,
                height: font.line_height(blank.size),
                right_to_left: false,
            });
            continue;
        }
        let whole: String = paragraph.iter().map(|r| r.text.as_str()).collect();
        let bidi = needs_bidi(&whole).then(|| BidiParagraph::new(&whole, None));
        let mut pieces: Vec<Piece> = Vec::new();
        let mut width = 0.0;
        let mut run_start = 0;
        for run in paragraph {
            let font = font_for(&run.format)?;
            let size = run.format.size;
            let mut token_start = run_start;
            for token in tokens(&run.text) {
                let mut offset = token_start;
                token_start += units(&token);
                let bare = font.width(token.trim_end(), size);
                if !pieces.is_empty() && width + bare > max_width {
                    finish(&mut lines, &mut pieces, &mut width, bidi.as_ref());
                    if lines.len() >= MAX_LINES {
                        return Ok(lines);
                    }
                }
                if bare > max_width {
                    for chunk in chunks(token.trim_end(), &font, size, max_width) {
                        if !pieces.is_empty() {
                            finish(&mut lines, &mut pieces, &mut width, bidi.as_ref());
                        }
                        let w = font.width(&chunk, size);
                        let length = units(&chunk);
                        pieces.push(Piece {
                            run: run.clone(),
                            font: font.clone(),
                            text: chunk,
                            width: w,
                            offset,
                            right_to_left: false,
                        });
                        offset += length;
                        width = w;
                    }
                    continue;
                }
                let full = font.width(&token, size);
                pieces.push(Piece {
                    run: run.clone(),
                    font: font.clone(),
                    text: token,
                    width: full,
                    offset,
                    right_to_left: false,
                });
                width += full;
            }
            run_start += units(&run.text);
        }
        finish(&mut lines, &mut pieces, &mut width, bidi.as_ref());
    }
    Ok(lines)
}

fn finish(
    lines: &mut Vec<TextLine>,
    pieces: &mut Vec<Piece>,
    width: &mut f64,
    bidi: Option<&BidiParagraph>,
) {
    if let Some(last) = pieces.last_mut()
        && last.text.ends_with(' ')
    {
        last.text = last.text.trim_end().to_string();
        last.width = last.font.width(&last.text, last.run.format.size);
    }
    let shown = match bidi {
        Some(bidi) if !pieces.is_empty() => display_order(pieces, bidi),
        _ => pieces.clone(),
    };
    let total = shown.iter().map(|p| p.width).sum();
    let ascent = shown
        .iter()
        .map(|p| p.font.ascent * p.run.format.size)
        .fold(0.0, f64::max);
    let height = shown
        .iter()
        .map(|p| p.font.line_height(p.run.format.size))
        .fold(0.0, f64::max);
    lines.push(TextLine {
        pieces: shown,
        width: total,
        ascent,
        height,
        right_to_left: bidi.is_some_and(|b| b.level == 1),
    });
    pieces.clear();
    *width = 0.0;
}

// L1 and L2 on a line of pieces: cut each piece where the level changes, then turn the runs around from the highest
// level down.
fn display_order(pieces: &[Piece], bidi: &BidiParagraph) -> Vec<Piece> {
    let first = pieces[0].offset;
    let last = pieces[pieces.len() - 1].offset + units(&pieces[pieces.len() - 1].text);
    let levels = bidi.line_levels(first, last);
    let mut runs: Vec<(Piece, i32)> = Vec::new();
    for piece in pieces.iter().filter(|p| !p.text.is_empty()) {
        let length = units(&piece.text);
        // A character the algorithm removed (level -1) takes the level of the one before it.
        let level_at = |i: usize, before: i32| match levels.get(piece.offset - first + i) {
            Some(&l) if l >= 0 => l,
            _ => before,
        };
        let mut from = 0;
        let mut current = level_at(0, bidi.level);
        for i in 1..=length {
            let next = if i < length { level_at(i, current) } else { -1 };
            if next == current {
                continue;
            }
            let text = slice(&piece.text, from, i);
            let rtl = current & 1 == 1;
            let width = piece.font.run_width(&text, rtl, piece.run.format.size);
            runs.push((
                Piece {
                    text,
                    offset: piece.offset + from,
                    right_to_left: rtl,
                    width,
                    ..piece.clone()
                },
                current,
            ));
            from = i;
            current = next;
        }
    }
    let Some(highest) = runs.iter().map(|r| r.1).max() else {
        return Vec::new();
    };
    let lowest_odd = runs
        .iter()
        .filter(|r| r.1 & 1 == 1)
        .map(|r| r.1)
        .min()
        .unwrap_or(i32::MAX);
    let mut level = highest;
    while level >= lowest_odd {
        let mut i = 0;
        while i < runs.len() {
            if runs[i].1 < level {
                i += 1;
                continue;
            }
            let mut j = i;
            while j + 1 < runs.len() && runs[j + 1].1 >= level {
                j += 1;
            }
            runs[i..=j].reverse();
            i = j + 1;
        }
        level -= 1;
    }
    runs.into_iter().map(|r| r.0).collect()
}

// Each word with the spaces after it, so a break falls between words.
fn tokens(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    for i in 0..bytes.len() {
        if bytes[i] != b' ' || (i + 1 < bytes.len() && bytes[i + 1] == b' ') {
            continue;
        }
        out.push(text[start..=i].to_string());
        start = i + 1;
    }
    if start < text.len() {
        out.push(text[start..].to_string());
    }
    out
}

fn chunks(word: &str, font: &DrawFont, size: f64, max_width: f64) -> Vec<String> {
    let mut out = Vec::new();
    let mut chunk = String::new();
    for piece in lazy_pdf_embed::clusters(word) {
        let mut next = chunk.clone();
        next.push_str(piece);
        if !chunk.is_empty() && font.width(&next, size) > max_width {
            out.push(std::mem::take(&mut chunk));
        }
        chunk.push_str(piece);
    }
    if !chunk.is_empty() {
        out.push(chunk);
    }
    out
}

fn free_text_format(a: &Annotation) -> TextFormat {
    let mut f = TextFormat::default();
    let parsed = default_appearance::parse(a.default_appearance.as_deref());
    if let Some(font) = &parsed.font {
        f = default_appearance::format_of(font, &f);
    }
    if let Some(size) = parsed.size.filter(|s| *s > 0.0) {
        f.size = size;
    }
    if let Some(color) = parsed.color {
        f.color = color;
    }
    f.with_css(a.default_style.as_deref())
}

fn paragraphs(a: &Annotation, format: &TextFormat) -> Vec<Vec<TextRun>> {
    if let Some(rich) = a.rich_text.as_deref().filter(|r| !r.is_empty())
        && let Some(parsed) = rich::parse(rich, format)
        && parsed.iter().any(|p| !p.is_empty())
    {
        return parsed;
    }
    let text = a.contents.as_deref().unwrap_or("");
    if text.is_empty() {
        return Vec::new();
    }
    lazy_pdf_embed::replace_line_endings(text, "\n")
        .split('\n')
        .map(|line| {
            if line.is_empty() {
                Vec::new()
            } else {
                vec![TextRun {
                    text: line.to_string(),
                    format: format.clone(),
                }]
            }
        })
        .collect()
}

pub(crate) fn free_text(
    doc: &mut Document,
    c: &mut Canvas,
    a: &Annotation,
    fonts: &mut Fonts,
) -> Result<(), NoFont> {
    let format = free_text_format(a);
    let rd = &a.rect_difference;
    let mut area = if rd.len() == 4 {
        Rect {
            left: a.rect.left + rd[0],
            bottom: a.rect.bottom + rd[1],
            right: a.rect.right - rd[2],
            top: a.rect.top - rd[3],
        }
    } else {
        a.rect
    };
    if area.is_empty() {
        area = a.rect;
    }
    let width = a.border.width;
    // Whether the border paints: the colour is a gray, an RGB or a CMYK.
    let border = width > 0.0 && matches!(a.color.as_deref().map(<[f64]>::len), Some(1 | 3 | 4));

    // The text is laid out first, with fonts not yet in the file, so that a text no font can show leaves it untouched.
    let paragraphs = paragraphs(a, &format);
    let inset = TEXT_PADDING + if border { width } else { 0.0 };
    let text_box = Rect {
        left: area.left + inset,
        bottom: area.bottom + inset,
        right: area.right - inset,
        top: area.top - inset,
    };
    let mut cache: FontCache = Vec::new();
    let lines = if text_box.is_empty() || paragraphs.is_empty() {
        Vec::new()
    } else {
        let runs: Vec<&TextRun> = paragraphs.iter().flatten().collect();
        // A font only has to cover the runs that are set in it.
        let mut font_for = |f: &TextFormat| {
            let texts: Vec<String> = runs
                .iter()
                .filter(|r| {
                    r.format.family == f.family
                        && r.format.bold == f.bold
                        && r.format.italic == f.italic
                })
                .map(|r| r.text.clone())
                .collect();
            fonts.font_for(f, &texts, &mut cache)
        };
        layout(&paragraphs, text_box.width(), &format, &mut font_for)?
    };

    c.transparency(doc, a.opacity, false);
    if a.interior_color.as_ref().is_some_and(|c| !c.is_empty())
        && c.color(a.interior_color.as_deref(), false)
    {
        let (x, y) = (c.x(area.left), c.y(area.bottom));
        c.w.rect(x, y, area.width(), area.height()).fill();
    }
    if border {
        c.color(a.color.as_deref(), true);
        let dash = (a.border.style == BorderStyle::Dashed).then_some(a.border.dash.as_slice());
        c.stroke_style(width, dash);
        let (x, y) = (c.x(area.left), c.y(area.bottom));
        c.w.rect(
            x + width / 2.0,
            y + width / 2.0,
            area.width() - width,
            area.height() - width,
        )
        .stroke();
    }
    if a.callout.len() >= 4 {
        callout(doc, c, a, border);
    }
    if lines.is_empty() {
        return Ok(());
    }
    for (_, font) in &cache {
        font.write_to(doc).ok_or(NoFont)?;
    }
    let mut names: HashMap<u32, String> = HashMap::new();

    c.w.save();
    let (x, y) = (c.x(area.left), c.y(area.bottom));
    c.w.rect(x, y, area.width(), area.height()).clip();
    let mut y = text_box.top;
    for line in &lines {
        if y < area.bottom {
            break;
        }
        let baseline = y - line.ascent;
        // Left is the default alignment, and the default of a right-to-left paragraph is the right.
        let mut x = match a.alignment {
            1 => text_box.left + (text_box.width() - line.width) / 2.0,
            2 => text_box.right - line.width,
            _ if line.right_to_left => text_box.right - line.width,
            _ => text_box.left,
        };
        for piece in &line.pieces {
            draw_piece(doc, c, piece, x, baseline, &mut names);
            x += piece.width;
        }
        y -= line.height;
    }
    c.w.restore();
    Ok(())
}

fn draw_piece(
    doc: &mut Document,
    c: &mut Canvas,
    piece: &Piece,
    x: f64,
    baseline: f64,
    names: &mut HashMap<u32, String>,
) {
    if piece.text.is_empty() {
        return;
    }
    let format = &piece.run.format;
    let number = piece.font.reference().number;
    let name = match names.get(&number) {
        Some(n) => n.clone(),
        None => {
            let n = c.add_font(doc, piece.font.reference());
            names.insert(number, n.clone());
            n
        }
    };
    c.color(Some(&format.color), false);
    let (px, py) = (c.x(x), c.y(baseline));
    c.w.begin_text().font(&name, format.size).move_text(px, py);
    show_run(
        &mut c.w,
        &piece.font,
        &piece.text,
        piece.right_to_left,
        format.size,
    );
    c.w.end_text();
    if format.underline {
        c.color(Some(&format.color), true);
        c.w.line_width(0.5f64.max(format.size / 18.0));
        c.move_to(x, baseline - format.size * 0.12)
            .line_to(x + piece.width, baseline - format.size * 0.12);
        c.w.stroke();
    }
}

fn callout(doc: &mut Document, c: &mut Canvas, a: &Annotation, has_color: bool) {
    let pts = points(&a.callout);
    if pts.len() < 2 {
        return;
    }
    if !has_color {
        c.color(Some(&BLACK), true);
    }
    let width = if a.border.width > 0.0 {
        a.border.width
    } else {
        1.0
    };
    c.stroke_style(width, None);
    c.polyline(&pts, false);
    c.w.stroke();
    let mut line = a.clone();
    line.border.width = width;
    line.color = Some(if has_color {
        a.color.clone().unwrap_or_default()
    } else {
        BLACK.to_vec()
    });
    let _ = doc;
    draw_ending(
        c,
        &line,
        a.start_ending,
        pts[0],
        builder::unit(pts[0].0 - pts[1].0, pts[0].1 - pts[1].1),
    );
}

/// What a stamp says: the words of a standard name in capitals, a custom name as it is.
pub fn stamp_label(name: &str) -> &str {
    match name {
        "Approved" => "APPROVED",
        "NotApproved" => "NOT APPROVED",
        "Draft" => "DRAFT",
        "Final" => "FINAL",
        "Confidential" => "CONFIDENTIAL",
        "ForComment" => "FOR COMMENT",
        "ForPublicRelease" => "FOR PUBLIC RELEASE",
        "NotForPublicRelease" => "NOT FOR PUBLIC RELEASE",
        "AsIs" => "AS IS",
        "Experimental" => "EXPERIMENTAL",
        "Expired" => "EXPIRED",
        "Sold" => "SOLD",
        "Departmental" => "DEPARTMENTAL",
        "TopSecret" => "TOP SECRET",
        _ => name,
    }
}

fn stamp_color(name: &str) -> Vec<f64> {
    match name {
        "Approved" | "Final" | "ForPublicRelease" => vec![0.0, 0.5, 0.15],
        "AsIs" | "Experimental" | "Sold" | "Departmental" | "ForComment" => vec![0.0, 0.2, 0.7],
        _ => vec![0.75, 0.0, 0.0],
    }
}

pub(crate) fn stamp(
    doc: &mut Document,
    c: &mut Canvas,
    a: &Annotation,
    fonts: &mut Fonts,
) -> Result<(), NoFont> {
    let name = a.icon_name.as_deref().unwrap_or("Draft");
    let label = stamp_label(name);
    let color = a.color.clone().unwrap_or_else(|| stamp_color(name));
    let bold = TextFormat {
        family: "Helvetica".into(),
        size: 12.0,
        bold: true,
        italic: false,
        underline: false,
        color: color.clone(),
    };
    let font = fonts.font_for(&bold, &[label.to_string()], &mut Vec::new())?;
    c.transparency(doc, a.opacity, false);
    let (w, h) = (a.rect.width(), a.rect.height());
    let line = (w.min(h) / 14.0).clamp(1.0, 4.0);
    if c.color(Some(&color), true) {
        c.stroke_style(line, None);
        let radius = (h / 6.0).min(6.0);
        rounded_rect(
            c,
            line / 2.0,
            line / 2.0,
            w - line / 2.0,
            h - line / 2.0,
            radius,
        );
        c.w.stroke();
    }
    let pad = line * 2.0;
    let size = (h * 0.5).min((w - 2.0 * pad) / font.width(label, 1.0).max(0.001));
    if size < 1.0 {
        return Ok(());
    }
    let text_width = font.width(label, size);
    let baseline = (h - (font.ascent + font.descent) * size) / 2.0;
    font.write_to(doc).ok_or(NoFont)?;
    let font_name = c.add_font(doc, font.reference());
    c.color(Some(&color), false);
    c.w.begin_text()
        .font(&font_name, size)
        .move_text((w - text_width) / 2.0, baseline);
    show(&mut c.w, &font, label, size);
    c.w.end_text();
    Ok(())
}

fn rounded_rect(c: &mut Canvas, l: f64, b: f64, r: f64, t: f64, radius: f64) {
    const K: f64 = 0.5522847498;
    let k = radius * K;
    c.w.move_to(l + radius, b)
        .line_to(r - radius, b)
        .curve_to([r - radius + k, b, r, b + radius - k, r, b + radius])
        .line_to(r, t - radius)
        .curve_to([r, t - radius + k, r - radius + k, t, r - radius, t])
        .line_to(l + radius, t)
        .curve_to([l + radius - k, t, l, t - radius + k, l, t - radius])
        .line_to(l, b + radius)
        .curve_to([l, b + radius - k, l + radius - k, b, l + radius, b])
        .close();
}
