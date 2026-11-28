//! Lazy Send's wire protocol, version 1: constants, messages and error codes.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const SERVICE_NAME: &str = "lazysend";
pub const SERVICE_TYPE: &str = "_lazysend._tcp";
pub const DEFAULT_PORT: u16 = 52734;

pub const HEALTH_PATH: &str = "/v1/health";
pub const PAIR_PATH: &str = "/v1/pair";
pub const HELLO_PATH: &str = "/v1/hello";
pub const DEVICE_SELF_PATH: &str = "/v1/devices/self";
pub const ITEMS_PATH: &str = "/v1/items";
pub const ITEMS_PREFIX: &str = "/v1/items/";
pub const GALLERY_CHECK_PATH: &str = "/v1/gallery/check";
pub const OUTBOX_PATH: &str = "/v1/outbox";
pub const OUTBOX_PREFIX: &str = "/v1/outbox/";

pub const DEVICE_ID_HEADER: &str = "X-Device-Id";
pub const OFFSET_HEADER: &str = "X-Offset";
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";

pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_SMALL_BODY_BYTES: u64 = 8192;
pub const MAX_ITEM_BODY_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
pub const MAX_URL_LENGTH: usize = 8192;
pub const MAX_GALLERY_CHECK_BODY_BYTES: u64 = 512 * 1024;
pub const MAX_GALLERY_CHECK_IDS: usize = 1000;
pub const MAX_SOURCE_ID_LENGTH: usize = 256;
pub const MAX_CHUNK_BYTES: u64 = 64 * 1024 * 1024;
pub const MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_OUTBOX_WAIT_SECONDS: u64 = 25;
pub const MAX_OUTBOX_ITEMS_PER_REPLY: usize = 100;
pub const MAX_OUTBOX_INLINE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_OUTBOX_ITEMS_PER_DEVICE: usize = 1000;
pub const MAX_DEVICES: usize = 16;
pub const SECRET_BYTES: usize = 32;
/// An outbox item queued longer ago than this is listed without its clip flag.
pub const CLIP_MAX_AGE_MS: i64 = 5 * 60 * 1000;
pub const DONE_KEPT_MS: i64 = 24 * 60 * 60 * 1000;
pub const PART_KEPT_MS: i64 = 7 * DONE_KEPT_MS;

pub mod code {
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const PAIRING_CLOSED: &str = "pairingClosed";
    pub const TOKEN_INVALID: &str = "tokenInvalid";
    pub const TOKEN_EXPIRED: &str = "tokenExpired";
    pub const TOKEN_USED: &str = "tokenUsed";
    pub const DECLINED: &str = "declined";
    pub const TOO_MANY_DEVICES: &str = "tooManyDevices";
    pub const TOO_LARGE: &str = "tooLarge";
    pub const RATE_LIMITED: &str = "rateLimited";
    pub const NOT_FOUND: &str = "notFound";
    pub const METHOD_NOT_ALLOWED: &str = "methodNotAllowed";
    pub const BAD_REQUEST: &str = "badRequest";
    pub const LENGTH_REQUIRED: &str = "lengthRequired";
    pub const BUSY: &str = "busy";
    pub const OFFSET_MISMATCH: &str = "offsetMismatch";
    pub const HASH_MISMATCH: &str = "hashMismatch";
    pub const DISK_FULL: &str = "diskFull";
    pub const RANGE_NOT_SATISFIABLE: &str = "rangeNotSatisfiable";
    pub const CHANGED: &str = "changed";
    pub const SERVER_ERROR: &str = "serverError";
}

/// What went wrong, for the guest: a stable code and a sentence to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
}

impl ErrorBody {
    fn new(error: &str, message: &str) -> Self {
        Self {
            error: error.into(),
            message: message.into(),
            offset: None,
        }
    }

    pub fn unauthorized() -> Self {
        Self::new(
            code::UNAUTHORIZED,
            "This computer no longer recognizes this phone. Pair it again.",
        )
    }

    pub fn pairing_closed() -> Self {
        Self::new(
            code::PAIRING_CLOSED,
            "Pairing is not open on this computer. Choose Pair a phone there and scan the new code.",
        )
    }

    pub fn token_invalid() -> Self {
        Self::new(
            code::TOKEN_INVALID,
            "This pairing code is not valid. Scan the code shown on the computer again.",
        )
    }

    pub fn token_expired() -> Self {
        Self::new(
            code::TOKEN_EXPIRED,
            "This pairing code has expired. Show a new code on the computer.",
        )
    }

    pub fn token_used() -> Self {
        Self::new(
            code::TOKEN_USED,
            "This pairing code was already used. Show a new code on the computer.",
        )
    }

    pub fn declined() -> Self {
        Self::new(code::DECLINED, "Pairing was declined on the computer.")
    }

