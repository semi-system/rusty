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

use rusty_core::mbox_names::backup_file_name as file_name;

/// The lines of a calendar object that go into a combined calendar: its components, without the wrapper (`BEGIN:VCALENDAR`, `END:VCALENDAR`, `VERSION`, `PRODID`, `CALSCALE`, `METHOD`), and a `VTIMEZONE` only the first time its `TZID` is met.
pub fn calendar_inner(body: &str, zones: &mut std::collections::BTreeSet<String>) -> String {
    let mut out = String::new();
    let mut zone: Option<(String, String)> = None;
    let mut skipping = false;
    for line in body.lines() {
        let continued = line.starts_with(' ') || line.starts_with('\t');
        if continued {
            if skipping {
                continue;
            }
        } else {
            skipping = false;
            let up = line.to_ascii_uppercase();
            if up == "BEGIN:VCALENDAR" || up == "END:VCALENDAR" || ["VERSION", "PRODID", "CALSCALE", "METHOD"].iter().any(|p| up.starts_with(&format!("{p}:")) || up.starts_with(&format!("{p};"))) {
                skipping = true;
                continue;
            }
        }
        if let Some((tzid, text)) = zone.as_mut() {
            text.push_str(line);
            text.push_str(CRLF);
            if let Some(v) = line.strip_prefix("TZID:") {
                *tzid = v.trim().to_owned();
            }
            if line.eq_ignore_ascii_case("END:VTIMEZONE") {
                let (tzid, text) = zone.take().unwrap_or_default();
                if zones.insert(tzid) {
                    out.push_str(&text);
                }
            }
            continue;
        }
        if line.eq_ignore_ascii_case("BEGIN:VTIMEZONE") {
            zone = Some((String::new(), format!("{line}{CRLF}")));
            continue;
        }
        out.push_str(line);
        out.push_str(CRLF);
    }
    out
}

const CRLF: &str = "\r\n";

/// A vCard as lines, each ending in CRLF.
pub fn card_block(body: &str) -> String {
    body.lines().map(|l| format!("{l}{CRLF}")).collect()
}

/// The calendars and address books of one account: `calendars/<local>/<name>.ics` and `contacts/<local>/<name>.vcf`, one file each (an empty collection has none).
async fn account_dav(ctx: &Context, client: &S3Client, stamp: &str, account: AccountId, local: &str, files: &mut Vec<File>) -> std::result::Result<(), &'static str> {
    for (kind, dir, ext) in [("calendar", "calendars", "ics"), ("addressbook", "contacts", "vcf")] {
        let collections = ctx.dav.collections(account, kind).await.map_err(|_| "failed")?;
        for c in collections {
            let objects = ctx.dav.objects(c.id, 100_000).await.map_err(|_| "failed")?;
            if objects.is_empty() {
                continue;
            }
            let name = format!("{dir}/{}/{}.{ext}", file_name(local), file_name(&c.name));
            let mut up = StreamUpload::new(client, &format!("{stamp}/{name}"));
            let mut zones = std::collections::BTreeSet::new();
            let mut buf = String::new();
            if kind == "calendar" {
                buf.push_str("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Rusty Mail Server//Backup//EN\r\n");
            }
            for o in &objects {
                buf.push_str(&if kind == "calendar" { calendar_inner(&o.body, &mut zones) } else { card_block(&o.body) });
                if buf.len() >= FLUSH {
                    up.write(buf.as_bytes()).await.map_err(word_of)?;
                    buf.clear();
                }
            }
            if kind == "calendar" {
                buf.push_str("END:VCALENDAR\r\n");
            }
            up.write(buf.as_bytes()).await.map_err(word_of)?;
            let (size, sha256) = up.finish().await.map_err(word_of)?;
            files.push(File { name, size, sha256 });
        }
    }
    Ok(())
}

/// A small JSON file of the backup (`accounts.json`, `domain.json`): who is in the domain and how it is set, never a password hash, a key or a secret.
async fn put_json(client: &S3Client, stamp: &str, name: &str, value: &serde_json::Value, files: &mut Vec<File>) -> std::result::Result<(), &'static str> {
    let body = Bytes::from(serde_json::to_vec_pretty(value).map_err(|_| "failed")?);
    let sha256: String = <sha2::Sha256 as sha2::Digest>::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
    let size = body.len() as u64;
    client.put(&format!("{stamp}/{name}"), body).await.map_err(word_of)?;
    files.push(File { name: name.to_owned(), size, sha256 });
    Ok(())
}

