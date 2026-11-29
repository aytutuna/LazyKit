//! The values of a form as an FDF file (ISO 32000-1 12.7.7) and as CSV, and flattening.

use std::collections::HashSet;

use lazy_pdf_annots::fdf::{FdfField, FdfFile};
use lazy_pdf_annots::flatten::flatten as flatten_page;
use lazy_pdf_annots::{pdf_text, util};
use lazy_pdf_syntax::{Document, Object};

use crate::csv;
use crate::fill::{FormError, catalog_number};
use crate::model::{Field, FieldKind, Form, flag};

thread_local! {
    static ARRAY_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times flattening on this thread has filtered an array, for tests that bound the work.
pub fn array_passes() -> usize {
    ARRAY_PASSES.with(std::cell::Cell::get)
}

fn count_pass() {
    ARRAY_PASSES.with(|c| c.set(c.get() + 1));
}

// The nesting stays as deep as the FDF reader reads; the rest of a longer name is kept as one part, so the name joins
// back whole.
const MAX_FDF_PARTS: usize = 32;

struct Node {
    name: String,
    children: Vec<Node>,
    value: Option<Object>,
}

impl Node {
    fn child(&mut self, part: &str) -> &mut Node {
        match self.children.iter().position(|c| c.name == part) {
            Some(i) => &mut self.children[i],
            None => {
                self.children.push(Node {
                    name: part.to_string(),
                    children: Vec::new(),
                    value: None,
                });
                self.children.last_mut().unwrap()
            }
        }
    }

    fn into_field(self) -> FdfField {
        FdfField {
            name: self.name,
            value: self.value,
            kids: self.children.into_iter().map(Node::into_field).collect(),
        }
    }
}

fn splitn_dots(name: &str, max: usize) -> Vec<&str> {
    name.splitn(max, '.').collect()
}

impl Form {
    /// The field values as an FDF file. Buttons, signatures and fields marked no-export are left out; a name two
    /// fields share is written once. A name with periods becomes nested fields.
    pub fn export_fdf(&self, file_name: Option<&str>) -> FdfFile {
        let mut root = Node {
            name: String::new(),
            children: Vec::new(),
            value: None,
        };
        for index in self.exported() {
            let field = &self.fields[index];
            let mut node = &mut root;
            for part in splitn_dots(&field.name, MAX_FDF_PARTS) {
                node = node.child(part);
            }
            node.value = Some(fdf_value(field));
        }
        FdfFile {
            file_name: file_name.map(String::from),
            fields: root.children.into_iter().map(Node::into_field).collect(),
        }
    }

    /// The values as a two-line CSV text: the field names, then what they hold. Check boxes and radio groups give
    /// their export value or Off, a list with several choices joins them with "; ".
    pub fn export_csv(&self) -> String {
        let fields: Vec<&Field> = self
            .exported()
            .into_iter()
            .map(|i| &self.fields[i])
            .collect();
        let names: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
        let values: Vec<String> = fields.iter().map(|f| csv_value(f)).collect();
        csv::write(&[names, values])
    }

    fn exported(&self) -> Vec<usize> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut list = Vec::new();
        for (i, f) in self.fields.iter().enumerate() {
            if matches!(f.kind, FieldKind::PushButton | FieldKind::Signature)
                || f.has(flag::NO_EXPORT)
            {
                continue;
            }
            if seen.insert(&f.name) {
                list.push(i);
            }
        }
        list
    }

    /// Draws the fields whose appearance is missing, or all of them under /NeedAppearances. A field no font can draw
    /// fails the call with the document as it was.
    pub fn regenerate_stale(
        &mut self,
        doc: &mut Document,
        fields: &[usize],
    ) -> Result<(), FormError> {
        if doc.has_xfa() && self.fields.is_empty() {
            return Err(FormError::DynamicXfa);
        }
        let stale = self.need_appearances(doc);
        let mut todo = Vec::new();
        for &index in fields {
            let field = &self.fields[index];
            if field.kind == FieldKind::Signature || field.number.is_none() {
                continue;
            }
            let all_drawn = field.widgets.iter().all(|w| {
                w.number
                    .and_then(|n| doc.get(n).as_deref().and_then(|o| o.as_dict()).cloned())
                    .and_then(|d| util::dict(doc, &d, "AP"))
                    .is_some_and(|ap| ap.contains_key("N"))
            });
            if stale || !all_drawn {
                todo.push(index);
            }
        }
        // One pass for all of them; a field no font can draw fails the whole call before anything is changed.
        if !todo.is_empty() {
            self.regenerate(doc, Some(&todo))?;
        }
        Ok(())
    }

    /// Burns the widgets of the fields (all fields when none) into their pages' content as the annotation flattener
    /// does (ISO 32000-1 12.5.5), takes the fields out of the form, and removes /AcroForm when none is left. A widget
    /// that is hidden shows nothing and is dropped without a trace. A field whose appearance is missing, or all of
    /// them when /NeedAppearances is set, is drawn first from its value. If one of them cannot be drawn (no form font
    /// shows its text) the call fails with `FormError::NoFont` and the document is left as it was; the reference burns
    /// such a field as it is. Returns the number of widgets burned in.
    pub fn flatten(
        &mut self,
        doc: &mut Document,
        fields: Option<&[usize]>,
    ) -> Result<usize, FormError> {
        if doc.has_xfa() && self.fields.is_empty() {
            return Err(FormError::DynamicXfa);
        }
        if fields.is_some_and(|f| f.iter().any(|i| *i >= self.fields.len())) {
            return Err(FormError::NotAField);
        }
        let chosen: Vec<usize> = fields
            .map(<[usize]>::to_vec)
            .unwrap_or_else(|| (0..self.fields.len()).collect());
        self.regenerate_stale(doc, &chosen)?;

        // The fields as they stand after the drawing.
        let chosen_numbers: Vec<Option<u32>> =
            chosen.iter().map(|i| self.fields[*i].number).collect();
        let current: Vec<Field> = chosen
            .iter()
            .map(|i| {
                self.fields[*i]
                    .number
                    .and_then(|n| self.index_of_number(n))
                    .map_or_else(|| self.fields[*i].clone(), |c| self.fields[c].clone())
            })
            .collect();
        let widgets: HashSet<u32> = current
            .iter()
            .flat_map(|f| f.widgets.iter().filter_map(|w| w.number))
            .collect();
        let mut burned = 0;
        let pages = doc.pages();
        for page in pages.iter() {
            burned += flatten_page(doc, page, &|a| {
                a.number.is_some_and(|n| widgets.contains(&n))
            });
        }
        take_from_pages(doc, &widgets);
        remove_fields(doc, &current);
        let chosen_set: HashSet<u32> = chosen_numbers.iter().flatten().copied().collect();
        let all = self
            .fields
            .iter()
            .all(|f| f.number.is_some_and(|n| chosen_set.contains(&n)));
        if all {
            let had_xfa = doc.has_xfa();
            if let Some(root) = catalog_number(doc) {
                util::edit(doc, root, |d| {
                    d.remove("AcroForm");
                });
            }
            self.xfa_removed |= had_xfa;
        } else {
            self.drop_xfa(doc);
        }
        self.refresh(doc);
        Ok(burned)
    }
}

