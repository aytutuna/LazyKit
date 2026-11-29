//! Fonts for new text: the embedder adds a Standard 14 font or a subset Type0 font to a document, and the line shaper
//! turns text into glyphs in display order (bidi levels, one glyph a code point from the cmap). It sits above
//! lazy-pdf-fonts and lazy-pdf-text, which it needs for the font programs and the bidi algorithm, so neither can
//! hold it.
//!
//! Differences from the reference engine that are meant to stay until the shaping slice:
//! - Text with Arabic-script letters gets no embedded font (the embedder returns none), since nothing joins the letters
//!   yet. `LineShaper` still lays such text out, in isolated forms, for the goldens.
//! - An OpenType font with CFF outlines is embedded whole; there is no CFF subsetter. TrueType fonts are cut down.
//! - There is no external shaper hook; the cmap is the only shaper.
//!
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

mod draw;
mod embedder;
mod line;
mod scripts;
mod show;
mod source;
mod text;

pub use draw::{DrawFont, LONG_PARAGRAPH, wrap_sums};
pub use embedder::{Embedder, Prepared};
pub use line::{BaseLevel, LineGlyph, LineShaper, ShapedGlyph, ShapedLine, cmap_shape};
pub use scripts::{
    has_arabic, has_hebrew, has_joining, is_arabic, is_bidi_control, is_hebrew, is_invisible,
    needs_bidi, needs_joining,
};
pub use show::{show, show_run};
pub use source::{FontFile, FontSource, FontStyles};
pub use text::replace_line_endings;
