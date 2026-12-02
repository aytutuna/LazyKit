//! "Clean for sharing". [`scan`] lists what the file holds; [`sanitize`] writes a new file without the chosen kinds. The
//! file is always rewritten, so earlier versions and unreferenced objects go with it, and the document is not changed.
//! Signatures do not survive, and neither do their values, appearances, /DSS and /Perms. The output keeps the encryption
//! of the input unless `keep_encryption` is off or a handler is given.

mod actions;
mod data;
mod details;
mod layers;
mod pages;
mod sig;
mod text;

use std::collections::BTreeMap;
use std::sync::Arc;

use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Object, ReadError, SaveOptions, Security, Stream};

use crate::budget::Budget;
use crate::edit::set_stream;
use crate::locate::{Loc, Node};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Item {
    JavaScript,
    LaunchActions,
    EmbeddedFiles,
    HiddenLayers,
    HiddenText,
    InvisibleText,
    Comments,
    FormData,
    Metadata,
    PieceInfo,
    Thumbnails,
    PreviousVersions,
    SearchIndexes,
    ExternalLinks,
    FilePaths,
    Signatures,
    OutlineTitles,
    AltText,
    FormHints,
    PageLabels,
    LayerNames,
}

impl Item {
    pub fn name(self) -> &'static str {
        match self {
            Item::JavaScript => "JavaScript",
            Item::LaunchActions => "LaunchActions",
            Item::EmbeddedFiles => "EmbeddedFiles",
            Item::HiddenLayers => "HiddenLayers",
            Item::HiddenText => "HiddenText",
            Item::InvisibleText => "InvisibleText",
            Item::Comments => "Comments",
            Item::FormData => "FormData",
            Item::Metadata => "Metadata",
            Item::PieceInfo => "PieceInfo",
            Item::Thumbnails => "Thumbnails",
            Item::PreviousVersions => "PreviousVersions",
            Item::SearchIndexes => "SearchIndexes",
            Item::ExternalLinks => "ExternalLinks",
            Item::FilePaths => "FilePaths",
            Item::Signatures => "Signatures",
            Item::OutlineTitles => "OutlineTitles",
            Item::AltText => "AltText",
            Item::FormHints => "FormHints",
            Item::PageLabels => "PageLabels",
            Item::LayerNames => "LayerNames",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding {
    pub item: Item,
    pub count: usize,
}

/// What the sanitizer removes. Text in render mode 3 may be an OCR layer, so it goes only when asked, and so do the kinds
/// that change what the file says or shows: hidden text, bookmark titles, alternative text, tooltips and choice lists, page
/// labels and layer names.
#[derive(Clone)]
pub struct Options {
    pub java_script: bool,
    pub launch_actions: bool,
    pub embedded_files: bool,
    pub hidden_layers: bool,
    pub invisible_text: bool,
    pub comments: bool,
    pub form_data: bool,
    pub metadata: bool,
    pub piece_info: bool,
    pub thumbnails: bool,
    pub search_indexes: bool,
    pub external_links: bool,
    pub file_paths: bool,
    pub hidden_text: bool,
    pub outline_titles: bool,
    pub alt_text: bool,
    pub form_hints: bool,
    pub page_labels: bool,
    pub layer_names: bool,
    /// Write the output with the input's encryption; ignored when `security` is given.
    pub keep_encryption: bool,
    pub security: Option<Arc<dyn Security>>,
    pub document_id: Option<Vec<u8>>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            java_script: true,
            launch_actions: true,
            embedded_files: true,
            hidden_layers: true,
            invisible_text: false,
            comments: true,
            form_data: true,
            metadata: true,
            piece_info: true,
            thumbnails: true,
            search_indexes: true,
            external_links: true,
            file_paths: true,
            hidden_text: false,
            outline_titles: false,
            alt_text: false,
            form_hints: false,
            page_labels: false,
            layer_names: false,
            keep_encryption: true,
            security: None,
            document_id: None,
        }
    }
}

/// `removed` are the findings taken out, `kept` what was found and left (an item switched off).
#[derive(Debug, Clone)]
pub struct Result {
    pub bytes: Vec<u8>,
    pub removed: Vec<Finding>,
    pub kept: Vec<Finding>,
    pub size_before: u64,
    pub size_after: u64,
}

fn is_removed(item: Item, o: &Options) -> bool {
    match item {
        Item::JavaScript => o.java_script,
        Item::LaunchActions => o.launch_actions,
        Item::EmbeddedFiles => o.embedded_files,
        Item::HiddenLayers => o.hidden_layers,
        Item::InvisibleText => o.invisible_text,
        Item::Comments => o.comments,
        Item::FormData => o.form_data,
        Item::Metadata => o.metadata,
        Item::PieceInfo => o.piece_info,
        Item::Thumbnails => o.thumbnails,
        Item::SearchIndexes => o.search_indexes,
        Item::ExternalLinks => o.external_links,
        Item::FilePaths => o.file_paths,
        Item::PreviousVersions | Item::Signatures => true,
        Item::HiddenText => o.hidden_text,
        Item::OutlineTitles => o.outline_titles,
        Item::AltText => o.alt_text,
        Item::FormHints => o.form_hints,
        Item::PageLabels => o.page_labels,
        Item::LayerNames => o.layer_names,
    }
}

