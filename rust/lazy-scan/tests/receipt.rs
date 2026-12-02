mod common;

use common::pages::{MINUS_3, PLUS_3, STRAIGHT, checksum, enlarged};
use common::receipts::{
    BED_HEIGHT, BED_WIDTH, Placed, faded_receipt, placed, print_on_bed, receipt, receipt_bed,
};
use lazy_image::Rgba;
use lazy_scan::Point;
use lazy_scan::document_geometry::{PageRejection, find_page, find_page_with};
use lazy_scan::gray_image::GrayImage;
use lazy_scan::receipt::{
    PAGE_SEARCH, ReceiptBasis, ReceiptOptions, ReceiptRegion, detect_regions, enhance, extract,
    extract_enhanced, find, find_counting, find_counting_gray, find_gray, stack,
};
use lazy_scan::region::PhotoRegion;
use serde_json::Value;

// The receipt beds of Lazy Scan's ReceiptTests, drawn the same way. testdata/scan/receipt.json holds what the C# detector and
// enhancer make of them; the Swift tests' own bounds are asserted below as well.

const INK: u8 = 153;
const PAPER: i64 = 237;
const LID: i64 = 245;

fn left(paper: i64) -> Placed {
    placed(
        receipt(300, 800, paper, INK, 40, 0xC0FF_EE01, 0),
        220,
        585,
        PLUS_3,
    )
}

fn right(paper: i64) -> Placed {
    placed(
        receipt(300, 800, paper, INK, 40, 0xC0FF_EE02, 0),
        630,
        585,
        MINUS_3,
    )
}

fn plain(
    w: usize,
    h: usize,
    paper: i64,
    lines: usize,
    seed: u32,
    center: (i64, i64),
    gap: usize,
) -> Placed {
    placed(
        receipt(w, h, paper, INK, lines, seed, gap),
        center.0,
        center.1,
        STRAIGHT,
    )
}

fn many() -> Vec<Placed> {
    let mut all = Vec::new();
    for row in 0..3 {
        for col in 0..5 {
            let seed = 0xC0FF_EF00 + (row * 5 + col) as u32;
            all.push(plain(
                110,
                160,
                PAPER,
                7,
                seed,
                (80 + col * 160, 120 + row * 340),
                0,
            ));
        }
    }
    all
}

fn bed(name: &str) -> GrayImage {
    match name {
        "two" => receipt_bed(LID, 0xBED0_0001, &[left(PAPER), right(PAPER)]),
        "light_paper" => receipt_bed(LID, 0xBED0_0002, &[left(LID), right(LID)]),
        "long" => receipt_bed(
            200,
            0xBED0_0003,
            &[plain(200, 1100, 240, 58, 0xC0FF_EE03, (425, 585), 0)],
        ),
        "far_prices" => receipt_bed(
            LID,
            0xBED0_0004,
            &[plain(300, 700, LID, 30, 0xC0FF_EE04, (300, 500), 120)],
        ),
        "close" => receipt_bed(
            LID,
            0xBED0_0008,
            &[
                plain(300, 800, PAPER, 40, 0xC0FF_EE08, (270, 585), 0),
                plain(300, 800, PAPER, 40, 0xC0FF_EE09, (585, 585), 0),
            ],
        ),
        "two_blocks" => receipt_bed(
            LID,
            0xBED0_0005,
            &[
                plain(300, 300, LID, 14, 0xC0FF_EE05, (300, 250), 0),
                plain(300, 300, LID, 14, 0xC0FF_EE06, (300, 700), 0),
            ],
        ),
        "empty" => receipt_bed(LID, 0xBED0_0006, &[]),
        "scrap" => receipt_bed(
            LID,
            0xBED0_0007,
            &[plain(80, 60, PAPER, 2, 0xC0FF_EE07, (400, 400), 0)],
        ),
        "many" => receipt_bed(LID, 0xBED0_0009, &many()),
        other => panic!("no bed {other}"),
    }
}

fn region(v: &Value) -> ReceiptRegion {
    let n = v.as_array().unwrap();
    let f = |i: usize| n[i].as_f64().unwrap();
    ReceiptRegion {
        region: PhotoRegion::new(Point::new(f(0), f(1)), f(2), f(3), f(4)),
        basis: match n[5].as_str().unwrap() {
            "Paper" => ReceiptBasis::Paper,
            _ => ReceiptBasis::Text,
        },
    }
}

