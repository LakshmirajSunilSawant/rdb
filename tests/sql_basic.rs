mod common;
use common::*;
use rdb::db::Database;
use rdb::value::Value;

#[test]
fn create_insert_select_basic() {
    let (_db, mut c, path) = open("basic");
    exec(&mut c, "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, age INTEGER, score REAL, active BOOLEAN DEFAULT TRUE)");
    exec(&mut c, "INSERT INTO users (id, name, age, score) VALUES (1, 'alice', 30, 1.5), (2, 'bob', 25, 2.5), (3, 'carol', NULL, 3.5)");
    assert_eq!(q(&mut c, "SELECT * FROM users ORDER BY id"), vec!["1|alice|30|1.5|1", "2|bob|25|2.5|1", "3|carol|NULL|3.5|1"]);
    assert_eq!(q(&mut c, "SELECT name FROM users WHERE age > 26"), vec!["alice"]);
    assert_eq!(q(&mut c, "SELECT name, age + 1 AS next FROM users WHERE age IS NOT NULL ORDER BY next DESC"), vec!["alice|31", "bob|26"]);
    assert_eq!(q(&mut c, "SELECT id FROM users WHERE name LIKE '%o%' ORDER BY id"), vec!["2", "3"]);
    assert_eq!(q(&mut c, "SELECT id FROM users ORDER BY age"), vec!["3", "2", "1"]); // NULL first
    assert_eq!(q(&mut c, "SELECT id FROM users ORDER BY age DESC"), vec!["1", "2", "3"]); // NULL last
    assert_eq!(q(&mut c, "SELECT id FROM users ORDER BY id LIMIT 2 OFFSET 1"), vec!["2", "3"]);
    assert_eq!(q(&mut c, "SELECT DISTINCT active FROM users"), vec!["1"]);
    assert_eq!(q(&mut c, "SELECT 1 + 2, 'x' || 'y'"), vec!["3|xy"]);
    assert_eq!(q(&mut c, "SELECT id FROM users WHERE id IN (1, 3) AND name <> 'carol'"), vec!["1"]);
    assert_eq!(q(&mut c, "SELECT id, name FROM users ORDER BY 2 DESC LIMIT 1"), vec!["3|carol"]);
    assert_eq!(q(&mut c, "SELECT u.id FROM users AS u WHERE u.id = 2"), vec!["2"]);
    cleanup(&path);
}

#[test]
fn constraints_are_enforced() {
    let (_db, mut c, path) = open("constraints");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, email TEXT UNIQUE, n INTEGER NOT NULL DEFAULT 7, r REAL, b BOOLEAN)");
    exec(&mut c, "INSERT INTO t (id, email) VALUES (1, 'a@x')");
    assert_eq!(q(&mut c, "SELECT n FROM t"), vec!["7"]);
    assert!(err(&mut c, "INSERT INTO t (id, email) VALUES (1, 'b@x')").contains("PRIMARY KEY"));
    assert!(err(&mut c, "INSERT INTO t (id, email) VALUES (2, 'a@x')").contains("UNIQUE"));
    assert!(err(&mut c, "INSERT INTO t (id, email, n) VALUES (3, 'c@x', NULL)").contains("NOT NULL"));
    assert!(err(&mut c, "INSERT INTO t (id, email, n) VALUES (3, 'c@x', 'text')").contains("type mismatch"));
    assert!(err(&mut c, "INSERT INTO t (id, b) VALUES (4, 2)").contains("type mismatch"));
    exec(&mut c, "INSERT INTO t (id, r) VALUES (5, 3)"); // int widened to real
    assert_eq!(q(&mut c, "SELECT r FROM t WHERE id = 5"), vec!["3.0"]);
    exec(&mut c, "INSERT INTO t (id, email) VALUES (6, NULL), (7, NULL)"); // NULLs don't collide
    assert!(err(&mut c, "INSERT INTO t (id, nosuch) VALUES (8, 1)").contains("no column"));
    assert!(err(&mut c, "INSERT INTO t (id, email) VALUES (8)").contains("values"));
    assert!(err(&mut c, "SELECT nosuch FROM t").contains("no such column"));
    assert!(err(&mut c, "SELECT * FROM nosuch").contains("no such table"));
    assert!(err(&mut c, "UPDATE t SET email = 'a@x' WHERE id = 5").contains("UNIQUE"));
    cleanup(&path);
}

