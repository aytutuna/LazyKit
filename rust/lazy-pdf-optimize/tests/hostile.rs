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
