//! Draws the /AP /N stream of an annotation from its dictionary, so that a new annotation and an edited one go through
//! the same code. The system renderer ignores /CA and /NeedAppearances, so the stream carries opacity, blend mode and
//! everything else itself.
//!
//! The kinds drawn here are the text markups, shapes, lines, ink, links, notes, carets, redaction marks, free text and
//! stamps. File attachments need file data and are not drawn yet.

use lazy_pdf_syntax::{Dict, Document, Object, Stream};

use crate::annotation::{self, Annotation, AnnotationType, LineEnding};
use crate::border::BorderStyle;
use crate::canvas::Canvas;
use crate::cloud;
use crate::text_box::{self, Fonts, NoFont};

pub const YELLOW: [f64; 3] = [1.0, 1.0, 0.0];
pub const RED: [f64; 3] = [1.0, 0.0, 0.0];
pub const BLACK: [f64; 1] = [0.0];
pub const NOTE_YELLOW: [f64; 3] = [1.0, 0.9, 0.2];

type Point = (f64, f64);

/// The size of a line ending for a stroke of `width`: the arrow head's length, the side of a square.
pub fn ending_size(width: f64) -> f64 {
    7.0f64.max(width * 4.0)
}

/// True for the subtypes this builder draws.
pub fn can_draw(kind: AnnotationType) -> bool {
    matches!(
        kind,
        AnnotationType::Highlight
            | AnnotationType::Underline
            | AnnotationType::StrikeOut
            | AnnotationType::Squiggly
            | AnnotationType::Square
            | AnnotationType::Circle
            | AnnotationType::Line
            | AnnotationType::PolyLine
            | AnnotationType::Polygon
            | AnnotationType::Ink
            | AnnotationType::Link
            | AnnotationType::Text
            | AnnotationType::Caret
            | AnnotationType::Redact
            | AnnotationType::FreeText
            | AnnotationType::Stamp
    )
}

/// The appearance stream drawn from the annotation's keys; none when its subtype is not drawn here or its rectangle
/// has no area.
pub fn draw(doc: &mut Document, dict: &Dict) -> Option<Stream> {
    draw_with(doc, dict, &mut Fonts::new(None)).ok().flatten()
}

/// Like `draw`, with fonts for free text and stamps from `fonts`; an error when no font can draw the text.
pub fn draw_with(
    doc: &mut Document,
    dict: &Dict,
    fonts: &mut Fonts,
) -> Result<Option<Stream>, NoFont> {
    let Some(a) = annotation::parse(doc, dict, None, -1) else {
        return Ok(None);
    };
    if a.rect.is_empty() {
        return Ok(None);
    }
    let mut c = Canvas::new(a.rect.left, a.rect.bottom, a.rect.width(), a.rect.height());
    match a.kind {
        AnnotationType::Highlight => highlight(doc, &mut c, &a),
        AnnotationType::Underline => underline(doc, &mut c, &a, false),
        AnnotationType::StrikeOut => underline(doc, &mut c, &a, true),
        AnnotationType::Squiggly => squiggly(doc, &mut c, &a),
        AnnotationType::Square => shape(doc, &mut c, &a, false),
        AnnotationType::Circle => shape(doc, &mut c, &a, true),
        AnnotationType::Line => line(doc, &mut c, &a),
        AnnotationType::PolyLine => poly_line(doc, &mut c, &a),
        AnnotationType::Polygon => polygon(doc, &mut c, &a),
        AnnotationType::Ink => ink(doc, &mut c, &a),
        AnnotationType::Link => link(&mut c, &a),
        AnnotationType::Text => note(doc, &mut c, &a),
        AnnotationType::Caret => caret(doc, &mut c, &a),
        AnnotationType::Redact => redact(doc, &mut c, &a),
        AnnotationType::FreeText => text_box::free_text(doc, &mut c, &a, fonts)?,
        AnnotationType::Stamp => text_box::stamp(doc, &mut c, &a, fonts)?,
        _ => return Ok(None),
    }
    Ok(Some(c.into_stream()))
}

fn paints(color: Option<&[f64]>) -> bool {
    color.is_some_and(|c| !c.is_empty())
}

