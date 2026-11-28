//! The ciphers the handler uses, on RustCrypto. Keys of the wrong size give none instead of a panic.

use aes::{Aes128, Aes256};
use cipher::block_padding::{NoPadding, Pkcs7};
use cipher::{
    BlockCipherDecrypt, BlockCipherEncrypt, BlockModeDecrypt, BlockModeEncrypt, KeyInit, KeyIvInit,
    StreamCipher,
};
use md5::{Digest as _, Md5};

pub const BLOCK: usize = 16;

pub fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

pub fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    if let Ok(mut cipher) = rc4::Rc4::new_from_slice(key) {
        cipher.apply_keystream(&mut out);
    }
    out
}

/// CBC without padding; `data` is a whole number of blocks and `key` 16 or 32 bytes.
pub fn cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    match key.len() {
        16 => cbc::Decryptor::<Aes128>::new_from_slices(key, iv)
            .ok()?
            .decrypt_padded_vec::<NoPadding>(data)
            .ok(),
        32 => cbc::Decryptor::<Aes256>::new_from_slices(key, iv)
            .ok()?
            .decrypt_padded_vec::<NoPadding>(data)
            .ok(),
        _ => None,
    }
}

/// CBC with PKCS#7 padding (`pad`) or, for a whole number of blocks, without.
pub fn cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8], pad: bool) -> Option<Vec<u8>> {
    if !pad && !data.len().is_multiple_of(BLOCK) {
        return None;
    }
    match (key.len(), pad) {
        (16, true) => Some(
            cbc::Encryptor::<Aes128>::new_from_slices(key, iv)
                .ok()?
                .encrypt_padded_vec::<Pkcs7>(data),
        ),
        (16, false) => Some(
            cbc::Encryptor::<Aes128>::new_from_slices(key, iv)
                .ok()?
                .encrypt_padded_vec::<NoPadding>(data),
        ),
        (32, true) => Some(
            cbc::Encryptor::<Aes256>::new_from_slices(key, iv)
                .ok()?
                .encrypt_padded_vec::<Pkcs7>(data),
        ),
        (32, false) => Some(
            cbc::Encryptor::<Aes256>::new_from_slices(key, iv)
                .ok()?
                .encrypt_padded_vec::<NoPadding>(data),
        ),
        _ => None,
    }
}

/// One block under AES-256, no chaining (the /Perms value).
pub fn ecb256_encrypt(key: &[u8], block: &[u8; 16]) -> Option<[u8; 16]> {
    let cipher = Aes256::new_from_slice(key).ok()?;
    let mut out = (*block).into();
    cipher.encrypt_block(&mut out);
    Some(out.into())
}

pub fn ecb256_decrypt(key: &[u8], block: &[u8]) -> Option<[u8; 16]> {
    let cipher = Aes256::new_from_slice(key).ok()?;
    let mut out = <[u8; 16]>::try_from(block).ok()?.into();
    cipher.decrypt_block(&mut out);
    Some(out.into())
}

pub fn random(out: &mut [u8]) {
    // The system's generator failing leaves nothing to fall back on, and a file must not be locked with a key that is
    // not random.
    getrandom::fill(out).expect("the system has no random bytes");
}
