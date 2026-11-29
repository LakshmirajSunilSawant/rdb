//! Micro-profile of the scan path (used while tuning; not part of the PRD benchmarks).
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
static ALLOCS: AtomicU64 = AtomicU64::new(0);
struct Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static A: Counting = Counting;

use rdb::btree::BTree;
use rdb::db::{Database, Options};
use rdb::value::*;
use std::ops::Bound;
use std::time::Instant;

fn main() {
    let dir = std::env::temp_dir().join("rdb_prof");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.db");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}.wal", path.display()));
    let db = Database::open_with(&path, Options::default()).unwrap();
    let mut c = db.connect();
    c.execute("CREATE TABLE items (id INTEGER PRIMARY KEY, grp INTEGER, val INTEGER, name TEXT)").unwrap();
    let ins = c.prepare("INSERT INTO items VALUES (?, ?, ?, ?)").unwrap();
    for b in 0..300 {
        c.execute("BEGIN").unwrap();
        for i in (b * 1000)..((b + 1) * 1000) {
            c.run(&ins, &[Value::Int(i), Value::Int(i % 1000), Value::Int(i * 7919 % 100003), Value::Text(format!("item{i}"))]).unwrap();
        }
        c.execute("COMMIT").unwrap();
    }
    let n = 300_000i64;
    let span = 3000i64;
    let reps = 200;
    let mut time = |label: &str, sql: &str| {
        let p = c.prepare(sql).unwrap();
        let mut best = f64::MAX;
        let mut rows = 0usize;
        for _round in 0..5 {
            let t = Instant::now();
            rows = 0;
            for r in 0..reps {
                let s = (r * 1499) % (n - span);
                rows += c.run(&p, &[Value::Int(s), Value::Int(s + span)]).unwrap().rows.len();
            }
            best = best.min(t.elapsed().as_secs_f64());
        }
        let a0 = ALLOCS.load(Relaxed);
        for r in 0..20 {
            let s = (r * 1499) % (n - span);
            c.run(&p, &[Value::Int(s), Value::Int(s + span)]).unwrap();
        }
        let per_row = (ALLOCS.load(Relaxed) - a0) as f64 / (20.0 * span as f64);
        println!("{label:<40} {:>8.1} us/scan  {:>6.0} ns/row  {:>5.2} allocs/row  ({} rows returned)", best / reps as f64 * 1e6, best / (reps as f64 * span as f64) * 1e9, per_row, rows / reps as usize);
    };
    time("COUNT(*) over PK range", "SELECT COUNT(*) FROM items WHERE id >= ? AND id < ?");
    time("SELECT id", "SELECT id FROM items WHERE id >= ? AND id < ?");
    time("SELECT id, grp, val", "SELECT id, grp, val FROM items WHERE id >= ? AND id < ?");
    time("SELECT id, grp, val, name", "SELECT id, grp, val, name FROM items WHERE id >= ? AND id < ?");
    c.execute("CREATE TABLE acct (id INTEGER PRIMARY KEY, bal INTEGER)").unwrap();
    c.execute("BEGIN").unwrap();
    for i in 0..1000 {
        c.execute(&format!("INSERT INTO acct VALUES ({i}, 0)")).unwrap();
    }
    c.execute("COMMIT").unwrap();
    // scaling(&db, n);

    // join allocation profile
    {
        c.execute("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)").unwrap();
        c.execute("CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER, amount INTEGER)").unwrap();
        c.execute("BEGIN").unwrap();
        for i in 0..1000 {
            c.execute(&format!("INSERT INTO users VALUES ({i}, 'user{i}')")).unwrap();
        }
        for i in 0..100_000 {
            c.execute(&format!("INSERT INTO orders VALUES ({i}, {}, {})", i % 1000, i % 97)).unwrap();
        }
        c.execute("COMMIT").unwrap();
        for sql in ["SELECT COUNT(*), SUM(o.amount) FROM users u JOIN orders o ON o.user_id = u.id", "SELECT COUNT(*) FROM orders", "SELECT u.name, o.amount FROM users u JOIN orders o ON o.user_id = u.id"] {
            let pl = c.prepare(sql).unwrap();
            let mut best = f64::MAX;
            for _ in 0..5 {
                let t = Instant::now();
                c.run(&pl, &[]).unwrap();
                best = best.min(t.elapsed().as_secs_f64());
            }
            let a0 = ALLOCS.load(Relaxed);
            c.run(&pl, &[]).unwrap();
            println!("{:<75} {:>7.0} ns/probe-row  {:>5.2} allocs/probe-row", sql, best * 1e9 / 100_000.0, (ALLOCS.load(Relaxed) - a0) as f64 / 100_000.0);
        }
        println!("{}", c.execute("EXPLAIN SELECT COUNT(*), SUM(o.amount) FROM users u JOIN orders o ON o.user_id = u.id").unwrap().render_rows().join("
"));
    }
    // raw tree walk
    let cat = db.shared.catalog.read().unwrap().clone();
    let t = cat.table("items").unwrap();
    let tree = BTree::open(t.root);
    let t0 = Instant::now();
    let mut cnt = 0usize;
    for r in 0..reps {
        let s = (r * 1499) % (n - span);
        let lo = encode_key(&[Value::Int(s)]);
        let hi = encode_key(&[Value::Int(s + span)]);
        let mut p = db.shared.pager.lock().unwrap();
        tree.range_visit(&mut p, Bound::Included(&lo), Bound::Excluded(&hi), usize::MAX, &mut |_, _| {
            cnt += 1;
            Ok(())
        })
        .unwrap();
    }
    let secs = t0.elapsed().as_secs_f64();
    println!("{:<40} {:>8.1} us/scan  {:>6.0} ns/row   ({} entries)", "raw B+tree visit (no decode)", secs / reps as f64 * 1e6, secs / (reps as f64 * span as f64) * 1e9, cnt / reps as usize);
    // decode only
    let t0 = Instant::now();
    for r in 0..reps {
        let s = (r * 1499) % (n - span);
        let lo = encode_key(&[Value::Int(s)]);
        let hi = encode_key(&[Value::Int(s + span)]);
        let mut p = db.shared.pager.lock().unwrap();
        tree.range_visit(&mut p, Bound::Included(&lo), Bound::Excluded(&hi), usize::MAX, &mut |_, v| {
            let row = decode_row(&v[1..], 4)?;
            std::hint::black_box(row);
            Ok(())
        })
        .unwrap();
    }
    let secs = t0.elapsed().as_secs_f64();
    println!("{:<40} {:>8.1} us/scan  {:>6.0} ns/row", "B+tree visit + full row decode", secs / reps as f64 * 1e6, secs / (reps as f64 * span as f64) * 1e9);
}

#[allow(dead_code)]
pub fn scaling(db: &Database, n: i64) {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    for with_writer in [false, true] {
        for threads in [1usize, 2, 4, 8] {
            let stop = Arc::new(AtomicBool::new(false));
            let reads = Arc::new(AtomicU64::new(0));
            let mut hs = vec![];
            if with_writer {
                let (db, stop) = (db.clone(), stop.clone());
                hs.push(std::thread::spawn(move || {
                    let mut c = db.connect();
                    let mut rng = rdb::rng::Rng::new(5);
                    while !stop.load(Ordering::Relaxed) {
                        let id = rng.below(1000) as i64;
                        let _ = c.execute(&format!("UPDATE acct SET bal = bal + 1 WHERE id = {id}"));
                    }
                }));
            }
            for r in 0..threads {
                let (db, stop, reads) = (db.clone(), stop.clone(), reads.clone());
                hs.push(std::thread::spawn(move || {
                    let mut c = db.connect();
                    let sel = c.prepare("SELECT val FROM items WHERE id = ?").unwrap();
                    let mut rng = rdb::rng::Rng::new(r as u64 + 1);
                    while !stop.load(Ordering::Relaxed) {
                        c.run(&sel, &[Value::Int(rng.below(n as u64) as i64)]).unwrap();
                        reads.fetch_add(1, Ordering::Relaxed);
                    }
                }));
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
            stop.store(true, Ordering::Relaxed);
            for h in hs {
                h.join().unwrap();
            }
            println!("{} readers{}: {:>9.0} reads/s total", threads, if with_writer { " + 1 writer" } else { "" }, reads.load(Ordering::Relaxed) as f64 / 2.0);
        }
    }
}
