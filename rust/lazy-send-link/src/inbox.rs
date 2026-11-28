//! Files from guests: begun with the item's metadata, filled in chunks into `<id>.part` in the
//! folder they will end up in, and renamed into place when the last byte is in and the SHA-256,
//! when given, matches. The offset a guest resumes from is the length of the part file, so what
//! was written before a dropped connection or a restart counts. One chunk is written at a time per
//! file: a newer request takes over from one that is still open.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::body::Body;
use crate::names;
use crate::proto::{self, ErrorBody, ItemRequest, ItemState};
use crate::store::{Clock, GalleryIndex, PairedDevice, load_json, save_json};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Notify;

const TAKE_OVER_WAIT: Duration = Duration::from_secs(5);
const PRUNE_EVERY_MS: i64 = 60 * 60 * 1000;

/// Free bytes on the drive that holds a path. The host has no portable way to ask, so the app brings it.
pub type FreeSpace = Arc<dyn Fn(&Path) -> u64 + Send + Sync>;
/// The local zone's offset from UTC in seconds at a moment given in milliseconds since the epoch.
pub type LocalOffset = Arc<dyn Fn(i64) -> i32 + Send + Sync>;

/// A refusal the router answers with `status` and `error`.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub status: u16,
    pub error: ErrorBody,
}

impl Refusal {
    pub fn new(status: u16, error: ErrorBody) -> Self {
        Self { status, error }
    }
}

#[derive(Debug)]
pub enum InboxFailure {
    Refused(Refusal),
    /// The connection broke or was taken over; what arrived is kept and nothing is answered.
    Aborted,
}

impl From<Refusal> for InboxFailure {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

fn refuse(status: u16, error: ErrorBody) -> Refusal {
    Refusal::new(status, error)
}

fn server_failed(why: impl std::fmt::Display) -> Refusal {
    eprintln!("Could not store a file from a guest: {why}");
    refuse(500, ErrorBody::server_error())
}

#[derive(Debug, Clone)]
pub struct ReceivedFile {
    pub device_id: String,
    pub device_name: String,
    pub path: PathBuf,
    pub size: u64,
    pub source_id: Option<String>,
    pub clip: bool,
}

/// A file being received (or finished a while ago), kept in a small JSON file next to its data so a restart can go on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IncomingFile {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    pub name: String,
    pub size: u64,
    pub mime: Option<String>,
    pub modified: Option<i64>,
    pub source_id: Option<String>,
    pub sha256: Option<String>,
    pub send_id: Option<String>,
    pub clip: bool,
    /// The folder the file ends up in; fixed when the transfer starts, so changing the receive folder later strands nothing.
    pub directory: String,
    pub started: i64,
    pub done: bool,
    pub path: Option<String>,
    pub finished: Option<i64>,
}

impl IncomingFile {
    fn part_path(&self) -> PathBuf {
        Path::new(&self.directory).join(format!("{}.part", self.id))
    }

    fn state(&self, offset: Option<u64>) -> ItemState {
        if self.done {
            return ItemState {
                id: self.id.clone(),
                offset: self.size,
                done: true,
                duplicate: None,
            };
        }
        ItemState {
            id: self.id.clone(),
            offset: offset.unwrap_or_else(|| part_length(&self.part_path())),
            done: false,
            duplicate: None,
        }
    }
}

