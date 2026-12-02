// Cases of the sanitizer that need a file of their own: what has to be gone from the bytes, whatever the file looks like.

mod common;

use common::open;
use common::pdf::TestPdf;
use lazy_pdf_optimize::sanitize::{self, Options};

fn file(catalog: &str, page: &str, more: impl FnOnce(&mut TestPdf)) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, &format!("<</Type /Catalog /Pages 2 0 R {catalog}>>"));
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(
        3,
        &format!("<</Type /Page /Parent 2 0 R /Contents 4 0 R {page}>>"),
    );
    pdf.stream(4, "", b"q Q");
    more(&mut pdf);
    pdf.finish()
}

fn clean(bytes: Vec<u8>) -> Vec<u8> {
    let mut doc = open(bytes);
    sanitize::sanitize(&mut doc, &Options::default())
        .unwrap()
        .bytes
}

fn has(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

fn utf16(text: &str) -> String {
    let mut hex = String::from("FEFF");
    for unit in text.encode_utf16() {
        hex.push_str(&format!("{unit:04X}"));
    }
    hex
}

#[test]
fn a_file_name_with_wide_characters_is_cut_to_its_last_part() {
    let wide = utf16("資料/報告.pdf");
    let narrow = "(\u{e9}\u{e9}/\u{e9}.pdf)";
    let bytes = file("", "/Annots [5 0 R 6 0 R]", |pdf| {
        pdf.obj(
            5,
            &format!(
                "<</Type /Annot /Subtype /Link /Rect [0 0 9 9] /A <</S /Launch /F <{wide}>>>>>>"
            ),
        );
        pdf.obj(6, &format!("<</Type /Annot /Subtype /Link /Rect [0 0 9 9] /A <</S /GoToR /F <</Type /Filespec /F {narrow} /UF <{wide}>>> /D [0 /Fit]>>>>"));
    });
    let mut doc = open(bytes.clone());
    assert!(sanitize::scan(&mut doc).is_ok());
    let out = clean(bytes);
    let dir = utf16("資料/").replace("FEFF", "");
    assert!(!has(&out, &dir));
    assert!(!has(&out, "/MARKER"));
}

#[test]
fn a_script_behind_a_kept_direct_action_goes() {
    let bytes = file("/OpenAction 20 0 R", "", |pdf| {
        pdf.obj(
            20,
            "<</S /GoTo /D [3 0 R /Fit] /Next <</S /Named /N /NextPage /Next 22 0 R>>>>",
        );
        pdf.obj(22, "<</S /JavaScript /JS (MARKERDIRECTJS) /Next <</S /GoTo /D [3 0 R /Fit] /Next 23 0 R>>>>");
        pdf.obj(23, "<</S /JavaScript /JS (MARKERLASTJS)>>");
    });
    let out = clean(bytes);
    assert!(!has(&out, "MARKER"));
    // The actions that were not scripts stay, in their order.
    assert!(has(&out, "/NextPage"));
}

#[test]
fn a_script_in_an_array_of_actions_kept_as_an_object_goes() {
    let bytes = file("/OpenAction 20 0 R", "", |pdf| {
        pdf.obj(20, "<</S /GoTo /D [3 0 R /Fit] /Next 21 0 R>>");
        pdf.obj(
            21,
            "[22 0 R <</S /Named /N /PrevPage /Next 23 0 R>> 24 0 R]",
        );
        pdf.obj(22, "<</S /GoTo /D [3 0 R /Fit] /Next 23 0 R>>");
        pdf.obj(23, "<</S /JavaScript /JS (MARKERARRAYJS)>>");
        pdf.obj(
            24,
            "<</S /JavaScript /JS (MARKERSECONDJS) /Next <</S /Named /N /LastPage /Next 23 0 R>>>>",
        );
    });
    let out = clean(bytes);
    assert!(!has(&out, "MARKER"));
    assert!(has(&out, "/PrevPage"));
    assert!(has(&out, "/LastPage"));
}

#[test]
fn a_field_that_cannot_be_redrawn_loses_its_old_appearance() {
    let bytes = file(
        "/AcroForm <</Fields [20 0 R]>>",
        "/Annots [20 0 R]",
        |pdf| {
            pdf.obj(20, "<</Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (MARKERFIELDVALUE) /Rect [10 10 150 30] /P 3 0 R /AP <</N 21 0 R>> /AS /N>>");
            pdf.stream(
                21,
                "/Type /XObject /Subtype /Form /BBox [0 0 140 20]",
                b"BT 2 5 Td (MARKERAPPEARANCE) Tj ET",
            );
        },
    );
    let out = clean(bytes);
    assert!(!has(&out, "MARKER"));
}

const LAYER: &str = "/OCProperties <</OCGs [5 0 R] /D <</OFF [5 0 R]>>>>";

fn layered(page: &str, more: impl FnOnce(&mut TestPdf)) -> Vec<u8> {
    file(LAYER, page, |pdf| {
        pdf.obj(5, "<</Type /OCG /Name (Hidden)>>");
        more(pdf);
    })
}

#[test]
fn hidden_content_in_forms_nobody_paints_goes_too() {
    let bytes = layered("/Annots [20 0 R] /Resources <<>>", |pdf| {
        pdf.obj(
            20,
            "<</Type /Annot /Subtype /Watermark /Rect [0 0 20 20] /AP <</N 21 0 R /D 22 0 R>>>>",
        );
        pdf.stream(
            21,
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20]",
            b"BT (SHOWN) Tj ET",
        );
        pdf.stream(
            22,
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources <</Properties <</L 5 0 R>>>>",
            b"/OC /L BDC BT (MARKERPRESSED) Tj ET EMC BT (PRESSEDSHOWN) Tj ET",
        );
        pdf.obj(
            23,
            "<</Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [1 0 0 1 0 0] /CharProcs <</a 24 0 R>> /Encoding <</Type /Encoding /Differences [97 /a]>> /FirstChar 97 /LastChar 97 /Widths [10] /Resources <</Properties <</L 5 0 R>>>>>>",
        );
        pdf.stream(24, "", b"10 0 d0 /OC /L BDC 0 0 5 5 re f EMC MARKERGLYPH");
    });
    let out = clean(bytes);
    assert!(!has(&out, "MARKERPRESSED"));
    assert!(has(&out, "PRESSEDSHOWN"));
}

