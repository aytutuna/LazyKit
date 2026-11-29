//! The AcroForm of a document (ISO 32000-1 12.7): its fields read with inheritance. A field is found again after a
//! change by the object number of its dictionary, so a field or widget that is a direct object (a dictionary written
//! inside its parent) can be read but not changed.

use std::collections::{HashMap, HashSet};

use lazy_pdf_annots::util;
use lazy_pdf_syntax::{Dict, Document, Object, Rect};

pub const MAX_FIELDS: usize = 200_000;
const MAX_DEPTH: usize = 32;
const MAX_ANNOTATIONS: usize = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    CheckBox,
    Radio,
    PushButton,
    ComboBox,
    ListBox,
    Signature,
}

impl FieldKind {
    pub fn name(self) -> &'static str {
        match self {
            FieldKind::Text => "Text",
            FieldKind::CheckBox => "CheckBox",
            FieldKind::Radio => "Radio",
            FieldKind::PushButton => "PushButton",
            FieldKind::ComboBox => "ComboBox",
            FieldKind::ListBox => "ListBox",
            FieldKind::Signature => "Signature",
        }
    }
}

/// The /Ff bits (ISO 32000-1 12.7.3.1, tables 221, 226, 228 and 230).
pub mod flag {
    pub const READ_ONLY: u32 = 1;
    pub const REQUIRED: u32 = 1 << 1;
    pub const NO_EXPORT: u32 = 1 << 2;
    pub const MULTILINE: u32 = 1 << 12;
    pub const PASSWORD: u32 = 1 << 13;
    pub const NO_TOGGLE_TO_OFF: u32 = 1 << 14;
    pub const RADIO: u32 = 1 << 15;
    pub const PUSH_BUTTON: u32 = 1 << 16;
    pub const COMBO: u32 = 1 << 17;
    pub const EDIT: u32 = 1 << 18;
    pub const SORT: u32 = 1 << 19;
    pub const FILE_SELECT: u32 = 1 << 20;
    pub const MULTI_SELECT: u32 = 1 << 21;
    pub const DO_NOT_SPELL_CHECK: u32 = 1 << 22;
    pub const DO_NOT_SCROLL: u32 = 1 << 23;
    pub const COMB: u32 = 1 << 24;
}

/// An /Opt entry: the value stored and the text shown.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldOption {
    pub export: String,
    pub display: String,
}

#[derive(Debug, Clone)]
pub struct Widget {
    /// The object number of the widget's dictionary; none for a direct one.
    pub number: Option<u32>,
    pub dict: Dict,
    /// The page index, -1 for a widget no page lists.
    pub page_index: i64,
    pub rect: Rect,
    /// The name of the appearance state that means "on" (check boxes and radios).
    pub on_state: Option<String>,
    /// The value this button stands for: the /Opt text when the field has one, else the state name.
    pub export: Option<String>,
    pub is_on: bool,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub number: Option<u32>,
    pub dict: Dict,
    pub name: String,
    pub partial_name: String,
    pub kind: FieldKind,
    pub flags: u32,
    pub value: Option<String>,
    pub selected: Vec<String>,
    pub default_value: Option<String>,
    pub default_appearance: Option<String>,
    pub alignment: i64,
    pub max_length: i64,
    pub options: Vec<FieldOption>,
    pub tooltip: Option<String>,
    pub widgets: Vec<Widget>,
    pub is_orphan: bool,
}

impl Field {
    pub fn has(&self, flag: u32) -> bool {
        self.flags & flag == flag
    }

    pub fn is_checked(&self) -> bool {
        matches!(self.kind, FieldKind::CheckBox | FieldKind::Radio)
            && self.value.as_deref().is_some_and(|v| v != "Off")
    }

    /// A signature field that holds a signature (/V is set).
    pub fn is_signed(&self) -> bool {
        self.kind == FieldKind::Signature && self.dict.contains_key("V")
    }
}

