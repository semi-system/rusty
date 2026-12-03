//! The backup of a domain (migration 0062, docs/design-domain-backup.md): off until turned on, on only after a check passed, a change of the S3 starts the check again and turns it off (a change of the schedule does not),
//! the table refuses what is not valid, the first run is at the next start hour, and the settings go with the domain.
mod common;

use common::pg::{pg_admin_url, PgTestDb};
use rusty_core::Error;
use rusty_store::{BackupSettings, Store, StoreConfig};

fn settings() -> BackupSettings {
    BackupSettings { endpoint: "https://s3.one.test".into(), region: "us-east-1".into(), bucket: "one-backup".into(), prefix: "rusty".into(), path_style: true, interval_hours: 168, start_hour: 3, keep: 2 }
}

#[tokio::test]
async fn a_backup_is_off_until_a_check_passed_and_a_change_of_the_s3_turns_it_off() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let dom = store.repos().directory.create_domain("one.test").await.unwrap();
    let repo = store.repos().domain_backups.clone();

    assert!(repo.get(dom).await.unwrap().is_none(), "a domain has no backup until it is set");
    let b = repo.put_settings(dom, &settings(), Some(1_000)).await.unwrap();
    assert!(!b.enabled, "off by default");
    assert_eq!((b.check_status.as_str(), b.last_state.as_str(), b.next_run_at), ("unchecked", "never", None));

    // A test is asked for by a mark on the row; the one that holds the keys sees it, and its answer clears it.
    assert!(repo.checks_pending(10).await.unwrap().is_empty());
    assert!(repo.request_check(dom, Some(1_000)).await.unwrap());
    assert_eq!(repo.checks_pending(10).await.unwrap(), vec![dom]);
    assert_eq!(repo.get(dom).await.unwrap().unwrap().check_requested_at, Some(1_000));
    assert!(repo.record_check(dom, "auth", Some(1_000)).await.unwrap());
    assert!(repo.checks_pending(10).await.unwrap().is_empty(), "answered");

    // It cannot be turned on before the connection was checked.
    assert!(matches!(repo.set_enabled(dom, true, Some(1_000)).await, Err(Error::Invalid(_))));
    assert!(repo.record_check(dom, "ok", Some(1_001)).await.unwrap());
    // 1_000 is 00:16:40 UTC on day 0; the start hour is 03:00, so the first run is the same day at 03:00.
    assert!(repo.set_enabled(dom, true, Some(1_000)).await.unwrap());
    let on = repo.get(dom).await.unwrap().unwrap();
    assert!(on.enabled);
    assert_eq!(on.next_run_at, Some(3 * 3600));
    // After the start hour of the day, the first run is the next day.
    repo.set_enabled(dom, false, Some(5)).await.unwrap();
    assert_eq!(repo.get(dom).await.unwrap().unwrap().next_run_at, None);
    repo.set_enabled(dom, true, Some(4 * 3600)).await.unwrap();
    assert_eq!(repo.get(dom).await.unwrap().unwrap().next_run_at, Some(86_400 + 3 * 3600));

    // The schedule alone keeps the check and the switch.
    let mut s = settings();
    s.interval_hours = 24;
    s.start_hour = 5;
    s.keep = 7;
    let b = repo.put_settings(dom, &s, Some(2_000)).await.unwrap();
    assert!(b.enabled && b.check_status == "ok" && b.interval_hours == 24 && b.start_hour == 5 && b.keep == 7);

    // The S3 (here the bucket) changed: the check starts again and the backup is off.
    s.bucket = "other-backup".into();
    let b = repo.put_settings(dom, &s, Some(3_000)).await.unwrap();
    assert!(!b.enabled && b.check_status == "unchecked" && b.checked_at.is_none() && b.next_run_at.is_none());

    // So do new keys; and a failed check turns it off.
    repo.record_check(dom, "ok", Some(3_001)).await.unwrap();
    repo.set_enabled(dom, true, Some(3_002)).await.unwrap();
    assert!(repo.keys_changed(dom, Some(3_003)).await.unwrap());
    let b = repo.get(dom).await.unwrap().unwrap();
    assert!(!b.enabled && b.check_status == "unchecked");
    repo.record_check(dom, "ok", Some(3_004)).await.unwrap();
    repo.set_enabled(dom, true, Some(3_005)).await.unwrap();
    repo.record_check(dom, "auth", Some(3_006)).await.unwrap();
    let b = repo.get(dom).await.unwrap().unwrap();
    assert!(!b.enabled && b.check_status == "auth");

    // Nothing is set for another domain.
    let two = store.repos().directory.create_domain("two.test").await.unwrap();
    assert!(!repo.keys_changed(two, None).await.unwrap());
    assert!(!repo.record_check(two, "ok", None).await.unwrap());
    assert!(!repo.set_enabled(two, false, None).await.unwrap());
    assert!(repo.runs(dom).await.unwrap().is_empty());
}