fn same(a: &ReceiptRegion, b: &ReceiptRegion, what: &str) {
    // the C# and Rust sines differ in the last bits, which moves no pixel but can move an edge by far less than a thousandth
    let close = |x: f64, y: f64| (x - y).abs() < 1e-3;
    let (p, q) = (&a.region, &b.region);
    assert!(
        close(p.center.x, q.center.x)
            && close(p.center.y, q.center.y)
            && close(p.width, q.width)
            && close(p.height, q.height)
            && close(p.angle_degrees, q.angle_degrees)
            && a.basis == b.basis,
        "{what}: {a:?} against {b:?}"
    );
}

fn same_all(got: &[ReceiptRegion], want: &Value, what: &str) {
    let want = want.as_array().unwrap();
    assert_eq!(got.len(), want.len(), "{what}: {got:?}");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        same(g, &region(w), &format!("{what} #{i}"));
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

fn image_is(image: &Option<Rgba>, want: &Value, what: &str) {
    match (image, want.as_array()) {
        (None, None) => {}
        (Some(i), Some(w)) => {
            assert_eq!(
                (i.width as u64, i.height as u64),
                (w[0].as_u64().unwrap(), w[1].as_u64().unwrap()),
                "{what}"
            );
            assert_eq!(fnv64(&i.data), w[2].as_str().unwrap(), "{what}");
        }
        _ => panic!("{what}: {image:?}"),
    }
}

#[test]
fn the_beds_are_the_same_as_in_c_sharp() {
    let vectors = common::json("receipt.json");
    for (name, want) in vectors["beds"].as_object().unwrap() {
        assert_eq!(
            checksum(&bed(name)) as u64,
            want["checksum"].as_u64().unwrap(),
            "{name}"
        );
    }
    assert_eq!(checksum(&bed("two")), 0xF91D_277D);
}

#[test]
fn every_bed_gives_the_c_sharp_receipts() {
    let vectors = common::json("receipt.json");
    for (name, want) in vectors["beds"].as_object().unwrap() {
        let bed = bed(name);
        for run in want["runs"].as_array().unwrap() {
            let options = ReceiptOptions {
                max_receipts: run["max"].as_u64().unwrap() as usize,
                single_receipt: run["single"].as_bool().unwrap(),
            };
            let (found, left_out) = find_counting_gray(&bed, &options);
            let what = format!("{name} {options:?}");
            assert_eq!(left_out as u64, run["left_out"].as_u64().unwrap(), "{what}");
            same_all(&found, &run["found"], &what);
        }
    }
}

#[test]
fn scans_at_full_resolution_give_the_c_sharp_receipts_and_cuts() {
    let vectors = common::json("receipt.json");
    for (name, want) in vectors["scans"].as_object().unwrap() {
        let source = bed(name.trim_end_matches("_100"));
        let dpi = want["dpi"].as_u64().unwrap() as u32;
        let scan = enlarged(&source, (dpi / 100) as usize);
        let options = ReceiptOptions::default();
        let found = find(&scan, dpi, &options);
        same_all(&found, &want["found"], name);
        let regions = detect_regions(&scan, dpi, &options);
        assert_eq!(regions.len(), found.len());
        for (i, f) in found.iter().enumerate() {
            image_is(
                &extract(&scan, &f.region),
                &want["cuts"][i],
                &format!("{name} cut {i}"),
            );
            image_is(
                &extract_enhanced(&scan, &f.region, dpi),
                &want["enhanced"][i],
                &format!("{name} enhanced {i}"),
            );
        }
    }
}

#[test]
fn joined_pieces_are_stacked_as_c_sharp_does() {
    let vectors = common::json("receipt.json");
    let want = &vectors["scans"]["two"]["stack"];
    let scan = enlarged(&bed("two"), 3);
    let cuts: Vec<Rgba> = find(&scan, 300, &ReceiptOptions::default())
        .iter()
        .map(|f| extract(&scan, &f.region).unwrap())
        .collect();
    image_is(&stack(&cuts), want, "stack");
    assert_eq!(stack(&cuts[..1]).unwrap(), cuts[0]);
    assert!(stack(&[]).is_none());
}

#[test]
fn a_hostile_scan_or_region_is_nothing_not_a_panic() {
    let options = ReceiptOptions::default();
    assert!(find(&Rgba::new(0, 0, Vec::new()), 300, &options).is_empty());
    let short = Rgba {
        width: 40,
        height: 40,
        data: vec![255; 10],
    };
    assert!(find_counting(&short, 100, &options).0.is_empty());
    assert!(find(&Rgba::filled(8, 8, 255, 255, 255), 100, &options).is_empty());
    assert!(
        find_gray(
            &GrayImage::filled(40, 40, 200),
            &ReceiptOptions {
                max_receipts: 0,
                single_receipt: false
            }
        )
        .is_empty()
    );
    assert_eq!(enhance(&Rgba::new(0, 0, Vec::new()), 100).data.len(), 0);
    assert_eq!(enhance(&short, 100).data.len(), 10);
    let nan = PhotoRegion::new(Point::new(f64::NAN, 0.0), 10.0, 10.0, 0.0);
    assert!(extract(&Rgba::filled(20, 20, 255, 255, 255), &nan).is_none());
    // a dpi of 0 is read as 1, as the apps do
    let _ = find(&Rgba::filled(64, 64, 255, 255, 255), 0, &options);
}

fn covers(region: &PhotoRegion, receipt: &Placed, scale: f64) {
    let a = region.angle_degrees.to_radians();
    let (s, c) = a.sin_cos();
    let outside = print_on_bed(receipt, INK)
        .iter()
        .filter(|&&(x, y)| {
            let (dx, dy) = (x * scale - region.center.x, y * scale - region.center.y);
            let (u, v) = (dx * c + dy * s, -dx * s + dy * c);
            u.abs() > region.width / 2.0 || v.abs() > region.height / 2.0
        })
        .count();
    assert_eq!(outside, 0);
}

#[test]
fn two_receipts_on_a_white_lid_are_found_apart_each_holding_all_its_print() {
    let (l, r) = (left(PAPER), right(PAPER));
    let found = find_gray(&bed("two"), &ReceiptOptions::default());
    assert_eq!(found.len(), 2);
    assert!(found[0].region.center.x < found[1].region.center.x);
    covers(&found[0].region, &l, 1.0);
    covers(&found[1].region, &r, 1.0);
    assert!((2.0..=4.0).contains(&found[0].region.angle_degrees));
    assert!((-4.0..=-2.0).contains(&found[1].region.angle_degrees));
    for f in &found {
        assert_eq!(f.basis, ReceiptBasis::Paper);
        let (short, long) = (
            f.region.width.min(f.region.height),
            f.region.width.max(f.region.height),
        );
        assert!((296.0..=306.0).contains(&short) && (796.0..=806.0).contains(&long));
    }
}

#[test]
fn paper_as_light_as_the_lid_is_cut_around_its_print() {
    let found = find_gray(&bed("light_paper"), &ReceiptOptions::default());
    assert_eq!(found.len(), 2);
    covers(&found[0].region, &left(LID), 1.0);
    covers(&found[1].region, &right(LID), 1.0);
    for f in &found {
        assert_eq!(f.basis, ReceiptBasis::Text);
        assert!((260.0..=290.0).contains(&f.region.width.min(f.region.height)));
    }
}

#[test]
fn a_long_receipt_is_too_long_for_a_page_but_not_for_a_receipt() {
    let bed = bed("long");
    assert_eq!(find_page(&bed).rejection, PageRejection::NotRectangular);
    assert_eq!(
        find_page_with(&bed, &PAGE_SEARCH).rejection,
        PageRejection::None
    );
    let found = find_gray(&bed, &ReceiptOptions::default());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].basis, ReceiptBasis::Paper);
    covers(
        &found[0].region,
        &plain(200, 1100, 240, 58, 0xC0FF_EE03, (425, 585), 0),
        1.0,
    );
}

