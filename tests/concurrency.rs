//! Snapshot isolation (FR-5): consistent snapshots, readers never block the writer,
//! first-committer-wins, a second writer is aborted, vacuum respects open snapshots.

mod common;
use common::*;
use rdb::db::{Database, Options};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn setup(name: &str, timeout_ms: u64) -> (Database, std::path::PathBuf) {
    let path = tmp(name);
    let db = Database::open_with(&path, Options { busy_timeout: Duration::from_millis(timeout_ms), ..Options::default() }).unwrap();
    (db, path)
}

#[test]
fn reader_keeps_its_snapshot_while_the_writer_commits() {
    let (db, path) = setup("si_snapshot", 0);
    let (mut w, mut r) = (db.connect(), db.connect());
    exec(&mut w, "CREATE TABLE acct (id INTEGER PRIMARY KEY, bal INTEGER)");
    exec(&mut w, "INSERT INTO acct VALUES (1, 100), (2, 100)");
    exec(&mut r, "BEGIN");
    assert_eq!(q(&mut r, "SELECT SUM(bal) FROM acct"), vec!["200"]);
    // the writer commits several changes while the reader's snapshot is open (never blocked)
    exec(&mut w, "UPDATE acct SET bal = bal - 50 WHERE id = 1");
    exec(&mut w, "UPDATE acct SET bal = bal + 50 WHERE id = 2");
    exec(&mut w, "INSERT INTO acct VALUES (3, 1000)");
    exec(&mut w, "DELETE FROM acct WHERE id = 2");
    // repeatable read, no phantoms, no dirty/committed-later data
    assert_eq!(q(&mut r, "SELECT SUM(bal) FROM acct"), vec!["200"]);
    assert_eq!(q(&mut r, "SELECT id, bal FROM acct ORDER BY id"), vec!["1|100", "2|100"]);
    assert_eq!(q(&mut r, "SELECT COUNT(*) FROM acct WHERE bal > 500"), vec!["0"]);
    assert_eq!(q(&mut r, "SELECT bal FROM acct WHERE id = 2"), vec!["100"]);
    exec(&mut r, "COMMIT");
    // a new snapshot sees everything
    assert_eq!(q(&mut r, "SELECT id, bal FROM acct ORDER BY id"), vec!["1|50", "3|1000"]);
    cleanup(&path);
}

#[test]
fn uncommitted_changes_are_invisible_and_vanish_on_rollback() {
    let (db, path) = setup("si_dirty", 0);
    let (mut w, mut r) = (db.connect(), db.connect());
    exec(&mut w, "CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)");
    exec(&mut w, "INSERT INTO t VALUES (1, 1)");
    exec(&mut w, "BEGIN");
    exec(&mut w, "INSERT INTO t VALUES (2, 2)");
    exec(&mut w, "UPDATE t SET v = 99 WHERE id = 1");
    assert_eq!(q(&mut w, "SELECT id, v FROM t ORDER BY id"), vec!["1|99", "2|2"]); // writer sees its own work
    assert_eq!(q(&mut r, "SELECT id, v FROM t ORDER BY id"), vec!["1|1"]); // nobody else does
    exec(&mut w, "ROLLBACK");
    assert_eq!(q(&mut r, "SELECT id, v FROM t ORDER BY id"), vec!["1|1"]);
    cleanup(&path);
}

#[test]
fn second_writer_is_aborted_when_the_first_holds_the_slot() {
    let (db, path) = setup("si_two_writers", 0);
    let (mut a, mut b) = (db.connect(), db.connect());
    exec(&mut a, "CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)");
    exec(&mut a, "BEGIN");
    exec(&mut a, "INSERT INTO t VALUES (1, 1)");
    exec(&mut b, "BEGIN");
    let e = err(&mut b, "INSERT INTO t VALUES (2, 2)");
    assert!(e.contains("conflict") && e.contains("another write transaction"), "{e}");
    assert!(!b.in_transaction(), "the aborted writer's transaction is gone");
    exec(&mut a, "COMMIT");
    exec(&mut b, "INSERT INTO t VALUES (2, 2)"); // the slot is free again
    assert_eq!(q(&mut b, "SELECT id FROM t ORDER BY id"), vec!["1", "2"]);
    cleanup(&path);
}

#[test]
fn a_waiting_writer_gets_the_slot_when_the_first_commits() {
    let (db, path) = setup("si_wait", 10_000);
    let mut a = db.connect();
    exec(&mut a, "CREATE TABLE t (id INTEGER PRIMARY KEY)");
    exec(&mut a, "BEGIN");
    exec(&mut a, "INSERT INTO t VALUES (1)");
    let db2 = db.clone();
    let h = std::thread::spawn(move || {
        let mut b = db2.connect();
        b.execute("INSERT INTO t VALUES (2)").unwrap(); // blocks until `a` finishes
    });
    std::thread::sleep(Duration::from_millis(150));
    exec(&mut a, "COMMIT");
    h.join().unwrap();
    assert_eq!(q(&mut a, "SELECT COUNT(*) FROM t"), vec!["2"]);
    cleanup(&path);
}

