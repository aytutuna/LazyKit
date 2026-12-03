// The page steps through the binding, against the checksums and vectors lazy-scan already pins to Lazy Scan's C# (testdata/scan)
// and against the same steps called directly.
#[path = "../../lazy-scan/tests/common/mod.rs"]
mod common;

use common::book::{picture_book_page, shadowed_book_page};
use common::pages::{self, STRAIGHT};
use common::{json, sum};
use lazy_image::Rgba;
use lazy_scan::gray_image::GrayImage;
use lazy_scan::patch_code::PatchCode;
use lazy_scan_ffi::*;
use serde_json::Value;

fn scan(i: &Rgba) -> ScanImage {
    ScanImage {
        width: i.width as u32,
        height: i.height as u32,
        pixels: i.data.clone().into(),
    }
}

fn rgba(i: &ScanImage) -> Rgba {
    Rgba::new(i.width as usize, i.height as usize, i.pixels.0.clone())
}

fn held(i: &Rgba, dpi: u32) -> std::sync::Arc<PageScan> {
    PageScan::new(scan(i), dpi).unwrap()
}

fn luma(i: &ScanImage) -> GrayImage {
    GrayImage::from_luma(&rgba(i), 100.0)
}

// ---- enhance ----

const PAPER: [i32; 3] = [232, 226, 212];
const INK: [i32; 3] = [40, 38, 44];
const STAMP: [i32; 3] = [196, 48, 44];
const DARK: [i32; 3] = [70, 74, 80];

fn is_ink(x: usize, y: usize, w: usize, h: usize) -> bool {
    x >= 24 && x < w - 24 && y >= 70 && y < h - 30 && (y - 70) % 12 < 3 && (x - 24) / 18 % 5 != 4
}

fn is_light_print(x: usize, y: usize, w: usize, h: usize) -> bool {
    x >= 24 && x < w - 24 && y >= 70 && y < h - 30 && (y - 70) % 12 < 1 && (x - 24) / 18 % 5 != 4
}

fn is_few_lines(x: usize, y: usize, w: usize) -> bool {
    x >= 24 && x < w - 24 && (70..130).contains(&y) && (y - 70) % 12 < 2 && (x - 24) / 18 % 5 != 4
}

fn drawn(w: usize, h: usize, pixel: impl Fn(usize, usize) -> [u8; 3]) -> Rgba {
    let mut data = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let [r, g, b] = pixel(x, y);
            data.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Rgba::new(w, h, data)
}

fn lit(c: [i32; 3], s: i32) -> [u8; 3] {
    [
        ((c[0] * s + 127) / 255) as u8,
        ((c[1] * s + 127) / 255) as u8,
        ((c[2] * s + 127) / 255) as u8,
    ]
}

fn page(spec: &Value) -> Rgba {
    let (w, h) = (240usize, 320usize);
    let flag = |k: &str| spec[k].as_bool().unwrap_or(false);
    match spec["kind"].as_str().unwrap() {
        "shadowed" => {
            let (stamp, picture) = (flag("stamp"), flag("picture"));
            drawn(w, h, |x, y| {
                let mut c = PAPER;
                if is_ink(x, y, w, h) {
                    c = INK;
                }
                if stamp && (150..200).contains(&x) && (24..52).contains(&y) {
                    c = STAMP;
                }
                if picture && (40..140).contains(&x) && (200..290).contains(&y) {
                    c = DARK;
                }
                lit(
                    c,
                    255 - (130 * x / (w - 1)) as i32 - (30 * y / (h - 1)) as i32,
                )
            })
        }
        "dark-ground" => drawn(w, h, |x, y| {
            let v = if is_light_print(x, y, w, h) { 235 } else { 55 };
            [v, v, v]
        }),
        "hard-shadow" => {
            let edge = spec["edge"].as_u64().unwrap() as usize;
            let print = spec["print"].as_str().unwrap();
            drawn(w, h, |x, y| {
                let printed = match print {
                    "lines" => is_ink(x, y, w, h),
                    "few-lines" => is_few_lines(x, y, w),
                    _ => false,
                };
                lit(
                    if printed { INK } else { PAPER },
                    if x < edge { 255 } else { 115 },
                )
            })
        }
        "picture-caption" => drawn(w, h, |x, y| {
            let big = (30..210).contains(&x) && (50..230).contains(&y);
            let caption = (40..200).contains(&x)
                && (262..290).contains(&y)
                && (y - 262) % 12 < 2
                && (x - 40) / 18 % 5 != 4;
            let c = if big {
                DARK
            } else if caption {
                INK
            } else {
                PAPER
            };
            [c[0] as u8, c[1] as u8, c[2] as u8]
        }),
        "ramp" => {
            let (from, to) = (
                spec["from"].as_u64().unwrap() as usize,
                spec["to"].as_u64().unwrap() as usize,
            );
            drawn(to - from + 1, 1, |x, _| {
                let v = (from + x) as u8;
                [v, v, v]
            })
        }
        other => panic!("unknown page kind {other}"),
    }
}

