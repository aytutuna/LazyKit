mod common;

use std::sync::{Arc, Mutex};

use common::{TestFilters, data, hex, text, unescape, unhex};
use lazy_pdf_crypt::keys;
use lazy_pdf_crypt::{Standard, decompose, legacy, prepare};
use lazy_pdf_syntax::{Dict, Document, Object, ReadError, Security, SecurityOpener};
use sha2::{Digest, Sha256};

// The reference engines' crypt golden file. One line of input is "<op> <words>"; the result is what the key
// algorithms, the password preparation and the standard handler made of them, in text. Passwords are escaped UTF-8
// bytes ("-" is the empty password), byte values are hex ("-" is none). The public-key cases are not here yet and
// their blocks are left out of the comparison.
const PUBLIC_KEY: [&str; 3] = ["certificate", "recipients", "publickey"];

fn skipped(line: &str) -> bool {
    PUBLIC_KEY.contains(&line.split(' ').next().unwrap())
}

#[test]
fn crypt_files_are_the_ones_that_were_copied() {
    let sums = text("SHA256SUMS");
    let mut seen = 0;
    for line in sums.lines().filter(|l| l.contains(" *crypt/")) {
        let (sum, name) = line.split_once(" *").unwrap();
        assert_eq!(hex_lower(&Sha256::digest(data(name))), sum, "{name}");
        seen += 1;
    }
    assert_eq!(seen, 9);
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn word_text(word: Option<&&str>) -> String {
    match word {
        None | Some(&"-") => String::new(),
        Some(word) => String::from_utf8(unescape(word)).unwrap(),
    }
}

fn optional(word: &str) -> Vec<u8> {
    if word == "-" { Vec::new() } else { unhex(word) }
}

fn yes(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn op(op: &str, words: &[&str]) -> String {
    match op {
        "password" => {
            let password = word_text(words.first());
            format!(
                "prepare={} decompose={} legacy={}",
                hex(&prepare(&password)),
                hex(&decompose(&password)),
                hex(&legacy(&password))
            )
        }
        "hash" => hex(&keys::hash(
            words[0].parse().unwrap(),
            word_text(words.get(1)).as_bytes(),
            &unhex(words[2]),
            &optional(words[3]),
        )),
        "legacy" => {
            let r: i32 = words[0].parse().unwrap();
            let length: usize = words[1].parse().unwrap();
            let metadata = words[2] == "1";
            let user = legacy(&word_text(words.get(3)));
            let owner = legacy(&word_text(words.get(4)));
            let id = optional(words[5]);
            let o = keys::owner_value(&owner, &user, r, length);
            let key = keys::file_key(&keys::pad(&user), &o, -4, &id, r, length, metadata);
            let u = keys::user_value(&key, &id, r);
            let hidden = keys::user_password_from_owner(&owner, &o, r, length);
            format!(
                "o={} key={} u={} hidden={} check={}",
                hex(&o),
                hex(&key),
                hex(&u),
                hex(&hidden),
                yes(keys::check_user(&key, &u, &id, r))
            )
        }
        "perms" => {
            let file_key = unhex(words[0]);
            let p: i32 = words[1].parse().unwrap();
            let filler: [u8; 4] = unhex(words[2]).try_into().unwrap();
            let perms = keys::perms(&file_key, p, filler);
            format!(
                "{} match={}",
                hex(&perms),
                yes(keys::perms_match(&file_key, &perms, p, true))
            )
        }
        "fixture" => fixture(words[0], &word_text(words.get(1))),
        other => format!("unknown op {other}"),
    }
}

/// Keeps the handler the document opened with, to ask it what the password was.
struct Capture(Option<String>, Arc<Mutex<Option<Arc<Standard>>>>);

impl SecurityOpener for Capture {
    fn open(
        &self,
        encrypt: &Dict,
        first_id: &[u8],
    ) -> Result<Option<Arc<dyn Security>>, ReadError> {
        let Some(standard) = Standard::open(encrypt, first_id, self.0.as_deref())? else {
            return Ok(None);
        };
        let standard = Arc::new(standard);
        *self.1.lock().unwrap() = Some(standard.clone());
        Ok(Some(standard))
    }
}

fn fixture(name: &str, password: &str) -> String {
    let kept = Arc::new(Mutex::new(None));
    let opener = Capture(Some(password.to_string()), kept.clone());
    let mut document = match Document::open_with(
        data(&format!("crypt/{name}")),
        Box::new(TestFilters),
        Some(Box::new(opener)),
    ) {
        Ok(document) => document,
        Err(e) if e.problem == lazy_pdf_syntax::Problem::PasswordRequired => return "none".into(),
        Err(e) => return format!("error {}: {e}", e.problem),
    };
    let content = match document.get(4).as_deref() {
        Some(Object::Stream(stream)) => document.raw_data(stream),
        _ => Vec::new(),
    };
    let standard = kept.lock().unwrap().clone().unwrap();
    format!(
        "owner={} revision={} permissions={} metadata={} perms-mismatch={} content={}",
        yes(standard.opened_as_owner()),
        standard.revision(),
        standard.permissions().0,
        yes(standard.encrypt_metadata()),
        yes(standard.perms_mismatch()),
        hex(&content)
    )
}

fn run(input: &str) -> String {
    let mut output = String::new();
    for line in input.split('\n') {
        if line.is_empty() || line.starts_with("# ") || skipped(line) {
            continue;
        }
        let words: Vec<&str> = line.split(' ').collect();
        output.push_str(&format!("> {line}\n< {}\n", op(words[0], &words[1..])));
    }
    output
}

#[test]
fn crypt_output_is_the_golden_file() {
    let actual = run(&text("crypt/crypt-input.txt"));
    let expected: String = text("crypt/crypt-output.txt")
        .split_inclusive('\n')
        .fold((String::new(), true), |(mut kept, keep), line| {
            let keep = match line.strip_prefix("> ") {
                Some(command) => !skipped(command),
                None => keep,
            };
            if keep {
                kept.push_str(line);
            }
            (kept, keep)
        })
        .0;
    for (n, (a, e)) in actual.lines().zip(expected.lines()).enumerate() {
        assert_eq!(a, e, "line {}", n + 1);
    }
    assert_eq!(actual.lines().count(), expected.lines().count());
}
