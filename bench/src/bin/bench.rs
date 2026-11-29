//! Benchmarks against SQLite (PRD "Benchmarks against SQLite").
//!
//! Both engines run in-process through their Rust APIs on the same machine and the same data.
//! SQLite uses its *default* settings (rollback journal, synchronous=FULL, 2 MB page cache) unless
//! a workload says otherwise (concurrent reads use WAL mode, as the PRD specifies); a second
//! SQLite column with a cache as large as ours shows how much of any gap is just cache size.
//!
//! usage: bench [--rows N] [--only name[,name]] [--secs S] [--dir DIR]
//!   names: bulk point range join aggregate mixed concurrent

use rdb::db::{Connection, Database, Options};
use rdb::value::Value;
use rusqlite::{params, Connection as Lite};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Cfg {
    rows: i64,
    dir: PathBuf,
    secs: u64,
    only: Option<Vec<String>>,
}

fn want(cfg: &Cfg, name: &str) -> bool {
    cfg.only.as_ref().map_or(true, |o| o.iter().any(|x| x == name))
}

fn rm(path: &Path) {
    for ext in ["", "-wal", "-shm", "-journal", ".wal"] {
        let _ = std::fs::remove_file(format!("{}{}", path.display(), ext));
    }
}

fn ours_opts() -> Options {
    Options { cache_pages: 8192, busy_timeout: Duration::from_secs(60), ..Options::default() }
}

fn lite_open(path: &Path, cache_kb: Option<i64>) -> Lite {
    let c = Lite::open(path).unwrap();
    c.busy_timeout(Duration::from_secs(60)).unwrap();
    if let Some(k) = cache_kb {
        c.execute_batch(&format!("PRAGMA cache_size = -{k};")).unwrap();
    }
    c
}

fn val(i: i64) -> i64 {
    (i * 7919) % 100_003
}

struct Row {
    name: &'static str,
    ours: f64,
    lite: f64,
    lite_big: f64,
    unit: &'static str,
    higher_is_better: bool,
    limit: f64,
    note: String,
}

impl Row {
    fn ratio(&self) -> f64 {
        if self.higher_is_better {
            self.lite / self.ours // >1 means we are slower
        } else {
            self.ours / self.lite
        }
    }
    fn pass(&self) -> bool {
        self.ratio() <= self.limit
    }
}

fn median(v: &mut Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

// ---------------------------------------------------------------- data sets

fn load_ours(path: &Path, n: i64) -> (Database, f64) {
    rm(path);
    let db = Database::open_with(path, ours_opts()).unwrap();
    let mut c = db.connect();
    c.execute("CREATE TABLE items (id INTEGER PRIMARY KEY, grp INTEGER, val INTEGER, name TEXT)").unwrap();
    let ins = c.prepare("INSERT INTO items VALUES (?, ?, ?, ?)").unwrap();
    let t = Instant::now();
    let mut i = 0;
    while i < n {
        c.execute("BEGIN").unwrap();
        for _ in 0..1000.min(n - i) {
            c.run(&ins, &[Value::Int(i), Value::Int(i % 1000), Value::Int(val(i)), Value::Text(format!("item{i}"))]).unwrap();
            i += 1;
        }
        c.execute("COMMIT").unwrap();
    }
    (db, t.elapsed().as_secs_f64())
}

fn load_lite(path: &Path, n: i64, cache_kb: Option<i64>) -> (Lite, f64) {
    rm(path);
    let c = lite_open(path, cache_kb);
    c.execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY, grp INTEGER, val INTEGER, name TEXT)").unwrap();
    let t = Instant::now();
    let mut i = 0;
    while i < n {
        c.execute_batch("BEGIN").unwrap();
        {
            let mut st = c.prepare_cached("INSERT INTO items VALUES (?1, ?2, ?3, ?4)").unwrap();
            for _ in 0..1000.min(n - i) {
                st.execute(params![i, i % 1000, val(i), format!("item{i}")]).unwrap();
                i += 1;
            }
        }
        c.execute_batch("COMMIT").unwrap();
    }
    (c, t.elapsed().as_secs_f64())
}

// ---------------------------------------------------------------- workloads

