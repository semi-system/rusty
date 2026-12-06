//! Garbage collection: hard-delete expunged messages, then remove unreferenced blobs (spec §5).
//!
//! [`Gc`] is a facade over [`GcRepo`](crate::repo::GcRepo) (Postgres).
//!
//! Safety argument for `collect_blobs`:
//! - A `blobs` row is deleted only inside a transaction that re-checks `refcount = 0` and the
//!   age of `zero_since` after taking the row lock (Postgres: `lock_existing_blobs`, ascending
//!   hash order); `messages.blob_hash` is an `ON DELETE
//!   RESTRICT` foreign key, so even a corrupted refcount cannot drop a referenced row.
//! - A blob file is deleted only after its row is gone (or when it never had one), only AFTER
//!   the row deletion committed, and only if its mtime is older than the grace window.
//!   `Mailbox::append` writes (or, for existing content, re-touches) the file *before* its
//!   transaction inserts the row, so a file that is about to gain a row is always younger than
//!   the grace window, provided the window is longer than the slowest `put` -> commit of an
//!   append. Use hours, not seconds ([`DEFAULT_GC_GRACE`]); [`Gc::collect_blobs`] refuses less
//!   than [`MIN_GC_GRACE`].
//! - At most one GC runs per blob root: `collect_blobs` takes the store's advisory lock
//!   (`<blob root>/.gc.lock`, `File::try_lock`) and fails fast with `Conflict` otherwise. This
//!   is a file lock, not a database session lock (nothing in the database outlives a
//!   transaction, so the repositories are safe behind a transaction-pooling proxy). It is
//!   sound only for processes sharing one local volume on one kernel, NOT on NFS (without a
//!   working lock daemon) or across hosts; the database-side safety of the row deletes does
//!   not depend on it (lock order, see `repo/gc.rs`). Multi-host design: a lease row with an
//!   epoch (PG8 carry-over).
//! - File deletion renames the blob aside first (`.<hash>.gc<pid>.<n>.gcq`, see
//!   `BlobStore::delete_if_older`). A referenced blob can therefore read `NotFound` from
//!   `BlobStore::get` only in one narrow race (GC renamed it aside just as a `put` of the same
//!   content refreshed it); it is moved back within microseconds, and callers do not retry. A
//!   quarantine file left by a crash is healed at the start of the next run
//!   (`BlobStore::heal_quarantine`): restored if the blob path is missing, removed if the blob
//!   path exists and the copy is past the grace window.
//!
//! Clock (decision D2): the cutoff for ROWS is the DATABASE clock minus the grace, the clock
//! that stamped `blobs.zero_since`. File mtimes are stamped by the blob volume's clock
//! ([`BlobStore::fs_now`]), a different machine's clock when the database is remote, so files
//! are judged by `min(db_cutoff, fs_now - grace)` and [`Gc::collect_blobs`] REFUSES to run
//! (a storage error, nothing touched) when the two clocks differ by more than a quarter of the
//! grace window (review PG5 I2). Only the `_at` twins take a caller time, for tests.
//!
//! Memory: rows are read in batches of [`GC_BATCH`]; files are walked one shard (1/256 of the
//! store) at a time, together with the row hashes of that shard. The error list is capped at
//! [`MAX_GC_ERRORS`].

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusty_core::{BlobHash, Error, MailboxId, Result};

use crate::blob::unix_secs;
use crate::repo::{GcRepo, StoreId, PLATFORM_STORE};
use crate::BlobStore;

/// Messages hard-deleted per transaction by [`Gc::purge_deleted`].
pub const PURGE_BATCH: i64 = 1000;
/// `blobs` rows examined (and deleted) per transaction by [`Gc::collect_blobs`].
pub const GC_BATCH: i64 = 1000;
/// At most this many messages are kept in [`GcReport::errors`].
pub const MAX_GC_ERRORS: usize = 1000;
/// A conservative grace window for production use.
pub const DEFAULT_GC_GRACE: Duration = Duration::from_secs(24 * 3600);
/// The shortest grace window [`Gc::collect_blobs`] accepts.
pub const MIN_GC_GRACE: Duration = Duration::from_secs(3600);
/// How long a delivery id is remembered by default.
pub const DELIVERY_RETENTION_SECS: i64 = 7 * 86400;