fn fdf_value(field: &Field) -> Object {
    match field.kind {
        FieldKind::CheckBox | FieldKind::Radio => match field.value.as_deref() {
            None | Some("Off") => Object::name("Off"),
            Some(value) => {
                let state = field
                    .widgets
                    .iter()
                    .find(|w| w.export.as_deref() == Some(value))
                    .and_then(|w| w.on_state.clone())
                    .unwrap_or_else(|| value.to_string());
                Object::name(&state)
            }
        },
        FieldKind::ListBox if field.has(flag::MULTI_SELECT) => Object::Array(
            field
                .selected
                .iter()
                .map(|s| Object::String(pdf_text::to_object(s)))
                .collect(),
        ),
        FieldKind::ComboBox | FieldKind::ListBox => Object::String(pdf_text::to_object(
            field.selected.first().map_or("", String::as_str),
        )),
        _ => Object::String(pdf_text::to_object(field.value.as_deref().unwrap_or(""))),
    }
}

fn csv_value(field: &Field) -> String {
    match field.kind {
        FieldKind::ListBox => field.selected.join("; "),
        _ => field.value.clone().unwrap_or_default(),
    }
}

fn take_from_pages(doc: &mut Document, widgets: &HashSet<u32>) {
    let pages = doc.pages();
    for page in pages.iter() {
        remove_ref_from_array(doc, page.reference.number, "Annots", widgets);
    }
}

// Takes the reference out of the array under `key` of the object, whether the array is written there or is an
// object of its own.
fn remove_ref_from_array(doc: &mut Document, holder: u32, key: &str, targets: &HashSet<u32>) {
    count_pass();
    let Some(dict) = doc
        .get(holder)
        .as_deref()
        .and_then(|o| o.as_dict())
        .cloned()
    else {
        return;
    };
    match dict.get(key) {
        Some(Object::Array(items)) => {
            let kept: Vec<Object> = items
                .iter()
                .filter(|i| !matches!(i, Object::Ref(r) if targets.contains(&r.number)))
                .cloned()
                .collect();
            util::edit(doc, holder, |d| d.insert(key, Object::Array(kept)));
        }
        Some(Object::Ref(r)) => {
            let number = r.number;
            if let Some(Object::Array(items)) = doc.get(number).as_deref().cloned() {
                let kept: Vec<Object> = items
                    .into_iter()
                    .filter(|i| !matches!(i, Object::Ref(r) if targets.contains(&r.number)))
                    .collect();
                if let Some(slot) = doc.get_mut(number) {
                    *slot = Object::Array(kept);
                }
            }
        }
        _ => {}
    }
}