#[test]
fn an_appearance_on_a_hidden_layer_takes_its_annotation_with_it() {
    let bytes = layered("/Annots [20 0 R 25 0 R]", |pdf| {
        pdf.obj(
            20,
            "<</Type /Annot /Subtype /Watermark /Rect [0 0 20 20] /AP <</N 21 0 R>>>>",
        );
        pdf.stream(
            21,
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /OC 5 0 R",
            b"BT (MARKERAPPEARANCE) Tj ET",
        );
        pdf.obj(
            25,
            "<</Type /Annot /Subtype /Watermark /Rect [30 0 50 20] /AP <</N 26 0 R>>>>",
        );
        pdf.stream(
            26,
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20]",
            b"BT (KEPTAPPEARANCE) Tj ET",
        );
    });
    let mut doc = open(bytes);
    let out = sanitize::sanitize(&mut doc, &Options::default())
        .unwrap()
        .bytes;
    assert!(!has(&out, "MARKERAPPEARANCE"));
    assert!(has(&out, "KEPTAPPEARANCE"));
    // The page's own content is what it was.
    assert!(has(&out, "q Q"));
}

#[test]
fn a_stream_that_cannot_be_read_stops_the_clean_up() {
    let bytes = layered("/Annots [20 0 R]", |pdf| {
        pdf.obj(
            20,
            "<</Type /Annot /Subtype /Watermark /Rect [0 0 20 20] /AP <</N 21 0 R>>>>",
        );
        pdf.stream(
            21,
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Filter /FlateDecode /Resources <</Properties <</L 5 0 R>>>>",
            b"this is not deflate data",
        );
    });
    let mut doc = open(bytes);
    // A scan still says how many layers there are; the clean up does not go on without being able to cut them.
    let found = sanitize::scan(&mut doc).unwrap();
    assert!(
        found
            .iter()
            .any(|f| f.item == sanitize::Item::HiddenLayers && f.count == 1)
    );
    assert!(sanitize::sanitize(&mut doc, &Options::default()).is_err());
}
