//! Reads a .docx package into the layout model: body paragraphs and runs with their styles, page setup and
//! sections, headers and footers. What it does not carry over is counted in `Document::skipped`.

mod numbering;
mod styles;
mod table;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::model::{
    Align, Block, Document, Field as RunField, Geometry, LineRule, Paragraph, Picture, Run,
    Section, Skipped,
};
use crate::opc::{OFFICE_DOCUMENT, OpcPackage, Relationship};
use crate::script_runs;
use crate::xml::Element;
use crate::zip::ZipLimits;
use numbering::{DocxNumbering, NumberLabel};
use styles::{DocxStyles, DocxTheme, ParaProps, RunProps};

pub const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const MATH: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";

const EMU_PER_POINT: f64 = 12700.0;
const MAX_PICTURE_SIDE: f64 = 20_000.0;
const MAX_PICTURES: usize = 2000;

pub fn highlight_color(name: &str) -> Option<i32> {
    Some(match name {
        "black" => 0x000000,
        "blue" => 0x0000FF,
        "cyan" => 0x00FFFF,
        "green" => 0x00FF00,
        "magenta" => 0xFF00FF,
        "red" => 0xFF0000,
        "yellow" => 0xFFFF00,
        "white" => 0xFFFFFF,
        "darkBlue" => 0x000080,
        "darkCyan" => 0x008080,
        "darkGreen" => 0x008000,
        "darkMagenta" => 0x800080,
        "darkRed" => 0x800000,
        "darkYellow" => 0x808000,
        "darkGray" => 0x808080,
        "lightGray" => 0xC0C0C0,
        _ => return None,
    })
}

pub fn on(e: &Element) -> bool {
    !matches!(e.attr_ns(W, "val"), Some("0" | "false" | "off"))
}

pub fn number(text: Option<&str>) -> Option<f64> {
    let t = text?.trim_matches(|c: char| matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' '));
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

pub fn hex(text: Option<&str>) -> Option<i32> {
    let t = text?;
    if t.len() == 6 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        i32::from_str_radix(t, 16).ok()
    } else {
        None
    }
}

fn points(e: Option<&Arc<Element>>, name: &str) -> Option<f64> {
    number(e?.attr_ns(W, name)).map(|twips| twips / 20.0)
}

struct Field {
    code: String,
    in_result: bool,
    classified: bool,
    outer: bool,
    kind: RunField,
    format: RunProps,
}

struct Piece {
    format: Run,
    text: String,
}

// The paragraph being read: what its pieces are made into when a page break or the end comes.
struct Current {
    props: ParaProps,
    mark: RunProps,
    first: bool,
    page_break_before: bool,
    label_tab: Option<f64>,
}

pub(crate) struct Reader<'a> {
    package: &'a OpcPackage<'a>,
    skipped: BTreeMap<String, usize>,
    paragraph_styles: HashMap<(String, String), (ParaProps, RunProps)>,
    bands: HashMap<String, Arc<Vec<Paragraph>>>,
    styles: DocxStyles,
    theme: DocxTheme,
    numbering: DocxNumbering,
    even_and_odd: bool,

    blocks: Vec<Block>,
    section_ends: Vec<(usize, Arc<Element>)>,
    fields: Vec<Field>,
    hiding: usize,
    pieces: Vec<Piece>,
    in_band: bool,
    part_relationships: Vec<Relationship>,
    last_band: HashMap<String, String>,
    picture_data: HashMap<String, Arc<Vec<u8>>>,
    pictures: usize,
    current: Option<Current>,

    in_cell: bool,
    table_key: String,
    table_layers: Vec<Arc<Element>>,
    table_cells: usize,
}

pub fn read(data: &[u8]) -> Result<Document> {
    read_with(data, &ZipLimits::default())
}

