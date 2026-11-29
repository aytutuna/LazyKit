//! Filling and resetting fields: the values go into the field dictionaries, the appearances are drawn again and the
//! calculation order runs. A field whose value changes always gets a new appearance stream, because the system
//! renderer ignores /NeedAppearances and keeps a stale /AP.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use lazy_pdf_annots::{default_appearance, pdf_text, util};
use lazy_pdf_embed::{Embedder, FontStyles, Prepared};
use lazy_pdf_syntax::{Dict, Document, Object, Ref};

use crate::appearance;
use crate::font::{FormFont, needs_bidi};
use crate::functions;
use crate::model::{Field, FieldKind, Form, acro_form, flag, strings};
use crate::script;
use crate::scripts::{self, FormScript};

#[derive(Debug, Clone, PartialEq)]
pub enum FormError {
    /// The field or widget asked for is not in the form.
    NotAField,
    /// No font of the form can show the text and none could be added: the form has no font source, or its fonts do not
    /// open.
    NoFont,
    /// An XFA form that exists only as XFA; there is nothing here to fill.
    DynamicXfa,
}

impl std::fmt::Display for FormError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormError::NoFont => f.write_str(crate::text::NO_FONT),
            FormError::DynamicXfa => f.write_str(crate::text::DYNAMIC_XFA),
            FormError::NotAField => f.write_str(crate::text::NOT_A_FIELD),
        }
    }
}

/// Which fields `set_values` filled and what it could not place.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FillResult {
    pub filled: usize,
    pub unknown: Vec<String>,
    pub rejected: Vec<String>,
    pub calculated: usize,
    pub not_run: Vec<FormScript>,
    pub undrawn: String,
}

/// A name, the text to set and the choices of a list (one of the two is used).
type Entry = (String, Option<String>, Option<Vec<String>>);

struct Change {
    field: usize,
    values: Vec<String>,
}

pub struct Calculation {
    pub changed: usize,
    pub not_run: Vec<FormScript>,
}

enum FontPlan {
    Keep(FormFont),
    /// A font chosen for the texts, to be written into the file; `had_current` says the form had a font of that name
    /// that could not show them.
    Add {
        prepared: Prepared,
        had_current: bool,
    },
    Nothing,
}

// A font name and whether the font replaced the one the field named, so that its /DA is written again.
type Resolved = HashMap<String, (FormFont, bool)>;

const TRUE_WORDS: [&str; 6] = ["yes", "on", "true", "1", "x", "checked"];

pub fn font_key(field: &Field) -> String {
    default_appearance::parse(field.default_appearance.as_deref())
        .font
        .unwrap_or_else(|| "Helv".into())
}

fn parts(field: &Field, text: Option<&str>) -> Vec<String> {
    match text {
        None => Vec::new(),
        Some(t) if field.kind == FieldKind::ListBox && field.has(flag::MULTI_SELECT) => t
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        Some(t) => vec![t.to_string()],
    }
}

fn state_name(field: &Field, index: usize) -> String {
    let w = &field.widgets[index];
    w.on_state
        .clone()
        .or_else(|| w.export.clone())
        .unwrap_or_else(|| {
            if field.kind == FieldKind::Radio {
                index.to_string()
            } else {
                "Yes".into()
            }
        })
}

// The appearance state a value stands for, or none when the field has no such button.
fn state_for(field: &Field, value: &str, reset: bool) -> Option<String> {
    if value.is_empty() || value == "Off" {
        return Some("Off".into());
    }
    for i in 0..field.widgets.len() {
        let w = &field.widgets[i];
        if Some(value) == w.export.as_deref()
            || Some(value) == w.on_state.as_deref()
            || value == state_name(field, i)
        {
            return Some(state_name(field, i));
        }
    }
    if reset || field.kind != FieldKind::CheckBox {
        return reset.then(|| "Off".into());
    }
    let word = value.to_lowercase();
    if TRUE_WORDS.contains(&word.as_str()) {
        return Some(if field.widgets.is_empty() {
            "Yes".into()
        } else {
            state_name(field, 0)
        });
    }
    matches!(word.as_str(), "no" | "off" | "false" | "0").then(|| "Off".into())
}

