//! "Make smaller": a full rewrite of a PDF with the steps the options choose.
//!
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

pub mod audit;
mod budget;
mod codec;
mod duplicates;
mod edit;
mod fonts;
pub mod graph;
mod images;
mod imaging;
mod locate;
mod optimize;
mod resources;
mod streams;
mod strip;
mod truetrim;
pub mod types;
mod walk;

pub use codec::{ImageCodec, JpegCodec, Rgba};
pub use optimize::{optimize, plan};
pub use types::*;