/// A text markup's quadrilaterals, corners in the order Acrobat writes: top left, top right, bottom left, bottom
/// right.
fn quads(a: &Annotation) -> Vec<[f64; 8]> {
    a.quad_points
        .as_chunks::<8>()
        .0
        .iter()
        .map(|q| [q[0], q[1], q[2], q[3], q[4], q[5], q[6], q[7]])
        .collect()
}

pub fn unit(x: f64, y: f64) -> Point {
    let length = (x * x + y * y).sqrt();
    if length < 1e-9 {
        (0.0, 1.0)
    } else {
        (x / length, y / length)
    }
}

// Highlights multiply with the page so the text under them stays black (12.5.6.10).
fn highlight(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    c.transparency(doc, a.opacity, true);
    if !c.color(Some(a.color.as_deref().unwrap_or(&YELLOW)), false) {
        return;
    }
    let all = quads(a);
    for q in &all {
        c.move_to(q[0], q[1])
            .line_to(q[2], q[3])
            .line_to(q[6], q[7])
            .line_to(q[4], q[5]);
        c.w.close();
    }
    if !all.is_empty() {
        c.w.fill();
    }
}

fn underline(doc: &mut Document, c: &mut Canvas, a: &Annotation, strike: bool) {
    c.transparency(doc, a.opacity, false);
    if !c.color(Some(a.color.as_deref().unwrap_or(&BLACK)), true) {
        return;
    }
    for q in quads(a) {
        let height = ((q[0] - q[4]) * (q[0] - q[4]) + (q[1] - q[5]) * (q[1] - q[5])).sqrt();
        let width = (height / 14.0).clamp(0.75, 2.0);
        c.stroke_style(width, None);
        if strike {
            c.move_to((q[0] + q[4]) / 2.0, (q[1] + q[5]) / 2.0)
                .line_to((q[2] + q[6]) / 2.0, (q[3] + q[7]) / 2.0);
        } else {
            // Lifted by half the width so the stroke stays inside the quad.
            let (ux, uy) = unit(q[0] - q[4], q[1] - q[5]);
            c.move_to(q[4] + ux * width / 2.0, q[5] + uy * width / 2.0)
                .line_to(q[6] + ux * width / 2.0, q[7] + uy * width / 2.0);
        }
        c.w.stroke();
    }
}

fn squiggly(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    const STEP: f64 = 2.0;
    const MAX_STEPS: f64 = 20_000.0;
    // The steps of all the quads together stay within one budget, so that a file with a million quads is not a
    // minute of drawing (the reference only limits each quad).
    let mut budget: usize = 200_000;
    c.transparency(doc, a.opacity, false);
    if !c.color(Some(a.color.as_deref().unwrap_or(&BLACK)), true) {
        return;
    }
    c.stroke_style(0.75, None);
    for q in quads(a) {
        let length = ((q[6] - q[4]) * (q[6] - q[4]) + (q[7] - q[5]) * (q[7] - q[5])).sqrt();
        let (dx, dy) = unit(q[6] - q[4], q[7] - q[5]);
        let (ux, uy) = unit(q[0] - q[4], q[1] - q[5]);
        let steps = ((length / STEP).ceil().min(MAX_STEPS) as usize).min(budget);
        budget -= steps;
        for i in 0..=steps {
            let t = (i as f64 * STEP).min(length);
            let lift = if i % 2 == 0 { 0.4 } else { 1.8 };
            let (x, y) = (q[4] + dx * t + ux * lift, q[5] + dy * t + uy * lift);
            if i == 0 {
                c.move_to(x, y);
            } else {
                c.line_to(x, y);
            }
        }
        c.w.stroke();
        if budget == 0 {
            break;
        }
    }
}

/// Opacity, colours, width and dash of the shape; says whether it strokes and whether it fills.
fn setup(doc: &mut Document, c: &mut Canvas, a: &Annotation, fillable: bool) -> (bool, bool) {
    c.transparency(doc, a.opacity, false);
    let stroke = a.border.width > 0.0 && c.color(Some(a.color.as_deref().unwrap_or(&RED)), true);
    let fill = fillable
        && paints(a.interior_color.as_deref())
        && c.color(a.interior_color.as_deref(), false);
    if stroke {
        let dash = (a.border.style == BorderStyle::Dashed).then_some(a.border.dash.as_slice());
        c.stroke_style(a.border.width, dash);
        c.w.raw(b"1 j");
    }
    (stroke, fill)
}

