//! The host names of a domain (migration 0060, docs/design-tenant-hosts.md): one mail host and one admin host, a name belongs to one domain in one role, a changed name starts as pending and an unchanged one keeps its state,
//! the table refuses what is not a host name, and the hosts go with the domain.
mod common;

use common::pg::{pg_admin_url, PgTestDb};
use rusty_core::Error;
use rusty_store::{Store, StoreConfig};

#[tokio::test]
async fn a_domain_has_one_mail_host_and_one_admin_host_and_a_name_belongs_to_one_of_them() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let dir = store.repos().directory.clone();
    let hosts = store.repos().hosts.clone();
    let one = dir.create_domain("one.test").await.unwrap();
    let two = dir.create_domain("two.test").await.unwrap();

    assert!(hosts.of_domain(one).await.unwrap().is_empty());
    let mail = hosts.set(one, "mail", "mail.one.test", Some(100)).await.unwrap();
    assert_eq!((mail.host.as_str(), mail.domain, mail.kind.as_str(), mail.state.as_str(), mail.created_at, mail.updated_at), ("mail.one.test", one, "mail", "pending", 100, 100));
    hosts.set(one, "admin", "admin.one.test", Some(101)).await.unwrap();
    let of = hosts.of_domain(one).await.unwrap();
    assert_eq!(of.iter().map(|h| (h.kind.as_str(), h.host.as_str())).collect::<Vec<_>>(), [("mail", "mail.one.test"), ("admin", "admin.one.test")], "the mail host first");
    assert_eq!(hosts.by_host("admin.one.test").await.unwrap().unwrap().kind, "admin");
    assert!(hosts.by_host("nobody.test").await.unwrap().is_none());

    // A name is one domain's in one role: another domain, or the same domain in the other role, cannot have it.
    assert!(matches!(hosts.set(two, "mail", "mail.one.test", None).await, Err(Error::Conflict(_))));
    assert!(matches!(hosts.set(one, "admin", "mail.one.test", None).await, Err(Error::Conflict(_))));
    assert_eq!(hosts.of_domain(one).await.unwrap().len(), 2, "a refused change changed nothing");

    // The state moves forward by the certificate service; the same name set again keeps it, a new name starts again.
    assert!(hosts.set_state("mail.one.test", "dns_ok", Some(200)).await.unwrap());
    assert!(hosts.set_state("mail.one.test", "ready", Some(201)).await.unwrap());
    assert!(!hosts.set_state("nobody.test", "ready", None).await.unwrap());
    assert!(hosts.set_state("mail.one.test", "sideways", None).await.is_err(), "the table knows the states");
    let again = hosts.set(one, "mail", "mail.one.test", Some(300)).await.unwrap();
    assert_eq!((again.state.as_str(), again.created_at, again.updated_at), ("ready", 100, 300), "the same name keeps its state and its age");
    let renamed = hosts.set(one, "mail", "webmail.one.test", Some(400)).await.unwrap();
    assert_eq!((renamed.host.as_str(), renamed.state.as_str()), ("webmail.one.test", "pending"));
    assert!(hosts.by_host("mail.one.test").await.unwrap().is_none(), "the old name is nobody's now");
    assert!(hosts.set(two, "mail", "mail.one.test", None).await.is_ok(), "and another domain can have it");

    // What is not a host name, or not a kind, is refused.
    for bad in ["", "ab", "nodots", "UPPER.test", "-a.test", "a-.test", "a..test", "a b.test", "a_b.test", ".a.test", "a.test.", &"a".repeat(64).repeat(5), "a\n.test"] {
        assert!(hosts.set(one, "admin", bad, None).await.is_err(), "{bad:?}");
    }
    assert!(hosts.set(one, "webmail", "ok.one.test", None).await.is_err(), "the kind is mail or admin");

    // All of them, by name; removing one; and the hosts go with their domain.
    let all = hosts.all().await.unwrap();
    assert_eq!(all.iter().map(|h| h.host.as_str()).collect::<Vec<_>>(), ["admin.one.test", "mail.one.test", "webmail.one.test"]);
    assert!(hosts.remove(one, "admin").await.unwrap());
    assert!(!hosts.remove(one, "admin").await.unwrap());
    assert_eq!(hosts.of_domain(one).await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_admin_may_write_the_hosts_and_a_service_may_not() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let operator = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let d = operator.repos().directory.create_domain("grant.test").await.unwrap();
    let admin = Store::open(StoreConfig::postgres(db.role_url("rusty_admin"))).await.unwrap();
    admin.repos().hosts.set(d, "mail", "mail.grant.test", None).await.unwrap();
    assert_eq!(admin.repos().hosts.all().await.unwrap().len(), 1);
    for role in ["rusty_imap", "rusty_webmail", "rusty_smtp_in"] {
        let s = Store::open(StoreConfig::postgres(db.role_url(role))).await.unwrap();
        assert!(s.repos().hosts.set(d, "admin", "admin.grant.test", None).await.is_err(), "{role} cannot write the hosts");
    }
}

