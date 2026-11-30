//! AcroForm forms: the field tree, filling and flattening, the AF functions of form actions and the blanks of a
//! page.
//!
//! Differences from the reference engines that are meant to stay or are still open:
//! - A field or widget written as a direct dictionary can be read but not changed; nothing names it.
//! - Text that none of the form's fonts can show (and every right-to-left text) is set in a font embedded from the
//!   form's font source (`Form::read_with_fonts`), as the reference does: one font for each font name the fields use,
//!   under a new name when the form had a font of that name. Letters come from the cmap without substitution, so
//!   text with Arabic-script letters is refused (`NoFont`, nothing written) until the shaping slice joins them: isolated
//!   forms would be broken Arabic. Hebrew and other scripts that need no joining are set. An OpenType font with CFF
//!   outlines is embedded whole, not cut down to the glyphs used; there is no CFF subsetter yet. Without a font source, or when the
//!   source has no file that opens, the call fails with `FormError::NoFont`. A standard font the form lacks is added,
//!   as the reference does.
//! - A refused text changes nothing: fill, reset, calculate, restyle and flatten choose every font first and write them
//!   only when all can be had. Flatten fails with `NoFont` where the reference burns the field as it is.
//! - A comb field with more than 1000 cells is drawn as one line of text, without dividers.
//! - Permissions: `Form::can_fill` and `can_annotate` believe /Perms over /P when they disagree (R6), and read the
//!   fill bit (bit 9) only from revision 3 on, where the reference reads it from any revision.
//! - Authoring is `add_field` and `add_widget`. Text no font can be had for is refused before anything is added (the
//!   reference adds the field first), and an /AcroForm written inside the catalog moves to an object of its own when a
//!   field is added. Moving, resizing, removing and renaming fields, flags, options and button actions, FDF import and
//!   reading blanks from the pixels of a scanned page are not ported yet.
//! - Dates are read by a fixed list of patterns that stands for .NET's exact and loose parsers; a text only the loose
//!   parser accepts (other layouts, other cultures) reads as no date.
//! - Scripts are found in /AA actions of the field and its widgets, with /Next chains; the document-level script
//!   listing of the reference is not ported.
//!
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

pub mod appearance;
pub mod author;
pub mod csv;
pub mod data;
mod dates;
pub mod detect;
pub mod fill;
pub mod font;
pub mod functions;
pub mod model;
pub mod script;
pub mod scripts;
pub mod style;
mod text;

pub use author::{AuthorError, FieldSpec};
pub use fill::{FillResult, FormError};
pub use model::{Field, FieldKind, FieldOption, Form, Widget};
