//! The `dns.check` job: "are the records of this domain published?", answered by a service that can query DNS (admin web design, section 7).
//!
//! The admin web does not resolve names itself. `POST /api/v1/domains/{d}/dns/check` queues this job; the worker generates the records the same way
//! `rustyctl domain dns` does (`rusty_core::dns::records_with_hosts`), checks them against live DNS (`rusty_core::dns_check`, the same engine as
//! `rustyctl domain check`) and records the observations as drift state (`DnsStore::record_check`), which the web then shows. The check queries other
//! people's name servers: one job checks one domain, and the queue's per-domain cap bounds how often a tenant can ask.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rusty_core::config::OutboundConfig;
use rusty_core::dns::MailFacts;
use rusty_core::dns_check::{check_records, CheckOptions, DnsSource};
use rusty_core::{DomainId, Result};
use rusty_svc::{Context, Service};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

/// The job kind.
pub const DNS_CHECK_JOB_KIND: &str = rusty_core::config::DNS_CHECK_JOB_KIND;
/// Consecutive failures of a record that was `ok` before an alert is raised.
pub const ALERT_AFTER: u32 = 3;

/// Ask for a check of `domain` (name as stored).
pub async fn enqueue_dns_check(jobs: &rusty_store::JobQueue, id: DomainId, domain: &str) -> Result<()> {
    jobs.enqueue(DNS_CHECK_JOB_KIND, Some(id), &json!({ "domain": domain }), None).await?;
    Ok(())
}

pub struct DnsCheckWorker<S: DnsSource> {
    dns: rusty_store::DnsStore,
    cfg: OutboundConfig,
    mail_host: String,
    source: Arc<S>,
    /// A second resolver to compare with (`[dns_check] second_nameserver`): a record the two see differently is `pending`, not a fault.
    second: Option<Arc<S>>,
    poll: Duration,
}

impl<S: DnsSource + 'static> DnsCheckWorker<S> {
    pub fn new(dns: rusty_store::DnsStore, cfg: OutboundConfig, mail_host: &str, source: Arc<S>) -> DnsCheckWorker<S> {
        DnsCheckWorker { dns, cfg, mail_host: mail_host.to_owned(), source, second: None, poll: Duration::from_secs(2) }
    }

    /// Compare every check with a second resolver.
    pub fn with_second(mut self, second: Arc<S>) -> DnsCheckWorker<S> {
        self.second = Some(second);
        self
    }

    pub fn with_poll(mut self, poll: Duration) -> DnsCheckWorker<S> {
        self.poll = poll;
        self
    }

    async fn check(&self, id: DomainId, domain: &str) -> Result<()> {
        let stored = self.dns.dkim_keys(id).await?;
        let keys: Vec<(&str, &str, &str)> = stored.iter().map(|k| (k.selector.as_str(), k.algorithm.as_str(), k.public_key_b64.as_str())).collect();
        let relay = self.cfg.relay.as_ref();
        let facts = MailFacts { mail_host: &self.mail_host, public_ips: &self.cfg.public_ips, spf_include: relay.and_then(|r| r.spf_include.as_deref()) };
        let names = self.dns.host_names(id).await?;
        let hosts: Vec<(&str, &str)> = names.iter().map(|(k, h)| (k.as_str(), h.as_str())).collect();
        let (records, _warnings) = rusty_core::dns::records_with_hosts(domain, &facts, &keys, &hosts)?;
        let opts = CheckOptions { via_relay: relay.is_some(), ..CheckOptions::default() };
        let checks = match &self.second {
            Some(second) => rusty_core::dns_check::check_records_compared(self.source.as_ref(), second.as_ref(), &records, &opts).await,
            None => check_records(self.source.as_ref(), &records, &opts).await,
        };
        // The placeholder for a key that was not generated yet is shown but is no DNS record: it is not recorded.
        let observed: Vec<_> = checks.iter().filter(|c| !c.record.name.starts_with('<')).map(|c| c.observation()).collect();
        self.dns.record_check(id, &observed, ALERT_AFTER).await?;
        Ok(())
    }
}

