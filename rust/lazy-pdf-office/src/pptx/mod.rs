//! Reads a .pptx package into the slides it shows: the background and the shapes that can be drawn, positioned in points
//! and with text resolved through slide, layout, master and presentation defaults. Hidden slides are left out. What it
//! does not carry over is counted in `PptxPresentation::skipped`.

mod colors;
mod frames;
mod geometry;
mod layout;
mod model;
mod shapes;
mod text;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use crate::docx::styles::DocxTheme;
use crate::docx::{A, number};
use crate::error::{Error, Result};
use crate::model::{Picture, Skipped, UNREADABLE_PICTURE};
use crate::opc::{OFFICE_DOCUMENT, OpcPackage, Relationship};
use crate::xml::Element;
use crate::zip::ZipLimits;
use colors::PptxColors;
pub(crate) use layout::layout;
use model::{GRADIENT, HIDDEN_SLIDE, MAX_SIDE, MIN_SIDE};
pub use model::{
    PptxBackground, PptxBody, PptxLimits, PptxPresentation, PptxShape, PptxSlide, PptxTable,
};
use shapes::EMU_PER_POINT;

pub const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const DEFAULT_WIDTH: f64 = 720.0;
const DEFAULT_HEIGHT: f64 = 540.0;

pub(crate) fn group_of(kind: Option<&str>) -> &'static str {
    match kind {
        Some("title" | "ctrTitle") => "title",
        Some("dt") => "dt",
        Some("ftr") => "ftr",
        Some("sldNum") => "sldNum",
        Some("hdr") => "hdr",
        _ => "body",
    }
}

pub(crate) struct Placeholder {
    pub kind: Option<String>,
    pub index: i32,
    pub shape: Arc<Element>,
}

// The placeholders of a layout or master, with the first of each kind and the first of each index and kind found at
// once: a slide with thousands of them would otherwise search the list for every shape.
#[derive(Default)]
pub(crate) struct Placeholders {
    list: Vec<Placeholder>,
    exact: HashMap<(i32, &'static str), usize>,
    first: HashMap<&'static str, usize>,
}

// A slide placeholder finds its twin in the layout by index first; a layout placeholder finds its twin in the master
// by kind.
pub(crate) fn match_placeholder<'a>(
    list: &'a Placeholders,
    kind: Option<&str>,
    index: i32,
    by_index: bool,
) -> Option<&'a Placeholder> {
    let group = group_of(kind);
    if by_index && let Some(&at) = list.exact.get(&(index, group)) {
        return Some(&list.list[at]);
    }
    list.first.get(group).map(|&at| &list.list[at])
}

type Shared = RefCell<Option<Rc<Vec<Arc<PptxShape>>>>>;

// A slide master or a slide layout, read once however many slides use it.
pub(crate) struct Template {
    root: Arc<Element>,
    relationships: Vec<Relationship>,
    colors: PptxColors,
    pub placeholders: Placeholders,
    master: Option<Rc<Template>>,
    pub theme: Option<Arc<Element>>,
    show_master_shapes: bool,
    // The layout's own shapes and the master's as they come out under this layout's color map.
    shapes: Shared,
    master_shapes: Shared,
}

pub(crate) struct Scope<'a> {
    pub layout: Option<&'a Template>,
    pub master: &'a Template,
    pub colors: &'a PptxColors,
    pub relationships: &'a [Relationship],
}

pub(crate) struct Reader<'a> {
    package: &'a OpcPackage<'a>,
    limits: PptxLimits,
    skipped: BTreeMap<String, usize>,
    masters: HashMap<String, Rc<Template>>,
    layouts: HashMap<String, Rc<Template>>,
    pictures: HashMap<String, Arc<Vec<u8>>>,
    default_style: Option<Arc<Element>>,
    width: f64,
    height: f64,
    total_text: u64,
    drawn: u64,
    picture_count: usize,
    total_paragraphs: u64,
    total_cells: u64,
}

pub fn read(data: &[u8]) -> Result<PptxPresentation> {
    read_with(data, &ZipLimits::default(), &PptxLimits::default())
}

