// What a redaction does to the rest of the file: annotations and fields, metadata, the tag tree, earlier revisions,
// object streams, permissions and the overlay.

mod common;

use common::pdf::TestPdf;
use common::redact::{contains, mark, page_with};
use common::writers::{open, script_font};
use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
use lazy_pdf_edit::redact::{
    RedactError, RedactMark, RedactOptions, apply, apply_marked, read_marks,
};
use lazy_pdf_syntax::{Document, Object, Rect, SaveOptions};

const TEXT: &str = "BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj 0 -30 Td (KEEPWORD) Tj ET";

fn secret_mark() -> RedactMark {
    mark(0, 90.0, 695.0, 300.0, 715.0)
}

fn run(
    bytes: Vec<u8>,
    options: &RedactOptions,
) -> Result<lazy_pdf_edit::redact::Redacted, RedactError> {
    let mut doc = open(bytes);
    apply(&mut doc, &[secret_mark()], options, None)
}

fn with_annots(annots: &str, objects: &[(u32, &str)], catalog: &str) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(1, &format!("<</Type /Catalog /Pages 2 0 R {catalog}>>"));
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        &format!("<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>> /Annots [{annots}]>>"),
    );
    pdf.stream(4, "", TEXT.as_bytes());
    pdf.obj(5, common::redact::HELVETICA);
    for (number, body) in objects {
        pdf.obj(*number, body);
    }
    pdf.finish()
}

#[test]
fn the_annotations_under_a_mark_go_with_their_pop_ups_and_the_others_stay() {
    let bytes = with_annots(
        "6 0 R 7 0 R 8 0 R",
        &[
            (
                6,
                "<</Type /Annot /Subtype /Text /Rect [100 698 120 716] /Contents (SECRETNOTE) /Popup 9 0 R>>",
            ),
            (
                7,
                "<</Type /Annot /Subtype /Link /Rect [100 698 200 716] /A <</S /URI /URI (http://secret.example/path)>>>>",
            ),
            (
                8,
                "<</Type /Annot /Subtype /Text /Rect [400 400 420 420] /Contents (elsewhere note)>>",
            ),
            (
                9,
                "<</Type /Annot /Subtype /Popup /Rect [130 698 230 760] /Parent 6 0 R>>",
            ),
        ],
        "",
    );
    let result = run(bytes, &RedactOptions::default()).unwrap();
    assert!(!contains(&result.bytes, "SECRETNOTE"));
    assert!(!contains(&result.bytes, "secret.example"));
    assert!(contains(&result.bytes, "elsewhere note"));
    assert_eq!(result.report.pages[0].annotations, 2);
}

#[test]
fn a_form_field_under_a_mark_goes_with_its_value_and_an_empty_form_goes_too() {
    let bytes = with_annots(
        "6 0 R",
        &[(
            6,
            "<</Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (SECRETVALUE) /Rect [100 698 250 716]>>",
        )],
        "/AcroForm <</Fields [6 0 R]>>",
    );
    let result = run(bytes, &RedactOptions::default()).unwrap();
    assert!(!contains(&result.bytes, "SECRETVALUE"));
    assert_eq!(result.report.pages[0].fields, 1);
    let mut doc = open(result.bytes);
    let catalog = doc.catalog().unwrap();
    assert!(catalog.as_dict().unwrap().get("AcroForm").is_none());
}

#[test]
fn a_field_with_a_widget_elsewhere_goes_whole() {
    let bytes = with_annots(
        "6 0 R 7 0 R",
        &[
            (
                6,
                "<</Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [100 698 250 716]>>",
            ),
            (
                7,
                "<</Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [100 300 250 316]>>",
            ),
            (
                8,
                "<</FT /Tx /T (name) /V (SECRETVALUE) /Kids [6 0 R 7 0 R]>>",
            ),
        ],
        "/AcroForm <</Fields [8 0 R]>>",
    );
    let result = run(bytes, &RedactOptions::default()).unwrap();
    assert!(!contains(&result.bytes, "SECRETVALUE"));
    let mut doc = open(result.bytes);
    let page = doc.pages()[0].clone();
    assert!(lazy_pdf_annots::annotation::read_page(&mut doc, &page).is_empty());
}

