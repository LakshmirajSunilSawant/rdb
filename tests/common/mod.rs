#![allow(dead_code)]
use rdb::db::{Connection, Database, Options};
use rdb::value::Value;
use std::path::PathBuf;
use std::time::Duration;

pub fn tmp(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("rdb_it_{}_{}", std::process::id(), name));
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(format!("{}.wal", p.display()));
    p
}

pub fn open(name: &str) -> (Database, Connection, PathBuf) {
    let path = tmp(name);
    let db = Database::open_with(&path, Options { busy_timeout: Duration::from_millis(0), ..Options::default() }).unwrap();
    let c = db.connect();
    (db, c, path)
}

pub fn cleanup(path: &PathBuf) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}.wal", path.display()));
}

/// Run a statement and return rows rendered as "a|b|c".
pub fn q(c: &mut Connection, sql: &str) -> Vec<String> {
    match c.execute(sql) {
        Ok(r) => r.render_rows(),
        Err(e) => panic!("{sql}\n  -> {e}"),
    }
}

pub fn exec(c: &mut Connection, sql: &str) {
    if let Err(e) = c.execute(sql) {
        panic!("{sql}\n  -> {e}");
    }
}

pub fn err(c: &mut Connection, sql: &str) -> String {
    match c.execute(sql) {
        Ok(_) => panic!("expected error for: {sql}"),
        Err(e) => e.to_string(),
    }
}

pub fn int(v: i64) -> Value {
    Value::Int(v)
}
pub fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}
