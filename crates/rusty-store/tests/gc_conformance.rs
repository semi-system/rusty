//! GcRepo conformance on both backends: message purge, delivery/capability sweeps, blob row
//! collection with the database-clock grace, the zero_since invariant.
mod common;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use std::sync::Arc;

use bytes::Bytes;
use common::backends::*;
use rusty_core::{BlobHash, DeliveryId, Flags};
use rusty_store::Gc;

const HOUR: Duration = Duration::from_secs(3600);

fn hex_of(h: &BlobHash) -> String {
    h.as_str().to_owned()
}

/// An unreferenced blob: the file exists (fresh mtime) and the row has the given age.
async fn blob(b: &Backend, name: &str, zero_since: Option<i64>) -> BlobHash {
    let h = b.blobs.put(Bytes::from(format!("blob {name}"))).await.unwrap();
    insert_blob_row(b, h.as_str(), 10).await;
    if let Some(t) = zero_since {
        set_zero_since(b, h.as_str(), t).await;
    }
    h
}

#[tokio::test]
async fn grace_boundary_is_exact_at_the_cutoff() {
    for_each_backend(|b| async move {
        let n = b.name;
        let gc = b.gc();
        let now_secs = 1_000_000i64;
        let cutoff = now_secs - 3600;
        let at = blob(&b, "at", Some(cutoff)).await;
        let before = blob(&b, "before", Some(cutoff - 1)).await;
        let after = blob(&b, "after", Some(cutoff + 1)).await;
        let now = UNIX_EPOCH + Duration::from_secs(now_secs as u64);
        let rep = gc.collect_blobs_at(b.blobs.as_ref(), HOUR, now).await.unwrap();
        assert_eq!(rep.rows_deleted, 1, "{n}: {rep:?}");
        assert!(!blob_row_exists(&b, &hex_of(&before)).await, "{n} cutoff-1 goes");
        assert!(blob_row_exists(&b, &hex_of(&at)).await, "{n} cutoff stays");
        assert!(blob_row_exists(&b, &hex_of(&after)).await, "{n} cutoff+1 stays");
    })
    .await;
}

#[tokio::test]
async fn database_clock_path_uses_the_db_now() {
    for_each_backend(|b| async move {
        let n = b.name;
        let now = db_clock(&b).await;
        let old = blob(&b, "old", Some(now - 3601 - 5)).await;
        let young = blob(&b, "young", Some(now - 3500)).await;
        let rep = b.gc().collect_blobs(b.blobs.as_ref(), HOUR).await.unwrap();
        assert_eq!(rep.rows_deleted, 1, "{n}: {rep:?}");
        assert!(!blob_row_exists(&b, old.as_str()).await, "{n}");
        assert!(blob_row_exists(&b, young.as_str()).await, "{n}");
        // The minimum grace is enforced.
        let r = b.gc().collect_blobs(b.blobs.as_ref(), Duration::from_secs(3599)).await;
        assert!(matches!(r, Err(rusty_core::Error::Invalid(_))), "{n}");
    })
    .await;
}

/// The cutoff of ROWS follows the DATABASE clock: skewed by 5 h each way (inside the tolerated
/// quarter of a 24 h grace window) while rows are aged relative to the real time. A cutoff from
/// the process clock (now - 24 h) gives different answers in both directions: it would keep the
/// 20 h row when the database is ahead and delete the 27 h row when it is behind.
#[tokio::test]
async fn cutoff_follows_a_skewed_database_clock() {
    for (skew, expect, label) in [(5 * 3600i64, 2, "ahead"), (-5 * 3600, 0, "behind")] {
        for_each_backend(|b| async move {
            let n = b.name;
            let now = db_clock(&b).await;
            blob(&b, "27h", Some(now - 27 * 3600)).await;
            blob(&b, "20h", Some(now - 20 * 3600)).await;
            let gc = Gc::new(Arc::new(SkewedGc { inner: b.grepo.clone(), skew }));
            let rep = gc.collect_blobs(b.blobs.as_ref(), Duration::from_secs(24 * 3600)).await.unwrap();
            assert_eq!(rep.rows_deleted, expect, "{n} {label}: {rep:?}");
        })
        .await;
    }
}