/// How many of the latest changes of a mailbox are kept in `change_log`. An IMAP session that is further behind than this reads its folder again instead of replaying the changes.
pub const CHANGE_LOG_KEEP: i64 = 10_000;
/// How long a dead (expired or revoked) capability row is kept by default.
pub const CAPABILITY_RETENTION_SECS: i64 = 86400;

/// Most missing blob hashes a [`VerifyReport`] lists (the total is always counted).
pub const MAX_VERIFY_LISTED: usize = 100;

/// Outcome of [`Gc::verify_blobs`]: does every blob the database still references exist in the blob store?
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// Blob rows that something references (`refcount > 0`).
    pub referenced: u64,
    /// Blob files found in the store.
    pub stored: u64,
    /// Referenced blobs with **no file**: data that is gone (a restore that is missing blobs, a damaged volume). The first [`MAX_VERIFY_LISTED`] hashes.
    pub missing: Vec<String>,
    /// How many referenced blobs have no file.
    pub missing_total: u64,
    /// Files no row references (harmless: garbage collection removes them after its grace period).
    pub unreferenced_files: u64,
    /// Shards that could not be read (each named by its two hex digits): the result is incomplete for them.
    pub errors: Vec<String>,
}

impl VerifyReport {
    /// Nothing referenced is missing and every shard was read.
    pub fn is_clean(&self) -> bool {
        self.missing_total == 0 && self.errors.is_empty()
    }
}

/// Outcome of one [`Gc::collect_blobs`] run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcReport {
    /// `blobs` rows deleted.
    pub rows_deleted: u64,
    /// Blob files deleted (formerly referenced blobs and orphan files).
    pub files_deleted: u64,
    /// Stale temporary files deleted.
    pub tmp_swept: u64,
    /// Quarantined blobs moved back to their blob path at startup.
    pub quarantine_restored: u64,
    /// Stale quarantine copies removed at startup.
    pub quarantine_removed: u64,
    /// Per-blob failures that were skipped. Messages name blob hashes or shards only, plus fixed
    /// text and at most a SQLSTATE class (never the database server's message): no
    /// content and no filesystem paths.
    pub errors: Vec<String>,
    /// Failures beyond [`MAX_GC_ERRORS`] that were counted but not recorded.
    pub errors_dropped: u64,
}

/// Outcome of [`Gc::purge_deleted_report`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PurgeReport {
    /// Messages hard-deleted.
    pub purged: u64,
    /// Mailboxes skipped at least once because they were busy.
    pub busy_mailboxes: Vec<MailboxId>,
}

impl GcReport {
    fn error(&mut self, what: impl FnOnce() -> String) {
        if self.errors.len() < MAX_GC_ERRORS {
            self.errors.push(what());
        } else {
            self.errors_dropped += 1;
        }
    }
}

/// Fixed text for a report line: the `Display` of the domain error (fixed texts only), the kind
/// of an io source, and for a database source ONLY the SQLSTATE class (`23` = integrity
/// constraint violation, ...). The server's own message names tables, constraints and key
/// bytes and is never copied (review PG5 M-i).
fn describe(e: &Error) -> String {
    let mut out = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            out.push_str(&format!(": {}", io.kind()));
        } else if let Some(sqlx::Error::Database(db)) = s.downcast_ref::<sqlx::Error>() {
            if let Some(code) = db.code() {
                // SQLSTATEs are five characters.
                if code.len() == 5 && code.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    out.push_str(&format!(" (SQLSTATE class {})", &code[..2]));
                }
            }
        }
        src = s.source();
    }
    out
}

/// How long a collection lease lasts without being renewed (it is renewed at every batch of rows and every shard of files).
const GC_LEASE_SECS: i64 = 1800;

