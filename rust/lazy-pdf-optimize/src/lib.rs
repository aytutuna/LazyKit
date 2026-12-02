//! "Make smaller": a full rewrite of a PDF with the steps the options choose ([`optimize`]), the three presets of the
//! reference ([`Options::preset`]) and the space audit ([`audit::run`]). The steps run on a copy opened from a plain
//! rewrite, and the result is never larger than that rewrite unless the file was asked to be encrypted or given an id.
//! The floor is that plain rewrite, not the input: the result can be larger than the file that was given (a file packed
//! tighter than a rewrite packs it), so a caller compares `size_after` with `size_before` and keeps the input when it
//! is not smaller. A rewrite drops signatures, so a caller also asks whether the file is signed and warns first.
//!
//! Differences from the reference engine (LazyPDF.Core, Optimize):
//! - Flate is miniz_oxide at level 9, so deflated bytes differ from .NET's and a stream whose best size is within a few
//!   bytes of what it had may count differently; every other count and every decoded picture, form and font program
//!   matches on the corpus (testdata/pdf/optimize).
//! - JPEG goes through [`ImageCodec`]; [`JpegCodec`] (jpeg-decoder and jpeg-encoder) reads gray and RGB baseline and
//!   progressive files and writes baseline RGB. CMYK and JPEG 2000 pictures are left as they are, as the reference does
//!   when its codec cannot read them. A re-encoded picture differs from the reference's encoder bit for bit; the size
//!   and the colour space are what is compared.
//! - A resource table shared by several resource dictionaries (a /Font entry that is an object) keeps what any of them
//!   uses; the reference decides per dictionary and may drop a name another dictionary still uses.
//! - The run reads at most 256 MB plus 64 times the file's size of decoded streams in all; a step that cannot read a
//!   stream leaves it, as it does for one that does not decode. The reference has no such limit.
//! - A file opened with a password that leaves its permissions binding is refused (`PermissionDenied`): the plain rewrite
//!   would lift them. The new file is written open unless `Options::security` gives a handler.
//! - Not ported: the Grayscale step (no preset uses it), linearization, and the sanitizer ("Clean for sharing").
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
