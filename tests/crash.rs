//! Crash-recovery tests (FR-7).
//!
//! The harness runs a random write workload on a *simulated disk* that loses, lands, or tears
//! un-fsynced writes, "pulls the plug" at a random I/O operation, restarts the engine on the
//! surviving bytes, and checks:
//!   * every transaction whose COMMIT returned is fully present (nothing committed is lost)
//!   * no uncommitted change is visible (the transaction in flight at the crash is all-or-nothing)
//!   * every B+ tree / index / page-accounting invariant holds (`Database::verify`)
//!
//! RDB_CRASH_POINTS controls how many kill points are run (default 800; the PRD gate is 10,000).

mod common;
use common::*;
use rdb::db::{Connection, Database, Options};
use rdb::io::{Io, RealFile, SimCtl, SimFile};
use rdb::rng::Rng;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

type Model = BTreeMap<i64, (i64, String)>;

static REDONE: AtomicU64 = AtomicU64::new(0);
static UNDONE: AtomicU64 = AtomicU64::new(0);
static LOSERS: AtomicU64 = AtomicU64::new(0);
static WINNERS: AtomicU64 = AtomicU64::new(0);
static INDOUBT_COMMITTED: AtomicU64 = AtomicU64::new(0);
static INDOUBT_LOST: AtomicU64 = AtomicU64::new(0);

fn opts() -> Options {
    Options { cache_pages: 24, busy_timeout: Duration::from_millis(0), wal_checkpoint_bytes: 256 * 1024, ..Options::default() }
}

/// Heavy profile: tiny cache so dirty pages of a running transaction get stolen to disk.
fn heavy_opts() -> Options {
    Options { cache_pages: 10, busy_timeout: Duration::from_millis(0), wal_checkpoint_bytes: 1 << 20, ..Options::default() }
}

fn sim_db(path: &std::path::Path, ctl: &std::sync::Arc<SimCtl>, heavy: bool) -> rdb::Result<Database> {
    let data: Box<dyn Io> = Box::new(SimFile::open(path, ctl)?);
    let wal: Box<dyn Io> = Box::new(SimFile::open(format!("{}.wal", path.display()), ctl)?);
    Database::open_io(data, wal, if heavy { heavy_opts() } else { opts() })
}

fn real_db(path: &std::path::Path) -> rdb::Result<Database> {
    let data: Box<dyn Io> = Box::new(RealFile::open(path)?);
    let wal: Box<dyn Io> = Box::new(RealFile::open(format!("{}.wal", path.display()))?);
    Database::open_io(data, wal, opts())
}

fn rand_text(r: &mut Rng) -> String {
    let n = match r.below(20) {
        0 => 1500 + r.below(9000) as usize, // overflow chain
        1..=3 => 100 + r.below(400) as usize,
        _ => r.below(40) as usize,
    };
    let c = (b'a' + r.below(26) as u8) as char;
    std::iter::repeat(c).take(n).collect()
}

struct Run {
    committed: Model,
    in_doubt: Option<Model>, // state if the transaction whose COMMIT was running did commit
}

