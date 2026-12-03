//! What a run may decode in all. Streams expand (deflate up to about 1000 to 1), so a small file can ask for gigabytes;
//! the budget is a fixed amount plus a multiple of the file's size, charged for every stream a step reads decoded. A step
//! that cannot read what it needs leaves the thing as it is.

use std::cell::Cell;

use lazy_pdf_syntax::{DEFAULT_MAX_SIZE, Decoded, Document, Stream};

const BASE: usize = 256 << 20;
const PER_FILE_BYTE: usize = 64;
// Deflate's best case, with room.
const MAX_GROWTH: usize = 2731;

pub struct Budget {
    left: Cell<usize>,
}

impl Budget {
    pub fn new(file_length: usize) -> Budget {
        Budget {
            left: Cell::new(BASE.saturating_add(file_length.saturating_mul(PER_FILE_BYTE))),
        }
    }

    /// The most the next decode may produce.
    pub fn limit(&self) -> usize {
        self.left.get().min(DEFAULT_MAX_SIZE)
    }

    /// Charges `bytes` for work that is not a stream read (pixels a codec makes); false, and nothing charged, when they
    /// do not fit.
    pub fn take(&self, bytes: usize) -> bool {
        if bytes > self.left.get() {
            return false;
        }
        self.spend(bytes);
        true
    }

    pub fn spend(&self, bytes: usize) {
        self.left.set(self.left.get().saturating_sub(bytes));
    }

    /// The decoded data of a stream, charged to the budget; none when it does not decode or does not fit.
    pub fn data(&self, doc: &mut Document, stream: &Stream) -> Option<Vec<u8>> {
        let limit = self.limit();
        match doc.stream_data_limited(stream, limit, false) {
            Ok(data) => {
                self.spend(data.len());
                Some(data)
            }
            Err(_) => {
                // A stream that fails may have run far before it did: charge what its stored size could have grown to.
                self.spend(
                    doc.raw_data(stream)
                        .len()
                        .saturating_mul(MAX_GROWTH)
                        .min(limit),
                );
                None
            }
        }
    }

    /// A stream decoded as far as its image codec, charged like [`Budget::data`].
    pub fn data_to_codec(&self, doc: &mut Document, stream: &Stream) -> Option<Decoded> {
        let limit = self.limit();
        match doc.stream_data_to_codec(stream, limit) {
            Ok(decoded) => {
                self.spend(decoded.data.len());
                Some(decoded)
            }
            Err(_) => {
                self.spend(
                    doc.raw_data(stream)
                        .len()
                        .saturating_mul(MAX_GROWTH)
                        .min(limit),
                );
                None
            }
        }
    }
}
