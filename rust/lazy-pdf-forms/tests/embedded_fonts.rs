// Text no form font can show is set in a font embedded from the font source: the reference engines' output for
// Turkish, Greek and right-to-left text (testdata/pdf/forms/fonts-*), and the guarantees that go with it. The golden is
// written by LazyPDF's FormsFontsGoldenTests (branch ci/forms-fonts-golden, LAZYPDF_WRITE_GOLDEN=1); copy its two files here.

mod common;

use std::sync::Arc;

use common::{dump_all, escape_text, fixtures, golden, golden_bytes};
use lazy_pdf_embed::{FontFile, FontSource, FontStyles};
use lazy_pdf_forms::{Form, FormError};
use lazy_pdf_syntax::Object;

struct OneFont(Vec<u8>);

impl FontSource for OneFont {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        Some(FontFile::new(self.0.clone()))
    }
}

struct NoFonts;

impl FontSource for NoFonts {
    fn find(&self, _family: &str, _style: FontStyles) -> Option<FontFile> {
        None
    }
}

fn carlito() -> Arc<dyn FontSource> {
    Arc::new(OneFont(golden_bytes("fonts/carlito/Carlito-Regular.ttf")))
}

fn case(line: &str) -> String {
    let (op, rest) = line.split_once(' ').unwrap();
    let values: Vec<(String, Option<String>)> = rest
        .split('\t')
        .map(|p| {
            let (n, v) = p.split_once('=').unwrap();
            (n.to_string(), Some(v.to_string()))
        })
        .collect();
    let mut doc = fixtures::open_standard();
    let mut form = Form::read_with_fonts(&mut doc, carlito());
    let mut out = format!("> {line}\n");
    match form.set_values(&mut doc, &values) {
        Ok(r) => {
            out += &format!(
                "result filled={} undrawn={}\n",
                r.filled,
                escape_text(&r.undrawn)
            )
        }
        Err(e) => return out + &format!("refused {e}\n"),
    }
    if op == "flatten" {
        out += &format!("burned {}\n", form.flatten(&mut doc, None).unwrap());
    }
    out + &dump_all(&mut doc)
}

#[test]
fn fonts_golden() {
    let input = golden("forms/fonts-input.txt");
    let mut actual = String::new();
    for line in input
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        actual += &case(line);
    }
    let expected = golden("forms/fonts-output.txt");
    let (e, a): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    for i in 0..e.len().max(a.len()) {
        assert_eq!(e.get(i), a.get(i), "line {} differs", i + 1);
    }
}

#[test]
fn without_a_source_the_text_is_refused_and_nothing_changes() {
    for source in [None, Some(Arc::new(NoFonts) as Arc<dyn FontSource>)] {
        let mut doc = fixtures::open_standard();
        let mut form = Form::read(&mut doc);
        form.fonts = source;
        let before = dump_all(&mut doc);
        let r = form.set_value(&mut doc, "name", Some("\u{130}zmir"));
        assert_eq!(r, Err(FormError::NoFont));
        assert_eq!(dump_all(&mut doc), before);
        assert_eq!(form.find("name").unwrap().value, None);
    }
}

#[test]
fn one_refused_text_in_a_batch_changes_nothing() {
    let mut doc = fixtures::open_standard();
    let mut form = Form::read_with_fonts(&mut doc, Arc::new(NoFonts));
    let before = dump_all(&mut doc);
    let r = form.set_values(
        &mut doc,
        &[
            ("city".to_string(), Some("Ankara".to_string())),
            ("bio".to_string(), Some("\u{15E}i\u{15F}li".to_string())),
        ],
    );
    assert_eq!(r, Err(FormError::NoFont));
    assert_eq!(dump_all(&mut doc), before);
}

#[test]
fn a_form_flattens_text_it_needed_a_font_for() {
    let mut doc = fixtures::open(fixtures::standard("/NeedAppearances true"));
    let number = Form::read(&mut doc).find("name").unwrap().number.unwrap();
    lazy_pdf_annots::util::edit(&mut doc, number, |d| {
        d.insert(
            "V",
            Object::String(lazy_pdf_annots::pdf_text::to_object("\u{130}zmir")),
        )
    });
    let mut form = Form::read_with_fonts(&mut doc, carlito());
    let burned = form.flatten(&mut doc, None).unwrap();
    assert!(burned >= 1);
    assert!(dump_all(&mut doc).contains("/Subtype /Type0"));
}

#[test]
fn text_a_font_has_no_glyph_for_is_reported_as_undrawn() {
    let mut doc = fixtures::open_standard();
    let mut form = Form::read_with_fonts(&mut doc, carlito());
    let r = form.set_value(&mut doc, "name", Some("a\u{5D0}b")).unwrap();
    assert_eq!(r.undrawn, "\u{5D0}");
}