fn findings(counts: &BTreeMap<Item, usize>) -> Vec<Finding> {
    counts
        .iter()
        .filter(|(_, c)| **c > 0)
        .map(|(item, count)| Finding {
            item: *item,
            count: *count,
        })
        .collect()
}

/// Makes `stream`'s data `data`, deflated when that is smaller.
pub(crate) fn set_data(doc: &mut Document, number: u32, stream: &Stream, data: &[u8]) {
    let (dict, stored) = packed(&stream.dict, data);
    set_stream(doc, number, dict, stored);
}

fn packed(old: &lazy_pdf_syntax::Dict, data: &[u8]) -> (lazy_pdf_syntax::Dict, Vec<u8>) {
    let deflated = lazy_pdf_filters::encode::flate(data, crate::streams::LEVEL);
    let mut dict = lazy_pdf_syntax::Dict::new();
    for (k, v) in old.live_entries() {
        if !k.is("Filter") && !k.is("DecodeParms") {
            dict.add(k.clone(), v.clone());
        }
    }
    if deflated.len() < data.len() {
        dict.insert("Filter", Object::name("FlateDecode"));
        (dict, deflated)
    } else {
        (dict, data.to_vec())
    }
}

/// The page's content streams, decoded and joined with a newline; unlike `Page::contents` a stream that cannot be read, or
/// that does not fit the budget, is an error and not left out.
pub(crate) fn page_data(
    doc: &mut Document,
    page: &lazy_pdf_syntax::Page,
    budget: &Budget,
) -> std::result::Result<Vec<u8>, ReadError> {
    let dict = page.dict(doc);
    let Some(value) = doc.lookup(&dict, "Contents").map(|v| v.into_shared()) else {
        return Ok(Vec::new());
    };
    let items: Vec<Object> = match &*value {
        Object::Array(list) => list.clone(),
        other => vec![other.clone()],
    };
    let mut data: Vec<u8> = Vec::new();
    let mut first = true;
    for item in &items {
        let Some(part) = doc.resolve(item).map(|v| v.into_shared()) else {
            continue;
        };
        let Object::Stream(stream) = &*part else {
            continue;
        };
        let Some(bytes) = budget.data(doc, stream) else {
            return Err(ReadError::new(
                lazy_pdf_syntax::Problem::Unsupported,
                "A content stream of a page could not be read, so nothing was removed.",
            ));
        };
        if !first {
            data.push(b'\n');
        }
        first = false;
        data.extend_from_slice(&bytes);
    }
    Ok(data)
}

/// Gives the page a new content stream of its own made of `data`.
pub(crate) fn replace_contents(doc: &mut Document, page: u32, data: &[u8]) {
    let (dict, stored) = packed(&lazy_pdf_syntax::Dict::new(), data);
    let Ok(r) = doc.add(Object::Stream(Stream::in_memory(dict, stored))) else {
        return;
    };
    Node {
        loc: Loc::object(page),
        dict: lazy_pdf_syntax::Dict::new(),
    }
    .edit(doc, |d| {
        d.insert("Contents", Object::Ref(r));
    });
}

struct Applied {
    found: BTreeMap<Item, usize>,
    stripped: usize,
    taken: BTreeMap<Item, usize>,
}

