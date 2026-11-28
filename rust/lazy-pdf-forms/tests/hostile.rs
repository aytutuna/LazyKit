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