#[tokio::test]
async fn row_deleted_file_removed_after_commit_and_orphans_handled() {
    for_each_backend(|b| async move {
        let n = b.name;
        let now = db_clock(&b).await;
        let gone = blob(&b, "gone", Some(now - 7200)).await;
        let kept = blob(&b, "kept", Some(now)).await;
        // A file with no row: removed only once older than the cutoff.
        let orphan = b.blobs.put(Bytes::from_static(b"orphan")).await.unwrap();
        let future = SystemTime::now() + Duration::from_secs(10 * 86400);
        let rep = b.gc().collect_blobs_at(b.blobs.as_ref(), HOUR, future).await.unwrap();
        assert_eq!(rep.rows_deleted, 2, "{n}: {rep:?}");
        // Everything is far older than the cutoff at `future`: rows and orphan files go.
        for h in [&gone, &kept, &orphan] {
            assert!(b.blobs.get(h).await.is_err(), "{n} file {h:?} removed");
        }
        // A fresh orphan within grace stays.
        let fresh = b.blobs.put(Bytes::from_static(b"fresh orphan")).await.unwrap();
        let rep = b.gc().collect_blobs(b.blobs.as_ref(), HOUR).await.unwrap();
        assert_eq!(rep.files_deleted, 0, "{n}: {rep:?}");
        assert!(b.blobs.get(&fresh).await.is_ok(), "{n}");
    })
    .await;
}

#[tokio::test]
async fn referenced_blob_is_never_deleted_even_with_a_corrupt_refcount() {
    for_each_backend(|b| async move {
        let n = b.name;
        let (_, _, mb) = acct(&b, "gcref").await;
        mb.append(INBOX, common::raw("held", None), Flags::default()).await.unwrap();
        // Content addressing: putting the same bytes again names the referenced blob.
        let h = b.blobs.put(common::raw("held", None)).await.unwrap();
        // Corrupt: the refcount says 0 and the grace is long over, but a message references it.
        run(&b, &format!("UPDATE blobs SET refcount = 0 WHERE hash = {}", hash_lit(&b, h.as_str()))).await;
        set_zero_since(&b, h.as_str(), 0).await;
        let future = SystemTime::now() + Duration::from_secs(10 * 86400);
        let rep = b.gc().collect_blobs_at(b.blobs.as_ref(), HOUR, future).await.unwrap();
        assert_eq!(rep.rows_deleted, 0, "{n}: {rep:?}");
        assert!(!rep.errors.is_empty(), "{n}: the failed delete is reported");
        assert!(blob_row_exists(&b, h.as_str()).await, "{n}");
        assert!(b.blobs.get(&h).await.is_ok(), "{n}: the file of a referenced blob stays");
    })
    .await;
}

#[tokio::test]
async fn zero_since_follows_the_refcount_on_both_backends() {
    for_each_backend(|b| async move {
        let n = b.name;
        let (_, _, mb) = acct(&b, "zs").await;
        let m = mb.append(INBOX, common::raw("zs", None), Flags::default()).await.unwrap();
        assert_eq!(scalar(&b, "SELECT count(*) FROM blobs WHERE zero_since IS NOT NULL").await, 0, "{n}");
        mb.expunge_many_at(&[m.id], 100).await.unwrap();
        assert_eq!(mb.purge_deleted(i64::MAX).await.unwrap(), 1, "{n}");
        let lo = db_clock(&b).await;
        let z = scalar(&b, "SELECT zero_since FROM blobs").await;
        assert!((lo - 2..=lo + 2).contains(&z), "{n}: zero_since {z} is the DB clock {lo}");
        // Referencing it again clears it.
        mb.append(INBOX, common::raw("zs", None), Flags::default()).await.unwrap();
        assert_eq!(scalar(&b, "SELECT count(*) FROM blobs WHERE zero_since IS NOT NULL").await, 0, "{n}");
    })
    .await;
}