pub fn read_with(data: &[u8], zip: &ZipLimits, limits: &PptxLimits) -> Result<PptxPresentation> {
    if data.len() >= 4 && data[..4] == [0xD0, 0xCF, 0x11, 0xE0] {
        return Err(Error::unsupported(
            "This is a PowerPoint 97-2003 file. Save it as .pptx first.",
        ));
    }
    let package = OpcPackage::open(data, zip)?;
    Reader {
        package: &package,
        limits: *limits,
        skipped: BTreeMap::new(),
        masters: HashMap::new(),
        layouts: HashMap::new(),
        pictures: HashMap::new(),
        default_style: None,
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        total_text: 0,
        drawn: 0,
        picture_count: 0,
        total_paragraphs: 0,
        total_cells: 0,
    }
    .run()
}

fn side(size: Option<&Arc<Element>>, name: &str, fallback: f64) -> f64 {
    match number(size.and_then(|s| s.attr(name))) {
        Some(emu) if emu > 0.0 => (emu / EMU_PER_POINT).clamp(MIN_SIDE, MAX_SIDE),
        _ => fallback,
    }
}

pub(crate) fn tree(root: &Element) -> Option<&Arc<Element>> {
    root.child(P, "cSld").and_then(|c| c.child(P, "spTree"))
}

pub(crate) fn placeholder_of(shape: &Element) -> Option<&Arc<Element>> {
    shape
        .child(P, "nvSpPr")
        .and_then(|n| n.child(P, "nvPr"))
        .and_then(|n| n.child(P, "ph"))
}

// The elements of a shape tree, with the choice of an alternate content block in place of the block itself.
pub(crate) fn children(tree: Option<&Arc<Element>>) -> Vec<Arc<Element>> {
    let mut list = Vec::new();
    if let Some(tree) = tree {
        for e in tree.elements() {
            if e.is(MC, "AlternateContent") {
                let picked = e
                    .named(MC, "Choice")
                    .next()
                    .or_else(|| e.named(MC, "Fallback").next());
                list.extend(children(picked));
            } else {
                list.push(e.clone());
            }
        }
    }
    list
}

fn placeholders(root: &Element) -> Placeholders {
    let mut found = Placeholders::default();
    for sp in children(tree(root)).iter().filter(|e| e.is(P, "sp")) {
        let Some(ph) = placeholder_of(sp) else {
            continue;
        };
        let index = shapes::placeholder_index(ph);
        let kind = ph.attr("type").map(str::to_string);
        let group = group_of(kind.as_deref());
        let at = found.list.len();
        found.exact.entry((index, group)).or_insert(at);
        found.first.entry(group).or_insert(at);
        found.list.push(Placeholder {
            kind,
            index,
            shape: sp.clone(),
        });
    }
    found
}

fn related<'r>(relationships: &'r [Relationship], suffix: &str) -> Option<&'r str> {
    relationships
        .iter()
        .find(|r| r.kind.ends_with(suffix))
        .map(|r| r.target.as_str())
}

fn off(value: Option<&str>) -> bool {
    matches!(value, Some("0" | "false"))
}

// The color map a part overrides its parent's with, if it does.
fn remapped(root: &Element, inherited: &PptxColors) -> Option<PptxColors> {
    root.child(P, "clrMapOvr")
        .and_then(|o| o.child(A, "overrideClrMapping"))
        .map(|over| inherited.with_map(PptxColors::read_map(Some(over))))
}

impl<'a> Reader<'a> {
    fn skip(&mut self, kind: &str) {
        *self.skipped.entry(kind.to_string()).or_insert(0) += 1;
    }

    pub(crate) fn charge_cells(&mut self, cells: u64) -> Result<()> {
        self.total_cells += cells;
        if self.total_cells > self.limits.max_total_cells {
            return Err(Error::unsupported(
                "The presentation has too many table cells.",
            ));
        }
        Ok(())
    }

