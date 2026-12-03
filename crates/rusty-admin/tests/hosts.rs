//! The host names of a domain through the admin API (docs/design-tenant-hosts.md, step 1b): a platform administrator sets the mail host and the admin host, with the domain or later; a domain's own administrator may read but not change
//! them; what is not a host name, or is the platform's own, or is another domain's, is refused; a name is cleaned; a domain refused for its names is not left behind.
mod common;

use common::*;
use serde_json::json;

#[tokio::test]
async fn a_platform_administrator_sets_the_two_hosts_and_a_domain_administrator_may_only_read_them() {
    let r = rig().await;
    make_admin(&r, "root@home.test", false).await;
    make_admin(&r, "boss@one.test", true).await;
    let root = Client::sign_in(r.addr, "root@home.test").await;
    let boss = Client::sign_in(r.addr, "boss@one.test").await;

    let none = root.get("/api/v1/domains/one.test/hosts").await;
    assert_eq!((none.status, none.json()), (200, json!({ "mail": null, "admin": null })), "{}", none.body);

    let put = root.mutate("PUT", "/api/v1/domains/one.test/hosts", Some(json!({ "mail_host": " Mail.One.TEST ", "admin_host": "admin.one.test" }))).await;
    assert_eq!(put.status, 200, "{}", put.body);
    assert_eq!(put.json(), json!({ "mail": { "host": "mail.one.test", "state": "pending", "cert_source": "none", "cert_not_after": null }, "admin": { "host": "admin.one.test", "state": "pending", "cert_source": "none", "cert_not_after": null } }));
    conforms(&put.json(), "DomainHosts");
    conforms(&put.json()["mail"], "DomainHost");
    assert_eq!(boss.get("/api/v1/domains/one.test/hosts").await.json(), put.json(), "the domain's own administrator reads them");
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/hosts", Some(json!({ "mail_host": "x.one.test" }))).await.status, 403, "and may not change them");
    // A field that is absent is left as it is; an empty one removes the host.
    let only_admin = root.mutate("PUT", "/api/v1/domains/one.test/hosts", Some(json!({ "admin_host": "" }))).await;
    assert_eq!(only_admin.json(), json!({ "mail": { "host": "mail.one.test", "state": "pending", "cert_source": "none", "cert_not_after": null }, "admin": null }));
}

#[tokio::test]
async fn a_name_that_is_not_allowed_is_refused_and_a_domain_refused_for_its_names_is_not_made() {
    let r = rig().await;
    make_admin(&r, "root@home.test", false).await;
    let root = Client::sign_in(r.addr, "root@home.test").await;
    root.post("/api/v1/domains", json!({ "name": "one.test", "mail_host": "mail.one.test" })).await;
    root.post("/api/v1/domains", json!({ "name": "two.test" })).await;
    let put = |body: serde_json::Value| root.mutate("PUT", "/api/v1/domains/two.test/hosts", Some(body));
    // Not a host name; an address; the same name for both; the platform's own names (the rig's mail host, its admin origin, a name server).
    for bad in [json!({ "mail_host": "nodots" }), json!({ "mail_host": "192.0.2.1" }), json!({ "mail_host": "a b.two.test" }), json!({ "mail_host": "x.two.test", "admin_host": "x.two.test" }), json!({ "mail_host": "mail.example.org" }), json!({ "admin_host": "admin.example.org" }), json!({ "mail_host": "ns1.platform.example" }), json!({ "other": 1 })] {
        assert_eq!(put(bad.clone()).await.status, 400, "{bad}");
    }
    // Another domain's name: a conflict, and nothing of the request was saved.
    let taken = put(json!({ "admin_host": "ok.two.test", "mail_host": "mail.one.test" })).await;
    assert_eq!(taken.status, 409, "{}", taken.body);
    // A new domain with a taken name is refused and is not left behind; with good names it is made with them.
    let refused = root.post("/api/v1/domains", json!({ "name": "three.test", "mail_host": "mail.one.test" })).await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(r.dir.find_domain("three.test").await.unwrap().is_none(), "a domain refused for its names is not made");
    let bad_name = root.post("/api/v1/domains", json!({ "name": "four.test", "admin_host": "nodots" })).await;
    assert_eq!(bad_name.status, 400);
    assert!(r.dir.find_domain("four.test").await.unwrap().is_none());
    let good = root.post("/api/v1/domains", json!({ "name": "five.test", "mail_host": "mail.five.test", "admin_host": "admin.five.test" })).await;
    assert_eq!(good.status, 201, "{}", good.body);
    assert_eq!(root.get("/api/v1/domains/five.test/hosts").await.json()["admin"]["host"], "admin.five.test");
    // Without a host name a domain is made as before.
    assert_eq!(root.post("/api/v1/domains", json!({ "name": "six.test" })).await.status, 201);
}