#[tokio::test]
async fn purge_deleted_keeps_young_and_delivered_messages_and_batches() {
    for_each_backend(|b| async move {
        let n = b.name;
        let (_, _, mb) = acct(&b, "pd").await;
        let gc = b.gc();
        let old = mb.append(INBOX, common::raw("old", None), Flags::default()).await.unwrap();
        let young = mb.append(INBOX, common::raw("young", None), Flags::default()).await.unwrap();
        let live = mb.append(INBOX, common::raw("live", None), Flags::default()).await.unwrap();
        let held = mb
            .deliver_at(INBOX, common::raw("held", None), Flags::default(), DeliveryId([9; 32]), 5)
            .await
            .unwrap();
        let held_id = match held {
            rusty_store::DeliverOutcome::Created(r) | rusty_store::DeliverOutcome::Duplicate(r) => r.id,
        };
        mb.expunge_many_at(&[old.id], 100).await.unwrap();
        mb.expunge_many_at(&[young.id], 5000).await.unwrap();
        mb.expunge_many_at(&[held_id], 100).await.unwrap();
        assert_eq!(gc.purge_deleted(1000).await.unwrap(), 1, "{n}: only the old, undelivered one");
        let _ = live;
        assert_eq!(scalar(&b, "SELECT count(*) FROM messages").await, 3, "{n}");
        // After the delivery row is swept the held message goes too.
        assert_eq!(gc.purge_deliveries_at(1_000_000, 86_400).await.unwrap(), 1, "{n}");
        assert_eq!(gc.purge_deleted(1000).await.unwrap(), 1, "{n}");
        // Across mailboxes and more than one batch.
        let (dom, _, _) = acct(&b, "pd3").await;
        let mb2 = acct_in(&b, dom, "second").await;
        for (m, count) in [(&mb, 600usize), (&mb, 401), (&mb2, 5)] {
            let raws: Vec<_> = (0..count).map(|i| common::raw(&format!("bulk{count}-{i}"), None)).collect();
            let refs = m.append_many(INBOX, raws, Flags::default()).await.unwrap();
            for chunk in refs.chunks(500) {
                let ids: Vec<_> = chunk.iter().map(|r| r.id).collect();
                m.expunge_many_at(&ids, 1).await.unwrap();
            }
        }
        assert_eq!(gc.purge_deleted(1000).await.unwrap(), 1006, "{n}");
    })
    .await;
}

#[tokio::test]
async fn purge_deliveries_and_capabilities_are_swept_by_age() {
    for_each_backend(|b| async move {
        let n = b.name;
        let gc = b.gc();
        let (_, _, mb) = acct(&b, "sw").await;
        for (i, t) in [(1u8, 10i64), (2, 100_000)] {
            mb.deliver_at(INBOX, common::raw(&format!("d{i}"), None), Flags::default(), DeliveryId([i; 32]), t)
                .await
                .unwrap();
        }
        assert_eq!(gc.purge_deliveries(50_000).await.unwrap(), 1, "{n}");
        assert_eq!(scalar(&b, "SELECT count(*) FROM deliveries").await, 1, "{n}");
        // The DB-clock default drops the old row (created_at 100000) but keeps a fresh one.
        mb.deliver(INBOX, common::raw("fresh", None), Flags::default(), DeliveryId([3; 32])).await.unwrap();
        assert_eq!(gc.purge_deliveries_default().await.unwrap(), 1, "{n}");
        assert_eq!(scalar(&b, "SELECT count(*) FROM deliveries").await, 1, "{n} fresh row kept");
    })
    .await;
}

/// Review PG5 I4: the delete re-checks, under its lock, that each row is still unreferenced
/// AND past the cutoff. The listing step filters by the cutoff too, so the boundary has to be
/// driven at `delete_blob_rows` itself: a row at `cutoff` or after it stays, one before goes.
#[tokio::test]
async fn delete_blob_rows_rechecks_the_cutoff_itself() {
    for_each_backend(|b| async move {
        let n = b.name;
        let cutoff = 1_000_000i64;
        let before = blob(&b, "before", Some(cutoff - 1)).await;
        let at = blob(&b, "at", Some(cutoff)).await;
        let after = blob(&b, "after", Some(cutoff + 1)).await;
        let all = [at.clone(), after.clone(), before.clone()];
        let gone = b.grepo.delete_blob_rows(rusty_store::PLATFORM_STORE, &all, cutoff).await.unwrap();
        assert_eq!(gone, vec![before.clone()], "{n}: only cutoff-1 is deleted");
        assert!(!blob_row_exists(&b, before.as_str()).await, "{n}");
        assert!(blob_row_exists(&b, at.as_str()).await, "{n}: zero_since = cutoff stays");
        assert!(blob_row_exists(&b, after.as_str()).await, "{n}: zero_since = cutoff+1 stays");
        // The same call one second later takes the boundary row.
        let gone = b.grepo.delete_blob_rows(rusty_store::PLATFORM_STORE, &all, cutoff + 1).await.unwrap();
        assert_eq!(gone, vec![at.clone()], "{n}: the row at the old cutoff goes once past it");
        assert!(blob_row_exists(&b, after.as_str()).await, "{n}");
    })
    .await;
}

