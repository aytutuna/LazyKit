//! One interpreter over every page (and, when asked, the appearances shown on them), so that each font is read once.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use lazy_pdf_fonts::{
    ContentContext, ContentInterpreter, ContentVisitor, FormInfo, GlyphInfo, ImageInfo,
    MarkedContent, Matrix, PathInfo, ShadingInfo,
};
use lazy_pdf_syntax::{Document, Object, Page};
use lazy_pdf_text::appearances;

use crate::budget::Budget;
use crate::locate::page_resources;
use crate::walk::borrow_resources;

/// Hands every callback to a visitor that the caller can also reach between runs.
pub struct Shared<V>(pub Rc<RefCell<V>>);

impl<V: ContentVisitor> ContentVisitor for Shared<V> {
    fn show_glyph(&mut self, context: &ContentContext, glyph: &GlyphInfo) {
        self.0.borrow_mut().show_glyph(context, glyph);
    }

    fn paint_path(&mut self, context: &ContentContext, path: &PathInfo) {
        self.0.borrow_mut().paint_path(context, path);
    }

    fn paint_image(&mut self, context: &ContentContext, image: &ImageInfo) {
        self.0.borrow_mut().paint_image(context, image);
    }

    fn paint_shading(&mut self, context: &ContentContext, shading: &ShadingInfo) {
        self.0.borrow_mut().paint_shading(context, shading);
    }

    fn begin_marked(&mut self, context: &ContentContext, marked: &MarkedContent) {
        self.0.borrow_mut().begin_marked(context, marked);
    }

    fn end_marked(&mut self, context: &ContentContext, marked: &MarkedContent) {
        self.0.borrow_mut().end_marked(context, marked);
    }

    fn begin_form(&mut self, context: &ContentContext, form: &FormInfo) {
        self.0.borrow_mut().begin_form(context, form);
    }

    fn end_form(&mut self, context: &ContentContext, form: &FormInfo) {
        self.0.borrow_mut().end_form(context, form);
    }
}

struct Job {
    page: Page,
    forms: Vec<(Arc<Object>, Matrix)>,
}

/// Runs the content of every page through `visitor`; `begin_run` is told the page about to run, with the visitor, and
/// whether the run is of an appearance shown on it. `end_page` is told when the page and its appearances have run, and
/// whether any of those runs was cut short. Returns whether some run was cut short.
pub fn run_pages<V: ContentVisitor>(
    doc: &mut Document,
    with_appearances: bool,
    visitor: &Rc<RefCell<V>>,
    budget: &Budget,
    mut begin_run: impl FnMut(&mut V, &Page, bool),
    mut end_page: impl FnMut(&mut V, &Page, bool),
) -> bool {
    let mut jobs = Vec::new();
    let pages = doc.pages();
    for page in pages.iter() {
        // The interpreter decodes the page again, so the page is charged for its content a second time.
        if !budget.take(page.contents(doc).len()) {
            break;
        }
        let mut forms = Vec::new();
        if with_appearances {
            let own = page_resources(doc, page.reference.number);
            forms = appearances(doc, page)
                .into_iter()
                .map(|(form, matrix)| {
                    (
                        borrow_resources(&form, own.as_ref().map(|(_, d)| d)),
                        matrix,
                    )
                })
                .collect();
        }
        jobs.push(Job {
            page: page.clone(),
            forms,
        });
    }
    let mut shared = Shared(visitor.clone());
    let mut truncated = false;
    let mut interpreter = ContentInterpreter::new(doc, &mut shared);
    for job in &jobs {
        begin_run(&mut visitor.borrow_mut(), &job.page, false);
        interpreter.run_page(&job.page);
        let mut cut = interpreter.is_truncated();
        for (form, matrix) in &job.forms {
            begin_run(&mut visitor.borrow_mut(), &job.page, true);
            interpreter.run_form(form, Some(*matrix));
            cut |= interpreter.is_truncated();
        }
        truncated |= cut;
        end_page(&mut visitor.borrow_mut(), &job.page, cut);
    }
    truncated
}
