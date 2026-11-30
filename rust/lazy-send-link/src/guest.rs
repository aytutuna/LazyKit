//! A guest: pairing with a host, finding the address it answers on, sending text, links, files and
//! whole galleries with resume, and collecting what waits in the host's outbox.
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use crate::client::{Credentials, Download, LinkClient, LinkError};
use crate::inbox::LocalOffset;
use crate::names;
use crate::proto::{self, ItemRequest, ItemState};
use crate::store::{Clock, GalleryIndex};
use lazy_link::{PairingUri, is_valid_address, match_code, normalize_short_code};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_ADDRESSES: usize = 8;
const FINISHED_KEPT: usize = 200;

/// Who this device is to the hosts it pairs with.
#[derive(Debug, Clone)]
pub struct Guest {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
}

/// A host this device is paired with. The secret is what the host handed over once; the app keeps
/// it somewhere only it can read.
#[derive(Debug, Clone)]
pub struct HostRecord {
    pub id: String,
    pub name: String,
    pub fingerprint: [u8; 32],
    pub addresses: Vec<String>,
    pub port: u16,
    pub last_address: Option<String>,
    pub secret: String,
}

fn merge_addresses(first: &[String], then: &[String]) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    for address in first.iter().chain(then) {
        if is_valid_address(address) && !address.contains('%') && !merged.contains(address) {
            merged.push(address.clone());
        }
    }
    merged.truncate(MAX_ADDRESSES);
    merged
}