#[test]
fn right_to_left_text_in_a_field_with_no_alignment_starts_on_the_right() {
    // The script font of the shaping golden has the Hebrew letters Carlito lacks.
    let font: Arc<dyn FontSource> = Arc::new(OneFont(golden_bytes("shaping/script.ttf")));
    let mut doc = fixtures::open_standard();
    let mut form = Form::read_with_fonts(&mut doc, font);
    form.set_value(&mut doc, "name", Some("\u{5D0}\u{5D1}\u{5D2}"))
        .unwrap();
    let dump = dump_all(&mut doc);
    let normal = dump.lines().find(|l| l.contains("/Tx BMC")).unwrap();
    // The field is 200 wide, so a line that starts on the right begins well past the middle.
    let before_tm = &normal[..normal.find(" Tm").unwrap()];
    let x: f64 = before_tm.rsplit(' ').nth(1).unwrap().parse().unwrap();
    assert!(x > 150.0, "{x}");
}

// A text field whose one widget has a /DA of its own, naming another Type1 font.
fn own_da_form() -> lazy_pdf_syntax::Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R /AcroForm 10 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R /Annots [21 0 R]>>");
    pdf.obj(
        10,
        "<</Fields [20 0 R] /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 11 0 R /Other 12 0 R>>>>>>",
    );
    pdf.obj(
        11,
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
    );
    pdf.obj(
        12,
        "<</Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding>>",
    );
    pdf.obj(
        20,
        "<</FT /Tx /T (f) /DA (/Helv 12 Tf 0 g) /Kids [21 0 R]>>",
    );
    pdf.obj(
        21,
        "<</Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [50 700 250 720] /F 4 /P 3 0 R /DA (/Other 12 Tf 0 g)>>",
    );
    fixtures::open(pdf.finish())
}

#[test]
fn a_widget_whose_own_font_cannot_show_the_text_takes_the_fields_and_loses_nothing() {
    let mut doc = own_da_form();
    let mut form = Form::read_with_fonts(&mut doc, carlito());
    let r = form.set_value(&mut doc, "f", Some("x\u{141}y")).unwrap();
    assert_eq!(r.undrawn, "");
    // Drawing the widgets again adds no font.
    form.regenerate(&mut doc, None).unwrap();
    form.regenerate(&mut doc, None).unwrap();
    let dump = dump_all(&mut doc);
    // One font was added, not one for each fill, and the widget names it.
    assert_eq!(dump.matches("/Subtype /Type0").count(), 1, "{dump}");
    let widget = dump.lines().find(|l| l.starts_with("21: ")).unwrap();
    assert!(widget.contains("/DA (/LzF1 12 Tf"), "{widget}");
    // The appearance shows three or four glyphs: nothing was left out.
    let ap = dump.lines().find(|l| l.contains("/Tx BMC")).unwrap();
    let shown = ap.split("Tj").next().unwrap().rsplit('<').next().unwrap();
    assert_eq!(shown.trim_end_matches("> ").len(), 3 * 4, "{ap}");
}

#[test]
fn arabic_is_refused_by_a_font_without_arabic_tables_and_nothing_changes() {
    // The script font has no Arabic, Carlito neither; neither has the tables that join the letters.
    for source in [
        carlito(),
        Arc::new(OneFont(golden_bytes("shaping/script.ttf"))),
    ] {
        let mut doc = fixtures::open_standard();
        let mut form = Form::read_with_fonts(&mut doc, source);
        let before = dump_all(&mut doc);
        let r = form.set_value(
            &mut doc,
            "name",
            Some("\u{645}\u{631}\u{62D}\u{628}\u{627}"),
        );
        assert_eq!(r, Err(FormError::NoFont));
        assert_eq!(dump_all(&mut doc), before);
    }
}

#[test]
fn a_font_the_form_already_added_does_not_let_refused_text_through() {
    let mut doc = fixtures::open_standard();
    let mut form = Form::read_with_fonts(&mut doc, carlito());
    form.set_value(&mut doc, "name", Some("\u{130}zmir"))
        .unwrap();
    // The field now names the added font. Arabic is still refused (it has no tables to join it), and the file is as it was.
    let before = dump_all(&mut doc);
    let r = form.set_value(
        &mut doc,
        "name",
        Some("\u{645}\u{631}\u{62D}\u{628}\u{627}"),
    );
    assert_eq!(r, Err(FormError::NoFont));
    assert_eq!(dump_all(&mut doc), before);
    // Hebrew is set, and the letters Carlito lacks are reported, not hidden.
    let r = form
        .set_value(&mut doc, "name", Some("\u{5D0}\u{5D1}\u{5D2}"))
        .unwrap();
    assert_eq!(r.undrawn, "\u{5D0}\u{5D1}\u{5D2}");
}