fn kind(name: &str) -> EnhanceKind {
    match name {
        "auto" => EnhanceKind::Auto,
        "color" => EnhanceKind::Color,
        "gray" => EnhanceKind::Gray,
        "bw" => EnhanceKind::BlackAndWhite,
        "photo" => EnhanceKind::Photo,
        "whiteboard" => EnhanceKind::Whiteboard,
        other => panic!("unknown mode {other}"),
    }
}

#[test]
fn enhance_gives_the_checksums_of_the_apps() {
    let data = json("enhancer.json");
    let mut n = 0;
    for r in data["results"].as_array().unwrap() {
        let name = r["page"].as_str().unwrap();
        let held = held(&page(&data["pages"][name]), 300);
        let done = held
            .enhance(
                kind(r["mode"].as_str().unwrap()),
                EnhanceOptions { threshold: 0.5 },
            )
            .unwrap();
        assert_eq!(
            sum(&done.image.pixels),
            r["sum"].as_str().unwrap(),
            "{name} {}",
            r["mode"]
        );
        assert_eq!(
            done.applied,
            kind(r["applied"].as_str().unwrap()),
            "{name} {}",
            r["mode"]
        );
        n += 1;
    }
    assert!(n > 20, "only {n} cases");
}

#[test]
fn enhance_cuts_black_and_white_where_asked() {
    let data = json("enhancer.json");
    let held = held(&page(&data["pages"]["shadowed"]), 300);
    let at = |t: f64| {
        held.enhance(EnhanceKind::BlackAndWhite, EnhanceOptions { threshold: t })
            .unwrap()
            .image
            .pixels
    };
    let direct = lazy_scan::enhance(
        &page(&data["pages"]["shadowed"]),
        lazy_scan::EnhanceMode::BlackAndWhite,
        0.3,
    );
    assert_eq!(at(0.3), direct.image.data);
    assert_ne!(at(0.05), at(0.95));
}

// ---- warp ----

fn fixture(w: usize, h: usize) -> Rgba {
    let mut data = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            data[i] = ((x * 37 + y * 11) % 256) as u8;
            let checker = (x / 4 + y / 4) % 2 == 0;
            data[i + 1] = if checker {
                40 + (x * 3) % 160
            } else {
                220 - (y * 5) % 120
            } as u8;
            data[i + 2] = ((x * y + 3 * x + 7 * y) % 256) as u8;
            data[i + 3] = 255;
        }
    }
    Rgba::new(w, h, data)
}

fn corners(v: &Value) -> ScanQuad {
    let n: Vec<f64> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    let p = |i: usize| ScanPoint {
        x: n[i],
        y: n[i + 1],
    };
    ScanQuad {
        top_left: p(0),
        top_right: p(2),
        bottom_right: p(4),
        bottom_left: p(6),
    }
}

fn pair(v: &Value) -> (usize, usize) {
    let a = v.as_array().unwrap();
    (
        a[0].as_u64().unwrap() as usize,
        a[1].as_u64().unwrap() as usize,
    )
}