/// Review PG5 I4: a candidate listed while it was past the grace window, then referenced and
/// released again (which stamps a fresh `zero_since`), must NOT be deleted by the batch that
/// still holds the stale listing.
#[tokio::test]
async fn a_candidate_rereferenced_and_released_after_listing_is_not_deleted() {
    for_each_backend(|b| async move {
        let n = b.name;
        let now = db_clock(&b).await;
        let cutoff = now - 3600;
        let h = blob(&b, "relisted", Some(now - 7200)).await;
        let listed = b.grepo.blob_candidates(rusty_store::PLATFORM_STORE, cutoff, None, 10).await.unwrap();
        assert_eq!(listed, vec![h.clone()], "{n}: listed as a candidate");
        // Another session appends a message with this content and expunges and purges it again.
        let lit = hash_lit(&b, h.as_str());
        run(&b, &format!("UPDATE blobs SET refcount = 1 WHERE hash = {lit}")).await;
        run(&b, &format!("UPDATE blobs SET refcount = 0 WHERE hash = {lit}")).await;
        let gone = b.grepo.delete_blob_rows(rusty_store::PLATFORM_STORE, &listed, cutoff).await.unwrap();
        assert!(gone.is_empty(), "{n}: unreferenced for less than the grace window: {gone:?}");
        assert!(blob_row_exists(&b, h.as_str()).await, "{n}");
        // Still referenced: stays as well.
        run(&b, &format!("UPDATE blobs SET refcount = 1 WHERE hash = {lit}")).await;
        let gone = b.grepo.delete_blob_rows(rusty_store::PLATFORM_STORE, &listed, i64::MAX).await.unwrap();
        assert!(gone.is_empty(), "{n}: referenced");
    })
    .await;
}

/// Backdate a blob file's mtime (the OS stamps it; the test plays the clock).
fn age_file(b: &Backend, h: &BlobHash, secs: u64) {
    let name = h.as_str();
    let root = b._tmp.path().join("blobs");
    let mut found = None;
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == name) {
                found = Some(p);
            }
        }
    }
    let f = std::fs::File::options().write(true).open(found.expect("blob file")).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
}

/// Review PG5 I2: the reproduction. The database clock runs two hours ahead of the file-system
/// clock; an in-flight append has just `put` its file (fresh mtime) and not yet inserted its
/// row. GC with a one-hour grace used to take the database cutoff as the file cutoff and delete
/// the file. It must refuse to run when the clocks disagree by more than a quarter of the
/// grace window, and the file must survive.
#[tokio::test]
async fn gc_refuses_to_run_when_database_and_file_clocks_disagree() {
    for_each_backend(|b| async move {
        let n = b.name;
        let in_flight = b.blobs.put(Bytes::from_static(b"in-flight append")).await.unwrap();
        for (skew, grace) in [(7200i64, HOUR), (-7200, HOUR), (3601, Duration::from_secs(4 * 3600 - 1))] {
            let gc = Gc::new(Arc::new(SkewedGc { inner: b.grepo.clone(), skew }));
            let r = gc.collect_blobs(b.blobs.as_ref(), grace).await;
            assert!(r.is_err(), "{n}: skew {skew}s with grace {grace:?} must be refused: {r:?}");
            assert!(b.blobs.get(&in_flight).await.is_ok(), "{n}: the in-flight file must survive");
        }
        // Within a quarter of the grace window the run goes ahead and still keeps the file.
        let gc = Gc::new(Arc::new(SkewedGc { inner: b.grepo.clone(), skew: 600 }));
        let rep = gc.collect_blobs(b.blobs.as_ref(), HOUR).await.unwrap();
        assert_eq!(rep.files_deleted, 0, "{n}: {rep:?}");
        assert!(b.blobs.get(&in_flight).await.is_ok(), "{n}");
    })
    .await;
}

