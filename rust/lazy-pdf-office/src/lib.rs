//! Office files to PDF, written once for every platform. This slice reads Word (.docx) files into a layout model, sets
//! them on pages and writes the pages as a PDF with embedded subset fonts.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

mod error;
mod opc;
mod xml;
mod zip;

pub use error::{Error, Problem, Result};
