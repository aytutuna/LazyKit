//! Where a painted or clipping path meets the marks, and what is left of it outside them.

use lazy_pdf_fonts::{PathInfo, PathSegmentKind};
use lazy_pdf_syntax::{Number, Rect};

use super::geometry::{self, MarkArea, Pt};

const CURVE_STEPS: usize = 8;
const MAX_PIECES: usize = 4096;
const MAX_CLIP_WORK: usize = 1_000_000;

pub fn polygons(list: &[Vec<Pt>]) -> String {
    let mut path = String::new();
    for polygon in list {
        polygon_text(&mut path, polygon);
    }
    path
}

pub fn polygon_text(path: &mut String, points: &[Pt]) {
    for (i, p) in points.iter().enumerate() {
        path.push_str(&format!(
            "{} {} {}\n",
            Number::from_f64(p.0).text(),
            Number::from_f64(p.1).text(),
            if i == 0 { "m" } else { "l" }
        ));
    }
    path.push_str("h\n");
}

fn flatten(path: &PathInfo) -> (Vec<Vec<Pt>>, Vec<bool>) {
    let mut result: Vec<Vec<Pt>> = Vec::new();
    let mut closed: Vec<bool> = Vec::new();
    let mut last: Pt = (0.0, 0.0);
    for s in &path.segments {
        match s.kind {
            PathSegmentKind::Move => {
                result.push(vec![(s.x1, s.y1)]);
                closed.push(false);
                last = (s.x1, s.y1);
            }
            PathSegmentKind::Line => {
                if let Some(current) = result.last_mut() {
                    current.push((s.x1, s.y1));
                    last = (s.x1, s.y1);
                }
            }
            PathSegmentKind::Curve => {
                if let Some(current) = result.last_mut() {
                    let start = last;
                    for i in 1..=CURVE_STEPS {
                        let t = i as f64 / CURVE_STEPS as f64;
                        let u = 1.0 - t;
                        current.push((
                            u * u * u * start.0
                                + 3.0 * u * u * t * s.x1
                                + 3.0 * u * t * t * s.x2
                                + t * t * t * s.x3,
                            u * u * u * start.1
                                + 3.0 * u * u * t * s.y1
                                + 3.0 * u * t * t * s.y2
                                + t * t * t * s.y3,
                        ));
                    }
                    last = (s.x3, s.y3);
                }
            }
            PathSegmentKind::Close => {
                if let Some(current) = result.last() {
                    if let Some(c) = closed.last_mut() {
                        *c = true;
                    }
                    last = current[0];
                }
            }
        }
    }
    (result, closed)
}

/// A path that only clips counts as filled: the region it opens is what is tested.
pub fn meets(path: &PathInfo, area: &MarkArea) -> bool {
    let ink = &path.ink_bounds;
    if ink.right < area.bounds.left
        || ink.left > area.bounds.right
        || ink.top < area.bounds.bottom
        || ink.bottom > area.bounds.top
    {
        return false;
    }
    let fill = path.fill || !path.stroke;
    let (subpaths, closed) = flatten(path);
    let half = ((ink.width() - path.bounds.width()) / 2.0).max(0.0);
    for (s, points) in subpaths.iter().enumerate() {
        let wrap = fill || closed[s];
        for i in 0..points.len() {
            if i + 1 == points.len() && !wrap {
                break;
            }
            let reach = geometry::distance(points[i], points[(i + 1) % points.len()], area);
            if fill && reach == 0.0 {
                return true;
            }
            if path.stroke && reach <= half {
                return true;
            }
        }
    }
    if !fill {
        return false;
    }
    let n = area.points.len() as f64;
    let centre = (
        area.points.iter().map(|p| p.0).sum::<f64>() / n,
        area.points.iter().map(|p| p.1).sum::<f64>() / n,
    );
    area.points
        .iter()
        .copied()
        .chain([centre])
        .any(|p| geometry::inside(&subpaths, path.even_odd, p.0, p.1))
}

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn near(a: Pt, b: Pt) -> bool {
    same(a.0, b.0) && same(a.1, b.1)
}

