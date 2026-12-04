//! The text of a shape: body properties, the layers of list styles a paragraph inherits from, runs, bullets and numbers.

use std::sync::Arc;

use super::colors::PptxColors;
use super::model::{MAX_SIDE, PptxBody, TEXT_CUT, TEXT_ROTATION};
use super::{Placeholder, Reader, Scope, group_of};
use crate::docx::numbering::{format_number, symbol_bullet};
use crate::docx::{A, number};
use crate::error::{Error, Result};
use crate::model::{Align, Field, LineRule, Paragraph, Run, VAlign};
use crate::script_runs;
use crate::xml::Element;

const LEFT_INSET: f64 = 7.2;
const TOP_INSET: f64 = 3.6;
const LEVELS: usize = 9;
const DEFAULT_SIZE: f64 = 18.0;

type Layer = Option<Arc<Element>>;

/// A spacing as the file states it: a percentage of the line (1 is 100 percent) or points.
#[derive(Clone, Copy)]
struct Spacing {
    value: f64,
    points: bool,
}

pub fn flag(value: Option<&str>) -> Option<bool> {
    match value {
        Some("1" | "true") => Some(true),
        Some("0" | "false") => Some(false),
        _ => None,
    }
}

/// A typeface name; +mj-lt, +mn-lt, +mj-cs and +mn-cs are the theme's heading and body fonts, other theme references
/// name nothing.
pub fn font(typeface: Option<&str>, colors: &PptxColors) -> Option<String> {
    let typeface = typeface.filter(|t| !t.is_empty())?;
    if !typeface.starts_with('+') {
        return Some(typeface.to_string());
    }
    match typeface {
        "+mj-lt" => colors.theme().font("major"),
        "+mn-lt" => colors.theme().font("minor"),
        "+mj-cs" => colors.theme().complex_font("major"),
        "+mn-cs" => colors.theme().complex_font("minor"),
        _ => None,
    }
}

fn is_symbol_font(font: &str) -> bool {
    font.eq_ignore_ascii_case("Wingdings")
        || font.eq_ignore_ascii_case("Symbol")
        || font
            .get(..10)
            .is_some_and(|p| p.eq_ignore_ascii_case("Wingdings "))
}

/// Run formatting as one layer states it; none is "not said".
#[derive(Clone, Default)]
struct RunProps {
    family: Option<String>,
    /// The complex-script font (a:cs), for the Hebrew and Arabic letters of a run.
    cs_family: Option<String>,
    size: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    caps: Option<bool>,
    link: Option<bool>,
    rtl: Option<bool>,
    color: Option<i32>,
    highlight: Option<i32>,
    /// Percent of the size; positive is superscript.
    baseline: Option<f64>,
}

impl RunProps {
    fn apply(&mut self, r_pr: Option<&Arc<Element>>, colors: &PptxColors) {
        let Some(r_pr) = r_pr else {
            return;
        };
        if let Some(size) = number(r_pr.attr("sz")).filter(|s| *s > 0.0) {
            self.size = Some((size / 100.0).clamp(1.0, 1000.0));
        }
        self.bold = flag(r_pr.attr("b")).or(self.bold);
        self.italic = flag(r_pr.attr("i")).or(self.italic);
        if let Some(underline) = r_pr.attr("u") {
            self.underline = Some(underline != "none");
        }
        if let Some(strike) = r_pr.attr("strike") {
            self.strike = Some(strike != "noStrike");
        }
        if let Some(caps) = r_pr.attr("cap") {
            self.caps = Some(caps == "all");
        }
        if let Some(baseline) = number(r_pr.attr("baseline")) {
            self.baseline = Some((baseline / 1000.0).clamp(-100.0, 100.0));
        }
        for e in r_pr.elements() {
            if &*e.uri != A {
                continue;
            }
            match e.name.as_str() {
                "solidFill" => self.color = colors.first(Some(e), None).or(self.color),
                "gradFill" => {
                    self.color = colors
                        .first(e.child(A, "gsLst").and_then(|l| l.child(A, "gs")), None)
                        .or(self.color)
                }
                "highlight" => self.highlight = colors.first(Some(e), None).or(self.highlight),
                "latin" => {
                    self.family = font(e.attr("typeface"), colors).or_else(|| self.family.take())
                }
                "cs" => {
                    self.cs_family =
                        font(e.attr("typeface"), colors).or_else(|| self.cs_family.take())
                }
                "rtl" => self.rtl = Some(flag(e.attr("val")).unwrap_or(true)),
                "hlinkClick" => self.link = Some(true),
                _ => {}
            }
        }
    }
}

