//! `DomainBackupRepo`: the backup of a domain to the domain's own S3 (migration 0062, docs/design-domain-backup.md). The settings and the state of the schedule are one row per domain, off until turned on;
//! the keys are sealed secrets (`BACKUP_SECRET_OWNER`). A change of the S3 settings clears the check and turns the backup off (the table refuses `enabled` without a passed check).

use async_trait::async_trait;
use rusty_core::{DomainId, Result};

/// `sealed_secrets.owner_kind` of the keys (the owner id is the domain, so they go with it) and the two purposes.
pub const BACKUP_SECRET_OWNER: &str = "domain";
pub const BACKUP_ACCESS_KEY_PURPOSE: &str = "backup-access-key";
pub const BACKUP_SECRET_KEY_PURPOSE: &str = "backup-secret-key";
/// The intervals that may be chosen, in hours.
pub const BACKUP_INTERVALS: [i32; 5] = [24, 72, 168, 336, 720];
/// How many runs of a domain the history shows.
pub const BACKUP_RUNS_KEPT: i64 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainBackup {
    pub domain: DomainId,
    pub enabled: bool,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub path_style: bool,
    pub interval_hours: i32,
    pub start_hour: i32,
    pub keep: i32,
    pub check_status: String,
    pub checked_at: Option<i64>,
    /// A test of the connection or a run was asked for and is not done yet.
    pub check_requested_at: Option<i64>,
    pub run_requested_at: Option<i64>,
    pub next_run_at: Option<i64>,
    pub running_since: Option<i64>,
    /// `never`, `ok` or `failed`.
    pub last_state: String,
    pub last_word: String,
}

/// What a domain administrator enters (the S3 as validated by `rusty_core::storage_policy`, without the keys).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub path_style: bool,
    pub interval_hours: i32,
    pub start_hour: i32,
    pub keep: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRunRow {
    pub id: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// `running`, `ok` or `failed`.
    pub state: String,
    pub word: String,
    pub accounts: i32,
    pub messages: i64,
    pub bytes: i64,
}

#[async_trait]
pub trait DomainBackupRepo: Send + Sync {
    async fn get(&self, domain: DomainId) -> Result<Option<DomainBackup>>;
    /// Save the settings (a new row is off). When the S3 part (endpoint, region, bucket, prefix, path style) differs from what was stored, the check starts again at `unchecked` and the backup is off; the schedule part
    /// (interval, hour, copies) alone keeps both. `Error::Invalid` for what the table refuses.
    async fn put_settings(&self, domain: DomainId, s: &BackupSettings, now: Option<i64>) -> Result<DomainBackup>;
    /// The keys were replaced: the check starts again and the backup is off. Whether there is a row.
    async fn keys_changed(&self, domain: DomainId, now: Option<i64>) -> Result<bool>;
    /// Ask for a test of the connection (the service that holds the keys does it). Whether there is a row.
    async fn request_check(&self, domain: DomainId, now: Option<i64>) -> Result<bool>;
    /// The domains with a test asked for, oldest first, at most `limit`.
    async fn checks_pending(&self, limit: i64) -> Result<Vec<DomainId>>;
    /// Record a check (`ok` or a fixed category; anything but `ok` also turns the backup off) and clear the request. Whether there is a row.
    async fn record_check(&self, domain: DomainId, status: &str, now: Option<i64>) -> Result<bool>;
    /// Turn it on (`Error::Invalid` unless the last check passed; the first run is at the next `start_hour` after `now`) or off. Whether there is a row.
    async fn set_enabled(&self, domain: DomainId, enabled: bool, now: Option<i64>) -> Result<bool>;
    /// The newest runs first, at most `BACKUP_RUNS_KEPT`.
    async fn runs(&self, domain: DomainId) -> Result<Vec<BackupRunRow>>;
}