fn paint(c: &mut Canvas, stroke: bool, fill: bool) {
    if stroke && fill {
        c.w.fill_and_stroke();
    } else if fill {
        c.w.fill();
    } else if stroke {
        c.w.stroke();
    } else {
        c.w.end_path();
    }
}

fn shape(doc: &mut Document, c: &mut Canvas, a: &Annotation, ellipse: bool) {
    let (stroke, fill) = setup(doc, c, a, true);
    let rd = &a.rect_difference;
    let four = rd.len() == 4;
    let cloudy = a.cloud > 0;
    let half = if cloudy { 0.0 } else { a.border.width / 2.0 };
    let left = a.rect.left + if four { rd[0] } else { 0.0 } + half;
    let bottom = a.rect.bottom + if four { rd[1] } else { 0.0 } + half;
    let right = a.rect.right - if four { rd[2] } else { 0.0 } - half;
    let top = a.rect.top - if four { rd[3] } else { 0.0 } - half;
    if right <= left || top <= bottom {
        return;
    }
    if cloudy {
        let spacing = cloud::spacing(a.cloud);
        let points = if ellipse {
            cloud::ellipse_points(left, bottom, right, top, spacing)
        } else {
            cloud::rect_points(left, bottom, right, top, spacing)
        };
        cloud::draw(c, &points);
    } else if ellipse {
        c.ellipse(left, bottom, right, top);
    } else {
        let (x, y) = (c.x(left), c.y(bottom));
        c.w.rect(x, y, right - left, top - bottom);
    }
    paint(c, stroke, fill);
}

pub fn points(numbers: &[f64]) -> Vec<Point> {
    numbers
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (p[0], p[1]))
        .collect()
}

fn polygon(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    let (stroke, fill) = setup(doc, c, a, true);
    let pts = points(&a.vertices);
    if pts.len() < 2 {
        return;
    }
    if a.cloud > 0 && pts.len() >= 3 {
        cloud::draw(c, &cloud::resample(&pts, cloud::spacing(a.cloud)));
    } else {
        c.polyline(&pts, true);
    }
    paint(c, stroke, fill);
}

fn poly_line(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    let (stroke, _) = setup(doc, c, a, false);
    let pts = points(&a.vertices);
    if pts.len() < 2 {
        return;
    }
    if stroke {
        c.polyline(&pts, false);
        c.w.stroke();
    }
    let (first, second) = (pts[0], pts[1]);
    let (last, before) = (pts[pts.len() - 1], pts[pts.len() - 2]);
    draw_ending(
        c,
        a,
        a.start_ending,
        first,
        unit(first.0 - second.0, first.1 - second.1),
    );
    draw_ending(
        c,
        a,
        a.end_ending,
        last,
        unit(last.0 - before.0, last.1 - before.1),
    );
}

fn line(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    let (stroke, _) = setup(doc, c, a, false);
    if a.line.len() < 4 {
        return;
    }
    let p = (a.line[0], a.line[1]);
    let q = (a.line[2], a.line[3]);
    if stroke {
        c.move_to(p.0, p.1).line_to(q.0, q.1);
        c.w.stroke();
    }
    draw_ending(c, a, a.start_ending, p, unit(p.0 - q.0, p.1 - q.1));
    draw_ending(c, a, a.end_ending, q, unit(q.0 - p.0, q.1 - p.1));
}

fn ink(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    let (stroke, _) = setup(doc, c, a, false);
    if !stroke {
        return;
    }
    c.w.raw(b"1 J");
    for path in &a.ink_list {
        let pts = points(path);
        if pts.is_empty() {
            continue;
        }
        smooth(c, &pts);
        c.w.stroke();
    }
}

