//! Adding fields and widgets to a form: where they go and how they look, with an appearance drawn at once.

use std::collections::BTreeSet;

use lazy_pdf_annots::border::BorderStyle;
use lazy_pdf_annots::{pdf_text, util};
use lazy_pdf_syntax::{Dict, Document, Number, Object, Rect, Ref};

use crate::appearance;
use crate::fill::{FormError, catalog_number, parts, prepare};
use crate::model::{FieldKind, FieldOption, Form, flag};

/// A field to add with `Form::add_field`: where it goes and how it looks. Colours are 1, 3 or 4 numbers from 0 to 1;
/// none paints nothing. The flags that name the kind (radio, push button, combo) are set by `kind`.
#[derive(Debug, Clone)]
pub struct FieldSpec {
    pub kind: FieldKind,
    pub name: String,
    pub page_index: usize,
    pub rect: Rect,
    pub value: Option<String>,
    pub default_value: Option<String>,
    /// The choices of a combo or list box.
    pub options: Vec<FieldOption>,
    /// Required, read only, multiline, password, comb, multi-select, editable combo and the like (`flag`).
    pub flags: u32,
    pub max_length: i64,
    pub tooltip: Option<String>,
    /// The name of a font in /DR; Helv is added when the form has none.
    pub font: String,
    /// In points; 0 fits the text to the field.
    pub font_size: f64,
    pub text_color: Vec<f64>,
    pub border_color: Option<Vec<f64>>,
    pub background: Option<Vec<f64>>,
    pub border_width: f64,
    pub border_style: BorderStyle,
    /// 0 left, 1 centred, 2 right.
    pub alignment: i64,
    /// Turns the widget by 0, 90, 180 or 270 degrees (/MK /R).
    pub rotation: i64,
    /// The caption of a push button, or the mark of a check box or radio button (a ZapfDingbats character: 4 check, 8
    /// cross, l circle, n square, u diamond, H star).
    pub caption: Option<String>,
    /// What a check box or the first radio button exports; "Yes" and "Choice1" when none.
    pub export_value: Option<String>,
}

impl FieldSpec {
    pub fn new(kind: FieldKind, name: &str, page_index: usize, rect: Rect) -> FieldSpec {
        FieldSpec {
            kind,
            name: name.to_string(),
            page_index,
            rect,
            value: None,
            default_value: None,
            options: Vec::new(),
            flags: 0,
            max_length: 0,
            tooltip: None,
            font: "Helv".into(),
            font_size: 0.0,
            text_color: vec![0.0],
            border_color: Some(vec![0.0]),
            background: None,
            border_width: 1.0,
            border_style: BorderStyle::Solid,
            alignment: 0,
            rotation: 0,
            caption: None,
            export_value: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AuthorError {
    /// A field name cannot be empty or have an empty part.
    BadName,
    /// The page is not in the file.
    NoPage,
    /// The field needs a rectangle with an area.
    BadRect,
    /// A field of that name, or of a parent or child name, exists.
    NameTaken(String),
    /// The field is not part of the form, or is written inside another object so that nothing names it.
    NotAField,
    /// The file has no object numbers left.
    Full,
    /// The file's permissions do not let the user change its contents.
    Permission,
    Form(FormError),
}

impl From<FormError> for AuthorError {
    fn from(e: FormError) -> Self {
        AuthorError::Form(e)
    }
}

impl std::fmt::Display for AuthorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthorError::BadName => {
                f.write_str("A field name cannot be empty or end with a period.")
            }
            AuthorError::NoPage => f.write_str("The page is not in the file."),
            AuthorError::BadRect => f.write_str("The field needs a rectangle with an area."),
            AuthorError::NameTaken(n) => {
                write!(f, "A field named {n} already exists. Choose another name.")
            }
            AuthorError::NotAField => f.write_str(crate::text::NOT_A_FIELD),
            AuthorError::Full => f.write_str("The file has no object numbers left."),
            AuthorError::Permission => {
                f.write_str("The file does not allow changing its contents.")
            }
            AuthorError::Form(e) => e.fmt(f),
        }
    }
}

