#![allow(dead_code)]

pub mod linear;
pub mod pdf;

use std::path::PathBuf;

use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Object, PdfString};
use pdf::TestPdf;

pub fn golden(path: &str) -> String {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/pdf")
        .join(path);
    std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

pub fn golden_bytes(path: &str) -> Vec<u8> {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/pdf")
        .join(path);
    std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

pub fn name(doc: &mut Document, dict: &lazy_pdf_syntax::Dict, key: &str) -> Option<String> {
    doc.name_of(dict, key)
        .map(|n| String::from_utf8_lossy(&n).into_owned())
}

pub fn open(bytes: Vec<u8>) -> Document {
    Document::open(bytes, Box::new(StandardFilters)).unwrap()
}

/// A file with something of every kind in it, each marked, a first version with an old title, and a second that
/// replaced it. Page text is "Visible text".
pub fn dirty() -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /OpenAction 20 0 R /AA <</WC 21 0 R>> /Metadata 24 0 R /AcroForm 25 0 R /AF [23 0 R] \
        /Names <</JavaScript <</Names [(js1) 22 0 R]>> /EmbeddedFiles <</Names [(att.txt) 23 0 R]>> /IDS <</Names []>>>> \
        /PieceInfo <</App <</Data (MARKERPIECE)>>>> /URI <</Base (http://MARKERBASE.example/)>> /SpiderInfo <</X (MARKERSPIDER)>>>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>> /XObject <</Im0 26 0 R>>>> /AA <</O 21 0 R>> /Thumb 37 0 R \
        /Annots [27 0 R 28 0 R 29 0 R 30 0 R 31 0 R 34 0 R]>>");
    pdf.stream(4, "", b"BT /F1 12 Tf 10 150 Td (Visible text) Tj ET");
    pdf.obj(5, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
    pdf.obj(20, "<</S /JavaScript /JS (app.alert\\('MARKERJS1'\\))>>");
    pdf.obj(21, "<</S /JavaScript /JS 32 0 R>>");
    pdf.obj(22, "<</S /JavaScript /JS (MARKERJS3)>>");
    pdf.obj(23, "<</Type /Filespec /F (C:\\\\Users\\\\bob\\\\MARKERPATH.txt) /UF (C:\\\\Users\\\\bob\\\\MARKERPATH.txt) /EF <</F 33 0 R>>>>");
    pdf.stream(
        24,
        "/Type /Metadata /Subtype /XML",
        b"<x:xmpmeta>MARKERXMP</x:xmpmeta>",
    );
    pdf.obj(
        25,
        "<</Fields [34 0 R] /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 5 0 R>>>>>>",
    );
    pdf.stream(26, "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Alt (MARKERALT)", b"abcd");
    pdf.stream(37, "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", b"MARKERTHUMB");
    pdf.obj(
        27,
        "<</Type /Annot /Subtype /Text /Rect [0 0 10 10] /Contents (MARKERNOTE)>>",
    );
    pdf.obj(28, "<</Type /Annot /Subtype /Highlight /Rect [0 0 10 10] /QuadPoints [0 10 10 10 0 0 10 0] /Contents (MARKERHL)>>");
    pdf.obj(29, "<</Type /Annot /Subtype /Link /Rect [0 0 10 10] /A <</S /URI /URI (http://MARKERURL.example/)>>>>");
    pdf.obj(30, "<</Type /Annot /Subtype /Link /Rect [20 0 30 10] /A <</S /Launch /F (MARKERLAUNCH.exe)>>>>");
    pdf.obj(
        31,
        "<</Type /Annot /Subtype /FileAttachment /Rect [40 0 50 10] /FS 23 0 R>>",
    );
    pdf.stream(32, "", b"app.alert('MARKERJS2')");
    pdf.stream(33, "/Type /EmbeddedFile", b"MARKERATTACH");
    pdf.obj(34, "<</Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (MARKERFORM) /Rect [10 100 150 120] /P 3 0 R /AA <</K 35 0 R>>>>");
    pdf.obj(35, "<</S /JavaScript /JS (MARKERJS4)>>");
    pdf.obj(36, "<</Title (MARKEROLDREV) /Author (MARKERAUTHOR)>>");
    let first = pdf.finish_with("/Root 1 0 R /Info 36 0 R");
    let mut doc = open(first);
    let info = doc.get_mut(36).unwrap();
    if let Object::Dict(d) = info {
        d.insert(
            "Title",
            Object::String(PdfString {
                bytes: b"MARKERTITLE".to_vec(),
                hex: false,
            }),
        );
    }
    doc.save_incremental().unwrap()
}

/// The golden's escaping of bytes: backslash, line ends and tab by name, other control and high bytes as \xNN.
pub fn escape(bytes: &[u8]) -> String {
    let mut text = String::new();
    for &b in bytes {
        match b {
            b'\\' => text.push_str("\\\\"),
            b'\n' => text.push_str("\\n"),
            b'\r' => text.push_str("\\r"),
            b'\t' => text.push_str("\\t"),
            0x20..0x7F => text.push(b as char),
            _ => text.push_str(&format!("\\x{b:02x}")),
        }
    }
    text
}

/// A file of `count` pages as the reference's linearizer tests build it: catalog 1 with bookmarks, a page tree 2 whose
/// resources (4) every page inherits unless it has its own, a shared font 3 and form 6, an info 8, pages from 10, then
/// their contents, then on odd pages a font of their own. Each page links to the next.
pub fn linearizer_kit(count: u32) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /Outlines 5 0 R /PageMode /UseOutlines>>",
    );
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 10 + i)).collect();
    pdf.obj(
        2,
        &format!(
            "<</Type /Pages /Kids [{}] /Count {count} /MediaBox [0 0 200 300] /Resources 4 0 R>>",
            kids.join(" ")
        ),
    );
    pdf.obj(3, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
    pdf.obj(4, "<</Font <</F1 3 0 R>> /XObject <</Fm 6 0 R>>>>");
    pdf.obj(5, "<</Type /Outlines /First 7 0 R /Last 7 0 R /Count 1>>");
    pdf.stream(
        6,
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
        b"0 0 5 5 re f",
    );
    pdf.obj(
        7,
        &format!(
            "<</Title (First) /Parent 5 0 R /Dest [{} 0 R /Fit]>>",
            10 + count - 1
        ),
    );
    pdf.obj(8, "<</Title (Linearizer test)>>");
    for i in 0..count {
        let own = if i % 2 == 1 {
            format!(
                " /Resources <</Font <</F1 3 0 R /F2 {} 0 R>> /XObject <</Fm 6 0 R>>>>",
                10 + 2 * count + i
            )
        } else {
            String::new()
        };
        let link = format!(
            " /Annots [<</Type /Annot /Subtype /Link /Rect [0 0 20 20] /Dest [{} 0 R /Fit]>>]",
            10 + (i + 1) % count
        );
        pdf.obj(
            10 + i,
            &format!(
                "<</Type /Page /Parent 2 0 R /Contents {} 0 R{own}{link}>>",
                10 + count + i
            ),
        );
    }
    for i in 0..count {
        pdf.stream(
            10 + count + i,
            "",
            format!(
                "BT /F1 12 Tf 20 100 Td (Page number {}) Tj ET q /Fm Do Q",
                i + 1
            )
            .as_bytes(),
        );
        if i % 2 == 1 {
            pdf.obj(
                10 + 2 * count + i,
                "<</Type /Font /Subtype /Type1 /BaseFont /Courier>>",
            );
        }
    }
    let id: String = (1..=16).map(|b| format!("{b:02X}")).collect();
    pdf.finish_with(&format!("/Root 1 0 R /Info 8 0 R /ID [<{id}> <{id}>]"))
}