#[test]
fn write_write_conflict_first_committer_wins() {
    let (db, path) = setup("si_ww", 0);
    let (mut a, mut b) = (db.connect(), db.connect());
    exec(&mut a, "CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)");
    exec(&mut a, "INSERT INTO t VALUES (1, 10), (2, 20)");
    exec(&mut a, "BEGIN");
    assert_eq!(q(&mut a, "SELECT v FROM t WHERE id = 1"), vec!["10"]); // a's snapshot is taken
    exec(&mut b, "UPDATE t SET v = 11 WHERE id = 1"); // b commits first
    let e = err(&mut a, "UPDATE t SET v = 12 WHERE id = 1");
    assert!(e.contains("conflict"), "{e}");
    assert!(!a.in_transaction());
    assert_eq!(q(&mut a, "SELECT v FROM t WHERE id = 1"), vec!["11"]);
    // updating a different row from an old snapshot is fine
    exec(&mut a, "BEGIN");
    assert_eq!(q(&mut a, "SELECT v FROM t WHERE id = 2"), vec!["20"]);
    exec(&mut b, "UPDATE t SET v = 111 WHERE id = 1");
    exec(&mut a, "UPDATE t SET v = 22 WHERE id = 2");
    exec(&mut a, "COMMIT");
    assert_eq!(q(&mut a, "SELECT id, v FROM t ORDER BY id"), vec!["1|111", "2|22"]);
    // deleting a row someone else changed also conflicts
    exec(&mut a, "BEGIN");
    q(&mut a, "SELECT * FROM t");
    exec(&mut b, "UPDATE t SET v = 0 WHERE id = 2");
    assert!(err(&mut a, "DELETE FROM t WHERE id = 2").contains("conflict"));
    cleanup(&path);
}

#[test]
fn snapshot_isolation_allows_write_skew() {
    // the documented anomaly: two transactions read overlapping data and write disjoint rows
    let (db, path) = setup("si_skew", 0);
    let (mut a, mut b) = (db.connect(), db.connect());
    exec(&mut a, "CREATE TABLE doctors (id INTEGER PRIMARY KEY, oncall INTEGER)");
    exec(&mut a, "INSERT INTO doctors VALUES (1, 1), (2, 1)");
    exec(&mut a, "BEGIN");
    exec(&mut b, "BEGIN");
    assert_eq!(q(&mut a, "SELECT SUM(oncall) FROM doctors"), vec!["2"]);
    assert_eq!(q(&mut b, "SELECT SUM(oncall) FROM doctors"), vec!["2"]);
    exec(&mut a, "UPDATE doctors SET oncall = 0 WHERE id = 1"); // both believe someone else stays on call
    exec(&mut a, "COMMIT");
    exec(&mut b, "UPDATE doctors SET oncall = 0 WHERE id = 2");
    exec(&mut b, "COMMIT");
    assert_eq!(q(&mut a, "SELECT SUM(oncall) FROM doctors"), vec!["0"], "write skew: allowed under snapshot isolation");
    cleanup(&path);
}

