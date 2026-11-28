#![no_main]

use lazy_pdf_annots::{annotation, builder, flatten};
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_forms::{Form, detect};
use lazy_pdf_syntax::Document;
use libfuzzer_sys::fuzz_target;

// The field tree of whatever file the input is: read it, fill every field, reset, flatten and export.
fuzz_target!(|data: &[u8]| {
    let Ok(mut doc) = Document::open(data.to_vec(), Box::new(StandardFilters)) else {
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
    let _ = form.recalculate(&mut doc);
    let _ = form.export_csv();
    let _ = lazy_pdf_annots::fdf::write(&form.export_fdf(Some("a.pdf")));
    let _ = detect::detect(&mut doc);
    // Annotations of any kind: read, drawn again from their keys, and flattened.
    let pages = doc.pages();
    for page in pages.iter() {
        for a in annotation::read_page(&mut doc, page) {
            let _ = builder::draw(&mut doc, &a.dict);
        }
    }
    let _ = form.flatten(&mut doc, None);
    let _ = flatten::flatten_all(&mut doc, None);
});
