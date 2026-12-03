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
//! - Grayscale (`Options::grayscale`, no preset uses it) is the reference's step: colour operators and pictures turn gray,
//!   shadings, spot colours, Lab and patterns stay and are counted (`Note::LeftColor`). JPEG goes through the codec
//!   as for downsampling; with none, or one that cannot read the picture, the picture stays in colour. A content stream of
//!   more than 2 million operations is left as it is, and so is all content when the passes over it would read more than the
//!   run may (the pictures are still converted); the reference has neither limit. Linearization is
//!   `lazy_pdf_syntax::Document::save_linearized`, not part of this crate.
//!
//! [`sanitize`] is "Clean for sharing": [`sanitize::scan`] counts what the file holds and [`sanitize::sanitize`] writes a
//! copy without it (signatures and their data, hidden layers, JavaScript and the actions that launch or leave, attached
//! files, comments, form values, document information and XMP, application data, thumbnails, web capture data, file
//! paths, earlier versions; invisible text on request). Differences from the reference:
//! - A field with no default appearance gets none when the form is reset, and the appearance it had is removed, so that it
//!   does not go on showing its value; the reference draws an empty one and adds a font to /DR.
//! - Hidden layers are cut by parsing every stream that holds content (pages, forms, patterns, glyph procedures,
//!   appearances in every state) against its own resources, not by what an interpreter reached; a stream that cannot be
//!   read stops the clean up with an error and nothing is removed, and a scan still counts the layers. An annotation
//!   whose appearance is on a hidden layer is removed, as one with a hidden /OC is; an appearance on a hidden layer that it
//!   does not show now (the pressed look of a button) is only taken out of its /AP. A stream with no resources of its own
//!   is judged by the resource dictionaries of the pages, forms and fonts that use it, and a name that means a hidden
//!   layer in some of them and not in others stops the clean up. Page contents are read strictly: a part that cannot be
//!   read is an error, where `Page::contents` leaves it out. A soft mask group, a widget's icon and a glyph of a font a
//!   graphics state names are judged by the resources that set them; a stream nobody is known to use stops the clean up
//!   when one of its names means a hidden layer anywhere, and is never taken for visible. A scan only counts: it does not
//!   take invisible text out, so a form it cannot read does not stop it. Past 128 direct actions in a row the rest of a chain is dropped.
//! - Counting hidden text needs an interpreter and is charged to the same budget as the optimizer's, fonts once and
//!   pages as they are read; past it, hidden text is not counted. Invisible text and layers do not depend on it.
//! - What stays: text in render mode 3 goes only when asked and not from a text object that also shows visible text;
//!   second-class private keys, named destinations, /Lang, structure /T, the /Contents of a link, a push button's caption
//!   and the path of a web address always stay.
//! - Off unless asked, and kept identical to the reference: `hidden_text` replaces a show that is certainly hidden with a
//!   kerning number that moves the text by as much, so what follows keeps its place. Certain means every glyph is fully
//!   transparent, too small, or off the page or clip; or covered by a later picture that is fully opaque, upright, unmasked,
//!   in the normal blend, on no layer and clipped by nothing but rectangles; or white in a plain colour space with nothing
//!   inked under it on a page without annotations. Render modes 3 to 7, vertical text, a page that hit a cap or was cut
//!   short, and a form unless every drawing of it (annotation appearances included) was walked stay, as does a show in a
//!   form hidden in one drawing and not in another; what is not certain is only reported. `outline_titles` empties each
//!   bookmark title and keeps the tree. `alt_text` takes /Alt and /ActualText out of every dictionary and out of inline BDC
//!   and DP property lists. `form_hints` takes /TU out of every field and cuts a choice field's /Opt to the entries its
//!   value held before the form data is reset (all of /Opt when none was held), with /I and /TI, and drops the /AP of the
//!   field and its kids so the removed entries are not drawn. `page_labels` drops /PageLabels. `layer_names` calls the
//!   layers "Layer 1", "Layer 2" in the order of /OCGs, removes their /Usage user and creator names, and removes the
//!   configurations' /Name, /Creator and the labels in /Order.
//!
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

pub mod audit;
mod budget;
mod codec;
mod duplicates;
mod edit;
mod fonts;
pub mod graph;
mod gray;
mod images;
mod imaging;
mod locate;
mod optimize;
mod resources;
pub mod sanitize;
mod streams;
mod strip;
mod truetrim;
pub mod types;
mod walk;

pub use codec::{ImageCodec, JpegCodec, Rgba};
pub use optimize::{optimize, plan};
pub use types::*;