fn prepare(form: &Form, index: usize, values: &[String], reset: bool) -> Option<Change> {
    let field = &form.fields[index];
    field.number?;
    let mut first = values.first().cloned().unwrap_or_default();
    match field.kind {
        FieldKind::Text => {
            if field.max_length > 0 && first.chars().count() as i64 > field.max_length {
                first = first.chars().take(field.max_length as usize).collect();
            }
            Some(Change {
                field: index,
                values: if first.is_empty() {
                    vec![]
                } else {
                    vec![first]
                },
            })
        }
        FieldKind::ComboBox => {
            let stored = if field.options.iter().any(|o| o.export == first) {
                first.clone()
            } else {
                field
                    .options
                    .iter()
                    .find(|o| o.display == first)
                    .map_or(first.clone(), |o| o.export.clone())
            };
            if !reset
                && !first.is_empty()
                && !field.has(flag::EDIT)
                && field.options.iter().all(|o| o.export != stored)
            {
                return None;
            }
            Some(Change {
                field: index,
                values: if stored.is_empty() {
                    vec![]
                } else {
                    vec![stored]
                },
            })
        }
        FieldKind::ListBox => {
            let mut chosen: Vec<String> = Vec::new();
            for v in values {
                let found = field
                    .options
                    .iter()
                    .find(|o| &o.export == v)
                    .map(|o| o.export.clone())
                    .or_else(|| {
                        field
                            .options
                            .iter()
                            .find(|o| &o.display == v)
                            .map(|o| o.export.clone())
                    });
                if let Some(f) = found
                    && !chosen.contains(&f)
                {
                    chosen.push(f);
                }
            }
            if chosen.is_empty() && values.iter().any(|v| !v.is_empty()) && !reset {
                return None;
            }
            if !field.has(flag::MULTI_SELECT) {
                chosen.truncate(1);
            }
            Some(Change {
                field: index,
                values: chosen,
            })
        }
        FieldKind::CheckBox | FieldKind::Radio => state_for(field, &first, reset).map(|s| Change {
            field: index,
            values: vec![s],
        }),
        _ => None,
    }
}

fn format_text(doc: &mut Document, field: &Field, raw: &str) -> String {
    if let Some(calls) = scripts::calls_of(doc, field, "F") {
        for call in &calls {
            if let Some(formatted) = functions::format(call, raw) {
                return formatted.text;
            }
        }
    }
    raw.to_string()
}

// What a text field shows: its value through the format script, if it has one of the built-in ones.
fn display_of(doc: &mut Document, field: &Field) -> (String, Option<Vec<f64>>) {
    let raw = if field.kind == FieldKind::ComboBox {
        field
            .options
            .iter()
            .find(|o| Some(&o.export) == field.value.as_ref())
            .map(|o| o.display.clone())
            .or_else(|| field.value.clone())
            .unwrap_or_default()
    } else {
        field.value.clone().unwrap_or_default()
    };
    if matches!(field.kind, FieldKind::Text | FieldKind::ComboBox)
        && let Some(calls) = scripts::calls_of(doc, field, "F")
    {
        for call in &calls {
            if let Some(formatted) = functions::format(call, &raw) {
                return (formatted.text, formatted.color);
            }
        }
    }
    (raw, None)
}

fn values_of(field: &Field) -> Vec<String> {
    if matches!(field.kind, FieldKind::ListBox | FieldKind::ComboBox) {
        field.selected.clone()
    } else {
        field.value.clone().into_iter().collect()
    }
}

fn clear(doc: &mut Document, number: u32) {
    let mut ancestors_have_value = false;
    let own = doc
        .get(number)
        .as_deref()
        .and_then(|o| o.as_dict())
        .cloned();
    if let Some(own) = own {
        let mut up = util::dict(doc, &own, "Parent");
        let mut depth = 0;
        while let Some(d) = up {
            if depth >= 64 {
                break;
            }
            if d.contains_key("V") {
                ancestors_have_value = true;
                break;
            }
            up = util::dict(doc, &d, "Parent");
            depth += 1;
        }
    }
    util::edit(doc, number, |d| {
        d.remove("V");
        if ancestors_have_value {
            d.insert(
                "V",
                Object::String(lazy_pdf_syntax::PdfString {
                    bytes: Vec::new(),
                    hex: false,
                }),
            );
        }
    });
}

impl Form {
    fn require_fillable(&self, doc: &mut Document) -> Result<(), FormError> {
        if doc.has_xfa() && self.fields.is_empty() {
            return Err(FormError::DynamicXfa);
        }
        Ok(())
    }

    /// Sets the field called `name` and every field sharing the name. Text is stored as given (cut at /MaxLen); a
    /// combo box takes an export value or its display text; a check box takes an export value, or yes/no words for
    /// on and off; a radio group takes an export value or "Off"; a list with several choices takes them separated by
    /// ";". The appearances are drawn again and the calculation order runs.
    pub fn set_value(
        &mut self,
        doc: &mut Document,
        name: &str,
        value: Option<&str>,
    ) -> Result<FillResult, FormError> {
        self.set_values(doc, &[(name.to_string(), value.map(String::from))])
    }

