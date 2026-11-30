//! Changes what is already on one page: its text, and new text boxes. Each call changes the document in memory (the
//! caller saves, in one update or a rewrite) and says in its result what it did. A change that cannot be made is
//! reported with its reason and leaves the document as it was. Everything is in user space.
//!
//! Text inside form XObjects, twin glyphs (text drawn twice at one place), pictures, paths and changes of font or
//! colour are not handled here yet.

mod batch;
mod builder;
mod codec;
mod model;
pub(crate) mod patch;
mod states;
mod text;

use lazy_pdf_annots::annotation::can_modify;
use lazy_pdf_embed::{Embedder, FontSource, FontStyles, show};
use lazy_pdf_fonts::ContentWriter;
use lazy_pdf_syntax::{Document, Object, Rect};
use lazy_pdf_text::{PageGeometry, TextPage, TextPageOptions, TextRange};

pub use batch::Conflict;
use batch::EditBatch;
pub use builder::FontSubstitution;
pub use model::Alignment as TextAlignment;
use model::{PageModel, PageUnit};
use text::TextEditor;

/// How a new text box looks.
#[derive(Debug, Clone)]
pub struct TextBoxStyle {
    /// Asked of the editor's font source; Arial, Times New Roman and Courier New use the Standard 14 fonts when the
    /// text fits.
    pub family: String,
    pub style: FontStyles,
    /// Font size in points as the page is shown.
    pub size: f64,
    pub color: (u8, u8, u8),
    pub alignment: Option<TextAlignment>,
    /// Multiplies the font's line height.
    pub line_spacing: f64,
}

impl Default for TextBoxStyle {
    fn default() -> Self {
        TextBoxStyle {
            family: "Helvetica".into(),
            style: FontStyles::REGULAR,
            size: 12.0,
            color: (0, 0, 0),
            alignment: None,
            line_spacing: 1.0,
        }
    }
}

/// The outcome of a change to text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextEditResult {
    /// The change was made.
    pub done: bool,
    /// Fonts that stood in for the one in the file.
    pub substitutions: Vec<FontSubstitution>,
    /// A paragraph took more lines than it had.
    pub grew: bool,
    /// New text runs into text that follows it on the line, or off the page.
    pub overlaps: bool,
    /// Why nothing was done, when `done` is false.
    pub problem: Option<String>,
}

impl TextEditResult {
    fn failed(problem: &str) -> TextEditResult {
        TextEditResult {
            done: false,
            substitutions: Vec::new(),
            grew: false,
            overlaps: false,
            problem: Some(problem.to_string()),
        }
    }
}

const NOT_ALLOWED: &str = "The file does not allow changing its contents.";
const NOT_FOUND: &str = "The page is not in the file.";

/// Edits the pages of a document; `fonts` is where font files come from for text the fonts in the file cannot show.
pub struct PageEditor<'a> {
    fonts: Option<&'a dyn FontSource>,
}