// Keys that belong to the widget annotation rather than the field when the two are one dictionary.
const WIDGET_KEYS: [&str; 14] = [
    "Type",
    "Subtype",
    "Rect",
    "F",
    "P",
    "MK",
    "AP",
    "AS",
    "BS",
    "Border",
    "H",
    "A",
    "OC",
    "StructParent",
];
const KIND_FLAGS: u32 = flag::RADIO | flag::PUSH_BUTTON | flag::COMBO;
const MAX_NAME_PARTS: usize = 64;

fn numbers(values: &[f64]) -> Object {
    Object::Array(values.iter().map(|v| Object::real(*v)).collect())
}

fn rect_object(r: &Rect) -> Object {
    numbers(&[r.left, r.bottom, r.right, r.top])
}

fn da_string(font: &str, size: f64, color: &[f64]) -> String {
    let list: Vec<String> = color
        .iter()
        .map(|n| Number::from_f64(*n).text().to_string())
        .collect();
    let op = match color.len() {
        1 => "g",
        4 => "k",
        _ => "rg",
    };
    format!(
        "/{font} {} Tf {} {op}",
        Number::from_f64(size).text(),
        list.join(" ")
    )
}

fn options_object(options: &[FieldOption]) -> Object {
    Object::Array(
        options
            .iter()
            .map(|o| {
                if o.export == o.display {
                    Object::String(pdf_text::to_object(&o.export))
                } else {
                    Object::Array(vec![
                        Object::String(pdf_text::to_object(&o.export)),
                        Object::String(pdf_text::to_object(&o.display)),
                    ])
                }
            })
            .collect(),
    )
}

fn split_name(name: &str) -> Result<Vec<String>, AuthorError> {
    let path: Vec<String> = name.split('.').map(String::from).collect();
    if path.iter().any(String::is_empty) || path.len() > MAX_NAME_PARTS {
        return Err(AuthorError::BadName);
    }
    Ok(path)
}

// The array under `key` of object `holder`, and the object that holds the array when it is not direct.
fn items_of(doc: &mut Document, holder: u32, key: &str) -> (Vec<Object>, Option<u32>) {
    let dict = doc
        .get(holder)
        .as_deref()
        .and_then(|o| o.as_dict())
        .cloned()
        .unwrap_or_default();
    match dict.get(key) {
        Some(Object::Ref(r)) => match doc.get(r.number).as_deref() {
            Some(Object::Array(items)) => (items.clone(), Some(r.number)),
            _ => (Vec::new(), None),
        },
        Some(Object::Array(items)) => (items.clone(), None),
        _ => (Vec::new(), None),
    }
}

// Writes the array back where it was found, or makes it a direct value of the holder.
fn store_items(doc: &mut Document, holder: u32, key: &str, items: Vec<Object>, own: Option<u32>) {
    match own {
        Some(number) => {
            if let Some(slot) = doc.get_mut(number) {
                *slot = Object::Array(items);
            }
        }
        None => {
            util::edit(doc, holder, |d| d.insert(key, Object::Array(items)));
        }
    }
}

fn push_item(doc: &mut Document, holder: u32, key: &str, item: Object) {
    let (mut items, own) = items_of(doc, holder, key);
    items.push(item);
    store_items(doc, holder, key, items, own);
}

impl Form {
    fn require_authoring(&self, doc: &mut Document) -> Result<(), AuthorError> {
        // Table 22: a field is an annotation made by changing the document, so both bits are needed.
        if !lazy_pdf_annots::annotation::can_modify(doc)
            || !lazy_pdf_annots::annotation::can_annotate(doc)
        {
            return Err(AuthorError::Permission);
        }
        if doc.has_xfa() && self.fields.is_empty() {
            return Err(FormError::DynamicXfa.into());
        }
        Ok(())
    }

