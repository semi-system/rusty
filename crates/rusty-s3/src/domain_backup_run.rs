//! The run of the backup of a domain (docs/design-domain-backup.md, step 2): the mail of every account, folder by folder, written as one mbox per account to the domain's backup S3, streamed in parts
//! (no part of a file is ever held beyond one buffer), then a `MANIFEST` put last, then the copies beyond `keep` removed (only after a good run).
//!
//! It runs where the mailboxes are. A run that fails leaves no `MANIFEST`, so what it wrote is never counted as a backup; its objects are removed on the way out when possible, and the retention
//! removes any that stay. The words of a failure are a fixed set.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use rusty_core::{mbox, AccountId, DomainId, Result};
use rusty_store::{DomainBackup, DomainBackupRepo, RunResult};
use rusty_svc::{Context, Service};
use tokio_util::sync::CancellationToken;

use crate::client::S3Client;
use crate::error::S3Fail;
use crate::opener::S3StoreOpener;
use crate::time::amz_dates;
use crate::upload::StreamUpload;

/// The version of the layout on the bucket (written in the manifest).
pub const FORMAT_VERSION: u32 = 1;
/// How much of an mbox is gathered before it is handed to the upload.
const FLUSH: usize = 1024 * 1024;
/// The renewal of the lease while a run goes on.
const RENEW_EVERY: Duration = Duration::from_secs(60);

/// What a run did, for the manifest and the history.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Summary {
    pub accounts: i32,
    pub messages: i64,
    pub skipped: i64,
    pub bytes: i64,
}

/// The fixed word of a failure.
pub fn word_of(f: S3Fail) -> &'static str {
    match f {
        S3Fail::Auth | S3Fail::Denied => "refused",
        S3Fail::NoBucket => "no_bucket",
        S3Fail::Resolve | S3Fail::Connect | S3Fail::Tls | S3Fail::Timeout | S3Fail::Throttled | S3Fail::Server => "unreachable",
        S3Fail::TooLarge => "too_large",
        S3Fail::NotFound | S3Fail::Protocol => "failed",
    }
}

/// `20261203T030000Z`: the name of a backup on the bucket.
pub fn stamp_of(now: i64) -> String {
    amz_dates(now).0
}

struct File {
    name: String,
    size: u64,
    sha256: String,
}

fn manifest(stamp: &str, started: i64, finished: i64, files: &[File], s: &Summary) -> String {
    let list: Vec<serde_json::Value> = files.iter().map(|f| serde_json::json!({ "name": f.name, "size": f.size, "sha256": f.sha256 })).collect();
    serde_json::json!({
        "format": FORMAT_VERSION,
        "stamp": stamp,
        "started_at": started,
        "finished_at": finished,
        "accounts": s.accounts,
        "messages": s.messages,
        "skipped": s.skipped,
        "files": list,
    })
    .to_string()
}

/// A local part is a file name: only what cannot make a path.
fn file_name(local: &str) -> String {
    local.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') { c } else { '_' }).collect()
}

/// The mail of one account into `<stamp>/mail/<local>.mbox`.
async fn account_mail(ctx: &Context, client: &S3Client, stamp: &str, account: AccountId, local: &str, sum: &mut Summary, files: &mut Vec<File>) -> std::result::Result<(), &'static str> {
    let name = format!("mail/{}.mbox", file_name(local));
    let mut up = StreamUpload::new(client, &format!("{stamp}/{name}"));
    let mb = ctx.hub.open_for(account).await.map_err(|_| "failed")?;
    let folders = mb.list_folders().await.map_err(|_| "failed")?;
    let mut buf = Vec::<u8>::new();
    for f in &folders {
        let mut after = 0u32;
        loop {
            let page = mb.list_folder(f.id, after, 500).await.map_err(|_| "failed")?;
            let Some(last) = page.last() else { break };
            after = last.uid;
            for m in &page {
                // A message that cannot be read (its body is gone) is counted and skipped: it is not a reason to lose the rest.
                match mb.get_raw(m.id).await {
                    Ok(raw) => {
                        mbox::write_message_in(&mut buf, m.internal_date, m.flags, Some(&f.name), &raw);
                        sum.messages += 1;
                    }
                    Err(_) => sum.skipped += 1,
                }
                if buf.len() >= FLUSH {
                    if let Err(e) = up.write(&buf).await {
                        return Err(word_of(e));
                    }
                    buf.clear();
                }
            }
        }
    }
    if !buf.is_empty() {
        if let Err(e) = up.write(&buf).await {
            return Err(word_of(e));
        }
    }
    let (size, sha256) = up.finish().await.map_err(word_of)?;
    sum.bytes += i64::try_from(size).unwrap_or(i64::MAX);
    files.push(File { name, size, sha256 });
    Ok(())
}