/// Formatting of one outline level as the layers state it, laid over each other with `apply`.
#[derive(Clone, Default)]
struct LevelProps {
    align: Option<Align>,
    rtl: Option<bool>,
    mar_l: Option<f64>,
    indent: Option<f64>,
    line: Option<Spacing>,
    before: Option<Spacing>,
    after: Option<Spacing>,
    /// none, char or auto.
    bullet_kind: Option<&'static str>,
    bullet_char: Option<String>,
    bullet_font: Option<String>,
    auto_type: Option<String>,
    auto_start: Option<i32>,
    bullet_color: Option<i32>,
    bullet_percent: Option<f64>,
    bullet_points: Option<f64>,
    run: RunProps,
}

fn emu(v: f64) -> f64 {
    (v / 12700.0).clamp(-MAX_SIDE, MAX_SIDE)
}

fn spacing(e: &Element) -> Option<Spacing> {
    if let Some(p) = e
        .child(A, "spcPct")
        .and_then(|percent| number(percent.attr("val")))
    {
        return Some(Spacing {
            value: (p / 100_000.0).clamp(0.0, 132.0),
            points: false,
        });
    }
    if let Some(pt) = e
        .child(A, "spcPts")
        .and_then(|points| number(points.attr("val")))
    {
        return Some(Spacing {
            value: (pt / 100.0).clamp(0.0, 1584.0),
            points: true,
        });
    }
    None
}

impl LevelProps {
    fn apply(&mut self, p_pr: Option<&Arc<Element>>, colors: &PptxColors) {
        let Some(p_pr) = p_pr else {
            return;
        };
        if let Some(left) = number(p_pr.attr("marL")) {
            self.mar_l = Some(emu(left));
        }
        if let Some(indent) = number(p_pr.attr("indent")) {
            self.indent = Some(emu(indent));
        }
        self.rtl = flag(p_pr.attr("rtl")).or(self.rtl);
        self.align = match p_pr.attr("algn") {
            Some("l") => Some(Align::Left),
            Some("ctr") => Some(Align::Center),
            Some("r") => Some(Align::Right),
            Some("just" | "justLow" | "dist" | "thaiDist") => Some(Align::Justify),
            _ => self.align,
        };
        for e in p_pr.elements() {
            if &*e.uri != A {
                continue;
            }
            match e.name.as_str() {
                "lnSpc" => self.line = spacing(e).or(self.line),
                "spcBef" => self.before = spacing(e).or(self.before),
                "spcAft" => self.after = spacing(e).or(self.after),
                "buNone" => self.bullet_kind = Some("none"),
                "buChar" => {
                    if let Some(c) = e.attr("char").filter(|c| !c.is_empty()) {
                        self.bullet_kind = Some("char");
                        self.bullet_char = Some(c.to_string());
                    }
                }
                "buAutoNum" => {
                    self.bullet_kind = Some("auto");
                    self.auto_type = Some(e.attr("type").unwrap_or("arabicPeriod").to_string());
                    self.auto_start =
                        Some(number(e.attr("startAt")).map_or(1, |s| s.clamp(1.0, 32767.0) as i32));
                }
                "buFont" => self.bullet_font = font(e.attr("typeface"), colors),
                "buFontTx" => self.bullet_font = None,
                "buClr" => self.bullet_color = colors.first(Some(e), None),
                "buClrTx" => self.bullet_color = None,
                "buSzPct" => {
                    self.bullet_percent = Some(
                        (number(e.attr("val")).unwrap_or(100_000.0) / 100_000.0).clamp(0.25, 4.0),
                    );
                    self.bullet_points = None;
                }
                "buSzPts" => {
                    self.bullet_points =
                        Some((number(e.attr("val")).unwrap_or(1000.0) / 100.0).clamp(1.0, 1000.0));
                    self.bullet_percent = None;
                }
                "buSzTx" => {
                    self.bullet_percent = None;
                    self.bullet_points = None;
                }
                "defRPr" => self.run.apply(Some(e), colors),
                _ => {}
            }
        }
    }
}

