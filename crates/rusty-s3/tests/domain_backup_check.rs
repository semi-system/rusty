//! The test of the connection of a domain's backup S3: a test asked for on the row is answered by the worker that holds the keys, the fixed category is recorded and the request cleared, a failed test
//! turns a backup that was on off, and nothing asked for means nothing done. The probe itself is tested against a real S3 server in `rustfs.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use rusty_s3::{BackupProber, DomainBackupCheckWorker};
use rusty_store::fixtures::pg_db::{pg_admin_url, PgTestDb};
use rusty_store::{BackupSettings, DomainBackup, Store, StoreConfig};

struct Fixed(&'static str, AtomicU64);

#[async_trait]
impl BackupProber for Fixed {
    async fn probe(&self, _b: &DomainBackup, _nonce: u64) -> &'static str {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0
    }
}

fn settings() -> BackupSettings {
    BackupSettings { endpoint: "https://s3.example-cloud.com".into(), region: "eu-west-3".into(), bucket: "one-backup".into(), prefix: "rusty".into(), path_style: true, interval_hours: 168, start_hour: 3, keep: 2 }
}

#[tokio::test]
async fn a_test_asked_for_is_answered_with_a_category_and_a_failed_one_turns_the_backup_off() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create(&url).await;
    let store = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
    let repo = store.repos().domain_backups.clone();
    let dom = store.repos().directory.create_domain("one.test").await.unwrap();
    let other = store.repos().directory.create_domain("two.test").await.unwrap();
    repo.put_settings(dom, &settings(), None).await.unwrap();
    repo.put_settings(other, &settings(), None).await.unwrap();

    let fixed = Arc::new(Fixed("ok", AtomicU64::new(0)));
    let worker = DomainBackupCheckWorker::new(repo.clone(), fixed.clone());
    assert_eq!(worker.run_once(1).await.unwrap(), 0, "nothing asked for, nothing done");
    assert_eq!(fixed.1.load(Ordering::SeqCst), 0);

    repo.request_check(dom, None).await.unwrap();
    assert_eq!(worker.run_once(2).await.unwrap(), 1);
    let b = repo.get(dom).await.unwrap().unwrap();
    assert_eq!((b.check_status.as_str(), b.check_requested_at.is_some(), b.checked_at.is_some()), ("ok", false, true));
    assert_eq!(repo.get(other).await.unwrap().unwrap().check_status, "unchecked", "only the domain that asked");
    assert_eq!(worker.run_once(3).await.unwrap(), 0, "the request was cleared");

    // On, then a test that fails: it is off again, with the category.
    repo.set_enabled(dom, true, None).await.unwrap();
    let refused = DomainBackupCheckWorker::new(repo.clone(), Arc::new(Fixed("auth", AtomicU64::new(0))));
    repo.request_check(dom, None).await.unwrap();
    assert_eq!(refused.run_once(4).await.unwrap(), 1);
    let b = repo.get(dom).await.unwrap().unwrap();
    assert_eq!((b.enabled, b.check_status.as_str()), (false, "auth"));
}
