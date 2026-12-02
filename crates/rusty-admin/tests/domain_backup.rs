//! The backup of a domain to its own S3 (docs/design-domain-backup.md, step 1): a domain administrator sets it for their own domain and no other, the keys are sealed and never returned, it is off until a check passed,
//! a change of the S3 or of the keys turns it off, and what the policy refuses is refused.
mod common;

use common::*;
use rusty_seal::Context;
use serde_json::{json, Value};

fn body() -> Value {
    json!({ "endpoint": "https://S3.Example-Cloud.com", "region": "eu-west-3", "bucket": "one-backup", "prefix": "rusty", "path_style": true, "interval_hours": 168, "start_hour": 3, "keep": 2, "access_key": "AKIABACKUPKEY", "secret_key": "backup-secret-material" })
}

#[tokio::test]
async fn a_domain_administrator_sets_the_backup_of_their_domain_and_it_is_off_until_a_check_passed() {
    let r = rig().await;
    make_admin(&r, "root@home.test", false).await;
    make_admin(&r, "boss@one.test", true).await;
    let root = Client::sign_in(r.addr, "root@home.test").await;
    root.post("/api/v1/domains", json!({ "name": "two.test" })).await;
    let boss = Client::sign_in(r.addr, "boss@one.test").await;

    let none = boss.get("/api/v1/domains/one.test/backup").await;
    assert_eq!(none.status, 200, "{}", none.body);
    conforms(&none.json(), "DomainBackup");
    assert_eq!((none.json()["configured"].as_bool(), none.json()["enabled"].as_bool()), (Some(false), Some(false)));
    assert_eq!(none.json()["platform_enabled"], true, "on unless the platform turned it off");
    r.store.repos().settings.set_protocol("domain_backup", false, None).await.unwrap();
    assert_eq!(boss.get("/api/v1/domains/one.test/backup").await.json()["platform_enabled"], false);
    r.store.repos().settings.set_protocol("domain_backup", true, None).await.unwrap();

    let put = boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(body())).await;
    assert_eq!(put.status, 200, "{}", put.body);
    conforms(&put.json(), "DomainBackup");
    let j = put.json();
    assert_eq!((j["configured"].as_bool(), j["enabled"].as_bool(), j["check_status"].as_str()), (Some(true), Some(false), Some("unchecked")), "off by default");
    assert_eq!((j["settings"]["endpoint"].as_str(), j["settings"]["interval_hours"].as_i64(), j["settings"]["keep"].as_i64()), (Some("https://s3.example-cloud.com"), Some(168), Some(2)));
    assert_eq!((j["access_key_set"].as_bool(), j["secret_key_set"].as_bool()), (Some(true), Some(true)));
    assert!(!put.body.contains("AKIABACKUPKEY") && !put.body.contains("backup-secret"), "the keys are never returned");

    // Sealed to this domain and purpose: only the mail service's unsealing key opens them.
    let dom = r.dir.find_domain("one.test").await.unwrap().unwrap();
    for (purpose, plain) in [("backup-access-key", "AKIABACKUPKEY"), ("backup-secret-key", "backup-secret-material")] {
        let row = r.outbound.repos().sealed.get("domain", dom.id.0, purpose).await.unwrap().expect("sealed");
        let opened = r.unsealer.unseal(&Context::new("domain", dom.id.0, purpose).unwrap(), &row.sealed).unwrap();
        assert_eq!(&opened[..], plain.as_bytes());
        assert!(r.unsealer.unseal(&Context::new("domain", dom.id.0 + 1, purpose).unwrap(), &row.sealed).is_err(), "bound to its domain");
    }

    // Not before a check passed.
    let early = boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": true })).await;
    assert_eq!(early.status, 400, "{}", early.body);
    let q = boss.post_empty("/api/v1/domains/one.test/backup/check").await;
    assert_eq!(q.status, 200, "{}", q.body);
    conforms(&q.json(), "Queued");
    assert_eq!(r.store.repos().domain_backups.checks_pending(10).await.unwrap(), vec![dom.id], "asked for, for the service that holds the keys");
    r.store.repos().domain_backups.record_check(dom.id, "ok", None).await.unwrap();
    let on = boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": true })).await;
    assert_eq!(on.status, 200, "{}", on.body);
    assert_eq!((on.json()["enabled"].as_bool(), on.json()["next_run_at"].is_i64()), (Some(true), true));

    // The schedule alone changes nothing about the check; the S3 or the keys turn it off.
    let mut b = body();
    b["interval_hours"] = json!(24);
    b["keep"] = json!(7);
    b.as_object_mut().unwrap().remove("access_key");
    b.as_object_mut().unwrap().remove("secret_key");
    let sched = boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(b.clone())).await;
    assert_eq!(sched.status, 200, "{}", sched.body);
    assert_eq!((sched.json()["enabled"].as_bool(), sched.json()["check_status"].as_str(), sched.json()["settings"]["keep"].as_i64()), (Some(true), Some("ok"), Some(7)));
    b["bucket"] = json!("other-backup");
    let moved = boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(b)).await;
    assert_eq!((moved.json()["enabled"].as_bool(), moved.json()["check_status"].as_str()), (Some(false), Some("unchecked")), "{}", moved.body);
    r.store.repos().domain_backups.record_check(dom.id, "ok", None).await.unwrap();
    boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": true })).await;
    let rekey = boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(body())).await;
    assert_eq!((rekey.json()["enabled"].as_bool(), rekey.json()["check_status"].as_str()), (Some(false), Some("unchecked")), "new keys: unchecked again");

    // Off again by the administrator's own hand.
    r.store.repos().domain_backups.record_check(dom.id, "ok", None).await.unwrap();
    boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": true })).await;
    let off = boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": false })).await;
    assert_eq!((off.json()["enabled"].as_bool(), off.json()["next_run_at"].is_null()), (Some(false), true));

    // Back up now: only when it is on.
    let before = boss.post_empty("/api/v1/domains/one.test/backup/run").await;
    assert_eq!(before.status, 400, "it is off: {}", before.body);
    r.store.repos().domain_backups.record_check(dom.id, "ok", None).await.unwrap();
    boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": true })).await;
    let run = boss.post_empty("/api/v1/domains/one.test/backup/run").await;
    assert_eq!(run.status, 200, "{}", run.body);
    conforms(&run.json(), "Queued");
    assert!(r.store.repos().domain_backups.get(dom.id).await.unwrap().unwrap().run_requested_at.is_some());
    boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": false })).await;

    // Another domain is out of the scope of this administrator: the same 404 as a missing one.
    assert_eq!(boss.get("/api/v1/domains/two.test/backup").await.status, 404);
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/two.test/backup", Some(body())).await.status, 404);
    assert_eq!(boss.post("/api/v1/domains/two.test/backup/switch", json!({ "enabled": false })).await.status, 404);
    assert_eq!(root.post_empty("/api/v1/domains/two.test/backup/check").await.status, 404, "nothing set, nothing to check");
}