    // The /AcroForm object, made when the file has none; one written inside the catalog moves to an object of its own.
    fn ensure_acro_form(&self, doc: &mut Document) -> Result<u32, AuthorError> {
        let root = catalog_number(doc).ok_or(AuthorError::NotAField)?;
        let catalog = doc
            .get(root)
            .as_deref()
            .and_then(|o| o.as_dict())
            .cloned()
            .ok_or(AuthorError::NotAField)?;
        if let Some(Object::Ref(r)) = catalog.get("AcroForm")
            && matches!(doc.get(r.number).as_deref(), Some(Object::Dict(_)))
        {
            return Ok(r.number);
        }
        let mut acro = match catalog.get("AcroForm") {
            Some(Object::Dict(d)) => d.clone(),
            _ => {
                let mut d = Dict::new();
                d.insert("Fields", Object::Array(Vec::new()));
                d.insert("DA", Object::String(pdf_text::to_object("/Helv 0 Tf 0 g")));
                d
            }
        };
        if !acro.contains_key("Fields") {
            acro.insert("Fields", Object::Array(Vec::new()));
        }
        let reference = doc.add(Object::Dict(acro)).map_err(|_| AuthorError::Full)?;
        util::edit(doc, root, |c| c.insert("AcroForm", Object::Ref(reference)));
        Ok(reference.number)
    }

    // Every node of the field tree counts, the ones with no field of their own (a parent with /Kids [] included), so
    // that fully qualified names stay unique. A parent only stands in the way of the same name; a field also of the names
    // below it and above it.
    fn ensure_free(&self, doc: &mut Document, name: &str) -> Result<(), AuthorError> {
        let mut nodes: Vec<(String, bool)> =
            self.fields.iter().map(|f| (f.name.clone(), true)).collect();
        tree_names(doc, &mut nodes);
        let taken = nodes.iter().any(|(n, field)| {
            n == name
                || (*field
                    && (n.starts_with(&format!("{name}.")) || name.starts_with(&format!("{n}."))))
        });
        if taken {
            return Err(AuthorError::NameTaken(name.to_string()));
        }
        Ok(())
    }

    // The array the new field goes in, with the parents on the way made if they are not there yet: the object that
    // holds it, its key, and the parent's reference.
    fn container(
        &self,
        doc: &mut Document,
        path: &[String],
        full: &str,
    ) -> Result<(Option<Ref>, u32, &'static str), AuthorError> {
        let mut holder = self.ensure_acro_form(doc)?;
        let mut key = "Fields";
        let mut parent: Option<Ref> = None;
        for part in &path[..path.len() - 1] {
            let (items, _) = items_of(doc, holder, key);
            let mut found = None;
            for item in &items {
                if let Some(d) = util::resolve_dict(doc, item)
                    && util::text(doc, &d, "T").as_deref() == Some(part.as_str())
                {
                    found = Some(item.clone());
                    break;
                }
            }
            let node = match found {
                None => {
                    let mut node = Dict::new();
                    node.insert("T", Object::String(pdf_text::to_object(part)));
                    node.insert("Kids", Object::Array(Vec::new()));
                    if let Some(p) = parent {
                        node.insert("Parent", Object::Ref(p));
                    }
                    let reference = doc.add(Object::Dict(node)).map_err(|_| AuthorError::Full)?;
                    push_item(doc, holder, key, Object::Ref(reference));
                    reference
                }
                Some(Object::Ref(r)) => {
                    let node = util::resolve_dict(doc, &Object::Ref(r)).unwrap_or_default();
                    if util::array(doc, &node, "Kids").is_none() {
                        return Err(AuthorError::NameTaken(full.to_string()));
                    }
                    r
                }
                Some(_) => return Err(AuthorError::NotAField),
            };
            parent = Some(node);
            holder = node.number;
            key = "Kids";
        }
        Ok((parent, holder, key))
    }

    fn page_at(
        &self,
        doc: &mut Document,
        index: usize,
    ) -> Result<lazy_pdf_syntax::Page, AuthorError> {
        doc.pages().get(index).cloned().ok_or(AuthorError::NoPage)
    }

