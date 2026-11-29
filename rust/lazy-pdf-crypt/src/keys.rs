//! The password and key algorithms of the standard security handler (ISO 32000-1 7.6.3, ISO 32000-2 7.6.4).

use sha2::{Digest as _, Sha256, Sha384, Sha512};

use crate::ciphers::{cbc_decrypt, cbc_encrypt, ecb256_decrypt, ecb256_encrypt, md5, rc4};

const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

// R 2 to 4

/// The password cut or filled up to 32 bytes with the standard padding (algorithm 2, step a).
pub fn pad(password: &[u8]) -> [u8; 32] {
    let mut padded = [0u8; 32];
    let length = password.len().min(32);
    padded[..length].copy_from_slice(&password[..length]);
    padded[length..].copy_from_slice(&PADDING[..32 - length]);
    padded
}

/// Algorithm 2: the file key from a padded user password. `o` is at least 32 bytes and `length` 5 to 16.
pub fn file_key(
    padded_user: &[u8],
    o: &[u8],
    p: i32,
    id: &[u8],
    revision: i32,
    length: usize,
    encrypt_metadata: bool,
) -> Vec<u8> {
    let mut input = Vec::with_capacity(72 + id.len());
    input.extend_from_slice(padded_user);
    input.extend_from_slice(&o[..32]);
    input.extend_from_slice(&p.to_le_bytes());
    input.extend_from_slice(id);
    if revision >= 4 && !encrypt_metadata {
        input.extend_from_slice(&[0xFF; 4]);
    }
    let mut hash = md5(&input);
    if revision >= 3 {
        for _ in 0..50 {
            hash = md5(&hash[..length]);
        }
    }
    hash[..length].to_vec()
}

/// Algorithms 4 and 5: the value /U holds, 32 bytes for R 2; for R 3 and later the first 16 are the check and the rest
/// is filler.
pub fn user_value(key: &[u8], id: &[u8], revision: i32) -> Vec<u8> {
    if revision == 2 {
        return rc4(key, &PADDING);
    }
    let mut input = PADDING.to_vec();
    input.extend_from_slice(id);
    rounds_up(key, rc4(key, &md5(&input)))
}

/// Algorithm 6: whether the key is the one /U was made from. `u` is at least 32 bytes.
pub fn check_user(key: &[u8], u: &[u8], id: &[u8], revision: i32) -> bool {
    let count = if revision == 2 { 32 } else { 16 };
    user_value(key, id, revision)[..count] == u[..count]
}

fn owner_key(owner: &[u8], revision: i32, length: usize) -> Vec<u8> {
    let mut hash = md5(&pad(owner));
    if revision >= 3 {
        for _ in 0..50 {
            hash = md5(&hash);
        }
    }
    hash[..length].to_vec()
}

/// Algorithm 7, first half: the padded user password hidden in /O, recovered with an owner password.
pub fn user_password_from_owner(owner: &[u8], o: &[u8], revision: i32, length: usize) -> Vec<u8> {
    let key = owner_key(owner, revision, length);
    if revision == 2 {
        rc4(&key, &o[..32])
    } else {
        rounds_down(&key, o[..32].to_vec())
    }
}

/// Algorithm 3: /O from the owner and user passwords.
pub fn owner_value(owner: &[u8], user: &[u8], revision: i32, length: usize) -> Vec<u8> {
    let key = owner_key(owner, revision, length);
    let value = rc4(&key, &pad(user));
    if revision == 2 {
        value
    } else {
        rounds_up(&key, value)
    }
}

// RC4 passes 1 to 19 with the key xored by the pass number, for encrypting.
fn rounds_up(key: &[u8], mut data: Vec<u8>) -> Vec<u8> {
    for i in 1..=19 {
        data = rc4(&xored(key, i), &data);
    }
    data
}

// The same passes from 19 down to 0, for decrypting what rounds_up made (pass 0 is the plain key).
fn rounds_down(key: &[u8], mut data: Vec<u8>) -> Vec<u8> {
    for i in (0..=19).rev() {
        data = rc4(&xored(key, i), &data);
    }
    data
}

fn xored(key: &[u8], value: u8) -> Vec<u8> {
    key.iter().map(|b| b ^ value).collect()
}

// R 5 and 6

/// The hash of algorithm 2.A: SHA-256 alone for R 5, algorithm 2.B for R 6.
pub fn hash(revision: i32, password: &[u8], salt: &[u8], user_key: &[u8]) -> Vec<u8> {
    if revision == 5 {
        return sha256(&[password, salt, user_key]).to_vec();
    }
    hash_2b(password, salt, user_key)
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize().into()
}

