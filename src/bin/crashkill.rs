//! Real-process crash test: a child process commits transactions as fast as it can and reports
//! each acknowledged commit; the parent kills it at a random moment (hard kill, no destructors),
//! restarts the engine on the same files, and checks that
//!   * every acknowledged commit survived, and nothing partial is visible (contiguous ids),
//!   * `verify()` finds no structural problem.
//!
//! usage: crashkill [iterations] [database-path]

use rdb::db::Database;
use rdb::rng::Rng;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

const BATCH: i64 = 5;

fn child(path: &str) {
    let db = Database::open(path).expect("child open");
    let mut c = db.connect();
    c.execute("CREATE TABLE IF NOT EXISTS kv (id INTEGER PRIMARY KEY, v INTEGER, pad TEXT)").unwrap();
    let max = match c.execute("SELECT COALESCE(MAX(id), 0) FROM kv").unwrap().rows[0][0] {
        rdb::value::Value::Int(i) => i,
        _ => 0,
    };
    let mut next = max + 1;
    let out = std::io::stdout();
    loop {
        c.execute("BEGIN").unwrap();
        for k in 0..BATCH {
            let id = next + k;
            let pad = "p".repeat((id % 700) as usize); // some rows spill past a page boundary
            c.execute(&format!("INSERT INTO kv VALUES ({id}, {}, '{pad}')", id * 7)).unwrap();
        }
        c.execute("COMMIT").unwrap();
        next += BATCH;
        let mut o = out.lock();
        writeln!(o, "ack {}", next - 1).unwrap();
        o.flush().unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--child") {
        child(&args[2]);
        return;
    }
    let iterations: u32 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(100);
    let path = args.get(2).cloned().unwrap_or_else(|| std::env::temp_dir().join("rdb_crashkill.db").display().to_string());
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{path}.wal"));
    let exe = std::env::current_exe().unwrap();
    let mut rng = Rng::new(0xC0DE);
    let mut acked_total = 0i64;
    let mut kills_midway = 0;
    for it in 0..iterations {
        let mut ch = Command::new(&exe).arg("--child").arg(&path).stdout(Stdio::piped()).spawn().unwrap();
        let stdout = ch.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<i64>();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(n) = line.strip_prefix("ack ") {
                    let _ = tx.send(n.parse().unwrap());
                }
            }
        });
        std::thread::sleep(Duration::from_millis(60 + rng.below(500)));
        ch.kill().unwrap(); // TerminateProcess / SIGKILL: no flushing, no cleanup
        let _ = ch.wait();
        reader.join().unwrap();
        let acked = rx.try_iter().last().unwrap_or(0).max(acked_total);
        // restart on the survivors
        let db = Database::open(&path).unwrap_or_else(|e| panic!("iteration {it}: recovery failed: {e}"));
        let problems = db.verify().unwrap();
        assert!(problems.is_empty(), "iteration {it}: {problems:?}");
        let mut c = db.connect();
        let r = match c.execute("SELECT COUNT(*), COALESCE(MAX(id), 0), COALESCE(MIN(id), 1) FROM kv") {
            Ok(r) => r,
            // killed before the very first CREATE TABLE committed: legitimate only if nothing was ever acknowledged
            Err(e) if e.to_string().contains("no such table") => {
                assert!(acked == 0 && acked_total == 0, "iteration {it}: LOST COMMITTED DATA: table kv vanished after acknowledged commits");
                continue;
            }
            Err(e) => panic!("iteration {it}: {e}"),
        };
        let (count, max, min) = match (&r.rows[0][0], &r.rows[0][1], &r.rows[0][2]) {
            (rdb::value::Value::Int(a), rdb::value::Value::Int(b), rdb::value::Value::Int(c)) => (*a, *b, *c),
            _ => panic!("bad result"),
        };
        assert!(count == max && (count == 0 || min == 1), "iteration {it}: ids not contiguous (count {count}, max {max}, min {min}): partial transaction visible");
        assert!(max % BATCH == 0, "iteration {it}: a transaction of {BATCH} rows is partially present (max id {max})");
        assert!(max >= acked, "iteration {it}: LOST COMMITTED DATA: acknowledged up to {acked}, recovered only {max}");
        assert!(max <= acked + BATCH, "iteration {it}: more than one unacknowledged commit appeared");
        let bad = c.execute("SELECT COUNT(*) FROM kv WHERE v <> id * 7 OR length(pad) <> id % 700").unwrap();
        assert_eq!(bad.rows[0][0], rdb::value::Value::Int(0), "iteration {it}: corrupted row contents");
        if db.shared.recovery.records > 0 {
            kills_midway += 1;
        }
        acked_total = max;
        if it % 20 == 19 || it + 1 == iterations {
            println!("iteration {}: recovered {} rows ok (acked {}, WAL records replayed this time: {}, losers {})", it + 1, max, acked, db.shared.recovery.records, db.shared.recovery.losers);
        }
    }
    println!("\n{iterations} hard kills: no committed row lost, no partial transaction visible, verify() clean every time ({kills_midway} restarts had a WAL to replay)");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{path}.wal"));
}
