//! Stream data. The length is taken from /Length when "endstream" follows it; otherwise from the keyword itself, as
//! viewers do.

use std::sync::Arc;

use crate::document::Document;
use crate::error::{Problem, ReadError};
use crate::filters::{DecodeError, Parm};
use crate::lexer::is_white_space;
use crate::object::{Dict, Object, Stream};

/// Whitespace tolerated between a stream's declared end and "endstream".
const ENDSTREAM_SLACK: usize = 16;

/// The most a filter chain may expand to unless the caller says otherwise.
pub const DEFAULT_MAX_SIZE: usize = 256 << 20;

/// Stages of one filter chain; real files have one to three.
const MAX_FILTER_STAGES: usize = 16;

/// What all the stages of a chain may produce between them, as a multiple of the size limit.
const CHAIN_OUTPUT_FACTOR: usize = 4;

type Globals = Arc<Vec<u8>>;

/// The most a JBIG2 globals stream may expand to; they hold symbols, not pictures.
const MAX_GLOBALS: usize = 32 << 20;
const MAX_CACHED_GLOBALS: usize = 64 << 20;

/// One stage of a stream's filter chain with its parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Stage {
    pub filter: Vec<u8>,
    pub parms: Vec<(Vec<u8>, Parm)>,
}

/// A stream decoded as far as its image codec. `codec` is the stage left undone (DCT or JPX), with the parameters
/// it needs; without one the data is fully decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub data: Vec<u8>,
    pub codec: Option<Stage>,
}

fn is_codec(filter: &[u8]) -> bool {
    matches!(filter, b"DCTDecode" | b"DCT" | b"JPXDecode")
}

impl Document {
    /// The data of `stream` as stored: filters still applied. The data of a stream whose `data` was set is that
    /// data itself.
    pub fn raw_data(&mut self, stream: &Stream) -> Vec<u8> {
        if let Some(memory) = &stream.data {
            return memory.clone();
        }
        let Some((start, length)) = self.raw_span(stream) else {
            return Vec::new();
        };
        let Some(security) = self.security.clone().filter(|_| stream.number != 0) else {
            return self.data[start..start + length].to_vec();
        };
        let view = self.crypt_view(&stream.dict);
        security.decrypt_stream(
            stream.number,
            stream.generation,
            &self.data[start..start + length],
            &view,
        )
    }

    /// The parts of a stream dictionary the security handler reads, with references followed.
    pub(crate) fn crypt_view(&mut self, dict: &Dict) -> Dict {
        let mut view = Dict::new();
        for key in ["Type", "Filter", "DecodeParms", "DP"] {
            if let Some(value) = dict.get(key) {
                let flat = self.flatten(Some(value), 3, false).unwrap_or(Object::Null);
                view.add(crate::object::Name::new(key), flat);
            }
        }
        view
    }

    /// How many bytes `stream` stores, filters applied.
    pub(crate) fn raw_length(&mut self, stream: &Stream) -> usize {
        match &stream.data {
            Some(memory) => memory.len(),
            None => self.raw_span(stream).map_or(0, |(_, length)| length),
        }
    }

    fn raw_span(&mut self, stream: &Stream) -> Option<(usize, usize)> {
        let start = stream.data_offset.filter(|s| *s <= self.data.len())?;
        Some((start, self.stream_length(stream, start)))
    }

    /// The data of `stream` decoded, with /Length, /Filter and /DecodeParms resolved first. A filter that is not
    /// supported or data that does not decode is a [`ReadError`].
    pub fn stream_data(&mut self, stream: &Stream) -> Result<Vec<u8>, ReadError> {
        self.stream_data_limited(stream, DEFAULT_MAX_SIZE, false)
    }

    /// As [`Document::stream_data`], with output that may not pass `max_size` bytes. With `strict` a Flate stream that
    /// breaks off or does not decode cleanly is damage, not a short result.
    pub fn stream_data_limited(
        &mut self,
        stream: &Stream,
        max_size: usize,
        strict: bool,
    ) -> Result<Vec<u8>, ReadError> {
        let decoded = self.decode_stages(stream, max_size, strict, false)?;
        Ok(decoded.data)
    }

    /// The stream's filters and their parameters as the file gives them, with a /JBIG2Globals stream decoded and
    /// the image's size added to the JBIG2 stage.
    pub fn filter_chain(&mut self, stream: &Stream) -> Result<Vec<Stage>, ReadError> {
        self.decode_spec(stream, true, DEFAULT_MAX_SIZE)
    }

