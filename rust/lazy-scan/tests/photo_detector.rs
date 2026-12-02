mod common;

use lazy_image::Rgba;
use lazy_scan::Point;
use lazy_scan::photo_detector::{Options, detect_regions, extract_photo, refine_region};
use lazy_scan::region::PhotoRegion;
use serde_json::Value;

// The flatbed scenes of Lazy Scan's PhotoDetectorTests, drawn the same way. testdata/scan/photo-detector.json holds what the C#
// detector makes of them; the Swift tests' own tolerances are asserted below as well.

struct Bed(f64, f64, f64, f64, f64, (f64, f64, f64));

fn render(photos: &[Bed]) -> Rgba {
    let (width, height) = (1275usize, 1650usize);
    let bg = (0.96f64 * 255.0).round() as u8;
    let mut image = Rgba::filled(width, height, bg, bg, bg);
    for p in photos {
        let a = p.4 * std::f64::consts::PI / 180.0;
        let (sin, cos) = a.sin_cos();
        let (hw, hh) = (p.2 / 2.0, p.3 / 2.0);
        let byte = |v: f64| (v * 255.0).round() as u8;
        let (r, g, b) = (byte(p.5.0), byte(p.5.1), byte(p.5.2));
        let half_diag = (hw * hw + hh * hh).sqrt();
        let min_x = (p.0 - half_diag).max(0.0) as usize;
        let max_x = ((p.0 + half_diag).ceil() as usize).min(width - 1);
        let min_y = (p.1 - half_diag).max(0.0) as usize;
        let max_y = ((p.1 + half_diag).ceil() as usize).min(height - 1);
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let (dx, dy) = (px as f64 + 0.5 - p.0, py as f64 + 0.5 - p.1);
                let lx = dx * cos + dy * sin;
                let ly = -dx * sin + dy * cos;
                if lx.abs() > hw || ly.abs() > hh {
                    continue;
                }
                let i = (py * width + px) * 4;
                image.data[i..i + 3].copy_from_slice(&[r, g, b]);
            }
        }
    }
    image
}

const RED: (f64, f64, f64) = (0.80, 0.12, 0.12);
const BLUE: (f64, f64, f64) = (0.10, 0.25, 0.80);

fn scene(name: &str) -> Rgba {
    render(&match name {
        "three" => vec![
            Bed(300.0, 350.0, 450.0, 300.0, -15.0, RED),
            Bed(900.0, 400.0, 350.0, 350.0, 0.0, BLUE),
            Bed(550.0, 1150.0, 500.0, 350.0, 20.0, (0.10, 0.60, 0.18)),
        ],
        "single" => vec![Bed(637.0, 825.0, 600.0, 420.0, 10.0, (0.85, 0.55, 0.10))],
        "empty" => vec![],
        "scrap" => vec![
            Bed(300.0, 350.0, 450.0, 300.0, -15.0, RED),
            Bed(900.0, 1300.0, 100.0, 100.0, 0.0, (0.20, 0.15, 0.75)),
        ],
        "exact" => vec![Bed(600.0, 700.0, 400.0, 300.0, 0.0, RED)],
        "border" => vec![
            Bed(600.0, 700.0, 432.0, 332.0, 0.0, (1.0, 1.0, 1.0)),
            Bed(600.0, 700.0, 400.0, 300.0, 0.0, (0.15, 0.20, 0.35)),
        ],
        "gap" => vec![
            Bed(400.0, 600.0, 400.0, 300.0, 0.0, RED),
            Bed(812.0, 600.0, 400.0, 300.0, 0.0, BLUE),
        ],
        "tilted" => vec![Bed(640.0, 800.0, 420.0, 300.0, 20.0, RED)],
        other => panic!("no scene {other}"),
    })
}

fn region(v: &Value) -> PhotoRegion {
    let n: Vec<f64> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    PhotoRegion::new(Point::new(n[0], n[1]), n[2], n[3], n[4])
}

fn same(a: &PhotoRegion, b: &PhotoRegion, what: &str) {
    // the C# and Rust sines differ in the last bits, which moves no pixel but can move an edge by far less than a thousandth
    let close = |x: f64, y: f64| (x - y).abs() < 1e-3;
    assert!(
        close(a.center.x, b.center.x)
            && close(a.center.y, b.center.y)
            && close(a.width, b.width)
            && close(a.height, b.height)
            && close(a.angle_degrees, b.angle_degrees),
        "{what}: {a:?} against {b:?}"
    );
}

fn fnv64(bytes: &[u8]) -> String {
    let mut h = 14695981039346656037u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{h:016x}")
}

#[test]
fn every_scene_matches_the_c_sharp_regions() {
    let vectors = common::json("photo-detector.json");
    for (name, want) in vectors["detect"].as_object().unwrap() {
        let got = detect_regions(&scene(name), 150, &Options::default());
        let want = want.as_array().unwrap();
        assert_eq!(got.len(), want.len(), "{name}");
        for (g, w) in got.iter().zip(want) {
            same(g, &region(w), name);
        }
    }
}

#[test]
fn an_edge_inset_and_a_count_limit_match_the_c_sharp_regions() {
    let vectors = common::json("photo-detector.json");
    let options = Options {
        edge_inset_pixels: 4,
        max_photo_count: 2,
        ..Options::default()
    };
    let got = detect_regions(&scene("three"), 150, &options);
    let want = vectors["detect_inset"]["three"].as_array().unwrap();
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(want) {
        same(g, &region(w), "inset");
    }
}

