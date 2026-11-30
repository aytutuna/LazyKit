//! Reading a page's annotations (ISO 32000-1 12.5).

use lazy_pdf_syntax::{Dict, Document, Object, Page, Rect};

use crate::border::{self, Border};
use crate::util;

pub const MAX_ANNOTATIONS: usize = 50_000;

const ANNOTATE_BIT: u32 = 1 << 5;
const FILL_BIT: u32 = 1 << 8;

/// What a handler's permissions say about annotating (`fill` false) or filling forms. The owner is never bound. Before
/// revision 3 bit 9 is reserved and filling forms goes with annotating (bit 6), so a file that sets only bit 9 grants
/// nothing there; the reference reads the bit whatever the revision.
pub fn security_allows(security: &dyn lazy_pdf_syntax::Security, fill: bool) -> bool {
    if security.is_owner() {
        return true;
    }
    let Some(flags) = security.permission_flags() else {
        return true;
    };
    if fill && security.revision() >= 3 {
        flags & (FILL_BIT | ANNOTATE_BIT) != 0
    } else {
        flags & ANNOTATE_BIT != 0
    }
}

/// Whether the file's permissions let a user annotate: always for an unencrypted file or one opened with the owner
/// password, else when the Annotate bit is set. Enforcing it is the app's call.
pub fn can_annotate(doc: &Document) -> bool {
    doc.security().is_none_or(|s| security_allows(&**s, false))
}

const MODIFY_BIT: u32 = 1 << 3;

/// Whether the file's permissions let a user change its contents (the Modify bit): always for an unencrypted file or
/// one opened with the owner password. Enforcing it is the app's call; the editing calls of `lazy-pdf-edit` check it.
pub fn can_modify(doc: &Document) -> bool {
    doc.security().is_none_or(|s| {
        s.is_owner()
            || s.permission_flags()
                .is_none_or(|flags| flags & MODIFY_BIT != 0)
    })
}

/// The annotation subtypes of ISO 32000-1 12.5.6 this layer tells apart; the rest read as `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnnotationType {
    Other,
    Text,
    Link,
    FreeText,
    Line,
    Square,
    Circle,
    Polygon,
    PolyLine,
    Highlight,
    Underline,
    Squiggly,
    StrikeOut,
    Stamp,
    Caret,
    Ink,
    Popup,
    FileAttachment,
    Redact,
    Widget,
}

impl AnnotationType {
    pub fn of(subtype: &str) -> AnnotationType {
        match subtype {
            "Text" => AnnotationType::Text,
            "Link" => AnnotationType::Link,
            "FreeText" => AnnotationType::FreeText,
            "Line" => AnnotationType::Line,
            "Square" => AnnotationType::Square,
            "Circle" => AnnotationType::Circle,
            "Polygon" => AnnotationType::Polygon,
            "PolyLine" => AnnotationType::PolyLine,
            "Highlight" => AnnotationType::Highlight,
            "Underline" => AnnotationType::Underline,
            "Squiggly" => AnnotationType::Squiggly,
            "StrikeOut" => AnnotationType::StrikeOut,
            "Stamp" => AnnotationType::Stamp,
            "Caret" => AnnotationType::Caret,
            "Ink" => AnnotationType::Ink,
            "Popup" => AnnotationType::Popup,
            "FileAttachment" => AnnotationType::FileAttachment,
            "Redact" => AnnotationType::Redact,
            "Widget" => AnnotationType::Widget,
            _ => AnnotationType::Other,
        }
    }
}

/// The /F bits (ISO 32000-1 12.5.3, table 165).
pub mod flags {
    pub const INVISIBLE: i64 = 1;
    pub const HIDDEN: i64 = 2;
    pub const PRINT: i64 = 4;
    pub const NO_ZOOM: i64 = 8;
    pub const NO_ROTATE: i64 = 16;
    pub const NO_VIEW: i64 = 32;
    pub const READ_ONLY: i64 = 64;
    pub const LOCKED: i64 = 128;
    pub const TOGGLE_NO_VIEW: i64 = 256;
    pub const LOCKED_CONTENTS: i64 = 512;
}

