//! The look of a field: its font, size and colour, and the value a button stands for.

use lazy_pdf_annots::{default_appearance, pdf_text, util};
use lazy_pdf_syntax::{Document, Name, Number, Object};

use crate::fill::FormError;
use crate::model::{FieldKind, Form, acro_form};

/// How a field's text is set, with the form's defaults for what its /DA leaves out.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLook {
    pub font: String,
    pub size: f64,
    pub color: Vec<f64>,
}

/// A problem with what the caller asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum StyleError {
    Refused(String),
    Form(FormError),
}

impl From<FormError> for StyleError {
    fn from(e: FormError) -> Self {
        StyleError::Form(e)
    }
}

fn da_string(font: &str, size: f64, color: &[f64]) -> String {
    let numbers: Vec<String> = color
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
        numbers.join(" ")
    )
}

impl Form {
    pub fn text_look(&self, index: usize) -> Option<TextLook> {
        let parsed =
            default_appearance::parse(self.fields.get(index)?.default_appearance.as_deref());
        Some(TextLook {
            font: parsed.font.unwrap_or_else(|| "Helv".into()),
            size: parsed.size.unwrap_or(0.0),
            color: parsed.color.unwrap_or_else(|| vec![0.0]),
        })
    }

    /// Sets the font of the field's text to a name in /DR /Font or one of the standard names (Helv, TiRo, Cour and
    /// their bold and italic forms) and draws it again.
    pub fn set_font(
        &mut self,
        doc: &mut Document,
        index: usize,
        font: &str,
    ) -> Result<(), StyleError> {
        self.require(doc, index)?;
        let known = default_appearance::is_standard(font)
            || acro_form(doc)
                .and_then(|a| util::dict(doc, &a, "DR"))
                .and_then(|dr| util::dict(doc, &dr, "Font"))
                .is_some_and(|f| f.contains_key(font));
        if !known {
            return Err(StyleError::Refused(format!(
                "The form has no font named {font}."
            )));
        }
        self.restyle(doc, index, Some(font), None, None)
    }

    /// Sets the size of the field's text in points, 0 to fit the text to the field.
    pub fn set_font_size(
        &mut self,
        doc: &mut Document,
        index: usize,
        size: f64,
    ) -> Result<(), StyleError> {
        self.require(doc, index)?;
        if !(0.0..=200.0).contains(&size) {
            return Err(StyleError::Refused(
                "The text size must be from 0 to 200 points.".into(),
            ));
        }
        self.restyle(doc, index, None, Some(size), None)
    }

    /// Sets the colour of the field's text, or of the mark of a check box or radio button: 1, 3 or 4 numbers from 0
    /// to 1.
    pub fn set_text_color(
        &mut self,
        doc: &mut Document,
        index: usize,
        color: &[f64],
    ) -> Result<(), StyleError> {
        self.require(doc, index)?;
        if !matches!(color.len(), 1 | 3 | 4) || color.iter().any(|n| !(0.0..=1.0).contains(n)) {
            return Err(StyleError::Refused(
                "A color is one, three or four numbers from 0 to 1.".into(),
            ));
        }
        self.restyle(doc, index, None, None, Some(color))
    }

    fn require(&self, doc: &mut Document, index: usize) -> Result<(), StyleError> {
        if index >= self.fields.len() {
            return Err(FormError::NotAField.into());
        }
        if doc.has_xfa() && self.fields.is_empty() {
            return Err(FormError::DynamicXfa.into());
        }
        Ok(())
    }

    fn restyle(
        &mut self,
        doc: &mut Document,
        index: usize,
        font: Option<&str>,
        size: Option<f64>,
        color: Option<&[f64]>,
    ) -> Result<(), StyleError> {
        let field = self.fields[index].clone();
        let Some(number) = field.number else {
            return Err(StyleError::Refused(
                "This field is not part of the form.".into(),
            ));
        };
        let old = default_appearance::parse(field.default_appearance.as_deref());
        // The text has to show in the new font before the /DA is written.
        let new_font = font.or(old.font.as_deref()).unwrap_or("Helv").to_string();
        self.check_font_for(doc, index, &new_font)?;
        let da = da_string(
            font.or(old.font.as_deref()).unwrap_or("Helv"),
            size.or(old.size).unwrap_or(0.0),
            color
                .map(<[f64]>::to_vec)
                .or(old.color)
                .unwrap_or_else(|| vec![0.0])
                .as_slice(),
        );
        util::edit(doc, number, |d| {
            d.insert("DA", Object::String(pdf_text::to_object(&da)))
        });
        // A widget with a /DA of its own would keep the old look.
        for w in field.widgets.iter().filter(|w| w.number != field.number) {
            if let Some(n) = w.number {
                util::edit(doc, n, |d| {
                    d.remove("DA");
                });
            }
        }
        self.refresh(doc);
        let current = self.index_of_number(number).unwrap_or(index);
        self.regenerate(doc, Some(&[current]))?;
        Ok(())
    }

