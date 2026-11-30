//! The standard security handler (ISO 32000-1 7.6, ISO 32000-2 7.6 for R 6): opens an /Encrypt dictionary with a
//! password, decrypts and encrypts strings and streams, and makes the dictionary of a new file. Read: V 1 R 2 and V 2
//! R 3 (RC4), V 4 R 4 (crypt filters: RC4, AES-128, identity), V 5 R 5 and R 6 (AES-256). Written: R 4 and R 6. A
//! handler holds the file key and no state that changes, so it can be shared between threads.

use std::fmt;

use lazy_pdf_syntax::{Dict, Name, Object, PdfString, Problem, ReadError, Security};

use crate::ciphers::{BLOCK, cbc_decrypt, cbc_encrypt, md5, random, rc4};
use crate::keys;
use crate::passwords;

/// Real files define one to three crypt filters; a stream asking for one looks through the list.
const MAX_CRYPT_FILTERS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

/// What /P lets a reader do (ISO 32000-1 7.6.3.2, table 22). A request to the reader, not a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions(pub u32);

impl Permissions {
    pub const NONE: Permissions = Permissions(0);
    /// Print, at low quality when [`Permissions::PRINT_HIGH_QUALITY`] is missing.
    pub const PRINT: Permissions = Permissions(1 << 2);
    pub const MODIFY: Permissions = Permissions(1 << 3);
    pub const COPY: Permissions = Permissions(1 << 4);
    pub const ANNOTATE: Permissions = Permissions(1 << 5);
    pub const FILL_FORMS: Permissions = Permissions(1 << 8);
    pub const EXTRACT_FOR_ACCESSIBILITY: Permissions = Permissions(1 << 9);
    pub const ASSEMBLE: Permissions = Permissions(1 << 10);
    pub const PRINT_HIGH_QUALITY: Permissions = Permissions(1 << 11);
    pub const ALL: Permissions = Permissions(0xF3C);

    pub fn contains(self, other: Permissions) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Permissions {
    type Output = Permissions;

    fn bitor(self, other: Permissions) -> Permissions {
        Permissions(self.0 | other.0)
    }
}

/// The cipher a new file is encrypted with. AES-256 is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Strength {
    /// V 5, R 6 (ISO 32000-2).
    #[default]
    Aes256,
    /// V 4, R 4, the AESV2 crypt filter.
    Aes128,
}

pub struct Standard {
    dictionary: Dict,
    key: Vec<u8>,
    revision: i32,
    permission_bits: i32,
    /// The /P a reader can rely on: the file's own, or the one /Perms vouches for when the two disagree (none at all
    /// when /Perms cannot be read).
    trusted_bits: i32,
    opened_as_owner: bool,
    encrypt_metadata: bool,
    perms_mismatch: bool,
    strings: Method,
    streams: Method,
    embedded: Method,
    filters: Vec<(Vec<u8>, Method)>,
    id: Vec<u8>,
}

// The key stays out of every message.
impl fmt::Debug for Standard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Standard")
            .field("revision", &self.revision)
            .field("opened_as_owner", &self.opened_as_owner)
            .finish_non_exhaustive()
    }
}

fn unsupported(text: impl Into<String>) -> ReadError {
    ReadError::new(Problem::Unsupported, text)
}

