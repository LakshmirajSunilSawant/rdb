//! Differential fuzzer: random SQL against rdb and SQLite, results must match exactly.
//!
//! usage: fuzz [--queries N] [--seed S] [--max-mismatches M]
//!
//! Queries are generated to stay inside the semantics both engines share (typed columns, no bare
//! columns in aggregate queries, comparable operand types). Every SELECT is fully ordered, so
//! results are compared row by row; floats compare with a relative tolerance of 1e-9.

use rdb::db::Database;
use rdb::rng::Rng;
use rdb::value::Value;
use rusqlite::types::ValueRef;
use rusqlite::Connection as Lite;

struct Gen {
    r: Rng,
}

const WORDS: [&str; 10] = ["alpha", "beta", "gamma", "delta", "eps", "Alpha", "BETA", "o'k", "x y", ""];

impl Gen {
    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.r.below(v.len() as u64) as usize]
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.r.below(100) < pct
    }
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.r.below((hi - lo + 1) as u64) as i64
    }
    fn text_lit(&mut self) -> String {
        format!("'{}'", self.pick(&WORDS).replace('\'', "''"))
    }

    // ---- expressions over a set of typed columns: (qualified name, kind)  kind: i, r, t
    fn num_expr(&mut self, cols: &[(String, char)], depth: u32) -> String {
        let nums: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 'i' || c.1 == 'r').collect();
        if depth == 0 || self.chance(35) {
            return match self.r.below(3) {
                0 if !nums.is_empty() => nums[self.r.below(nums.len() as u64) as usize].0.clone(),
                1 => self.int(-9, 25).to_string(),
                _ if !nums.is_empty() => nums[self.r.below(nums.len() as u64) as usize].0.clone(),
                _ => self.int(0, 9).to_string(),
            };
        }
        match self.r.below(11) {
            8 => {
                let t: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 't').collect();
                if t.is_empty() {
                    self.num_expr(cols, depth - 1)
                } else {
                    format!("CAST({} AS INTEGER)", t[self.r.below(t.len() as u64) as usize].0)
                }
            }
            9 => {
                let t: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 't').collect();
                if t.is_empty() {
                    self.num_expr(cols, depth - 1)
                } else {
                    format!("instr({}, '{}')", t[self.r.below(t.len() as u64) as usize].0, self.pick(&["a", "e", "ta", "x", ""]))
                }
            }
            10 => format!("CAST({} AS INTEGER)", self.num_expr(cols, depth - 1)),
            0..=3 => {
                let op = self.pick(&["+", "-", "*", "/", "%"]);
                format!("({} {} {})", self.num_expr(cols, depth - 1), op, self.num_expr(cols, depth - 1))
            }
            4 => format!("abs({})", self.num_expr(cols, depth - 1)),
            5 => format!("coalesce({}, {})", self.num_expr(cols, depth - 1), self.int(-3, 3)),
            6 => {
                let t: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 't').collect();
                if t.is_empty() {
                    self.num_expr(cols, depth - 1)
                } else {
                    format!("length({})", t[self.r.below(t.len() as u64) as usize].0)
                }
            }
            _ => format!("(CASE WHEN {} THEN {} ELSE {} END)", self.pred(cols, depth - 1), self.num_expr(cols, depth - 1), self.int(0, 9)),
        }
    }

    fn text_expr(&mut self, cols: &[(String, char)], depth: u32) -> String {
        let ts: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 't').collect();
        if ts.is_empty() || depth == 0 || self.chance(40) {
            return if !ts.is_empty() && self.chance(80) { ts[self.r.below(ts.len() as u64) as usize].0.clone() } else { self.text_lit() };
        }
        match self.r.below(9) {
            6 => format!("replace({}, '{}', '{}')", self.text_expr(cols, depth - 1), self.pick(&["a", "e", "ta", "l"]), self.pick(&["_", "", "XY"])),
            7 => format!("{}({})", self.pick(&["trim", "ltrim", "rtrim"]), self.text_expr(cols, depth - 1)),
            8 => {
                let ints: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 'i').collect();
                if ints.is_empty() {
                    self.text_lit()
                } else {
                    format!("CAST({} AS TEXT)", ints[self.r.below(ints.len() as u64) as usize].0)
                }
            }
            0 => format!("upper({})", self.text_expr(cols, depth - 1)),
            1 => format!("lower({})", self.text_expr(cols, depth - 1)),
            2 => format!("substr({}, {}, {})", self.text_expr(cols, depth - 1), self.int(-3, 4), self.int(0, 4)),
            3 => format!("({} || {})", self.text_expr(cols, depth - 1), self.text_expr(cols, depth - 1)),
            4 => format!("coalesce({}, 'none')", self.text_expr(cols, depth - 1)),
            _ => format!("ifnull({}, '?')", self.text_expr(cols, depth - 1)),
        }
    }

    fn atom(&mut self, cols: &[(String, char)], depth: u32) -> String {
        let cmp = self.pick(&["=", "<>", "<", "<=", ">", ">="]);
        match self.r.below(10) {
            0..=2 => format!("{} {} {}", self.num_expr(cols, depth), cmp, self.num_expr(cols, depth)),
            3 => {
                let t: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 't').collect();
                if t.is_empty() {
                    return format!("{} {} {}", self.num_expr(cols, depth), cmp, self.int(0, 20));
                }
                format!("{} {} {}", self.text_expr(cols, depth), self.pick(&["=", "<>", "<", ">"]), self.text_lit())
            }
            4 => {
                let c = &cols[self.r.below(cols.len() as u64) as usize].0.clone();
                format!("{} IS {}NULL", c, self.pick(&["", "NOT "]))
            }
            5 => {
                let list: Vec<String> = (0..self.int(1, 4)).map(|_| self.int(-3, 20).to_string()).collect();
                let with_null = if self.chance(15) { ", NULL" } else { "" };
                format!("{} {}IN ({}{})", self.num_expr(cols, depth), self.pick(&["", "NOT "]), list.join(", "), with_null)
            }
            6 => {
                let (lo, hi) = (self.int(-5, 10), self.int(5, 30));
                format!("{} {}BETWEEN {} AND {}", self.num_expr(cols, depth), self.pick(&["", "NOT "]), lo, hi)
            }
            7 => {
                let t: Vec<&(String, char)> = cols.iter().filter(|c| c.1 == 't').collect();
                if t.is_empty() {
                    return format!("{} > {}", self.num_expr(cols, depth), self.int(0, 9));
                }
                let pat = self.pick(&["a%", "%a", "%e%", "_eta", "%", "", "b%a", "%x%"]);
                format!("{} {}LIKE '{}'", t[self.r.below(t.len() as u64) as usize].0, self.pick(&["", "NOT "]), pat)
            }
            _ => format!("{} {} {}", self.num_expr(cols, depth), cmp, self.int(-5, 30)),
        }
    }

    fn pred(&mut self, cols: &[(String, char)], depth: u32) -> String {
        if depth == 0 || self.chance(45) {
            return self.atom(cols, depth.min(1));
        }
        let e = format!("({} {} {})", self.pred(cols, depth - 1), self.pick(&["AND", "OR"]), self.pred(cols, depth - 1));
        if self.chance(15) {
            format!("NOT {e}")
        } else {
            e
        }
    }

    fn order_by(&self, n: usize) -> String {
        (1..=n).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
    }

    fn limit(&mut self) -> String {
        if self.chance(30) {
            let mut s = format!(" LIMIT {}", self.int(0, 40));
            if self.chance(40) {
                s += &format!(" OFFSET {}", self.int(0, 30));
            }
            s
        } else {
            String::new()
        }
    }

    // ---- statements
    fn select_single(&mut self) -> String {
        let (t, cols): (&str, Vec<(String, char)>) = match self.r.below(3) {
            0 => ("t1", vec![("id".into(), 'i'), ("a".into(), 'i'), ("b".into(), 'r'), ("c".into(), 't'), ("d".into(), 'i')]),
            1 => ("t2", vec![("id".into(), 'i'), ("fk".into(), 'i'), ("x".into(), 'i'), ("s".into(), 't')]),
            _ => ("t3", vec![("k".into(), 'i'), ("v".into(), 'i'), ("w".into(), 't'), ("rowid".into(), 'i')]),
        };
        let n = self.int(1, 4) as usize;
        let mut items = Vec::new();
        for _ in 0..n {
            items.push(match self.r.below(5) {
                0 => cols[self.r.below(cols.len() as u64) as usize].0.clone(),
                1 => self.text_expr(&cols, 2),
                _ => self.num_expr(&cols, 2),
            });
        }
        let distinct = if self.chance(15) { "DISTINCT " } else { "" };
        let wh = if self.chance(85) { format!(" WHERE {}", self.pred(&cols, 3)) } else { String::new() };
        format!("SELECT {distinct}{} FROM {t}{wh} ORDER BY {}{}", items.join(", "), self.order_by(n), self.limit())
    }

    fn select_join(&mut self) -> String {
        let c1: Vec<(String, char)> = vec![("t1.id".into(), 'i'), ("t1.a".into(), 'i'), ("t1.b".into(), 'r'), ("t1.c".into(), 't')];
        let c2: Vec<(String, char)> = vec![("t2.id".into(), 'i'), ("t2.fk".into(), 'i'), ("t2.x".into(), 'i'), ("t2.s".into(), 't')];
        let c3: Vec<(String, char)> = vec![("t3.k".into(), 'i'), ("t3.v".into(), 'i'), ("t3.w".into(), 't')];
        let three = self.chance(30);
        let kind = self.pick(&["JOIN", "INNER JOIN", "LEFT JOIN"]);
        let mut cols = c1.clone();
        cols.extend(c2.clone());
        let mut from = format!("t1 {kind} t2 ON t2.fk = t1.id");
        match self.r.below(4) {
            0 => from += &format!(" AND t2.x > {}", self.int(0, 20)),
            1 => from += &format!(" AND t1.a < {}", self.int(5, 30)),
            _ => {}
        }
        if three {
            cols.extend(c3);
            let k2 = self.pick(&["JOIN", "LEFT JOIN"]);
            from += &format!(" {k2} t3 ON t3.k = t2.x");
        }
        let n = self.int(1, 5) as usize;
        let mut items = Vec::new();
        for _ in 0..n {
            items.push(if self.chance(60) { cols[self.r.below(cols.len() as u64) as usize].0.clone() } else { self.num_expr(&cols, 1) });
        }
        let wh = if self.chance(60) { format!(" WHERE {}", self.pred(&cols, 2)) } else { String::new() };
        format!("SELECT {} FROM {from}{wh} ORDER BY {}{}", items.join(", "), self.order_by(n), self.limit())
    }

    fn select_agg(&mut self) -> String {
        let (t, cols, groups): (&str, Vec<(String, char)>, Vec<&str>) = match self.r.below(3) {
            0 => ("t1", vec![("a".into(), 'i'), ("b".into(), 'r'), ("c".into(), 't'), ("d".into(), 'i')], vec!["a", "c", "d"]),
            1 => ("t2", vec![("fk".into(), 'i'), ("x".into(), 'i'), ("s".into(), 't')], vec!["fk", "x"]),
            _ => ("t3", vec![("k".into(), 'i'), ("v".into(), 'i'), ("w".into(), 't')], vec!["k", "v", "w"]),
        };
        let mut gcols: Vec<&str> = Vec::new();
        let ng = if self.chance(25) { 0 } else { self.int(1, 2) as usize };
        for _ in 0..ng {
            let g = self.pick(&groups);
            if !gcols.contains(&g) {
                gcols.push(g);
            }
        }
        let numeric: Vec<&(String, char)> = cols.iter().filter(|c| c.1 != 't').collect();
        let mut items: Vec<String> = gcols.iter().map(|g| g.to_string()).collect();
        let nagg = self.int(1, 3);
        let mut aggs = Vec::new();
        for _ in 0..nagg {
            let n = numeric[self.r.below(numeric.len() as u64) as usize].0.clone();
            let a = match self.r.below(9) {
                0 => "COUNT(*)".to_string(),
                1 => format!("COUNT({n})"),
                2 => format!("COUNT(DISTINCT {n})"),
                3 => format!("SUM({n})"),
                4 => format!("AVG({n})"),
                5 => format!("MIN({n})"),
                6 => format!("MAX({n})"),
                7 => format!("SUM({n}) + COUNT(*)"),
                _ => format!("MAX({n}) - MIN({n})"),
            };
            aggs.push(a.clone());
            items.push(a);
        }
        let wh = if self.chance(60) { format!(" WHERE {}", self.pred(&cols, 2)) } else { String::new() };
        let grp = if gcols.is_empty() { String::new() } else { format!(" GROUP BY {}", gcols.join(", ")) };
        let having = if !gcols.is_empty() && self.chance(30) { format!(" HAVING {} {} {}", self.pick(&["COUNT(*)", "SUM(1)"]), self.pick(&[">", ">=", "<", "="]), self.int(0, 12)) } else { String::new() };
        let n = items.len();
        format!("SELECT {} FROM {t}{wh}{grp}{having} ORDER BY {}{}", items.join(", "), self.order_by(n), self.limit())
    }

    fn cols_of(t: &str) -> Vec<(String, char)> {
        match t {
            "t1" => vec![("id".into(), 'i'), ("a".into(), 'i'), ("b".into(), 'r'), ("c".into(), 't'), ("d".into(), 'i')],
            "t2" => vec![("id".into(), 'i'), ("fk".into(), 'i'), ("x".into(), 'i'), ("s".into(), 't')],
            _ => vec![("k".into(), 'i'), ("v".into(), 'i'), ("w".into(), 't')],
        }
    }

    fn int_col(&mut self, t: &str) -> String {
        let c = Self::cols_of(t);
        let ints: Vec<&(String, char)> = c.iter().filter(|x| x.1 == 'i').collect();
        ints[self.r.below(ints.len() as u64) as usize].0.clone()
    }

    /// `SELECT col FROM t WHERE ..  UNION|INTERSECT|EXCEPT  SELECT col FROM t2 WHERE ..`
    fn select_compound(&mut self) -> String {
        let mut parts = Vec::new();
        let n = self.int(2, 3);
        for _ in 0..n {
            let t = self.pick(&["t1", "t2", "t3"]);
            let col = self.int_col(t);
            let cols = Self::cols_of(t);
            let wh = if self.chance(70) { format!(" WHERE {}", self.pred(&cols, 2)) } else { String::new() };
            parts.push(format!("SELECT {col} FROM {t}{wh}"));
        }
        let mut sql = parts[0].clone();
        for p in &parts[1..] {
            sql += &format!(" {} {p}", self.pick(&["UNION", "UNION ALL", "INTERSECT", "EXCEPT"]));
        }
        format!("{sql} ORDER BY 1{}{}", self.pick(&["", " DESC"]), self.limit())
    }

    /// uncorrelated IN / scalar / EXISTS subqueries
    fn select_sub(&mut self) -> String {
        let c1 = Self::cols_of("t1");
        let (t2, t2cols) = {
            let t = self.pick(&["t2", "t3"]);
            (t, Self::cols_of(t))
        };
        let inner_col = self.int_col(t2);
        let inner_where = if self.chance(70) { format!(" WHERE {}", self.pred(&t2cols, 2)) } else { String::new() };
        let cond = match self.r.below(5) {
            0 | 1 => format!("a {}IN (SELECT {inner_col} FROM {t2}{inner_where})", self.pick(&["", "NOT "])),
            2 => format!("a {} (SELECT {}({inner_col}) FROM {t2}{inner_where})", self.pick(&["=", "<", ">", "<=", ">="]), self.pick(&["MAX", "MIN", "AVG", "COUNT", "SUM"])),
            3 => format!("{}EXISTS (SELECT 1 FROM {t2}{inner_where})", self.pick(&["", "NOT "])),
            _ => format!("id IN (SELECT {inner_col} FROM {t2}{inner_where}) OR a > (SELECT MIN({inner_col}) FROM {t2})"),
        };
        let extra = if self.chance(40) { format!(" AND {}", self.pred(&c1, 1)) } else { String::new() };
        format!("SELECT id, a FROM t1 WHERE {cond}{extra} ORDER BY 1, 2{}", self.limit())
    }

    fn dml(&mut self, next_id: &mut i64) -> String {
        match self.r.below(10) {
            8 => {
                let c2 = Self::cols_of("t2");
                format!("UPDATE t1 SET a = (SELECT {}({}) FROM t2 WHERE {}) WHERE id < {}", self.pick(&["MAX", "MIN", "COUNT"]), self.int_col("t2"), self.pred(&c2, 1), self.int(1, 60))
            }
            9 => {
                let c2 = Self::cols_of("t2");
                format!("DELETE FROM t3 WHERE k IN (SELECT x FROM t2 WHERE {})", self.pred(&c2, 1))
            }
            0 | 1 => {
                *next_id += 1;
                let id = if self.chance(8) { self.int(1, 300) } else { *next_id };
                let a = if self.chance(15) { "NULL".to_string() } else { self.int(-5, 30).to_string() };
                let b = if self.chance(15) { "NULL".to_string() } else { format!("{}.5", self.int(-20, 20)) };
                let c = if self.chance(15) { "NULL".to_string() } else { self.text_lit() };
                format!("INSERT INTO t1 VALUES ({id}, {a}, {b}, {c}, {})", self.int(0, 1))
            }
            2 => {
                *next_id += 1;
                let s = if self.chance(20) { "NULL".to_string() } else { format!("'u{}'", *next_id) };
                format!("INSERT INTO t2 VALUES ({}, {}, {}, {s})", *next_id + 1000, self.int(1, 330), self.int(0, 25))
            }
            3 => format!("INSERT INTO t3 VALUES ({}, {}, {})", self.int(0, 25), self.int(0, 9), self.text_lit()),
            4 => {
                let cols = vec![("a".to_string(), 'i'), ("id".into(), 'i'), ("c".into(), 't'), ("b".into(), 'r')];
                format!("UPDATE t1 SET a = {}, c = {} WHERE {}", self.num_expr(&cols[..2].to_vec(), 1), self.text_expr(&cols, 1), self.pred(&cols, 2))
            }
            5 => {
                let cols = vec![("fk".to_string(), 'i'), ("x".into(), 'i'), ("id".into(), 'i')];
                format!("UPDATE t2 SET x = {}, fk = {} WHERE {}", self.num_expr(&cols, 1), self.int(1, 330), self.pred(&cols, 2))
            }
            6 => {
                let cols = vec![("a".to_string(), 'i'), ("id".into(), 'i'), ("c".into(), 't')];
                format!("DELETE FROM t1 WHERE id > {} AND {}", self.int(200, 900), self.pred(&cols, 1))
            }
            _ => {
                let cols = vec![("k".to_string(), 'i'), ("v".into(), 'i')];
                format!("DELETE FROM t3 WHERE {}", self.pred(&cols, 2))
            }
        }
    }
}