/// Run the workload until it finishes or the (simulated) power fails.
fn workload(c: &mut Connection, ctl: &SimCtl, seed: u64, txns: usize, heavy: bool) -> Run {
    let mut r = Rng::new(seed);
    let mut run = Run { committed: BTreeMap::new(), in_doubt: None };
    macro_rules! stop {
        () => {
            if ctl.crashed() {
                return run;
            }
        };
    }
    if c.execute("CREATE TABLE kv (id INTEGER PRIMARY KEY, v INTEGER, s TEXT)").is_err() {
        return run;
    }
    if c.execute("CREATE INDEX kv_v ON kv (v)").is_err() {
        return run;
    }
    for _ in 0..txns {
        let mut pending = run.committed.clone();
        let explicit = r.below(10) < 8;
        if explicit {
            let _ = c.execute("BEGIN");
            stop!();
        }
        let nops = 1 + r.below(if explicit { if heavy { 90 } else { 14 } } else { 1 });
        for _ in 0..nops {
            let id = 1 + r.below(if heavy { 600 } else { 300 }) as i64;
            // `next` is the model state if this statement succeeds
            let mut next = pending.clone();
            let sql = match r.below(10) {
                0..=4 => {
                    let (v, s) = (r.below(20) as i64, rand_text(&mut r));
                    if !next.contains_key(&id) {
                        next.insert(id, (v, s.clone()));
                    }
                    format!("INSERT INTO kv VALUES ({id}, {v}, '{s}')") // existing id: must fail, change nothing
                }
                5..=7 => {
                    let (v, s) = (r.below(20) as i64, rand_text(&mut r));
                    if let Some(e) = next.get_mut(&id) {
                        *e = (v, s.clone());
                    }
                    format!("UPDATE kv SET v = {v}, s = '{s}' WHERE id = {id}")
                }
                _ => {
                    next.remove(&id);
                    format!("DELETE FROM kv WHERE id = {id}")
                }
            };
            let was_dup = sql.starts_with("INSERT") && pending.contains_key(&id);
            let res = c.execute(&sql);
            if ctl.crashed() {
                if !explicit {
                    run.in_doubt = Some(next); // the statement's own commit may have become durable
                }
                return run;
            }
            if was_dup {
                assert!(res.is_err(), "duplicate insert succeeded");
            } else {
                res.unwrap_or_else(|e| panic!("{}: {e}", &sql[..sql.len().min(80)]));
                pending = next;
            }
            if !explicit {
                run.committed = pending.clone();
            }
        }
        if explicit {
            if r.below(6) == 0 {
                let _ = c.execute("ROLLBACK");
                stop!();
            } else {
                let res = c.execute("COMMIT");
                if ctl.crashed() {
                    run.in_doubt = Some(pending);
                    return run;
                }
                if res.is_ok() {
                    run.committed = pending;
                }
            }
        }
        if ctl.crashed() {
            return run;
        }
    }
    run
}

fn dump(c: &mut Connection) -> Model {
    let mut m = BTreeMap::new();
    for row in c.execute("SELECT id, v, s FROM kv ORDER BY id").unwrap().rows {
        let (rdb::value::Value::Int(id), rdb::value::Value::Int(v), rdb::value::Value::Text(s)) = (&row[0], &row[1], &row[2]) else { panic!("bad row {row:?}") };
        m.insert(*id, (*v, s.clone()));
    }
    m
}

fn check_state(db: &Database, what: &str, run: &Run) {
    let mut c = db.connect();
    let problems = db.verify().unwrap();
    assert!(problems.is_empty(), "{what}: verify found problems: {problems:?}");
    let got = if db.shared.catalog.read().unwrap().tables.contains_key("kv") { dump(&mut c) } else { BTreeMap::new() };
    let ok = got == run.committed || run.in_doubt.as_ref().is_some_and(|m| *m == got);
    if run.in_doubt.is_some() && got != run.committed {
        INDOUBT_COMMITTED.fetch_add(1, Ordering::Relaxed);
    } else if run.in_doubt.is_some() {
        INDOUBT_LOST.fetch_add(1, Ordering::Relaxed);
    }
    assert!(
        ok,
        "{what}: recovered state differs (got {} rows, committed {} rows, in-doubt {:?})",
        got.len(),
        run.committed.len(),
        run.in_doubt.as_ref().map(|m| m.len())
    );
    // the secondary index agrees with the table
    for v in 0..20 {
        let via_index = c.execute(&format!("SELECT COUNT(*) FROM kv WHERE v = {v}")).map(|r| r.render_rows());
        let via_scan = c.execute(&format!("SELECT COUNT(*) FROM kv WHERE v + 0 = {v}")).map(|r| r.render_rows());
        if let (Ok(a), Ok(b)) = (via_index, via_scan) {
            assert_eq!(a, b, "{what}: index and scan disagree for v={v}");
        }
    }
}

