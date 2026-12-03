// Files made to hurt the Grayscale step: pictures and content that inflate, pages that share a stream, forms that call
// one another, damaged copies of the corpus and every file of the test data.

mod common;

use std::time::Instant;

use common::pdf::TestPdf;
use common::{golden_bytes, open};
use lazy_pdf_filters::encode;
use lazy_pdf_optimize::{JpegCodec, Note, Options, Step, optimize};
use lazy_pdf_syntax::Document;

fn gray_only() -> Options {
    Options {
        object_streams: false,
        recompress_streams: false,
        convert_old_filters: false,
        remove_duplicates: false,
        strip_thumbnails: false,
        strip_piece_info: false,
        prune_resources: false,
        grayscale: true,
        ..Options::default()
    }
}

fn count(steps: &[(Step, usize)]) -> usize {
    steps
        .iter()
        .find(|(s, _)| *s == Step::Grayscale)
        .map_or(0, |(_, n)| *n)
}

fn lcg(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    *state >> 8
}

// Each picture is a few dozen kilobytes that inflate to 48 MB of RGB.
#[test]
fn pictures_that_inflate_are_read_only_up_to_the_budget() {
    let zeros = vec![0u8; 4000 * 4000 * 3];
    let packed = encode::flate(&zeros, 9);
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
    let images = 40u32;
    for n in 0..images {
        pdf.stream(
            10 + n,
            &format!("/Type /XObject /Subtype /Image /Width 4000 /Height 4000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Index {n}"),
            &packed,
        );
    }
    let kids: String = (0..images).map(|n| format!("{} 0 R ", 10 + n)).collect();
    pdf.obj(5, &format!("<</Items [{kids}]>>"));
    let bytes = pdf.finish_with("/Root 1 0 R /Info 5 0 R");
    let length = bytes.len();
    let started = Instant::now();
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &gray_only(), None).unwrap();
    eprintln!("{images} inflating pictures: {:?}", started.elapsed());
    let converted = count(&result.steps);
    // Each takes its 48 MB decoded and 64 MB of pixels from 256 MB and 64 times the file's size.
    let allowed = ((256usize << 20) + 64 * length) / (112 << 20) + 1;
    assert!(
        converted > 0 && converted <= allowed,
        "{converted} of at most {allowed}"
    );
    assert!(result.notes.contains(&Note::LeftColor));
}

fn page_with_content(content: &[u8], extra_objects: impl FnOnce(&mut TestPdf)) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Fm0 5 0 R>>>>>>",
    );
    pdf.stream(4, "/Filter /FlateDecode", &encode::flate(content, 9));
    extra_objects(&mut pdf);
    pdf.finish()
}

#[test]
fn content_with_millions_of_operations_is_left() {
    let content = "1 0 0 rg ".repeat(8_000_000);
    let bytes = page_with_content(content.as_bytes(), |_| {});
    let started = Instant::now();
    let mut doc = open(bytes.clone());
    let off = Options {
        grayscale: false,
        ..gray_only()
    };
    optimize(&mut doc, &off, None).unwrap();
    eprintln!(
        "8 million operations, without the step: {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &gray_only(), None).unwrap();
    eprintln!("8 million operations: {:?}", started.elapsed());
    assert_eq!(count(&result.steps), 0);
}

#[test]
fn many_pages_sharing_a_big_stream_cost_what_they_read() {
    let pages = 3000u32;
    let content = "1 0 0 rg 0 0 5 5 re f\n".repeat(100_000);
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    let kids: String = (0..pages).map(|n| format!("{} 0 R ", 10 + n)).collect();
    pdf.obj(
        2,
        &format!("<</Type /Pages /Kids [{kids}] /Count {pages} /MediaBox [0 0 20 20]>>"),
    );
    for n in 0..pages {
        pdf.obj(
            10 + n,
            "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <<>>>>",
        );
    }
    pdf.stream(
        4,
        "/Filter /FlateDecode",
        &encode::flate(content.as_bytes(), 9),
    );
    let bytes = pdf.finish();
    let started = Instant::now();
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &gray_only(), None).unwrap();
    eprintln!(
        "{pages} pages over one 2 MB stream: {:?}",
        started.elapsed()
    );
    assert!(started.elapsed().as_secs() < 60);
    // 3,000 runs of 2 MB twice is far more than the run may read: the content stays as it is, and says so.
    assert_eq!(count(&result.steps), 0);
    assert!(result.notes.contains(&Note::LeftColor));
}

#[test]
fn forms_that_call_one_another_in_a_long_chain_are_settled() {
    let depth = 3000u32;
    let bytes = page_with_content(b"/DeviceRGB cs 1 0 0 sc /Fm0 Do", |pdf| {
        for n in 0..depth {
            let calls = if n + 1 < depth {
                format!("/Resources <</XObject <</Fm0 {} 0 R>>>>", 6 + n)
            } else {
                String::new()
            };
            pdf.stream(
                5 + n,
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] {calls}"),
                if n + 1 < depth {
                    &b"0.5 0.5 0.5 sc /Fm0 Do"[..]
                } else {
                    &b"0.1 0.2 0.3 sc 0 0 5 5 re f"[..]
                },
            );
        }
    });
    let started = Instant::now();
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &gray_only(), None).unwrap();
    eprintln!("{depth} forms in a chain: {:?}", started.elapsed());
    assert_eq!(count(&result.steps), depth as usize + 1);
}

#[test]
fn damaged_copies_of_the_gray_files_do_not_panic() {
    let mut state = 99;
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf/optimize/gray");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for path in files {
        let original = std::fs::read(&path).unwrap();
        for round in 0..8 {
            let mut bytes = original.clone();
            if round % 4 == 3 {
                bytes.truncate(lcg(&mut state) as usize % original.len());
            } else {
                for _ in 0..1 + round {
                    let at = lcg(&mut state) as usize % bytes.len();
                    bytes[at] = lcg(&mut state) as u8;
                }
            }
            let Ok(mut doc) = Document::open(bytes, Box::new(lazy_pdf_fonts::StandardFilters))
            else {
                continue;
            };
            let _ = optimize(&mut doc, &gray_only(), Some(&JpegCodec));
        }
    }
    for case in ["images", "type3", "inherited"] {
        let mut doc = open(golden_bytes(&format!("optimize/corpus/{case}.pdf")));
        optimize(&mut doc, &gray_only(), Some(&JpegCodec)).unwrap();
    }
}

fn corpus() -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "pdf") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf"),
        &mut found,
    );
    found.sort();
    found
}

#[test]
fn every_file_of_the_test_data_goes_gray_and_still_opens() {
    let mut done = 0;
    for path in corpus() {
        let Ok(mut doc) = Document::open(
            std::fs::read(&path).unwrap(),
            Box::new(lazy_pdf_fonts::StandardFilters),
        ) else {
            continue;
        };
        let pages = doc.pages().len();
        let Ok(result) = optimize(&mut doc, &gray_only(), Some(&JpegCodec)) else {
            continue;
        };
        let mut again = open(result.bytes);
        assert_eq!(again.pages().len(), pages, "{}", path.display());
        done += 1;
    }
    assert!(done > 100, "{done}");
}