#[test]
fn failed_statement_is_atomic() {
    let (_db, mut c, path) = open("atomic");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, u INTEGER UNIQUE)");
    exec(&mut c, "INSERT INTO t VALUES (1, 10)");
    assert!(err(&mut c, "INSERT INTO t VALUES (2, 20), (3, 30), (4, 10)").contains("UNIQUE"));
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1"]);
    exec(&mut c, "INSERT INTO t VALUES (2, 20), (3, 30)");
    assert!(err(&mut c, "UPDATE t SET u = 99 WHERE id >= 2").contains("UNIQUE"));
    assert_eq!(q(&mut c, "SELECT id, u FROM t ORDER BY id"), vec!["1|10", "2|20", "3|30"]);
    cleanup(&path);
}

#[test]
fn update_and_delete() {
    let (_db, mut c, path) = open("upd_del");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER, s TEXT)");
    for i in 1..=20 {
        exec(&mut c, &format!("INSERT INTO t VALUES ({i}, {}, 'row{i}')", i * 10));
    }
    let r = c.execute("UPDATE t SET v = v + 1 WHERE id <= 5").unwrap();
    assert_eq!(r.affected, 5);
    assert_eq!(q(&mut c, "SELECT v FROM t WHERE id <= 6 ORDER BY id"), vec!["11", "21", "31", "41", "51", "60"]);
    let r = c.execute("UPDATE t SET id = id + 100 WHERE id = 20").unwrap(); // primary key change
    assert_eq!(r.affected, 1);
    assert_eq!(q(&mut c, "SELECT id FROM t WHERE id > 19"), vec!["120"]);
    let r = c.execute("DELETE FROM t WHERE id % 2 = 0").unwrap();
    assert_eq!(r.affected, 10); // evens 2..18 plus 120
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1", "3", "5", "7", "9", "11", "13", "15", "17", "19"]);
    assert_eq!(c.execute("DELETE FROM t WHERE id = 999").unwrap().affected, 0);
    assert_eq!(c.execute("DELETE FROM t").unwrap().affected, 10);
    assert!(q(&mut c, "SELECT * FROM t").is_empty());
    // reinsert same keys after delete
    exec(&mut c, "INSERT INTO t VALUES (1, 1, 'again')");
    assert_eq!(q(&mut c, "SELECT s FROM t"), vec!["again"]);
    cleanup(&path);
}

#[test]
fn automatic_keys_and_rowid() {
    let (_db, mut c, path) = open("autokey");
    exec(&mut c, "CREATE TABLE a (id INTEGER PRIMARY KEY, v TEXT)");
    exec(&mut c, "INSERT INTO a (v) VALUES ('x'), ('y')");
    exec(&mut c, "INSERT INTO a (id, v) VALUES (10, 'z')");
    exec(&mut c, "INSERT INTO a (v) VALUES ('w')");
    assert_eq!(q(&mut c, "SELECT id, v FROM a ORDER BY id"), vec!["1|x", "2|y", "10|z", "11|w"]);
    exec(&mut c, "CREATE TABLE b (name TEXT, n INTEGER)"); // hidden rowid
    exec(&mut c, "INSERT INTO b VALUES ('p', 1), ('p', 1), ('q', 2)"); // duplicates allowed
    assert_eq!(q(&mut c, "SELECT * FROM b ORDER BY rowid"), vec!["p|1", "p|1", "q|2"]);
    assert_eq!(q(&mut c, "SELECT rowid, name FROM b WHERE rowid = 3"), vec!["3|q"]);
    exec(&mut c, "CREATE TABLE cp (a INTEGER, b TEXT, v INTEGER, PRIMARY KEY (a, b))");
    exec(&mut c, "INSERT INTO cp VALUES (1, 'x', 1), (1, 'y', 2), (2, 'x', 3)");
    assert!(err(&mut c, "INSERT INTO cp VALUES (1, 'x', 9)").contains("PRIMARY KEY"));
    assert_eq!(q(&mut c, "SELECT v FROM cp WHERE a = 1 ORDER BY b"), vec!["1", "2"]);
    assert_eq!(q(&mut c, "SELECT v FROM cp WHERE a = 1 AND b = 'y'"), vec!["2"]);
    cleanup(&path);
}

