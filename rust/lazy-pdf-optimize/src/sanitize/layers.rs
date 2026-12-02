//! Layers that are off in the default view. Their content is cut out of the streams, found by the marked content
//! (/OC BDC ... EMC) and the /OC of images and forms, and then the groups themselves are removed from the file.

use std::collections::HashSet;

use lazy_pdf_annots::layers;
use lazy_pdf_fonts::{ContentOperation, OptionalContent, parse_content};
use lazy_pdf_syntax::{Dict, Document, Object, Problem, ReadError};
use lazy_pdf_text::LayerVisibility;

use crate::budget::Budget;
use crate::graph::{detach, objects};
use crate::locate::{catalog, each_located, page_resources};
use crate::sanitize::data::remove_annotations;
use crate::sanitize::{replace_contents, set_data};
use crate::walk::is_form;

const MAX_MEMBERS: usize = 100_000;

// What decides, for the content of one stream, whether a property list or a picture named in it is on a hidden layer.
struct Names<'a> {
    visibility: &'a LayerVisibility,
    // The stream's own resources; none when it has none and runs in its caller's.
    own: Option<Dict>,
    // The names that are on a hidden layer in some resource dictionary of the file, for a stream with no resources.
    anywhere_property: &'a HashSet<Vec<u8>>,
    anywhere_xobject: &'a HashSet<Vec<u8>>,
}

fn hidden_entry(doc: &mut Document, visibility: &LayerVisibility, entry: &Object) -> bool {
    optional_content(doc, entry).is_some_and(|group| visibility.is_hidden(&group))
}

impl Names<'_> {
    fn property(&self, doc: &mut Document, name: &[u8]) -> bool {
        let Some(own) = &self.own else {
            return self.anywhere_property.contains(name);
        };
        match doc
            .dict_of(own, "Properties")
            .and_then(|t| t.get_bytes(name).cloned())
        {
            Some(entry) => hidden_entry(doc, self.visibility, &entry),
            None => false,
        }
    }

    fn xobject(&self, doc: &mut Document, name: &[u8]) -> bool {
        let Some(own) = &self.own else {
            return self.anywhere_xobject.contains(name);
        };
        match doc
            .dict_of(own, "XObject")
            .and_then(|t| t.get_bytes(name).cloned())
        {
            Some(entry) => xobject_hidden(doc, self.visibility, &entry),
            None => false,
        }
    }
}

fn xobject_hidden(doc: &mut Document, visibility: &LayerVisibility, entry: &Object) -> bool {
    let Some(found) = doc.resolve(entry).map(|v| v.into_shared()) else {
        return false;
    };
    let dict = match &*found {
        Object::Stream(s) => &s.dict,
        _ => return false,
    };
    dict.get("OC")
        .is_some_and(|oc| hidden_entry(doc, visibility, oc))
}

