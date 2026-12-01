//! Lazy Send's link for Swift, Kotlin and C#: the host a computer or a phone runs while its app is
//! open, and the guest side that pairs, sends and collects. The app brings what only the platform
//! knows through [`SendPlatform`] and hears what happens through [`SendHostEvents`].
//! Copyright (c) 2026 Alazy Inc. All rights reserved.

use async_trait::async_trait;
use lazy_send_link::client::LinkError as InnerError;
use lazy_send_link::guest::{
    Connector, FileOptions, GalleryAsset, Received, Receiver, Sender, Taken,
};
use lazy_send_link::store::{GalleryIndex, OutboxItem, PairedDevice, ReceivedItem, system_clock};
use lazy_send_link::{Guest, Host, HostConfig, HostRecord, Identity, inbox};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum SendFailure {
    /// The network failed: no answer, a reset, a timeout.
    #[error("{reason}")]
    Network { reason: String },
    /// The other side refused: its status, error code, the sentence to show and, for
    /// `offsetMismatch`, where to continue.
    #[error("{reason}")]
    Refused {
        status: u16,
        code: String,
        reason: String,
        offset: Option<i64>,
    },
    /// A file of this device could not be read; sending it again will not help.
    #[error("{reason}")]
    LocalFile { reason: String },
    /// This device has no room for what the host sent; the item stays queued on the host.
    #[error("{reason}")]
    DiskFull { reason: String },
    /// The receive folder cannot be made or opened (a drive that is not there); the item stays queued.
    #[error("{reason}")]
    FolderUnusable { reason: String },
    #[error("{reason}")]
    Invalid { reason: String },
    #[error("unexpected error in native code: {reason}")]
    Unexpected { reason: String },
}

impl From<InnerError> for SendFailure {
    fn from(e: InnerError) -> Self {
        match e {
            InnerError::Io(reason) => Self::Network { reason },
            InnerError::Local(reason) => Self::LocalFile { reason },
            InnerError::DiskFull(reason) => Self::DiskFull { reason },
            InnerError::FolderUnusable(reason) => Self::FolderUnusable { reason },
            InnerError::Refused {
                status,
                code,
                message,
                offset,
            } => Self::Refused {
                status,
                code,
                reason: message,
                offset,
            },
        }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for SendFailure {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Unexpected {
            reason: error.reason,
        }
    }
}

fn checked_device(id: &str) -> Result<(), SendFailure> {
    if lazy_send_link::proto::is_valid_id(id) {
        Ok(())
    } else {
        Err(invalid("not a device id"))
    }
}

fn checked_send_id(send_id: &Option<String>) -> Result<(), SendFailure> {
    match send_id {
        Some(id) if !lazy_send_link::proto::is_valid_send_id(id) => Err(invalid("not a send id")),
        _ => Ok(()),
    }
}

fn invalid(e: impl std::fmt::Display) -> SendFailure {
    SendFailure::Invalid {
        reason: e.to_string(),
    }
}

/// What only the platform knows.
#[uniffi::export(with_foreign)]
pub trait SendPlatform: Send + Sync {
    /// Free bytes on the drive that holds `path`.
    fn free_bytes(&self, path: String) -> u64;
    /// The local zone's offset from UTC in seconds at `at_ms` (milliseconds since the epoch), for
    /// the month folder of a gallery file.
    fn local_offset_seconds(&self, at_ms: i64) -> i32;
    /// The addresses of this device now, for `hello`.
    fn addresses(&self) -> Vec<String>;
    /// Whether a peer is on the network the link serves.
    fn allow_peer(&self, address: String, local: String) -> bool;
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    /// Milliseconds since the epoch.
    pub paired_ms: Option<i64>,
    /// Milliseconds since the epoch; kept to the minute.
    pub last_seen_ms: Option<i64>,
}

impl From<&PairedDevice> for SendDevice {
    fn from(d: &PairedDevice) -> Self {
        Self {
            id: d.id.clone(),
            name: d.name.clone(),
            platform: d.platform.clone(),
            app_version: d.app_version.clone(),
            paired_ms: d.paired,
            last_seen_ms: d.last_seen,
        }
    }
}

/// A text or link received, as the host's history keeps it.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SendHistoryItem {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    /// `text` or `link`.
    pub kind: String,
    pub text: Option<String>,
    pub url: Option<String>,
    pub received_ms: i64,
    pub clip: bool,
}

/// Something that waits in the host's outbox for a guest to take.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SendOutboxItem {
    pub id: String,
    pub device_id: String,
    /// `text`, `link` or `file`.
    pub kind: String,
    pub text: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub name: Option<String>,
    pub size: Option<i64>,
    pub mime: Option<String>,
    pub source_id: Option<String>,
    pub taken_ms: Option<i64>,
    pub clip: bool,
    pub queued_ms: i64,
}

