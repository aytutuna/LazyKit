//! The scalloped border of /BE /S /C (ISO 32000-1 12.5.4): a closed path replaced by a chain of outward arcs.

use crate::canvas::Canvas;

const MAX_POINTS: usize = 20_000;

pub type Point = (f64, f64);

pub fn spacing(intensity: i64) -> f64 {
    6.0 + 4.0 * intensity.clamp(1, 2) as f64
}

/// How far an arc bulges out of the path it replaces.
pub fn bulge(intensity: i64) -> f64 {
    spacing(intensity) * 0.4
}

fn distance(p: Point, q: Point) -> f64 {
    ((q.0 - p.0) * (q.0 - p.0) + (q.1 - p.1) * (q.1 - p.1)).sqrt()
}

/// The corners with the edges cut into pieces about `spacing` long, so that every corner stays a join between two
/// arcs.
pub fn resample(corners: &[Point], spacing: f64) -> Vec<Point> {
    let mut perimeter = 0.0;
    for i in 0..corners.len() {
        perimeter += distance(corners[i], corners[(i + 1) % corners.len()]);
    }
    let spacing = spacing.max(perimeter / MAX_POINTS as f64);
    let mut points = Vec::new();
    for i in 0..corners.len() {
        let p = corners[i];
        let q = corners[(i + 1) % corners.len()];
        let pieces = ((distance(p, q) / spacing).ceil() as usize).max(1);
        for k in 0..pieces {
            let t = k as f64 / pieces as f64;
            points.push((p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t));
        }
    }
    points
}

/// Points equally far apart along the ellipse's own length, at most `spacing` apart.
pub fn ellipse_points(left: f64, bottom: f64, right: f64, top: f64, spacing: f64) -> Vec<Point> {
    const STEPS: usize = 720;
    let (cx, cy) = ((left + right) / 2.0, (bottom + top) / 2.0);
    let (rx, ry) = ((right - left) / 2.0, (top - bottom) / 2.0);
    let mut dense = vec![(0.0, 0.0); STEPS + 1];
    let mut length = vec![0.0; STEPS + 1];
    for i in 0..=STEPS {
        let angle = 2.0 * std::f64::consts::PI * i as f64 / STEPS as f64;
        dense[i] = (cx + rx * angle.cos(), cy + ry * angle.sin());
        if i > 0 {
            length[i] = length[i - 1] + distance(dense[i - 1], dense[i]);
        }
    }
    let count = ((length[STEPS] / spacing).ceil()).clamp(6.0, MAX_POINTS as f64) as usize;
    let mut points = Vec::with_capacity(count);
    let mut at = 0;
    for k in 0..count {
        let target = length[STEPS] * k as f64 / count as f64;
        while at < STEPS - 1 && length[at + 1] < target {
            at += 1;
        }
        let span = length[at + 1] - length[at];
        let t = if span > 0.0 {
            (target - length[at]) / span
        } else {
            0.0
        };
        points.push((
            dense[at].0 + (dense[at + 1].0 - dense[at].0) * t,
            dense[at].1 + (dense[at + 1].1 - dense[at].1) * t,
        ));
    }
    points
}

pub fn rect_points(left: f64, bottom: f64, right: f64, top: f64, spacing: f64) -> Vec<Point> {
    resample(
        &[(left, bottom), (right, bottom), (right, top), (left, top)],
        spacing,
    )
}

/// Adds the closed scalloped path of the points, which must run once around the shape.
pub fn draw(canvas: &mut Canvas, points: &[Point]) {
    if points.len() < 3 {
        return;
    }
    let mut area = 0.0;
    for i in 0..points.len() {
        let (x1, y1) = points[i];
        let (x2, y2) = points[(i + 1) % points.len()];
        area += x1 * y2 - x2 * y1;
    }
    // Outward is to the right of a counter-clockwise walk, to the left of a clockwise one.
    let side = if area >= 0.0 { 1.0 } else { -1.0 };
    canvas.move_to(points[0].0, points[0].1);
    for i in 0..points.len() {
        let p = points[i];
        let q = points[(i + 1) % points.len()];
        let length = distance(p, q);
        if length < 1e-6 {
            continue;
        }
        // A cubic whose handles stand 4/3 of the height out peaks at that height.
        let h = length * 0.4 * 4.0 / 3.0;
        let nx = side * (q.1 - p.1) / length * h;
        let ny = -side * (q.0 - p.0) / length * h;
        canvas.curve_to([p.0 + nx, p.1 + ny, q.0 + nx, q.1 + ny, q.0, q.1]);
    }
    canvas.w.close();
}
