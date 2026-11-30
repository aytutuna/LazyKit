//! Burns annotation appearances into the page content (ISO 32000-1 12.5.5) and takes the annotations out of the
//! page. Hidden annotations and those marked NoView have no appearance on screen and are left alone, as are
//! annotations without an appearance stream.

use std::collections::HashSet;

use lazy_pdf_fonts::{ContentWriter, Matrix, parse_content};
use lazy_pdf_syntax::{Dict, Document, Object, Page, Rect, Ref, Stream};
use lazy_pdf_text::PageGeometry;

use crate::annotation::{self, Annotation, AnnotationType, flags};
use crate::util;

/// What "all" means: every kind that only shows something. Links, form widgets, popups, attachments and redaction
/// marks do more than that and have to be named to be flattened.
pub fn default_types() -> HashSet<AnnotationType> {
    use AnnotationType::*;
    [
        Text, FreeText, Line, Square, Circle, Polygon, PolyLine, Highlight, Underline, Squiggly,
        StrikeOut, Stamp, Caret, Ink, Other,
    ]
    .into_iter()
    .collect()
}

/// Flattens the annotations of every page; the number burned in.
pub fn flatten_all(doc: &mut Document, types: Option<&HashSet<AnnotationType>>) -> usize {
    let pages = doc.pages();
    let types = types.cloned().unwrap_or_else(default_types);
    pages
        .iter()
        .map(|page| flatten(doc, page, &|a| types.contains(&a.kind)))
        .sum()
}

fn hidden_layers(doc: &mut Document) -> HashSet<u32> {
    let mut off = HashSet::new();
    let Some(catalog) = doc.catalog().and_then(|c| c.as_dict().cloned()) else {
        return off;
    };
    if let Some(properties) = util::dict(doc, &catalog, "OCProperties")
        && let Some(default) = util::dict(doc, &properties, "D")
        && let Some(items) = util::array(doc, &default, "OFF")
    {
        for item in items {
            if let Object::Ref(r) = item {
                off.insert(r.number);
            }
        }
    }
    off
}

struct Drawn {
    annotation: Annotation,
    form: Ref,
    stream: Stream,
}

fn appearance(doc: &mut Document, annotation: &Dict) -> Option<(Ref, Stream)> {
    let ap = util::dict(doc, annotation, "AP")?;
    let normal = ap.get("N")?.clone();
    let mut value = normal.clone();
    let shared = doc.resolve(&normal)?.into_shared();
    if let Object::Dict(states) = &*shared {
        let state = util::name(doc, annotation, "AS")?;
        value = states.get(&state)?.clone();
    }
    let shared = doc.resolve(&value)?.into_shared();
    let Object::Stream(stream) = &*shared else {
        return None;
    };
    let reference = match value {
        Object::Ref(r) => r,
        _ if stream.number > 0 => Ref {
            number: stream.number,
            generation: stream.generation,
        },
        _ => return None,
    };
    Some((reference, stream.clone()))
}

fn numbers6(doc: &mut Document, stream: &Stream) -> [f64; 6] {
    let m = util::numbers(doc, stream.dict.get("Matrix"));
    if m.len() >= 6 {
        [m[0], m[1], m[2], m[3], m[4], m[5]]
    } else {
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
    }
}

// The algorithm of 12.5.5: the form's box through its matrix, then fitted to /Rect.
fn placement(doc: &mut Document, form: &Stream, rect: &Rect) -> [f64; 6] {
    let bbox = form
        .dict
        .get("BBox")
        .and_then(|b| doc.rect(b))
        .unwrap_or(Rect::new(0.0, 0.0, rect.width(), rect.height()));
    let m = numbers6(doc, form);
    let corners = [
        (bbox.left, bbox.bottom),
        (bbox.right, bbox.bottom),
        (bbox.left, bbox.top),
        (bbox.right, bbox.top),
    ];
    let points: Vec<(f64, f64)> = corners
        .iter()
        .map(|(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]))
        .collect();
    let left = points.iter().map(|p| p.0).fold(f64::MAX, f64::min);
    let right = points.iter().map(|p| p.0).fold(f64::MIN, f64::max);
    let bottom = points.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    let top = points.iter().map(|p| p.1).fold(f64::MIN, f64::max);
    let (tw, th) = (right - left, top - bottom);
    let sx = if tw > 0.0 { rect.width() / tw } else { 1.0 };
    let sy = if th > 0.0 { rect.height() / th } else { 1.0 };
    [
        sx,
        0.0,
        0.0,
        sy,
        rect.left - left * sx,
        rect.bottom - bottom * sy,
    ]
}

