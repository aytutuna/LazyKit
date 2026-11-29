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

#[test]
fn a_chain_of_calculations_is_written_in_one_pass() {
    let n = 400;
    let co: Vec<String> = (1..n).map(|i| format!("{} 0 R", 100 + i)).collect();
    let bytes = many(
        n,
        &format!("/CO [{}]", co.join(" ")),
        &|i| {
            if i == 0 {
                "<</Type /Annot /Subtype /Widget /FT /Tx /T (x) /Rect [10 10 100 30] /P 3 0 R>>"
                    .to_string()
            } else {
                format!(
                    "<</Type /Annot /Subtype /Widget /FT /Tx /T (t{i}) /Rect [10 10 100 30] /P 3 0 R /AA <</C 12 0 R>>>>"
                )
            }
        },
        &[(12, js("AFSimple_Calculate(\"SUM\", new Array(\"x\"));"))],
    );
    let mut doc = open(bytes);
    let mut form = Form::read(&mut doc);
    let r = form.set_value(&mut doc, "x", Some("5")).unwrap();
    assert_eq!(r.calculated, n - 1);
    assert!(form.refreshes <= 4, "{}", form.refreshes);
}

// Every object as text, to see that nothing was touched.
fn snapshot(doc: &mut Document) -> Vec<(u32, String)> {
    let mut all = Vec::new();
    for n in doc.object_numbers() {
        let text = doc.get(n).map(|o| o.to_string()).unwrap_or_default();
        all.push((n, text));
    }
    all.push((0, doc.trailer().to_string()));
    all
}

fn unchanged_after_error(doc: &mut Document, before: &[(u32, String)]) {
    assert_eq!(snapshot(doc), before);
    let saved = doc.save_incremental().unwrap();
    let again = Document::open(saved, Box::new(lazy_pdf_fonts::StandardFilters)).unwrap();
    drop(again);
}