#[test]
fn warp_gives_the_bytes_of_the_apps() {
    let data = json("warp.json");
    let mut n = 0;
    for c in data["warps"].as_array().unwrap() {
        // the call has one set of options, the defaults
        if !c["options"].as_object().unwrap().is_empty() || c["output"].is_null() {
            continue;
        }
        let name = c["name"].as_str().unwrap();
        let (pw, ph) = pair(&c["photo"]);
        let (w, h) = pair(&c["output"]);
        let got = held(&fixture(pw, ph), 300)
            .warp(corners(&c["quad"]), w as u32, h as u32)
            .unwrap();
        match c["fnv"].as_str() {
            None => assert!(got.is_none(), "{name}"),
            Some(fnv) => {
                let got = got.unwrap_or_else(|| panic!("{name}: no output"));
                assert_eq!((got.width as usize, got.height as usize), (w, h), "{name}");
                assert_eq!(sum(&got.pixels), fnv, "{name}");
            }
        }
        n += 1;
    }
    assert!(n >= 2, "only {n} cases");
}

#[test]
fn warp_refuses_what_it_cannot_cut() {
    let page = held(&fixture(96, 72), 300);
    let ok = corners(&serde_json::json!([
        10.25, 6.5, 85.75, 12, 80.5, 66.25, 6, 60.75
    ]));
    assert!(page.warp(ok, 40, 30).unwrap().is_some());
    assert!(page.warp(ok, 0, 30).unwrap().is_none());
    assert!(page.warp(ok, 40, 0).unwrap().is_none());
    assert!(page.warp(ok, u32::MAX, u32::MAX).unwrap().is_none());
    assert!(page.warp(ok, 20_000, 20_000).unwrap().is_none());
    let mut flipped = ok;
    std::mem::swap(&mut flipped.top_left, &mut flipped.top_right);
    assert!(page.warp(flipped, 40, 30).unwrap().is_none());
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut q = ok;
        q.bottom_right.x = bad;
        assert!(page.warp(q, 40, 30).is_err());
    }
    let mut huge = ok;
    huge.top_right = ScanPoint {
        x: 1e300,
        y: -1e300,
    };
    let _ = page.warp(huge, 40, 30).unwrap();
}

// ---- blank ----

fn options(sensitivity: BlankSensitivity) -> BlankOptions {
    BlankOptions {
        sensitivity,
        margin_inches: 0.3,
    }
}

#[test]
fn blank_readings_follow_the_pages() {
    for (name, page) in pages::all() {
        let rgba = pages::enlarged(&page, 1);
        let held = held(&rgba, 100);
        for (level, direct) in [
            (
                BlankSensitivity::Low,
                lazy_scan::blank_page::Sensitivity::Low,
            ),
            (
                BlankSensitivity::Medium,
                lazy_scan::blank_page::Sensitivity::Medium,
            ),
            (
                BlankSensitivity::High,
                lazy_scan::blank_page::Sensitivity::High,
            ),
        ] {
            let got = held.analyze_blank(options(level)).unwrap();
            let want = lazy_scan::blank_page::analyze_rgba(
                &rgba,
                100,
                &lazy_scan::blank_page::Options {
                    sensitivity: direct,
                    margin_inches: 0.3,
                },
            );
            assert_eq!(got.is_blank, want.is_blank, "{name} {level:?}");
            assert_eq!(got.ink_coverage, want.ink_coverage, "{name} {level:?}");
            assert_eq!(
                got.ink_components as usize, want.ink_components,
                "{name} {level:?}"
            );
            assert_eq!(
                got.has_large_dark_area, want.has_large_dark_area,
                "{name} {level:?}"
            );
        }
    }
    let blank = held(&pages::enlarged(&pages::clean_blank(), 1), 100);
    assert!(
        blank
            .analyze_blank(options(BlankSensitivity::Medium))
            .unwrap()
            .is_blank
    );
    let text = held(&pages::enlarged(&pages::dense_text_page(), 1), 100);
    assert!(
        !text
            .analyze_blank(options(BlankSensitivity::Medium))
            .unwrap()
            .is_blank
    );
    assert!(
        blank
            .analyze_blank(BlankOptions {
                sensitivity: BlankSensitivity::Medium,
                margin_inches: f64::NAN
            })
            .is_err()
    );
}

