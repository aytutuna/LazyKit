//! Office files to PDF, written once for every platform. This slice reads Word (.docx) files into a layout model, sets
//! them on pages and writes the pages as a PDF with embedded subset fonts.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

// Several loops index the model by position on purpose, as the reference does, and the layout state is wide.
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::type_complexity
)]

pub mod docx;
mod error;
mod fonts;
pub mod linebreak;
pub mod model;
mod opc;
mod paginator;
mod paragraph;
pub mod pdf;
mod script_runs;
mod table;
mod xml;
mod zip;

pub use docx::{read as read_docx, read_with as read_docx_with};
pub use error::{Error, Problem, Result};
pub use fonts::{DEFAULT_FAMILY, OfficeFontSource};
pub use paginator::MAX_PAGES;

use fonts::LayoutFonts;

/// What the layout of one document may cost.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    /// Characters, lines and pictures it may handle. Text packs to well under four characters a byte in a real file; a
    /// hostile one that claims more is refused instead of laid out.
    pub work: u64,
    /// Memory, estimated per character held and per box placed: a fixed share plus a few times the file.
    pub bytes: u64,
}

impl Budget {
    pub fn for_input(input_len: usize) -> Budget {
        let len = input_len as u64;
        Budget {
            work: (1_000_000 + 4 * len).min(16 << 20),
            bytes: (256 << 20) + 8 * len,
        }
    }
}

/// Sets a document on pages within `budget`.
pub fn layout(
    document: &model::Document,
    fonts: &OfficeFontSource,
    budget: Budget,
) -> Result<model::Layout> {
    paginator::paginate(document, &LayoutFonts::new(fonts, budget))
}

/// Converts a Word (.docx) file to a PDF.
pub fn from_word(data: &[u8], fonts: &OfficeFontSource) -> Result<pdf::OfficePdf> {
    let document = read_docx(data)?;
    let laid = layout(&document, fonts, Budget::for_input(data.len()))?;
    pdf::create(&laid, fonts, None)
}
