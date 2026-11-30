//! Redaction: removes what is under marks from a file for good. A mark is an area of a page; applying it takes the text,
//! pictures, shapes, annotations and form fields under the area out of a copy of the file, covers the place (the fill
//! and the overlay text of `cover::overlay`), and writes a new file whole (`Document::save_rewrite`): an earlier
//! revision of the same file would still hold what was removed, so the document itself is never changed and there is no
//! way to apply by appending. `cover::paint` is a different call: it only covers, and refuses a page with content.
//!
//! What goes: glyphs are cut out of the strings of the show operators with a kerning shift for each run, so that the
//! text that stays is where it was; paths and clips are cut to what is outside the marks (a rectangle that is filled
//! is cut into rectangles, any other shape goes whole); pictures are copied with the covered samples cleared (one in a
//! lossy codec, DCT or JPX, or one whose samples cannot be placed, goes whole); forms that meet a mark are copied and
//! edited, with a budget; the annotations and form fields under a mark go with their pop-ups; the marked-content
//! descriptions, the tag tree's alternative text, the document information, the XMP packet, bookmark titles, link
//! targets, names and every other string holding the removed words are looked for in the output, and replaced when
//! `change_metadata` says so; signatures go, since they would not match.
//!
//! The one rule: when a mark cannot be applied completely, the call fails and says why. A page that is not understood
//! to its end (content that does not parse whole, an operator or operand outside the specification, a name a viewer may
//! read another way, a soft mask, optional content or a Type 3 font where something is removed, a font whose widths a
//! viewer may read differently, a form that reaches itself) is `NotUnderstood`; a page that shares what it paints with a
//! redacted one and cannot be followed is `NotFollowed`; and any removed words still in the written file, or any text
//! still in a mark, make the call fail with `Residual`. Nothing is returned on failure and the document is untouched.
//!
//! Glyph removal is geometric: a glyph goes when any of its ink or its advance box meets a mark. The ink is the
//! outline of the embedded program, composites resolved, carried through its whole FontMatrix and through the plain
//! 1/1000; an outline that hit a limit or is damaged, or a glyph the program lacks with no /FontBBox that holds the
//! advance box, refuses the page. A font the file does not embed is tested by its Standard 14 AFM box, its descriptor's
//! /FontBBox when that holds the advance box, or else a fixed box of -0.25 to 1.25 em and the advance, round the origin.
//! a mark. The sweep of metadata and other strings is not: it looks for the phrases the text layer reads under the
//! marks, so a font whose ToUnicode lies, or a phrase of fewer than three characters, is not found in the document
//! information, XMP, bookmarks, tags or other strings. `RedactReport::swept_by_text_layer` says so on every result.
//!
//! Differences from the reference engine:
//! - A page that is not understood is refused. The reference turns it into a picture of itself when the app gives it a
//!   renderer; there is none here, and `FlattenMarkedPages` is not offered.
//! - Pictures in DCT or JPX are removed whole where the reference decodes them through the system and clears the
//!   pixels (it too removes them whole when it has no codec).
//! - Any Type 3 glyph shown on a marked page, any soft mask on one, and removed content in optional content, are not
//!   understood; the reference allows plain Type 3 fonts, layers that are on and plain patterns.
//! - A shift left at the end of a show operator stays in that operator; the reference moves it to the next show on the
//!   line, and tidies positions and matrices left by text that is emptied.
//! - XMP: a packet that holds removed text (when `change_metadata` is on), thumbnails, history or what a page was made
//!   from, or that cannot be read, is emptied; the reference edits the XML and replaces the text only.
//! - The check of the output reads attachments as the reference does (text, zip and gzip files read strictly, every
//!   revision of an attached PDF, at most two levels deep); what it cannot account for is listed in `unchecked`, and the
//!   24 files of the reference's attachment golden end as found, not checked or clean exactly as they do there.
//! - The report does not list the removed text.
//!
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

mod annots;
mod archive;
mod geometry;
mod image;
mod metadata;
mod paths;
mod reach;
mod rewrite;
mod scan;
mod structure;
mod syntax;
mod verify;
mod walk;

use std::collections::{HashMap, HashSet};