// Counts everything and removes what the options choose; returns the counts, the number of invisible shows taken out
// and, for the kinds of action, how many were taken (a rendition with a script goes under either option).
fn apply(
    original: &mut Document,
    working: &mut Document,
    o: &Options,
    strict: bool,
) -> std::result::Result<Applied, ReadError> {
    let budget = Budget::new(original.length());
    let mut found = BTreeMap::new();
    found.insert(Item::Signatures, sig::strip(working));
    // Counting hidden and invisible text needs every font the file holds read once; a file that asks for more than the
    // budget is not looked at, and its hidden text is not counted. Cutting is done on the streams and does not need it.
    let interpret = crate::walk::charge_font_streams(working, &budget);
    let (hidden, mut invisible) = if interpret {
        text::count(working, &budget)
    } else {
        (0, 0)
    };
    // A scan only counts: it does not take text out, so a form it cannot read does not stop it. The hidden shows go first:
    // they are found by their place in the streams as they were.
    let hidden_removed = if strict && o.hidden_text && hidden > 0 {
        text::strip_hidden(working, &budget)?
    } else {
        0
    };
    let stripped = if strict && o.invisible_text && (invisible > 0 || !interpret) {
        text::strip(working, &budget)?
    } else {
        0
    };
    invisible = invisible.max(stripped);
    found.insert(Item::HiddenText, hidden);
    found.insert(Item::InvisibleText, invisible);
    // A scan only counts: when the layers cannot be cut it still says how many there are.
    let layers_found = match layers::run(working, o.hidden_layers, &budget) {
        Ok(n) => n,
        Err(e) if strict => return Err(e),
        Err(_) => layers::run(working, false, &budget)?,
    };
    found.insert(Item::HiddenLayers, layers_found);
    let (acts, taken) = actions::run(working, o.java_script, o.launch_actions, o.external_links);
    found.insert(Item::JavaScript, acts.java_script);
    found.insert(Item::LaunchActions, acts.launch);
    found.insert(Item::ExternalLinks, acts.uri);
    found.insert(
        Item::EmbeddedFiles,
        data::embedded_files(working, o.embedded_files),
    );
    found.insert(Item::Comments, data::comments(working, o.comments));
    // The choices a field holds are judged by what it holds now, so they go before form data is reset.
    let (hints_found, hints_gone) = details::form_hints(working, o.form_hints, o.form_data);
    found.insert(Item::FormHints, hints_found);
    found.insert(Item::FormData, data::form_data(working, o.form_data));
    found.insert(Item::Metadata, data::metadata(working, o.metadata));
    found.insert(Item::PieceInfo, data::piece_info(working, o.piece_info));
    found.insert(Item::Thumbnails, data::thumbnails(working, o.thumbnails));
    found.insert(
        Item::SearchIndexes,
        data::search_indexes(working, o.search_indexes),
    );
    found.insert(Item::FilePaths, data::file_paths(working, o.file_paths));
    found.insert(
        Item::OutlineTitles,
        details::outline_titles(working, o.outline_titles),
    );
    // A scan only counts: a stream it cannot read does not stop it.
    let alt = match details::alt_text(working, o.alt_text, &budget) {
        Ok(n) => n,
        Err(e) if strict => return Err(e),
        Err(_) => 0,
    };
    found.insert(Item::AltText, alt);
    found.insert(
        Item::PageLabels,
        details::page_labels(working, o.page_labels),
    );
    found.insert(
        Item::LayerNames,
        details::layer_names(working, o.layer_names),
    );
    let versions = original.section_offsets().len();
    found.insert(
        Item::PreviousVersions,
        versions.saturating_sub(if original.was_linearized() { 2 } else { 1 }),
    );
    let mut gone = BTreeMap::from([
        (Item::JavaScript, taken.java_script),
        (Item::LaunchActions, taken.launch),
        (Item::ExternalLinks, taken.uri),
    ]);
    if o.hidden_text {
        gone.insert(Item::HiddenText, hidden_removed);
    }
    if o.form_hints {
        gone.insert(Item::FormHints, hints_gone);
    }
    Ok(Applied {
        found,
        stripped,
        taken: gone,
    })
}

fn working_copy(doc: &mut Document) -> std::result::Result<Document, ReadError> {
    let plain = doc.save_rewrite(&SaveOptions::default())?;
    Document::open(plain.bytes, Box::new(StandardFilters))
}

/// What the file holds, each with a count, in the order of [`Item`].
pub fn scan(doc: &mut Document) -> std::result::Result<Vec<Finding>, ReadError> {
    let mut working = working_copy(doc)?;
    let everything = Options {
        invisible_text: true,
        hidden_text: true,
        outline_titles: true,
        alt_text: true,
        form_hints: true,
        page_labels: true,
        layer_names: true,
        ..Options::default()
    };
    let applied = apply(doc, &mut working, &everything, false)?;
    Ok(findings(&applied.found))
}

pub fn sanitize(doc: &mut Document, options: &Options) -> std::result::Result<Result, ReadError> {
    let mut working = working_copy(doc)?;
    let applied = apply(doc, &mut working, options, true)?;
    let mut removed = BTreeMap::new();
    let mut kept = BTreeMap::new();
    for (item, count) in &applied.found {
        let gone = match applied.taken.get(item) {
            Some(exact) => *exact,
            None if !is_removed(*item, options) => 0,
            None if *item == Item::InvisibleText => applied.stripped,
            None => *count,
        };
        removed.insert(*item, gone);
        kept.insert(*item, count.saturating_sub(gone));
    }
    let security = options.security.clone().or_else(|| {
        if options.keep_encryption {
            doc.security().cloned()
        } else {
            None
        }
    });
    let bytes = working
        .save_rewrite(&SaveOptions {
            use_object_streams: false,
            document_id: options.document_id.clone(),
            security,
        })?
        .bytes;
    Ok(Result {
        size_before: doc.length() as u64,
        size_after: bytes.len() as u64,
        bytes,
        removed: findings(&removed),
        kept: findings(&kept),
    })
}
