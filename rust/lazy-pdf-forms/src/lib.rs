//! AcroForm forms: the field tree, filling and flattening, the AF functions of form actions and the blanks of a
//! page.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

pub mod appearance;
pub mod csv;
mod data;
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

pub use fill::{FillResult, FormError};
pub use model::{Field, FieldKind, FieldOption, Form, Widget};
