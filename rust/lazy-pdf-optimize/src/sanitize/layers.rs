//! Layers that are off in the default view. Their content is cut out of the streams, found by the marked content
//! (/OC BDC ... EMC) and the /OC of images and forms, and then the groups themselves are removed from the file.

use std::collections::{HashMap, HashSet};

use lazy_pdf_annots::layers;
use lazy_pdf_fonts::{ContentOperation, OptionalContent, parse_content};
use lazy_pdf_syntax::{Dict, Document, Name, Object, Problem, ReadError};
use lazy_pdf_text::LayerVisibility;

use crate::budget::Budget;
use crate::graph::{detach, objects};
use crate::locate::{Loc, Node};
use crate::locate::{catalog, each_located, page_resources};
use crate::sanitize::data::remove_annotations;
use crate::sanitize::{page_data, replace_contents, set_data};
use crate::walk::is_form;

const MAX_MEMBERS: usize = 100_000;

// The resource dictionaries a stream's content runs in: its own, or when it has none the ones of the pages, forms and fonts
// that use it. A name means a hidden layer only if it does in every one of them.
// The names of property lists and of XObjects that mean a hidden layer in some resource dictionary.
type HiddenNames = (HashSet<Vec<u8>>, HashSet<Vec<u8>>);

struct Names<'a> {
    visibility: &'a LayerVisibility,
    contexts: Vec<Dict>,
    // For a stream that nobody is known to use: the names that mean a hidden layer somewhere in the file.
    unused: Option<&'a HiddenNames>,
}

enum Verdict {
    Hidden,
    Visible,
    Mixed,
}

fn hidden_entry(doc: &mut Document, visibility: &LayerVisibility, entry: &Object) -> bool {
    optional_content(doc, entry).is_some_and(|group| visibility.is_hidden(&group))
}