    /// Makes the button stand for `export`: the name of its "on" appearance state, or its /Opt entry for a radio
    /// group that has them. Another button of the field may not already use it.
    pub fn set_export_value(
        &mut self,
        doc: &mut Document,
        index: usize,
        widget_index: usize,
        export: &str,
    ) -> Result<(), StyleError> {
        self.require(doc, index)?;
        let field = self.fields[index].clone();
        if widget_index >= field.widgets.len() {
            return Err(FormError::NotAField.into());
        }
        if !matches!(field.kind, FieldKind::CheckBox | FieldKind::Radio) {
            return Err(StyleError::Refused(
                "Only a check box or radio button has an export value.".into(),
            ));
        }
        let export = export.trim();
        if export.is_empty() || export == "Off" {
            return Err(StyleError::Refused(
                "The export value cannot be empty or Off.".into(),
            ));
        }
        let widget = field.widgets[widget_index].clone();
        // A check box drawn in several places has one state, which all its widgets share.
        let same: Vec<usize> = if field.kind == FieldKind::CheckBox && widget.on_state.is_some() {
            (0..field.widgets.len())
                .filter(|i| field.widgets[*i].on_state == widget.on_state)
                .collect()
        } else {
            vec![widget_index]
        };
        let taken = field.widgets.iter().enumerate().any(|(i, w)| {
            !same.contains(&i)
                && (w.export.as_deref() == Some(export) || w.on_state.as_deref() == Some(export))
        });
        if taken {
            return Err(StyleError::Refused(format!(
                "Another button of this field already uses {export}. Choose another value."
            )));
        }
        if widget.export.as_deref() == Some(export) {
            return Ok(());
        }
        let field_number = field.number;
        if field.kind == FieldKind::Radio && field.options.len() > widget_index {
            let items: Vec<Object> = field
                .options
                .iter()
                .enumerate()
                .map(|(i, o)| {
                    let text = if i == widget_index { export } else { &o.export };
                    if i == widget_index || o.export == o.display {
                        Object::String(pdf_text::to_object(text))
                    } else {
                        Object::Array(vec![
                            Object::String(pdf_text::to_object(&o.export)),
                            Object::String(pdf_text::to_object(&o.display)),
                        ])
                    }
                })
                .collect();
            if let Some(n) = field_number {
                util::edit(doc, n, |d| d.insert("Opt", Object::Array(items)));
            }
        } else if let Some(old) = widget.on_state.clone() {
            for &i in &same {
                let Some(n) = field.widgets[i].number else {
                    continue;
                };
                for key in ["N", "D"] {
                    if !has_states(doc, n, key) {
                        continue;
                    }
                    util::edit_path(doc, n, &["AP", key], |states| {
                        if let Some(state) = states.get(&old).cloned() {
                            states.remove(&old);
                            states.insert(export, state);
                        }
                    });
                }
                let live = doc.get(n).as_deref().and_then(|o| o.as_dict()).cloned();
                if let Some(live) = live
                    && util::name(doc, &live, "AS").as_deref() == Some(old.as_str())
                {
                    util::edit(doc, n, |d| d.insert("AS", Object::name(export)));
                }
            }
            if let Some(n) = field_number {
                for key in ["V", "DV"] {
                    let is_old = field
                        .dict
                        .get(key)
                        .and_then(|v| util::name_of(doc, v))
                        .as_deref()
                        == Some(old.as_str());
                    if is_old {
                        util::edit(doc, n, |d| d.insert(key, Object::Name(Name::new(export))));
                    }
                }
            }
        } else if let Some(n) = widget.number {
            crate::appearance::apply(doc, &field, &widget, None, "", None, Some(export));
            util::edit(doc, n, |d| d.insert("AS", Object::name("Off")));
        }
        self.drop_xfa(doc);
        self.refresh(doc);
        Ok(())
    }
}

// Whether the widget has a dictionary of appearance states under /AP and the key.
fn has_states(doc: &mut Document, number: u32, key: &str) -> bool {
    let Some(d) = doc
        .get(number)
        .as_deref()
        .and_then(|o| o.as_dict())
        .cloned()
    else {
        return false;
    };
    let Some(ap) = util::dict(doc, &d, "AP") else {
        return false;
    };
    ap.get(key)
        .and_then(|v| doc.resolve(v).map(|r| r.into_shared()))
        .is_some_and(|o| matches!(&*o, Object::Dict(_)))
}