#[derive(Default)]
pub struct Form {
    /// Where fonts for text the form's own fonts cannot show come from; without one such text is refused.
    pub fonts: Option<std::sync::Arc<dyn lazy_pdf_embed::FontSource>>,
    pub fields: Vec<Field>,
    by_name: HashMap<String, Vec<usize>>,
    by_number: HashMap<u32, usize>,
    pub xfa_removed: bool,
    /// The fonts this form added to the file, by the name they have in /DR, so that a redraw reuses them.
    pub(crate) added: HashMap<String, crate::font::FormFont>,
    /// How many times the field tree was read; a batch of changes reads it once.
    pub refreshes: usize,
}

struct Scanned {
    number: u32,
    dict: Dict,
}

struct WidgetScan {
    all: Vec<Scanned>,
    page_of: HashMap<u32, i64>,
    /// The /AcroForm, read once for the whole refresh.
    acro: Option<Dict>,
}

pub fn acro_form(doc: &mut Document) -> Option<Dict> {
    let catalog = doc.catalog()?;
    let root = catalog.as_dict()?.clone();
    util::dict(doc, &root, "AcroForm")
}

fn present(doc: &mut Document, value: Option<&Object>) -> Option<Object> {
    let value = value?;
    doc.resolve(value)?;
    Some(value.clone())
}

fn inherited(doc: &mut Document, node: &Dict, chain: &[Dict], key: &str) -> Option<Object> {
    if let Some(own) = present(doc, node.get(key)) {
        return Some(own);
    }
    for d in chain.iter().rev() {
        if let Some(value) = present(doc, d.get(key)) {
            return Some(value);
        }
    }
    None
}

/// The strings or names a value holds: one, or an array's.
pub fn strings(doc: &mut Document, value: Option<&Object>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(shared) = doc.resolve(value).map(|v| v.into_shared()) else {
        return Vec::new();
    };
    match &*shared {
        Object::Name(n) => vec![n.text()],
        Object::String(_) | Object::Stream(_) => util::text_of(doc, value).into_iter().collect(),
        Object::Array(items) => items
            .iter()
            .take(MAX_FIELDS)
            .filter_map(|i| util::text_of(doc, i).or_else(|| util::name_of(doc, i)))
            .collect(),
        _ => Vec::new(),
    }
}

fn read_options(doc: &mut Document, value: Option<&Object>) -> Vec<FieldOption> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(shared) = doc.resolve(value).map(|v| v.into_shared()) else {
        return Vec::new();
    };
    let Some(items) = shared.as_array() else {
        return Vec::new();
    };
    let mut options = Vec::new();
    for item in items.iter().take(MAX_FIELDS) {
        let resolved = doc.resolve(item).map(|v| v.into_shared());
        if let Some(pair) = resolved
            .as_deref()
            .and_then(|o| o.as_array())
            .filter(|p| p.len() >= 2)
        {
            let export = util::text_of(doc, &pair[0]).unwrap_or_default();
            let display = util::text_of(doc, &pair[1]).unwrap_or_else(|| export.clone());
            options.push(FieldOption { export, display });
        } else if let Some(text) = util::text_of(doc, item) {
            options.push(FieldOption {
                export: text.clone(),
                display: text,
            });
        }
    }
    options
}

fn on_state_of(doc: &mut Document, widget: &Dict) -> Option<String> {
    let ap = util::dict(doc, widget, "AP")?;
    for key in ["N", "D"] {
        // A stream is no list of states.
        let Some(value) = ap.get(key) else {
            continue;
        };
        let Some(shared) = doc.resolve(value).map(|v| v.into_shared()) else {
            continue;
        };
        let Object::Dict(states) = &*shared else {
            continue;
        };
        for (name, _) in states.live_entries() {
            if !name.is("Off") {
                return Some(name.text());
            }
        }
    }
    None
}

fn is_field_node(doc: &mut Document, d: &Dict) -> bool {
    d.contains_key("T")
        || (d.contains_key("Kids") && util::name(doc, d, "Subtype").as_deref() != Some("Widget"))
}

impl Form {
    /// Reads the form; a document without an /AcroForm gives an empty one.
    pub fn read(doc: &mut Document) -> Form {
        let mut form = Form::default();
        form.refresh(doc);
        form
    }

