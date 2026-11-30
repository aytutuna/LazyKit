//! The marked areas and the shapes tested against them. An area is a convex polygon in page user space.

use lazy_pdf_fonts::Matrix;
use lazy_pdf_syntax::Rect;
use lazy_pdf_text::TextQuad;

pub type Pt = (f64, f64);

// A glyph box is the font's ascent to descent, wider than the ink and overlapping the lines above and below in tight
// text. Only its middle is tested, so a mark drawn round a word does not take its neighbours, while one that crosses a
// glyph at all does.
const CORE: f64 = 0.7;

#[derive(Debug, Clone)]
pub struct MarkArea {
    pub points: Vec<Pt>,
    pub bounds: Rect,
    pub area: f64,
}

impl MarkArea {
    pub fn new(corners: &[Pt]) -> MarkArea {
        let n = corners.len() as f64;
        let cx = corners.iter().map(|p| p.0).sum::<f64>() / n;
        let cy = corners.iter().map(|p| p.1).sum::<f64>() / n;
        let mut points = corners.to_vec();
        points.sort_by(|a, b| {
            (a.1 - cy)
                .atan2(a.0 - cx)
                .total_cmp(&(b.1 - cy).atan2(b.0 - cx))
        });
        let bounds = Rect {
            left: points.iter().map(|p| p.0).fold(f64::MAX, f64::min),
            bottom: points.iter().map(|p| p.1).fold(f64::MAX, f64::min),
            right: points.iter().map(|p| p.0).fold(f64::MIN, f64::max),
            top: points.iter().map(|p| p.1).fold(f64::MIN, f64::max),
        };
        let area = area(&points);
        MarkArea {
            points,
            bounds,
            area,
        }
    }

    pub fn of(q: &TextQuad) -> MarkArea {
        MarkArea::new(&[(q.x0, q.y0), (q.x1, q.y1), (q.x2, q.y2), (q.x3, q.y3)])
    }

    pub fn is_usable(&self) -> bool {
        self.area > 1e-6
    }
}

pub fn area(p: &[Pt]) -> f64 {
    let mut sum = 0.0;
    for i in 0..p.len() {
        let (a, b) = (p[i], p[(i + 1) % p.len()]);
        sum += a.0 * b.1 - b.0 * a.1;
    }
    sum.abs() / 2.0
}

pub fn contains(area: &MarkArea, x: f64, y: f64) -> bool {
    let p = &area.points;
    for i in 0..p.len() {
        let (a, b) = (p[i], p[(i + 1) % p.len()]);
        if (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0) < -1e-9 {
            return false;
        }
    }
    true
}

fn side(a: Pt, b: Pt, p: Pt) -> f64 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

fn cut(p: Pt, q: Pt, sp: f64, sq: f64) -> Pt {
    let t = sp / (sp - sq);
    (p.0 + t * (q.0 - p.0), p.1 + t * (q.1 - p.1))
}

/// The part of a polygon inside the area (Sutherland-Hodgman); empty when they miss.
pub fn clip(subject: &[Pt], area: &MarkArea) -> Vec<Pt> {
    let mut output = subject.to_vec();
    let c = &area.points;
    for i in 0..c.len() {
        if output.is_empty() {
            break;
        }
        let (a, b) = (c[i], c[(i + 1) % c.len()]);
        let input = std::mem::take(&mut output);
        for j in 0..input.len() {
            let (cur, prev) = (input[j], input[(j + input.len() - 1) % input.len()]);
            let (sc, sp) = (side(a, b, cur), side(a, b, prev));
            if sc >= 0.0 {
                if sp < 0.0 {
                    output.push(cut(prev, cur, sp, sc));
                }
                output.push(cur);
            } else if sp >= 0.0 {
                output.push(cut(prev, cur, sp, sc));
            }
        }
    }
    output
}

fn mean(p: &[Pt]) -> Pt {
    let n = p.len() as f64;
    (
        p.iter().map(|q| q.0).sum::<f64>() / n,
        p.iter().map(|q| q.1).sum::<f64>() / n,
    )
}