fn point_lookup(cfg: &Cfg, db: &Database, lite: &Lite, lite_big: &Lite) -> Row {
    let n = cfg.rows;
    let q = 100_000.min(n * 2);
    let mut rng = rdb::rng::Rng::new(42);
    let keys: Vec<i64> = (0..q).map(|_| rng.below(n as u64) as i64).collect();
    let mut c = db.connect();
    let sel = c.prepare("SELECT id, grp, val, name FROM items WHERE id = ?").unwrap();
    let mut lat = Vec::with_capacity(keys.len());
    for &k in &keys {
        let t = Instant::now();
        let r = c.run(&sel, &[Value::Int(k)]).unwrap();
        lat.push(t.elapsed().as_secs_f64() * 1e6);
        assert_eq!(r.rows.len(), 1);
    }
    let ours_med = median(&mut lat.clone());
    let ours_p99 = {
        lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
        lat[lat.len() * 99 / 100]
    };
    let run_lite = |conn: &Lite| -> (f64, f64) {
        let mut st = conn.prepare("SELECT id, grp, val, name FROM items WHERE id = ?1").unwrap();
        let mut lat = Vec::with_capacity(keys.len());
        for &k in &keys {
            let t = Instant::now();
            let mut rows = st.query(params![k]).unwrap();
            let row = rows.next().unwrap().unwrap();
            let _: i64 = row.get(0).unwrap();
            lat.push(t.elapsed().as_secs_f64() * 1e6);
        }
        let m = median(&mut lat.clone());
        lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (m, lat[lat.len() * 99 / 100])
    };
    let (lm, lp99) = run_lite(lite);
    let (bm, _) = run_lite(lite_big);
    Row {
        name: "point lookup (median latency, 100k random SELECT by primary key)",
        ours: ours_med,
        lite: lm,
        lite_big: bm,
        unit: "us",
        higher_is_better: false,
        limit: 2.0,
        note: format!("p99: ours {ours_p99:.1} us, sqlite {lp99:.1} us"),
    }
}

fn range_scan(cfg: &Cfg, db: &Database, lite: &Lite, lite_big: &Lite) -> Row {
    let n = cfg.rows;
    let span = n / 100;
    let reps = 20;
    let starts: Vec<i64> = (0..reps).map(|i| (i * 3571) % (n - span)).collect();
    let mut c = db.connect();
    let sel = c.prepare("SELECT id, grp, val, name FROM items WHERE id >= ? AND id < ?").unwrap();
    let t = Instant::now();
    for &s in &starts {
        let r = c.run(&sel, &[Value::Int(s), Value::Int(s + span)]).unwrap();
        assert_eq!(r.rows.len() as i64, span);
    }
    let ours = t.elapsed().as_secs_f64() / reps as f64;
    let run_lite = |conn: &Lite| -> f64 {
        let mut st = conn.prepare("SELECT id, grp, val, name FROM items WHERE id >= ?1 AND id < ?2").unwrap();
        let t = Instant::now();
        for &s in &starts {
            let mut rows = st.query(params![s, s + span]).unwrap();
            let mut cnt = 0i64;
            while let Some(r) = rows.next().unwrap() {
                let _: i64 = r.get(0).unwrap();
                let _: String = r.get(3).unwrap();
                cnt += 1;
            }
            assert_eq!(cnt, span);
        }
        t.elapsed().as_secs_f64() / reps as f64
    };
    Row { name: "range scan (1% key range, time per scan)", ours: ours * 1000.0, lite: run_lite(lite) * 1000.0, lite_big: run_lite(lite_big) * 1000.0, unit: "ms", higher_is_better: false, limit: 2.0, note: format!("{span} rows per scan") }
}

fn aggregate(db: &Database, lite: &Lite, lite_big: &Lite) -> Row {
    let sql = "SELECT grp, COUNT(*), AVG(val) FROM items GROUP BY grp";
    let mut c = db.connect();
    let t = Instant::now();
    let r = c.execute(sql).unwrap();
    let ours = t.elapsed().as_secs_f64();
    assert_eq!(r.rows.len(), 1000);
    let run_lite = |conn: &Lite| -> f64 {
        let t = Instant::now();
        let mut st = conn.prepare(sql).unwrap();
        let mut rows = st.query([]).unwrap();
        let mut n = 0;
        while let Some(r) = rows.next().unwrap() {
            let _: f64 = r.get(2).unwrap();
            n += 1;
        }
        assert_eq!(n, 1000);
        t.elapsed().as_secs_f64()
    };
    Row { name: "aggregate (GROUP BY, COUNT + AVG, 1,000 groups)", ours: ours * 1000.0, lite: run_lite(lite) * 1000.0, lite_big: run_lite(lite_big) * 1000.0, unit: "ms", higher_is_better: false, limit: 2.0, note: String::new() }
}