/// Review PG5 I2: inside the tolerated skew the file cutoff is `min(db_cutoff, fs_now - grace)`:
/// with the database clock ahead, a file younger than the grace window by the file system's own
/// clock is kept even though the database cutoff would already cover it. Rows follow the
/// database cutoff.
#[tokio::test]
async fn a_file_is_judged_by_the_file_system_clock_when_the_database_runs_ahead() {
    for_each_backend(|b| async move {
        let n = b.name;
        let day = Duration::from_secs(24 * 3600);
        let db = db_clock(&b).await;
        // Row 25 h old (real time): past the grace window on every clock. File: 23 h old by the
        // file-system clock, i.e. inside the 24 h grace window.
        let h = blob(&b, "skewed", Some(db - 25 * 3600)).await;
        age_file(&b, &h, 23 * 3600);
        // The database runs 5 h ahead (< grace / 4 = 6 h): its cutoff is now - 19 h, so the file
        // (now - 23 h) is "old enough" by the database cutoff alone.
        let gc = Gc::new(Arc::new(SkewedGc { inner: b.grepo.clone(), skew: 5 * 3600 }));
        let rep = gc.collect_blobs(b.blobs.as_ref(), day).await.unwrap();
        assert_eq!(rep.rows_deleted, 1, "{n}: the row is past the database cutoff: {rep:?}");
        assert_eq!(rep.files_deleted, 0, "{n}: the file is inside the grace window by its own clock: {rep:?}");
        assert!(b.blobs.get(&h).await.is_ok(), "{n}");
        // The orphan phase leaves it alone too (it is judged by the same cutoff).
        let rep = gc.collect_blobs(b.blobs.as_ref(), day).await.unwrap();
        assert_eq!(rep.files_deleted, 0, "{n}: {rep:?}");
        assert!(b.blobs.get(&h).await.is_ok(), "{n}");
    })
    .await;
}

/// Review PG5 M-i: `GcReport::errors` is meant to be shown to operators and, one day, to an API.
/// A failed row delete (here the RESTRICT foreign key of a blob whose refcount was corrupted)
/// must report fixed text and at most the SQLSTATE class, never the server's message (which
/// names the table, constraint and key bytes).
#[tokio::test]
async fn gc_report_errors_carry_no_database_detail() {
    for_each_backend(|b| async move {
        let n = b.name;
        let (_, _, mb) = acct(&b, "gcdetail").await;
        mb.append(INBOX, common::raw("held", None), Flags::default()).await.unwrap();
        let h = b.blobs.put(common::raw("held", None)).await.unwrap();
        run(&b, &format!("UPDATE blobs SET refcount = 0 WHERE hash = {}", hash_lit(&b, h.as_str()))).await;
        set_zero_since(&b, h.as_str(), 0).await;
        let future = SystemTime::now() + Duration::from_secs(10 * 86400);
        let rep = b.gc().collect_blobs_at(b.blobs.as_ref(), HOUR, future).await.unwrap();
        assert!(!rep.errors.is_empty(), "{n}: the failed delete is reported");
        for e in &rep.errors {
            for leak in ["violates", "Key (", "messages", "_fkey", "\\x", "DETAIL", "table"] {
                assert!(!e.contains(leak), "{n}: report error leaks database detail ({leak:?}): {e}");
            }
            assert!(e.contains(h.as_str()), "{n}: names the blob: {e}");
        }
        // KNOWN_DIFFS D2: the same corrupted-refcount delete is a Conflict with the fixed text on
        // Postgres (SQLSTATE 23001 mapped by map_db_error) and the SQLite foreign-key failure text on
        // SQLite; neither names the table, constraint or key.
        if n == "postgres" {
            assert!(
                rep.errors[0].contains("referenced row missing or still in use"),
                "{n}: {}",
                rep.errors[0]
            );
        } else {
            assert!(rep.errors[0].contains("FOREIGN KEY constraint failed"), "{n}: {}", rep.errors[0]);
        }
    })
    .await;
}

// ------------------------------------------------------------------------------------------------ verify_blobs

/// A blob that something references (`refcount = 1`): the row, and the file when `with_file`.
async fn referenced(b: &Backend, name: &str, with_file: bool) -> BlobHash {
    let bytes = Bytes::from(format!("referenced {name}"));
    let h = BlobHash::of(&bytes);
    if with_file {
        b.blobs.put(bytes).await.unwrap();
    }
    insert_blob_row(b, h.as_str(), 10).await;
    run(b, &format!("UPDATE blobs SET refcount = 1, zero_since = NULL WHERE hash = {}", hash_lit(b, h.as_str()))).await;
    h
}