impl Standard {
    /// The handler for `encrypt` (references followed) and the first string of the trailer's /ID, or none when
    /// `password` is neither the user's nor the owner's. No password tries the empty user password. A handler or
    /// cipher that is not supported, or values missing from the dictionary, are errors.
    pub fn open(
        encrypt: &Dict,
        first_id: &[u8],
        password: Option<&str>,
    ) -> Result<Option<Standard>, ReadError> {
        if !matches!(encrypt.get("Filter"), Some(Object::Name(n)) if n.is("Standard")) {
            return Err(unsupported(
                "The file uses a security handler other than the standard one.",
            ));
        }
        let v = number(encrypt, "V", 0);
        let r = number(encrypt, "R", 0);
        if !((matches!(v, 1 | 2 | 4) && (2..=4).contains(&r)) || (v == 5 && matches!(r, 5 | 6))) {
            return Err(unsupported(format!(
                "The encryption version {v} revision {r} is not supported."
            )));
        }

        let (strings, streams, filters) = read_filters(encrypt, v)?;
        let modern = r >= 5;
        let embedded = check_ciphers(encrypt, v, modern, strings, streams, &filters)?;

        let o = bytes(encrypt, "O")?;
        let u = bytes(encrypt, "U")?;
        let p = match encrypt.get("P") {
            Some(Object::Number(n)) => n.value() as i64 as i32,
            _ => 0,
        };
        let metadata =
            r < 4 || !matches!(encrypt.get("EncryptMetadata"), Some(Object::Bool(false)));
        let password = password.unwrap_or("");

        let (key, owner) = if modern {
            let oe = bytes(encrypt, "OE")?;
            let ue = bytes(encrypt, "UE")?;
            if o.len() < 48 || u.len() < 48 || oe.len() < 32 || ue.len() < 32 {
                return Err(ReadError::damaged(
                    "The encryption dictionary has short password values.",
                ));
            }
            match open_modern(r, password, &o, &u, &oe, &ue) {
                Some(opened) => opened,
                None => return Ok(None),
            }
        } else {
            if o.len() < 32 || u.len() < 32 {
                return Err(ReadError::damaged(
                    "The encryption dictionary has short password values.",
                ));
            }
            let length = match r {
                2 => 5,
                4 => 16,
                _ => (number(encrypt, "Length", 40) / 8).clamp(5, 16) as usize,
            };
            let uses_aes128 = filters
                .iter()
                .map(|(_, m)| *m)
                .chain([strings, streams, embedded])
                .any(|m| m == Method::Aes128);
            if length != 16 && uses_aes128 {
                return Err(unsupported("AES-128 needs a 128-bit key."));
            }
            match open_legacy(
                &passwords::legacy(password),
                &o,
                &u,
                p,
                first_id,
                r,
                length,
                metadata,
            ) {
                Some(opened) => opened,
                None => return Ok(None),
            }
        };
        // R 6 only: the /Perms of R 5 files in the wild are not reliable.
        let perms_mismatch = r == 6
            && !matches!(encrypt.get("Perms"), Some(Object::String(s)) if keys::perms_match(&key, &s.bytes, p, metadata));
        let trusted_bits = if perms_mismatch {
            match encrypt.get("Perms") {
                Some(Object::String(s)) => keys::perms_value(&key, &s.bytes).unwrap_or(0),
                _ => 0,
            }
        } else {
            p
        };
        Ok(Some(Standard {
            dictionary: encrypt.clone(),
            key,
            revision: r,
            permission_bits: p,
            trusted_bits,
            opened_as_owner: owner,
            encrypt_metadata: metadata,
            perms_mismatch,
            strings,
            streams,
            embedded,
            filters,
            id: first_id.to_vec(),
        }))
    }

    /// A handler for a new file. An empty `owner` password becomes random bytes nobody knows, so the permissions bind
    /// everyone who opens the file. `first_id` is the first string of the trailer's /ID, which
    /// [`Strength::Aes128`] mixes into the key. A save with this handler writes that string as the document's first
    /// /ID, whatever else it was given, so the file opens.
    pub fn create(
        user: &str,
        owner: &str,
        permissions: Permissions,
        strength: Strength,
        first_id: &[u8],
    ) -> Standard {
        // Bits 7, 8 and 13 to 32 are reserved and must be set (ISO 32000-1 7.6.3.2).
        let p = (0xFFFF_F0C0u32 | (permissions.0 & Permissions::ALL.0)) as i32;
        match strength {
            Strength::Aes128 => create_aes128(user, owner, p, first_id),
            Strength::Aes256 => create_aes256(user, owner, p, first_id),
        }
    }