impl<'a> PageEditor<'a> {
    pub fn new(fonts: Option<&'a dyn FontSource>) -> PageEditor<'a> {
        PageEditor { fonts }
    }

    /// The page's text as laid out, whose `TextRange`s the text changes take.
    pub fn text(&self, doc: &mut Document, page_index: usize) -> Option<TextPage> {
        let page = doc.pages().get(page_index)?.clone();
        Some(TextPage::create(doc, &page, &TextPageOptions::default()))
    }

    /// Adds text wrapped inside `area` (user space), upright on the page as it is shown. The top of the box is the top
    /// of the first line. When the lines are taller than the box the result says `overlaps`.
    pub fn add_text_box(
        &self,
        doc: &mut Document,
        page_index: usize,
        area: Rect,
        text: &str,
        style: &TextBoxStyle,
    ) -> TextEditResult {
        if !can_modify(doc) {
            return TextEditResult::failed(NOT_ALLOWED);
        }
        let Some(page) = doc.pages().get(page_index).cloned() else {
            return TextEditResult::failed(NOT_FOUND);
        };
        if area.is_empty() || text.is_empty() || !style.size.is_finite() || style.size <= 0.0 {
            return TextEditResult::failed("The area is empty.");
        }
        let unit = match PageUnit::read(doc, &page) {
            Ok(unit) => unit,
            Err(e) => return TextEditResult::failed(&e.0),
        };
        let Some(prepared) = Embedder::new(self.fonts).prepare(
            &style.family,
            style.style,
            &[text.to_string()],
            false,
        ) else {
            return TextEditResult::failed("No font has these letters.");
        };
        if !prepared.missing().is_empty() {
            let absent: String = prepared
                .missing()
                .iter()
                .filter_map(|m| u32::try_from(*m).ok().and_then(char::from_u32))
                .collect();
            return TextEditResult::failed(&format!("No font has {absent}."));
        }
        let mut batch = EditBatch::new(doc);
        let Some(draw) = prepared.add_to(doc) else {
            return TextEditResult::failed("The file has no object numbers left.");
        };

        let geometry =
            PageGeometry::new(&page.crop_box(doc), page.rotate(doc), page.user_unit(doc));
        let shown = geometry.rect_to_display(&area);
        let origin = geometry.to_user(0.0, 0.0);
        let across = geometry.to_user(1.0, 0.0);
        let up = geometry.to_user(0.0, -1.0);
        let (ax, ay) = (across.0 - origin.0, across.1 - origin.1);
        let (bx, by) = (up.0 - origin.0, up.1 - origin.1);
        let lines = draw.wrap(text, style.size, shown.width, None);
        let height = draw.line_height(style.size) * style.line_spacing;
        let name = batch.new_name(doc, &page);
        let mut w = ContentWriter::new();
        w.save();
        w.fill_rgb(
            f64::from(style.color.0) / 255.0,
            f64::from(style.color.1) / 255.0,
            f64::from(style.color.2) / 255.0,
        );
        w.begin_text().font(&name, style.size);
        for (i, line) in lines.iter().enumerate() {
            let width = draw.width(line, style.size);
            // No alignment set: text starts where its paragraph does, on the right for right-to-left text.
            let alignment = style.alignment.unwrap_or(if draw.is_right_to_left(line) {
                TextAlignment::Right
            } else {
                TextAlignment::Left
            });
            let x = match alignment {
                TextAlignment::Center => shown.x + (shown.width - width) / 2.0,
                TextAlignment::Right => shown.x + shown.width - width,
                _ => shown.x,
            };
            let y = shown.y + draw.ascent * style.size + i as f64 * height;
            let (ux, uy) = geometry.to_user(x, y);
            let spaces = line.chars().filter(|&c| c == ' ').count();
            let justify = alignment == TextAlignment::Justify
                && !draw.is_embedded()
                && i + 1 < lines.len()
                && spaces > 0;
            if justify {
                w.word_spacing((shown.width - width) / spaces as f64 / (ax * ax + ay * ay).sqrt());
            }
            w.text_matrix([ax, ay, bx, by, ux, uy]);
            show(&mut w, &draw, line, style.size);
            if justify {
                w.word_spacing(0.0);
            }
        }
        w.end_text().restore();
        batch.append(
            w.into_bytes(),
            vec![("Font", name, Object::Ref(draw.reference()))],
        );
        let bottom = shown.y + draw.ascent * style.size + (lines.len() as f64 - 1.0) * height
            - draw.descent * style.size;
        match batch.apply(doc, &page, &unit) {
            Ok(()) => TextEditResult {
                done: true,
                substitutions: Vec::new(),
                grew: false,
                overlaps: bottom > shown.y + shown.height + 0.01,
                problem: None,
            },
            Err(e) => {
                batch.discard(doc);
                TextEditResult::failed(&e.0)
            }
        }
    }

    /// Replaces the characters of a range of the page's text (a word, a line, a selection) with `text`, in the same
    /// font, size, colour and spacing and on the same baseline. Characters the font cannot show come from a matching
    /// font of the editor's font source, reported in the result. Text after the range in the same run moves with it;
    /// text in other runs stays where it is.
    pub fn replace_text(
        &self,
        doc: &mut Document,
        page_index: usize,
        range: TextRange,
        text: &str,
    ) -> TextEditResult {
        self.edit_text(doc, page_index, |editor| editor.replace(range, text))
    }

    /// Takes the text out of a range; what follows in the same run keeps its place.
    pub fn delete_text(
        &self,
        doc: &mut Document,
        page_index: usize,
        range: TextRange,
    ) -> TextEditResult {
        self.edit_text(doc, page_index, |editor| editor.delete(range))
    }

    /// Adds text before the character `index`, in the font of the glyph it goes next to.
    pub fn insert_text(
        &self,
        doc: &mut Document,
        page_index: usize,
        index: usize,
        text: &str,
    ) -> TextEditResult {
        self.edit_text(doc, page_index, |editor| editor.insert(index, text))
    }

    fn edit_text(
        &self,
        doc: &mut Document,
        page_index: usize,
        change: impl FnOnce(&mut TextEditor) -> Result<(), Conflict>,
    ) -> TextEditResult {
        if !can_modify(doc) {
            return TextEditResult::failed(NOT_ALLOWED);
        }
        let Some(page) = doc.pages().get(page_index).cloned() else {
            return TextEditResult::failed(NOT_FOUND);
        };
        let model = match PageModel::load(doc, &page) {
            Ok(model) => model,
            Err(e) => return TextEditResult::failed(&e.0),
        };
        let mut batch = EditBatch::new(doc);
        let mut editor = TextEditor {
            doc,
            page: &page,
            model: &model,
            batch: &mut batch,
            builder: builder::TextBuilder::new(self.fonts),
            overlaps: false,
        };
        let outcome = change(&mut editor);
        let substitutions = editor.substitutions();
        let overlaps = editor.overlaps;
        drop(editor);
        let outcome = outcome.and_then(|()| {
            if batch.is_empty() {
                Err(Conflict::new("Nothing to change."))
            } else {
                batch.apply(doc, &page, &model.unit)
            }
        });
        match outcome {
            Ok(()) => TextEditResult {
                done: true,
                substitutions,
                grew: false,
                overlaps,
                problem: None,
            },
            Err(e) => {
                batch.discard(doc);
                TextEditResult::failed(&e.0)
            }
        }
    }
}