/// One backup of `domain` onto `client` under `stamp`: every account's mail, then the manifest. `renew` is called between accounts (the lease). On failure what was written is removed when possible.
pub async fn backup_domain(ctx: &Context, client: &S3Client, domain: DomainId, stamp: &str, started: i64, finished_at: impl Fn() -> i64, renew: impl Fn() + Send) -> std::result::Result<Summary, &'static str> {
    let mut sum = Summary::default();
    let mut files = Vec::new();
    let mut after = None;
    let done = loop {
        let page = match ctx.directory.list_accounts(domain, after, 200).await {
            Ok(p) => p,
            Err(_) => break Err("failed"),
        };
        let Some(last) = page.last() else { break Ok(()) };
        after = Some(last.id);
        let mut failed = None;
        for a in &page {
            renew();
            if let Err(w) = account_mail(ctx, client, stamp, a.id, &a.local, &mut sum, &mut files).await {
                failed = Some(w);
                break;
            }
            sum.accounts += 1;
        }
        if let Some(w) = failed {
            break Err(w);
        }
    };
    let result = match done {
        Ok(()) => client.put(&format!("{stamp}/MANIFEST"), Bytes::from(manifest(stamp, started, finished_at(), &files, &sum))).await.map_err(word_of),
        Err(w) => Err(w),
    };
    match result {
        Ok(()) => Ok(sum),
        Err(w) => {
            remove_stamp(client, stamp).await;
            Err(w)
        }
    }
}

/// Every object of one backup, best effort.
async fn remove_stamp(client: &S3Client, stamp: &str) {
    let mut token: Option<String> = None;
    loop {
        let Ok(page) = client.list(&format!("{stamp}/"), token.as_deref()).await else { return };
        for e in &page.entries {
            let _ = client.delete(&e.key).await;
        }
        match page.next {
            Some(t) => token = Some(t),
            None => return,
        }
    }
}

/// Keep the newest `keep` complete backups (those with a `MANIFEST`) and remove every other backup that is older than the newest kept: older complete ones, and the unfinished ones left behind.
/// Never touches anything that is not named like a backup (`YYYYMMDDTHHMMSSZ/`), and never removes anything when there is no complete backup.
pub async fn retain(client: &S3Client, keep: usize) -> std::result::Result<usize, S3Fail> {
    let mut by_stamp: BTreeMap<String, (bool, Vec<String>)> = BTreeMap::new();
    let mut token: Option<String> = None;
    loop {
        let page = client.list("", token.as_deref()).await?;
        for e in page.entries {
            let Some((stamp, rest)) = e.key.split_once('/') else { continue };
            if !is_stamp(stamp) {
                continue;
            }
            let slot = by_stamp.entry(stamp.to_owned()).or_default();
            slot.0 |= rest == "MANIFEST";
            slot.1.push(e.key);
        }
        match page.next {
            Some(t) => token = Some(t),
            None => break,
        }
    }
    let complete: Vec<&String> = by_stamp.iter().filter(|(_, (m, _))| *m).map(|(s, _)| s).collect();
    if complete.len() < keep.max(1) {
        // Fewer complete copies than asked to keep: nothing is removed (an unfinished one may be the run that is going on).
        return Ok(0);
    }
    let oldest_kept = complete[complete.len() - keep.max(1)].clone();
    let mut removed = 0;
    for (stamp, (_, keys)) in &by_stamp {
        if *stamp < oldest_kept {
            for k in keys {
                client.delete(k).await?;
            }
            removed += 1;
        }
    }
    Ok(removed)
}

