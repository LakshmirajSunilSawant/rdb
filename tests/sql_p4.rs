mod common;
use common::*;

fn plan(c: &mut rdb::db::Connection, sql: &str) -> String {
    q(c, &format!("EXPLAIN {sql}")).join("\n")
}

#[test]
fn index_is_used_and_stays_consistent() {
    let (_db, mut c, path) = open("p4_index");
    exec(&mut c, "CREATE TABLE t (id INTEGER PRIMARY KEY, a INTEGER, b TEXT, c INTEGER)");
    exec(&mut c, "CREATE INDEX t_a ON t (a)");
    exec(&mut c, "CREATE INDEX t_bc ON t (b, c)");
    exec(&mut c, "BEGIN");
    for i in 0..2000 {
        exec(&mut c, &format!("INSERT INTO t VALUES ({i}, {}, 'b{}', {})", i % 50, i % 7, i % 13));
    }
    exec(&mut c, "COMMIT");
    assert!(plan(&mut c, "SELECT * FROM t WHERE a = 5").contains("USING INDEX t_a (a=5)"));
    assert!(plan(&mut c, "SELECT * FROM t WHERE a >= 5 AND a < 8").contains("USING INDEX t_a"));
    assert!(plan(&mut c, "SELECT * FROM t WHERE b = 'b3' AND c = 4").contains("USING INDEX t_bc (b='b3' AND c=4)"));
    assert!(plan(&mut c, "SELECT * FROM t WHERE b = 'b3' AND c > 4").contains("t_bc"));
    assert!(plan(&mut c, "SELECT * FROM t WHERE c = 4").contains("SCAN t")); // not a prefix of any index
    assert!(plan(&mut c, "SELECT * FROM t WHERE id = 7").contains("PRIMARY KEY"));
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a = 5"), vec!["40"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a >= 5 AND a < 8"), vec!["120"]);
    // updates that move rows between index keys, and deletes, keep index results exact
    exec(&mut c, "UPDATE t SET a = 99 WHERE id < 100 AND a = 5");
    exec(&mut c, "DELETE FROM t WHERE a = 6");
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a = 5"), vec!["38"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a = 99"), vec!["2"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a = 6"), vec!["0"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t"), vec!["1960"]);
    // index scan must give the same answer as a forced full scan
    let via_index = q(&mut c, "SELECT id FROM t WHERE a = 17 ORDER BY id");
    let via_scan = q(&mut c, "SELECT id FROM t WHERE a + 0 = 17 ORDER BY id");
    assert_eq!(via_index, via_scan);
    // typed bounds: real literal against an integer index
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a = 5.0"), q(&mut c, "SELECT COUNT(*) FROM t WHERE a = 5"));
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a = 5.5"), vec!["0"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM t WHERE a = NULL"), vec!["0"]);
    let problems = c.database().shared.pager.lock().unwrap().integrity_check().unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    cleanup(&path);
}

