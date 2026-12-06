//! Shared plumbing of the Rusty services (U1): TLS, the listener loop, graceful shutdown,
//! logging, the `Context` every protocol crate is built from, and the seam traits of the plan
//! (`Accept`, `SecretSource`, `CertResolver`, `RateLimiter`, `QuotaPolicy`, `ServiceEvents`,
//! `OutboundEnqueue`).
//!
//! Protocol crates (`rusty-smtp`, `rusty-imap`) depend on this crate and talk to storage only
//! through the facades held by [`Context`]. Nothing here is global: every service is built from
//! `(config, trait objects)`.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing))]

mod accept;
mod budget;
mod change_feed;
mod context;
mod events;
mod gc;
mod heartbeat;
mod maintain;
mod hub;
mod listener;
mod logging;
mod named_peers;
mod outbound;
mod plan;
mod protocols;
pub mod proxy;
mod quota;
mod redact;
mod secret;
mod service;
mod throttle;
mod imap_pull;
mod migration;
mod index;
mod search;
mod transfer;
mod valkey_throttle;
mod cert_check;
mod host_cert_format;
mod sni;
mod tls;
pub mod second_factor;
pub mod totp;

pub use budget::MemoryBudget;
pub use change_feed::{ChangeFanout, ChangeFeedService};
pub use accept::{Accept, AsyncStream, BoxedStream, DirectTcp, DirectTls, PeerAllow, PeerInfo, DEFAULT_HANDSHAKE_TIMEOUT};
pub use context::Context;
pub use events::{RejectReason, ServiceEvent, ServiceEvents, TracingEvents};
pub use gc::{GcService, GcSummary};
pub use heartbeat::{instance_name, HeartbeatService, BEAT_EVERY};
pub use maintain::MaintainService;
pub use imap_pull::{PullError, Remote, Security};
pub use migration::MigrationService;
pub use index::IndexService;
pub use search::SearchService;
pub use transfer::{TransferService, MAX_IMPORT_BYTES};
pub use hub::MailboxHub;
pub use named_peers::{NamedPeers, REFRESH as NAMED_PEERS_REFRESH};
pub use listener::{BoundListener, ListenerSpec, SessionHandler};
pub use logging::{init_logging, subscriber};
pub use outbound::{OutboundEnqueue, OutboundMessage};
pub use protocols::{ProtocolSwitches, REFRESH as PROTOCOL_REFRESH};
pub use plan::{listener_plan, listener_plan_for, ListenerKind, PlannedListener};
pub use quota::{QuotaPolicy, SizeCap};
pub use redact::{redact_command, Redacted};
pub use secret::{FileSecretSource, SecretSource, MAX_SECRET_BYTES};
pub use service::{run_services, ListenerService, Service};
pub use throttle::{throttle_keys, AttemptPermit, AuthThrottle, Clock, RateLimiter, SystemClock, Verdict};
pub use valkey_throttle::ValkeyThrottle;
pub use cert_check::{check_host_cert, CertInfo};
pub use host_cert_format::{clean_host, host_id, open_host_cert, open_host_cert_by_id, open_host_cert_by_id_for, seal_host_cert, seal_host_cert_for, HOST_CERT_ACME_PURPOSE, HOST_CERT_KIND, HOST_CERT_PURPOSE};
pub use sni::{CertRefreshService, CertSource, HostCert, LayeredCertResolver, Refreshed, SniCertResolver, CERT_REFRESH};
pub use tls::{
    certified_key, parse_cert_chain, parse_private_key, CertResolver, FileCertResolver, StaticCertResolver,
    TlsProvider, MAX_CERT_CHAIN,
};