    /// The data of `stream` with its filters undone up to an image codec, which is left coded and returned with
    /// its parameters. Output may not pass `max_size` bytes.
    pub fn stream_data_to_codec(
        &mut self,
        stream: &Stream,
        max_size: usize,
    ) -> Result<Decoded, ReadError> {
        self.decode_stages(stream, max_size, false, true)
    }

    fn decode_stages(
        &mut self,
        stream: &Stream,
        max_size: usize,
        strict: bool,
        stop_at_codec: bool,
    ) -> Result<Decoded, ReadError> {
        let stages = self.decode_spec(stream, true, max_size)?;
        // With no filter to hold it to the limit, a span that is too long is refused before it is copied.
        if stream.data.is_none()
            && stages
                .iter()
                .take_while(|s| !(stop_at_codec && is_codec(&s.filter)))
                .all(|s| s.filter == b"Crypt")
            && let Some((_, length)) = self.raw_span(stream)
            && length > max_size
        {
            return Err(ReadError::too_large("The stream is longer than the limit."));
        }
        let mut data = self.raw_data(stream);
        let mut output = 0usize;
        for stage in stages {
            if stop_at_codec && is_codec(&stage.filter) {
                if data.len() > max_size {
                    return Err(ReadError::too_large("The stream is longer than the limit."));
                }
                let mut codec = stage;
                if codec.filter == b"DCT" {
                    codec.filter = b"DCTDecode".to_vec();
                }
                return Ok(Decoded {
                    data,
                    codec: Some(codec),
                });
            }
            if stage.filter == b"Crypt" {
                // With a handler the data is decrypted as it is read; /Identity leaves the data alone (ISO 32000-1
                // 7.4.10), and a name nobody can resolve is refused.
                if self.security.is_some() {
                    continue;
                }
                let named = stage.parms.iter().rev().find(|(k, _)| k == b"Name");
                if let Some((_, Parm::Name(name))) = named
                    && name != b"Identity"
                {
                    return Err(ReadError::new(
                        Problem::Unsupported,
                        "A named crypt filter reached the filter layer.",
                    ));
                }
                continue;
            }
            data = self
                .filters
                .decode(&stage.filter, &stage.parms, &data, max_size, strict)
                .map_err(|e| match e {
                    DecodeError::Damaged(detail) => ReadError::damaged(detail).with_work(output),
                    DecodeError::TooLarge(detail) => {
                        ReadError::too_large(detail).with_work(output.max(max_size))
                    }
                    DecodeError::Unsupported(detail) => {
                        ReadError::new(Problem::Unsupported, detail).with_work(output)
                    }
                })?;
            output = output.saturating_add(data.len());
            if output > max_size.saturating_mul(CHAIN_OUTPUT_FACTOR) {
                return Err(
                    ReadError::too_large("The filters produce too much data.").with_work(output)
                );
            }
        }
        // A stream with no filter, or only /Identity, is not held to the limit by any filter.
        if data.len() > max_size {
            return Err(ReadError::too_large("The stream is longer than the limit."));
        }
        Ok(Decoded { data, codec: None })
    }

    /// The stream's filters and their parameters, resolved. With `decoding` a /JBIG2Globals stream comes with its
    /// decoded data, which is what the filter reads, and the image's size is added to that stage's parameters.
    fn decode_spec(
        &mut self,
        stream: &Stream,
        decoding: bool,
        max_size: usize,
    ) -> Result<Vec<Stage>, ReadError> {
        let filter = self.flatten(stream.dict.get("Filter"), 2, true);
        let parameters = self.flatten(stream.dict.get("DecodeParms"), 3, true);
        let names: Vec<Vec<u8>> = match &filter {
            None | Some(Object::Null) => Vec::new(),
            Some(Object::Name(name)) => vec![name.0.clone()],
            Some(Object::Array(items)) => items
                .iter()
                .map(|i| i.as_name().map(|n| n.0.clone()).unwrap_or_default())
                .collect(),
            Some(_) => return Err(ReadError::damaged("A stream's /Filter is not a name.")),
        };
        if names.len() > MAX_FILTER_STAGES {
            return Err(ReadError::damaged("A stream has too many filters."));
        }
        let mut each: Vec<Object> = match parameters {
            Some(Object::Array(items)) => items,
            Some(single @ Object::Dict(_)) => vec![single],
            _ => Vec::new(),
        };
        let mut globals: Option<(usize, Arc<Vec<u8>>)> = None;
        if decoding && let Some(at) = names.iter().position(|n| n == b"JBIG2Decode") {
            while each.len() <= at {
                each.push(Object::Null);
            }
            let (stage, shared) = self.jbig2_stage(&each[at], &stream.dict, max_size)?;
            each[at] = stage;
            globals = shared.map(|data| (at, data));
        }
        Ok(names
            .into_iter()
            .enumerate()
            .map(|(i, filter)| {
                let mut parms = match each.get(i) {
                    Some(Object::Dict(d)) => parms_of(d),
                    _ => Vec::new(),
                };
                if let Some((at, data)) = &globals
                    && *at == i
                {
                    parms.push((b"JBIG2Globals".to_vec(), Parm::Bytes(data.clone())));
                }
                Stage { filter, parms }
            })
            .collect())
    }

