// Adding fields and widgets: the refusals, what a refused call leaves, and a second widget on a text field.

mod common;

use common::fixtures;
use lazy_pdf_forms::model::flag;
use lazy_pdf_forms::{AuthorError, FieldKind, FieldSpec, Form, FormError};
use lazy_pdf_syntax::{Document, Rect};

fn blank() -> Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    fixtures::open(pdf.finish())
}

fn rect() -> Rect {
    Rect::new(50.0, 600.0, 250.0, 630.0)
}

fn numbers(doc: &mut Document) -> Vec<u32> {
    doc.object_numbers()
}

#[test]
fn text_no_font_can_show_is_refused_and_nothing_is_added() {
    let mut doc = blank();
    let before = numbers(&mut doc);
    let mut form = Form::read(&mut doc);
    let mut spec = FieldSpec::new(FieldKind::Text, "f", 0, rect());
    spec.value = Some("אבג".into());
    assert_eq!(
        form.add_field(&mut doc, &spec),
        Err(AuthorError::Form(FormError::NoFont))
    );
    assert_eq!(numbers(&mut doc), before);
    assert!(form.fields.is_empty());
    let mut button = FieldSpec::new(FieldKind::PushButton, "b", 0, rect());
    button.caption = Some("Ğ".into());
    assert!(form.add_field(&mut doc, &button).is_err());
    assert_eq!(numbers(&mut doc), before);
}

#[test]
fn bad_names_pages_and_rectangles_are_refused() {
    let mut doc = blank();
    let mut form = Form::read(&mut doc);
    for name in ["", ".", "a.", ".a", "a..b"] {
        let spec = FieldSpec::new(FieldKind::Text, name, 0, rect());
        assert_eq!(form.add_field(&mut doc, &spec), Err(AuthorError::BadName));
    }
    let spec = FieldSpec::new(FieldKind::Text, "a", 4, rect());
    assert_eq!(form.add_field(&mut doc, &spec), Err(AuthorError::NoPage));
    let empty = Rect::new(10.0, 10.0, 10.0, 40.0);
    let spec = FieldSpec::new(FieldKind::Text, "a", 0, empty);
    assert_eq!(form.add_field(&mut doc, &spec), Err(AuthorError::BadRect));
    let deep = vec!["p"; 100].join(".");
    let spec = FieldSpec::new(FieldKind::Text, &deep, 0, rect());
    assert_eq!(form.add_field(&mut doc, &spec), Err(AuthorError::BadName));
    assert!(form.fields.is_empty());
}

#[test]
fn a_name_in_use_or_under_a_field_is_refused() {
    let mut doc = blank();
    let mut form = Form::read(&mut doc);
    let spec = FieldSpec::new(FieldKind::Text, "a.b", 0, rect());
    form.add_field(&mut doc, &spec).unwrap();
    for name in ["a.b", "a", "a.b.c"] {
        let spec = FieldSpec::new(FieldKind::Text, name, 0, rect());
        assert_eq!(
            form.add_field(&mut doc, &spec),
            Err(AuthorError::NameTaken(name.into())),
            "{name}"
        );
    }
    let spec = FieldSpec::new(FieldKind::Text, "a.c", 0, rect());
    form.add_field(&mut doc, &spec).unwrap();
    assert_eq!(
        form.fields
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["a.b", "a.c"]
    );
}

#[test]
fn a_second_widget_splits_a_field_that_is_its_own_widget() {
    let mut doc = blank();
    let mut form = Form::read(&mut doc);
    let mut spec = FieldSpec::new(FieldKind::Text, "t", 0, rect());
    spec.value = Some("hello".into());
    let index = form.add_field(&mut doc, &spec).unwrap();
    assert_eq!(form.fields[index].widgets.len(), 1);
    let at = form
        .add_widget(
            &mut doc,
            index,
            0,
            Rect::new(300.0, 600.0, 400.0, 630.0),
            None,
        )
        .unwrap();
    let field = &form.fields[form.find_all("t")[0]];
    assert_eq!(field.widgets.len(), 2);
    assert_eq!(field.widgets[at].rect.left, 300.0);
    assert_ne!(field.number, field.widgets[0].number);
    let page = doc.pages()[0].clone();
    let annots = page.dict(&mut doc).get("Annots").cloned().unwrap();
    assert_eq!(annots.as_array().unwrap().len(), 2);
    // The page's annotation is now the widget, not the field.
    let again = Form::read(&mut doc);
    for widget in &again.fields[0].widgets {
        assert!(widget.dict.contains_key("AP"));
    }
    assert_eq!(again.fields.len(), 1);
    assert_eq!(again.fields[0].widgets.len(), 2);
}