    pub fn set_values(
        &mut self,
        doc: &mut Document,
        values: &[(String, Option<String>)],
    ) -> Result<FillResult, FormError> {
        let entries: Vec<Entry> = values
            .iter()
            .map(|(n, v)| (n.clone(), v.clone(), None))
            .collect();
        self.fill(doc, &entries)
    }

    /// Sets a list box or combo box to several choices (export values or display texts).
    pub fn set_choices(
        &mut self,
        doc: &mut Document,
        name: &str,
        choices: Vec<String>,
    ) -> Result<FillResult, FormError> {
        self.fill(doc, &[(name.to_string(), None, Some(choices))])
    }

    fn fill(&mut self, doc: &mut Document, entries: &[Entry]) -> Result<FillResult, FormError> {
        self.require_fillable(doc)?;
        let mut undrawn = BTreeSet::new();
        let mut unknown = Vec::new();
        let mut rejected: Vec<String> = Vec::new();
        let mut plan = Vec::new();
        for (name, text, choices) in entries {
            let matches = self.find_all(name);
            if matches.is_empty() {
                unknown.push(name.clone());
                continue;
            }
            for index in matches {
                let field = &self.fields[index];
                let values = choices
                    .clone()
                    .unwrap_or_else(|| parts(field, text.as_deref()));
                match prepare(self, index, &values, false) {
                    Some(change) => plan.push(change),
                    None => rejected.push(name.clone()),
                }
            }
        }
        let filled = plan.len();
        let (calculated, not_run) = self.plan_calculations(doc, &plan);
        let changed = calculated.len();
        plan.extend(calculated);
        self.commit(doc, plan, &mut undrawn)?;
        let calculation = Calculation { changed, not_run };
        let mut distinct: Vec<String> = Vec::new();
        for r in rejected {
            if !distinct.contains(&r) {
                distinct.push(r);
            }
        }
        Ok(FillResult {
            filled,
            unknown,
            rejected: distinct,
            calculated: calculation.changed,
            not_run: calculation.not_run,
            undrawn: undrawn.into_iter().filter_map(char::from_u32).collect(),
        })
    }

    /// Draws the appearances of the fields again from their values: after the form's maker set /NeedAppearances, or
    /// after changing a field's look by hand. `fields` are indexes into `self.fields`; all when none.
    pub fn regenerate(
        &mut self,
        doc: &mut Document,
        fields: Option<&[usize]>,
    ) -> Result<(), FormError> {
        self.require_fillable(doc)?;
        if fields.is_some_and(|f| f.iter().any(|i| *i >= self.fields.len())) {
            return Err(FormError::NotAField);
        }
        let chosen: Vec<usize> = fields
            .map(<[usize]>::to_vec)
            .unwrap_or_else(|| (0..self.fields.len()).collect())
            .into_iter()
            .filter(|i| self.fields[*i].kind != FieldKind::Signature)
            .collect();
        let items: Vec<(usize, Vec<String>)> = chosen
            .iter()
            .map(|i| (*i, values_of(&self.fields[*i])))
            .collect();
        let needs = self.font_needs(doc, &items);
        let fonts = self.resolve_fonts(doc, &needs, &mut BTreeSet::new())?;
        self.remember(&fonts);
        let mut used: HashMap<u32, FormFont> = HashMap::new();
        for i in &chosen {
            let field = &self.fields[*i];
            if let (Some(number), Some((font, replaced))) =
                (field.number, fonts.get(&font_key(field)))
            {
                if *replaced {
                    set_font_name(doc, number, field.default_appearance.as_deref(), &font.name);
                }
                used.insert(number, font.clone());
            }
        }
        let numbers: Vec<u32> = chosen
            .iter()
            .filter_map(|i| self.fields[*i].number)
            .collect();
        self.refresh(doc);
        for number in numbers {
            if let Some(index) = self.index_of_number(number) {
                let field = self.fields[index].clone();
                self.redraw(doc, &field, used.get(&number));
            }
        }
        self.drop_xfa(doc);
        Ok(())
    }

