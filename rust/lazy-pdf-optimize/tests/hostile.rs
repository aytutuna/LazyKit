// Files made to hurt: damaged copies of the corpus, and streams that ask for far more than the file holds.

mod common;

use common::pdf::TestPdf;
use common::{golden_bytes, open};
use lazy_pdf_filters::encode;
use lazy_pdf_optimize::{JpegCodec, Options, Preset, Step, optimize};

fn lcg(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    *state >> 8
}

#[test]
fn damaged_copies_of_the_corpus_do_not_panic() {
    let mut state = 17;
    for case in ["images", "font-composite", "streams", "resources", "strip"] {
        let original = golden_bytes(&format!("optimize/corpus/{case}.pdf"));
        for round in 0..12 {
            let mut bytes = original.clone();
            if round % 4 == 3 {
                bytes.truncate(lcg(&mut state) as usize % original.len());
            } else {
                for _ in 0..1 + round {
                    let at = lcg(&mut state) as usize % bytes.len();
                    bytes[at] = lcg(&mut state) as u8;
                }
            }
            let Ok(mut doc) =
                lazy_pdf_syntax::Document::open(bytes, Box::new(lazy_pdf_fonts::StandardFilters))
            else {
                continue;
            };
            for preset in [Preset::Small, Preset::HighQuality] {
                let _ = optimize(&mut doc, &Options::preset(preset), Some(&JpegCodec));
            }
        }
    }
}

// Each of these streams is a few kilobytes that inflate to 16 MB; together they ask for far more than the run may read.
#[test]
fn many_streams_that_inflate_are_read_only_up_to_the_budget() {
    let zeros = vec![0u8; 16 << 20];
    let packed = encode::flate(&zeros, 9);
    let hex = encode::ascii_hex(&packed);
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <<>>>>",
    );
    pdf.stream(4, "", b"q Q");
    for n in 0..40u32 {
        pdf.stream(
            10 + n,
            &format!("/Filter [/ASCIIHexDecode /FlateDecode] /Index {n}"),
            &hex,
        );
    }
    let kids: String = (0..40).map(|n| format!("{} 0 R ", 10 + n)).collect();
    pdf.obj(5, &format!("<</Items [{kids}]>>"));
    let bytes = pdf.finish_with("/Root 1 0 R /Info 5 0 R");
    let length = bytes.len();
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &Options::preset(Preset::Small), Some(&JpegCodec)).unwrap();
    let converted = result
        .steps
        .iter()
        .find(|(s, _)| *s == Step::ConvertOldFilters)
        .map(|(_, n)| *n)
        .unwrap();
    // 256 MB and 64 times the file's size, read in pieces of 16 MB.
    let allowed = ((256usize << 20) + 64 * length).div_ceil(16 << 20);
    assert!(
        converted > 0 && converted <= allowed,
        "{converted} of at most {allowed}"
    );
    assert!(converted < 40);
}

fn huge_image(width: &str, height: &str, extra: &str) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Im0 5 0 R>>>>>>",
    );
    pdf.stream(4, "", b"q 100 0 0 100 10 10 cm /Im0 Do Q");
    pdf.stream(
        5,
        &format!("/Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceGray /BitsPerComponent 8 {extra}"),
        b"abcd",
    );
    pdf.obj(6, "<</Type /XObject /Subtype /Image /Width 4294967296 /Height 4294967296 /ColorSpace /DeviceGray /BitsPerComponent 8>>");
    pdf.finish()
}

#[test]
fn pictures_with_impossible_sizes_are_left() {
    for (width, height, extra) in [
        ("4294967296", "4294967296", ""),
        ("9223372036854775807", "9223372036854775807", ""),
        ("-5", "3", ""),
        ("4", "9223372036854775807", ""),
        ("2", "2", "/SMask 6 0 R"),
    ] {
        let bytes = huge_image(width, height, extra);
        for preset in [Preset::Small, Preset::Balanced, Preset::HighQuality] {
            let mut doc = open(bytes.clone());
            optimize(&mut doc, &Options::preset(preset), Some(&JpegCodec)).unwrap();
        }
    }
}