    /// Whether the password was the owner's, so the permissions do not bind this reader.
    pub fn opened_as_owner(&self) -> bool {
        self.opened_as_owner
    }

    /// What the file's /P allows. For a reader that opened as owner these are still the file's flags.
    pub fn permissions(&self) -> Permissions {
        Permissions(self.permission_bits as u32 & Permissions::ALL.0)
    }

    /// False when the document's metadata stream is stored in the clear (R 4 and later).
    pub fn encrypt_metadata(&self) -> bool {
        self.encrypt_metadata
    }

    /// An R 6 file whose /Perms is missing or does not agree with /P and /EncryptMetadata under the file key:
    /// someone changed the permissions without the key. The file still opens; false for every other revision and for
    /// a new handler.
    pub fn perms_mismatch(&self) -> bool {
        self.perms_mismatch
    }

    fn stream_method(&self, stream: &Dict) -> Method {
        if let Some(Object::Name(kind)) = stream.get("Type")
            && (kind.is("XRef") || (kind.is("Metadata") && !self.encrypt_metadata))
        {
            return Method::Identity;
        }
        let Some(index) = crypt_filter_index(stream.get("Filter")) else {
            return match stream.get("Type") {
                Some(Object::Name(kind)) if kind.is("EmbeddedFile") => self.embedded,
                _ => self.streams,
            };
        };
        let parms = stream.get("DecodeParms").or_else(|| stream.get("DP"));
        let parms = match parms {
            Some(Object::Array(list)) => list.get(index),
            other => other,
        };
        let name: &[u8] = match parms {
            Some(Object::Dict(d)) => match d.get("Name") {
                Some(Object::Name(n)) => n.as_bytes(),
                _ => b"Identity",
            },
            _ => b"Identity",
        };
        if name == b"Identity" {
            return Method::Identity;
        }
        self.filters
            .iter()
            .rfind(|(n, _)| n == name)
            .map_or(self.streams, |(_, m)| *m)
    }

    fn decrypt(&self, method: Method, number: u32, generation: u16, data: &[u8]) -> Vec<u8> {
        match method {
            Method::Identity => data.to_vec(),
            Method::Rc4 => rc4(&self.object_key(number, generation, false), data),
            Method::Aes128 => aes_decrypt(&self.object_key(number, generation, true), data),
            Method::Aes256 => aes_decrypt(&self.key, data),
        }
    }

    fn encrypt(&self, method: Method, number: u32, generation: u16, data: &[u8]) -> Vec<u8> {
        match method {
            Method::Identity => data.to_vec(),
            Method::Rc4 => rc4(&self.object_key(number, generation, false), data),
            Method::Aes128 => aes_encrypt(&self.object_key(number, generation, true), data),
            Method::Aes256 => aes_encrypt(&self.key, data),
        }
    }

    /// Algorithm 1: the file key extended with the object and generation numbers, hashed (ISO 32000-1 7.6.2).
    fn object_key(&self, number: u32, generation: u16, aes: bool) -> Vec<u8> {
        let mut input = self.key.clone();
        input.extend_from_slice(&number.to_le_bytes()[..3]);
        input.extend_from_slice(&generation.to_le_bytes());
        if aes {
            input.extend_from_slice(b"sAlT");
        }
        md5(&input)[..(self.key.len() + 5).min(16)].to_vec()
    }
}

impl Security for Standard {
    fn dictionary(&self) -> &Dict {
        &self.dictionary
    }

    fn revision(&self) -> i32 {
        self.revision
    }

    // Only the older revisions make their key from the id.
    fn document_id(&self) -> Option<&[u8]> {
        (self.revision < 5).then_some(&self.id[..])
    }

    fn permission_flags(&self) -> Option<u32> {
        Some(self.trusted_bits as u32 & Permissions::ALL.0)
    }

    fn is_owner(&self) -> bool {
        self.opened_as_owner
    }

    fn restricts_reader(&self) -> bool {
        // A /P that was changed without the key shows as a /Perms that does not agree with it.
        !self.opened_as_owner && (self.permissions() != Permissions::ALL || self.perms_mismatch)
    }

