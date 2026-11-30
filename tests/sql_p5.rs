//! Subqueries, set operations, INSERT ... SELECT, CAST: behaviours beyond what the SQLite corpus shows.
mod common;
use common::*;

fn setup(c: &mut rdb::db::Connection) {
    exec(c, "CREATE TABLE a (id INTEGER PRIMARY KEY, x INTEGER)");
    exec(c, "CREATE TABLE b (id INTEGER PRIMARY KEY, x INTEGER)");
    exec(c, "INSERT INTO a VALUES (1, 10), (2, 20), (3, 30), (4, NULL)");
    exec(c, "INSERT INTO b VALUES (1, 20), (2, 30), (3, 40)");
}

#[test]
fn subqueries_with_parameters_and_prepared_statements() {
    let (_db, mut c, path) = open("p5_params");
    setup(&mut c);
    let p = c.prepare("SELECT id FROM a WHERE x IN (SELECT x FROM b WHERE id >= ?) ORDER BY id").unwrap();
    assert_eq!(p.nparams, 1);
    assert_eq!(c.run(&p, &[int(1)]).unwrap().render_rows(), vec!["2", "3"]);
    assert_eq!(c.run(&p, &[int(3)]).unwrap().render_rows(), Vec::<String>::new());
    // the subquery is re-evaluated on every run, so data changes are seen
    exec(&mut c, "INSERT INTO b VALUES (9, 10)");
    assert_eq!(c.run(&p, &[int(9)]).unwrap().render_rows(), vec!["1"]);
    let q = c.prepare("SELECT (SELECT COUNT(*) FROM b WHERE x > ?) + ?").unwrap();
    assert_eq!(c.run(&q, &[int(25), int(100)]).unwrap().render_rows(), vec!["102"]);
    cleanup(&path);
}

#[test]
fn subquery_errors_are_clear() {
    let (_db, mut c, path) = open("p5_errors");
    setup(&mut c);
    assert!(err(&mut c, "SELECT id FROM a WHERE x IN (SELECT id, x FROM b)").contains("exactly one column"));
    assert!(err(&mut c, "SELECT (SELECT id, x FROM b)").contains("exactly one column"));
    // correlated subqueries work (see sql_p8); a column that exists in no enclosing query is still an error
    assert_eq!(q(&mut c, "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.x) ORDER BY id"), vec!["2", "3"]);
    assert!(err(&mut c, "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.nosuch)").contains("no such column"));
    assert!(err(&mut c, "SELECT id FROM a UNION SELECT id, x FROM b").contains("same number of result columns"));
    assert!(err(&mut c, "SELECT id FROM a UNION SELECT id FROM b ORDER BY x + 1").contains("compound"));
    assert!(err(&mut c, "SELECT id FROM a WHERE x = (SELECT * FROM nosuch)").contains("no such table"));
    assert!(err(&mut c, "INSERT INTO a SELECT id FROM b").contains("columns"));
    cleanup(&path);
}

#[test]
fn explain_shows_subqueries_and_set_operations() {
    let (_db, mut c, path) = open("p5_explain");
    setup(&mut c);
    let p = q(&mut c, "EXPLAIN SELECT id FROM a WHERE x IN (SELECT x FROM b)").join("\n");
    assert!(p.contains("SUBQUERY #0") && p.contains("evaluated once") && p.contains("IN (subquery #0)"), "{p}");
    let p = q(&mut c, "EXPLAIN SELECT x FROM a UNION SELECT x FROM b").join("\n");
    assert!(p.contains("UNION"), "{p}");
    cleanup(&path);
}

#[test]
fn subquery_results_feed_index_lookups_and_survive_transactions() {
    let (_db, mut c, path) = open("p5_txn");
    setup(&mut c);
    // a scalar subquery used as a primary-key bound still uses the key range
    let p = q(&mut c, "EXPLAIN SELECT x FROM a WHERE id = (SELECT MAX(id) FROM b)").join("\n");
    assert!(p.contains("PRIMARY KEY"), "{p}");
    assert_eq!(q(&mut c, "SELECT x FROM a WHERE id = (SELECT MAX(id) FROM b)"), vec!["30"]);
    // INSERT ... SELECT inside a transaction rolls back cleanly
    exec(&mut c, "BEGIN");
    exec(&mut c, "INSERT INTO b (x) SELECT x FROM a WHERE x IS NOT NULL");
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM b"), vec!["6"]);
    exec(&mut c, "ROLLBACK");
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM b"), vec!["3"]);
    // statement atomicity: a failing INSERT ... SELECT adds nothing
    assert!(err(&mut c, "INSERT INTO b SELECT id, x FROM a").contains("PRIMARY KEY"));
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM b"), vec!["3"]);
    cleanup(&path);
}

#[test]
fn pragmas_integrity_check_and_table_info() {
    let (_db, mut c, path) = open("p5_pragma");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL DEFAULT 'x', score REAL)");
    exec(&mut c, "INSERT INTO t (name) VALUES ('a')");
    assert_eq!(q(&mut c, "PRAGMA integrity_check"), vec!["ok"]);
    assert_eq!(q(&mut c, "PRAGMA table_info(t)"), vec!["0|id|INTEGER|1|NULL|1", "1|name|TEXT|1|x|0", "2|score|REAL|0|NULL|0"]);
    exec(&mut c, "BEGIN");
    assert!(err(&mut c, "PRAGMA integrity_check").contains("transaction"));
    exec(&mut c, "ROLLBACK");
    assert!(err(&mut c, "PRAGMA table_info(nosuch)").contains("no such table"));
    assert!(err(&mut c, "PRAGMA frobnicate").contains("unsupported PRAGMA"));
    cleanup(&path);
}