// NoRotate (12.5.3): the appearance stays upright on the shown page, at its natural size, with the corner of the
// rectangle that is shown top left kept where it is.
fn upright(doc: &mut Document, form: &Stream, rect: &Rect, page: &Page) -> [f64; 6] {
    let bbox = form
        .dict
        .get("BBox")
        .and_then(|b| doc.rect(b))
        .unwrap_or(Rect::new(0.0, 0.0, rect.width(), rect.height()));
    let m = numbers6(doc, form);
    let matrix = Matrix::new(m[0], m[1], m[2], m[3], m[4], m[5]);
    let natural = matrix.transform_rect(&bbox);
    let geometry = PageGeometry::new(&page.crop_box(doc), page.rotate(doc), page.user_unit(doc));
    let anchor = geometry.rect_to_display(rect);
    let unit = page.user_unit(doc);
    let at = |u: f64, v: f64| {
        geometry.to_user(
            anchor.x + (u - natural.left) * unit,
            anchor.y + (natural.top - v) * unit,
        )
    };
    let origin = at(natural.left, natural.bottom);
    let right = at(natural.left + 1.0, natural.bottom);
    let up = at(natural.left, natural.bottom + 1.0);
    let (a, b) = (right.0 - origin.0, right.1 - origin.1);
    let (c, d) = (up.0 - origin.0, up.1 - origin.1);
    [
        a,
        b,
        c,
        d,
        origin.0 - a * natural.left - c * natural.bottom,
        origin.1 - b * natural.left - d * natural.bottom,
    ]
}

// The page's own /Resources dictionary, made if the page has none: an inherited one is copied onto the page first
// (ISO 32000-1 7.8.3), so adding to it leaves the other pages alone.
fn page_resources(doc: &mut Document, page: &Page, page_dict: &Dict) -> (Dict, Option<u32>) {
    match page_dict.get("Resources") {
        Some(Object::Ref(r)) => match util::resolve_dict(doc, &Object::Ref(*r)) {
            Some(d) => (d, Some(r.number)),
            None => (Dict::new(), None),
        },
        Some(Object::Dict(d)) => (d.clone(), None),
        _ => (page.resources(doc).unwrap_or_default(), None),
    }
}

/// Wraps the page's own content in q ... Q, closing any q it left open, so that nothing it left in the graphics
/// state reaches the annotations.
fn surround(doc: &mut Document, page: &Page, page_dict: &Dict, annotations: Vec<u8>) {
    let mut open = 0usize;
    for operation in parse_content(&page.contents(doc)) {
        match operation.operator.as_str() {
            "q" => open += 1,
            "Q" if open > 0 => open -= 1,
            _ => {}
        }
    }
    let mut tail_bytes = "Q\n".repeat(open.min(256)).into_bytes();
    tail_bytes.extend_from_slice(b"Q\n");
    tail_bytes.extend_from_slice(&annotations);
    let head = doc.add(Object::Stream(Stream::in_memory(
        Dict::new(),
        b"q\n".to_vec(),
    )));
    let tail = doc.add(Object::Stream(Stream::in_memory(Dict::new(), tail_bytes)));
    let (Ok(head), Ok(tail)) = (head, tail) else {
        return;
    };
    let mut items = vec![Object::Ref(head)];
    if let Some(existing) = page_dict.get("Contents") {
        match doc.resolve(existing).map(|v| v.into_shared()).as_deref() {
            Some(Object::Array(list)) => items.extend(list.iter().cloned()),
            Some(Object::Stream(_)) => items.push(existing.clone()),
            _ => {}
        }
    }
    items.push(Object::Ref(tail));
    util::edit(doc, page.reference.number, |d| {
        d.insert("Contents", Object::Array(items))
    });
}