    fn decrypt_string(&self, number: u32, generation: u16, data: &[u8]) -> Vec<u8> {
        self.decrypt(self.strings, number, generation, data)
    }

    fn decrypt_stream(&self, number: u32, generation: u16, data: &[u8], dict: &Dict) -> Vec<u8> {
        self.decrypt(self.stream_method(dict), number, generation, data)
    }

    fn encrypt_string(&self, number: u32, generation: u16, data: &[u8]) -> Vec<u8> {
        self.encrypt(self.strings, number, generation, data)
    }

    fn encrypt_stream(&self, number: u32, generation: u16, data: &[u8], dict: &Dict) -> Vec<u8> {
        self.encrypt(self.stream_method(dict), number, generation, data)
    }
}

/// Opens the file with a password: the handler an encrypted document is read with.
pub struct PasswordOpener(pub Option<String>);

impl lazy_pdf_syntax::SecurityOpener for PasswordOpener {
    fn open(
        &self,
        encrypt: &Dict,
        first_id: &[u8],
    ) -> Result<Option<std::sync::Arc<dyn Security>>, ReadError> {
        Ok(Standard::open(encrypt, first_id, self.0.as_deref())?
            .map(|s| std::sync::Arc::new(s) as std::sync::Arc<dyn Security>))
    }
}

/// The method of embedded files, after checking that every cipher in use belongs to the revision.
fn check_ciphers(
    encrypt: &Dict,
    v: i32,
    modern: bool,
    strings: Method,
    streams: Method,
    filters: &[(Vec<u8>, Method)],
) -> Result<Method, ReadError> {
    let embedded = match encrypt.get("EFF") {
        Some(name @ Object::Name(_)) if v >= 4 => named(Some(name), filters)?,
        _ => streams,
    };
    for method in filters
        .iter()
        .map(|(_, m)| *m)
        .chain([strings, streams, embedded])
    {
        if method != Method::Identity && (method == Method::Aes256) != modern {
            return Err(unsupported(
                "The crypt filter does not match the encryption revision.",
            ));
        }
    }
    Ok(embedded)
}

type Filters = Vec<(Vec<u8>, Method)>;

fn read_filters(encrypt: &Dict, v: i32) -> Result<(Method, Method, Filters), ReadError> {
    let mut filters: Filters = Vec::new();
    if v < 4 {
        return Ok((Method::Rc4, Method::Rc4, filters));
    }
    if let Some(Object::Dict(cf)) = encrypt.get("CF") {
        if cf.len() > MAX_CRYPT_FILTERS {
            return Err(unsupported("The file defines too many crypt filters."));
        }
        for (name, value) in cf.live_entries() {
            if let Object::Dict(filter) = value {
                filters.push((name.0.clone(), method_of(filter.get("CFM"))?));
            }
        }
    }
    let strings = named(encrypt.get("StrF"), &filters)?;
    let streams = named(encrypt.get("StmF"), &filters)?;
    Ok((strings, streams, filters))
}

fn method_of(cfm: Option<&Object>) -> Result<Method, ReadError> {
    let Some(Object::Name(name)) = cfm else {
        return Ok(Method::Identity);
    };
    match name.as_bytes() {
        b"None" => Ok(Method::Identity),
        b"V2" => Ok(Method::Rc4),
        b"AESV2" => Ok(Method::Aes128),
        b"AESV3" => Ok(Method::Aes256),
        other => Err(unsupported(format!(
            "The crypt filter method {} is not supported.",
            lazy_pdf_syntax::latin1(other)
        ))),
    }
}

fn named(name: Option<&Object>, filters: &[(Vec<u8>, Method)]) -> Result<Method, ReadError> {
    let Some(Object::Name(name)) = name else {
        return Ok(Method::Identity);
    };
    if name.is("Identity") {
        return Ok(Method::Identity);
    }
    filters
        .iter()
        .rfind(|(n, _)| n == name.as_bytes())
        .map(|(_, m)| *m)
        .ok_or_else(|| {
            ReadError::damaged(format!("The crypt filter {} is not defined.", name.text()))
        })
}