#[tokio::test]
async fn what_the_policy_refuses_is_refused_and_nothing_is_stored() {
    let r = rig().await;
    make_admin(&r, "boss@one.test", true).await;
    let boss = Client::sign_in(r.addr, "boss@one.test").await;
    for endpoint in ["http://s3.example-cloud.com", "https://127.0.0.1", "https://169.254.169.254", "https://s3.internal", "https://s3.example-cloud.com:22", "https://s3.example-cloud.com/x", "https://u:p@s3.example-cloud.com"] {
        let mut b = body();
        b["endpoint"] = json!(endpoint);
        assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(b)).await.status, 400, "{endpoint}");
    }
    for (k, v) in [("interval_hours", json!(12)), ("start_hour", json!(24)), ("start_hour", json!(-1)), ("keep", json!(0)), ("keep", json!(31)), ("bucket", json!("UPPER")), ("access_key", json!("")), ("secret_key", json!("a\nb"))] {
        let mut b = body();
        b[k] = v.clone();
        assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(b)).await.status, 400, "{k} {v}");
    }
    // One key without the other, no keys the first time, and a field that is not known.
    let mut one = body();
    one.as_object_mut().unwrap().remove("secret_key");
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(one)).await.status, 400);
    let mut none = body();
    none.as_object_mut().unwrap().remove("access_key");
    none.as_object_mut().unwrap().remove("secret_key");
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(none)).await.status, 400, "the keys are required the first time");
    let mut extra = body();
    extra["enabled"] = json!(true);
    assert_eq!(boss.mutate("PUT", "/api/v1/domains/one.test/backup", Some(extra)).await.status, 400, "it is turned on only by its own call");
    assert_eq!(boss.get("/api/v1/domains/one.test/backup").await.json()["configured"], false, "nothing was stored");
    assert_eq!(boss.post("/api/v1/domains/one.test/backup/switch", json!({ "enabled": true })).await.status, 404);
}