/// The body properties of a shape as the layers state them, and the autofit that was stored.
struct BodyProps {
    left: Option<f64>,
    top: Option<f64>,
    right: Option<f64>,
    bottom: Option<f64>,
    anchor: Option<VAlign>,
    wrap: Option<bool>,
    rotated: bool,
    font_scale: f64,
    line_reduction: f64,
}

impl BodyProps {
    fn new() -> BodyProps {
        BodyProps {
            left: None,
            top: None,
            right: None,
            bottom: None,
            anchor: None,
            wrap: None,
            rotated: false,
            font_scale: 1.0,
            line_reduction: 0.0,
        }
    }

    fn apply(&mut self, body_pr: Option<&Arc<Element>>) {
        let Some(body_pr) = body_pr else {
            return;
        };
        let inset =
            |name: &str| number(body_pr.attr(name)).map(|v| (v / 12700.0).clamp(0.0, MAX_SIDE));
        self.left = inset("lIns").or(self.left);
        self.top = inset("tIns").or(self.top);
        self.right = inset("rIns").or(self.right);
        self.bottom = inset("bIns").or(self.bottom);
        self.anchor = match body_pr.attr("anchor") {
            Some("t" | "just" | "dist") => Some(VAlign::Top),
            Some("ctr") => Some(VAlign::Center),
            Some("b") => Some(VAlign::Bottom),
            _ => self.anchor,
        };
        self.wrap = match body_pr.attr("wrap") {
            Some("none") => Some(false),
            Some("square") => Some(true),
            _ => self.wrap,
        };
        if let Some(vert) = body_pr.attr("vert") {
            self.rotated = vert != "horz";
        }
        if number(body_pr.attr("rot")).is_some_and(|rot| rot != 0.0) {
            self.rotated = true;
        }
        for e in body_pr.elements() {
            if &*e.uri != A {
                continue;
            }
            if e.name == "normAutofit" {
                self.font_scale =
                    (number(e.attr("fontScale")).unwrap_or(100_000.0) / 100_000.0).clamp(0.1, 1.0);
                self.line_reduction =
                    (number(e.attr("lnSpcReduction")).unwrap_or(0.0) / 100_000.0).clamp(0.0, 0.9);
            } else if matches!(e.name.as_str(), "noAutofit" | "spAutoFit") {
                self.font_scale = 1.0;
                self.line_reduction = 0.0;
            }
        }
    }
}

fn level_of(layers: &[Layer], level: usize, colors: &PptxColors) -> LevelProps {
    let mut props = LevelProps::default();
    let name = format!("lvl{}pPr", level + 1);
    for layer in layers {
        props.apply(layer.as_ref().and_then(|l| l.child(A, "defPPr")), colors);
        props.apply(layer.as_ref().and_then(|l| l.child(A, &name)), colors);
    }
    props
}

fn space(spacing: Option<Spacing>, size: f64) -> f64 {
    match spacing {
        None => 0.0,
        Some(s) if s.points => s.value,
        Some(s) => s.value * size * 1.2,
    }
}

