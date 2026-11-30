//! One host at one address, over TLS pinned to its key: the other side of the router. Every call
//! is a connection of its own, as the host closes after each answer. A client made without a pin
//! trusts what it meets and keeps the fingerprint in `seen`; it is only for the first contact of a
//! pairing by short code, and the fingerprint it saw becomes the pin of every client after it.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::proto::{self, ErrorBody, ItemRequest, ItemState};
use lazy_link::tls::{Seen, connect_tcp, first_contact_config, pinned_config};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const HELLO_TIMEOUT: Duration = Duration::from_secs(4);
// The host waits for a person to answer for up to 120 seconds.
const PAIR_TIMEOUT: Duration = Duration::from_secs(130);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(300);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CONTINUE_WAIT: Duration = Duration::from_secs(1);
const MAX_HEAD: usize = 64 * 1024;
const MAX_ANSWER: u64 = 16 * 1024 * 1024;

/// The id and secret this device presents to a host it is paired with.
#[derive(Debug, Clone)]
pub struct Credentials {
    pub device_id: String,
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    /// The network failed: no answer, a reset, a timeout.
    #[error("{0}")]
    Io(String),
    /// A file of this device could not be read (gone, changed, not allowed). Asking again will not help.
    #[error("{0}")]
    Local(String),
    /// This device is out of room for what the host sent. The item stays queued.
    #[error("{0}")]
    DiskFull(String),
    /// The receive folder cannot be made or opened (a drive that is not there). The item stays queued.
    #[error("{0}")]
    FolderUnusable(String),
    /// The host refused: its status, error code, the sentence to show and, for `offsetMismatch`, where to continue.
    #[error("{message}")]
    Refused {
        status: u16,
        code: String,
        message: String,
        offset: Option<i64>,
    },
}

impl LinkError {
    fn io(e: impl std::fmt::Display) -> Self {
        Self::Io(e.to_string())
    }

    fn unreadable(status: u16) -> Self {
        Self::Refused {
            status,
            code: "badResponse".into(),
            message: "The computer sent an answer this app could not read.".into(),
            offset: None,
        }
    }

    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Refused { code, .. } => Some(code),
            Self::Io(_) | Self::Local(_) | Self::DiskFull(_) | Self::FolderUnusable(_) => None,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Refused { status, .. } => Some(*status),
            Self::Io(_) | Self::Local(_) | Self::DiskFull(_) | Self::FolderUnusable(_) => None,
        }
    }

    /// The host asks for a pause (rate limit) or is still finishing the previous request for the file.
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Refused { status, code, .. }
            if *status == 429 || code == proto::code::BUSY || code == proto::code::RATE_LIMITED)
    }

    /// Worth trying again later: the network failed or the host asks for a pause.
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Io(_)) || self.is_busy()
    }
}

struct Head {
    status: u16,
    headers: Vec<(String, String)>,
    /// Bytes of the body that arrived with the head.
    rest: Vec<u8>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn content_length(&self) -> Option<u64> {
        self.header("Content-Length")?.trim().parse().ok()
    }
}

/// A file of the host's outbox being read.
pub struct Download {
    stream: TlsStream<TcpStream>,
    prefix: Vec<u8>,
    prefix_used: usize,
    remaining: u64,
    pub status: u16,
    /// The whole file's length, `None` when the host did not say.
    pub size: Option<u64>,
}

impl Download {
    /// Up to `buf.len()` bytes; 0 at the end of the file or when the connection ended early.
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize, LinkError> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let limit = buf
            .len()
            .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        let count = if self.prefix_used < self.prefix.len() {
            let n = limit.min(self.prefix.len() - self.prefix_used);
            buf[..n].copy_from_slice(&self.prefix[self.prefix_used..self.prefix_used + n]);
            self.prefix_used += n;
            n
        } else {
            match tokio::time::timeout(REQUEST_TIMEOUT, self.stream.read(&mut buf[..limit])).await {
                Ok(read) => read.map_err(LinkError::io)?,
                Err(_) => return Err(LinkError::io("the computer stopped sending")),
            }
        };
        self.remaining -= count as u64;
        Ok(count)
    }
}

pub struct LinkClient {
    host: String,
    port: u16,
    config: Arc<ClientConfig>,
    seen: Seen,
    credentials: Option<Credentials>,
}