    /// Puts the named field (all fields when none) back to its /DV, or to empty without one, and runs the
    /// calculation order. Buttons and signatures are left alone. Returns the number of fields reset.
    pub fn reset(&mut self, doc: &mut Document, name: Option<&str>) -> Result<usize, FormError> {
        self.require_fillable(doc)?;
        let indexes: Vec<usize> = match name {
            None => (0..self.fields.len()).collect(),
            Some(n) => self.find_all(n),
        };
        let mut plan = Vec::new();
        for index in indexes {
            let field = &self.fields[index];
            if matches!(field.kind, FieldKind::PushButton | FieldKind::Signature) {
                continue;
            }
            let defaults = if matches!(field.kind, FieldKind::ListBox | FieldKind::ComboBox) {
                let dv = field.dict.get("DV").cloned();
                let is_array = dv
                    .as_ref()
                    .and_then(|v| doc.resolve(v).map(|r| r.into_shared()))
                    .is_some_and(|o| matches!(&*o, Object::Array(_)));
                if is_array {
                    strings(doc, dv.as_ref())
                } else {
                    field.default_value.clone().into_iter().collect()
                }
            } else {
                field.default_value.clone().into_iter().collect()
            };
            if let Some(change) = prepare(self, index, &defaults, true) {
                plan.push(change);
            }
        }
        let count = plan.len();
        let (calculated, _) = self.plan_calculations(doc, &plan);
        plan.extend(calculated);
        self.commit(doc, plan, &mut BTreeSet::new())?;
        Ok(count)
    }

    fn font_needs(
        &self,
        doc: &mut Document,
        plan: &[(usize, Vec<String>)],
    ) -> Vec<(String, Vec<String>)> {
        let mut needs: Vec<(String, Vec<String>)> = Vec::new();
        for (index, values) in plan {
            let field = &self.fields[*index];
            if matches!(
                field.kind,
                FieldKind::CheckBox | FieldKind::Radio | FieldKind::Signature
            ) {
                continue;
            }
            let key = font_key(field);
            let mut texts: Vec<String> = Vec::new();
            match field.kind {
                FieldKind::ListBox => texts.extend(field.options.iter().map(|o| o.display.clone())),
                FieldKind::PushButton => {
                    if let Some(w) = field.widgets.first()
                        && let Some(mk) = util::dict(doc, &w.dict, "MK")
                        && let Some(caption) = util::text(doc, &mk, "CA")
                    {
                        texts.push(caption);
                    }
                }
                FieldKind::ComboBox => {
                    let shown = values.first().map_or(String::new(), |v| {
                        field
                            .options
                            .iter()
                            .find(|o| &o.export == v)
                            .map_or(v.clone(), |o| o.display.clone())
                    });
                    texts.push(format_text(doc, field, &shown));
                }
                _ => {
                    if !field.has(flag::PASSWORD) {
                        let raw = values.first().cloned().unwrap_or_default();
                        texts.push(format_text(doc, field, &raw));
                    }
                }
            }
            match needs.iter_mut().find(|(k, _)| *k == key) {
                Some((_, existing)) => existing.extend(texts),
                None => needs.push((key, texts)),
            }
        }
        needs
    }

    /// Fails with NoFont, changing nothing, when the field's text could not be shown in the font named `font`.
    pub(crate) fn check_font_for(
        &self,
        doc: &mut Document,
        index: usize,
        font: &str,
    ) -> Result<(), FormError> {
        let items = [(index, values_of(&self.fields[index]))];
        let needs: Vec<(String, Vec<String>)> = self
            .font_needs(doc, &items)
            .into_iter()
            .map(|(_, texts)| (font.to_string(), texts))
            .collect();
        self.plan_fonts(doc, &needs).map(|_| ())
    }

    // Decides, without touching the document, how each font name the fields use is served: kept when it shows all the
    // text, or a font chosen for it that is written into the file afterwards. Text no font can be had for fails here,
    // before anything is changed.
    fn plan_fonts(
        &self,
        doc: &mut Document,
        needs: &[(String, Vec<String>)],
    ) -> Result<Vec<(String, FontPlan)>, FormError> {
        let resources = acro_form(doc)
            .and_then(|a| util::dict(doc, &a, "DR"))
            .unwrap_or_default();
        let mut plan = Vec::new();
        for (name, texts) in needs {
            // Text of a script whose letters join is refused whatever font holds it: nothing joins them yet.
            if lazy_pdf_embed::has_joining(texts) {
                return Err(FormError::NoFont);
            }
            let current = FormFont::from_resource(doc, name, &resources);
            if let Some(font) = &current
                && texts.iter().all(|t| font.can_show(t) && !needs_bidi(t))
            {
                plan.push((name.clone(), FontPlan::Keep(current.unwrap())));
                continue;
            }
            if current.is_none()
                && let Some(added) = self.added.get(name)
                && texts.iter().all(|t| added.covers(t))
            {
                plan.push((name.clone(), FontPlan::Keep(added.clone())));
                continue;
            }
            if current.is_none() && texts.iter().all(String::is_empty) {
                plan.push((name.clone(), FontPlan::Nothing));
                continue;
            }
            let (family, style) = if current.is_none() {
                known(name)
            } else {
                FormFont::family_of(doc, &resources, name)
            };
            let embedder = Embedder::new(self.fonts.as_deref());
            let prepared = embedder
                .prepare_covering(&family, style, texts)
                .or_else(|| embedder.prepare("Helvetica", style, texts, false))
                .ok_or(FormError::NoFont)?;
            plan.push((
                name.clone(),
                FontPlan::Add {
                    prepared,
                    had_current: current.is_some(),
                },
            ));
        }
        Ok(plan)
    }

