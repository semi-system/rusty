//! The certificate of the name the client asked for (docs/design-tenant-hosts.md, sections 5 and 6): [`SniCertResolver`] holds one certificate per host name and answers a handshake with the one
//! for its SNI name, the platform's mail host being the answer for a client that sends no name or one we do not hold. The set is replaced as a whole by [`SniCertResolver::refresh`], from a
//! [`CertSource`] (the sealed certificates in the object store, a later step), and a refresh that fails or brings a certificate that does not parse never takes away one that works.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use rusty_core::Result;
use rustls::sign::CertifiedKey;

use crate::tls::{certified_key, CertResolver};

/// The certificate and key of one host, as a source gives them (PEM).
#[derive(Clone)]
pub struct HostCert {
    pub host: String,
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,
}

impl fmt::Debug for HostCert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the key.
        f.debug_struct("HostCert").field("host", &self.host).finish_non_exhaustive()
    }
}

/// Where the certificates come from.
#[async_trait]
pub trait CertSource: Send + Sync {
    /// Every certificate of every host that has one now.
    async fn certs(&self) -> Result<Vec<HostCert>>;
}

/// What a refresh did: how many hosts have a certificate now, and which ones were refused (their old certificate, if any, stays).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Refreshed {
    pub hosts: usize,
    pub refused: Vec<String>,
}

#[derive(Default)]
struct Set {
    by_host: HashMap<String, Arc<CertifiedKey>>,
    fallback: Option<Arc<CertifiedKey>>,
}

#[derive(Default)]
pub struct SniCertResolver {
    set: RwLock<Set>,
}

impl fmt::Debug for SniCertResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.set.read().map_or(0, |s| s.by_host.len());
        f.debug_struct("SniCertResolver").field("hosts", &n).finish_non_exhaustive()
    }
}

