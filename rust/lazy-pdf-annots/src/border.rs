//! The border of an annotation: the width, style and dash a /BS or /Border says.

use lazy_pdf_syntax::{Dict, Document};

use crate::util;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStyle {
    Solid,
    Dashed,
    Beveled,
    Inset,
    Underline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Border {
    pub width: f64,
    pub style: BorderStyle,
    pub dash: Vec<f64>,
}

fn dash_of(dash: Vec<f64>) -> Vec<f64> {
    if dash.is_empty() { vec![3.0] } else { dash }
}

pub fn read(doc: &mut Document, d: &Dict) -> Border {
    if let Some(bs) = util::dict(doc, d, "BS") {
        let style = match util::name(doc, &bs, "S").as_deref() {
            Some("D") => BorderStyle::Dashed,
            Some("B") => BorderStyle::Beveled,
            Some("I") => BorderStyle::Inset,
            Some("U") => BorderStyle::Underline,
            _ => BorderStyle::Solid,
        };
        let dash = if style == BorderStyle::Dashed {
            dash_of(util::numbers(doc, bs.get("D")))
        } else {
            Vec::new()
        };
        return Border {
            width: util::number(doc, &bs, "W").unwrap_or(1.0).max(0.0),
            style,
            dash,
        };
    }
    if let Some(border) = util::array(doc, d, "Border").filter(|b| b.len() >= 3) {
        let width = match doc
            .resolve(&border[2])
            .and_then(|v| v.as_number().map(|n| n.value()))
        {
            Some(w) => w.max(0.0),
            None => 1.0,
        };
        let dash = if border.len() > 3 {
            dash_of(util::numbers(doc, Some(&border[3])))
        } else {
            Vec::new()
        };
        return Border {
            width,
            style: if dash.is_empty() {
                BorderStyle::Solid
            } else {
                BorderStyle::Dashed
            },
            dash,
        };
    }
    Border {
        width: 1.0,
        style: BorderStyle::Solid,
        dash: Vec::new(),
    }
}