    /// Reads the form; text its fonts cannot show is set in a font added from `fonts`.
    pub fn read_with_fonts(
        doc: &mut Document,
        fonts: std::sync::Arc<dyn lazy_pdf_embed::FontSource>,
    ) -> Form {
        let mut form = Form::read(doc);
        form.fonts = Some(fonts);
        form
    }

    pub fn find(&self, name: &str) -> Option<&Field> {
        self.by_name
            .get(name)
            .and_then(|l| l.first())
            .map(|&i| &self.fields[i])
    }

    /// All fields with the name: a name two fields share is one field to the user, and both change together.
    pub fn find_all(&self, name: &str) -> Vec<usize> {
        self.by_name.get(name).cloned().unwrap_or_default()
    }

    pub fn index_of_number(&self, number: u32) -> Option<usize> {
        self.by_number.get(&number).copied()
    }

    /// False for an encrypted file opened with the user password whose permissions allow neither filling forms nor
    /// annotating; enforcing it is the app's call.
    pub fn can_fill(&self, doc: &Document) -> bool {
        doc.security()
            .is_none_or(|s| lazy_pdf_annots::annotation::security_allows(&**s, true))
    }

    /// /NeedAppearances is set: the file's maker says its appearances are stale.
    pub fn need_appearances(&self, doc: &mut Document) -> bool {
        acro_form(doc).is_some_and(|a| doc.bool_of(&a, "NeedAppearances") == Some(true))
    }

    pub fn refresh(&mut self, doc: &mut Document) {
        self.refreshes += 1;
        let pages = scan_widgets(doc);
        let mut seen = HashSet::new();
        let mut fields = Vec::new();
        let acro = pages.acro.as_ref();
        if let Some(acro) = acro
            && let Some(roots) = util::array(doc, acro, "Fields")
        {
            for item in roots {
                if fields.len() >= MAX_FIELDS {
                    break;
                }
                walk(doc, &item, &mut Vec::new(), &mut seen, &mut fields, &pages);
            }
        }
        add_orphans(doc, &pages, &mut seen, &mut fields);
        self.fields = fields;
        self.by_name.clear();
        self.by_number.clear();
        for (i, field) in self.fields.iter().enumerate() {
            if let Some(n) = field.number {
                self.by_number.entry(n).or_insert(i);
            }
            self.by_name.entry(field.name.clone()).or_default().push(i);
        }
    }
}

fn scan_widgets(doc: &mut Document) -> WidgetScan {
    let mut scan = WidgetScan {
        all: Vec::new(),
        page_of: HashMap::new(),
        acro: acro_form(doc),
    };
    let pages = doc.pages();
    for page in pages.iter() {
        let page_dict = page.dict(doc);
        let Some(annots) = util::array(doc, &page_dict, "Annots") else {
            continue;
        };
        for item in annots.iter().take(MAX_ANNOTATIONS) {
            if scan.all.len() >= MAX_FIELDS {
                return scan;
            }
            let Object::Ref(r) = item else {
                continue;
            };
            let Some(d) = util::resolve_dict(doc, item) else {
                continue;
            };
            if util::name(doc, &d, "Subtype").as_deref() == Some("Widget")
                && scan.page_of.insert(r.number, page.index as i64).is_none()
            {
                scan.all.push(Scanned {
                    number: r.number,
                    dict: d,
                });
            }
        }
    }
    scan
}

fn kids_of(doc: &mut Document, node: &Dict) -> Vec<(Object, Dict)> {
    let mut kids = Vec::new();
    if let Some(array) = util::array(doc, node, "Kids") {
        for item in array.into_iter().take(MAX_FIELDS) {
            if let Some(d) = util::resolve_dict(doc, &item) {
                kids.push((item, d));
            }
        }
    }
    kids
}

