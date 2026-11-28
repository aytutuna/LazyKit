//! /Encrypt dictionaries made straight from the algorithms of ISO 32000-1 7.6.3 and ISO 32000-2 7.6.4 with fixed
//! inputs, to check the reader against a second reading of the spec. R 6 borrows the library's hash; the golden file
//! vouches for it.

use aes::Aes128;
use cipher::block_padding::Pkcs7;
use cipher::{BlockModeEncrypt, KeyIvInit};
use lazy_pdf_crypt::keys;
use lazy_pdf_syntax::{Dict, Lexer, Name, Object, PdfString};
use md5::{Digest, Md5};

pub const ID: [u8; 16] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF,
];

const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

pub struct Built {
    pub dict: Dict,
    pub key: Vec<u8>,
}

pub struct Legacy<'a> {
    pub v: i64,
    pub r: i64,
    pub bits: i64,
    pub user: &'a str,
    pub owner: &'a str,
    pub p: i32,
    pub encrypt_metadata: bool,
    pub cfm: Option<&'a str>,
    pub str_f: &'a str,
    pub stm_f: &'a str,
}

impl Default for Legacy<'_> {
    fn default() -> Self {
        Legacy {
            v: 2,
            r: 3,
            bits: 128,
            user: "",
            owner: "o",
            p: -4,
            encrypt_metadata: true,
            cfm: None,
            str_f: "StdCF",
            stm_f: "StdCF",
        }
    }
}

fn md5(data: &[u8]) -> Vec<u8> {
    Md5::digest(data).to_vec()
}

/// RC4 by the book, apart from the crate the library uses.
pub fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: Vec<u8> = (0..=255).collect();
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + s[i] as usize + key[i % key.len()] as usize) & 255;
        s.swap(i, j);
    }
    let (mut i, mut j) = (0usize, 0usize);
    data.iter()
        .map(|b| {
            i = (i + 1) & 255;
            j = (j + s[i] as usize) & 255;
            s.swap(i, j);
            b ^ s[(s[i] as usize + s[j] as usize) & 255]
        })
        .collect()
}

fn pad(password: &str) -> Vec<u8> {
    let mut bytes: Vec<u8> = password.chars().map(|c| c as u8).collect();
    bytes.extend_from_slice(&PADDING);
    bytes.truncate(32);
    bytes
}

fn xor(key: &[u8], value: u8) -> Vec<u8> {
    key.iter().map(|b| b ^ value).collect()
}

fn hex(bytes: Vec<u8>) -> Object {
    Object::String(PdfString { bytes, hex: true })
}

pub fn legacy(spec: &Legacy) -> Built {
    let (v, r) = (spec.v, spec.r);
    let n = match r {
        2 => 5,
        4 => 16,
        _ => (spec.bits / 8) as usize,
    };
    let user_pad = pad(spec.user);

    let mut owner_hash = md5(&pad(spec.owner));
    if r >= 3 {
        for _ in 0..50 {
            owner_hash = md5(&owner_hash);
        }
    }
    let owner_key = &owner_hash[..n];
    let mut o = rc4(owner_key, &user_pad);
    if r >= 3 {
        for i in 1..=19 {
            o = rc4(&xor(owner_key, i), &o);
        }
    }

    let mut input = user_pad.clone();
    input.extend_from_slice(&o);
    input.extend_from_slice(&spec.p.to_le_bytes());
    input.extend_from_slice(&ID);
    if r >= 4 && !spec.encrypt_metadata {
        input.extend_from_slice(&[0xFF; 4]);
    }
    let mut hash = md5(&input);
    if r >= 3 {
        for _ in 0..50 {
            hash = md5(&hash[..n]);
        }
    }
    let key = hash[..n].to_vec();

    let mut u;
    if r == 2 {
        u = rc4(&key, &PADDING);
    } else {
        let mut check = PADDING.to_vec();
        check.extend_from_slice(&ID);
        u = rc4(&key, &md5(&check));
        for i in 1..=19 {
            u = rc4(&xor(&key, i), &u);
        }
        u.extend_from_slice(&[0; 16]);
    }

    let mut dict = Dict::new();
    dict.add(Name::new("Filter"), Object::name("Standard"));
    dict.add(Name::new("V"), Object::int(v));
    dict.add(Name::new("R"), Object::int(r));
    if v >= 2 {
        dict.add(Name::new("Length"), Object::int(spec.bits));
    }
    dict.add(Name::new("P"), Object::int(spec.p as i64));
    dict.add(Name::new("O"), hex(o));
    dict.add(Name::new("U"), hex(u));
    if v == 4 {
        let mut std = Dict::new();
        std.add(Name::new("CFM"), Object::name(spec.cfm.unwrap()));
        let mut rc4 = Dict::new();
        rc4.add(Name::new("CFM"), Object::name("V2"));
        let mut cf = Dict::new();
        cf.add(Name::new("StdCF"), Object::Dict(std));
        cf.add(Name::new("Rc4CF"), Object::Dict(rc4));
        dict.add(Name::new("CF"), Object::Dict(cf));
        dict.add(Name::new("StmF"), Object::name(spec.stm_f));
        dict.add(Name::new("StrF"), Object::name(spec.str_f));
        if !spec.encrypt_metadata {
            dict.add(Name::new("EncryptMetadata"), Object::Bool(false));
        }
    }
    Built { dict, key }
}

