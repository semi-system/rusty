//! `HostsRepo` on Postgres: single statements, atomic by themselves.

use async_trait::async_trait;
use rusty_core::{DomainId, Result};
use sqlx::Row;

use super::PgRepo;
use crate::map_db_error;
use crate::repo::hosts::{sql, HostRow, HostsRepo};
use crate::repo::render_pg as r;

fn row(x: &sqlx::postgres::PgRow) -> std::result::Result<HostRow, sqlx::Error> {
    Ok(HostRow { host: x.try_get(0)?, domain: DomainId(x.try_get(1)?), kind: x.try_get(2)?, state: x.try_get(3)?, created_at: x.try_get(4)?, updated_at: x.try_get(5)?, cert_source: x.try_get(6)?, cert_not_after: x.try_get(7)?, acme_failures: x.try_get(8)?, acme_last_attempt: x.try_get(9)? })
}

#[async_trait]
impl HostsRepo for PgRepo {
    async fn set(&self, domain: DomainId, kind: &str, host: &str, now: Option<i64>) -> Result<HostRow> {
        let done = sqlx::query(r(sql::SET)).bind(host).bind(domain.0).bind(kind).bind(now).fetch_one(self.store.pool()).await.map_err(map_db_error)?;
        row(&done).map_err(map_db_error)
    }

    async fn remove(&self, domain: DomainId, kind: &str) -> Result<bool> {
        let done = sqlx::query(r(sql::REMOVE)).bind(domain.0).bind(kind).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn of_domain(&self, domain: DomainId) -> Result<Vec<HostRow>> {
        let rows = sqlx::query(r(sql::OF_DOMAIN)).bind(domain.0).fetch_all(self.store.pool()).await.map_err(map_db_error)?;
        rows.iter().map(row).collect::<std::result::Result<Vec<_>, _>>().map_err(map_db_error)
    }

    async fn by_host(&self, host: &str) -> Result<Option<HostRow>> {
        let x = sqlx::query(r(sql::BY_HOST)).bind(host).fetch_optional(self.store.pool()).await.map_err(map_db_error)?;
        x.as_ref().map(row).transpose().map_err(map_db_error)
    }

    async fn all(&self) -> Result<Vec<HostRow>> {
        let rows = sqlx::query(r(sql::ALL)).fetch_all(self.store.pool()).await.map_err(map_db_error)?;
        rows.iter().map(row).collect::<std::result::Result<Vec<_>, _>>().map_err(map_db_error)
    }

    async fn record_acme(&self, host: &str, failures: i32, last_attempt: Option<i64>) -> Result<bool> {
        let done = sqlx::query(r(sql::RECORD_ACME)).bind(host).bind(failures).bind(last_attempt).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn set_certificate(&self, host: &str, source: &str, not_after: Option<i64>, now: Option<i64>) -> Result<bool> {
        let done = sqlx::query(r(sql::SET_CERT)).bind(host).bind(source).bind(not_after).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn set_state(&self, host: &str, state: &str, now: Option<i64>) -> Result<bool> {
        let done = sqlx::query(r(sql::SET_STATE)).bind(host).bind(state).bind(now).execute(self.store.pool()).await.map_err(map_db_error)?;
        Ok(done.rows_affected() > 0)
    }
}