/// A name for this run: the process and a random number, so two runs never share one.
fn lease_holder() -> String {
    use rand_core::RngCore;
    format!("{}-{:016x}", std::process::id(), rand_core::OsRng.next_u64())
}

/// The garbage collector over a [`GcRepo`].
#[derive(Clone)]
pub struct Gc {
    repo: Arc<dyn GcRepo>,
    /// The blob store this collector works on: its rows, and the `BlobStore` handed to `collect_blobs` / `verify_blobs` must be that store's.
    store: StoreId,
}

impl Gc {
    /// A collector for the platform store; [`for_store`](Self::for_store) makes one for another store.
    pub fn new(repo: Arc<dyn GcRepo>) -> Gc {
        Gc { repo, store: PLATFORM_STORE }
    }

    /// The same collector working on blob store `store` (every statement about blob rows is scoped to it).
    pub fn for_store(&self, store: StoreId) -> Gc {
        Gc { repo: self.repo.clone(), store }
    }

    /// Every blob store that exists, platform first: collection and verification run once for each.
    pub async fn store_ids(&self) -> Result<Vec<StoreId>> {
        self.repo.blob_store_ids().await
    }

    /// Check that every blob the database references exists in `blobs`, shard by shard (memory bounded by one shard). A read only: nothing is
    /// changed. Run after a restore, and before trusting a copied or migrated blob store.
    pub async fn verify_blobs(&self, blobs: &dyn BlobStore) -> Result<VerifyReport> {
        let mut report = VerifyReport::default();
        for shard in 0..=u8::MAX {
            let files: HashSet<String> = match blobs.list_shard(shard).await {
                Ok(v) => v.into_iter().map(|e| e.hash.as_str().to_owned()).collect(),
                Err(_) => {
                    report.errors.push(format!("{shard:02x}: blob store not readable"));
                    continue;
                }
            };
            let rows = match self.repo.blob_rows_in_use_in_shard(self.store, shard).await {
                Ok(v) => v,
                Err(e) => {
                    report.errors.push(format!("{shard:02x}: rows not readable: {}", describe(&e)));
                    continue;
                }
            };
            report.stored += files.len() as u64;
            report.referenced += rows.len() as u64;
            let row_set: HashSet<&str> = rows.iter().map(String::as_str).collect();
            report.unreferenced_files += files.iter().filter(|f| !row_set.contains(f.as_str())).count() as u64;
            for hash in rows.iter().filter(|h| !files.contains(h.as_str())) {
                report.missing_total += 1;
                if report.missing.len() < MAX_VERIFY_LISTED {
                    report.missing.push(hash.clone());
                }
            }
        }
        Ok(report)
    }

    /// Hard-delete soft-deleted messages with `deleted_at < older_than` (unix seconds), in
    /// batches of [`PURGE_BATCH`], until none are left. Keywords cascade, blob refcounts follow
    /// via triggers, `change_log` is untouched. A message that still has a `deliveries` row is
    /// kept (so a replayed delivery id stays a `Duplicate` and never resurrects an expunged
    /// message); it is purged by a later run once [`purge_deliveries`](Self::purge_deliveries)
    /// has removed the row (<= [`DELIVERY_RETENTION_SECS`]). Returns how many messages were
    /// removed.
    pub async fn purge_deleted(&self, older_than: i64) -> Result<u64> {
        Ok(self.purge_deleted_report(older_than).await?.purged)
    }

    /// [`Gc::purge_deleted`](Self::purge_deleted) that also reports the mailboxes it had to skip
    /// because their lock timed out (`Busy`): one busy mailbox neither stops the run nor hides
    /// the others; run again later for the skipped ones.
    pub async fn purge_deleted_report(&self, older_than: i64) -> Result<PurgeReport> {
        let mut report = PurgeReport::default();
        loop {
            let batch = self.repo.purge_deleted_batch(older_than, PURGE_BATCH).await?;
            for mb in batch.busy_mailboxes {
                if !report.busy_mailboxes.contains(&mb) {
                    report.busy_mailboxes.push(mb);
                }
            }
            if batch.purged == 0 {
                return Ok(report);
            }
            report.purged += batch.purged;
        }
    }