fn with_info(bytes: Vec<u8>, title: &str) -> Vec<u8> {
    let mut doc = open(bytes);
    let mut info = lazy_pdf_syntax::Dict::new();
    info.insert(
        "Title",
        Object::String(lazy_pdf_annots::pdf_text::to_object(title)),
    );
    let reference = doc.add(Object::Dict(info)).unwrap();
    doc.trailer_mut().insert("Info", Object::Ref(reference));
    doc.save_rewrite(&SaveOptions::default()).unwrap().bytes
}

#[test]
fn the_removed_words_in_the_document_information_fail_the_call_unless_they_are_to_be_changed() {
    let bytes = with_info(page_with(TEXT), "notes on SECRETWORD plan");
    let mut doc = open(bytes.clone());
    let result = apply(&mut doc, &[secret_mark()], &RedactOptions::default(), None);
    assert!(
        matches!(result, Err(RedactError::Residual(_))),
        "{result:?}"
    );
    assert_eq!(doc.save_incremental().unwrap(), bytes);

    let options = RedactOptions {
        change_metadata: true,
        ..RedactOptions::default()
    };
    let result = run(bytes, &options).unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert!(contains(&result.bytes, "[redacted] plan"));
    assert!(
        result
            .report
            .findings
            .iter()
            .any(|f| f.place.contains("document information") && f.changed)
    );
}

#[test]
fn an_xmp_packet_with_the_words_or_a_thumbnail_is_emptied() {
    let packet = "<?xpacket begin=''?><x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF><rdf:Description><dc:title>SECRETWORD report</dc:title></rdf:Description></rdf:RDF></x:xmpmeta>";
    let thumb = "<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF><rdf:Description><xmp:Thumbnails><xmpGImg:image>QUJD</xmpGImg:image></xmp:Thumbnails></rdf:Description></rdf:RDF></x:xmpmeta>";
    for (text, change) in [(packet, true), (thumb, false)] {
        let mut pdf = TestPdf::new();
        pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /Metadata 6 0 R>>");
        pdf.obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
        );
        pdf.obj(
            3,
            "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
        );
        pdf.stream(4, "", TEXT.as_bytes());
        pdf.obj(5, common::redact::HELVETICA);
        pdf.stream(6, "/Type /Metadata /Subtype /XML", text.as_bytes());
        let options = RedactOptions {
            change_metadata: change,
            ..RedactOptions::default()
        };
        let result = run(pdf.finish(), &options).unwrap();
        assert!(!contains(&result.bytes, "SECRETWORD"));
        assert!(!contains(&result.bytes, "xmpGImg"));
        assert!(!contains(&result.bytes, "QUJD"));
    }
    // Without leave to change it, a packet that holds the words fails the call.
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /Metadata 6 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", TEXT.as_bytes());
    pdf.obj(5, common::redact::HELVETICA);
    pdf.stream(6, "/Type /Metadata /Subtype /XML", packet.as_bytes());
    let result = run(pdf.finish(), &RedactOptions::default());
    assert!(
        matches!(result, Err(RedactError::Residual(_))),
        "{result:?}"
    );
}

#[test]
fn a_bookmark_title_with_the_words_is_changed_on_request() {
    let bytes = with_annots(
        "",
        &[
            (6, "<</Type /Outlines /First 7 0 R /Last 7 0 R /Count 1>>"),
            (
                7,
                "<</Title (Chapter SECRETWORD) /Parent 6 0 R /Dest [3 0 R /Fit]>>",
            ),
        ],
        "/Outlines 6 0 R",
    );
    let options = RedactOptions {
        change_metadata: true,
        ..RedactOptions::default()
    };
    let result = run(bytes, &options).unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert!(contains(&result.bytes, "Chapter [redacted]"));
}