impl Names<'_> {
    fn verdict(&self, doc: &mut Document, category: &str, name: &[u8]) -> Verdict {
        // Content that runs nowhere we know of is never taken for visible: a name that is hidden anywhere stops the run.
        if self.contexts.is_empty()
            && let Some((properties, xobjects)) = self.unused
        {
            let known = if category == "Properties" {
                properties
            } else {
                xobjects
            };
            return if known.contains(name) {
                Verdict::Mixed
            } else {
                Verdict::Visible
            };
        }
        let (mut hidden, mut visible) = (0, 0);
        for context in &self.contexts {
            let entry = doc
                .dict_of(context, category)
                .and_then(|t| t.get_bytes(name).cloned());
            let is_hidden = entry.is_some_and(|entry| {
                if category == "Properties" {
                    hidden_entry(doc, self.visibility, &entry)
                } else {
                    xobject_hidden(doc, self.visibility, &entry)
                }
            });
            if is_hidden {
                hidden += 1;
            } else {
                visible += 1;
            }
        }
        match (hidden, visible) {
            (0, _) => Verdict::Visible,
            (_, 0) => Verdict::Hidden,
            _ => Verdict::Mixed,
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

fn mixed() -> ReadError {
    ReadError::new(
        Problem::Unsupported,
        "A form, pattern or glyph procedure with no resources of its own is used where the same name means a hidden layer and where it does not, so its hidden layers could not be cut out; nothing was removed.",
    )
}

fn no_caller() -> ReadError {
    ReadError::new(
        Problem::Unsupported,
        "A stream with no resources of its own that no page, form or font is known to use names a hidden layer, so its hidden layers could not be cut out; nothing was removed.",
    )
}

// What a name that is not plainly hidden or visible stops the run with.
fn refusal(names: &Names) -> ReadError {
    if names.contexts.is_empty() {
        no_caller()
    } else {
        mixed()
    }
}

// The byte ranges of content that is on a hidden layer: marked content up to its end, and pictures and forms drawn.
fn hidden_ranges(
    doc: &mut Document,
    data: &[u8],
    names: &Names,
) -> Result<Vec<(usize, usize)>, ReadError> {
    let operations = parse_content(data);
    let mut cut: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < operations.len() {
        let op: &ContentOperation = &operations[at];
        let mut hidden = false;
        match op.operator.as_str() {
            "BDC" => {
                if let (Some(Object::Name(tag)), Some(Object::Name(name))) =
                    (op.operands.first(), op.operands.get(1))
                    && tag.is("OC")
                {
                    match names.verdict(doc, "Properties", name.as_bytes()) {
                        Verdict::Hidden => hidden = true,
                        Verdict::Mixed => return Err(refusal(names)),
                        Verdict::Visible => {}
                    }
                }
            }
            "Do" => {
                if let Some(Object::Name(name)) = op.operands.first() {
                    match names.verdict(doc, "XObject", name.as_bytes()) {
                        Verdict::Hidden => cut.push((op.start, op.end)),
                        Verdict::Mixed => return Err(refusal(names)),
                        Verdict::Visible => {}
                    }
                }
            }
            _ => {}
        }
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
    Ok(cut)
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

enum Fate {
    Keep,
    Remove,
    // The annotation stays, with this as its /AP: the appearances on a hidden layer are gone from it.
    Trim(Dict),
}

// What becomes of an annotation: it goes when it draws on a hidden layer, itself or through the appearance it shows now
// (/N, or the state of /N that /AS names); an appearance on a hidden layer that it does not show now is only taken out.
fn annotation_fate(doc: &mut Document, visibility: &LayerVisibility, annotation: &Dict) -> Fate {
    if annotation
        .get("OC")
        .is_some_and(|entry| hidden_entry(doc, visibility, entry))
    {
        return Fate::Remove;
    }
    let Some(ap) = doc.dict_of(annotation, "AP") else {
        return Fate::Keep;
    };
    let shown = doc.name_of(annotation, "AS");
    let mut changed = false;
    let mut trimmed = Dict::new();
    for (key, value) in ap.live_entries() {
        let Some(found) = doc.resolve(value).map(|v| v.into_shared()) else {
            trimmed.add(key.clone(), value.clone());
            continue;
        };
        match &*found {
            Object::Stream(_) => {
                if xobject_hidden(doc, visibility, value) {
                    if key.is("N") {
                        return Fate::Remove;
                    }
                    changed = true;
                } else {
                    trimmed.add(key.clone(), value.clone());
                }
            }
            Object::Dict(states) => {
                let mut kept = Dict::new();
                let mut dropped = false;
                for (state, entry) in states.live_entries() {
                    if xobject_hidden(doc, visibility, entry) {
                        if key.is("N") && shown.as_deref() == Some(state.as_bytes()) {
                            return Fate::Remove;
                        }
                        dropped = true;
                    } else {
                        kept.add(Name(state.0.clone()), entry.clone());
                    }
                }
                if dropped {
                    changed = true;
                    if !kept.is_empty() || key.is("N") {
                        trimmed.add(key.clone(), Object::Dict(kept));
                    }
                } else {
                    trimmed.add(key.clone(), value.clone());
                }
            }
            _ => trimmed.add(key.clone(), value.clone()),
        }
    }
    if changed {
        Fate::Trim(trimmed)
    } else {
        Fate::Keep
    }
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

    // The resource dictionaries of pages, forms, patterns and Type 3 fonts, and which streams each of them lists.
    let mut owners: Vec<Dict> = Vec::new();
    let mut callers: HashMap<u32, Vec<Dict>> = HashMap::new();
    let mut font_callers: HashMap<u32, Vec<Dict>> = HashMap::new();
    let mut glyph_procs: HashSet<u32> = HashSet::new();
    let pages = doc.pages();
    let mut page_contexts: Vec<Option<Dict>> = Vec::new();
    for page in pages.iter() {
        let own = page_resources(doc, page.reference.number).map(|(_, d)| d);
        if let Some(own) = &own {
            owners.push(own.clone());
        }
        page_contexts.push(own);
    }
    let mut type3: Vec<(Loc, Dict)> = Vec::new();
    for (number, value) in objects(doc) {
        if let Object::Stream(stream) = &*value
            && let Some(own) = doc.dict_of(&stream.dict, "Resources")
        {
            owners.push(own);
        }
        each_located(number, &value, &mut |d, loc| {
            if d.contains_key("CharProcs") {
                type3.push((loc.clone(), d.clone()));
            }
        });
    }
    for (_, font) in &type3 {
        if let Some(own) = doc.dict_of(font, "Resources") {
            owners.push(own);
        }
    }
    for context in &owners {
        for category in ["XObject", "Pattern"] {
            if let Some(table) = doc.dict_of(context, category) {
                for (_, entry) in table.live_entries() {
                    if let Object::Ref(r) = entry {
                        callers.entry(r.number).or_default().push(context.clone());
                    }
                }
            }
        }
        // A soft mask's group runs in the resources of the content that sets the state, and a font a state names is
        // used by it.
        if let Some(table) = doc.dict_of(context, "ExtGState") {
            for (_, entry) in table.live_entries() {
                let Some(Object::Dict(state)) = doc
                    .resolve(entry)
                    .map(|v| v.into_shared())
                    .as_deref()
                    .cloned()
                else {
                    continue;
                };
                if let Some(mask) = doc.dict_of(&state, "SMask")
                    && let Some(Object::Ref(group)) = mask.get("G")
                {
                    callers
                        .entry(group.number)
                        .or_default()
                        .push(context.clone());
                }
                if let Some(Object::Array(pair)) = doc
                    .lookup(&state, "Font")
                    .map(|v| v.into_shared())
                    .as_deref()
                    && let Some(Object::Ref(font)) = pair.first()
                {
                    font_callers
                        .entry(font.number)
                        .or_default()
                        .push(context.clone());
                }
            }
        }
        if let Some(table) = doc.dict_of(context, "Font") {
            for (_, entry) in table.live_entries() {
                match entry {
                    Object::Ref(r) => font_callers
                        .entry(r.number)
                        .or_default()
                        .push(context.clone()),
                    // A glyph procedure of a font written in place runs in the font's resources, or in the table's owner's.
                    Object::Dict(font) => {
                        let used = doc
                            .dict_of(font, "Resources")
                            .unwrap_or_else(|| context.clone());
                        if let Some(procs) = doc.dict_of(font, "CharProcs") {
                            for (_, proc) in procs.live_entries() {
                                if let Object::Ref(r) = proc {
                                    callers.entry(r.number).or_default().push(used.clone());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    // The appearances of an annotation run in the resources of the page that has it.
    for (page, context) in pages.iter().zip(&page_contexts) {
        let Some(context) = context else { continue };
        let dict = page.dict(doc);
        let Some(Object::Array(annots)) = doc
            .lookup(&dict, "Annots")
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            continue;
        };
        for item in &annots {
            let Some(Object::Dict(annotation)) = doc
                .resolve(item)
                .map(|v| v.into_shared())
                .as_deref()
                .cloned()
            else {
                continue;
            };
            // A widget's icons are drawn in the resources of the page too.
            if let Some(mark) = doc.dict_of(&annotation, "MK") {
                for key in ["I", "RI", "IX"] {
                    if let Some(Object::Ref(icon)) = mark.get(key) {
                        callers
                            .entry(icon.number)
                            .or_default()
                            .push(context.clone());
                    }
                }
            }
            let Some(ap) = doc.dict_of(&annotation, "AP") else {
                continue;
            };
            for (_, value) in ap.live_entries() {
                let entries: Vec<Object> =
                    match doc.resolve(value).map(|v| v.into_shared()).as_deref() {
                        Some(Object::Dict(states)) => {
                            states.live_entries().map(|(_, v)| v.clone()).collect()
                        }
                        _ => vec![value.clone()],
                    };
                for entry in entries {
                    if let Object::Ref(r) = entry {
                        callers.entry(r.number).or_default().push(context.clone());
                    }
                }
            }
        }
    }
    for (loc, font) in &type3 {
        let own = doc.dict_of(font, "Resources");
        let used: Vec<Dict> = match own {
            Some(own) => vec![own],
            None if loc.path.is_empty() => {
                font_callers.get(&loc.number).cloned().unwrap_or_default()
            }
            None => Vec::new(),
        };
        if let Some(procs) = doc.dict_of(font, "CharProcs") {
            for (_, proc) in procs.live_entries() {
                if let Object::Ref(r) = proc {
                    glyph_procs.insert(r.number);
                    if loc.path.is_empty() || doc.dict_of(font, "Resources").is_some() {
                        callers
                            .entry(r.number)
                            .or_default()
                            .extend(used.iter().cloned());
                    }
                }
            }
        }
    }

    // The names that mean a hidden layer somewhere, which decide what to do with a stream that has no known user.
    let mut anywhere: HiddenNames = (HashSet::new(), HashSet::new());
    for context in &owners {
        if let Some(properties) = doc.dict_of(context, "Properties") {
            for (key, entry) in properties.live_entries() {
                if hidden_entry(doc, &visibility, entry) {
                    anywhere.0.insert(key.as_bytes().to_vec());
                }
            }
        }
        if let Some(xobjects) = doc.dict_of(context, "XObject") {
            for (key, entry) in xobjects.live_entries() {
                if xobject_hidden(doc, &visibility, entry) {
                    anywhere.1.insert(key.as_bytes().to_vec());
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
    for (page, context) in pages.iter().zip(&page_contexts) {
        let data = page_data(doc, page, budget)?;
        let names = Names {
            visibility: &visibility,
            contexts: context.iter().cloned().collect(),
            unused: None,
        };
        let cut = hidden_ranges(doc, &data, &names)?;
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
        let contexts = match doc.dict_of(&stream.dict, "Resources") {
            Some(own) => vec![own],
            None => callers.get(&number).cloned().unwrap_or_default(),
        };
        let names = Names {
            visibility: &visibility,
            contexts,
            unused: Some(&anywhere),
        };
        let cut = hidden_ranges(doc, &data, &names)?;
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
    remove_annotations(doc, &mut |doc, annotation, number| {
        match annotation_fate(doc, &visibility, annotation) {
            Fate::Keep => false,
            Fate::Remove => true,
            Fate::Trim(ap) => match number {
                Some(n) => {
                    Node {
                        loc: Loc::object(n),
                        dict: Dict::new(),
                    }
                    .edit(doc, |d| {
                        d.insert("AP", Object::Dict(ap));
                    });
                    false
                }
                // An annotation written in place cannot be changed from here; it goes.
                None => true,
            },
        }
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