    fn remember(&mut self, fonts: &Resolved) {
        for (font, _) in fonts.values() {
            if font.is_added() {
                self.added.insert(font.name.clone(), font.clone());
            }
        }
    }

    fn resolve_fonts(
        &self,
        doc: &mut Document,
        needs: &[(String, Vec<String>)],
        undrawn: &mut BTreeSet<u32>,
    ) -> Result<Resolved, FormError> {
        let plan = self.plan_fonts(doc, needs)?;
        let mut result = HashMap::new();
        for ((name, _), (_, step)) in needs.iter().zip(plan) {
            match step {
                FontPlan::Keep(font) => {
                    result.insert(name.clone(), (font, false));
                }
                FontPlan::Add {
                    prepared,
                    had_current,
                } => {
                    undrawn.extend(
                        prepared
                            .missing()
                            .iter()
                            .filter_map(|m| u32::try_from(*m).ok()),
                    );
                    let embedded = prepared.is_embedded();
                    let added = prepared.add_to(doc).ok_or(FormError::NoFont)?;
                    let taken = font_names(doc).contains_key(name.as_str());
                    // A name already taken (a Type0 subset that no kept font can read) keeps its font.
                    let (used, replaced) = if !had_current && !embedded && !taken {
                        (register_font(doc, Some(name), added.reference()), false)
                    } else {
                        (register_font(doc, None, added.reference()), true)
                    };
                    let used = used.ok_or(FormError::NoFont)?;
                    result.insert(
                        name.clone(),
                        (FormFont::from_added(&used, Arc::new(added)), replaced),
                    );
                }
                FontPlan::Nothing => {}
            }
        }
        Ok(result)
    }

    fn commit(
        &mut self,
        doc: &mut Document,
        plan: Vec<Change>,
        undrawn: &mut BTreeSet<u32>,
    ) -> Result<(), FormError> {
        if plan.is_empty() {
            return Ok(());
        }
        let items: Vec<(usize, Vec<String>)> =
            plan.iter().map(|c| (c.field, c.values.clone())).collect();
        let needs = self.font_needs(doc, &items);
        let fonts = self.resolve_fonts(doc, &needs, undrawn)?;
        self.remember(&fonts);
        let mut used: HashMap<u32, FormFont> = HashMap::new();
        for change in &plan {
            self.set_stored(doc, change);
            let field = &self.fields[change.field];
            if let (Some(number), Some((font, replaced))) =
                (field.number, fonts.get(&font_key(field)))
            {
                if *replaced {
                    set_font_name(doc, number, field.default_appearance.as_deref(), &font.name);
                }
                used.insert(number, font.clone());
            }
        }
        let numbers: Vec<u32> = plan
            .iter()
            .filter_map(|c| self.fields[c.field].number)
            .collect();
        self.refresh(doc);
        for number in numbers {
            let Some(index) = self.index_of_number(number) else {
                continue;
            };
            let field = self.fields[index].clone();
            if !matches!(field.kind, FieldKind::CheckBox | FieldKind::Radio) {
                self.redraw(doc, &field, used.get(&number));
            }
        }
        self.drop_xfa(doc);
        Ok(())
    }

