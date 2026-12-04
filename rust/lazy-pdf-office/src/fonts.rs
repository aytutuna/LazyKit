//! The font lookup of the converter and the faces it measures with.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use lazy_pdf_embed::{FontFile, FontSource, FontStyles, HarfShaper, ShapedGlyph, Shaper};
use lazy_pdf_fonts::TrueTypeFont;

pub const DEFAULT_FAMILY: &str = "Carlito";

// Office name (lower case) to the bundled family that has the same advance widths.
const COMPATIBLE: [(&str, &str); 8] = [
    ("calibri", "Carlito"),
    ("cambria", "Caladea"),
    ("arial", "Liberation Sans"),
    ("helvetica", "Liberation Sans"),
    ("times new roman", "Liberation Serif"),
    ("times", "Liberation Serif"),
    ("courier new", "Liberation Mono"),
    ("courier", "Liberation Mono"),
];

// Tried in this order when the family of a run has no glyph for a character.
const FALLBACKS: [&str; 10] = [
    "Segoe UI",
    "Segoe UI Symbol",
    "Microsoft YaHei",
    "Yu Gothic",
    "Malgun Gothic",
    "Arial Unicode MS",
    "PingFang SC",
    "Hiragino Sans",
    "Apple SD Gothic Neo",
    "Liberation Sans",
];

/// The font lookup of the converter: the font a document names, if it is installed; else the bundled font with the
/// same metrics, so lines and pages break where Word broke them; else the bundled default.
pub struct OfficeFontSource {
    installed: Option<Box<dyn FontSource>>,
    bundled: Option<Box<dyn FontSource>>,
    loaded: Mutex<HashMap<(String, FontStyles), Option<Arc<FontFile>>>>,
    shaping: bool,
}

impl OfficeFontSource {
    pub fn new(
        installed: Option<Box<dyn FontSource>>,
        bundled: Option<Box<dyn FontSource>>,
    ) -> OfficeFontSource {
        OfficeFontSource {
            installed,
            bundled,
            loaded: Mutex::new(HashMap::new()),
            shaping: true,
        }
    }

    /// Measures joined Arabic with the cmap's advances instead of the shaper's, as the reference does when the app has
    /// no shaper of its own.
    pub fn without_shaping(mut self) -> OfficeFontSource {
        self.shaping = false;
        self
    }

    pub(crate) fn shaping(&self) -> bool {
        self.shaping
    }

    pub fn find_shared(&self, family: &str, style: FontStyles) -> Option<Arc<FontFile>> {
        if let Some(file) = self.installed.as_ref().and_then(|s| s.find(family, style)) {
            return Some(Arc::new(file));
        }
        self.bundled.as_ref()?;
        // A document that names a bundled family itself (Carlito) gets it as it is.
        let folded = fold(family);
        let bundled = COMPATIBLE
            .iter()
            .find(|(office, _)| *office == folded)
            .map_or(family, |(_, bundled)| bundled);
        self.find_bundled(bundled, style)
            .or_else(|| self.find_bundled(DEFAULT_FAMILY, style))
    }

    // Names the bundled source does not know all end up at the default; handing back the same file keeps a document
    // with thousands of made-up names from reading and parsing the default font once per name.
    fn find_bundled(&self, family: &str, style: FontStyles) -> Option<Arc<FontFile>> {
        let key = (fold(family), style);
        if let Some(known) = self.loaded.lock().ok()?.get(&key) {
            return known.clone();
        }
        let file = self.bundled.as_ref()?.find(family, style).map(Arc::new);
        self.loaded.lock().ok()?.insert(key, file.clone());
        file
    }
}

impl FontSource for OfficeFontSource {
    fn find(&self, family: &str, style: FontStyles) -> Option<FontFile> {
        self.find_shared(family, style).map(|f| (*f).clone())
    }
}

// Only A-Z fold, so every engine matches without depending on its own case tables.
fn fold(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

/// One font file at one style, parsed for measuring.
pub struct FontFace {
    pub family: String,
    pub style: FontStyles,
    pub font: TrueTypeFont,
    pub file: Arc<FontFile>,
    /// In em, the line gap included so that a single-spaced line is ascent plus descent.
    pub ascent: f64,
    pub descent: f64,
    advances: RefCell<HashMap<i32, f64>>,
}

impl FontFace {
    fn new(family: &str, style: FontStyles, font: TrueTypeFont, file: Arc<FontFile>) -> FontFace {
        let upem = font.units_per_em as f64;
        FontFace {
            family: family.to_string(),
            style,
            ascent: (font.ascent + font.line_gap) as f64 / upem,
            descent: -(font.descent as f64) / upem,
            font,
            file,
            advances: RefCell::new(HashMap::new()),
        }
    }

    pub fn covers(&self, code_point: i32) -> bool {
        self.font.glyph_for_code_point(i64::from(code_point)) != 0
    }

    /// In em; no kerning.
    pub fn advance(&self, code_point: i32) -> f64 {
        if let Some(known) = self.advances.borrow().get(&code_point) {
            return *known;
        }
        let glyph = self.font.glyph_for_code_point(i64::from(code_point));
        let advance = self.font.advance(glyph) as f64 / self.font.units_per_em as f64;
        self.advances.borrow_mut().insert(code_point, advance);
        advance
    }
}

type FileKey = (usize, i64, FontStyles);

/// The faces a document asks for, and per character the face that has a glyph.
pub struct LayoutFonts<'a> {
    source: &'a OfficeFontSource,
    faces: RefCell<HashMap<(String, FontStyles), Option<Rc<FontFace>>>>,
    by_file: RefCell<HashMap<FileKey, (Arc<FontFile>, Option<Rc<FontFace>>)>>,
    chosen: RefCell<HashMap<(usize, i32), Option<Rc<FontFace>>>>,
    /// Code points no face could draw.
    pub missing: RefCell<BTreeSet<i32>>,
    budget: Cell<u64>,
    memory: Rc<Cell<u64>>,
    shapers: RefCell<HashMap<usize, Option<HarfShaper>>>,
}