fn make_run(
    inherited: &RunProps,
    r_pr: Option<&Arc<Element>>,
    text: &str,
    field: Field,
    colors: &PptxColors,
    scale: f64,
    complex: bool,
) -> Run {
    let mut props = inherited.clone();
    props.apply(r_pr, colors);
    let mut size = props.size.unwrap_or(DEFAULT_SIZE) * scale;
    let mut shift = 0.0;
    if let Some(baseline) = props.baseline.filter(|b| *b != 0.0) {
        shift = size * baseline / 100.0;
        size *= 2.0 / 3.0;
    }
    let link = props.link == Some(true);
    let family = complex
        .then(|| props.cs_family.clone())
        .flatten()
        .or(props.family.clone())
        .or_else(|| colors.theme().font("minor"))
        .unwrap_or_else(|| "Calibri".to_string());
    Run {
        text: if props.caps == Some(true) {
            text.to_ascii_uppercase()
        } else {
            text.to_string()
        },
        family,
        size,
        bold: props.bold == Some(true),
        italic: props.italic == Some(true),
        underline: props.underline == Some(true) || link,
        strike: props.strike == Some(true),
        color: link
            .then(|| colors.hyperlink())
            .flatten()
            .or(props.color)
            .unwrap_or(0),
        highlight: props.highlight,
        shift,
        field,
        rtl: props.rtl == Some(true),
        picture: None,
    }
}

// Hebrew and Arabic letters take the complex-script font; a field is never cut.
fn make_runs(
    inherited: &RunProps,
    r_pr: Option<&Arc<Element>>,
    text: &str,
    field: Field,
    colors: &PptxColors,
    scale: f64,
) -> Vec<Run> {
    if field != Field::None || text.is_empty() {
        return vec![make_run(inherited, r_pr, text, field, colors, scale, false)];
    }
    script_runs::split(text)
        .into_iter()
        .map(|(part, complex)| make_run(inherited, r_pr, &part, field, colors, scale, complex))
        .collect()
}

// The text of the bullet or number in front of a paragraph, or none. Numbers run on through paragraphs of one level
// that use the same scheme; a paragraph without a number ends the run, and so does one on a higher level.
fn bullet(
    props: &LevelProps,
    level: usize,
    counters: &mut [i32; LEVELS],
    schemes: &mut [Option<String>; LEVELS],
) -> Option<String> {
    if props.bullet_kind == Some("char") {
        return props
            .bullet_char
            .as_ref()
            .map(|c| symbols(c, props.bullet_font.as_deref()));
    }
    let kind = props
        .auto_type
        .as_ref()
        .filter(|_| props.bullet_kind == Some("auto"))?;
    counters[level] = if schemes[level].as_ref() == Some(kind) && counters[level] > 0 {
        counters[level] + 1
    } else {
        props.auto_start.unwrap_or(1)
    };
    schemes[level] = Some(kind.clone());
    Some(auto_number(kind, counters[level]))
}

fn symbols(text: &str, font: Option<&str>) -> String {
    match font {
        Some(f) if is_symbol_font(f) => text
            .encode_utf16()
            .map(|unit| symbol_bullet(unit as u32 & 0xFF))
            .collect(),
        _ => text.to_string(),
    }
}

fn auto_number(kind: &str, value: i32) -> String {
    let upper = kind.contains("Uc");
    let format = if kind.starts_with("roman") {
        if upper { "upperRoman" } else { "lowerRoman" }
    } else if kind.starts_with("alpha") {
        if upper { "upperLetter" } else { "lowerLetter" }
    } else {
        "decimal"
    };
    let number = format_number(value, format);
    if kind.ends_with("ParenBoth") {
        format!("({number})")
    } else if kind.ends_with("ParenR") {
        format!("{number})")
    } else if kind.ends_with("Plain") {
        number
    } else {
        format!("{number}.")
    }
}

fn label_run(props: &LevelProps, first: &Run, label: &str) -> Run {
    let symbol = props.bullet_kind == Some("char");
    let size = props
        .bullet_points
        .unwrap_or_else(|| first.size * props.bullet_percent.unwrap_or(1.0));
    Run {
        text: format!("{label}\t"),
        family: match &props.bullet_font {
            Some(f) if symbol && !is_symbol_font(f) => f.clone(),
            _ => first.family.clone(),
        },
        size,
        bold: !symbol && first.bold,
        italic: !symbol && first.italic,
        color: props.bullet_color.unwrap_or(first.color),
        ..Run::default()
    }
}