pub fn read_with(data: &[u8], limits: &ZipLimits) -> Result<Document> {
    if data.len() >= 4 && data[..4] == [0xD0, 0xCF, 0x11, 0xE0] {
        return Err(Error::unsupported(
            "This is a Word 97-2003 file. Save it as .docx first.",
        ));
    }
    let package = OpcPackage::open(data, limits)?;
    let mut reader = Reader {
        package: &package,
        skipped: BTreeMap::new(),
        paragraph_styles: HashMap::new(),
        bands: HashMap::new(),
        styles: DocxStyles::default(),
        theme: DocxTheme::default(),
        numbering: DocxNumbering::default(),
        even_and_odd: false,
        blocks: Vec::new(),
        section_ends: Vec::new(),
        fields: Vec::new(),
        hiding: 0,
        pieces: Vec::new(),
        in_band: false,
        part_relationships: Vec::new(),
        last_band: HashMap::new(),
        picture_data: HashMap::new(),
        pictures: 0,
        current: None,
        in_cell: false,
        table_key: String::new(),
        table_layers: Vec::new(),
        table_cells: 0,
    };
    reader.run_document()
}

fn geometry(sect_pr: &Element) -> Geometry {
    let size = sect_pr.child(W, "pgSz");
    let mut width = points(size, "w").unwrap_or(612.0);
    let mut height = points(size, "h").unwrap_or(792.0);
    if size.and_then(|s| s.attr_ns(W, "orient")) == Some("landscape") && width < height {
        std::mem::swap(&mut width, &mut height);
    }
    let margin = sect_pr.child(W, "pgMar");
    // The gutter binds the pages on the left; a right-to-left section binds them on the right.
    let gutter = points(margin, "gutter").unwrap_or(0.0);
    let rtl = sect_pr.child(W, "bidi").is_some_and(|b| on(b));
    Geometry {
        width,
        height,
        top: points(margin, "top").unwrap_or(72.0).abs(),
        right: points(margin, "right").unwrap_or(72.0) + if rtl { gutter } else { 0.0 },
        bottom: points(margin, "bottom").unwrap_or(72.0).abs(),
        left: points(margin, "left").unwrap_or(72.0) + if rtl { 0.0 } else { gutter },
        header_distance: points(margin, "header").unwrap_or(36.0),
        footer_distance: points(margin, "footer").unwrap_or(36.0),
    }
}

fn pick(alternate: &Arc<Element>) -> Option<&Arc<Element>> {
    alternate
        .named(MC, "Choice")
        .next()
        .or_else(|| alternate.named(MC, "Fallback").next())
}

fn upper(text: &str) -> String {
    text.to_ascii_uppercase()
}

impl<'a> Reader<'a> {
    fn part(&self, relationships: &[Relationship], kind: &str) -> Result<Option<Arc<Element>>> {
        let full = format!("{R}/{kind}");
        let target = relationships
            .iter()
            .find(|r| r.kind == full)
            .map(|r| r.target.as_str());
        match target {
            Some(t) if self.package.contains(t) => Ok(Some(self.package.xml(t)?)),
            _ => Ok(None),
        }
    }

    fn skip(&mut self, kind: &str) {
        *self.skipped.entry(kind.to_string()).or_insert(0) += 1;
    }