    fn append_annotation(&self, doc: &mut Document, page: &lazy_pdf_syntax::Page, widget: Ref) {
        let dict = page.dict(doc);
        match dict.get("Annots") {
            Some(Object::Ref(r))
                if matches!(doc.get(r.number).as_deref(), Some(Object::Array(_))) =>
            {
                if let Some(Object::Array(items)) = doc.get_mut(r.number) {
                    items.push(Object::Ref(widget));
                }
            }
            Some(Object::Array(items)) => {
                let mut items = items.clone();
                items.push(Object::Ref(widget));
                util::edit(doc, page.reference.number, |p| {
                    p.insert("Annots", Object::Array(items))
                });
            }
            _ => {
                util::edit(doc, page.reference.number, |p| {
                    p.insert("Annots", Object::Array(vec![Object::Ref(widget)]))
                });
            }
        }
    }

    // Texts the first drawing of the field has to set: a font that cannot be had for them stops the call before
    // anything is added.
    fn check_new_text(&self, doc: &mut Document, spec: &FieldSpec) -> Result<(), AuthorError> {
        let mut texts: Vec<String> = Vec::new();
        match spec.kind {
            FieldKind::Text if spec.flags & flag::PASSWORD == 0 => {
                let mut value = spec.value.clone().unwrap_or_default();
                if spec.max_length > 0 && value.chars().count() as i64 > spec.max_length {
                    value = value.chars().take(spec.max_length as usize).collect();
                }
                texts.push(value);
            }
            FieldKind::ComboBox => {
                let value = spec.value.clone().unwrap_or_default();
                let shown = spec
                    .options
                    .iter()
                    .find(|o| o.export == value || o.display == value)
                    .map_or(value, |o| o.display.clone());
                texts.push(shown);
            }
            FieldKind::ListBox => texts.extend(spec.options.iter().map(|o| o.display.clone())),
            FieldKind::PushButton => texts.extend(spec.caption.clone()),
            _ => return Ok(()),
        }
        self.plan_fonts(doc, &[(spec.font.clone(), texts)])
            .map(|_| ())
            .map_err(AuthorError::from)
    }