#[test]
fn transactions_commit_and_rollback() {
    let (_db, mut c, path) = open("txn");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)");
    exec(&mut c, "INSERT INTO t VALUES (1, 1)");
    exec(&mut c, "BEGIN");
    exec(&mut c, "INSERT INTO t VALUES (2, 2)");
    exec(&mut c, "UPDATE t SET v = 100 WHERE id = 1");
    exec(&mut c, "DELETE FROM t WHERE id = 1");
    assert_eq!(q(&mut c, "SELECT id FROM t"), vec!["2"]);
    exec(&mut c, "ROLLBACK");
    assert_eq!(q(&mut c, "SELECT id, v FROM t"), vec!["1|1"]);
    exec(&mut c, "BEGIN");
    exec(&mut c, "INSERT INTO t VALUES (3, 3)");
    // a failing statement inside a transaction only undoes itself
    assert!(err(&mut c, "INSERT INTO t VALUES (4, 4), (3, 3)").contains("PRIMARY KEY"));
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1", "3"]);
    exec(&mut c, "COMMIT");
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1", "3"]);
    assert!(err(&mut c, "COMMIT").contains("no transaction"));
    assert!(err(&mut c, "ROLLBACK").contains("no transaction"));
    exec(&mut c, "BEGIN");
    assert!(err(&mut c, "BEGIN").contains("within a transaction"));
    // DDL rolls back too
    exec(&mut c, "CREATE TABLE tmp (x INTEGER)");
    exec(&mut c, "INSERT INTO tmp VALUES (1)");
    exec(&mut c, "ROLLBACK");
    assert!(err(&mut c, "SELECT * FROM tmp").contains("no such table"));
    // table is creatable again and pages are not leaked
    exec(&mut c, "CREATE TABLE tmp (x INTEGER)");
    cleanup(&path);
}

#[test]
fn prepared_statements_and_parameters() {
    let (_db, mut c, path) = open("prepared");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, v REAL)");
    let ins = c.prepare("INSERT INTO t VALUES (?, ?, ?)").unwrap();
    assert_eq!(ins.nparams, 3);
    for i in 0..100 {
        c.run(&ins, &[int(i), text(&format!("n{i}")), Value::Real(i as f64 / 2.0)]).unwrap();
    }
    let sel = c.prepare("SELECT name FROM t WHERE id = ?").unwrap();
    assert_eq!(c.run(&sel, &[int(42)]).unwrap().render_rows(), vec!["n42"]);
    assert_eq!(c.run(&sel, &[int(7)]).unwrap().render_rows(), vec!["n7"]);
    assert!(c.run(&sel, &[int(1000)]).unwrap().rows.is_empty());
    assert!(c.run(&sel, &[]).is_err());
    let range = c.prepare("SELECT COUNT_X FROM t").err();
    assert!(range.is_some());
    let range = c.prepare("SELECT id FROM t WHERE id >= ? AND id < ? ORDER BY id").unwrap();
    assert_eq!(c.run(&range, &[int(10), int(13)]).unwrap().render_rows(), vec!["10", "11", "12"]);
    let upd = c.prepare("UPDATE t SET name = ? WHERE id = ?").unwrap();
    assert_eq!(c.run(&upd, &[text("renamed"), int(5)]).unwrap().affected, 1);
    assert_eq!(c.run(&sel, &[int(5)]).unwrap().render_rows(), vec!["renamed"]);
    // statement survives a schema change (re-planned)
    exec(&mut c, "CREATE INDEX idx_name ON t (name)");
    assert_eq!(c.run(&sel, &[int(5)]).unwrap().render_rows(), vec!["renamed"]);
    // NULL parameter never matches an equality
    assert!(c.run(&sel, &[Value::Null]).unwrap().rows.is_empty());
    cleanup(&path);
}

#[test]
fn data_survives_reopen() {
    let path = tmp("reopen");
    {
        let db = Database::open(&path).unwrap();
        let mut c = db.connect();
        exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, s TEXT UNIQUE)");
        exec(&mut c, "CREATE INDEX t_s ON t (s)");
        for i in 0..500 {
            exec(&mut c, &format!("INSERT INTO t VALUES ({i}, 'v{i}')"));
        }
        exec(&mut c, "DELETE FROM t WHERE id >= 400");
    }
    {
        let db = Database::open(&path).unwrap();
        let mut c = db.connect();
        assert_eq!(q(&mut c, "SELECT s FROM t WHERE id = 123"), vec!["v123"]);
        assert_eq!(q(&mut c, "SELECT id FROM t WHERE id > 395 ORDER BY id"), vec!["396", "397", "398", "399"]);
        assert!(err(&mut c, "INSERT INTO t VALUES (1000, 'v5')").contains("UNIQUE"));
        exec(&mut c, "INSERT INTO t VALUES (1000, 'new')");
        assert_eq!(db.last_committed() > 0, true);
    }
    cleanup(&path);
}

