//! The table of host names as the certificate service reads and writes it (docs/design-tenant-hosts.md, section 5): the host rows of `domain_hosts` (their state, the source of their certificate, the
//! failures in a row and the last attempt), the sealed certificates in `sealed_secrets` (the format of `rusty_svc::seal_host_cert`, the same one an uploaded certificate has) and the state the
//! service records after each pass. This is the one place that maps those rows to a [`Work`]; the rules are in [`crate`] and the loop in [`crate::service`].

use std::sync::Arc;

use async_trait::async_trait;
use rusty_core::Result;
use rusty_store::{HostRow, HostsRepo, SealedWriter};
use rusty_svc::{host_id, seal_host_cert_for, HOST_CERT_ACME_PURPOSE, HOST_CERT_KIND};

use crate::service::{fresh, HostEntry, Hosts, Issued};
use crate::{State, Work};

/// The host table of the database, with the sealing key that seals what the authority issued.
pub struct DbHosts {
    pub hosts: Arc<dyn HostsRepo>,
    pub sealed: SealedWriter,
    pub sealing: rusty_seal::SealingKey,
}

/// The state a row's text stands for; a state the table does not know (a future release wrote it) is read as pending, the state that waits for the DNS.
fn state_of(s: &str) -> State {
    State::parse(s).unwrap_or(State::Pending)
}

/// The entry of one row: its work (with the failures and the last attempt the table kept) and where its certificate came from.
pub fn entry_of(row: &HostRow) -> HostEntry {
    let mut work = fresh(&row.host);
    work.state = state_of(&row.state);
    work.not_after = row.cert_not_after;
    work.failures = u32::try_from(row.acme_failures.max(0)).unwrap_or(0);
    work.last_attempt = row.acme_last_attempt;
    HostEntry { work, source: row.cert_source.clone() }
}

#[async_trait]
impl Hosts for DbHosts {
    async fn hosts(&self) -> Result<Vec<HostEntry>> {
        Ok(self.hosts.all().await?.iter().map(entry_of).collect())
    }

    async fn store(&self, host: &str, issued: &Issued) -> Result<()> {
        let sealed = seal_host_cert_for(&self.sealing, HOST_CERT_ACME_PURPOSE, host, &issued.cert_pem, &issued.key_pem)?;
        self.sealed.put(HOST_CERT_KIND, host_id(host), HOST_CERT_ACME_PURPOSE, &self.sealing.id().to_hex(), &sealed).await?;
        self.hosts.set_certificate(host, "acme", Some(issued.not_after), None).await?;
        Ok(())
    }

    async fn record(&self, work: &Work) -> Result<()> {
        let failures = i32::try_from(work.failures).unwrap_or(i32::MAX);
        self.hosts.record_acme(&work.host, failures, work.last_attempt).await?;
        self.hosts.set_state(&work.host, work.state.as_str(), None).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: &str, source: &str, failures: i32) -> HostRow {
        HostRow {
            host: "mail.one.test".into(),
            domain: rusty_core::DomainId(1),
            kind: "mail".into(),
            state: state.into(),
            created_at: 0,
            updated_at: 0,
            cert_source: source.into(),
            cert_not_after: Some(9_000),
            acme_failures: failures,
            acme_last_attempt: Some(500),
        }
    }

    #[test]
    fn a_row_becomes_its_work_with_the_failures_and_the_attempt_the_table_kept() {
        let e = entry_of(&row("dns_ok", "none", 2));
        assert_eq!(e.work.state, State::DnsOk);
        assert_eq!((e.work.failures, e.work.last_attempt, e.work.not_after), (2, Some(500), Some(9_000)));
        assert_eq!(e.source, "none");
    }

    #[test]
    fn an_unknown_state_waits_for_the_dns_and_a_negative_count_is_none() {
        let e = entry_of(&row("sideways", "uploaded", -4));
        assert_eq!((e.work.state, e.work.failures), (State::Pending, 0));
        assert_eq!(e.source, "uploaded");
    }
}