/// A host name as it is looked up: lower case, without a trailing dot.
fn key_of(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

impl SniCertResolver {
    pub fn new() -> SniCertResolver {
        SniCertResolver::default()
    }

    /// Replace the set. A host that is in `certs` takes the new certificate when it parses (and its key matches), else keeps the one it had; a host that is not in `certs` any more is dropped.
    /// `fallback_host` names the certificate for a client that sends no name or an unknown one (the platform's mail host); with none (or one we do not hold) the last fallback stays.
    pub fn replace(&self, certs: Vec<HostCert>, fallback_host: Option<&str>) -> Refreshed {
        let mut set = self.set.write().unwrap_or_else(|e| e.into_inner());
        let mut next: HashMap<String, Arc<CertifiedKey>> = HashMap::new();
        let mut refused = Vec::new();
        for c in certs {
            let host = key_of(&c.host);
            match certified_key(&c.cert_pem, &c.key_pem) {
                Ok(ck) => {
                    next.insert(host, Arc::new(ck));
                }
                Err(_) => {
                    if let Some(old) = set.by_host.get(&host) {
                        next.insert(host.clone(), old.clone());
                    }
                    refused.push(host);
                }
            }
        }
        let fallback = fallback_host.and_then(|h| next.get(&key_of(h)).cloned()).or_else(|| set.fallback.clone());
        let hosts = next.len();
        *set = Set { by_host: next, fallback };
        Refreshed { hosts, refused }
    }

    /// Read the source and replace the set. A source that cannot be read changes nothing.
    pub async fn refresh(&self, source: &dyn CertSource, fallback_host: Option<&str>) -> Result<Refreshed> {
        let certs = source.certs().await?;
        Ok(self.replace(certs, fallback_host))
    }

    /// The certificate held for exactly this name, if any (no fallback).
    pub fn exact(&self, name: &str) -> Option<Arc<CertifiedKey>> {
        self.set.read().unwrap_or_else(|e| e.into_inner()).by_host.get(&key_of(name)).cloned()
    }

    /// How many hosts have a certificate.
    pub fn len(&self) -> usize {
        self.set.read().map_or(0, |s| s.by_host.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl CertResolver for SniCertResolver {
    fn resolve(&self, sni: Option<&str>) -> Option<Arc<CertifiedKey>> {
        let set = self.set.read().unwrap_or_else(|e| e.into_inner());
        sni.and_then(|n| set.by_host.get(&key_of(n))).or(set.fallback.as_ref()).cloned()
    }
}

/// The certificate held for the name the client asked for, and for any other (or no) name what the service had before: the resolver of its own configuration. A service with no certificate of
/// a host in the set behaves exactly as it did.
#[derive(Debug)]
pub struct LayeredCertResolver {
    hosts: Arc<SniCertResolver>,
    base: Arc<dyn CertResolver>,
}

impl LayeredCertResolver {
    pub fn new(hosts: Arc<SniCertResolver>, base: Arc<dyn CertResolver>) -> LayeredCertResolver {
        LayeredCertResolver { hosts, base }
    }
}

impl CertResolver for LayeredCertResolver {
    fn resolve(&self, sni: Option<&str>) -> Option<Arc<CertifiedKey>> {
        sni.and_then(|n| self.hosts.exact(n)).or_else(|| self.base.resolve(sni))
    }

    fn reload(&self) -> Result<()> {
        self.base.reload()
    }
}

/// How often the certificates are read again: a changed one is used by the next connection after it.
pub const CERT_REFRESH: std::time::Duration = std::time::Duration::from_secs(60);

/// Keeps a [`SniCertResolver`] current from a [`CertSource`]: once at the start, then every [`CERT_REFRESH`]. A source that cannot be read leaves the set as it is and is tried again.
pub struct CertRefreshService {
    resolver: Arc<SniCertResolver>,
    source: Arc<dyn CertSource>,
    fallback_host: Option<String>,
    every: std::time::Duration,
}

impl CertRefreshService {
    pub fn new(resolver: Arc<SniCertResolver>, source: Arc<dyn CertSource>, fallback_host: Option<String>) -> CertRefreshService {
        CertRefreshService { resolver, source, fallback_host, every: CERT_REFRESH }
    }

    pub fn with_interval(mut self, every: std::time::Duration) -> CertRefreshService {
        self.every = every;
        self
    }
}

#[async_trait]
impl crate::service::Service for CertRefreshService {
    fn name(&self) -> &'static str {
        "cert-refresh"
    }

    async fn run(self: Box<Self>, _ctx: crate::context::Context, shutdown: tokio_util::sync::CancellationToken) -> Result<()> {
        loop {
            match self.resolver.refresh(&*self.source, self.fallback_host.as_deref()).await {
                Ok(r) if !r.refused.is_empty() => tracing::warn!(hosts = r.hosts, refused = r.refused.len(), "some certificates were refused; the ones that worked stay"),
                Ok(r) => tracing::debug!(hosts = r.hosts, "certificates refreshed"),
                Err(e) => tracing::warn!(error = %e, "the certificates could not be read; the set stands"),
            }
            tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                () = tokio::time::sleep(self.every) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cert(host: &str) -> HostCert {
        let ck = rcgen::generate_simple_self_signed(vec![host.to_owned()]).unwrap();
        HostCert { host: host.to_owned(), cert_pem: ck.cert.pem().into_bytes(), key_pem: ck.signing_key.serialize_pem().into_bytes() }
    }

    fn leaf(k: &Arc<CertifiedKey>) -> Vec<u8> {
        k.cert.first().map(|c| c.as_ref().to_vec()).unwrap_or_default()
    }

    #[test]
    fn a_handshake_gets_the_certificate_of_its_name_and_the_platforms_for_any_other() {
        let (mail, other) = (cert("mail.one.test"), cert("mail.two.test"));
        let r = SniCertResolver::new();
        assert!(r.resolve(Some("mail.one.test")).is_none(), "nothing is held yet");
        let done = r.replace(vec![mail.clone(), other.clone()], Some("mail.one.test"));
        assert_eq!((done.hosts, done.refused.len()), (2, 0));
        let one = r.resolve(Some("mail.one.test")).unwrap();
        let two = r.resolve(Some("MAIL.TWO.test.")).unwrap();
        assert_ne!(leaf(&one), leaf(&two), "each name has its own certificate, whatever the case and a trailing dot");
        assert_eq!(leaf(&r.resolve(None).unwrap()), leaf(&one), "no name: the platform's mail host");
        assert_eq!(leaf(&r.resolve(Some("nobody.test")).unwrap()), leaf(&one), "an unknown name: the same");
    }

    #[test]
    fn a_certificate_that_does_not_parse_never_takes_away_one_that_works_and_a_removed_host_goes() {
        let (a, b) = (cert("a.test"), cert("b.test"));
        let r = SniCertResolver::new();
        r.replace(vec![a.clone(), b.clone()], Some("a.test"));
        let good = leaf(&r.resolve(Some("b.test")).unwrap());
        // b comes back broken (the key of a): refused, and the old one stays. a is not listed any more: gone, but the fallback it was stays until a new one is named.
        let broken = HostCert { host: "b.test".into(), cert_pem: b.cert_pem.clone(), key_pem: a.key_pem.clone() };
        let done = r.replace(vec![broken], None);
        assert_eq!((done.hosts, done.refused.clone()), (1, vec!["b.test".to_owned()]));
        assert_eq!(leaf(&r.resolve(Some("b.test")).unwrap()), good, "the working certificate stays");
        assert_eq!(r.len(), 1);
        assert!(r.resolve(Some("a.test")).is_some(), "the fallback still answers");
        // Garbage for a host that never had one is just refused.
        let done = r.replace(vec![HostCert { host: "c.test".into(), cert_pem: b"x".to_vec(), key_pem: b"y".to_vec() }], Some("b.test"));
        assert_eq!((done.hosts, done.refused), (0, vec!["c.test".to_owned()]));
        assert!(r.is_empty());
    }

    struct Fails;
    #[async_trait]
    impl CertSource for Fails {
        async fn certs(&self) -> Result<Vec<HostCert>> {
            Err(rusty_core::Error::Busy("object store".into()))
        }
    }
    struct Fixed(Vec<HostCert>);
    #[async_trait]
    impl CertSource for Fixed {
        async fn certs(&self) -> Result<Vec<HostCert>> {
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn a_source_that_cannot_be_read_changes_nothing_and_the_key_never_shows_in_debug() {
        let r = SniCertResolver::new();
        let c = cert("mail.one.test");
        r.refresh(&Fixed(vec![c.clone()]), Some("mail.one.test")).await.unwrap();
        assert!(r.refresh(&Fails, Some("mail.one.test")).await.is_err());
        assert_eq!(r.len(), 1, "the set stands");
        assert!(r.resolve(Some("mail.one.test")).is_some());
        let shown = format!("{c:?} {r:?}");
        assert!(!shown.contains("PRIVATE") && !shown.contains(&String::from_utf8_lossy(&c.key_pem)[..40]), "{shown}");
    }
}