// The byte ranges of content that is on a hidden layer: marked content up to its end, and pictures and forms drawn.
fn hidden_ranges(doc: &mut Document, data: &[u8], names: &Names) -> Vec<(usize, usize)> {
    let operations = parse_content(data);
    let mut cut: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < operations.len() {
        let op: &ContentOperation = &operations[at];
        let hidden = match op.operator.as_str() {
            "BDC" => matches!(
                (op.operands.first(), op.operands.get(1)),
                (Some(Object::Name(tag)), Some(Object::Name(name)))
                    if tag.is("OC") && names.property(doc, name.as_bytes())
            ),
            "Do" => {
                if let Some(Object::Name(name)) = op.operands.first()
                    && names.xobject(doc, name.as_bytes())
                {
                    cut.push((op.start, op.end));
                }
                false
            }
            _ => false,
        };
        if hidden {
            let mut depth = 0i64;
            let mut last = operations.len() - 1;
            for (i, inner) in operations.iter().enumerate().skip(at) {
                match inner.operator.as_str() {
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
            cut.push((op.start, operations[last].end));
            // What is inside goes with it; the next operation to look at follows it.
            at = last;
        }
        at += 1;
    }
    cut
}

fn cut_bytes(data: &[u8], mut cut: Vec<(usize, usize)>) -> Vec<u8> {
    cut.sort();
    let mut output = Vec::with_capacity(data.len());
    let mut position = 0;
    for (start, end) in cut {
        if end <= position || end > data.len() {
            continue;
        }
        if start > position {
            output.extend_from_slice(&data[position..start]);
        }
        position = end;
    }
    output.extend_from_slice(&data[position..]);
    output
}

fn unreadable(what: &str) -> ReadError {
    ReadError::new(
        Problem::Unsupported,
        format!(
            "{what} could not be read, so the hidden layers' content could not be cut out; nothing was removed."
        ),
    )
}

// Whether an annotation draws on a hidden layer, itself or through one of its appearances.
fn annotation_hidden(doc: &mut Document, visibility: &LayerVisibility, annotation: &Dict) -> bool {
    if annotation
        .get("OC")
        .is_some_and(|entry| hidden_entry(doc, visibility, entry))
    {
        return true;
    }
    let Some(ap) = doc.dict_of(annotation, "AP") else {
        return false;
    };
    for key in ["N", "D", "R"] {
        let Some(entry) = ap.get(key).cloned() else {
            continue;
        };
        let Some(found) = doc.resolve(&entry).map(|v| v.into_shared()) else {
            continue;
        };
        match &*found {
            Object::Stream(_) => {
                if xobject_hidden(doc, visibility, &entry) {
                    return true;
                }
            }
            Object::Dict(states) => {
                for (_, state) in states.live_entries() {
                    if xobject_hidden(doc, visibility, state) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Returns the number of hidden layers; with `remove` their content and the groups go. Content is found by parsing
/// every stream that holds content (pages, forms, patterns, glyph procedures) against its own resources, so nothing
/// depends on what an interpreter reached. When a stream cannot be read, nothing is removed and the call fails: a group
/// is never taken out of a file that still draws on it.
pub fn run(doc: &mut Document, remove: bool, budget: &Budget) -> Result<usize, ReadError> {
    let hidden: Vec<u32> = layers::read(doc)
        .layers
        .iter()
        .filter(|l| !l.is_on)
        .map(|l| l.reference.number)
        .collect();
    if hidden.is_empty() || !remove {
        return Ok(hidden.len());
    }
    let visibility = LayerVisibility::new(doc);

    // The names that mean a hidden layer in some resource dictionary, for content that runs in its caller's resources.
    let mut anywhere_property: HashSet<Vec<u8>> = HashSet::new();
    let mut anywhere_xobject: HashSet<Vec<u8>> = HashSet::new();
    let mut glyph_procs: HashSet<u32> = HashSet::new();
    let mut tables: Vec<Dict> = Vec::new();
    for (number, value) in objects(doc) {
        each_located(number, &value, &mut |d, _| {
            if d.contains_key("Properties")
                || d.contains_key("XObject")
                || d.contains_key("CharProcs")
            {
                tables.push(d.clone());
            }
        });
    }
    for dict in &tables {
        if let Some(properties) = doc.dict_of(dict, "Properties") {
            for (key, entry) in properties.live_entries() {
                if hidden_entry(doc, &visibility, entry) {
                    anywhere_property.insert(key.as_bytes().to_vec());
                }
            }
        }
        if let Some(xobjects) = doc.dict_of(dict, "XObject") {
            for (key, entry) in xobjects.live_entries() {
                if xobject_hidden(doc, &visibility, entry) {
                    anywhere_xobject.insert(key.as_bytes().to_vec());
                }
            }
        }
        if let Some(procs) = doc.dict_of(dict, "CharProcs") {
            for (_, entry) in procs.live_entries() {
                if let Object::Ref(r) = entry {
                    glyph_procs.insert(r.number);
                }
            }
        }
    }

    // Every cut is worked out before anything is written, so that a stream that fails leaves the file as it was.
    enum Target {
        Page(u32),
        Stream(u32),
    }
    let mut planned: Vec<(Target, Vec<u8>)> = Vec::new();
    let pages = doc.pages();
    for page in pages.iter() {
        let data = page.contents(doc);
        if !budget.take(data.len()) {
            return Err(unreadable("The page contents"));
        }
        let own = page_resources(doc, page.reference.number).map(|(_, d)| d);
        let names = Names {
            visibility: &visibility,
            own,
            anywhere_property: &anywhere_property,
            anywhere_xobject: &anywhere_xobject,
        };
        let cut = hidden_ranges(doc, &data, &names);
        if !cut.is_empty() {
            planned.push((Target::Page(page.reference.number), cut_bytes(&data, cut)));
        }
    }
    for (number, value) in objects(doc) {
        let Object::Stream(stream) = &*value else {
            continue;
        };
        if !(is_form(doc, stream) || glyph_procs.contains(&number)) {
            continue;
        }
        let Some(data) = budget.data(doc, stream) else {
            return Err(unreadable("A form or pattern or glyph procedure"));
        };
        let own = doc.dict_of(&stream.dict, "Resources");
        let names = Names {
            visibility: &visibility,
            own,
            anywhere_property: &anywhere_property,
            anywhere_xobject: &anywhere_xobject,
        };
        let cut = hidden_ranges(doc, &data, &names);
        if !cut.is_empty() {
            planned.push((Target::Stream(number), cut_bytes(&data, cut)));
        }
    }
    let cuts = planned.len();
    for (target, data) in planned {
        match target {
            Target::Page(number) => replace_contents(doc, number, &data),
            Target::Stream(number) => {
                if let Some(shared) = doc.get(number)
                    && let Object::Stream(stream) = &*shared
                {
                    set_data(doc, number, stream, &data);
                }
            }
        }
    }
    // The forms and pictures whose Do went are still named in the resources.
    if cuts > 0 {
        crate::resources::run(doc, budget);
    }
    remove_annotations(doc, &mut |doc, annotation| {
        annotation_hidden(doc, &visibility, annotation)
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
    Ok(hidden.len())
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