fn modern_hash(r: i64, password: &[u8], salt: &[u8], user_key: &[u8]) -> Vec<u8> {
    keys::hash(r as i32, password, salt, user_key)
}

pub fn modern(r: i64, user: &str, owner: &str, p: i32) -> Built {
    let file_key: Vec<u8> = (1..=32u32).map(|i| (i * 7) as u8).collect();
    let (user, owner) = (user.as_bytes(), owner.as_bytes());
    let (u_validation, u_key_salt) = (b"uvalid01", b"ukeysalt");
    let (o_validation, o_key_salt) = (b"ovalid01", b"okeysalt");

    let mut u = modern_hash(r, user, u_validation, &[]);
    u.extend_from_slice(u_validation);
    u.extend_from_slice(u_key_salt);
    let ue = keys::wrap_key(&modern_hash(r, user, u_key_salt, &[]), &file_key);
    let mut o = modern_hash(r, owner, o_validation, &u);
    o.extend_from_slice(o_validation);
    o.extend_from_slice(o_key_salt);
    let oe = keys::wrap_key(&modern_hash(r, owner, o_key_salt, &u), &file_key);

    let mut std = Dict::new();
    std.add(Name::new("CFM"), Object::name("AESV3"));
    let mut cf = Dict::new();
    cf.add(Name::new("StdCF"), Object::Dict(std));
    let mut dict = Dict::new();
    dict.add(Name::new("Filter"), Object::name("Standard"));
    dict.add(Name::new("V"), Object::int(5));
    dict.add(Name::new("R"), Object::int(r));
    dict.add(Name::new("Length"), Object::int(256));
    dict.add(Name::new("P"), Object::int(p as i64));
    dict.add(Name::new("CF"), Object::Dict(cf));
    dict.add(Name::new("StmF"), Object::name("StdCF"));
    dict.add(Name::new("StrF"), Object::name("StdCF"));
    dict.add(Name::new("O"), hex(o));
    dict.add(Name::new("U"), hex(u));
    dict.add(Name::new("OE"), hex(oe));
    dict.add(Name::new("UE"), hex(ue));
    Built {
        dict,
        key: file_key,
    }
}

/// What a writer stores for an RC4 object (algorithm 1).
pub fn store_rc4(file_key: &[u8], number: u32, generation: u16, plain: &[u8]) -> Vec<u8> {
    rc4(&object_key(file_key, number, generation, false), plain)
}

/// What a writer stores for an AES-128 object: the IV, then the PKCS#7 padded cipher text.
pub fn store_aes128(file_key: &[u8], number: u32, generation: u16, plain: &[u8]) -> Vec<u8> {
    store_aes(&object_key(file_key, number, generation, true), plain)
}

pub fn store_aes256(file_key: &[u8], plain: &[u8]) -> Vec<u8> {
    store_aes(file_key, plain)
}

fn store_aes(key: &[u8], plain: &[u8]) -> Vec<u8> {
    let iv: Vec<u8> = (0..16u8).map(|i| 200 - i).collect();
    let mut stored = iv.clone();
    if key.len() == 16 {
        stored.extend(
            cbc::Encryptor::<Aes128>::new_from_slices(key, &iv)
                .unwrap()
                .encrypt_padded_vec::<Pkcs7>(plain),
        );
    } else {
        stored.extend(
            cbc::Encryptor::<aes::Aes256>::new_from_slices(key, &iv)
                .unwrap()
                .encrypt_padded_vec::<Pkcs7>(plain),
        );
    }
    stored
}

fn object_key(file_key: &[u8], number: u32, generation: u16, aes: bool) -> Vec<u8> {
    let mut input = file_key.to_vec();
    input.extend_from_slice(&number.to_le_bytes()[..3]);
    input.extend_from_slice(&generation.to_le_bytes());
    if aes {
        input.extend_from_slice(b"sAlT");
    }
    md5(&input)[..(file_key.len() + 5).min(16)].to_vec()
}

/// A dictionary in PDF syntax, read.
pub fn parse(text: &str) -> Dict {
    let bytes = text.as_bytes();
    match Lexer::new(bytes, 0).read_object(false).unwrap() {
        Object::Dict(dict) => dict,
        other => panic!("{other}"),
    }
}