impl<'a> LayoutFonts<'a> {
    pub fn new(source: &'a OfficeFontSource, budget: crate::Budget) -> LayoutFonts<'a> {
        LayoutFonts {
            source,
            budget: Cell::new(budget.work),
            memory: Rc::new(Cell::new(budget.bytes)),
            shapers: RefCell::new(HashMap::new()),
            faces: RefCell::new(HashMap::new()),
            by_file: RefCell::new(HashMap::new()),
            chosen: RefCell::new(HashMap::new()),
            missing: RefCell::new(BTreeSet::new()),
        }
    }

    pub fn source(&self) -> &'a OfficeFontSource {
        self.source
    }

    pub fn find(&self, family: &str, style: FontStyles) -> Option<Rc<FontFace>> {
        let key = (fold(family), style);
        if let Some(known) = self.faces.borrow().get(&key) {
            return known.clone();
        }
        let mut face = None;
        if let Some(file) = self.source.find_shared(family, style) {
            // Names that resolve to the same file share one face (and one embedded subset); the first name stays on it.
            let file_key = (Arc::as_ptr(&file) as usize, file.collection_index, style);
            let known = self.by_file.borrow().get(&file_key).map(|e| e.1.clone());
            face = match known {
                Some(face) => face,
                None => {
                    let parsed = TrueTypeFont::parse(&file.data, file.collection_index)
                        .filter(|f| f.units_per_em > 0)
                        .map(|font| Rc::new(FontFace::new(family, style, font, file.clone())));
                    self.by_file
                        .borrow_mut()
                        .insert(file_key, (file, parsed.clone()));
                    parsed
                }
            };
        }
        self.faces.borrow_mut().insert(key, face.clone());
        face
    }

    /// The face to draw `code_point` with: `primary` if it has the glyph, else the first fallback that has.
    pub fn choose(&self, primary: &Rc<FontFace>, code_point: i32) -> Rc<FontFace> {
        let key = (Rc::as_ptr(primary) as usize, code_point);
        if let Some(known) = self.chosen.borrow().get(&key) {
            return known.clone().unwrap_or_else(|| primary.clone());
        }
        let mut chosen = primary.covers(code_point).then(|| primary.clone());
        if chosen.is_none() {
            for family in FALLBACKS {
                if let Some(face) = self.find(family, primary.style)
                    && face.covers(code_point)
                {
                    chosen = Some(face);
                    break;
                }
            }
        }
        if chosen.is_none() {
            self.missing.borrow_mut().insert(code_point);
        }
        self.chosen.borrow_mut().insert(key, chosen.clone());
        chosen.unwrap_or_else(|| primary.clone())
    }
}

impl LayoutFonts<'_> {
    /// Charges `units` of work against what the input's size allows.
    pub fn spend(&self, units: u64) -> crate::error::Result<()> {
        let left = self.budget.get();
        if units > left {
            return Err(crate::error::Error::unsupported(
                "The document is too large for its size.",
            ));
        }
        self.budget.set(left - units);
        Ok(())
    }

    /// Reserves `bytes` of the memory the layout may hold; `ParagraphLines` hands its share back when it is dropped.
    pub fn hold(&self, bytes: u64) -> crate::error::Result<()> {
        let left = self.memory.get();
        if bytes > left {
            return Err(crate::error::Error::unsupported(
                "The document is too large for its size.",
            ));
        }
        self.memory.set(left - bytes);
        Ok(())
    }

    pub(crate) fn memory(&self) -> Rc<Cell<u64>> {
        self.memory.clone()
    }

    /// The glyphs of an Arabic stretch as the writer will draw it, or none when the font cannot be shaped.
    pub fn shape(
        &self,
        face: &Rc<FontFace>,
        text: &str,
        right_to_left: bool,
    ) -> Option<Vec<ShapedGlyph>> {
        let key = Rc::as_ptr(face) as usize;
        let mut shapers = self.shapers.borrow_mut();
        let shaper = shapers.entry(key).or_insert_with(|| {
            if face.file.trusted {
                HarfShaper::trusted(&face.file.data, face.file.collection_index)
            } else {
                HarfShaper::new(&face.file.data, face.file.collection_index)
            }
        });
        shaper.as_ref()?.shape(text, right_to_left)
    }
}
