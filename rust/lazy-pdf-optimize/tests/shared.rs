// Resources that something besides the pages names: a form's /DR shares the page's font table, an appearance has no
// /Subtype, a glyph map cannot be read.

mod common;

use common::pdf::TestPdf;
use common::{golden_bytes, open};
use lazy_pdf_optimize::{Options, Step, optimize};
use lazy_pdf_syntax::{Dict, Document, Object};

fn off() -> Options {
    Options {
        object_streams: false,
        recompress_streams: false,
        convert_old_filters: false,
        remove_duplicates: false,
        strip_thumbnails: false,
        strip_piece_info: false,
        prune_resources: false,
        ..Options::default()
    }
}

fn page(
    content: &str,
    resources: &str,
    more: impl FnOnce(&mut TestPdf),
    page_extra: &str,
    catalog_extra: &str,
) -> Vec<u8> {
    let mut pdf = TestPdf::new();
    pdf.obj(
        1,
        &format!("<</Type /Catalog /Pages 2 0 R {catalog_extra}>>"),
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    );
    pdf.obj(
        3,
        &format!(
            "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <<{resources}>> {page_extra}>>"
        ),
    );
    pdf.stream(4, "", content.as_bytes());
    more(&mut pdf);
    pdf.finish()
}

fn carlito() -> Vec<u8> {
    golden_bytes("optimize/corpus/Carlito-Regular.ttf")
}

fn deflate(data: &[u8]) -> Vec<u8> {
    lazy_pdf_filters::encode::flate(data, 6)
}

fn simple_font(pdf: &mut TestPdf) {
    let font = carlito();
    pdf.obj(5, "<</Type /Font /Subtype /TrueType /BaseFont /Carlito /FirstChar 32 /LastChar 126 /FontDescriptor 6 0 R /Encoding /WinAnsiEncoding>>");
    pdf.obj(6, "<</Type /FontDescriptor /FontName /Carlito /Flags 32 /FontBBox [-200 -300 1200 1000] /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 7 0 R>>");
    pdf.stream(
        7,
        &format!("/Filter /FlateDecode /Length1 {}", font.len()),
        &deflate(&font),
    );
}

fn names(doc: &mut Document, resources: &Dict, category: &str) -> String {
    let mut list: Vec<String> = doc
        .dict_of(resources, category)
        .map(|t| t.live_entries().map(|(k, _)| k.text()).collect())
        .unwrap_or_default();
    list.sort();
    list.join(",")
}

fn step(result: &lazy_pdf_optimize::OptimizeResult, which: Step) -> usize {
    result.steps.iter().find(|(s, _)| *s == which).unwrap().1
}