    fn run(&mut self) -> Result<PptxPresentation> {
        let main = self
            .package
            .relationships("")?
            .into_iter()
            .find(|r| r.kind == OFFICE_DOCUMENT)
            .map(|r| r.target)
            .ok_or_else(|| Error::damaged("The file has no main presentation part."))?;
        if !self.package.contains(&main) {
            return Err(Error::damaged(format!("The package has no part {main}.")));
        }
        match self.package.content_type(&main) {
            Some(t) if t.contains("presentationml") => {}
            _ => {
                return Err(Error::unsupported(
                    "The file is not a PowerPoint presentation.",
                ));
            }
        }
        let root = self.package.xml(&main)?;
        if !root.is(P, "presentation") {
            return Err(Error::unsupported(
                "The presentation is not in the PowerPoint 2007 format.",
            ));
        }

        let size = root.child(P, "sldSz");
        self.width = side(size, "cx", DEFAULT_WIDTH);
        self.height = side(size, "cy", DEFAULT_HEIGHT);
        self.default_style = root.child(P, "defaultTextStyle").cloned();
        let first = number(root.attr("firstSlideNum"))
            .unwrap_or(1.0)
            .clamp(0.0, 32767.0) as i32;

        let relationships = self.package.relationships(&main)?;
        let ids: Vec<&Arc<Element>> = root
            .child(P, "sldIdLst")
            .map(|l| l.named(P, "sldId").collect())
            .unwrap_or_default();
        if ids.len() > self.limits.max_slides {
            return Err(Error::unsupported("The presentation has too many slides."));
        }
        // The first slide relationship of each id.
        let mut slides: HashMap<&str, &str> = HashMap::new();
        for r in relationships.iter().filter(|r| r.kind.ends_with("/slide")) {
            slides.entry(r.id.as_str()).or_insert(r.target.as_str());
        }

        let mut presentation = PptxPresentation {
            width: self.width,
            height: self.height,
            slides: Vec::new(),
            skipped: Vec::new(),
        };
        for (i, id) in ids.iter().enumerate() {
            let target = id.attr_ns(R, "id").and_then(|id| slides.get(id)).copied();
            let Some(target) = target.filter(|t| self.package.contains(t)) else {
                continue;
            };
            let slide = self.package.xml(target)?;
            if !slide.is(P, "sld") {
                continue;
            }
            if off(slide.attr("show")) {
                self.skip(HIDDEN_SLIDE);
                continue;
            }
            let slide = self.slide(&slide, target, first + i as i32)?;
            presentation.slides.push(slide);
        }
        if presentation.slides.is_empty() {
            return Err(Error::unsupported(
                "The presentation has no slides to show.",
            ));
        }
        presentation.skipped = self
            .skipped
            .iter()
            .map(|(kind, count)| Skipped {
                kind: kind.clone(),
                count: *count,
            })
            .collect();
        Ok(presentation)
    }

    fn master(&mut self, part: Option<&str>) -> Result<Rc<Template>> {
        let part = part.unwrap_or("");
        if let Some(known) = self.masters.get(part) {
            return Ok(known.clone());
        }
        let present = !part.is_empty() && self.package.contains(part);
        let root = if present {
            self.package.xml(part)?
        } else {
            Arc::new(Element::new(P, "sldMaster"))
        };
        let relationships = if present {
            self.package.relationships(part)?
        } else {
            Vec::new()
        };
        let theme_part = related(&relationships, "/theme");
        let theme_root = match theme_part {
            Some(t) if self.package.contains(t) => Some(self.package.xml(t)?),
            _ => None,
        };
        let colors = PptxColors::new(
            DocxTheme::read(theme_root.as_ref()),
            PptxColors::read_map(root.child(P, "clrMap")),
        );
        let template = Rc::new(Template {
            placeholders: placeholders(&root),
            root,
            relationships,
            colors,
            master: None,
            theme: theme_root,
            show_master_shapes: true,
            shapes: RefCell::new(None),
            master_shapes: RefCell::new(None),
        });
        self.masters.insert(part.to_string(), template.clone());
        Ok(template)
    }