    /// The JBIG2 stage of an image gets what it needs besides its own parameters: the decoded globals, and the size
    /// of the image, which the stage fits its page to.
    fn jbig2_stage(
        &mut self,
        stage: &Object,
        image: &Dict,
        max_size: usize,
    ) -> Result<(Object, Option<Globals>), ReadError> {
        let mut stage = match stage {
            Object::Dict(d) => d.clone(),
            _ => Dict::new(),
        };
        let mut shared = None;
        if let Some(Object::Stream(globals)) = stage.get("JBIG2Globals").cloned() {
            shared = Some(self.globals_data(&globals, max_size)?);
            stage.remove("JBIG2Globals");
        }
        let width = self.integer_of(image, "Width").unwrap_or(0);
        let height = self.integer_of(image, "Height").unwrap_or(0);
        if (1..=i32::MAX as i64).contains(&width) && (1..=i32::MAX as i64).contains(&height) {
            stage.insert("Width", Object::int(width));
            stage.insert("Height", Object::int(height));
        }
        Ok((Object::Dict(stage), shared))
    }

    /// The data of a globals stream. Its own filters are read without any globals of theirs (a JBIG2 stage on it is
    /// damage), so that streams that name each other cannot send this round in circles.
    fn globals_data(
        &mut self,
        globals: &Stream,
        max_size: usize,
    ) -> Result<Arc<Vec<u8>>, ReadError> {
        let limit = max_size.min(MAX_GLOBALS);
        let cached = (globals.number != 0)
            .then(|| self.globals.get(&globals.number))
            .flatten();
        if let Some(data) = cached.filter(|d| d.len() <= limit) {
            return Ok(data.clone());
        }
        // A refusal for being too large holds only for limits no bigger than the one it was made under.
        if let Some((under, refused)) = self.refused_globals.get(&globals.number)
            && globals.number != 0
            && (!refused.too_large || limit <= *under)
        {
            return Err(refused.clone());
        }
        let result = self.read_globals(globals, max_size, limit);
        if let Err(e) = &result
            && globals.number != 0
        {
            self.refused_globals
                .insert(globals.number, (limit, e.clone()));
        }
        result
    }

    fn read_globals(
        &mut self,
        globals: &Stream,
        max_size: usize,
        limit: usize,
    ) -> Result<Arc<Vec<u8>>, ReadError> {
        let stages = self.decode_spec(globals, false, max_size)?;
        if stages.iter().any(|s| s.filter == b"JBIG2Decode") {
            return Err(ReadError::damaged("A JBIG2 globals stream is JBIG2 coded."));
        }
        if stages.iter().all(|s| s.filter == b"Crypt") && self.raw_length(globals) > limit {
            return Err(ReadError::too_large("A JBIG2 globals stream is too large."));
        }
        let mut data = self.raw_data(globals);
        for stage in stages {
            data = self
                .filters
                .decode(&stage.filter, &stage.parms, &data, limit, false)
                .map_err(|e| match e {
                    DecodeError::Damaged(detail) => ReadError::damaged(detail),
                    DecodeError::TooLarge(detail) => ReadError::too_large(detail),
                    DecodeError::Unsupported(detail) => {
                        ReadError::new(Problem::Unsupported, detail)
                    }
                })?;
        }
        if data.len() > limit {
            return Err(ReadError::too_large("A JBIG2 globals stream is too large."));
        }
        let data = Arc::new(data);
        if globals.number != 0 {
            let held: usize = self.globals.values().map(|d| d.len()).sum();
            if held + data.len() > MAX_CACHED_GLOBALS {
                self.globals.clear();
            }
            self.globals.insert(globals.number, data.clone());
        }
        Ok(data)
    }

