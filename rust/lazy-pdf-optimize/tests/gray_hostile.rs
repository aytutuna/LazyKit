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
    assert!(result.notes.contains(&Note::LeftColor));
}

fn loose(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut file = b"%PDF-1.4\n".to_vec();
    for (i, body) in objects.iter().enumerate() {
        file.extend(format!("{} 0 obj\n", i + 1).bytes());
        file.extend(body);
        file.extend(b"\nendobj\n");
    }
    file.extend(b"trailer\n<</Root 1 0 R>>\n");
    file
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut v = format!("<<{entries} /Length {}>>\nstream\n", data.len()).into_bytes();
    v.extend(data);
    v.extend(b"\nendstream");
    v
}

fn page_of(contents: &str, streams: Vec<Vec<u8>>) -> Vec<u8> {
    let mut objects = vec![
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>".to_vec(),
        format!("<</Type /Page /Parent 2 0 R /Contents {contents} /Resources <<>>>>").into_bytes(),
    ];
    objects.extend(streams);
    loose(&objects)
}

fn contents_of(bytes: Vec<u8>) -> Vec<u8> {
    let mut doc = open(bytes);
    let pages = doc.pages();
    pages[0].contents(&mut doc)
}

// A page that lists one 1 MB stream 600 times used to be joined into 600 MB, and about 6,000 times into the whole address space.
#[test]
fn a_contents_array_that_repeats_a_stream_is_not_joined_at_its_full_length() {
    let content = b"0 0 m\n".repeat(1_000_000 / 6);
    let packed = encode::flate(&content, 9);
    let refs = "4 0 R ".repeat(600);
    let bytes = page_of(
        &format!("[{refs}]"),
        vec![stream("/Filter /FlateDecode", &packed)],
    );
    let started = Instant::now();
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &gray_only(), None).unwrap();
    eprintln!("600 repeats of 1 MB: {:?}", started.elapsed());
    assert_eq!(count(&result.steps), 0);
    assert!(result.notes.contains(&Note::LeftColor));
}

// The first stream of a page must not be converted when the second cannot be read.
#[test]
fn a_page_with_a_stream_that_is_too_long_is_left_whole() {
    let mut big = b"1 0 0 sc 0 0 5 5 re f\n".to_vec();
    big.extend(b"q Q ".repeat(1_100_000));
    let bytes = page_of(
        "[4 0 R 5 0 R]",
        vec![stream("", b"/DeviceRGB cs"), stream("", &big)],
    );
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &gray_only(), None).unwrap();
    assert_eq!(count(&result.steps), 0);
    assert!(result.notes.contains(&Note::LeftColor));
    assert!(contents_of(result.bytes).starts_with(b"/DeviceRGB cs\n1 0 0 sc"));
}

#[test]
fn a_page_with_a_stream_that_does_not_decode_is_left_whole() {
    let bytes = page_of(
        "[4 0 R 5 0 R]",
        vec![
            stream("", b"/DeviceRGB cs"),
            stream("/Filter /FlateDecode", b"not deflate data"),
        ],
    );
    let mut doc = open(bytes);
    let result = optimize(&mut doc, &gray_only(), None).unwrap();
    assert_eq!(count(&result.steps), 0);
    assert!(result.notes.contains(&Note::LeftColor));
    assert!(contents_of(result.bytes).starts_with(b"/DeviceRGB cs"));
}

#[test]
fn pages_sharing_a_list_of_streams_join_it_once() {
    let pages = 2000;
    let kids: String = (0..pages).map(|n| format!("{} 0 R ", 10 + n)).collect();
    let mut objects = vec![
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        format!("<</Type /Pages /Kids [{kids}] /Count {pages} /MediaBox [0 0 20 20]>>")
            .into_bytes(),
    ];
    let filler = "1 0 0 rg 0 0 5 5 re f\n".repeat(50_000);
    objects.push(stream("", filler.as_bytes()));
    objects.push(stream("", filler.as_bytes()));
    while objects.len() < 9 {
        objects.push(b"null".to_vec());
    }
    for _ in 0..pages {
        objects.push(
            b"<</Type /Page /Parent 2 0 R /Contents [3 0 R 4 0 R] /Resources <<>>>>".to_vec(),
        );
    }
    let started = Instant::now();
    let mut doc = open(loose(&objects));
    optimize(&mut doc, &gray_only(), None).unwrap();
    eprintln!("{pages} pages over the list [A B]: {:?}", started.elapsed());
    assert!(started.elapsed().as_secs() < 60);
}

/// A codec that counts what it is asked to read.
struct Counting(std::cell::Cell<usize>);

impl lazy_pdf_optimize::ImageCodec for Counting {
    fn decode(&self, _: &[u8], _: &str, _: usize) -> Option<lazy_pdf_optimize::Rgba> {
        self.0.set(self.0.get() + 1);
        None
    }

    fn encode_jpeg(&self, _: &lazy_pdf_optimize::Rgba, _: u8) -> Option<Vec<u8>> {
        None
    }
}

/// A JPEG that says it is 65,535 by 65,535 pixels, in a picture whose dictionary says 3,000 by 3,000.
fn liar() -> Vec<u8> {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 17, 8, 0xFF, 0xFF, 0xFF, 0xFF, 3];
    jpeg.extend([1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    jpeg.extend([0xFF, 0xD9]);
    jpeg
}

fn liar_file() -> Vec<u8> {
    let mut objects = vec![
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</XObject <</Im0 5 0 R>>>>>>"
            .to_vec(),
        stream("", b"q 72 0 0 72 0 0 cm /Im0 Do Q"),
    ];
    objects.push(stream(
        "/Type /XObject /Subtype /Image /Width 3000 /Height 3000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
        &liar(),
    ));
    loose(&objects)
}

#[test]
fn a_picture_is_charged_by_the_size_its_data_declares() {
    let codec = Counting(std::cell::Cell::new(0));
    let mut doc = open(liar_file());
    let result = optimize(&mut doc, &gray_only(), Some(&codec)).unwrap();
    assert_eq!(codec.0.get(), 0);
    assert_eq!(count(&result.steps), 0);

    let shrink = Options {
        image_dpi: 100,
        image_dpi_above: 150,
        ..Options::default()
    };
    let mut doc = open(liar_file());
    optimize(&mut doc, &shrink, Some(&codec)).unwrap();
    assert_eq!(codec.0.get(), 0);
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
