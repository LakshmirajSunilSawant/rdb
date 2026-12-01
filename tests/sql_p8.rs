//! CTEs, FROM-subqueries, views and the other later SQL features: behaviours beyond the SQLite corpus.
mod common;
use common::*;
use rdb::db::{Database, Options};
use std::time::Duration;

fn setup(c: &mut rdb::db::Connection) {
    exec(c, "CREATE TABLE a (id INTEGER PRIMARY KEY, x INTEGER)");
    exec(c, "INSERT INTO a VALUES (1, 10), (2, 20), (3, 20), (4, NULL)");
}

#[test]
fn views_persist_and_follow_the_data() {
    let (db, mut c, path) = open("p8_views");
    setup(&mut c);
    exec(&mut c, "CREATE VIEW big AS SELECT id FROM a WHERE x >= 20");
    assert_eq!(q(&mut c, "SELECT id FROM big ORDER BY id"), vec!["2", "3"]);
    exec(&mut c, "INSERT INTO a VALUES (5, 99)");
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM big"), vec!["3"]);
    drop(c);
    db.checkpoint().unwrap();
    drop(db);
    // reopen: the view definition is stored in the catalog
    let db = Database::open_with(&path, Options { busy_timeout: Duration::from_millis(0), ..Options::default() }).unwrap();
    let mut c = db.connect();
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM big"), vec!["3"]);
    assert!(db.verify().unwrap().is_empty());
    cleanup(&path);
}

#[test]
fn view_ddl_is_transactional_and_strict() {
    let (_db, mut c, path) = open("p8_view_ddl");
    setup(&mut c);
    exec(&mut c, "BEGIN");
    exec(&mut c, "CREATE VIEW v AS SELECT id FROM a");
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM v"), vec!["4"]);
    exec(&mut c, "ROLLBACK");
    assert!(err(&mut c, "SELECT * FROM v").contains("no such table"));
    // unlike SQLite, a view over a missing table, or with a wrong column list, is rejected when created
    assert!(err(&mut c, "CREATE VIEW bad AS SELECT * FROM missing_table").contains("no such table"));
    assert!(err(&mut c, "CREATE VIEW bad (only_one) AS SELECT id, x FROM a").contains("column names"));
    assert!(err(&mut c, "CREATE VIEW a AS SELECT 1").contains("already a table"));
    exec(&mut c, "CREATE VIEW v AS SELECT id FROM a");
    assert!(err(&mut c, "CREATE TABLE v (k INTEGER)").contains("already a view"));
    assert!(err(&mut c, "INSERT INTO v VALUES (1)").contains("no such table"));
    cleanup(&path);
}

#[test]
fn ctes_and_derived_tables_with_parameters() {
    let (_db, mut c, path) = open("p8_params");
    setup(&mut c);
    let p = c.prepare("WITH t AS (SELECT id, x FROM a WHERE id >= ?) SELECT COUNT(*) FROM t WHERE x > ?").unwrap();
    assert_eq!(p.nparams, 2);
    assert_eq!(c.run(&p, &[int(1), int(15)]).unwrap().render_rows(), vec!["2"]);
    assert_eq!(c.run(&p, &[int(3), int(15)]).unwrap().render_rows(), vec!["1"]);
    let p = c.prepare("SELECT n FROM (SELECT COUNT(*) AS n FROM a WHERE id > ?) s").unwrap();
    assert_eq!(c.run(&p, &[int(2)]).unwrap().render_rows(), vec!["2"]);
    // a CTE is computed once even when named twice, and it sees data changes between runs
    let p = c.prepare("WITH t AS (SELECT id FROM a) SELECT COUNT(*) FROM t t1 JOIN t t2 ON t1.id = t2.id").unwrap();
    assert_eq!(c.run(&p, &[]).unwrap().render_rows(), vec!["4"]);
    exec(&mut c, "INSERT INTO a VALUES (9, 1)");
    assert_eq!(c.run(&p, &[]).unwrap().render_rows(), vec!["5"]);
    cleanup(&path);
}

#[test]
fn cte_errors_and_explain() {
    let (_db, mut c, path) = open("p8_errors");
    setup(&mut c);
    assert_eq!(q(&mut c, "WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM t WHERE x < 4) SELECT SUM(x) FROM t"), vec!["10"]);
    // an unbounded recursion is cut by a LIMIT that reads the rows unchanged
    assert_eq!(q(&mut c, "WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM t) SELECT x FROM t LIMIT 3"), vec!["1", "2", "3"]);
    // a prepared recursive CTE takes parameters
    let p = c.prepare("WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM t WHERE x < ?) SELECT COUNT(*) FROM t").unwrap();
    assert_eq!(c.run(&p, &[int(5)]).unwrap().render_rows(), vec!["5"]);
    assert_eq!(c.run(&p, &[int(8)]).unwrap().render_rows(), vec!["8"]);
    assert!(err(&mut c, "WITH RECURSIVE t(x) AS (SELECT x FROM t UNION ALL SELECT 1) SELECT * FROM t").contains("recursive reference"));
    assert!(err(&mut c, "WITH t(p, q) AS (SELECT id FROM a) SELECT * FROM t").contains("column names"));
    assert!(err(&mut c, "SELECT * FROM (SELECT 1 AS k) s WHERE nope = 1").contains("no such column"));
    let p = q(&mut c, "EXPLAIN WITH t AS (SELECT id FROM a WHERE x > 5) SELECT id FROM t WHERE id > 1").join("\n");
    assert!(p.contains("SUBQUERY #0") && p.contains("SCAN subquery result AS t"), "{p}");
    cleanup(&path);
}

