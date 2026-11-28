//! What the router answers with: a status, headers and a body held in memory or read from a file.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::proto::{ErrorBody, JSON_CONTENT_TYPE};
use serde::Serialize;

pub enum ResponseBody {
    Bytes(Vec<u8>),
    /// The file, positioned at the first byte to send, and how many to send.
    File(tokio::fs::File, u64),
}

pub struct Response {
    pub status: u16,
    /// Headers besides Content-Length and Connection, which the server adds.
    pub headers: Vec<(String, String)>,
    pub body: ResponseBody,
    /// Called once with whether the response was written to the client.
    pub written: Option<Box<dyn FnOnce(bool) + Send>>,
}

impl Response {
    pub fn json<T: Serialize>(status: u16, value: &T) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), JSON_CONTENT_TYPE.into())],
            body: ResponseBody::Bytes(serde_json::to_vec(value).unwrap_or_default()),
            written: None,
        }
    }

    pub fn error(status: u16, error: ErrorBody) -> Self {
        Self::json(status, &error)
    }

    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: ResponseBody::Bytes(Vec::new()),
            written: None,
        }
    }

    pub fn file(status: u16, file: tokio::fs::File, length: u64) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: ResponseBody::File(file, length),
            written: None,
        }
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn content_length(&self) -> u64 {
        match &self.body {
            ResponseBody::Bytes(bytes) => bytes.len() as u64,
            ResponseBody::File(_, length) => *length,
        }
    }
}