    fn run_document(&mut self) -> Result<Document> {
        let main = self
            .package
            .relationships("")?
            .into_iter()
            .find(|r| r.kind == OFFICE_DOCUMENT)
            .map(|r| r.target)
            .ok_or_else(|| Error::damaged("The file has no main document part."))?;
        if !self.package.contains(&main) {
            return Err(Error::damaged(format!("The package has no part {main}.")));
        }
        match self.package.content_type(&main) {
            Some(t) if t.contains("wordprocessingml") => {}
            _ => return Err(Error::unsupported("The file is not a Word document.")),
        }
        let root = self.package.xml(&main)?;
        let body = if root.is(W, "document") {
            root.child(W, "body").cloned()
        } else {
            None
        };
        let Some(body) = body else {
            return Err(Error::unsupported(
                "The document is not in the Word 2007 format.",
            ));
        };

        let relationships = self.package.relationships(&main)?;
        self.styles = DocxStyles::read(self.part(&relationships, "styles")?.as_ref());
        self.theme = DocxTheme::read(self.part(&relationships, "theme")?.as_ref());
        self.numbering = DocxNumbering::read(self.part(&relationships, "numbering")?.as_ref());
        self.even_and_odd = self
            .part(&relationships, "settings")?
            .and_then(|s| s.child(W, "evenAndOddHeaders").cloned())
            .is_some_and(|e| on(&e));
        self.part_relationships = relationships.clone();

        self.blocks(&body)?;
        let mut all = std::mem::take(&mut self.blocks);
        let mut ends = std::mem::take(&mut self.section_ends);
        let tail = body
            .child(W, "sectPr")
            .cloned()
            .unwrap_or_else(|| Arc::new(Element::new(W, "sectPr")));
        ends.push((all.len(), tail));

        let mut document = Document::default();
        let mut previous: Option<usize> = None;
        let last = ends.len() - 1;
        let mut from = 0;
        for (index, (at, properties)) in ends.iter().enumerate() {
            let slice: Vec<Block> = all.drain(..at - from).collect();
            from = *at;
            let page = geometry(properties);
            let continuous = properties
                .child(W, "type")
                .and_then(|t| t.attr_ns(W, "val"))
                == Some("continuous");
            if continuous
                && let Some(p) = previous
                && document.sections[p].page == page
            {
                document.sections[p].blocks.extend(slice);
                continue;
            }
            // A section made only of the tail after the last section break has nothing to show.
            if slice.is_empty() && previous.is_some() && index == last {
                continue;
            }
            let title_page = properties.child(W, "titlePg").is_some_and(|t| on(t));
            let even = self.even_and_odd;
            let section = Section {
                page,
                title_page,
                even_and_odd: even,
                header: self.band(
                    properties,
                    &relationships,
                    "header",
                    "headerReference",
                    "default",
                    true,
                )?,
                footer: self.band(
                    properties,
                    &relationships,
                    "footer",
                    "footerReference",
                    "default",
                    true,
                )?,
                first_header: self.band(
                    properties,
                    &relationships,
                    "header",
                    "headerReference",
                    "first",
                    title_page,
                )?,
                first_footer: self.band(
                    properties,
                    &relationships,
                    "footer",
                    "footerReference",
                    "first",
                    title_page,
                )?,
                even_header: self.band(
                    properties,
                    &relationships,
                    "header",
                    "headerReference",
                    "even",
                    even,
                )?,
                even_footer: self.band(
                    properties,
                    &relationships,
                    "footer",
                    "footerReference",
                    "even",
                    even,
                )?,
                blocks: slice,
            };
            document.sections.push(section);
            previous = Some(document.sections.len() - 1);
        }
        document.skipped = self
            .skipped
            .iter()
            .map(|(kind, &count)| Skipped {
                kind: kind.clone(),
                count,
            })
            .collect();
        Ok(document)
    }

    // A section without its own header or footer of a kind shows the previous section's, as in Word. A kind the
    // section does not use is not read, but its reference still counts for the sections after it.
    fn band(
        &mut self,
        sect_pr: &Arc<Element>,
        relationships: &[Relationship],
        kind: &str,
        reference: &str,
        which: &str,
        used: bool,
    ) -> Result<Arc<Vec<Paragraph>>> {
        let id = sect_pr
            .named(W, reference)
            .find(|e| e.attr_ns(W, "type").unwrap_or("default") == which)
            .and_then(|e| e.attr_ns(R, "id"));
        let full = format!("{R}/{kind}");
        let found = id
            .and_then(|id| relationships.iter().find(|r| r.id == id && r.kind == full))
            .map(|r| r.target.clone());
        let key = format!("{reference}{which}");
        if let Some(f) = found
            && self.package.contains(&f)
        {
            self.last_band.insert(key.clone(), f);
        }
        let Some(target) = self.last_band.get(&key).cloned().filter(|_| used) else {
            return Ok(Arc::new(Vec::new()));
        };
        if let Some(known) = self.bands.get(&target.to_lowercase()) {
            return Ok(known.clone());
        }
        self.blocks = Vec::new();
        self.fields.clear();
        self.hiding = 0;
        self.in_band = true;
        self.part_relationships = self.package.relationships(&target)?;
        let root = self.package.xml(&target)?;
        self.blocks(&root)?;
        self.part_relationships = relationships.to_vec();
        self.in_band = false;
        let list: Vec<Paragraph> = std::mem::take(&mut self.blocks)
            .into_iter()
            .filter_map(|b| {
                if let Block::Paragraph(p) = b {
                    Some(p)
                } else {
                    None
                }
            })
            .collect();
        let band = Arc::new(list);
        self.bands.insert(target.to_lowercase(), band.clone());
        Ok(band)
    }

