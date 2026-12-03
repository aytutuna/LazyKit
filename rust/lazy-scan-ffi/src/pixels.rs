use crate::UniFfiTag;
use std::ops::{Deref, DerefMut};
use uniffi::deps::anyhow::{bail, ensure};
use uniffi::{FfiConverter, MetadataBuffer, TypeId};

/// The bytes of a picture. On the wire this is exactly a `Vec<u8>` (an i32 length, then the bytes) and the bindings see a byte
/// array, but UniFFI's own `Vec<u8>` reads and writes one byte at a time, which for a 33 MB page costs 30 to 50 ms each way;
/// this copies the run in one go.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pixels(pub Vec<u8>);

impl From<Vec<u8>> for Pixels {
    fn from(bytes: Vec<u8>) -> Self {
        Pixels(bytes)
    }
}

impl Deref for Pixels {
    type Target = Vec<u8>;

    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}

impl DerefMut for Pixels {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        &mut self.0
    }
}

impl PartialEq<Vec<u8>> for Pixels {
    fn eq(&self, other: &Vec<u8>) -> bool {
        &self.0 == other
    }
}

// Safety of the trait: write and try_read keep the format of UniFFI's Vec<u8>, and the type id is that type's, so the
// generated bindings and this code agree on every byte.
unsafe impl FfiConverter<UniFfiTag> for Pixels {
    uniffi::ffi_converter_rust_buffer_lift_and_lower!(UniFfiTag);

    fn write(obj: Self, buf: &mut Vec<u8>) {
        let len = i32::try_from(obj.0.len()).expect("a picture over 2 GB");
        buf.reserve(4 + obj.0.len());
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(&obj.0);
    }

    fn try_read(buf: &mut &[u8]) -> uniffi::Result<Self> {
        ensure!(buf.len() >= 4, "a byte array without its length");
        let (head, rest) = buf.split_at(4);
        let len = i32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        let Ok(len) = usize::try_from(len) else {
            bail!("a byte array with a negative length");
        };
        ensure!(rest.len() >= len, "a byte array longer than its buffer");
        let (bytes, rest) = rest.split_at(len);
        *buf = rest;
        Ok(Pixels(bytes.to_vec()))
    }

    const TYPE_ID_META: MetadataBuffer = <Vec<u8> as TypeId<UniFfiTag>>::TYPE_ID_META;
}

uniffi::derive_ffi_traits!(local Pixels);

#[cfg(test)]
mod tests {
    use super::*;
    use uniffi::{Lift, Lower, RustBuffer};

    fn lowered(bytes: Vec<u8>) -> RustBuffer {
        <Pixels as Lower<UniFfiTag>>::lower(Pixels(bytes))
    }

    #[test]
    fn the_wire_format_is_that_of_a_byte_vec() {
        for len in [0usize, 1, 3, 4, 5, 255, 4097] {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 7 + 1) as u8).collect();
            let mut theirs = Vec::new();
            <Vec<u8> as Lower<UniFfiTag>>::write(bytes.clone(), &mut theirs);
            let mut ours = Vec::new();
            <Pixels as Lower<UniFfiTag>>::write(Pixels(bytes.clone()), &mut ours);
            assert_eq!(ours, theirs, "{len}");

            let back = <Pixels as Lift<UniFfiTag>>::try_lift(lowered(bytes.clone())).unwrap();
            assert_eq!(back.0, bytes, "{len}");
            let read = <Vec<u8> as Lift<UniFfiTag>>::try_lift(lowered(bytes.clone())).unwrap();
            assert_eq!(read, bytes, "{len}");
        }
    }

    #[test]
    fn a_record_after_the_bytes_is_still_read() {
        let mut buf = Vec::new();
        <Pixels as Lower<UniFfiTag>>::write(Pixels(vec![1, 2, 3]), &mut buf);
        <u32 as Lower<UniFfiTag>>::write(9, &mut buf);
        let mut at = buf.as_slice();
        assert_eq!(
            <Pixels as Lift<UniFfiTag>>::try_read(&mut at).unwrap().0,
            [1, 2, 3]
        );
        assert_eq!(<u32 as Lift<UniFfiTag>>::try_read(&mut at).unwrap(), 9);
        assert!(at.is_empty());
    }

    #[test]
    fn a_length_that_does_not_fit_the_buffer_is_refused() {
        for raw in [
            vec![],
            vec![0, 0, 0],
            vec![0, 0, 0, 5, 1, 2, 3],
            vec![0xff, 0xff, 0xff, 0xff],
            vec![0x7f, 0xff, 0xff, 0xff, 1],
        ] {
            let mut at = raw.as_slice();
            assert!(
                <Pixels as Lift<UniFfiTag>>::try_read(&mut at).is_err(),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn junk_after_the_bytes_is_refused() {
        let mut buf = Vec::new();
        <Pixels as Lower<UniFfiTag>>::write(Pixels(vec![1]), &mut buf);
        buf.push(0);
        let rb = RustBuffer::from_vec(buf);
        assert!(<Pixels as Lift<UniFfiTag>>::try_lift(rb).is_err());
    }
}
