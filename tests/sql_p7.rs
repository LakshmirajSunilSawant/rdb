//! Planner, statistics and EXPLAIN (FR-9, FR-10, FR-11).
mod common;
use common::*;

fn plan(c: &mut rdb::db::Connection, sql: &str) -> String {
    q(c, &format!("EXPLAIN {sql}")).join("\n")
}

fn load(c: &mut rdb::db::Connection, n: i64) {
    exec(c, "CREATE TABLE t (id INTEGER PRIMARY KEY, flag INTEGER, grp INTEGER, val INTEGER, note TEXT)");
    exec(c, "CREATE INDEX t_flag ON t (flag)");
    exec(c, "CREATE INDEX t_grp ON t (grp)");
    exec(c, "CREATE INDEX t_val ON t (val)");
    exec(c, "BEGIN");
    for i in 0..n {
        // flag: 2 values; grp: 1000 values; val: uniform 0..n
        exec(c, &format!("INSERT INTO t VALUES ({i}, {}, {}, {i}, NULL)", i % 2, i % 1000));
    }
    exec(c, "COMMIT");
}

#[test]
fn analyze_collects_counts_distincts_and_histograms() {
    let (db, mut c, path) = open("p7_stats");
    load(&mut c, 5000);
    exec(&mut c, "ANALYZE");
    let cat = db.shared.catalog.read().unwrap().clone();
    let st = cat.stats_of("t").expect("stats");
    assert_eq!(st.rows, 5000);
    assert_eq!(st.cols[1].distinct, 2);
    assert_eq!(st.cols[2].distinct, 1000);
    assert_eq!(st.cols[3].distinct, 5000);
    assert_eq!(st.cols[4].nulls, 5000);
    assert_eq!(st.cols[3].min, Some(rdb::value::Value::Int(0)));
    assert_eq!(st.cols[3].max, Some(rdb::value::Value::Int(4999)));
    assert_eq!(st.cols[3].histogram.len(), 32);
    assert!(st.table_pages > 10 && st.index_leaf_pages.len() == 3);
    // the histogram is equi-depth: the median bucket bound is near the true median
    let mid = match &st.cols[3].histogram[15] {
        rdb::value::Value::Int(v) => *v,
        _ => panic!(),
    };
    assert!((mid - 2500).abs() < 200, "median bucket bound {mid}");
    // statistics survive a restart
    drop(c);
    drop(db);
    let db = rdb::db::Database::open(&path).unwrap();
    assert_eq!(db.shared.catalog.read().unwrap().stats_of("t").unwrap().rows, 5000);
    cleanup(&path);
}

#[test]
fn planner_uses_statistics_to_choose_between_scan_and_index() {
    let (_db, mut c, path) = open("p7_choice");
    load(&mut c, 5000);
    // without statistics the planner behaves like SQLite's defaults: an equality uses its index
    assert!(plan(&mut c, "SELECT * FROM t WHERE flag = 1").contains("USING INDEX t_flag"));
    exec(&mut c, "ANALYZE");
    // flag has 2 distinct values: half the table matches, so a sequential scan is cheaper
    let p = plan(&mut c, "SELECT * FROM t WHERE flag = 1");
    assert!(p.contains("SCAN t") && !p.contains("t_flag"), "{p}");
    // grp has 1000 distinct values: ~5 rows per key, the index wins
    assert!(plan(&mut c, "SELECT * FROM t WHERE grp = 17").contains("USING INDEX t_grp"));
    // histogram-driven range choices
    let narrow = plan(&mut c, "SELECT * FROM t WHERE val >= 100 AND val < 150");
    assert!(narrow.contains("t_val") || narrow.contains("PRIMARY"), "{narrow}");
    let wide = plan(&mut c, "SELECT * FROM t WHERE val >= 100");
    assert!(wide.contains("SCAN t"), "a range covering 98% of the table should scan: {wide}");
    let wide2 = plan(&mut c, "SELECT * FROM t WHERE val > 4900");
    assert!(wide2.contains("t_val"), "a 2% range should use the index: {wide2}");
    // row estimates in EXPLAIN follow the statistics
    let est = plan(&mut c, "SELECT * FROM t WHERE grp = 17");
    assert!(est.contains("~5 rows") || est.contains("~4 rows") || est.contains("~6 rows"), "{est}");
    // primary key lookups stay lookups
    assert!(plan(&mut c, "SELECT * FROM t WHERE id = 42").contains("PRIMARY KEY (id=42)"));
    // answers do not depend on the plan
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE flag = 1"), vec!["2500"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE val >= 100 AND val < 150"), vec!["50"]);
    cleanup(&path);
}