    // ---- block level ----

    fn blocks(&mut self, container: &Arc<Element>) -> Result<()> {
        for e in container.elements() {
            if e.is(MC, "AlternateContent") {
                if let Some(picked) = pick(e) {
                    self.blocks(picked)?;
                }
                continue;
            }
            if &*e.uri != W {
                continue;
            }
            match e.name.as_str() {
                "p" => self.paragraph(e)?,
                "tbl" => self.table(e)?,
                "sdt" => {
                    if let Some(content) = e.child(W, "sdtContent") {
                        self.blocks(content)?;
                    }
                }
                "ins" | "moveTo" => {
                    self.skip("tracked-change");
                    self.blocks(e)?;
                }
                "del" | "moveFrom" => self.skip("tracked-change"),
                "customXml" => self.blocks(e)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn paragraph(&mut self, p: &Arc<Element>) -> Result<()> {
        let p_pr = p.child(W, "pPr").cloned();
        let style_id = p_pr
            .as_ref()
            .and_then(|x| x.child(W, "pStyle"))
            .and_then(|s| s.attr_ns(W, "val"))
            .map(str::to_string);
        let key = (style_id.clone().unwrap_or_default(), self.table_key.clone());
        let known = match self.paragraph_styles.get(&key) {
            Some(k) => k.clone(),
            None => {
                let made =
                    self.styles
                        .paragraph(style_id.as_deref(), &self.theme, &self.table_layers);
                self.paragraph_styles.insert(key, made.clone());
                made
            }
        };
        let mut props = known.0.clone();
        props.apply(p_pr.as_ref());
        let mut mark = known.1.clone();
        mark.apply(p_pr.as_ref().and_then(|x| x.child(W, "rPr")), &self.theme);

        // The level's indents sit between the style and the paragraph's own.
        let label: Option<NumberLabel> = match props.num_id.filter(|&n| n > 0) {
            Some(num_id) => self.numbering.next(num_id, props.ilvl, style_id.as_deref()),
            None => None,
        };
        if let Some(label) = &label {
            props = known.0.clone();
            props.apply(label.p_pr.as_ref());
            props.apply(p_pr.as_ref());
        }

        self.pieces.clear();
        if let Some(label) = &label {
            self.label(label, &mark);
        }
        let label_tab = label
            .as_ref()
            .filter(|l| l.suffix == "tab")
            .and_then(|l| l.tab_stop);
        self.current = Some(Current {
            page_break_before: props.page_break_before == Some(true),
            props,
            mark,
            first: true,
            label_tab,
        });
        self.inline(p, &known.1)?;
        self.emit(true);
        self.current = None;
        if let Some(sect_pr) = p_pr.as_ref().and_then(|x| x.child(W, "sectPr"))
            && !self.in_band
            && !self.in_cell
        {
            self.section_ends.push((self.blocks.len(), sect_pr.clone()));
        }
        Ok(())
    }

    fn emit(&mut self, last: bool) {
        let Some(current) = self.current.as_ref() else {
            return;
        };
        let mark = current.mark.clone();
        let Some(runs) = self.take_runs(&mark, last) else {
            return;
        };
        let current = self.current.as_mut().unwrap();
        let paragraph = make(
            &current.props,
            runs,
            current.first && current.page_break_before,
            current.label_tab,
        );
        current.first = false;
        self.blocks.push(Block::Paragraph(paragraph));
    }

    fn page_break(&mut self) {
        self.emit(false);
        if let Some(c) = self.current.as_mut() {
            c.first = false;
        }
        self.blocks.push(Block::PageBreak);
    }

    // The runs collected so far, or none for the part of a paragraph before a page break that has no text.
    fn take_runs(&mut self, mark: &RunProps, last: bool) -> Option<Vec<Arc<Run>>> {
        let mut runs = Vec::new();
        for piece in std::mem::take(&mut self.pieces) {
            if piece.text.is_empty()
                && piece.format.field == RunField::None
                && piece.format.picture.is_none()
            {
                continue;
            }
            runs.push(Arc::new(Run {
                text: piece.text,
                ..piece.format
            }));
        }
        if !runs.is_empty() {
            return Some(runs);
        }
        // Nothing to show: an empty line takes the height of the paragraph mark. A part before a page break is not
        // a line at all.
        last.then(|| vec![Arc::new(format(mark, "", RunField::None, None))])
    }

    fn label(&mut self, label: &NumberLabel, mark: &RunProps) {
        if label.text.is_empty() && label.suffix == "nothing" {
            return;
        }
        let mut props = mark.clone();
        props.apply(label.r_pr.as_ref(), &self.theme);
        if label.symbol_font.is_some() {
            props.family = mark.family.clone();
        }
        let tail = match label.suffix.as_str() {
            "nothing" => "",
            "space" => " ",
            _ => "\t",
        };
        let text = format!("{}{}", label.text, tail);
        self.pieces.push(Piece {
            format: format(&props, &text, RunField::None, None),
            text,
        });
    }

    // ---- inline level ----

    fn inline(&mut self, parent: &Arc<Element>, paragraph_run: &RunProps) -> Result<()> {
        for e in parent.elements() {
            if e.is(MC, "AlternateContent") {
                if let Some(picked) = pick(e) {
                    self.inline(picked, paragraph_run)?;
                }
                continue;
            }
            if &*e.uri == MATH {
                if e.name == "oMath" || e.name == "oMathPara" {
                    self.skip("equation");
                }
                continue;
            }
            if &*e.uri != W {
                continue;
            }
            match e.name.as_str() {
                "r" => self.run(e, paragraph_run)?,
                "hyperlink" | "smartTag" | "customXml" | "dir" | "bdo" => {
                    self.inline(e, paragraph_run)?
                }
                "sdt" => {
                    if let Some(content) = e.child(W, "sdtContent") {
                        self.inline(content, paragraph_run)?;
                    }
                }
                "ins" | "moveTo" => {
                    self.skip("tracked-change");
                    self.inline(e, paragraph_run)?;
                }
                "del" | "moveFrom" => self.skip("tracked-change"),
                "fldSimple" => {
                    let mut simple = Field {
                        code: e.attr_ns(W, "instr").unwrap_or("").to_string(),
                        in_result: true,
                        classified: false,
                        outer: self.fields.is_empty(),
                        kind: RunField::None,
                        format: paragraph_run.clone(),
                    };
                    self.classify(&mut simple);
                    self.push_field(simple);
                    self.inline(e, paragraph_run)?;
                    self.pop_field();
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn run(&mut self, r: &Arc<Element>, paragraph_run: &RunProps) -> Result<()> {
        let mut props = paragraph_run.clone();
        let r_pr = r.child(W, "rPr");
        let style = r_pr
            .and_then(|p| p.child(W, "rStyle"))
            .and_then(|s| s.attr_ns(W, "val"));
        self.styles.character(style, &mut props, &self.theme);
        props.apply(r_pr, &self.theme);
        self.content(r, &props)
    }

    fn content(&mut self, run: &Arc<Element>, props: &RunProps) -> Result<()> {
        for e in run.elements() {
            if e.is(MC, "AlternateContent") {
                if let Some(picked) = pick(e) {
                    self.content(picked, props)?;
                }
                continue;
            }
            if &*e.uri != W {
                continue;
            }
            match e.name.as_str() {
                "t" => self.text(props, &e.text()),
                "tab" | "ptab" => self.text(props, "\t"),
                "cr" => self.text(props, "\n"),
                "noBreakHyphen" => self.text(props, "\u{2011}"),
                "br" => {
                    let kind = e.attr_ns(W, "type");
                    if matches!(kind, Some("page" | "column"))
                        && !self.in_band
                        && !self.in_cell
                        && self.visible(props)
                    {
                        if self.current.is_some() {
                            self.page_break();
                        }
                    } else {
                        self.text(props, "\n");
                    }
                }
                "instrText" => {
                    if let Some(open) = self.fields.last_mut()
                        && !open.in_result
                    {
                        open.code.push_str(&e.text());
                    }
                }
                "fldChar" => self.field_char(e.attr_ns(W, "fldCharType"), props),
                "drawing" => {
                    if self.visible(props) && !self.picture(e, props)? {
                        self.skip(drawing(e, "drawing"));
                    }
                }
                "pict" => {
                    if self.visible(props) {
                        self.skip(drawing(e, "shape"));
                    }
                }
                "object" => {
                    if self.visible(props) {
                        self.skip("drawing");
                    }
                }
                "footnoteReference" => self.skip("footnote"),
                "endnoteReference" => self.skip("endnote"),
                "commentReference" => self.skip("comment"),
                _ => {}
            }
        }
        Ok(())
    }

    // A picture in line, or a floating one put in line at its anchor. Anything else in the drawing is left to the
    // caller to report.
    fn picture(&mut self, drawing: &Arc<Element>, props: &RunProps) -> Result<bool> {
        let Some(frame) = drawing
            .child(WP, "inline")
            .or_else(|| drawing.child(WP, "anchor"))
        else {
            return Ok(false);
        };
        let Some(extent) = frame.child(WP, "extent") else {
            return Ok(false);
        };
        let Some(data) = descendant(frame, "graphicData") else {
            return Ok(false);
        };
        if !data.attr("uri").unwrap_or("").ends_with("/picture") {
            return Ok(false);
        }
        let fill = descendant(data, "blipFill");
        let blip = fill.and_then(|f| descendant(f, "blip"));
        let id = blip.and_then(|b| b.attr_ns(R, "embed"));
        let image = format!("{R}/image");
        let target = id
            .and_then(|id| {
                self.part_relationships
                    .iter()
                    .find(|r| r.id == id && r.kind == image)
            })
            .map(|r| r.target.clone());
        let width = number(extent.attr("cx")).map_or(0.0, |v| v / EMU_PER_POINT);
        let height = number(extent.attr("cy")).map_or(0.0, |v| v / EMU_PER_POINT);
        let Some(target) = target else {
            return Ok(false);
        };
        if !self.package.contains(&target)
            || width.is_nan()
            || width <= 0.0
            || height.is_nan()
            || height <= 0.0
            || self.pictures >= MAX_PICTURES
        {
            return Ok(false);
        }
        let key = target.to_lowercase();
        let bytes = match self.picture_data.get(&key) {
            Some(b) => b.clone(),
            None => {
                let b = Arc::new(self.package.bytes(&target)?);
                self.picture_data.insert(key, b.clone());
                b
            }
        };
        let crop = fill.and_then(|f| f.child(A, "srcRect"));
        let edge = |name: &str| {
            (number(crop.and_then(|c| c.attr(name))).unwrap_or(0.0) / 100_000.0).clamp(0.0, 0.95)
        };
        self.pictures += 1;
        if frame.name == "anchor" {
            self.skip("floating-picture");
        }
        let picture = Picture {
            data: bytes,
            width: width.min(MAX_PICTURE_SIDE),
            height: height.min(MAX_PICTURE_SIDE),
            crop_left: edge("l"),
            crop_top: edge("t"),
            crop_right: edge("r"),
            crop_bottom: edge("b"),
        };
        self.pieces.push(Piece {
            format: format(props, "", RunField::None, Some(picture)),
            text: String::new(),
        });
        Ok(true)
    }

    fn visible(&self, props: &RunProps) -> bool {
        props.hidden != Some(true) && !self.suppressed()
    }

    fn suppressed(&self) -> bool {
        self.hiding > 0
    }

    fn push_field(&mut self, field: Field) {
        self.hiding += usize::from(!field.in_result || field.kind != RunField::None);
        self.fields.push(field);
    }

    fn pop_field(&mut self) -> Option<Field> {
        let field = self.fields.pop()?;
        self.hiding -= usize::from(!field.in_result || field.kind != RunField::None);
        Some(field)
    }

    // ---- fields ----

    fn field_char(&mut self, kind: Option<&str>, props: &RunProps) {
        match kind {
            Some("begin") => {
                let outer = self.fields.is_empty();
                self.push_field(Field {
                    code: String::new(),
                    in_result: false,
                    classified: false,
                    outer,
                    kind: RunField::None,
                    format: props.clone(),
                });
            }
            Some("separate") => {
                if let Some(mut field) = self.pop_field() {
                    field.in_result = true;
                    self.classify(&mut field);
                    self.push_field(field);
                }
            }
            Some("end") => {
                if let Some(mut done) = self.pop_field() {
                    self.classify(&mut done);
                }
            }
            _ => {}
        }
    }

    // PAGE and NUMPAGES in a header or footer become field runs; every other field keeps the text it last showed.
    fn classify(&mut self, field: &mut Field) {
        if field.classified {
            return;
        }
        field.classified = true;
        let code = field.code.trim();
        let name_end = code.find([' ', '\t', '\r', '\n']).unwrap_or(code.len());
        let name = upper(&code[..name_end]);
        if name == "PAGE" || name == "NUMPAGES" {
            if !self.in_band {
                return;
            }
            field.kind = if name == "PAGE" {
                RunField::PageNumber
            } else {
                RunField::PageCount
            };
            let props = field.format.clone();
            self.add(&props, "", field.kind);
        } else if field.outer && name != "HYPERLINK" && !name.is_empty() {
            self.skip("field");
        }
    }

    // ---- text ----

    fn text(&mut self, props: &RunProps, text: &str) {
        if text.is_empty() || !self.visible(props) {
            return;
        }
        let text = if props.caps == Some(true) {
            upper(text)
        } else {
            text.to_string()
        };
        if props.rtl == Some(true) || props.complex == Some(true) {
            self.add(&complex_props(props), &text, RunField::None);
            return;
        }
        // The letters of Hebrew and Arabic take the complex-script font and size; what has no script goes with its
        // neighbor.
        for (part, complex) in script_runs::split(&text) {
            if complex {
                self.add(&complex_props(props), &part, RunField::None);
            } else {
                self.add(props, &part, RunField::None);
            }
        }
    }

    fn add(&mut self, props: &RunProps, text: &str, field: RunField) {
        let run = format(props, text, field, None);
        if field == RunField::None
            && let Some(last) = self.pieces.last_mut()
            && same(&last.format, &run)
        {
            last.text.push_str(text);
            return;
        }
        self.pieces.push(Piece {
            format: run,
            text: text.to_string(),
        });
    }
}

fn complex_props(p: &RunProps) -> RunProps {
    let mut copy = p.clone();
    copy.family = p.cs_family.clone().or_else(|| p.family.clone());
    copy.size = p.cs_size.or(p.size);
    copy.bold = p.cs_bold.or(p.bold);
    copy.italic = p.cs_italic.or(p.italic);
    copy
}

fn same(a: &Run, b: &Run) -> bool {
    a.field == RunField::None
        && b.field == RunField::None
        && a.picture.is_none()
        && b.picture.is_none()
        && a.family == b.family
        && a.size == b.size
        && a.bold == b.bold
        && a.italic == b.italic
        && a.rtl == b.rtl
        && a.underline == b.underline
        && a.strike == b.strike
        && a.color == b.color
        && a.highlight == b.highlight
        && a.shift == b.shift
}

fn format(p: &RunProps, text: &str, field: RunField, picture: Option<Picture>) -> Run {
    let mut size = p.size.unwrap_or(10.0);
    let mut shift = 0.0;
    if p.vertical == Some(1) {
        shift = size * 0.33;
        size *= 2.0 / 3.0;
    } else if p.vertical == Some(-1) {
        shift = -size * 0.14;
        size *= 2.0 / 3.0;
    }
    Run {
        text: text.to_string(),
        family: p
            .family
            .clone()
            .unwrap_or_else(|| "Times New Roman".to_string()),
        size,
        bold: p.bold == Some(true),
        italic: p.italic == Some(true),
        underline: p.underline == Some(true),
        strike: p.strike == Some(true),
        color: p.color.unwrap_or(0),
        highlight: p.highlight.filter(|&h| h >= 0),
        shift,
        field,
        rtl: p.rtl == Some(true),
        picture,
    }
}

fn make(
    p: &ParaProps,
    runs: Vec<Arc<Run>>,
    page_break_before: bool,
    label_tab: Option<f64>,
) -> Paragraph {
    let mut rule = match p.line_rule.as_deref() {
        Some("exact") => LineRule::Exact,
        Some("atLeast") => LineRule::AtLeast,
        _ => LineRule::Multiple,
    };
    let mut spacing = 1.0;
    match p.line.filter(|&l| l > 0.0) {
        Some(line) => {
            spacing = if rule == LineRule::Multiple {
                (line / 240.0).min(132.0)
            } else {
                (line / 20.0).clamp(1.0, 1584.0)
            };
        }
        None => rule = LineRule::Multiple,
    }
    let bidi = p.bidi == Some(true);
    let align = p.align.unwrap_or(Align::Left);
    Paragraph {
        runs,
        // Word reads left, right, start and end in a right-to-left paragraph as the leading and trailing edge, so
        // the sides swap.
        align: if bidi { align.mirrored() } else { align },
        right_to_left: bidi,
        left: p.left.unwrap_or(0.0),
        right: p.right.unwrap_or(0.0),
        first_line: p.first.unwrap_or(0.0),
        before: p.before.unwrap_or(0.0).max(0.0),
        after: p.after.unwrap_or(0.0).max(0.0),
        line_spacing: spacing,
        rule,
        keep_with_next: p.keep_next == Some(true),
        page_break_before,
        widow_control: p.widow != Some(false),
        label_tab,
    }
}

fn descendant<'e>(parent: &'e Arc<Element>, name: &str) -> Option<&'e Arc<Element>> {
    for child in parent.elements() {
        if child.name == name {
            return Some(child);
        }
        if let Some(found) = descendant(child, name) {
            return Some(found);
        }
    }
    None
}

fn drawing(e: &Arc<Element>, fallback: &'static str) -> &'static str {
    #[derive(Default)]
    struct Seen {
        text: bool,
        chart: bool,
        picture: bool,
        shape: bool,
    }
    fn walk(x: &Arc<Element>, seen: &mut Seen) {
        if x.is(MC, "AlternateContent") {
            if let Some(picked) = pick(x) {
                walk(picked, seen);
            }
            return;
        }
        match x.name.as_str() {
            "txbxContent" | "textbox" => seen.text = true,
            "pic" | "imagedata" => seen.picture = true,
            "wsp" => seen.shape = true,
            "graphicData" => {
                let uri = x.attr("uri").unwrap_or("");
                if uri.ends_with("/chart") {
                    seen.chart = true;
                } else if uri.ends_with("/picture") {
                    seen.picture = true;
                }
            }
            _ => {}
        }
        for child in x.elements() {
            walk(child, seen);
        }
    }
    let mut seen = Seen::default();
    walk(e, &mut seen);
    if seen.text {
        "text-box"
    } else if seen.chart {
        "chart"
    } else if seen.picture {
        "picture"
    } else if seen.shape {
        "shape"
    } else {
        fallback
    }
}