use lazy_pdf_annots::annotation::{self, AnnotationType, can_modify};
use lazy_pdf_annots::util;
use lazy_pdf_embed::{DrawFont, Embedder, FontSource, FontStyles};
use lazy_pdf_fonts::{ContentInterpreter, StandardFilters};
use lazy_pdf_syntax::{
    Dict, Document, Object, Page, Problem, ReadError, Rect, SaveOptions, SecurityOpener, Stream,
};
use lazy_pdf_text::{TextPage, TextPageOptions, TextQuad, TextRange};

use crate::cover::{self, CoverMark, CoverOptions};
use crate::resources;
use geometry::MarkArea;
use rewrite::{Rewriter, drop_idle_fonts, rebuild};
use scan::{Edit, Scan};
use verify::{Marked, Same};
use walk::Walker;

pub use metadata::Finding;

const MIN_NEEDLE: usize = 3;

// What a viewer takes from a page dictionary (table 30). The rest, the thumbnail and the private keys among it, is data
// the page has no use for.
const PAGE_KEYS: [&str; 20] = [
    "Type",
    "Parent",
    "Contents",
    "Resources",
    "MediaBox",
    "CropBox",
    "BleedBox",
    "TrimBox",
    "ArtBox",
    "BoxColorInfo",
    "Rotate",
    "UserUnit",
    "Group",
    "Annots",
    "B",
    "Dur",
    "Trans",
    "AA",
    "StructParents",
    "Tabs",
];

/// An area to remove from one page, in user space. `fill` is the colour it is covered with (gray, RGB or CMYK, 0 to 1;
/// black when none) and `overlay_text` the text drawn on it, such as a reason code.
#[derive(Debug, Clone)]
pub struct RedactMark {
    pub page: usize,
    pub quads: Vec<TextQuad>,
    pub fill: Option<Vec<f64>>,
    pub overlay_text: Option<String>,
}

impl RedactMark {
    pub fn from_rect(
        page: usize,
        rect: Rect,
        fill: Option<Vec<f64>>,
        overlay_text: Option<String>,
    ) -> RedactMark {
        let m = CoverMark::from_rect(page, rect, fill, overlay_text);
        RedactMark {
            page: m.page,
            quads: m.quads,
            fill: m.fill,
            overlay_text: m.overlay_text,
        }
    }