#[test]
fn prices_far_from_the_items_stay_on_their_receipt() {
    let found = find_gray(&bed("far_prices"), &ReceiptOptions::default());
    assert_eq!(found.len(), 1);
    covers(
        &found[0].region,
        &plain(300, 700, LID, 30, 0xC0FF_EE04, (300, 500), 120),
        1.0,
    );
}

#[test]
fn one_receipt_per_scan_takes_everything_printed() {
    let bed = bed("two_blocks");
    assert_eq!(find_gray(&bed, &ReceiptOptions::default()).len(), 2);
    let one = find_gray(
        &bed,
        &ReceiptOptions {
            max_receipts: 12,
            single_receipt: true,
        },
    );
    assert_eq!(one.len(), 1);
    covers(
        &one[0].region,
        &plain(300, 300, LID, 14, 0xC0FF_EE05, (300, 250), 0),
        1.0,
    );
    covers(
        &one[0].region,
        &plain(300, 300, LID, 14, 0xC0FF_EE06, (300, 700), 0),
        1.0,
    );
    let capped = ReceiptOptions {
        max_receipts: 1,
        single_receipt: false,
    };
    let (kept, left_out) = find_counting_gray(&bed, &capped);
    assert_eq!((kept.len(), left_out), (1, 1));
    assert_eq!(find_counting_gray(&bed, &ReceiptOptions::default()).1, 0);
}