// ---- separator ----

#[test]
fn patch_codes_are_read_from_the_held_page() {
    let page = pages::patch_page(PatchCode::PatchT, false, STRAIGHT, 300);
    let rgba = pages::enlarged(&page, 1);
    let found = held(&rgba, 100).detect_patch_code().unwrap().unwrap();
    assert_eq!(found.code, SeparatorCode::PatchT);
    assert!(!found.vertical_bars);
    let want = lazy_scan::patch_code::detect(&GrayImage::from_rgba(&rgba, 100)).unwrap();
    assert_eq!(
        (
            found.x as usize,
            found.y as usize,
            found.width as usize,
            found.height as usize,
            found.length as usize
        ),
        (
            want.bounds.x,
            want.bounds.y,
            want.bounds.width,
            want.bounds.height,
            want.length
        )
    );

    let sideways = pages::enlarged(
        &pages::patch_page(PatchCode::Patch2, true, STRAIGHT, 300),
        1,
    );
    let found = held(&sideways, 100).detect_patch_code().unwrap().unwrap();
    assert_eq!(found.code, SeparatorCode::Patch2);
    assert!(found.vertical_bars);

    let table = pages::enlarged(&pages::ruled_table(), 1);
    assert!(held(&table, 100).detect_patch_code().unwrap().is_none());
}

// ---- spine ----

#[test]
fn the_spine_is_softened_to_the_bytes_of_the_apps() {
    let page = held(&pages::enlarged(&shadowed_book_page(), 1), 100);
    let done = page.soften_spine_shadow(SpineEdge::Right).unwrap().unwrap();
    assert_eq!(pages::checksum(&luma(&done.image)), 0xC2E3_6A2C);
    assert_eq!(done.edge, SpineEdge::Right);
    assert!(done.depth > 0.0 && done.max_gain > 1.0 && done.width_inches > 0.0);

    let picture = held(&pages::enlarged(&picture_book_page(), 1), 100);
    let done = picture
        .soften_spine_shadow(SpineEdge::Right)
        .unwrap()
        .unwrap();
    assert_eq!(pages::checksum(&luma(&done.image)), 0xF553_8C1C);
    assert!(done.protected_fraction > 0.0);

    let big = held(&pages::enlarged(&shadowed_book_page(), 3), 300);
    let done = big.soften_spine_shadow(SpineEdge::Right).unwrap().unwrap();
    assert_eq!(pages::checksum(&luma(&done.image)), 0x5592_BA21);

    // nothing along the other edge
    assert!(page.soften_spine_shadow(SpineEdge::Left).unwrap().is_none());
}

#[test]
fn the_gutter_edge_follows_the_part_and_the_rotation() {
    let edge = |part, axis, turns| spine_gutter_edge(part, axis, turns).unwrap();
    assert_eq!(
        edge(Some(0), Some(BookAxis::Vertical), 0),
        Some(SpineEdge::Right)
    );
    assert_eq!(
        edge(Some(1), Some(BookAxis::Vertical), 0),
        Some(SpineEdge::Left)
    );
    assert_eq!(
        edge(Some(0), Some(BookAxis::Horizontal), 0),
        Some(SpineEdge::Bottom)
    );
    assert_eq!(
        edge(Some(1), Some(BookAxis::Horizontal), 0),
        Some(SpineEdge::Top)
    );
    assert_eq!(
        edge(Some(0), Some(BookAxis::Vertical), 1),
        Some(SpineEdge::Bottom)
    );
    assert_eq!(
        edge(Some(0), Some(BookAxis::Vertical), 5),
        Some(SpineEdge::Bottom)
    );
    assert_eq!(
        edge(Some(0), Some(BookAxis::Vertical), -1),
        Some(SpineEdge::Top)
    );
    assert_eq!(
        edge(Some(0), Some(BookAxis::Vertical), i32::MIN),
        Some(SpineEdge::Right)
    );
    assert_eq!(edge(None, Some(BookAxis::Vertical), 0), None);
    assert_eq!(edge(Some(0), None, 0), None);
}