    fn layout(&mut self, part: Option<&str>) -> Result<Rc<Template>> {
        let part = part.unwrap_or("");
        if let Some(known) = self.layouts.get(part) {
            return Ok(known.clone());
        }
        let present = !part.is_empty() && self.package.contains(part);
        let root = if present {
            self.package.xml(part)?
        } else {
            Arc::new(Element::new(P, "sldLayout"))
        };
        let relationships = if present {
            self.package.relationships(part)?
        } else {
            Vec::new()
        };
        let master = self.master(related(&relationships, "/slideMaster"))?;
        let colors = remapped(&root, &master.colors).unwrap_or_else(|| master.colors.clone());
        let template = Rc::new(Template {
            placeholders: placeholders(&root),
            show_master_shapes: !off(root.attr("showMasterSp")),
            theme: master.theme.clone(),
            master: Some(master),
            root,
            relationships,
            colors,
            shapes: RefCell::new(None),
            master_shapes: RefCell::new(None),
        });
        self.layouts.insert(part.to_string(), template.clone());
        Ok(template)
    }

    fn slide(&mut self, root: &Arc<Element>, part: &str, number: i32) -> Result<PptxSlide> {
        let relationships = self.package.relationships(part)?;
        let layout = self.layout(related(&relationships, "/slideLayout"))?;
        let master = layout.master.clone().expect("a layout has a master");
        let over = remapped(root, &layout.colors);
        let overridden = over.is_some();
        let colors = over.unwrap_or_else(|| layout.colors.clone());

        let mut shapes: Vec<Arc<PptxShape>> = Vec::new();
        if !off(root.attr("showMasterSp")) {
            if layout.show_master_shapes {
                let inherited =
                    self.inherited(&master, &master, &colors, overridden, &layout.master_shapes)?;
                shapes.extend(inherited.iter().cloned());
            }
            let inherited =
                self.inherited(&layout, &master, &colors, overridden, &layout.shapes)?;
            shapes.extend(inherited.iter().cloned());
            // Shared shapes are read once but laid out on every slide, so their text counts again here.
            for shape in &shapes {
                let Some(body) = &shape.body else {
                    continue;
                };
                for paragraph in &body.paragraphs {
                    for run in &paragraph.runs {
                        self.total_text += run.text.encode_utf16().count() as u64;
                    }
                }
            }
            if self.total_text > self.limits.max_total_text {
                return Err(Error::unsupported("The presentation has too much text."));
            }
        }
        let scope = Scope {
            layout: Some(&layout),
            master: &master,
            colors: &colors,
            relationships: &relationships,
        };
        shapes.extend(self.shapes(root, &scope, true)?);
        self.drawn += shapes.len() as u64;
        if self.drawn > self.limits.max_drawn_shapes {
            return Err(Error::unsupported("The presentation has too many shapes."));
        }

        let background = self.background(root, &relationships, &colors, &layout, &master)?;
        Ok(PptxSlide {
            number,
            background,
            shapes,
        })
    }

    // A slide that overrides the color map gets its own copy; the others share what the layout cached.
    fn inherited(
        &mut self,
        source: &Rc<Template>,
        master: &Rc<Template>,
        colors: &PptxColors,
        overridden: bool,
        cache: &Shared,
    ) -> Result<Rc<Vec<Arc<PptxShape>>>> {
        if !overridden && let Some(known) = cache.borrow().as_ref() {
            return Ok(known.clone());
        }
        let scope = Scope {
            layout: None,
            master,
            colors,
            relationships: &source.relationships,
        };
        let made = Rc::new(self.static_shapes(&source.root, &scope)?);
        if !overridden {
            *cache.borrow_mut() = Some(made.clone());
        }
        Ok(made)
    }

    fn background(
        &mut self,
        slide: &Arc<Element>,
        relationships: &[Relationship],
        colors: &PptxColors,
        layout: &Template,
        master: &Template,
    ) -> Result<Option<PptxBackground>> {
        let theme = master.theme.as_ref();
        if let Some(own) = self.says(slide, relationships, colors, theme)? {
            return Ok(own);
        }
        if let Some(inherited) = self.says(&layout.root, &layout.relationships, colors, theme)? {
            return Ok(inherited);
        }
        Ok(self
            .says(&master.root, &master.relationships, colors, theme)?
            .flatten())
    }

