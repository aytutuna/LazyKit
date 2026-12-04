//! Run and paragraph properties as a document states them, the theme and the style sheet.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::{A, W, hex, number, on};
use crate::model::Align;
use crate::xml::Element;

/// Run formatting as a document states it; none is "not said", so a later layer can fill it in.
#[derive(Clone, Default)]
pub struct RunProps {
    pub family: Option<String>,
    /// Points.
    pub size: Option<f64>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub caps: Option<bool>,
    pub hidden: Option<bool>,
    /// The complex-script (Arabic, Hebrew) counterparts: font, size, bold and italic, which apply to the characters of
    /// those scripts.
    pub cs_family: Option<String>,
    pub cs_size: Option<f64>,
    pub cs_bold: Option<bool>,
    pub cs_italic: Option<bool>,
    /// w:rtl: the run is right to left. w:cs: the run is formatted as complex script whatever its characters.
    pub rtl: Option<bool>,
    pub complex: Option<bool>,
    pub color: Option<i32>,
    /// 0xRRGGBB, or -1 for none.
    pub highlight: Option<i32>,
    /// 1 superscript, -1 subscript, 0 baseline.
    pub vertical: Option<i32>,
}

impl RunProps {
    /// Puts every property `other` states on top of this one.
    pub fn over(&mut self, other: &RunProps) {
        fn set<T: Clone>(to: &mut Option<T>, from: &Option<T>) {
            if from.is_some() {
                to.clone_from(from);
            }
        }
        set(&mut self.family, &other.family);
        set(&mut self.size, &other.size);
        set(&mut self.bold, &other.bold);
        set(&mut self.italic, &other.italic);
        set(&mut self.underline, &other.underline);
        set(&mut self.strike, &other.strike);
        set(&mut self.caps, &other.caps);
        set(&mut self.hidden, &other.hidden);
        set(&mut self.cs_family, &other.cs_family);
        set(&mut self.cs_size, &other.cs_size);
        set(&mut self.cs_bold, &other.cs_bold);
        set(&mut self.cs_italic, &other.cs_italic);
        set(&mut self.rtl, &other.rtl);
        set(&mut self.complex, &other.complex);
        set(&mut self.color, &other.color);
        set(&mut self.highlight, &other.highlight);
        set(&mut self.vertical, &other.vertical);
    }

    pub fn apply(&mut self, r_pr: Option<&Arc<Element>>, theme: &DocxTheme) {
        let Some(r_pr) = r_pr else { return };
        for e in r_pr.elements() {
            if &*e.uri != W {
                continue;
            }
            let val = e.attr_ns(W, "val");
            match e.name.as_str() {
                "rFonts" => {
                    let themed = e
                        .attr_ns(W, "asciiTheme")
                        .or_else(|| e.attr_ns(W, "hAnsiTheme"));
                    let named = e.attr_ns(W, "ascii").or_else(|| e.attr_ns(W, "hAnsi"));
                    if let Some(font) = themed.and_then(|t| theme.font(t)) {
                        self.family = Some(font);
                    } else if let Some(n) = named.filter(|n| !n.is_empty()) {
                        self.family = Some(n.to_string());
                    }
                    let cs_themed = e.attr_ns(W, "cstheme");
                    let cs_named = e.attr_ns(W, "cs");
                    if let Some(font) = cs_themed.and_then(|t| theme.complex_font(t)) {
                        self.cs_family = Some(font);
                    } else if let Some(n) = cs_named.filter(|n| !n.is_empty()) {
                        self.cs_family = Some(n.to_string());
                    }
                }
                "b" => self.bold = Some(on(e)),
                "i" => self.italic = Some(on(e)),
                "bCs" => self.cs_bold = Some(on(e)),
                "iCs" => self.cs_italic = Some(on(e)),
                "rtl" => self.rtl = Some(on(e)),
                "cs" => self.complex = Some(on(e)),
                "u" => self.underline = Some(val != Some("none")),
                "strike" | "dstrike" => self.strike = Some(on(e)),
                "caps" => self.caps = Some(on(e)),
                "vanish" => self.hidden = Some(on(e)),
                "color" => {
                    let color = hex(val).or_else(|| match e.attr_ns(W, "themeColor") {
                        Some(tc) => theme.color(tc),
                        None if val == Some("auto") => Some(0),
                        None => None,
                    });
                    if color.is_some() {
                        self.color = color;
                    }
                }
                "sz" => {
                    if let Some(half) = number(val).filter(|&h| h > 0.0) {
                        self.size = Some(half / 2.0);
                    }
                }
                "szCs" => {
                    if let Some(half) = number(val).filter(|&h| h > 0.0) {
                        self.cs_size = Some(half / 2.0);
                    }
                }
                "highlight" => {
                    if let Some(v) = val {
                        if v == "none" {
                            self.highlight = Some(-1);
                        } else if let Some(c) = super::highlight_color(v) {
                            self.highlight = Some(c);
                        }
                    }
                }
                "vertAlign" => {
                    self.vertical = match val {
                        Some("superscript") => Some(1),
                        Some("subscript") => Some(-1),
                        Some("baseline") => Some(0),
                        _ => self.vertical,
                    };
                }
                _ => {}
            }
        }
    }
}

