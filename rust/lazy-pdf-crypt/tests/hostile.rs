mod common;

use common::{TestFilters, data};
use lazy_pdf_crypt::PasswordOpener;
use lazy_pdf_syntax::{Document, Object, SaveOptions};

// The fixtures with bytes flipped, cut and repeated: whatever comes of them, nothing may panic or run away, and what
// opens has to read and lock again.
const FILES: [(&str, &str); 6] = [
    ("crypt/crypt-rc4-40.pdf", "secret"),
    ("crypt/crypt-aes128.pdf", "secret"),
    ("crypt/crypt-aes256-r5.pdf", "secret"),
    ("crypt/crypt-aes256.pdf", "secret"),
    ("crypt/crosslock/aes256-packed.pdf", "secret"),
    ("crypt/crosslock/aes128-packed.pdf", "secret"),
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn exercise(file: Vec<u8>, password: &str) {
    let Ok(mut document) = Document::open_with(
        file,
        Box::new(TestFilters),
        Some(Box::new(PasswordOpener(Some(password.into())))),
    ) else {
        return;
    };
    for page in document.pages().iter().take(10) {
        page.contents(&mut document);
    }
    for number in document.object_numbers().into_iter().take(200) {
        if let Some(Object::Stream(stream)) = document.get(number).as_deref().cloned() {
            let _ = document.stream_data(&stream);
        }
    }
    if let Some(security) = document.security().cloned() {
        let saved = document
            .save_rewrite(&SaveOptions {
                security: Some(security),
                ..SaveOptions::default()
            })
            .unwrap();
        assert!(
            Document::open_with(
                saved.bytes,
                Box::new(TestFilters),
                Some(Box::new(PasswordOpener(Some(password.into()))))
            )
            .is_ok()
        );
    }
}

#[test]
fn damaged_encrypted_files_do_not_panic() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for (name, password) in FILES {
        let original = data(name);
        for _ in 0..60 {
            let mut file = original.clone();
            for _ in 0..1 + rng.next() % 4 {
                let at = (rng.next() as usize) % file.len();
                match rng.next() % 4 {
                    0 => file[at] ^= 1 << (rng.next() % 8),
                    1 => file[at] = rng.next() as u8,
                    2 => file.truncate(at.max(8)),
                    _ => {
                        let end = (at + 1 + (rng.next() as usize) % 40).min(file.len());
                        let chunk = file[at..end].to_vec();
                        file.splice(at..at, chunk);
                    }
                }
            }
            exercise(file, password);
        }
    }
}

#[test]
fn the_fixtures_themselves_exercise_cleanly() {
    for (name, password) in FILES {
        exercise(data(name), password);
    }
}