// Quadratic curves between the midpoints of the samples, so a hand-drawn stroke has no corners.
fn smooth(c: &mut Canvas, p: &[Point]) {
    c.move_to(p[0].0, p[0].1);
    if p.len() == 1 {
        c.line_to(p[0].0, p[0].1);
        return;
    }
    if p.len() == 2 {
        c.line_to(p[1].0, p[1].1);
        return;
    }
    let mut from = p[0];
    for i in 1..p.len() - 1 {
        let mid = ((p[i].0 + p[i + 1].0) / 2.0, (p[i].1 + p[i + 1].1) / 2.0);
        c.curve_to([
            from.0 + 2.0 / 3.0 * (p[i].0 - from.0),
            from.1 + 2.0 / 3.0 * (p[i].1 - from.1),
            mid.0 + 2.0 / 3.0 * (p[i].0 - mid.0),
            mid.1 + 2.0 / 3.0 * (p[i].1 - mid.1),
            mid.0,
            mid.1,
        ]);
        from = mid;
    }
    let last = p[p.len() - 1];
    c.line_to(last.0, last.1);
}

fn link(c: &mut Canvas, a: &Annotation) {
    if a.border.width <= 0.0 || !paints(a.color.as_deref()) {
        return;
    }
    c.color(a.color.as_deref(), true);
    let dash = (a.border.style == BorderStyle::Dashed).then_some(a.border.dash.as_slice());
    c.stroke_style(a.border.width, dash);
    let half = a.border.width / 2.0;
    c.w.rect(
        half,
        half,
        a.rect.width() - a.border.width,
        a.rect.height() - a.border.width,
    );
    c.w.stroke();
}

// The system renderer draws its own icon for a note and ignores this one; other viewers use it.
fn note(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    let (w, h) = (a.rect.width(), a.rect.height());
    c.transparency(doc, a.opacity, false);
    c.color(Some(a.color.as_deref().unwrap_or(&NOTE_YELLOW)), false);
    c.color(Some(&BLACK), true);
    c.w.line_width(0.5f64.max(w.min(h) / 24.0));
    if a.icon_name.as_deref() == Some("Comment") {
        let m = 0.5;
        c.w.move_to(m, h * 0.3)
            .line_to(m, h - m)
            .line_to(w - m, h - m)
            .line_to(w - m, h * 0.3)
            .line_to(w * 0.55, h * 0.3)
            .line_to(w * 0.25, m)
            .line_to(w * 0.3, h * 0.3)
            .close()
            .fill_and_stroke();
        return;
    }
    c.w.rect(0.5, 0.5, w - 1.0, h - 1.0).fill_and_stroke();
    if note_glyph(c, a.icon_name.as_deref(), w, h) {
        return;
    }
    for i in 0..3 {
        let y = h * (0.72 - 0.2 * f64::from(i));
        c.w.move_to(w * 0.2, y).line_to(w * 0.8, y).stroke();
    }
}

fn note_glyph(c: &mut Canvas, name: Option<&str>, w: f64, h: f64) -> bool {
    match name {
        Some("Help") => {
            c.w.move_to(w * 0.35, h * 0.68)
                .curve_to([w * 0.35, h * 0.88, w * 0.65, h * 0.88, w * 0.65, h * 0.68])
                .curve_to([w * 0.65, h * 0.55, w * 0.5, h * 0.52, w * 0.5, h * 0.38])
                .stroke();
            c.color(Some(&BLACK), false);
            c.w.rect(w * 0.45, h * 0.16, w * 0.1, h * 0.1).fill();
            true
        }
        Some("Insert") => {
            c.w.move_to(w * 0.2, h * 0.2)
                .line_to(w * 0.5, h * 0.8)
                .line_to(w * 0.8, h * 0.2)
                .stroke();
            true
        }
        Some("Key") => {
            c.w.move_to(w * 0.15, h * 0.5)
                .line_to(w * 0.3, h * 0.67)
                .line_to(w * 0.45, h * 0.5)
                .line_to(w * 0.3, h * 0.33)
                .close()
                .stroke();
            c.w.move_to(w * 0.45, h * 0.5)
                .line_to(w * 0.85, h * 0.5)
                .stroke();
            c.w.move_to(w * 0.68, h * 0.5)
                .line_to(w * 0.68, h * 0.32)
                .stroke();
            c.w.move_to(w * 0.82, h * 0.5)
                .line_to(w * 0.82, h * 0.32)
                .stroke();
            true
        }
        Some("NewParagraph") => {
            c.w.move_to(w * 0.75, h * 0.8)
                .line_to(w * 0.75, h * 0.4)
                .line_to(w * 0.35, h * 0.4)
                .stroke();
            c.color(Some(&BLACK), false);
            c.w.move_to(w * 0.18, h * 0.4)
                .line_to(w * 0.38, h * 0.58)
                .line_to(w * 0.38, h * 0.22)
                .close()
                .fill();
            true
        }
        Some("Paragraph") => {
            c.w.move_to(w * 0.7, h * 0.8)
                .line_to(w * 0.45, h * 0.8)
                .curve_to([w * 0.2, h * 0.8, w * 0.2, h * 0.46, w * 0.45, h * 0.46])
                .line_to(w * 0.55, h * 0.46)
                .stroke();
            c.w.move_to(w * 0.55, h * 0.2)
                .line_to(w * 0.55, h * 0.8)
                .stroke();
            c.w.move_to(w * 0.7, h * 0.2)
                .line_to(w * 0.7, h * 0.8)
                .stroke();
            true
        }
        _ => false,
    }
}