fn is_stamp(s: &str) -> bool {
    s.len() == 16 && s.as_bytes()[8] == b'T' && s.as_bytes()[15] == b'Z' && s.bytes().enumerate().all(|(i, b)| i == 8 || i == 15 || b.is_ascii_digit())
}

pub struct DomainBackupService {
    repo: Arc<dyn DomainBackupRepo>,
    opener: Arc<S3StoreOpener>,
    poll: Duration,
}

impl DomainBackupService {
    pub fn new(repo: Arc<dyn DomainBackupRepo>, opener: Arc<S3StoreOpener>) -> DomainBackupService {
        DomainBackupService { repo, opener, poll: Duration::from_secs(30) }
    }

    pub fn with_poll(mut self, poll: Duration) -> DomainBackupService {
        self.poll = poll;
        self
    }

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
    }

    /// Run the backups that are due, one after the other; how many ran.
    pub async fn run_due(&self, ctx: &Context) -> Result<usize> {
        let mut ran = 0;
        for domain in self.repo.due(Self::now(), 20).await? {
            let started = Self::now();
            let Some(run) = self.repo.claim_run(domain, started).await? else { continue };
            let result = self.one(ctx, domain, started).await;
            self.repo.finish_run(domain, run, &result, Self::now()).await?;
            ran += 1;
        }
        Ok(ran)
    }

    async fn one(&self, ctx: &Context, domain: DomainId, started: i64) -> RunResult {
        let fail = |word: &str| RunResult { ok: false, word: word.into(), accounts: 0, messages: 0, bytes: 0 };
        let b: DomainBackup = match self.repo.get(domain).await {
            Ok(Some(b)) => b,
            _ => return fail("failed"),
        };
        let client = match self.opener.domain_backup_client(&b).await {
            Ok(c) => c,
            Err(_) => return fail("failed"),
        };
        let stamp = stamp_of(started);
        let last = std::sync::Mutex::new(std::time::Instant::now());
        let repo = self.repo.clone();
        let renew = move || {
            let mut l = last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if l.elapsed() >= RENEW_EVERY {
                *l = std::time::Instant::now();
                let repo = repo.clone();
                tokio::spawn(async move {
                    let _ = repo.renew_run(domain, Self::now()).await;
                });
            }
        };
        match backup_domain(ctx, &client, domain, &stamp, started, Self::now, renew).await {
            Ok(sum) => {
                // Only after a good run: the copies beyond `keep` go. A failure to remove is not a failed backup.
                if let Err(e) = retain(&client, usize::try_from(b.keep).unwrap_or(2)).await {
                    tracing::warn!(error = e.name(), "the old copies of a domain backup could not be removed");
                }
                RunResult { ok: true, word: String::new(), accounts: sum.accounts, messages: sum.messages, bytes: sum.bytes }
            }
            Err(w) => fail(w),
        }
    }
}

#[async_trait]
impl Service for DomainBackupService {
    fn name(&self) -> &'static str {
        "domain-backup"
    }

    async fn run(self: Box<Self>, ctx: Context, shutdown: CancellationToken) -> Result<()> {
        tracing::info!("domain backup service started");
        loop {
            if shutdown.is_cancelled() {
                break;
            }
            if let Err(e) = self.run_due(&ctx).await {
                tracing::warn!(error = %e, "the domain backups could not be run");
            }
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = tokio::time::sleep(self.poll) => {}
            }
        }
        tracing::info!("domain backup service stopped");
        Ok(())
    }
}