/// One kill point. Returns true if the plug was actually pulled before the workload finished.
fn one_run(case: u64, crash_at: Option<u64>, txns: usize) -> (bool, u64) {
    let heavy = case % 3 == 0;
    let path = tmp(&format!("crash{case}"));
    let ctl = SimCtl::new(case ^ 0xABCDEF, crash_at);
    let run;
    let ops;
    match sim_db(&path, &ctl, heavy) {
        Ok(db) => {
            let mut c = db.connect();
            run = workload(&mut c, &ctl, case, txns, heavy);
            ops = ctl.ops();
            ctl.crash_now(); // power loss at the end of the workload, if it hasn't happened already
            std::mem::forget(c);
            drop(db);
        }
        Err(_) => {
            // the plug was pulled while the database was still being created
            assert!(ctl.crashed());
            ops = ctl.ops();
            run = Run { committed: BTreeMap::new(), in_doubt: None };
        }
    }
    let pulled = crash_at.is_some_and(|n| n <= ops);
    // restart on whatever survived
    let db = real_db(&path).unwrap_or_else(|e| panic!("case {case} crash_at {crash_at:?}: recovery failed: {e}"));
    let rep = &db.shared.recovery;
    REDONE.fetch_add(rep.pages_redone as u64, Ordering::Relaxed);
    UNDONE.fetch_add(rep.pages_undone as u64, Ordering::Relaxed);
    LOSERS.fetch_add(rep.losers as u64, Ordering::Relaxed);
    WINNERS.fetch_add(rep.winners as u64, Ordering::Relaxed);
    check_state(&db, &format!("case {case} crash_at {crash_at:?}"), &run);
    // the recovered database must keep working: more commits, then a clean restart
    {
        let mut c = db.connect();
        if db.shared.catalog.read().unwrap().tables.contains_key("kv") {
            let before = dump(&mut c);
            c.execute("INSERT INTO kv VALUES (100000, 1, 'after-recovery')").unwrap();
            let mut expect = before;
            expect.insert(100000, (1, "after-recovery".into()));
            assert_eq!(dump(&mut c), expect);
        }
    }
    drop(db);
    let db = real_db(&path).unwrap();
    {
        let mut c = db.connect();
        if db.shared.catalog.read().unwrap().tables.contains_key("kv") {
            assert!(dump(&mut c).contains_key(&100000), "case {case}: post-recovery commit lost across a clean restart");
        }
    }
    assert!(db.verify().unwrap().is_empty());
    drop(db);
    cleanup(&path);
    (pulled, ops)
}

#[test]
fn clean_shutdown_and_restart_roundtrip() {
    let (db, mut c, path) = open("crash_clean");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, s TEXT)");
    exec(&mut c, "BEGIN");
    for i in 0..500 {
        exec(&mut c, &format!("INSERT INTO t VALUES ({i}, 'row {i}')"));
    }
    exec(&mut c, "COMMIT");
    drop(c);
    drop(db);
    let db = real_db(&path).unwrap();
    let mut c = db.connect();
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t"), vec!["500"]);
    assert!(db.verify().unwrap().is_empty());
    cleanup(&path);
}

#[test]
fn committed_data_survives_a_process_kill_without_checkpoint() {
    // `forget` skips every destructor: nothing is flushed, only the fsynced WAL remains
    let path = tmp("crash_forget");
    {
        let db = real_db(&path).unwrap();
        let mut c = db.connect();
        exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, s TEXT)");
        for i in 0..200 {
            exec(&mut c, &format!("INSERT INTO t VALUES ({i}, 'v{i}')"));
        }
        exec(&mut c, "BEGIN");
        exec(&mut c, "INSERT INTO t VALUES (9999, 'uncommitted')");
        std::mem::forget(c);
        std::mem::forget(db);
    }
    let db = real_db(&path).unwrap();
    assert!(db.shared.recovery.winners > 0, "{:?}", db.shared.recovery);
    let mut c = db.connect();
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t"), vec!["200"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE id = 9999"), vec!["0"]);
    assert!(db.verify().unwrap().is_empty());
    cleanup(&path);
}

#[test]
fn recovery_report_and_wal_checkpoint() {
    let path = tmp("crash_ckpt");
    let db = real_db(&path).unwrap();
    let mut c = db.connect();
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, s TEXT)");
    for i in 0..300 {
        exec(&mut c, &format!("INSERT INTO t VALUES ({i}, '{}')", "x".repeat(500)));
    }
    assert!(db.shared.wal.size() < 4_000_000, "the log must be truncated by checkpoints");
    db.checkpoint().unwrap();
    assert_eq!(db.shared.wal.size(), 32);
    assert!(db.verify().unwrap().is_empty());
    drop(c);
    drop(db);
    cleanup(&path);
}