#[test]
fn a_calculated_total_no_font_can_show_changes_nothing() {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /AcroForm 10 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Annots [20 0 R 21 0 R]>>");
    pdf.obj(
        10,
        "<</Fields [20 0 R 21 0 R] /CO [21 0 R] /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 11 0 R>>>>>>",
    );
    pdf.obj(
        11,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    pdf.obj(
        20,
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (price) /Rect [50 700 250 720] /P 3 0 R>>",
    );
    pdf.obj(
        21,
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (total) /Rect [50 600 250 620] /P 3 0 R /AA <</C 30 0 R /F 31 0 R>>>>",
    );
    pdf.obj(
        30,
        &js("AFSimple_Calculate(\"SUM\", new Array(\"price\"));"),
    );
    pdf.obj(31, &js("AFNumber_Format(2, 0, 0, 0, \"\u{20BA}\", true);"));
    let mut doc = open(pdf.finish());
    let mut form = Form::read(&mut doc);
    let before = snapshot(&mut doc);
    let r = form.set_value(&mut doc, "price", Some("12"));
    assert_eq!(r, Err(lazy_pdf_forms::FormError::NoFont));
    unchanged_after_error(&mut doc, &before);
}

#[test]
fn turkish_text_is_refused_before_anything_is_written() {
    for value in ["\u{130}zmir", "\u{15E}i\u{15F}li"] {
        let mut doc = common::fixtures::open_standard();
        let mut form = Form::read(&mut doc);
        let before = snapshot(&mut doc);
        let r = form.set_value(&mut doc, "name", Some(value));
        assert_eq!(r, Err(lazy_pdf_forms::FormError::NoFont));
        unchanged_after_error(&mut doc, &before);
        // The form in memory still reads as it did.
        assert_eq!(form.find("name").unwrap().value, None);
    }
}

#[test]
fn a_standard_font_is_not_added_when_a_later_text_cannot_be_shown() {
    let mut doc = common::fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    // "name" would take a new Times font (fine); "bio" has a text no font shows.
    let name = form.find_all("name")[0];
    form.set_font(&mut doc, name, "TiRo").unwrap();
    let before = snapshot(&mut doc);
    let r = form.set_values(
        &mut doc,
        &[
            ("name".to_string(), Some("Ada".to_string())),
            ("bio".to_string(), Some("\u{130}zmir".to_string())),
        ],
    );
    assert_eq!(r, Err(lazy_pdf_forms::FormError::NoFont));
    unchanged_after_error(&mut doc, &before);
}

#[test]
fn restyling_a_field_whose_text_the_new_font_cannot_show_changes_nothing() {
    let mut doc = common::fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    // A direct /V the fixture font cannot show, written by the file's maker.
    let number = form.find("name").unwrap().number.unwrap();
    lazy_pdf_annots::util::edit(&mut doc, number, |d| {
        d.insert(
            "V",
            lazy_pdf_syntax::Object::String(lazy_pdf_annots::pdf_text::to_object(
                "\u{15E}i\u{15F}li",
            )),
        )
    });
    form.refresh(&mut doc);
    let before = snapshot(&mut doc);
    let index = form.find_all("name")[0];
    let r = form.set_font(&mut doc, index, "TiRo");
    assert!(matches!(
        r,
        Err(lazy_pdf_forms::style::StyleError::Form(
            lazy_pdf_forms::FormError::NoFont
        ))
    ));
    unchanged_after_error(&mut doc, &before);
}

#[test]
fn flattening_a_form_with_text_no_font_can_show_fails_cleanly() {
    let mut doc = common::fixtures::open(common::fixtures::standard("/NeedAppearances true"));
    let number = {
        let form = Form::read(&mut doc);
        form.find("name").unwrap().number.unwrap()
    };
    lazy_pdf_annots::util::edit(&mut doc, number, |d| {
        d.insert(
            "V",
            lazy_pdf_syntax::Object::String(lazy_pdf_annots::pdf_text::to_object("\u{130}zmir")),
        )
    });
    let mut form = Form::read(&mut doc);
    let before = snapshot(&mut doc);
    let r = form.flatten(&mut doc, None);
    assert_eq!(r, Err(lazy_pdf_forms::FormError::NoFont));
    unchanged_after_error(&mut doc, &before);
    assert!(form.find("name").is_some());
}

fn encrypted(permissions: lazy_pdf_crypt::Permissions) -> Vec<u8> {
    let mut doc = common::fixtures::open_standard();
    let id: Vec<u8> = (1..=16).collect();
    let security = lazy_pdf_crypt::Standard::create(
        "user",
        "owner",
        permissions,
        lazy_pdf_crypt::Strength::Aes256,
        &id,
    );
    doc.save_rewrite(&lazy_pdf_syntax::SaveOptions {
        use_object_streams: false,
        document_id: None,
        security: Some(std::sync::Arc::new(security)),
    })
    .unwrap()
    .bytes
}

fn open_locked(bytes: Vec<u8>, password: &str) -> Document {
    Document::open_with(
        bytes,
        Box::new(lazy_pdf_fonts::StandardFilters),
        Some(Box::new(lazy_pdf_crypt::PasswordOpener(Some(
            password.into(),
        )))),
    )
    .unwrap()
}

#[test]
fn an_encrypted_form_is_filled_flattened_and_saved() {
    let mut doc = open_locked(encrypted(lazy_pdf_crypt::Permissions::ALL), "user");
    let mut form = Form::read(&mut doc);
    assert!(form.can_fill(&doc));
    form.set_value(&mut doc, "name", Some("Ada")).unwrap();
    form.flatten(&mut doc, None).unwrap();
    let saved = doc.save_incremental().unwrap();
    let mut again = open_locked(saved, "user");
    assert!(Form::read(&mut again).fields.is_empty());
}

#[test]
fn a_form_that_allows_neither_filling_nor_annotating_says_so() {
    let bytes = encrypted(lazy_pdf_crypt::Permissions::PRINT);
    let user = open_locked(bytes.clone(), "user");
    let form = Form::read(&mut { open_locked(bytes.clone(), "user") });
    assert!(!form.can_fill(&user));
    assert!(!lazy_pdf_annots::annotation::can_annotate(&user));
    let owner = open_locked(bytes, "owner");
    assert!(form.can_fill(&owner));
    assert!(lazy_pdf_annots::annotation::can_annotate(&owner));
    let fill_only = open_locked(encrypted(lazy_pdf_crypt::Permissions::FILL_FORMS), "user");
    assert!(form.can_fill(&fill_only));
    assert!(!lazy_pdf_annots::annotation::can_annotate(&fill_only));
}

#[test]
fn a_list_box_with_a_tiny_font_is_drawn() {
    let bytes = one_field(
        "<</Type /Annot /Subtype /Widget /FT /Ch /T (l) /DA (/Helv 0.000000000000000000000001 Tf 0 g) /Opt [(a) (b)] /Rect [50 0 250 700] /P 3 0 R>>",
        &[],
    );
    let mut doc = open(bytes);
    let mut form = Form::read(&mut doc);
    form.set_value(&mut doc, "l", Some("b")).unwrap();
}

#[test]
fn a_long_multiline_text_is_wrapped_in_one_pass() {
    let bytes = one_field(
        "<</Type /Annot /Subtype /Widget /FT /Tx /Ff 4096 /T (m) /DA (/Helv 10 Tf 0 g) /Rect [0 0 90000000 700] /P 3 0 R>>",
        &[],
    );
    let mut doc = open(bytes);
    let mut form = Form::read(&mut doc);
    let text = "a ".repeat(60_000);
    let started = std::time::Instant::now();
    form.set_value(&mut doc, "m", Some(&text)).unwrap();
    // Measuring each joined line again took minutes; once per word takes a fraction of a second.
    assert!(started.elapsed().as_secs() < 20);
}

#[test]
fn an_element_with_many_attributes_and_a_huge_document_are_handled() {
    let attrs: String = (0..60_000).map(|i| format!(" a{i}=\"\"")).collect();
    let started = std::time::Instant::now();
    lazy_pdf_annots::xml::parse_fragment(&format!("<p{attrs}/>")).unwrap();
    assert!(started.elapsed().as_secs() < 20);
    let dup = format!("<p{attrs} a7=\"\"/>");
    assert!(lazy_pdf_annots::xml::parse_fragment(&dup).is_err());
    let huge = format!("<a>{}</a>", " ".repeat((64 << 20) + 1));
    assert!(lazy_pdf_annots::xml::parse_document(&huge).is_err());
}

#[test]
fn changing_an_export_value_adds_no_empty_down_appearance() {
    let mut doc = common::fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    let agree = form.find_all("agree")[0];
    form.set_export_value(&mut doc, agree, 0, "Accepted")
        .unwrap();
    let widget = doc.get(22).unwrap().as_dict().unwrap().clone();
    let ap = lazy_pdf_annots::util::dict(&mut doc, &widget, "AP").unwrap();
    assert!(!ap.contains_key("D"), "{ap}");
}

#[test]
fn a_partial_flatten_updates_a_direct_acroform() {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [20 0 R 21 0 R] /CO [20 0 R 21 0 R] /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 11 0 R>>>>>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Annots [20 0 R 21 0 R]>>");
    pdf.obj(
        11,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    pdf.obj(
        20,
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (a) /V (x) /Rect [50 700 250 720] /P 3 0 R>>",
    );
    pdf.obj(
        21,
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (b) /Rect [50 600 250 620] /P 3 0 R>>",
    );
    let mut doc = open(pdf.finish());
    let mut form = Form::read(&mut doc);
    let first = form.find_all("a")[0];
    form.flatten(&mut doc, Some(&[first])).unwrap();
    let catalog = doc.get(1).unwrap().as_dict().unwrap().clone();
    let acro = lazy_pdf_annots::util::dict(&mut doc, &catalog, "AcroForm").unwrap();
    assert_eq!(acro.get("Fields").unwrap().to_string(), "[21 0 R]");
    assert_eq!(acro.get("CO").unwrap().to_string(), "[21 0 R]");
}

#[test]
fn a_field_or_widget_that_is_not_there_is_an_error() {
    let mut doc = common::fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    assert!(form.text_look(999).is_none());
    assert!(form.set_font(&mut doc, 999, "Helv").is_err());
    assert!(form.set_font_size(&mut doc, 999, 10.0).is_err());
    assert!(form.set_text_color(&mut doc, 999, &[0.0]).is_err());
    let agree = form.find_all("agree")[0];
    assert!(form.set_export_value(&mut doc, agree, 9, "x").is_err());
    assert!(form.set_export_value(&mut doc, 999, 0, "x").is_err());
    assert_eq!(
        form.flatten(&mut doc, Some(&[999])),
        Err(lazy_pdf_forms::FormError::NotAField)
    );
    assert_eq!(
        form.regenerate(&mut doc, Some(&[999])),
        Err(lazy_pdf_forms::FormError::NotAField)
    );
}

#[derive(Debug)]
struct Stub {
    revision: i32,
    flags: u32,
}

impl lazy_pdf_syntax::Security for Stub {
    fn dictionary(&self) -> &lazy_pdf_syntax::Dict {
        unreachable!()
    }
    fn revision(&self) -> i32 {
        self.revision
    }
    fn permission_flags(&self) -> Option<u32> {
        Some(self.flags)
    }
    fn decrypt_string(&self, _: u32, _: u16, _: &[u8]) -> Vec<u8> {
        unreachable!()
    }
    fn decrypt_stream(&self, _: u32, _: u16, _: &[u8], _: &lazy_pdf_syntax::Dict) -> Vec<u8> {
        unreachable!()
    }
    fn encrypt_string(&self, _: u32, _: u16, _: &[u8]) -> Vec<u8> {
        unreachable!()
    }
    fn encrypt_stream(&self, _: u32, _: u16, _: &[u8], _: &lazy_pdf_syntax::Dict) -> Vec<u8> {
        unreachable!()
    }
}

#[test]
fn the_reserved_bit_of_revision_2_does_not_grant_filling() {
    use lazy_pdf_annots::annotation::security_allows;
    let fill_bit = 1 << 8;
    assert!(!security_allows(
        &Stub {
            revision: 2,
            flags: fill_bit
        },
        true
    ));
    assert!(security_allows(
        &Stub {
            revision: 3,
            flags: fill_bit
        },
        true
    ));
    assert!(security_allows(
        &Stub {
            revision: 2,
            flags: 1 << 5
        },
        true
    ));
    assert!(!security_allows(
        &Stub {
            revision: 3,
            flags: fill_bit
        },
        false
    ));
}

#[test]
fn a_total_of_nothing_is_zero_not_negative_zero() {
    for function in ["SUM", "AVG", "PRD", "MIN", "MAX"] {
        let call = script::parse(&format!(
            "AFSimple_Calculate(\"{function}\", new Array(\"a\", \"b\"))"
        ))
        .unwrap()[0]
            .clone();
        let none = functions::calculate(&call, |_| vec![None, Some("text".to_string())]);
        assert_eq!(none.as_deref(), Some("0"), "{function}");
        let empty = functions::calculate(&call, |_| Vec::new());
        assert_eq!(empty.as_deref(), Some("0"), "{function}");
    }
}

#[test]
fn flattening_eight_thousand_fields_filters_each_array_once() {
    let bytes = many(
        8000,
        "",
        &|i| {
            format!(
                "<</Type /Annot /Subtype /Widget /FT /Tx /T (f{i}) /V (v{i}) /Rect [10 10 100 30] /P 3 0 R>>"
            )
        },
        &[],
    );
    let mut doc = open(bytes);
    let mut form = Form::read(&mut doc);
    let started = std::time::Instant::now();
    let burned = form.flatten(&mut doc, None).unwrap();
    assert_eq!(burned, 8000);
    assert!(form.fields.is_empty());
    // Taking each field out of /Fields and /Annots one at a time took 17 seconds; one pass each takes a few.
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}

#[test]
fn a_line_that_lands_exactly_on_the_width_stays_whole() {
    let mut doc = common::fixtures::open_standard();
    let acro = lazy_pdf_forms::model::acro_form(&mut doc).unwrap();
    let dr = lazy_pdf_annots::util::dict(&mut doc, &acro, "DR").unwrap();
    let font = lazy_pdf_forms::font::FormFont::from_resource(&mut doc, "Helv", &dr).unwrap();
    for size in [7.3, 10.0, 12.0, 13.7] {
        let exact = font.width("aa bb", size);
        assert_eq!(
            font.wrap("aa bb", size, exact),
            vec!["aa bb".to_string()],
            "{size}"
        );
        assert_eq!(
            font.wrap("aa bb", size, exact * 0.999),
            vec!["aa".to_string(), "bb".to_string()],
            "{size}"
        );
        let word = font.width("aaaa", size);
        assert_eq!(
            font.wrap("aaaa", size, word),
            vec!["aaaa".to_string()],
            "{size}"
        );
    }
}
