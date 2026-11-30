// Layers read from files that list themselves, name layers twice or have none.

mod common;

use lazy_pdf_annots::layers;
use lazy_pdf_syntax::{Document, Ref};

fn with(catalog: &str, more: &[(u32, &str)]) -> Document {
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(1, &format!("<</Type /Catalog /Pages 2 0 R {catalog}>>"));
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    for (number, body) in more {
        pdf.obj(*number, body);
    }
    Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap()
}

#[test]
fn a_file_without_layers_has_none_and_nothing_to_switch() {
    let mut doc = with("", &[]);
    assert_eq!(layers::read(&mut doc), layers::LayerSet::default());
    let any = Ref {
        number: 30,
        generation: 0,
    };
    assert!(!layers::set_visible(&mut doc, any, true));
}

#[test]
fn an_order_that_lists_itself_or_names_a_layer_twice_is_read_once() {
    let mut doc = with(
        "/OCProperties <</OCGs [30 0 R 30 0 R 99 0 R] /D <</Order 31 0 R>>>>",
        &[(30, "<</Type /OCG /Name (A)>>"), (31, "<<>>")],
    );
    let set = layers::read(&mut doc);
    assert_eq!(set.layers.len(), 1);
    assert_eq!(set.order.len(), 1);

    // /Order is an array that holds itself and the layer twice.
    let mut pdf = common::pdf::TestPdf::new();
    pdf.obj(
        1,
        "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [30 0 R] /D <</Order 31 0 R>>>>>>",
    );
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300]>>",
    );
    pdf.obj(3, "<</Type /Page /Parent 2 0 R>>");
    pdf.obj(30, "<</Type /OCG /Name (A)>>");
    pdf.obj(31, "[30 0 R 31 0 R 30 0 R [31 0 R]]");
    let mut doc = Document::open(pdf.finish(), Box::new(lazy_pdf_fonts::StandardFilters)).unwrap();
    let set = layers::read(&mut doc);
    assert_eq!(set.layers.len(), 1);
    let placed = set.order.iter().filter(|n| n.layer.is_some()).count();
    assert_eq!(placed, 1);
}

#[test]
fn a_deep_order_is_cut_off() {
    let nested = format!("{}30 0 R{}", "[".repeat(200), "]".repeat(200));
    let mut doc = with(
        &format!("/OCProperties <</OCGs [30 0 R] /D <</Order {nested}>>>>"),
        &[(30, "<</Type /OCG /Name (A)>>")],
    );
    let set = layers::read(&mut doc);
    // The syntax layer may refuse such nesting; either way it ends.
    assert!(set.layers.len() <= 1);
}
