//! The loop of the `acme` service (docs/design-tenant-hosts.md, section 5, step 3b-2): one pass looks at every host that is due, checks its DNS, orders a certificate when the DNS points here, stores
//! what the authority issued and records the outcome. Everything it touches is a port, so the rules run in tests with fakes and nothing here opens a socket or a database connection.
//!
//! A host with an **uploaded** certificate is never touched (it is the customer's; the platform never renews it). A failed order keeps the certificate a host had and waits as
//! [`crate::backoff_secs`] says.

use std::net::IpAddr;
use std::time::Duration;

use async_trait::async_trait;
use rusty_core::Result;

use crate::{apply, dns_points_here, is_due, Outcome, State, Work};

/// The names of a host as the DNS sees them, and the addresses of this platform.
#[async_trait]
pub trait Resolver: Send + Sync {
    /// Every address the name resolves to (empty when it does not resolve).
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>>;
    /// The addresses this platform answers on (the Manager's public addresses).
    fn ours(&self) -> Vec<IpAddr>;
}

/// The certificate authority, as the service uses it: order one for a host (the adapter's `Account::order` with the answers published through the responder).
#[async_trait]
pub trait Authority: Send + Sync {
    /// The certificate chain (PEM), its key (PEM) and the time it ends (unix seconds).
    async fn order(&self, host: &str) -> Result<Issued>;
}

/// What an issued certificate is: its PEM and the time it ends.
#[derive(Clone)]
pub struct Issued {
    pub cert_pem: String,
    pub key_pem: String,
    pub not_after: i64,
}

impl std::fmt::Debug for Issued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issued").field("not_after", &self.not_after).finish_non_exhaustive()
    }
}

/// The hosts and where their certificates go: the table of hosts (their state and history) and the sealed store of certificates.
#[async_trait]
pub trait Hosts: Send + Sync {
    /// Every host the platform keeps a certificate for or is waiting to order one for, with its current state. A host whose certificate was uploaded by a customer comes with `uploaded`.
    async fn hosts(&self) -> Result<Vec<HostEntry>>;
    /// Store an issued certificate for the host (sealed; the host becomes ready with source `acme`).
    async fn store(&self, host: &str, issued: &Issued) -> Result<()>;
    /// Record where the host is now (the state, the attempt, the failures) after a pass.
    async fn record(&self, work: &Work) -> Result<()>;
}

/// One host as the table keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEntry {
    pub work: Work,
    /// `uploaded` (the customer's own certificate: never ordered or renewed here), else `acme` or `none`.
    pub source: String,
}

/// What one pass did: how many hosts were looked at, how many were ordered, and how many orders succeeded.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pass {
    pub looked_at: usize,
    pub ordered: usize,
    pub issued: usize,
}

/// The service: ports in, decisions from [`crate`], effects through the ports.
pub struct AcmeService<'a> {
    pub resolver: &'a dyn Resolver,
    pub authority: &'a dyn Authority,
    pub hosts: &'a dyn Hosts,
}

impl AcmeService<'_> {
    /// One pass at `now` (unix seconds): every due host of the table, in the order the table gives.
    pub async fn pass(&self, now: i64) -> Result<Pass> {
        let mut pass = Pass::default();
        let ours = self.resolver.ours();
        for entry in self.hosts.hosts().await? {
            if entry.source == "uploaded" {
                continue;
            }
            if !is_due(&entry.work, now) {
                continue;
            }
            pass.looked_at += 1;
            let resolved = self.resolver.resolve(&entry.work.host).await.unwrap_or_default();
            let next = if dns_points_here(&resolved, &ours) {
                // The name points here: the host is dns_ok first, then the order's result is what it records (a failed order waits as its failures say, from dns_ok).
                pass.ordered += 1;
                let dns_ok = apply(&entry.work, &Outcome::DnsHere, now);
                match self.authority.order(&entry.work.host).await {
                    // A certificate that cannot be kept waits like a failed order: ordered again every minute it would run into the authority's limits, and it would stop the hosts after it.
                    Ok(issued) => match self.hosts.store(&entry.work.host, &issued).await {
                        Ok(()) => {
                            pass.issued += 1;
                            apply(&dns_ok, &Outcome::Issued { not_after: issued.not_after }, now)
                        }
                        Err(_) => apply(&dns_ok, &Outcome::OrderFailed, now),
                    },
                    Err(_) => apply(&dns_ok, &Outcome::OrderFailed, now),
                }
            } else {
                apply(&entry.work, &Outcome::DnsNotHere, now)
            };
            self.hosts.record(&next).await?;
        }
        Ok(pass)
    }
}

/// The wait between passes: a minute, as the rest of the platform reads its tables.
pub const PASS_EVERY: Duration = Duration::from_secs(60);