/// Paragraph formatting as a document states it; lengths in points.
#[derive(Clone, Default)]
pub struct ParaProps {
    pub align: Option<Align>,
    pub left: Option<f64>,
    pub right: Option<f64>,
    pub first: Option<f64>,
    pub before: Option<f64>,
    pub after: Option<f64>,
    pub line: Option<f64>,
    pub line_rule: Option<String>,
    pub keep_next: Option<bool>,
    pub page_break_before: Option<bool>,
    pub widow: Option<bool>,
    pub bidi: Option<bool>,
    pub num_id: Option<i32>,
    pub ilvl: Option<i32>,
}

// Twips to points, kept inside what Word itself allows.
fn length(e: &Element, name: &str, alias: Option<&str>) -> Option<f64> {
    let v = number(
        e.attr_ns(W, name)
            .or_else(|| alias.and_then(|a| e.attr_ns(W, a))),
    )?;
    Some((v / 20.0).clamp(-1584.0, 1584.0))
}

fn clamp_i32(v: f64) -> i32 {
    v.clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

impl ParaProps {
    pub fn apply(&mut self, p_pr: Option<&Arc<Element>>) {
        let Some(p_pr) = p_pr else { return };
        for e in p_pr.elements() {
            if &*e.uri != W {
                continue;
            }
            match e.name.as_str() {
                "jc" => {
                    self.align = match e.attr_ns(W, "val") {
                        Some("left" | "start") => Some(Align::Left),
                        Some("center") => Some(Align::Center),
                        Some("right" | "end") => Some(Align::Right),
                        Some(
                            "both" | "distribute" | "thaiDistribute" | "lowKashida"
                            | "mediumKashida" | "highKashida",
                        ) => Some(Align::Justify),
                        _ => self.align,
                    };
                }
                "ind" => {
                    self.left = length(e, "left", Some("start")).or(self.left);
                    self.right = length(e, "right", Some("end")).or(self.right);
                    if let Some(hanging) = length(e, "hanging", None) {
                        self.first = Some(-hanging);
                    } else if let Some(first) = length(e, "firstLine", None) {
                        self.first = Some(first);
                    }
                }
                "spacing" => {
                    self.before = length(e, "before", None).or(self.before);
                    self.after = length(e, "after", None).or(self.after);
                    if let Some(line) = number(e.attr_ns(W, "line")) {
                        self.line = Some(line);
                    }
                    if let Some(rule) = e.attr_ns(W, "lineRule") {
                        self.line_rule = Some(rule.to_string());
                    }
                }
                "bidi" => self.bidi = Some(on(e)),
                "keepNext" => self.keep_next = Some(on(e)),
                "pageBreakBefore" => self.page_break_before = Some(on(e)),
                "widowControl" => self.widow = Some(on(e)),
                "numPr" => {
                    if let Some(id) = number(e.child(W, "numId").and_then(|c| c.attr_ns(W, "val")))
                    {
                        self.num_id = Some(clamp_i32(id));
                    }
                    if let Some(level) =
                        number(e.child(W, "ilvl").and_then(|c| c.attr_ns(W, "val")))
                    {
                        self.ilvl = Some(clamp_i32(level));
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
pub struct DocxTheme {
    major: Option<String>,
    minor: Option<String>,
    major_cs: Option<String>,
    minor_cs: Option<String>,
    colors: HashMap<String, i32>,
}

impl DocxTheme {
    pub fn read(root: Option<&Arc<Element>>) -> DocxTheme {
        let mut theme = DocxTheme::default();
        let elements = root.and_then(|r| r.child(A, "themeElements"));
        let fonts = elements.and_then(|e| e.child(A, "fontScheme"));
        let major = fonts.and_then(|f| f.child(A, "majorFont"));
        let minor = fonts.and_then(|f| f.child(A, "minorFont"));
        theme.major = typeface(major, "latin");
        theme.minor = typeface(minor, "latin");
        theme.major_cs = typeface(major, "cs");
        theme.minor_cs = typeface(minor, "cs");
        if let Some(scheme) = elements.and_then(|e| e.child(A, "clrScheme")) {
            for c in scheme.elements() {
                let value = c
                    .child(A, "srgbClr")
                    .and_then(|x| x.attr("val"))
                    .or_else(|| c.child(A, "sysClr").and_then(|x| x.attr("lastClr")));
                if let Some(rgb) = hex(value) {
                    theme.colors.insert(c.name.clone(), rgb);
                }
            }
        }
        theme
    }

    /// The latin font of a theme reference such as minorHAnsi or majorAscii.
    pub fn font(&self, reference: &str) -> Option<String> {
        if reference.starts_with("major") {
            self.major.clone()
        } else if reference.starts_with("minor") {
            self.minor.clone()
        } else {
            None
        }
    }

    /// The complex-script font of a theme reference such as minorBidi or majorBidi; none when the theme names none.
    pub fn complex_font(&self, reference: &str) -> Option<String> {
        if reference.starts_with("major") {
            self.major_cs.clone()
        } else if reference.starts_with("minor") {
            self.minor_cs.clone()
        } else {
            None
        }
    }

    pub fn color(&self, name: &str) -> Option<i32> {
        let mapped = match name {
            "text1" | "dark1" => "dk1",
            "background1" | "light1" => "lt1",
            "text2" | "dark2" => "dk2",
            "background2" | "light2" => "lt2",
            "hyperlink" => "hlink",
            "followedHyperlink" => "folHlink",
            other => other,
        };
        self.colors.get(mapped).copied()
    }
}

fn typeface(scheme: Option<&Arc<Element>>, script: &str) -> Option<String> {
    let name = scheme?.child(A, script)?.attr("typeface")?;
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

#[derive(Clone)]
pub struct DocxStyle {
    pub id: String,
    pub kind: String,
    pub based_on: Option<String>,
    pub p_pr: Option<Arc<Element>>,
    pub r_pr: Option<Arc<Element>>,
    pub source: Arc<Element>,
}

const MAX_CHAIN: usize = 50;

#[derive(Default)]
pub struct DocxStyles {
    styles: HashMap<String, DocxStyle>,
    default_p_pr: Option<Arc<Element>>,
    default_r_pr: Option<Arc<Element>>,
    default_paragraph: Option<String>,
    default_character: Option<String>,
    default_table: Option<String>,
    character_cache: RefCell<HashMap<Option<String>, RunProps>>,
}

impl DocxStyles {
    pub fn read(root: Option<&Arc<Element>>) -> DocxStyles {
        let mut styles = DocxStyles::default();
        let Some(root) = root else { return styles };
        let defaults = root.child(W, "docDefaults");
        styles.default_p_pr = defaults
            .and_then(|d| d.child(W, "pPrDefault"))
            .and_then(|d| d.child(W, "pPr"))
            .cloned();
        styles.default_r_pr = defaults
            .and_then(|d| d.child(W, "rPrDefault"))
            .and_then(|d| d.child(W, "rPr"))
            .cloned();
        for e in root.named(W, "style") {
            let Some(id) = e.attr_ns(W, "styleId") else {
                continue;
            };
            let kind = e.attr_ns(W, "type").unwrap_or("paragraph");
            if styles.styles.contains_key(id) {
                continue;
            }
            let based_on = e
                .child(W, "basedOn")
                .and_then(|b| b.attr_ns(W, "val"))
                .map(str::to_string);
            styles.styles.insert(
                id.to_string(),
                DocxStyle {
                    id: id.to_string(),
                    kind: kind.to_string(),
                    based_on,
                    p_pr: e.child(W, "pPr").cloned(),
                    r_pr: e.child(W, "rPr").cloned(),
                    source: e.clone(),
                },
            );
            if matches!(e.attr_ns(W, "default"), Some("1" | "true" | "on")) {
                let slot = match kind {
                    "paragraph" => Some(&mut styles.default_paragraph),
                    "character" => Some(&mut styles.default_character),
                    "table" => Some(&mut styles.default_table),
                    _ => None,
                };
                if let Some(slot) = slot
                    && slot.is_none()
                {
                    *slot = Some(id.to_string());
                }
            }
        }
        styles
    }

    fn find(&self, id: Option<&str>, kind: &str) -> Option<&DocxStyle> {
        id.and_then(|i| self.styles.get(i))
            .filter(|s| s.kind == kind)
    }

    /// The document defaults, then the table style layers when the paragraph is in a table, then the paragraph style
    /// and the styles it is based on, farthest first.
    pub fn paragraph(
        &self,
        id: Option<&str>,
        theme: &DocxTheme,
        table_layers: &[Arc<Element>],
    ) -> (ParaProps, RunProps) {
        let mut paragraph = ParaProps::default();
        let mut run = RunProps::default();
        run.apply(self.default_r_pr.as_ref(), theme);
        paragraph.apply(self.default_p_pr.as_ref());
        for layer in table_layers {
            paragraph.apply(layer.child(W, "pPr"));
            run.apply(layer.child(W, "rPr"), theme);
        }
        let start = if self.find(id, "paragraph").is_none() {
            self.default_paragraph.as_deref()
        } else {
            id
        };
        for s in self.chain(start, "paragraph") {
            paragraph.apply(s.p_pr.as_ref());
            run.apply(s.r_pr.as_ref(), theme);
        }
        (paragraph, run)
    }

    /// Puts a character style (or the default one) on top of the run properties already known.
    pub fn character(&self, id: Option<&str>, run: &mut RunProps, theme: &DocxTheme) {
        let start = if self.find(id, "character").is_none() {
            self.default_character.as_deref()
        } else {
            id
        };
        let key = start.map(str::to_string);
        let mut cache = self.character_cache.borrow_mut();
        let overlay = cache.entry(key).or_insert_with(|| {
            let mut overlay = RunProps::default();
            for s in self.chain(start, "character") {
                overlay.apply(s.r_pr.as_ref(), theme);
            }
            overlay
        });
        run.over(overlay);
    }

    /// The table style (or the default one) and the styles it is based on, farthest first.
    pub fn table(&self, id: Option<&str>) -> Vec<DocxStyle> {
        let start = if self.find(id, "table").is_none() {
            self.default_table.as_deref()
        } else {
            id
        };
        self.chain(start, "table").into_iter().cloned().collect()
    }

    fn chain(&self, id: Option<&str>, kind: &str) -> Vec<&DocxStyle> {
        let mut chain: Vec<&DocxStyle> = Vec::new();
        let mut s = self.find(id, kind);
        while let Some(style) = s {
            if chain.len() >= MAX_CHAIN || chain.iter().any(|c| c.id == style.id) {
                break;
            }
            chain.push(style);
            s = self.find(style.based_on.as_deref(), kind);
        }
        chain.reverse();
        chain
    }
}