fn part_length(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

#[derive(Default)]
struct State {
    files: HashMap<String, IncomingFile>,
    by_source: HashMap<(String, String), String>,
    by_send: HashMap<(String, String), String>,
    last_prune: i64,
}

#[derive(Default)]
struct WriterState {
    hash: Option<Sha256>,
    hashed: u64,
}

#[derive(Default)]
struct Writer {
    gate: tokio::sync::Mutex<WriterState>,
    active: Mutex<Option<Arc<Notify>>>,
}

impl Writer {
    fn cancel_active(&self) {
        if let Some(active) = self.active.lock().unwrap().as_ref() {
            active.notify_one();
        }
    }
}

pub struct Inbox {
    directory: PathBuf,
    receive_root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    index: Arc<GalleryIndex>,
    free_space: FreeSpace,
    clock: Clock,
    local_offset: LocalOffset,
    on_file: Box<dyn Fn(ReceivedFile) + Send + Sync>,
    state: Mutex<State>,
    writers: Mutex<HashMap<String, Arc<Writer>>>,
}

pub struct InboxConfig {
    pub directory: PathBuf,
    pub receive_root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    pub index: Arc<GalleryIndex>,
    pub free_space: FreeSpace,
    pub clock: Clock,
    pub local_offset: LocalOffset,
    pub on_file: Box<dyn Fn(ReceivedFile) + Send + Sync>,
}

impl Inbox {
    pub async fn open(config: InboxConfig) -> Self {
        let now = (config.clock)();
        let inbox = Self {
            directory: config.directory,
            receive_root: config.receive_root,
            index: config.index,
            free_space: config.free_space,
            clock: config.clock,
            local_offset: config.local_offset,
            on_file: config.on_file,
            state: Mutex::new(State {
                last_prune: now,
                ..Default::default()
            }),
            writers: Mutex::new(HashMap::new()),
        };
        inbox.load(now).await;
        inbox
    }

    pub fn in_progress(&self) -> Vec<IncomingFile> {
        let state = self.state.lock().unwrap();
        state.files.values().filter(|f| !f.done).cloned().collect()
    }

    fn meta_path(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.json"))
    }

    fn save(&self, file: &IncomingFile) -> std::io::Result<()> {
        save_json(&self.meta_path(&file.id), file)
    }

    fn writer(&self, id: &str) -> Arc<Writer> {
        self.writers
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_default()
            .clone()
    }

    /// Starts a file, or finds the one already started under the same send id or source id. A
    /// source id that was received before answers done and a duplicate. The flag says the answer
    /// is the record of an earlier post with the same send id.
    pub async fn begin(
        &self,
        device: &PairedDevice,
        request: &ItemRequest,
    ) -> Result<(ItemState, bool), Refusal> {
        let bad = || refuse(400, ErrorBody::bad_request());
        let size = request.size.filter(|&s| s >= 0).ok_or_else(bad)? as u64;
        if request
            .source_id
            .as_deref()
            .is_some_and(|s| !proto::is_valid_source_id(s))
        {
            return Err(bad());
        }
        let sha256 = match request.sha256.as_deref() {
            Some(text) if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) => {
                Some(text.to_ascii_lowercase())
            }
            Some(_) => return Err(bad()),
            None => None,
        };
        if request
            .send_id
            .as_deref()
            .is_some_and(|s| !proto::is_valid_send_id(s))
        {
            return Err(bad());
        }
        let modified = match request.modified.as_deref() {
            Some(text) => Some(names::parse_iso(text).ok_or_else(bad)?),
            None => None,
        };
        if let Some(sent) = self.find_send(
            &device.id,
            request.send_id.as_deref(),
            size,
            sha256.as_deref(),
        )? {
            return Ok((self.resume(sent).await, true));
        }
        if let Some(source) = request
            .source_id
            .as_deref()
            .filter(|s| self.index.contains(&device.id, s))
        {
            let _ = source;
            return Ok((duplicate(size), false));
        }

        let now = (self.clock)();
        self.prune_if_due(now).await;
        // A guest can send any date; only plausible ones are kept (a file time outside this range cannot be set).
        let modified = modified.filter(|&m| names::is_plausible_year(m));
        let mut folder = (self.receive_root)().join(names::clean_file_name(&device.name, "Phone"));
        if request.source_id.is_some() {
            let at = modified.unwrap_or(now);
            folder = folder
                .join("Gallery")
                .join(names::month_folder(at, (self.local_offset)(at)));
        }
        let clean_name = names::clean_file_name(request.name.as_deref().unwrap_or(""), "file");
        // A guest that lost its record of what it sent (a reinstall) offers its library again; what is already here is only noted.
        if let Some(listed) = request.source_id.as_deref()
            && {
                let (dir, name, want) = (folder.clone(), clean_name.clone(), sha256.clone());
                tokio::task::spawn_blocking(move || {
                    names::has_copy(&dir, &name, size, want.as_deref())
                })
                .await
                .unwrap_or(false)
            }
        {
            let _ = self.index.add(&device.id, listed);
            return Ok((duplicate(size), false));
        }
        if (self.free_space)(&folder).saturating_sub(size) < proto::MIN_FREE_BYTES {
            return Err(refuse(507, ErrorBody::disk_full()));
        }
        let file = IncomingFile {
            id: proto::new_id(),
            device_id: device.id.clone(),
            device_name: device.name.clone(),
            name: clean_name,
            size,
            mime: request.mime.clone(),
            modified,
            source_id: request.source_id.clone(),
            sha256,
            send_id: request.send_id.clone(),
            clip: request.clip == Some(true),
            directory: folder.to_string_lossy().into_owned(),
            started: now,
            ..Default::default()
        };
        // Looked up and added in one step, so two requests for the same asset cannot start two transfers.
        enum Found {
            Existing(Box<IncomingFile>, bool),
            Duplicate,
            New,
        }
        let found = {
            let mut state = self.state.lock().unwrap();
            let found = if let Some(known) =
                state_send(&state, &device.id, request.send_id.as_deref())
            {
                if known.size != size || known.sha256 != file.sha256 {
                    return Err(bad());
                }
                Found::Existing(Box::new(known), true)
            } else if let Some(asset) = request.source_id.as_deref() {
                let known = state
                    .by_source
                    .get(&(device.id.clone(), asset.to_string()))
                    .and_then(|id| state.files.get(id))
                    .cloned();
                match known {
                    Some(known) if known.done => Found::Duplicate,
                    Some(known) if known.size == size => Found::Existing(Box::new(known), false),
                    None if self.index.contains(&device.id, asset) => Found::Duplicate,
                    _ => Found::New,
                }
            } else {
                Found::New
            };
            if matches!(found, Found::New) {
                track(&mut state, &file);
            }
            found
        };
        match found {
            Found::Duplicate => return Ok((duplicate(size), false)),
            Found::Existing(known, repeat) => return Ok((self.resume(*known).await, repeat)),
            Found::New => {}
        }
        let started = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&folder)?;
            std::fs::File::create(file.part_path())?;
            self.save(&file)
        })();
        if let Err(e) = started {
            self.discard(&file);
            return Err(server_failed(e));
        }
        if size == 0 {
            self.complete(file.clone(), None).await?;
        }
        let current = self
            .state
            .lock()
            .unwrap()
            .files
            .get(&file.id)
            .cloned()
            .unwrap_or(file);
        Ok((current.state(None), false))
    }

    async fn resume(&self, file: IncomingFile) -> ItemState {
        self.finish_if_full(&file.id).await;
        self.current(&file.id)
            .map_or_else(|| file.state(None), |f| f.state(None))
    }

    fn current(&self, id: &str) -> Option<IncomingFile> {
        self.state.lock().unwrap().files.get(id).cloned()
    }

    /// The record a device made under `send_id`; refused when this post does not match it.
    fn find_send(
        &self,
        device_id: &str,
        send_id: Option<&str>,
        size: u64,
        sha256: Option<&str>,
    ) -> Result<Option<IncomingFile>, Refusal> {
        let state = self.state.lock().unwrap();
        match state_send(&state, device_id, send_id) {
            Some(known) if known.size != size || known.sha256.as_deref() != sha256 => {
                Err(refuse(400, ErrorBody::bad_request()))
            }
            known => Ok(known),
        }
    }

    pub fn has_send(&self, device_id: &str, send_id: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .by_send
            .contains_key(&(device_id.to_string(), send_id.to_string()))
    }

    /// Where a file of `device_id` stands; `None` when there is no such file.
    pub async fn state(&self, device_id: &str, id: &str) -> Option<ItemState> {
        let file = self.current(id).filter(|f| f.device_id == device_id)?;
        self.finish_if_full(&file.id).await;
        self.current(id).map(|f| f.state(None))
    }

    /// Writes the next `length` bytes of `body` at `offset`. Returns the new state; done once the last byte is in.
    pub async fn write(
        &self,
        device_id: &str,
        id: &str,
        offset: u64,
        length: u64,
        body: &mut Body<'_>,
    ) -> Result<ItemState, InboxFailure> {
        let file = self
            .current(id)
            .filter(|f| f.device_id == device_id)
            .ok_or_else(|| refuse(404, ErrorBody::not_found()))?;
        if file.done {
            // The last chunk got through but its answer did not.
            discard_body(body, length).await;
            return Ok(file.state(None));
        }
        if (length == 0 && offset != file.size) || offset > file.size || length > file.size - offset
        {
            return Err(refuse(400, ErrorBody::bad_request()).into());
        }
        if length > proto::MAX_CHUNK_BYTES {
            return Err(refuse(413, ErrorBody::too_large()).into());
        }
        if (self.free_space)(Path::new(&file.directory)).saturating_sub(length)
            < proto::MIN_FREE_BYTES
        {
            return Err(refuse(507, ErrorBody::disk_full()).into());
        }

        let writer = self.writer(id);
        let mut guard = match writer.gate.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                writer.cancel_active();
                match tokio::time::timeout(TAKE_OVER_WAIT, writer.gate.lock()).await {
                    Ok(guard) => guard,
                    Err(_) => return Err(refuse(409, ErrorBody::busy()).into()),
                }
            }
        };
        let cancel = Arc::new(Notify::new());
        *writer.active.lock().unwrap() = Some(cancel.clone());
        let result = self
            .write_locked(id, offset, length, body, &mut guard, &cancel)
            .await;
        *writer.active.lock().unwrap() = None;
        result
    }

    async fn write_locked(
        &self,
        id: &str,
        offset: u64,
        length: u64,
        body: &mut Body<'_>,
        writer: &mut WriterState,
        cancel: &Notify,
    ) -> Result<ItemState, InboxFailure> {
        // The record may have been discarded while this request waited for the gate.
        let Some(file) = self.current(id) else {
            return Err(refuse(404, ErrorBody::not_found()).into());
        };
        if file.done {
            return Ok(file.state(None));
        }
        if length == 0 {
            // A part that is full but never got through `complete`: finish it.
            let current = part_length(&file.part_path());
            if current != file.size {
                return Err(refuse(409, ErrorBody::offset_mismatch(current)).into());
            }
            self.complete(file.clone(), Some(writer)).await?;
            return Ok(self.current(id).unwrap_or(file).state(None));
        }
        let part = file.part_path();
        let mut stream = match tokio::fs::OpenOptions::new().write(true).open(&part).await {
            Ok(stream) => stream,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Someone removed the part: the record is no use, the guest starts the file again.
                self.discard(&file);
                return Err(refuse(404, ErrorBody::not_found()).into());
            }
            Err(e) => return Err(server_failed(e).into()),
        };
        let have = stream.metadata().await.map_err(server_failed)?.len();
        if have != offset {
            discard_body_until(body, length, cancel).await;
            return Err(refuse(409, ErrorBody::offset_mismatch(have)).into());
        }
        if offset == 0 {
            writer.hashed = 0;
            writer.hash = file.sha256.is_some().then(Sha256::new);
        } else if writer.hashed != offset {
            writer.hash = None;
        }
        stream
            .seek(SeekFrom::Start(offset))
            .await
            .map_err(server_failed)?;
        let mut buffer = vec![0u8; 256 * 1024];
        let mut left = length;
        let mut aborted = false;
        while left > 0 {
            let limit = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let read = tokio::select! {
                read = body.read(&mut buffer[..limit]) => read,
                () = cancel.notified() => Err(std::io::ErrorKind::Interrupted.into()),
            };
            match read {
                Ok(n) if n > 0 => {
                    stream
                        .write_all(&buffer[..n])
                        .await
                        .map_err(server_failed)?;
                    if let Some(hash) = writer.hash.as_mut() {
                        hash.update(&buffer[..n]);
                    }
                    writer.hashed += n as u64;
                    left -= n as u64;
                }
                _ => {
                    aborted = true;
                    break;
                }
            }
        }
        let _ = stream.flush().await;
        let end = stream.metadata().await.map_err(server_failed)?.len();
        drop(stream);
        if aborted {
            return Err(InboxFailure::Aborted);
        }
        if end < file.size {
            return Ok(file.state(Some(end)));
        }
        self.complete(file.clone(), Some(writer)).await?;
        Ok(self.current(id).unwrap_or(file).state(None))
    }

    /// Drops what a guest had begun and not finished, and the records of what it finished (it was removed). Received files stay.
    pub async fn remove_device(&self, device_id: &str) {
        let ids: Vec<String> = {
            let state = self.state.lock().unwrap();
            state
                .files
                .values()
                .filter(|f| f.device_id == device_id)
                .map(|f| f.id.clone())
                .collect()
        };
        for id in ids {
            let writer = self.writer(&id);
            // A chunk still coming in is stopped first, so its part can be deleted.
            writer.cancel_active();
            let held = tokio::time::timeout(TAKE_OVER_WAIT, writer.gate.lock()).await;
            if let Some(file) = self.current(&id) {
                self.discard(&file);
            }
            drop(held);
        }
    }

    /// Finishes a file whose part is already full but never got through `complete` (it failed, or
    /// the process ended first). Skipped while a chunk is being written.
    async fn finish_if_full(&self, id: &str) {
        let Some(file) = self.current(id) else { return };
        if file.done || part_length(&file.part_path()) != file.size {
            return;
        }
        let writer = self.writer(id);
        let Ok(mut guard) = writer.gate.try_lock() else {
            return;
        };
        if self.current(id).is_some_and(|f| !f.done) {
            // Answered by the next request; a hash mismatch has removed the file.
            let _ = self.complete(file, Some(&mut guard)).await;
        }
    }

    async fn complete(
        &self,
        mut file: IncomingFile,
        writer: Option<&mut WriterState>,
    ) -> Result<(), Refusal> {
        if self.current(&file.id).is_none() {
            return Err(refuse(404, ErrorBody::not_found()));
        }
        let part = file.part_path();
        if let Some(expected) = file.sha256.clone() {
            let streamed = writer
                .and_then(|w| (w.hashed == file.size).then(|| w.hash.take()).flatten())
                .map(|hash| proto::hex(&hash.finalize()));
            let actual = match streamed {
                Some(hex) => Some(hex),
                None => {
                    let part = part.clone();
                    tokio::task::spawn_blocking(move || names::hash_file(&part))
                        .await
                        .ok()
                        .flatten()
                }
            };
            if actual.as_deref() != Some(expected.as_str()) {
                self.discard(&file);
                return Err(refuse(422, ErrorBody::hash_mismatch()));
            }
        }
        let path = move_into_place(&file, &part).await.map_err(server_failed)?;
        // The file is in place: record that first, so nothing below can make the guest send it again.
        file.path = Some(path.to_string_lossy().into_owned());
        file.finished = Some((self.clock)());
        file.done = true;
        let removed = {
            let mut state = self.state.lock().unwrap();
            let removed = !state.files.contains_key(&file.id);
            if !removed {
                state.files.insert(file.id.clone(), file.clone());
            }
            removed
        };
        // The index takes the asset before it stops being tracked, so a second request for it finds one or the other.
        if !removed && let Some(source) = &file.source_id {
            let _ = self.index.add(&file.device_id, source);
        }
        untrack(&mut self.state.lock().unwrap(), &file);
        // The guest was removed while the file was finishing: the file stays, nothing is announced or recorded.
        if removed {
            return Ok(());
        }
        let _ = self.save(&file);
        names::mark_downloaded(&path);
        if let Some(modified) = file.modified {
            let when = std::time::UNIX_EPOCH + Duration::from_millis(modified.max(0) as u64);
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|f| f.set_modified(when));
        }
        self.writers.lock().unwrap().remove(&file.id);
        (self.on_file)(ReceivedFile {
            device_id: file.device_id.clone(),
            device_name: file.device_name.clone(),
            path,
            size: file.size,
            source_id: file.source_id.clone(),
            clip: file.clip && file.finished.unwrap_or(0) - file.started <= proto::CLIP_MAX_AGE_MS,
        });
        Ok(())
    }

    fn discard(&self, file: &IncomingFile) {
        // A part that cannot be deleted keeps its record, so a later cleanup finds it again.
        if let Err(e) = std::fs::remove_file(file.part_path())
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return;
        }
        let mut state = self.state.lock().unwrap();
        state.files.remove(&file.id);
        let send_key = file.send_id.clone().map(|s| (file.device_id.clone(), s));
        if let Some(key) = send_key
            && state.by_send.get(&key) == Some(&file.id)
        {
            state.by_send.remove(&key);
        }
        untrack(&mut state, file);
        drop(state);
        self.writers.lock().unwrap().remove(&file.id);
        let _ = std::fs::remove_file(self.meta_path(&file.id));
    }

    fn is_stale(file: &IncomingFile, now: i64) -> bool {
        if file.done {
            now - file.finished.unwrap_or(file.started) > proto::DONE_KEPT_MS
        } else {
            now - last_activity(file) > proto::PART_KEPT_MS
        }
    }

    /// Drops finished records older than a day and parts nobody has touched for a week; at most once an hour.
    async fn prune_if_due(&self, now: i64) {
        let stale: Vec<IncomingFile> = {
            let mut state = self.state.lock().unwrap();
            if now - state.last_prune < PRUNE_EVERY_MS {
                return;
            }
            state.last_prune = now;
            state
                .files
                .values()
                .filter(|f| Self::is_stale(f, now))
                .cloned()
                .collect()
        };
        for file in stale {
            let writer = self.writer(&file.id);
            if let Ok(_guard) = writer.gate.try_lock() {
                self.discard(&file);
            }
        }
    }

    async fn load(&self, now: i64) {
        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return;
        };
        let mut ids = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let file: IncomingFile = load_json(&path);
            if !proto::is_valid_id(&file.id) || file.directory.is_empty() {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            let stale = Self::is_stale(&file, now);
            track(&mut self.state.lock().unwrap(), &file);
            if stale {
                self.discard(&file);
            } else {
                ids.push(file.id);
            }
        }
        for id in ids {
            self.finish_if_full(&id).await;
        }
    }
}

