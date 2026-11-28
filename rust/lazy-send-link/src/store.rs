//! What the host keeps between runs: the paired guests, the received texts and links, the
//! source ids received per guest and the queue of what waits for each guest. JSON files, written
//! whole through a temporary file and renamed; one that cannot be read is kept as `.bad`.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::proto::{self, OutboxEntry};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use subtle::ConstantTimeEq;
use tokio::sync::Notify;

/// Milliseconds since the epoch; tests move it.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    })
}

pub(crate) fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(bytes) = std::fs::read(path) else {
        return T::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        let _ = std::fs::rename(path, path.with_extension("bad"));
        T::default()
    })
}

pub(crate) fn save_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("{}.tmp", proto::new_id()));
    let mut file = std::fs::File::create(&temp)?;
    file.write_all(&serde_json::to_vec(value).map_err(std::io::Error::other)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub secret_hash: String,
    pub paired: Option<i64>,
    pub last_seen: Option<i64>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DevicesFile {
    desktop_id: String,
    devices: Vec<PairedDevice>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PairError {
    TooManyDevices,
    Io,
}

pub struct PairedDevices {
    path: PathBuf,
    file: Mutex<DevicesFile>,
}

const LAST_SEEN_RESOLUTION_MS: i64 = 60_000;

impl PairedDevices {
    pub fn open(path: PathBuf) -> Self {
        let mut file: DevicesFile = load_json(&path);
        if !proto::is_valid_id(&file.desktop_id) {
            file.desktop_id = proto::new_id();
            let _ = save_json(&path, &file);
        }
        Self {
            path,
            file: Mutex::new(file),
        }
    }

    pub fn desktop_id(&self) -> String {
        self.file.lock().unwrap().desktop_id.clone()
    }

    pub fn devices(&self) -> Vec<PairedDevice> {
        self.file.lock().unwrap().devices.clone()
    }

    /// Makes the guest's secret, keeps its hash and returns the secret (base64url) once.
    pub fn pair(
        &self,
        id: &str,
        name: &str,
        platform: &str,
        app_version: &str,
        now: i64,
    ) -> Result<String, PairError> {
        let mut secret = [0u8; proto::SECRET_BYTES];
        getrandom::fill(&mut secret).expect("the system has no random source");
        let mut file = self.file.lock().unwrap();
        let others: Vec<_> = file
            .devices
            .iter()
            .filter(|d| d.id != id)
            .cloned()
            .collect();
        if others.len() >= proto::MAX_DEVICES {
            return Err(PairError::TooManyDevices);
        }
        let previous = std::mem::take(&mut file.devices);
        file.devices = others;
        file.devices.push(PairedDevice {
            id: id.into(),
            name: proto::clean_name(name),
            platform: proto::clean_name(platform),
            app_version: proto::clean_name(app_version),
            secret_hash: proto::hex(&Sha256::digest(secret)),
            paired: Some(now),
            last_seen: Some(now),
        });
        if save_json(&self.path, &*file).is_err() {
            file.devices = previous;
            return Err(PairError::Io);
        }
        Ok(proto::base64url(&secret))
    }

    pub fn authenticate(
        &self,
        id: Option<&str>,
        secret: Option<&str>,
        now: i64,
    ) -> Option<PairedDevice> {
        let id = id.filter(|id| proto::is_valid_id(id))?;
        let bytes = proto::decode_base64url(secret?).filter(|b| b.len() == proto::SECRET_BYTES)?;
        let presented = Sha256::digest(&bytes);
        let mut file = self.file.lock().unwrap();
        let index = file.devices.iter().position(|d| d.id == id)?;
        let stored = proto::from_hex(&file.devices[index].secret_hash).filter(|s| s.len() == 32)?;
        if !bool::from(presented.as_slice().ct_eq(&stored)) {
            return None;
        }
        let device = &mut file.devices[index];
        if device
            .last_seen
            .is_none_or(|seen| now - seen >= LAST_SEEN_RESOLUTION_MS || now < seen)
        {
            device.last_seen = Some(now);
            let copy = device.clone();
            let _ = save_json(&self.path, &*file);
            return Some(copy);
        }
        Some(device.clone())
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut file = self.file.lock().unwrap();
        let before = file.devices.len();
        file.devices.retain(|d| d.id != id);
        let removed = file.devices.len() != before;
        if removed {
            let _ = save_json(&self.path, &*file);
        }
        removed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedItem {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    pub received: i64,
    #[serde(default)]
    pub send_id: Option<String>,
    #[serde(default)]
    pub clip: Option<bool>,
}

#[derive(Default, Serialize, Deserialize)]
struct HistoryFile {
    items: Vec<ReceivedItem>,
}

pub const HISTORY_MAX_ITEMS: usize = 500;
pub const HISTORY_MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

pub struct ReceivedHistory {
    path: PathBuf,
    file: Mutex<HistoryFile>,
}

impl ReceivedHistory {
    pub fn open(path: PathBuf) -> Self {
        Self {
            file: Mutex::new(load_json(&path)),
            path,
        }
    }

    pub fn items(&self) -> Vec<ReceivedItem> {
        self.file.lock().unwrap().items.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        device: &PairedDevice,
        kind: &str,
        text: Option<&str>,
        url: Option<&str>,
        now: i64,
        id: Option<String>,
        send_id: Option<String>,
        clip: bool,
    ) -> ReceivedItem {
        let item = ReceivedItem {
            id: id.unwrap_or_else(proto::new_id),
            device_id: device.id.clone(),
            device_name: device.name.clone(),
            kind: kind.into(),
            text: text.map(Into::into),
            url: url.map(Into::into),
            received: now,
            send_id,
            clip: clip.then_some(true),
        };
        let mut file = self.file.lock().unwrap();
        file.items.insert(0, item.clone());
        let mut bytes = 0;
        let mut keep = 0;
        for entry in &file.items {
            bytes += entry.text.as_deref().map_or(0, str::len)
                + entry.url.as_deref().map_or(0, str::len);
            if keep >= HISTORY_MAX_ITEMS || (keep > 0 && bytes > HISTORY_MAX_TEXT_BYTES) {
                break;
            }
            keep += 1;
        }
        file.items.truncate(keep);
        let _ = save_json(&self.path, &*file);
        item
    }

    pub fn find_send(&self, device_id: &str, send_id: &str, now: i64) -> Option<ReceivedItem> {
        self.file
            .lock()
            .unwrap()
            .items
            .iter()
            .find(|i| {
                i.send_id.as_deref() == Some(send_id)
                    && i.device_id == device_id
                    && now - i.received <= proto::DONE_KEPT_MS
            })
            .cloned()
    }
}

/// The source ids received from each guest, one file per guest, one id a line.
pub struct GalleryIndex {
    directory: PathBuf,
    by_device: Mutex<HashMap<String, HashSet<String>>>,
}

impl GalleryIndex {
    pub fn open(directory: PathBuf) -> Self {
        Self {
            directory,
            by_device: Mutex::new(HashMap::new()),
        }
    }

    fn path_of(&self, device_id: &str) -> PathBuf {
        self.directory.join(format!("{device_id}.txt"))
    }

    fn with_set<R>(&self, device_id: &str, f: impl FnOnce(&mut HashSet<String>) -> R) -> R {
        let mut map = self.by_device.lock().unwrap();
        let set = map.entry(device_id.to_string()).or_insert_with(|| {
            std::fs::read_to_string(self.path_of(device_id))
                .map(|text| {
                    text.lines()
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default()
        });
        f(set)
    }

    pub fn contains(&self, device_id: &str, source_id: &str) -> bool {
        self.with_set(device_id, |set| set.contains(source_id))
    }

    /// The ids not received yet, in the order given, each once.
    pub fn missing(&self, device_id: &str, ids: &[String]) -> Vec<String> {
        self.with_set(device_id, |known| {
            let mut seen = HashSet::new();
            ids.iter()
                .filter(|id| !known.contains(*id) && seen.insert(id.as_str()))
                .cloned()
                .collect()
        })
    }

    pub fn add(&self, device_id: &str, source_id: &str) -> std::io::Result<()> {
        let added = self.with_set(device_id, |set| set.insert(source_id.to_string()));
        if !added {
            return Ok(());
        }
        std::fs::create_dir_all(&self.directory)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path_of(device_id))?;
        writeln!(file, "{source_id}")
    }

    pub fn clear(&self, device_id: &str) {
        self.by_device.lock().unwrap().remove(device_id);
        let _ = std::fs::remove_file(self.path_of(device_id));
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutboxItem {
    pub id: String,
    pub device_id: String,
    pub kind: String,
    pub text: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub name: Option<String>,
    pub size: Option<i64>,
    pub mime: Option<String>,
    pub source_id: Option<String>,
    /// Milliseconds since the epoch.
    pub taken: Option<i64>,
    pub clip: bool,
    pub queued: i64,
}

impl OutboxItem {
    fn clip_is_fresh(&self, now: i64) -> bool {
        self.clip && now - self.queued <= proto::CLIP_MAX_AGE_MS
    }

    pub fn to_entry(&self, now: i64) -> OutboxEntry {
        OutboxEntry {
            id: self.id.clone(),
            kind: self.kind.clone(),
            text: self.text.clone(),
            url: self.url.clone(),
            name: self.name.clone(),
            size: self.size,
            mime: self.mime.clone(),
            source_id: self.source_id.clone(),
            taken: self
                .taken
                .filter(|&t| crate::names::is_plausible_year(t))
                .map(crate::names::format_iso),
            clip: self.clip_is_fresh(now).then_some(true),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct OutboxFile {
    items: Vec<OutboxItem>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum QueueError {
    /// The text is empty or too long, or the address is not http or https.
    Invalid,
    /// 1000 items already wait for this guest.
    Full,
    /// The file is not there.
    NoFile,
}

pub struct Outbox {
    path: PathBuf,
    clock: Clock,
    file: Mutex<OutboxFile>,
    changed: Notify,
}

impl Outbox {
    pub fn open(path: PathBuf, clock: Clock) -> Self {
        Self {
            file: Mutex::new(load_json(&path)),
            path,
            clock,
            changed: Notify::new(),
        }
    }

    pub fn queue_text(
        &self,
        device_id: &str,
        text: &str,
        clip: bool,
    ) -> Result<OutboxItem, QueueError> {
        if text.is_empty() || text.len() > proto::MAX_TEXT_BYTES {
            return Err(QueueError::Invalid);
        }
        self.add(
            OutboxItem {
                kind: proto::KIND_TEXT.into(),
                text: Some(text.into()),
                clip,
                ..Default::default()
            },
            device_id,
        )
    }

    pub fn queue_link(
        &self,
        device_id: &str,
        url: &str,
        clip: bool,
    ) -> Result<OutboxItem, QueueError> {
        if !proto::is_acceptable_url(url) {
            return Err(QueueError::Invalid);
        }
        self.add(
            OutboxItem {
                kind: proto::KIND_LINK.into(),
                url: Some(url.into()),
                clip,
                ..Default::default()
            },
            device_id,
        )
    }

    /// Queues a file that stays where it is and is read when downloaded. A `source_id` marks it as a
    /// gallery file, `taken` is when the asset was taken (milliseconds since the epoch).
    pub fn queue_file(
        &self,
        device_id: &str,
        path: &Path,
        mime: Option<&str>,
        source_id: Option<&str>,
        taken: Option<i64>,
        clip: bool,
    ) -> Result<OutboxItem, QueueError> {
        let meta = std::fs::metadata(path).map_err(|_| QueueError::NoFile)?;
        if !meta.is_file() {
            return Err(QueueError::NoFile);
        }
        let full = std::path::absolute(path).map_err(|_| QueueError::NoFile)?;
        self.add(
            OutboxItem {
                kind: proto::KIND_FILE.into(),
                path: Some(full.to_string_lossy().into_owned()),
                name: full.file_name().map(|n| n.to_string_lossy().into_owned()),
                size: Some(meta.len() as i64),
                mime: mime.map(Into::into),
                source_id: source_id.map(Into::into),
                taken,
                clip,
                ..Default::default()
            },
            device_id,
        )
    }

    /// Items still worth clipping go first, so a guest that takes them in order is not held up by a gallery feed.
    pub fn pending(&self, device_id: &str) -> Vec<OutboxItem> {
        let now = (self.clock)();
        let file = self.file.lock().unwrap();
        let (fresh, rest): (Vec<_>, Vec<_>) = file
            .items
            .iter()
            .filter(|i| i.device_id == device_id)
            .cloned()
            .partition(|i| i.clip_is_fresh(now));
        fresh.into_iter().chain(rest).collect()
    }

    pub fn find(&self, device_id: &str, id: &str) -> Option<OutboxItem> {
        self.file
            .lock()
            .unwrap()
            .items
            .iter()
            .find(|i| i.device_id == device_id && i.id == id)
            .cloned()
    }

    /// What waits for the guest; with nothing pending, holds up to `wait_ms` for something to be queued.
    pub async fn wait(&self, device_id: &str, wait_ms: u64) -> Vec<OutboxItem> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
        loop {
            let signal = self.changed.notified();
            tokio::pin!(signal);
            // Registered before looking, so an item queued in between wakes this wait.
            signal.as_mut().enable();
            let items = self.pending(device_id);
            if !items.is_empty() || wait_ms == 0 {
                return items;
            }
            if tokio::time::timeout_at(deadline, signal).await.is_err() {
                return self.pending(device_id);
            }
        }
    }

    pub fn acknowledge(&self, device_id: &str, id: &str) -> bool {
        let mut file = self.file.lock().unwrap();
        let before = file.items.len();
        file.items
            .retain(|i| !(i.device_id == device_id && i.id == id));
        let removed = file.items.len() != before;
        if removed {
            let _ = save_json(&self.path, &*file);
        }
        removed
    }

    pub fn clear(&self, device_id: &str) {
        let mut file = self.file.lock().unwrap();
        let before = file.items.len();
        file.items.retain(|i| i.device_id != device_id);
        if file.items.len() != before {
            let _ = save_json(&self.path, &*file);
        }
    }

    fn add(&self, mut item: OutboxItem, device_id: &str) -> Result<OutboxItem, QueueError> {
        let mut file = self.file.lock().unwrap();
        if file
            .items
            .iter()
            .filter(|i| i.device_id == device_id)
            .count()
            >= proto::MAX_OUTBOX_ITEMS_PER_DEVICE
        {
            return Err(QueueError::Full);
        }
        item.id = proto::new_id();
        item.device_id = device_id.into();
        item.queued = (self.clock)();
        file.items.push(item.clone());
        let _ = save_json(&self.path, &*file);
        drop(file);
        self.changed.notify_waiters();
        Ok(item)
    }
}
