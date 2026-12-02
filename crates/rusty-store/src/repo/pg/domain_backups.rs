//! `DomainBackupRepo` on Postgres: single statements, atomic by themselves.

use async_trait::async_trait;
use rusty_core::{DomainId, Error, Result};
use sqlx::Row;

use super::PgRepo;
use crate::map_db_error;
use crate::repo::domain_backups::{sql, RunResult, BACKUP_LEASE_SECS, BACKUP_RETRY_SECS, BackupRunRow, BackupSettings, DomainBackup, DomainBackupRepo, BACKUP_RUNS_KEPT};
use crate::repo::{render_pg as r, render_text};

fn row(x: &sqlx::postgres::PgRow) -> std::result::Result<DomainBackup, sqlx::Error> {
    Ok(DomainBackup {
        domain: DomainId(x.try_get(0)?),
        enabled: x.try_get(1)?,
        endpoint: x.try_get(2)?,
        region: x.try_get(3)?,
        bucket: x.try_get(4)?,
        prefix: x.try_get(5)?,
        path_style: x.try_get(6)?,
        interval_hours: x.try_get(7)?,
        start_hour: x.try_get(8)?,
        keep: x.try_get(9)?,
        check_status: x.try_get(10)?,
        checked_at: x.try_get(11)?,
        check_requested_at: x.try_get(12)?,
        run_requested_at: x.try_get(13)?,
        next_run_at: x.try_get(14)?,
        running_since: x.try_get(15)?,
        last_state: x.try_get(16)?,
        last_word: x.try_get(17)?,
    })
}

#[async_trait]
impl DomainBackupRepo for PgRepo {
    async fn get(&self, domain: DomainId) -> Result<Option<DomainBackup>> {
        let x = sqlx::query(r(sql::GET)).bind(domain.0).fetch_optional(self.store.pool()).await.map_err(map_db_error)?;
        x.as_ref().map(row).transpose().map_err(map_db_error)
    }

    async fn put_settings(&self, domain: DomainId, s: &BackupSettings, now: Option<i64>) -> Result<DomainBackup> {
        let q = sqlx::AssertSqlSafe(render_text(&sql::put()));
        let done = sqlx::query(q)
            .bind(domain.0)
            .bind(&s.endpoint)
            .bind(&s.region)
            .bind(&s.bucket)
            .bind(&s.prefix)
            .bind(s.path_style)
            .bind(s.interval_hours)
            .bind(s.start_hour)
            .bind(s.keep)
            .bind(now)
            .fetch_one(self.store.pool())
            .await
            .map_err(map_db_error)?;
        row(&done).map_err(map_db_error)
    }

    async fn keys_changed(&self, domain: DomainId, now: Option<i64>) -> Result<bool> {
        let done = sqlx::query(r(sql::KEYS_CHANGED)).bind(domain.0).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn request_check(&self, domain: DomainId, now: Option<i64>) -> Result<bool> {
        let done = sqlx::query(r(sql::REQUEST_CHECK)).bind(domain.0).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn checks_pending(&self, limit: i64) -> Result<Vec<DomainId>> {
        let rows = sqlx::query(r(sql::CHECKS_PENDING)).bind(limit).fetch_all(self.store.pool()).await.map_err(map_db_error)?;
        rows.iter().map(|x| x.try_get::<i64, _>(0).map(DomainId)).collect::<std::result::Result<Vec<_>, sqlx::Error>>().map_err(map_db_error)
    }

    async fn record_check(&self, domain: DomainId, status: &str, now: Option<i64>) -> Result<bool> {
        let done = sqlx::query(r(sql::RECORD_CHECK)).bind(domain.0).bind(status).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn set_enabled(&self, domain: DomainId, enabled: bool, now: Option<i64>) -> Result<bool> {
        if enabled {
            let Some(b) = self.get(domain).await? else { return Ok(false) };
            if b.check_status != "ok" {
                return Err(Error::Invalid("the connection to the S3 has not been checked".into()));
            }
        }
        let q = if enabled { sql::ENABLE } else { sql::DISABLE };
        let done = sqlx::query(r(q)).bind(domain.0).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn request_run(&self, domain: DomainId, now: Option<i64>) -> Result<bool> {
        let done = sqlx::query(r(sql::REQUEST_RUN)).bind(domain.0).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn due(&self, now: i64, limit: i64) -> Result<Vec<DomainId>> {
        let rows = sqlx::query(r(sql::DUE)).bind(now).bind(limit).bind(BACKUP_LEASE_SECS).fetch_all(self.store.pool()).await.map_err(map_db_error)?;
        rows.iter().map(|x| x.try_get::<i64, _>(0).map(DomainId)).collect::<std::result::Result<Vec<_>, sqlx::Error>>().map_err(map_db_error)
    }

    async fn claim_run(&self, domain: DomainId, now: i64) -> Result<Option<i64>> {
        sqlx::query(r(sql::LOST_RUNS)).bind(domain.0).bind(now).bind(BACKUP_LEASE_SECS).execute(self.store.pool()).await.map_err(map_db_error)?;
        let x = sqlx::query(r(sql::CLAIM)).bind(domain.0).bind(now).bind(BACKUP_LEASE_SECS).fetch_optional(self.store.pool()).await.map_err(map_db_error)?;
        x.map(|x| x.try_get::<i64, _>(0)).transpose().map_err(map_db_error)
    }

    async fn renew_run(&self, domain: DomainId, now: i64) -> Result<()> {
        sqlx::query(r(sql::RENEW)).bind(domain.0).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(())
    }

    async fn finish_run(&self, domain: DomainId, run: i64, result: &RunResult, now: i64) -> Result<()> {
        let state = if result.ok { "ok" } else { "failed" };
        sqlx::query(r(sql::FINISH_RUN)).bind(domain.0).bind(run).bind(state).bind(&result.word).bind(result.accounts).bind(result.messages).bind(result.bytes).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        sqlx::query(r(sql::FINISH_SCHEDULE)).bind(domain.0).bind(state).bind(&result.word).bind(now).bind(BACKUP_RETRY_SECS).execute(self.store.pool()).await.map_err(map_db_error)?;
        sqlx::query(r(sql::TRIM_RUNS)).bind(domain.0).bind(BACKUP_RUNS_KEPT).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(())
    }

    async fn runs(&self, domain: DomainId) -> Result<Vec<BackupRunRow>> {
        let rows = sqlx::query(r(sql::RUNS)).bind(domain.0).bind(BACKUP_RUNS_KEPT).fetch_all(self.store.pool()).await.map_err(map_db_error)?;
        rows.iter()
            .map(|x| {
                Ok(BackupRunRow {
                    id: x.try_get(0)?,
                    started_at: x.try_get(1)?,
                    finished_at: x.try_get(2)?,
                    state: x.try_get(3)?,
                    word: x.try_get(4)?,
                    accounts: x.try_get(5)?,
                    messages: x.try_get(6)?,
                    bytes: x.try_get(7)?,
                })
            })
            .collect::<std::result::Result<Vec<_>, sqlx::Error>>()
            .map_err(map_db_error)
    }
}
