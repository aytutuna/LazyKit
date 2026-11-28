//! Lazy Send's link: the host and guest of protocol version 1, over TLS pinned to the host's key.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

mod body;
pub mod host;
pub mod http;
pub mod identity;
pub mod inbox;
pub mod limiter;
pub mod names;
pub mod proto;
mod response;
mod router;
mod server;
pub mod store;

pub use host::{Host, HostConfig, HostError, PairingOffer, is_private_peer};
pub use identity::Identity;
pub use router::HostEvents;
pub use server::ServerOptions;