#[tokio::test]
async fn verify_finds_every_referenced_blob_and_counts_the_files_nothing_references() {
    for_each_backend(|b| async move {
        let n = b.name;
        for i in 0..3 {
            referenced(&b, &format!("ok{i}"), true).await;
        }
        b.blobs.put(Bytes::from("an orphan file")).await.unwrap();
        let r = b.gc().verify_blobs(b.blobs.as_ref()).await.unwrap();
        assert_eq!((r.referenced, r.stored, r.unreferenced_files, r.missing_total), (3, 4, 1, 0), "{n}: {r:?}");
        assert!(r.is_clean(), "{n}");
    })
    .await;
}

#[tokio::test]
async fn verify_reports_a_referenced_blob_whose_file_is_gone_and_ignores_unreferenced_rows() {
    for_each_backend(|b| async move {
        let n = b.name;
        referenced(&b, "kept", true).await;
        let lost = referenced(&b, "lost", true).await;
        // The file of one referenced blob disappears (a restore without its blobs, a damaged volume).
        assert!(b.blobs.delete_if_older(&lost, SystemTime::now() + HOUR).await.unwrap(), "{n}");
        // A row nothing references and with no file is garbage waiting for the GC: not a loss.
        let garbage = BlobHash::of(b"garbage");
        insert_blob_row(&b, garbage.as_str(), 7).await;
        let r = b.gc().verify_blobs(b.blobs.as_ref()).await.unwrap();
        assert_eq!((r.referenced, r.missing_total), (2, 1), "{n}: {r:?}");
        assert_eq!(r.missing, vec![lost.as_str().to_owned()], "{n}");
        assert!(!r.is_clean(), "{n}");
    })
    .await;
}

#[tokio::test]
async fn verify_counts_every_missing_blob_and_lists_only_the_first_hundred() {
    for_each_backend(|b| async move {
        let n = b.name;
        for i in 0..130 {
            referenced(&b, &format!("gone{i}"), false).await;
        }
        let r = b.gc().verify_blobs(b.blobs.as_ref()).await.unwrap();
        assert_eq!((r.missing_total, r.missing.len()), (130, rusty_store::MAX_VERIFY_LISTED), "{n}");
        let mut sorted = r.missing.clone();
        sorted.dedup();
        assert_eq!(sorted.len(), r.missing.len(), "{n}: no hash twice");
    })
    .await;
}

#[tokio::test]
async fn verify_changes_nothing() {
    for_each_backend(|b| async move {
        let n = b.name;
        let kept = referenced(&b, "kept", true).await;
        let _ = referenced(&b, "lost", false).await;
        b.blobs.put(Bytes::from("orphan")).await.unwrap();
        let before = (b.blobs.list().await.unwrap().len(), scalar(&b, "SELECT count(*) FROM blobs").await);
        b.gc().verify_blobs(b.blobs.as_ref()).await.unwrap();
        let after = (b.blobs.list().await.unwrap().len(), scalar(&b, "SELECT count(*) FROM blobs").await);
        assert_eq!(before, after, "{n}: a read only");
        assert!(b.blobs.get(&kept).await.is_ok(), "{n}");
    })
    .await;
}

#[tokio::test]
async fn a_search_finds_by_text_account_and_date_and_never_the_deleted() {
    use rusty_store::SearchCriteria;
    for_each_backend(|b| async move {
        let n = b.name;
        let (dom, acc, mb) = acct(&b, "srch").await;
        let other = acct_in(&b, dom, "second").await;
        for (m, subject, at) in [(&mb, "Quarterly report", 1000i64), (&mb, "Lunch plans", 2000), (&other, "QUARTERLY numbers", 3000), (&mb, "100%_sure", 4000)] {
            m.append(INBOX, common::raw(subject, None), Flags::default()).await.unwrap();
            execute(&b, "UPDATE messages SET internal_date = ? WHERE subject = ?", &[Bind::I(at), Bind::S(subject)]).await;
        }
        let repo = b.sorepo.clone();
        let by = |c: SearchCriteria| {
            let repo = repo.clone();
            async move { repo.run(&c, 10).await.unwrap() }
        };
        let q = by(SearchCriteria { subject_text: Some("quarterly".into()), ..Default::default() }).await;
        assert_eq!(q.iter().map(|f| f.at).collect::<Vec<_>>(), vec![3000, 1000], "{n}: case does not matter, newest first, both accounts");
        let address = text(&b, &format!("SELECT a.local_part || '@' || d.name FROM accounts a JOIN domains d ON d.id = a.domain_id WHERE a.id = {}", acc.0)).await;
        let own = by(SearchCriteria { subject_text: Some("quarterly".into()), account: Some(address), ..Default::default() }).await;
        assert_eq!(own.len(), 1, "{n}: narrowed to one account");
        assert_eq!(own[0].folder, "Inbox", "{n}");
        // Wildcards mean themselves.
        assert_eq!(by(SearchCriteria { subject_text: Some("100%_".into()), ..Default::default() }).await.len(), 1, "{n}: % and _ are not wildcards");
        assert_eq!(by(SearchCriteria { subject_text: Some("_".into()), ..Default::default() }).await.len(), 1, "{n}: a lone _ matches only a subject that has one");
        // A date range, and a deleted message is not found.
        assert_eq!(by(SearchCriteria { since: Some(1500), until: Some(3500), ..Default::default() }).await.len(), 2, "{n}");
        execute(&b, "UPDATE messages SET deleted_at = 1 WHERE internal_date = 3000", &[]).await;
        assert_eq!(by(SearchCriteria { subject_text: Some("quarterly".into()), ..Default::default() }).await.len(), 1, "{n}: expunged mail is not found");
    })
    .await;
}

