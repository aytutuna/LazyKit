// Damaged forms: the standard form with bytes changed, and forms whose fields point at themselves. Reading, filling and
// flattening them must end with a result, not a panic or a hang.

mod common;

use lazy_pdf_forms::{Form, detect};
use lazy_pdf_syntax::Document;

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn run(bytes: Vec<u8>) {
    let Ok(mut doc) = Document::open(bytes, Box::new(lazy_pdf_fonts::StandardFilters)) else {
        return;
    };
    let mut form = Form::read(&mut doc);
    let values: Vec<(String, Option<String>)> = form
        .fields
        .iter()
        .map(|f| (f.name.clone(), Some("Yes 12 abc".to_string())))
        .collect();
    let _ = form.set_values(&mut doc, &values);
    let _ = form.reset(&mut doc, None);
    let _ = form.export_csv();
    let _ = detect::detect(&mut doc);
    let _ = form.flatten(&mut doc, None);
}

#[test]
fn a_form_with_bytes_changed_is_read_and_filled_without_a_panic() {
    let original = common::fixtures::standard("");
    let mut random = Xorshift(0x9E37_79B9_7F4A_7C15);
    for _ in 0..400 {
        let mut bytes = original.clone();
        for _ in 0..1 + random.next() % 6 {
            let at = (random.next() as usize) % bytes.len();
            bytes[at] = random.next() as u8;
        }
        run(bytes);
    }
}

#[test]
fn fields_that_name_each_other_as_parent_and_kid_end() {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [20 0 R 21 0 R] /DA (/Helv 0 Tf 0 g)>>>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        "<</Type /Page /Parent 2 0 R /Annots [20 0 R 21 0 R 22 0 R]>>",
    );
    pdf.obj(
        20,
        "<</FT /Tx /T (a) /Parent 21 0 R /Kids [21 0 R 22 0 R]>>",
    );
    pdf.obj(21, "<</FT /Tx /T (b) /Parent 20 0 R /Kids [20 0 R]>>");
    pdf.obj(
        22,
        "<</Type /Annot /Subtype /Widget /Parent 22 0 R /Rect [0 0 10 10]>>",
    );
    run(pdf.finish());
}

#[test]
fn annotations_with_damaged_keys_are_drawn_and_flattened_without_a_panic() {
    use lazy_pdf_annots::{annotation, builder, flatten};
    let kinds = [
        "Highlight",
        "Underline",
        "StrikeOut",
        "Squiggly",
        "Square",
        "Circle",
        "Line",
        "PolyLine",
        "Polygon",
        "Ink",
        "Link",
    ];
    let keys = [
        "/QuadPoints [1 2 3] /Vertices [1 2 3] /L [1 2] /InkList [[1] 5 [1 2 3 4 5]] /BE <</S /C /I 1e9>> /RD [1 2 3 4]",
        "/QuadPoints [0 0 1e300 1e300 0 0 1e300 1e300] /Vertices [0 0 1e300 1e300 1 1] /BS <</W -5 /S /D /D [0 0]>>",
        "/L [0 0 0 0] /LE [/OpenArrow /ClosedArrow] /BS <</W 1e9>> /IC [1 2 3 4 5]",
        "/InkList [[]] /C [] /CA 5 /Border [0 0 1e9 [0]] /BE <</S /C /I 2>>",
    ];
    for kind in kinds {
        for extra in keys {
            let mut pdf = common::pdf::TestPdf::new();
            pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
            pdf.obj(
                2,
                "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
            );
            pdf.obj(3, "<</Type /Page /Parent 2 0 R /Annots [4 0 R]>>");
            pdf.obj(
                4,
                &format!("<</Type /Annot /Subtype /{kind} /Rect [10 10 90 90] {extra}>>"),
            );
            let mut doc =
                Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap();
            let pages = doc.pages();
            for a in annotation::read_page(&mut doc, &pages[0]) {
                let _ = builder::draw(&mut doc, &a.dict);
            }
            let _ = flatten::flatten_all(&mut doc, None);
        }
    }
}

fn one_annotation(body: &str) -> Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Annots [4 0 R]>>");
    pdf.obj(4, body);
    Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

fn drawn(doc: &mut Document) -> String {
    let dict = doc.get(4).unwrap().as_dict().unwrap().clone();
    let stream = lazy_pdf_annots::builder::draw(doc, &dict).unwrap();
    let data = doc.stream_data(&stream).unwrap();
    data.iter().map(|&b| b as char).collect()
}

#[test]
fn the_squiggly_line_stops_at_its_step_budget() {
    // 2000 quads a hundred million points wide: the reference would draw 20000 steps for each.
    let quad = "0 10 100000000 10 0 0 100000000 0 ";
    let body = format!(
        "<</Type /Annot /Subtype /Squiggly /Rect [0 0 100 100] /QuadPoints [{}]>>",
        quad.repeat(2000)
    );
    let mut doc = one_annotation(&body);
    let content = drawn(&mut doc);
    let lines = content.matches(" l\n").count();
    assert!((190_000..=205_000).contains(&lines), "{lines}");
}

#[test]
fn a_cloud_stops_at_its_point_cap() {
    let mut doc = one_annotation(
        "<</Type /Annot /Subtype /Polygon /Rect [0 0 100 100] /Vertices [0 0 1000000000 0 1000000000 1000000000 0 1000000000] /BE <</S /C /I 1>> /BS <</W 1>>>>",
    );
    let content = drawn(&mut doc);
    let curves = content.matches(" c\n").count();
    assert!((10_000..=20_010).contains(&curves), "{curves}");
}

#[test]
fn xml_nesting_and_node_counts_have_caps() {
    use lazy_pdf_annots::xml::parse_fragment;
    let nested = |n: usize| format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
    assert!(parse_fragment(&nested(200)).is_ok());
    assert!(parse_fragment(&nested(300)).is_err());
    assert!(parse_fragment(&"<a/>".repeat(1_000)).is_ok());
    assert!(parse_fragment(&"<a/>".repeat(4_000_001)).is_err());
}

#[test]
fn a_field_tree_is_read_to_its_depth_cap() {
    let build = |depth: u32| {
        let mut pdf = common::pdf::TestPdf::new();
        pdf.obj(
            1,
            "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [20 0 R]>>>>",
        );
        pdf.obj(
            2,
            "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
        );
        pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
        for i in 0..depth {
            pdf.obj(20 + i, &format!("<</T (p) /Kids [{} 0 R]>>", 21 + i));
        }
        pdf.obj(20 + depth, "<</FT /Tx /T (leaf)>>");
        Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
    };
    let mut shallow = build(20);
    assert_eq!(Form::read(&mut shallow).fields.len(), 1);
    let mut deep = build(60);
    assert_eq!(Form::read(&mut deep).fields.len(), 0);
}

#[test]
fn a_form_is_read_to_its_field_cap() {
    let n = 200_050u32;
    let mut pdf = common::pdf::TestPdf::new();
    let refs: Vec<String> = (0..n).map(|i| format!("{} 0 R", 10 + i)).collect();
    pdf.obj(
        1,
        &format!(
            "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [{}]>>>>",
            refs.join(" ")
        ),
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    for i in 0..n {
        pdf.obj(10 + i, "<</FT /Tx /T (f)>>");
    }
    let mut doc = Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap();
    let form = Form::read(&mut doc);
    assert_eq!(form.fields.len(), lazy_pdf_forms::model::MAX_FIELDS);
}
