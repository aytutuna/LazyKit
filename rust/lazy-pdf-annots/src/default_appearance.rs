//! The /DA string of a free text annotation (ISO 32000-1 12.7.3.3): font name and size, and a fill colour.

use lazy_pdf_syntax::Number;

use crate::numfmt::{custom, parse_float};
use crate::rich::TextFormat;

const FONTS: [(&str, &str, bool, bool); 12] = [
    ("Helv", "Helvetica", false, false),
    ("HeBo", "Helvetica", true, false),
    ("HeOb", "Helvetica", false, true),
    ("HeBO", "Helvetica", true, true),
    ("TiRo", "Times New Roman", false, false),
    ("TiBo", "Times New Roman", true, false),
    ("TiIt", "Times New Roman", false, true),
    ("TiBI", "Times New Roman", true, true),
    ("Cour", "Courier New", false, false),
    ("CoBo", "Courier New", true, false),
    ("CoOb", "Courier New", false, true),
    ("CoBO", "Courier New", true, true),
];

pub fn is_standard(font: &str) -> bool {
    FONTS.iter().any(|f| f.0 == font)
}

pub struct Parsed {
    pub font: Option<String>,
    pub size: Option<f64>,
    pub color: Option<Vec<f64>>,
}

fn number(text: &str) -> Option<f64> {
    parse_float(text)
}

pub fn parse(da: Option<&str>) -> Parsed {
    let mut parsed = Parsed {
        font: None,
        size: None,
        color: None,
    };
    let Some(da) = da.filter(|d| !d.trim().is_empty()) else {
        return parsed;
    };
    let mut operands: Vec<&str> = Vec::new();
    for token in da.split([' ', '\t', '\r', '\n']).filter(|t| !t.is_empty()) {
        match token {
            "Tf" if operands.len() >= 2 => {
                parsed.font = Some(
                    operands[operands.len() - 2]
                        .trim_start_matches('/')
                        .to_string(),
                );
                parsed.size = number(operands[operands.len() - 1]);
                operands.clear();
            }
            "g" | "rg" | "k" => {
                let count = match token {
                    "g" => 1,
                    "rg" => 3,
                    _ => 4,
                };
                if operands.len() >= count {
                    let values: Vec<Option<f64>> = operands[operands.len() - count..]
                        .iter()
                        .map(|t| number(t))
                        .collect();
                    if values.iter().all(Option::is_some) {
                        parsed.color = Some(values.into_iter().flatten().collect());
                    }
                }
                operands.clear();
            }
            _ => {
                operands.push(token);
                if operands.len() > 16 {
                    operands.remove(0);
                }
            }
        }
    }
    parsed
}

/// The format a DA font name stands for; names outside the standard set keep the format as it is.
pub fn format_of(font: &str, current: &TextFormat) -> TextFormat {
    match FONTS.iter().find(|f| f.0 == font) {
        Some((_, family, bold, italic)) => TextFormat {
            family: (*family).into(),
            bold: *bold,
            italic: *italic,
            ..current.clone()
        },
        None => current.clone(),
    }
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

pub fn build(format: &TextFormat) -> String {
    let (b, i) = (format.bold, format.italic);
    let name = if starts_with_ignore_case(&format.family, "Times") {
        match (b, i) {
            (true, true) => "TiBI",
            (true, false) => "TiBo",
            (false, true) => "TiIt",
            _ => "TiRo",
        }
    } else if starts_with_ignore_case(&format.family, "Courier") {
        match (b, i) {
            (true, true) => "CoBO",
            (true, false) => "CoBo",
            (false, true) => "CoOb",
            _ => "Cour",
        }
    } else {
        match (b, i) {
            (true, true) => "HeBO",
            (true, false) => "HeBo",
            (false, true) => "HeOb",
            _ => "Helv",
        }
    };
    let color: Vec<String> = format
        .color
        .iter()
        .map(|n| Number::from_f64(*n).text().to_string())
        .collect();
    let op = match format.color.len() {
        1 => "g",
        4 => "k",
        _ => "rg",
    };
    format!(
        "/{name} {} Tf {} {op}",
        Number::from_f64(format.size).text(),
        color.join(" ")
    )
}

/// The /DS CSS the text was set with, which keeps the family and style a /DA name cannot say.
pub fn build_style(format: &TextFormat, alignment: i32) -> String {
    let align = match alignment {
        1 => "center",
        2 => "right",
        _ => "left",
    };
    let rgb: Vec<f64> = match format.color.len() {
        3 => format.color.clone(),
        1 => vec![format.color[0]; 3],
        _ => vec![0.0; 3],
    };
    let hex: String = rgb
        .iter()
        .map(|v| {
            format!(
                "{:02X}",
                (v.clamp(0.0, 1.0) * 255.0).round_ties_even() as i32
            )
        })
        .collect();
    format!(
        "font-family: {}; font-size: {}pt; font-weight: {}; font-style: {}; text-align: {align}; color: #{hex}",
        format.family,
        custom(format.size, 2),
        if format.bold { "bold" } else { "normal" },
        if format.italic { "italic" } else { "normal" },
    )
}
