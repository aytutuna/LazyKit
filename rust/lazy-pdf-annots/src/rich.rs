//! The look of a stretch of text: what /DA, /DS and the style attributes of /RC (an XHTML subset, ISO 32000-1
//! 12.7.3.4) say, merged. Rich text at a basic level: paragraphs, line breaks, and bold, italic, underline, size,
//! family and colour.

use crate::numfmt::parse_float;
use crate::xml::{self, Element, Node};

#[derive(Debug, Clone, PartialEq)]
pub struct TextFormat {
    pub family: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Vec<f64>,
}

impl Default for TextFormat {
    fn default() -> Self {
        TextFormat {
            family: "Helvetica".into(),
            size: 12.0,
            bold: false,
            italic: false,
            underline: false,
            color: vec![0.0],
        }
    }
}

impl TextFormat {
    /// This format with the declarations of a CSS style attribute applied on top.
    pub fn with_css(&self, css: Option<&str>) -> TextFormat {
        let mut f = self.clone();
        let Some(css) = css.filter(|c| !c.trim().is_empty()) else {
            return f;
        };
        for declaration in css.split(';') {
            let Some((key, value)) = declaration.split_once(':') else {
                continue;
            };
            let key = key.trim().to_lowercase();
            let value = value.trim();
            match key.as_str() {
                "font-family" => f.family = first_family(value),
                "font-size" => {
                    if let Some(size) = length(value) {
                        f.size = size;
                    }
                }
                "font-weight" => {
                    f.bold = value.eq_ignore_ascii_case("bold")
                        || value.trim().parse::<i32>().is_ok_and(|w| w >= 600)
                }
                "font-style" => f.italic = value == "italic" || value == "oblique",
                "text-decoration" => f.underline = value.to_lowercase().contains("underline"),
                "color" => {
                    if let Some(color) = hex_color(value) {
                        f.color = color;
                    }
                }
                "font" => f = f.with_shorthand(value),
                _ => {}
            }
        }
        f
    }

    fn with_shorthand(&self, value: &str) -> TextFormat {
        let mut f = self.clone();
        let mut family: Vec<&str> = Vec::new();
        for token in value.split(' ').filter(|t| !t.is_empty()) {
            if token.eq_ignore_ascii_case("bold") {
                f.bold = true;
            } else if token == "italic" || token == "oblique" {
                f.italic = true;
            } else if token == "normal" {
                continue;
            } else if let Some(size) =
                length(token).filter(|_| token.starts_with(|c: char| c.is_ascii_digit()))
            {
                f.size = size;
            } else {
                family.push(token);
            }
        }
        if !family.is_empty() {
            f.family = first_family(&family.join(" "));
        }
        f
    }
}

fn first_family(value: &str) -> String {
    let first = value
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches(['\'', '"']);
    if first.is_empty() {
        "Helvetica".into()
    } else {
        first.to_string()
    }
}

fn length(value: &str) -> Option<f64> {
    let lower = value.to_lowercase();
    let number = if lower.ends_with("pt") || lower.ends_with("px") {
        &value[..value.len() - 2]
    } else {
        value
    };
    parse_float(number).filter(|s| *s > 0.0 && *s < 1000.0)
}

fn hex_color(value: &str) -> Option<Vec<f64>> {
    let hex = value.strip_prefix('#')?;
    let hex: String = if hex.len() == 3 {
        hex.chars().flat_map(|c| [c, c]).collect()
    } else {
        hex.to_string()
    };
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = u32::from_str_radix(&hex, 16).ok()?;
    Some(vec![
        f64::from((rgb >> 16) & 255) / 255.0,
        f64::from((rgb >> 8) & 255) / 255.0,
        f64::from(rgb & 255) / 255.0,
    ])
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub text: String,
    pub format: TextFormat,
}

const MAX_LENGTH: usize = 200_000;

/// The plain text of an /RC string: paragraphs on lines of their own. Empty for text that is not well-formed XML.
pub fn to_plain(xhtml: &str) -> String {
    match parse(xhtml, &TextFormat::default()) {
        Some(paragraphs) => paragraphs
            .iter()
            .map(|p| p.iter().map(|r| r.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n"),
        None => String::new(),
    }
}

/// The paragraphs of runs in the text, or none when it is not well-formed.
pub fn parse(xhtml: &str, defaults: &TextFormat) -> Option<Vec<Vec<TextRun>>> {
    if xhtml.encode_utf16().count() > MAX_LENGTH {
        return None;
    }
    let nodes = xml::parse_fragment(xhtml).ok()?;
    let mut paragraphs: Vec<Vec<TextRun>> = vec![Vec::new()];
    let mut formats = vec![defaults.clone()];
    walk(&nodes, &mut paragraphs, &mut formats);
    while paragraphs.len() > 1 && paragraphs.last().is_some_and(Vec::is_empty) {
        paragraphs.pop();
    }
    Some(paragraphs)
}

fn walk(nodes: &[Node], paragraphs: &mut Vec<Vec<TextRun>>, formats: &mut Vec<TextFormat>) {
    for node in nodes {
        match node {
            Node::Element(e) => element(e, paragraphs, formats),
            Node::Text(t) => {
                let text = collapse(t);
                // Indentation between block tags is not text; a space between two spans is.
                if !text.is_empty() && (!paragraphs.last().unwrap().is_empty() || text != " ") {
                    paragraphs.last_mut().unwrap().push(TextRun {
                        text,
                        format: formats.last().unwrap().clone(),
                    });
                }
            }
            _ => {}
        }
    }
}

fn element(e: &Element, paragraphs: &mut Vec<Vec<TextRun>>, formats: &mut Vec<TextFormat>) {
    let name = e.local.to_lowercase();
    let mut format = formats.last().unwrap().with_css(e.attr("style"));
    match name.as_str() {
        "b" | "strong" => format.bold = true,
        "i" | "em" => format.italic = true,
        "u" => format.underline = true,
        _ => {}
    }
    if name == "p" && !paragraphs.last().unwrap().is_empty() {
        paragraphs.push(Vec::new());
    }
    if name == "br" {
        paragraphs.push(Vec::new());
    }
    if !e.empty {
        formats.push(format);
        walk(&e.children, paragraphs, formats);
        if formats.len() > 1 {
            formats.pop();
        }
        if name == "p" {
            paragraphs.push(Vec::new());
        }
    }
}

fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    if space {
        out.push(' ');
    }
    out
}
