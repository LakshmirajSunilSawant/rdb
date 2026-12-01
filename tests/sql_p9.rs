//! Later SQL additions that the SQLite corpus cannot judge (transactions, persistence, engine limits):
//! INSERT OR FAIL / ROLLBACK inside transactions, ALTER TABLE rename / drop across a reopen,
//! recursive CTE limits, window frames with parameters.
mod common;
use common::*;
use rdb::db::{Database, Options};
use std::time::Duration;

#[test]
fn insert_or_fail_and_rollback_inside_transactions() {
    let (_db, mut c, path) = open("p9_conflict");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, u TEXT UNIQUE)");
    exec(&mut c, "INSERT INTO t VALUES (1, 'a')");
    // FAIL: the rows before the failing one stay, the transaction goes on
    exec(&mut c, "BEGIN");
    assert!(err(&mut c, "INSERT OR FAIL INTO t VALUES (2, 'b'), (3, 'a'), (4, 'd')").contains("UNIQUE"));
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1", "2"]);
    exec(&mut c, "INSERT INTO t VALUES (5, 'e')");
    exec(&mut c, "COMMIT");
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1", "2", "5"]);
    // ABORT: the statement is undone, the transaction goes on
    exec(&mut c, "BEGIN");
    exec(&mut c, "INSERT INTO t VALUES (6, 'f')");
    assert!(err(&mut c, "INSERT OR ABORT INTO t VALUES (7, 'g'), (8, 'a')").contains("UNIQUE"));
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1", "2", "5", "6"]);
    exec(&mut c, "COMMIT");
    // ROLLBACK: the whole transaction is undone
    exec(&mut c, "BEGIN");
    exec(&mut c, "INSERT INTO t VALUES (9, 'h')");
    assert!(err(&mut c, "INSERT OR ROLLBACK INTO t VALUES (10, 'a')").contains("UNIQUE"));
    assert_eq!(q(&mut c, "SELECT id FROM t ORDER BY id"), vec!["1", "2", "5", "6"]);
    // the connection works again and is no longer inside a transaction
    exec(&mut c, "INSERT INTO t VALUES (11, 'k')");
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t"), vec!["5"]);
    cleanup(&path);
}

#[test]
fn alter_table_changes_survive_a_reopen() {
    let (db, mut c, path) = open("p9_alter");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, a INTEGER, b TEXT, u INTEGER UNIQUE)");
    exec(&mut c, "CREATE INDEX t_b ON t (b)");
    exec(&mut c, "INSERT INTO t VALUES (1, 10, 'x', 100), (2, 20, 'y', 200)");
    exec(&mut c, "ALTER TABLE t DROP COLUMN a");
    exec(&mut c, "ALTER TABLE t RENAME COLUMN b TO label");
    exec(&mut c, "ALTER TABLE t RENAME TO items");
    exec(&mut c, "INSERT INTO items VALUES (3, 'z', 300)");
    assert_eq!(q(&mut c, "SELECT * FROM items ORDER BY id"), vec!["1|x|100", "2|y|200", "3|z|300"]);
    assert!(err(&mut c, "SELECT * FROM t").contains("no such table"));
    drop(c);
    db.checkpoint().unwrap();
    drop(db);
    let db = Database::open_with(&path, Options { busy_timeout: Duration::from_millis(0), ..Options::default() }).unwrap();
    let mut c = db.connect();
    assert_eq!(q(&mut c, "SELECT id, label FROM items WHERE label = 'y'"), vec!["2|y"]);
    assert_eq!(q(&mut c, "SELECT id FROM items WHERE u = 300"), vec!["3"]);
    assert_eq!(q(&mut c, "PRAGMA table_info(items)").len(), 3);
    // the dropped column's name can be used again
    exec(&mut c, "ALTER TABLE items ADD COLUMN a TEXT DEFAULT 'new'");
    assert_eq!(q(&mut c, "SELECT id, a FROM items ORDER BY id"), vec!["1|new", "2|new", "3|new"]);
    assert!(db.verify().unwrap().is_empty());
    cleanup(&path);
}

#[test]
fn recursive_cte_limits_and_errors() {
    let (_db, mut c, path) = open("p9_rec");
    // UNION removes repeated rows, so this stops by itself
    assert_eq!(q(&mut c, "WITH RECURSIVE t(x) AS (SELECT 1 UNION SELECT (x * 3) % 7 FROM t) SELECT COUNT(*) FROM t"), vec!["6"]);
    // a LIMIT in the CTE itself bounds an otherwise endless recursion
    assert_eq!(q(&mut c, "WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM t LIMIT 4) SELECT SUM(x) FROM t"), vec!["10"]);
    assert!(err(&mut c, "WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM t WHERE x < 3 ORDER BY x) SELECT x FROM t").contains("not supported"));
    cleanup(&path);
}

#[test]
fn window_frames_take_parameters_and_reject_bad_offsets() {
    let (_db, mut c, path) = open("p9_frames");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)");
    exec(&mut c, "INSERT INTO t VALUES (1, 10), (2, 20), (3, 30), (4, 40)");
    let p = c.prepare("SELECT id, SUM(v) OVER (ORDER BY id ROWS BETWEEN ? PRECEDING AND CURRENT ROW) FROM t ORDER BY id").unwrap();
    assert_eq!(c.run(&p, &[int(1)]).unwrap().render_rows(), vec!["1|10", "2|30", "3|50", "4|70"]);
    assert_eq!(c.run(&p, &[int(2)]).unwrap().render_rows(), vec!["1|10", "2|30", "3|60", "4|90"]);
    assert!(c.run(&p, &[int(-1)]).is_err());
    assert!(c.run(&p, &[text("x")]).is_err());
    cleanup(&path);
}
