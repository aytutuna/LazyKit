#![no_main]

use std::sync::Arc;

use lazy_pdf_crypt::{PasswordOpener, Permissions, Standard, Strength};
use lazy_pdf_syntax::{
    DecodeError, Dict, Document, Filters, Name, Object, Parm, PdfString, SaveOptions,
};
use libfuzzer_sys::fuzz_target;

/// Flate and nothing else, with output capped far below the library's own limit so a bomb costs little.
struct Flate;

impl Filters for Flate {
    fn decode(
        &self,
        filter: &[u8],
        _parms: &[(Vec<u8>, Parm)],
        data: &[u8],
        max_size: usize,
        _strict: bool,
    ) -> Result<Vec<u8>, DecodeError> {
        match filter {
            b"FlateDecode" | b"Fl" => {
                miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, max_size.min(1 << 20))
                    .map_err(|e| DecodeError::Damaged(format!("{e:?}")))
            }
            _ => Err(DecodeError::Unsupported("filter".into())),
        }
    }

    fn flate(&self, data: &[u8]) -> Vec<u8> {
        miniz_oxide::deflate::compress_to_vec_zlib(data, 1)
    }
}

/// Bytes handed out one run at a time.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let n = n.min(self.0.len());
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        head
    }

    fn byte(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }

    fn string(&mut self) -> Object {
        let n = self.byte() as usize % 70;
        Object::String(PdfString {
            bytes: self.take(n).to_vec(),
            hex: true,
        })
    }
}

/// An /Encrypt dictionary put together from the input: a handler, a revision, crypt filters, and strings of any size.
fn dictionary(bytes: &mut Bytes) -> Dict {
    const METHODS: [&str; 5] = ["V2", "AESV2", "AESV3", "None", "Odd"];
    let (v, r) = [(1, 2), (2, 3), (4, 4), (5, 5), (5, 6), (9, 9)][bytes.byte() as usize % 6];
    let mut dict = Dict::new();
    dict.add(Name::new("Filter"), Object::name("Standard"));
    dict.add(Name::new("V"), Object::int(v));
    dict.add(Name::new("R"), Object::int(r));
    dict.add(Name::new("Length"), Object::int(bytes.byte() as i64 * 4));
    let p = i32::from_le_bytes([bytes.byte(), bytes.byte(), bytes.byte(), bytes.byte()]);
    dict.add(Name::new("P"), Object::int(p as i64));
    for key in ["O", "U", "OE", "UE", "Perms"] {
        dict.add(Name::new(key), bytes.string());
    }
    let mut std = Dict::new();
    std.add(
        Name::new("CFM"),
        Object::name(METHODS[bytes.byte() as usize % METHODS.len()]),
    );
    let mut other = Dict::new();
    other.add(
        Name::new("CFM"),
        Object::name(METHODS[bytes.byte() as usize % METHODS.len()]),
    );
    let mut cf = Dict::new();
    cf.add(Name::new("StdCF"), Object::Dict(std));
    cf.add(Name::new("OtherCF"), Object::Dict(other));
    dict.add(Name::new("CF"), Object::Dict(cf));
    for key in ["StmF", "StrF", "EFF"] {
        let name = ["StdCF", "OtherCF", "Identity", "Missing"][bytes.byte() as usize % 4];
        dict.add(Name::new(key), Object::name(name));
    }
    if bytes.byte() % 2 == 0 {
        dict.add(Name::new("EncryptMetadata"), Object::Bool(false));
    }
    dict
}

fuzz_target!(|data: &[u8]| {
    // The input as a whole file, opened with the empty password and with a short one.
    for password in [None, Some("secret")] {
        let opener = PasswordOpener(password.map(String::from));
        let Ok(mut document) =
            Document::open_with(data.to_vec(), Box::new(Flate), Some(Box::new(opener)))
        else {
            continue;
        };
        for page in document.pages().iter().take(20) {
            page.contents(&mut document);
        }
        for number in document.object_numbers().into_iter().take(300) {
            if let Some(Object::Stream(stream)) = document.get(number).as_deref().cloned() {
                let _ = document.stream_data(&stream);
            }
        }
        if let Some(security) = document.security().cloned() {
            // What was read has to lock again, with the same handler and with a new one.
            let kept = document
                .save_rewrite(&SaveOptions {
                    use_object_streams: data.len() % 2 == 0,
                    security: Some(security),
                    ..SaveOptions::default()
                })
                .unwrap();
            assert!(
                Document::open_with(
                    kept.bytes,
                    Box::new(Flate),
                    Some(Box::new(PasswordOpener(password.map(String::from))))
                )
                .is_ok()
            );
            let fresh = Standard::create("p", "q", Permissions::ALL, Strength::Aes256, &[1; 16]);
            // Only a file opened with rights over its permissions may change handler.
            let moved = document.save_rewrite(&SaveOptions {
                security: Some(Arc::new(fresh)),
                ..SaveOptions::default()
            });
            if let Ok(moved) = moved {
                assert!(
                    Document::open_with(
                        moved.bytes,
                        Box::new(Flate),
                        Some(Box::new(PasswordOpener(Some("p".into()))))
                    )
                    .is_ok()
                );
            }
        }
    }

    // The input as a dictionary, whatever it says, and what a handler made of it does to arbitrary data.
    let mut bytes = Bytes(data);
    let dict = dictionary(&mut bytes);
    let id = bytes.take(16).to_vec();
    let rest = bytes.0;
    for password in [None, Some("secret"), Some("\u{e9}\u{4e2d}")] {
        if let Ok(Some(handler)) = Standard::open(&dict, &id, password) {
            use lazy_pdf_syntax::Security;
            handler.decrypt_string(7, 0, rest);
            handler.decrypt_stream(7, 0, rest, &dict);
            let sealed = handler.encrypt_stream(8, 1, rest, &Dict::new());
            assert_eq!(handler.decrypt_stream(8, 1, &sealed, &Dict::new()), rest);
        }
    }
});
