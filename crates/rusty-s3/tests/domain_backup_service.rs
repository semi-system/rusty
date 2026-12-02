//! The service of the domain backups, end to end against a real S3 server (RustFS) and the database: a backup that is on and due is run once and writes a verified backup, the history and the schedule say so,
//! "back up now" runs another, a bucket that does not exist is a failure with its word and a retry later, and nothing runs while the platform has the switch off.
//!
//! Needs `RUSTY_TEST_S3_ENDPOINT/KEY/SECRET` (skipped without them, a failure when `RUSTY_REQUIRE_S3=1`) and the Postgres of the other suites. The endpoint policy (https, a public host) is the
//! opener's and has its own tests; here the client comes from a local server through the `BackupClients` seam.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use rusty_core::{Flags, Result};
use rusty_s3::{BackupClients, Credentials, DirectConnector, DomainBackupService, S3Client, S3Config};
use rusty_store::fixtures::pg_db::{pg_admin_url, PgTestDb};
use rusty_store::{BackupSettings, DomainBackup, Store, StoreConfig};
use rusty_svc::{Context, TlsProvider};

struct Local {
    endpoint: String,
    creds: Credentials,
    bucket: String,
}

#[async_trait]
impl BackupClients for Local {
    async fn client(&self, b: &DomainBackup) -> Result<S3Client> {
        let cfg = S3Config { endpoint: self.endpoint.clone(), region: "us-east-1".into(), bucket: self.bucket.clone(), prefix: b.prefix.clone(), path_style: true, deadline: Duration::from_secs(20) };
        S3Client::new(cfg, self.creds.clone(), Arc::new(DirectConnector { timeout: Duration::from_secs(3) }), None)
    }
}

fn server() -> Option<(String, Credentials)> {
    let get = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    match (get("RUSTY_TEST_S3_ENDPOINT"), get("RUSTY_TEST_S3_KEY"), get("RUSTY_TEST_S3_SECRET")) {
        (Some(e), Some(access_key), Some(secret_key)) => Some((e, Credentials { access_key, secret_key })),
        _ => {
            assert!(std::env::var("RUSTY_REQUIRE_S3").as_deref() != Ok("1"), "RUSTY_REQUIRE_S3=1 but the S3 variables are not set");
            None
        }
    }
}

async fn context(store: &Store, tmp: &tempfile::TempDir) -> Context {
    let cfg = rusty_core::config::StartupConfig::dev(tmp.path());
    if !cfg.blob_dir.exists() {
        rusty_store::FsBlobStore::init(&cfg.blob_dir).await.unwrap();
    }
    let blobs: Arc<dyn rusty_store::BlobStore> = Arc::new(rusty_store::FsBlobStore::open(&cfg.blob_dir).await.unwrap());
    Context::new(store.repos(), blobs, Arc::new(cfg), TlsProvider::unavailable().unwrap()).await.unwrap()
}

