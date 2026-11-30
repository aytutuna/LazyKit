//! Fonts for new text: the embedder adds a Standard 14 font or a subset Type0 font to a document, and the line shaper
//! turns text into glyphs in display order (bidi levels, then each run set by the shaper: HarfRust for an embedded
//! font, so letters join, ligatures form, Indic syllables are built and marks are placed). It sits above
//! lazy-pdf-fonts and lazy-pdf-text, which it needs for the font programs and the bidi algorithm, so neither can
//! hold it.
//!
//! Differences from the reference engine:
//! - On wasm32 a panic aborts, so the shaper there reads only fonts the app marks `FontFile::trusted` (the ones it ships);
//!   any other file is refused. The other targets catch a panic from a damaged font and treat the file as unshapable.
//! - The reference has no shaper of its own: its Core shapes through the cmap and takes the apps' platform shaper
//!   (WPF's) for the rest. Here HarfRust is the shaper on every platform, so glyph choices and positions can differ
//!   from WPF's in the last unit.
//! - A font without the substitution tables a script needs (Arabic, Syriac, N'Ko, Mongolian and the other joining
//!   scripts, the Indic scripts, Khmer, Myanmar, Tibetan) is not used for text in that script: the embedder tries the
//!   next family and returns none when no family has them. Thai and Lao need no tables and are never refused.
//! - A line may be broken only between grapheme clusters, so a letter keeps its marks and a conjunct its virama; the
//!   reference breaks between any two characters. Thai is broken at spaces and clusters only, with no dictionary.
//! - An OpenType font with CFF outlines is embedded whole; there is no CFF subsetter. TrueType fonts are cut down.
//!
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

mod draw;
mod embedder;
mod line;
mod scripts;
mod shaper;
mod show;
mod source;
mod text;

pub use draw::{DrawFont, LONG_PARAGRAPH, wrap_sums};
pub use embedder::{Embedder, Prepared};
pub use line::{BaseLevel, LineGlyph, LineShaper, ShapedGlyph, ShapedLine, cmap_shape};
pub use scripts::{
    has_arabic, has_hebrew, is_arabic, is_bidi_control, is_complex, is_hebrew, is_invisible,
    needs_bidi, needs_joining, needs_shaping,
};
pub use shaper::{HarfShaper, Shaper};
pub use show::{show, show_run};
pub use source::{FontFile, FontSource, FontStyles};
pub use text::{clusters, replace_line_endings};
