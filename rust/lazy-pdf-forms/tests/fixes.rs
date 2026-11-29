// Probes of the review of 4221a3d, each kept as a test that fails without its fix.

mod common;

use lazy_pdf_forms::Form;
use lazy_pdf_forms::functions;
use lazy_pdf_forms::script;
use lazy_pdf_syntax::Document;

fn open(bytes: Vec<u8>) -> Document {
    common::fixtures::open(bytes)
}

fn js(source: &str) -> String {
    let hex: String = std::iter::once(0xFEFFu16)
        .chain(source.encode_utf16())
        .map(|u| format!("{u:04X}"))
        .collect();
    format!("<</S /JavaScript /JS <{hex}>>>")
}

fn one_field(field: &str, extra_objs: &[(u32, String)]) -> Vec<u8> {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /AcroForm 10 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Annots [20 0 R]>>");
    pdf.obj(
        10,
        "<</Fields [20 0 R] /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 11 0 R>>>>>>",
    );
    pdf.obj(
        11,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    pdf.obj(20, field);
    for (n, b) in extra_objs {
        pdf.obj(*n, b);
    }
    pdf.finish()
}

#[test]
fn a_date_in_year_zero_is_no_date() {
    let call = script::parse("AFDate_FormatEx(\"yyyy-mm-dd\")").unwrap()[0].clone();
    assert_eq!(functions::format(&call, "0000-01-02"), None);
    let bytes = one_field(
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (d) /Rect [50 700 250 720] /P 3 0 R /AA <</F 30 0 R>>>>",
        &[(30, js("AFDate_FormatEx(\"dddd yyyy-mm-dd\");"))],
    );
    let mut doc = open(bytes);
    let mut form = Form::read(&mut doc);
    form.set_value(&mut doc, "d", Some("0000-01-02")).unwrap();
    form.flatten(&mut doc, None).unwrap();
}

#[test]
fn a_comb_field_with_millions_of_cells_is_not_drawn_cell_by_cell() {
    let bytes = one_field(
        "<</Type /Annot /Subtype /Widget /FT /Tx /Ff 16777216 /MaxLen 10000000 /T (c) /Rect [50 700 250 720] /P 3 0 R /MK <</BC [0]>>>>",
        &[],
    );
    let mut doc = open(bytes);
    let mut form = Form::read(&mut doc);
    form.set_value(&mut doc, "c", Some("a")).unwrap();
    let saved = doc.save_incremental().unwrap();
    assert!(saved.len() < 100_000, "{}", saved.len());
}

fn many(
    n: usize,
    acro_extra: &str,
    field: &dyn Fn(usize) -> String,
    extra: &[(u32, String)],
) -> Vec<u8> {
    let mut pdf = common::pdf::TestPdf::new();
    let refs: Vec<String> = (0..n).map(|i| format!("{} 0 R", 100 + i)).collect();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /AcroForm 10 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        &format!("<</Type /Page /Parent 2 0 R /Annots [{}]>>", refs.join(" ")),
    );
    pdf.obj(
        10,
        &format!(
            "<</Fields [{}] {acro_extra} /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 11 0 R>>>>>>",
            refs.join(" ")
        ),
    );
    pdf.obj(
        11,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    for (n, b) in extra {
        pdf.obj(*n, b);
    }
    for i in 0..n {
        pdf.obj(100 + i as u32, &field(i));
    }
    pdf.finish()
}

#[test]
fn flattening_thousands_of_fields_reads_the_tree_a_few_times() {
    let bytes = many(
        2000,
        "/NeedAppearances true",
        &|i| {
            format!(
                "<</Type /Annot /Subtype /Widget /FT /Tx /T (f{i}) /V (v{i}) /Rect [10 10 100 30] /P 3 0 R>>"
            )
        },
        &[],
    );
    let mut doc = open(bytes);
    let mut form = Form::read(&mut doc);
    form.flatten(&mut doc, None).unwrap();
    assert!(form.refreshes <= 4, "{}", form.refreshes);
}