// ---- glare ----

fn card(glare: bool) -> Rgba {
    let (w, h) = (428usize, 270usize);
    let mut data = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut c = [214u8, 220, 226];
            if (24..124).contains(&x) && (60..200).contains(&y) {
                c = [150, 130, 120];
            }
            if glare && (250..330).contains(&x) && (80..160).contains(&y) {
                c = [255; 3];
            }
            let p = (y * w + x) * 4;
            data[p..p + 3].copy_from_slice(&c);
            data[p + 3] = 255;
        }
    }
    Rgba::new(w, h, data)
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> ScanQuad {
    let p = |x, y| ScanPoint { x, y };
    ScanQuad {
        top_left: p(x0, y0),
        top_right: p(x1, y0),
        bottom_right: p(x1, y1),
        bottom_left: p(x0, y1),
    }
}

#[test]
fn glare_is_measured_where_asked() {
    let (plain, glared) = (card(false), card(true));
    let page = held(&glared, 300);
    let got = page.measure_glare(None).unwrap();
    let want = lazy_scan::glare_measure(&glared, None);
    assert_eq!(
        (got.clipped_share, got.largest_blob_share),
        (want.clipped_share, want.largest_blob_share)
    );
    assert!(got.has_glare && want.has_glare());
    assert!(!held(&plain, 300).measure_glare(None).unwrap().has_glare);
    // outside the glare
    assert!(
        !page
            .measure_glare(Some(rect(10.0, 10.0, 200.0, 250.0)))
            .unwrap()
            .has_glare
    );
    assert!(
        page.measure_glare(Some(rect(200.0, 40.0, 400.0, 200.0)))
            .unwrap()
            .has_glare
    );
    assert!(
        page.measure_glare(Some(rect(f64::NAN, 0.0, 10.0, 10.0)))
            .is_err()
    );
    let _ = page
        .measure_glare(Some(rect(-1e300, -1e300, 1e300, 1e300)))
        .unwrap();
}

// ---- flatten ----

fn curved_page(bend: f64) -> Rgba {
    let (w, h) = (600usize, 400usize);
    let bump = |x: usize| {
        let u = x as f64 / (w - 1) as f64;
        4.0 * u * (1.0 - u)
    };
    let mut data = vec![255u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let top = bend * bump(x);
            let bottom = (h - 1) as f64 - bend * bump(x);
            let mut color = [50, 45, 40];
            if y as f64 >= top && y as f64 <= bottom {
                color = [238, 234, 224];
                for share in [0.15, 0.3, 0.45, 0.6, 0.75, 0.9] {
                    if (y as f64 - (top + share * (bottom - top))).abs() < 1.5 {
                        color = [30, 30, 30];
                    }
                }
            }
            let i = (y * w + x) * 4;
            data[i..i + 3].copy_from_slice(&color);
        }
    }
    Rgba::new(w, h, data)
}

#[test]
fn a_curved_page_is_drawn_flat() {
    let curved = curved_page(40.0);
    let got = held(&curved, 300).flatten().unwrap().unwrap();
    let want = lazy_scan::page_flatten::flatten(&curved).unwrap();
    assert_eq!(got.pixels, want.data);
    assert!(held(&curved_page(0.0), 300).flatten().unwrap().is_none());
}

#[test]
fn fingers_are_painted_with_paper() {
    let mut rgba = Rgba::filled(400, 300, 238, 234, 224);
    for y in 100..180 {
        for x in 0..50 {
            let i = (y * 400 + x) * 4;
            rgba.data[i..i + 3].copy_from_slice(&[200, 150, 120]);
        }
    }
    let got = held(&rgba, 100).fill_fingers().unwrap();
    let want = lazy_scan::page_flatten::fill_fingers(&rgba, 100.0);
    assert_eq!(got.map(|i| i.pixels.0), want.map(|i| i.data));
}