fn make_paragraph(
    props: &LevelProps,
    runs: Vec<Run>,
    label_tab: Option<f64>,
    line_reduction: f64,
) -> Paragraph {
    let size = runs.iter().map(|r| r.size).fold(f64::MIN, f64::max);
    let (rule, line_spacing) = match props.line {
        Some(exact) if exact.points => (LineRule::Exact, exact.value.max(1.0)),
        _ => (
            LineRule::Multiple,
            (props.line.map_or(1.0, |l| l.value) - line_reduction).max(0.1),
        ),
    };
    Paragraph {
        runs: runs.into_iter().map(Arc::new).collect(),
        align: props.align.unwrap_or(if props.rtl == Some(true) {
            Align::Right
        } else {
            Align::Left
        }),
        right_to_left: props.rtl == Some(true),
        left: props.mar_l.unwrap_or(0.0),
        first_line: props.indent.unwrap_or(0.0),
        before: space(props.before, size),
        after: space(props.after, size),
        line_spacing,
        rule,
        label_tab,
        ..Paragraph::default()
    }
}

fn reset(counters: &mut [i32; LEVELS], schemes: &mut [Option<String>; LEVELS], from: usize) {
    for i in from..LEVELS {
        counters[i] = 0;
        schemes[i] = None;
    }
}

// The length of text in UTF-16 units, which is how the limits count.
fn units(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn prefix(text: &str, room: usize) -> &str {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        used += c.len_utf16();
        if used > room {
            return &text[..at];
        }
    }
    text
}

