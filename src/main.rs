//! `rdb` command-line shell.
//!
//!   rdb <database>                 interactive shell (or reads statements from stdin)
//!   rdb <database> -c "<sql>"      run SQL and exit
//!   rdb <database> --batch         machine protocol: one statement per stdin line; the reply is
//!                                  R<TAB>row lines, then "OK<TAB>n" or "ERR<TAB>message", then END
//!
//! Dot-commands: .help .tables .views .schema .indexes .check .checkpoint .stats .pages .page .tree .wal
//! .timer .headers .read .quit

use rdb::db::{Connection, Database, QueryResult};
use rdb::debug;
use rdb::value::Value;
use std::io::{BufRead, IsTerminal, Write};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Table,
    List,
    Csv,
}

fn csv_field(v: &str) -> String {
    if v.contains([',', '"', '\n']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

fn print_result(r: &QueryResult, headers: bool, mode: Mode) {
    if mode != Mode::Table && !r.columns.is_empty() {
        if headers {
            let h: Vec<String> = r.columns.iter().map(|c| if mode == Mode::Csv { csv_field(c) } else { c.clone() }).collect();
            println!("{}", h.join(if mode == Mode::Csv { "," } else { "|" }));
        }
        for row in &r.rows {
            let cells: Vec<String> = row.iter().map(|v| if mode == Mode::Csv { csv_field(&display(v)) } else { display(v) }).collect();
            println!("{}", cells.join(if mode == Mode::Csv { "," } else { "|" }));
        }
        return;
    }
    if r.columns.is_empty() {
        if r.affected > 0 {
            println!("({} row{} affected)", r.affected, if r.affected == 1 { "" } else { "s" });
        }
        return;
    }
    let text: Vec<Vec<String>> = r.rows.iter().map(|row| row.iter().map(display).collect()).collect();
    let mut widths: Vec<usize> = r.columns.iter().map(|c| c.chars().count()).collect();
    for row in &text {
        for (i, v) in row.iter().enumerate() {
            widths[i] = widths[i].max(v.chars().count());
        }
    }
    if headers {
        let h: Vec<String> = r.columns.iter().enumerate().map(|(i, c)| format!("{:<w$}", c, w = widths[i])).collect();
        println!("{}", h.join(" | "));
        println!("{}", widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("-+-"));
    }
    for row in &text {
        let cells: Vec<String> = row.iter().enumerate().map(|(i, v)| format!("{:<w$}", v, w = widths[i])).collect();
        println!("{}", cells.join(" | ").trim_end());
    }
    println!("({} row{})", text.len(), if text.len() == 1 { "" } else { "s" });
}

fn display(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        other => other.render(),
    }
}

struct Shell {
    db: Database,
    conn: Connection,
    timer: bool,
    headers: bool,
    mode: Mode,
}

impl Shell {
    fn run_sql(&mut self, sql: &str) {
        let t = Instant::now();
        match self.conn.execute_all(sql) {
            Ok(results) => {
                for r in &results {
                    print_result(r, self.headers, self.mode);
                }
            }
            Err(e) => println!("{e}"),
        }
        if self.timer {
            println!("time: {:.3} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    /// Returns false to quit.
    fn dot(&mut self, line: &str) -> bool {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let cmd = parts[0];
        let arg = parts.get(1).copied();
        let cat = self.db.shared.catalog.read().unwrap().clone();
        match cmd {
            ".quit" | ".exit" | ".q" => return false,
            ".help" => println!(
                ".tables               list tables\n.views                list views\n.schema [table]       show table definitions\n.indexes [table]      list indexes\n.check                full integrity check (checksums, trees, indexes, page accounting)\n.checkpoint           flush dirty pages and truncate the WAL\n.stats                cache / WAL statistics\n.pages [from] [n]     page headers (type, LSN, slots, checksum)\n.page <id>            decode one B+ tree page\n.tree <table|index>   shape of a B+ tree\n.wal [n]              show WAL records\n.timer on|off         time statements\n.headers on|off       column headers\n.mode table|list|csv  output format\n.read <file>          run SQL from a file\n.quit"
            ),
            ".tables" => {
                let mut names: Vec<_> = cat.tables.values().map(|t| t.name.clone()).collect();
                names.sort();
                println!("{}", names.join("  "));
            }
            ".views" => {
                let mut v: Vec<_> = cat.views.values().collect();
                v.sort_by(|a, b| a.name.cmp(&b.name));
                for view in v {
                    let cols = if view.cols.is_empty() { String::new() } else { format!(" ({})", view.cols.join(", ")) };
                    println!("CREATE VIEW {}{} AS {};", view.name, cols, view.sql);
                }
            }
            ".schema" => {
                let mut tabs: Vec<_> = cat.tables.values().collect();
                tabs.sort_by(|a, b| a.name.cmp(&b.name));
                for t in tabs.into_iter().filter(|t| arg.map_or(true, |a| t.name.eq_ignore_ascii_case(a))) {
                    let cols: Vec<String> = t
                        .visible_columns()
                        .map(|(i, c)| {
                            let mut s = format!("{} {}", c.name, c.ty.name());
                            if t.pk.len() == 1 && t.pk[0] == i {
                                s += " PRIMARY KEY";
                            }
                            if c.not_null && !(t.pk.len() == 1 && t.pk[0] == i) {
                                s += " NOT NULL";
                            }
                            if let Some(d) = &c.default {
                                s += &format!(" DEFAULT {}", d.render());
                            }
                            s
                        })
                        .collect();
                    let pk = if t.pk.len() > 1 { format!(", PRIMARY KEY ({})", t.pk.iter().map(|&i| t.columns[i].name.clone()).collect::<Vec<_>>().join(", ")) } else { String::new() };
                    println!("CREATE TABLE {} ({}{});", t.name, cols.join(", "), pk);
                }
            }
            ".indexes" => {
                let mut v: Vec<_> = cat.indexes.values().filter(|i| arg.map_or(true, |a| i.table.eq_ignore_ascii_case(a))).collect();
                v.sort_by(|a, b| a.name.cmp(&b.name));
                for i in v {
                    let t = cat.table(&i.table).unwrap();
                    let cols: Vec<String> = i.columns.iter().map(|&c| t.columns[c].name.clone()).collect();
                    println!("CREATE {}INDEX {} ON {} ({});", if i.unique { "UNIQUE " } else { "" }, i.name, i.table, cols.join(", "));
                }
            }
            ".check" => match self.db.verify() {
                Ok(p) if p.is_empty() => println!("ok: all pages, trees and indexes verified"),
                Ok(p) => {
                    for line in p {
                        println!("PROBLEM: {line}");
                    }
                }
                Err(e) => println!("{e}"),
            },
            ".checkpoint" => match self.db.checkpoint() {
                Ok(()) => println!("checkpoint complete; WAL truncated"),
                Err(e) => println!("{e}"),
            },
            ".stats" => {
                let s = self.db.shared.pager.lock().unwrap();
                println!("cache: {} pages cached ({} dirty), {:?}", s.cached_pages(), s.dirty_pages(), s.stats);
                drop(s);
                let w = &self.db.shared.wal;
                println!(
                    "wal: {} bytes, {} records, {} fsyncs, durable lsn {}; last recovery: {:?}",
                    w.size(),
                    w.records.load(std::sync::atomic::Ordering::Relaxed),
                    w.fsyncs.load(std::sync::atomic::Ordering::Relaxed),
                    w.durable_lsn(),
                    self.db.shared.recovery
                );
            }
            ".pages" => {
                let from = arg.and_then(|a| a.parse().ok()).unwrap_or(0);
                let n = parts.get(2).and_then(|a| a.parse().ok()).unwrap_or(40);
                match debug::page_headers(&self.db, from, n) {
                    Ok(v) => v.iter().for_each(|l| println!("{l}")),
                    Err(e) => println!("{e}"),
                }
            }
            ".page" => match arg.and_then(|a| a.parse().ok()) {
                Some(id) => match debug::page_detail(&self.db, id, 40) {
                    Ok(s) => print!("{s}"),
                    Err(e) => println!("{e}"),
                },
                None => println!("usage: .page <id>"),
            },
            ".tree" => match arg {
                Some(n) => match debug::tree_summary(&self.db, n) {
                    Ok(s) => println!("{s}"),
                    Err(e) => println!("{e}"),
                },
                None => println!("usage: .tree <table|index>"),
            },
            ".wal" => {
                let n = arg.and_then(|a| a.parse().ok()).unwrap_or(30);
                match debug::wal_records(&self.db, n) {
                    Ok(v) => v.iter().for_each(|l| println!("{l}")),
                    Err(e) => println!("{e}"),
                }
            }
            ".timer" => self.timer = arg == Some("on"),
            ".headers" => self.headers = arg != Some("off"),
            ".mode" => match arg {
                Some("csv") => self.mode = Mode::Csv,
                Some("list") => self.mode = Mode::List,
                Some("table") => self.mode = Mode::Table,
                _ => println!("usage: .mode table|list|csv"),
            },
            ".read" => match arg.map(std::fs::read_to_string) {
                Some(Ok(sql)) => self.run_sql(&sql),
                Some(Err(e)) => println!("{e}"),
                None => println!("usage: .read <file>"),
            },
            other => println!("unknown command {other}; try .help"),
        }
        true
    }

    fn repl<R: BufRead>(&mut self, input: R, interactive: bool) {
        let mut buf = String::new();
        let prompt = |cont: bool| {
            if interactive {
                print!("{}", if cont { "   ...> " } else { "rdb> " });
                let _ = std::io::stdout().flush();
            }
        };
        prompt(false);
        for line in input.lines() {
            let Ok(line) = line else { break };
            let t = line.trim();
            if buf.is_empty() && t.starts_with('.') {
                if !self.dot(t) {
                    return;
                }
                prompt(false);
                continue;
            }
            if buf.is_empty() && t.is_empty() {
                prompt(false);
                continue;
            }
            buf.push_str(&line);
            buf.push('\n');
            if t.ends_with(';') {
                let sql = std::mem::take(&mut buf);
                self.run_sql(&sql);
                prompt(false);
            } else {
                prompt(true);
            }
        }
        if !buf.trim().is_empty() {
            self.run_sql(&buf);
        }
    }
}

/// Machine protocol used by the differential fuzzer.
fn batch(conn: &mut Connection) {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let Ok(sql) = line else { break };
        if sql.trim().is_empty() {
            continue;
        }
        match conn.execute(&sql) {
            Ok(r) => {
                for row in r.render_rows() {
                    let _ = writeln!(out, "R\t{row}");
                }
                let _ = writeln!(out, "OK\t{}", r.affected);
            }
            Err(e) => {
                let _ = writeln!(out, "ERR\t{}", e.to_string().replace('\n', " "));
            }
        }
        let _ = writeln!(out, "END");
        let _ = out.flush();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        eprintln!("usage: rdb <database-file> [-c \"<sql>\" | --batch]\n       inside the shell: .help");
        std::process::exit(if args.is_empty() { 2 } else { 0 });
    }
    let db = match Database::open(&args[0]) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cannot open {}: {e}", args[0]);
            std::process::exit(1);
        }
    };
    let mut conn = db.connect();
    if args.get(1).map(String::as_str) == Some("--batch") {
        batch(&mut conn);
        return;
    }
    let mut sh = Shell { db: db.clone(), conn, timer: false, headers: true, mode: Mode::Table };
    if args.get(1).map(String::as_str) == Some("-c") {
        match args.get(2) {
            Some(sql) => sh.run_sql(sql),
            None => {
                eprintln!("-c needs an SQL argument");
                std::process::exit(2);
            }
        }
        return;
    }
    let interactive = std::io::stdin().is_terminal();
    if interactive {
        println!("rdb shell - database {}  (.help for commands)", args[0]);
    }
    sh.repl(std::io::stdin().lock(), interactive);
}
