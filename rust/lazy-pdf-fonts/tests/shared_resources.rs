// Forms that name one indirect /Resources, and graphics states that name one indirect /SMask, share a single copy of
// it instead of each holding its own.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::pdf::TestPdf;
use lazy_pdf_fonts::{
    ContentContext, ContentInterpreter, ContentVisitor, PathInfo, StandardFilters,
};
use lazy_pdf_syntax::{Dict, Document};

#[derive(Default)]
struct Masks(Vec<Option<Arc<Dict>>>);

impl ContentVisitor for Masks {
    fn paint_path(&mut self, context: &ContentContext, _path: &PathInfo) {
        self.0.push(context.state.soft_mask.clone());
    }
}

fn document(pdf: &TestPdf) -> Document {
    Document::open(pdf.finish(), Box::new(StandardFilters)).unwrap()
}

fn catalog(pdf: &mut TestPdf, resources: &str, content: &str) {
    pdf.obj(1, "<</Type /Catalog /Pages 2 0 R>>");
    pdf.obj(
        2,
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    );
    pdf.obj(
        3,
        &format!("<</Type /Page /Parent 2 0 R /Contents 4 0 R /Resources <<{resources}>>>>"),
    );
    pdf.stream(4, "", content.as_bytes());
}

#[test]
fn distinct_forms_share_one_big_resource_dict() {
    let (forms, entries) = (1000u32, 5000u32);
    let mut pdf = TestPdf::new();
    catalog(
        &mut pdf,
        "/XObject 6 0 R",
        &(0..forms)
            .map(|i| format!("/X{i} Do\n"))
            .collect::<String>(),
    );
    let big: String = (0..entries).map(|i| format!("/K{i} {i} ")).collect();
    pdf.obj(5, &format!("<<{big}>>"));
    let xo: String = (0..forms)
        .map(|i| format!("/X{i} {} 0 R ", 10 + i))
        .collect();
    pdf.obj(6, &format!("<<{xo}>>"));
    for i in 0..forms {
        pdf.stream(
            10 + i,
            "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources 5 0 R",
            b"0 0 m",
        );
    }
    let mut doc = document(&pdf);
    let pages = doc.pages();
    let mut visitor = Masks::default();
    let t = Instant::now();
    ContentInterpreter::new(&mut doc, &mut visitor).run_page(&pages[0]);
    assert!(t.elapsed() < Duration::from_millis(300));
}

#[test]
fn graphics_states_share_one_indirect_soft_mask() {
    let states = 50u32;
    let mut pdf = TestPdf::new();
    let content: String = (0..states)
        .map(|i| format!("/G{i} gs 0 0 1 1 re f\n"))
        .collect();
    let names: String = (0..states)
        .map(|i| format!("/G{i} {} 0 R ", 10 + i))
        .collect();
    catalog(&mut pdf, &format!("/ExtGState <<{names}>>"), &content);
    let big: String = (0..2000).map(|i| format!("/K{i} {i} ")).collect();
    pdf.obj(5, &format!("<</Type /Mask /S /Luminosity {big}>>"));
    for i in 0..states {
        pdf.obj(10 + i, "<</SMask 5 0 R>>");
    }
    let mut doc = document(&pdf);
    let pages = doc.pages();
    let mut visitor = Masks::default();
    ContentInterpreter::new(&mut doc, &mut visitor).run_page(&pages[0]);
    assert_eq!(visitor.0.len(), states as usize);
    let first = visitor.0[0].as_ref().expect("a soft mask");
    assert!(
        visitor
            .0
            .iter()
            .all(|m| m.as_ref().is_some_and(|m| Arc::ptr_eq(m, first)))
    );
}