fn caret(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    let (w, h) = (a.rect.width(), a.rect.height());
    c.transparency(doc, a.opacity, false);
    if !c.color(Some(a.color.as_deref().unwrap_or(&BLACK)), false) {
        return;
    }
    c.w.move_to(0.0, 0.0)
        .curve_to([w * 0.35, 0.0, w * 0.5, h * 0.4, w * 0.5, h])
        .curve_to([w * 0.5, h * 0.4, w * 0.65, 0.0, w, 0.0])
        .close()
        .fill();
}

// Only the mark: an outline round the area to remove. The area itself is blanked by a later layer.
fn redact(doc: &mut Document, c: &mut Canvas, a: &Annotation) {
    c.transparency(doc, a.opacity, false);
    if !c.color(Some(a.color.as_deref().unwrap_or(&RED)), true) {
        return;
    }
    c.stroke_style(1.5, None);
    let all = quads(a);
    if all.is_empty() {
        c.w.rect(0.75, 0.75, a.rect.width() - 1.5, a.rect.height() - 1.5)
            .stroke();
        return;
    }
    for q in all {
        c.move_to(q[0], q[1])
            .line_to(q[2], q[3])
            .line_to(q[6], q[7])
            .line_to(q[4], q[5]);
        c.w.close().stroke();
    }
}

fn rotate(x: f64, y: f64, angle: f64) -> Point {
    (
        x * angle.cos() - y * angle.sin(),
        x * angle.sin() + y * angle.cos(),
    )
}