// ---- adjustments ----

fn marks(w: usize, h: usize) -> Rgba {
    let mut p = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let v = 190 + (x * 2 + y) % 50;
            p[i] = (v + 12).min(255) as u8;
            p[i + 1] = v as u8;
            p[i + 2] = v.saturating_sub(30) as u8;
            p[i + 3] = 255;
        }
    }
    let mut mark = |x0: usize, y0: usize, s: usize| {
        for y in y0..y0 + s {
            for x in x0..x0 + s {
                let i = (y * w + x) * 4;
                p[i..i + 3].fill(5);
            }
        }
    };
    for (k, s) in [1, 2, 3, 5].into_iter().enumerate() {
        for j in 0..6 {
            mark(10 + j * 16, 10 + k * 14, s);
        }
    }
    for y in 70..76 {
        for x in 20..130 {
            let i = (y * w + x) * 4;
            p[i..i + 3].fill(8);
        }
    }
    Rgba::new(w, h, p)
}

fn adjusted_page(name: &str) -> Rgba {
    match name {
        "fixture" => fixture(120, 90),
        "wide" => fixture(700, 40),
        "marks" => marks(150, 100),
        other => panic!("unknown page {other}"),
    }
}

fn settings(v: &Value) -> PageAdjustments {
    let f = |k: &str| v[k].as_f64().unwrap();
    let b = |k: &str| v[k].as_bool().unwrap();
    PageAdjustments {
        auto_enhance: b("autoEnhance"),
        brightness: f("brightness"),
        contrast: f("contrast"),
        saturation: f("saturation"),
        sharpness: f("sharpness"),
        descreen: b("descreen"),
        restore_faded_colors: b("restoreFadedColors"),
        black_white_threshold: f("blackWhiteThreshold"),
        remove_specks: b("removeSpecks"),
    }
}

fn color(name: &str) -> AdjustColor {
    match name {
        "Color" => AdjustColor::Color,
        "Grayscale" => AdjustColor::Grayscale,
        "BlackWhite" => AdjustColor::BlackWhite,
        other => panic!("unknown mode {other}"),
    }
}

#[test]
fn the_pages_start_from_the_same_pixels() {
    let data = json("adjust.json");
    for (name, want) in data["pages"].as_object().unwrap() {
        assert_eq!(
            sum(&adjusted_page(name).data),
            want.as_str().unwrap(),
            "{name}"
        );
    }
}

#[test]
fn adjustments_give_the_bytes_of_the_apps() {
    let data = json("adjust.json");
    let cases = data["cases"].as_array().unwrap();
    assert!(cases.len() > 20);
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let page = held(
            &adjusted_page(c["page"].as_str().unwrap()),
            c["dpi"].as_u64().unwrap() as u32,
        );
        let got = page
            .adjust(settings(&c["settings"]), color(c["mode"].as_str().unwrap()))
            .unwrap();
        if c["identity"].as_bool().unwrap() {
            assert!(got.is_none(), "{name}");
        } else {
            assert_eq!(
                sum(&got.expect(name).pixels),
                c["fnv"].as_str().unwrap(),
                "{name}"
            );
        }
    }
}

#[test]
fn bands_do_not_change_the_page() {
    use lazy_scan::adjust::{Adjustments, ColorMode, apply_banded};
    let data = json("adjust.json");
    let mut checked = 0;
    for c in data["cases"].as_array().unwrap() {
        let image = adjusted_page(c["page"].as_str().unwrap());
        let v = &c["settings"];
        let s = Adjustments {
            auto_enhance: v["autoEnhance"].as_bool().unwrap(),
            brightness: v["brightness"].as_f64().unwrap(),
            contrast: v["contrast"].as_f64().unwrap(),
            saturation: v["saturation"].as_f64().unwrap(),
            sharpness: v["sharpness"].as_f64().unwrap(),
            descreen: v["descreen"].as_bool().unwrap(),
            restore_faded_colors: v["restoreFadedColors"].as_bool().unwrap(),
            black_white_threshold: v["blackWhiteThreshold"].as_f64().unwrap(),
            remove_specks: v["removeSpecks"].as_bool().unwrap(),
        };
        let mode = match c["mode"].as_str().unwrap() {
            "Color" => ColorMode::Color,
            "Grayscale" => ColorMode::Grayscale,
            _ => ColorMode::BlackWhite,
        };
        let dpi = c["dpi"].as_u64().unwrap() as u32;
        let whole = apply_banded(&s, &image, mode, dpi, 0);
        for rows in [1, 7, 33] {
            assert_eq!(
                apply_banded(&s, &image, mode, dpi, rows),
                whole,
                "{} in {rows} rows",
                c["name"]
            );
        }
        checked += 1;
    }
    assert!(checked > 20);
}

