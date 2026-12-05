//! `rusty-acme`: what the certificate service starts (docs/design-tenant-hosts.md, section 5): the account with the authority (kept in a file of its own), the listener that answers the HTTP-01
//! challenges, the heartbeat and the loop that orders and renews. It holds the **public** sealing key only: it seals what it orders and can open nothing.
#![forbid(unsafe_code)]

use std::io::Write;
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rusty_acme::hosts_db::DbHosts;
use rusty_acme::responder::Responder;
use rusty_acme::runner::{challenge_routes, AcmeAuthority, AcmeRunner, SystemResolver, ORDER_PATIENCE};
use rusty_acme::service::Resolver;
use rusty_acme::Account;
use rusty_core::config::StartupConfig;
use rusty_core::{Error, Result};
use rusty_http::{HttpConfig, HttpHandler};
use rusty_store::{SealedWriter, Store};
use rusty_svc::{Accept, BoundListener, DirectTcp, ListenerSpec, PeerAllow, TracingEvents};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const MAX_CONNECTIONS: u32 = 64;
const MAX_PER_IP: u32 = 64;

/// The running service.
pub struct Running {
    pub addr: SocketAddr,
    pub task: JoinHandle<Result<()>>,
}

/// The account of `file`, or a new one written to it (0600, never over an existing file).
async fn account(directory_url: &str, contact: Option<&str>, file: &Path, root_ca: Option<&Path>) -> Result<Account> {
    // An account belongs to one authority: after a change of `directory_url` (staging to production) the old one is set aside and a new one made.
    let other_authority = std::fs::read_to_string(file).is_ok_and(|s| s.contains("\"directory\":\"") && !s.contains(&format!("\"directory\":\"{directory_url}\"")));
    if other_authority {
        std::fs::rename(file, file.with_extension("old")).map_err(|e| Error::storage_with("the account of the other authority cannot be set aside", e))?;
    }
    match std::fs::read_to_string(file) {
        Ok(saved) => Account::open(directory_url, contact, Some(&saved), root_ca).await,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let account = Account::open(directory_url, contact, None, root_ca).await?;
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file).map_err(|e| Error::storage_with("the account file cannot be written", e))?;
            f.write_all(account.credentials_json().as_bytes()).and_then(|()| f.sync_all()).map_err(|e| Error::storage_with("the account file cannot be written", e))?;
            Ok(account)
        }
        Err(e) => Err(Error::storage_with("the account file cannot be read", e)),
    }
}

/// Bind and serve. The listener is bound before this returns (a clash fails the start); `shutdown` drains it and ends the loop.
pub async fn start(cfg: &StartupConfig, store: &Store, shutdown: CancellationToken) -> Result<Running> {
    let ours = cfg.acme.as_ref().map(|a| a.public_ips.clone()).unwrap_or_default();
    start_with(cfg, store, shutdown, Arc::new(SystemResolver { ours })).await
}

/// [`start`] with a resolver of the caller (a test whose names the system cannot resolve).
pub async fn start_with(cfg: &StartupConfig, store: &Store, shutdown: CancellationToken, resolver: Arc<dyn Resolver>) -> Result<Running> {
    let Some(acme) = cfg.acme.clone() else { return Err(Error::Invalid("the certificate service needs an [acme] section".into())) };
    let Some(sealing) = cfg.sealing.as_ref() else { return Err(Error::Invalid("the certificate service needs [sealing] public_key".into())) };
    let sealing = rusty_seal::SealingKey::from_text(&sealing.public_key)?;
    let repos = store.repos();
    let account = account(&acme.directory_url, acme.contact.as_deref(), &acme.account_file, acme.root_ca.as_deref()).await?;

    let responder = Arc::new(Responder::new());
    let handler = Arc::new(HttpHandler::new(challenge_routes(responder.clone()), HttpConfig::default()));
    let accept: Arc<dyn Accept> = Arc::new(DirectTcp);
    // Behind the edge only, when the edge is named.
    let accept: Arc<dyn Accept> = if acme.allowed_peers.is_empty() && acme.allowed_hosts.is_empty() {
        accept
    } else {
        let named = rusty_svc::NamedPeers::start(acme.allowed_hosts.clone(), rusty_svc::NAMED_PEERS_REFRESH, shutdown.clone()).await;
        Arc::new(PeerAllow::new(accept, acme.allowed_peers.clone()).with_named(named))
    };
    let bound = BoundListener::bind(ListenerSpec { name: "acme", addr: acme.listen, max_connections: MAX_CONNECTIONS, max_per_ip: MAX_PER_IP }).await?;
    let addr = bound.local_addr();

    {
        let beat = rusty_svc::HeartbeatService::new(repos.heartbeat.clone(), "acme", env!("CARGO_PKG_VERSION")).with_detail("{\"listeners\":1}".to_owned());
        let stop = shutdown.clone();
        tokio::spawn(async move { beat.run_until(stop).await });
    }
    let runner = AcmeRunner::new(
        resolver,
        Arc::new(AcmeAuthority { account, responder, patience: ORDER_PATIENCE }),
        Arc::new(DbHosts { hosts: repos.hosts.clone(), sealed: SealedWriter::with_repo(repos.sealed.clone()), sealing }),
    );
    let grace = Duration::from_secs(cfg.limits.shutdown_grace_secs);
    let task = tokio::spawn(async move {
        let events: Arc<dyn rusty_svc::ServiceEvents> = Arc::new(TracingEvents);
        let (served, ran) = tokio::join!(bound.serve(accept, handler, events, shutdown.clone(), grace), runner.run_until(shutdown));
        served.and(ran)
    });
    Ok(Running { addr, task })
}

/// Whether the service answers on `listen`: a challenge it never published is `404`.
pub async fn healthy(listen: SocketAddr, patience: Duration) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut addr = listen;
    if addr.ip().is_unspecified() {
        addr.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
    }
    let probe = async {
        let mut tcp = tokio::net::TcpStream::connect(addr).await.ok()?;
        tcp.write_all(b"GET /.well-known/acme-challenge/healthcheck HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n").await.ok()?;
        let mut head = [0u8; 16];
        tcp.read_exact(&mut head).await.ok()?;
        Some(head.starts_with(b"HTTP/1.1 404"))
    };
    tokio::time::timeout(patience, probe).await.ok().flatten().unwrap_or(false)
}
