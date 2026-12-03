//! The run: a plain rewrite, the steps on a copy opened from it, and the best of the saves.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Document, Object, ReadError, SaveOptions};

use crate::budget::Budget;
use crate::codec::ImageCodec;
use crate::graph::references;
use crate::gray::Gray;
use crate::images::Images;
use crate::types::{Note, OptimizeResult, Options, SpaceAudit, Step};
use crate::{audit, duplicates, fonts, resources, streams, strip};

/// The space audit of the file and the steps `options` would run.
pub fn plan(doc: &mut Document, options: &Options) -> (SpaceAudit, Vec<Step>) {
    let mut steps = vec![Step::RemoveUnreferenced];
    let mut add = |on: bool, step: Step| {
        if on {
            steps.push(step);
        }
    };
    add(options.strip_thumbnails, Step::StripThumbnails);
    add(options.strip_piece_info, Step::StripPieceInfo);
    add(options.strip_private_data, Step::StripPrivateData);
    add(options.prune_resources, Step::PruneResources);
    add(options.remove_duplicates, Step::RemoveDuplicates);
    add(options.subset_fonts, Step::SubsetFonts);
    add(options.grayscale, Step::Grayscale);
    add(options.bilevel_tolerance >= 0, Step::BilevelImages);
    add(options.image_dpi > 0, Step::DownsampleImages);
    add(options.recompress_streams, Step::RecompressStreams);
    add(options.convert_old_filters, Step::ConvertOldFilters);
    add(options.object_streams, Step::ObjectStreams);
    (audit::run(doc), steps)
}

pub fn optimize(
    doc: &mut Document,
    options: &Options,
    codec: Option<&dyn ImageCodec>,
) -> Result<OptimizeResult, ReadError> {
    let space = audit::run(doc);
    let budget = Budget::new(doc.length());
    let unreferenced = unreferenced_count(doc);
    let plain = doc.save_rewrite(&SaveOptions::default())?;
    let mut working = Document::open(plain.bytes.clone(), Box::new(StandardFilters))?;
    let doc_length = doc.length() as u64;
    let pdfa_part_1 = doc.pdfa_part() == Some(1);
    let mut results = vec![(Step::RemoveUnreferenced, unreferenced)];
    let mut notes = Vec::new();

    if options.strip_thumbnails {
        results.push((Step::StripThumbnails, strip::thumbnails(&mut working)));
    }
    if options.strip_piece_info {
        results.push((Step::StripPieceInfo, strip::piece_info(&mut working)));
    }
    if options.strip_private_data {
        results.push((Step::StripPrivateData, strip::private_data(&mut working)));
    }
    if options.prune_resources {
        results.push((Step::PruneResources, resources::run(&mut working, &budget)));
    }
    let merged = if options.remove_duplicates {
        duplicates::run(&mut working)
    } else {
        0
    };
    if options.subset_fonts {
        let (trimmed, partial) = fonts::run(&mut working, &budget);
        results.push((Step::SubsetFonts, trimmed));
        if partial {
            notes.push(Note::LeftPartialFonts);
        }
    }
    if options.grayscale {
        let mut gray = Gray::new(&budget, codec, options.jpeg_quality);
        gray.run(&mut working);
        results.push((Step::Grayscale, gray.streams + gray.images));
        if gray.left > 0 {
            notes.push(Note::LeftColor);
        }
        if gray.needs_codec {
            notes.push(Note::NeedsCodec);
        }
    }
    if options.bilevel_tolerance >= 0 || options.image_dpi > 0 {
        let mut images = Images::new(options, codec, &budget);
        images.run(&mut working);
        if options.bilevel_tolerance >= 0 {
            results.push((Step::BilevelImages, images.bilevel));
        }
        if options.image_dpi > 0 {
            results.push((Step::DownsampleImages, images.downsampled));
        }
        if images.partial {
            notes.push(Note::LeftPartialImages);
        }
        if images.needs_codec && !notes.contains(&Note::NeedsCodec) {
            notes.push(Note::NeedsCodec);
        }
    }
    let (recompressed, converted) = streams::run(
        &mut working,
        options.recompress_streams,
        options.convert_old_filters,
        &budget,
    );
    if options.recompress_streams {
        results.push((Step::RecompressStreams, recompressed));
    }
    if options.convert_old_filters {
        results.push((Step::ConvertOldFilters, converted));
    }
    if options.remove_duplicates {
        let again = duplicates::run(&mut working);
        results.push((Step::RemoveDuplicates, merged + again));
    }

    let mut best = save(&mut working, options, false)?;
    if options.object_streams && !pdfa_part_1 {
        let packed = save(&mut working, options, true)?;
        let packed_wins = packed.len() < best.len();
        if packed_wins {
            best = packed;
        }
        results.push((Step::ObjectStreams, usize::from(packed_wins)));
    }
    // A plain rewrite is the floor, unless the file was asked to change its look or to be encrypted or given an id.
    if best.len() > plain.bytes.len()
        && !options.grayscale
        && options.security.is_none()
        && options.document_id.is_none()
    {
        best = plain.bytes;
    }
    Ok(OptimizeResult {
        size_before: doc_length,
        size_after: best.len() as u64,
        bytes: best,
        audit: space,
        steps: results,
        notes,
        dropped: plain.dropped,
    })
}

fn save(
    working: &mut Document,
    options: &Options,
    object_streams: bool,
) -> Result<Vec<u8>, ReadError> {
    Ok(working
        .save_rewrite(&SaveOptions {
            use_object_streams: object_streams,
            document_id: options.document_id.clone(),
            security: options.security.clone(),
        })?
        .bytes)
}

fn unreferenced_count(doc: &mut Document) -> usize {
    let mut reached: HashSet<u32> = HashSet::new();
    let mut queue: VecDeque<Arc<Object>> = VecDeque::new();
    queue.push_back(Arc::new(Object::Dict(doc.trailer().clone())));
    while let Some(item) = queue.pop_front() {
        for r in references(&item) {
            if reached.insert(r.number)
                && let Some(next) = doc.get(r.number)
            {
                queue.push_back(next);
            }
        }
    }
    doc.object_numbers()
        .into_iter()
        .filter(|n| !reached.contains(n) && doc.get(*n).is_some())
        .count()
}
