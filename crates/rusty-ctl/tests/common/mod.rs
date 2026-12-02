//! Backend harness for the rustyctl suites: every test body runs against a fresh Postgres
//! database (`RUSTY_TEST_PG_URL`). Raw access only through
//! `rusty_store::fixtures` (dev-dependency); no test holds a pool or a driver.
#![allow(dead_code)]

use std::future::Future;

use rusty_ctl::{check_domain, execute, Command, CtlEnv, CtlError, MailEnv, OutboundFacts, Outcome, PasswordReader, PasswordSource, Secret};
use rusty_core::dns_check::DnsSource;
use rusty_directory::Directory;
use rusty_store::fixtures::Fixtures;
use rusty_store::{DnsStore, Store, StoreConfig};

use rusty_store::fixtures::pg_db as pg;

pub struct Backend {
    pub name: &'static str,
    pub dir: Directory,
    pub store: Store,
    pub dns: DnsStore,
    pub sealed: rusty_store::SealedWriter,
    pub relays: rusty_store::RelayStore,
    pub blob_stores: rusty_store::BlobStoreAdmin,
    pub pools: rusty_store::BlobPoolAdmin,
    pub jobs: rusty_store::JobQueue,
    pub admins: rusty_store::AdminStore,
    pub hosts: Option<std::sync::Arc<dyn rusty_store::HostsRepo>>,
    pub fx: Fixtures,
    pub tmp: tempfile::TempDir,
    /// The mailbox repository and a blob directory of its own, for the `mailbox` commands.
    pub mail: Option<MailEnv>,
    _db: Option<pg::PgTestDb>,
}

impl Drop for Backend {
    fn drop(&mut self) {}
}

/// Passwords for the sources a test uses; panics (a test bug) if asked for more than given.
pub struct FakePasswords {
    pub queue: Vec<String>,
}

impl FakePasswords {
    pub fn new(pw: &[&str]) -> FakePasswords {
        FakePasswords { queue: pw.iter().rev().map(|s| s.to_string()).collect() }
    }
}

impl PasswordReader for FakePasswords {
    fn read(&mut self, _source: PasswordSource) -> Result<Secret, CtlError> {
        let p = self.queue.pop().expect("the command asked for a password the test did not provide");
        Ok(Secret::new(p))
    }
}

impl Backend {
    /// Run one command with the given passwords (in the order they are read).
    pub async fn run(&self, cmd: Command, passwords: &[&str]) -> Result<Outcome, CtlError> {
        self.run_with_host(cmd, passwords, Some("mail.example.net")).await
    }