/// Line ending styles of /LE (ISO 32000-1 12.5.6.7, table 176).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    None,
    Square,
    Circle,
    Diamond,
    OpenArrow,
    ClosedArrow,
    Butt,
    ROpenArrow,
    RClosedArrow,
    Slash,
}

impl LineEnding {
    pub fn of(name: Option<&str>) -> LineEnding {
        match name {
            Some("Square") => LineEnding::Square,
            Some("Circle") => LineEnding::Circle,
            Some("Diamond") => LineEnding::Diamond,
            Some("OpenArrow") => LineEnding::OpenArrow,
            Some("ClosedArrow") => LineEnding::ClosedArrow,
            Some("Butt") => LineEnding::Butt,
            Some("ROpenArrow") => LineEnding::ROpenArrow,
            Some("RClosedArrow") => LineEnding::RClosedArrow,
            Some("Slash") => LineEnding::Slash,
            _ => LineEnding::None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            LineEnding::None => "None",
            LineEnding::Square => "Square",
            LineEnding::Circle => "Circle",
            LineEnding::Diamond => "Diamond",
            LineEnding::OpenArrow => "OpenArrow",
            LineEnding::ClosedArrow => "ClosedArrow",
            LineEnding::Butt => "Butt",
            LineEnding::ROpenArrow => "ROpenArrow",
            LineEnding::RClosedArrow => "RClosedArrow",
            LineEnding::Slash => "Slash",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Annotation {
    pub dict: Dict,
    /// The object number the page lists the annotation by; none for a direct dictionary.
    pub number: Option<u32>,
    /// -1 when the page is not known.
    pub page_index: i64,
    pub subtype: String,
    pub kind: AnnotationType,
    pub rect: Rect,
    pub contents: Option<String>,
    pub title: Option<String>,
    pub subject: Option<String>,
    pub name: Option<String>,
    pub flags: i64,
    pub color: Option<Vec<f64>>,
    pub interior_color: Option<Vec<f64>>,
    pub opacity: f64,
    pub border: Border,
    pub in_reply_to: Option<u32>,
    pub reply_type: Option<String>,
    pub quad_points: Vec<f64>,
    pub ink_list: Vec<Vec<f64>>,
    pub vertices: Vec<f64>,
    pub line: Vec<f64>,
    pub start_ending: LineEnding,
    pub end_ending: LineEnding,
    pub callout: Vec<f64>,
    pub intent: Option<String>,
    pub rect_difference: Vec<f64>,
    pub cloud: i64,
    pub default_appearance: Option<String>,
    pub default_style: Option<String>,
    pub rich_text: Option<String>,
    pub alignment: i64,
    pub icon_name: Option<String>,
    pub popup: Option<u32>,
    pub has_appearance: bool,
}

impl Annotation {
    pub fn has(&self, flag: i64) -> bool {
        self.flags & flag != 0
    }
}

fn color_of(doc: &mut Document, value: Option<&Object>) -> Option<Vec<f64>> {
    let value = value?;
    let shared = doc.resolve(value)?.into_shared();
    shared.as_array()?;
    let color = util::numbers(doc, Some(value));
    matches!(color.len(), 0 | 1 | 3 | 4).then_some(color)
}

fn endings(doc: &mut Document, d: &Dict) -> (LineEnding, LineEnding) {
    let Some(value) = d.get("LE") else {
        return (LineEnding::None, LineEnding::None);
    };
    let Some(shared) = doc.resolve(value).map(|v| v.into_shared()) else {
        return (LineEnding::None, LineEnding::None);
    };
    match &*shared {
        Object::Name(n) => (LineEnding::of(Some(&n.text())), LineEnding::None),
        Object::Array(items) if !items.is_empty() => {
            let first = LineEnding::of(util::name_of(doc, &items[0]).as_deref());
            let second = if items.len() > 1 {
                LineEnding::of(util::name_of(doc, &items[1]).as_deref())
            } else {
                LineEnding::None
            };
            (first, second)
        }
        _ => (LineEnding::None, LineEnding::None),
    }
}

/// The annotation a dictionary describes; none without a /Subtype name.
pub fn parse(
    doc: &mut Document,
    d: &Dict,
    number: Option<u32>,
    page_index: i64,
) -> Option<Annotation> {
    let subtype = util::name(doc, d, "Subtype")?;
    let kind = AnnotationType::of(&subtype);
    let corners = util::numbers(doc, d.get("Rect"));
    let (start, end) = endings(doc, d);
    let be = util::dict(doc, d, "BE");
    let cloud = match &be {
        Some(be) if util::name(doc, be, "S").as_deref() == Some("C") => {
            util::number(doc, be, "I").unwrap_or(1.0).clamp(0.0, 2.0) as i64
        }
        _ => 0,
    };
    let ink: Vec<Vec<f64>> = match d
        .get("InkList")
        .and_then(|v| doc.resolve(v))
        .map(|v| v.into_shared())
    {
        Some(shared) => match &*shared {
            Object::Array(paths) => paths
                .iter()
                .take(MAX_ANNOTATIONS)
                .map(|p| util::numbers(doc, Some(p)))
                .collect(),
            _ => Vec::new(),
        },
        None => Vec::new(),
    };
    let rect = if corners.len() >= 4 {
        Rect::new(corners[0], corners[1], corners[2], corners[3])
    } else {
        Rect::new(0.0, 0.0, 0.0, 0.0)
    };
    let popup = match d.get("Popup") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    };
    let in_reply_to = match d.get("IRT") {
        Some(Object::Ref(r)) => Some(r.number),
        _ => None,
    };
    let has_appearance = util::dict(doc, d, "AP").is_some_and(|ap| ap.contains_key("N"));
    Some(Annotation {
        number,
        page_index,
        kind,
        rect,
        contents: util::text(doc, d, "Contents"),
        title: util::text(doc, d, "T"),
        subject: util::text(doc, d, "Subj"),
        name: util::text(doc, d, "NM"),
        flags: util::integer(doc, d, "F").unwrap_or(0),
        color: color_of(doc, d.get("C")),
        interior_color: color_of(doc, d.get("IC")),
        opacity: util::number(doc, d, "CA").unwrap_or(1.0).clamp(0.0, 1.0),
        border: border::read(doc, d),
        in_reply_to,
        reply_type: util::name(doc, d, "RT"),
        quad_points: util::numbers(doc, d.get("QuadPoints")),
        ink_list: ink,
        vertices: util::numbers(doc, d.get("Vertices")),
        line: util::numbers(doc, d.get("L")),
        start_ending: start,
        end_ending: end,
        callout: util::numbers(doc, d.get("CL")),
        intent: util::name(doc, d, "IT"),
        rect_difference: util::numbers(doc, d.get("RD")),
        cloud,
        default_appearance: util::text(doc, d, "DA"),
        default_style: util::text(doc, d, "DS"),
        rich_text: util::text(doc, d, "RC"),
        alignment: util::integer(doc, d, "Q").unwrap_or(0),
        icon_name: d.get("Name").and_then(|v| util::name_of(doc, v)),
        popup,
        has_appearance,
        dict: d.clone(),
        subtype,
    })
}

/// The page's annotations in /Annots order, at most 50000. Entries that are not dictionaries or have no /Subtype are
/// left out.
pub fn read_page(doc: &mut Document, page: &Page) -> Vec<Annotation> {
    let page_dict = page.dict(doc);
    let mut result = Vec::new();
    let Some(annots) = util::array(doc, &page_dict, "Annots") else {
        return result;
    };
    for item in &annots {
        if result.len() >= MAX_ANNOTATIONS {
            break;
        }
        let number = match item {
            Object::Ref(r) => Some(r.number),
            _ => None,
        };
        if let Some(d) = util::resolve_dict(doc, item)
            && let Some(annotation) = parse(doc, &d, number, page.index as i64)
        {
            result.push(annotation);
        }
    }
    result
}
