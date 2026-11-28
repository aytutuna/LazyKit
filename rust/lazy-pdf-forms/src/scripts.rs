//! Finding the scripts of a form (ISO 32000-1 12.6, 12.7.5.3): the JavaScript of an event of a field or of its
//! widgets.

use lazy_pdf_annots::util;
use lazy_pdf_syntax::{Dict, Document, Object};

use crate::model::Field;
use crate::script::{self, FormCall};

const MAX_NEXT: usize = 64;

/// A script found in the form. `event` is the /AA key of ISO 32000-1 12.6.3 and 12.7.5.3 (K keystroke, F format,
/// V validate, C calculate, E X D U Fo Bl for the mouse and focus).
#[derive(Debug, Clone, PartialEq)]
pub struct FormScript {
    pub field: Option<String>,
    pub event: String,
    pub source: String,
    pub built_in: bool,
}

fn scripts_of_action(doc: &mut Document, action: &Dict, budget: &mut usize, out: &mut Vec<String>) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    if util::name(doc, action, "S").as_deref() == Some("JavaScript")
        && let Some(js) = action.get("JS")
        && let Some(text) = util::text_of(doc, js)
    {
        out.push(text);
    }
    let Some(next) = action.get("Next") else {
        return;
    };
    let Some(shared) = doc.resolve(next).map(|v| v.into_shared()) else {
        return;
    };
    match &*shared {
        Object::Dict(d) => scripts_of_action(doc, d, budget, out),
        Object::Array(items) => {
            for item in items {
                if let Some(d) = util::resolve_dict(doc, item) {
                    scripts_of_action(doc, &d, budget, out);
                }
            }
        }
        _ => {}
    }
}

/// The script of one event of a field: the field's own /AA first, then those of its widgets.
pub fn source_of(doc: &mut Document, field: &Field, event: &str) -> Option<String> {
    let holders = std::iter::once(&field.dict).chain(field.widgets.iter().map(|w| &w.dict));
    for d in holders {
        let Some(aa) = util::dict(doc, d, "AA") else {
            continue;
        };
        let Some(action) = util::dict(doc, &aa, event) else {
            continue;
        };
        let mut out = Vec::new();
        let mut budget = MAX_NEXT;
        scripts_of_action(doc, &action, &mut budget, &mut out);
        if let Some(first) = out.into_iter().next() {
            return Some(first);
        }
    }
    None
}

/// The built-in calls of an event, none when it has no script or one that is not only built-in calls.
pub fn calls_of(doc: &mut Document, field: &Field, event: &str) -> Option<Vec<FormCall>> {
    source_of(doc, field, event).and_then(|s| script::parse(&s))
}