    fn set_stored(&self, doc: &mut Document, change: &Change) {
        let field = &self.fields[change.field];
        let Some(number) = field.number else {
            return;
        };
        match field.kind {
            FieldKind::Text | FieldKind::ComboBox => {
                if change.values.is_empty() {
                    clear(doc, number);
                } else {
                    let value = Object::String(pdf_text::to_object(&change.values[0]));
                    util::edit(doc, number, |d| d.insert("V", value));
                }
                let combo = field.kind == FieldKind::ComboBox;
                util::edit(doc, number, |d| {
                    d.remove("RV");
                    if combo {
                        d.remove("I");
                    }
                });
            }
            FieldKind::ListBox => {
                if change.values.is_empty() {
                    clear(doc, number);
                    util::edit(doc, number, |d| {
                        d.remove("I");
                    });
                } else {
                    let value = if field.has(flag::MULTI_SELECT) {
                        Object::Array(
                            change
                                .values
                                .iter()
                                .map(|v| Object::String(pdf_text::to_object(v)))
                                .collect(),
                        )
                    } else {
                        Object::String(pdf_text::to_object(&change.values[0]))
                    };
                    let indexes: Vec<Object> = field
                        .options
                        .iter()
                        .enumerate()
                        .filter(|(_, o)| change.values.contains(&o.export))
                        .map(|(i, _)| Object::int(i as i64))
                        .collect();
                    util::edit(doc, number, |d| {
                        d.insert("V", value);
                        d.insert("I", Object::Array(indexes));
                    });
                }
            }
            _ => self.set_buttons(doc, field, &change.values[0]),
        }
    }

    fn set_buttons(&self, doc: &mut Document, field: &Field, state: &str) {
        let Some(number) = field.number else {
            return;
        };
        util::edit(doc, number, |d| d.insert("V", Object::name(state)));
        for (i, w) in field.widgets.iter().enumerate() {
            let own = state_name(field, i);
            if !has_state(doc, w, &own) {
                appearance::apply(doc, field, w, None, "", None, Some(&own));
            }
            if let Some(n) = w.number {
                let value = if state == own { own.as_str() } else { "Off" };
                util::edit(doc, n, |d| d.insert("AS", Object::name(value)));
            }
        }
    }

    fn redraw(&self, doc: &mut Document, field: &Field, font: Option<&FormFont>) {
        let (display, color) = display_of(doc, field);
        for (i, w) in field.widgets.iter().enumerate() {
            if matches!(field.kind, FieldKind::CheckBox | FieldKind::Radio) {
                let own = state_name(field, i);
                appearance::apply(doc, field, w, None, "", None, Some(&own));
                let on = field.is_checked()
                    && field.value.as_deref() == Some(w.export.as_deref().unwrap_or(&own));
                if let Some(n) = w.number {
                    let value = if on { own.as_str() } else { "Off" };
                    util::edit(doc, n, |d| d.insert("AS", Object::name(value)));
                }
            } else {
                let widget_font = self.widget_font(doc, field, w, font, &display);
                appearance::apply(
                    doc,
                    field,
                    w,
                    widget_font.as_ref().or(font),
                    &display,
                    color.as_deref(),
                    None,
                );
            }
        }
    }

    // A widget with a /DA of its own is set in the font that names, which can differ from its field's.
    fn widget_font(
        &self,
        doc: &mut Document,
        field: &Field,
        widget: &crate::model::Widget,
        font: Option<&FormFont>,
        display: &str,
    ) -> Option<FormFont> {
        let own = util::text(doc, &widget.dict, "DA")
            .and_then(|da| default_appearance::parse(Some(&da)).font)?;
        if own == font_key(field) || Some(own.as_str()) == font.map(|f| f.name.as_str()) {
            return None;
        }
        let texts = if field.kind == FieldKind::ListBox {
            field.options.iter().map(|o| o.display.clone()).collect()
        } else {
            vec![display.to_string()]
        };
        if lazy_pdf_embed::has_joining(&texts) {
            return None;
        }
        if let Some(added) = self.added.get(&own)
            && texts.iter().all(|t| added.covers(t))
        {
            return Some(added.clone());
        }
        let resources = acro_form(doc)
            .and_then(|a| util::dict(doc, &a, "DR"))
            .unwrap_or_default();
        let kept = FormFont::from_resource(doc, &own, &resources);
        if let Some(kept) = &kept
            && texts.iter().all(|t| kept.can_show(t) && !needs_bidi(t))
        {
            return Some(kept.clone());
        }
        // The widget's own font cannot show the text: it takes the field's font, which was chosen for it, and its /DA
        // names that font from now on, so that no font is added again at the next redraw.
        match font {
            Some(field_font) => {
                if let Some(number) = widget.number {
                    let da = util::text(doc, &widget.dict, "DA");
                    set_font_name(doc, number, da.as_deref(), &field_font.name);
                }
                None
            }
            None => kept,
        }
    }

    /// The fields of /AcroForm /CO, the order calculations run in (ISO 32000-1 12.7.2).
    pub fn calculation_order(&self, doc: &mut Document) -> Vec<usize> {
        let mut order = Vec::new();
        let Some(acro) = acro_form(doc) else {
            return order;
        };
        let Some(co) = util::array(doc, &acro, "CO") else {
            return order;
        };
        for item in co.iter().take(10_000) {
            if let Object::Ref(r) = item
                && let Some(i) = self.index_of_number(r.number)
            {
                order.push(i);
            }
        }
        order
    }