#[tokio::test]
async fn the_dns_page_lists_the_address_records_of_the_hosts_of_the_domain() {
    let r = rig().await;
    make_admin(&r, "root@home.test", false).await;
    let root = Client::sign_in(r.addr, "root@home.test").await;
    root.post("/api/v1/domains", json!({ "name": "one.test", "mail_host": "mail.one.test", "admin_host": "admin.one.test" })).await;
    root.post("/api/v1/domains", json!({ "name": "plain.test" })).await;
    let recs = root.get("/api/v1/domains/one.test/dns").await.json()["records"].as_array().unwrap().clone();
    let of = |name: &str| recs.iter().filter(|x| x["name"] == name).cloned().collect::<Vec<_>>();
    for (name, purpose) in [("mail.one.test", "Your mail address"), ("admin.one.test", "Your admin address")] {
        let found = of(name);
        assert_eq!(found.len(), 1, "{name}: one A record per public address of the rig");
        assert_eq!((found[0]["type"].as_str(), found[0]["value"].as_str(), found[0]["required"].as_str()), (Some("A"), Some("203.0.114.5"), Some("required")), "{name}");
        assert!(found[0]["purpose"].as_str().unwrap().starts_with(purpose), "{name}");
    }
    let plain = root.get("/api/v1/domains/plain.test/dns").await.json()["records"].as_array().unwrap().clone();
    assert!(plain.iter().all(|x| !x["purpose"].as_str().unwrap_or("").starts_with("Your ")), "a domain without host names has none of these records");
}

fn pem(names: &[&str], not_after: (i32, u8, u8)) -> (String, String) {
    let mut params = rcgen::CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).unwrap();
    params.not_before = rcgen::date_time_ymd(2020, 1, 1);
    params.not_after = rcgen::date_time_ymd(not_after.0, not_after.1, not_after.2);
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = params.self_signed(&key).unwrap();
    (cert.pem(), key.serialize_pem())
}