/// The state a host has when it is first seen (a host with no certificate and no attempt is pending).
pub fn fresh(host: &str) -> Work {
    Work { host: host.to_owned(), state: State::Pending, not_after: None, failures: 0, last_attempt: None }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Fake {
        dns: Vec<(&'static str, Vec<IpAddr>)>,
        ours: Vec<IpAddr>,
        authority_fails: Vec<&'static str>,
        ordered: Mutex<Vec<String>>,
        stored: Mutex<Vec<String>>,
        table: Mutex<Vec<HostEntry>>,
        recorded: Mutex<Vec<Work>>,
    }

    #[async_trait]
    impl Resolver for Fake {
        async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>> {
            Ok(self.dns.iter().find(|(h, _)| *h == host).map(|(_, a)| a.clone()).unwrap_or_default())
        }
        fn ours(&self) -> Vec<IpAddr> {
            self.ours.clone()
        }
    }

    #[async_trait]
    impl Authority for Fake {
        async fn order(&self, host: &str) -> Result<Issued> {
            self.ordered.lock().unwrap().push(host.to_owned());
            if self.authority_fails.contains(&host) {
                return Err(rusty_core::Error::storage("refused"));
            }
            Ok(Issued { cert_pem: "C".into(), key_pem: "K".into(), not_after: 9_000_000_000 })
        }
    }

    #[async_trait]
    impl Hosts for Fake {
        async fn hosts(&self) -> Result<Vec<HostEntry>> {
            Ok(self.table.lock().unwrap().clone())
        }
        async fn store(&self, host: &str, _issued: &Issued) -> Result<()> {
            self.stored.lock().unwrap().push(host.to_owned());
            Ok(())
        }
        async fn record(&self, work: &Work) -> Result<()> {
            self.recorded.lock().unwrap().push(work.clone());
            Ok(())
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn fake(table: Vec<HostEntry>) -> Fake {
        Fake {
            dns: vec![
                ("mail.one.test", vec![ip("192.0.2.1")]),
                ("mail.two.test", vec![ip("198.51.100.9")]),
                ("mail.three.test", vec![ip("192.0.2.1"), ip("203.0.113.5")]),
            ],
            ours: vec![ip("192.0.2.1")],
            authority_fails: vec![],
            ordered: Mutex::new(vec![]),
            stored: Mutex::new(vec![]),
            table: Mutex::new(table),
            recorded: Mutex::new(vec![]),
        }
    }

    fn entry(host: &str, source: &str) -> HostEntry {
        HostEntry { work: fresh(host), source: source.to_owned() }
    }

    #[tokio::test]
    async fn a_host_whose_name_points_here_is_ordered_stored_and_recorded_ready() {
        let f = fake(vec![entry("mail.one.test", "none")]);
        let svc = AcmeService { resolver: &f, authority: &f, hosts: &f };
        let pass = svc.pass(1_000).await.unwrap();
        assert_eq!(pass, Pass { looked_at: 1, ordered: 1, issued: 1 });
        assert_eq!(*f.stored.lock().unwrap(), ["mail.one.test"]);
        let rec = f.recorded.lock().unwrap();
        assert_eq!((rec[0].state, rec[0].failures, rec[0].last_attempt), (State::Ready, 0, Some(1_000)));
    }

    #[tokio::test]
    async fn a_name_that_points_elsewhere_is_never_ordered_and_waits_for_dns() {
        let f = fake(vec![entry("mail.two.test", "none"), entry("mail.three.test", "none")]);
        let svc = AcmeService { resolver: &f, authority: &f, hosts: &f };
        let pass = svc.pass(1_000).await.unwrap();
        assert_eq!(pass, Pass { looked_at: 2, ordered: 0, issued: 0 });
        assert!(f.ordered.lock().unwrap().is_empty(), "the challenge must not land anywhere else");
        let rec = f.recorded.lock().unwrap();
        assert!(rec.iter().all(|w| w.state == State::Pending && w.failures == 0), "{rec:?}");
    }

    #[tokio::test]
    async fn an_uploaded_certificate_is_never_touched_and_a_host_not_due_is_skipped() {
        let mut due_later = entry("mail.one.test", "acme");
        due_later.work.state = State::Ready;
        due_later.work.not_after = Some(9_000_000_000);
        due_later.work.last_attempt = Some(1_000);
        let f = fake(vec![entry("mail.one.test", "uploaded"), due_later]);
        let svc = AcmeService { resolver: &f, authority: &f, hosts: &f };
        let pass = svc.pass(1_000 + 60).await.unwrap();
        assert_eq!(pass.looked_at, 0, "uploaded is skipped, a ready host with a far end is not due");
        assert!(f.ordered.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_order_keeps_the_host_and_waits_before_the_next_try() {
        let mut f = fake(vec![entry("mail.one.test", "none")]);
        f.authority_fails = vec!["mail.one.test"];
        let svc = AcmeService { resolver: &f, authority: &f, hosts: &f };
        let pass = svc.pass(1_000).await.unwrap();
        assert_eq!((pass.ordered, pass.issued), (1, 0));
        let w = f.recorded.lock().unwrap()[0].clone();
        assert_eq!((w.failures, w.last_attempt), (1, Some(1_000)));
        // Ten minutes later the wait of one failure has passed and it is tried again.
        f.table.lock().unwrap()[0] = HostEntry { work: w.clone(), source: "none".into() };
        let again = svc.pass(1_000 + 599).await.unwrap();
        assert_eq!(again.looked_at, 0, "still waiting");
        let again = svc.pass(1_000 + 600).await.unwrap();
        assert_eq!(again.ordered, 1);
    }
}
