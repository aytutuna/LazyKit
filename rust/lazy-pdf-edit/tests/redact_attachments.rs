// The reference's attachment files (testdata/pdf/redaction, the same bytes as its Tests/Fixtures/golden/redaction): crafted
// so that a reader other than the check sees the marked word. Each ends as found or as not checked, never as clean.

mod common;

use common::golden_bytes;
use common::pdf::TestPdf;
use common::redact::HELVETICA;
use common::writers::open;
use lazy_pdf_edit::redact::{RedactError, RedactOptions, apply};
use sha2::{Digest, Sha256};

fn outcome(attachment: &[u8]) -> Result<Vec<String>, Vec<String>> {
    let mut pdf = TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /Names <</EmbeddedFiles <</Names [(original) 6 0 R]>>>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", b"BT /F1 12 Tf 100 100 Td (ZQXMARKER) Tj ET");
    pdf.obj(5, HELVETICA);
    pdf.obj(6, "<</Type /Filespec /F (original) /EF <</F 7 0 R>>>>");
    pdf.stream(7, "/Type /EmbeddedFile", attachment);
    let mut doc = open(pdf.finish());
    let mark = common::redact::mark(0, 90.0, 95.0, 300.0, 115.0);
    match apply(&mut doc, &[mark], &RedactOptions::default(), None) {
        Ok(done) => Ok(done.unchecked),
        Err(RedactError::Residual(found)) => Err(found),
        Err(other) => panic!("{other:?}"),
    }
}

fn case(name: &str) -> Vec<u8> {
    golden_bytes(&format!("redaction/{name}"))
}

#[test]
fn the_files_are_the_ones_that_were_copied() {
    let sums = common::golden("SHA256SUMS");
    let mut seen = 0;
    for line in sums.lines().filter(|l| l.contains(" *redaction/")) {
        let (sum, name) = line.split_once(" *").unwrap();
        let hex: String = Sha256::digest(golden_bytes(name))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex, sum, "{name}");
        seen += 1;
    }
    assert_eq!(seen, 24);
}

#[test]
fn a_container_that_is_read_whole_shows_the_word() {
    for name in [
        "z0-proper.zip",
        "z6-data-descriptor.zip",
        "g0-proper.gz",
        "g4-empty-member-then-secret.gz",
        "g5-empty-blocks-then-secret.gz",
        "i1-incremental.pdf",
    ] {
        let found = outcome(&case(name)).unwrap_err();
        assert_eq!(found.len(), 1, "{name}: {found:?}");
        assert!(found[0].contains("an attached file"), "{name}: {found:?}");
    }
}

#[test]
fn a_container_that_is_not_accounted_for_byte_for_byte_is_not_checked() {
    for name in [
        "z1-unlisted-local.zip",
        "z2-decoy-directory.zip",
        "z3-zero-count-offset-past-end.zip",
        "z3b-zero-count-offset-at-end.zip",
        "z3c-zero-count-offset-zero.zip",
        "z4-size-zero.zip",
        "z4b-size-short.zip",
        "z5-disk-count-differs.zip",
        "z7-slack-after-stream.zip",
        "p1-jpeg-zip.zip",
        "p2-text-zip.zip",
        "g2-bad-header-crc.gz",
        "g3-reserved-flag.gz",
        "g6-trailing-garbage-1f.gz",
        "g7-plain-then-1f8b-garbage.gz",
        "c1-secret.cab",
        "c2-secret.zlib",
    ] {
        let unchecked =
            outcome(&case(name)).unwrap_or_else(|found| panic!("{name}: found {found:?}"));
        assert_eq!(unchecked.len(), 1, "{name}: {unchecked:?}");
        assert!(
            unchecked[0].contains("an attached file"),
            "{name}: {unchecked:?}"
        );
    }
}

#[test]
fn zero_padding_after_the_last_gzip_member_is_not_a_member() {
    assert_eq!(outcome(&case("g1-trailing-zeros.gz")), Ok(Vec::new()));
}

#[test]
fn short_compressed_data_is_not_checked_whatever_its_size() {
    // 8 bytes of a zlib stream: nothing like the 512 bytes an entropy test would want.
    let unchecked = outcome(&[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]).unwrap();
    assert_eq!(unchecked.len(), 1);
}

#[test]
fn text_is_searched_and_found_or_clean() {
    assert!(outcome(b"notes about ZQXMARKER").is_err());
    assert_eq!(outcome(b"notes about nothing"), Ok(Vec::new()));
}

#[test]
fn an_entry_that_does_not_match_its_checksum_is_not_checked() {
    let mut packed = case("z0-proper.zip");
    // The CRC-32 of the entry sits in both headers; spoil the one of the directory.
    let directory = packed.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    packed[directory + 16] ^= 0xFF;
    assert_eq!(outcome(&packed).unwrap().len(), 1);
}

#[test]
fn many_end_of_file_markers_are_counted_in_linear_time() {
    // Each marker starts a revision to read; past eight the rest is not checked, and finding them must not cost more.
    let mut data = b"%PDF-1.7\n".to_vec();
    for _ in 0..400_000 {
        data.extend_from_slice(b"%%EOF\n");
    }
    let started = std::time::Instant::now();
    assert_eq!(outcome(&data).unwrap().len(), 1);
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}