#[test]
fn the_flags_of_a_kind_are_set_by_the_kind_and_a_comb_needs_a_length() {
    let mut doc = blank();
    let mut form = Form::read(&mut doc);
    let mut spec = FieldSpec::new(FieldKind::Text, "c", 0, rect());
    spec.flags = flag::COMB | flag::RADIO;
    let index = form.add_field(&mut doc, &spec).unwrap();
    assert_eq!(form.fields[index].flags, 0);
    let mut combo = FieldSpec::new(FieldKind::ComboBox, "x", 0, rect());
    combo.flags = flag::PUSH_BUTTON;
    let index = form.add_field(&mut doc, &combo).unwrap();
    assert_eq!(form.fields[index].flags, flag::COMBO);
}

#[test]
fn adding_to_a_form_with_a_direct_acroform_keeps_its_fields() {
    let mut doc = fixtures::open_standard();
    let mut form = Form::read(&mut doc);
    let before = form.fields.len();
    let spec = FieldSpec::new(FieldKind::Text, "extra", 0, rect());
    form.add_field(&mut doc, &spec).unwrap();
    assert_eq!(form.fields.len(), before + 1);
    let reread = Form::read(&mut doc);
    assert_eq!(reread.fields.len(), before + 1);
    assert!(reread.find("extra").is_some());
}

#[test]
fn a_user_without_the_modify_bit_cannot_add_fields() {
    use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
    let mut doc = blank();
    let id: Vec<u8> = (1..=16).collect();
    let security = Standard::create("user", "owner", Permissions::PRINT, Strength::Aes256, &id);
    let bytes = doc
        .save_rewrite(&lazy_pdf_syntax::SaveOptions {
            security: Some(std::sync::Arc::new(security)),
            ..lazy_pdf_syntax::SaveOptions::default()
        })
        .unwrap()
        .bytes;
    let open = |password: &str| {
        Document::open_with(
            bytes.clone(),
            Box::new(lazy_pdf_fonts::StandardFilters),
            Some(Box::new(PasswordOpener(Some(password.into())))),
        )
        .unwrap()
    };
    let mut user = open("user");
    let mut form = Form::read(&mut user);
    let spec = FieldSpec::new(FieldKind::Text, "a", 0, rect());
    assert_eq!(
        form.add_field(&mut user, &spec),
        Err(AuthorError::Permission)
    );
    assert!(form.fields.is_empty());
    let mut owner = open("owner");
    let mut form = Form::read(&mut owner);
    assert!(form.add_field(&mut owner, &spec).is_ok());
}

#[test]
fn adding_a_field_needs_both_the_modify_and_the_annotate_bit() {
    use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
    let both = Permissions(Permissions::MODIFY.0 | Permissions::ANNOTATE.0);
    for (permissions, allowed) in [
        (Permissions::MODIFY, false),
        (Permissions::ANNOTATE, false),
        (both, true),
    ] {
        let mut doc = blank();
        let id: Vec<u8> = (1..=16).collect();
        let security = Standard::create("user", "owner", permissions, Strength::Aes256, &id);
        let bytes = doc
            .save_rewrite(&lazy_pdf_syntax::SaveOptions {
                security: Some(std::sync::Arc::new(security)),
                ..lazy_pdf_syntax::SaveOptions::default()
            })
            .unwrap()
            .bytes;
        let mut user = Document::open_with(
            bytes,
            Box::new(lazy_pdf_fonts::StandardFilters),
            Some(Box::new(PasswordOpener(Some("user".into())))),
        )
        .unwrap();
        let mut form = Form::read(&mut user);
        let spec = FieldSpec::new(FieldKind::Text, "a", 0, rect());
        let result = form.add_field(&mut user, &spec);
        assert_eq!(result.is_ok(), allowed, "{permissions:?}");
        if !allowed {
            assert_eq!(result, Err(AuthorError::Permission));
            let index = Form::read(&mut user).fields.len();
            assert_eq!(index, 0);
        }
    }
}

#[test]
fn a_parent_with_no_kids_still_holds_its_name() {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R 5 0 R]>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.obj(4, "<</T (empty) /Kids []>>");
    pdf.obj(5, "<</T (group) /Kids [6 0 R]>>");
    pdf.obj(6, "<</T (inner) /Kids []/Parent 5 0 R>>");
    let mut doc = fixtures::open(pdf.finish());
    let mut form = Form::read(&mut doc);
    assert!(form.fields.is_empty());
    for name in ["empty", "group", "group.inner"] {
        let spec = FieldSpec::new(FieldKind::Text, name, 0, rect());
        assert_eq!(
            form.add_field(&mut doc, &spec),
            Err(AuthorError::NameTaken(name.into())),
            "{name}"
        );
    }
    // Under a parent is fine.
    let spec = FieldSpec::new(FieldKind::Text, "group.inner.leaf", 0, rect());
    assert!(form.add_field(&mut doc, &spec).is_ok());
    let spec = FieldSpec::new(FieldKind::Text, "empty.leaf", 0, rect());
    assert!(form.add_field(&mut doc, &spec).is_ok());
}