impl LinkClient {
    /// A client for `host` (an address or a name) pinned to `pin`, or trusting what it meets when
    /// there is none.
    pub fn new(
        host: &str,
        port: u16,
        pin: Option<[u8; 32]>,
        credentials: Option<Credentials>,
    ) -> Result<Self, LinkError> {
        // A connection that trusts what it meets must not carry a secret.
        if pin.is_none() && credentials.is_some() {
            return Err(LinkError::Io(
                "a client without a pinned key cannot carry credentials".into(),
            ));
        }
        let (config, seen) = match pin {
            Some(pin) => pinned_config(pin),
            None => first_contact_config(),
        }
        .map_err(LinkError::io)?;
        Ok(Self {
            host: host.into(),
            port,
            config: Arc::new(config),
            seen,
            credentials,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The fingerprint of the certificate the last connection met.
    pub fn seen(&self) -> Option<[u8; 32]> {
        *self.seen.lock().unwrap()
    }

    async fn connect(&self) -> Result<TlsStream<TcpStream>, LinkError> {
        let tcp = connect_tcp(&self.host, self.port)
            .await
            .map_err(LinkError::io)?;
        let _ = tcp.set_nodelay(true);
        let name = ServerName::try_from(self.host.clone()).map_err(LinkError::io)?;
        match tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            TlsConnector::from(self.config.clone()).connect(name, tcp),
        )
        .await
        {
            Ok(tls) => tls.map_err(LinkError::io),
            Err(_) => Err(LinkError::io("the TLS handshake timed out")),
        }
    }

    fn request_head(
        &self,
        method: &str,
        target: &str,
        authenticated: bool,
        extra: &[(&str, String)],
        length: Option<usize>,
    ) -> Vec<u8> {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let mut text = format!(
            "{method} {target} HTTP/1.1\r\nHost: {host}:{}\r\n",
            self.port
        );
        if let (true, Some(c)) = (authenticated, &self.credentials) {
            text.push_str(&format!(
                "{}: {}\r\nAuthorization: Bearer {}\r\n",
                proto::DEVICE_ID_HEADER,
                c.device_id,
                c.secret
            ));
        }
        for (name, value) in extra {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        if let Some(length) = length {
            text.push_str(&format!("Content-Length: {length}\r\n"));
        }
        text.push_str("Connection: close\r\n\r\n");
        text.into_bytes()
    }

    async fn read_head(stream: &mut TlsStream<TcpStream>) -> Result<Head, LinkError> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                let text = String::from_utf8_lossy(&buffer[..end]).into_owned();
                let mut lines = text.split("\r\n");
                let status = lines
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .and_then(|s| s.parse::<u16>().ok())
                    .ok_or_else(|| LinkError::unreadable(0))?;
                let headers = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
                    .collect();
                return Ok(Head {
                    status,
                    headers,
                    rest: buffer[end + 4..].to_vec(),
                });
            }
            if buffer.len() > MAX_HEAD {
                return Err(LinkError::unreadable(0));
            }
            let n = stream.read(&mut chunk).await.map_err(LinkError::io)?;
            if n == 0 {
                return Err(LinkError::io("the computer closed the connection"));
            }
            buffer.extend_from_slice(&chunk[..n]);
        }
    }

    async fn read_body(
        stream: &mut TlsStream<TcpStream>,
        head: &mut Head,
    ) -> Result<Vec<u8>, LinkError> {
        let mut body = std::mem::take(&mut head.rest);
        let want = head.content_length();
        if want.is_some_and(|w| w > MAX_ANSWER) {
            return Err(LinkError::unreadable(head.status));
        }
        let mut chunk = [0u8; 16 * 1024];
        while want.is_none_or(|w| (body.len() as u64) < w) {
            let n = stream.read(&mut chunk).await.map_err(LinkError::io)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
            if body.len() as u64 > MAX_ANSWER {
                return Err(LinkError::unreadable(head.status));
            }
        }
        if want.is_some_and(|w| (body.len() as u64) < w) {
            return Err(LinkError::io("the computer closed the connection early"));
        }
        Ok(body)
    }

