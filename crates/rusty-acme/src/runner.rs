//! The running certificate service (docs/design-tenant-hosts.md, section 5): the real ports behind the loop of [`crate::service`] — the system resolver, the certificate authority through the adapter —, the
//! HTTP answer to the HTTP-01 challenges, and the loop that makes a pass every minute. Wiring it into a process (a role, its database role, the edge that sends `/.well-known/acme-challenge/` here) is the
//! next step; nothing of the platform starts it yet.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use rusty_core::{Error, Result};
use rusty_http::{Method, Request, Response, Router};
use rusty_svc::{Context, Service};
use tokio_util::sync::CancellationToken;

use crate::responder::Responder;
use crate::service::{AcmeService, Authority, Hosts, Issued, Resolver, PASS_EVERY};
use crate::Account;

/// How long one order may take before it counts as failed.
pub const ORDER_PATIENCE: Duration = Duration::from_secs(90);
/// How far ahead of our clock the authority's may be.
const CLOCK_SKEW_SECS: i64 = 300;

/// The routes of the port-80 listener: the answer to a challenge that is published now, `404` for everything else.
pub fn challenge_routes(responder: Arc<Responder>) -> Router {
    Router::new().route(
        Method::Get,
        "/.well-known/acme-challenge/{token}",
        rusty_http::handler(move |req: Request| {
            let responder = responder.clone();
            async move {
                match req.param("token").and_then(|t| responder.answer(&format!("/.well-known/acme-challenge/{t}"))) {
                    Some(body) => Response::text(200, &body).with_header("cache-control", "no-store"),
                    None => Response::text(404, "not found"),
                }
            }
        }),
    )
}

/// The names as the system resolver sees them, and the platform's public addresses (configuration).
pub struct SystemResolver {
    pub ours: Vec<IpAddr>,
}

#[async_trait]
impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((host, 0u16)).await.map_err(|_| Error::Busy("the name did not resolve".into()))?;
        let mut out: Vec<IpAddr> = found.map(|a| a.ip()).collect();
        out.sort();
        out.dedup();
        Ok(out)
    }

    fn ours(&self) -> Vec<IpAddr> {
        self.ours.clone()
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// The certificate authority: an order through the account, its answers published on the responder. What comes back is checked like an uploaded certificate before it is called issued.
pub struct AcmeAuthority {
    pub account: Account,
    pub responder: Arc<Responder>,
    pub patience: Duration,
}

#[async_trait]
impl Authority for AcmeAuthority {
    async fn order(&self, host: &str) -> Result<Issued> {
        let got = self.account.order(host, &*self.responder, self.patience).await?;
        // The authority dates the certificate by its own clock: one that is ahead of ours by a little must not make a good order count as failed.
        let info = rusty_svc::check_host_cert(host, got.cert_pem.as_bytes(), got.key_pem.as_bytes(), now() + CLOCK_SKEW_SECS)?;
        Ok(Issued { cert_pem: got.cert_pem, key_pem: got.key_pem, not_after: info.not_after })
    }
}

/// The loop: a pass every [`PASS_EVERY`]. A pass that fails (the database is away) is tried again at the next.
pub struct AcmeRunner {
    pub resolver: Arc<dyn Resolver>,
    pub authority: Arc<dyn Authority>,
    pub hosts: Arc<dyn Hosts>,
    pub every: Duration,
}

impl AcmeRunner {
    pub fn new(resolver: Arc<dyn Resolver>, authority: Arc<dyn Authority>, hosts: Arc<dyn Hosts>) -> AcmeRunner {
        AcmeRunner { resolver, authority, hosts, every: PASS_EVERY }
    }
}

#[async_trait]
impl Service for AcmeRunner {
    fn name(&self) -> &'static str {
        "acme"
    }

    async fn run(self: Box<Self>, _ctx: Context, shutdown: CancellationToken) -> Result<()> {
        (*self).run_until(shutdown).await
    }
}

impl AcmeRunner {
    /// The loop, for a process that runs only this.
    pub async fn run_until(self, shutdown: CancellationToken) -> Result<()> {
        loop {
            let service = AcmeService { resolver: &*self.resolver, authority: &*self.authority, hosts: &*self.hosts };
            match service.pass(now()).await {
                Ok(p) if p.ordered > 0 => tracing::info!(ordered = p.ordered, issued = p.issued, "certificates ordered"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "the certificate pass failed; it is tried again"),
            }
            tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                () = tokio::time::sleep(self.every) => {}
            }
        }
    }
}