fn walk(
    doc: &mut Document,
    item: &Object,
    chain: &mut Vec<Dict>,
    seen: &mut HashSet<u32>,
    fields: &mut Vec<Field>,
    pages: &WidgetScan,
) {
    if fields.len() >= MAX_FIELDS || chain.len() > MAX_DEPTH {
        return;
    }
    let Some(node) = util::resolve_dict(doc, item) else {
        return;
    };
    if let Object::Ref(r) = item
        && !seen.insert(r.number)
    {
        return;
    }
    let kids = kids_of(doc, &node);
    let mut field_kids = Vec::new();
    for kid in &kids {
        if is_field_node(doc, &kid.1) {
            field_kids.push(kid.clone());
        }
    }
    if !field_kids.is_empty() {
        chain.push(node);
        for (kid_item, _) in field_kids {
            walk(doc, &kid_item, chain, seen, fields, pages);
        }
        chain.pop();
        return;
    }
    let mut widgets: Vec<(Object, Dict)> = kids;
    if util::name(doc, &node, "Subtype").as_deref() == Some("Widget") {
        widgets.insert(0, (item.clone(), node.clone()));
    }
    for (kid_item, _) in &widgets {
        if let Object::Ref(r) = kid_item {
            seen.insert(r.number);
        }
    }
    let number = match item {
        Object::Ref(r) => Some(r.number),
        _ => None,
    };
    if let Some(field) = build(doc, &node, number, chain, &widgets, pages, false) {
        fields.push(field);
    }
}

fn add_orphans(
    doc: &mut Document,
    pages: &WidgetScan,
    seen: &mut HashSet<u32>,
    fields: &mut Vec<Field>,
) {
    struct Group {
        key_number: u32,
        key_dict: Dict,
        widgets: Vec<(Object, Dict)>,
    }
    let mut groups: Vec<Group> = Vec::new();
    for scanned in &pages.all {
        if seen.contains(&scanned.number) {
            continue;
        }
        let parent = scanned.dict.get("Parent").cloned();
        let parent_dict = parent.as_ref().and_then(|p| util::resolve_dict(doc, p));
        let (key_number, key_dict) = match (&parent, parent_dict) {
            (Some(Object::Ref(r)), Some(d)) if !scanned.dict.contains_key("T") => (r.number, d),
            _ => (scanned.number, scanned.dict.clone()),
        };
        let widget = (Object::reference(scanned.number, 0), scanned.dict.clone());
        match groups.iter_mut().find(|g| g.key_number == key_number) {
            Some(group) => group.widgets.push(widget),
            None => groups.push(Group {
                key_number,
                key_dict,
                widgets: vec![widget],
            }),
        }
    }
    for group in groups {
        if fields.len() >= MAX_FIELDS {
            return;
        }
        let mut chain: Vec<Dict> = Vec::new();
        let mut up = util::dict(doc, &group.key_dict, "Parent");
        while let Some(d) = up {
            if chain.len() >= MAX_DEPTH {
                break;
            }
            let next = util::dict(doc, &d, "Parent");
            chain.insert(0, d);
            up = next;
        }
        if let Some(field) = build(
            doc,
            &group.key_dict,
            Some(group.key_number),
            &chain,
            &group.widgets,
            pages,
            true,
        ) {
            fields.push(field);
        }
    }
}