    fn refusal(head: &Head, body: &[u8]) -> LinkError {
        let error: Option<ErrorBody> = serde_json::from_slice(body).ok();
        let status = head.status;
        match error {
            Some(e) if !e.error.is_empty() => LinkError::Refused {
                status,
                code: e.error,
                message: if e.message.is_empty() {
                    format!("The computer answered {status}.")
                } else {
                    e.message
                },
                offset: e.offset,
            },
            _ => LinkError::Refused {
                status,
                code: format!("http{status}"),
                message: format!("The computer answered {status}."),
                offset: None,
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn exchange(
        &self,
        method: &str,
        target: &str,
        authenticated: bool,
        extra: &[(&str, String)],
        body: Option<&[u8]>,
        expect_continue: bool,
        timeout: Duration,
    ) -> Result<(Head, Vec<u8>), LinkError> {
        let run = async {
            let mut stream = self.connect().await?;
            let mut extra = extra.to_vec();
            if expect_continue {
                // Asks the host to say yes or no before the bytes go, so a refusal is not lost to a reset.
                extra.push(("Expect", "100-continue".into()));
            }
            let head =
                self.request_head(method, target, authenticated, &extra, body.map(<[u8]>::len));
            stream.write_all(&head).await.map_err(LinkError::io)?;
            let mut early = None;
            if expect_continue {
                // A host that does not answer within a second gets the body anyway.
                if let Ok(answer) =
                    tokio::time::timeout(CONTINUE_WAIT, Self::read_head(&mut stream)).await
                {
                    let answer = answer?;
                    if answer.status != 100 {
                        early = Some(answer);
                    }
                }
            }
            let mut reply = match early {
                Some(answer) => answer,
                None => {
                    if let Some(body) = body {
                        stream.write_all(body).await.map_err(LinkError::io)?;
                    }
                    stream.flush().await.map_err(LinkError::io)?;
                    let mut answer = Self::read_head(&mut stream).await?;
                    while answer.status == 100 {
                        answer = Self::read_head(&mut stream).await?;
                    }
                    answer
                }
            };
            let data = Self::read_body(&mut stream, &mut reply).await?;
            Ok::<_, LinkError>((reply, data))
        };
        match tokio::time::timeout(timeout, run).await {
            Ok(done) => done,
            Err(_) => Err(LinkError::io("the computer did not answer in time")),
        }
    }

    async fn json<T: DeserializeOwned>(
        &self,
        method: &str,
        target: &str,
        authenticated: bool,
        body: Option<Vec<u8>>,
        timeout: Duration,
    ) -> Result<T, LinkError> {
        let extra = if body.is_some() {
            vec![("Content-Type", "application/json".to_string())]
        } else {
            Vec::new()
        };
        let (head, data) = self
            .exchange(
                method,
                target,
                authenticated,
                &extra,
                body.as_deref(),
                false,
                timeout,
            )
            .await?;
        if !(200..300).contains(&head.status) {
            return Err(Self::refusal(&head, &data));
        }
        serde_json::from_slice(&data).map_err(|_| LinkError::unreadable(head.status))
    }

    fn body_of<T: Serialize>(value: &T) -> Vec<u8> {
        serde_json::to_vec(value).unwrap_or_default()
    }

    pub async fn health(&self) -> Result<proto::HealthResponse, LinkError> {
        self.json("GET", proto::HEALTH_PATH, false, None, REQUEST_TIMEOUT)
            .await
    }

    /// Waits for the person at the host: it answers once they approve, or declines after 120 seconds.
    pub async fn pair(
        &self,
        token: &str,
        guest_id: &str,
        guest_name: &str,
        platform: &str,
        app_version: &str,
    ) -> Result<proto::PairResponse, LinkError> {
        let request = proto::PairRequest {
            token: token.into(),
            phone_id: guest_id.into(),
            phone_name: guest_name.into(),
            platform: platform.into(),
            app_version: app_version.into(),
        };
        self.json(
            "POST",
            proto::PAIR_PATH,
            false,
            Some(Self::body_of(&request)),
            PAIR_TIMEOUT,
        )
        .await
    }

    pub async fn hello(&self) -> Result<proto::HelloResponse, LinkError> {
        self.json("GET", proto::HELLO_PATH, true, None, HELLO_TIMEOUT)
            .await
    }

    pub async fn forget_self(&self) -> Result<(), LinkError> {
        let (head, data) = self
            .exchange(
                "DELETE",
                proto::DEVICE_SELF_PATH,
                true,
                &[],
                None,
                false,
                REQUEST_TIMEOUT,
            )
            .await?;
        if (200..300).contains(&head.status) {
            Ok(())
        } else {
            Err(Self::refusal(&head, &data))
        }
    }

    pub async fn post_item(&self, item: &ItemRequest) -> Result<ItemState, LinkError> {
        self.json(
            "POST",
            proto::ITEMS_PATH,
            true,
            Some(Self::body_of(item)),
            REQUEST_TIMEOUT,
        )
        .await
    }

    pub async fn item_state(&self, id: &str) -> Result<ItemState, LinkError> {
        self.json(
            "GET",
            &format!("{}{id}", proto::ITEMS_PREFIX),
            true,
            None,
            REQUEST_TIMEOUT,
        )
        .await
    }

    /// Sends `data` as the file's bytes from `offset`; the host answers where the file stands.
    pub async fn put_chunk(
        &self,
        id: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<ItemState, LinkError> {
        let extra = [
            (proto::OFFSET_HEADER, offset.to_string()),
            ("Content-Type", "application/octet-stream".to_string()),
        ];
        let (head, answer) = self
            .exchange(
                "PUT",
                &format!("{}{id}/data", proto::ITEMS_PREFIX),
                true,
                &extra,
                Some(data),
                true,
                CHUNK_TIMEOUT,
            )
            .await?;
        if !(200..300).contains(&head.status) {
            return Err(Self::refusal(&head, &answer));
        }
        serde_json::from_slice(&answer).map_err(|_| LinkError::unreadable(head.status))
    }

    /// What waits for this device; with nothing pending the host holds the request open up to `wait_seconds`.
    pub async fn outbox(&self, wait_seconds: u64) -> Result<proto::OutboxResponse, LinkError> {
        let wait = wait_seconds.min(proto::MAX_OUTBOX_WAIT_SECONDS);
        self.json(
            "GET",
            &format!("{}?wait={wait}", proto::OUTBOX_PATH),
            true,
            None,
            Duration::from_secs(wait + 15),
        )
        .await
    }

    /// Opens the file of an outbox item from `from`.
    pub async fn download(&self, id: &str, from: u64) -> Result<Download, LinkError> {
        let run = async {
            let mut stream = self.connect().await?;
            let extra: Vec<(&str, String)> = if from > 0 {
                vec![("Range", format!("bytes={from}-"))]
            } else {
                Vec::new()
            };
            let head = self.request_head(
                "GET",
                &format!("{}{id}/data", proto::OUTBOX_PREFIX),
                true,
                &extra,
                None,
            );
            stream.write_all(&head).await.map_err(LinkError::io)?;
            let mut reply = Self::read_head(&mut stream).await?;
            if !(200..300).contains(&reply.status) {
                let data = Self::read_body(&mut stream, &mut reply)
                    .await
                    .unwrap_or_default();
                return Err(Self::refusal(&reply, &data));
            }
            let length = reply.content_length();
            let size = length.map(|l| if reply.status == 206 { from + l } else { l });
            Ok::<_, LinkError>(Download {
                stream,
                prefix: std::mem::take(&mut reply.rest),
                prefix_used: 0,
                remaining: length.unwrap_or(u64::MAX),
                status: reply.status,
                size,
            })
        };
        match tokio::time::timeout(REQUEST_TIMEOUT, run).await {
            Ok(done) => done,
            Err(_) => Err(LinkError::io("the computer did not answer in time")),
        }
    }

    pub async fn acknowledge(&self, id: &str) -> Result<(), LinkError> {
        let (head, data) = self
            .exchange(
                "DELETE",
                &format!("{}{id}", proto::OUTBOX_PREFIX),
                true,
                &[],
                None,
                false,
                REQUEST_TIMEOUT,
            )
            .await?;
        if (200..300).contains(&head.status) {
            Ok(())
        } else {
            Err(Self::refusal(&head, &data))
        }
    }

    /// The ids of `ids` the host has not received from this device yet.
    pub async fn gallery_check(&self, ids: &[String]) -> Result<Vec<String>, LinkError> {
        let request = proto::GalleryCheckRequest {
            ids: Some(ids.to_vec()),
        };
        let answer: proto::GalleryCheckResponse = self
            .json(
                "POST",
                proto::GALLERY_CHECK_PATH,
                true,
                Some(Self::body_of(&request)),
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(answer.missing)
    }
}
