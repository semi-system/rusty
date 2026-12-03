//! The certificate service from the host table to a stored certificate, with a real database and Pebble: a host that waits is ordered once its name points here, the authority fetches the answer from the
//! HTTP listener of the service, the certificate is sealed into the database, and the host is ready with its end recorded; the next pass does nothing.
//!
//! Needs the Pebble of `tests/pebble.rs` (`scripts/pebble-test.sh` starts it) and `RUSTY_TEST_PG_URL`. Skipped without Pebble unless `RUSTY_REQUIRE_ACME=1`.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rusty_acme::hosts_db::DbHosts;
use rusty_acme::responder::Responder;
use rusty_acme::runner::{challenge_routes, AcmeAuthority};
use rusty_acme::service::{AcmeService, Pass, Resolver};
use rusty_acme::Account;
use rusty_core::Result;
use rusty_http::{HttpConfig, HttpHandler};
use rusty_store::fixtures::pg_db::{pg_admin_url, PgTestDb};
use rusty_store::{Store, StoreConfig};
use rusty_svc::{BoundListener, DirectTcp, ListenerSpec, TracingEvents};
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
async fn a_waiting_host_gets_a_certificate_that_is_stored_sealed_and_the_host_is_ready() {
    let get = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let (Some(directory), Some(root), Some(host), Some(url)) = (get("RUSTY_TEST_ACME_DIRECTORY"), get("RUSTY_TEST_ACME_ROOT"), get("RUSTY_TEST_ACME_HOST"), pg_admin_url()) else {
        assert!(get("RUSTY_REQUIRE_ACME").as_deref() != Some("1"), "RUSTY_REQUIRE_ACME=1 but the variables are not set");
        return;
    };
    let db = PgTestDb::create(&url).await;
    let store = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
    let domain = store.repos().directory.create_domain("acme.example").await.unwrap();
    store.repos().hosts.set(domain, "mail", &host, None).await.unwrap();

    let responder = Arc::new(Responder::new());
    let shutdown = CancellationToken::new();
    let listener = BoundListener::bind(ListenerSpec { name: "acme", addr: "0.0.0.0:5002".parse().unwrap(), max_connections: 64, max_per_ip: 64 }).await.expect("port 5002 is free");
    let handler = Arc::new(HttpHandler::new(challenge_routes(responder.clone()), HttpConfig::default()));
    let serving = tokio::spawn(listener.serve(Arc::new(DirectTcp), handler, Arc::new(TracingEvents), shutdown.clone(), Duration::from_secs(2)));

    let account = Account::open(&directory, Some("ops@acme.test"), None, Some(&PathBuf::from(root))).await.unwrap();
    let authority = AcmeAuthority { account, responder: responder.clone(), patience: Duration::from_secs(60) };
    let (unsealing, sealing) = rusty_seal::generate();
    let hosts = DbHosts { hosts: store.repos().hosts.clone(), sealed: rusty_store::SealedWriter::with_repo(store.repos().sealed.clone()), sealing };
    let service = AcmeService { resolver: &Here, authority: &authority, hosts: &hosts };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;

    assert_eq!(service.pass(now).await.unwrap(), Pass { looked_at: 1, ordered: 1, issued: 1 });
    let row = store.repos().hosts.by_host(&host).await.unwrap().unwrap();
    assert_eq!((row.state.as_str(), row.cert_source.as_str(), row.acme_failures), ("ready", "acme", 0));
    assert!(row.cert_not_after.unwrap() > now + 86_400);
    // What was stored opens with the unsealing key, is the certificate of this name, and is what the services will read.
    let sealed = store.repos().sealed.get(rusty_svc::HOST_CERT_KIND, rusty_svc::host_id(&host), rusty_svc::HOST_CERT_ACME_PURPOSE).await.unwrap().expect("sealed");
    let unsealer = rusty_seal::Unsealer::new(vec![unsealing]).unwrap();
    let cert = rusty_svc::open_host_cert_by_id_for(&unsealer, rusty_svc::HOST_CERT_ACME_PURPOSE, rusty_svc::host_id(&host), &sealed.sealed).expect("opens for its host");
    rusty_svc::check_host_cert(&host, &cert.cert_pem, &cert.key_pem, now + 300).expect("a certificate for the name that matches its key");
    assert!(responder.is_empty(), "no answer stays published");
    // A certificate that is far from its end is left alone.
    assert_eq!(service.pass(now + 60).await.unwrap(), Pass { looked_at: 0, ordered: 0, issued: 0 });

    shutdown.cancel();
    let _ = serving.await;
}