fn host_id(host: &str) -> i64 {
    use sha2::Digest;
    let d = sha2::Sha256::digest(host.as_bytes());
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[..8]);
    i64::from_be_bytes(b) & i64::MAX
}

#[tokio::test]
async fn the_certificate_uploaded_for_a_host_name_goes_when_the_name_goes_or_changes() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let hosts = store.repos().hosts.clone();
    let sealed = store.repos().sealed.clone();
    let dir = store.repos().directory.clone();
    let one = dir.create_domain("one.test").await.unwrap();
    let two = dir.create_domain("two.test").await.unwrap();
    let put = |h: &'static str| {
        let sealed = sealed.clone();
        async move { sealed.put("hostcert", host_id(h), "tls-cert-and-key", "0123456789abcdef", &[7u8; 40], None).await.unwrap() }
    };
    let has = |h: &'static str| {
        let sealed = sealed.clone();
        async move { sealed.get("hostcert", host_id(h), "tls-cert-and-key").await.unwrap().is_some() }
    };
    assert_eq!(host_id("mail.one.test"), 6_722_385_604_437_108_277, "the id is what the database computes from the name too");

    hosts.set(one, "mail", "mail.one.test", None).await.unwrap();
    hosts.set(two, "mail", "mail.two.test", None).await.unwrap();
    put("mail.one.test").await;
    put("mail.two.test").await;
    // The host records where its certificate came from and when it ends, and is ready; the same name set again keeps that, another name starts again.
    assert!(hosts.set_certificate("mail.one.test", "uploaded", Some(2_208_988_800), None).await.unwrap());
    assert!(!hosts.set_certificate("nobody.test", "uploaded", None, None).await.unwrap());
    assert!(hosts.set_certificate("mail.one.test", "sideways", None, None).await.is_err(), "the table knows the sources");
    let h = hosts.set(one, "mail", "mail.one.test", None).await.unwrap();
    assert_eq!((h.cert_source.as_str(), h.cert_not_after, h.state.as_str()), ("uploaded", Some(2_208_988_800), "ready"));
    // The same name set again changes nothing; another name for the host takes its certificate away.
    assert!(has("mail.one.test").await);
    let renamed = hosts.set(one, "mail", "webmail.one.test", None).await.unwrap();
    assert_eq!((renamed.cert_source.as_str(), renamed.cert_not_after, renamed.state.as_str()), ("none", None, "pending"));
    assert!(!has("mail.one.test").await, "the name is not this domain's any more: its certificate goes");
    assert!(has("mail.two.test").await, "another host keeps its own");
    // Removing the host, and deleting the domain, do the same.
    put("webmail.one.test").await;
    hosts.remove(one, "mail").await.unwrap();
    assert!(!has("webmail.one.test").await, "the host was removed: so was its certificate");
    assert_eq!(sealed.get("hostcert", host_id("mail.two.test"), "tls-cert-and-key").await.unwrap().unwrap().sealed.len(), 40);
    assert_eq!(sealed.list_kind("hostcert", "tls-cert-and-key").await.unwrap().len(), 1);
    dir.delete_domain(two).await.unwrap();
    assert!(!has("mail.two.test").await, "the domain went: so did the certificate");
}