    /// Runs the calculation order. Only the AFSimple_Calculate calls run (sum, average, product, minimum, maximum
    /// of named fields); any other script is returned in `not_run` and its field keeps its value.
    pub fn recalculate(&mut self, doc: &mut Document) -> Result<Calculation, FormError> {
        self.require_fillable(doc)?;
        let (plan, not_run) = self.plan_calculations(doc, &[]);
        let changed = plan.len();
        self.commit(doc, plan, &mut BTreeSet::new())?;
        Ok(Calculation { changed, not_run })
    }

    // The changes the calculation order makes after `base`, worked out on the values alone so that the whole batch is
    // written, and its fonts checked, in one go.
    fn plan_calculations(
        &self,
        doc: &mut Document,
        base: &[Change],
    ) -> (Vec<Change>, Vec<FormScript>) {
        let mut working: Vec<Option<String>> =
            self.fields.iter().map(|f| f.value.clone()).collect();
        for change in base {
            working[change.field] = value_after(&self.fields[change.field], &change.values);
        }
        let mut plan = Vec::new();
        let mut not_run = Vec::new();
        for listed in self.calculation_order(doc) {
            let field = self.fields[listed].clone();
            let Some(source) = scripts::source_of(doc, &field, "C") else {
                continue;
            };
            let Some(calls) = script::parse(&source) else {
                not_run.push(FormScript {
                    field: Some(field.name.clone()),
                    event: "C".into(),
                    source,
                    built_in: false,
                });
                continue;
            };
            for call in &calls {
                let result = functions::calculate(call, |name| {
                    values_of_fields(&self.fields, &working, name)
                });
                let Some(result) = result else {
                    continue;
                };
                if same_value(working[listed].as_deref(), &result) {
                    continue;
                }
                let Some(change) = prepare(self, listed, &[result], false) else {
                    continue;
                };
                working[listed] = value_after(&field, &change.values);
                plan.push(change);
            }
        }
        (plan, not_run)
    }

    // A static XFA form keeps its own copy of the data, which a viewer shows in place of the AcroForm.
    pub(crate) fn drop_xfa(&mut self, doc: &mut Document) {
        if !doc.has_xfa() {
            return;
        }
        let Some(root) = catalog_number(doc) else {
            return;
        };
        let acro_ref = doc
            .get(root)
            .as_deref()
            .and_then(|o| o.as_dict())
            .and_then(|d| d.get("AcroForm").cloned());
        match acro_ref {
            Some(Object::Ref(r)) => {
                util::edit(doc, r.number, |d| {
                    d.remove("XFA");
                });
            }
            Some(Object::Dict(_)) => {
                util::edit(doc, root, |d| {
                    if let Some(Object::Dict(a)) = d.get("AcroForm").cloned() {
                        let mut a: Dict = a;
                        a.remove("XFA");
                        d.insert("AcroForm", Object::Dict(a));
                    }
                });
            }
            _ => return,
        }
        util::edit(doc, root, |d| {
            d.remove("NeedsRendering");
        });
        self.xfa_removed = true;
    }
}

// The family and style a font name stands for when the form has no font of that name.
fn known(name: &str) -> (String, FontStyles) {
    let format = default_appearance::format_of(name, &lazy_pdf_annots::rich::TextFormat::default());
    (format.family, FontStyles::new(format.bold, format.italic))
}

// The fonts of the form's resources.
fn font_names(doc: &mut Document) -> Dict {
    acro_form(doc)
        .and_then(|a| util::dict(doc, &a, "DR"))
        .and_then(|dr| util::dict(doc, &dr, "Font"))
        .unwrap_or_default()
}

// Puts the font in the form's resources under `name`, or under a fresh name; None when the file has no catalog.
fn register_font(doc: &mut Document, name: Option<&str>, reference: Ref) -> Option<String> {
    let root = catalog_number(doc)?;
    let mut chosen = String::new();
    util::edit_path(doc, root, &["AcroForm", "DR", "Font"], |fonts| {
        chosen = match name {
            Some(n) => n.to_string(),
            None => (1..)
                .map(|i| format!("LzF{i}"))
                .find(|candidate| !fonts.contains_key(candidate))
                .unwrap_or_default(),
        };
        fonts.insert(&chosen, Object::Ref(reference));
    });
    Some(chosen)
}