/// The roster, the aliases and the domain, then the manifest last.
#[allow(clippy::too_many_arguments)]
async fn finish(ctx: &Context, client: &S3Client, stamp: &str, started: i64, finished: i64, domain: DomainId, domain_name: &str, roster: Vec<serde_json::Value>, files: &mut Vec<File>, sum: &Summary) -> std::result::Result<(), &'static str> {
    let mut aliases = Vec::new();
    let mut after = None;
    loop {
        let page = ctx.directory.list_aliases(domain, after, 200).await.map_err(|_| "failed")?;
        let Some(last) = page.last() else { break };
        after = Some(last.id);
        aliases.extend(page.iter().map(|a| serde_json::json!({ "alias": format!("{}@{}", a.local, domain_name), "account": format!("{}@{}", a.account_local, a.account_domain) })));
    }
    put_json(client, stamp, "accounts.json", &serde_json::json!({ "accounts": roster, "aliases": aliases }), files).await?;
    put_json(client, stamp, "domain.json", &serde_json::json!({ "name": domain_name, "format": FORMAT_VERSION }), files).await?;
    client.put(&format!("{stamp}/MANIFEST"), Bytes::from(manifest(stamp, started, finished, files, sum))).await.map_err(word_of)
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
                // A message whose body is gone is counted and skipped: it is not a reason to lose the rest. Any other failure fails the backup: a store that is down must not look like a good copy.
                match mb.get_raw(m.id).await {
                    Ok(raw) => {
                        mbox::write_message_in(&mut buf, m.internal_date, m.flags, Some(&f.name), &raw);
                        sum.messages += 1;
                    }
                    Err(rusty_core::Error::NotFound(_)) => sum.skipped += 1,
                    Err(_) => return Err("failed"),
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
    let mut roster: Vec<serde_json::Value> = Vec::new();
    let Some(domain_name) = ctx.directory.list_domains(Some(DomainId(domain.0 - 1)), 1).await.ok().and_then(|v| v.into_iter().find(|d| d.id == domain)).map(|d| d.name) else { return Err("failed") };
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
            if let Err(w) = account_dav(ctx, client, stamp, a.id, &a.local, &mut files).await {
                failed = Some(w);
                break;
            }
            roster.push(serde_json::json!({ "address": format!("{}@{}", a.local, domain_name), "status": a.status.as_str(), "created_at": a.created_at }));
            sum.accounts += 1;
        }
        if let Some(w) = failed {
            break Err(w);
        }
    };
    let result = match done {
        Ok(()) => finish(ctx, client, stamp, started, finished_at(), domain, &domain_name, roster, &mut files, &sum).await,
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

/// Where the client of a domain's backup S3 comes from: the opener of the service (settings re-checked, keys unsealed, addresses policed). A seam for the tests of the run, which put a local server behind it.
#[async_trait]
pub trait BackupClients: Send + Sync {
    async fn client(&self, b: &DomainBackup) -> Result<S3Client>;
}

#[async_trait]
impl BackupClients for S3StoreOpener {
    async fn client(&self, b: &DomainBackup) -> Result<S3Client> {
        self.domain_backup_client(b).await
    }
}

pub struct DomainBackupService {
    repo: Arc<dyn DomainBackupRepo>,
    clients: Arc<dyn BackupClients>,
    poll: Duration,
}

impl DomainBackupService {
    pub fn new(repo: Arc<dyn DomainBackupRepo>, clients: Arc<dyn BackupClients>) -> DomainBackupService {
        DomainBackupService { repo, clients, poll: Duration::from_secs(30) }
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
        if !ctx.protocols.enabled("domain_backup").await {
            return Ok(0);
        }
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
        let client = match self.clients.client(&b).await {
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
                // Only after a whole run: the copies beyond `keep` go (a run that skipped mail may not push out the copies that still have it). A failure to remove is not a failed backup.
                if let Err(e) = retain(&client, if sum.skipped > 0 { usize::MAX } else { usize::try_from(b.keep).unwrap_or(2) }).await {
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

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//x//y//EN\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Paris\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:{}\r\nSUMMARY:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn calendar_objects_become_one_calendar_with_each_time_zone_once() {
        let mut zones = std::collections::BTreeSet::new();
        let a = calendar_inner(&ZONE.replacen("{}", "1", 1).replacen("{}", "one", 1), &mut zones);
        let b = calendar_inner(&ZONE.replacen("{}", "2", 1).replacen("{}", "two", 1), &mut zones);
        assert!(a.contains("BEGIN:VTIMEZONE") && !b.contains("VTIMEZONE"), "the zone is kept the first time only");
        let all = format!("{a}{b}");
        assert_eq!(all.matches("BEGIN:VEVENT").count(), 2);
        assert!(!all.contains("VCALENDAR") && !all.contains("VERSION") && !all.contains("PRODID"));
        assert!(all.ends_with("END:VEVENT\r\n") && all.lines().all(|l| !l.is_empty()));
    }

    #[test]
    fn a_folded_wrapper_line_does_not_leak_and_cards_end_in_crlf() {
        let mut zones = std::collections::BTreeSet::new();
        let t = calendar_inner("BEGIN:VCALENDAR\nPRODID:-//a\n //b\nBEGIN:VEVENT\nSUMMARY:x\nEND:VEVENT\nEND:VCALENDAR\n", &mut zones);
        assert_eq!(t, "BEGIN:VEVENT\r\nSUMMARY:x\r\nEND:VEVENT\r\n");
        assert_eq!(card_block("BEGIN:VCARD\nFN:A\nEND:VCARD"), "BEGIN:VCARD\r\nFN:A\r\nEND:VCARD\r\n");
    }

    #[test]
    fn a_name_cannot_make_a_path() {
        assert_eq!(file_name("a/../b c"), "a~2f..~2fb~20c");
        assert!(is_stamp("20261203T030000Z") && !is_stamp("20261203T030000") && !is_stamp("notes.txt"));
    }
}