pub(crate) mod sql {
    pub const GET: &str = "SELECT domain_id, enabled, endpoint, region, bucket, prefix, path_style, interval_hours, start_hour, keep, check_status, checked_at, check_requested_at, run_requested_at, next_run_at, running_since, last_state, last_word FROM domain_backups WHERE domain_id = $1";
    const SAME_S3: &str = "(domain_backups.endpoint, domain_backups.region, domain_backups.bucket, domain_backups.prefix, domain_backups.path_style) IS NOT DISTINCT FROM (excluded.endpoint, excluded.region, excluded.bucket, excluded.prefix, excluded.path_style)";
    pub fn put() -> String {
        format!(
            "INSERT INTO domain_backups (domain_id, endpoint, region, bucket, prefix, path_style, interval_hours, start_hour, keep, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, COALESCE($10, {{NOW}}), COALESCE($10, {{NOW}})) \
             ON CONFLICT (domain_id) DO UPDATE SET \
               check_status = CASE WHEN {SAME_S3} THEN domain_backups.check_status ELSE 'unchecked' END, \
               checked_at = CASE WHEN {SAME_S3} THEN domain_backups.checked_at ELSE NULL END, \
               enabled = domain_backups.enabled AND {SAME_S3}, \
               next_run_at = CASE WHEN {SAME_S3} THEN domain_backups.next_run_at ELSE NULL END, \
               endpoint = excluded.endpoint, region = excluded.region, bucket = excluded.bucket, prefix = excluded.prefix, path_style = excluded.path_style, \
               interval_hours = excluded.interval_hours, start_hour = excluded.start_hour, keep = excluded.keep, updated_at = excluded.updated_at \
             RETURNING domain_id, enabled, endpoint, region, bucket, prefix, path_style, interval_hours, start_hour, keep, check_status, checked_at, check_requested_at, run_requested_at, next_run_at, running_since, last_state, last_word"
        )
    }
    pub const KEYS_CHANGED: &str = "UPDATE domain_backups SET check_status = 'unchecked', checked_at = NULL, check_requested_at = NULL, enabled = false, next_run_at = NULL, updated_at = COALESCE($2, {NOW}) WHERE domain_id = $1";
    pub const RECORD_CHECK: &str = "UPDATE domain_backups SET check_status = $2, checked_at = COALESCE($3, {NOW}), check_requested_at = NULL, enabled = (enabled AND $2 = 'ok'), updated_at = COALESCE($3, {NOW}) WHERE domain_id = $1";
    /// The next time the hour of the day is `start_hour` (UTC), strictly after `now`.
    pub const ENABLE: &str = "UPDATE domain_backups SET enabled = true, \
        next_run_at = (CAST(floor(COALESCE($2, {NOW}) / 86400.0) AS BIGINT) * 86400 + start_hour * 3600) \
          + CASE WHEN (CAST(floor(COALESCE($2, {NOW}) / 86400.0) AS BIGINT) * 86400 + start_hour * 3600) > COALESCE($2, {NOW}) THEN 0 ELSE 86400 END, \
        updated_at = COALESCE($2, {NOW}) WHERE domain_id = $1";
    pub const REQUEST_CHECK: &str = "UPDATE domain_backups SET check_requested_at = COALESCE($2, {NOW}), updated_at = COALESCE($2, {NOW}) WHERE domain_id = $1";
    pub const CHECKS_PENDING: &str = "SELECT domain_id FROM domain_backups WHERE check_requested_at IS NOT NULL ORDER BY check_requested_at, domain_id LIMIT $1";
    pub const DISABLE: &str = "UPDATE domain_backups SET enabled = false, next_run_at = NULL, updated_at = COALESCE($2, {NOW}) WHERE domain_id = $1";
    pub const RUNS: &str = "SELECT id, started_at, finished_at, state, word, accounts, messages, bytes FROM domain_backup_runs WHERE domain_id = $1 ORDER BY id DESC LIMIT $2";
}
