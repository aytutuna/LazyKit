//! What a run may decode in all. Streams expand (deflate up to about 1000 to 1), so a small file can ask for gigabytes;
//! the budget is a fixed amount plus a multiple of the file's size, charged for every stream a step reads decoded. A step
//! that cannot read what it needs leaves the thing as it is.

use std::cell::Cell;

use lazy_pdf_syntax::{DEFAULT_MAX_SIZE, Document, Stream};

const BASE: usize = 256 << 20;
const PER_FILE_BYTE: usize = 64;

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

    pub fn spend(&self, bytes: usize) {
        self.left.set(self.left.get().saturating_sub(bytes));
    }

    /// The decoded data of a stream, charged to the budget; none when it does not decode or does not fit.
    pub fn data(&self, doc: &mut Document, stream: &Stream) -> Option<Vec<u8>> {
        let data = doc.stream_data_limited(stream, self.limit(), false).ok()?;
        self.spend(data.len());
        Some(data)
    }
}