fn pages_with_fonts(pages: u32, fonts: u32, zeros: &[u8]) -> Vec<u8> {
    let packed = encode::flate(zeros, 9);
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    let kids: String = (0..pages).map(|n| format!("{} 0 R ", 100 + n)).collect();
    pdf.obj(
        2,
        &format!("<</Type /Pages /Kids [{kids}] /Count {pages} /MediaBox [0 0 200 200]>>"),
    );
    pdf.stream(4, "", b"BT /F0 12 Tf 10 100 Td (Hello) Tj ET");
    let table: String = (0..fonts)
        .map(|n| format!("/F{n} {} 0 R ", 10 + 2 * n))
        .collect();
    pdf.obj(3, &format!("<</Font <<{table}>>>>"));
    for n in 0..fonts {
        // With one font every page shares its map; with many, each font has a map of its own.
        pdf.obj(
            10 + 2 * n,
            &format!(
                "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode {} 0 R>>",
                11 + 2 * n
            ),
        );
        pdf.stream(11 + 2 * n, "/Filter /FlateDecode", &packed);
    }
    for n in 0..pages {
        pdf.obj(
            100 + n,
            "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources 3 0 R>>",
        );
    }
    pdf.finish()
}

#[test]
fn many_pages_sharing_a_big_font_map_read_it_once() {
    let started = std::time::Instant::now();
    let bytes = pages_with_fonts(200, 1, &vec![0u8; 16 << 20]);
    let mut doc = open(bytes);
    optimize(&mut doc, &Options::preset(Preset::Small), Some(&JpegCodec)).unwrap();
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn many_fonts_with_big_maps_are_read_up_to_the_budget() {
    let started = std::time::Instant::now();
    let bytes = pages_with_fonts(1, 60, &vec![0u8; 16 << 20]);
    let mut doc = open(bytes);
    optimize(&mut doc, &Options::preset(Preset::Small), Some(&JpegCodec)).unwrap();
    assert!(started.elapsed().as_secs() < 40, "{:?}", started.elapsed());
}

fn actions_file(body: &str, count: u32) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /OpenAction 20 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>");
    pdf.stream(4, "", b"q Q");
    for n in 0..count {
        pdf.obj(
            20 + n,
            &body
                .replace("{n}", &n.to_string())
                .replace("{next}", &(20 + (n + 1) % count).to_string()),
        );
    }
    pdf.finish()
}

#[test]
fn action_chains_that_loop_or_run_long_are_cleaned() {
    use lazy_pdf_optimize::sanitize;
    // Each action names the next, the last names the first.
    let looped = actions_file("<</S /JavaScript /JS (MARKERLOOP{n}) /Next {next} 0 R>>", 6);
    let mut doc = open(looped);
    let result = sanitize::sanitize(&mut doc, &sanitize::Options::default()).unwrap();
    let mut after = open(result.bytes);
    let catalog = after.catalog().and_then(|c| c.as_dict().cloned()).unwrap();
    assert!(!catalog.contains_key("OpenAction"));
    // A long chain with a different action at every other place: the work stays linear.
    let long = actions_file(
        "<</S /GoTo /D [3 0 R /Fit] /Next {next} 0 R /Pad {n}>>",
        3000,
    );
    let started = std::time::Instant::now();
    let mut doc = open(long);
    sanitize::sanitize(&mut doc, &sanitize::Options::default()).unwrap();
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}

#[test]
fn damaged_copies_of_the_sanitizer_corpus_do_not_panic() {
    use lazy_pdf_optimize::sanitize;
    let mut state = 29;
    for case in [
        "actions",
        "layers",
        "forms",
        "signed",
        "hidden-text",
        "attachments",
        "comments",
        "paths",
        "metadata",
        "other",
    ] {
        let original = golden_bytes(&format!("sanitize/corpus/{case}.pdf"));
        for round in 0..12 {
            let mut bytes = original.clone();
            if round % 4 == 3 {
                bytes.truncate(lcg(&mut state) as usize % original.len());
            } else {
                for _ in 0..1 + round {
                    let at = lcg(&mut state) as usize % bytes.len();
                    bytes[at] = lcg(&mut state) as u8;
                }
            }
            let Ok(mut doc) =
                lazy_pdf_syntax::Document::open(bytes, Box::new(lazy_pdf_fonts::StandardFilters))
            else {
                continue;
            };
            let _ = sanitize::scan(&mut doc);
            let _ = sanitize::sanitize(
                &mut doc,
                &sanitize::Options {
                    invisible_text: true,
                    ..sanitize::Options::default()
                },
            );
        }
    }
}