    // None when the part says nothing about its background; else what it says, which may be nothing.
    fn says(
        &mut self,
        root: &Arc<Element>,
        relationships: &[Relationship],
        colors: &PptxColors,
        theme: Option<&Arc<Element>>,
    ) -> Result<Option<Option<PptxBackground>>> {
        let Some(bg) = root.child(P, "cSld").and_then(|c| c.child(P, "bg")) else {
            return Ok(None);
        };
        if let Some(properties) = bg.child(P, "bgPr") {
            for e in properties.elements() {
                if &*e.uri != A {
                    continue;
                }
                match e.name.as_str() {
                    "solidFill" => {
                        return Ok(Some(Some(PptxBackground {
                            color: colors.first(Some(e), None),
                            picture: None,
                        })));
                    }
                    "gradFill" => {
                        self.skip(GRADIENT);
                        return Ok(Some(Some(PptxBackground {
                            color: colors
                                .first(e.child(A, "gsLst").and_then(|l| l.child(A, "gs")), None),
                            picture: None,
                        })));
                    }
                    "blipFill" => {
                        let picture = self.picture(e, relationships, self.width, self.height)?;
                        return Ok(Some(Some(PptxBackground {
                            color: None,
                            picture,
                        })));
                    }
                    "noFill" | "pattFill" | "grpFill" => return Ok(Some(None)),
                    _ => {}
                }
            }
            return Ok(None);
        }
        if let Some(reference) = bg.child(P, "bgRef") {
            let mut color = colors.first(Some(reference), None);
            // 1001 and up name an entry of the theme's background fills, which holds the color of the reference as phClr.
            if let Some(idx) = number(reference.attr("idx")).filter(|i| *i >= 1001.0)
                && color.is_some()
            {
                let at = idx as i64 - 1001;
                let entry = theme
                    .and_then(|t| t.child(A, "themeElements"))
                    .and_then(|t| t.child(A, "fmtScheme"))
                    .and_then(|t| t.child(A, "bgFillStyleLst"))
                    .and_then(|list| {
                        usize::try_from(at)
                            .ok()
                            .and_then(|at| list.elements().nth(at))
                    });
                match entry {
                    Some(e) if e.name == "solidFill" => {
                        color = colors.first(Some(e), color).or(color);
                    }
                    Some(e) if e.name == "gradFill" => {
                        self.skip(GRADIENT);
                        color = colors
                            .first(e.child(A, "gsLst").and_then(|l| l.child(A, "gs")), color)
                            .or(color);
                    }
                    _ => {}
                }
            }
            return Ok(Some(Some(PptxBackground {
                color,
                picture: None,
            })));
        }
        Ok(None)
    }

    // A picture of the given size in points; a missing or linked picture is counted as an unreadable one.
    pub(crate) fn picture(
        &mut self,
        blip_fill: &Arc<Element>,
        relationships: &[Relationship],
        width: f64,
        height: f64,
    ) -> Result<Option<Picture>> {
        let id = blip_fill
            .child(A, "blip")
            .and_then(|b| b.attr_ns(R, "embed"));
        let target = id.and_then(|id| {
            relationships
                .iter()
                .find(|r| r.id == id && r.kind.ends_with("/image"))
                .map(|r| r.target.as_str())
        });
        let Some(target) = target.filter(|t| self.package.contains(t)) else {
            self.skip(UNREADABLE_PICTURE);
            return Ok(None);
        };
        self.picture_count += 1;
        if self.picture_count > self.limits.max_pictures {
            self.skip(UNREADABLE_PICTURE);
            return Ok(None);
        }
        let key = target.to_lowercase();
        let data = match self.pictures.get(&key) {
            Some(data) => data.clone(),
            None => {
                let data = Arc::new(self.package.bytes(target)?);
                self.pictures.insert(key, data.clone());
                data
            }
        };
        let crop = blip_fill.child(A, "srcRect");
        let edge = |name: &str| {
            (number(crop.and_then(|c| c.attr(name))).unwrap_or(0.0) / 100_000.0).clamp(0.0, 0.95)
        };
        Ok(Some(Picture {
            data,
            width,
            height,
            crop_left: edge("l"),
            crop_top: edge("t"),
            crop_right: edge("r"),
            crop_bottom: edge("b"),
        }))
    }
}