fn build(
    doc: &mut Document,
    node: &Dict,
    number: Option<u32>,
    chain: &[Dict],
    widgets: &[(Object, Dict)],
    pages: &WidgetScan,
    orphan: bool,
) -> Option<Field> {
    let ft = inherited(doc, node, chain, "FT").and_then(|v| util::name_of(doc, &v))?;
    let flags = inherited(doc, node, chain, "Ff")
        .and_then(|v| util::resolved(doc, &v))
        .and_then(|o| o.as_number().and_then(|n| n.integer()))
        .unwrap_or(0) as u32
        & 0x7FFF_FFFF;
    let kind = match ft.as_str() {
        "Btn" => {
            if flags & flag::PUSH_BUTTON != 0 {
                FieldKind::PushButton
            } else if flags & flag::RADIO != 0 {
                FieldKind::Radio
            } else {
                FieldKind::CheckBox
            }
        }
        "Tx" => FieldKind::Text,
        "Ch" => {
            if flags & flag::COMBO != 0 {
                FieldKind::ComboBox
            } else {
                FieldKind::ListBox
            }
        }
        "Sig" => FieldKind::Signature,
        _ => return None,
    };
    let mut names = Vec::new();
    for d in chain.iter().chain(std::iter::once(node)) {
        if let Some(t) = util::text(doc, d, "T") {
            names.push(t);
        }
    }
    let partial = util::text(doc, node, "T").unwrap_or_default();
    let opt = inherited(doc, node, chain, "Opt");
    let options = read_options(doc, opt.as_ref());
    let v = inherited(doc, node, chain, "V");
    let values = strings(doc, v.as_ref());
    let acro = pages.acro.as_ref();
    let da_inherited = inherited(doc, node, chain, "DA");
    let acro_da = acro.and_then(|a| util::text(doc, a, "DA"));
    let default_appearance = da_inherited
        .and_then(|d| util::text_of(doc, &d))
        .or(acro_da);
    let q = inherited(doc, node, chain, "Q")
        .and_then(|v| util::resolved(doc, &v))
        .and_then(|o| o.as_number().and_then(|n| n.integer()))
        .or_else(|| acro.and_then(|a| util::integer(doc, a, "Q")))
        .unwrap_or(0);
    let max_length = inherited(doc, node, chain, "MaxLen")
        .and_then(|v| util::resolved(doc, &v))
        .and_then(|o| o.as_number().and_then(|n| n.integer()))
        .unwrap_or(0)
        .clamp(0, i64::from(i32::MAX));
    let dv = inherited(doc, node, chain, "DV");
    let default_value = strings(doc, dv.as_ref()).into_iter().next();
    let mut built: Vec<Widget> = Vec::new();
    for (item, d) in widgets {
        let on = on_state_of(doc, d);
        let mut export = on.clone();
        if kind == FieldKind::Radio && options.len() > built.len() {
            export = Some(options[built.len()].export.clone());
        }
        let rect = d
            .get("Rect")
            .and_then(|r| doc.rect(r))
            .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
        let widget_number = match item {
            Object::Ref(r) => Some(r.number),
            _ => None,
        };
        let page_index = widget_number
            .and_then(|n| pages.page_of.get(&n).copied())
            .unwrap_or(-1);
        let state = util::name(doc, d, "AS");
        built.push(Widget {
            number: widget_number,
            dict: d.clone(),
            page_index,
            rect,
            is_on: on.is_some() && state == on,
            on_state: on,
            export,
        });
    }
    let value = value_of(doc, kind, &values, &built);
    Some(Field {
        number,
        dict: node.clone(),
        name: names.join("."),
        partial_name: partial,
        kind,
        flags,
        value,
        selected: if matches!(kind, FieldKind::ComboBox | FieldKind::ListBox) {
            values
        } else {
            Vec::new()
        },
        default_value,
        default_appearance,
        alignment: q,
        max_length,
        options,
        tooltip: util::text(doc, node, "TU"),
        widgets: built,
        is_orphan: orphan,
    })
}

fn value_of(
    doc: &mut Document,
    kind: FieldKind,
    values: &[String],
    widgets: &[Widget],
) -> Option<String> {
    match kind {
        FieldKind::CheckBox | FieldKind::Radio => {
            let mut state = values.first().cloned().unwrap_or_default();
            if state.is_empty() {
                state = widgets
                    .iter()
                    .filter_map(|w| util::name(doc, &w.dict, "AS"))
                    .find(|s| s != "Off")
                    .unwrap_or_default();
            }
            if state.is_empty() || state == "Off" {
                return Some("Off".into());
            }
            Some(
                widgets
                    .iter()
                    .find(|w| w.on_state.as_deref() == Some(state.as_str()))
                    .and_then(|w| w.export.clone())
                    .unwrap_or(state),
            )
        }
        FieldKind::PushButton | FieldKind::Signature => None,
        _ => values.first().cloned(),
    }
}
