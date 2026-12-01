//! "Make smaller": a full rewrite of a PDF with the steps the options choose.
//!
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

pub mod audit;
mod duplicates;
mod edit;
pub mod graph;
mod locate;
mod optimize;
mod resources;
mod streams;
mod strip;
pub mod types;

pub use optimize::{optimize, plan};
pub use types::*;