impl From<OutboxItem> for SendOutboxItem {
    fn from(i: OutboxItem) -> Self {
        Self {
            id: i.id,
            device_id: i.device_id,
            kind: i.kind,
            text: i.text,
            url: i.url,
            path: i.path,
            name: i.name,
            size: i.size,
            mime: i.mime,
            source_id: i.source_id,
            taken_ms: i.taken,
            clip: i.clip,
            queued_ms: i.queued,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendReceivedText {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    pub kind: String,
    pub text: Option<String>,
    pub url: Option<String>,
    pub clip: bool,
    /// Milliseconds since the epoch, as the history keeps it.
    pub received_ms: i64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendReceivedFile {
    pub device_id: String,
    pub device_name: String,
    pub path: String,
    pub size: u64,
    pub source_id: Option<String>,
    pub clip: bool,
}

/// What the host tells the app, and the one question it asks.
#[uniffi::export(with_foreign)]
#[async_trait]
pub trait SendHostEvents: Send + Sync {
    /// Whether the guest that presented a valid token may pair; `match_code` is the six digits both
    /// screens show. No answer within 120 seconds counts as no.
    async fn approve_pairing(
        &self,
        guest_id: String,
        guest_name: String,
        platform: String,
        match_code: String,
    ) -> bool;
    fn device_paired(&self, device: SendDevice);
    fn device_removed(&self, device: SendDevice);
    fn text_received(&self, item: SendReceivedText);
    fn file_received(&self, file: SendReceivedFile);
    /// The question of `approve_pairing` for this guest is over, answered or not (a timeout, a
    /// guest that hung up): its dialog, if still open, can close. Only called for a guest that was
    /// asked about, so a request with a wrong or used token does not close another guest's dialog.
    fn approval_settled(&self, guest_id: String);
}

struct Events(Arc<dyn SendHostEvents>);

#[async_trait]
impl lazy_send_link::HostEvents for Events {
    async fn approve_pairing(
        &self,
        request: &lazy_send_link::proto::PairRequest,
        match_code: &str,
    ) -> bool {
        self.0
            .approve_pairing(
                request.phone_id.clone(),
                request.phone_name.clone(),
                request.platform.clone(),
                match_code.into(),
            )
            .await
    }

    fn device_paired(&self, device: &PairedDevice) {
        self.0.device_paired(device.into());
    }

    fn device_removed(&self, device: &PairedDevice) {
        self.0.device_removed(device.into());
    }

    fn text_received(&self, item: &ReceivedItem) {
        self.0.text_received(SendReceivedText {
            id: item.id.clone(),
            device_id: item.device_id.clone(),
            device_name: item.device_name.clone(),
            kind: item.kind.clone(),
            text: item.text.clone(),
            url: item.url.clone(),
            clip: item.clip == Some(true),
            received_ms: item.received,
        });
    }

    fn approval_settled(&self, guest_id: &str) {
        self.0.approval_settled(guest_id.into());
    }

    fn file_received(&self, file: &inbox::ReceivedFile) {
        self.0.file_received(SendReceivedFile {
            device_id: file.device_id.clone(),
            device_name: file.device_name.clone(),
            path: file.path.to_string_lossy().into_owned(),
            size: file.size,
            source_id: file.source_id.clone(),
            clip: file.clip,
        });
    }
}

/// Signs for a key the app keeps and cannot hand over (a Windows key marked not exportable).
#[uniffi::export(with_foreign)]
pub trait SendSigner: Send + Sync {
    /// ECDSA on P-256 over the SHA-256 of `message`, DER encoded (the format of RFC 3279).
    fn sign(&self, message: Vec<u8>) -> Result<Vec<u8>, SendFailure>;
}

struct ForeignSigner(Arc<dyn SendSigner>);

impl lazy_send_link::identity::MessageSigner for ForeignSigner {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, String> {
        self.0.sign(message.to_vec()).map_err(|e| e.to_string())
    }
}

/// The host's own key and certificate. The app keeps them (the certificate may be renewed on the same key).
#[derive(uniffi::Object)]
pub struct SendIdentity {
    inner: Identity,
}

#[uniffi::export]
impl SendIdentity {
    #[uniffi::constructor]
    pub fn generate(name: String) -> Result<Arc<Self>, SendFailure> {
        Ok(Arc::new(Self {
            inner: Identity::generate(&name).map_err(invalid)?,
        }))
    }

    #[uniffi::constructor]
    pub fn from_der(certificate: Vec<u8>, key_pkcs8: Vec<u8>) -> Result<Arc<Self>, SendFailure> {
        Ok(Arc::new(Self {
            inner: Identity::from_der(certificate, key_pkcs8).map_err(invalid)?,
        }))
    }

    /// A certificate whose key stays with the app: the fingerprint is the certificate's, so a phone
    /// that pinned it before keeps trusting it. Cannot be renewed here.
    #[uniffi::constructor]
    pub fn from_signer(
        certificate: Vec<u8>,
        signer: Arc<dyn SendSigner>,
    ) -> Result<Arc<Self>, SendFailure> {
        Ok(Arc::new(Self {
            inner: Identity::from_signer(certificate, Arc::new(ForeignSigner(signer)))
                .map_err(invalid)?,
        }))
    }

    /// A fresh certificate on the same key, so every pin stays good.
    pub fn renewed(&self, name: String) -> Result<Arc<Self>, SendFailure> {
        if self.inner.key_pkcs8_der().is_empty() {
            return Err(invalid(
                "this identity's key is kept by the app, which renews the certificate itself",
            ));
        }
        Ok(Arc::new(Self {
            inner: Identity::self_signed(&name, self.inner.key_pkcs8_der()).map_err(invalid)?,
        }))
    }

    /// Takes a renewed certificate of the same key into use, in a host that already runs on this
    /// identity. Refused for another key.
    pub fn replace_certificate(&self, certificate: Vec<u8>) -> Result<(), SendFailure> {
        self.inner.replace_certificate(certificate).map_err(invalid)
    }

    pub fn certificate_der(&self) -> Vec<u8> {
        self.inner.certificate_der().to_vec()
    }

    pub fn key_pkcs8_der(&self) -> Vec<u8> {
        self.inner.key_pkcs8_der().to_vec()
    }

    pub fn fingerprint(&self) -> Vec<u8> {
        self.inner.fingerprint().to_vec()
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendHostSettings {
    /// Where the host keeps what it must remember between runs.
    pub state_dir: String,
    /// The folder received files go under.
    pub receive_root: String,
    /// The name guests see.
    pub name: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendPairingOffer {
    /// The pairing link (`lazysend://pair?...`) for the QR code.
    pub link: String,
    /// 8 characters without the dash.
    pub short_code: String,
    /// The six digits both screens show when the guest scanned the code, spaced 3 and 3.
    pub check_code: String,
    /// The six digits both screens show when the guest typed the short code, spaced 3 and 3.
    pub match_code: String,
}

fn pairing_offer(
    offer: lazy_send_link::host::PairingOffer,
) -> Result<SendPairingOffer, SendFailure> {
    Ok(SendPairingOffer {
        link: offer
            .uri
            .format()
            .ok_or_else(|| invalid("the pairing code cannot be written"))?,
        short_code: offer.short_code,
        check_code: lazy_link::spaced(&offer.check_code),
        match_code: lazy_link::spaced(&offer.match_code),
    })
}

#[derive(uniffi::Object)]
pub struct SendHost {
    inner: Host,
    receive_root: Arc<std::sync::Mutex<PathBuf>>,
}

#[uniffi::export(async_runtime = "tokio")]
impl SendHost {
    #[uniffi::constructor]
    pub async fn open(
        settings: SendHostSettings,
        identity: Arc<SendIdentity>,
        platform: Arc<dyn SendPlatform>,
        events: Arc<dyn SendHostEvents>,
    ) -> Result<Arc<Self>, SendFailure> {
        let receive_root = Arc::new(std::sync::Mutex::new(PathBuf::from(&settings.receive_root)));
        let mut config = HostConfig::new(
            identity.inner.clone(),
            PathBuf::from(&settings.state_dir),
            PathBuf::from(&settings.receive_root),
            &settings.name,
        );
        let current = receive_root.clone();
        config.receive_root = Arc::new(move || current.lock().unwrap().clone());
        let on = platform.clone();
        config.free_space =
            Arc::new(move |path: &Path| on.free_bytes(path.to_string_lossy().into_owned()));
        let on = platform.clone();
        config.local_offset = Arc::new(move |at| on.local_offset_seconds(at));
        let on = platform.clone();
        config.addresses = Arc::new(move || on.addresses());
        let on = platform;
        config.options.allow_peer = Some(Arc::new(move |address, local| {
            on.allow_peer(address.to_string(), local.to_string())
        }));
        config.events = Arc::new(Events(events));
        let inner = Host::open(config).await.map_err(invalid)?;
        Ok(Arc::new(Self {
            inner,
            receive_root,
        }))
    }

    /// Where files that start arriving from now on go; transfers under way finish where they began.
    pub fn set_receive_root(&self, path: String) -> Result<(), SendFailure> {
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(invalid("the receive folder must be an absolute path"));
        }
        *self.receive_root.lock().unwrap() = path;
        Ok(())
    }

    /// Starts listening (the system picks a port when `port` is 0 or taken) and returns the port.
    pub async fn start(&self, port: u16) -> Result<u16, SendFailure> {
        self.inner.start(port, None).await.map_err(invalid)
    }

    pub async fn stop(&self) {
        self.inner.stop().await;
    }

    pub fn port(&self) -> Option<u16> {
        self.inner.port()
    }

    pub fn host_id(&self) -> String {
        self.inner.desktop_id()
    }

    pub fn set_name(&self, name: String) {
        self.inner.set_name(&name);
    }

    pub fn open_pairing(&self, addresses: Vec<String>) -> Result<SendPairingOffer, SendFailure> {
        pairing_offer(self.inner.open_pairing(addresses).map_err(invalid)?)
    }

    /// The code of the pairing that is open, with these addresses; `None` when it expired, was
    /// used or was closed.
    pub fn current_pairing(&self, addresses: Vec<String>) -> Option<SendPairingOffer> {
        self.inner
            .pairing_offer(addresses)
            .and_then(|offer| pairing_offer(offer).ok())
    }

    pub fn close_pairing(&self) {
        self.inner.close_pairing();
    }

    /// Guests that presented a valid token and wait for the user's answer.
    pub fn awaiting_approval(&self) -> u64 {
        self.inner.awaiting_approval() as u64
    }

    pub fn devices(&self) -> Vec<SendDevice> {
        self.inner.devices().iter().map(SendDevice::from).collect()
    }

    pub async fn remove_device(&self, id: String) -> bool {
        self.inner.remove_device(&id).await
    }

    /// The texts and links received, newest first.
    pub fn history(&self) -> Vec<SendHistoryItem> {
        self.inner
            .history()
            .into_iter()
            .map(|i| SendHistoryItem {
                id: i.id,
                device_id: i.device_id,
                device_name: i.device_name,
                kind: i.kind,
                text: i.text,
                url: i.url,
                received_ms: i.received,
                clip: i.clip == Some(true),
            })
            .collect()
    }

    /// What waits for the guest to take, in the order the host offers it.
    pub fn pending(&self, device_id: String) -> Vec<SendOutboxItem> {
        if checked_device(&device_id).is_err() {
            return Vec::new();
        }
        self.inner
            .outbox()
            .pending(&device_id)
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn find_pending(&self, device_id: String, id: String) -> Option<SendOutboxItem> {
        checked_device(&device_id).ok()?;
        self.inner.outbox().find(&device_id, &id).map(Into::into)
    }

    /// Takes an item back out of the outbox (withdrawn); whether it was still there.
    pub fn withdraw(&self, device_id: String, id: String) -> bool {
        checked_device(&device_id).is_ok() && self.inner.outbox().acknowledge(&device_id, &id)
    }

    /// Whether a gallery file from this guest is coming in now.
    pub fn receiving_gallery(&self, device_id: String) -> bool {
        self.inner
            .inbox()
            .in_progress()
            .iter()
            .any(|f| f.device_id == device_id && f.source_id.is_some())
    }

    /// Whether the source id was received from this guest before.
    pub fn gallery_contains(&self, device_id: String, source_id: String) -> bool {
        checked_device(&device_id).is_ok()
            && lazy_send_link::proto::is_valid_source_id(&source_id)
            && self.inner.gallery().contains(&device_id, &source_id)
    }

    /// Notes a source id as received, for a file that came another way (a cable import).
    pub fn gallery_add(&self, device_id: String, source_id: String) -> Result<(), SendFailure> {
        checked_device(&device_id)?;
        if !lazy_send_link::proto::is_valid_source_id(&source_id) {
            return Err(invalid("not a source id"));
        }
        self.inner
            .gallery()
            .add(&device_id, &source_id)
            .map_err(invalid)
    }

    pub fn queue_text(
        &self,
        device_id: String,
        text: String,
        clip: bool,
    ) -> Result<String, SendFailure> {
        Ok(self
            .inner
            .queue_text(&device_id, &text, clip)
            .map_err(invalid)?
            .id)
    }

    pub fn queue_link(
        &self,
        device_id: String,
        url: String,
        clip: bool,
    ) -> Result<String, SendFailure> {
        Ok(self
            .inner
            .queue_link(&device_id, &url, clip)
            .map_err(invalid)?
            .id)
    }

    /// Queues a file that stays where it is. A `source_id` marks a gallery file and `taken_ms` is
    /// when the asset was taken, in milliseconds since the epoch.
    pub fn queue_file(
        &self,
        device_id: String,
        path: String,
        mime: Option<String>,
        source_id: Option<String>,
        taken_ms: Option<i64>,
        clip: bool,
    ) -> Result<String, SendFailure> {
        let item = self
            .inner
            .queue_file(
                &device_id,
                Path::new(&path),
                mime.as_deref(),
                source_id.as_deref(),
                taken_ms,
                clip,
            )
            .map_err(invalid)?;
        Ok(item.id)
    }
}

/// Who this device is to the hosts it pairs with.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SendGuestInfo {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
}

impl From<SendGuestInfo> for Guest {
    fn from(g: SendGuestInfo) -> Self {
        Self {
            id: g.id,
            name: g.name,
            platform: g.platform,
            app_version: g.app_version,
        }
    }
}

/// A host this device is paired with. The app keeps the secret where only it can read it.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SendHostRecord {
    pub id: String,
    pub name: String,
    pub fingerprint: Vec<u8>,
    pub addresses: Vec<String>,
    pub port: u16,
    pub last_address: Option<String>,
    pub secret: String,
}

impl From<HostRecord> for SendHostRecord {
    fn from(r: HostRecord) -> Self {
        Self {
            id: r.id,
            name: r.name,
            fingerprint: r.fingerprint.to_vec(),
            addresses: r.addresses,
            port: r.port,
            last_address: r.last_address,
            secret: r.secret,
        }
    }
}

impl TryFrom<SendHostRecord> for HostRecord {
    type Error = SendFailure;

    fn try_from(r: SendHostRecord) -> Result<Self, SendFailure> {
        Ok(Self {
            id: r.id,
            name: r.name,
            fingerprint: <[u8; 32]>::try_from(r.fingerprint)
                .map_err(|_| invalid("a fingerprint is 32 bytes"))?,
            addresses: r.addresses,
            port: r.port,
            last_address: r.last_address,
            secret: r.secret,
        })
    }
}

/// Pairs with the host a pairing link names; the connection is pinned to its key from the start.
#[uniffi::export(async_runtime = "tokio")]
pub async fn send_pair_with_link(
    guest: SendGuestInfo,
    link: String,
) -> Result<SendHostRecord, SendFailure> {
    let uri = lazy_link::parse_pairing_uri(&link).map_err(|e| invalid(format!("{e:?}")))?;
    Ok(Guest::from(guest).pair_with_link(&uri).await?.into())
}

/// Asks the person whether the host's screen shows the same match digits.
#[uniffi::export(with_foreign)]
#[async_trait]
pub trait SendMatchConfirm: Send + Sync {
    async fn confirm(&self, match_code: String) -> bool;
}

/// Pairs with the host at `addresses` by the short code on its screen. On "no" nothing is sent
/// and the answer is `None`.
#[uniffi::export(async_runtime = "tokio")]
pub async fn send_pair_with_code(
    guest: SendGuestInfo,
    addresses: Vec<String>,
    port: u16,
    code: String,
    confirm: Arc<dyn SendMatchConfirm>,
) -> Result<Option<SendHostRecord>, SendFailure> {
    let record = Guest::from(guest)
        .pair_with_code(&addresses, port, &code, |digits| async move {
            confirm.confirm(lazy_link::spaced(&digits)).await
        })
        .await?;
    Ok(record.map(Into::into))
}

/// Tells the host to forget this device: for a host the person removes, or a pairing that was not kept.
#[uniffi::export(async_runtime = "tokio")]
pub async fn send_forget(host: SendHostRecord, guest_id: String) -> Result<(), SendFailure> {
    let mut connector = Connector::new(host.try_into()?, &guest_id);
    connector.connect().await?.forget_self().await?;
    Ok(())
}

#[uniffi::export(with_foreign)]
pub trait SendProgress: Send + Sync {
    /// The bytes of the file the host has.
    fn progress(&self, bytes: u64);
}

#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct SendFileOptions {
    /// Marks a gallery file; the host files it by month and remembers the id.
    pub source_id: Option<String>,
    /// The file's time to tell the host, in milliseconds since the epoch; its own when absent.
    pub modified_ms: Option<i64>,
    /// The id of this send; a retry or a run after a restart reuses it.
    pub send_id: Option<String>,
    pub clip: bool,
    pub mime: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendItemState {
    pub id: String,
    pub offset: u64,
    pub done: bool,
    pub duplicate: bool,
}

impl From<lazy_send_link::proto::ItemState> for SendItemState {
    fn from(s: lazy_send_link::proto::ItemState) -> Self {
        Self {
            id: s.id,
            offset: s.offset,
            done: s.done,
            duplicate: s.duplicate == Some(true),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendGalleryAsset {
    pub source_id: String,
    pub path: String,
    pub taken_ms: Option<i64>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendGallerySummary {
    pub sent: u64,
    pub already_there: u64,
    pub unreadable: u64,
}

/// Sends to one host, reconnecting when the network drops.
#[derive(uniffi::Object)]
pub struct SendSession {
    sender: Mutex<Sender>,
    cancelled: tokio::sync::watch::Sender<bool>,
}

impl SendSession {
    /// Runs `work` until it ends or the session is cancelled, which drops it where it stands.
    async fn until_cancelled<T>(
        &self,
        work: impl std::future::Future<Output = Result<T, InnerError>>,
    ) -> Result<T, SendFailure> {
        let mut cancelled = self.cancelled.subscribe();
        tokio::select! {
            result = work => Ok(result?),
            _ = cancelled.wait_for(|c| *c) => Err(SendFailure::Network { reason: "cancelled".into() }),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl SendSession {
    #[uniffi::constructor]
    pub fn new(host: SendHostRecord, guest_id: String) -> Result<Arc<Self>, SendFailure> {
        let connector = Connector::new(host.try_into()?, &guest_id);
        Ok(Arc::new(Self {
            sender: Mutex::new(Sender::new(connector)),
            cancelled: tokio::sync::watch::channel(false).0,
        }))
    }

    /// Ends what this session is doing, and anything it is asked to do later, with a network
    /// failure whose reason is `cancelled`. A send is cut off where it stands; the host keeps what
    /// it has until its own clean-up.
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    /// The host as it has been learned: addresses, the one that answered last, its name.
    pub async fn host(&self) -> SendHostRecord {
        self.sender.lock().await.host().clone().into()
    }

    pub async fn send_text(&self, text: String, clip: bool) -> Result<SendItemState, SendFailure> {
        self.send_text_as(text, clip, None).await
    }

    pub async fn send_link(&self, url: String, clip: bool) -> Result<SendItemState, SendFailure> {
        self.send_link_as(url, clip, None).await
    }

    /// `send_text` under the send id of a row the app keeps: sending that row again, also after a restart, is not stored twice.
    pub async fn send_text_as(
        &self,
        text: String,
        clip: bool,
        send_id: Option<String>,
    ) -> Result<SendItemState, SendFailure> {
        checked_send_id(&send_id)?;
        let state = self
            .until_cancelled(async {
                self.sender
                    .lock()
                    .await
                    .send_text_as(&text, clip, send_id.as_deref())
                    .await
            })
            .await?;
        Ok(state.into())
    }

    pub async fn send_link_as(
        &self,
        url: String,
        clip: bool,
        send_id: Option<String>,
    ) -> Result<SendItemState, SendFailure> {
        checked_send_id(&send_id)?;
        let state = self
            .until_cancelled(async {
                self.sender
                    .lock()
                    .await
                    .send_link_as(&url, clip, send_id.as_deref())
                    .await
            })
            .await?;
        Ok(state.into())
    }

    pub async fn send_file(
        &self,
        path: String,
        options: SendFileOptions,
        progress: Option<Arc<dyn SendProgress>>,
    ) -> Result<SendItemState, SendFailure> {
        let options = FileOptions {
            source_id: options.source_id,
            modified: options.modified_ms,
            send_id: options.send_id,
            clip: options.clip,
            mime: options.mime,
        };
        let report = progress.map(|p| move |bytes: u64| p.progress(bytes));
        let state = self
            .until_cancelled(async {
                self.sender
                    .lock()
                    .await
                    .send_file(
                        Path::new(&path),
                        options,
                        report.as_ref().map(|r| r as &(dyn Fn(u64) + Send + Sync)),
                    )
                    .await
            })
            .await?;
        Ok(state.into())
    }

    /// The source ids among `ids` (1000 at most) that the host does not have yet.
    pub async fn gallery_missing(&self, ids: Vec<String>) -> Result<Vec<String>, SendFailure> {
        if ids.len() > lazy_send_link::proto::MAX_GALLERY_CHECK_IDS {
            return Err(invalid("too many ids to check at once"));
        }
        self.until_cancelled(async { self.sender.lock().await.gallery_missing(&ids).await })
            .await
    }

    pub async fn send_gallery(
        &self,
        assets: Vec<SendGalleryAsset>,
        progress: Option<Arc<dyn SendProgress>>,
    ) -> Result<SendGallerySummary, SendFailure> {
        let assets: Vec<GalleryAsset> = assets
            .into_iter()
            .map(|a| GalleryAsset {
                source_id: a.source_id,
                path: PathBuf::from(a.path),
                taken: a.taken_ms,
            })
            .collect();
        let report = progress.map(|p| move |bytes: u64| p.progress(bytes));
        let summary = self
            .until_cancelled(async {
                self.sender
                    .lock()
                    .await
                    .send_gallery(
                        &assets,
                        report.as_ref().map(|r| r as &(dyn Fn(u64) + Send + Sync)),
                    )
                    .await
            })
            .await?;
        Ok(SendGallerySummary {
            sent: summary.sent as u64,
            already_there: summary.already_there as u64,
            unreadable: summary.unreadable as u64,
        })
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SendCollectedItem {
    /// The host's id of the item, to tell it from one already in the app's history after a restart.
    pub id: String,
    /// `text`, `link` or `file`.
    pub kind: String,
    pub text: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub size: u64,
    pub source_id: Option<String>,
    pub clip: bool,
}

/// Hears each item of the host's outbox as soon as it is taken, so a failure later in the batch
/// loses nothing. The collector is locked while it calls the sink: a sink must not call back into
/// the same collector.
#[uniffi::export(with_foreign)]
pub trait SendCollectSink: Send + Sync {
    fn item(&self, item: SendCollectedItem);
    /// An item that cannot be received however often it is asked for. It has been acknowledged.
    fn failed(&self, id: String, reason: String);
}

/// Takes what waits in a host's outbox.
#[derive(uniffi::Object)]
pub struct SendCollector {
    connector: Mutex<Connector>,
    receiver: Mutex<Receiver>,
    cancelled: tokio::sync::watch::Sender<bool>,
}

#[uniffi::export(async_runtime = "tokio")]
impl SendCollector {
    /// Files go under `root`, and the source ids received from this host are kept in `index_dir`.
    #[uniffi::constructor]
    pub fn new(
        host: SendHostRecord,
        guest_id: String,
        root: String,
        index_dir: String,
        platform: Arc<dyn SendPlatform>,
    ) -> Result<Arc<Self>, SendFailure> {
        let record: HostRecord = host.try_into()?;
        let receiver = Receiver::new(
            PathBuf::from(root),
            Arc::new(GalleryIndex::open(PathBuf::from(index_dir))),
            &record.id,
            system_clock(),
            Arc::new(move |at| platform.local_offset_seconds(at)),
        );
        Ok(Arc::new(Self {
            connector: Mutex::new(Connector::new(record, &guest_id)),
            receiver: Mutex::new(receiver),
            cancelled: tokio::sync::watch::channel(false).0,
        }))
    }

    /// Ends the ask in progress, and any later one, with a network failure whose reason is
    /// `cancelled`. An item not yet acknowledged stays queued on the host; the sink has heard every
    /// item taken before the cut.
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    /// The host as it has been learned: addresses, the one that answered last, its name.
    pub async fn host(&self) -> SendHostRecord {
        self.connector.lock().await.host.clone().into()
    }

    /// Asks the host once; with nothing pending it holds the request open up to `wait_seconds`.
    /// On an error the rest stays queued on the host: callers must back off before asking again,
    /// or a host that is down or a folder that is not there is asked in a tight loop.
    /// Every item goes to `sink` as it is taken. Returns whether the host holds more than one
    /// answer carries; ask again then.
    pub async fn collect(
        &self,
        wait_seconds: u64,
        sink: Arc<dyn SendCollectSink>,
    ) -> Result<bool, SendFailure> {
        let mut cancelled = self.cancelled.subscribe();
        let ask = async {
            let mut connector = self.connector.lock().await;
            let client = connector.connect().await?;
            let name = connector.host.name.clone();
            self.receiver
                .lock()
                .await
                .collect(&client, &name, wait_seconds, &mut |taken| match taken {
                    Taken::Item(item) => sink.item(collected_item(item)),
                    Taken::Failed { id, why } => sink.failed(id, why),
                })
                .await
        };
        tokio::select! {
            more = ask => Ok(more?),
            _ = cancelled.wait_for(|c| *c) => Err(SendFailure::Network { reason: "cancelled".into() }),
        }
    }
}

fn collected_item(item: Received) -> SendCollectedItem {
    match item {
        Received::Text { id, text, clip } => SendCollectedItem {
            id,
            kind: "text".into(),
            text: Some(text),
            url: None,
            path: None,
            size: 0,
            source_id: None,
            clip,
        },
        Received::Link { id, url, clip } => SendCollectedItem {
            id,
            kind: "link".into(),
            text: None,
            url: Some(url),
            path: None,
            size: 0,
            source_id: None,
            clip,
        },
        Received::File {
            id,
            path,
            size,
            source_id,
            clip,
        } => SendCollectedItem {
            id,
            kind: "file".into(),
            text: None,
            url: None,
            path: Some(path.to_string_lossy().into_owned()),
            size,
            source_id,
            clip,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct Platform;

    impl SendPlatform for Platform {
        fn free_bytes(&self, _path: String) -> u64 {
            u64::MAX
        }

        fn local_offset_seconds(&self, _at_ms: i64) -> i32 {
            0
        }

        fn addresses(&self) -> Vec<String> {
            vec!["127.0.0.1".into()]
        }

        fn allow_peer(&self, _address: String, _local: String) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct Heard {
        asked: StdMutex<Vec<String>>,
        texts: StdMutex<Vec<SendReceivedText>>,
        files: StdMutex<Vec<SendReceivedFile>>,
    }

    #[async_trait]
    impl SendHostEvents for Heard {
        async fn approve_pairing(
            &self,
            _id: String,
            name: String,
            _platform: String,
            _match: String,
        ) -> bool {
            self.asked.lock().unwrap().push(name);
            true
        }

        fn device_paired(&self, _device: SendDevice) {}

        fn device_removed(&self, _device: SendDevice) {}

        fn text_received(&self, item: SendReceivedText) {
            self.texts.lock().unwrap().push(item);
        }

        fn file_received(&self, file: SendReceivedFile) {
            self.files.lock().unwrap().push(file);
        }

        fn approval_settled(&self, _guest_id: String) {}
    }

    // The generated calls are polled by the foreign side's own executor, which has no Tokio
    // reactor; an export that does network work has to name the runtime that runs it.
    #[test]
    fn every_export_with_an_async_fn_names_the_runtime() {
        let source = include_str!("send.rs");
        let source = &source[..source.find("#[cfg(test)]").unwrap()];
        for chunk in source.split("#[uniffi::export").skip(1) {
            let chunk = chunk.split("#[derive").next().unwrap();
            if chunk.starts_with(']') && chunk.contains("async fn") {
                panic!(
                    "an export without async_runtime: {}",
                    chunk.lines().nth(1).unwrap_or("")
                );
            }
        }
    }

    #[test]
    fn a_full_disk_and_an_unusable_folder_are_their_own_failures() {
        assert!(matches!(
            SendFailure::from(InnerError::DiskFull("no room".into())),
            SendFailure::DiskFull { reason } if reason == "no room"
        ));
        assert!(matches!(
            SendFailure::from(InnerError::FolderUnusable("not there".into())),
            SendFailure::FolderUnusable { .. }
        ));
    }

    #[test]
    fn a_refusal_carries_its_sentence_as_reason() {
        let failure = SendFailure::from(InnerError::Refused {
            status: 409,
            code: "offsetMismatch".into(),
            message: "continue from the offset".into(),
            offset: Some(5),
        });
        assert!(
            matches!(&failure, SendFailure::Refused { reason, .. } if reason == "continue from the offset")
        );
    }

    #[derive(Default)]
    struct Sink {
        items: StdMutex<Vec<SendCollectedItem>>,
    }

    impl SendCollectSink for Sink {
        fn item(&self, item: SendCollectedItem) {
            self.items.lock().unwrap().push(item);
        }

        fn failed(&self, _id: String, _reason: String) {}
    }

    struct Yes;

    #[async_trait]
    impl SendMatchConfirm for Yes {
        async fn confirm(&self, _match_code: String) -> bool {
            true
        }
    }

    struct NoSigner;

    impl SendSigner for NoSigner {
        fn sign(&self, _message: Vec<u8>) -> Result<Vec<u8>, SendFailure> {
            Err(invalid("the key is gone"))
        }
    }

    #[test]
    fn an_identity_with_its_key_elsewhere_cannot_be_renewed_here() {
        let own = SendIdentity::generate("own".into()).unwrap();
        let kept = SendIdentity::from_signer(own.certificate_der(), Arc::new(NoSigner)).unwrap();
        assert_eq!(kept.fingerprint(), own.fingerprint());
        let failure = kept.renewed("again".into()).err().unwrap();
        assert!(
            matches!(&failure, SendFailure::Invalid { reason } if reason.contains("kept by the app")),
            "{failure:?}"
        );
        assert!(own.renewed("again".into()).is_ok());
    }

    #[tokio::test]
    async fn a_host_and_a_session_through_the_binding_surface() {
        let dir =
            std::env::temp_dir().join(format!("lazy-send-ffi-{}", lazy_send_link::proto::new_id()));
        let heard = Arc::new(Heard::default());
        let host = SendHost::open(
            SendHostSettings {
                state_dir: dir.join("state").to_string_lossy().into_owned(),
                receive_root: dir.join("received").to_string_lossy().into_owned(),
                name: "FFI PC".into(),
            },
            SendIdentity::generate("ffi".into()).unwrap(),
            Arc::new(Platform),
            heard.clone(),
        )
        .await
        .unwrap();
        let port = host.start(0).await.unwrap();
        let offer = host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
        let guest = SendGuestInfo {
            id: lazy_send_link::proto::new_id(),
            name: "FFI Phone".into(),
            platform: "android".into(),
            app_version: "1.0".into(),
        };
        let record = send_pair_with_link(guest.clone(), offer.link)
            .await
            .unwrap();
        assert_eq!(record.port, port);
        assert_eq!(host.devices().len(), 1);

        let session = SendSession::new(record.clone(), guest.id.clone()).unwrap();
        session
            .send_text("through the binding".into(), true)
            .await
            .unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, b"some file").unwrap();
        let state = session
            .send_file(
                file.to_string_lossy().into_owned(),
                SendFileOptions::default(),
                None,
            )
            .await
            .unwrap();
        assert!(state.done);
        assert_eq!(
            heard.texts.lock().unwrap()[0].text.as_deref(),
            Some("through the binding")
        );
        assert_eq!(heard.files.lock().unwrap().len(), 1);

        host.queue_text(guest.id.clone(), "back to you".into(), false)
            .unwrap();
        let collector = SendCollector::new(
            record,
            guest.id.clone(),
            dir.join("got").to_string_lossy().into_owned(),
            dir.join("index").to_string_lossy().into_owned(),
            Arc::new(Platform),
        )
        .unwrap();
        let sink = Arc::new(Sink::default());
        collector.collect(0, sink.clone()).await.unwrap();
        assert_eq!(
            sink.items.lock().unwrap()[0].text.as_deref(),
            Some("back to you")
        );

        let again = host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
        let by_code = send_pair_with_code(
            SendGuestInfo {
                id: lazy_send_link::proto::new_id(),
                ..guest
            },
            vec!["127.0.0.1".into()],
            port,
            again.short_code,
            Arc::new(Yes),
        )
        .await
        .unwrap();
        assert!(by_code.is_some());
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn views_of_the_host_and_a_cancelled_session() {
        let dir =
            std::env::temp_dir().join(format!("lazy-send-ffi-{}", lazy_send_link::proto::new_id()));
        let heard = Arc::new(Heard::default());
        let host = SendHost::open(
            SendHostSettings {
                state_dir: dir.join("state").to_string_lossy().into_owned(),
                receive_root: dir.join("received").to_string_lossy().into_owned(),
                name: "FFI PC".into(),
            },
            SendIdentity::generate("ffi".into()).unwrap(),
            Arc::new(Platform),
            heard.clone(),
        )
        .await
        .unwrap();
        host.start(0).await.unwrap();
        assert!(host.current_pairing(vec!["127.0.0.1".into()]).is_none());
        let offer = host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
        let again = host.current_pairing(vec!["127.0.0.1".into()]).unwrap();
        assert_eq!(again.short_code, offer.short_code);
        let guest = SendGuestInfo {
            id: lazy_send_link::proto::new_id(),
            name: "FFI Phone".into(),
            platform: "windows".into(),
            app_version: "1.0".into(),
        };
        let record = send_pair_with_link(guest.clone(), offer.link)
            .await
            .unwrap();
        assert!(host.current_pairing(vec![]).is_none());
        let device = &host.devices()[0];
        assert!(device.paired_ms.is_some());

        let session = SendSession::new(record.clone(), guest.id.clone()).unwrap();
        session.send_text("kept".into(), false).await.unwrap();
        // The same row sent twice under its id is stored once.
        let id = lazy_send_link::proto::new_send_id();
        session
            .send_text_as("twice".into(), false, Some(id.clone()))
            .await
            .unwrap();
        session
            .send_text_as("twice".into(), false, Some(id))
            .await
            .unwrap();
        assert!(
            session
                .send_text_as("bad".into(), false, Some("short".into()))
                .await
                .is_err()
        );
        let texts: Vec<_> = host.history().into_iter().map(|i| i.text).collect();
        assert_eq!(texts, [Some("twice".into()), Some("kept".into())]);

        let id = host
            .queue_text(guest.id.clone(), "waiting".into(), false)
            .unwrap();
        assert_eq!(host.pending(guest.id.clone())[0].id, id);
        assert!(host.find_pending(guest.id.clone(), id.clone()).is_some());
        assert!(host.withdraw(guest.id.clone(), id.clone()));
        assert!(host.find_pending(guest.id.clone(), id).is_none());
        assert!(!host.receiving_gallery(guest.id.clone()));
        host.gallery_add(guest.id.clone(), "asset-1".into())
            .unwrap();
        assert!(host.gallery_contains(guest.id.clone(), "asset-1".into()));

        host.set_receive_root(dir.join("elsewhere").to_string_lossy().into_owned())
            .unwrap();
        let note = dir.join("note.txt");
        std::fs::write(&note, b"hello").unwrap();
        session
            .send_file(
                note.to_string_lossy().into_owned(),
                SendFileOptions::default(),
                None,
            )
            .await
            .unwrap();
        assert!(heard.files.lock().unwrap()[0].path.contains("elsewhere"));

        session.cancel();
        let failure = session.send_text("late".into(), false).await.unwrap_err();
        assert!(matches!(failure, SendFailure::Network { reason } if reason == "cancelled"));

        let collector = SendCollector::new(
            record.clone(),
            guest.id.clone(),
            dir.join("got").to_string_lossy().into_owned(),
            dir.join("index").to_string_lossy().into_owned(),
            Arc::new(Platform),
        )
        .unwrap();
        collector.cancel();
        let sink = Arc::new(Sink::default());
        let cut = collector.collect(5, sink.clone()).await.unwrap_err();
        assert!(matches!(cut, SendFailure::Network { reason } if reason == "cancelled"));

        assert!(host.gallery_add("../x".into(), "a".into()).is_err());
        assert!(host.pending("../x".into()).is_empty());
        assert!(!host.withdraw("../x".into(), "a".into()));
        assert!(host.set_receive_root("relative".into()).is_err());
        host.gallery_add("usb-0123456789abcdef0123456789abcdef".into(), "a".into())
            .unwrap();

        send_forget(record, guest.id).await.unwrap();
        assert!(host.devices().is_empty());
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