/// Algorithm 2.B of ISO 32000-2: K = SHA-256(password, salt, user key), then rounds of E = AES-128-CBC over 64 copies
/// of (password, K, user key) keyed with K's first 16 bytes and IV from its next 16, and K = SHA-256, 384 or 512 of E
/// by E's first 16 bytes summed modulo 3. At least 64 rounds, then on while E's last byte is above the round number
/// minus 32. The user key is the 48-byte /U for the owner password, else empty.
fn hash_2b(password: &[u8], salt: &[u8], user_key: &[u8]) -> Vec<u8> {
    let mut k = sha256(&[password, salt, user_key]).to_vec();
    let mut e: Vec<u8> = Vec::new();
    let mut round = 0usize;
    while round < 64 || e.last().is_some_and(|&last| last as usize > round - 32) {
        let mut part = Vec::with_capacity(password.len() + k.len() + user_key.len());
        part.extend_from_slice(password);
        part.extend_from_slice(&k);
        part.extend_from_slice(user_key);
        let k1 = part.repeat(64);
        e = cbc_encrypt(&k[..16], &k[16..32], &k1, false).unwrap_or_default();
        let sum: usize = e.iter().take(16).map(|&b| b as usize).sum();
        k = match sum % 3 {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        round += 1;
    }
    k.truncate(32);
    k
}

/// Algorithm 2.A: the file key when the password is the owner's (checked first) or the user's, else none. The flag
/// says which. `o` and `u` are at least 48 bytes, `oe` and `ue` 32.
pub fn open_file_key(
    revision: i32,
    password: &[u8],
    o: &[u8],
    u: &[u8],
    oe: &[u8],
    ue: &[u8],
) -> Option<(Vec<u8>, bool)> {
    let user_bytes = &u[..48];
    if hash(revision, password, &o[32..40], user_bytes) == o[..32] {
        let key = hash(revision, password, &o[40..48], user_bytes);
        return unwrap_key(&key, oe).map(|k| (k, true));
    }
    if hash(revision, password, &u[32..40], &[]) == u[..32] {
        let key = hash(revision, password, &u[40..48], &[]);
        return unwrap_key(&key, ue).map(|k| (k, false));
    }
    None
}

fn unwrap_key(key: &[u8], wrapped: &[u8]) -> Option<Vec<u8>> {
    cbc_decrypt(key, &[0; 16], &wrapped[..32])
}

/// /UE and /OE: the file key under a key made from a password, zero IV and no padding.
pub fn wrap_key(key: &[u8], file_key: &[u8]) -> Vec<u8> {
    cbc_encrypt(key, &[0; 16], file_key, false).unwrap_or_default()
}

/// Algorithm 2.A step on /Perms: decrypts it and compares /P, the metadata flag and the "adb" marker.
pub fn perms_match(file_key: &[u8], perms: &[u8], p: i32, encrypt_metadata: bool) -> bool {
    if perms.len() < 16 {
        return false;
    }
    let Some(block) = ecb256_decrypt(file_key, &perms[..16]) else {
        return false;
    };
    i32::from_le_bytes([block[0], block[1], block[2], block[3]]) == p
        && block[8] == if encrypt_metadata { b'T' } else { b'F' }
        && &block[9..12] == b"adb"
}

/// The permissions /Perms holds under the file key, the ones the key vouches for; none when it cannot be read.
pub fn perms_value(file_key: &[u8], perms: &[u8]) -> Option<i32> {
    if perms.len() < 16 {
        return None;
    }
    let block = ecb256_decrypt(file_key, &perms[..16])?;
    (&block[9..12] == b"adb").then(|| i32::from_le_bytes([block[0], block[1], block[2], block[3]]))
}

/// Algorithm 10: /Perms, the permissions and the metadata flag under the file key, so a changed /P is noticed.
pub fn perms(file_key: &[u8], p: i32, filler: [u8; 4]) -> Vec<u8> {
    let mut block = [0u8; 16];
    block[..4].copy_from_slice(&p.to_le_bytes());
    block[4..8].fill(0xFF);
    block[8..12].copy_from_slice(b"Tadb");
    block[12..].copy_from_slice(&filler);
    ecb256_encrypt(file_key, &block).map_or_else(Vec::new, |b| b.to_vec())
}
