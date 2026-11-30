//! Changing what is on a page: stamps (watermark, background, header, footer, Bates numbers), text to PDF, the cover of
//! a redaction, and the page editor (new text boxes, replacing, inserting and deleting text). Every call that changes a
//! document checks the Modify permission first; nothing is written when a call is refused.
//!
//! Differences from the reference engines that are meant to stay or are still open:
//! - Stamps: no picture watermarks or backgrounds, and the run ids of pages brought together from several files are not
//!   made distinct. `{date:...}` reads the custom formats of the invariant culture (yyyy, MM, dd, HH, mm, ss, month and
//!   day names, quoted text); a format it does not read, or no date given, leaves the token as typed, where the reference
//!   prints 0001-01-01 for no date.
//! - Redaction: `cover::paint` draws (it is a cover, not a redaction) the fill and the overlay text and writes the file whole, but removes nothing from
//!   a page's content, so it refuses a page that has content or annotations (`NeedsRemoval`). The content rewriter of the
//!   reference (text, pictures, shapes, annotations, fields, metadata, the picture of a page that cannot be followed)
//!   is the PDF crypt and rewrite slice's.
//! - The page editor changes text in the page's own content stream. Text inside a form XObject, twins (a glyph drawn
//!   again at the same place), font, size and colour changes, paragraphs, alignment and line spacing, and pictures and
//!   paths are not ported; a whole TrueType font in the file takes no characters it has not used (the new text goes in
//!   a stand-in font instead). A page of more than 200,000 operations or 16 MB of content is not edited.
//!
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

pub mod cover;
pub mod editor;
pub mod redact;
pub mod resources;
pub mod stamp;
pub mod text_pdf;