#[tokio::test]
async fn a_due_backup_runs_once_says_so_and_runs_again_when_asked_and_a_missing_bucket_is_a_word() {
    let (Some((endpoint, creds)), Some(url)) = (server(), pg_admin_url()) else { return };
    let db = PgTestDb::create(&url).await;
    let store = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
    let repo = store.repos().domain_backups.clone();
    let dir = rusty_directory::Directory::with_repo(store.repos().directory.clone());
    let domain = dir.create_domain("one.test").await.unwrap();
    let alice = dir.create_account("alice", domain, Some("pw-alice-123"), None).await.unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&store, &tmp).await;
    let mb = ctx.hub.open_for(alice).await.unwrap();
    let inbox = mb.list_folders().await.unwrap()[0].id;
    mb.append(inbox, Bytes::from_static(b"From: a@x.test\r\nSubject: hello\r\n\r\nbody\r\n"), Flags::empty()).await.unwrap();

    let bucket = format!("rt-bksvc-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let local = Local { endpoint: endpoint.clone(), creds: creds.clone(), bucket: bucket.clone() };
    let c = local.client(&DomainBackup { prefix: "bk".into(), ..blank() }).await.unwrap();
    c.create_bucket().await.unwrap();

    repo.put_settings(domain, &BackupSettings { endpoint: "https://s3.example-cloud.com".into(), region: "us-east-1".into(), bucket: bucket.clone(), prefix: "bk".into(), path_style: true, interval_hours: 24, start_hour: 3, keep: 2 }, Some(0)).await.unwrap();
    // Off: nothing is due. On (a passed check, as the worker that holds the keys records it), its first time was the first 03:00 of 1970: due.
    let service = DomainBackupService::new(repo.clone(), Arc::new(Local { endpoint: endpoint.clone(), creds: creds.clone(), bucket: bucket.clone() }));
    assert_eq!(service.run_due(&ctx).await.unwrap(), 0, "off: never run");
    repo.record_check(domain, "ok", Some(0)).await.unwrap();
    repo.set_enabled(domain, true, Some(0)).await.unwrap();

    // The platform has the switch off: nothing runs (a context of its own: the switches are read once in a few seconds).
    store.repos().settings.set_protocol("domain_backup", false, None).await.unwrap();
    let ctx_off = context(&store, &tmp).await;
    assert_eq!(service.run_due(&ctx_off).await.unwrap(), 0, "the platform's switch is off");
    store.repos().settings.set_protocol("domain_backup", true, None).await.unwrap();
    let ctx_on = context(&store, &tmp).await;

    // Due and on: one run, a verified backup on the bucket, the history and the schedule say so.
    assert_eq!(service.run_due(&ctx_on).await.unwrap(), 1);
    let runs = repo.runs(domain).await.unwrap();
    assert_eq!((runs.len(), runs[0].state.as_str(), runs[0].accounts, runs[0].messages), (1, "ok", 1, 1), "{runs:?}");
    assert!(runs[0].finished_at.is_some() && runs[0].bytes > 0);
    let b = repo.get(domain).await.unwrap().unwrap();
    assert_eq!((b.last_state.as_str(), b.running_since), ("ok", None));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    // A day on, at the start hour (03:00 UTC): the same hour of the next day, whatever time of day the test runs.
    let expected = (now / 86_400) * 86_400 + 3 * 3600 + 86_400;
    assert!(b.next_run_at.is_some_and(|n| n == expected || n == expected - 86_400), "the next one is a day on, at the start hour: {:?} (now {now})", b.next_run_at);
    let keys: Vec<String> = c.list("", None).await.unwrap().entries.into_iter().map(|e| e.key).collect();
    assert!(keys.iter().any(|k| k.ends_with("/MANIFEST")) && keys.iter().any(|k| k.ends_with("/mail/alice.mbox")) && keys.iter().any(|k| k.ends_with("/accounts.json")), "{keys:?}");
    assert_eq!(service.run_due(&ctx_on).await.unwrap(), 0, "not due again until its time");

    // Back up now: another run (a second later on the clock of the bucket's stamp, so wait for it).
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(repo.request_run(domain, None).await.unwrap());
    assert_eq!(service.run_due(&ctx_on).await.unwrap(), 1);
    let runs = repo.runs(domain).await.unwrap();
    assert_eq!((runs.len(), runs[0].state.as_str(), runs[1].state.as_str()), (2, "ok", "ok"));
    assert_eq!(repo.get(domain).await.unwrap().unwrap().run_requested_at, None, "the request was taken");

    // A bucket that does not exist: the run fails with its word, the last good one stands, and the next try is hours on.
    let gone = DomainBackupService::new(repo.clone(), Arc::new(Local { endpoint, creds, bucket: "rt-no-such-bucket-zzz".into() }));
    tokio::time::sleep(Duration::from_millis(1100)).await;
    repo.request_run(domain, None).await.unwrap();
    assert_eq!(gone.run_due(&ctx_on).await.unwrap(), 1);
    let b = repo.get(domain).await.unwrap().unwrap();
    assert_eq!((b.last_state.as_str(), b.last_word.as_str(), b.running_since), ("failed", "no_bucket", None));
    assert!(b.next_run_at.unwrap() >= now + 5 * 3600 && b.next_run_at.unwrap() <= now + 7 * 3600 + 60, "retried in about six hours: {:?}", b.next_run_at);
    assert_eq!(repo.runs(domain).await.unwrap()[0].word, "no_bucket");
    assert_eq!(c.list("", None).await.unwrap().entries.iter().filter(|e| e.key.ends_with("/MANIFEST")).count(), 2, "the good backups stand");
}

fn blank() -> DomainBackup {
    DomainBackup {
        domain: rusty_core::DomainId(0),
        enabled: false,
        endpoint: String::new(),
        region: String::new(),
        bucket: String::new(),
        prefix: String::new(),
        path_style: true,
        interval_hours: 24,
        start_hour: 3,
        keep: 2,
        check_status: "ok".into(),
        checked_at: None,
        check_requested_at: None,
        run_requested_at: None,
        next_run_at: None,
        running_since: None,
        last_state: "never".into(),
        last_word: String::new(),
    }
}
