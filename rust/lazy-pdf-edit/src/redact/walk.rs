//! Follows a page and everything it paints to the end, by the strictest reading, and records what it painted. A page
//! with marks is redacted only when this finds nothing it cannot account for: content that does not parse whole,
//! operators or operands outside the table of `syntax`, an inline image whose end is open to doubt, a name a viewer may
//! resolve differently, a form that reaches itself, and fonts whose widths a viewer may read another way. What a viewer
//! may draw from such content is never looked at by the scan, so the page is refused.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use lazy_pdf_fonts::{ContentOperation, Matrix, PdfFont, Standard14, parse_content};
use lazy_pdf_syntax::{Dict, Document, Object};

use super::syntax;

/// The nesting at which the interpreter stops entering forms.
pub const FORM_DEPTH: usize = 20;

const FONT_KINDS: [&str; 5] = ["Type1", "MMType1", "TrueType", "Type3", "Type0"];
const CID_KINDS: [&str; 2] = ["CIDFontType0", "CIDFontType2"];
const NOT_IN_TEXT: &str = "q Q cm m l c v y h re S s f F f* B B* b b* n W W* sh Do BI d0 d1 BT";
const ONLY_IN_TEXT: &str = "Td TD Tm T* Tj TJ ' \"";
const DEVICE_SPACES: [&str; 3] = ["DeviceGray", "DeviceRGB", "DeviceCMYK"];
pub const LISTS: [&str; 7] = [
    "XObject",
    "Font",
    "ExtGState",
    "ColorSpace",
    "Pattern",
    "Shading",
    "Properties",
];

const MAX_STACK: usize = 256;
const MAX_MARKED: usize = 1024;
const MAX_SEGMENTS: i64 = 1_000_000;
const MAX_OPERATIONS: usize = 1_000_000;
const MAX_ENTERED: i64 = 5_000_000;
pub const MAX_SIZE: usize = 64 << 20;
const MAX_PROCEDURES: usize = 4096;
const MAX_WIDTH: f64 = 2000.0;

struct Scope {
    id: usize,
    own: Option<Dict>,
    outer: Option<Rc<Scope>>,
}

impl Scope {
    fn effective(&self) -> Option<(usize, &Dict)> {
        match &self.own {
            Some(d) => Some((self.id, d)),
            None => self.outer.as_ref().and_then(|o| o.effective()),
        }
    }
}

struct Body {
    operations: usize,
    stack: usize,
    marked: usize,
    uses: HashMap<(String, String), i64>,
}

pub struct Walker<'a> {
    doc: &'a mut Document,
    tree: &'a HashSet<u32>,
    pub problem: Option<String>,
    /// The names the content found, as the scope that holds the list, the category and the name: what a rebuilt
    /// resource dictionary keeps. The scope of the page or form walked is 0.
    pub reads: HashSet<(usize, String, String)>,
    /// How many times each form, cell, mask group or picture (by object number) was entered, whichever way.
    pub entries: HashMap<u32, i64>,
    /// The page content as it was read, when the walk read it.
    pub joined: Vec<u8>,
    /// A soft mask group was met.
    pub soft_masked: bool,
    bodies: HashMap<u32, Rc<Body>>,
    inherited: HashMap<u32, usize>,
    active: HashSet<u32>,
    fonts: HashMap<u32, bool>,
    entered: i64,
    next_id: usize,
}

fn fine(width: f64) -> bool {
    (0.0..=MAX_WIDTH).contains(&width)
}

