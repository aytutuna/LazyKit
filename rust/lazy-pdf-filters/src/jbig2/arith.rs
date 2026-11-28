/* Copyright 2012 Mozilla Foundation
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// Ported from pdf.js (src/core/arithmetic_decoder.js and the integer procedures of src/core/jbig2.js) by way
// of Lazy PDF's C# decoder, and changed: the contexts are plain byte arrays kept with the decoder, bytes
// past the end of the data read as 0xFF, and every value is range checked.

use super::budget::Budget;
use crate::error::{FilterError, Result};

#[rustfmt::skip]
const QE: [i32; 47] = [
    0x5601, 0x3401, 0x1801, 0x0ac1, 0x0521, 0x0221, 0x5601, 0x5401, 0x4801, 0x3801, 0x3001, 0x2401, 0x1c01, 0x1601, 0x5601,
    0x5401, 0x5101, 0x4801, 0x3801, 0x3401, 0x3001, 0x2801, 0x2401, 0x2201, 0x1c01, 0x1801, 0x1601, 0x1401, 0x1201, 0x1101,
    0x0ac1, 0x09c1, 0x08a1, 0x0521, 0x0441, 0x02a1, 0x0221, 0x0141, 0x0111, 0x0085, 0x0049, 0x0025, 0x0015, 0x0009, 0x0005,
    0x0001, 0x5601,
];

#[rustfmt::skip]
const NMPS: [u8; 47] = [
    1, 2, 3, 4, 5, 38, 7, 8, 9, 10, 11, 12, 13, 29, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32,
    33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 45, 46,
];

#[rustfmt::skip]
const NLPS: [u8; 47] = [
    1, 6, 9, 12, 29, 33, 6, 14, 14, 14, 17, 18, 20, 21, 14, 14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
    29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 46,
];

/// The states where the less probable symbol swaps with the more probable one.
fn switches(index: usize) -> bool {
    matches!(index, 0 | 6 | 14)
}

pub(crate) const IADH: usize = 0;
pub(crate) const IADW: usize = 1;
pub(crate) const IAEX: usize = 2;
pub(crate) const IAAI: usize = 3;
pub(crate) const IADT: usize = 4;
pub(crate) const IAFS: usize = 5;
pub(crate) const IADS: usize = 6;
pub(crate) const IAIT: usize = 7;
pub(crate) const IARI: usize = 8;
pub(crate) const IARDW: usize = 9;
pub(crate) const IARDH: usize = 10;
pub(crate) const IARDX: usize = 11;
pub(crate) const IARDY: usize = 12;
const INTEGER_COUNT: usize = 13;

/// How many symbols may be decoded from the 0xFF fill after the data has ended. A stream that is cut off
/// still yields symbols, and a dictionary or region can ask for tens of millions. The tail of a whole
/// stream, where the last bytes of an almost all-one-colour region are read ahead, took up to about half
/// of 2^20 symbols with the standard flush, so this leaves about eight times that.
const MAX_STARVED: i64 = 1 << 22;

// What the decoders of this thread decoded from fill, for the tests that bound the work of a stream.
#[cfg(test)]
thread_local! {
    pub(crate) static STARVED_SYMBOLS: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

/// The MQ arithmetic decoder of T.88 Annex E (the QM coder of JPEG 2000 Annex C) with the context sets
/// one segment needs: the generic and refinement region contexts and the integer procedures of Annex A.
/// A context is one byte, the state index in the upper seven bits and the more probable symbol in bit 0.
pub(crate) struct Arith<'a> {
    data: &'a [u8],
    end: usize,
    bp: usize,
    chigh: i32,
    clow: i32,
    a: i32,
    ct: i32,
    starved: i64,
    starve_limit: i64,
    iaid: Vec<u8>,
    integers: [Option<Vec<u8>>; INTEGER_COUNT],
    /// Generic region contexts (the largest template has 16 bits).
    pub gb: Vec<u8>,
    /// Generic refinement region contexts (the largest template has 13 bits).
    pub gr: Vec<u8>,
}

impl<'a> Arith<'a> {
    /// E.3.5 INITDEC: starts decoding the bytes from `start` up to `end`. A decoder given
    /// `refinement_contexts` only refines (Huffman coded blocks, one for each symbol) and has no use for
    /// the other contexts.
    pub fn new(
        data: &'a [u8],
        start: usize,
        end: usize,
        refinement_contexts: Option<Vec<u8>>,
        budget: Option<&mut Budget>,
    ) -> Result<Self> {
        if let Some(budget) = budget {
            budget.fixed(if refinement_contexts.is_none() {
                80_000
            } else {
                0
            })?;
        }
        let gb = if refinement_contexts.is_none() {
            vec![0; 1 << 16]
        } else {
            Vec::new()
        };
        let mut arith = Self {
            data,
            end: end.min(data.len()),
            bp: start,
            chigh: 0,
            clow: 0,
            a: 0x8000,
            ct: 0,
            starved: 0,
            starve_limit: MAX_STARVED,
            iaid: Vec::new(),
            integers: Default::default(),
            gb,
            gr: refinement_contexts.unwrap_or_else(|| vec![0; 1 << 13]),
        };
        arith.chigh = arith.at(start);
        arith.byte_in();
        arith.chigh = ((arith.chigh << 7) & 0xffff) | ((arith.clow >> 9) & 0x7f);
        arith.clow = (arith.clow << 7) & 0xffff;
        arith.ct -= 7;
        Ok(arith)
    }

    fn at(&self, index: usize) -> i32 {
        if index < self.end {
            self.data[index] as i32
        } else {
            0xff
        }
    }

    /// Counts `symbols` just decoded against the allowance of fill, once the data is used up.
    pub fn spend(&mut self, symbols: i64) {
        if self.at(self.bp) == 0xff && self.at(self.bp + 1) > 0x8f {
            self.starved += symbols;
            #[cfg(test)]
            STARVED_SYMBOLS.with(|total| total.set(total.get() + symbols));
        }
    }

    /// Whether more fill has been decoded than a stream that merely ends may need. The caller stops
    /// and keeps what it has: the rest of a bitmap stays background, as with a stream that is cut off.
    pub fn starved_out(&self) -> bool {
        self.starved > self.starve_limit
    }

    /// E.3.4 BYTEIN
    fn byte_in(&mut self) {
        if self.at(self.bp) == 0xff {
            if self.at(self.bp + 1) > 0x8f {
                self.clow += 0xff00;
                self.ct = 8;
            } else {
                self.bp += 1;
                self.clow += self.at(self.bp) << 9;
                self.ct = 7;
            }
        } else {
            self.bp += 1;
            self.clow += if self.bp < self.end {
                (self.data[self.bp] as i32) << 8
            } else {
                0xff00
            };
            self.ct = 8;
        }
        if self.clow > 0xffff {
            self.chigh += self.clow >> 16;
            self.clow &= 0xffff;
        }
    }

    /// E.3.2 DECODE: one bit under the context at `pos` of `contexts`.
    pub fn bit(&mut self, contexts: &mut [u8], pos: usize) -> i32 {
        let mut index = (contexts[pos] >> 1) as usize;
        let mut mps = (contexts[pos] & 1) as i32;
        let qe = QE[index];
        let d;
        let mut a = self.a - qe;
        if self.chigh < qe {
            if a < qe {
                a = qe;
                d = mps;
                index = NMPS[index] as usize;
            } else {
                a = qe;
                d = 1 ^ mps;
                if switches(index) {
                    mps = d;
                }
                index = NLPS[index] as usize;
            }
        } else {
            self.chigh -= qe;
            if a & 0x8000 != 0 {
                self.a = a;
                return mps;
            }
            if a < qe {
                d = 1 ^ mps;
                if switches(index) {
                    mps = d;
                }
                index = NLPS[index] as usize;
            } else {
                d = mps;
                index = NMPS[index] as usize;
            }
        }
        // E.3.3 RENORMD
        loop {
            if self.ct == 0 {
                self.byte_in();
            }
            a <<= 1;
            self.chigh = ((self.chigh << 1) & 0xffff) | ((self.clow >> 15) & 1);
            self.clow = (self.clow << 1) & 0xffff;
            self.ct -= 1;
            if a & 0x8000 != 0 {
                break;
            }
        }
        self.a = a;
        contexts[pos] = ((index << 1) as u8) | mps as u8;
        d
    }

    /// A.2: one integer of the procedure whose contexts are `procedure` (`IADH` and so on). None for
    /// the out-of-band value.
    pub fn integer(&mut self, procedure: usize) -> Result<Option<i32>> {
        let mut contexts = self.integers[procedure]
            .take()
            .unwrap_or_else(|| vec![0; 512]);
        let value = self.integer_with(&mut contexts);
        self.integers[procedure] = Some(contexts);
        value
    }

    fn integer_with(&mut self, contexts: &mut [u8]) -> Result<Option<i32>> {
        let mut prev = 1usize;
        let sign = self.read_bits(contexts, &mut prev, 1);
        let mut v: i64 = if self.read_bits(contexts, &mut prev, 1) == 0 {
            self.read_bits(contexts, &mut prev, 2)
        } else if self.read_bits(contexts, &mut prev, 1) == 0 {
            self.read_bits(contexts, &mut prev, 4) + 4
        } else if self.read_bits(contexts, &mut prev, 1) == 0 {
            self.read_bits(contexts, &mut prev, 6) + 20
        } else if self.read_bits(contexts, &mut prev, 1) == 0 {
            self.read_bits(contexts, &mut prev, 8) + 84
        } else if self.read_bits(contexts, &mut prev, 1) == 0 {
            self.read_bits(contexts, &mut prev, 12) + 340
        } else {
            self.read_bits(contexts, &mut prev, 32) + 4436
        };
        if sign != 0 && v == 0 {
            return Ok(None);
        }
        if sign != 0 {
            v = -v;
        }
        i32::try_from(v)
            .map(Some)
            .map_err(|_| FilterError::damaged("A JBIG2 integer is out of range."))
    }

    fn read_bits(&mut self, contexts: &mut [u8], prev: &mut usize, length: u32) -> i64 {
        let mut v = 0i64;
        for _ in 0..length {
            let bit = self.bit(contexts, *prev) as usize;
            *prev = if *prev < 256 {
                (*prev << 1) | bit
            } else {
                (((*prev << 1) | bit) & 511) | 256
            };
            v = (v << 1) | bit as i64;
        }
        v
    }

    /// A.3: a symbol id of `code_length` bits.
    pub fn iaid(&mut self, code_length: u32) -> usize {
        let size = 1usize << (code_length + 1);
        if self.iaid.len() < size {
            self.iaid = vec![0; size];
        }
        let mut contexts = std::mem::take(&mut self.iaid);
        let mut prev = 1usize;
        for _ in 0..code_length {
            prev = (prev << 1) | self.bit(&mut contexts, prev) as usize;
        }
        self.iaid = contexts;
        prev & ((1usize << code_length) - 1)
    }
}

#[cfg(test)]
mod starve_tests {
    use super::*;
    use crate::jbig2::bitmap::Bitmap;
    use crate::jbig2::budget::Budget;
    use crate::jbig2::generic;

    // The MQ encoder of T.88 Annex E, to make streams whose end is where an encoder puts it.
    struct Encoder {
        a: u32,
        c: u32,
        ct: i32,
        out: Vec<u8>,
    }

    impl Encoder {
        fn new() -> Self {
            Self {
                a: 0x8000,
                c: 0,
                ct: 12,
                out: vec![0],
            }
        }

        fn byte_out(&mut self) {
            let bp = self.out.len() - 1;
            if self.out[bp] == 0xff {
                self.out.push((self.c >> 20) as u8);
                self.c &= 0xfffff;
                self.ct = 7;
            } else if self.c < 0x800_0000 {
                self.out.push((self.c >> 19) as u8);
                self.c &= 0x7ffff;
                self.ct = 8;
            } else {
                self.out[bp] = self.out[bp].wrapping_add(1);
                if self.out[bp] == 0xff {
                    self.c &= 0x7ff_ffff;
                    self.out.push((self.c >> 20) as u8);
                    self.c &= 0xfffff;
                    self.ct = 7;
                } else {
                    self.out.push((self.c >> 19) as u8);
                    self.c &= 0x7ffff;
                    self.ct = 8;
                }
            }
        }

        fn renorm(&mut self) {
            loop {
                self.a <<= 1;
                self.c <<= 1;
                self.ct -= 1;
                if self.ct == 0 {
                    self.byte_out();
                }
                if self.a & 0x8000 != 0 {
                    break;
                }
            }
        }

        fn encode(&mut self, context: &mut u8, bit: u8) {
            let mut index = (*context >> 1) as usize;
            let mut mps = *context & 1;
            let qe = QE[index] as u32;
            self.a -= qe;
            if bit == mps {
                if self.a & 0x8000 == 0 {
                    if self.a < qe {
                        self.a = qe;
                    } else {
                        self.c += qe;
                    }
                    index = NMPS[index] as usize;
                    self.renorm();
                } else {
                    self.c += qe;
                }
            } else {
                if self.a < qe {
                    self.c += qe;
                } else {
                    self.a = qe;
                }
                if switches(index) {
                    mps ^= 1;
                }
                index = NLPS[index] as usize;
                self.renorm();
            }
            *context = ((index << 1) as u8) | mps;
        }

        /// E.2.9 FLUSH with the marker the standard writes after it.
        fn flush(mut self) -> Vec<u8> {
            let temp = self.c + self.a;
            self.c |= 0xffff;
            if self.c >= temp {
                self.c -= 0x8000;
            }
            self.c <<= self.ct;
            self.byte_out();
            self.c <<= self.ct;
            self.byte_out();
            if *self.out.last().unwrap() != 0xff {
                self.out.push(0xff);
            }
            self.out.push(0xac);
            self.out.remove(0);
            self.out
        }
    }

    const AT: [i32; 8] = [3, -1, -3, -1, 2, -2, -2, -2];
    const SIZE: i32 = 512;
    const ROWS: i32 = 4096;

    /// Template 0 with these adaptive pixels, as `generic::decode` takes them.
    fn encode_generic(pixels: &[u8]) -> Vec<u8> {
        let tx = [
            AT[6], -1, 0, 1, AT[4], AT[2], -2, -1, 0, 1, 2, AT[0], -4, -3, -2, -1,
        ];
        let ty = [
            AT[7], -2, -2, -2, AT[5], AT[3], -1, -1, -1, -1, -1, AT[1], 0, 0, 0, 0,
        ];
        let mut contexts = vec![0u8; 1 << 16];
        let mut encoder = Encoder::new();
        for y in 0..SIZE {
            for x in 0..SIZE {
                let mut label = 0usize;
                for k in 0..16 {
                    let (px, py) = (x + tx[k], y + ty[k]);
                    if (0..SIZE).contains(&px)
                        && (0..SIZE).contains(&py)
                        && pixels[(py * SIZE + px) as usize] != 0
                    {
                        label |= 1 << (15 - k);
                    }
                }
                encoder.encode(&mut contexts[label], pixels[(y * SIZE + x) as usize]);
            }
        }
        encoder.flush()
    }

    /// A page with some ink at the top and nothing below.
    fn top_ink() -> Vec<u8> {
        let mut pixels = vec![0u8; (SIZE * SIZE) as usize];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for pixel in pixels[..(40 * SIZE) as usize].iter_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *pixel = seed.is_multiple_of(3) as u8;
        }
        pixels
    }

    fn decode_generic(code: &[u8], limit: i64) -> (Vec<u8>, bool) {
        let mut budget = Budget::new();
        let mut arith = Arith::new(code, 0, code.len(), None, None).unwrap();
        arith.starve_limit = limit;
        let bitmap = generic::decode(
            &mut budget,
            &mut arith,
            SIZE as i64,
            SIZE as i64,
            0,
            false,
            None,
            &AT,
        )
        .unwrap();
        (bitmap.pixels, arith.starved_out())
    }

    // An encoder may leave out the end of a stream that the fill after it supplies. The white rows below
    // the ink are then decoded from fill, more of them than a small allowance, and the rest comes out as
    // background, which is what they are.
    #[test]
    fn trimmed_stream_decodes_like_the_whole_one() {
        let pixels = top_ink();
        let code = encode_generic(&pixels);
        assert_eq!(decode_generic(&code, i64::MAX).0, pixels);
        let mut len = code.len();
        while len > 0 && decode_generic(&code[..len - 1], i64::MAX).0 == pixels {
            len -= 1;
        }
        assert!(len < code.len());
        let (decoded, starved_out) = decode_generic(&code[..len], 1 << 4);
        assert!(starved_out);
        assert_eq!(decoded, pixels);
    }

    // A row the typical prediction copies costs one symbol, not its width.
    #[test]
    fn predicted_refinement_rows_cost_one_symbol() {
        let at = |x: i32, y: i32| (y * SIZE + x) as usize;
        let mut reference = Bitmap::new(SIZE as i64, ROWS as i64, &mut Budget::new()).unwrap();
        let noise = top_ink();
        for y in 0..ROWS {
            for x in 0..SIZE {
                reference.pixels[at(x, y)] = if y < 40 { noise[at(x, y)] } else { 1 };
            }
        }
        // The new bitmap is the reference with the noise rows turned round; every row below is predicted.
        let mut want = reference.pixels.clone();
        for pixel in want[..(40 * SIZE) as usize].iter_mut() {
            *pixel ^= 1;
        }
        let get = |b: &[u8], x: i32, y: i32| {
            if (0..SIZE).contains(&x) && (0..ROWS).contains(&y) {
                b[at(x, y)]
            } else {
                0
            }
        };
        let (cx, cy) = ([-1, 0, 1, -1], [-1, -1, -1, 0]);
        let (rx, ry) = ([0, -1, 0, 1, 0, 1], [-1, 0, 0, 0, 1, 1]);
        let mut contexts = vec![0u8; 1 << 13];
        let mut encoder = Encoder::new();
        let mut ltp = 0u8;
        let uniform = |x: i32, y: i32| {
            let c = get(&reference.pixels, x, y);
            (-1..=1)
                .all(|dy| (-1..=1).all(|dx| get(&reference.pixels, x + dx, y + dy) == c))
                .then_some(c)
        };
        for y in 0..ROWS {
            let typical = (0..SIZE).all(|x| uniform(x, y).is_none_or(|c| c == want[at(x, y)]));
            encoder.encode(&mut contexts[0x0008], typical as u8 ^ ltp);
            ltp = typical as u8;
            for x in 0..SIZE {
                if ltp != 0 && uniform(x, y).is_some() {
                    continue;
                }
                let mut label = 0usize;
                for k in 0..4 {
                    label = (label << 1) | get(&want, x + cx[k], y + cy[k]) as usize;
                }
                for k in 0..6 {
                    label = (label << 1) | get(&reference.pixels, x + rx[k], y + ry[k]) as usize;
                }
                encoder.encode(&mut contexts[label], want[at(x, y)]);
            }
        }
        let code = encoder.flush();
        let mut arith = Arith::new(&code, 0, code.len(), None, None).unwrap();
        arith.starve_limit = 1 << 14;
        let bitmap = generic::refine(
            &mut Budget::new(),
            &mut arith,
            SIZE as i64,
            ROWS as i64,
            1,
            &reference,
            0,
            0,
            true,
            &[],
        )
        .unwrap();
        assert!(!arith.starved_out());
        assert_eq!(bitmap.pixels, want);
    }

    // With nothing but fill the decoder stops after the allowance and the rows it did not reach stay
    // background.
    #[test]
    fn starved_region_keeps_what_it_has() {
        let (pixels, starved_out) = decode_generic(&[], 1 << 12);
        assert!(starved_out);
        assert!(
            pixels[((SIZE - 1) * SIZE) as usize..]
                .iter()
                .all(|&p| p == 0)
        );
    }
}
