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

// Two pages whose resources use the same names for different things: page 1 draws on a hidden layer by /oc1 and /Im0,
// page 2 draws what its /oc1 and /Im0 are, which is visible. `page1` and `page2` add to the resources of each.
fn two_pages(page1: &str, page2: &str, content2: &str, more: impl FnOnce(&mut TestPdf)) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, &format!("<</Type /Catalog /Pages 2 0 R {LAYER}>>"));
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(
        3,
        &format!("<</Type /Page /Parent 2 0 R /Contents 10 0 R /Resources <</Properties <</oc1 5 0 R>> /XObject <</Im0 12 0 R {page1}>>>>>>"),
    );
    pdf.obj(
        4,
        &format!("<</Type /Page /Parent 2 0 R /Contents 11 0 R /Resources <</Properties <</oc1 6 0 R>> /XObject <</Im0 13 0 R {page2}>>>>>>"),
    );
    pdf.obj(5, "<</Type /OCG /Name (Hidden)>>");
    pdf.obj(6, "<</Type /OCG /Name (Shown)>>");
    pdf.stream(
        10,
        "",
        b"/OC /oc1 BDC BT (MARKERPAGEONE) Tj ET EMC q 10 0 0 10 0 0 cm /Im0 Do Q",
    );
    pdf.stream(11, "", content2.as_bytes());
    pdf.stream(12, "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /OC 5 0 R", b"H");
    pdf.stream(13, "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"V");
    more(&mut pdf);
    pdf.finish()
}

const FORM: &str = "/Type /XObject /Subtype /Form /BBox [0 0 50 50]";

#[test]
fn a_form_without_resources_follows_the_page_that_draws_it() {
    // Only page 2 draws the form, where /oc1 and /Im0 are visible.
    let bytes = two_pages("", "/Fm0 14 0 R", "q /Fm0 Do Q", |pdf| {
        pdf.stream(
            14,
            FORM,
            b"/OC /oc1 BDC BT (FORMSHOWN) Tj ET EMC q 5 0 0 5 0 0 cm /Im0 Do Q",
        );
    });
    let out = clean(bytes);
    assert!(!has(&out, "MARKERPAGEONE"));
    assert!(has(&out, "FORMSHOWN"));
    assert!(has(&out, "5 0 0 5 0 0 cm /Im0 Do"));
    assert!(has(
        &out,
        "
stream
V
"
    ));
}

#[test]
fn a_form_without_resources_drawn_where_the_layer_is_hidden_is_cut() {
    // Only page 1 draws the form, where /oc1 and /Im0 are the hidden ones.
    let bytes = two_pages("/Fm0 14 0 R", "", "BT (PAGETWOSHOWN) Tj ET", |pdf| {
        pdf.stream(
            14,
            FORM,
            b"/OC /oc1 BDC BT (MARKERFORM) Tj ET EMC BT (FORMKEPT) Tj ET",
        );
        pdf.stream(10, "", b"q /Fm0 Do Q");
    });
    let out = clean(bytes);
    assert!(!has(&out, "MARKERFORM"));
    assert!(has(&out, "FORMKEPT"));
    assert!(has(&out, "PAGETWOSHOWN"));
}

#[test]
fn a_form_without_resources_drawn_where_a_name_means_both_stops_the_clean_up() {
    let bytes = two_pages("/Fm0 14 0 R", "/Fm0 14 0 R", "q /Fm0 Do Q", |pdf| {
        pdf.stream(14, FORM, b"/OC /oc1 BDC BT (SHAREDFORM) Tj ET EMC");
    });
    let mut doc = open(bytes);
    assert!(sanitize::sanitize(&mut doc, &Options::default()).is_err());
}

#[test]
fn a_picture_drawn_by_a_form_without_resources_is_judged_by_its_caller() {
    let bytes = two_pages("/Fm0 14 0 R", "/Fm1 15 0 R", "q /Fm1 Do Q", |pdf| {
        pdf.stream(10, "", b"q /Fm0 Do Q");
        pdf.stream(14, FORM, b"q 5 0 0 5 0 0 cm /Im0 Do Q BT (FORMONE) Tj ET");
        pdf.stream(15, FORM, b"q 5 0 0 5 0 0 cm /Im0 Do Q BT (FORMTWO) Tj ET");
    });
    let out = clean(bytes);
    // The picture is hidden for the form page 1 draws, visible for page 2's.
    let one = String::from_utf8_lossy(&out);
    assert!(one.contains("FORMONE") && one.contains("FORMTWO"));
    assert_eq!(one.matches("/Im0 Do").count(), 1, "{one}");
}