    pub async fn run_with_host(
        &self,
        cmd: Command,
        passwords: &[&str],
        hostname: Option<&str>,
    ) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(passwords);
        let mut env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname, config_note: "test", dkim_dir: None, dns: &self.dns, outbound: OutboundFacts::default(), live_dns: None, sealing: None, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: None, gc: None, stores: None, mail: self.mail.clone() };
        execute(&cmd, &mut env).await
    }

    pub async fn run_with_dkim(&self, cmd: Command, dkim_dir: &std::path::Path) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(&[]);
        let mut env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname: Some("mail.example.net"), config_note: "test", dkim_dir: Some(dkim_dir), dns: &self.dns, outbound: OutboundFacts::default(), live_dns: None, sealing: None, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: None, gc: None, stores: None, mail: self.mail.clone() };
        execute(&cmd, &mut env).await
    }

    /// `domain dns` with the outbound facts of a configuration.
    pub async fn run_dns(&self, cmd: Command, outbound: OutboundFacts<'_>) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(&[]);
        let mut env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname: Some("mail.example.net"), config_note: "test", dkim_dir: None, dns: &self.dns, outbound, live_dns: None, sealing: None, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: None, gc: None, stores: None, mail: self.mail.clone() };
        execute(&cmd, &mut env).await
    }

    /// `domain check` against `src` (a zone in memory) with the outbound facts of a configuration.
    pub async fn check_with<S: DnsSource>(&self, src: &S, outbound: OutboundFacts<'_>, domain: &str) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(&[]);
        let env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname: Some("mail.example.net"), config_note: "test", dkim_dir: None, dns: &self.dns, outbound, live_dns: None, sealing: None, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: None, gc: None, stores: None, mail: self.mail.clone() };
        check_domain(&env, src, domain).await
    }

    /// A command with the sealing key of a configuration (`[sealing] public_key`) and no key directory: sealed mode needs no files.
    pub async fn run_sealed(&self, cmd: Command, sealing: Option<&rusty_seal::SealingKey>) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(&[]);
        let mut env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname: Some("mail.example.net"), config_note: "test", dkim_dir: None, dns: &self.dns, outbound: OutboundFacts::default(), live_dns: None, sealing, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: None, gc: None, stores: None, mail: self.mail.clone() };
        execute(&cmd, &mut env).await
    }

    /// A relay command with the passwords it reads and the sealing key of the configuration.
    pub async fn run_relay(&self, cmd: Command, passwords: &[&str], sealing: Option<&rusty_seal::SealingKey>) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(passwords);
        let mut env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname: Some("mail.example.net"), config_note: "test", dkim_dir: None, dns: &self.dns, outbound: OutboundFacts::default(), live_dns: None, sealing, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: None, gc: None, stores: None, mail: self.mail.clone() };
        execute(&cmd, &mut env).await
    }

    /// `blobs verify` over the blob store at `root` (created and marked by the caller).
    pub async fn run_blobs_verify(&self, blobs: &rusty_store::FsBlobStore) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(&[]);
        let gc = rusty_store::Gc::new(self.store.repos().gc.clone());
        let mut env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname: Some("mail.example.net"), config_note: "test", dkim_dir: None, dns: &self.dns, outbound: OutboundFacts::default(), live_dns: None, sealing: None, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: Some(blobs), gc: Some(&gc), stores: None, mail: None };
        execute(&Command::BlobsVerify, &mut env).await
    }

    /// `blobs verify` over the platform store and every store the router serves.
    pub async fn run_blobs_verify_all(&self, blobs: &rusty_store::FsBlobStore, router: &dyn rusty_store::BlobRouter) -> Result<Outcome, CtlError> {
        let mut pw = FakePasswords::new(&[]);
        let gc = rusty_store::Gc::new(self.store.repos().gc.clone());
        let mut env = CtlEnv { directory: &self.dir, hosts: self.hosts.as_deref(), passwords: &mut pw, hostname: Some("mail.example.net"), config_note: "test", dkim_dir: None, dns: &self.dns, outbound: OutboundFacts::default(), live_dns: None, sealing: None, sealed: Some(&self.sealed), relays: Some(&self.relays), blob_stores: Some(&self.blob_stores), pools: Some(&self.pools), jobs: Some(&self.jobs), admins: Some(&self.admins), blobs: Some(blobs), gc: Some(&gc), stores: Some(router), mail: None };
        execute(&Command::BlobsVerify, &mut env).await
    }

    pub async fn count(&self, table: &str) -> i64 {

        self.fx.scalar(&format!("SELECT count(*) FROM {table}"), &[]).await
    }
}

pub async fn pg_backend() -> Option<Backend> {
    let url = pg::pg_admin_url()?;
    let db = pg::PgTestDb::create(&url).await;
    let store = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let blobs_root = tmp.path().join("blobs");
    rusty_store::FsBlobStore::init(&blobs_root).await.unwrap();
    let blobs: std::sync::Arc<dyn rusty_store::BlobStore> = std::sync::Arc::new(rusty_store::FsBlobStore::open(&blobs_root).await.unwrap());
    let mail = MailEnv { repo: store.repos().mailbox.clone(), stores: rusty_store::IntoRouter::into_router(blobs), max_message_bytes: 10 * 1024 * 1024 };
    Some(Backend {
        name: "postgres",
        dir: Directory::with_repo(store.repos().directory.clone()),
        fx: Fixtures::admin_of(&db, &store).await,
        dns: DnsStore::with_repo(store.repos().dns.clone()),
        sealed: rusty_store::SealedWriter::with_repo(store.repos().sealed.clone()),
        relays: rusty_store::RelayStore::with_repo(store.repos().relay.clone()),
        blob_stores: rusty_store::BlobStoreAdmin::with_repo(store.repos().blob_stores.clone()),
        pools: rusty_store::BlobPoolAdmin::with_repos(store.repos().blob_stores.clone(), store.repos().blob_pool.clone()),
        jobs: rusty_store::JobQueue::with_repo(store.repos().jobs.clone()),
        admins: rusty_store::AdminStore::with_repo(store.repos().admin.clone()),
        hosts: Some(store.repos().hosts.clone()),
        store,
        tmp,
        mail: Some(mail),
        _db: Some(db),
    })
}

pub async fn backends() -> Vec<Backend> {
    vec![pg_backend().await.expect("a Postgres test server (RUSTY_TEST_PG_URL)")]
}

pub async fn for_each_backend<F, Fut>(f: F)
where
    F: Fn(Backend) -> Fut,
    Fut: Future<Output = ()>,
{
    for b in backends().await {
        eprintln!("-- backend {}", b.name);
        f(b).await;
    }
}