fn join(cfg: &Cfg, dir: &Path) -> Vec<Row> {
    let (nu, no) = ((cfg.rows / 10).max(1000), cfg.rows);
    let (po, pl) = (dir.join("join_ours.db"), dir.join("join_lite.db"));
    rm(&po);
    rm(&pl);
    let db = Database::open_with(&po, ours_opts()).unwrap();
    let mut c = db.connect();
    c.execute("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)").unwrap();
    c.execute("CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER, amount INTEGER)").unwrap();
    let iu = c.prepare("INSERT INTO users VALUES (?, ?)").unwrap();
    let io = c.prepare("INSERT INTO orders VALUES (?, ?, ?)").unwrap();
    c.execute("BEGIN").unwrap();
    for i in 0..nu {
        c.run(&iu, &[Value::Int(i), Value::Text(format!("user{i}"))]).unwrap();
    }
    c.execute("COMMIT").unwrap();
    let mut i = 0;
    while i < no {
        c.execute("BEGIN").unwrap();
        for _ in 0..5000.min(no - i) {
            c.run(&io, &[Value::Int(i), Value::Int((i * 31) % nu), Value::Int(i % 1000)]).unwrap();
            i += 1;
        }
        c.execute("COMMIT").unwrap();
    }
    let lite = lite_open(&pl, None);
    lite.execute_batch("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT); CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER, amount INTEGER);").unwrap();
    lite.execute_batch("BEGIN").unwrap();
    {
        let mut st = lite.prepare("INSERT INTO users VALUES (?1, ?2)").unwrap();
        for i in 0..nu {
            st.execute(params![i, format!("user{i}")]).unwrap();
        }
        let mut st = lite.prepare("INSERT INTO orders VALUES (?1, ?2, ?3)").unwrap();
        for i in 0..no {
            st.execute(params![i, (i * 31) % nu, i % 1000]).unwrap();
        }
    }
    lite.execute_batch("COMMIT").unwrap();
    let sql = "SELECT COUNT(*), SUM(o.amount) FROM users u JOIN orders o ON o.user_id = u.id";
    let time_ours = |c: &mut Connection| {
        let t = Instant::now();
        let r = c.execute(sql).unwrap();
        assert_eq!(r.rows[0][0], Value::Int(no));
        t.elapsed().as_secs_f64() * 1000.0
    };
    let time_lite = |l: &Lite| {
        let t = Instant::now();
        let n: i64 = l.query_row(sql, [], |r| r.get(0)).unwrap();
        assert_eq!(n, no);
        t.elapsed().as_secs_f64() * 1000.0
    };
    let (o1, l1) = (time_ours(&mut c), time_lite(&lite));
    let plan1 = c.execute(&format!("EXPLAIN {sql}")).unwrap().render_rows().iter().find(|l| l.contains("JOIN")).cloned().unwrap_or_default();
    c.execute("CREATE INDEX orders_user ON orders (user_id)").unwrap();
    lite.execute_batch("CREATE INDEX orders_user ON orders (user_id)").unwrap();
    let (o2, l2) = (time_ours(&mut c), time_lite(&lite));
    let plan2 = c.execute(&format!("EXPLAIN {sql}")).unwrap().render_rows().iter().find(|l| l.contains("JOIN")).cloned().unwrap_or_default();
    vec![
        Row { name: "join without index (INNER JOIN on foreign key)", ours: o1, lite: l1, lite_big: l1, unit: "ms", higher_is_better: false, limit: 3.0, note: format!("{nu} x {no} rows; our plan: {}", plan1.trim()) },
        Row { name: "join with index on the foreign key", ours: o2, lite: l2, lite_big: l2, unit: "ms", higher_is_better: false, limit: 3.0, note: format!("our plan: {}", plan2.trim()) },
    ]
}