#[tokio::test]
async fn the_table_refuses_what_is_not_valid_and_the_settings_go_with_the_domain() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let dir = store.repos().directory.clone();
    let dom = dir.create_domain("one.test").await.unwrap();
    let repo = store.repos().domain_backups.clone();

    for bad in [
        BackupSettings { interval_hours: 12, ..settings() },
        BackupSettings { interval_hours: 0, ..settings() },
        BackupSettings { start_hour: 24, ..settings() },
        BackupSettings { start_hour: -1, ..settings() },
        BackupSettings { keep: 0, ..settings() },
        BackupSettings { keep: 31, ..settings() },
        BackupSettings { endpoint: "http://s3.one.test".into(), ..settings() },
        BackupSettings { region: "US East".into(), ..settings() },
        BackupSettings { bucket: "ab".into(), ..settings() },
        BackupSettings { prefix: "x".repeat(257), ..settings() },
    ] {
        assert!(repo.put_settings(dom, &bad, None).await.is_err(), "{bad:?}");
    }
    assert!(repo.get(dom).await.unwrap().is_none(), "a refused change changed nothing");

    repo.put_settings(dom, &settings(), None).await.unwrap();
    assert!(dir.delete_domain(dom).await.is_ok());
    assert!(repo.get(dom).await.unwrap().is_none(), "the backup goes with the domain");
}

#[tokio::test]
async fn the_admin_may_write_the_settings_and_a_service_may_not() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let operator = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let d = operator.repos().directory.create_domain("grant.test").await.unwrap();
    let admin = Store::open(StoreConfig::postgres(db.role_url("rusty_admin"))).await.unwrap();
    admin.repos().domain_backups.put_settings(d, &settings(), None).await.unwrap();
    assert!(admin.repos().domain_backups.get(d).await.unwrap().is_some());
    for role in ["rusty_webmail", "rusty_smtp_in", "rusty_dns"] {
        let s = Store::open(StoreConfig::postgres(db.role_url(role))).await.unwrap();
        assert!(s.repos().domain_backups.put_settings(d, &settings(), None).await.is_err(), "{role} cannot write the settings");
    }
}

#[tokio::test]
async fn a_run_is_due_at_its_time_holds_a_lease_and_ends_with_the_next_time_set() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let dom = store.repos().directory.create_domain("one.test").await.unwrap();
    let repo = store.repos().domain_backups.clone();
    repo.put_settings(dom, &settings(), Some(0)).await.unwrap();
    assert!(repo.due(10_000_000, 10).await.unwrap().is_empty(), "off: never due");
    repo.record_check(dom, "ok", Some(0)).await.unwrap();
    repo.set_enabled(dom, true, Some(0)).await.unwrap(); // first run: day 0 at 03:00 = 10_800
    assert!(repo.due(10_799, 10).await.unwrap().is_empty());
    assert_eq!(repo.claim_run(dom, 10_799).await.unwrap(), None, "not yet");
    assert_eq!(repo.due(10_800, 10).await.unwrap(), vec![dom]);

    let run = repo.claim_run(dom, 10_800).await.unwrap().expect("claimed");
    assert!(repo.due(10_900, 10).await.unwrap().is_empty(), "a lease is held");
    assert_eq!(repo.claim_run(dom, 10_900).await.unwrap(), None, "and nobody else gets it");
    repo.renew_run(dom, 11_500).await.unwrap();
    assert_eq!(repo.claim_run(dom, 11_500 + 899).await.unwrap(), None, "renewed: still held");

    let good = rusty_store::RunResult { ok: true, word: String::new(), accounts: 2, messages: 30, bytes: 4096 };
    repo.finish_run(dom, run, &good, 12_000).await.unwrap();
    let b = repo.get(dom).await.unwrap().unwrap();
    // The next run: the start hour (03:00) of the day of the end, plus the interval (a week).
    assert_eq!((b.last_state.as_str(), b.running_since, b.next_run_at), ("ok", None, Some(3 * 3600 + 168 * 3600)));
    let runs = repo.runs(dom).await.unwrap();
    assert_eq!((runs[0].state.as_str(), runs[0].accounts, runs[0].messages, runs[0].bytes, runs[0].finished_at), ("ok", 2, 30, 4096, Some(12_000)));

    // Asked for now: due at once; a lease that was not renewed is lost, its run is marked failed and a new one starts.
    assert!(repo.request_run(dom, Some(13_000)).await.unwrap());
    assert_eq!(repo.due(13_000, 10).await.unwrap(), vec![dom]);
    let lost = repo.claim_run(dom, 13_000).await.unwrap().unwrap();
    assert_eq!(repo.get(dom).await.unwrap().unwrap().run_requested_at, None, "the request is taken");
    repo.request_run(dom, Some(13_001)).await.unwrap();
    let again = repo.claim_run(dom, 13_000 + 901).await.unwrap().expect("the lease was lost");
    assert_ne!(lost, again);
    let runs = repo.runs(dom).await.unwrap();
    assert_eq!((runs[1].id, runs[1].state.as_str(), runs[1].word.as_str()), (lost, "failed", "interrupted"));

    // A failed run is tried again after six hours, and the history keeps the newest twenty.
    let bad = rusty_store::RunResult { ok: false, word: "refused".into(), accounts: 0, messages: 0, bytes: 0 };
    repo.finish_run(dom, again, &bad, 20_000).await.unwrap();
    let b = repo.get(dom).await.unwrap().unwrap();
    assert_eq!((b.last_state.as_str(), b.last_word.as_str(), b.next_run_at), ("failed", "refused", Some(20_000 + 6 * 3600)));
    for i in 0..25 {
        let r = repo.claim_run(dom, 1_000_000 + i * 100_000).await.unwrap();
        if let Some(r) = r {
            repo.finish_run(dom, r, &good, 1_000_001 + i * 100_000).await.unwrap();
        }
    }
    assert!(repo.runs(dom).await.unwrap().len() <= 20);
}