#[tokio::test]
async fn retention_rules_expunge_what_they_make_due_through_the_layers_and_nothing_else() {
    for_each_backend(|b| async move {
        let n = b.name;
        let spam = rusty_core::FolderId(5);
        let now = 100_000_000i64;
        let day = 86_400i64;
        let (dom, acc, mb) = acct(&b, "rt").await;
        // Four messages, aged: the rules are the domain's `retention_days` (a year, any folder) and the account's own `spam_retention_days` (30 days, the Spam folder).
        let mut ids = Vec::new();
        for (folder, name, age_days) in [(INBOX, "inbox-old", 400), (INBOX, "inbox-mid", 100), (spam, "spam-old", 40), (spam, "spam-new", 10)] {
            let r = mb.append(folder, common::raw(name, None), Flags::default()).await.unwrap();
            execute(&b, "UPDATE messages SET internal_date = ? WHERE id = ?", &[Bind::I(now - age_days * day), Bind::I(r.id.0)]).await;
            ids.push(r.id.0);
        }
        execute(&b, "UPDATE domains SET config = '{\"retention_days\": 365}' WHERE id = ?", &[Bind::I(dom.0)]).await;
        execute(&b, "UPDATE accounts SET config = '{\"spam_retention_days\": 30}' WHERE id = ?", &[Bind::I(acc.0)]).await;
        // Another account of the domain with no rule of its own, and one whose rule is not a number: neither may lose a message to the account above, and the second must not break the pass.
        let other = acct_in(&b, dom, "plain").await;
        let r = other.append(INBOX, common::raw("plain-old", None), Flags::default()).await.unwrap();
        execute(&b, "UPDATE messages SET internal_date = ? WHERE id = ?", &[Bind::I(now - 500 * day), Bind::I(r.id.0)]).await;
        let gc = b.gc();
        assert_eq!(gc.expunge_by_retention(now, 5).await.unwrap(), 3, "{n}: the old inbox message, the old spam, and the other account's message past the domain's year");
        let gone = scalars(&b, &format!("SELECT id FROM messages WHERE deleted_at IS NOT NULL AND mailbox_id = (SELECT id FROM mailboxes WHERE account_id = {}) ORDER BY id", acc.0)).await;
        assert_eq!(gone, vec![ids[0], ids[2]], "{n}: only what a rule made due");
        assert_eq!(scalar(&b, "SELECT count(*) FROM messages WHERE deleted_at IS NOT NULL").await, 3, "{n}: and the other account's message past the domain's year");
        // A second pass has nothing left to do, and a message that is not due stays.
        assert_eq!(gc.expunge_by_retention(now, 5).await.unwrap(), 0, "{n}");
        // A rule that is not a number is no rule.
        execute(&b, "UPDATE accounts SET config = '{\"retention_days\": \"abc\", \"spam_retention_days\": \"x\"}' WHERE id = ?", &[Bind::I(acc.0)]).await;
        execute(&b, "UPDATE domains SET config = '{}' WHERE id = ?", &[Bind::I(dom.0)]).await;
        assert_eq!(gc.expunge_by_retention(now, 5).await.unwrap(), 0, "{n}: no rule, nothing due");
    })
    .await;
}

