//! The preset shapes of DrawingML that slides use most, as outlines in a box of width w and height h with the corner at
//! 0, 0, following the formulas of the presetShapeDefinitions of ECMA-376. Adjust values are in hundredths of a percent
//! as the file states them.

use std::collections::HashMap;

use crate::model::PathCommand;

const KAPPA: f64 = 0.5522847498307936;

/// A plane transform: x' = A x + C y + E, y' = B x + D y + F.
#[derive(Debug, Clone, Copy)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub fn translate(x: f64, y: f64) -> Affine {
        Affine {
            e: x,
            f: y,
            ..Affine::IDENTITY
        }
    }

    pub fn scale(x: f64, y: f64) -> Affine {
        Affine {
            a: x,
            d: y,
            ..Affine::IDENTITY
        }
    }

    /// A turn clockwise on a page whose y runs down. Right angles are exact.
    pub fn rotate(degrees: f64) -> Affine {
        let mut degrees = degrees % 360.0;
        if degrees < 0.0 {
            degrees += 360.0;
        }
        let (cos, sin) = if degrees == 0.0 {
            (1.0, 0.0)
        } else if degrees == 90.0 {
            (0.0, 1.0)
        } else if degrees == 180.0 {
            (-1.0, 0.0)
        } else if degrees == 270.0 {
            (0.0, -1.0)
        } else {
            let radians = degrees * std::f64::consts::PI / 180.0;
            (radians.cos(), radians.sin())
        };
        Affine {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            e: 0.0,
            f: 0.0,
        }
    }

    /// The transform that applies `first` and then this one.
    pub fn multiply(&self, first: &Affine) -> Affine {
        Affine {
            a: self.a * first.a + self.c * first.b,
            b: self.b * first.a + self.d * first.b,
            c: self.a * first.c + self.c * first.d,
            d: self.b * first.c + self.d * first.d,
            e: self.a * first.e + self.c * first.f + self.e,
            f: self.b * first.e + self.d * first.f + self.f,
        }
    }

    pub fn length(x: f64, y: f64) -> f64 {
        (x * x + y * y).sqrt()
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
}

const PRESETS: [&str; 20] = [
    "rect",
    "roundRect",
    "ellipse",
    "triangle",
    "rtTriangle",
    "diamond",
    "parallelogram",
    "trapezoid",
    "pentagon",
    "hexagon",
    "octagon",
    "chevron",
    "homePlate",
    "star5",
    "rightArrow",
    "leftArrow",
    "upArrow",
    "downArrow",
    "line",
    "straightConnector1",
];

pub fn supports(preset: &str) -> bool {
    PRESETS.contains(&preset)
}

pub fn is_line(preset: &str) -> bool {
    matches!(preset, "line" | "straightConnector1")
}

pub type Adjust = HashMap<String, f64>;

pub fn build(preset: &str, w: f64, h: f64, adjust: &Adjust) -> Vec<PathCommand> {
    let adj = |name: &str, fallback: f64, max: f64| {
        adjust
            .get(name)
            .copied()
            .unwrap_or(fallback)
            .clamp(0.0, max)
    };
    let ss = w.min(h);
    // The upper bounds that depend on the box: a ratio of the long side to the short one, 0 for a box without area.
    let by_width = |factor: f64| if ss > 0.0 { factor * w / ss } else { 0.0 };
    match preset {
        "line" | "straightConnector1" => vec![PathCommand::Move(0.0, 0.0), PathCommand::Line(w, h)],
        "roundRect" => {
            let r = ss * adj("adj", 16667.0, 50_000.0) / 100_000.0;
            let k = r * KAPPA;
            vec![
                PathCommand::Move(r, 0.0),
                PathCommand::Line(w - r, 0.0),
                curve(w - r + k, 0.0, w, r - k, w, r),
                PathCommand::Line(w, h - r),
                curve(w, h - r + k, w - r + k, h, w - r, h),
                PathCommand::Line(r, h),
                curve(r - k, h, 0.0, h - r + k, 0.0, h - r),
                PathCommand::Line(0.0, r),
                curve(0.0, r - k, r - k, 0.0, r, 0.0),
                PathCommand::Close,
            ]
        }
        "ellipse" => ellipse(w / 2.0, h / 2.0, w / 2.0, h / 2.0),
        "triangle" => polygon(&[
            (0.0, h),
            (w * adj("adj", 50_000.0, 100_000.0) / 100_000.0, 0.0),
            (w, h),
        ]),
        "rtTriangle" => polygon(&[(0.0, h), (0.0, 0.0), (w, h)]),
        "diamond" => polygon(&[(0.0, h / 2.0), (w / 2.0, 0.0), (w, h / 2.0), (w / 2.0, h)]),
        "parallelogram" => {
            let x = ss * adj("adj", 25_000.0, by_width(100_000.0)) / 100_000.0;
            polygon(&[(0.0, h), (x, 0.0), (w, 0.0), (w - x, h)])
        }
        "trapezoid" => {
            let x = ss * adj("adj", 25_000.0, by_width(50_000.0)) / 100_000.0;
            polygon(&[(0.0, h), (x, 0.0), (w - x, 0.0), (w, h)])
        }
        "pentagon" => star(5, w, h, 1.0, 1.05146, 1.10557),
        "star5" => star(
            5,
            w,
            h,
            adj("adj", 19098.0, 50_000.0) / 50_000.0,
            1.05146,
            1.10557,
        ),
        "hexagon" => {
            let x = ss * adj("adj", 25_000.0, by_width(50_000.0)) / 100_000.0;
            polygon(&[
                (0.0, h / 2.0),
                (x, 0.0),
                (w - x, 0.0),
                (w, h / 2.0),
                (w - x, h),
                (x, h),
            ])
        }
        "octagon" => {
            let x = ss * adj("adj", 29289.0, 50_000.0) / 100_000.0;
            polygon(&[
                (0.0, x),
                (x, 0.0),
                (w - x, 0.0),
                (w, x),
                (w, h - x),
                (w - x, h),
                (x, h),
                (0.0, h - x),
            ])
        }
        "chevron" => {
            let x = ss * adj("adj", 50_000.0, by_width(100_000.0)) / 100_000.0;
            polygon(&[
                (0.0, 0.0),
                (w - x, 0.0),
                (w, h / 2.0),
                (w - x, h),
                (0.0, h),
                (x, h / 2.0),
            ])
        }
        "homePlate" => {
            let x = w - ss * adj("adj", 50_000.0, by_width(100_000.0)) / 100_000.0;
            polygon(&[(0.0, 0.0), (x, 0.0), (w, h / 2.0), (x, h), (0.0, h)])
        }
        "rightArrow" => arrow(w, h, adj("adj1", 50_000.0, 100_000.0), adjust, false, false),
        "leftArrow" => arrow(w, h, adj("adj1", 50_000.0, 100_000.0), adjust, true, false),
        "downArrow" => arrow(h, w, adj("adj1", 50_000.0, 100_000.0), adjust, false, true),
        "upArrow" => arrow(h, w, adj("adj1", 50_000.0, 100_000.0), adjust, true, true),
        _ => polygon(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]),
    }
}

