mod common;

use lazy_image::Rgba;
use lazy_scan::Point;
use lazy_scan::id_card::{
    CARD_ASPECT, ColorMode, MAX_PAGE_DPI, Pick, PickKind, Rect, ScanArea, Side, Size,
    back_needs_turn, canvas_size, compose, compose_preview, detect, extract, flipped_in_place,
    front_place_on_back, long_side_inches, page_color_mode, page_dpi, page_file_base, pick_card,
    place, qualifies, score, side_file_base,
};
use lazy_scan::region::PhotoRegion;
use serde_json::Value;

// The ID card task of Lazy Scan's IdCardTests: regions, layouts, composed pages and flat beds. testdata/scan/id-card.json holds
// what the C# code makes of each; the Swift tests' own numbers are asserted below as well.

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

fn region(v: &Value) -> PhotoRegion {
    let n = v.as_array().unwrap();
    PhotoRegion::new(
        Point::new(num(&n[0]), num(&n[1])),
        num(&n[2]),
        num(&n[3]),
        num(&n[4]),
    )
}

fn size(v: &Value) -> Size {
    Size::new(num(&v[0]), num(&v[1]))
}

fn rect(v: &Value) -> Option<Rect> {
    v.as_array().map(|n| Rect {
        x: num(&n[0]),
        y: num(&n[1]),
        width: num(&n[2]),
        height: num(&n[3]),
    })
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

fn same_region(a: &PhotoRegion, b: &PhotoRegion, what: &str) {
    // the C# and Rust sines differ in the last bits, which can move an edge by far less than a thousandth
    let near = |x: f64, y: f64| (x - y).abs() < 1e-3;
    assert!(
        near(a.center.x, b.center.x)
            && near(a.center.y, b.center.y)
            && near(a.width, b.width)
            && near(a.height, b.height)
            && near(a.angle_degrees, b.angle_degrees),
        "{what}: {a:?} against {b:?}"
    );
}

fn same_rect(a: &Option<Rect>, b: &Option<Rect>, what: &str) {
    match (a, b) {
        (None, None) => {}
        (Some(a), Some(b)) => assert!(
            close(a.x, b.x)
                && close(a.y, b.y)
                && close(a.width, b.width)
                && close(a.height, b.height),
            "{what}: {a:?} against {b:?}"
        ),
        _ => panic!("{what}: {a:?} against {b:?}"),
    }
}

fn fnv64(bytes: &[u8]) -> String {
    let mut h = 14695981039346656037u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{h:016x}")
}

fn image_is(image: &Rgba, want: &Value, what: &str) {
    assert_eq!(
        (image.width as u64, image.height as u64),
        (want[0].as_u64().unwrap(), want[1].as_u64().unwrap()),
        "{what}"
    );
    assert_eq!(fnv64(&image.data), want[2].as_str().unwrap(), "{what}");
}

fn kind(name: &str) -> PickKind {
    match name {
        "Card" => PickKind::Card,
        "LargestRegion" => PickKind::LargestRegion,
        "FrontPlace" => PickKind::FrontPlace,
        _ => PickKind::WholeScan,
    }
}

fn pick_is(got: &Pick, want: &Value, what: &str) {
    assert_eq!(got.kind, kind(want["kind"].as_str().unwrap()), "{what}");
    assert_eq!(
        got.needs_manual_crop(),
        want["manual"].as_bool().unwrap(),
        "{what}"
    );
    same_region(&got.region, &region(&want["region"]), what);
}

#[test]
fn regions_score_as_c_sharp_does() {
    let v = common::json("id-card.json");
    for case in v["score"].as_array().unwrap() {
        let r = region(&case[0]);
        let dpi = case[1].as_i64().unwrap().max(0) as u32;
        let want = num(&case[2]);
        let got = score(&r, dpi);
        assert!(got == want || close(got, want), "{case}: {got}");
        assert_eq!(qualifies(&r, dpi), case[3].as_bool().unwrap(), "{case}");
        assert!(close(long_side_inches(&r, dpi), num(&case[4])), "{case}");
    }
    let card = PhotoRegion::new(Point::new(0.0, 0.0), 3.370 * 300.0, 2.125 * 300.0, 0.0);
    assert!(score(&card, 300).abs() < 1e-9);
    assert!((CARD_ASPECT - 1.5859).abs() < 1e-3);
}

#[test]
fn the_card_is_picked_as_c_sharp_picks_it() {
    let v = common::json("id-card.json");
    for case in v["pick"].as_array().unwrap() {
        let regions: Vec<PhotoRegion> = case["regions"]
            .as_array()
            .unwrap()
            .iter()
            .map(region)
            .collect();
        let fallback = case["fallback"]
            .as_array()
            .map(|_| region(&case["fallback"]));
        let got = pick_card(&regions, 300, size(&case["size"]), fallback);
        pick_is(&got, &case["pick"], &case.to_string());
    }
}

#[test]
fn a_card_turned_over_and_its_place_on_the_back() {
    let v = common::json("id-card.json");
    for pair in v["flip"].as_array().unwrap() {
        same_region(
            &flipped_in_place(&region(&pair[0])),
            &region(&pair[1]),
            "flip",
        );
    }
    let area = |a: &Value| ScanArea {
        dpi: a["dpi"].as_u64().unwrap() as u32,
        pixel_size: size(&a["size"]),
        selection: rect(&a["selection"]),
    };
    for case in v["front_place"].as_array().unwrap() {
        let got = front_place_on_back(
            &region(&case["region"]),
            &area(&case["front"]),
            &area(&case["back"]),
        );
        match (got, case["got"].as_array()) {
            (None, None) => {}
            (Some(g), Some(_)) => same_region(&g, &region(&case["got"]), &case.to_string()),
            _ => panic!("{case}: {got:?}"),
        }
    }
}

#[test]
fn layouts_match_c_sharp_and_the_swift_cases() {
    let v = common::json("id-card.json");
    let paper = |name: &str| match name {
        "letter" => size(&v["papers"]["letter"]),
        "a4" => size(&v["papers"]["a4"]),
        _ => Size::new(4.0, 6.0),
    };
    let all = v["layout"].as_array().unwrap();
    assert!(all.len() > 400);
    for case in all {
        let back = case["back"].as_array().map(|_| size(&case["back"]));
        let got = place(
            size(&case["front"]),
            back,
            paper(case["paper"].as_str().unwrap()),
        );
        let what = case.to_string();
        same_rect(&Some(got.front), &rect(&case["got"]["front"]), &what);
        same_rect(&got.back, &rect(&case["got"]["back"]), &what);
        assert!(close(got.scale, num(&case["got"]["scale"])), "{what}");
        assert_eq!(
            got.back_on_own_page,
            case["got"]["own"].as_bool().unwrap(),
            "{what}"
        );
    }
    for t in v["needs_turn"].as_array().unwrap() {
        assert_eq!(
            back_needs_turn(size(&t[0]), size(&t[1])),
            t[2].as_bool().unwrap(),
            "{t}"
        );
    }
    // Swift: two cards on Letter at real size, centred, the front 1 in from the top and the back 0.5 in under it.
    let card = Size::new(3.370, 2.125);
    let letter = Size::new(8.5, 11.0);
    let both = place(card, Some(card), letter);
    assert!(!both.scaled_to_fit() && both.scale == 1.0);
    same_rect(
        &Some(both.front),
        &Some(Rect {
            x: 2.565,
            y: 1.0,
            width: 3.370,
            height: 2.125,
        }),
        "front",
    );
    same_rect(
        &both.back,
        &Some(Rect {
            x: 2.565,
            y: 3.625,
            width: 3.370,
            height: 2.125,
        }),
        "back",
    );
    assert!(back_needs_turn(card, Size::new(2.125, 3.370)));
    assert!(!back_needs_turn(card, Size::new(2.0, 2.0)));
}

fn side(width: usize, height: usize, dpi: u32, seed: usize) -> Side {
    let mut image = Rgba::filled(width, height, 0, 0, 0);
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) * 4;
            image.data[i] = ((x * 7 + y * 3 + seed) & 255) as u8;
            image.data[i + 1] = ((x * 5 + y * 11 + seed * 2) & 255) as u8;
            image.data[i + 2] = (((x ^ y) + seed * 3) & 255) as u8;
            image.data[i + 3] = 255;
        }
    }
    Side { image, dpi }
}