#[test]
fn the_description_of_a_sequence_and_the_tag_tree_do_not_keep_the_words() {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 7 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /StructParents 0 /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(
        4,
        "",
        b"/P <</MCID 0 /ActualText (SECRETWORD)>> BDC BT /F1 12 Tf 100 700 Td (SECRETWORD) Tj ET EMC /P <</MCID 1>> BDC BT /F1 12 Tf 100 650 Td (KEEPWORD) Tj ET EMC",
    );
    pdf.obj(5, common::redact::HELVETICA);
    pdf.obj(
        7,
        "<</Type /StructTreeRoot /K [8 0 R 10 0 R] /ParentTree 9 0 R>>",
    );
    pdf.obj(8, "<</Type /StructElem /S /P /P 7 0 R /Pg 3 0 R /K 0 /ActualText (SECRETWORD) /Alt (about SECRETWORD)>>");
    pdf.obj(9, "<</Nums [0 [8 0 R 10 0 R]]>>");
    pdf.obj(
        10,
        "<</Type /StructElem /S /P /P 7 0 R /Pg 3 0 R /K 1 /Alt (kept description)>>",
    );
    let result = run(pdf.finish(), &RedactOptions::default()).unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert!(contains(&result.bytes, "kept description"));
    assert!(contains(&result.bytes, "KEEPWORD"));
}

#[test]
fn earlier_revisions_and_object_streams_hold_nothing_of_what_was_removed() {
    // The first revision holds the words in a content stream; the update replaces the stream.
    let first = page_with(TEXT);
    let mut doc = open(first);
    let replacement = doc
        .add(Object::Stream(lazy_pdf_syntax::Stream::in_memory(
            lazy_pdf_syntax::Dict::new(),
            b"BT /F1 12 Tf 100 600 Td (LATER) Tj ET".to_vec(),
        )))
        .unwrap();
    let page = doc.pages()[0].clone();
    if let Some(Object::Dict(p)) = doc.get_mut(page.reference.number) {
        p.insert("Contents", Object::Ref(replacement));
    }
    let updated = doc.save_incremental().unwrap();
    assert!(contains(&updated, "SECRETWORD"));
    let result = run(updated, &RedactOptions::default());
    // The newest revision has nothing under the mark; the output still holds nothing of the first.
    let result = result.unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert_eq!(
        result.bytes.windows(5).filter(|w| *w == b"%%EOF").count(),
        1
    );

    // Objects packed into object streams, with the words in an annotation.
    let bytes = with_annots(
        "6 0 R",
        &[(
            6,
            "<</Type /Annot /Subtype /Text /Rect [100 698 120 716] /Contents (SECRETNOTE)>>",
        )],
        "",
    );
    let mut packed = open(bytes);
    let packed = packed
        .save_rewrite(&SaveOptions {
            use_object_streams: true,
            ..SaveOptions::default()
        })
        .unwrap()
        .bytes;
    assert!(!packed.windows(10).any(|w| w == b"SECRETNOTE"));
    let result = run(packed, &RedactOptions::default()).unwrap();
    assert!(!contains(&result.bytes, "SECRETNOTE"));
    assert!(!contains(&result.bytes, "SECRETWORD"));
}

fn locked(permissions: Permissions) -> Vec<u8> {
    let mut doc = open(page_with(TEXT));
    let id: Vec<u8> = (1..=16).collect();
    let security = Standard::create("user", "owner", permissions, Strength::Aes256, &id);
    doc.save_rewrite(&SaveOptions {
        security: Some(std::sync::Arc::new(security)),
        ..SaveOptions::default()
    })
    .unwrap()
    .bytes
}

fn open_locked(bytes: Vec<u8>, password: &str) -> Document {
    Document::open_with(
        bytes,
        Box::new(lazy_pdf_fonts::StandardFilters),
        Some(Box::new(PasswordOpener(Some(password.into())))),
    )
    .unwrap()
}

#[test]
fn a_file_that_binds_the_user_is_refused_and_left_as_it_was() {
    for permissions in [Permissions::PRINT, Permissions::MODIFY | Permissions::COPY] {
        let bytes = locked(permissions);
        let mut doc = open_locked(bytes.clone(), "user");
        let result = apply(&mut doc, &[secret_mark()], &RedactOptions::default(), None);
        assert_eq!(result.err(), Some(RedactError::Permission));
        assert_eq!(doc.save_incremental().unwrap(), bytes);
    }
}