/// The polygon and the area share some surface (a polygon with none is tested at its centre).
pub fn overlaps(polygon: &[Pt], area_: &MarkArea) -> bool {
    if polygon.is_empty() {
        return false;
    }
    let whole = area(polygon);
    let xs = polygon.iter().map(|p| p.0);
    let ys = polygon.iter().map(|p| p.1);
    let extent = (xs.clone().fold(f64::MIN, f64::max) - xs.fold(f64::MAX, f64::min))
        .max(ys.clone().fold(f64::MIN, f64::max) - ys.fold(f64::MAX, f64::min));
    // The thresholds follow the size of the shape, so that a glyph at a tiny font size is not lost between them.
    if whole > 1e-9 * extent * extent {
        return area(&clip(polygon, area_)) > 1e-7_f64.min(whole * 1e-6);
    }
    let c = mean(polygon);
    contains(area_, c.0, c.1)
}

pub fn glyph_meets(box_: &[Pt], area_: &MarkArea) -> bool {
    let c = mean(box_);
    let core: Vec<Pt> = box_
        .iter()
        .map(|p| (c.0 + CORE * (p.0 - c.0), c.1 + CORE * (p.1 - c.1)))
        .collect();
    overlaps(&core, area_)
}

pub fn corners(m: &Matrix, left: f64, bottom: f64, right: f64, top: f64) -> Vec<Pt> {
    vec![
        m.transform(left, bottom),
        m.transform(right, bottom),
        m.transform(right, top),
        m.transform(left, top),
    ]
}

pub fn quad_corners(q: &TextQuad) -> Vec<Pt> {
    vec![(q.x0, q.y0), (q.x1, q.y1), (q.x2, q.y2), (q.x3, q.y3)]
}

fn rect_points(r: &Rect) -> Vec<Pt> {
    vec![
        (r.left, r.bottom),
        (r.right, r.bottom),
        (r.right, r.top),
        (r.left, r.top),
    ]
}

/// As `meets`, and a rectangle with no extent counts at the point or line it is.
pub fn touches(rect: &Rect, area: &MarkArea) -> bool {
    overlaps(&rect_points(rect), area)
}

pub fn meets(rect: &Rect, area: &MarkArea) -> bool {
    !rect.is_empty() && overlaps(&rect_points(rect), area)
}

fn to_segment(p: Pt, a: Pt, b: Pt) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    };
    ((p.0 - (a.0 + t * dx)).powi(2) + (p.1 - (a.1 + t * dy)).powi(2)).sqrt()
}

fn crosses(a: Pt, b: Pt, c: Pt, d: Pt) -> bool {
    let (d1, d2, d3, d4) = (side(a, b, c), side(a, b, d), side(c, d, a), side(c, d, b));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

/// Distance between a segment and the area, zero when they touch.
pub fn distance(a: Pt, b: Pt, area: &MarkArea) -> f64 {
    if contains(area, a.0, a.1) || contains(area, b.0, b.1) {
        return 0.0;
    }
    let p = &area.points;
    let mut best = f64::MAX;
    for i in 0..p.len() {
        let (c, d) = (p[i], p[(i + 1) % p.len()]);
        if crosses(a, b, c, d) {
            return 0.0;
        }
        best = best
            .min(to_segment(a, c, d))
            .min(to_segment(b, c, d))
            .min(to_segment(c, a, b))
            .min(to_segment(d, a, b));
    }
    best
}

/// Whether the fill of a path (all its subpaths, closed) has the point inside.
pub fn inside(subpaths: &[Vec<Pt>], even_odd: bool, x: f64, y: f64) -> bool {
    let (mut winding, mut crossings) = (0i32, 0i32);
    for path in subpaths {
        for i in 0..path.len() {
            let (a, b) = (path[i], path[(i + 1) % path.len()]);
            if (a.1 <= y) == (b.1 <= y) {
                continue;
            }
            let at = a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0);
            if at <= x {
                continue;
            }
            crossings += 1;
            winding += if b.1 > a.1 { 1 } else { -1 };
        }
    }
    if even_odd {
        crossings % 2 == 1
    } else {
        winding != 0
    }
}
