//! `domain restore <dir>` (docs/design-domain-backup.md, section 7): a backup that does not verify restores nothing; one that does makes the domain, the accounts (with no password) and the aliases that are
//! missing, and puts the mail of every account back into its own folders with its dates and flags; a second run adds no account twice.

mod common;

use common::*;
use rusty_ctl::Command;
use rusty_store::Mailbox;
use sha2::{Digest, Sha256};

fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

const MBOX: &str = "From MAILER-DAEMON Tue Nov 14 22:13:20 2023
From: a@far.example
X-Rusty-Folder: Inbox
Status: R
Subject: first

body one

From MAILER-DAEMON Tue Nov 14 22:13:21 2023
From: b@far.example
X-Rusty-Folder: Projects
Subject: second

body two
";

fn backup(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("mail")).unwrap();
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("mail/alice.mbox", MBOX.as_bytes().to_vec()),
        ("accounts.json", br#"{"accounts":[{"address":"alice@back.test","status":"active"},{"address":"bob@back.test","status":"active"}],"aliases":[{"alias":"hello@back.test","account":"alice@back.test"}]}"#.to_vec()),
        ("domain.json", br#"{"name":"back.test","format":1}"#.to_vec()),
    ];
    let mut list = Vec::new();
    for (name, body) in &files {
        std::fs::write(dir.join(name), body).unwrap();
        list.push(serde_json::json!({ "name": name, "size": body.len(), "sha256": sha(body) }));
    }
    std::fs::write(dir.join("MANIFEST"), serde_json::json!({ "format": 1, "files": list }).to_string()).unwrap();
}

#[tokio::test]
async fn a_backup_that_verifies_is_put_back_and_one_that_does_not_restores_nothing() {
    for_each_backend(|b| async move {
        let dir = b.tmp.path().join("backup");
        backup(&dir);

        // A file that differs from the manifest: refused, and nothing was made.
        std::fs::write(dir.join("mail/alice.mbox"), format!("{MBOX}x")).unwrap();
        let err = b.run(Command::DomainRestore { dir: dir.clone() }, &[]).await.unwrap_err();
        assert!(err.to_string().contains("does not verify") && err.to_string().contains("mail/alice.mbox"), "{err}");
        assert!(b.dir.find_domain("back.test").await.unwrap().is_none(), "nothing was restored");
        std::fs::write(dir.join("mail/alice.mbox"), MBOX).unwrap();
        // A folder with no manifest is not a finished backup.
        let unfinished = b.tmp.path().join("unfinished");
        std::fs::create_dir_all(&unfinished).unwrap();
        assert!(b.run(Command::DomainRestore { dir: unfinished }, &[]).await.is_err());

        let done = b.run(Command::DomainRestore { dir: dir.clone() }, &[]).await.unwrap();
        assert_eq!((done.json["accounts_made"].as_u64(), done.json["imported"].as_u64(), done.json["skipped"].as_u64()), (Some(2), Some(2), Some(0)), "{}", done.text);
        let alice = b.dir.find_account("alice@back.test").await.unwrap().expect("made");
        assert!(!alice.has_password, "a restored account has no password until one is set");
        assert!(b.dir.find_account("bob@back.test").await.unwrap().is_some());
        let mail = b.mail.clone().unwrap();
        let mb = Mailbox::open_with(mail.repo.clone(), mail.stores.clone(), alice.id).await.unwrap();
        let folders = mb.list_folders().await.unwrap();
        let inbox = folders.iter().find(|f| f.role == "inbox").unwrap().id;
        let projects = folders.iter().find(|f| f.name == "Projects").expect("the folder of the file was made").id;
        let first = mb.list_folder(inbox, 0, 10).await.unwrap();
        let second = mb.list_folder(projects, 0, 10).await.unwrap();
        assert_eq!((first.len(), second.len()), (1, 1));
        assert_eq!((first[0].subject.as_str(), second[0].subject.as_str()), ("first", "second"));
        assert_eq!(first[0].internal_date, 1_700_000_000, "the date is kept");
        assert_eq!(first[0].flags.bits(), rusty_core::Flags::SEEN.bits(), "and the flags");
    })
    .await;
}