#[test]
fn window_functions_over_groups() {
    let (_db, mut c, path) = open("p8_window");
    setup(&mut c);
    // the window runs over the aggregated rows
    assert_eq!(
        q(&mut c, "SELECT x, COUNT(*), rank() OVER (ORDER BY COUNT(*) DESC) FROM a WHERE x IS NOT NULL GROUP BY x ORDER BY x"),
        q(&mut c, "SELECT x, n, rank() OVER (ORDER BY n DESC) FROM (SELECT x, COUNT(*) AS n FROM a WHERE x IS NOT NULL GROUP BY x) ORDER BY x")
    );
    // the older, explicit form still works
    assert_eq!(q(&mut c, "SELECT x, n, rank() OVER (ORDER BY n DESC) FROM (SELECT x, COUNT(*) AS n FROM a WHERE x IS NOT NULL GROUP BY x) ORDER BY x"), vec!["10|1|2", "20|2|1"]);
    assert!(err(&mut c, "SELECT id FROM a WHERE rank() OVER (ORDER BY id) = 1").contains("misuse of window function"));
    assert!(err(&mut c, "SELECT sum(id) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW EXCLUDE CURRENT ROW) FROM a").contains("EXCLUDE"));
    let p = q(&mut c, "EXPLAIN SELECT id, row_number() OVER (ORDER BY id) FROM a").join("\n");
    assert!(p.contains("WINDOW [row_number]"), "{p}");
    cleanup(&path);
}

#[test]
fn added_columns_survive_reopen_vacuum_and_integrity_check() {
    let (db, mut c, path) = open("p8_alter");
    setup(&mut c);
    exec(&mut c, "ALTER TABLE a ADD COLUMN tag TEXT DEFAULT 'old'");
    exec(&mut c, "INSERT INTO a VALUES (5, 50, 'new')");
    exec(&mut c, "UPDATE a SET tag = 'upd' WHERE id = 2");
    assert_eq!(q(&mut c, "SELECT id, tag FROM a ORDER BY id"), vec!["1|old", "2|upd", "3|old", "4|old", "5|new"]);
    exec(&mut c, "VACUUM");
    drop(c);
    db.checkpoint().unwrap();
    drop(db);
    let db = Database::open_with(&path, Options { busy_timeout: Duration::from_millis(0), ..Options::default() }).unwrap();
    let mut c = db.connect();
    assert_eq!(q(&mut c, "SELECT id, tag FROM a ORDER BY id"), vec!["1|old", "2|upd", "3|old", "4|old", "5|new"]);
    assert!(db.verify().unwrap().is_empty());
    cleanup(&path);
}

#[test]
fn correlated_subqueries_prepared_explained_and_limited() {
    let (_db, mut c, path) = open("p8_corr");
    setup(&mut c);
    exec(&mut c, "CREATE TABLE b (id INTEGER PRIMARY KEY, x INTEGER)");
    exec(&mut c, "INSERT INTO b VALUES (1, 20), (2, 20), (3, 30)");
    let p = c.prepare("SELECT id FROM a WHERE (SELECT COUNT(*) FROM b WHERE b.x = a.x AND b.id >= ?) > 0 ORDER BY id").unwrap();
    assert_eq!(p.nparams, 1);
    assert_eq!(c.run(&p, &[int(1)]).unwrap().render_rows(), vec!["2", "3"]);
    assert_eq!(c.run(&p, &[int(3)]).unwrap().render_rows(), Vec::<String>::new());
    let e = q(&mut c, "EXPLAIN SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.x)").join("\n");
    assert!(e.contains("correlated"), "{e}");
    // an index on the inner column is used for every outer row
    exec(&mut c, "CREATE INDEX b_x ON b (x)");
    let e = q(&mut c, "EXPLAIN SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.x)").join("\n");
    assert!(e.contains("USING INDEX b_x"), "{e}");
    // a subquery may also read columns of a query two or more levels out
    assert_eq!(q(&mut c, "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE EXISTS (SELECT 1 FROM b b2 WHERE b2.x = a.x)) ORDER BY id"), vec!["2", "3"]);
    let m = err(&mut c, "SELECT id FROM a WHERE EXISTS (SELECT 1 FROM b WHERE EXISTS (SELECT 1 FROM b b2 WHERE b2.x = nosuch.x))");
    assert!(m.contains("no such column"), "{m}");
    // data changes are seen on the next run
    exec(&mut c, "INSERT INTO b VALUES (9, 10)");
    assert_eq!(c.run(&p, &[int(1)]).unwrap().render_rows(), vec!["1", "2", "3"]);
    cleanup(&path);
}