#[test]
fn hostile_numbers_are_refused() {
    let page = held(&fixture(32, 24), 300);
    let plain = settings(&json("adjust.json")["cases"][0]["settings"]);
    let with = |f: fn(&mut PageAdjustments)| {
        let mut s = plain;
        f(&mut s);
        page.adjust(s, AdjustColor::Color)
    };
    assert!(with(|s| s.brightness = f64::NAN).is_err());
    assert!(with(|s| s.contrast = f64::INFINITY).is_err());
    assert!(with(|s| s.saturation = f64::NEG_INFINITY).is_err());
    assert!(with(|s| s.sharpness = f64::NAN).is_err());
    assert!(with(|s| s.black_white_threshold = f64::NAN).is_err());
    // large but finite values are only clipped
    assert!(with(|s| s.brightness = 1e300).unwrap().is_some());
    assert!(with(|s| s.contrast = -1e300).unwrap().is_some());
    assert!(with(|s| s.sharpness = -1e300).unwrap().is_some());
    // a descreen at an absurd resolution would need a kernel as wide as the earth
    let fine = held(&fixture(32, 24), u32::MAX);
    let mut s = plain;
    s.descreen = true;
    assert!(fine.adjust(s, AdjustColor::Color).is_err());
    s.descreen = false;
    s.remove_specks = true;
    let _ = fine.adjust(s, AdjustColor::BlackWhite).unwrap();
    assert!(
        held(&fixture(32, 24), 0)
            .adjust(plain, AdjustColor::Grayscale)
            .unwrap()
            .is_some()
    );
}

#[test]
fn enhance_refuses_a_threshold_that_is_no_number() {
    let page = held(&fixture(32, 24), 300);
    for t in [f64::NAN, f64::INFINITY] {
        assert!(
            page.enhance(EnhanceKind::BlackAndWhite, EnhanceOptions { threshold: t })
                .is_err()
        );
    }
    let _ = page
        .enhance(
            EnhanceKind::BlackAndWhite,
            EnhanceOptions { threshold: 1e300 },
        )
        .unwrap();
    let _ = page
        .enhance(EnhanceKind::Photo, EnhanceOptions { threshold: -5.0 })
        .unwrap();
}

#[test]
fn a_page_must_match_its_size() {
    let bad = |width, height, len| {
        PageScan::new(
            ScanImage {
                width,
                height,
                pixels: vec![0; len].into(),
            },
            300,
        )
        .is_err()
    };
    assert!(bad(0, 4, 0));
    assert!(bad(4, 0, 0));
    assert!(bad(4, 4, 10));
    assert!(bad(u32::MAX, u32::MAX, 16));
}

// ---- split text ----

fn solid(w: usize, h: usize, c: [u8; 3]) -> Rgba {
    drawn(w, h, |_, _| c)
}

