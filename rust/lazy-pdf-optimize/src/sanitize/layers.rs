//! Layers that are off in the default view. Their content is cut out of the streams, found by the marked content
//! (/OC BDC ... EMC) and the /OC of images and forms, and then the groups themselves are removed from the file.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use lazy_pdf_annots::layers;
use lazy_pdf_fonts::{
    ContentContext, ContentVisitor, FormInfo, ImageInfo, MarkedContent, OptionalContent,
    parse_content,
};
use lazy_pdf_syntax::{Document, Object};
use lazy_pdf_text::LayerVisibility;

use crate::budget::Budget;
use crate::graph::detach;
use crate::locate::catalog;
use crate::sanitize::data::remove_annotations;
use crate::sanitize::pages::run_pages;
use crate::sanitize::{replace_contents, set_data};

const MAX_MEMBERS: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Owner {
    Page(u32),
    Form(u32),
}

struct Finder {
    visibility: LayerVisibility,
    page: u32,
    appearance: bool,
    cuts: HashMap<Owner, Vec<(usize, Option<usize>)>>,
}

impl Finder {
    fn cut(&mut self, form: Option<u32>, from: usize, to: Option<usize>) {
        let owner = form.map_or(Owner::Page(self.page), Owner::Form);
        self.cuts.entry(owner).or_default().push((from, to));
    }
}

fn stream_number(object: &Arc<Object>) -> Option<u32> {
    match &**object {
        Object::Stream(s) => Some(s.number),
        _ => None,
    }
}

impl ContentVisitor for Finder {
    fn begin_marked(&mut self, context: &ContentContext, marked: &MarkedContent) {
        if let Some(layer) = &marked.layer
            && self.visibility.is_hidden(layer)
        {
            let form = context.forms.last().and_then(stream_number);
            self.cut(form, context.operator_index, None);
        }
    }

    fn paint_image(&mut self, context: &ContentContext, image: &ImageInfo) {
        if let Some(layer) = &image.layer
            && self.visibility.is_hidden(layer)
        {
            let form = context.forms.last().and_then(stream_number);
            self.cut(form, context.operator_index, Some(context.operator_index));
        }
    }

    fn begin_form(&mut self, context: &ContentContext, form: &FormInfo) {
        // An appearance run starts in its own form: its /OC is the annotation's business, not an operation of the page.
        let top = context.forms.len() < 2;
        if self.appearance && top {
            return;
        }
        if !form.is_pattern
            && let Some(layer) = &form.layer
            && self.visibility.is_hidden(layer)
        {
            let outer = if top {
                None
            } else {
                context
                    .forms
                    .get(context.forms.len() - 2)
                    .and_then(stream_number)
            };
            self.cut(outer, context.operator_index, Some(context.operator_index));
        }
    }
}

