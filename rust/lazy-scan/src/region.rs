use crate::geometry::Point;

// The rotated rectangles of the flatbed scanner's page analyses: the photos on the glass, the sheet, a receipt, a card. They are
// Lazy Scan's DetectedPhotoRegion, Geometry.ConvexHull and Geometry.MinAreaRectOf, and give the same numbers.

/// A rotated rectangle in image pixels (origin top left, x right, y down). `angle_degrees` turns it with the standard rotation
/// matrix, ix = cx + x cos a - y sin a and iy = cy + x sin a + y cos a, so a positive angle is clockwise on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhotoRegion {
    pub center: Point,
    pub width: f64,
    pub height: f64,
    pub angle_degrees: f64,
}

impl PhotoRegion {
    pub fn new(center: Point, width: f64, height: f64, angle_degrees: f64) -> Self {
        PhotoRegion {
            center,
            width,
            height,
            angle_degrees,
        }
    }

    /// The corners in image pixels, in the order top left, top right, bottom right, bottom left of the region's own frame.
    pub fn corners(&self) -> [Point; 4] {
        let a = self.angle_degrees * std::f64::consts::PI / 180.0;
        let (s, c) = a.sin_cos();
        let (hw, hh) = (self.width / 2.0, self.height / 2.0);
        [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)]
            .map(|(x, y)| Point::new(self.center.x + x * c - y * s, self.center.y + x * s + y * c))
    }

    /// The axis-aligned box around the corners as (x, y, width, height).
    pub fn bounding_box(&self) -> (f64, f64, f64, f64) {
        let pts = self.corners();
        let min_x = pts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let min_y = pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        let max_x = pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        let max_y = pts.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
        (min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

/// z of (a - o) x (b - o): positive for a turn counterclockwise in the y-up sense.
fn cross_z(o: Point, a: Point, b: Point) -> f64 {
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
}

/// The convex hull by Andrew's monotone chain, counterclockwise in the y-up sense (clockwise on screen). Fewer than three
/// distinct points give those points; collinear points give the two ends.
pub fn convex_hull(points: &[Point]) -> Vec<Point> {
    let mut pts: Vec<Point> = points.to_vec();
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let mut lower: Vec<Point> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2 && cross_z(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0
        {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<Point> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross_z(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0
        {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// The smallest rectangle around a convex hull, by rotating calipers: every hull edge's direction is tried and all points are
/// projected onto it. The angle is brought into (-45, 45] with width and height exchanged for each quarter turn taken out. No
/// points, or points that coincide, give a rectangle of no size.
pub fn min_area_rect(hull: &[Point]) -> PhotoRegion {
    let Some(&first) = hull.first() else {
        return PhotoRegion::new(Point::default(), 0.0, 0.0, 0.0);
    };
    let n = hull.len();
    let mut best: Option<PhotoRegion> = None;
    let mut best_area = f64::MAX;
    for i in 0..n {
        let (p0, p1) = (hull[i], hull[(i + 1) % n]);
        let (ex, ey) = (p1.x - p0.x, p1.y - p0.y);
        let len = (ex * ex + ey * ey).sqrt();
        if len <= 1e-9 {
            continue;
        }
        let (dx, dy) = (ex / len, ey / len);
        let (nx, ny) = (-dy, dx);
        let (mut min_u, mut max_u) = (f64::MAX, f64::MIN);
        let (mut min_v, mut max_v) = (f64::MAX, f64::MIN);
        for p in hull {
            let u = p.x * dx + p.y * dy;
            let v = p.x * nx + p.y * ny;
            min_u = min_u.min(u);
            max_u = max_u.max(u);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        let (w, h) = (max_u - min_u, max_v - min_v);
        let area = w * h;
        if area < best_area {
            best_area = area;
            let (cu, cv) = ((min_u + max_u) / 2.0, (min_v + max_v) / 2.0);
            best = Some(PhotoRegion::new(
                Point::new(cu * dx + cv * nx, cu * dy + cv * ny),
                w,
                h,
                dy.atan2(dx) * 180.0 / std::f64::consts::PI,
            ));
        }
    }
    match best {
        Some(rect) => normalized(rect),
        None => PhotoRegion::new(first, 0.0, 0.0, 0.0),
    }
}

fn normalized(mut r: PhotoRegion) -> PhotoRegion {
    let mut a = r.angle_degrees % 180.0;
    if a > 90.0 {
        a -= 180.0;
    } else if a <= -90.0 {
        a += 180.0;
    }
    if a > 45.0 {
        a -= 90.0;
        std::mem::swap(&mut r.width, &mut r.height);
    } else if a <= -45.0 {
        a += 90.0;
        std::mem::swap(&mut r.width, &mut r.height);
    }
    r.angle_degrees = a;
    r
}

/// The unsigned area of a simple polygon.
pub fn polygon_area(pts: &[Point]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        sum += a.x * b.y - b.x * a.y;
    }
    sum.abs() / 2.0
}

/// A convex `subject` clipped by a convex `clip` whose vertices run counterclockwise in the y-up sense (Sutherland-Hodgman).
pub fn clip_polygon(subject: &[Point], clip: &[Point]) -> Vec<Point> {
    if clip.len() < 3 {
        return Vec::new();
    }
    let mut output: Vec<Point> = subject.to_vec();
    for i in 0..clip.len() {
        if output.is_empty() {
            break;
        }
        let (a, b) = (clip[i], clip[(i + 1) % clip.len()]);
        let inside = |p: Point| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) >= 0.0;
        let intersect = |p: Point, q: Point| {
            let (a1, b1) = (b.y - a.y, a.x - b.x);
            let c1 = a1 * a.x + b1 * a.y;
            let (a2, b2) = (q.y - p.y, p.x - q.x);
            let c2 = a2 * p.x + b2 * p.y;
            let det = a1 * b2 - a2 * b1;
            if det.abs() <= 1e-12 {
                return p;
            }
            Point::new((c1 * b2 - c2 * b1) / det, (a1 * c2 - a2 * c1) / det)
        };
        let input = std::mem::take(&mut output);
        for k in 0..input.len() {
            let current = input[k];
            let previous = input[(k + input.len() - 1) % input.len()];
            if inside(current) {
                if !inside(previous) {
                    output.push(intersect(previous, current));
                }
                output.push(current);
            } else if inside(previous) {
                output.push(intersect(previous, current));
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    #[test]
    fn the_hull_of_a_square_with_points_inside_is_its_four_corners() {
        let points = [
            p(0.0, 0.0),
            p(4.0, 0.0),
            p(4.0, 4.0),
            p(0.0, 4.0),
            p(2.0, 2.0),
            p(1.0, 3.0),
        ];
        assert_eq!(convex_hull(&points).len(), 4);
        assert_eq!(convex_hull(&[p(1.0, 1.0), p(1.0, 1.0)]), vec![p(1.0, 1.0)]);
        assert_eq!(
            convex_hull(&[p(0.0, 0.0), p(1.0, 1.0), p(2.0, 2.0)]).len(),
            2
        );
    }

    #[test]
    fn the_smallest_rectangle_of_a_turned_one_gives_its_size_and_a_normal_angle() {
        let region = PhotoRegion::new(p(50.0, 40.0), 30.0, 12.0, 20.0);
        let rect = min_area_rect(&convex_hull(&region.corners()));
        assert!((rect.width - 30.0).abs() < 1e-9 && (rect.height - 12.0).abs() < 1e-9);
        assert!((rect.angle_degrees - 20.0).abs() < 1e-9);
        assert!(rect.center.distance_to(p(50.0, 40.0)) < 1e-9);
        // a tall one reads as a wide one turned a quarter back
        let tall = min_area_rect(&convex_hull(
            &PhotoRegion::new(p(0.0, 0.0), 10.0, 30.0, 0.0).corners(),
        ));
        assert!((tall.width * tall.height - 300.0).abs() < 1e-9);
        assert!(tall.angle_degrees > -45.0 && tall.angle_degrees <= 45.0);
        assert_eq!(min_area_rect(&[]).width, 0.0);
    }

    #[test]
    fn two_overlapping_squares_clip_to_their_common_part() {
        let a = PhotoRegion::new(p(5.0, 5.0), 10.0, 10.0, 0.0).corners();
        let b = PhotoRegion::new(p(10.0, 5.0), 10.0, 10.0, 0.0).corners();
        assert!((polygon_area(&clip_polygon(&a, &b)) - 50.0).abs() < 1e-9);
    }
}