/// Flattens the annotations of the page that `include` picks and returns how many were burned in. Their popups and
/// replies go with them.
pub fn flatten(doc: &mut Document, page: &Page, include: &dyn Fn(&Annotation) -> bool) -> usize {
    let all = annotation::read_page(doc, page);
    let off = hidden_layers(doc);
    let mut drawn: Vec<Drawn> = Vec::new();
    for a in &all {
        if !include(a) || a.has(flags::HIDDEN) || a.has(flags::NO_VIEW) {
            continue;
        }
        // What a hidden layer holds is not on show, so it is not burned in.
        if let Some(Object::Ref(group)) = a.dict.get("OC")
            && off.contains(&group.number)
        {
            continue;
        }
        if let Some((form, stream)) = appearance(doc, &a.dict) {
            drawn.push(Drawn {
                annotation: a.clone(),
                form,
                stream,
            });
        }
    }
    if drawn.is_empty() {
        return 0;
    }
    let page_dict = page.dict(doc);
    let (mut resources, holder) = page_resources(doc, page, &page_dict);
    let mut content = ContentWriter::new();
    let mut forms = util::ResourceAdder::new(doc, &resources, "XObject");
    for d in &drawn {
        if !d.stream.dict.contains_key("Subtype") {
            util::edit(doc, d.form.number, |s| {
                s.insert("Subtype", Object::name("Form"))
            });
        }
        let name = forms.add(Object::Ref(d.form), "Fm");
        let turned = d.annotation.has(flags::NO_ROTATE) && page.rotate(doc) != 0;
        let matrix = if turned {
            upright(doc, &d.stream, &d.annotation.rect, page)
        } else {
            placement(doc, &d.stream, &d.annotation.rect)
        };
        content.paint_placed(&name, matrix);
    }
    forms.finish(doc, &mut resources);
    match holder {
        Some(number) => {
            util::edit(doc, number, |d| *d = resources);
        }
        None => {
            util::edit(doc, page.reference.number, |d| {
                d.insert("Resources", Object::Dict(resources))
            });
        }
    }
    surround(doc, page, &page_dict, content.into_bytes());

    let mut numbers: HashSet<u32> = drawn.iter().filter_map(|d| d.annotation.number).collect();
    let mut gone: HashSet<u32> = numbers.clone();
    // Popups and replies of a flattened annotation, replies of replies included.
    let mut grew = true;
    while grew {
        grew = false;
        for a in &all {
            let Some(number) = a.number else {
                continue;
            };
            let child = (a.kind == AnnotationType::Popup
                && matches!(a.dict.get("Parent"), Some(Object::Ref(p)) if numbers.contains(&p.number)))
                || a.in_reply_to.is_some_and(|r| numbers.contains(&r));
            if child && gone.insert(number) {
                grew = true;
                numbers.insert(number);
            }
        }
    }
    let fresh = page.dict(doc);
    if let Some(annots) = util::array(doc, &fresh, "Annots") {
        let kept: Vec<Object> = annots
            .into_iter()
            .filter(|i| !matches!(i, Object::Ref(r) if gone.contains(&r.number)))
            .collect();
        match fresh.get("Annots") {
            Some(Object::Ref(r)) => {
                let target = r.number;
                if let Some(slot) = doc.get_mut(target) {
                    *slot = Object::Array(kept);
                }
            }
            _ => {
                util::edit(doc, page.reference.number, |d| {
                    d.insert("Annots", Object::Array(kept))
                });
            }
        }
    }
    for number in &numbers {
        doc.delete(*number);
    }
    drawn.len()
}