fn curve(x1: f64, y1: f64, x2: f64, y2: f64, x: f64, y: f64) -> PathCommand {
    PathCommand::Curve {
        x1,
        y1,
        x2,
        y2,
        x,
        y,
    }
}

fn polygon(points: &[(f64, f64)]) -> Vec<PathCommand> {
    let mut list = Vec::with_capacity(points.len() + 1);
    for (i, &(x, y)) in points.iter().enumerate() {
        list.push(if i == 0 {
            PathCommand::Move(x, y)
        } else {
            PathCommand::Line(x, y)
        });
    }
    list.push(PathCommand::Close);
    list
}

fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> Vec<PathCommand> {
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    vec![
        PathCommand::Move(cx - rx, cy),
        curve(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry),
        curve(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy),
        curve(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry),
        curve(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy),
        PathCommand::Close,
    ]
}

// The outline of an n-pointed star: the points on the ellipse of the box (stretched by hf and vf as the definitions do
// so that the points touch its edges) and the inner corners at the fraction `inner` of that radius, half a step between.
fn star(points: usize, w: f64, h: f64, inner: f64, hf: f64, vf: f64) -> Vec<PathCommand> {
    let rx = w / 2.0 * hf;
    let ry = h / 2.0 * vf;
    let cx = w / 2.0;
    let cy = h / 2.0 * vf;
    let count = if inner < 1.0 { points * 2 } else { points };
    let mut list = Vec::with_capacity(count + 1);
    for i in 0..count {
        let angle = (-90.0 + 360.0 * i as f64 / count as f64) * std::f64::consts::PI / 180.0;
        let scale = if inner < 1.0 && i % 2 == 1 {
            inner
        } else {
            1.0
        };
        let x = cx + rx * scale * angle.cos();
        let y = cy + ry * scale * angle.sin();
        list.push(if i == 0 {
            PathCommand::Move(x, y)
        } else {
            PathCommand::Line(x, y)
        });
    }
    list.push(PathCommand::Close);
    list
}

// An arrow pointing right in a box of length x thickness, mirrored for left, and turned into the other axis for up and
// down.
fn arrow(
    length: f64,
    thickness: f64,
    shaft: f64,
    adjust: &Adjust,
    reverse: bool,
    vertical: bool,
) -> Vec<PathCommand> {
    let ss = length.min(thickness);
    let max_head = if ss > 0.0 {
        100_000.0 * length / ss
    } else {
        0.0
    };
    let head = ss
        * adjust
            .get("adj2")
            .copied()
            .unwrap_or(50_000.0)
            .clamp(0.0, max_head)
        / 100_000.0;
    let half = thickness * shaft / 200_000.0;
    let mid = thickness / 2.0;
    let x = length - head;
    let mut points = [
        (0.0, mid - half),
        (x, mid - half),
        (x, 0.0),
        (length, mid),
        (x, thickness),
        (x, mid + half),
        (0.0, mid + half),
    ];
    for p in points.iter_mut() {
        let (mut px, py) = *p;
        if reverse {
            px = length - px;
        }
        *p = if vertical { (py, px) } else { (px, py) };
    }
    polygon(&points)
}
