//! Differential corpus: run every statement through the engine and compare with SQLite's recorded answer.
//! (Expected files are produced by tests/corpus/make_corpus.py from real SQLite.)

mod common;
use common::*;
use rdb::db::Database;
use std::path::Path;

struct Case {
    sql: String,
    rows: Vec<String>,
    err: bool,
    affected: u64,
}

fn parse_expected(path: &Path) -> Vec<Case> {
    let text = std::fs::read_to_string(path).unwrap();
    let mut cases = Vec::new();
    let mut cur: Option<Case> = None;
    for line in text.lines() {
        if let Some(sql) = line.strip_prefix("Q\t") {
            cur = Some(Case { sql: sql.to_string(), rows: vec![], err: false, affected: 0 });
        } else if let Some(r) = line.strip_prefix("R\t") {
            cur.as_mut().unwrap().rows.push(r.to_string());
        } else if let Some(n) = line.strip_prefix("OK\t") {
            cur.as_mut().unwrap().affected = n.parse().unwrap();
        } else if line == "ERR" {
            cur.as_mut().unwrap().err = true;
        } else if line == "END" {
            cases.push(cur.take().unwrap());
        }
    }
    cases
}

fn same_value(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0),
        _ => false,
    }
}

fn same_row(a: &str, b: &str) -> bool {
    let (x, y): (Vec<&str>, Vec<&str>) = (a.split('|').collect(), b.split('|').collect());
    x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| same_value(p, q))
}

fn run_file(name: &str, plan_hint: Option<&str>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("corpus");
    let cases = parse_expected(&dir.join(format!("{name}.expected")));
    assert!(!cases.is_empty(), "no cases in {name}");
    let path = tmp(&format!("corpus_{name}"));
    let db = Database::open(&path).unwrap();
    let mut c = db.connect();
    let mut failures = Vec::new();
    for (n, case) in cases.iter().enumerate() {
        let res = c.execute(&case.sql);
        match (res, case.err) {
            (Err(_), true) => {}
            (Err(e), false) => failures.push(format!("#{n} {}\n   engine error: {e}", case.sql)),
            (Ok(_), true) => failures.push(format!("#{n} {}\n   expected an error (SQLite rejected it)", case.sql)),
            (Ok(r), false) => {
                let up = case.sql.trim_start().to_ascii_uppercase();
                let is_select = up.starts_with("SELECT") || up.starts_with("WITH");
                if is_select {
                    let mut got = r.render_rows();
                    let mut want = case.rows.clone();
                    if !case.sql.to_ascii_uppercase().contains("ORDER BY") {
                        got.sort();
                        want.sort();
                    }
                    let ok = got.len() == want.len() && got.iter().zip(want.iter()).all(|(a, b)| same_row(a, b));
                    if !ok {
                        let show = |v: &Vec<String>| v.iter().take(6).cloned().collect::<Vec<_>>().join(" ; ");
                        failures.push(format!("#{n} {}\n   engine ({} rows): {}\n   sqlite ({} rows): {}", case.sql, got.len(), show(&got), want.len(), show(&want)));
                    }
                } else if !["CREATE", "DROP", "ANALYZE", "VACUUM"].iter().any(|k| case.sql.trim_start().to_ascii_uppercase().starts_with(k)) && r.affected != case.affected {
                    failures.push(format!("#{n} {}\n   affected: engine {} vs sqlite {}", case.sql, r.affected, case.affected));
                }
            }
        }
    }
    let _ = plan_hint;
    if !failures.is_empty() {
        let shown: Vec<_> = failures.iter().take(12).cloned().collect();
        panic!("{} of {} corpus statements differ from SQLite:\n{}", failures.len(), cases.len(), shown.join("\n"));
    }
    let problems = db.shared.pager.lock().unwrap().integrity_check().unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    cleanup(&path);
}

#[test]
fn corpus_p3_core() {
    run_file("p3_core", None);
}

#[test]
fn corpus_p4_joins_aggs_indexes() {
    run_file("p4_joins_aggs_indexes", None);
}

#[test]
fn corpus_p5_subqueries_sets() {
    run_file("p5_subqueries_sets", None);
}

#[test]
fn corpus_p6_advanced() {
    run_file("p6_advanced", None);
}

#[test]
fn corpus_p7_more() {
    run_file("p7_more", None);
}