fn array_len(doc: &mut Document, holder: u32, key: &str) -> Option<usize> {
    let dict = doc
        .get(holder)
        .as_deref()
        .and_then(|o| o.as_dict())
        .cloned()?;
    util::array(doc, &dict, key).map(|a| a.len())
}

fn parent_of(field_dict: &lazy_pdf_syntax::Dict) -> Option<u32> {
    match field_dict.get("Parent") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    }
}

// Takes the fields out with their widgets, and the parents they leave empty. Each array is filtered once, whatever the
// number of fields.
fn remove_fields(doc: &mut Document, fields: &[Field]) {
    let mut numbers: HashSet<u32> = HashSet::new();
    for field in fields {
        for widget in &field.widgets {
            if let Some(n) = widget.number
                && Some(n) != field.number
            {
                doc.delete(n);
            }
        }
        if let Some(n) = field.number {
            numbers.insert(n);
        }
    }
    remove_from_acro(doc, "CO", &numbers);
    let mut by_parent: std::collections::BTreeMap<Option<u32>, HashSet<u32>> = Default::default();
    for field in fields {
        if let Some(n) = field.number {
            by_parent
                .entry(parent_of(&field.dict))
                .or_default()
                .insert(n);
        }
    }
    detach(doc, by_parent.iter());
    for n in &numbers {
        doc.delete(*n);
    }
    // A parent left without kids goes too, and so on up.
    let mut parents: Vec<u32> = by_parent.keys().flatten().copied().collect();
    for _ in 0..32 {
        let mut doomed: Vec<(u32, Option<u32>)> = Vec::new();
        parents.sort_unstable();
        parents.dedup();
        for &p in &parents {
            if array_len(doc, p, "Kids") == Some(0) {
                let up = doc
                    .get(p)
                    .as_deref()
                    .and_then(|o| o.as_dict())
                    .and_then(parent_of);
                doomed.push((p, up));
            }
        }
        if doomed.is_empty() {
            break;
        }
        let mut grouped: std::collections::BTreeMap<Option<u32>, HashSet<u32>> = Default::default();
        for (p, up) in &doomed {
            grouped.entry(*up).or_default().insert(*p);
        }
        detach(doc, grouped.iter());
        for (p, _) in &doomed {
            doc.delete(*p);
        }
        parents = grouped.keys().flatten().copied().collect();
    }
}

// Takes each set of numbers out of the /Kids of its parent, or out of the /Fields of the form when it has none.
fn detach<'a>(
    doc: &mut Document,
    groups: impl Iterator<Item = (&'a Option<u32>, &'a HashSet<u32>)>,
) {
    for (parent, set) in groups {
        match parent {
            Some(p) => remove_ref_from_array(doc, *p, "Kids", set),
            None => remove_from_acro(doc, "Fields", set),
        }
    }
}

// Takes the reference out of an array of the AcroForm (/Fields, /CO), whether the form is an object of its own or
// written inside the catalog, and the array written in it or an object of its own.
fn remove_from_acro(doc: &mut Document, key: &str, targets: &HashSet<u32>) {
    count_pass();
    let Some(root) = catalog_number(doc) else {
        return;
    };
    let entry = doc
        .get(root)
        .as_deref()
        .and_then(|o| o.as_dict())
        .and_then(|d| d.get("AcroForm").cloned());
    match entry {
        Some(Object::Ref(r)) => remove_ref_from_array(doc, r.number, key, targets),
        Some(Object::Dict(acro)) => match acro.get(key) {
            Some(Object::Array(_)) => {
                util::edit_path(doc, root, &["AcroForm"], |a| {
                    if let Some(Object::Array(items)) = a.get(key).cloned() {
                        let kept = items
                            .into_iter()
                            .filter(|i| !matches!(i, Object::Ref(r) if targets.contains(&r.number)))
                            .collect();
                        a.insert(key, Object::Array(kept));
                    }
                });
            }
            Some(Object::Ref(r)) => {
                let number = r.number;
                if let Some(Object::Array(items)) = doc.get(number).as_deref().cloned() {
                    let kept = items
                        .into_iter()
                        .filter(|i| !matches!(i, Object::Ref(r) if targets.contains(&r.number)))
                        .collect();
                    if let Some(slot) = doc.get_mut(number) {
                        *slot = Object::Array(kept);
                    }
                }
            }
            _ => {}
        },
        _ => {}
    }
}
