//! The backup of a domain to the domain's own S3 (docs/design-domain-backup.md): the opening of its client and the test of the connection.
//!
//! The admin web cannot read the keys back, so a test is asked for by a mark on the row (`check_requested_at`); this worker, which runs where the mailboxes and the unsealing key are, opens the client from the
//! settings and the sealed keys exactly as a run will, writes, reads, lists and removes a probe object, and records the **fixed category** of the result with its time. No server text, host or key reaches the
//! database. A backup can be turned on only after a test recorded `ok`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rusty_core::storage_policy::validate_tenant_s3;
use rusty_core::{DomainId, Result};
use rusty_store::{DomainBackup, DomainBackupRepo, BACKUP_ACCESS_KEY_PURPOSE, BACKUP_SECRET_KEY_PURPOSE, BACKUP_SECRET_OWNER};
use rusty_svc::{Context, Service};
use tokio_util::sync::CancellationToken;

use crate::client::{Credentials, S3Client, S3Config};
use crate::opener::S3StoreOpener;
use crate::probe::probe;

impl S3StoreOpener {
    /// The client of the backup of a domain: the settings are checked again against the tenant rules (a row written by any other path is not trusted), the keys are unsealed to this
    /// domain and purpose, and every connection goes through the address policy.
    pub async fn domain_backup_client(&self, b: &DomainBackup) -> Result<S3Client> {
        let t = validate_tenant_s3(&b.endpoint, &b.region, &b.bucket, &b.prefix, b.path_style)?;
        let creds = Credentials {
            access_key: self.secret_of(BACKUP_SECRET_OWNER, b.domain.0, BACKUP_ACCESS_KEY_PURPOSE).await?,
            secret_key: self.secret_of(BACKUP_SECRET_OWNER, b.domain.0, BACKUP_SECRET_KEY_PURPOSE).await?,
        };
        let cfg = S3Config { endpoint: t.endpoint, region: t.region, bucket: t.bucket, prefix: t.prefix, path_style: t.path_style, deadline: self.deadline() };
        self.build(cfg, creds)
    }
}

/// What runs a test: the category of its result (`ok`, `config` for a client that cannot even be opened, or one of the failure names).
#[async_trait]
pub trait BackupProber: Send + Sync {
    async fn probe(&self, b: &DomainBackup, nonce: u64) -> &'static str;
}

/// The real test.
pub struct S3BackupProber {
    opener: Arc<S3StoreOpener>,
}

impl S3BackupProber {
    pub fn new(opener: Arc<S3StoreOpener>) -> S3BackupProber {
        S3BackupProber { opener }
    }
}

#[async_trait]
impl BackupProber for S3BackupProber {
    async fn probe(&self, b: &DomainBackup, nonce: u64) -> &'static str {
        let client = match self.opener.domain_backup_client(b).await {
            Ok(c) => c,
            Err(_) => return "config",
        };
        match probe(&client, nonce).await {
            Ok(()) => "ok",
            Err(f) => f.name(),
        }
    }
}

pub struct DomainBackupCheckWorker {
    repo: Arc<dyn DomainBackupRepo>,
    prober: Arc<dyn BackupProber>,
    poll: Duration,
}

impl DomainBackupCheckWorker {
    pub fn new(repo: Arc<dyn DomainBackupRepo>, prober: Arc<dyn BackupProber>) -> DomainBackupCheckWorker {
        DomainBackupCheckWorker { repo, prober, poll: Duration::from_secs(2) }
    }

    /// How long an idle worker sleeps between looks at the table.
    pub fn with_poll(mut self, poll: Duration) -> DomainBackupCheckWorker {
        self.poll = poll;
        self
    }

    /// Test the domains that asked for it; how many were answered.
    pub async fn run_once(&self, nonce: u64) -> Result<usize> {
        let pending = self.repo.checks_pending(20).await?;
        let mut done = 0;
        for (i, domain) in pending.into_iter().enumerate() {
            self.check(domain, nonce.wrapping_add(i as u64)).await?;
            done += 1;
        }
        Ok(done)
    }

    async fn check(&self, domain: DomainId, nonce: u64) -> Result<()> {
        let Some(b) = self.repo.get(domain).await? else { return Ok(()) };
        let category = self.prober.probe(&b, nonce).await;
        self.repo.record_check(domain, category, None).await?;
        Ok(())
    }
}

#[async_trait]
impl Service for DomainBackupCheckWorker {
    fn name(&self) -> &'static str {
        "domain-backup-check"
    }

    async fn run(self: Box<Self>, _ctx: Context, shutdown: CancellationToken) -> Result<()> {
        tracing::info!("domain backup check worker started");
        let mut round: u64 = 0;
        loop {
            if shutdown.is_cancelled() {
                break;
            }
            round = round.wrapping_add(1);
            let nonce = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ round;
            let wait = match self.run_once(nonce).await {
                Ok(0) => self.poll,
                Ok(_) => Duration::from_millis(100),
                Err(e) => {
                    // A fixed text: no detail of the error is kept beyond the log of this process.
                    tracing::warn!(error = %e, "the test of a domain backup could not be recorded");
                    self.poll.max(Duration::from_secs(1))
                }
            };
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = tokio::time::sleep(wait) => {}
            }
        }
        tracing::info!("domain backup check worker stopped");
        Ok(())
    }
}