fn domain_of(payload: &Value) -> Option<&str> {
    payload.get("domain").and_then(Value::as_str).filter(|d| !d.is_empty() && d.len() <= 253)
}

#[async_trait]
impl<S: DnsSource + 'static> Service for DnsCheckWorker<S> {
    fn name(&self) -> &'static str {
        "dns-check"
    }

    async fn run(self: Box<Self>, ctx: Context, shutdown: CancellationToken) -> Result<()> {
        tracing::info!("dns check worker started");
        loop {
            if shutdown.is_cancelled() {
                break;
            }
            match ctx.jobs.claim("dns-check", &[DNS_CHECK_JOB_KIND], 300).await {
                Ok(Some(job)) => {
                    let outcome = match (job.domain, domain_of(&job.payload)) {
                        (Some(id), Some(name)) => self.check(id, name).await,
                        // Not something we wrote: nothing to check, nothing to retry.
                        _ => Ok(()),
                    };
                    let settled = match outcome {
                        Ok(()) => ctx.jobs.complete(job.id, job.epoch).await,
                        // A fixed text: no detail of the error is kept in the job.
                        Err(_) => ctx.jobs.fail(job.id, job.epoch, "the check could not be recorded", 60).await,
                    };
                    if let Err(e) = settled {
                        tracing::warn!(job = job.id.0, error = %e, "dns check not settled; it will be retried");
                    }
                }
                Ok(None) => {
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        () = tokio::time::sleep(self.poll) => {}
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "dns check queue claim failed");
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        () = tokio::time::sleep(self.poll.max(Duration::from_secs(1))) => {}
                    }
                }
            }
        }
        tracing::info!("dns check worker stopped");
        Ok(())
    }
}

/// The periodic check (`[dns_check] enabled`): once a minute it asks the database which active domains are due (the newest check of their records is
/// older than `interval_secs` plus the domain's stable offset inside `jitter_secs`, or there was none) and queues a `dns.check` job for each. The queue's
/// per-domain cap and the worker above do the rest, so a domain that cannot be checked is not queried more often than the queue allows.
pub struct DnsCheckScheduler {
    dns: rusty_store::DnsStore,
    interval_secs: u64,
    jitter_secs: u64,
    tick: Duration,
}

/// Domains queued per tick at most: a large backlog (a first start with many domains) drains over several ticks instead of flooding the queue.
const PER_TICK: u32 = 200;

impl DnsCheckScheduler {
    pub fn new(dns: rusty_store::DnsStore, interval_secs: u64, jitter_secs: u64) -> DnsCheckScheduler {
        DnsCheckScheduler { dns, interval_secs, jitter_secs, tick: Duration::from_secs(60) }
    }

    pub fn with_tick(mut self, tick: Duration) -> DnsCheckScheduler {
        self.tick = tick;
        self
    }

    /// One pass: queue what is due; how many jobs were queued.
    pub async fn pass(&self, jobs: &rusty_store::JobQueue) -> Result<usize> {
        let due = self.dns.due_for_check(self.interval_secs, self.jitter_secs, PER_TICK).await?;
        let mut queued = 0;
        for (id, name) in due {
            match enqueue_dns_check(jobs, id, &name).await {
                Ok(()) => queued += 1,
                // The per-domain cap or a full queue: it is tried again at the next pass.
                Err(e) => tracing::debug!(domain = id.0, error = %e, "periodic dns check not queued"),
            }
        }
        Ok(queued)
    }
}

#[async_trait]
impl Service for DnsCheckScheduler {
    fn name(&self) -> &'static str {
        "dns-check-schedule"
    }

    async fn run(self: Box<Self>, ctx: Context, shutdown: CancellationToken) -> Result<()> {
        tracing::info!(interval_secs = self.interval_secs, "periodic dns check scheduler started");
        loop {
            match self.pass(&ctx.jobs).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(queued = n, "periodic dns checks queued"),
                Err(e) => tracing::warn!(error = %e, "periodic dns check pass failed"),
            }
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = tokio::time::sleep(self.tick) => {}
            }
        }
        tracing::info!("periodic dns check scheduler stopped");
        Ok(())
    }
}