#[test]
fn nothing_on_the_glass_finds_no_receipt() {
    assert!(find_gray(&bed("empty"), &ReceiptOptions::default()).is_empty());
    assert!(find_gray(&bed("scrap"), &ReceiptOptions::default()).is_empty());
}

#[test]
fn the_receipt_page_search_relaxes_the_default_limits() {
    assert_eq!(
        (
            PAGE_SEARCH.page_contrast,
            PAGE_SEARCH.min_page_fill,
            PAGE_SEARCH.max_page_aspect
        ),
        (0.02, 0.85, 15.0)
    );
}

#[test]
fn the_enhancer_matches_c_sharp_and_the_swift_bounds() {
    let vectors = common::json("receipt.json");
    let want = &vectors["enhance"];
    let image = faded_receipt();
    assert_eq!(fnv64(&image.data), want["faded"]["input"].as_str().unwrap());
    let enhanced = enhance(&image, 100);
    image_is(
        &Some(enhanced.clone()),
        &want["faded"]["out100"],
        "faded 100",
    );
    image_is(
        &Some(enhance(&image, 300)),
        &want["faded"]["out300"],
        "faded 300",
    );
    // whiter paper (at least 0.95) and darker print (at most 0.60), gray, opaque
    let print_at = |i: usize| image.data[i * 4] == 158;
    let (mut paper_min, mut print_max) = (255u8, 0u8);
    for i in 0..image.width * image.height {
        let px = &enhanced.data[i * 4..i * 4 + 4];
        assert!(px[0] == px[1] && px[1] == px[2] && px[3] == 255);
        if print_at(i) {
            print_max = print_max.max(px[0]);
        } else {
            paper_min = paper_min.min(px[0]);
        }
    }
    assert!(
        paper_min >= 242 && print_max <= 153,
        "{paper_min} {print_max}"
    );

    let mut little = Rgba::filled(300, 400, 236, 236, 236);
    for y in 200..206 {
        for x in 40..140 {
            little.data[(y * 300 + x) * 4..(y * 300 + x) * 4 + 3].fill(150);
        }
    }
    let out = enhance(&little, 100);
    image_is(&Some(out.clone()), &want["little"], "little");
    assert_eq!(out.data[(10 * 300 + 10) * 4], 255);
    assert!(out.data[(203 * 300 + 90) * 4] <= 40);

    let mut logo = Rgba::filled(300, 400, 236, 236, 236);
    for y in 50..150 {
        for x in 100..200 {
            logo.data[(y * 300 + x) * 4..(y * 300 + x) * 4 + 3].fill(30);
        }
    }
    let out = enhance(&logo, 100);
    image_is(&Some(out.clone()), &want["logo"], "logo");
    assert!(out.data[(100 * 300 + 150) * 4] <= 20);
    assert_eq!(out.data[(300 * 300 + 150) * 4], 255);
}

#[test]
fn the_bed_has_the_size_the_tests_say() {
    assert_eq!(bed("empty").gray.data.len(), BED_WIDTH * BED_HEIGHT);
}
