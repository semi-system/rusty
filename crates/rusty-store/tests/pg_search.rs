//! The search in the headers (migration 0073, docs/design-search.md): the subject, the sender and the recipients of a message are kept without case and accents, a part of a word is found in every folder,
//! and the messages stored before the search existed are read later.

mod common;

use bytes::Bytes;
use common::backends::{acct, pg_backend, scalar, INBOX};
use common::pg::pg_admin_url;
use rusty_core::{Error, Flags};

fn mail(from: &str, to: &str, subject: &str) -> Bytes {
    Bytes::from(format!("From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\n\r\nbody\r\n"))
}

#[tokio::test]
async fn a_part_of_a_word_is_found_in_every_folder_without_case_or_accents() {
    if pg_admin_url().is_none() {
        return;
    }
    let b = pg_backend().await.unwrap();
    let (_, _, mb) = acct(&b, "srch").await;
    let work = mb.create_folder(None, "Work").await.unwrap();
    let a = mb.append(INBOX, mail("Nguyễn Văn An <an@x.test>", "me@srch.test", "Báo cáo tháng 11"), Flags::empty()).await.unwrap();
    let c = mb.append(work, mail("Bob <bob@y.test>", "me@srch.test", "Lunch"), Flags::empty()).await.unwrap();

    let found = |q: &'static str| {
        let mb = mb.clone();
        async move { mb.search_headers(q, None, None, 10).await.unwrap().into_iter().map(|h| (h.summary.id, h.folder)).collect::<Vec<_>>() }
    };
    assert_eq!(found("bao cao").await, [(a.id, INBOX)], "without accents, any case");
    assert_eq!(found("BÁO").await, [(a.id, INBOX)]);
    assert_eq!(found("guyen").await, [(a.id, INBOX)], "a part of a word, in a name");
    assert_eq!(found("van an tháng").await, [(a.id, INBOX)], "every word, wherever it is");
    assert_eq!(found("bob@y").await, [(c.id, work)], "an address, in another folder");
    assert_eq!(found("srch.test").await, [(c.id, work), (a.id, INBOX)], "a recipient: both, the newest first");
    assert!(found("%").await.is_empty() && found("_").await.is_empty(), "what LIKE reads as its own is plain text");
    assert!(found("nobody").await.is_empty());
    assert_eq!(mb.search_headers("srch.test", Some(work), None, 10).await.unwrap().len(), 1, "one folder");
    // Pages: below an id.
    let first = mb.search_headers("srch.test", None, None, 1).await.unwrap();
    let next = mb.search_headers("srch.test", None, Some(first[0].summary.id.0), 1).await.unwrap();
    assert_eq!((first[0].summary.id, next[0].summary.id), (c.id, a.id));
    assert!(matches!(mb.search_headers("  ", None, None, 10).await, Err(Error::Invalid(_))), "a search needs a word");
    // An expunged message is not found.
    mb.expunge(a.id).await.unwrap();
    assert!(found("bao cao").await.is_empty());
}

#[tokio::test]
async fn a_copy_keeps_the_text_and_a_message_not_read_yet_is_a_candidate_until_it_is_read() {
    if pg_admin_url().is_none() {
        return;
    }
    let b = pg_backend().await.unwrap();
    let (_, _, mb) = acct(&b, "srch2").await;
    let m = mb.append(INBOX, mail("Carol <carol@z.test>", "me@srch2.test", "Quarterly"), Flags::empty()).await.unwrap();
    let work = mb.create_folder(None, "Work").await.unwrap();
    let copied = mb.copy_many(&[m.id], work).await.unwrap().copied;
    assert_eq!(mb.search_headers("quarterly", Some(work), None, 10).await.unwrap().len(), 1, "the copy is found");
    assert_eq!(copied.len(), 1);

    // Messages from before the search: no text. They are candidates of every search (the IMAP search then decides from the message), and a read gives them their text.
    sqlx::query(sqlx::AssertSqlSafe("UPDATE messages SET search_text = NULL")).execute(b.fx()).await.unwrap();
    assert_eq!(scalar(&b, "SELECT count(*) FROM messages WHERE search_text IS NULL").await, 2);
    assert!(mb.search_headers("quarterly", None, None, 10).await.unwrap().is_empty(), "not found by the database yet");
    assert_eq!(mb.header_candidates(INBOX, "zzz").await.unwrap().len(), 1, "but a candidate of anything");
    let waiting = b.mrepo.unindexed(10).await.unwrap();
    assert_eq!(waiting.len(), 2);
    for (_, _, id) in waiting {
        mb.index_for_search(id).await.unwrap();
    }
    assert!(b.mrepo.unindexed(10).await.unwrap().is_empty());
    assert_eq!(mb.search_headers("quarterly", None, None, 10).await.unwrap().len(), 2);
    assert!(mb.header_candidates(INBOX, "zzz").await.unwrap().is_empty(), "read: no longer a candidate of what it does not hold");
    assert_eq!(mb.header_candidates(INBOX, "carol@z").await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_trigram_index_is_the_way_a_part_of_a_word_is_looked_up() {
    if pg_admin_url().is_none() {
        return;
    }
    let b = pg_backend().await.unwrap();
    let (_, _, mb) = acct(&b, "srch3").await;
    mb.append(INBOX, mail("Dan <dan@w.test>", "me@srch3.test", "Report"), Flags::empty()).await.unwrap();
    // A table this small is read in full whatever the index: the planner is told not to, and the index must be the way the pattern can be served.
    let mut tx = b.fx().begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe("SET LOCAL enable_seqscan = off")).execute(&mut *tx).await.unwrap();
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe("EXPLAIN SELECT id FROM messages WHERE deleted_at IS NULL AND search_text LIKE '%repo%'")).fetch_all(&mut *tx).await.unwrap();
    assert!(plan.join("\n").contains("messages_search_trgm"), "{plan:#?}");
    tx.rollback().await.unwrap();
}