#[test]
fn an_encrypted_file_is_redacted_for_its_owner_and_written_encrypted() {
    let bytes = locked(Permissions::PRINT);
    let mut doc = open_locked(bytes, "owner");
    let result = apply(&mut doc, &[secret_mark()], &RedactOptions::default(), None).unwrap();
    assert!(
        Document::open(
            result.bytes.clone(),
            Box::new(lazy_pdf_fonts::StandardFilters)
        )
        .is_err()
    );
    let mut again = open_locked(result.bytes.clone(), "owner");
    assert_eq!(again.pages().len(), 1);
    let page = again.pages()[0].clone();
    let content = String::from_utf8_lossy(&page.contents(&mut again)).to_string();
    assert!(content.contains("KEEPWORD"));
    assert!(!content.contains("SECRETWORD"));
    assert!(!contains_encrypted(&result.bytes, "SECRETWORD"));
}

fn contains_encrypted(bytes: &[u8], needle: &str) -> bool {
    let mut doc = open_locked(bytes.to_vec(), "owner");
    doc.object_numbers().into_iter().any(|n| {
        let Some(o) = doc.get(n) else { return false };
        match &*o {
            Object::Stream(s) => doc
                .stream_data(s)
                .is_ok_and(|d| d.windows(needle.len()).any(|w| w == needle.as_bytes())),
            _ => false,
        }
    })
}

#[test]
fn the_fill_and_the_overlay_text_are_drawn_over_what_was_removed() {
    let source = script_font();
    let mut doc = open(page_with(TEXT));
    let mark = RedactMark::from_rect(
        0,
        Rect::new(90.0, 690.0, 300.0, 720.0),
        Some(vec![1.0, 0.0, 0.0]),
        Some("abc".into()),
    );
    let result = apply(
        &mut doc,
        &[mark],
        &RedactOptions {
            font_family: "Script Sans".into(),
            ..RedactOptions::default()
        },
        Some(&source),
    )
    .unwrap();
    let mut out = open(result.bytes.clone());
    let page = out.pages()[0].clone();
    let content = String::from_utf8_lossy(&page.contents(&mut out)).to_string();
    assert!(content.contains("1 0 0 rg"), "{content}");
    assert!(content.contains("90 690 m"));
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert!(contains(&result.bytes, "KEEPWORD"));
}

#[test]
fn the_documents_own_redact_marks_are_read_and_applied() {
    let mut doc = open(page_with(TEXT));
    let page = doc.pages()[0].clone();
    lazy_pdf_annots::writer::add_redact(
        &mut doc,
        &page,
        &[[90.0, 715.0, 300.0, 715.0, 90.0, 695.0, 300.0, 695.0]],
        None,
        None,
        None,
    )
    .unwrap();
    let bytes = doc.save_incremental().unwrap();
    let mut doc = open(bytes);
    let marks = read_marks(&mut doc);
    assert_eq!(marks.len(), 1);
    let result = apply_marked(&mut doc, &RedactOptions::default(), None).unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert!(contains(&result.bytes, "KEEPWORD"));
    let mut out = open(result.bytes);
    assert!(read_marks(&mut out).is_empty());
}

#[test]
fn page_labels_and_link_names_with_the_words_follow_the_metadata_rule() {
    let bytes = with_annots(
        "",
        &[(6, "<</Nums [0 <</S /D /P (SECRETWORD-)>>]>>")],
        "/PageLabels 6 0 R /Names <</Dests <</Names [(SECRETWORD) [3 0 R /Fit]]>>>>",
    );
    let result = run(bytes.clone(), &RedactOptions::default());
    assert!(
        matches!(result, Err(RedactError::Residual(_))),
        "{result:?}"
    );
    let options = RedactOptions {
        change_metadata: true,
        ..RedactOptions::default()
    };
    let result = run(bytes, &options).unwrap();
    assert!(!contains(&result.bytes, "SECRETWORD"));
    assert!(contains(&result.bytes, "[redacted]-"));
}

#[test]
fn text_in_a_type_3_font_under_a_mark_is_refused() {
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    );
    pdf.stream(4, "", b"BT /F1 12 Tf 100 700 Td (a) Tj ET");
    pdf.obj(
        5,
        "<</Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs <</sq 6 0 R>> /Encoding <</Type /Encoding /Differences [97 /sq]>> /FirstChar 97 /LastChar 97 /Widths [1000]>>",
    );
    pdf.stream(6, "", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f");
    let result = run(pdf.finish(), &RedactOptions::default());
    assert!(
        matches!(result, Err(RedactError::NotUnderstood { page: 0, .. })),
        "{result:?}"
    );
}