    fn stream_length(&mut self, stream: &Stream, start: usize) -> usize {
        // While the cross-reference data is being read an indirect /Length cannot be looked up.
        let declared = if self.loading_xref {
            match stream.dict.get("Length") {
                Some(Object::Number(n)) => n.integer(),
                _ => None,
            }
        } else {
            self.integer_of(&stream.dict, "Length")
        };
        if let Some(declared) = declared
            && declared >= 0
            && declared <= (self.data.len() - start) as i64
            && self.endstream_follows(start + declared as usize)
        {
            return declared as usize;
        }
        if self.length_repaired.insert(start) {
            self.add_repair(format!(
                "Stream {}: /Length is wrong or missing; its data was taken up to endstream.",
                stream.number
            ));
        }
        self.find_stream_end(start) - start
    }

    pub(crate) fn endstream_follows(&self, mut position: usize) -> bool {
        let end = (position + ENDSTREAM_SLACK).min(self.data.len());
        while position < end && is_white_space(self.data[position] as i32) {
            position += 1;
        }
        self.data[position..].starts_with(b"endstream")
    }

    pub(crate) fn find_stream_end(&self, start: usize) -> usize {
        let mut end = self.next_endstream(start);
        if end.is_none() {
            end = self.next_match(b"endobj", &self.last_endobj, &self.endobj_spans, start);
        }
        let mut end = end.unwrap_or(self.data.len());
        // The line break before the keyword is not data.
        if end > start && self.data[end - 1] == 10 {
            end -= 1;
        }
        if end > start && self.data[end - 1] == 13 {
            end -= 1;
        }
        end
    }

    /// The first "endstream" at or after `start`.
    fn next_endstream(&self, start: usize) -> Option<usize> {
        self.next_match(
            b"endstream",
            &self.last_endstream,
            &self.endstream_spans,
            start,
        )
    }

    /// The first `pattern` at or after `start`. A search that found one at `at` from `lo` also answers every start
    /// in between, and a start below `lo` only has to look as far as `lo`, so streams with a wrong /Length do not
    /// each scan on to the end of the file, whatever order they are asked in.
    fn next_match(
        &self,
        pattern: &[u8],
        last: &std::cell::Cell<i64>,
        spans: &std::cell::RefCell<std::collections::BTreeMap<usize, usize>>,
        start: usize,
    ) -> Option<usize> {
        let mut known = spans.borrow_mut();
        let mut limit = None;
        if let Some((&at, &lo)) = known.range(start..).next() {
            if lo <= start {
                return Some(at);
            }
            limit = Some(lo + pattern.len() - 1);
        }
        let found = match limit {
            Some(limit) => {
                crate::bytes::find(&self.data[..limit.min(self.data.len())], pattern, start)
                    .or_else(|| known.range(start..).next().map(|(&at, _)| at))
            }
            None => self.index_from(pattern, last, start),
        }?;
        let lo = known.get(&found).map_or(start, |&lo| lo.min(start));
        known.insert(found, lo);
        Some(found)
    }

    /// The first `pattern` at or after `start`. Knowing the last one in the file spares a scan to the end for each
    /// stream that has none.
    fn index_from(
        &self,
        pattern: &[u8],
        last: &std::cell::Cell<i64>,
        start: usize,
    ) -> Option<usize> {
        if last.get() == -2 {
            last.set(crate::bytes::rfind(&self.data, pattern).map_or(-1, |at| at as i64));
        }
        if last.get() < start as i64 {
            return None;
        }
        crate::bytes::find(&self.data, pattern, start)
    }
}

fn parms_of(dict: &Dict) -> Vec<(Vec<u8>, Parm)> {
    dict.live_entries()
        .map(|(key, value)| (key.0.clone(), parm_of(value)))
        .collect()
}

fn parm_of(value: &Object) -> Parm {
    match value {
        Object::Bool(b) => Parm::Bool(*b),
        Object::Number(n) => match n.integer() {
            Some(i) => Parm::Int(i),
            None => Parm::Real(n.value()),
        },
        Object::Name(n) => Parm::Name(n.0.clone()),
        Object::String(s) => Parm::String(s.bytes.clone()),
        Object::Array(items) => Parm::Array(items.iter().map(parm_of).collect()),
        Object::Dict(d) => Parm::Dict(parms_of(d)),
        // The globals of a JBIG2 stage are the only stream a parameter holds.
        Object::Stream(s) => Parm::Bytes(Arc::new(s.data.clone().unwrap_or_default())),
        Object::Null | Object::Ref(_) => Parm::Null,
    }
}