    /// Adds a field and its first widget to the page, with an appearance, and returns its index in `fields`. A name
    /// with periods puts the field under parents of those names, made as needed. Text no font can be had for is
    /// refused (`FormError::NoFont`) and nothing is added.
    pub fn add_field(
        &mut self,
        doc: &mut Document,
        spec: &FieldSpec,
    ) -> Result<usize, AuthorError> {
        self.require_authoring(doc)?;
        let path = split_name(&spec.name)?;
        self.ensure_free(doc, &spec.name)?;
        let page = self.page_at(doc, spec.page_index)?;
        if spec.rect.is_empty() {
            return Err(AuthorError::BadRect);
        }
        self.check_new_text(doc, spec)?;
        let (parent, holder, key) = self.container(doc, &path, &spec.name)?;

        let mut flags = spec.flags & !KIND_FLAGS;
        flags |= match spec.kind {
            FieldKind::Radio => flag::RADIO | flag::NO_TOGGLE_TO_OFF,
            FieldKind::PushButton => flag::PUSH_BUTTON,
            FieldKind::ComboBox => flag::COMBO,
            _ => 0,
        };
        if spec.kind == FieldKind::Text
            && (spec.max_length <= 0
                || flags & (flag::MULTILINE | flag::PASSWORD | flag::FILE_SELECT) != 0)
        {
            flags &= !flag::COMB;
        }

        let mut node = Dict::new();
        node.insert(
            "FT",
            Object::name(match spec.kind {
                FieldKind::Text => "Tx",
                FieldKind::CheckBox | FieldKind::Radio | FieldKind::PushButton => "Btn",
                FieldKind::ComboBox | FieldKind::ListBox => "Ch",
                FieldKind::Signature => "Sig",
            }),
        );
        node.insert(
            "T",
            Object::String(pdf_text::to_object(&path[path.len() - 1])),
        );
        if flags != 0 {
            node.insert("Ff", Object::int(i64::from(flags)));
        }
        if spec.kind != FieldKind::Signature {
            node.insert(
                "DA",
                Object::String(pdf_text::to_object(&da_string(
                    &spec.font,
                    spec.font_size,
                    &spec.text_color,
                ))),
            );
        }
        if matches!(spec.alignment, 1 | 2) {
            node.insert("Q", Object::int(spec.alignment));
        }
        if spec.kind == FieldKind::Text && spec.max_length > 0 {
            node.insert("MaxLen", Object::int(spec.max_length));
        }
        if !spec.options.is_empty() && matches!(spec.kind, FieldKind::ComboBox | FieldKind::ListBox)
        {
            node.insert("Opt", options_object(&spec.options));
        }
        if let Some(tip) = spec.tooltip.as_deref().filter(|t| !t.is_empty()) {
            node.insert("TU", Object::String(pdf_text::to_object(tip)));
        }
        if let Some(dv) = &spec.default_value {
            node.insert(
                "DV",
                if matches!(spec.kind, FieldKind::CheckBox | FieldKind::Radio) {
                    Object::name(dv)
                } else {
                    Object::String(pdf_text::to_object(dv))
                },
            );
        }
        if let Some(p) = parent {
            node.insert("Parent", Object::Ref(p));
        }

        let radio = spec.kind == FieldKind::Radio;
        let mut widget = if radio { Dict::new() } else { node.clone() };
        fill_widget(&mut widget, &page, spec);
        if !radio {
            node = widget.clone();
        }
        let node_ref = doc.add(Object::Dict(node)).map_err(|_| AuthorError::Full)?;
        let mut widget_ref = node_ref;
        if radio {
            widget.insert("Parent", Object::Ref(node_ref));
            widget_ref = doc
                .add(Object::Dict(widget))
                .map_err(|_| AuthorError::Full)?;
            util::edit(doc, node_ref.number, |n| {
                n.insert("Kids", Object::Array(vec![Object::Ref(widget_ref)]))
            });
        }
        push_item(doc, holder, key, Object::Ref(node_ref));
        self.append_annotation(doc, &page, widget_ref);
        self.drop_xfa(doc);
        self.refresh(doc);

        let index = self
            .index_of_number(node_ref.number)
            .ok_or(AuthorError::NotAField)?;
        let state = spec
            .export_value
            .clone()
            .unwrap_or_else(|| if radio { "Choice1" } else { "Yes" }.into());
        self.draw(doc, index, &state, spec.value.as_deref())?;
        self.index_of_number(node_ref.number)
            .ok_or(AuthorError::NotAField)
    }