#[tokio::test]
async fn the_certificate_service_keeps_its_failures_and_its_last_attempt_per_name() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let store = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let hosts = store.repos().hosts.clone();
    let dir = store.repos().directory.clone();
    let one = dir.create_domain("one.test").await.unwrap();
    let fresh = hosts.set(one, "mail", "mail.one.test", None).await.unwrap();
    assert_eq!((fresh.acme_failures, fresh.acme_last_attempt), (0, None), "a new name has no failures and no attempt");
    assert!(hosts.record_acme("mail.one.test", 3, Some(1_700_000_000)).await.unwrap());
    let got = hosts.by_host("mail.one.test").await.unwrap().unwrap();
    assert_eq!((got.acme_failures, got.acme_last_attempt), (3, Some(1_700_000_000)));
    assert!(!hosts.record_acme("nobody.test", 1, None).await.unwrap());
    assert!(hosts.record_acme("mail.one.test", -1, None).await.is_err(), "the table refuses a negative count");
}

#[tokio::test]
async fn the_certificate_service_writes_only_its_own_certificates_reads_no_secret_and_never_replaces_an_uploaded_one() {
    let Some(url) = pg_admin_url() else { return };
    let db = PgTestDb::create_with_roles(&url).await;
    let operator = Store::open(StoreConfig::postgres(db.role_url("rusty_app"))).await.unwrap();
    let one = operator.repos().directory.create_domain("one.test").await.unwrap();
    operator.repos().hosts.set(one, "mail", "mail.one.test", None).await.unwrap();
    operator.repos().sealed.put("domain", one.0, "dkim-key", "0123456789abcdef", &[1u8; 40], None).await.unwrap();
    operator.repos().sealed.put("hostcert", 7, "tls-cert-and-key", "0123456789abcdef", &[2u8; 40], None).await.unwrap();

    let acme = Store::open(StoreConfig::postgres(db.role_url("rusty_acme"))).await.unwrap();
    let sealed = acme.repos().sealed.clone();
    // Its own certificate: written, replaced.
    sealed.put("hostcert", 7, "tls-acme", "0123456789abcdef", &[3u8; 40], None).await.unwrap();
    sealed.put("hostcert", 7, "tls-acme", "0123456789abcdef", &[4u8; 40], None).await.unwrap();
    // Anything else is refused: an uploaded certificate, a DKIM key, a purpose of another kind. And no ciphertext can be read.
    for (kind, id, purpose) in [("hostcert", 7, "tls-cert-and-key"), ("domain", one.0, "dkim-key"), ("domain", one.0, "tls-acme"), ("hostcert", 9, "other")] {
        assert!(sealed.put(kind, id, purpose, "0123456789abcdef", &[9u8; 40], None).await.is_err(), "{kind} {purpose}");
    }
    assert!(sealed.get("hostcert", 7, "tls-acme").await.is_err(), "no ciphertext");
    assert!(sealed.get("domain", one.0, "dkim-key").await.is_err());
    assert_eq!(operator.repos().sealed.get("domain", one.0, "dkim-key").await.unwrap().unwrap().sealed, vec![1u8; 40]);
    assert_eq!(operator.repos().sealed.get("hostcert", 7, "tls-cert-and-key").await.unwrap().unwrap().sealed, vec![2u8; 40]);

    // The hosts: it records where a certificate stands, but cannot rename or remove a host, nor mark an uploaded certificate as its own.
    let hosts = acme.repos().hosts.clone();
    assert!(hosts.record_acme("mail.one.test", 1, Some(5)).await.unwrap());
    assert!(hosts.set_certificate("mail.one.test", "acme", Some(100), None).await.unwrap());
    operator.repos().hosts.set_certificate("mail.one.test", "uploaded", Some(200), None).await.unwrap();
    assert!(!hosts.set_certificate("mail.one.test", "acme", Some(300), None).await.unwrap(), "an uploaded certificate stays the host's");
    assert_eq!(operator.repos().hosts.by_host("mail.one.test").await.unwrap().unwrap().cert_source, "uploaded");
    assert!(hosts.set(one, "admin", "admin.one.test", None).await.is_err());
    assert!(hosts.remove(one, "mail").await.is_err());
}
