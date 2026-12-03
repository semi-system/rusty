//! `HostsRepo`: the host names of a domain (migration 0060, docs/design-tenant-hosts.md). A domain has one `mail` host (the webmail, IMAP, SMTP, DAV and the auto-setup: one name for everything) and one `admin` host. A name
//! belongs to one domain in one role: the primary key. What may be entered is checked by the table (the second line is the caller's own check of the host name before it asks).

use async_trait::async_trait;
use rusty_core::{DomainId, Result};

/// The two roles of a host.
pub const KINDS: [&str; 2] = ["mail", "admin"];
/// The states of a host: saved, the DNS points here, there is a certificate.
pub const STATES: [&str; 3] = ["pending", "dns_ok", "ready"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRow {
    pub host: String,
    pub domain: DomainId,
    /// `mail` or `admin`.
    pub kind: String,
    /// `pending`, `dns_ok` or `ready`.
    pub state: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// `none`, `uploaded` or `acme`: where the certificate of the host came from.
    pub cert_source: String,
    /// When that certificate ends (unix seconds).
    pub cert_not_after: Option<i64>,
    /// Orders that failed in a row for this name (the certificate service's backoff) and when it last tried.
    pub acme_failures: i32,
    pub acme_last_attempt: Option<i64>,
}

#[async_trait]
pub trait HostsRepo: Send + Sync {
    /// Give a domain its host of a kind (`mail` or `admin`), replacing the one it had: a changed name starts as `pending` (the old name stops being the domain's at once), an unchanged one keeps its state. `now` overrides the clock (tests).
    /// `Error::Conflict` when another domain has the name (or this domain has it in the other role); `Error::Invalid` for a kind or a name the table refuses.
    async fn set(&self, domain: DomainId, kind: &str, host: &str, now: Option<i64>) -> Result<HostRow>;
    /// Remove the host of a kind; whether there was one.
    async fn remove(&self, domain: DomainId, kind: &str) -> Result<bool>;
    /// The hosts of one domain, the mail host first.
    async fn of_domain(&self, domain: DomainId) -> Result<Vec<HostRow>>;
    /// Whose a name is, if it is anybody's.
    async fn by_host(&self, host: &str) -> Result<Option<HostRow>>;
    /// Every host of every domain, by name: what the services and the edge read.
    async fn all(&self) -> Result<Vec<HostRow>>;
    /// Record the certificate service's state for a name: failures in a row and the time of its last attempt. Whether there is such a host.
    async fn record_acme(&self, host: &str, failures: i32, last_attempt: Option<i64>) -> Result<bool>;
    /// Record the certificate a host has: its source (`uploaded` or `acme`) and its end, and the host is `ready`; `none` takes it back to `pending`. Whether there is such a host.
    async fn set_certificate(&self, host: &str, source: &str, not_after: Option<i64>, now: Option<i64>) -> Result<bool>;
    /// Set the state of a host; whether there is such a host (`Error::Invalid` for a state the table refuses).
    async fn set_state(&self, host: &str, state: &str, now: Option<i64>) -> Result<bool>;
}

pub(crate) mod sql {
    pub const SET: &str = "INSERT INTO domain_hosts (host, domain_id, kind, created_at, updated_at) VALUES ($1, $2, $3, COALESCE($4, {NOW}), COALESCE($4, {NOW})) \
        ON CONFLICT (domain_id, kind) DO UPDATE SET host = excluded.host, \
        state = CASE WHEN domain_hosts.host = excluded.host THEN domain_hosts.state ELSE 'pending' END, \
        cert_source = CASE WHEN domain_hosts.host = excluded.host THEN domain_hosts.cert_source ELSE 'none' END, \
        cert_not_after = CASE WHEN domain_hosts.host = excluded.host THEN domain_hosts.cert_not_after ELSE NULL END, \
        updated_at = excluded.updated_at \
        RETURNING host, domain_id, kind, state, created_at, updated_at, cert_source, cert_not_after, acme_failures, acme_last_attempt";
    pub const REMOVE: &str = "DELETE FROM domain_hosts WHERE domain_id = $1 AND kind = $2";
    pub const OF_DOMAIN: &str = "SELECT host, domain_id, kind, state, created_at, updated_at, cert_source, cert_not_after, acme_failures, acme_last_attempt FROM domain_hosts WHERE domain_id = $1 ORDER BY kind DESC";
    pub const BY_HOST: &str = "SELECT host, domain_id, kind, state, created_at, updated_at, cert_source, cert_not_after, acme_failures, acme_last_attempt FROM domain_hosts WHERE host = $1";
    pub const ALL: &str = "SELECT host, domain_id, kind, state, created_at, updated_at, cert_source, cert_not_after, acme_failures, acme_last_attempt FROM domain_hosts ORDER BY host";
    pub const RECORD_ACME: &str = "UPDATE domain_hosts SET acme_failures = $2, acme_last_attempt = $3 WHERE host = $1";
    pub const SET_CERT: &str = "UPDATE domain_hosts SET cert_source = $2, cert_not_after = $3, state = CASE WHEN $2 = 'none' THEN 'pending' ELSE 'ready' END, updated_at = COALESCE($4, {NOW}) WHERE host = $1 AND ($2 <> 'acme' OR cert_source <> 'uploaded')";
    pub const SET_STATE: &str = "UPDATE domain_hosts SET state = $2, updated_at = COALESCE($3, {NOW}) WHERE host = $1";
}