pub fn axis_rectangle(path: &PathInfo) -> Option<Rect> {
    let mut points: Vec<Pt> = Vec::new();
    for s in &path.segments {
        match s.kind {
            PathSegmentKind::Move if points.is_empty() => points.push((s.x1, s.y1)),
            PathSegmentKind::Line => points.push((s.x1, s.y1)),
            PathSegmentKind::Close => {}
            _ => return None,
        }
    }
    if points.len() == 5 && near(points[0], points[4]) {
        points.pop();
    }
    if points.len() != 4 {
        return None;
    }
    let horizontal_first = same(points[0].1, points[1].1)
        && same(points[1].0, points[2].0)
        && same(points[2].1, points[3].1)
        && same(points[3].0, points[0].0);
    let vertical_first = same(points[0].0, points[1].0)
        && same(points[1].1, points[2].1)
        && same(points[2].0, points[3].0)
        && same(points[3].1, points[0].1);
    if !horizontal_first && !vertical_first {
        return None;
    }
    let min = |f: fn(&Pt) -> f64| points.iter().map(f).fold(f64::MAX, f64::min);
    let max = |f: fn(&Pt) -> f64| points.iter().map(f).fold(f64::MIN, f64::max);
    Some(Rect {
        left: min(|p| p.0),
        bottom: min(|p| p.1),
        right: max(|p| p.0),
        top: max(|p| p.1),
    })
}

fn rect_corners(r: &Rect) -> Vec<Pt> {
    vec![
        (r.left, r.bottom),
        (r.right, r.bottom),
        (r.right, r.top),
        (r.left, r.top),
    ]
}

// A band to the left and right over the full height and the strips above and below between them.
fn subtract(r: &Rect, cut: &Rect) -> Vec<Rect> {
    if cut.right <= r.left || cut.left >= r.right || cut.top <= r.bottom || cut.bottom >= r.top {
        return vec![*r];
    }
    let (left, right) = (cut.left.max(r.left), cut.right.min(r.right));
    let mut out = Vec::new();
    if cut.left > r.left {
        out.push(Rect::new(r.left, r.bottom, cut.left, r.top));
    }
    if cut.right < r.right {
        out.push(Rect::new(cut.right, r.bottom, r.right, r.top));
    }
    if cut.top < r.top {
        out.push(Rect::new(left, cut.top, right, r.top));
    }
    if cut.bottom > r.bottom {
        out.push(Rect::new(left, r.bottom, right, cut.bottom));
    }
    out
}

/// The rectangle with the boxes of the marks taken out, as polygons.
pub fn around(rect: &Rect, hit: &[&MarkArea]) -> Vec<Vec<Pt>> {
    let mut pieces = vec![*rect];
    for area in hit {
        pieces = pieces
            .iter()
            .flat_map(|p| subtract(p, &area.bounds))
            .collect();
    }
    pieces.iter().map(rect_corners).collect()
}

/// The outline of a clipping path with the boxes of the marks taken out: each subpath, flattened, cut to the rectangles
/// around the marks. Empty when nothing is left or the work would be too much; the caller then clips to nothing, which
/// only hides more.
pub fn outside(path: &PathInfo, hit: &[&MarkArea]) -> Vec<Vec<Pt>> {
    let mut pieces = vec![path.bounds];
    for area in hit {
        pieces = pieces
            .iter()
            .flat_map(|p| subtract(p, &area.bounds))
            .collect();
        if pieces.len() > MAX_PIECES {
            return Vec::new();
        }
    }
    let (subpaths, _) = flatten(path);
    let mut result = Vec::new();
    if pieces.len() * subpaths.len() > MAX_CLIP_WORK {
        return result;
    }
    for piece in &pieces {
        let boxed = MarkArea::new(&rect_corners(piece));
        if !boxed.is_usable() {
            continue;
        }
        for subpath in &subpaths {
            if subpath.len() < 3 {
                continue;
            }
            let cut = geometry::clip(subpath, &boxed);
            if cut.len() >= 3 && geometry::area(&cut) > 1e-9 {
                result.push(cut);
            }
        }
    }
    result
}