#[test]
fn a_glyph_that_draws_a_picture_by_name_follows_the_pages_that_use_the_font() {
    let font = "<</Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [1 0 0 1 0 0] /CharProcs <</a 21 0 R>> /Encoding <</Type /Encoding /Differences [97 /a]>> /FirstChar 97 /LastChar 97 /Widths [10]>>";
    let procedure: &[u8] = b"10 0 d0 q 5 0 0 5 0 0 cm /Im0 Do Q MARKERGLYPH";
    // The font is only on page 2, where /Im0 is visible.
    let bytes = two_pages("", "", "BT /F1 12 Tf (a) Tj ET", |pdf| {
        pdf.obj(15, font);
        pdf.stream(21, "", procedure);
    });
    let bytes = String::from_utf8_lossy(&bytes).replace(
        "/XObject <</Im0 13 0 R >>",
        "/XObject <</Im0 13 0 R >> /Font <</F1 15 0 R>>",
    );
    let out = clean(bytes.chars().map(|c| c as u8).collect());
    assert!(has(&out, "5 0 0 5 0 0 cm /Im0 Do"));
    // On page 1 as well the same procedure would run where /Im0 is hidden: the two disagree.
    let both = String::from_utf8_lossy(&two_pages("", "", "BT /F1 12 Tf (a) Tj ET", |pdf| {
        pdf.obj(15, font);
        pdf.stream(21, "", procedure);
    }))
    .replace(
        "/XObject <</Im0 13 0 R >>",
        "/XObject <</Im0 13 0 R >> /Font <</F1 15 0 R>>",
    )
    .replace(
        "/XObject <</Im0 12 0 R >>",
        "/XObject <</Im0 12 0 R >> /Font <</F1 15 0 R>>",
    );
    let mut doc = open(both.chars().map(|c| c as u8).collect());
    assert!(sanitize::sanitize(&mut doc, &Options::default()).is_err());
}

#[test]
fn a_script_deep_in_a_chain_of_direct_actions_goes() {
    let mut chain = String::from("<</S /JavaScript /JS (MARKERDEEPJS)>>");
    for _ in 0..70 {
        chain = format!("<</S /Named /N /NextPage /Next {chain}>>");
    }
    let bytes = file(&format!("/OpenAction {chain}"), "", |_| {});
    let out = clean(bytes);
    assert!(!has(&out, "MARKER"));
    // Past what the rebuild follows, the rest of a chain is dropped and not kept.
    let mut chain = String::from("<</S /JavaScript /JS (MARKERFARJS)>>");
    for _ in 0..200 {
        chain = format!("<</S /Named /N /NextPage /Next {chain}>>");
    }
    let out = clean(file(&format!("/OpenAction {chain}"), "", |_| {}));
    assert!(!has(&out, "MARKER"));
}

#[test]
fn a_button_keeps_its_shown_appearance_when_only_its_pressed_one_is_hidden() {
    let bytes = layered("/Annots [20 0 R]", |pdf| {
        pdf.obj(20, "<</Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /Rect [0 0 40 20] /P 3 0 R /AP <</N 21 0 R /D 22 0 R>>>>");
        pdf.stream(
            21,
            "/Type /XObject /Subtype /Form /BBox [0 0 40 20]",
            b"BT (BUTTONSHOWN) Tj ET",
        );
        pdf.stream(
            22,
            "/Type /XObject /Subtype /Form /BBox [0 0 40 20] /OC 5 0 R",
            b"BT (MARKERPRESSEDLOOK) Tj ET",
        );
    });
    let out = clean(bytes);
    assert!(has(&out, "BUTTONSHOWN"));
    assert!(!has(&out, "MARKERPRESSEDLOOK"));
    assert!(has(&out, "/Widget"));
}

#[test]
fn a_page_with_a_content_stream_that_cannot_be_read_stops_the_clean_up() {
    let bytes = layered("", |pdf| {
        pdf.stream(30, "/Filter /FlateDecode", b"this is not deflate data");
    });
    let text =
        String::from_utf8_lossy(&bytes).replace("/Contents 4 0 R", "/Contents [4 0 R 30 0 R]");
    let mut doc = open(text.chars().map(|c| c as u8).collect());
    assert!(sanitize::sanitize(&mut doc, &Options::default()).is_err());
}