// `dir` is the unit vector pointing away from the line, out of the tip.
pub(crate) fn draw_ending(
    c: &mut Canvas,
    a: &Annotation,
    ending: LineEnding,
    tip: Point,
    dir: Point,
) {
    if ending == LineEnding::None || a.border.width <= 0.0 {
        return;
    }
    let size = ending_size(a.border.width);
    let fill = paints(a.interior_color.as_deref());
    let perp = (-dir.1, dir.0);
    c.w.save();
    c.w.raw(b"[] 0 d");
    if fill {
        c.color(a.interior_color.as_deref(), false);
    }
    match ending {
        LineEnding::OpenArrow
        | LineEnding::ClosedArrow
        | LineEnding::ROpenArrow
        | LineEnding::RClosedArrow => {
            let sign = if matches!(ending, LineEnding::OpenArrow | LineEnding::ClosedArrow) {
                1.0
            } else {
                -1.0
            };
            let out1 = rotate(dir.0 * sign, dir.1 * sign, std::f64::consts::PI / 7.0);
            let out2 = rotate(dir.0 * sign, dir.1 * sign, -std::f64::consts::PI / 7.0);
            c.move_to(tip.0 - out1.0 * size, tip.1 - out1.1 * size)
                .line_to(tip.0, tip.1)
                .line_to(tip.0 - out2.0 * size, tip.1 - out2.1 * size);
            let closed = matches!(ending, LineEnding::ClosedArrow | LineEnding::RClosedArrow);
            if closed {
                c.w.close();
            }
            paint(c, true, closed && fill);
        }
        LineEnding::Butt => {
            c.move_to(tip.0 - perp.0 * size / 2.0, tip.1 - perp.1 * size / 2.0)
                .line_to(tip.0 + perp.0 * size / 2.0, tip.1 + perp.1 * size / 2.0);
            c.w.stroke();
        }
        LineEnding::Slash => {
            let slash = rotate(perp.0, perp.1, std::f64::consts::PI / 6.0);
            c.move_to(tip.0 - slash.0 * size / 2.0, tip.1 - slash.1 * size / 2.0)
                .line_to(tip.0 + slash.0 * size / 2.0, tip.1 + slash.1 * size / 2.0);
            c.w.stroke();
        }
        LineEnding::Square => {
            let h = size * 0.4;
            c.move_to(
                tip.0 - dir.0 * h - perp.0 * h,
                tip.1 - dir.1 * h - perp.1 * h,
            )
            .line_to(
                tip.0 + dir.0 * h - perp.0 * h,
                tip.1 + dir.1 * h - perp.1 * h,
            )
            .line_to(
                tip.0 + dir.0 * h + perp.0 * h,
                tip.1 + dir.1 * h + perp.1 * h,
            )
            .line_to(
                tip.0 - dir.0 * h + perp.0 * h,
                tip.1 - dir.1 * h + perp.1 * h,
            );
            c.w.close();
            paint(c, true, fill);
        }
        LineEnding::Diamond => {
            let h = size * 0.5;
            c.move_to(tip.0 + dir.0 * h, tip.1 + dir.1 * h)
                .line_to(tip.0 + perp.0 * h, tip.1 + perp.1 * h)
                .line_to(tip.0 - dir.0 * h, tip.1 - dir.1 * h)
                .line_to(tip.0 - perp.0 * h, tip.1 - perp.1 * h);
            c.w.close();
            paint(c, true, fill);
        }
        LineEnding::Circle => {
            c.ellipse(
                tip.0 - size * 0.4,
                tip.1 - size * 0.4,
                tip.0 + size * 0.4,
                tip.1 + size * 0.4,
            );
            paint(c, true, fill);
        }
        LineEnding::None => {}
    }
    c.w.restore();
}

/// Marks the appearance of a stamp this layer drew, so that a redraw does not replace artwork it did not make.
const STAMP_MARK: &str = "LazyPDFText";

/// Replaces the annotation's /AP with a new stream drawn from its other keys; false, and nothing touched, when the
/// subtype is not drawn here or the rectangle has no area.
pub fn apply(doc: &mut Document, dict: &mut Dict) -> bool {
    apply_with(doc, dict, &mut Fonts::new(None)).unwrap_or(false)
}

/// Like `apply`, with fonts for free text and stamps from `fonts`; an error, and nothing touched, when no font can
/// draw the text.
pub fn apply_with(doc: &mut Document, dict: &mut Dict, fonts: &mut Fonts) -> Result<bool, NoFont> {
    // Artwork that is not our text box (an image, a foreign stamp) would be lost to a redraw.
    if crate::util::name(doc, dict, "Subtype").as_deref() == Some("Stamp")
        && let Some(ap) = crate::util::dict(doc, dict, "AP")
        && let Some(art) = ap
            .get("N")
            .and_then(|n| doc.resolve(n))
            .map(|v| v.into_shared())
        && let Object::Stream(art) = &*art
        && !art.dict.contains_key(STAMP_MARK)
    {
        return Ok(false);
    }
    let Some(mut stream) = draw_with(doc, dict, fonts)? else {
        return Ok(false);
    };
    if crate::util::name(doc, dict, "Subtype").as_deref() == Some("Stamp") {
        stream.dict.insert(STAMP_MARK, Object::Bool(true));
    }
    let Ok(reference) = doc.add(Object::Stream(stream)) else {
        return Ok(false);
    };
    let mut ap = Dict::new();
    ap.insert("N", Object::Ref(reference));
    dict.insert("AP", Object::Dict(ap));
    Ok(true)
}
