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
    assert_eq!(put.json(), json!({ "mail": { "host": "mail.one.test", "state": "pending" }, "admin": { "host": "admin.one.test", "state": "pending" } }));
    conforms(&put.json(), "DomainHosts");
    conforms(&put.json()["mail"], "DomainHost");
    assert_eq!(boss.get("/api/v1/domains/one.test/hosts").await.json(), put.json(), "the domain's own administrator reads them");
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/hosts", Some(json!({ "mail_host": "x.one.test" }))).await.status, 403, "and may not change them");
    // A field that is absent is left as it is; an empty one removes the host.
    let only_admin = root.mutate("PUT", "/api/v1/domains/one.test/hosts", Some(json!({ "admin_host": "" }))).await;
    assert_eq!(only_admin.json(), json!({ "mail": { "host": "mail.one.test", "state": "pending" }, "admin": null }));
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