    fn cover(&self) -> CoverMark {
        CoverMark {
            page: self.page,
            quads: self.quads.clone(),
            fill: self.fill.clone(),
            overlay_text: self.overlay_text.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RedactOptions {
    /// Colour for marks that give none; black when none.
    pub fill: Option<Vec<f64>>,
    /// Text drawn on marks that give none.
    pub overlay_text: Option<String>,
    /// Repeat the overlay text across the mark instead of drawing it once.
    pub repeat_overlay: bool,
    pub font_family: String,
    /// Replace the removed text where the document information, the XMP packet, bookmark titles and the other strings
    /// of the file hold it. Without it, such a place makes the call fail with `Residual`.
    pub change_metadata: bool,
}

impl Default for RedactOptions {
    fn default() -> Self {
        RedactOptions {
            fill: None,
            overlay_text: None,
            repeat_overlay: false,
            font_family: "Helvetica".into(),
            change_metadata: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RedactError {
    /// The file's permissions do not let the user change its contents, or bind the user in any other way.
    Permission,
    /// The overlay text needs a font that cannot be found.
    NoFont,
    /// The mark (by position in the list) is on a page the file does not have, or has no quad or a quad that is not a
    /// finite shape.
    Unplaceable(usize),
    /// The marked page (from 0) is not understood to its end, and no mark may be reported as applied on it.
    NotUnderstood { page: usize, reason: String },
    /// A page without marks paints some of what a marked page paints and cannot be followed, so that what the marked
    /// page showed might stay in the file through it.
    NotFollowed(usize),
    /// The output still holds removed text. The places are named, the text is not.
    Residual(Vec<String>),
    /// The file has no object numbers left, or cannot be written.
    Full,
}

/// What was taken out of one page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageRemoval {
    pub page: usize,
    pub glyphs: usize,
    pub images: usize,
    pub paths: usize,
    pub annotations: usize,
    pub fields: usize,
    /// How many of the pictures were removed whole because they could not be cut.
    pub whole_images: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RedactReport {
    pub pages: Vec<PageRemoval>,
    /// Places outside the page content that held removed text, and whether they were changed.
    pub findings: Vec<Finding>,
    pub signatures_removed: usize,
    /// Always true: the search of metadata and strings for removed words works from the text layer's reading of the
    /// marked text (needles of three characters or more), not from the glyphs, which are removed by their ink. A
    /// lying ToUnicode or a shorter phrase is not swept from there.
    pub swept_by_text_layer: bool,
}

/// The output: always a new file written whole, with no earlier revision in it.
#[derive(Debug, Clone)]
pub struct Redacted {
    pub bytes: Vec<u8>,
    pub report: RedactReport,
    /// Places that could not be read, so that nothing is known of what they hold (an attachment in a container).
    pub unchecked: Vec<String>,
    /// Code points of the overlay text the font has no glyph for; they are drawn blank.
    pub missing: Vec<i64>,
}

fn io(e: ReadError) -> RedactError {
    if e.problem == Problem::PermissionDenied {
        RedactError::Permission
    } else {
        RedactError::Full
    }
}

/// The marks the document holds as /Redact annotations, in page order.
pub fn read_marks(doc: &mut Document) -> Vec<RedactMark> {
    let mut marks = Vec::new();
    let pages = doc.pages();
    for page in pages.iter() {
        for a in annotation::read_page(doc, page) {
            if a.kind != AnnotationType::Redact {
                continue;
            }
            let mut quads: Vec<TextQuad> = a
                .quad_points
                .as_chunks::<8>()
                .0
                .iter()
                .map(|q| TextQuad::new(q[4], q[5], q[6], q[7], q[2], q[3], q[0], q[1]))
                .collect();
            if quads.is_empty() {
                quads = RedactMark::from_rect(page.index, a.rect, None, None).quads;
            }
            let fill = a
                .interior_color
                .clone()
                .filter(|c| matches!(c.len(), 1 | 3 | 4));
            marks.push(RedactMark {
                page: page.index,
                quads,
                fill,
                overlay_text: util::text(doc, &a.dict, "OverlayText"),
            });
        }
    }
    marks
}

/// Applies the document's own /Redact annotations.
pub fn apply_marked(
    doc: &mut Document,
    options: &RedactOptions,
    fonts: Option<&dyn FontSource>,
) -> Result<Redacted, RedactError> {
    let marks = read_marks(doc);
    apply(doc, &marks, options, fonts)
}

struct Plan {
    page: Page,
    dict: Dict,
    content: Vec<u8>,
    marks: Vec<usize>,
    areas: Vec<MarkArea>,
    scan: Scan,
    why: Option<String>,
    entries: HashMap<u32, i64>,
    reach: HashSet<u32>,
}

/// Removes what is under the marks and returns the new file. The document is not changed in any case.
pub fn apply(
    doc: &mut Document,
    marks: &[RedactMark],
    options: &RedactOptions,
    fonts: Option<&dyn FontSource>,
) -> Result<Redacted, RedactError> {
    if !can_modify(doc) || doc.security().is_some_and(|s| s.restricts_reader()) {
        return Err(RedactError::Permission);
    }
    let count = doc.pages().len();
    // A mark that cannot be placed is an error: dropping it would leave something the person marked in the file while
    // the call says it is done.
    for (i, m) in marks.iter().enumerate() {
        let finite = m.quads.iter().all(|q| {
            [q.x0, q.y0, q.x1, q.y1, q.x2, q.y2, q.x3, q.y3]
                .iter()
                .all(|v| v.is_finite())
        });
        if m.page >= count || m.quads.is_empty() || !finite {
            return Err(RedactError::Unplaceable(i));
        }
    }
    let security = doc.security().cloned();
    let copy = doc
        .save_rewrite(&SaveOptions {
            security: security.clone(),
            ..SaveOptions::default()
        })
        .map_err(io)?;
    let opener = security
        .clone()
        .map(|s| Box::new(Same(s)) as Box<dyn SecurityOpener>);
    let mut work =
        Document::open_with(copy.bytes, Box::new(StandardFilters), opener).map_err(io)?;
    let tree = reach::skeleton(&mut work);
    push_down_resources(&mut work);
    work.refresh_pages();
    let list = work.pages();

    // The overlay font, as the cover wants it.
    let cover_options = CoverOptions {
        fill: options.fill.clone(),
        overlay_text: options.overlay_text.clone(),
        repeat_overlay: options.repeat_overlay,
        font_family: options.font_family.clone(),
    };
    let mut texts: Vec<String> = marks
        .iter()
        .filter_map(|m| {
            m.overlay_text
                .clone()
                .or_else(|| options.overlay_text.clone())
        })
        .filter(|t| !t.is_empty())
        .collect();
    let mut font: Option<DrawFont> = None;
    if !texts.is_empty() {
        // The repeats are joined with a space that may not be in any text.
        if options.repeat_overlay {
            texts.push(" ".into());
        }
        font = Some(
            Embedder::new(fonts)
                .add(
                    &mut work,
                    &options.font_family,
                    FontStyles::BOLD,
                    &texts,
                    false,
                )
                .ok_or(RedactError::NoFont)?,
        );
    }

    let mut pages: Vec<usize> = marks.iter().map(|m| m.page).collect();
    pages.sort_unstable();
    pages.dedup();
    let mut needles: HashSet<String> = HashSet::new();
    let mut plans: Vec<Plan> = Vec::new();
    for &index in &pages {
        let here: Vec<usize> = (0..marks.len())
            .filter(|&i| marks[i].page == index)
            .collect();
        plans.push(examine(
            &mut work,
            &tree,
            &list[index],
            marks,
            here,
            &mut needles,
        ));
    }
    reconcile(&mut plans);
    if let Some(stuck) = plans.iter().find(|p| p.why.is_some()) {
        return Err(RedactError::NotUnderstood {
            page: stuck.page.index,
            reason: stuck.why.clone().unwrap_or_default(),
        });
    }

    // What the marked pages reach now is all emptied at the end except what they still paint.
    let mut reached: HashSet<u32> = HashSet::new();
    for p in &plans {
        reached.extend(p.reach.iter().copied());
    }
    let mut replaced: HashSet<u32> = HashSet::new();
    let mut tagged: structure::Tagged = HashMap::new();
    let mut drawn_by_page: HashMap<usize, Vec<String>> = HashMap::new();
    let mut report = RedactReport::default();
    for plan in &plans {
        let (removal, counts, used, drawn) = redact_page(
            &mut work,
            &tree,
            plan,
            marks,
            options,
            &cover_options,
            font.as_ref(),
            &mut needles,
        )?;
        replaced.extend(used);
        drawn_by_page.insert(plan.page.index, drawn);
        tagged.insert(plan.page.reference.number, counts);
        report.pages.push(removal);
    }

    // A page without marks keeps what it paints of the objects a redacted page reached; what it only lists is not its
    // own.
    let marked_pages: HashSet<usize> = pages.iter().copied().collect();
    let mut painted: HashSet<u32> = HashSet::new();
    for plan in &plans {
        let dict = plan.page.dict(&mut work);
        reach::collect(&mut work, &Object::Dict(dict), &tree, &mut painted, &[]);
    }
    for page in list.iter().filter(|p| !marked_pages.contains(&p.index)) {
        let dict = page.dict(&mut work);
        let mut all: HashSet<u32> = HashSet::new();
        if !reach::collect(
            &mut work,
            &Object::Dict(dict.clone()),
            &tree,
            &mut all,
            &["B"],
        ) {
            return Err(RedactError::NotFollowed(page.index));
        }
        if all.is_disjoint(&reached) {
            continue;
        }
        let mut owner = dict;
        let reads = {
            let mut walker = Walker::new(&mut work, &tree);
            if !walker.page(&owner, None) || !walker.annotations(&owner) {
                return Err(RedactError::NotFollowed(page.index));
            }
            walker.reads.clone()
        };
        rebuild(&mut work, &mut owner, &reads);
        if let Some(slot) = work.get_mut(page.reference.number) {
            *slot = Object::Dict(owner.clone());
        }
        reach::collect(&mut work, &Object::Dict(owner), &tree, &mut painted, &[]);
    }

    report.swept_by_text_layer = true;
    report.signatures_removed = remove_signatures(&mut work);
    clean_form(&mut work);
    structure::prune(&mut work, &tagged, &replaced);
    keep_layers(&mut work, &tree, &mut painted);
    reach::sweep(&mut work, &reached, &painted);
    report.findings = metadata::scan(&mut work, &needles, options.change_metadata);

    // An open file gets an /ID of its own, so that it is not tied to the original; an encrypted one keeps its own, which
    // its keys are made from.
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|_| RedactError::Full)?;
    let bytes = work
        .save_rewrite(&SaveOptions {
            security: work.security().cloned(),
            document_id: security.is_none().then(|| id.to_vec()),
            ..SaveOptions::default()
        })
        .map_err(io)?
        .bytes;

    let areas: Vec<Marked> = plans
        .iter()
        .map(|p| Marked {
            page: p.page.index,
            areas: p.areas.clone(),
            drawn: drawn_by_page
                .get(&p.page.index)
                .cloned()
                .unwrap_or_default(),
        })
        .collect();
    let verification = verify::verify(&bytes, security, &areas, &needles);
    if !verification.problems.is_empty() {
        return Err(RedactError::Residual(verification.problems));
    }
    Ok(Redacted {
        bytes,
        report,
        unchecked: verification.unchecked,
        missing: font.map(|f| f.missing().to_vec()).unwrap_or_default(),
    })
}

// Resources a page takes from the page tree stay in the tree node, and with them the pictures that are cut on the
// page. Every page gets its own and the nodes lose theirs.
fn push_down_resources(doc: &mut Document) {
    const MAX_DEPTH: usize = 256;
    let root = doc
        .catalog()
        .as_deref()
        .and_then(|c| c.as_dict())
        .and_then(|d| d.get("Pages").cloned());
    let mut open: Vec<(Object, Option<Object>, usize)> =
        root.into_iter().map(|r| (r, None, 0)).collect();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut nodes: Vec<u32> = Vec::new();
    while let Some((node, inherited, depth)) = open.pop() {
        let Object::Ref(r) = node else {
            continue;
        };
        if depth > MAX_DEPTH || !seen.insert(r.number) {
            continue;
        }
        let Some(Object::Dict(d)) = doc.get(r.number).as_deref().cloned() else {
            continue;
        };
        let inherited = d.get("Resources").cloned().or(inherited);
        let kids = d
            .get("Kids")
            .and_then(|k| doc.resolve(k))
            .map(|v| v.into_shared());
        // A node is told as the page list tells it: /Type /Page is a page, whatever else it holds.
        let is_page = matches!(d.get("Type"), Some(Object::Name(n)) if n.is("Page"));
        match kids.as_deref() {
            Some(Object::Array(items)) if !is_page => {
                nodes.push(r.number);
                for kid in items {
                    open.push((kid.clone(), inherited.clone(), depth + 1));
                }
            }
            _ => {
                if !d.contains_key("Resources")
                    && let Some(res) = inherited
                    && let Some(Object::Dict(slot)) = doc.get_mut(r.number)
                {
                    slot.insert("Resources", res);
                }
            }
        }
    }
    for n in nodes {
        if let Some(Object::Dict(slot)) = doc.get_mut(n) {
            slot.remove("Resources");
        }
    }
}

fn examine(
    work: &mut Document,
    tree: &HashSet<u32>,
    page: &Page,
    marks: &[RedactMark],
    here: Vec<usize>,
    needles: &mut HashSet<String>,
) -> Plan {
    let areas: Vec<MarkArea> = here
        .iter()
        .flat_map(|&i| marks[i].quads.iter())
        .map(MarkArea::of)
        .filter(MarkArea::is_usable)
        .collect();
    let dict = page.dict(work);
    let content = page.contents(work);
    let mut why: Option<String> = None;
    let text = TextPage::create(
        work,
        page,
        &TextPageOptions {
            include_artifacts: true,
            remove_duplicates: false,
            include_annotations: false,
        },
    );
    if text.is_truncated {
        why = Some("the page is too long to follow".into());
    }
    add_needles(&text, &areas, needles);
    let mut scan = Scan::new(areas.clone());
    let truncated = {
        let mut interpreter = ContentInterpreter::new(work, &mut scan);
        interpreter.walk_patterns = false;
        interpreter.run_page(page);
        interpreter.is_truncated()
    };
    if truncated && why.is_none() {
        why = Some("the page is too long to follow".into());
    }
    if scan.unknown_ink && why.is_none() {
        why = Some("a glyph's outline could not be read whole".into());
    }
    if scan.unhandled && why.is_none() {
        why = Some(
            "something under a mark is painted through a soft mask, a pattern, optional content or a Type 3 font"
                .into(),
        );
    }
    // The cut makes copies of the masks too, so a second holder of one still names the original.
    let images: Vec<std::sync::Arc<Object>> = scan
        .nodes
        .iter()
        .flat_map(|n| n.edits.values())
        .filter_map(|e| match e {
            Edit::Image { image, .. } => Some(image.clone()),
            _ => None,
        })
        .collect();
    for image in images {
        rewrite::count_masks(work, &image, &mut scan.edited);
    }
    let mut entries = HashMap::new();
    {
        let mut walker = Walker::new(work, tree);
        let ok = walker.page(&dict, None) && walker.annotations(&dict);
        if !ok && why.is_none() {
            why = walker.problem.clone();
        }
        if walker.soft_masked && why.is_none() {
            why = Some("the page uses a soft mask".into());
        }
        if ok && walker.joined != content && why.is_none() {
            why = Some("a content stream does not read the same way twice".into());
        }
        entries.extend(walker.entries.iter().map(|(k, v)| (*k, *v)));
    }
    let mut reach: HashSet<u32> = HashSet::new();
    if !reach::collect(work, &Object::Dict(dict.clone()), tree, &mut reach, &["B"]) && why.is_none()
    {
        why = Some("the page reaches too many objects".into());
    }
    Plan {
        page: page.clone(),
        dict,
        content,
        marks: here,
        areas,
        scan,
        why,
        entries,
        reach,
    }
}

// The words of the page under each mark, to look for in places the marks do not reach.
fn add_needles(text: &TextPage, areas: &[MarkArea], needles: &mut HashSet<String>) {
    for area in areas {
        let mut start: Option<usize> = None;
        for i in 0..=text.chars.len() {
            let hit = i < text.chars.len()
                && geometry::glyph_meets(&geometry::quad_corners(&text.chars[i].quad), area);
            if hit {
                if start.is_none() {
                    start = Some(i);
                }
                continue;
            }
            let Some(s) = start.take() else {
                continue;
            };
            for part in text
                .get_text(TextRange::new(s, i), false)
                .split(['\n', '\t'])
            {
                let phrase = part.split_whitespace().collect::<Vec<_>>().join(" ");
                if phrase.chars().filter(|c| !c.is_whitespace()).count() >= MIN_NEEDLE {
                    needles.insert(phrase);
                }
            }
        }
    }
}

// A picture or form that is cut where it meets a mark has to be shown nowhere else, on this page, on another marked
// one or by an annotation: the cut is a copy, and every other use still names the original. A page with such a use is
// refused.
fn reconcile(plans: &mut [Plan]) {
    let cut: HashSet<u32> = plans
        .iter()
        .filter(|p| p.why.is_none())
        .flat_map(|p| p.scan.edited.keys().copied())
        .collect();
    for p in plans.iter_mut().filter(|p| p.why.is_none()) {
        if cut.iter().any(|s| {
            p.entries.get(s).copied().unwrap_or(0) != p.scan.edited.get(s).copied().unwrap_or(0)
        }) {
            p.why = Some("a picture or form that is cut is shown somewhere else too".into());
        }
    }
}

type Counts = HashMap<i64, (i64, i64)>;

#[allow(clippy::too_many_arguments)]
fn redact_page(
    work: &mut Document,
    tree: &HashSet<u32>,
    plan: &Plan,
    marks: &[RedactMark],
    options: &RedactOptions,
    cover_options: &CoverOptions,
    font: Option<&DrawFont>,
    needles: &mut HashSet<String>,
) -> Result<(PageRemoval, Counts, HashSet<u32>, Vec<String>), RedactError> {
    let index = plan.page.index;
    let refuse = |reason: &str| RedactError::NotUnderstood {
        page: index,
        reason: reason.into(),
    };
    let mut owner = plan.dict.clone();
    let mut rewriter = Rewriter {
        doc: work,
        nodes: &plan.scan.nodes,
        tree,
        replaced: HashSet::new(),
        whole_images: 0,
    };
    let rewritten = rewriter
        .rewrite(0, &plan.content, &mut owner, None, false)
        .map_err(|_| refuse("the content could not be rewritten"))?;
    let (replaced, whole) = (rewriter.replaced, rewriter.whole_images);
    let body = drop_idle_fonts(&rewritten);

    let here: Vec<CoverMark> = plan.marks.iter().map(|&i| marks[i].cover()).collect();
    let wants_text = here.iter().any(|m| {
        m.overlay_text
            .as_ref()
            .or(options.overlay_text.as_ref())
            .is_some_and(|t| !t.is_empty())
    });
    let mut font_name = String::new();
    if let (true, Some(f)) = (wants_text, font) {
        let mut res = match owner.get("Resources") {
            Some(Object::Dict(d)) => d.clone(),
            _ => Dict::new(),
        };
        font_name = resources::add(work, &mut res, "Font", Object::Ref(f.reference()), "RdF");
        owner.insert("Resources", Object::Dict(res));
    }
    let refs: Vec<&CoverMark> = here.iter().collect();
    let (overlay, drawn) = cover::overlay_drawn(&refs, cover_options, font, &font_name);
    let content = cover::enclose(&body, &overlay);

    // What was written is read again by the same rule; a page that fails it is a bug of the rewrite, not a reason to
    // keep it.
    let reads = {
        let mut probe = Walker::new(work, tree);
        if !probe.page(&owner, Some(&content)) {
            return Err(refuse("the rewritten page is not understood"));
        }
        probe.reads.clone()
    };
    rebuild(work, &mut owner, &reads);
    {
        let mut again = Walker::new(work, tree);
        if !again.page(&owner, Some(&content)) {
            return Err(refuse("the rewritten page is not understood"));
        }
    }
    let stored = work
        .add(Object::Stream(Stream::in_memory(
            {
                let mut d = Dict::new();
                d.insert("Filter", Object::name("FlateDecode"));
                d
            },
            miniz_oxide::deflate::compress_to_vec_zlib(&content, 6),
        )))
        .map_err(|_| RedactError::Full)?;
    owner.insert("Contents", Object::Ref(stored));
    let drop: Vec<String> = owner
        .entries()
        .iter()
        .map(|(k, _)| k.text())
        .filter(|k| !PAGE_KEYS.contains(&k.as_str()))
        .collect();
    for key in drop {
        owner.remove(&key);
    }
    if let Some(slot) = work.get_mut(plan.page.reference.number) {
        *slot = Object::Dict(owner);
    }
    let (annotations, fields) = annots::remove_under(work, &plan.page, &plan.areas, needles);
    let removal = PageRemoval {
        page: index,
        glyphs: plan.scan.glyphs,
        images: plan.scan.images,
        paths: plan.scan.paths,
        annotations,
        fields,
        whole_images: whole,
    };
    Ok((removal, plan.scan.marked.clone(), replaced, drawn))
}

// A signature covers bytes that no longer exist in the output.
fn remove_signatures(doc: &mut Document) -> usize {
    let signed = doc.is_signed();
    let mut count = 0;
    for number in doc.object_numbers() {
        let is_sig = matches!(doc.get(number).as_deref(), Some(Object::Dict(d))
            if matches!(d.get("FT"), Some(Object::Name(n)) if n.is("Sig")) && d.contains_key("V"));
        if is_sig && let Some(Object::Dict(d)) = doc.get_mut(number) {
            d.remove("V");
            count += 1;
        }
    }
    if let Some(Object::Ref(root)) = doc.trailer().get("Root").cloned()
        && let Some(Object::Dict(c)) = doc.get_mut(root.number)
    {
        c.remove("Perms");
        c.remove("DSS");
    }
    annots::edit_form(doc, |_, form| {
        form.remove("SigFlags");
    });
    if count == 0 && signed { 1 } else { count }
}

// Values live in the XFA data too, and a form with no field left has nothing to say.
fn clean_form(doc: &mut Document) {
    let Some(form) = annots::form_dict(doc) else {
        return;
    };
    let empty = matches!(
        form.get("Fields").and_then(|f| doc.resolve(f)).map(|v| v.into_shared()).as_deref(),
        Some(Object::Array(items)) if items.is_empty()
    );
    if empty {
        if let Some(Object::Ref(root)) = doc.trailer().get("Root").cloned()
            && let Some(Object::Dict(c)) = doc.get_mut(root.number)
        {
            c.remove("AcroForm");
        }
    } else if form.contains_key("XFA") {
        annots::edit_form(doc, |_, f| {
            f.remove("XFA");
        });
    }
}

// The layers and the output intents stay: pages that were not redacted depend on them.
fn keep_layers(doc: &mut Document, tree: &HashSet<u32>, painted: &mut HashSet<u32>) {
    let catalog = doc.catalog();
    let Some(c) = catalog.as_deref().and_then(|c| c.as_dict()) else {
        return;
    };
    for key in ["OCProperties", "OutputIntents"] {
        if let Some(value) = c.get(key) {
            if let Object::Ref(r) = value {
                painted.insert(r.number);
            }
            reach::collect(doc, value, tree, painted, &[]);
        }
    }
}