fn render_lite(v: ValueRef) -> String {
    match v {
        ValueRef::Null => "NULL".into(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(r) => rdb::value::fmt_real(r),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => Value::Blob(b.to_vec()).render(),
    }
}

fn same(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0),
        _ => false,
    }
}

fn run_lite(c: &Lite, sql: &str) -> Result<(Vec<Vec<String>>, usize), String> {
    let head = sql.trim_start().to_ascii_uppercase();
    if head.starts_with("SELECT") {
        let mut st = c.prepare(sql).map_err(|e| e.to_string())?;
        let n = st.column_count();
        let mut rows = st.query([]).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            out.push((0..n).map(|i| render_lite(r.get_ref(i).unwrap())).collect());
        }
        Ok((out, 0))
    } else {
        c.execute_batch("").ok();
        let n = c.execute(sql, []).map_err(|e| e.to_string())?;
        Ok((vec![], n))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut queries = 100_000u64;
    let mut seed = 1u64;
    let mut max_mismatch = 10usize;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--queries" => queries = args[i + 1].parse().unwrap(),
            "--seed" => seed = args[i + 1].parse().unwrap(),
            "--max-mismatches" => max_mismatch = args[i + 1].parse().unwrap(),
            o => panic!("unknown argument {o}"),
        }
        i += 2;
    }
    let dir = std::env::temp_dir().join("rdb_fuzz");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("fuzz{seed}.db"));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}.wal", path.display()));
    let db = Database::open(&path).unwrap();
    let mut ours = db.connect();
    let lite = Lite::open_in_memory().unwrap();

    let mut g = Gen { r: Rng::new(seed) };
    let setup = [
        "CREATE TABLE t1 (id INTEGER PRIMARY KEY, a INTEGER, b REAL, c TEXT, d BOOLEAN)",
        "CREATE TABLE t2 (id INTEGER PRIMARY KEY, fk INTEGER, x INTEGER, s TEXT UNIQUE)",
        "CREATE TABLE t3 (k INTEGER, v INTEGER, w TEXT)",
        "CREATE INDEX i1a ON t1 (a)",
        "CREATE INDEX i1c ON t1 (c)",
        "CREATE INDEX i1ab ON t1 (a, b)",
        "CREATE INDEX i2fk ON t2 (fk)",
        "CREATE INDEX i2x ON t2 (x)",
        "CREATE INDEX i3k ON t3 (k)",
    ];
    for s in setup {
        ours.execute(s).unwrap();
        lite.execute(s, []).unwrap();
    }
    let mut next_id = 400i64;
    // initial data (same statements to both engines)
    let mut load: Vec<String> = Vec::new();
    for id in 1..=300 {
        let a = if g.chance(10) { "NULL".to_string() } else { g.int(-5, 30).to_string() };
        let b = if g.chance(10) { "NULL".to_string() } else { format!("{}.25", g.int(-20, 20)) };
        let c = if g.chance(10) { "NULL".to_string() } else { g.text_lit() };
        load.push(format!("INSERT INTO t1 VALUES ({id}, {a}, {b}, {c}, {})", g.int(0, 1)));
    }
    for id in 1..=600 {
        let fk = if g.chance(8) { "NULL".to_string() } else { g.int(1, 330).to_string() };
        let s = if g.chance(15) { "NULL".to_string() } else { format!("'s{id}'") };
        load.push(format!("INSERT INTO t2 VALUES ({id}, {fk}, {}, {s})", g.int(0, 25)));
    }
    for _ in 0..250 {
        let k = if g.chance(10) { "NULL".to_string() } else { g.int(0, 25).to_string() };
        load.push(format!("INSERT INTO t3 VALUES ({k}, {}, {})", g.int(0, 9), g.text_lit()));
    }
    ours.execute("BEGIN").unwrap();
    for s in &load {
        ours.execute(s).unwrap();
        lite.execute(s, []).unwrap();
    }
    ours.execute("COMMIT").unwrap();

    let mut mismatches = 0usize;
    let mut done = 0u64;
    let mut dml_count = 0u64;
    let mut dml_errors = 0u64;
    let mut in_txn = false;
    let mut txn_len = 0;
    let t0 = std::time::Instant::now();
    let mut selects = 0u64;
    let mut nonempty = 0u64;
    while done < queries {
        // transaction boundaries on both engines
        if !in_txn && g.chance(40) {
            ours.execute("BEGIN").unwrap();
            lite.execute_batch("BEGIN").unwrap();
            in_txn = true;
            txn_len = 0;
        }
        let sql = match g.r.below(100) {
            0..=11 => g.dml(&mut next_id),
            12..=46 => g.select_single(),
            47..=66 => g.select_join(),
            67..=84 => g.select_agg(),
            85..=92 => g.select_compound(),
            _ => g.select_sub(),
        };
        let is_select = sql.starts_with("SELECT");
        let mine = ours.execute(&sql);
        let theirs = run_lite(&lite, &sql);
        if is_select {
            selects += 1;
        }
        match (mine, theirs) {
            (Ok(r), Ok((rows, affected))) => {
                if is_select {
                    let got = r.render_rows();
                    let want: Vec<String> = rows.iter().map(|x| x.join("|")).collect();
                    if !want.is_empty() {
                        nonempty += 1;
                    }
                    let ok = got.len() == want.len() && got.iter().zip(want.iter()).all(|(a, b)| a.split('|').count() == b.split('|').count() && a.split('|').zip(b.split('|')).all(|(x, y)| same(x, y)));
                    if !ok {
                        mismatches += 1;
                        println!("MISMATCH #{mismatches}: {sql}\n  rdb    ({} rows): {}\n  sqlite ({} rows): {}", got.len(), got.iter().take(5).cloned().collect::<Vec<_>>().join(" ; "), want.len(), want.iter().take(5).cloned().collect::<Vec<_>>().join(" ; "));
                    }
                } else {
                    dml_count += 1;
                    if r.affected as usize != affected {
                        mismatches += 1;
                        println!("MISMATCH #{mismatches}: {sql}\n  rows affected: rdb {} vs sqlite {affected}", r.affected);
                    }
                }
            }
            (Err(_), Err(_)) => {
                if !is_select {
                    dml_errors += 1;
                    // a failed statement aborts a conflicting-writer transaction only; both continue
                }
            }
            (Ok(_), Err(e)) => {
                mismatches += 1;
                println!("MISMATCH #{mismatches}: {sql}\n  rdb succeeded, sqlite failed: {e}");
            }
            (Err(e), Ok(_)) => {
                mismatches += 1;
                println!("MISMATCH #{mismatches}: {sql}\n  sqlite succeeded, rdb failed: {e}");
            }
        }
        if mismatches >= max_mismatch {
            println!("stopping after {mismatches} mismatches");
            break;
        }
        done += 1;
        if in_txn {
            txn_len += 1;
            if txn_len > 400 || g.chance(1) {
                let rollback = g.chance(20);
                let (a, b) = if rollback { ("ROLLBACK", "ROLLBACK") } else { ("COMMIT", "COMMIT") };
                ours.execute(a).unwrap();
                lite.execute_batch(b).unwrap();
                in_txn = false;
            }
        }
        if done % 50_000 == 0 {
            if in_txn {
                ours.execute("COMMIT").unwrap();
                lite.execute_batch("COMMIT").unwrap();
                in_txn = false;
            }
            let problems = db.verify().unwrap();
            if !problems.is_empty() {
                mismatches += 1;
                println!("INTEGRITY PROBLEMS after {done} statements: {problems:?}");
            }
            println!("... {done} statements ({selects} SELECTs, {nonempty} non-empty), {mismatches} mismatches, {:.0}s", t0.elapsed().as_secs_f64());
        }
    }
    if in_txn {
        ours.execute("COMMIT").unwrap();
        lite.execute_batch("COMMIT").unwrap();
    }
    let problems = db.verify().unwrap();
    println!(
        "\nfuzz seed {seed}: {done} statements ({selects} SELECTs of which {nonempty} returned rows; {dml_count} DML statements agreed, {dml_errors} failed identically on both), {mismatches} mismatches, integrity problems: {}, {:.0}s",
        problems.len(),
        t0.elapsed().as_secs_f64()
    );
    drop(ours);
    drop(db);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}.wal", path.display()));
    if mismatches > 0 || !problems.is_empty() {
        std::process::exit(1);
    }
}
