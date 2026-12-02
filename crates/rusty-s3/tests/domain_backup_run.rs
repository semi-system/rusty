//! The run of a domain backup against a real S3 server (RustFS) and a real database: one mbox per account with every message in its folder, a manifest put last whose sizes and hashes are true,
//! the copies beyond `keep` removed only after a good run, an unfinished backup never counted, and a failure that leaves nothing behind.
//!
//! Needs `RUSTY_TEST_S3_ENDPOINT/KEY/SECRET` (skipped without them, a failure when `RUSTY_REQUIRE_S3=1`) and the Postgres of the other suites.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use rusty_core::Flags;
use rusty_s3::domain_backup_run::{backup_domain, retain, stamp_of};
use rusty_s3::{Credentials, DirectConnector, S3Client, S3Config};
use rusty_store::fixtures::pg_db::{pg_admin_url, PgTestDb};
use rusty_store::{Store, StoreConfig};
use rusty_svc::{Context, TlsProvider};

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

fn client(endpoint: &str, creds: &Credentials, bucket: &str) -> S3Client {
    let cfg = S3Config { endpoint: endpoint.into(), region: "us-east-1".into(), bucket: bucket.into(), prefix: "bk".into(), path_style: true, deadline: Duration::from_secs(20) };
    S3Client::new(cfg, creds.clone(), Arc::new(DirectConnector { timeout: Duration::from_secs(3) }), None).unwrap()
}

fn raw(subject: &str) -> Bytes {
    Bytes::from(format!("From: a@x.test\r\nTo: b@y.test\r\nSubject: {subject}\r\n\r\nbody of {subject}\r\n"))
}