#[test]
fn the_swift_tests_tolerances_hold() {
    let beds = [
        ("three", Point::new(300.0, 350.0), 450.0, 300.0),
        ("three", Point::new(900.0, 400.0), 350.0, 350.0),
        ("three", Point::new(550.0, 1150.0), 500.0, 350.0),
    ];
    let found = detect_regions(&scene("three"), 150, &Options::default());
    assert_eq!(found.len(), 3);
    for (_, center, w, h) in beds {
        let m = found
            .iter()
            .min_by(|a, b| {
                a.center
                    .distance_to(center)
                    .total_cmp(&b.center.distance_to(center))
            })
            .unwrap();
        assert!(m.center.distance_to(center) <= 25.0);
        assert!((m.width - w).abs() <= w * 0.08 && (m.height - h).abs() <= h * 0.08);
    }
    assert!(detect_regions(&scene("empty"), 150, &Options::default()).is_empty());
    assert_eq!(
        detect_regions(&scene("scrap"), 150, &Options::default()).len(),
        1
    );
}

#[test]
fn extracts_match_the_c_sharp_pixels() {
    let vectors = common::json("photo-detector.json");
    let bed = scene("three");
    let regions = detect_regions(&bed, 150, &Options::default());
    for (i, r) in regions.iter().enumerate() {
        let want = &vectors["extract"][i.to_string()];
        for (key, deskew) in [("upright", true), ("box", false)] {
            let cut = extract_photo(&bed, r, deskew).unwrap();
            let w = want[key].as_array().unwrap();
            assert_eq!(
                [cut.width as u64, cut.height as u64],
                [w[0].as_u64().unwrap(), w[1].as_u64().unwrap()],
                "{i} {key}"
            );
            assert_eq!(fnv64(&cut.data), w[2].as_str().unwrap(), "{i} {key}");
        }
    }
}

#[test]
fn refinement_matches_the_c_sharp_numbers() {
    let vectors = common::json("photo-detector.json");
    let bg = 245.0 / 255.0;
    let cases = [
        (
            "loose",
            "exact",
            PhotoRegion::new(Point::new(606.0, 694.0), 430.0, 330.0, 0.0),
        ),
        (
            "tight",
            "exact",
            PhotoRegion::new(Point::new(597.0, 703.0), 380.0, 284.0, 0.0),
        ),
        (
            "rotated",
            "tilted",
            PhotoRegion::new(Point::new(652.0, 790.0), 450.0, 330.0, 20.0),
        ),
        (
            "gap",
            "gap",
            PhotoRegion::new(Point::new(404.0, 600.0), 412.0, 320.0, 0.0),
        ),
        (
            "background",
            "empty",
            PhotoRegion::new(Point::new(600.0, 700.0), 400.0, 300.0, 0.0),
        ),
    ];
    for (key, name, input) in cases {
        let got = refine_region(&input, &scene(name), bg);
        match (&vectors["refine"][key], got) {
            (Value::Null, None) => {}
            (want, Some(got)) => same(&got, &region(want), key),
            (want, got) => panic!("{key}: {got:?} against {want}"),
        }
    }
}

#[test]
fn hostile_pictures_and_regions_give_nothing_not_a_panic() {
    let mut options = Options::default();
    assert!(detect_regions(&Rgba::new(0, 0, vec![]), 150, &options).is_empty());
    assert!(detect_regions(&Rgba::filled(1, 1, 9, 9, 9), 0, &options).is_empty());
    options.max_photo_count = 0;
    assert!(detect_regions(&scene("three"), 150, &options).is_empty());
    let bed = Rgba::filled(64, 64, 200, 200, 200);
    for (w, h) in [
        (1e300, 1e300),
        (f64::NAN, 5.0),
        (f64::INFINITY, 5.0),
        (-4.0, 6.0),
    ] {
        let r = PhotoRegion::new(Point::new(32.0, 32.0), w, h, 10.0);
        assert!(refine_region(&r, &bed, 0.8).is_none());
        let _ = extract_photo(&bed, &r, true);
        let _ = extract_photo(&bed, &r, false);
    }
}

#[test]
fn a_merge_says_which_regions_came_through_untouched() {
    use lazy_scan::photo_detector::{merge_overlapping_origins, sort_row_major_by};
    let at = |x: f64, y: f64, w: f64, h: f64| PhotoRegion::new(Point::new(x, y), w, h, 0.0);
    let big = at(500.0, 500.0, 200.0, 300.0);
    let inside = at(520.0, 480.0, 50.0, 50.0);
    let far = at(100.0, 100.0, 60.0, 60.0);
    let merged = merge_overlapping_origins(vec![far, big, inside]);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].1, Some(0));
    // the rectangle around the two is the big one's own, and still counts as made by merging
    assert_eq!(merged[1].1, None);
    assert!(
        (merged[1].0.width - big.width).abs() < 1e-6
            && (merged[1].0.height - big.height).abs() < 1e-6
    );
    let apart = merge_overlapping_origins(vec![far, big]);
    assert_eq!(
        apart.iter().map(|m| m.1).collect::<Vec<_>>(),
        vec![Some(0), Some(1)]
    );
    // sorting keeps whatever each region carries
    let sorted = sort_row_major_by(vec![("b", big), ("a", far)], |t| t.1);
    assert_eq!(
        sorted.iter().map(|t| t.0).collect::<Vec<_>>(),
        vec!["a", "b"]
    );
}
