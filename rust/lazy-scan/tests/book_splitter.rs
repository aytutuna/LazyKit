mod common;

use common::{book, pages};
use lazy_image::Rgba;
use lazy_scan::book_splitter::{
    BookCutAt, BookSplitOptions, GutterAxis, GutterCandidate, GutterKind, GutterResult, SpreadPart,
    UprightTurn, candidates, cut, default_axis, find_gutter, find_gutter_in, find_margin,
    find_shadow, first_part_leads, gutter_edge, halves, manual, normalized_turns, profile,
    runs_along_text, smooth_width, split, total_turns,
};
use lazy_scan::gray_image::GrayImage;
use lazy_scan::spine_shadow::PageEdge;
use serde_json::Value;

// Lazy Scan's synthetic spreads (the same bytes in Swift and C#, checked by checksum) through the gutter search and the split.
// testdata/scan/book-splitter.json holds what the C# code makes of each.

fn gray(name: &str) -> GrayImage {
    let q = pages::quarter_turned;
    match name {
        "shadow" => book::shadow_spread(),
        "margin" => book::margin_spread(),
        "blank-facing" => book::blank_facing_spread(),
        "single" => book::single_page_across(),
        "two-column" => book::two_column_page(),
        "section-gap" => book::section_gap_page(),
        "beside-empty" => book::page_beside_empty_glass(),
        "folded" => book::folded_letter(),
        "title0" => book::title_facing_text(0),
        "title250" => book::title_facing_text(250),
        "clean-blank" => pages::clean_blank(),
        "text" => pages::text_page(),
        "blank-facing-noshadow" => {
            book::spread(550, 40, 80, 0, 0, 0xB00C_0003, 1100, 850, true, false)
        }
        "blank-both" => book::spread(550, 30, 80, 250, 17, 0xB00C_000E, 1100, 850, true, true),
        "dark-line" => {
            let mut c = book::Canvas::new(1100, 850, 245, 0xB00C_0001);
            c.p.copy_from_slice(&book::shadow_spread().gray.data);
            c.fill_rect(571, 0, 2, 850, 60);
            c.gray()
        }
        "q-shadow" => q(&book::shadow_spread()),
        "q-margin" => q(&book::margin_spread()),
        "q-single" => q(&book::single_page_across()),
        "q-folded" => q(&book::folded_letter()),
        other => panic!("no page {other}"),
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * (1.0 + b.abs())
}

fn same_candidate(got: Option<GutterCandidate>, want: &Value, what: &str) {
    match (got, want.as_array()) {
        (None, None) => {}
        (Some(g), Some(w)) => {
            assert_eq!(format!("{:?}", g.axis), w[0].as_str().unwrap(), "{what}");
            assert!(
                close(g.center, w[1].as_f64().unwrap()),
                "{what} center {}",
                g.center
            );
            assert!(
                close(g.confidence, w[2].as_f64().unwrap()),
                "{what} confidence {}",
                g.confidence
            );
            assert_eq!(format!("{:?}", g.kind), w[3].as_str().unwrap(), "{what}");
        }
        (g, w) => panic!("{what}: {g:?} against {w:?}"),
    }
}

fn same_gutter(got: Option<GutterResult>, want: &Value, what: &str) {
    match (got, want.as_array()) {
        (None, None) => {}
        (Some(g), Some(w)) => {
            assert_eq!(format!("{:?}", g.axis), w[0].as_str().unwrap(), "{what}");
            assert_eq!(g.position as u64, w[1].as_u64().unwrap(), "{what}");
            assert!(
                close(g.confidence, w[2].as_f64().unwrap()),
                "{what} confidence"
            );
            assert_eq!(format!("{:?}", g.kind), w[3].as_str().unwrap(), "{what}");
        }
        (g, w) => panic!("{what}: {g:?} against {w:?}"),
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

#[test]
fn the_spreads_are_the_same_bytes_as_in_swift_and_c_sharp() {
    assert_eq!(pages::checksum(&book::shadow_spread()), 0x4938_C9B4);
    assert_eq!(pages::checksum(&book::margin_spread()), 0x7CCF_EA71);
    assert_eq!(pages::checksum(&book::blank_facing_spread()), 0x01F7_6AFA);
    assert_eq!(pages::checksum(&book::single_page_across()), 0xD3D4_D1E1);
    assert_eq!(pages::checksum(&book::two_column_page()), 0xCBA4_11FE);
    assert_eq!(pages::checksum(&book::section_gap_page()), 0x978E_0100);
    assert_eq!(
        pages::checksum(&book::page_beside_empty_glass()),
        0xCB7D_0020
    );
}

#[test]
fn every_page_matches_the_c_sharp_search() {
    let vectors = common::json("book-splitter.json");
    for (name, want) in vectors["gray"].as_object().unwrap() {
        let g = gray(name);
        same_candidate(find_gutter_in(&g), &want["find"], name);
        let found = candidates(&g);
        let expected = want["candidates"].as_array().unwrap();
        assert_eq!(found.len(), expected.len(), "{name} candidates");
        for (f, e) in found.iter().zip(expected) {
            same_candidate(Some(*f), e, name);
        }
        for (tag, axis) in [("v", GutterAxis::Vertical), ("h", GutterAxis::Horizontal)] {
            let p = profile(&g, axis);
            let w = &want[tag];
            assert_eq!(p.len() as u64, w["len"].as_u64().unwrap(), "{name} {tag}");
            assert!(
                close(p.brightness.iter().sum(), w["bsum"].as_f64().unwrap()),
                "{name} {tag} brightness"
            );
            assert!(
                close(p.ink.iter().sum(), w["isum"].as_f64().unwrap()),
                "{name} {tag} ink"
            );
            same_candidate(
                find_shadow(&p, g.dpi),
                &w["shadow"],
                &format!("{name} {tag} shadow"),
            );
            same_candidate(
                find_margin(&p, g.dpi),
                &w["margin"],
                &format!("{name} {tag} margin"),
            );
        }
    }
}

#[test]
fn cuts_and_splits_match_the_c_sharp_pixels() {
    let vectors = common::json("book-splitter.json");
    let want = &vectors["rgba"];
    let big = pages::enlarged(&book::shadow_spread(), 3);
    let book_scan = pages::enlarged(&book::shadow_spread(), 1);
    let single = pages::enlarged(&book::single_page_across(), 1);
    same_gutter(find_gutter(&big, 300), &want["big"], "big");
    same_gutter(find_gutter(&book_scan, 100), &want["book"], "book");
    same_gutter(find_gutter(&single, 100), &want["single"], "single");
    same_gutter(
        Some(cut(&book_scan, 100, &BookSplitOptions::default())),
        &want["cut_auto"],
        "cut_auto",
    );
    same_gutter(
        Some(cut(&single, 100, &BookSplitOptions::default())),
        &want["cut_single"],
        "cut_single",
    );
    let last = BookSplitOptions {
        cut_at: BookCutAt::SameAsLast,
        last_cut: Some(0.3),
        ..Default::default()
    };
    same_gutter(
        Some(cut(&book_scan, 100, &last)),
        &want["cut_last"],
        "cut_last",
    );

    let gutter = find_gutter(&book_scan, 100).unwrap();
    let check = |key: String, parts: Vec<Rgba>| {
        let w = want[&key].as_array().unwrap_or_else(|| panic!("no {key}"));
        assert_eq!(parts.len(), w.len(), "{key}");
        for (p, e) in parts.iter().zip(w) {
            let e = e.as_array().unwrap();
            assert_eq!(
                [p.width as u64, p.height as u64],
                [e[0].as_u64().unwrap(), e[1].as_u64().unwrap()],
                "{key}"
            );
            assert_eq!(fnv64(&p.data), e[2].as_str().unwrap(), "{key} pixels");
        }
    };
    for turns in 0..4 {
        for rtl in [false, true] {
            check(
                format!("split_{turns}_{}", rtl as u8),
                split(&book_scan, &gutter, turns, rtl).unwrap(),
            );
        }
    }
    let across = GutterResult {
        axis: GutterAxis::Horizontal,
        position: 400,
        confidence: 0.2,
        kind: GutterKind::Margin,
    };
    for turns in [0, 1, 3] {
        check(
            format!("hsplit_{turns}"),
            split(&book_scan, &across, turns, false).unwrap(),
        );
    }
}

fn coordinates(w: usize, h: usize) -> Rgba {
    let mut p = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            p[(y * w + x) * 4..][..4].copy_from_slice(&[x as u8, y as u8, 7, 255]);
        }
    }
    Rgba::new(w, h, p)
}

fn result(axis: GutterAxis, position: usize) -> GutterResult {
    GutterResult {
        axis,
        position,
        confidence: 0.2,
        kind: GutterKind::Shadow,
    }
}

#[test]
fn the_swift_tests_expectations_hold() {
    let g = find_gutter_in(&gray("shadow")).unwrap();
    assert_eq!((g.axis, g.kind), (GutterAxis::Vertical, GutterKind::Shadow));
    assert!(
        (572.0 - 2.0..=572.0 + 2.0).contains(&g.center) && (0.15..=0.3).contains(&g.confidence)
    );
    let m = find_gutter_in(&gray("margin")).unwrap();
    assert_eq!((m.axis, m.kind), (GutterAxis::Vertical, GutterKind::Margin));
    for name in [
        "single",
        "two-column",
        "section-gap",
        "text",
        "folded",
        "beside-empty",
        "clean-blank",
        "q-single",
        "q-folded",
        "title0",
        "blank-both",
    ] {
        assert!(find_gutter_in(&gray(name)).is_none(), "{name}");
    }
    assert!(find_gutter_in(&gray("title250")).is_some());
    let stacked = find_gutter_in(&gray("q-shadow")).unwrap();
    assert_eq!(
        (stacked.axis, stacked.kind),
        (GutterAxis::Horizontal, GutterKind::Shadow)
    );
    assert!(
        candidates(&gray("shadow"))
            .iter()
            .all(|c| c.axis == GutterAxis::Vertical)
    );
    assert!(
        candidates(&gray("q-shadow"))
            .iter()
            .all(|c| c.axis == GutterAxis::Horizontal)
    );
    assert!(!runs_along_text(
        &gray("dark-line"),
        &find_gutter_in(&gray("dark-line")).unwrap()
    ));
    let gap = GutterCandidate {
        axis: GutterAxis::Horizontal,
        center: 550.0,
        confidence: 0.1,
        kind: GutterKind::Margin,
    };
    assert!(runs_along_text(&gray("section-gap"), &gap));
    let p = profile(&gray("shadow"), GutterAxis::Vertical);
    assert!(
        (240.0..=250.0).contains(&p.brightness[40]) && (170.0..=200.0).contains(&p.brightness[572])
    );
    assert!(p.ink[300] > 0.05 && p.ink[572] == 0.0);
    assert_eq!(
        (smooth_width(100.0), smooth_width(300.0), smooth_width(40.0)),
        (5, 15, 3)
    );
}

#[test]
fn halves_and_splits_follow_the_swift_tests() {
    let image = coordinates(101, 40);
    let (left, right) = halves(&image, &result(GutterAxis::Vertical, 37)).unwrap();
    assert_eq!(
        ((left.width, left.height), (right.width, right.height)),
        ((37, 40), (64, 40))
    );
    for y in 0..40 {
        for x in 0..101 {
            let (half, hx) = if x < 37 { (&left, x) } else { (&right, x - 37) };
            assert_eq!(
                image.data[(y * 101 + x) * 4..][..2],
                half.data[(y * half.width + hx) * 4..][..2]
            );
        }
    }
    let (edge, rest) = halves(&image, &manual(GutterAxis::Vertical, 0.0, 101, 40)).unwrap();
    assert_eq!((edge.width, rest.width), (1, 100));

    let image = coordinates(200, 60);
    let at = result(GutterAxis::Vertical, 100);
    let origins = |pages: Vec<Rgba>| pages.iter().map(|p| p.data[0] as i32).collect::<Vec<_>>();
    assert_eq!(origins(split(&image, &at, 0, false).unwrap()), [0, 100]);
    assert_eq!(origins(split(&image, &at, 0, true).unwrap()), [100, 0]);
    assert_eq!(origins(split(&image, &at, 2, false).unwrap()), [199, 99]);

    let turns = |axis, rtl: bool| [0, 1, 2, 3].map(|t| first_part_leads(axis, t, rtl));
    assert_eq!(
        turns(GutterAxis::Vertical, false),
        [true, true, false, false]
    );
    assert_eq!(
        turns(GutterAxis::Vertical, true),
        [false, true, true, false]
    );
    assert_eq!(
        turns(GutterAxis::Horizontal, false),
        [true, false, false, true]
    );
    assert_eq!(
        turns(GutterAxis::Horizontal, true),
        [true, true, false, false]
    );
    assert_eq!(
        first_part_leads(GutterAxis::Horizontal, -1, false),
        first_part_leads(GutterAxis::Horizontal, 3, false)
    );
}

#[test]
fn turns_cuts_and_the_gutter_edge_follow_the_swift_tests() {
    let one = UprightTurn {
        quarter_turns: 1,
        undone: false,
    };
    let three = UprightTurn {
        quarter_turns: 3,
        undone: false,
    };
    assert_eq!(total_turns(0, None, None), 0);
    assert_eq!(total_turns(0, Some(one), Some(one)), 1);
    assert_eq!(total_turns(0, Some(one), None), 1);
    assert_eq!(total_turns(0, None, Some(three)), 3);
    assert_eq!(total_turns(2, Some(one), Some(three)), 2);
    assert_eq!(total_turns(3, Some(one), Some(one)), 0);
    assert_eq!(
        total_turns(
            3,
            Some(UprightTurn {
                undone: true,
                ..one
            }),
            None
        ),
        3
    );
    assert_eq!((normalized_turns(-3), normalized_turns(6)), (1, 2));

    assert_eq!(default_axis(200, 100), GutterAxis::Vertical);
    assert_eq!(default_axis(100, 100), GutterAxis::Vertical);
    assert_eq!(default_axis(100, 200), GutterAxis::Horizontal);
    let book_scan = pages::enlarged(&book::shadow_spread(), 1);
    let middle = manual(GutterAxis::Vertical, 0.5, book_scan.width, book_scan.height);
    assert_eq!(
        cut(
            &book_scan,
            100,
            &BookSplitOptions {
                cut_at: BookCutAt::Middle,
                ..Default::default()
            }
        ),
        middle
    );
    assert_eq!(
        cut(
            &book_scan,
            100,
            &BookSplitOptions {
                cut_at: BookCutAt::SameAsLast,
                ..Default::default()
            }
        ),
        middle
    );

    let part = |part, axis| SpreadPart {
        spread_id: 1,
        part,
        gutter: Some(result(axis, 10)),
        left: None,
    };
    assert_eq!(
        gutter_edge(Some(&part(Some(0), GutterAxis::Vertical)), 0),
        Some(PageEdge::Right)
    );
    assert_eq!(
        gutter_edge(Some(&part(Some(1), GutterAxis::Vertical)), 0),
        Some(PageEdge::Left)
    );
    assert_eq!(
        gutter_edge(Some(&part(Some(0), GutterAxis::Horizontal)), 1),
        Some(PageEdge::Left)
    );
    assert_eq!(
        gutter_edge(Some(&part(Some(1), GutterAxis::Horizontal)), 0),
        Some(PageEdge::Top)
    );
    assert_eq!(
        gutter_edge(Some(&part(None, GutterAxis::Vertical)), 0),
        None
    );
    assert_eq!(gutter_edge(None, 0), None);
    assert!(part(Some(0), GutterAxis::Vertical).is_left());
    assert!(!part(Some(1), GutterAxis::Vertical).is_left());
    assert!(
        SpreadPart {
            left: Some(true),
            ..part(Some(1), GutterAxis::Vertical)
        }
        .is_left()
    );
    assert!(part(None, GutterAxis::Vertical).is_whole());
}

#[test]
fn hostile_pictures_give_nothing_not_a_panic() {
    for (w, h) in [(0usize, 0usize), (1, 1), (7, 900), (900, 7), (16, 16)] {
        if w * h == 0 {
            assert!(find_gutter(&Rgba::new(0, 0, vec![]), 100).is_none());
            continue;
        }
        let image = Rgba::filled(w, h, 200, 200, 200);
        let _ = find_gutter(&image, 100);
        let _ = find_gutter(&image, 0);
        let _ = cut(&image, 100, &BookSplitOptions::default());
    }
    assert!(
        split(
            &Rgba::filled(1, 5, 0, 0, 0),
            &manual(GutterAxis::Vertical, 0.5, 1, 5),
            0,
            false
        )
        .is_none()
    );
}
