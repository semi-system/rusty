//! The triggers of migration 0068: a store or relay check that fails is written to `system_events`, once, and a check that passes is not.

mod common;

use common::pg::{pg_admin_url, PgTestDb};
use rusty_store::{PgStore, Store, StoreConfig};
use sqlx::Executor;

#[tokio::test]
async fn a_check_that_fails_is_noted_and_one_that_passes_is_not() {
    let Some(admin) = pg_admin_url() else { return };
    let db = PgTestDb::create(&admin).await;
    let store = PgStore::connect(db.url()).await.unwrap();
    let pool = store.pool();
    let run = |sql: &'static str| async move { pool.execute(sqlx::raw_sql(sql)).await.unwrap() };
    run("INSERT INTO domains (name, created_at) VALUES ('one.test', 1)").await;
    run("INSERT INTO domain_relays (domain_id, host, port, tls, created_at, updated_at) SELECT id, 'relay.example', 587, 'starttls', 1, 1 FROM domains").await;
    run("UPDATE domain_relays SET check_status = 'ok', checked_at = 2").await;
    run("UPDATE domain_relays SET check_status = 'auth_failed', checked_at = 3").await;
    // The same answer again is the same thing, not a new one.
    run("UPDATE domain_relays SET check_status = 'auth_failed', checked_at = 4").await;
    let repos = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
    let events = repos.repos().queue.system_events(None, 0, 10).await.unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!((events[0].domain.as_deref(), events[0].source.as_str(), events[0].detail.as_str()), (Some("one.test"), "relay-check", "auth_failed"));
    store.close().await;
    db.cleanup().await;
}