/// Returns the number of hidden layers; with `remove` their content and the groups go.
pub fn run(doc: &mut Document, remove: bool, budget: &Budget) -> usize {
    let hidden: Vec<u32> = layers::read(doc)
        .layers
        .iter()
        .filter(|l| !l.is_on)
        .map(|l| l.reference.number)
        .collect();
    if hidden.is_empty() || !remove {
        return hidden.len();
    }
    let visibility = LayerVisibility::new(doc);
    let finder = Rc::new(RefCell::new(Finder {
        visibility,
        page: 0,
        appearance: false,
        cuts: HashMap::new(),
    }));
    if crate::walk::charge_font_streams(doc, budget) {
        run_pages(
            doc,
            true,
            &finder,
            budget,
            |f, page, appearance| {
                f.page = page.reference.number;
                f.appearance = appearance;
            },
            |_, _| {},
        );
    }
    let cuts = std::mem::take(&mut finder.borrow_mut().cuts);
    for (owner, ranges) in &cuts {
        match owner {
            Owner::Page(number) => {
                let page = doc
                    .pages()
                    .iter()
                    .find(|p| p.reference.number == *number)
                    .cloned();
                if let Some(page) = page {
                    let data = page.contents(doc);
                    if budget.take(data.len()) {
                        replace_contents(doc, *number, &cut_ranges(&data, ranges));
                    }
                }
            }
            Owner::Form(number) => {
                if let Some(shared) = doc.get(*number)
                    && let Object::Stream(stream) = &*shared
                    && let Some(data) = budget.data(doc, stream)
                {
                    set_data(doc, *number, stream, &cut_ranges(&data, ranges));
                }
            }
        }
    }
    // The forms and pictures whose Do went are still named in the resources.
    if !cuts.is_empty() {
        crate::resources::run(doc, budget);
    }
    let visibility = LayerVisibility::new(doc);
    remove_annotations(doc, &mut |doc, annotation| {
        annotation
            .get("OC")
            .and_then(|entry| optional_content(doc, entry))
            .is_some_and(|group| visibility.is_hidden(&group))
    });
    let numbers: HashSet<u32> = hidden.iter().copied().collect();
    detach(doc, &numbers);
    if let Some(root) = catalog(doc)
        && let Some(properties) = root.child(doc, "OCProperties")
    {
        let empty = match doc
            .lookup(&properties.dict, "OCGs")
            .map(|v| v.into_shared())
            .as_deref()
        {
            Some(Object::Array(items)) => items.is_empty(),
            _ => true,
        };
        if empty {
            root.edit(doc, |d| {
                d.remove("OCProperties");
            });
        }
    }
    hidden.len()
}

fn cut_ranges(data: &[u8], ranges: &[(usize, Option<usize>)]) -> Vec<u8> {
    let operations = parse_content(data);
    let mut cut: Vec<(usize, usize)> = Vec::new();
    for &(from, to) in ranges {
        if from >= operations.len() {
            continue;
        }
        let last = match to {
            Some(last) => last.min(operations.len() - 1),
            None => {
                let mut depth = 0i64;
                let mut last = operations.len() - 1;
                for (i, op) in operations.iter().enumerate().skip(from) {
                    match op.operator.as_str() {
                        "BMC" | "BDC" => depth += 1,
                        "EMC" => {
                            depth -= 1;
                            if depth == 0 {
                                last = i;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                last
            }
        };
        cut.push((operations[from].start, operations[last].end));
    }
    cut.sort();
    let mut output = Vec::with_capacity(data.len());
    let mut position = 0;
    for (start, end) in cut {
        if end <= position {
            continue;
        }
        if start > position {
            output.extend_from_slice(&data[position..start]);
        }
        position = end;
    }
    output.extend_from_slice(&data[position.min(data.len())..]);
    output
}

/// What a layer check needs of an /OC entry: a group, or a membership dictionary.
pub fn optional_content(doc: &mut Document, entry: &Object) -> Option<OptionalContent> {
    let value = doc.resolve(entry)?.into_shared();
    let Object::Dict(group) = &*value else {
        return None;
    };
    let id = match entry {
        Object::Ref(r) => Some(r.number),
        _ => None,
    };
    let is_membership =
        doc.name_of(group, "Type").as_deref() == Some(b"OCMD") && !group.contains_key("VE");
    let policy = doc.name_of(group, "P").map_or_else(
        || "AnyOn".to_string(),
        |p| String::from_utf8_lossy(&p).into_owned(),
    );
    let mut members = Vec::new();
    if is_membership && let Some(listed) = group.get("OCGs") {
        let number_of = |item: &Object| match item {
            Object::Ref(r) => Some(r.number),
            _ => None,
        };
        match doc.resolve(listed).map(|v| v.into_shared()).as_deref() {
            Some(Object::Dict(_)) => members.push(number_of(listed)),
            Some(Object::Array(items)) => {
                for item in items.iter().take(MAX_MEMBERS) {
                    if matches!(doc.resolve(item).as_deref(), Some(Object::Dict(_))) {
                        members.push(number_of(item));
                    }
                }
            }
            _ => {}
        }
    }
    Some(OptionalContent {
        id,
        is_membership,
        policy,
        members,
    })
}