#[test]
fn a_scan_counts_invisible_text_even_when_a_form_cannot_be_read() {
    let bytes = file(
        "",
        "/Resources <</Font <</F1 5 0 R>> /XObject <</Fm0 9 0 R>>>>",
        |pdf| {
            pdf.obj(5, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
            pdf.stream(
                9,
                "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Filter /FlateDecode",
                b"this is not deflate data",
            );
        },
    );
    let text = String::from_utf8_lossy(&bytes).replace(
        "q Q",
        "BT 3 Tr /F1 12 Tf 10 100 Td (MARKEROCR) Tj ET q /Fm0 Do Q",
    );
    let mut doc = open(text.chars().map(|c| c as u8).collect());
    let found = sanitize::scan(&mut doc).unwrap();
    assert!(
        found
            .iter()
            .any(|f| f.item == sanitize::Item::InvisibleText && f.count == 1)
    );
    let options = Options {
        invisible_text: true,
        ..Options::default()
    };
    assert!(sanitize::sanitize(&mut doc, &options).is_err());
}

#[test]
fn the_two_refusals_say_what_is_wrong_in_plain_words() {
    // A form drawn where a name means both.
    let bytes = two_pages("/Fm0 14 0 R", "/Fm0 14 0 R", "q /Fm0 Do Q", |pdf| {
        pdf.stream(14, FORM, b"/OC /oc1 BDC BT (SHAREDFORM) Tj ET EMC");
    });
    let mut doc = open(bytes);
    let error = sanitize::sanitize(&mut doc, &Options::default()).unwrap_err();
    assert!(
        error
            .detail
            .contains("the same name means a hidden layer and where it does not")
    );
    assert!(!error.detail.contains("  "));
    // A form nobody uses that names a hidden layer.
    let bytes = two_pages("", "", "BT (x) Tj ET", |pdf| {
        pdf.stream(14, FORM, b"/OC /oc1 BDC BT (LOST) Tj ET EMC");
        pdf.obj(15, "<</Data 14 0 R>>");
    });
    let text = String::from_utf8_lossy(&bytes).replace(
        "/Type /Catalog",
        "/PieceInfo <</App 15 0 R>> /Type /Catalog",
    );
    let mut doc = open(text.chars().map(|c| c as u8).collect());
    let error = sanitize::sanitize(&mut doc, &Options::default()).unwrap_err();
    assert!(
        error
            .detail
            .contains("no page, form or font is known to use")
    );
    assert!(!error.detail.contains("  "));
}

fn run_with(bytes: Vec<u8>, options: &Options) -> Vec<u8> {
    let mut doc = open(bytes);
    sanitize::sanitize(&mut doc, options).unwrap().bytes
}

fn contents(bytes: Vec<u8>) -> String {
    let mut doc = open(bytes);
    let pages = doc.pages();
    String::from_utf8_lossy(&pages[0].contents(&mut doc)).into_owned()
}

#[test]
fn the_new_options_are_off_unless_asked_for() {
    let o = Options::default();
    assert!(
        !(o.hidden_text
            || o.outline_titles
            || o.alt_text
            || o.form_hints
            || o.page_labels
            || o.layer_names)
    );
}

#[test]
fn hidden_text_goes_and_what_follows_it_keeps_its_place() {
    let bytes = file("", "/Resources <</Font <</F1 5 0 R>>>>", |pdf| {
        pdf.obj(5, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
        pdf.stream(
            4,
            "",
            b"BT /F1 12 Tf 10 100 Td 1 g (MARKERWHITE) Tj 0 g (AFTER) Tj ET",
        );
    });
    let kept = run_with(bytes.clone(), &Options::default());
    assert!(contents(kept).contains("MARKERWHITE"));
    let gone = run_with(
        bytes,
        &Options {
            hidden_text: true,
            ..Options::default()
        },
    );
    let text = contents(gone);
    assert!(!text.contains("MARKERWHITE"));
    assert!(text.contains("(AFTER) Tj"));
    assert!(text.contains("] TJ"));
}

#[test]
fn page_labels_and_bookmark_titles_go_but_the_outline_stays() {
    let bytes = file(
        "/PageLabels <</Nums [0 <</S /r>>]>> /Outlines 5 0 R",
        "",
        |pdf| {
            pdf.obj(5, "<</Type /Outlines /First 6 0 R /Last 6 0 R /Count 1>>");
            pdf.obj(
                6,
                "<</Title (MARKERTITLE) /Parent 5 0 R /Dest [3 0 R /Fit]>>",
            );
        },
    );
    let out = run_with(
        bytes,
        &Options {
            outline_titles: true,
            page_labels: true,
            ..Options::default()
        },
    );
    assert!(!has(&out, "MARKERTITLE"));
    assert!(!has(&out, "PageLabels"));
    assert!(has(&out, "/Title ()"));
    assert!(has(&out, "/Outlines"));
}

#[test]
fn a_run_of_text_past_the_glyph_cap_is_not_judged() {
    let content = format!(
        "BT /F1 1 Tf 1 g 10 100 Td ({}) Tj 0 g (MARKERLATE) Tj ET",
        "a".repeat(100_001)
    );
    let bytes = file("", "/Resources <</Font <</F1 5 0 R>>>>", |pdf| {
        pdf.obj(5, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
        pdf.stream(4, "", content.as_bytes());
    });
    let out = run_with(
        bytes,
        &Options {
            hidden_text: true,
            ..Options::default()
        },
    );
    assert!(contents(out).contains("MARKERLATE"));
}