#[test]
fn drop_table_and_index_free_pages() {
    let (_db, mut c, path) = open("drop");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, s TEXT)");
    exec(&mut c, "CREATE INDEX i1 ON t (s)");
    for i in 0..300 {
        exec(&mut c, &format!("INSERT INTO t VALUES ({i}, 'str{i}')"));
    }
    exec(&mut c, "DROP INDEX i1");
    assert!(err(&mut c, "DROP INDEX i1").contains("no such index"));
    exec(&mut c, "DROP INDEX IF EXISTS i1");
    exec(&mut c, "DROP TABLE t");
    assert!(err(&mut c, "SELECT * FROM t").contains("no such table"));
    exec(&mut c, "DROP TABLE IF EXISTS t");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY)");
    exec(&mut c, "CREATE TABLE IF NOT EXISTS t (zzz INTEGER)");
    assert!(err(&mut c, "CREATE TABLE t (id INTEGER)").contains("already exists"));
    let problems = c.database().shared.pager.lock().unwrap().integrity_check().unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    cleanup(&path);
}

#[test]
fn explain_shows_the_access_path() {
    let (_db, mut c, path) = open("explain");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, a INTEGER, b TEXT)");
    let plan = q(&mut c, "EXPLAIN SELECT * FROM t WHERE id = 5").join("\n");
    assert!(plan.contains("SEARCH t USING PRIMARY KEY (id=5)"), "{plan}");
    let plan = q(&mut c, "EXPLAIN SELECT * FROM t WHERE a = 5").join("\n");
    assert!(plan.contains("SCAN t"), "{plan}");
    let plan = q(&mut c, "EXPLAIN SELECT * FROM t WHERE id > 5 AND id <= 10 ORDER BY a LIMIT 3").join("\n");
    assert!(plan.contains("id>5") && plan.contains("id<=10") && plan.contains("SORT") && plan.contains("LIMIT"), "{plan}");
    cleanup(&path);
}

#[test]
fn parse_and_semantic_errors_surface() {
    let (_db, mut c, path) = open("errors");
    assert!(err(&mut c, "SELEC 1").contains("position 0"));
    assert!(err(&mut c, "SELECT 1 +").contains("position 10"));
    assert!(err(&mut c, "CREATE VIEW v AS SELECT 1").contains("unsupported"));
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY)");
    assert!(err(&mut c, "SELECT id FROM t WHERE").contains("syntax"));
    assert!(err(&mut c, "SELECT nofunc(1)").contains("no such function"));
    cleanup(&path);
}

#[test]
fn integrity_check_reports_every_damaged_page() {
    let path = tmp("integrity");
    {
        let db = Database::open(&path).unwrap();
        let mut c = db.connect();
        exec(&mut c, "CREATE TABLE a (id INTEGER PRIMARY KEY, s TEXT)");
        exec(&mut c, "CREATE TABLE b (id INTEGER PRIMARY KEY, s TEXT)");
        exec(&mut c, "INSERT INTO a VALUES (1, 'x')");
        exec(&mut c, "INSERT INTO b VALUES (1, 'y')");
        assert!(db.verify().unwrap().is_empty());
    }
    // flip one byte in two different data pages (never the meta page)
    {
        use std::io::{Read, Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let pages = f.metadata().unwrap().len() / 8192;
        assert!(pages >= 4);
        for pg in [2u64, 3] {
            let mut b = [0u8; 1];
            f.seek(SeekFrom::Start(pg * 8192 + 3000)).unwrap();
            f.read_exact(&mut b).unwrap();
            f.seek(SeekFrom::Start(pg * 8192 + 3000)).unwrap();
            f.write_all(&[b[0] ^ 0x40]).unwrap();
        }
    }
    let db = Database::open(&path).unwrap();
    let problems = db.verify().unwrap();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].contains("page 2") && problems[1].contains("page 3"), "{problems:?}");
    let mut c = db.connect();
    assert!(c.execute("SELECT * FROM a").is_err() || c.execute("SELECT * FROM b").is_err());
    drop(c);
    std::mem::forget(db); // its shutdown checkpoint would trip over the damaged pages
    cleanup(&path);
}