    /// Adds another widget to a field: a second place for the same text field, or the next button of a radio group
    /// (`export` is what it stands for). It looks like the field's first widget. Returns the widget's index in the
    /// field's `widgets`.
    pub fn add_widget(
        &mut self,
        doc: &mut Document,
        field: usize,
        page_index: usize,
        rect: Rect,
        export: Option<&str>,
    ) -> Result<usize, AuthorError> {
        self.require_authoring(doc)?;
        let current = self.fields.get(field).ok_or(AuthorError::NotAField)?;
        let number = current.number.ok_or(AuthorError::NotAField)?;
        let page = self.page_at(doc, page_index)?;
        if rect.is_empty() {
            return Err(AuthorError::BadRect);
        }
        let single_self = current.widgets.len() == 1 && current.widgets[0].number == Some(number);
        let first = current.widgets.first().map(|w| w.dict.clone());
        if single_self {
            self.split_widget(doc, number)?;
        }

        let mut widget = Dict::new();
        widget.insert("Parent", Object::reference(number, 0));
        for key in ["MK", "BS", "Border"] {
            if let Some(value) = first.as_ref().and_then(|d| d.get(key)) {
                widget.insert(key, value.clone());
            }
        }
        widget.insert("Type", Object::name("Annot"));
        widget.insert("Subtype", Object::name("Widget"));
        widget.insert("Rect", rect_object(&rect));
        widget.insert("F", Object::int(4));
        widget.insert("P", Object::Ref(page.reference));
        let widget_ref = doc
            .add(Object::Dict(widget))
            .map_err(|_| AuthorError::Full)?;
        push_item(doc, number, "Kids", Object::Ref(widget_ref));
        self.append_annotation(doc, &page, widget_ref);
        self.drop_xfa(doc);
        self.refresh(doc);

        let index = self.index_of_number(number).ok_or(AuthorError::NotAField)?;
        let field = &self.fields[index];
        let state = match export {
            Some(e) => e.to_string(),
            None if field.kind == FieldKind::Radio => free_choice(field),
            None => field
                .widgets
                .first()
                .and_then(|w| w.on_state.clone())
                .unwrap_or_else(|| "Yes".into()),
        };
        self.draw(doc, index, &state, None)?;
        let index = self.index_of_number(number).ok_or(AuthorError::NotAField)?;
        self.fields[index]
            .widgets
            .iter()
            .position(|w| w.number == Some(widget_ref.number))
            .ok_or(AuthorError::NotAField)
    }

    // Gives a new field its appearance, and its first value if it has one.
    fn draw(
        &mut self,
        doc: &mut Document,
        index: usize,
        state: &str,
        value: Option<&str>,
    ) -> Result<(), AuthorError> {
        let kind = self.fields[index].kind;
        if matches!(kind, FieldKind::CheckBox | FieldKind::Radio) {
            let field = self.fields[index].clone();
            for widget in field.widgets.iter().filter(|w| w.on_state.is_none()) {
                appearance::apply(doc, &field, widget, None, "", None, Some(state));
                if let Some(n) = widget.number {
                    util::edit(doc, n, |d| d.insert("AS", Object::name("Off")));
                }
            }
            self.refresh(doc);
            let number = field.number;
            if let (Some(v), Some(i)) = (value, number.and_then(|n| self.index_of_number(n)))
                && let Some(change) = prepare(self, i, &parts(&self.fields[i], Some(v)), false)
            {
                self.commit(doc, vec![change], &mut BTreeSet::new())?;
            }
            return Ok(());
        }
        if let Some(v) = value
            && kind != FieldKind::Signature
            && let Some(change) = prepare(self, index, &parts(&self.fields[index], Some(v)), false)
        {
            self.commit(doc, vec![change], &mut BTreeSet::new())?;
        } else {
            self.regenerate(doc, Some(&[index]))?;
        }
        Ok(())
    }

    // The widget's keys move to a dictionary of their own, so that the field can have several.
    fn split_widget(&mut self, doc: &mut Document, number: u32) -> Result<(), AuthorError> {
        let dict = doc
            .get(number)
            .as_deref()
            .and_then(|o| o.as_dict())
            .cloned()
            .ok_or(AuthorError::NotAField)?;
        let mut widget = Dict::new();
        for key in WIDGET_KEYS {
            if let Some(value) = dict.get(key) {
                widget.insert(key, value.clone());
            }
        }
        widget.insert("Parent", Object::reference(number, 0));
        let widget_ref = doc
            .add(Object::Dict(widget))
            .map_err(|_| AuthorError::Full)?;
        util::edit(doc, number, |d| {
            for key in WIDGET_KEYS {
                d.remove(key);
            }
            d.insert("Kids", Object::Array(vec![Object::Ref(widget_ref)]));
        });
        let pages = doc.pages();
        for page in pages.iter() {
            let (mut items, own) = items_of(doc, page.reference.number, "Annots");
            let mut changed = false;
            for item in &mut items {
                if matches!(item, Object::Ref(r) if r.number == number) {
                    *item = Object::Ref(widget_ref);
                    changed = true;
                }
            }
            if changed {
                store_items(doc, page.reference.number, "Annots", items, own);
            }
        }
        self.refresh(doc);
        Ok(())
    }
}