// Writes the font name of a /DA again: the name before each "size Tf" operator.
fn set_font_name(doc: &mut Document, number: u32, current: Option<&str>, name: &str) {
    let da = current.unwrap_or("/Helv 0 Tf 0 g");
    let updated = rename_in_da(da, name);
    let updated = if updated == da && !da.contains("Tf") {
        format!("/{name} 0 Tf {da}")
    } else {
        updated
    };
    util::edit(doc, number, |d| {
        d.insert("DA", Object::String(pdf_text::to_object(&updated)))
    });
}

// Every "/Name <number> Tf" gets the new name.
fn rename_in_da(da: &str, name: &str) -> String {
    let chars: Vec<char> = da.chars().collect();
    let name_char = |c: char| !c.is_whitespace() && !"/<>[]()".contains(c);
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '/' {
            let mut j = i + 1;
            while j < chars.len() && name_char(chars[j]) {
                j += 1;
            }
            let mut k = j;
            while k < chars.len() && chars[k].is_whitespace() {
                k += 1;
            }
            let space = k > j;
            let number_start = k;
            while k < chars.len() && (chars[k].is_ascii_digit() || "-+.".contains(chars[k])) {
                k += 1;
            }
            let digits = k > number_start;
            let number_end = k;
            while k < chars.len() && chars[k].is_whitespace() {
                k += 1;
            }
            if j > i + 1 && space && digits && k > number_end && chars[k..].starts_with(&['T', 'f'])
            {
                out.push('/');
                out.push_str(name);
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub(crate) fn catalog_number(doc: &mut Document) -> Option<u32> {
    match doc.trailer().get("Root") {
        Some(Object::Ref(Ref { number, .. })) => Some(*number),
        _ => None,
    }
}

fn has_state(doc: &mut Document, widget: &crate::model::Widget, state: &str) -> bool {
    let Some(n) = widget.number else {
        return false;
    };
    let live = match doc.get(n).as_deref().and_then(|o| o.as_dict()) {
        Some(d) => d.clone(),
        None => return false,
    };
    let Some(ap) = util::dict(doc, &live, "AP") else {
        return false;
    };
    let Some(states) = util::dict(doc, &ap, "N") else {
        return false;
    };
    states.contains_key(state) && states.contains_key("Off")
}

// A name stands for the field of that name and for the fields below it, as in Acrobat's calculations.
fn values_of_fields(
    fields: &[Field],
    values: &[Option<String>],
    name: &str,
) -> Vec<Option<String>> {
    let below = format!("{name}.");
    fields
        .iter()
        .zip(values)
        .filter(|(f, _)| f.name == name || f.name.starts_with(&below))
        .map(|(_, v)| v.clone())
        .collect()
}

// The value a field reads as once the change is written.
fn value_after(field: &Field, values: &[String]) -> Option<String> {
    match field.kind {
        FieldKind::CheckBox | FieldKind::Radio => {
            let state = values.first()?;
            if state == "Off" {
                return Some("Off".into());
            }
            (0..field.widgets.len())
                .find(|i| state_name(field, *i) == *state)
                .and_then(|i| field.widgets[i].export.clone())
                .or_else(|| Some(state.clone()))
        }
        _ => values.first().cloned(),
    }
}

fn same_value(current: Option<&str>, result: &str) -> bool {
    if current == Some(result) {
        return true;
    }
    match (
        functions::parse_number(current.unwrap_or("")),
        functions::parse_number(result),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::rename_in_da;

    #[test]
    fn the_font_name_before_a_size_and_tf_is_replaced() {
        assert_eq!(rename_in_da("/Helv 12 Tf 0 g", "LzF1"), "/LzF1 12 Tf 0 g");
        assert_eq!(rename_in_da("/Helv 0 Tf", "LzF1"), "/LzF1 0 Tf");
        assert_eq!(
            rename_in_da("/A 1.5  Tf /B -2 Tf", "X"),
            "/X 1.5  Tf /X -2 Tf"
        );
        assert_eq!(rename_in_da("0 0 1 rg /Cour 9 Tf", "X"), "0 0 1 rg /X 9 Tf");
    }

    #[test]
    fn a_da_without_a_font_operator_is_left_alone() {
        assert_eq!(rename_in_da("0 g", "X"), "0 g");
        assert_eq!(rename_in_da("/Helv Tf", "X"), "/Helv Tf");
        assert_eq!(rename_in_da("/Helv 12Tf", "X"), "/Helv 12Tf");
        assert_eq!(rename_in_da("/ 12 Tf", "X"), "/ 12 Tf");
    }
}