impl<'a> Walker<'a> {
    pub fn new(doc: &'a mut Document, tree: &'a HashSet<u32>) -> Walker<'a> {
        Walker {
            doc,
            tree,
            problem: None,
            reads: HashSet::new(),
            entries: HashMap::new(),
            joined: Vec::new(),
            soft_masked: false,
            bodies: HashMap::new(),
            inherited: HashMap::new(),
            active: HashSet::new(),
            fonts: HashMap::new(),
            entered: 0,
            next_id: 1,
        }
    }

    pub fn ok(&self) -> bool {
        self.problem.is_none()
    }

    fn fail(&mut self, problem: &str) {
        if self.problem.is_none() {
            self.problem = Some(problem.to_string());
        }
    }

    /// Follows the page; `content` is what the page is to show, when not what it holds now.
    pub fn page(&mut self, page: &Dict, content: Option<&[u8]>) -> bool {
        let own = self.doc.dict_of(page, "Resources");
        let scope = Rc::new(Scope {
            id: 0,
            own,
            outer: None,
        });
        self.lists(page);
        let mut breaks = Vec::new();
        let data = match content {
            Some(c) => Some(c.to_vec()),
            None => {
                let data = self.joined(page, &mut breaks);
                self.joined = data.clone().unwrap_or_default();
                data
            }
        };
        if let Some(data) = data
            && let Some(body) = self.read(&data, &scope, &breaks)
        {
            self.follow(&body, &scope, 0, 0, 0, 1);
        }
        self.ok()
    }

    /// Follows `content` as the content of the form or cell `owner`, with the resources it has now.
    pub fn content(&mut self, owner: &Dict, content: &[u8]) -> bool {
        let own = self.doc.dict_of(owner, "Resources");
        let scope = Rc::new(Scope {
            id: 0,
            own,
            outer: None,
        });
        self.lists(owner);
        if let Some(body) = self.read(content, &scope, &[]) {
            self.follow(&body, &scope, 0, 0, 0, 1);
        }
        self.ok()
    }

    // The streams are read one by one: a stream that does not read is content the page has and the walk has not seen.
    fn joined(&mut self, page: &Dict, breaks: &mut Vec<usize>) -> Option<Vec<u8>> {
        let contents = page
            .get("Contents")
            .and_then(|c| self.doc.resolve(c))
            .map(|c| c.into_shared());
        let items: Vec<Object> = match contents.as_deref() {
            Some(Object::Array(items)) => items.clone(),
            Some(other) => vec![other.clone()],
            None => Vec::new(),
        };
        let mut joined: Vec<u8> = Vec::new();
        let mut count = 0;
        for item in items {
            let Some(part) = self.doc.resolve(&item).map(|v| v.into_shared()) else {
                continue;
            };
            let Object::Stream(stream) = &*part else {
                self.fail("content stream does not read");
                return None;
            };
            let room = MAX_SIZE.saturating_sub(joined.len());
            match self.doc.stream_data_limited(stream, room, true) {
                Ok(data) => {
                    if count > 0 {
                        breaks.push(joined.len());
                        joined.push(b'\n');
                    }
                    count += 1;
                    joined.extend_from_slice(&data);
                }
                Err(_) => {
                    self.fail("content stream does not read");
                    return None;
                }
            }
        }
        Some(joined)
    }

    /// Follows what the page keeps of its annotations: the appearances they are drawn with, as forms. False when an
    /// appearance cannot be followed.
    pub fn annotations(&mut self, page: &Dict) -> bool {
        let Some(annots) = page.get("Annots") else {
            return self.ok();
        };
        let list = self.doc.resolve(annots).map(|v| v.into_shared());
        let items: Vec<Object> = match list.as_deref() {
            Some(Object::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        let scope = Rc::new(Scope {
            id: usize::MAX,
            own: None,
            outer: None,
        });
        for item in items {
            let Some(Object::Dict(annot)) = self
                .doc
                .resolve(&item)
                .map(|v| v.into_shared())
                .as_deref()
                .cloned()
            else {
                continue;
            };
            let Some(ap) = self.doc.dict_of(&annot, "AP") else {
                continue;
            };
            for key in ["N", "R", "D"] {
                let Some(state) = ap.get(key).cloned() else {
                    continue;
                };
                let forms: Vec<Object> =
                    match self.doc.resolve(&state).map(|v| v.into_shared()).as_deref() {
                        Some(Object::Dict(states)) => {
                            states.entries().iter().map(|(_, v)| v.clone()).collect()
                        }
                        _ => vec![state.clone()],
                    };
                for form in forms {
                    if let Some(shared) = self.doc.resolve(&form).map(|v| v.into_shared())
                        && matches!(&*shared, Object::Stream(_))
                    {
                        self.enter(&shared, &scope, 0, 0, 0, 1);
                    }
                }
            }
        }
        self.ok()
    }

    // The resource dictionary and its lists are objects of their own when they are indirect, and may not be a page or
    // a node of the page tree. Only the lists of 7.8.3 are looked at, and each has to be a dictionary of its own.
    fn lists(&mut self, owner: &Dict) {
        let Some(raw) = owner.get("Resources") else {
            return;
        };
        let resolved = self.doc.resolve(raw).map(|v| v.into_shared());
        match resolved.as_deref() {
            None => {}
            Some(Object::Dict(resources)) => {
                if let Object::Ref(r) = raw
                    && self.tree.contains(&r.number)
                {
                    self.fail("resources");
                    return;
                }
                for category in LISTS {
                    let Some(list) = resources.get(category) else {
                        continue;
                    };
                    match self.doc.resolve(list).map(|v| v.into_shared()).as_deref() {
                        None => {}
                        Some(Object::Dict(_)) => {
                            if let Object::Ref(r) = list
                                && self.tree.contains(&r.number)
                            {
                                self.fail("resource list");
                                return;
                            }
                        }
                        Some(_) => {
                            self.fail("resource list");
                            return;
                        }
                    }
                }
            }
            Some(_) => self.fail("resources"),
        }
    }

    fn read(&mut self, data: &[u8], scope: &Rc<Scope>, breaks: &[usize]) -> Option<Rc<Body>> {
        let operations = parse_content(data);
        if operations.len() > MAX_OPERATIONS {
            self.fail("too many operations");
            return None;
        }
        if !syntax::whole(data, &operations, breaks) {
            self.fail("content is not well formed");
            return None;
        }
        // A pattern name only means something in a pattern space; the interpreter ignores it elsewhere and a viewer
        // may not.
        let (mut text, mut fill, mut stroke) = (false, false, false);
        let mut saved: Vec<(bool, bool)> = Vec::new();
        let (mut stack, mut deepest, mut marked, mut marked_deepest) =
            (0usize, 0usize, 0usize, 0usize);
        let mut segments: i64 = 0;
        let mut uses: HashMap<(String, String), i64> = syntax::DEFAULTS
            .iter()
            .map(|(c, n)| ((c.to_string(), n.to_string()), 1))
            .collect();
        for op in &operations {
            if !syntax::valid(op) {
                self.fail(&format!("operator {}", op.operator));
                return None;
            }
            let name = op.operator.as_str();
            // Figure 9 of ISO 32000-1: a text object holds text, colour and state operators and nothing that draws
            // elsewhere.
            if (text && NOT_IN_TEXT.split(' ').any(|o| o == name))
                || (!text && (ONLY_IN_TEXT.split(' ').any(|o| o == name) || name == "ET"))
            {
                self.fail("operator outside its object");
                return None;
            }
            match name {
                "BT" => text = true,
                "ET" => text = false,
                "cs" => fill = self.is_pattern(scope, &op.operands[0]),
                "CS" => stroke = self.is_pattern(scope, &op.operands[0]),
                "g" | "rg" | "k" => fill = false,
                "G" | "RG" | "K" => stroke = false,
                "scn" if matches!(op.operands.last(), Some(Object::Name(_))) && !fill => {
                    self.fail("pattern name outside a pattern space");
                    return None;
                }
                "SCN" if matches!(op.operands.last(), Some(Object::Name(_))) && !stroke => {
                    self.fail("pattern name outside a pattern space");
                    return None;
                }
                "q" => {
                    saved.push((fill, stroke));
                    stack += 1;
                    deepest = deepest.max(stack);
                }
                "Q" if stack == 0 => {
                    self.fail("Q without q");
                    return None;
                }
                "Q" => {
                    stack -= 1;
                    (fill, stroke) = saved.pop().unwrap_or((false, false));
                }
                "BMC" | "BDC" => {
                    marked += 1;
                    marked_deepest = marked_deepest.max(marked);
                }
                "EMC" => marked = marked.saturating_sub(1),
                "m" | "l" | "c" | "v" | "y" | "h" => segments += 1,
                "re" => segments += 5,
                "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => segments = 0,
                "BI" if !self.inline_fits(op, data, scope) => {
                    self.fail("inline image");
                    return None;
                }
                _ => {}
            }
            if segments > MAX_SEGMENTS {
                self.fail("path too long");
                return None;
            }
            for use_ in syntax::names(op) {
                *uses.entry(use_).or_insert(0) += 1;
            }
        }
        Some(Rc::new(Body {
            operations: operations.len(),
            stack: deepest,
            marked: marked_deepest,
            uses,
        }))
    }

    fn inline_fits(&mut self, op: &ContentOperation, data: &[u8], scope: &Rc<Scope>) -> bool {
        let scope = scope.clone();
        let mut found: Vec<(String, Option<Object>)> = Vec::new();
        // The colour space names an inline image may use are looked up first, so that the check holds no borrow.
        if let Some(image) = &op.image
            && let Some(Object::Name(n)) = image
                .dictionary
                .get("CS")
                .or_else(|| image.dictionary.get("ColorSpace"))
        {
            let name = n.text();
            let value = self.find(&scope, "ColorSpace", &name);
            found.push((name, value));
        }
        let mut named = |n: &str| {
            found
                .iter()
                .find(|(k, _)| k == n)
                .and_then(|(_, v)| v.clone())
        };
        syntax::fits(self.doc, op, data, &mut named)
    }

    // An uncoloured tiling pattern needs a space of its own, [/Pattern /DeviceRGB] under a name (8.7.3.3).
    fn is_pattern(&mut self, scope: &Rc<Scope>, operand: &Object) -> bool {
        let Object::Name(n) = operand else {
            return false;
        };
        let name = n.text();
        if name == "Pattern" {
            return true;
        }
        if DEVICE_SPACES.contains(&name.as_str()) {
            return false;
        }
        let Some(found) = self.find(scope, "ColorSpace", &name) else {
            return false;
        };
        match self.doc.resolve(&found).map(|v| v.into_shared()).as_deref() {
            Some(Object::Array(items)) if !items.is_empty() => {
                matches!(self.doc.resolve(&items[0]).map(|v| v.into_shared()).as_deref(), Some(Object::Name(k)) if k.is("Pattern"))
            }
            _ => false,
        }
    }

    // An entry only an enclosing list has is one the interpreter finds and a viewer may not.
    fn find(&mut self, scope: &Rc<Scope>, category: &str, name: &str) -> Option<Object> {
        if let Some((id, own)) = scope.effective() {
            let own = own.clone();
            if let Some(list) = self.doc.dict_of(&own, category)
                && let Some(found) = list.get(name)
            {
                self.reads
                    .insert((id, category.to_string(), name.to_string()));
                return Some(found.clone());
            }
        }
        let mut outer = Some(scope.clone());
        while let Some(s) = outer {
            if let Some(own) = s.own.clone()
                && let Some(list) = self.doc.dict_of(&own, category)
                && let Some(borrowed) = list.get(name)
            {
                self.fail("name resolved in an enclosing list");
                return Some(borrowed.clone());
            }
            outer = s.outer.clone();
        }
        None
    }

    fn follow(
        &mut self,
        body: &Body,
        scope: &Rc<Scope>,
        depth: usize,
        stack: usize,
        marked: usize,
        times: i64,
    ) {
        self.entered = self.entered.saturating_add(body.operations as i64 * times);
        if self.entered > MAX_ENTERED {
            self.fail("too much content");
            return;
        }
        if stack + body.stack > MAX_STACK || marked + body.marked > MAX_MARKED {
            self.fail("nesting");
            return;
        }
        let mut uses: Vec<(&(String, String), &i64)> = body.uses.iter().collect();
        uses.sort();
        for ((category, name), count) in uses {
            if self.problem.is_some() {
                return;
            }
            if let Some(raw) = self.find(scope, category, name) {
                self.use_(
                    &raw,
                    category,
                    scope,
                    depth,
                    stack + body.stack,
                    marked + body.marked,
                    (times.saturating_mul(*count)).min(MAX_ENTERED),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn use_(
        &mut self,
        raw: &Object,
        category: &str,
        scope: &Rc<Scope>,
        depth: usize,
        stack: usize,
        marked: usize,
        times: i64,
    ) {
        let Some(resolved) = self.doc.resolve(raw).map(|v| v.into_shared()) else {
            return;
        };
        match (category, &*resolved) {
            ("XObject", Object::Stream(x)) => {
                let subtype = self.doc.name_of(&x.dict, "Subtype").unwrap_or_default();
                match subtype.as_slice() {
                    b"Image" => {
                        self.count(x.number, times);
                        for mask in masks(self.doc, x, 0) {
                            if let Object::Stream(m) = &*mask {
                                self.count(m.number, times);
                            }
                        }
                    }
                    b"Form" => self.enter(&resolved, scope, depth, stack, marked, times),
                    _ => self.fail("xobject kind"),
                }
            }
            ("XObject", _) => self.fail("xobject kind"),
            ("Font", Object::Dict(font)) => {
                let font = font.clone();
                let number = match raw {
                    Object::Ref(r) => r.number,
                    _ => 0,
                };
                self.font(number, &font);
            }
            ("ExtGState", Object::Dict(state)) => {
                let state = state.clone();
                self.state(&state, scope, depth, stack, marked, times);
            }
            ("Pattern", Object::Stream(cell))
                if self.doc.integer_of(&cell.dict, "PatternType") == Some(1) =>
            {
                self.enter(&resolved, scope, depth, stack, marked, times);
            }
            ("Pattern", Object::Dict(shading))
                if self.doc.integer_of(shading, "PatternType") == Some(2) =>
            {
                let shading = shading.clone();
                if !syntax::is_matrix(self.doc, &shading, "Matrix") {
                    self.fail("pattern kind");
                    return;
                }
                if let Some(Object::Dict(through)) = shading
                    .get("ExtGState")
                    .and_then(|s| self.doc.resolve(s))
                    .map(|v| v.into_shared())
                    .as_deref()
                {
                    let through = through.clone();
                    self.state(&through, scope, depth, stack, marked, times);
                }
            }
            ("Pattern", _) => self.fail("pattern kind"),
            ("Shading" | "ColorSpace" | "Properties", Object::Stream(s)) => {
                // A shading of types 4 to 7 is a stream of samples, painted with the shading and nothing else.
                if category != "Shading" || self.doc.integer_of(&s.dict, "ShadingType").is_none() {
                    self.fail("resource kind");
                }
            }
            _ => {}
        }
    }

    fn state(
        &mut self,
        state: &Dict,
        scope: &Rc<Scope>,
        depth: usize,
        stack: usize,
        marked: usize,
        times: i64,
    ) {
        // A font chosen by a graphics state is a way back into Type 3 procedures that no operator names.
        if state.contains_key("Font") {
            self.fail("graphics state font");
            return;
        }
        let Some(Object::Dict(mask)) = state
            .get("SMask")
            .and_then(|s| self.doc.resolve(s))
            .map(|v| v.into_shared())
            .as_deref()
            .cloned()
        else {
            return;
        };
        self.soft_masked = true;
        match mask
            .get("G")
            .and_then(|g| self.doc.resolve(g))
            .map(|v| v.into_shared())
        {
            Some(group) if matches!(&*group, Object::Stream(_)) => {
                self.enter(&group, scope, depth, stack, marked, times);
            }
            _ => self.fail("soft mask group"),
        }
    }

    fn enter(
        &mut self,
        shared: &Arc<Object>,
        scope: &Rc<Scope>,
        depth: usize,
        stack: usize,
        marked: usize,
        times: i64,
    ) {
        let Object::Stream(stream) = &**shared else {
            return;
        };
        let number = stream.number;
        if !syntax::is_matrix(self.doc, &stream.dict, "Matrix") {
            self.fail("matrix");
            return;
        }
        if depth >= FORM_DEPTH {
            self.fail("form depth");
            return;
        }
        if !self.active.insert(number) {
            self.fail("form reaches itself");
            return;
        }
        self.count(number, times);
        self.lists(&stream.dict);
        let own = self.doc.dict_of(&stream.dict, "Resources");
        self.next_id += 1;
        let inner = Rc::new(Scope {
            id: self.next_id,
            own,
            outer: Some(scope.clone()),
        });
        let effective = inner.effective().map_or(usize::MAX, |(id, _)| id);
        let body = match self.bodies.get(&number).cloned() {
            Some(body) => {
                // Without resources of its own the form takes the enclosing ones, so a second place that has others
                // is another reading.
                if inner.own.is_none() && self.inherited.get(&number) != Some(&effective) {
                    self.fail("form inherits different resources");
                }
                Some(body)
            }
            None => {
                let data = match self.doc.stream_data_limited(stream, MAX_SIZE, true) {
                    Ok(d) => Some(d),
                    Err(_) => {
                        self.fail("form does not read");
                        None
                    }
                };
                self.inherited.insert(number, effective);
                let body = data.and_then(|d| self.read(&d, &inner, &[]));
                if let Some(b) = &body {
                    self.bodies.insert(number, b.clone());
                }
                body
            }
        };
        if let Some(body) = body
            && self.problem.is_none()
        {
            self.follow(&body, &inner, depth + 1, stack, marked, times);
        }
        self.active.remove(&number);
    }

    fn font(&mut self, number: u32, font: &Dict) {
        let kind = self
            .doc
            .name_of(font, "Subtype")
            .map(|n| String::from_utf8_lossy(&n).to_string())
            .unwrap_or_default();
        let composite = kind == "Type0";
        let descendant_kind = if composite {
            self.descendant(font)
                .and_then(|d| self.doc.name_of(&d, "Subtype"))
                .map(|n| String::from_utf8_lossy(&n).to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !FONT_KINDS.contains(&kind.as_str())
            || composite != font.contains_key("DescendantFonts")
            || (composite && !CID_KINDS.contains(&descendant_kind.as_str()))
        {
            self.fail("font kind");
            return;
        }
        if !self.measured(font) {
            self.fail("font metrics");
        }
        if kind != "Type3" {
            return;
        }
        let plain = match self.fonts.get(&number) {
            Some(p) if number != 0 => *p,
            _ => {
                let p = self.plain(font);
                if number != 0 {
                    self.fonts.insert(number, p);
                }
                p
            }
        };
        if !plain {
            self.fail("Type 3 glyphs");
        }
    }

    fn descendant(&mut self, font: &Dict) -> Option<Dict> {
        let list = font
            .get("DescendantFonts")
            .and_then(|d| self.doc.resolve(d))
            .map(|v| v.into_shared())?;
        let items = list.as_array()?;
        if items.len() != 1 {
            return None;
        }
        match self
            .doc
            .resolve(&items[0])
            .map(|v| v.into_shared())
            .as_deref()
        {
            Some(Object::Dict(d)) => Some(d.clone()),
            _ => None,
        }
    }

    /// Whether the widths of the font are the ones a viewer uses. The advance follows /Widths (9.6.2.1) or /W and /DW
    /// (9.7.4.3), within /FirstChar and /LastChar; past them, or with none, a viewer takes the metrics of its own
    /// substitute, which the scan cannot know unless the font is one of the standard 14 or carries its program.
    fn measured(&mut self, font: &Dict) -> bool {
        let subtype = self.doc.name_of(font, "Subtype").unwrap_or_default();
        if subtype == b"Type0" {
            return self.composite(font);
        }
        if let Some(desc) = self.doc.dict_of(font, "FontDescriptor")
            && let Some(missing) = self.doc.number_of(&desc, "MissingWidth")
            && !fine(missing)
        {
            return false;
        }
        if !font.contains_key("Widths") {
            let f = PdfFont::new(self.doc, font);
            return !f.is_type3() && (f.is_embedded || Standard14::find(&f.name).is_some());
        }
        let widths = match font
            .get("Widths")
            .and_then(|w| self.doc.resolve(w))
            .map(|v| v.into_shared())
        {
            Some(w) => match w.as_array() {
                Some(a) => a.to_vec(),
                None => return false,
            },
            None => return false,
        };
        let (Some(first), Some(last)) = (
            self.doc.integer_of(font, "FirstChar"),
            self.doc.integer_of(font, "LastChar"),
        ) else {
            return false;
        };
        if first < 0 || last > 255 || widths.len() as i64 != last - first + 1 {
            return false;
        }
        widths.iter().all(|w| {
            matches!(
                self.doc.resolve(w).map(|v| v.into_shared()).as_deref(),
                Some(Object::Number(n)) if fine(n.value())
            )
        })
    }

    fn composite(&mut self, font: &Dict) -> bool {
        let Some(cid) = self.descendant(font) else {
            return false;
        };
        if cid.contains_key("DW") && !fine(self.doc.number_of(&cid, "DW").unwrap_or(-1.0)) {
            return false;
        }
        if !cid.contains_key("W") {
            return true;
        }
        let Some(list) = cid
            .get("W")
            .and_then(|w| self.doc.resolve(w))
            .map(|v| v.into_shared())
        else {
            return false;
        };
        let Some(items) = list.as_array() else {
            return false;
        };
        let items: Vec<Option<Arc<Object>>> = items
            .iter()
            .map(|i| self.doc.resolve(i).map(|v| v.into_shared()))
            .collect();
        // c [w1 w2 ...] or c1 c2 w (9.7.4.3)
        let mut i = 0;
        while i < items.len() {
            if i + 1 >= items.len() || !matches!(items[i].as_deref(), Some(Object::Number(_))) {
                return false;
            }
            match items[i + 1].as_deref() {
                Some(Object::Array(run)) => {
                    let all = run.iter().all(|w| {
                        matches!(self.doc.resolve(w).map(|v| v.into_shared()).as_deref(), Some(Object::Number(n)) if fine(n.value()))
                    });
                    if !all {
                        return false;
                    }
                    i += 2;
                }
                Some(Object::Number(_)) if i + 2 < items.len() => match items[i + 2].as_deref() {
                    Some(Object::Number(w)) if fine(w.value()) => i += 3,
                    _ => return false,
                },
                _ => return false,
            }
        }
        true
    }

    // Every entry of /CharProcs counts, not only those the encoding reaches. A glyph procedure may hold only shapes
    // and bitmaps: nothing that leads further (forms, shadings, patterns, text).
    fn plain(&mut self, font: &Dict) -> bool {
        let Some(procs) = self.doc.dict_of(font, "CharProcs") else {
            return true;
        };
        if procs.len() > MAX_PROCEDURES {
            return false;
        }
        if font.contains_key("FontMatrix") {
            if !syntax::is_matrix(self.doc, font, "FontMatrix") {
                return false;
            }
            match Matrix::from_array(self.doc, font.get("FontMatrix")) {
                Some(m) if m.a != 0.0 => {}
                _ => return false,
            }
        }
        if let Some(enc) = self.doc.dict_of(font, "Encoding")
            && let Some(Object::Array(diff)) = enc
                .get("Differences")
                .and_then(|d| self.doc.resolve(d))
                .map(|v| v.into_shared())
                .as_deref()
            && diff.len() > MAX_PROCEDURES
        {
            return false;
        }
        for (_, entry) in procs.entries() {
            let Some(shared) = self.doc.resolve(entry).map(|v| v.into_shared()) else {
                continue;
            };
            let Object::Stream(proc_) = &*shared else {
                continue;
            };
            let Ok(data) = self.doc.stream_data_limited(proc_, 16 << 20, true) else {
                return false;
            };
            let operations = parse_content(&data);
            if !syntax::whole(&data, &operations, &[]) {
                return false;
            }
            for op in &operations {
                if !syntax::valid(op) || !syntax::in_glyph(&op.operator) {
                    return false;
                }
                if op.operator == "BI" && !syntax::fits(self.doc, op, &data, &mut |_| None) {
                    return false;
                }
            }
        }
        true
    }

    fn count(&mut self, number: u32, times: i64) {
        let e = self.entries.entry(number).or_insert(0);
        *e = e.saturating_add(times).min(MAX_ENTERED);
    }
}

/// The soft mask and stencil mask of a picture, and theirs in turn as far as a cut copies them: the streams a cut makes
/// private copies of.
pub fn masks(
    doc: &mut Document,
    image: &lazy_pdf_syntax::Stream,
    depth: usize,
) -> Vec<Arc<Object>> {
    let mut out = Vec::new();
    if depth > 2 {
        return out;
    }
    for key in ["SMask", "Mask"] {
        let Some(found) = image
            .dict
            .get(key)
            .and_then(|m| doc.resolve(m))
            .map(|v| v.into_shared())
        else {
            continue;
        };
        if let Object::Stream(s) = &*found {
            out.push(found.clone());
            out.extend(masks(doc, s, depth + 1));
        }
    }
    out
}