    pub fn too_many_devices() -> Self {
        Self::new(
            code::TOO_MANY_DEVICES,
            &format!(
                "This computer is paired with {MAX_DEVICES} phones already. Remove one there first."
            ),
        )
    }

    pub fn too_large() -> Self {
        Self::new(
            code::TOO_LARGE,
            "The request is larger than this computer takes.",
        )
    }

    pub fn rate_limited() -> Self {
        Self::new(
            code::RATE_LIMITED,
            "Too many attempts. Wait a minute, then try again.",
        )
    }

    pub fn not_found() -> Self {
        Self::new(code::NOT_FOUND, "Not found.")
    }

    pub fn method_not_allowed() -> Self {
        Self::new(
            code::METHOD_NOT_ALLOWED,
            "This address does not take that request.",
        )
    }

    pub fn bad_request() -> Self {
        Self::new(code::BAD_REQUEST, "The request was not understood.")
    }

    pub fn length_required() -> Self {
        Self::new(
            code::LENGTH_REQUIRED,
            "The request must say how long it is (Content-Length).",
        )
    }

    pub fn busy() -> Self {
        Self::new(
            code::BUSY,
            "This file is still being received. Try again in a moment.",
        )
    }

    pub fn hash_mismatch() -> Self {
        Self::new(
            code::HASH_MISMATCH,
            "The file arrived damaged. Send it again from the start.",
        )
    }

    pub fn disk_full() -> Self {
        Self::new(
            code::DISK_FULL,
            "This computer is almost out of disk space.",
        )
    }

    pub fn range_not_satisfiable() -> Self {
        Self::new(
            code::RANGE_NOT_SATISFIABLE,
            "That part of the file is not available.",
        )
    }

    pub fn changed() -> Self {
        Self::new(
            code::CHANGED,
            "The file changed on the computer after it was queued.",
        )
    }

    pub fn server_error() -> Self {
        Self::new(code::SERVER_ERROR, "The computer could not store this.")
    }

    pub fn offset_mismatch(offset: u64) -> Self {
        Self {
            offset: Some(offset as i64),
            ..Self::new(
                code::OFFSET_MISMATCH,
                "The file is not at that offset here. Continue from the offset given.",
            )
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PairRequest {
    pub token: String,
    pub phone_id: String,
    pub phone_name: String,
    pub platform: String,
    pub app_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResponse {
    pub protocol_version: u32,
    pub desktop_id: String,
    pub desktop_name: String,
    pub device_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub service: String,
    pub protocol_version: u32,
    pub paired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResponse {
    pub protocol_version: u32,
    pub desktop_id: String,
    pub desktop_name: String,
    pub max_chunk_bytes: i64,
    #[serde(default)]
    pub addresses: Vec<String>,
}

pub const KIND_TEXT: &str = "text";
pub const KIND_LINK: &str = "link";
pub const KIND_FILE: &str = "file";

/// The body of `POST /v1/items`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ItemRequest {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<bool>,
}

/// The answer to a file's `POST /v1/items` and to `GET /v1/items/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemState {
    pub id: String,
    pub offset: u64,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GalleryCheckRequest {
    #[serde(default)]
    pub ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GalleryCheckResponse {
    pub missing: Vec<String>,
}

/// An entry of `GET /v1/outbox`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEntry {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboxResponse {
    pub items: Vec<OutboxEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<bool>,
}

/// A phone's, computer's or item's id: 8 to 64 letters, digits, `-` and `_`, so it is safe as a file name.
pub fn is_valid_id(id: &str) -> bool {
    lazy_link::is_valid_id(id)
}

/// A sender's id for one send: 16 to 64 of the characters an id has.
pub fn is_valid_send_id(send_id: &str) -> bool {
    send_id.len() >= 16 && is_valid_id(send_id)
}

pub fn is_valid_source_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_SOURCE_ID_LENGTH
        && !id.chars().any(char::is_control)
}

/// Whether a link may be queued or stored: an absolute http or https address.
pub fn is_acceptable_url(url: &str) -> bool {
    if url.is_empty() || url.chars().count() > MAX_URL_LENGTH {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    host_end > 0 && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A phone's name as the host shows it: no control characters, at most 128 UTF-8 bytes, trimmed.
pub fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        let v = c as u32;
        if v < 0x20 || (0x7F..=0x9F).contains(&v) {
            continue;
        }
        if out.len() + c.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        out.push(c);
    }
    out.trim().to_string()
}

fn random16() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the system has no random source");
    bytes
}

/// A fresh item or computer id: 32 hex digits.
pub fn new_id() -> String {
    hex(&random16())
}

/// A fresh send id: 22 base64url characters from 16 random bytes.
pub fn new_send_id() -> String {
    base64url(&random16())
}

pub fn base64url(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// The bytes of base64url text without padding; `None` for anything else.
pub fn decode_base64url(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}