fn inch_side(inches: Size, dpi: u32, seed: usize) -> Side {
    side(
        (inches.width * dpi as f64).round() as usize,
        (inches.height * dpi as f64).round() as usize,
        dpi,
        seed,
    )
}

#[test]
fn composed_pages_match_c_sharp() {
    let v = common::json("id-card.json");
    let letter = size(&v["papers"]["letter"]);
    let a4 = size(&v["papers"]["a4"]);
    let card = Size::new(3.370, 2.125);
    let portrait = Size::new(2.125, 3.370);
    let cases: Vec<(&str, Side, Option<Side>, u32, Size)> = vec![
        (
            "both_letter_300",
            inch_side(card, 300, 1),
            Some(inch_side(card, 300, 2)),
            300,
            letter,
        ),
        (
            "two_pages_100",
            inch_side(Size::new(7.0, 5.0), 100, 3),
            Some(inch_side(Size::new(7.0, 5.0), 100, 4)),
            100,
            letter,
        ),
        ("front_a4_300", inch_side(card, 300, 5), None, 300, a4),
        (
            "resample_150_to_300",
            inch_side(card, 150, 6),
            None,
            300,
            letter,
        ),
        (
            "tiny_2400_to_600",
            inch_side(Size::new(1.0, 0.5), 2400, 7),
            None,
            600,
            a4,
        ),
        (
            "wide_shrunk_100",
            inch_side(Size::new(9.0, 2.0), 100, 8),
            Some(inch_side(card, 100, 9)),
            100,
            letter,
        ),
        (
            "tall_shrunk_100",
            inch_side(Size::new(2.0, 12.0), 100, 10),
            Some(inch_side(Size::new(2.0, 12.0), 100, 11)),
            100,
            letter,
        ),
        (
            "portrait_back_200",
            inch_side(card, 200, 12),
            Some(inch_side(portrait, 200, 13)),
            200,
            a4,
        ),
        (
            "down_to_100",
            inch_side(card, 300, 14),
            Some(inch_side(card, 300, 15)),
            100,
            letter,
        ),
    ];
    let want = v["compose"].as_array().unwrap();
    assert_eq!(cases.len(), want.len());
    for ((name, front, back, dpi, paper), want) in cases.iter().zip(want) {
        assert_eq!(want["name"].as_str().unwrap(), *name);
        let pages = compose(front, back.as_ref(), *dpi, *paper).unwrap();
        let wanted = want["pages"].as_array().unwrap();
        assert_eq!(pages.len(), wanted.len(), "{name}");
        for (i, (page, w)) in pages.iter().zip(wanted).enumerate() {
            image_is(page, w, &format!("{name} page {i}"));
        }
        let (cw, ch) = canvas_size(*paper, *dpi);
        assert_eq!(
            [cw as u64, ch as u64],
            [
                want["canvas"][0].as_u64().unwrap(),
                want["canvas"][1].as_u64().unwrap()
            ]
        );
        image_is(
            &compose_preview(front, back.as_ref(), *dpi, *paper).unwrap(),
            &want["preview"],
            &format!("{name} preview"),
        );
    }
}

