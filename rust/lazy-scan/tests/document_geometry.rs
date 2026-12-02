mod common;

use common::pages::{self, Turn};
use lazy_image::Rgba;
use lazy_scan::Point;
use lazy_scan::document_geometry::{
    GeometryPlan, PageRejection, TextAxis, border_color, correct, edge_insets,
    estimate_text_layout, find_page, plan, rect_at_angle,
};
use lazy_scan::gray_image::GrayImage;
use lazy_scan::region::PhotoRegion;
use serde_json::Value;

// Lazy Scan's synthetic pages (the same bytes in Swift, C# and here, checked by checksum), run through the sheet finder, the text
// layout and the crop and straighten plan. testdata/scan/document-geometry.json holds what the C# code makes of each page.

fn set(page: &mut GrayImage, x: usize, y: usize, w: usize, h: usize, value: u8) {
    let width = page.width();
    for py in y..y + h {
        for px in x..x + w {
            page.gray.data[py * width + px] = value;
        }
    }
}

fn page(name: &str) -> GrayImage {
    let turned = |turn: Turn| pages::turned(&pages::text_page(), turn, 245);
    match name {
        "text" => pages::text_page(),
        "text+3" => turned(pages::PLUS_3),
        "text-1.5" => turned(pages::MINUS_1_POINT_5),
        "text+6.5" => turned(pages::PLUS_6_POINT_5),
        "text+0.1" => turned(pages::PLUS_0_POINT_1),
        "sheet-shadow" => pages::sheet_on_backdrop(pages::PLUS_2, 245, 250, 2, 0x5EE7_0001),
        "sheet-dark" => pages::sheet_on_backdrop(pages::MINUS_4, 30, 240, 0, 0x5EE7_0002),
        "sheet-faint" => pages::sheet_on_backdrop(pages::PLUS_2, 245, 248, 0, 0x5EE7_0003),
        "sheet-straight" => pages::sheet_on_backdrop(pages::STRAIGHT, 30, 240, 0, 0x5EE7_0004),
        "dense" => pages::dense_text_page(),
        "boxed" => pages::boxed_form(),
        "blank" => pages::clean_blank(),
        "noisy-blank" => pages::noisy_blank(),
        "page-number" => pages::page_number(),
        "corner-marks" => {
            let mut p = turned(pages::PLUS_3);
            for (x, y) in [(6, 6), (834, 6), (6, 1084), (834, 1084)] {
                set(&mut p, x, y, 10, 10, 30);
            }
            p
        }
        "framed" => {
            let mut p = pages::text_page();
            let (w, h) = (p.width(), p.height());
            set(&mut p, 0, 0, w, 1, 20);
            set(&mut p, 0, h - 1, w, 1, 20);
            set(&mut p, 0, 0, 1, h, 20);
            set(&mut p, w - 1, 0, 1, h, 20);
            p
        }
        "picture-on-text" => {
            let mut p = pages::text_page();
            set(&mut p, 205, 280, 440, 540, 245);
            set(&mut p, 225, 300, 400, 500, 60);
            p
        }
        "card-beside" => {
            let mut p = pages::sheet_on_backdrop(pages::STRAIGHT, 30, 240, 0, 0x5EE7_0005);
            set(&mut p, 740, 100, 100, 200, 240);
            p
        }
        "strip-beside" => {
            let mut p = pages::sheet_on_backdrop(pages::STRAIGHT, 30, 240, 0, 0x5EE7_0005);
            set(&mut p, 760, 100, 10, 150, 240);
            p
        }
        "card-small" => {
            let mut p = GrayImage::filled(850, 1100, 30);
            set(&mut p, 300, 400, 200, 300, 240);
            p
        }
        "text-sideways" => pages::quarter_turned(&turned(pages::PLUS_2)),
        other => panic!("no page {other}"),
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * (1.0 + b.abs())
}

fn region(v: &Value) -> Option<PhotoRegion> {
    let n: Vec<f64> = v.as_array()?.iter().map(|x| x.as_f64().unwrap()).collect();
    Some(PhotoRegion::new(Point::new(n[0], n[1]), n[2], n[3], n[4]))
}

fn same_region(got: Option<PhotoRegion>, want: &Value, what: &str) {
    match (got, region(want)) {
        (None, None) => {}
        (Some(g), Some(w)) => assert!(
            close(g.center.x, w.center.x)
                && close(g.center.y, w.center.y)
                && close(g.width, w.width)
                && close(g.height, w.height)
                && close(g.angle_degrees, w.angle_degrees),
            "{what}: {g:?} against {w:?}"
        ),
        (g, w) => panic!("{what}: {g:?} against {w:?}"),
    }
}

fn same_plan(got: Option<GeometryPlan>, want: &Value, what: &str) {
    if want.is_null() {
        assert!(got.is_none(), "{what}: {got:?}");
        return;
    }
    let got = got.unwrap_or_else(|| panic!("{what}: no plan"));
    assert_eq!(
        format!("{:?}", got.action),
        want["action"].as_str().unwrap(),
        "{what}"
    );
    assert_eq!(
        format!("{:?}", got.basis),
        want["basis"].as_str().unwrap(),
        "{what}"
    );
    assert!(
        close(got.angle_degrees, want["angle"].as_f64().unwrap()),
        "{what} angle {}",
        got.angle_degrees
    );
    same_region(got.page, &want["page"], what);
    let canvas = want["canvas"].as_array().unwrap();
    assert!(
        close(got.canvas.0, canvas[0].as_f64().unwrap())
            && close(got.canvas.1, canvas[1].as_f64().unwrap()),
        "{what} canvas"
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
fn the_pages_are_the_same_bytes_as_in_swift_and_c_sharp() {
    assert_eq!(pages::checksum(&pages::text_page()), 0xF559_B7D5);
    assert_eq!(
        pages::checksum(&pages::turned(&pages::text_page(), pages::PLUS_3, 245)),
        0x944A_54E5
    );
    assert_eq!(
        pages::checksum(&pages::turned(
            &pages::text_page(),
            pages::MINUS_1_POINT_5,
            245
        )),
        0x04B3_2746
    );
    assert_eq!(
        pages::checksum(&pages::sheet_on_backdrop(
            pages::PLUS_2,
            245,
            250,
            2,
            0x5EE7_0001
        )),
        0x25E9_2C27
    );
    assert_eq!(
        pages::checksum(&pages::sheet_on_backdrop(
            pages::MINUS_4,
            30,
            240,
            0,
            0x5EE7_0002
        )),
        0xA945_0876
    );
}

#[test]
fn every_page_matches_the_c_sharp_results() {
    let vectors = common::json("document-geometry.json");
    for (name, want) in vectors.as_object().unwrap() {
        if name == "about" || name == "correct_300" {
            continue;
        }
        let gray = page(name);
        let search = find_page(&gray);
        same_region(search.page, &want["page"], name);
        let s = &want["search"];
        assert_eq!(
            format!("{:?}", search.rejection),
            s["rejection"].as_str().unwrap(),
            "{name}"
        );
        same_region(search.candidate, &s["candidate"], name);
        assert!(
            close(search.area_fraction, s["area"].as_f64().unwrap()),
            "{name} area"
        );
        assert!(
            close(search.fill, s["fill"].as_f64().unwrap()),
            "{name} fill"
        );
        assert_eq!(
            search.outside_marks as u64,
            s["marks"].as_u64().unwrap(),
            "{name}"
        );
        assert_eq!(
            search.touches_border,
            s["touches"].as_bool().unwrap(),
            "{name}"
        );
        assert_eq!(
            search.hull.len() as u64,
            s["hull"].as_u64().unwrap(),
            "{name}"
        );

        let t = estimate_text_layout(&gray);
        let w = &want["text"];
        assert_eq!(
            format!("{:?}", t.axis),
            w["axis"].as_str().unwrap(),
            "{name}"
        );
        assert!(
            close(t.skew_degrees, w["skew"].as_f64().unwrap()),
            "{name} skew {}",
            t.skew_degrees
        );
        assert!(
            close(t.confidence, w["confidence"].as_f64().unwrap()),
            "{name} confidence {}",
            t.confidence
        );
        assert_eq!(t.ink_points as u64, w["points"].as_u64().unwrap(), "{name}");

        same_plan(
            plan(&gray, true, true),
            &want["plan_tt"],
            &format!("{name} crop+straighten"),
        );
        same_plan(
            plan(&gray, true, false),
            &want["plan_tf"],
            &format!("{name} crop"),
        );
        same_plan(
            plan(&gray, false, true),
            &want["plan_ft"],
            &format!("{name} straighten"),
        );

        let done = correct(&pages::enlarged(&gray, 1), 100, true, true);
        let c = &want["correct"];
        match (done, c.is_null()) {
            (None, true) => {}
            (Some(done), false) => {
                let size = c["size"].as_array().unwrap();
                assert_eq!(
                    [done.image.width as u64, done.image.height as u64],
                    [size[0].as_u64().unwrap(), size[1].as_u64().unwrap()],
                    "{name}"
                );
                assert_eq!(
                    fnv64(&done.image.data),
                    c["sum"].as_str().unwrap(),
                    "{name} pixels"
                );
                assert_eq!(
                    done.geometry.cropped,
                    c["cropped"].as_bool().unwrap(),
                    "{name}"
                );
                same_region(Some(done.region), &c["region"], name);
            }
            (done, _) => panic!("{name}: correct gave {:?}", done.map(|d| d.plan)),
        }
    }
}

#[test]
fn correct_at_300_dpi_matches_the_c_sharp_pixels() {
    let vectors = common::json("document-geometry.json");
    for (name, want) in vectors["correct_300"].as_object().unwrap() {
        let scan = pages::enlarged(&page(name), 3);
        let done =
            correct(&scan, 300, true, true).unwrap_or_else(|| panic!("{name}: no correction"));
        let size = want["size"].as_array().unwrap();
        assert_eq!(
            [done.image.width as u64, done.image.height as u64],
            [size[0].as_u64().unwrap(), size[1].as_u64().unwrap()],
            "{name}"
        );
        assert_eq!(
            fnv64(&done.image.data),
            want["sum"].as_str().unwrap(),
            "{name} pixels"
        );
        assert!(
            close(done.geometry.angle_degrees, want["angle"].as_f64().unwrap()),
            "{name} angle"
        );
        same_region(Some(done.region), &want["region"], name);
    }
}

#[test]
fn the_swift_tests_expectations_hold() {
    let layout = estimate_text_layout(&page("text+3"));
    assert!(layout.is_confident() && layout.axis == TextAxis::Horizontal);
    assert!((layout.skew_degrees - 3.0).abs() <= 0.15);
    assert_eq!(
        estimate_text_layout(&page("text-sideways")).axis,
        TextAxis::Vertical
    );
    for name in ["blank", "noisy-blank", "page-number"] {
        assert!(!estimate_text_layout(&page(name)).is_confident(), "{name}");
        assert!(plan(&page(name), false, true).is_none(), "{name}");
    }
    assert!(plan(&page("text+0.1"), false, true).is_none());
    assert_eq!(
        find_page(&page("framed")).rejection,
        PageRejection::FillsScan
    );
    assert_eq!(
        find_page(&page("dense")).rejection,
        PageRejection::TextAround
    );
    assert_eq!(
        find_page(&page("card-beside")).rejection,
        PageRejection::OtherObjects
    );
    assert!(find_page(&page("strip-beside")).page.is_some());
    assert_eq!(
        find_page(&page("card-small")).rejection,
        PageRejection::TooSmall
    );
}

#[test]
fn the_helpers_match_their_swift_tests() {
    let points = [
        Point::new(0.0, 0.0),
        Point::new(100.0, 0.0),
        Point::new(100.0, 50.0),
        Point::new(0.0, 50.0),
    ];
    let straight = rect_at_angle(&points, 0.0);
    assert_eq!(
        (straight.center, straight.width, straight.height),
        (Point::new(50.0, 25.0), 100.0, 50.0)
    );

    let mut gray = GrayImage::filled(200, 300, 240);
    for y in 0..300 {
        gray.gray.data[y * 200] = 150;
        gray.gray.data[y * 200 + 1] = 170;
        gray.gray.data[y * 200 + 189] = 20;
    }
    assert_eq!(edge_insets(&pages::enlarged(&gray, 1), 100), (2, 0, 0, 0));
    assert_eq!(
        border_color(&Rgba::filled(100, 100, 10, 20, 30), 100),
        [10, 20, 30]
    );
}

#[test]
fn hostile_sizes_are_refused_not_walked() {
    assert!(correct(&Rgba::new(0, 0, vec![]), 100, true, true).is_none());
    assert!(correct(&Rgba::filled(3, 3, 9, 9, 9), 0, true, true).is_none());
    assert!(find_page(&GrayImage::filled(15, 15, 200)).page.is_none());
    assert_eq!(
        estimate_text_layout(&GrayImage::filled(1, 1, 0)).axis,
        TextAxis::Unknown
    );
}