// The full name of every node under /AcroForm /Fields and whether it is a field (has an /FT), however deep, once each.
fn tree_names(doc: &mut Document, out: &mut Vec<(String, bool)>) {
    let Some(root) = catalog_number(doc) else {
        return;
    };
    let Some(catalog) = util::resolve_dict(
        doc,
        &Object::Ref(Ref {
            number: root,
            generation: 0,
        }),
    ) else {
        return;
    };
    let Some(acro) = util::dict(doc, &catalog, "AcroForm") else {
        return;
    };
    let mut stack: Vec<(Object, String, usize)> = util::array(doc, &acro, "Fields")
        .unwrap_or_default()
        .into_iter()
        .map(|i| (i, String::new(), 0))
        .collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((item, prefix, depth)) = stack.pop() {
        if out.len() >= crate::model::MAX_FIELDS || depth > 64 {
            break;
        }
        if let Object::Ref(r) = &item
            && !seen.insert(r.number)
        {
            continue;
        }
        let Some(node) = util::resolve_dict(doc, &item) else {
            continue;
        };
        let name = match util::text(doc, &node, "T") {
            Some(t) if prefix.is_empty() => t,
            Some(t) => format!("{prefix}.{t}"),
            None => prefix.clone(),
        };
        if node.contains_key("T") {
            out.push((name.clone(), node.contains_key("FT")));
        }
        for kid in util::array(doc, &node, "Kids").unwrap_or_default() {
            stack.push((kid, name.clone(), depth + 1));
        }
    }
}

fn fill_widget(widget: &mut Dict, page: &lazy_pdf_syntax::Page, spec: &FieldSpec) {
    widget.insert("Type", Object::name("Annot"));
    widget.insert("Subtype", Object::name("Widget"));
    widget.insert("Rect", rect_object(&spec.rect));
    widget.insert("F", Object::int(4));
    widget.insert("P", Object::Ref(page.reference));
    let mut mk = Dict::new();
    if matches!(spec.rotation.rem_euclid(360), 90 | 180 | 270) {
        mk.insert("R", Object::int(spec.rotation.rem_euclid(360)));
    }
    if let Some(border) = spec
        .border_color
        .as_ref()
        .filter(|c| matches!(c.len(), 1 | 3 | 4))
    {
        mk.insert("BC", numbers(border));
    }
    if let Some(background) = spec
        .background
        .as_ref()
        .filter(|c| matches!(c.len(), 1 | 3 | 4))
    {
        mk.insert("BG", numbers(background));
    }
    if let Some(caption) = spec.caption.as_deref().filter(|c| !c.is_empty()) {
        mk.insert("CA", Object::String(pdf_text::to_object(caption)));
    }
    if !mk.is_empty() {
        widget.insert("MK", Object::Dict(mk));
    }
    if spec.border_color.is_some() {
        let mut bs = Dict::new();
        bs.insert("Type", Object::name("Border"));
        bs.insert("W", Object::real(spec.border_width));
        bs.insert(
            "S",
            Object::name(match spec.border_style {
                BorderStyle::Dashed => "D",
                BorderStyle::Beveled => "B",
                BorderStyle::Inset => "I",
                BorderStyle::Underline => "U",
                BorderStyle::Solid => "S",
            }),
        );
        if spec.border_style == BorderStyle::Dashed {
            bs.insert("D", Object::Array(vec![Object::int(3)]));
        }
        widget.insert("BS", Object::Dict(bs));
    }
}

// The first ChoiceN that no button of the group has, so that a removal does not make two buttons share a state.
fn free_choice(group: &crate::model::Field) -> String {
    let used: Vec<Option<&str>> = group
        .widgets
        .iter()
        .map(|w| w.on_state.as_deref())
        .collect();
    let mut n = 1;
    while used.contains(&Some(format!("Choice{n}").as_str())) {
        n += 1;
    }
    format!("Choice{n}")
}