#[test]
fn join_strategies() {
    let (_db, mut c, path) = open("p4_joins");
    exec(&mut c, "CREATE TABLE small (id INTEGER PRIMARY KEY, v TEXT)");
    exec(&mut c, "CREATE TABLE big (id INTEGER PRIMARY KEY, sid INTEGER, w INTEGER)");
    exec(&mut c, "BEGIN");
    for i in 0..50 {
        exec(&mut c, &format!("INSERT INTO small VALUES ({i}, 's{i}')"));
    }
    for i in 0..1000 {
        exec(&mut c, &format!("INSERT INTO big VALUES ({i}, {}, {})", i % 60, i));
    }
    exec(&mut c, "COMMIT");
    // joining on the right table's primary key -> probe by key
    let p = plan(&mut c, "SELECT * FROM big b JOIN small s ON b.sid = s.id");
    assert!(p.contains("JOIN"), "{p}");
    // no usable index on big.sid: hash join when big is on the right
    let p = plan(&mut c, "SELECT * FROM small s JOIN big b ON b.sid = s.id");
    assert!(p.contains("HASH INNER JOIN"), "{p}");
    exec(&mut c, "CREATE INDEX big_sid ON big (sid)");
    let r1 = q(&mut c, "SELECT s.id, COUNT(*) FROM small s JOIN big b ON b.sid = s.id GROUP BY s.id ORDER BY s.id");
    assert_eq!(r1.len(), 50);
    assert_eq!(r1[0], "0|17"); // sid 0 appears for i = 0, 60, ..., 960 -> 17 times
    assert_eq!(r1[49], "49|16"); // sid >= 40 occurs only 16 times
    // non-equi join falls back to nested loops and still works
    let p = plan(&mut c, "SELECT * FROM small a JOIN small b ON a.id < b.id");
    assert!(p.contains("NESTED LOOP"), "{p}");
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM small a JOIN small b ON a.id < b.id"), vec![format!("{}", 50 * 49 / 2)]);
    // LEFT JOIN keeps unmatched left rows
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM big b LEFT JOIN small s ON b.sid = s.id"), vec!["1000"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM big b LEFT JOIN small s ON b.sid = s.id WHERE s.id IS NULL"), vec!["160"]);
    // ON-clause filters on the nullable side do not drop left rows; WHERE filters do
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM big b LEFT JOIN small s ON b.sid = s.id AND s.id < 10"), vec!["1000"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM big b LEFT JOIN small s ON b.sid = s.id WHERE s.id < 10"), vec![format!("{}", 170 - 0)]);
    // self join with aliases, three-way join
    assert_eq!(q(&mut c, "SELECT COUNT(*) FROM small a JOIN small b ON a.id = b.id JOIN small c ON c.id = a.id"), vec!["50"]);
    assert!(err(&mut c, "SELECT id FROM small a JOIN big b ON a.id = b.sid").contains("ambiguous"));
    assert!(err(&mut c, "SELECT * FROM small JOIN small ON 1").contains("ambiguous"));
    cleanup(&path);
}

#[test]
fn aggregates_and_errors() {
    let (_db, mut c, path) = open("p4_agg");
    exec(&mut c, "CREATE TABLE t (g INTEGER, v INTEGER, r REAL, s TEXT)");
    exec(&mut c, "INSERT INTO t VALUES (1, 10, 1.5, 'a'), (1, 20, NULL, 'b'), (2, NULL, 2.5, 'c'), (2, NULL, 3.5, NULL), (3, 5, 0.5, 'a')");
    assert_eq!(q(&mut c, "SELECT COUNT(*), COUNT(v), SUM(v), AVG(v), MIN(v), MAX(v) FROM t"), vec!["5|3|35|11.6666666666667|5|20"]);
    assert_eq!(q(&mut c, "SELECT g, SUM(v), COUNT(*) FROM t GROUP BY g ORDER BY g"), vec!["1|30|2", "2|NULL|2", "3|5|1"]);
    assert_eq!(q(&mut c, "SELECT g FROM t GROUP BY g HAVING SUM(v) > 6 ORDER BY g"), vec!["1"]);
    assert_eq!(q(&mut c, "SELECT SUM(r), MIN(s), MAX(s), COUNT(DISTINCT s), COUNT(DISTINCT g) FROM t"), vec!["8.0|a|c|3|3"]);
    assert_eq!(q(&mut c, "SELECT COUNT(*), SUM(v), AVG(v), MAX(v) FROM t WHERE g = 99"), vec!["0|NULL|NULL|NULL"]);
    assert_eq!(q(&mut c, "SELECT g, COUNT(*) FROM t WHERE g = 99 GROUP BY g"), Vec::<String>::new());
    assert_eq!(q(&mut c, "SELECT g + 1, COUNT(*) * 10 FROM t GROUP BY g ORDER BY g + 1 DESC"), vec!["4|10", "3|20", "2|20"]);
    assert_eq!(q(&mut c, "SELECT s, COUNT(*) AS n FROM t GROUP BY s ORDER BY n DESC, s"), vec!["a|2", "NULL|1", "b|1", "c|1"]);
    assert_eq!(q(&mut c, "SELECT g, SUM(v) FROM t GROUP BY 1 ORDER BY 1"), vec!["1|30", "2|NULL", "3|5"]);
    assert!(err(&mut c, "SELECT g, v FROM t GROUP BY g").contains("GROUP BY"));
    assert!(err(&mut c, "SELECT * FROM t GROUP BY g").contains("not supported"));
    assert!(err(&mut c, "SELECT SUM(SUM(v)) FROM t").contains("nested"));
    assert!(err(&mut c, "SELECT g FROM t WHERE COUNT(*) > 1").contains("WHERE"));
    assert!(err(&mut c, "SELECT g, COUNT(*) FROM t GROUP BY COUNT(*)").contains("GROUP BY"));
    cleanup(&path);
}