#[tokio::test]
async fn the_change_log_keeps_only_the_latest_changes_of_each_mailbox() {
    for_each_backend(|b| async move {
        let n = b.name;
        let gc = b.gc();
        let (_, _, mb) = acct(&b, "cl").await;
        for i in 0..4u8 {
            mb.deliver_at(INBOX, common::raw(&format!("c{i}"), None), Flags::default(), DeliveryId([i; 32]), 10).await.unwrap();
        }
        let before = scalar(&b, "SELECT count(*) FROM change_log").await;
        assert!(before >= 4, "{n}");
        assert_eq!(gc.purge_change_log(1_000_000).await.unwrap(), 0, "{n}: nothing is that far behind");
        let latest = mb.latest_change_seq().await.unwrap();
        assert_eq!(gc.purge_change_log(2).await.unwrap(), u64::try_from(before - 2).unwrap(), "{n}");
        assert_eq!(scalar(&b, "SELECT count(*) FROM change_log").await, 2, "{n}");
        // What is left is the newest two, and a reader behind them finds a gap: the first change is not the next one.
        let page = mb.changes_since(0, 10).await.unwrap();
        assert_eq!(page.changes.iter().map(|c| c.seq).collect::<Vec<_>>(), vec![latest - 1, latest], "{n}");
    })
    .await;
}

/// A store that, the first time the collector deletes, lets a delivery of the same bytes come first (its row and file are made) and then deletes the file anyway, as a store whose age test and delete are two steps can.
struct Racy {
    inner: Arc<dyn rusty_store::BlobStore>,
    mailbox: rusty_store::Mailbox,
    once: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl rusty_store::BlobStore for Racy {
    async fn put(&self, b: Bytes) -> Result<BlobHash, rusty_core::Error> {
        self.inner.put(b).await
    }
    async fn get(&self, h: &BlobHash) -> Result<Bytes, rusty_core::Error> {
        self.inner.get(h).await
    }
    async fn list_shard(&self, s: u8) -> Result<Vec<rusty_store::BlobEntry>, rusty_core::Error> {
        self.inner.list_shard(s).await
    }
    async fn delete_if_older(&self, h: &BlobHash, cutoff: SystemTime) -> Result<bool, rusty_core::Error> {
        if !self.once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.mailbox.append(rusty_core::FolderId(1), common::raw("gc-race", None), Flags::default()).await.unwrap();
            return self.inner.delete_if_older(h, cutoff + Duration::from_secs(10 * 86_400)).await;
        }
        self.inner.delete_if_older(h, cutoff).await
    }
    async fn sweep_temp_before(&self, c: SystemTime) -> Result<u64, rusty_core::Error> {
        self.inner.sweep_temp_before(c).await
    }
    async fn heal_quarantine(&self, c: SystemTime) -> Result<rusty_store::HealReport, rusty_core::Error> {
        self.inner.heal_quarantine(c).await
    }
    async fn try_lock_gc(&self) -> Result<rusty_store::GcLock, rusty_core::Error> {
        self.inner.try_lock_gc().await
    }
    fn fs_now(&self) -> SystemTime {
        self.inner.fs_now()
    }
}

#[tokio::test]
async fn a_file_a_delivery_put_again_during_the_collection_is_written_back() {
    for_each_backend(|b| async move {
        let n = b.name;
        let (_, _, mb) = acct(&b, "gcrace").await;
        let m = mb.append(INBOX, common::raw("gc-race", None), Flags::default()).await.unwrap();
        mb.expunge_many_at(&[m.id], 100).await.unwrap();
        assert_eq!(mb.purge_deleted(i64::MAX).await.unwrap(), 1, "{n}");
        let racy = Racy { inner: b.blobs.clone(), mailbox: mb.clone(), once: Default::default() };
        let future = SystemTime::now() + Duration::from_secs(10 * 86_400);
        b.gc().collect_blobs_at(&racy, Duration::from_secs(3600), future).await.unwrap();
        let again = scalar(&b, "SELECT count(*) FROM blobs").await;
        assert_eq!(again, 1, "{n}: the new delivery has its row");
        let r = mb.get_raw_ref(mb.list_folder(INBOX, 0, 10).await.unwrap()[0].id).await.unwrap();
        assert_eq!(b.blobs.get(&r.blob).await.expect("the file is still there").as_ref(), common::raw("gc-race", None).as_ref(), "{n}");
    })
    .await;
}