#[test]
fn group_commit_with_concurrent_writers_is_durable() {
    let path = tmp("crash_group");
    let db = Database::open_with(&path, Options { busy_timeout: Duration::from_secs(30), ..opts() }).unwrap();
    {
        let mut c = db.connect();
        exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, who INTEGER)");
    }
    let mut hs = vec![];
    for w in 0..6i64 {
        let db = db.clone();
        hs.push(std::thread::spawn(move || {
            let mut c = db.connect();
            for i in 0..40i64 {
                c.execute(&format!("INSERT INTO t VALUES ({}, {w})", w * 1000 + i)).unwrap();
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    let fsyncs = db.shared.wal.fsyncs.load(std::sync::atomic::Ordering::Relaxed);
    let mut c = db.connect();
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t"), vec!["240"]);
    eprintln!("group commit: 240 commits used {fsyncs} fsyncs");
    std::mem::forget(c);
    std::mem::forget(db);
    let db = Database::open_with(&path, opts()).unwrap();
    let mut c = db.connect();
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t"), vec!["240"]);
    cleanup(&path);
}

#[test]
fn kill_point_sweep_over_one_workload() {
    // every single I/O operation of one workload is a kill point
    let (_, total) = one_run(424243, None, 12);
    eprintln!("sweep workload: {total} I/O ops");
    assert!(total > 20);
    let mut pulled = 0;
    for k in 1..=total {
        let (p, _) = one_run(424243, Some(k), 12);
        pulled += p as u64;
    }
    assert!(pulled as f64 > total as f64 * 0.9, "most kill points should land inside the workload ({pulled}/{total})");
}

#[test]
fn kill_point_sweep_over_a_heavy_workload() {
    // big transactions through a 10-page cache: dirty pages are stolen to disk mid-transaction
    let mut total_ops = 0;
    for seed in [424242u64, 424245, 424248, 424251] {
        let (_, total) = one_run(seed, None, 12);
        assert!(total > 15, "heavy workload too small: {total}");
        for k in 1..=total {
            one_run(seed, Some(k), 12);
        }
        total_ops += total;
    }
    eprintln!("heavy sweep: {total_ops} kill points over 4 heavy workloads");
}

#[test]
fn random_kill_points() {
    let n: u64 = std::env::var("RDB_CRASH_POINTS").ok().and_then(|v| v.parse().ok()).unwrap_or(800);
    let start: u64 = std::env::var("RDB_CRASH_START").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let (_, calib_light) = one_run(7, None, 25);
    let (_, calib_heavy) = one_run(6, None, 12);
    let mut r = Rng::new(0xDEAD_BEEF ^ start);
    let mut pulled = 0u64;
    for case in start..start + n {
        let (calib, txns) = if case % 3 == 0 { (calib_heavy, 12) } else { (calib_light, 25) };
        let crash_at = 1 + r.below(calib * 12 / 10);
        let (p, _) = one_run(case, Some(crash_at), txns);
        pulled += p as u64;
    }
    eprintln!("{n} kill points run, {pulled} crashed inside the workload (workload lengths ~{calib_light} / ~{calib_heavy} I/O ops)");
    eprintln!(
        "recovery work: {} winner txns, {} loser txns, {} pages redone, {} pages undone; in-doubt commits: {} survived, {} rolled back",
        WINNERS.load(Ordering::Relaxed),
        LOSERS.load(Ordering::Relaxed),
        REDONE.load(Ordering::Relaxed),
        UNDONE.load(Ordering::Relaxed),
        INDOUBT_COMMITTED.load(Ordering::Relaxed),
        INDOUBT_LOST.load(Ordering::Relaxed)
    );
    eprintln!(
        "mid-transaction page steals logged: {}, compensated rollbacks: {}",
        rdb::pager::STEAL_LOGS.load(Ordering::Relaxed),
        rdb::pager::ABORT_LOGS.load(Ordering::Relaxed)
    );
    assert!(pulled * 10 >= n * 6, "too few real crashes: {pulled}/{n}");
    assert!(rdb::pager::STEAL_LOGS.load(Ordering::Relaxed) > 0, "the steal path was never exercised");
}
