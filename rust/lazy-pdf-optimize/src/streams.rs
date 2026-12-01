//! Flate at the smallest level for every stream, and the older text and run-length filters turned into Flate.

use lazy_pdf_filters::encode;
use lazy_pdf_fonts::StandardFilters;
use lazy_pdf_syntax::{Dict, Document, Filters, Name, Object, Parm, Stream};

use crate::budget::Budget;
use crate::edit::{name, parm_to_object};
use crate::graph::objects;

const FLATE: [&[u8]; 2] = [b"FlateDecode", b"Fl"];
const OLD: [&[u8]; 8] = [
    b"LZWDecode",
    b"LZW",
    b"ASCII85Decode",
    b"A85",
    b"ASCIIHexDecode",
    b"AHx",
    b"RunLengthDecode",
    b"RL",
];
const PREDICTOR_KEYS: [&str; 4] = ["Predictor", "Colors", "BitsPerComponent", "Columns"];

/// The level the reference asks for: the smallest output.
pub const LEVEL: i32 = 9;

/// Returns (streams recompressed, streams converted from the old filters).
pub fn run(doc: &mut Document, recompress: bool, convert: bool, budget: &Budget) -> (usize, usize) {
    let mut recompressed = 0;
    let mut converted = 0;
    for (number, value) in objects(doc) {
        let Object::Stream(stream) = &*value else {
            continue;
        };
        let Some(filters) = filters_of(doc, stream) else {
            continue;
        };
        if filters.is_empty() {
            continue;
        }
        let old = filters.iter().any(|f| OLD.contains(&f.as_slice()));
        if if old { !convert } else { !recompress } {
            continue;
        }
        if matches!(
            name(doc, &stream.dict, "Type").as_deref(),
            Some("Metadata" | "XRef" | "ObjStm")
        ) {
            continue;
        }
        if encode_stream(doc, number, stream, budget) {
            if old {
                converted += 1;
            } else {
                recompressed += 1;
            }
        }
    }
    (recompressed, converted)
}

// None for a chain with an image codec or anything else that is not left to us.
fn filters_of(doc: &mut Document, stream: &Stream) -> Option<Vec<Vec<u8>>> {
    let chain = doc.filter_chain(stream).ok()?;
    let names: Vec<Vec<u8>> = chain.into_iter().map(|s| s.filter).collect();
    names
        .iter()
        .all(|n| FLATE.contains(&n.as_slice()) || OLD.contains(&n.as_slice()))
        .then_some(names)
}

fn encode_stream(doc: &mut Document, number: u32, stream: &Stream, budget: &Budget) -> bool {
    let Ok(chain) = doc.filter_chain(stream) else {
        return false;
    };
    // A predictor belongs to the last stage; the new stream keeps it and only the stage under it changes.
    let mut predictor: Option<Dict> = None;
    let mut stages = Vec::new();
    for (i, stage) in chain.iter().enumerate() {
        let mut plain = Vec::new();
        let has_predictor = stage
            .parms
            .iter()
            .any(|(k, v)| k == b"Predictor" && matches!(v, Parm::Int(n) if *n > 1));
        if has_predictor && i != chain.len() - 1 {
            return false;
        }
        let mut keep = Dict::new();
        for (key, value) in &stage.parms {
            let is_predictor_key = PREDICTOR_KEYS
                .iter()
                .any(|p| p.as_bytes() == key.as_slice());
            if has_predictor && is_predictor_key {
                keep.add(Name(key.clone()), parm_to_object(value));
            } else {
                plain.push((key.clone(), value.clone()));
            }
        }
        if has_predictor {
            predictor = Some(keep);
        }
        stages.push((stage.filter.clone(), plain));
    }
    let raw = doc.raw_data(stream);
    let mut data = raw.clone();
    for (filter, parms) in &stages {
        match StandardFilters.decode(filter, parms, &data, budget.limit(), true) {
            Ok(next) => {
                budget.spend(next.len());
                data = next;
            }
            Err(_) => return false,
        }
    }
    let packed = encode::flate(&data, LEVEL);
    let only_flate = stages.len() == 1 && FLATE.contains(&stages[0].0.as_slice());
    // The same filter again only has to be smaller; a different one is worth the change when it is not larger.
    if if only_flate {
        packed.len() >= raw.len()
    } else {
        packed.len() > raw.len()
    } {
        return false;
    }
    let mut dict = Dict::new();
    for (key, value) in stream.dict.live_entries() {
        if !key.is("Filter") && !key.is("DecodeParms") {
            dict.add(key.clone(), value.clone());
        }
    }
    dict.insert("Filter", Object::name("FlateDecode"));
    if let Some(p) = predictor {
        dict.insert("DecodeParms", Object::Dict(p));
    }
    crate::edit::set_stream(doc, number, dict, packed);
    true
}