impl Guest {
    /// Pairs with the host a pairing code names: the connection is pinned to the code's key from the start.
    pub async fn pair_with_link(&self, uri: &PairingUri) -> Result<HostRecord, LinkError> {
        let pin = uri
            .fingerprint_bytes()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .ok_or_else(|| LinkError::Io("the pairing code has no usable key".into()))?;
        let mut last = LinkError::Io("the computer did not answer on any address".into());
        for address in uri.addresses.iter().take(MAX_ADDRESSES) {
            let client = LinkClient::new(address, uri.port, Some(pin), None)?;
            match client.health().await {
                Ok(_) => return self.finish_pairing(&client, address, &uri.token, pin).await,
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Pairs with the host at `addresses` by the short code on its screen. The key met on the
    /// first contact is shown as a match code to `confirm`, which asks the person whether the
    /// host's screen shows the same digits; on no nothing is sent and the answer is `None`.
    pub async fn pair_with_code<F, Fut>(
        &self,
        addresses: &[String],
        port: u16,
        code: &str,
        confirm: F,
    ) -> Result<Option<HostRecord>, LinkError>
    where
        F: FnOnce(String) -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let code = normalize_short_code(code)
            .ok_or_else(|| LinkError::Io("that is not a short code".into()))?;
        let mut last = LinkError::Io("the computer did not answer on any address".into());
        for address in addresses.iter().take(MAX_ADDRESSES) {
            let first = LinkClient::new(address, port, None, None)?;
            match first.health().await {
                Ok(_) => {
                    let pin = first
                        .seen()
                        .ok_or_else(|| LinkError::Io("no certificate was met".into()))?;
                    if !confirm(match_code(&pin, &code)).await {
                        return Ok(None);
                    }
                    let client = LinkClient::new(address, port, Some(pin), None)?;
                    return self
                        .finish_pairing(&client, address, &code, pin)
                        .await
                        .map(Some);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn finish_pairing(
        &self,
        client: &LinkClient,
        address: &str,
        token: &str,
        pin: [u8; 32],
    ) -> Result<HostRecord, LinkError> {
        let paired = client
            .pair(
                token,
                &self.id,
                &self.name,
                &self.platform,
                &self.app_version,
            )
            .await?;
        Ok(HostRecord {
            id: paired.desktop_id,
            name: paired.desktop_name,
            fingerprint: pin,
            addresses: merge_addresses(&[address.to_string()], &[]),
            port: client.port(),
            last_address: Some(address.into()),
            secret: paired.device_secret,
        })
    }
}

/// Finds the address a host answers on right now. The addresses kept for it are tried in turn, the
/// one that worked last first, each checked by the host's `hello` over TLS pinned to its key; the
/// addresses `hello` lists go in front of the kept ones.
pub struct Connector {
    pub host: HostRecord,
    guest_id: String,
}

impl Connector {
    pub fn new(host: HostRecord, guest_id: &str) -> Self {
        Self {
            host,
            guest_id: guest_id.into(),
        }
    }

    /// A client for the host, paired and reachable. A 401 means the host no longer knows this device.
    pub async fn connect(&mut self) -> Result<LinkClient, LinkError> {
        let credentials = Credentials {
            device_id: self.guest_id.clone(),
            secret: self.host.secret.clone(),
        };
        let known: Vec<String> = self
            .host
            .last_address
            .iter()
            .chain(&self.host.addresses)
            .cloned()
            .collect();
        // Every address is asked at once, so a stale one that never answers does not hold up the live one;
        // the first host that answers as the right one wins. A 401 from any address ends the search.
        let mut tried = Vec::new();
        let mut asking = tokio::task::JoinSet::new();
        for address in known.into_iter().filter(|a| !a.contains('%')) {
            let key = (address.clone(), self.host.port);
            if tried.contains(&key) {
                continue;
            }
            tried.push(key);
            let client = LinkClient::new(
                &address,
                self.host.port,
                Some(self.host.fingerprint),
                Some(credentials.clone()),
            )?;
            asking.spawn(async move {
                let hello = client.hello().await;
                (address, client, hello)
            });
        }
        while let Some(done) = asking.join_next().await {
            let Ok((address, client, hello)) = done else {
                continue;
            };
            match hello {
                Ok(hello) => {
                    if hello.desktop_id != self.host.id {
                        continue;
                    }
                    self.host.addresses = merge_addresses(&hello.addresses, &self.host.addresses);
                    self.host.last_address = Some(address);
                    let name = proto::clean_name(&hello.desktop_name);
                    if !name.is_empty() {
                        self.host.name = name;
                    }
                    return Ok(client);
                }
                Err(e) if e.status() == Some(401) => return Err(e),
                // Another refusal (a rate limit, say) or a silent address: another may still answer.
                Err(_) => {}
            }
        }
        Err(LinkError::Io(format!(
            "Could not reach {}. Both devices need to be on the same network.",
            self.host.name
        )))
    }
}

/// A file or gallery asset for the host: its stable id on this device and when it was taken.
#[derive(Debug, Clone)]
pub struct GalleryAsset {
    pub source_id: String,
    pub path: PathBuf,
    /// Milliseconds since the epoch; the file's own time when absent.
    pub taken: Option<i64>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GallerySummary {
    pub sent: usize,
    pub already_there: usize,
    pub unreadable: usize,
}

#[derive(Debug, Default, Clone)]
pub struct FileOptions {
    /// Marks a gallery file; the host files it by month and remembers the id.
    pub source_id: Option<String>,
    /// The file's modified time to tell the host, in milliseconds since the epoch; its own when absent.
    pub modified: Option<i64>,
    /// The id of this send; a retry of the same send reuses it, and the host adds nothing twice.
    pub send_id: Option<String>,
    pub clip: bool,
    pub mime: Option<String>,
}

pub type Progress<'a> = Option<&'a (dyn Fn(u64) + Send + Sync)>;

/// Sends to one host, reconnecting through the connector when the network drops.
pub struct Sender {
    connector: Connector,
    client: Option<Arc<LinkClient>>,
    delays: Vec<Duration>,
    chunk: usize,
}

impl Sender {
    pub fn new(connector: Connector) -> Self {
        Self {
            connector,
            client: None,
            delays: [1, 2, 4, 8, 15, 30, 30, 30]
                .map(Duration::from_secs)
                .to_vec(),
            chunk: CHUNK_BYTES,
        }
    }

    pub fn with_retry_delays(mut self, delays: Vec<Duration>) -> Self {
        self.delays = delays;
        self
    }

    pub fn with_chunk_bytes(mut self, chunk: usize) -> Self {
        self.chunk = chunk.max(1);
        self
    }

    /// The host as the connector has learned it (addresses, last address, name).
    pub fn host(&self) -> &HostRecord {
        &self.connector.host
    }

    async fn client(&mut self) -> Result<Arc<LinkClient>, LinkError> {
        if let Some(client) = &self.client {
            return Ok(client.clone());
        }
        let client = Arc::new(self.connector.connect().await?);
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn reconnect_after(&mut self, failures: usize) {
        self.client = None;
        tokio::time::sleep(self.delays[failures]).await;
    }

    async fn retry<T, F, Fut>(&mut self, call: F) -> Result<T, LinkError>
    where
        F: Fn(Arc<LinkClient>) -> Fut,
        Fut: std::future::Future<Output = Result<T, LinkError>>,
    {
        let mut failures = 0;
        loop {
            let attempt = match self.client().await {
                Ok(client) => call(client).await,
                Err(e) => Err(e),
            };
            match attempt {
                Err(e) if e.is_transient() && failures < self.delays.len() => {
                    self.reconnect_after(failures).await;
                    failures += 1;
                }
                other => return other,
            }
        }
    }

    // The request is built once, so a retry after a lost answer carries the same send id and the host adds nothing twice.
    pub async fn send_text(&mut self, text: &str, clip: bool) -> Result<ItemState, LinkError> {
        self.send_text_as(text, clip, None).await
    }

    pub async fn send_link(&mut self, url: &str, clip: bool) -> Result<ItemState, LinkError> {
        self.send_link_as(url, clip, None).await
    }

    /// `send_text` under a send id the app chose, kept with its row: sending the same row again after a restart carries the same id, so
    /// a first try that did land is not stored twice. A send id that is not one is refused as invalid by the host.
    pub async fn send_text_as(
        &mut self,
        text: &str,
        clip: bool,
        send_id: Option<&str>,
    ) -> Result<ItemState, LinkError> {
        let request = ItemRequest {
            kind: proto::KIND_TEXT.into(),
            text: Some(text.into()),
            send_id: Some(send_id.map_or_else(proto::new_send_id, str::to_string)),
            clip: clip.then_some(true),
            ..Default::default()
        };
        self.post_note(request).await
    }

    pub async fn send_link_as(
        &mut self,
        url: &str,
        clip: bool,
        send_id: Option<&str>,
    ) -> Result<ItemState, LinkError> {
        let request = ItemRequest {
            kind: proto::KIND_LINK.into(),
            url: Some(url.into()),
            send_id: Some(send_id.map_or_else(proto::new_send_id, str::to_string)),
            clip: clip.then_some(true),
            ..Default::default()
        };
        self.post_note(request).await
    }

    async fn post_note(&mut self, request: ItemRequest) -> Result<ItemState, LinkError> {
        self.retry(|c| {
            let request = request.clone();
            async move { c.post_item(&request).await }
        })
        .await
    }

    /// Sends a file, continuing from the offset the host gives after a dropped connection (or after
    /// a restart, with the same `send_id`). Returns the host's final state.
    pub async fn send_file(
        &mut self,
        path: &Path,
        options: FileOptions,
        progress: Progress<'_>,
    ) -> Result<ItemState, LinkError> {
        let request = file_request(path, &options)
            .await
            .map_err(|e| LinkError::Local(e.to_string()))?;
        let size = request.size.unwrap_or(0) as u64;
        let mut state = self
            .retry(|c| {
                let request = request.clone();
                async move { c.post_item(&request).await }
            })
            .await?;
        if state.duplicate == Some(true) {
            return Ok(state);
        }
        if let Some(report) = progress {
            report(state.offset);
        }
        let mut restarted = false;
        let mut file = tokio::fs::File::open(path)
            .await
            .map_err(|e| LinkError::Local(e.to_string()))?;
        let mut buffer = vec![0u8; self.chunk];
        while !state.done {
            let length = usize::try_from(size.saturating_sub(state.offset))
                .unwrap_or(usize::MAX)
                .min(self.chunk);
            file.seek(std::io::SeekFrom::Start(state.offset))
                .await
                .map_err(|e| LinkError::Local(e.to_string()))?;
            file.read_exact(&mut buffer[..length])
                .await
                .map_err(|e| LinkError::Local(e.to_string()))?;
            match self.put(&state, &buffer[..length]).await {
                Ok(next) => state = next,
                Err(LinkError::Refused {
                    code,
                    offset: Some(offset),
                    ..
                }) if code == proto::code::OFFSET_MISMATCH
                    && (0..=size as i64).contains(&offset) =>
                {
                    state.offset = offset as u64;
                }
                Err(LinkError::Refused { code, .. })
                    if (code == proto::code::HASH_MISMATCH || code == proto::code::NOT_FOUND)
                        && !restarted =>
                {
                    restarted = true;
                    state = self
                        .retry(|c| {
                            let request = request.clone();
                            async move { c.post_item(&request).await }
                        })
                        .await?;
                }
                Err(e) => return Err(e),
            }
            if let Some(report) = progress {
                report(state.offset);
            }
        }
        Ok(state)
    }

    async fn put(&mut self, state: &ItemState, data: &[u8]) -> Result<ItemState, LinkError> {
        let mut failures = 0;
        loop {
            let attempt = match self.client().await {
                Ok(client) => client.put_chunk(&state.id, state.offset, data).await,
                Err(e) => Err(e),
            };
            match attempt {
                Err(e) if e.is_transient() && failures < self.delays.len() => {
                    self.reconnect_after(failures).await
                }
                other => return other,
            }
            // The chunk may have landed before the answer was lost, so ask before it goes again.
            let asked = match self.client().await {
                Ok(client) => client.item_state(&state.id).await,
                Err(e) => Err(e),
            };
            match asked {
                Ok(found) => return Ok(found),
                Err(e) if e.is_transient() => {}
                Err(e) => return Err(e),
            }
            failures += 1;
        }
    }

    /// The ids among `ids` (1000 at most) that the host does not have yet, for an app that makes
    /// each file readable only when it is about to send it.
    pub async fn gallery_missing(&mut self, ids: &[String]) -> Result<Vec<String>, LinkError> {
        self.retry(|c| {
            let ids = ids.to_vec();
            async move { c.gallery_check(&ids).await }
        })
        .await
    }

    /// Sends every asset the host does not have yet, in batches of 1000 ids. An asset that cannot
    /// be read is counted and passed over; a network failure ends the run.
    pub async fn send_gallery(
        &mut self,
        assets: &[GalleryAsset],
        progress: Progress<'_>,
    ) -> Result<GallerySummary, LinkError> {
        let mut summary = GallerySummary::default();
        for batch in assets.chunks(proto::MAX_GALLERY_CHECK_IDS) {
            let ids: Vec<String> = batch.iter().map(|a| a.source_id.clone()).collect();
            let missing = self
                .retry(|c| {
                    let ids = ids.clone();
                    async move { c.gallery_check(&ids).await }
                })
                .await?;
            summary.already_there += batch.len() - missing.len().min(batch.len());
            for asset in batch.iter().filter(|a| missing.contains(&a.source_id)) {
                let options = FileOptions {
                    source_id: Some(asset.source_id.clone()),
                    modified: asset.taken,
                    ..Default::default()
                };
                match self.send_file(&asset.path, options, progress).await {
                    Ok(state) if state.duplicate == Some(true) => summary.already_there += 1,
                    Ok(_) => summary.sent += 1,
                    Err(LinkError::Local(_)) => summary.unreadable += 1,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(summary)
    }
}

async fn file_request(path: &Path, options: &FileOptions) -> std::io::Result<ItemRequest> {
    let path_owned = path.to_path_buf();
    let (size, modified, sha256) =
        tokio::task::spawn_blocking(move || -> std::io::Result<(u64, i64, String)> {
            use std::io::Read;
            let mut file = std::fs::File::open(&path_owned)?;
            let meta = file.metadata()?;
            let modified = meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let mut hash = Sha256::new();
            let mut buffer = vec![0u8; 256 * 1024];
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            Ok((meta.len(), modified, proto::hex(&hash.finalize())))
        })
        .await
        .map_err(std::io::Error::other)??;
    Ok(ItemRequest {
        kind: proto::KIND_FILE.into(),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
        size: Some(size as i64),
        mime: options.mime.clone(),
        modified: Some(names::format_iso(options.modified.unwrap_or(modified))),
        source_id: options.source_id.clone(),
        sha256: Some(sha256),
        send_id: Some(options.send_id.clone().unwrap_or_else(proto::new_send_id)),
        clip: options.clip.then_some(true),
        ..Default::default()
    })
}

/// What came from a host's outbox.
#[derive(Debug, Clone)]
pub enum Received {
    Text {
        id: String,
        text: String,
        clip: bool,
    },
    Link {
        id: String,
        url: String,
        clip: bool,
    },
    File {
        id: String,
        path: PathBuf,
        size: u64,
        source_id: Option<String>,
        clip: bool,
    },
}

/// What one item of the outbox came to. Each is handed over as it arrives, before the next one is
/// looked at, so a failure later in the batch loses nothing.
#[derive(Debug, Clone)]
pub enum Taken {
    Item(Received),
    /// An item that cannot be received however often it is asked for (the file changed after it was
    /// queued, it is gone, it is empty). It has been acknowledged, so it does not block the queue.
    Failed {
        id: String,
        why: String,
    },
}

/// Takes what waits in a host's outbox: texts and links as they are, files into
/// `<root>/<host name>/` (a gallery file, one with a source id, into `Gallery/YYYY-MM/`), continued
/// with `Range` after a drop, and acknowledges each item once it is stored or cannot be.
pub struct Receiver {
    root: PathBuf,
    index: Arc<GalleryIndex>,
    host_id: String,
    clock: Clock,
    local_offset: LocalOffset,
    handled: VecDeque<String>,
}

enum Fail {
    Link(LinkError),
    /// The folder or the part file cannot be made: a drive that is not there. The item stays queued.
    Storage(std::io::Error),
    /// Writing the file or moving it into place failed.
    Write(std::io::Error),
}

fn is_disk_full(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    )
}

/// An answer of the host that will not change however often the item is asked for again. Anything
/// else (a rate limit, 401, a 5xx, an answer this app cannot read) leaves the item queued.
fn is_permanent(e: &LinkError) -> bool {
    matches!(e, LinkError::Refused { status, .. } if matches!(status, 404 | 409 | 416))
}

impl From<LinkError> for Fail {
    fn from(e: LinkError) -> Self {
        Self::Link(e)
    }
}

impl Receiver {
    pub fn new(
        root: PathBuf,
        index: Arc<GalleryIndex>,
        host_id: &str,
        clock: Clock,
        local_offset: LocalOffset,
    ) -> Self {
        Self {
            root,
            index,
            host_id: host_id.into(),
            clock,
            local_offset,
            handled: VecDeque::new(),
        }
    }

    fn remember(&mut self, id: &str) {
        self.handled.push_back(id.to_string());
        if self.handled.len() > FINISHED_KEPT {
            self.handled.pop_front();
        }
    }

    /// Asks the host once and takes everything in the answer, calling `on_item` for each item as
    /// it is done. Returns whether the host holds more than the answer carried; ask again then.
    /// A network failure (or a full disk) leaves the rest queued and is returned; what was taken
    /// before it has been handed over already.
    pub async fn collect(
        &mut self,
        client: &LinkClient,
        host_name: &str,
        wait_seconds: u64,
        on_item: &mut (dyn FnMut(Taken) + Send),
    ) -> Result<bool, LinkError> {
        let reply = client.outbox(wait_seconds).await?;
        let host_dir = self
            .root
            .join(names::clean_file_name(host_name, "Computer"));
        for item in reply.items {
            if !proto::is_valid_id(&item.id) {
                continue;
            }
            let id = item.id.clone();
            let fail = |why: &str| Taken::Failed {
                id: id.clone(),
                why: why.into(),
            };
            let clip = item.clip == Some(true);
            let gallery = item
                .source_id
                .clone()
                .filter(|s| proto::is_valid_source_id(s));
            // A repeat after a lost acknowledgement is only acknowledged.
            let done = self.handled.contains(&id)
                || (item.kind == proto::KIND_FILE
                    && gallery
                        .as_deref()
                        .is_some_and(|s| self.index.contains(&self.host_id, s)));
            if done {
                client.acknowledge(&id).await?;
                continue;
            }
            let taken = match item.kind.as_str() {
                proto::KIND_TEXT => match item.text.clone().filter(|t| !t.is_empty()) {
                    Some(text) => Taken::Item(Received::Text {
                        id: id.clone(),
                        text,
                        clip,
                    }),
                    None => fail("an empty text"),
                },
                proto::KIND_LINK => {
                    match item.url.clone().filter(|u| proto::is_acceptable_url(u)) {
                        Some(url) => Taken::Item(Received::Link {
                            id: id.clone(),
                            url,
                            clip,
                        }),
                        None => fail("an address that is not http or https"),
                    }
                }
                proto::KIND_FILE => {
                    let Some(size) = item.size.filter(|&s| s >= 0).map(|s| s as u64) else {
                        client.acknowledge(&id).await?;
                        on_item(fail("a file without a size"));
                        continue;
                    };
                    let when = item
                        .taken
                        .as_deref()
                        .and_then(names::parse_iso)
                        .filter(|&t| names::is_plausible_year(t));
                    let mut folder = host_dir.clone();
                    if gallery.is_some() {
                        let at = when.unwrap_or_else(|| (self.clock)());
                        folder = folder
                            .join("Gallery")
                            .join(names::month_folder(at, (self.local_offset)(at)));
                    }
                    let name = names::clean_file_name(item.name.as_deref().unwrap_or(""), "file");
                    if let Some(source) = &gallery {
                        // The phone that lost its record offers what is already here again: only note it.
                        let (dir, file) = (folder.clone(), name.clone());
                        let have = tokio::task::spawn_blocking(move || {
                            names::has_copy(&dir, &file, size, None)
                        })
                        .await
                        .unwrap_or(false);
                        if have {
                            let _ = self.index.add(&self.host_id, source);
                            client.acknowledge(&id).await?;
                            self.remember(&id);
                            continue;
                        }
                    }
                    let part = folder.join(format!("{id}.part"));
                    let resumed = std::fs::metadata(&part).is_ok_and(|m| m.len() > 0);
                    match self
                        .download_file(client, &id, &folder, &name, size, when)
                        .await
                    {
                        Ok(path) => {
                            if let Some(source) = &gallery {
                                let _ = self.index.add(&self.host_id, source);
                            }
                            Taken::Item(Received::File {
                                id: id.clone(),
                                path,
                                size,
                                source_id: gallery.clone(),
                                clip: clip && !resumed,
                            })
                        }
                        // The item stays queued: the host or the network is not answering well, the
                        // folder cannot be made, or the disk is full.
                        Err(Fail::Link(e)) if !is_permanent(&e) => return Err(e),
                        Err(Fail::Storage(e)) => {
                            return Err(if is_disk_full(&e) {
                                LinkError::DiskFull(e.to_string())
                            } else {
                                LinkError::FolderUnusable(e.to_string())
                            });
                        }
                        Err(Fail::Write(e)) if is_disk_full(&e) => {
                            return Err(LinkError::DiskFull(e.to_string()));
                        }
                        Err(Fail::Link(e)) => {
                            let _ = std::fs::remove_file(&part);
                            fail(&e.to_string())
                        }
                        // TODO: a write that fails because the drive went away (EIO, ERROR_NOT_READY,
                        // ERROR_NETNAME_DELETED) is final here, as it is in the C# receiver; it should
                        // stay queued like a folder that cannot be made.
                        Err(Fail::Write(e)) => {
                            let _ = std::fs::remove_file(&part);
                            fail(&e.to_string())
                        }
                    }
                }
                _ => fail("an item of a kind this app does not know"),
            };
            if matches!(taken, Taken::Item(_)) {
                on_item(taken);
                // Remembered before the acknowledgement, which can fail: the repeat is then only acknowledged.
                self.remember(&id);
                client.acknowledge(&id).await?;
            } else {
                // A failure is reported once it has been acknowledged and cannot come back.
                client.acknowledge(&id).await?;
                on_item(taken);
            }
        }
        Ok(reply.more == Some(true))
    }

    /// `collect` with everything it handed over gathered, failures included: the items come back
    /// even when the host stopped answering part of the way.
    pub async fn collect_vec(
        &mut self,
        client: &LinkClient,
        host_name: &str,
        wait_seconds: u64,
    ) -> (Vec<Taken>, Result<bool, LinkError>) {
        let mut taken = Vec::new();
        let more = self
            .collect(client, host_name, wait_seconds, &mut |t| taken.push(t))
            .await;
        (taken, more)
    }

    async fn download_file(
        &self,
        client: &LinkClient,
        id: &str,
        folder: &Path,
        name: &str,
        size: u64,
        taken: Option<i64>,
    ) -> Result<PathBuf, Fail> {
        tokio::fs::create_dir_all(folder)
            .await
            .map_err(Fail::Storage)?;
        let part = folder.join(format!("{id}.part"));
        let have = std::fs::metadata(&part).map_or(0, |m| m.len());
        let from = if have <= size { have } else { 0 };
        let mut download: Download = match client.download(id, from).await {
            Ok(d) => d,
            // The part is longer than the file now, or the host cannot continue it: start again.
            Err(LinkError::Refused { code, .. })
                if from > 0 && code == proto::code::RANGE_NOT_SATISFIABLE =>
            {
                client.download(id, 0).await?
            }
            Err(e) => return Err(e.into()),
        };
        // Without a Range answer the whole file comes again.
        let start = if download.status == 206 { from } else { 0 };
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(start == 0)
            .open(&part)
            .await
            .map_err(Fail::Storage)?;
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(Fail::Write)?;
        let mut written = start;
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            let n = download.read(&mut buffer).await?;
            if n == 0 {
                break;
            }
            file.write_all(&buffer[..n]).await.map_err(Fail::Write)?;
            written += n as u64;
        }
        file.flush().await.map_err(Fail::Write)?;
        drop(file);
        if written != size {
            // Cut short: the part stays and the next try continues from it.
            return Err(LinkError::Io("the file ended early".into()).into());
        }
        let target = names::move_into_retrying(folder, name, &part)
            .await
            .map_err(Fail::Write)?;
        names::mark_downloaded(&target);
        if let Some(taken) = taken {
            let when = std::time::UNIX_EPOCH + Duration::from_millis(taken.max(0) as u64);
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .open(&target)
                .and_then(|f| f.set_modified(when));
        }
        Ok(target)
    }
}