#[test]
fn no_reader_ever_sees_a_partial_transaction() {
    // money moves between accounts; every snapshot must see the constant total
    let (db, path) = setup("si_stress", 30_000);
    {
        let mut c = db.connect();
        exec(&mut c, "CREATE TABLE acct (id INTEGER PRIMARY KEY, bal INTEGER)");
        exec(&mut c, "CREATE INDEX acct_bal ON acct (bal)");
        exec(&mut c, "BEGIN");
        for i in 0..50 {
            exec(&mut c, &format!("INSERT INTO acct VALUES ({i}, 1000)"));
        }
        exec(&mut c, "COMMIT");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let violations = Arc::new(AtomicU64::new(0));
    let reads = Arc::new(AtomicU64::new(0));
    let commits = Arc::new(AtomicU64::new(0));
    let mut hs = vec![];
    for t in 0..2u64 {
        let (db, stop, commits) = (db.clone(), stop.clone(), commits.clone());
        hs.push(std::thread::spawn(move || {
            let mut c = db.connect();
            let mut rng = rdb::rng::Rng::new(t + 1);
            while !stop.load(Ordering::Relaxed) {
                let (a, b) = (rng.below(50), rng.below(50));
                if a == b {
                    continue;
                }
                let amt = 1 + rng.below(100);
                if c.execute("BEGIN").is_err() {
                    continue;
                }
                let r = c
                    .execute(&format!("UPDATE acct SET bal = bal - {amt} WHERE id = {a}"))
                    .and_then(|_| c.execute(&format!("UPDATE acct SET bal = bal + {amt} WHERE id = {b}")))
                    .and_then(|_| c.execute("COMMIT"));
                match r {
                    Ok(_) => {
                        commits.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => {
                        let _ = c.execute("ROLLBACK");
                    }
                }
            }
        }));
    }
    for _ in 0..4 {
        let (db, stop, violations, reads) = (db.clone(), stop.clone(), violations.clone(), reads.clone());
        hs.push(std::thread::spawn(move || {
            let mut c = db.connect();
            while !stop.load(Ordering::Relaxed) {
                // autocommit snapshot and an explicit multi-statement snapshot
                let r = c.execute("SELECT SUM(bal), COUNT(*) FROM acct").unwrap();
                if r.render_rows() != vec!["50000|50"] {
                    if violations.fetch_add(1, Ordering::Relaxed) < 5 {
                        eprintln!("VIOLATION autocommit scan: {:?}", r.render_rows());
                    }
                }
                c.execute("BEGIN").unwrap();
                let s1 = c.execute("SELECT SUM(bal) FROM acct").unwrap().render_rows();
                let s2 = c.execute("SELECT SUM(bal) FROM acct WHERE bal >= -1000000").unwrap().render_rows(); // via a full read again
                let s3 = c.execute("SELECT SUM(bal) FROM acct WHERE bal > -100000").unwrap().render_rows(); // via the index
                if s1 != vec!["50000"] || s1 != s2 || s1 != s3 {
                    if violations.fetch_add(1, Ordering::Relaxed) < 5 {
                        eprintln!("VIOLATION in txn: full scan {s1:?}, bal>=-1000000 {s2:?}, bal>-100000 {s3:?}");
                    }
                }
                c.execute("COMMIT").unwrap();
                reads.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }
    std::thread::sleep(Duration::from_millis(2500));
    stop.store(true, Ordering::Relaxed);
    for h in hs {
        h.join().unwrap();
    }
    eprintln!("stress: {} writer commits, {} reader rounds, {} violations", commits.load(Ordering::Relaxed), reads.load(Ordering::Relaxed), violations.load(Ordering::Relaxed));
    assert_eq!(violations.load(Ordering::Relaxed), 0, "a reader saw a partial transaction");
    assert!(commits.load(Ordering::Relaxed) > 10 && reads.load(Ordering::Relaxed) > 10);
    assert!(db.verify().unwrap().is_empty());
    cleanup(&path);
}

#[test]
fn vacuum_keeps_versions_that_open_snapshots_need() {
    let (db, path) = setup("si_vacuum", 0);
    let (mut w, mut r) = (db.connect(), db.connect());
    exec(&mut w, "CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)");
    exec(&mut w, "CREATE INDEX t_v ON t (v)");
    exec(&mut w, "BEGIN");
    for i in 0..100 {
        exec(&mut w, &format!("INSERT INTO t VALUES ({i}, {i})"));
    }
    exec(&mut w, "COMMIT");
    assert_eq!(db.version_count("t").unwrap(), 100);
    exec(&mut r, "BEGIN");
    assert_eq!(q(&mut r, "SELECT SUM(v) FROM t"), vec!["4950"]);
    for round in 0..5 {
        exec(&mut w, &format!("UPDATE t SET v = v + 1 WHERE id < 50 AND {round} >= 0"));
    }
    exec(&mut w, "DELETE FROM t WHERE id >= 90");
    let before = db.version_count("t").unwrap();
    assert_eq!(before, 360, "100 rows + 5 rounds x 50 updates + 10 tombstones");
    // vacuum while the old snapshot is open: it must keep what that snapshot can see
    let reclaimed = w.execute("VACUUM").unwrap().affected;
    assert!(reclaimed > 0);
    assert_eq!(q(&mut r, "SELECT SUM(v) FROM t"), vec!["4950"], "the open snapshot is unchanged by vacuum");
    assert_eq!(q(&mut r, "SELECT COUNT(*) FROM t WHERE v = 3"), vec!["1"]);
    exec(&mut r, "COMMIT");
    // with no snapshot left, everything but the live rows goes
    let reclaimed2 = w.execute("VACUUM").unwrap().affected;
    assert!(reclaimed2 > 0);
    assert_eq!(db.version_count("t").unwrap(), 90, "exactly one version per live row remains");
    assert_eq!(q(&mut w, "SELECT COUNT(*), SUM(v) FROM t"), vec!["90|4255"]); // 90 rows; ids 0..49 got +5
    assert_eq!(q(&mut w, "SELECT COUNT(*) FROM t WHERE v = 3"), vec!["0"]);
    assert_eq!(q(&mut w, "SELECT COUNT(*) FROM t WHERE v = 52"), vec!["2"]); // id 47 (47 + 5) and id 52
    assert!(db.verify().unwrap().is_empty());
    cleanup(&path);
}