#[test]
fn form_default_resources_sharing_the_page_font_table_keep_every_font() {
    let file = page(
        "BT /F1 12 Tf 10 100 Td (Hi) Tj ET",
        "/Font 8 0 R",
        |pdf| {
            pdf.obj(5, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
            pdf.obj(6, "<</Type /Font /Subtype /Type1 /BaseFont /Courier>>");
            pdf.obj(8, "<</F1 5 0 R /Helv 6 0 R>>");
        },
        "",
        "/AcroForm <</Fields [] /DR <</Font 8 0 R>> /DA (/Helv 0 Tf 0 g)>>",
    );
    let mut doc = open(file);
    let result = optimize(
        &mut doc,
        &Options {
            prune_resources: true,
            ..off()
        },
        None,
    )
    .unwrap();
    let mut after = open(result.bytes);
    let pages = after.pages();
    let resources = pages[0].resources(&mut after).unwrap();
    assert_eq!(names(&mut after, &resources, "Font"), "F1,Helv");
}

#[test]
fn a_truetype_program_listed_in_a_form_default_table_is_not_trimmed() {
    let file = page(
        "BT /F1 18 Tf 10 100 Td (Hello) Tj ET",
        "/Font 8 0 R",
        |pdf| {
            simple_font(pdf);
            pdf.obj(8, "<</F1 5 0 R>>");
        },
        "",
        "/AcroForm <</Fields [] /DR <</Font 8 0 R>> /DA (/F1 0 Tf 0 g)>>",
    );
    let mut doc = open(file);
    let result = optimize(
        &mut doc,
        &Options {
            subset_fonts: true,
            ..off()
        },
        None,
    )
    .unwrap();
    assert_eq!(step(&result, Step::SubsetFonts), 0);
    assert!(!result.notes.is_empty());
}

#[test]
fn an_appearance_with_a_box_and_no_subtype_is_pruned() {
    let file = page(
        "BT /F1 12 Tf 10 100 Td (Hi) Tj ET",
        "/Font <</F1 5 0 R>>",
        |pdf| {
            pdf.obj(5, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
            pdf.obj(
                6,
                "<</Type /Annot /Subtype /Stamp /Rect [0 0 50 20] /AP <</N 7 0 R>>>>",
            );
            pdf.stream(
                7,
                "/BBox [0 0 50 20] /Resources <</Font <</F1 5 0 R /F2 5 0 R>>>>",
                b"BT /F1 9 Tf 2 2 Td (x) Tj ET",
            );
        },
        "/Annots [6 0 R]",
        "",
    );
    let mut doc = open(file);
    let result = optimize(
        &mut doc,
        &Options {
            prune_resources: true,
            ..off()
        },
        None,
    )
    .unwrap();
    let mut after = open(result.bytes);
    let pages = after.pages();
    let page_dict = pages[0].dict(&mut after);
    let annots = after.lookup(&page_dict, "Annots").unwrap().into_shared();
    let Object::Array(items) = &*annots else {
        panic!()
    };
    let annotation = after.resolve(&items[0]).unwrap().into_shared();
    let Object::Dict(annotation) = &*annotation else {
        panic!()
    };
    let ap = after.dict_of(annotation, "AP").unwrap();
    let form = after.resolve(ap.get("N").unwrap()).unwrap().into_shared();
    let Object::Stream(form) = &*form else {
        panic!()
    };
    let resources = after.dict_of(&form.dict, "Resources").unwrap();
    assert_eq!(names(&mut after, &resources, "Font"), "F1");
}

#[test]
fn a_composite_font_with_an_unreadable_glyph_map_is_not_trimmed() {
    let file = page(
        "BT /F1 18 Tf 10 100 Td <002B0048> Tj ET",
        "/Font <</F1 5 0 R>>",
        |pdf| {
            let font = carlito();
            pdf.obj(5, "<</Type /Font /Subtype /Type0 /BaseFont /Carlito /Encoding /Identity-H /DescendantFonts [8 0 R]>>");
            pdf.obj(8, "<</Type /Font /Subtype /CIDFontType2 /BaseFont /Carlito /CIDSystemInfo <</Registry (Adobe) /Ordering (Identity) /Supplement 0>> /FontDescriptor 6 0 R /CIDToGIDMap 9 0 R /DW 600>>");
            pdf.obj(6, "<</Type /FontDescriptor /FontName /Carlito /Flags 32 /FontBBox [-200 -300 1200 1000] /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 7 0 R>>");
            pdf.stream(
                7,
                &format!("/Filter /FlateDecode /Length1 {}", font.len()),
                &deflate(&font),
            );
            pdf.stream(9, "/Filter /FlateDecode", b"this is not deflate data");
        },
        "",
        "",
    );
    let mut doc = open(file);
    let result = optimize(
        &mut doc,
        &Options {
            subset_fonts: true,
            ..off()
        },
        None,
    )
    .unwrap();
    assert_eq!(step(&result, Step::SubsetFonts), 0);
}

// One appearance with no /Resources of its own, shown on two pages: each page runs it in its own fonts.
fn two_pages_one_appearance(shared: bool) -> Vec<u8> {
    let font = carlito();
    let mut pdf = TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
    );
    let second = if shared { 10 } else { 11 };
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Contents 5 0 R /Resources <</Font <</F1 6 0 R>>>> /Annots [<</Type /Annot /Subtype /Stamp /Rect [0 0 100 50] /AP <</N 10 0 R>>>>]>>");
    pdf.obj(4, &format!("<</Type /Page /Parent 2 0 R /Contents 5 0 R /Resources <</Font <</F1 7 0 R>>>> /Annots [<</Type /Annot /Subtype /Stamp /Rect [0 0 100 50] /AP <</N {second} 0 R>>>>]>>"));
    pdf.stream(5, "", b"q Q");
    pdf.obj(6, "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>");
    pdf.obj(7, "<</Type /Font /Subtype /TrueType /BaseFont /Carlito /FirstChar 32 /LastChar 126 /FontDescriptor 8 0 R /Encoding /WinAnsiEncoding>>");
    pdf.obj(8, "<</Type /FontDescriptor /FontName /Carlito /Flags 32 /FontBBox [-200 -300 1200 1000] /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 9 0 R>>");
    pdf.stream(
        9,
        &format!("/Filter /FlateDecode /Length1 {}", font.len()),
        &deflate(&font),
    );
    pdf.stream(
        10,
        "/Type /XObject /Subtype /Form /BBox [0 0 100 50]",
        b"BT /F1 12 Tf 5 5 Td (Hello) Tj ET",
    );
    pdf.stream(
        11,
        "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Matrix [1 0 0 1 0 0]",
        b"BT /F1 12 Tf 5 5 Td (Hello) Tj ET",
    );
    pdf.finish()
}

fn program_size(bytes: Vec<u8>) -> usize {
    let mut doc = open(bytes);
    for number in doc.object_numbers() {
        if let Some(Object::Stream(s)) = doc.get(number).as_deref()
            && s.dict.contains_key("Length1")
        {
            return doc.stream_data(s).unwrap().len();
        }
    }
    panic!("no font program");
}

#[test]
fn an_appearance_shown_on_two_pages_runs_in_each_pages_fonts() {
    let options = Options {
        subset_fonts: true,
        ..off()
    };
    let mut apart = open(two_pages_one_appearance(false));
    let mut together = open(two_pages_one_appearance(true));
    let apart = program_size(optimize(&mut apart, &options, None).unwrap().bytes);
    let together = program_size(optimize(&mut together, &options, None).unwrap().bytes);
    assert_eq!(apart, together);
    // The letters of "Hello" are kept, so the program is more than an empty shell of the font.
    assert!(together > 5_000, "{together}");
}