#[test]
fn page_resolution_color_and_file_names() {
    let v = common::json("id-card.json");
    for pair in v["page_dpi"].as_array().unwrap() {
        assert_eq!(
            page_dpi(pair[0].as_i64().unwrap().max(0) as u32),
            pair[1].as_u64().unwrap() as u32
        );
    }
    assert_eq!(MAX_PAGE_DPI, 600);
    let mode = |s: &str| match s {
        "Color" => ColorMode::Color,
        "Grayscale" => ColorMode::Grayscale,
        _ => ColorMode::BlackWhite,
    };
    for m in v["color_mode"].as_array().unwrap() {
        let back = m[1].as_str().map(mode);
        assert_eq!(
            page_color_mode(mode(m[0].as_str().unwrap()), back),
            mode(m[2].as_str().unwrap()),
            "{m}"
        );
    }
    let names: Vec<&str> = v["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    assert_eq!(side_file_base("ID card 2026-10-19", true), names[0]);
    assert_eq!(side_file_base("ID card 2026-10-19", false), names[1]);
    assert_eq!(page_file_base("ID card 2026-10-19"), names[2]);
}

// A flatbed scan: light gray glass (245) with flat rectangles on it, drawn as the C# tests draw them.
struct Item(f64, f64, f64, f64, f64, [u8; 3]);

fn bed(dpi: u32, width_in: f64, height_in: f64, items: &[Item]) -> Rgba {
    let (width, height) = (
        (width_in * dpi as f64).round() as usize,
        (height_in * dpi as f64).round() as usize,
    );
    let mut image = Rgba::filled(width, height, 245, 245, 245);
    for item in items {
        let a = item.4 * std::f64::consts::PI / 180.0;
        let (sin, cos) = a.sin_cos();
        let (cx, cy) = (item.0 * dpi as f64, item.1 * dpi as f64);
        let (hw, hh) = (item.2 * dpi as f64 / 2.0, item.3 * dpi as f64 / 2.0);
        let reach = (hw * hw + hh * hh).sqrt() + 2.0;
        let (min_x, max_x) = (
            (cx - reach).max(0.0) as usize,
            ((cx + reach) as usize).min(width - 1),
        );
        let (min_y, max_y) = (
            (cy - reach).max(0.0) as usize,
            ((cy + reach) as usize).min(height - 1),
        );
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let (dx, dy) = (x as f64 + 0.5 - cx, y as f64 + 0.5 - cy);
                let (lx, ly) = (dx * cos + dy * sin, -dx * sin + dy * cos);
                if lx.abs() > hw || ly.abs() > hh {
                    continue;
                }
                let i = (y * width + x) * 4;
                image.data[i..i + 3].copy_from_slice(&item.5);
            }
        }
    }
    image
}