#[tokio::test]
async fn a_backup_is_one_mbox_per_account_with_a_true_manifest_and_old_copies_go_only_after_a_good_one() {
    let (Some((endpoint, creds)), Some(url)) = (server(), pg_admin_url()) else { return };
    let db = PgTestDb::create(&url).await;
    let store = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let cfg = rusty_core::config::StartupConfig::dev(tmp.path());
    rusty_store::FsBlobStore::init(&cfg.blob_dir).await.unwrap();
    let blobs: Arc<dyn rusty_store::BlobStore> = Arc::new(rusty_store::FsBlobStore::open(&cfg.blob_dir).await.unwrap());
    let ctx = Context::new(store.repos(), blobs, Arc::new(cfg), TlsProvider::unavailable().unwrap()).await.unwrap();
    let dir = rusty_directory::Directory::with_repo(store.repos().directory.clone());
    let domain = dir.create_domain("one.test").await.unwrap();
    let other = dir.create_domain("two.test").await.unwrap();
    let alice = dir.create_account("alice", domain, Some("pw-alice-123"), None).await.unwrap();
    let bob = dir.create_account("bob", domain, Some("pw-bob-123"), None).await.unwrap();
    let stranger = dir.create_account("eve", other, Some("pw-eve-1234"), None).await.unwrap();

    let inbox_of = |a| {
        let ctx = ctx.clone();
        async move {
            let mb = ctx.hub.open_for(a).await.unwrap();
            let folders = mb.list_folders().await.unwrap();
            (mb, folders)
        }
    };
    let (mb, folders) = inbox_of(alice).await;
    mb.append(folders[0].id, raw("one"), Flags::SEEN).await.unwrap();
    mb.append(folders[0].id, raw("two"), Flags::empty()).await.unwrap();
    let sent = mb.create_folder(None, "Projects").await.unwrap();
    mb.append(sent, raw("three"), Flags::FLAGGED).await.unwrap();
    let (mb, folders) = inbox_of(bob).await;
    mb.append(folders[0].id, raw("bob-one"), Flags::empty()).await.unwrap();
    let (mb, folders) = inbox_of(stranger).await;
    mb.append(folders[0].id, raw("not-ours"), Flags::empty()).await.unwrap();

    // A calendar with two events (one zone), and an address book with a card, for alice.
    ctx.dav.ensure_defaults(alice).await.unwrap();
    let cal = ctx.dav.collections(alice, "calendar").await.unwrap().remove(0);
    let book = ctx.dav.collections(alice, "addressbook").await.unwrap().remove(0);
    for (name, uid, summary) in [("a.ics", "u1", "Lunch"), ("b.ics", "u2", "Review")] {
        let body = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Paris\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTART;TZID=Europe/Paris:20261210T120000\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
        let new = rusty_store::repo::NewDavObject { name: name.into(), uid: uid.into(), body, component: "VEVENT".into(), starts_at: Some(1), ends_at: Some(2), recurring: false };
        ctx.dav.put(cal.id, &new, &rusty_store::repo::Precondition::None).await.unwrap();
    }
    let card = rusty_store::repo::NewDavObject { name: "c.vcf".into(), uid: "c1".into(), body: "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:c1\r\nFN:Carol\r\nEND:VCARD\r\n".into(), component: "VCARD".into(), starts_at: None, ends_at: None, recurring: false };
    ctx.dav.put(book.id, &card, &rusty_store::repo::Precondition::None).await.unwrap();

    let bucket = format!("rt-bkrun-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let c = client(&endpoint, &creds, &bucket);
    c.create_bucket().await.unwrap();

    // One backup: alice's and bob's mail and nothing of another domain.
    let stamp = stamp_of(1_800_000_000);
    let sum = backup_domain(&ctx, &c, domain, &stamp, 1_800_000_000, || 1_800_000_060, || {}).await.unwrap();
    assert_eq!((sum.accounts, sum.messages, sum.skipped), (2, 4, 0));
    let alice_mbox = c.get(&format!("{stamp}/mail/alice.mbox"), None, 1 << 20).await.unwrap();
    let text = String::from_utf8_lossy(&alice_mbox);
    assert_eq!(text.matches("\nSubject: ").count() + usize::from(text.starts_with("Subject: ")), 3, "{text}");
    assert!(text.contains("X-Rusty-Folder: Projects") && text.contains("body of three") && !text.contains("not-ours"));
    assert!(String::from_utf8_lossy(&c.get(&format!("{stamp}/mail/bob.mbox"), None, 1 << 20).await.unwrap()).contains("bob-one"));
    assert!(c.head(&format!("{stamp}/mail/eve.mbox")).await.unwrap().is_none(), "another domain's mail is not here");
    // The manifest is put last and says what is true: every file's size and hash.
    let m: serde_json::Value = serde_json::from_slice(&c.get(&format!("{stamp}/MANIFEST"), None, 1 << 20).await.unwrap()).unwrap();
    assert_eq!((m["format"].as_u64(), m["accounts"].as_i64(), m["messages"].as_i64()), (Some(1), Some(2), Some(4)));
    for f in m["files"].as_array().unwrap() {
        let body = c.get(&format!("{stamp}/{}", f["name"].as_str().unwrap()), None, 1 << 20).await.unwrap();
        assert_eq!(f["size"].as_u64(), Some(body.len() as u64));
        let sha: String = <sha2::Sha256 as sha2::Digest>::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(f["sha256"].as_str(), Some(sha.as_str()));
    }

    // The calendar is one calendar with both events and the zone once; the card is there; the roster has the accounts and no hash or key.
    let ics = String::from_utf8(c.get(&format!("{stamp}/calendars/alice/{}.ics", cal.name), None, 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(ics.starts_with("BEGIN:VCALENDAR\r\n") && ics.ends_with("END:VCALENDAR\r\n"));
    assert_eq!((ics.matches("BEGIN:VEVENT").count(), ics.matches("BEGIN:VTIMEZONE").count(), ics.matches("BEGIN:VCALENDAR").count()), (2, 1, 1), "{ics}");
    assert!(String::from_utf8_lossy(&c.get(&format!("{stamp}/contacts/alice/{}.vcf", book.name), None, 1 << 20).await.unwrap()).contains("FN:Carol"));
    assert!(c.head(&format!("{stamp}/calendars/bob/{}.ics", cal.name)).await.unwrap().is_none(), "no file for an empty collection");
    let roster = String::from_utf8(c.get(&format!("{stamp}/accounts.json"), None, 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(roster.contains("alice@one.test") && roster.contains("bob@one.test") && !roster.contains("eve@") && !roster.to_lowercase().contains("argon") && !roster.contains("pw-alice"), "{roster}");
    assert!(String::from_utf8_lossy(&c.get(&format!("{stamp}/domain.json"), None, 1 << 20).await.unwrap()).contains("one.test"));
    // Retention: three more good backups, keep 2; an unfinished one (no manifest) between them is removed, an unrelated object is left alone.
    c.put("notes.txt", Bytes::from_static(b"mine")).await.unwrap();
    c.put("20261101T000000Z/mail/old.mbox", Bytes::from_static(b"unfinished")).await.unwrap();
    for t in [1_800_100_000, 1_800_200_000, 1_800_300_000] {
        backup_domain(&ctx, &c, domain, &stamp_of(t), t, || t + 1, || {}).await.unwrap();
    }
    assert_eq!(retain(&c, 2).await.unwrap(), 3, "the first backup and the unfinished one, and one more complete one");
    let keys: Vec<String> = c.list("", None).await.unwrap().entries.into_iter().map(|e| e.key).collect();
    assert!(keys.iter().any(|k| k == "notes.txt"));
    assert!(keys.iter().any(|k| k.starts_with(&stamp_of(1_800_300_000))) && keys.iter().any(|k| k.starts_with(&stamp_of(1_800_200_000))));
    assert!(!keys.iter().any(|k| k.starts_with(&stamp_of(1_800_100_000)) || k.starts_with(&stamp) || k.starts_with("20261101")), "{keys:?}");
    // With fewer complete copies than asked to keep, nothing goes.
    assert_eq!(retain(&c, 5).await.unwrap(), 0);

    // A failure leaves nothing behind and is a word: the bucket does not exist.
    let gone = client(&endpoint, &creds, "rt-no-such-bucket-xyz");
    let err = backup_domain(&ctx, &gone, domain, &stamp_of(1_800_400_000), 1_800_400_000, || 1_800_400_001, || {}).await.unwrap_err();
    assert_eq!(err, "no_bucket");
}
