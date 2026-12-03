//! The certificate service as a process starts it: with its own database role, the account kept in a file (0600) and used again at the next start, the challenges answered on its listener, and a waiting
//! host ready with a certificate. Needs the Pebble of `crates/rusty-acme/tests/pebble.rs` and `RUSTY_TEST_PG_URL`; skipped without Pebble unless `RUSTY_REQUIRE_ACME=1`.

use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rusty_acme::service::Resolver;
use rusty_core::config::{Role, StartupConfig};
use rusty_core::Result;
use rusty_store::fixtures::pg_db::{pg_admin_url, PgTestDb};
use rusty_store::{Store, StoreConfig};
use tokio_util::sync::CancellationToken;

struct Here;

#[async_trait]
impl Resolver for Here {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>> {
        Ok(self.ours())
    }
    fn ours(&self) -> Vec<IpAddr> {
        vec![[127, 0, 0, 1].into()]
    }
}

#[tokio::test]
async fn the_service_starts_keeps_its_account_and_gets_a_certificate_for_a_waiting_host() {
    let get = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let (Some(directory), Some(root), Some(host), Some(url)) = (get("RUSTY_TEST_ACME_DIRECTORY"), get("RUSTY_TEST_ACME_ROOT"), get("RUSTY_TEST_ACME_HOST"), pg_admin_url()) else {
        assert!(get("RUSTY_REQUIRE_ACME").as_deref() != Some("1"), "RUSTY_REQUIRE_ACME=1 but the variables are not set");
        return;
    };
    let db = PgTestDb::create_with_roles(&url).await;
    let operator = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let domain = operator.repos().directory.create_domain("acme.example").await.unwrap();
    operator.repos().hosts.set(domain, "mail", &host, None).await.unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let account_file = tmp.path().join("account.json");
    let (_, sealing) = rusty_seal::generate();
    let text = format!(
        "[store]\nurl = \"postgres://rusty_app@127.0.0.1:1/rusty\"\n[sealing]\npublic_key = \"{}\"\n[acme]\ndirectory_url = \"{directory}\"\ncontact = \"ops@acme.test\"\npublic_ips = [\"127.0.0.1\"]\nlisten = \"0.0.0.0:5002\"\nroot_ca = \"{root}\"\naccount_file = \"{}\"\n",
        sealing.to_text(),
        account_file.display()
    );
    let cfg = StartupConfig::from_toml_str_for(Role::Acme, &text).unwrap();
    // The database is the test's, as the service's own role.
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_acme"))).await.unwrap();

    let mut kept = String::new();
    for round in 0..2 {
        let stop = CancellationToken::new();
        let running = rusty_acmed::start_with(&cfg, &store, stop.clone(), Arc::new(Here)).await.expect("the service starts");
        assert!(rusty_acmed::healthy(running.addr, Duration::from_secs(5)).await);
        let mut row = None;
        for _ in 0..200 {
            row = operator.repos().hosts.by_host(&host).await.unwrap();
            if row.as_ref().is_some_and(|r| r.state == "ready") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let row = row.unwrap();
        assert!(operator.repos().heartbeat.list().await.unwrap().iter().any(|b| b.service == "acme"), "it says it is alive");
        assert_eq!((row.state.as_str(), row.cert_source.as_str()), ("ready", "acme"), "round {round}");
        let mode = std::fs::metadata(&account_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the account key is for the service alone");
        let now = std::fs::read_to_string(&account_file).unwrap();
        if round == 0 {
            kept = now;
        } else {
            assert_eq!(now, kept, "the second start uses the account of the first");
        }
        stop.cancel();
        running.task.await.unwrap().unwrap();
    }
}