fn bed_named(name: &str) -> Rgba {
    let (card_w, card_h) = (3.370, 2.125);
    match name {
        "card_300" => bed(
            300,
            6.5,
            6.5,
            &[
                Item(2.3, 1.7, card_w, card_h, 7.0, [40, 90, 160]),
                Item(1.2, 5.2, 1.0, 1.0, 0.0, [60, 60, 60]),
                Item(4.6, 4.8, 2.6, 2.6, -3.0, [170, 60, 40]),
            ],
        ),
        "empty_100" => bed(100, 6.0, 5.0, &[]),
        "passport_150" => bed(
            150,
            8.5,
            11.0,
            &[Item(4.0, 3.0, 4.92, 3.46, -4.0, [30, 120, 70])],
        ),
        "small_only_200" => bed(
            200,
            6.0,
            6.0,
            &[Item(2.0, 2.0, 2.0, 1.6, 0.0, [90, 30, 30])],
        ),
        "back_falls_back_200" => bed(
            200,
            6.0,
            6.0,
            &[Item(4.5, 4.5, 1.0, 1.0, 0.0, [90, 30, 30])],
        ),
        "upright_card_100" => bed(
            100,
            8.5,
            11.0,
            &[Item(3.0, 4.0, card_h, card_w, 0.0, [200, 200, 90])],
        ),
        other => panic!("no bed {other}"),
    }
}

#[test]
fn the_card_is_found_on_each_bed_as_c_sharp_finds_it() {
    let v = common::json("id-card.json");
    for case in v["detect"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let image = bed_named(name);
        assert_eq!(
            fnv64(&image.data),
            case["bed"].as_str().unwrap(),
            "{name} bed"
        );
        let fallback = case["fallback"]
            .as_array()
            .map(|_| region(&case["fallback"]));
        let got = detect(&image, case["dpi"].as_u64().unwrap() as u32, fallback);
        pick_is(&got, &case["pick"], name);
        image_is(&extract(&image, &got), &case["cut"], &format!("{name} cut"));
    }
}

#[test]
fn the_card_on_a_bed_has_its_real_size_and_color() {
    let image = bed_named("card_300");
    let pick = detect(&image, 300, None);
    assert_eq!(pick.kind, PickKind::Card);
    let r = pick.region;
    let (long, short) = (r.width.max(r.height) / 300.0, r.width.min(r.height) / 300.0);
    assert!(
        (3.33..=3.41).contains(&long) && (2.085..=2.165).contains(&short),
        "{r:?}"
    );
    assert!((6.5..=7.5).contains(&r.angle_degrees));
    let cut = extract(&image, &pick);
    assert!((999..=1023).contains(&cut.width) && (626..=650).contains(&cut.height));
    let mid = (cut.height / 2 * cut.width + cut.width / 2) * 4;
    assert_eq!(&cut.data[mid..mid + 3], &[40, 90, 160]);
    let empty = bed_named("empty_100");
    let whole = detect(&empty, 100, None);
    assert!(whole.needs_manual_crop());
    assert_eq!(
        (
            extract(&empty, &whole).width,
            extract(&empty, &whole).height
        ),
        (600, 500)
    );
}

#[test]
fn a_hostile_side_or_paper_composes_nothing_not_a_panic() {
    let card = Size::new(3.370, 2.125);
    let letter = Size::new(8.5, 11.0);
    let good = inch_side(card, 100, 1);
    let short = Side {
        image: Rgba {
            width: 40,
            height: 40,
            data: vec![0; 10],
        },
        dpi: 100,
    };
    assert!(compose(&short, None, 100, letter).is_none());
    assert!(compose(&good, Some(&short), 100, letter).is_none());
    assert!(compose(&good, None, 100, Size::new(f64::NAN, 11.0)).is_none());
    assert!(compose(&good, None, 100, Size::new(0.0, 11.0)).is_none());
    assert!(compose(&good, None, 1_000_000, letter).is_none());
    // an absurd paper is refused by compose and by the preview, whatever the resolution
    assert!(compose(&good, None, 100, Size::new(500.0, 500.0)).is_none());
    assert!(compose_preview(&good, Some(&good), 100, Size::new(500.0, 500.0)).is_none());
    assert!(compose_preview(&good, Some(&good), 100, Size::new(20.0, 20.0)).is_some());
    assert!(compose_preview(&good, Some(&good), 3000, Size::new(20.0, 20.0)).is_none());
    assert!(detect(&Rgba::new(0, 0, Vec::new()), 300, None).needs_manual_crop());
}