#[test]
fn planner_picks_the_index_where_sqlite_does_on_the_benchmark_shapes() {
    // the benchmark workloads: point lookup, 1% range scan, FK join with and without an index
    let (_db, mut c, path) = open("p7_bench_shapes");
    exec(&mut c, "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)");
    exec(&mut c, "CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER, amount INTEGER)");
    exec(&mut c, "BEGIN");
    for i in 0..400 {
        exec(&mut c, &format!("INSERT INTO users VALUES ({i}, 'u{i}')"));
    }
    for i in 0..4000 {
        exec(&mut c, &format!("INSERT INTO orders VALUES ({i}, {}, {})", i % 400, i % 97));
    }
    exec(&mut c, "COMMIT");
    exec(&mut c, "ANALYZE");
    assert!(plan(&mut c, "SELECT * FROM orders WHERE id = ?").contains("PRIMARY KEY (id=?1)"));
    let r = plan(&mut c, "SELECT * FROM orders WHERE id >= 100 AND id < 140");
    assert!(r.contains("PRIMARY KEY (id>=100 AND id<140)"), "{r}");
    // join without an index on the FK: hash join
    let j = plan(&mut c, "SELECT u.name, o.amount FROM users u JOIN orders o ON o.user_id = u.id");
    assert!(j.contains("HASH INNER JOIN"), "{j}");
    // with an index on the FK and a selective driver, probe by index
    exec(&mut c, "CREATE INDEX orders_user ON orders (user_id)");
    exec(&mut c, "ANALYZE");
    let j = plan(&mut c, "SELECT u.name, o.amount FROM users u JOIN orders o ON o.user_id = u.id WHERE u.id < 5");
    assert!(j.contains("INDEX NESTED LOOP") && j.contains("orders_user"), "{j}");
    // every shape returns the right answer whichever plan is used
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM users u JOIN orders o ON o.user_id = u.id"), vec!["4000"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM users u JOIN orders o ON o.user_id = u.id WHERE u.id < 5"), vec!["50"]);
    cleanup(&path);
}

#[test]
fn explain_for_dml_and_prepared_statements() {
    let (_db, mut c, path) = open("p7_explain");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, a INTEGER)");
    exec(&mut c, "INSERT INTO t VALUES (1, 1), (2, 2)");
    assert!(plan(&mut c, "UPDATE t SET a = 5 WHERE id = 1").contains("UPDATE t") && plan(&mut c, "UPDATE t SET a = 5 WHERE id = 1").contains("PRIMARY KEY"));
    assert!(plan(&mut c, "DELETE FROM t WHERE a = 2").contains("SCAN t"));
    // a prepared statement is planned once and re-planned only when the schema changes
    let p = c.prepare("SELECT a FROM t WHERE a = ?").unwrap();
    assert_eq!(c.run(&p, &[int(2)]).unwrap().render_rows(), vec!["2"]);
    exec(&mut c, "CREATE INDEX t_a ON t (a)");
    assert_eq!(c.run(&p, &[int(2)]).unwrap().render_rows(), vec!["2"]);
    assert!(plan(&mut c, "SELECT a FROM t WHERE a = ?").contains("USING INDEX t_a"));
    cleanup(&path);
}