#[tokio::test]
async fn a_certificate_uploaded_for_a_host_is_checked_sealed_kept_and_can_be_taken_away() {
    let r = rig().await;
    make_admin(&r, "root@home.test", false).await;
    make_admin(&r, "boss@one.test", true).await;
    let root = Client::sign_in(r.addr, "root@home.test").await;
    let boss = Client::sign_in(r.addr, "boss@one.test").await;
    root.mutate("PUT", "/api/v1/domains/one.test/hosts", Some(json!({ "mail_host": "mail.one.test" }))).await;
    let path = "/api/v1/domains/one.test/hosts/mail/certificate";
    let (cert, key) = pem(&["mail.one.test"], (2090, 1, 1));

    // The domain's own administrator uploads it: sealed to the host's name, the host ready, the source and the end shown, and nothing of it echoed.
    let put = boss.mutate("PUT", path, Some(json!({ "certificate": cert, "private_key": key }))).await;
    assert_eq!(put.status, 200, "{}", put.body);
    conforms(&put.json(), "DomainHosts");
    let mail = &put.json()["mail"];
    assert_eq!((mail["state"].as_str(), mail["cert_source"].as_str(), mail["cert_not_after"].as_i64()), (Some("ready"), Some("uploaded"), Some(3_786_912_000)), "{}", put.body);
    assert!(!put.body.contains("PRIVATE KEY") && !put.body.contains("BEGIN CERTIFICATE"));
    let id = rusty_svc::host_id("mail.one.test");
    let row = r.outbound.repos().sealed.get(rusty_svc::HOST_CERT_KIND, id, rusty_svc::HOST_CERT_PURPOSE).await.unwrap().expect("sealed");
    let plain = r.unsealer.unseal(&rusty_seal::Context::new(rusty_svc::HOST_CERT_KIND, id, rusty_svc::HOST_CERT_PURPOSE).unwrap(), &row.sealed).unwrap();
    assert!(String::from_utf8_lossy(&plain).contains("mail.one.test"), "what the services will open names the host");

    // What is wrong is refused with one fixed reason, and nothing changes.
    let (other_cert, other_key) = pem(&["mail.two.test"], (2090, 1, 1));
    let (old_cert, old_key) = pem(&["mail.one.test"], (2021, 1, 1));
    for (c, k, reason) in [
        (&other_cert, &other_key, "the certificate does not cover the host name"),
        (&cert, &other_key, "the private key does not match the certificate"),
        (&old_cert, &old_key, "the certificate has expired"),
        (&"not pem".to_owned(), &key, "the certificate is not a PEM chain"),
    ] {
        let bad = boss.mutate("PUT", path, Some(json!({ "certificate": c, "private_key": k }))).await;
        assert_eq!((bad.status, bad.json()["reason"].as_str()), (400, Some(reason)), "{}", bad.body);
    }
    assert_eq!(boss.mutate("PUT", path, Some(json!({ "certificate": cert, "private_key": key, "x": 1 }))).await.status, 400);
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/hosts/webmail/certificate", Some(json!({ "certificate": cert, "private_key": key }))).await.status, 400, "kind is mail or admin");
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/hosts/admin/certificate", Some(json!({ "certificate": cert, "private_key": key }))).await.status, 404, "the domain has no admin host");
    assert_eq!(root.get("/api/v1/domains/one.test/hosts").await.json()["mail"]["cert_source"], "uploaded", "the good one stands");

    // Another domain's administrator cannot reach it; taking it away puts the host back to pending, and a second time there is nothing.
    make_admin(&r, "eve@two.test", true).await;
    let eve = Client::sign_in(r.addr, "eve@two.test").await;
    assert_eq!(eve.mutate("PUT", path, Some(json!({ "certificate": cert, "private_key": key }))).await.status, 404);
    let gone = boss.mutate("DELETE", path, None).await;
    assert_eq!(gone.status, 200, "{}", gone.body);
    let mail = &gone.json()["mail"];
    assert_eq!((mail["state"].as_str(), mail["cert_source"].as_str(), mail["cert_not_after"].is_null()), (Some("pending"), Some("none"), true));
    assert!(r.outbound.repos().sealed.get(rusty_svc::HOST_CERT_KIND, id, rusty_svc::HOST_CERT_PURPOSE).await.unwrap().is_none());
    assert_eq!(boss.mutate("DELETE", path, None).await.status, 404);
}

#[tokio::test]
async fn a_domains_admin_host_serves_its_own_administrators_and_nobody_else() {
    let r = rig().await;
    make_admin(&r, "root@home.test", false).await;
    make_admin(&r, "boss@one.test", true).await;
    make_admin(&r, "eve@two.test", true).await;
    let root = Client::sign_in(r.addr, "root@home.test").await;
    assert_eq!(root.mutate("PUT", "/api/v1/domains/one.test/hosts", Some(json!({ "admin_host": "admin.one.test" }))).await.status, 200);

    const HOST: &str = "admin.one.test";
    const THERE: &str = "https://admin.one.test";
    let sign_in = |address: &'static str, origin: &'static str, host: &'static str| async move {
        let body = json!({ "address": address, "password": PW }).to_string();
        send(r.addr, "POST", "/api/v1/session", &[("Content-Type", "application/json"), ("Origin", origin), ("Host", host)], &body).await
    };
    let own = sign_in("boss@one.test", THERE, HOST).await;
    assert_eq!(own.status, 200, "{}", own.body);
    // The platform administrator and another domain's get the answer of a wrong password, and no session.
    for other in ["root@home.test", "eve@two.test"] {
        let refused = sign_in(other, THERE, HOST).await;
        assert_eq!((refused.status, refused.body.contains("unauthorized")), (401, true), "{other}: {}", refused.body);
        assert!(!refused.head.to_ascii_lowercase().contains("set-cookie"), "{other}");
    }
    assert_eq!(sign_in("boss@one.test", "https://evil.test", HOST).await.status, 403, "another origin");
    // A session made on the platform's admin host is not good on the domain's, however it got there.
    let on_platform = send(r.addr, "GET", "/api/v1/session", &[("Cookie", root.cookie.as_str()), ("Host", HOST)], "").await;
    assert_eq!(on_platform.status, 401);
    assert_eq!(send(r.addr, "GET", "/api/v1/session", &[("Cookie", root.cookie.as_str()), ("Host", "Admin.One.Test.:443")], "").await.status, 401, "however the name is written");
    assert_eq!(root.get("/api/v1/session").await.status, 200, "and is still good where it was made");
}