fn mixed(cfg: &Cfg, dir: &Path) -> Row {
    let n = 100_000i64.min(cfg.rows);
    let (po, pl) = (dir.join("mixed_ours.db"), dir.join("mixed_lite.db"));
    rm(&po);
    rm(&pl);
    let db = Database::open_with(&po, ours_opts()).unwrap();
    {
        let mut c = db.connect();
        c.execute("CREATE TABLE kv (id INTEGER PRIMARY KEY, v INTEGER, s TEXT)").unwrap();
        let ins = c.prepare("INSERT INTO kv VALUES (?, ?, ?)").unwrap();
        for b in 0..(n / 1000) {
            c.execute("BEGIN").unwrap();
            for i in (b * 1000)..((b + 1) * 1000) {
                c.run(&ins, &[Value::Int(i), Value::Int(0), Value::Text("x".into())]).unwrap();
            }
            c.execute("COMMIT").unwrap();
        }
    }
    {
        let l = lite_open(&pl, None);
        l.execute_batch("CREATE TABLE kv (id INTEGER PRIMARY KEY, v INTEGER, s TEXT); BEGIN;").unwrap();
        for i in 0..n {
            l.execute("INSERT INTO kv VALUES (?1, 0, 'x')", params![i]).unwrap();
        }
        l.execute_batch("COMMIT").unwrap();
    }
    let ops_per_thread = 4000u64;
    let threads = 8;
    let next_id = Arc::new(AtomicU64::new(n as u64));
    // ours
    let t = Instant::now();
    let hs: Vec<_> = (0..threads)
        .map(|t_| {
            let db = db.clone();
            let next_id = next_id.clone();
            std::thread::spawn(move || {
                let mut c = db.connect();
                let rd = c.prepare("SELECT v, s FROM kv WHERE id = ?").unwrap();
                let up = c.prepare("UPDATE kv SET v = v + 1 WHERE id = ?").unwrap();
                let ins = c.prepare("INSERT INTO kv VALUES (?, 1, 'n')").unwrap();
                let mut rng = rdb::rng::Rng::new(t_ as u64 + 1);
                let mut retries = 0u64;
                for _ in 0..ops_per_thread {
                    let r = rng.below(100);
                    loop {
                        let res = if r < 70 {
                            c.run(&rd, &[Value::Int(rng.below(n as u64) as i64)]).map(|_| ())
                        } else if r < 90 {
                            c.run(&up, &[Value::Int(rng.below(n as u64) as i64)]).map(|_| ())
                        } else {
                            c.run(&ins, &[Value::Int(next_id.fetch_add(1, Ordering::SeqCst) as i64)]).map(|_| ())
                        };
                        match res {
                            Ok(()) => break,
                            Err(rdb::Error::Conflict(_)) => retries += 1,
                            Err(e) => panic!("{e}"),
                        }
                    }
                }
                retries
            })
        })
        .collect();
    let retries: u64 = hs.into_iter().map(|h| h.join().unwrap()).sum();
    let ours_secs = t.elapsed().as_secs_f64();
    // sqlite
    let next_id = Arc::new(AtomicU64::new(n as u64));
    let t = Instant::now();
    let hs: Vec<_> = (0..threads)
        .map(|t_| {
            let pl = pl.clone();
            let next_id = next_id.clone();
            std::thread::spawn(move || {
                let l = lite_open(&pl, None);
                let mut rng = rdb::rng::Rng::new(t_ as u64 + 1);
                for _ in 0..ops_per_thread {
                    let r = rng.below(100);
                    if r < 70 {
                        let _: (i64, String) = l.query_row("SELECT v, s FROM kv WHERE id = ?1", params![rng.below(n as u64) as i64], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((0, String::new()));
                    } else if r < 90 {
                        l.execute("UPDATE kv SET v = v + 1 WHERE id = ?1", params![rng.below(n as u64) as i64]).unwrap();
                    } else {
                        l.execute("INSERT INTO kv VALUES (?1, 1, 'n')", params![next_id.fetch_add(1, Ordering::SeqCst) as i64]).unwrap();
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let lite_secs = t.elapsed().as_secs_f64();
    let total = (threads as u64 * ops_per_thread) as f64;
    Row {
        name: "mixed OLTP (70% read / 20% update / 10% insert, 8 threads) throughput",
        ours: total / ours_secs,
        lite: total / lite_secs,
        lite_big: total / lite_secs,
        unit: "ops/s",
        higher_is_better: true,
        limit: 3.0,
        note: format!("{} ops; {retries} conflict retries on our side", total as u64),
    }
}

fn concurrent(cfg: &Cfg, dir: &Path) -> Row {
    let n = cfg.rows.min(1_000_000);
    let secs = cfg.secs;
    let (po, pl) = (dir.join("conc_ours.db"), dir.join("conc_lite.db"));
    // data
    let (db, _) = load_ours(&po, n);
    {
        let mut c = db.connect();
        c.execute("CREATE TABLE acct (id INTEGER PRIMARY KEY, bal INTEGER)").unwrap();
        c.execute("BEGIN").unwrap();
        for i in 0..100 {
            c.execute(&format!("INSERT INTO acct VALUES ({i}, 1000)")).unwrap();
        }
        c.execute("COMMIT").unwrap();
    }
    let (lite0, _) = load_lite(&pl, n, None);
    lite0.execute_batch("CREATE TABLE acct (id INTEGER PRIMARY KEY, bal INTEGER); BEGIN;").unwrap();
    for i in 0..100 {
        lite0.execute("INSERT INTO acct VALUES (?1, 1000)", params![i]).unwrap();
    }
    lite0.execute_batch("COMMIT; PRAGMA journal_mode = WAL;").unwrap();
    drop(lite0);

    let violations = Arc::new(AtomicU64::new(0));
    // ours: 8 readers + 1 writer
    let stop = Arc::new(AtomicBool::new(false));
    let reads = Arc::new(AtomicU64::new(0));
    let mut hs = vec![];
    {
        let (db, stop) = (db.clone(), stop.clone());
        hs.push(std::thread::spawn(move || {
            let mut c = db.connect();
            let mut rng = rdb::rng::Rng::new(99);
            while !stop.load(Ordering::Relaxed) {
                let (a, b, amt) = (rng.below(100), rng.below(100), 1 + rng.below(50));
                if a == b {
                    continue;
                }
                let _ = c.execute("BEGIN");
                let r = c
                    .execute(&format!("UPDATE acct SET bal = bal - {amt} WHERE id = {a}"))
                    .and_then(|_| c.execute(&format!("UPDATE acct SET bal = bal + {amt} WHERE id = {b}")))
                    .and_then(|_| c.execute("COMMIT"));
                if r.is_err() {
                    let _ = c.execute("ROLLBACK");
                }
            }
        }));
    }
    for r in 0..8u64 {
        let (db, stop, reads, violations) = (db.clone(), stop.clone(), reads.clone(), violations.clone());
        hs.push(std::thread::spawn(move || {
            let mut c = db.connect();
            let sel = c.prepare("SELECT val FROM items WHERE id = ?").unwrap();
            let mut rng = rdb::rng::Rng::new(r + 7);
            let mut k = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let _ = c.run(&sel, &[Value::Int(rng.below(n as u64) as i64)]).unwrap();
                reads.fetch_add(1, Ordering::Relaxed);
                k += 1;
                if k % 200 == 0 {
                    let s = c.execute("SELECT SUM(bal) FROM acct").unwrap();
                    if s.rows[0][0] != Value::Int(100_000) {
                        violations.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }
    std::thread::sleep(Duration::from_secs(secs));
    stop.store(true, Ordering::Relaxed);
    for h in hs {
        h.join().unwrap();
    }
    let ours_rate = reads.load(Ordering::Relaxed) as f64 / secs as f64;
    let ours_viol = violations.load(Ordering::Relaxed);
    // sqlite (WAL mode)
    let stop = Arc::new(AtomicBool::new(false));
    let reads = Arc::new(AtomicU64::new(0));
    let lviol = Arc::new(AtomicU64::new(0));
    let mut hs = vec![];
    {
        let (pl, stop) = (pl.clone(), stop.clone());
        hs.push(std::thread::spawn(move || {
            let c = lite_open(&pl, None);
            let mut rng = rdb::rng::Rng::new(99);
            while !stop.load(Ordering::Relaxed) {
                let (a, b, amt) = (rng.below(100) as i64, rng.below(100) as i64, 1 + rng.below(50) as i64);
                if a == b {
                    continue;
                }
                let _ = c.execute_batch(&format!("BEGIN; UPDATE acct SET bal = bal - {amt} WHERE id = {a}; UPDATE acct SET bal = bal + {amt} WHERE id = {b}; COMMIT;"));
            }
        }));
    }
    for r in 0..8u64 {
        let (pl, stop, reads, lviol) = (pl.clone(), stop.clone(), reads.clone(), lviol.clone());
        hs.push(std::thread::spawn(move || {
            let c = lite_open(&pl, None);
            let mut st = c.prepare("SELECT val FROM items WHERE id = ?1").unwrap();
            let mut rng = rdb::rng::Rng::new(r + 7);
            let mut k = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let _: i64 = st.query_row(params![rng.below(n as u64) as i64], |r| r.get(0)).unwrap();
                reads.fetch_add(1, Ordering::Relaxed);
                k += 1;
                if k % 200 == 0 {
                    let s: i64 = c.query_row("SELECT SUM(bal) FROM acct", [], |r| r.get(0)).unwrap();
                    if s != 100_000 {
                        lviol.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }
    std::thread::sleep(Duration::from_secs(secs));
    stop.store(true, Ordering::Relaxed);
    for h in hs {
        h.join().unwrap();
    }
    let lite_rate = reads.load(Ordering::Relaxed) as f64 / secs as f64;
    Row {
        name: "concurrent reads (8 readers + 1 writer) reader throughput",
        ours: ours_rate,
        lite: lite_rate,
        lite_big: lite_rate,
        unit: "reads/s",
        higher_is_better: true,
        limit: 2.0,
        note: format!("{secs}s run; partial-transaction views: ours {ours_viol} (must be 0), sqlite {}", lviol.load(Ordering::Relaxed)),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = Cfg { rows: 1_000_000, dir: std::env::temp_dir().join("rdb_bench"), secs: 60, only: None };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rows" => {
                cfg.rows = args[i + 1].parse().unwrap();
                i += 1;
            }
            "--secs" => {
                cfg.secs = args[i + 1].parse().unwrap();
                i += 1;
            }
            "--dir" => {
                cfg.dir = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--only" => {
                cfg.only = Some(args[i + 1].split(',').map(String::from).collect());
                i += 1;
            }
            other => panic!("unknown argument {other}"),
        }
        i += 1;
    }
    std::fs::create_dir_all(&cfg.dir).unwrap();
    let lite_ver: String = Lite::open_in_memory().unwrap().query_row("select sqlite_version()", [], |r| r.get(0)).unwrap();
    println!("rdb vs SQLite {lite_ver}; {} rows; scratch dir {}", cfg.rows, cfg.dir.display());
    println!("SQLite settings: defaults (journal_mode=delete, synchronous=full, cache_size=2MB); WAL mode for the concurrent-read workload");
    println!("rdb settings: fsync per commit (WAL), cache 8192 pages (64 MB), 8 KB pages\n");
    let mut rows: Vec<Row> = Vec::new();

    let (po, pl, plb) = (cfg.dir.join("items_ours.db"), cfg.dir.join("items_lite.db"), cfg.dir.join("items_lite_big.db"));
    let need_items = ["bulk", "point", "range", "aggregate"].iter().any(|w| want(&cfg, w));
    if need_items {
        println!("loading {} rows into each engine ...", cfg.rows);
        let (db, t_ours) = load_ours(&po, cfg.rows);
        let (lite, t_lite) = load_lite(&pl, cfg.rows, None);
        let (lite_big, t_big) = load_lite(&plb, cfg.rows, Some(64 * 1024));
        rows.push(Row { name: "bulk load (INSERT in batches of 1,000)", ours: t_ours, lite: t_lite, lite_big: t_big, unit: "s", higher_is_better: false, limit: 3.0, note: format!("{} rows", cfg.rows) });
        if want(&cfg, "point") {
            rows.push(point_lookup(&cfg, &db, &lite, &lite_big));
        }
        if want(&cfg, "range") {
            rows.push(range_scan(&cfg, &db, &lite, &lite_big));
        }
        if want(&cfg, "aggregate") {
            rows.push(aggregate(&db, &lite, &lite_big));
        }
        let problems = db.verify().unwrap();
        assert!(problems.is_empty(), "{problems:?}");
    }
    if want(&cfg, "join") {
        rows.extend(join(&cfg, &cfg.dir));
    }
    if want(&cfg, "mixed") {
        rows.push(mixed(&cfg, &cfg.dir));
    }
    if want(&cfg, "concurrent") {
        rows.push(concurrent(&cfg, &cfg.dir));
    }

    println!("\n| workload | rdb | SQLite (default) | SQLite (64 MB cache) | ratio (rdb vs SQLite) | criterion | result |");
    println!("|---|---|---|---|---|---|---|");
    for r in &rows {
        let crit = if r.higher_is_better { format!("throughput within {}x", r.limit) } else { format!("within {}x", r.limit) };
        println!(
            "| {} | {:.2} {u} | {:.2} {u} | {:.2} {u} | {:.2}x {} | {} | {} |",
            r.name,
            r.ours,
            r.lite,
            r.lite_big,
            r.ratio(),
            if r.ratio() > 1.0 { "slower" } else { "faster/equal" },
            crit,
            if r.pass() { "PASS" } else { "FAIL" },
            u = r.unit
        );
    }
    println!();
    for r in &rows {
        if !r.note.is_empty() {
            println!("- {}: {}", r.name, r.note);
        }
    }
    let failed = rows.iter().filter(|r| !r.pass()).count();
    println!("\n{} of {} workloads pass their criterion", rows.len() - failed, rows.len());
}
