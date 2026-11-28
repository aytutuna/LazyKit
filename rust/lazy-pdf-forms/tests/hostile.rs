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
