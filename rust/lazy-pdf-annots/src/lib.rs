//! PDF annotations: reading them, drawing the appearances of the shapes, markups, ink, links, notes, carets, free text and stamps, creating them, flattening,
//! and the text formats, default appearance strings and rich text of free text boxes.
//!
//! Open work and differences from the reference engines:
//! - Annotations the writer cannot make: file attachments, which need the embedded file and its checksum. Free text and
//!   stamps are made with fonts from the caller's font source (`text_box::Fonts`); text no Standard 14 font shows is
//!   set in an embedded font. Text with Arabic-script letters is refused (`NoFont`, the file untouched) until the
//!   shaping slice joins them. A CFF font is embedded whole, as in forms.
//! - Editing what exists (move, resize, recolour, contents), comment lists, layers, attachments and document facts.
//! - FDF reading, annotation export and import, and XFDF in both directions; `fdf` writes the fields only.
//! - The squiggly line draws at most 200000 steps over all its quads (the reference limits each quad only).
//! - A flattened annotation with NoRotate on a turned page is placed like any other, not kept upright.
//! - Objects that are direct dictionaries inside their holder (an annotation written in place in /Annots) are read but
//!   not changed or flattened, since nothing names them.
//!
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

pub mod annotation;
pub mod border;
pub mod builder;
pub mod canvas;
pub mod cloud;
pub mod default_appearance;
pub mod fdf;
pub mod flatten;
pub mod numfmt;
pub mod pdf_date;
pub mod pdf_text;
pub mod rich;
pub mod signature_appearance;
pub mod text_box;
pub mod util;
pub mod writer;
pub mod xml;