impl Reader<'_> {
    // The room and paragraphs of a shape's text, or none when the shape holds no text.
    pub(super) fn body(
        &mut self,
        tx_body: &Arc<Element>,
        ph: Option<&Arc<Element>>,
        layout_ph: Option<&Placeholder>,
        master_ph: Option<&Placeholder>,
        scope: &Scope,
        style: Option<&Arc<Element>>,
    ) -> Result<Option<PptxBody>> {
        let mut layers: Vec<Layer> = vec![self.default_style.clone()];
        let mut props = BodyProps::new();
        if let Some(ph) = ph {
            let styles = scope.master.root.child(super::P, "txStyles");
            let group = group_of(
                ph.attr("type")
                    .or(layout_ph.and_then(|l| l.kind.as_deref())),
            );
            let name = match group {
                "title" => "titleStyle",
                "body" => "bodyStyle",
                _ => "otherStyle",
            };
            layers.push(styles.and_then(|s| s.child(super::P, name)).cloned());
            for template in [master_ph, layout_ph] {
                let body = template.and_then(|t| t.shape.child(super::P, "txBody"));
                layers.push(body.and_then(|b| b.child(A, "lstStyle")).cloned());
                props.apply(body.and_then(|b| b.child(A, "bodyPr")));
            }
        }
        layers.push(tx_body.child(A, "lstStyle").cloned());
        props.apply(tx_body.child(A, "bodyPr"));

        let font_color = scope
            .colors
            .first(style.and_then(|s| s.child(A, "fontRef")), None);
        let (paragraphs, any) =
            self.paragraphs(tx_body, &layers, scope.colors, &props, font_color)?;
        if !any {
            return Ok(None);
        }
        if props.rotated {
            self.skip(TEXT_ROTATION);
        }
        Ok(Some(PptxBody {
            left: props.left.unwrap_or(LEFT_INSET),
            top: props.top.unwrap_or(TOP_INSET),
            right: props.right.unwrap_or(LEFT_INSET),
            bottom: props.bottom.unwrap_or(TOP_INSET),
            anchor: props.anchor.unwrap_or(VAlign::Top),
            wrap: props.wrap.unwrap_or(true),
            paragraphs,
        }))
    }

    pub(super) fn cell_paragraphs(
        &mut self,
        tx_body: &Arc<Element>,
        colors: &PptxColors,
    ) -> Result<Vec<Paragraph>> {
        let layers = [self.default_style.clone()];
        Ok(self
            .paragraphs(tx_body, &layers, colors, &BodyProps::new(), None)?
            .0)
    }

    fn paragraphs(
        &mut self,
        tx_body: &Arc<Element>,
        layers: &[Layer],
        colors: &PptxColors,
        body: &BodyProps,
        font_color: Option<i32>,
    ) -> Result<(Vec<Paragraph>, bool)> {
        let mut result = Vec::new();
        let mut counters = [0i32; LEVELS];
        let mut schemes: [Option<String>; LEVELS] = Default::default();
        let mut paragraphs = 0;
        let mut chars = 0;
        let mut cut = false;
        let mut any = false;
        for p in tx_body.named(A, "p") {
            paragraphs += 1;
            if paragraphs > self.limits.max_paragraphs {
                cut = true;
                break;
            }
            self.total_paragraphs += 1;
            if self.total_paragraphs > self.limits.max_total_paragraphs {
                return Err(Error::unsupported("The presentation has too much text."));
            }
            let p_pr = p.child(A, "pPr");
            let level = number(p_pr.and_then(|e| e.attr("lvl")))
                .unwrap_or(0.0)
                .clamp(0.0, (LEVELS - 1) as f64) as usize;
            let mut props = level_of(layers, level, colors);
            if let Some(color) = font_color {
                props.run.color = Some(color);
            }
            props.apply(p_pr, colors);

            let mut runs: Vec<Run> = Vec::new();
            for e in p.elements() {
                if &*e.uri != A {
                    continue;
                }
                let r_pr = e.child(A, "rPr");
                let mut field = Field::None;
                let mut text: Option<String> = None;
                match e.name.as_str() {
                    "r" => text = e.child(A, "t").map(|t| t.text()),
                    "br" => text = Some("\n".to_string()),
                    "fld" => {
                        text = e.child(A, "t").map(|t| t.text());
                        if e.attr("type") == Some("slidenum") {
                            field = Field::PageNumber;
                        }
                    }
                    _ => {}
                }
                if field == Field::None && text.as_deref().is_none_or(str::is_empty) {
                    continue;
                }
                let mut text = text.unwrap_or_default();
                let length = units(&text);
                if chars + length > self.limits.max_text_length {
                    cut = true;
                    let room = self.limits.max_text_length.saturating_sub(chars);
                    text = prefix(&text, room).to_string();
                }
                let length = units(&text);
                chars += length;
                self.total_text += length as u64;
                if self.total_text > self.limits.max_total_text {
                    return Err(Error::unsupported("The presentation has too much text."));
                }
                if text.is_empty() && field == Field::None {
                    continue;
                }
                runs.extend(make_runs(
                    &props.run,
                    r_pr,
                    &text,
                    field,
                    colors,
                    body.font_scale,
                ));
            }

            let has_text = !runs.is_empty();
            any |= has_text;
            if !has_text {
                runs.push(make_run(
                    &props.run,
                    p.child(A, "endParaRPr"),
                    "",
                    Field::None,
                    colors,
                    body.font_scale,
                    false,
                ));
            }

            let label = if has_text {
                bullet(&props, level, &mut counters, &mut schemes)
            } else {
                None
            };
            if has_text {
                let from = if props.bullet_kind == Some("auto") {
                    level + 1
                } else {
                    level
                };
                reset(&mut counters, &mut schemes, from);
            }
            let mut label_tab = None;
            if let Some(label) = label {
                let run = label_run(&props, &runs[0], &label);
                runs.insert(0, run);
                if props.indent.unwrap_or(0.0) < 0.0 {
                    label_tab = Some(props.mar_l.unwrap_or(0.0));
                }
            }
            result.push(make_paragraph(&props, runs, label_tab, body.line_reduction));
            if cut {
                break;
            }
        }
        if cut {
            self.skip(TEXT_CUT);
        }
        Ok((result, any))
    }
}