    /// Apply the retention rules (`spam_retention_days`, `retention_days`; the plan, domain, account or global config) at `now`: up to `max_batches` batches of 1000 messages, each
    /// expunged through its mailbox (recoverable for `deleted_retention_days`). Returns how many were expunged.
    pub async fn expunge_by_retention(&self, now: i64, max_batches: u32) -> Result<u64> {
        let mut total = 0u64;
        for _ in 0..max_batches {
            let n = self.repo.expunge_by_retention(now, 1000).await?;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(total)
    }

    /// Remove the closed accounts that were closed before `older_than` (unix seconds), their messages in batches of [`PURGE_BATCH`] and then the account with its mailbox; at most `max_batches`
    /// batches in one call, so a very large mailbox is removed over several passes of the collector. Returns the messages and the accounts removed.
    pub async fn purge_closed_accounts(&self, older_than: i64, max_batches: u32) -> Result<(u64, u64)> {
        let (mut messages, mut accounts) = (0u64, 0u64);
        for _ in 0..max_batches {
            let b = self.repo.purge_closed_account_batch(older_than, PURGE_BATCH).await?;
            if !b.worked {
                break;
            }
            messages += b.messages;
            accounts += b.accounts;
        }
        Ok((messages, accounts))
    }

    /// [`purge_closed_accounts`](Self::purge_closed_accounts) for accounts closed more than `retention_secs` before the database clock.
    pub async fn purge_closed_accounts_default(&self, retention_secs: i64) -> Result<(u64, u64)> {
        let now = self.repo.db_now().await?;
        self.purge_closed_accounts(now.saturating_sub(retention_secs.max(0)), 50).await
    }

    /// Delete `deliveries` rows with `created_at < older_than` (unix seconds), in batches.
    /// Messages are untouched; a retry arriving after its row is gone creates a new message,
    /// so `older_than` must leave the whole retry window ([`DELIVERY_RETENTION_SECS`]) intact.
    pub async fn purge_deliveries(&self, older_than: i64) -> Result<u64> {
        let mut total = 0u64;
        loop {
            let n = self.repo.purge_deliveries_batch(older_than, PURGE_BATCH).await?;
            total += n;
            if n < PURGE_BATCH as u64 {
                return Ok(total);
            }
        }
    }

    /// [`purge_deliveries`](Self::purge_deliveries) for rows older than `retention_secs`
    /// before `now` (unix seconds).
    #[doc(hidden)]
    pub async fn purge_deliveries_at(&self, now: i64, retention_secs: i64) -> Result<u64> {
        self.purge_deliveries(now.saturating_sub(retention_secs.max(0))).await
    }

    /// [`purge_deliveries_at`](Self::purge_deliveries_at) with the database clock and
    /// [`DELIVERY_RETENTION_SECS`].
    pub async fn purge_deliveries_default(&self) -> Result<u64> {
        let now = self.repo.db_now().await?;
        self.purge_deliveries_at(now, DELIVERY_RETENTION_SECS).await
    }

    /// Delete the `change_log` rows that are more than `keep` changes behind the newest of their mailbox, in batches. Returns how many.
    pub async fn purge_change_log(&self, keep: i64) -> Result<u64> {
        let mut total = 0u64;
        loop {
            let n = self.repo.purge_change_log_batch(keep.max(0), PURGE_BATCH).await?;
            total += n;
            if n < PURGE_BATCH as u64 {
                return Ok(total);
            }
        }
    }

    /// [`purge_change_log`](Self::purge_change_log) with [`CHANGE_LOG_KEEP`].
    pub async fn purge_change_log_default(&self) -> Result<u64> {
        self.purge_change_log(CHANGE_LOG_KEEP).await
    }

    /// Delete `capabilities` rows that are dead before `older_than` (unix seconds): `expires_at
    /// < older_than` or `revoked_at < older_than`, in batches. A live row (unexpired,
    /// unrevoked) is never touched while `older_than` is not in the future.
    pub async fn purge_capabilities(&self, older_than: i64) -> Result<u64> {
        let mut total = 0u64;
        loop {
            let n = self.repo.purge_capabilities_batch(older_than, PURGE_BATCH).await?;
            total += n;
            if n < PURGE_BATCH as u64 {
                return Ok(total);
            }
        }
    }

    /// [`purge_capabilities`](Self::purge_capabilities) for rows dead for more than
    /// `retention_secs` before `now`.
    #[doc(hidden)]
    pub async fn purge_capabilities_at(&self, now: i64, retention_secs: i64) -> Result<u64> {
        self.purge_capabilities(now.saturating_sub(retention_secs.max(0))).await
    }

    /// [`purge_capabilities_at`](Self::purge_capabilities_at) with the database clock and
    /// [`CAPABILITY_RETENTION_SECS`].
    pub async fn purge_capabilities_default(&self) -> Result<u64> {
        let now = self.repo.db_now().await?;
        self.purge_capabilities_at(now, CAPABILITY_RETENTION_SECS).await
    }

    /// Collect unreferenced blobs now (phases: see [`collect_blobs_at`](Self::collect_blobs_at)).
    /// A `grace` below [`MIN_GC_GRACE`] is `Invalid`: it must exceed the slowest `put` ->
    /// commit of an append.
    pub async fn collect_blobs(&self, blobs: &dyn BlobStore, grace: Duration) -> Result<GcReport> {
        if grace < MIN_GC_GRACE {
            return Err(Error::Invalid("gc grace must be at least one hour".into()));
        }
        // Rows: the grace cutoff comes from the DATABASE clock (clock policy D2), the clock that
        // stamped `blobs.zero_since`. Files: their mtimes are stamped by the volume's clock, which
        // may be another machine's. Judging them by the database cutoff would let a database
        // clock running ahead of the volume clock delete the file of an append that is still in
        // flight (review PG5 I2). So (1) a run is REFUSED when the two clocks disagree by more
        // than a quarter of the grace window, and (2) within that tolerance a file is judged by
        // `min(db_cutoff, fs_now - grace)`: never by a cutoff younger than the volume clock
        // allows.
        let db_now = self.repo.db_now().await?;
        let fs_now = blobs.fs_now();
        if db_now.abs_diff(unix_secs(fs_now)) > grace.as_secs() / 4 {
            return Err(Error::storage(
                "gc refused: the database clock and the blob volume clock differ by more than a \
                 quarter of the grace window",
            ));
        }
        let db_cutoff = db_now.saturating_sub(i64::try_from(grace.as_secs()).unwrap_or(i64::MAX));
        let db_cutoff_time = UNIX_EPOCH + Duration::from_secs(u64::try_from(db_cutoff).unwrap_or(0));
        let fs_cutoff_time = fs_now.checked_sub(grace).unwrap_or(UNIX_EPOCH);
        self.run(blobs, db_cutoff, db_cutoff_time.min(fs_cutoff_time)).await
    }

    /// Remove unreferenced blobs as seen at time `now`, with any `grace` (for tests; production
    /// code calls [`Gc::collect_blobs`](Self::collect_blobs)). Under the GC lock (`Conflict` if
    /// another GC holds it):
    /// 0. heal quarantine files left by an interrupted run;
    /// 1. rows with `refcount = 0` and `zero_since < now - grace` (seconds): the rows are
    ///    deleted in a transaction that re-checks both conditions, then the files are deleted
    ///    if their mtime is older than `now - grace` (a younger file is left as an orphan for a
    ///    later run);
    /// 2. files without a row whose mtime is older than `now - grace` (the row's absence is
    ///    re-checked right before the delete);
    /// 3. temporary files older than `now - grace`.
    ///
    /// A blob with `refcount > 0` is never deleted. Errors on one blob are recorded in
    /// [`GcReport::errors`] and the run continues; `Err` only when the GC lock is held
    /// elsewhere (`Conflict`), the lock cannot be taken, or the database cannot be queried at
    /// all.
    #[doc(hidden)]
    pub async fn collect_blobs_at(
        &self,
        blobs: &dyn BlobStore,
        grace: Duration,
        now: SystemTime,
    ) -> Result<GcReport> {
        let cutoff = now.checked_sub(grace).unwrap_or(UNIX_EPOCH);
        self.run(blobs, unix_secs(cutoff), cutoff).await
    }

    /// The shared body: rows are judged by `row_cutoff_secs` (database clock), files by
    /// `cutoff` (see [`Gc::collect_blobs`](Self::collect_blobs)).
    async fn run(
        &self,
        blobs: &dyn BlobStore,
        cutoff_secs: i64,
        cutoff: SystemTime,
    ) -> Result<GcReport> {
        // The store's lease first: it excludes a collector of another process or host, which the lock below (a mutex, a file) cannot. It is renewed as the run goes and given
        // back at the end.
        let holder = lease_holder();
        if !self.repo.acquire_gc_lease(self.store, &holder, GC_LEASE_SECS).await? {
            return Err(Error::Conflict("gc already running".into()));
        }
        let result = self.run_leased(blobs, cutoff_secs, cutoff, &holder).await;
        let _ = self.repo.release_gc_lease(self.store, &holder).await;
        result
    }

    /// Renew the lease; `Conflict` when it was lost (the run stops: another collector has the store).
    async fn renew(&self, holder: &str) -> Result<()> {
        if self.repo.acquire_gc_lease(self.store, holder, GC_LEASE_SECS).await? {
            Ok(())
        } else {
            Err(Error::Conflict("the gc lease was lost".into()))
        }
    }

    async fn run_leased(&self, blobs: &dyn BlobStore, cutoff_secs: i64, cutoff: SystemTime, holder: &str) -> Result<GcReport> {
        // Held until this function returns (or unwinds).
        let _lock = blobs.try_lock_gc().await?;
        let mut report = GcReport::default();
        match blobs.heal_quarantine(cutoff).await {
            Ok(h) => {
                report.quarantine_restored = h.restored;
                report.quarantine_removed = h.removed;
                if h.failed > 0 {
                    report.error(|| format!("quarantine: {} files could not be healed", h.failed));
                }
            }
            Err(e) => report.error(|| format!("quarantine: {}", describe(&e))),
        }
        self.collect_rows(blobs, cutoff, cutoff_secs, &mut report, holder).await?;
        self.collect_orphans(blobs, cutoff, unix_secs(cutoff), &mut report, holder).await;
        match blobs.sweep_temp_before(cutoff).await {
            Ok(n) => report.tmp_swept = n,
            Err(e) => report.error(|| format!("temporary files: {}", describe(&e))),
        }
        Ok(report)
    }

    /// Phase 1: unreferenced rows past the grace window, then their files.
    async fn collect_rows(
        &self,
        blobs: &dyn BlobStore,
        cutoff: SystemTime,
        cutoff_secs: i64,
        report: &mut GcReport,
        holder: &str,
    ) -> Result<()> {
        let mut after: Option<BlobHash> = None;
        loop {
            self.renew(holder).await?;
            let batch = self
                .repo
                .blob_candidates(self.store, cutoff_secs, after.as_ref(), GC_BATCH)
                .await?;
            let Some(last) = batch.last() else {
                return Ok(());
            };
            after = Some(last.clone());
            let full = batch.len() as i64 >= GC_BATCH;

            let deleted = match self.repo.delete_blob_rows(self.store, &batch, cutoff_secs).await {
                Ok(d) => d,
                Err(Error::Busy(_)) => {
                    report.error(|| format!("blob rows from {}: database busy", batch[0].as_str()));
                    Vec::new()
                }
                // One bad row (e.g. the RESTRICT foreign key of a still-referenced blob) rolled
                // the batch back: isolate it by deleting one hash at a time.
                Err(_) if batch.len() > 1 => {
                    let mut ok = Vec::new();
                    for h in &batch {
                        match self.repo.delete_blob_rows(self.store, std::slice::from_ref(h), cutoff_secs).await {
                            Ok(mut d) => ok.append(&mut d),
                            Err(e) => report.error(|| {
                                format!("blob {}: delete row: {}", h.as_str(), describe(&e))
                            }),
                        }
                    }
                    ok
                }
                Err(e) => {
                    report.error(|| {
                        format!("blob {}: delete row: {}", batch[0].as_str(), describe(&e))
                    });
                    Vec::new()
                }
            };

            report.rows_deleted += deleted.len() as u64;
            // Files go only AFTER the row deletion committed.
            for hash in deleted {
                match self.delete_file(blobs, &hash, cutoff, report).await {
                    Ok(true) => report.files_deleted += 1,
                    Ok(false) => {}
                    Err(e) => report
                        .error(|| format!("blob {}: delete file: {}", hash.as_str(), describe(&e))),
                }
            }
            if !full {
                return Ok(());
            }
        }
    }

    /// Delete the file of a blob nobody refers to. A store cannot test the age and delete in one step, so a delivery of the same bytes may put the file again between the two; its row is not yet there to
    /// protect it. The bytes are read first, and when a row exists after the delete they are written back (the window that is left is the time between a put and the commit of its row).
    async fn delete_file(&self, blobs: &dyn BlobStore, hash: &BlobHash, cutoff: SystemTime, report: &mut GcReport) -> Result<bool> {
        let kept = blobs.get(hash).await.ok();
        let deleted = blobs.delete_if_older(hash, cutoff).await?;
        if deleted {
            if let Some(bytes) = kept {
                if self.repo.blob_row_exists(self.store, hash).await.unwrap_or(false) {
                    blobs.put(bytes).await?;
                    report.error(|| format!("blob {}: a delivery took it again while it was collected; written back", hash.as_str()));
                    return Ok(false);
                }
            }
        }
        Ok(deleted)
    }

    /// Phase 2: files that have no `blobs` row, one shard at a time.
    async fn collect_orphans(
        &self,
        blobs: &dyn BlobStore,
        cutoff: SystemTime,
        cutoff_secs: i64,
        report: &mut GcReport,
        holder: &str,
    ) {
        for shard in 0..=u8::MAX {
            if self.renew(holder).await.is_err() {
                report.error(|| "the gc lease was lost: the run stopped".to_owned());
                return;
            }
            let entries = match blobs.list_shard(shard).await {
                Ok(v) => v,
                Err(e) => {
                    report.error(|| format!("shard {shard:02x}: list: {}", describe(&e)));
                    continue;
                }
            };
            // mtime < cutoff implies floor(mtime) <= floor(cutoff); delete_if_older decides exactly.
            let old: Vec<BlobHash> = entries
                .into_iter()
                .filter(|e| e.modified_unix <= cutoff_secs)
                .map(|e| e.hash)
                .collect();
            if old.is_empty() {
                continue;
            }
            let rows: HashSet<String> = match self.repo.blob_rows_in_shard(self.store, shard).await {
                Ok(v) => v.into_iter().collect(),
                Err(e) => {
                    report.error(|| format!("shard {shard:02x}: read rows: {}", describe(&e)));
                    continue;
                }
            };
            for hash in old.into_iter().filter(|h| !rows.contains(h.as_str())) {
                // Re-check right before deleting: an append may have committed a row since.
                match self.repo.blob_row_exists(self.store, &hash).await {
                    Ok(false) => {}
                    Ok(true) => continue,
                    Err(e) => {
                        report.error(|| {
                            format!("blob {}: check row: {}", hash.as_str(), describe(&e))
                        });
                        continue;
                    }
                }
                match self.delete_file(blobs, &hash, cutoff, report).await {
                    Ok(true) => report.files_deleted += 1,
                    Ok(false) => {}
                    Err(e) => report.error(|| {
                        format!("blob {}: delete orphan file: {}", hash.as_str(), describe(&e))
                    }),
                }
            }
        }
    }
}