fn split_page(spec: &Value) -> Rgba {
    let w = spec["width"].as_u64().unwrap() as usize;
    let h = spec["height"].as_u64().unwrap() as usize;
    match spec["kind"].as_str().unwrap() {
        "shadowed" => {
            let (stamp, picture) = (
                spec["stamp"].as_bool().unwrap(),
                spec["picture"].as_bool().unwrap(),
            );
            drawn(w, h, |x, y| {
                let mut c = PAPER;
                if x >= 24
                    && x < w - 24
                    && y >= 70
                    && y < h - 30
                    && (y - 70) % 12 < 3
                    && (x - 24) / 18 % 5 != 4
                {
                    c = INK;
                }
                if stamp && (150..200).contains(&x) && (24..52).contains(&y) {
                    c = STAMP;
                }
                if picture && (40..140).contains(&x) && (200..290).contains(&y) {
                    c = DARK;
                }
                lit(
                    c,
                    255 - (130 * x / (w - 1)) as i32 - (30 * y / (h - 1)) as i32,
                )
            })
        }
        "solid" => {
            let c = spec["rgb"].as_array().unwrap();
            solid(w, h, [0, 1, 2].map(|i| c[i].as_u64().unwrap() as u8))
        }
        "island" => {
            let mut page = solid(w, h, [20, 22, 24]);
            for y in h / 2..h / 2 + 6 {
                for x in w / 3..w / 3 + 9 {
                    let i = (y * w + x) * 4;
                    page.data[i..i + 3].copy_from_slice(&[235, 230, 215]);
                }
            }
            page
        }
        "fixture" => fixture(w, h),
        "marks" => marks(w, h),
        other => panic!("unknown page kind {other}"),
    }
}

#[test]
fn split_pages_start_from_the_same_pixels() {
    let data = json("text-split.json");
    for (name, want) in data["pages"].as_object().unwrap() {
        assert_eq!(
            sum(&split_page(&want["spec"]).data),
            want["fnv"].as_str().unwrap(),
            "{name}"
        );
    }
}

#[test]
fn split_text_gives_the_bytes_of_the_app() {
    let data = json("text-split.json");
    let cases = data["cases"].as_array().unwrap();
    assert!(cases.len() > 20);
    for c in cases {
        let name = c["page"].as_str().unwrap();
        let dpi = c["dpi"].as_u64().unwrap() as u32;
        let got = held(&split_page(&data["pages"][name]["spec"]), dpi)
            .split_text()
            .unwrap();
        let what = format!("{name} at {dpi}");
        assert_eq!(got.width as u64, c["width"].as_u64().unwrap(), "{what}");
        assert_eq!(got.height as u64, c["height"].as_u64().unwrap(), "{what}");
        assert_eq!(sum(&got.mask), c["mask"].as_str().unwrap(), "{what}");
        let ink = (0..got.height as usize)
            .flat_map(|y| (0..got.width as usize).map(move |x| (x, y)))
            .filter(|&(x, y)| lazy_scan::bilevel::is_black(&got.mask, got.width as usize, x, y))
            .count();
        assert_eq!(ink as u64, c["ink"].as_u64().unwrap(), "{what}");
        assert_eq!(
            got.background.width as u64,
            c["backgroundWidth"].as_u64().unwrap(),
            "{what}"
        );
        assert_eq!(
            got.background.height as u64,
            c["backgroundHeight"].as_u64().unwrap(),
            "{what}"
        );
        assert_eq!(
            sum(&got.background.pixels),
            c["background"].as_str().unwrap(),
            "{what}"
        );
    }
}

#[test]
fn split_text_is_the_direct_call() {
    let page = solid(100, 60, [230, 226, 210]);
    let got = held(&page, 200).split_text().unwrap();
    let direct = lazy_scan::text_split::split(&page, 200).unwrap();
    assert_eq!(got.mask, direct.mask);
    assert_eq!(got.background.pixels, direct.background.data);
}

#[test]
fn split_text_refuses_what_it_cannot_split() {
    // a zero dpi is read as one, as for the other steps
    assert!(held(&solid(8, 8, [200, 200, 200]), 0).split_text().is_ok());
    // one row over 2^28 pixels, in zeroed memory the system hands out untouched
    let big = ScanImage {
        width: 1 << 14,
        height: (1 << 14) + 1,
        pixels: vec![0; (1 << 30) + (1 << 16)].into(),
    };
    assert!(PageScan::new(big, 300).unwrap().split_text().is_err());
}
