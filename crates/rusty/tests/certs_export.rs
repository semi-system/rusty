//! What `rustyctl certs export` does with the database: the sealed certificate of a host name comes out as the file the edge loads.

use std::os::unix::fs::PermissionsExt;

use rusty::ctl::export_certs;
use rusty_core::config::StartupConfig;
use rusty_store::fixtures::pg_db::{pg_admin_url, PgTestDb};
use rusty_store::{Store, StoreConfig};

#[tokio::test]
async fn a_sealed_certificate_comes_out_as_a_pem_file_and_the_key_is_required() {
    let db = PgTestDb::create(&pg_admin_url().expect("RUSTY_TEST_PG_URL is not set")).await;
    let store = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
    let (unsealing, sealing) = rusty_seal::generate();
    let sealed = rusty_svc::seal_host_cert_for(&sealing, rusty_svc::HOST_CERT_ACME_PURPOSE, "mail.a.test", "CHAIN\n", "KEY\n").unwrap();
    rusty_store::SealedWriter::with_repo(store.repos().sealed.clone())
        .put(rusty_svc::HOST_CERT_KIND, rusty_svc::host_id("mail.a.test"), rusty_svc::HOST_CERT_ACME_PURPOSE, &sealing.id().to_hex(), &sealed)
        .await
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let key = tmp.path().join("unseal.key");
    std::fs::write(&key, unsealing.to_text().as_bytes()).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let out = tmp.path().join("hosts");

    let base = "blob_dir = \"/a/blobs\"\nstore = { url = \"postgres://rusty_gc@db.internal:5432/rusty\", password_file = \"/run/secrets/pg\" }\n";
    let none = StartupConfig::from_toml_str(base).unwrap();
    assert!(export_certs(&none, &store, &out).await.is_err(), "without the key nothing is written");
    let cfg = StartupConfig::from_toml_str(&format!("{base}[unsealing]\nkey_files = [\"{}\"]\n", key.display())).unwrap();
    assert_eq!(export_certs(&cfg, &store, &out).await.unwrap(), 1);
    assert_eq!(std::fs::read_to_string(out.join("mail.a.test.pem")).unwrap(), "CHAIN\nKEY\n");
}

#[tokio::test]
async fn the_mail_hosts_are_listed_with_the_role_the_export_job_uses() {
    let db = PgTestDb::create_with_roles(&pg_admin_url().expect("RUSTY_TEST_PG_URL is not set")).await;
    let operator = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let domain = operator.repos().directory.create_domain("a.test").await.unwrap();
    operator.repos().hosts.set(domain, "mail", "mail.a.test", None).await.unwrap();
    operator.repos().hosts.set(domain, "admin", "admin.a.test", None).await.unwrap();
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_gc"))).await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    rusty::ctl::export_host_lists(&store, tmp.path()).await.unwrap();
    assert_eq!(std::fs::read_to_string(tmp.path().join("mail-hosts.lst")).unwrap(), "mail.a.test\n");
}
