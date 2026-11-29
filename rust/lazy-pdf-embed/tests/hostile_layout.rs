// Layout tables are hostile input too: lookups that call themselves, lists of thousands of lookups and damaged tables
// of real fonts must be shaped or refused in bounded time, and never panic.

mod common;

use common::{OneFont, blank, layout, script_font};
use lazy_pdf_embed::{BaseLevel, BuzzShaper, DrawFont, Embedder, FontStyles, LineShaper};
use lazy_pdf_fonts::TrueTypeFont;

const MIXED: &str = "\u{645}\u{631}\u{62D}\u{628}\u{627} \u{915}\u{94D}\u{937}";

// Every call of the shaper is cut off after a number of operations in proportion to its text, so a font like this costs
// a fixed time a call (about 16 ms in a debug build) and never more.
fn check_time(font: Vec<u8>) {
    assert!(shape_all(font, MIXED).as_secs() < 30);
}

fn shape_all(font: Vec<u8>, text: &str) -> std::time::Duration {
    let started = std::time::Instant::now();
    let mut doc = blank();
    let source = OneFont(font);
    // The font may be refused, as it is when it lacks what the scripts of the text need; shaping with it must end.
    if let Some(font) = Embedder::new(Some(&source)).add(
        &mut doc,
        "Hostile",
        FontStyles::REGULAR,
        &[text.to_string()],
        true,
    ) {
        font.encode(text);
        font.wrap(text, 12.0, 60.0, None);
    }
    started.elapsed()
}

#[test]
fn substitution_lookups_that_call_themselves_end() {
    for lookups in [layout::self_calling(5), layout::many_lookups(6, 2000)] {
        check_time(layout::with_layout(
            &script_font(),
            &lookups,
            &layout::self_calling(7),
        ));
    }
}

#[test]
fn positioning_lookups_that_call_themselves_end() {
    for lookups in [layout::self_calling(7), layout::calling_each_other(8)] {
        check_time(layout::with_layout(
            &script_font(),
            &layout::self_calling(5),
            &lookups,
        ));
    }
}

#[test]
fn a_font_with_layout_tables_for_the_scripts_is_shaped_not_refused() {
    let font = layout::with_layout(
        &script_font(),
        &layout::self_calling(5),
        &layout::self_calling(7),
    );
    let mut doc = blank();
    let source = OneFont(font);
    let draw = Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Hostile",
            FontStyles::REGULAR,
            &[MIXED.to_string()],
            true,
        )
        .unwrap();
    assert!(draw.is_embedded());
    draw.encode(MIXED);
}

// Flips a few bytes inside the layout tables of a font.
fn corrupt_layout(font: &[u8], seed: u64) -> Vec<u8> {
    let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let mut ranges = Vec::new();
    for i in 0..count {
        let record = &font[12 + 16 * i..28 + 16 * i];
        if &record[..4] == b"GSUB" || &record[..4] == b"GPOS" {
            let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize;
            let length = u32::from_be_bytes(record[12..16].try_into().unwrap()) as usize;
            ranges.push(offset..offset + length);
        }
    }
    let mut damaged = font.to_vec();
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 20
    };
    for _ in 0..1 + seed % 6 {
        let range = ranges[next() as usize % ranges.len()].clone();
        let at = range.start + next() as usize % range.len();
        damaged[at] ^= (next() >> 12) as u8 | 1;
    }
    damaged
}

#[test]
fn damaged_layout_tables_of_real_fonts_are_shaped_or_refused_in_time() {
    for (font, text) in [
        (
            "SansArabic",
            "\u{644}\u{627} \u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{650}\u{633}\u{652}\u{645}\u{650}",
        ),
        (
            "SansDevanagari",
            "\u{915}\u{94D}\u{937}\u{924}\u{94D}\u{930}\u{93F}\u{92F} \u{915}\u{930}\u{94D}\u{92E}",
        ),
        ("SansThai", "\u{E19}\u{E49}\u{E33} \u{E1B}\u{E39}\u{E48}"),
    ] {
        let data = common::noto(font);
        let started = std::time::Instant::now();
        for seed in 1..=150 {
            shape_all(corrupt_layout(&data, seed), text);
        }
        assert!(started.elapsed().as_secs() < 90, "{font}");
    }
}

fn noto_draw(font: &str, text: &str) -> DrawFont {
    let mut doc = blank();
    let source = OneFont(common::noto(font));
    Embedder::new(Some(&source))
        .add(
            &mut doc,
            "Noto",
            FontStyles::REGULAR,
            &[text.to_string()],
            true,
        )
        .unwrap()
}

#[test]
fn a_long_shaped_paragraph_is_broken_in_bounded_time() {
    // Words, which are broken by adding up their widths, and one word with no spaces, broken cluster by cluster.
    for (font, text) in [
        (
            "SansArabic",
            "\u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{650}\u{633}\u{652}\u{645}\u{650} "
                .repeat(15_000),
        ),
        (
            "SansDevanagari",
            "\u{915}\u{94D}\u{937}\u{924}\u{94D}\u{930}\u{93F}\u{92F}".repeat(50_000),
        ),
    ] {
        let sample: String = text.chars().take(20).collect();
        let draw = noto_draw(font, &sample);
        let started = std::time::Instant::now();
        let lines = draw.wrap(&text, 12.0, 200.0, None);
        assert!(lines.len() > 1000, "{font}");
        assert!(started.elapsed().as_secs() < 30, "{font}");
    }
}

#[test]
fn the_cache_of_shaped_lines_stays_within_its_bound() {
    let data = common::noto("SansArabic");
    let shaper = LineShaper::with_shaper(
        TrueTypeFont::parse(&data, 0).unwrap(),
        Box::new(BuzzShaper::new(&data, 0).unwrap()),
    );
    // The prefixes of a paragraph, as breaking it measures them.
    let mut line = String::new();
    for _ in 0..400 {
        line.push_str("\u{645}\u{631}\u{62D}\u{628}\u{627} ");
        shaper.shape(&line, BaseLevel::Auto);
        assert!(shaper.cached_bytes() <= 1 << 20);
    }
}
