#![allow(dead_code)]

use std::path::PathBuf;

/// The bytes of a file in testdata/pdf, after checking its hash against that directory's SHA256SUMS.
pub fn golden_bytes(path: &str) -> Vec<u8> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/pdf");
    let bytes = std::fs::read(dir.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    let sums = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    let line = sums
        .lines()
        .find(|l| l.ends_with(&format!("*{path}")))
        .unwrap_or_else(|| panic!("{path} is not in SHA256SUMS"));
    let want = line.split_whitespace().next().unwrap();
    let got: String = lazy_pdf_sign::alg::Hash::Sha256
        .digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(got, want, "{path} is not what SHA256SUMS lists");
    bytes
}