fn duplicate(size: u64) -> ItemState {
    ItemState {
        id: String::new(),
        offset: size,
        done: true,
        duplicate: Some(true),
    }
}

fn state_send(state: &State, device_id: &str, send_id: Option<&str>) -> Option<IncomingFile> {
    let id = state
        .by_send
        .get(&(device_id.to_string(), send_id?.to_string()))?;
    state.files.get(id).cloned()
}

fn track(state: &mut State, file: &IncomingFile) {
    state.files.insert(file.id.clone(), file.clone());
    if let Some(send) = &file.send_id {
        state
            .by_send
            .insert((file.device_id.clone(), send.clone()), file.id.clone());
    }
    if !file.done
        && let Some(source) = &file.source_id
    {
        state
            .by_source
            .insert((file.device_id.clone(), source.clone()), file.id.clone());
    }
}

fn untrack(state: &mut State, file: &IncomingFile) {
    if let Some(source) = &file.source_id {
        let key = (file.device_id.clone(), source.clone());
        if state.by_source.get(&key) == Some(&file.id) {
            state.by_source.remove(&key);
        }
    }
}

fn last_activity(file: &IncomingFile) -> i64 {
    std::fs::metadata(file.part_path())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(file.started, |d| d.as_millis() as i64)
}

// Another file may take the name between the check and the move, and a virus scanner may hold the
// part file for a moment.
async fn move_into_place(file: &IncomingFile, part: &Path) -> std::io::Result<PathBuf> {
    // A virus scanner may hold the part file for a moment.
    for attempt in 0.. {
        match names::move_into(Path::new(&file.directory), &file.name, part) {
            Err(e) if attempt < 20 => {
                let _ = e;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            done => return done,
        }
    }
    unreachable!()
}

async fn discard_body(body: &mut Body<'_>, length: u64) {
    // A body the client holds back (Expect: 100-continue) is never sent, so there is nothing to read.
    if body.is_withheld() {
        return;
    }
    let mut buffer = vec![0u8; 64 * 1024];
    let mut left = length;
    while left > 0 {
        let limit = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        match body.read(&mut buffer[..limit]).await {
            Ok(n) if n > 0 => left -= n as u64,
            _ => return,
        }
    }
}

async fn discard_body_until(body: &mut Body<'_>, length: u64, cancel: &Notify) {
    tokio::select! {
        () = discard_body(body, length) => {}
        () = cancel.notified() => {}
    }
}