fn crypt_filter_index(filter: Option<&Object>) -> Option<usize> {
    match filter {
        Some(Object::Name(name)) if name.is("Crypt") => Some(0),
        Some(Object::Array(items)) => items
            .iter()
            .position(|f| matches!(f, Object::Name(n) if n.is("Crypt"))),
        _ => None,
    }
}

fn number(dict: &Dict, key: &str, fallback: i32) -> i32 {
    match dict.get(key) {
        Some(Object::Number(n)) => n.integer().map_or(fallback, |i| {
            i.clamp(i32::MIN as i64, i32::MAX as i64) as i32
        }),
        _ => fallback,
    }
}

fn bytes(dict: &Dict, key: &str) -> Result<Vec<u8>, ReadError> {
    match dict.get(key) {
        Some(Object::String(s)) => Ok(s.bytes.clone()),
        _ => Err(ReadError::damaged(format!(
            "The encryption dictionary has no /{key} string."
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn open_legacy(
    password: &[u8],
    o: &[u8],
    u: &[u8],
    p: i32,
    id: &[u8],
    r: i32,
    length: usize,
    metadata: bool,
) -> Option<(Vec<u8>, bool)> {
    let hidden = keys::user_password_from_owner(password, o, r, length);
    let key = keys::file_key(&hidden, o, p, id, r, length, metadata);
    if keys::check_user(&key, u, id, r) {
        return Some((key, true));
    }
    let key = keys::file_key(&keys::pad(password), o, p, id, r, length, metadata);
    keys::check_user(&key, u, id, r).then_some((key, false))
}

fn open_modern(
    r: i32,
    password: &str,
    o: &[u8],
    u: &[u8],
    oe: &[u8],
    ue: &[u8],
) -> Option<(Vec<u8>, bool)> {
    // PDFKit hands on the decomposed form, so files made on a Mac can need it.
    let prepared = passwords::prepare(password);
    let decomposed = passwords::decompose(password);
    keys::open_file_key(r, &prepared, o, u, oe, ue).or_else(|| {
        (decomposed != prepared)
            .then(|| keys::open_file_key(r, &decomposed, o, u, oe, ue))
            .flatten()
    })
}

// The IV is the first 16 bytes. A bad padding tail is kept rather than rejected, as the files in the wild have them;
// a trailing partial block is dropped.
fn aes_decrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
    let body = data.len().saturating_sub(BLOCK) & !(BLOCK - 1);
    if body == 0 {
        return Vec::new();
    }
    let Some(mut plain) = cbc_decrypt(key, &data[..BLOCK], &data[BLOCK..BLOCK + body]) else {
        return Vec::new();
    };
    if let Some(&last) = plain.last()
        && (1..=BLOCK as u8).contains(&last)
        && plain.len() >= last as usize
        && plain[plain.len() - last as usize..]
            .iter()
            .all(|&b| b == last)
    {
        plain.truncate(plain.len() - last as usize);
    }
    plain
}

fn aes_encrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut iv = [0u8; BLOCK];
    random(&mut iv);
    let mut stored = iv.to_vec();
    stored.extend(cbc_encrypt(key, &iv, data, true).unwrap_or_default());
    stored
}

fn random_bytes(length: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; length];
    random(&mut bytes);
    bytes
}

fn hex(bytes: Vec<u8>) -> Object {
    Object::String(PdfString { bytes, hex: true })
}

fn create_aes256(user: &str, owner: &str, p: i32, id: &[u8]) -> Standard {
    let user = passwords::prepare(user);
    let mut owner = passwords::prepare(owner);
    let file_key = random_bytes(32);
    let user_validation = random_bytes(8);
    let user_key_salt = random_bytes(8);
    let owner_validation = random_bytes(8);
    let owner_key_salt = random_bytes(8);
    if owner.is_empty() {
        owner = random_bytes(32);
    }

    let mut u = keys::hash(6, &user, &user_validation, &[]);
    u.extend_from_slice(&user_validation);
    u.extend_from_slice(&user_key_salt);
    let ue = keys::wrap_key(&keys::hash(6, &user, &user_key_salt, &[]), &file_key);
    // The owner values are hashed together with the whole of /U.
    let mut o = keys::hash(6, &owner, &owner_validation, &u);
    o.extend_from_slice(&owner_validation);
    o.extend_from_slice(&owner_key_salt);
    let oe = keys::wrap_key(&keys::hash(6, &owner, &owner_key_salt, &u), &file_key);
    let filler: [u8; 4] = random_bytes(4).try_into().unwrap_or_default();
    let perms = keys::perms(&file_key, p, filler);

    let mut dictionary = standard_dictionary(5, 6, 256, p, o, u, "AESV3", 32);
    dictionary.add(Name::new("OE"), hex(oe));
    dictionary.add(Name::new("UE"), hex(ue));
    dictionary.add(Name::new("Perms"), hex(perms));
    dictionary.add(Name::new("EncryptMetadata"), Object::Bool(true));
    new_handler(dictionary, file_key, 6, p, Method::Aes256, id)
}

fn create_aes128(user: &str, owner: &str, p: i32, id: &[u8]) -> Standard {
    let user = passwords::legacy(user);
    let mut owner = passwords::legacy(owner);
    if owner.is_empty() {
        owner = random_bytes(16);
    }

    let o = keys::owner_value(&owner, &user, 4, 16);
    let key = keys::file_key(&keys::pad(&user), &o, p, id, 4, 16, true);
    // Only the first 16 bytes of /U are checked; the readers fill the rest with anything.
    let mut u = keys::user_value(&key, id, 4);
    u.truncate(16);
    u.extend_from_slice(&[0; 16]);

    let dictionary = standard_dictionary(4, 4, 128, p, o, u, "AESV2", 16);
    new_handler(dictionary, key, 4, p, Method::Aes128, id)
}

fn new_handler(
    dictionary: Dict,
    key: Vec<u8>,
    revision: i32,
    p: i32,
    method: Method,
    id: &[u8],
) -> Standard {
    Standard {
        dictionary,
        key,
        revision,
        permission_bits: p,
        trusted_bits: p,
        opened_as_owner: true,
        encrypt_metadata: true,
        perms_mismatch: false,
        strings: method,
        streams: method,
        embedded: method,
        filters: vec![(b"StdCF".to_vec(), method)],
        id: id.to_vec(),
    }
}

#[allow(clippy::too_many_arguments)]
fn standard_dictionary(
    v: i64,
    r: i64,
    bits: i64,
    p: i32,
    o: Vec<u8>,
    u: Vec<u8>,
    method: &str,
    key_bytes: i64,
) -> Dict {
    let mut filter = Dict::new();
    filter.add(Name::new("CFM"), Object::name(method));
    filter.add(Name::new("AuthEvent"), Object::name("DocOpen"));
    filter.add(Name::new("Length"), Object::int(key_bytes));
    let mut cf = Dict::new();
    cf.add(Name::new("StdCF"), Object::Dict(filter));

    let mut dictionary = Dict::new();
    dictionary.add(Name::new("Filter"), Object::name("Standard"));
    dictionary.add(Name::new("V"), Object::int(v));
    dictionary.add(Name::new("R"), Object::int(r));
    dictionary.add(Name::new("Length"), Object::int(bits));
    dictionary.add(Name::new("CF"), Object::Dict(cf));
    dictionary.add(Name::new("StmF"), Object::name("StdCF"));
    dictionary.add(Name::new("StrF"), Object::name("StdCF"));
    dictionary.add(Name::new("O"), hex(o));
    dictionary.add(Name::new("U"), hex(u));
    dictionary.add(Name::new("P"), Object::int(p as i64));
    dictionary
}
