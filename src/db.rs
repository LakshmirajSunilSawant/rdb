//! Database, connections, transactions, statement compilation and execution.

use crate::ast::*;
use crate::btree::BTree;
use crate::catalog::*;
use crate::error::{Error, Result};
use crate::exec::{self, Cx};
use crate::expr::*;
use crate::io::{Io, RealFile};
use crate::pager::Pager;
use crate::sync::Mu;
use crate::recovery::{self, RecoveryReport};
use crate::wal::Wal;
use crate::plan::*;
use crate::table::*;
use crate::value::*;
use std::collections::{BTreeMap, HashSet};
use std::ops::Bound;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

const META_LAST_COMMITTED: usize = 0;

#[derive(Clone, Debug)]
pub struct Options {
    pub cache_pages: usize,
    /// how long a second writer waits for the active writer before it is aborted
    pub busy_timeout: Duration,
    /// checkpoint (flush + truncate the log) when the WAL grows beyond this many bytes
    pub wal_checkpoint_bytes: u64,
}

impl Default for Options {
    fn default() -> Self {
        Options { cache_pages: 4096, busy_timeout: Duration::from_millis(5000), wal_checkpoint_bytes: 64 << 20 }
    }
}

pub struct Shared {
    pub pager: Mu<Pager>,
    pub catalog: RwLock<Arc<Catalog>>,
    writer: Mutex<bool>,
    writer_cv: Condvar,
    last_committed: AtomicU64,
    next_txid: AtomicU64,
    snaps: Mu<BTreeMap<u64, usize>>,
    hints: Mutex<(u64, Instant, std::collections::HashMap<String, f64>)>,
    /// row versions made dead (updates + deletes) since the last vacuum
    dead_since_vacuum: AtomicU64,
    pub opts: Options,
    pub wal: Arc<Wal>,
    pub recovery: RecoveryReport,
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Ok(mut p) = self.pager.lock() {
            let _ = p.checkpoint();
        }
    }
}

#[derive(Clone)]
pub struct Database {
    pub shared: Arc<Shared>,
}

/// Holds the single writer slot (used by maintenance operations such as checkpoint).
struct WriterGuard<'a>(&'a Shared);
impl<'a> WriterGuard<'a> {
    fn acquire(sh: &'a Shared) -> Result<WriterGuard<'a>> {
        let mut g = sh.writer.lock().unwrap();
        let deadline = Instant::now() + sh.opts.busy_timeout.max(Duration::from_secs(30));
        while *g {
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::Conflict("writer slot busy".into()));
            }
            g = sh.writer_cv.wait_timeout(g, deadline - now).unwrap().0;
        }
        *g = true;
        Ok(WriterGuard(sh))
    }
}
impl Drop for WriterGuard<'_> {
    fn drop(&mut self) {
        self.0.release_writer();
    }
}

#[derive(Debug, Clone, Default)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub affected: u64,
}

impl QueryResult {
    /// Tab-separated rows, NULL as `NULL` (used by the shell and the differential harness).
    pub fn render_rows(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.iter().map(|v| v.render()).collect::<Vec<_>>().join("|")).collect()
    }
}

impl Database {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Database> {
        Self::open_with(path, Options::default())
    }

    pub fn open_with<P: AsRef<Path>>(path: P, opts: Options) -> Result<Database> {
        let wal_path = format!("{}.wal", path.as_ref().display());
        let data: Box<dyn Io> = Box::new(RealFile::open(path)?);
        let wal: Box<dyn Io> = Box::new(RealFile::open(wal_path)?);
        Self::open_io(data, wal, opts)
    }

    /// Open over arbitrary files (the crash tests use simulated disks). Runs crash recovery first.
    pub fn open_io(mut data: Box<dyn Io>, mut wal_io: Box<dyn Io>, opts: Options) -> Result<Database> {
        let (report, next_lsn) = recovery::recover(data.as_mut(), wal_io.as_mut())?;
        let wal = Arc::new(Wal::create(wal_io, next_lsn)?);
        let mut pager = Pager::open_with(data, opts.cache_pages, Some(wal.clone()))?;
        pager.begin_txn_as(0)?;
        let cat = Catalog::load(&mut pager)?;
        let lsn = pager.commit_txn()?;
        wal.sync_to(lsn)?;
        let last = pager.user_u64(META_LAST_COMMITTED)?;
        Ok(Database {
            shared: Arc::new(Shared {
                pager: Mu::new(pager),
                catalog: RwLock::new(Arc::new(cat)),
                writer: Mutex::new(false),
                writer_cv: Condvar::new(),
                last_committed: AtomicU64::new(last),
                next_txid: AtomicU64::new(last + 1),
                snaps: Mu::new(BTreeMap::new()),
                hints: Mutex::new((0, Instant::now(), Default::default())),
                dead_since_vacuum: AtomicU64::new(0),
                opts,
                wal,
                recovery: report,
            }),
        })
    }

    /// Full integrity check: page checksums, every B+ tree's invariants, index <-> table
    /// consistency, and page accounting (no leaked or doubly-owned pages).
    pub fn verify(&self) -> Result<Vec<String>> {
        let _w = WriterGuard::acquire(&self.shared)?;
        let mut p = self.shared.pager.lock().unwrap();
        let mut problems = p.integrity_check()?;
        if !problems.is_empty() {
            return Ok(problems); // damaged pages: report every one before trusting any structure
        }
        let cat = Catalog::load(&mut p)?;
        let mut owned: HashSet<u32> = HashSet::new();
        owned.insert(0);
        let mut trees: Vec<(String, u32)> = vec![("catalog".into(), p.catalog_root()?)];
        for t in cat.tables.values() {
            trees.push((format!("table {}", t.name), t.root));
        }
        for i in cat.indexes.values() {
            trees.push((format!("index {}", i.name), i.root));
        }
        for (name, root) in &trees {
            match BTree::open(*root).check(&mut p) {
                Ok(info) => {
                    for pg in info.pages {
                        if !owned.insert(pg) {
                            problems.push(format!("{name}: page {pg} is owned twice"));
                        }
                    }
                }
                Err(e) => problems.push(format!("{name}: {e}")),
            }
        }
        let mut cur = p.free_head()?;
        while cur != 0 {
            if !owned.insert(cur) {
                problems.push(format!("free page {cur} is also in use"));
                break;
            }
            cur = p.with_page(cur, |pg| pg.next())?;
        }
        if owned.len() != p.page_count() as usize {
            problems.push(format!("page accounting: {} pages reachable but file has {}", owned.len(), p.page_count()));
        }
        // every live row must have an entry in each index
        let ctx = TxCtx { snap: u64::MAX, txid: None };
        for t in cat.tables.values() {
            let idxs = cat.indexes_of(&t.name);
            if idxs.is_empty() {
                continue;
            }
            let mut cur = TableCursor::new(t.clone(), ctx, (Bound::Unbounded, Bound::Unbounded));
            while let Some((pk, row)) = cur.next(&mut p)? {
                for idx in &idxs {
                    let key = idx.entry_key(&row, &pk);
                    if BTree::open(idx.root).get(&mut p, &key)?.is_none() {
                        problems.push(format!("index {} is missing an entry for a live row of {}", idx.name, t.name));
                        break;
                    }
                }
            }
        }
        Ok(problems)
    }

    /// Raw number of stored row versions of a table (live + old + tombstones); for tests/diagnostics.
    pub fn version_count(&self, table: &str) -> Result<u64> {
        let cat = self.shared.catalog.read().unwrap().clone();
        let t = cat.table(table)?;
        let mut p = self.shared.pager.lock().unwrap();
        BTree::open(t.root).count(&mut p)
    }

    /// Flush every dirty page and truncate the WAL.
    pub fn checkpoint(&self) -> Result<()> {
        // wait for the writer slot so no transaction is in flight
        let _w = WriterGuard::acquire(&self.shared)?;
        self.shared.pager.lock().unwrap().checkpoint()
    }

    pub fn connect(&self) -> Connection {
        Connection { sh: self.shared.clone(), tx: None }
    }

    pub fn last_committed(&self) -> u64 {
        self.shared.last_committed.load(Ordering::SeqCst)
    }
}

impl Shared {
    fn catalog(&self) -> Arc<Catalog> {
        self.catalog.read().unwrap().clone()
    }

    fn register_snap(&self, s: u64) {
        *self.snaps.lock().unwrap().entry(s).or_insert(0) += 1;
    }

    fn unregister_snap(&self, s: u64) {
        let mut g = self.snaps.lock().unwrap();
        if let Some(c) = g.get_mut(&s) {
            *c -= 1;
            if *c == 0 {
                g.remove(&s);
            }
        }
    }

    /// Approximate row counts per table for the planner (cached for a couple of seconds).
    fn row_hints(&self, cat: &Catalog) -> std::collections::HashMap<String, f64> {
        {
            let g = self.hints.lock().unwrap();
            if g.0 == cat.version && g.1.elapsed() < Duration::from_secs(2) {
                return g.2.clone();
            }
        }
        let mut map = std::collections::HashMap::new();
        if let Ok(mut p) = self.pager.try_lock() {
            for (name, t) in cat.tables.iter() {
                if let Ok(n) = BTree::open(t.root).count(&mut p) {
                    map.insert(name.clone(), n as f64);
                }
            }
        } else {
            return self.hints.lock().unwrap().2.clone();
        }
        *self.hints.lock().unwrap() = (cat.version, Instant::now(), map.clone());
        map
    }

    /// Reclaim row versions no open snapshot can see. The caller holds the writer slot.
    /// Returns (versions removed, index entries removed).
    fn vacuum_all(&self) -> Result<u64> {
        let last = self.last_committed.load(Ordering::SeqCst);
        let mut snaps: Vec<u64> = self.snaps.lock().unwrap().keys().copied().collect();
        snaps.push(last);
        let cat = self.catalog();
        let mut removed = 0;
        for t in cat.tables.values() {
            let (v, e) = vacuum_table(&self.pager, t, &cat.indexes_of(&t.name), &snaps, last)?;
            removed += v + e;
        }
        self.dead_since_vacuum.store(0, Ordering::Relaxed);
        Ok(removed)
    }

    /// Autovacuum: once enough versions have died (relative to the table sizes) clean up inside
    /// the transaction that is about to commit.
    fn maybe_autovacuum(&self) -> Result<()> {
        let dead = self.dead_since_vacuum.load(Ordering::Relaxed);
        if dead < 5_000 {
            return Ok(());
        }
        let cat = self.catalog();
        let live_hint: f64 = self.row_hints(&cat).values().sum();
        if (dead as f64) >= 5_000.0f64.max(live_hint * 0.5) {
            self.vacuum_all()?;
        }
        Ok(())
    }

    fn active_snapshots(&self) -> usize {
        self.snaps.lock().unwrap().values().sum()
    }

    /// Oldest snapshot any open reader still needs (for vacuum).
    pub fn oldest_snapshot(&self) -> u64 {
        let g = self.snaps.lock().unwrap();
        let lc = self.last_committed.load(Ordering::SeqCst);
        g.keys().next().copied().map(|s| s.min(lc)).unwrap_or(lc)
    }

    fn acquire_writer(&self) -> Result<u64> {
        let mut g = self.writer.lock().unwrap();
        let deadline = Instant::now() + self.opts.busy_timeout;
        while *g {
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::Conflict("another write transaction is active; this transaction was aborted".into()));
            }
            g = self.writer_cv.wait_timeout(g, deadline - now).unwrap().0;
        }
        *g = true;
        let txid = self.next_txid.fetch_add(1, Ordering::SeqCst);
        let mut p = self.pager.lock().unwrap();
        if let Err(e) = p.begin_txn_as(txid) {
            *g = false;
            return Err(e);
        }
        Ok(txid)
    }

    fn release_writer(&self) {
        *self.writer.lock().unwrap() = false;
        self.writer_cv.notify_one();
    }

    /// Commit: append the log records under the writer slot, hand the slot to the next writer,
    /// then wait for durability (group commit shares the fsync), then publish the commit.
    fn commit_writer(&self, txid: u64) -> Result<()> {
        let prepared = (|| -> Result<u64> {
            let mut p = self.pager.lock().unwrap();
            p.set_user_u64(META_LAST_COMMITTED, txid)?;
            let lsn = p.commit_txn()?;
            if self.wal.size() > self.opts.wal_checkpoint_bytes {
                self.wal.sync_to(lsn)?;
                p.checkpoint()?;
            }
            Ok(lsn)
        })();
        self.release_writer();
        let lsn = prepared?;
        self.wal.sync_to(lsn)?;
        self.last_committed.fetch_max(txid, Ordering::SeqCst);
        Ok(())
    }

    fn rollback_writer(&self) -> Result<()> {
        let r = (|| {
            let mut p = self.pager.lock().unwrap();
            p.rollback_txn()?;
            let cat = Catalog::load(&mut p)?;
            let old = self.catalog.read().unwrap().version;
            let mut cat = cat;
            cat.version = old + 1;
            *self.catalog.write().unwrap() = Arc::new(cat);
            Ok(())
        })();
        self.release_writer();
        r
    }

    fn reload_catalog(&self, p: &mut Pager) -> Result<()> {
        let old = self.catalog.read().unwrap().version;
        let mut cat = Catalog::load(p)?;
        cat.version = old + 1;
        *self.catalog.write().unwrap() = Arc::new(cat);
        Ok(())
    }
}

// ---------------------------------------------------------------- compiled statements

pub enum Compiled {
    Query { plan: Plan, names: Vec<String>, subs: Vec<SubPlan> },
    Explain(Vec<String>),
    Insert { table: Arc<TableDef>, indexes: Vec<Arc<IndexDef>>, targets: Vec<usize>, rows: Vec<Vec<Expr>>, source: Option<Plan>, subs: Vec<SubPlan>, conflict: Conflict },
    Update { table: Arc<TableDef>, indexes: Vec<Arc<IndexDef>>, scan: Plan, sets: Vec<(usize, Expr)>, subs: Vec<SubPlan> },
    Delete { table: Arc<TableDef>, scan: Plan, subs: Vec<SubPlan> },
    Ddl(Stmt),
    Begin,
    Commit,
    Rollback,
    Analyze(Option<String>),
    Vacuum,
    Pragma { name: String, arg: Option<String> },
}

pub fn stmt_param_count(s: &Stmt) -> usize {
    let mut n = 0usize;
    let mut see = |e: &Expr| n = n.max(e.param_count());
    match s {
        Stmt::Insert { rows, select, .. } => {
            rows.iter().flatten().for_each(&mut see);
            if let Some(s) = select {
                n = n.max(select_param_count(s));
            }
        }
        Stmt::Select(sel) => n = n.max(select_param_count(sel)),
        Stmt::Update { sets, filter, .. } => {
            sets.iter().for_each(|(_, e)| see(e));
            filter.iter().for_each(&mut see);
        }
        Stmt::Delete { filter, .. } => filter.iter().for_each(&mut see),
        Stmt::Explain(inner) => return stmt_param_count(inner),
        _ => {}
    }
    n
}

pub fn compile(cat: &Catalog, hints: &std::collections::HashMap<String, f64>, stmt: &Stmt) -> Result<Compiled> {
    Ok(match stmt {
        Stmt::Select(sel) => {
            let p = Planner::new(cat).with_hints(hints).plan_select(sel)?;
            Compiled::Query { plan: p.plan, names: p.names, subs: p.subs }
        }
        Stmt::Explain(inner) => match compile(cat, hints, inner)? {
            Compiled::Query { plan, subs, .. } => {
                let mut lines = Vec::new();
                for (i, s) in subs.iter().enumerate() {
                    if s.corr {
                        lines.push(format!("SUBQUERY #{i} ({:?}, correlated: re-run for each distinct outer value)", s.kind));
                    } else {
                        lines.push(format!("SUBQUERY #{i} ({:?}, evaluated once)", s.kind));
                    }
                    explain(&s.plan, 1, &mut lines);
                }
                explain(&plan, 0, &mut lines);
                Compiled::Explain(lines)
            }
            Compiled::Update { scan, table, .. } => {
                let mut lines = vec![format!("UPDATE {}", table.name)];
                explain(&scan, 1, &mut lines);
                Compiled::Explain(lines)
            }
            Compiled::Delete { scan, table, .. } => {
                let mut lines = vec![format!("DELETE FROM {}", table.name)];
                explain(&scan, 1, &mut lines);
                Compiled::Explain(lines)
            }
            Compiled::Insert { table, rows, .. } => Compiled::Explain(vec![format!("INSERT INTO {} ({} rows)", table.name, rows.len())]),
            _ => Compiled::Explain(vec!["(no plan for this statement)".into()]),
        },
        Stmt::Insert { table, columns, rows, select, conflict } => {
            let planner = Planner::new(cat).with_hints(hints);
            let t = cat.table(table)?;
            let targets: Vec<usize> = match columns {
                None => t.visible_columns().map(|(i, _)| i).collect(),
                Some(cols) => {
                    let mut v = Vec::new();
                    for c in cols {
                        let i = t.col_index(c).ok_or_else(|| Error::Sql(format!("table {} has no column named {c}", t.name)))?;
                        if v.contains(&i) {
                            return Err(Error::Sql(format!("column {c} specified more than once")));
                        }
                        v.push(i);
                    }
                    v
                }
            };
            if let Some(sel) = select {
                let p = planner.plan_select(sel)?;
                if p.plan.schema.len() != targets.len() {
                    return Err(Error::Sql(format!("table {} has {} columns but the SELECT supplies {}", t.name, targets.len(), p.plan.schema.len())));
                }
                return Ok(Compiled::Insert { indexes: cat.indexes_of(&t.name), table: t, targets, rows: Vec::new(), source: Some(p.plan), subs: p.subs, conflict: *conflict });
            }
            let mut bound_rows = Vec::new();
            for r in rows {
                if r.len() != targets.len() {
                    return Err(Error::Sql(format!("table {} has {} columns but {} values were supplied", t.name, targets.len(), r.len())));
                }
                let mut br = Vec::new();
                for e in r {
                    if e.contains_aggregate() {
                        return Err(Error::Sql("aggregate functions are not allowed in VALUES".into()));
                    }
                    br.push(bind(&planner.lower_expr(e)?, &[])?);
                }
                bound_rows.push(br);
            }
            let subs = planner.subs.take();
            Compiled::Insert { indexes: cat.indexes_of(&t.name), table: t, targets, rows: bound_rows, source: None, subs, conflict: *conflict }
        }
        Stmt::Update { table, sets, filter } => {
            let planner = Planner::new(cat).with_hints(hints);
            let t = cat.table(table)?;
            let schema = table_schema(&t, &t.name);
            let w = match filter {
                Some(f) => Some(bind(&planner.lower_expr_scoped(f, &schema)?, &schema)?),
                None => None,
            };
            let mut bs = Vec::new();
            for (c, e) in sets {
                let i = t.col_index(c).ok_or_else(|| Error::Sql(format!("no such column: {c}")))?;
                if t.columns[i].hidden {
                    return Err(Error::Sql(format!("cannot update hidden column {c}")));
                }
                bs.push((i, bind(&planner.lower_expr_scoped(e, &schema)?, &schema)?));
            }
            let scan = planner.plan_scan(&t, &t.name, w);
            let subs = planner.subs.take();
            Compiled::Update { indexes: cat.indexes_of(&t.name), table: t, scan, sets: bs, subs }
        }
        Stmt::Delete { table, filter } => {
            let planner = Planner::new(cat).with_hints(hints);
            let t = cat.table(table)?;
            let schema = table_schema(&t, &t.name);
            let w = match filter {
                Some(f) => Some(bind(&planner.lower_expr_scoped(f, &schema)?, &schema)?),
                None => None,
            };
            let scan = planner.plan_scan(&t, &t.name, w);
            let subs = planner.subs.take();
            Compiled::Delete { table: t, scan, subs }
        }
        Stmt::Begin => Compiled::Begin,
        Stmt::Commit => Compiled::Commit,
        Stmt::Rollback => Compiled::Rollback,
        Stmt::Analyze(t) => Compiled::Analyze(t.clone()),
        Stmt::Vacuum => Compiled::Vacuum,
        Stmt::Pragma { name, arg } => Compiled::Pragma { name: name.clone(), arg: arg.clone() },
        other => Compiled::Ddl(other.clone()),
    })
}

// ---------------------------------------------------------------- connections

struct TxState {
    snap: u64,
    writer: Option<u64>,
    explicit: bool,
}

pub struct Connection {
    sh: Arc<Shared>,
    tx: Option<TxState>,
}

pub struct Prepared {
    stmt: Stmt,
    pub nparams: usize,
    cache: Mutex<Option<(u64, Arc<Compiled>)>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.rollback_active();
    }
}

impl Connection {
    pub fn database(&self) -> Database {
        Database { shared: self.sh.clone() }
    }

    pub fn in_transaction(&self) -> bool {
        self.tx.as_ref().is_some_and(|t| t.explicit)
    }

    pub fn prepare(&self, sql: &str) -> Result<Prepared> {
        let stmt = crate::parser::parse_one(sql)?;
        let nparams = stmt_param_count(&stmt);
        let p = Prepared { stmt, nparams, cache: Mutex::new(None) };
        // plan eagerly so errors surface at prepare time
        self.compiled(&p)?;
        Ok(p)
    }

    fn compiled(&self, p: &Prepared) -> Result<Arc<Compiled>> {
        let cat = self.sh.catalog();
        let mut g = p.cache.lock().unwrap();
        if let Some((v, c)) = g.as_ref() {
            if *v == cat.version {
                return Ok(c.clone());
            }
        }
        let hints = self.sh.row_hints(&cat);
        let c = Arc::new(compile(&cat, &hints, &p.stmt)?);
        *g = Some((cat.version, c.clone()));
        Ok(c)
    }

    pub fn run(&mut self, p: &Prepared, params: &[Value]) -> Result<QueryResult> {
        if params.len() < p.nparams && !matches!(p.stmt, Stmt::Explain(_)) {
            return Err(Error::Sql(format!("statement needs {} parameters, {} supplied", p.nparams, params.len())));
        }
        let c = self.compiled(p)?;
        self.run_compiled(&c, params)
    }

    /// Execute one or more `;`-separated statements; returns the last result.
    pub fn execute(&mut self, sql: &str) -> Result<QueryResult> {
        self.execute_with(sql, &[])
    }

    pub fn execute_with(&mut self, sql: &str, params: &[Value]) -> Result<QueryResult> {
        let stmts = crate::parser::parse(sql)?;
        let mut last = QueryResult::default();
        for s in &stmts {
            let need = if matches!(s, Stmt::Explain(_)) { 0 } else { stmt_param_count(s) };
            if params.len() < need {
                return Err(Error::Sql(format!("statement needs {need} parameters, {} supplied", params.len())));
            }
            let c = compile_for_run(&self.sh, s)?;
            last = self.run_compiled(&c, params)?;
        }
        Ok(last)
    }

    /// Run a batch and collect every result (used by the shell).
    pub fn execute_all(&mut self, sql: &str) -> Result<Vec<QueryResult>> {
        let stmts = crate::parser::parse(sql)?;
        let mut out = Vec::new();
        for s in &stmts {
            let c = compile_for_run(&self.sh, s)?;
            out.push(self.run_compiled(&c, &[])?);
        }
        Ok(out)
    }

    fn rollback_active(&mut self) -> Result<()> {
        if let Some(tx) = self.tx.take() {
            self.sh.unregister_snap(tx.snap);
            if tx.writer.is_some() {
                self.sh.rollback_writer()?;
            }
        }
        Ok(())
    }

    fn run_compiled(&mut self, c: &Compiled, params: &[Value]) -> Result<QueryResult> {
        match c {
            Compiled::Begin => {
                if self.tx.is_some() {
                    return Err(Error::Sql("cannot start a transaction within a transaction".into()));
                }
                let snap = self.sh.last_committed.load(Ordering::SeqCst);
                self.sh.register_snap(snap);
                self.tx = Some(TxState { snap, writer: None, explicit: true });
                Ok(QueryResult::default())
            }
            Compiled::Commit => {
                let Some(tx) = self.tx.take() else {
                    return Err(Error::Sql("cannot commit - no transaction is active".into()));
                };
                if let Some(id) = tx.writer {
                    let vac = self.sh.maybe_autovacuum();
                    self.sh.unregister_snap(tx.snap);
                    if let Err(e) = vac {
                        let _ = self.sh.rollback_writer();
                        return Err(e);
                    }
                    self.sh.commit_writer(id)?;
                } else {
                    self.sh.unregister_snap(tx.snap);
                }
                Ok(QueryResult::default())
            }
            Compiled::Rollback => {
                if self.tx.is_none() {
                    return Err(Error::Sql("cannot rollback - no transaction is active".into()));
                }
                self.rollback_active()?;
                Ok(QueryResult::default())
            }
            Compiled::Query { plan, names, subs } => {
                let (ctx, auto) = self.read_ctx();
                let r = {
                    let cx = Cx { pager: &self.sh.pager, params, tx: ctx };
                    run_with_subs(&self.sh, plan, subs, &cx)
                };
                if auto {
                    self.sh.unregister_snap(ctx.snap);
                }
                let rows = self.finish_read(r)?;
                Ok(QueryResult { columns: names.clone(), rows, affected: 0 })
            }
            Compiled::Pragma { name, arg } => self.run_pragma(name, arg.as_deref()),
            Compiled::Explain(lines) => Ok(QueryResult { columns: vec!["plan".into()], rows: lines.iter().map(|l| vec![Value::Text(l.clone())]).collect(), affected: 0 }),
            _ => self.run_write(c, params),
        }
    }

    fn run_pragma(&mut self, name: &str, arg: Option<&str>) -> Result<QueryResult> {
        let text = |s: &str| vec![Value::Text(s.to_string())];
        match name {
            "integrity_check" | "quick_check" => {
                if self.tx.is_some() {
                    return Err(Error::Sql("PRAGMA integrity_check cannot run inside a transaction".into()));
                }
                let problems = Database { shared: self.sh.clone() }.verify()?;
                let rows = if problems.is_empty() { vec![text("ok")] } else { problems.iter().map(|p| text(p)).collect() };
                Ok(QueryResult { columns: vec!["integrity_check".into()], rows, affected: 0 })
            }
            "table_info" => {
                let t = self.sh.catalog().table(arg.ok_or_else(|| Error::Sql("PRAGMA table_info needs a table name".into()))?)?;
                let rows = t
                    .visible_columns()
                    .map(|(i, c)| {
                        vec![
                            Value::Int(i as i64),
                            Value::Text(c.name.clone()),
                            Value::Text(c.ty.name().into()),
                            Value::Int(c.not_null as i64),
                            c.default.clone().unwrap_or(Value::Null),
                            Value::Int(t.pk.iter().position(|&p| p == i).map(|p| p as i64 + 1).unwrap_or(0)),
                        ]
                    })
                    .collect();
                Ok(QueryResult { columns: ["cid", "name", "type", "notnull", "dflt_value", "pk"].iter().map(|s| s.to_string()).collect(), rows, affected: 0 })
            }
            other => Err(Error::Sql(format!("unsupported PRAGMA {other}"))),
        }
    }

    fn finish_read<T>(&mut self, r: Result<T>) -> Result<T> {
        if let Err(e) = &r {
            if matches!(e, Error::Corruption(_) | Error::Io(_)) {
                let _ = self.rollback_active();
            }
        }
        r
    }

    /// Snapshot for a read statement; `bool` = autocommit (caller must unregister).
    fn read_ctx(&mut self) -> (TxCtx, bool) {
        match &self.tx {
            Some(tx) => (TxCtx { snap: tx.snap, txid: tx.writer }, false),
            None => {
                let snap = self.sh.last_committed.load(Ordering::SeqCst);
                self.sh.register_snap(snap);
                (TxCtx { snap, txid: None }, true)
            }
        }
    }

    fn run_write(&mut self, c: &Compiled, params: &[Value]) -> Result<QueryResult> {
        let auto = self.tx.is_none();
        if auto {
            let snap = self.sh.last_committed.load(Ordering::SeqCst);
            self.sh.register_snap(snap);
            self.tx = Some(TxState { snap, writer: None, explicit: false });
        }
        // become the writer
        if self.tx.as_ref().unwrap().writer.is_none() {
            match self.sh.acquire_writer() {
                Ok(id) => self.tx.as_mut().unwrap().writer = Some(id),
                Err(e) => {
                    if auto {
                        let _ = self.rollback_active();
                    } else {
                        let _ = self.rollback_active(); // PRD: the conflicting writer is aborted
                    }
                    return Err(e);
                }
            }
        }
        let tx = self.tx.as_ref().unwrap();
        let ctx = TxCtx { snap: tx.snap, txid: tx.writer };
        let is_ddl = matches!(c, Compiled::Ddl(_));
        if is_ddl && self.sh.active_snapshots() > 1 {
            let e = Error::Conflict("cannot change the schema while other transactions are active".into());
            if auto {
                let _ = self.rollback_active();
            }
            return Err(e);
        }
        self.sh.pager.lock().unwrap().begin_stmt()?;
        let result = self.exec_write(c, params, ctx);
        match result {
            Ok(res) => {
                self.sh.pager.lock().unwrap().end_stmt();
                if auto {
                    if let Err(e) = self.sh.maybe_autovacuum() {
                        let _ = self.rollback_active();
                        return Err(e);
                    }
                    let tx = self.tx.take().unwrap();
                    self.sh.unregister_snap(tx.snap);
                    self.sh.commit_writer(tx.writer.unwrap())?;
                }
                Ok(res)
            }
            Err(e) => {
                let is_constraint = matches!(e, Error::Constraint(_));
                let keep_partial = is_constraint && matches!(c, Compiled::Insert { conflict: Conflict::Fail, .. });
                let rollback_txn = is_constraint && matches!(c, Compiled::Insert { conflict: Conflict::Rollback, .. });
                {
                    let mut p = self.sh.pager.lock().unwrap();
                    if keep_partial {
                        p.end_stmt();
                    } else {
                        let _ = p.rollback_stmt();
                    }
                    if is_ddl {
                        let _ = self.sh.reload_catalog(&mut p);
                    }
                }
                let fatal = matches!(e, Error::Conflict(_) | Error::Corruption(_) | Error::Io(_));
                if keep_partial && auto && !fatal {
                    // INSERT OR FAIL in autocommit: the rows inserted before the failure are committed
                    if let Some(tx) = self.tx.take() {
                        self.sh.unregister_snap(tx.snap);
                        if let Some(w) = tx.writer {
                            let _ = self.sh.commit_writer(w);
                        }
                    }
                } else if (auto && !keep_partial) || fatal || rollback_txn {
                    let _ = self.rollback_active();
                }
                Err(e)
            }
        }
    }

    fn exec_write(&mut self, c: &Compiled, params: &[Value], ctx: TxCtx) -> Result<QueryResult> {
        let sh = self.sh.clone();
        let cx = Cx { pager: &sh.pager, params, tx: ctx };
        match c {
            Compiled::Insert { table, indexes, targets, rows, source, subs, conflict } => {
                let vals = if subs.is_empty() { Vec::new() } else { resolve_subs(&sh, subs, &cx)? };
                let mut value_rows: Vec<Vec<Value>> = Vec::new();
                if let Some(src) = source {
                    let mut p = src.clone();
                    if !subs.is_empty() {
                        map_plan_exprs(&mut p, &mut |e| subst(e, &vals));
                        inline_tables(&mut p, &table_rows(subs, &vals));
                    }
                    value_rows = exec::run(&p, &cx)?; // fully materialised first, so INSERT INTO t SELECT .. FROM t is safe
                } else {
                    for r in rows {
                        let mut out = Vec::with_capacity(r.len());
                        for e in r {
                            let e2 = if subs.is_empty() { e.clone() } else { subst(e, &vals) };
                            out.push(eval_const(&e2, params)?);
                        }
                        value_rows.push(out);
                    }
                }
                let mut auto_next: Option<i64> = None;
                let mut n = 0;
                let mut replaced = 0u64;
                for r in &value_rows {
                    let row = match build_insert_row(&sh, table, targets, r, &mut auto_next) {
                        Ok(row) => row,
                        // OR IGNORE skips a row that breaks NOT NULL as well
                        Err(Error::Constraint(_)) if *conflict == Conflict::Ignore => continue,
                        Err(e) => return Err(e),
                    };
                    let known_new = row.1;
                    let mut p = sh.pager.lock().unwrap();
                    match conflict {
                        Conflict::Abort | Conflict::Fail | Conflict::Rollback => {
                            insert_row(&mut p, table, indexes, &row.0, &ctx, known_new)?;
                        }
                        Conflict::Ignore => match insert_row(&mut p, table, indexes, &row.0, &ctx, known_new) {
                            Ok(_) => {}
                            Err(Error::Constraint(_)) => continue,
                            Err(e) => return Err(e),
                        },
                        Conflict::Replace => {
                            if !known_new {
                                for old_pk in conflicting_rows(&mut p, table, indexes, &row.0, &ctx)? {
                                    if delete_row(&mut p, table, &old_pk, &ctx)? {
                                        replaced += 1;
                                    }
                                }
                            }
                            insert_row(&mut p, table, indexes, &row.0, &ctx, known_new)?;
                        }
                    }
                    n += 1;
                }
                sh.dead_since_vacuum.fetch_add(replaced, Ordering::Relaxed);
                Ok(QueryResult { affected: n, ..Default::default() })
            }
            Compiled::Update { table, indexes, scan, sets, subs } => {
                let vals = if subs.is_empty() { Vec::new() } else { resolve_subs(&sh, subs, &cx)? };
                let sets: Vec<(usize, Expr)> = if subs.is_empty() { sets.clone() } else { sets.iter().map(|(i, e)| (*i, subst(e, &vals))).collect() };
                let targets = run_with_vals(scan, subs, &vals, &cx)?;
                let mut n = 0;
                for old in targets {
                    let mut new = old.clone();
                    for (i, e) in &sets {
                        new[*i] = eval(e, &old, params)?;
                    }
                    check_row(table, &mut new)?;
                    let old_pk = table.pk_key(&old);
                    let mut p = sh.pager.lock().unwrap();
                    update_row(&mut p, table, indexes, &old_pk, &new, &ctx)?;
                    n += 1;
                }
                sh.dead_since_vacuum.fetch_add(n, Ordering::Relaxed);
                Ok(QueryResult { affected: n, ..Default::default() })
            }
            Compiled::Delete { table, scan, subs } => {
                let vals = if subs.is_empty() { Vec::new() } else { resolve_subs(&sh, subs, &cx)? };
                let targets = run_with_vals(scan, subs, &vals, &cx)?;
                let mut n = 0;
                for old in targets {
                    let pk = table.pk_key(&old);
                    let mut p = sh.pager.lock().unwrap();
                    if delete_row(&mut p, table, &pk, &ctx)? {
                        n += 1;
                    }
                }
                sh.dead_since_vacuum.fetch_add(n, Ordering::Relaxed);
                Ok(QueryResult { affected: n, ..Default::default() })
            }
            Compiled::Ddl(stmt) => {
                self.exec_ddl(stmt, ctx)?;
                Ok(QueryResult::default())
            }
            Compiled::Analyze(name) => {
                let cat = sh.catalog();
                let tables: Vec<Arc<TableDef>> = match name {
                    Some(n) => vec![cat.table(n)?],
                    None => cat.tables.values().cloned().collect(),
                };
                let scan_ctx = TxCtx { snap: sh.last_committed.load(Ordering::SeqCst).max(ctx.snap), txid: ctx.txid };
                for t in &tables {
                    let stats = analyze_table(&sh, t, &cat, scan_ctx)?;
                    let mut p = sh.pager.lock().unwrap();
                    Catalog::save_stats(&mut p, &t.name, &stats)?;
                }
                let mut p = sh.pager.lock().unwrap();
                sh.reload_catalog(&mut p)?;
                Ok(QueryResult { affected: tables.len() as u64, ..Default::default() })
            }
            Compiled::Vacuum => {
                let removed = sh.vacuum_all()?;
                Ok(QueryResult { affected: removed, ..Default::default() })
            }
            _ => Err(Error::Invalid("not a write statement".into())),
        }
    }

    fn exec_ddl(&mut self, stmt: &Stmt, ctx: TxCtx) -> Result<()> {
        let sh = self.sh.clone();
        let cat = sh.catalog();
        let mut p = sh.pager.lock().unwrap();
        match stmt {
            Stmt::CreateTable { name, if_not_exists, columns, pk, uniques } => {
                if cat.tables.contains_key(&name.to_ascii_lowercase()) {
                    if *if_not_exists {
                        return Ok(());
                    }
                    return Err(Error::Sql(format!("table {name} already exists")));
                }
                if cat.views.contains_key(&name.to_ascii_lowercase()) {
                    return Err(Error::Sql(format!("there is already a view named {name}")));
                }
                if cat.indexes.contains_key(&name.to_ascii_lowercase()) {
                    return Err(Error::Sql(format!("there is already an index named {name}")));
                }
                let mut cols: Vec<Column> = Vec::new();
                for c in columns {
                    if cols.iter().any(|x| x.name.eq_ignore_ascii_case(&c.name)) {
                        return Err(Error::Sql(format!("duplicate column name: {}", c.name)));
                    }
                    cols.push(Column { name: c.name.clone(), ty: c.ty, not_null: c.not_null, default: c.default.clone(), hidden: false });
                }
                let find = |n: &str, cols: &[Column]| cols.iter().position(|c| c.name.eq_ignore_ascii_case(n)).ok_or_else(|| Error::Sql(format!("no such column: {n}")));
                let mut pk_idx = Vec::new();
                for n in pk {
                    let i = find(n, &cols)?;
                    cols[i].not_null = true;
                    pk_idx.push(i);
                }
                if pk_idx.is_empty() {
                    cols.push(Column { name: "rowid".into(), ty: ColType::Integer, not_null: true, default: None, hidden: true });
                    pk_idx.push(cols.len() - 1);
                }
                let root = BTree::create(&mut p)?.root;
                let t = TableDef { name: name.clone(), columns: cols, pk: pk_idx, root };
                Catalog::save_table(&mut p, &t)?;
                // implicit unique indexes
                let mut groups: Vec<Vec<usize>> = Vec::new();
                for (i, c) in columns.iter().enumerate() {
                    if c.unique && !c.primary_key {
                        groups.push(vec![i]);
                    }
                }
                for u in uniques {
                    let mut g = Vec::new();
                    for n in u {
                        g.push(find(n, &t.columns)?);
                    }
                    groups.push(g);
                }
                for (n, g) in groups.into_iter().enumerate() {
                    let idx = IndexDef {
                        name: format!("sqlite_autoindex_{}_{}", name, n + 1),
                        table: name.clone(),
                        columns: g,
                        unique: true,
                        root: BTree::create(&mut p)?.root,
                        auto: true,
                    };
                    Catalog::save_index(&mut p, &idx)?;
                }
            }
            Stmt::CreateIndex { name, table, columns, unique, if_not_exists } => {
                if cat.indexes.contains_key(&name.to_ascii_lowercase()) {
                    if *if_not_exists {
                        return Ok(());
                    }
                    return Err(Error::Sql(format!("index {name} already exists")));
                }
                if cat.tables.contains_key(&name.to_ascii_lowercase()) {
                    return Err(Error::Sql(format!("there is already a table named {name}")));
                }
                let t = cat.table(table)?;
                let mut cols = Vec::new();
                for n in columns {
                    cols.push(t.col_index(n).ok_or_else(|| Error::Sql(format!("no such column: {n}")))?);
                }
                let idx = IndexDef { name: name.clone(), table: t.name.clone(), columns: cols, unique: *unique, root: BTree::create(&mut p)?.root, auto: false };
                // backfill from the current rows
                let tree = BTree::open(idx.root);
                let mut seen: HashSet<Vec<u8>> = HashSet::new();
                let scan_ctx = TxCtx { snap: ctx.snap.max(sh.last_committed.load(Ordering::SeqCst)), txid: ctx.txid };
                let mut cur = TableCursor::new(t.clone(), scan_ctx, (Bound::Unbounded, Bound::Unbounded));
                while let Some((pk, row)) = cur.next(&mut p)? {
                    if idx.unique && idx.columns.iter().all(|&c| !row[c].is_null()) {
                        let mut prefix = Vec::new();
                        for &c in &idx.columns {
                            encode_key_value(&mut prefix, &row[c]);
                        }
                        if !seen.insert(prefix) {
                            let cn: Vec<&str> = idx.columns.iter().map(|&c| t.columns[c].name.as_str()).collect();
                            return Err(Error::Constraint(format!("UNIQUE constraint failed: {}.{}", t.name, cn.join(", "))));
                        }
                    }
                    tree.insert(&mut p, &idx.entry_key(&row, &pk), &pk)?;
                }
                Catalog::save_index(&mut p, &idx)?;
            }
            Stmt::DropTable { name, if_exists } => {
                let Some(t) = cat.tables.get(&name.to_ascii_lowercase()).cloned() else {
                    if *if_exists {
                        return Ok(());
                    }
                    return Err(Error::Sql(format!("no such table: {name}")));
                };
                for idx in cat.indexes_of(&t.name) {
                    BTree::open(idx.root).destroy(&mut p)?;
                    Catalog::remove(&mut p, b'I', &idx.name)?;
                }
                BTree::open(t.root).destroy(&mut p)?;
                Catalog::remove(&mut p, b'T', &t.name)?;
                Catalog::remove(&mut p, b'S', &t.name)?;
            }
            Stmt::CreateView { name, if_not_exists, cols, sql, select } => {
                let key = name.to_ascii_lowercase();
                if cat.views.contains_key(&key) {
                    if *if_not_exists {
                        return Ok(());
                    }
                    return Err(Error::Sql(format!("view {name} already exists")));
                }
                if cat.tables.contains_key(&key) || cat.indexes.contains_key(&key) {
                    return Err(Error::Sql(format!("there is already a table or index named {name}")));
                }
                // the SELECT must plan now (tables and columns exist, column list fits)
                let planned = Planner::new(&cat).plan_select(select)?;
                if !cols.is_empty() && cols.len() != planned.names.len() {
                    return Err(Error::Sql(format!("view {name} has {} columns but {} column names were given", planned.names.len(), cols.len())));
                }
                Catalog::save_view(&mut p, &ViewDef { name: name.clone(), cols: cols.clone(), sql: sql.clone() })?;
            }
            Stmt::AlterAddColumn { table, column } => {
                let t = cat.table(table)?;
                if column.primary_key || column.unique {
                    return Err(Error::Sql("Cannot add a PRIMARY KEY or UNIQUE column".into()));
                }
                if column.not_null && matches!(column.default, None | Some(Value::Null)) {
                    return Err(Error::Sql("Cannot add a NOT NULL column with default value NULL".into()));
                }
                if t.columns.iter().any(|c| c.name.eq_ignore_ascii_case(&column.name)) {
                    return Err(Error::Sql(format!("duplicate column name: {}", column.name)));
                }
                let mut nt = (*t).clone();
                nt.columns.push(Column { name: column.name.clone(), ty: column.ty, not_null: column.not_null, default: column.default.clone(), hidden: false });
                Catalog::save_table(&mut p, &nt)?;
                // statistics were gathered for the old column list
                Catalog::remove(&mut p, b'S', &t.name)?;
            }
            Stmt::AlterRenameTable { table, new_name } => {
                let t = cat.table(table)?;
                let key = new_name.to_ascii_lowercase();
                if cat.tables.contains_key(&key) || cat.views.contains_key(&key) || cat.indexes.contains_key(&key) {
                    return Err(Error::Sql(format!("there is already a table, view or index named {new_name}")));
                }
                let mut nt = (*t).clone();
                nt.name = new_name.clone();
                Catalog::save_table(&mut p, &nt)?;
                for idx in cat.indexes_of(&t.name) {
                    let mut ni = (*idx).clone();
                    ni.table = new_name.clone();
                    Catalog::save_index(&mut p, &ni)?;
                }
                Catalog::remove(&mut p, b'T', &t.name)?;
                Catalog::remove(&mut p, b'S', &t.name)?;
            }
            Stmt::AlterRenameColumn { table, old, new } => {
                let t = cat.table(table)?;
                let i = t.visible_columns().find(|(_, c)| c.name.eq_ignore_ascii_case(old)).map(|(i, _)| i).ok_or_else(|| Error::Sql(format!("no such column: \"{old}\"")))?;
                if t.columns.iter().any(|c| c.name.eq_ignore_ascii_case(new)) && !old.eq_ignore_ascii_case(new) {
                    return Err(Error::Sql(format!("duplicate column name: {new}")));
                }
                let mut nt = (*t).clone();
                nt.columns[i].name = new.clone();
                Catalog::save_table(&mut p, &nt)?;
                Catalog::remove(&mut p, b'S', &t.name)?;
            }
            Stmt::AlterDropColumn { table, column } => {
                let t = cat.table(table)?;
                let i = t.visible_columns().find(|(_, c)| c.name.eq_ignore_ascii_case(column)).map(|(i, _)| i).ok_or_else(|| Error::Sql(format!("no such column: \"{column}\"")))?;
                if t.pk.contains(&i) {
                    return Err(Error::Sql(format!("cannot drop PRIMARY KEY column: \"{column}\"")));
                }
                if cat.indexes_of(&t.name).iter().any(|ix| ix.columns.contains(&i)) {
                    return Err(Error::Sql(format!("error in table {}: cannot drop column \"{column}\": it is used by an index", t.name)));
                }
                if t.visible_columns().count() == 1 {
                    return Err(Error::Sql(format!("cannot drop column \"{column}\": no other columns exist")));
                }
                // The stored rows keep their old width: the column becomes a hidden placeholder.
                let mut nt = (*t).clone();
                let c = &mut nt.columns[i];
                c.name = format!("$dropped{i}");
                c.hidden = true;
                c.not_null = false;
                c.default = None;
                Catalog::save_table(&mut p, &nt)?;
                Catalog::remove(&mut p, b'S', &t.name)?;
            }
            Stmt::DropView { name, if_exists } => {
                let Some(v) = cat.views.get(&name.to_ascii_lowercase()).cloned() else {
                    if *if_exists {
                        return Ok(());
                    }
                    return Err(Error::Sql(format!("no such view: {name}")));
                };
                Catalog::remove(&mut p, b'V', &v.name)?;
            }
            Stmt::DropIndex { name, if_exists } => {
                let Some(idx) = cat.indexes.get(&name.to_ascii_lowercase()).cloned() else {
                    if *if_exists {
                        return Ok(());
                    }
                    return Err(Error::Sql(format!("no such index: {name}")));
                };
                if idx.auto {
                    return Err(Error::Sql(format!("index associated with UNIQUE or PRIMARY KEY constraint cannot be dropped: {name}")));
                }
                BTree::open(idx.root).destroy(&mut p)?;
                Catalog::remove(&mut p, b'I', &idx.name)?;
            }
            _ => return Err(Error::Invalid("not a DDL statement".into())),
        }
        sh.reload_catalog(&mut p)?;
        Ok(())
    }
}

/// ANALYZE: exact row/distinct/null counts, min/max and a 32-bucket equi-depth histogram per column.
fn analyze_table(sh: &Shared, t: &Arc<TableDef>, cat: &Catalog, ctx: TxCtx) -> Result<TableStats> {
    use std::hash::{Hash, Hasher};
    const SAMPLE: usize = 8192;
    const BUCKETS: usize = 32;
    let ncols = t.columns.len();
    let mut rows = 0u64;
    let mut nulls = vec![0u64; ncols];
    let mut distinct: Vec<HashSet<u64>> = vec![HashSet::new(); ncols];
    let mut min: Vec<Option<Value>> = vec![None; ncols];
    let mut max: Vec<Option<Value>> = vec![None; ncols];
    let mut sample: Vec<Vec<Value>> = vec![Vec::new(); ncols];
    let mut rng = crate::rng::Rng::new(0x5EED);
    let mut cur = TableCursor::new(t.clone(), ctx, (Bound::Unbounded, Bound::Unbounded));
    loop {
        let next = {
            let mut p = sh.pager.lock().unwrap();
            cur.next(&mut p)?
        };
        let Some((_, row)) = next else { break };
        rows += 1;
        for (i, v) in row.iter().enumerate() {
            if v.is_null() {
                nulls[i] += 1;
                continue;
            }
            let mut h = std::collections::hash_map::DefaultHasher::new();
            encode_key(std::slice::from_ref(v)).hash(&mut h);
            distinct[i].insert(h.finish());
            if min[i].as_ref().map_or(true, |m| v.total_cmp(m) == std::cmp::Ordering::Less) {
                min[i] = Some(v.clone());
            }
            if max[i].as_ref().map_or(true, |m| v.total_cmp(m) == std::cmp::Ordering::Greater) {
                max[i] = Some(v.clone());
            }
            let seen = rows - nulls[i];
            if sample[i].len() < SAMPLE {
                sample[i].push(v.clone());
            } else {
                let j = rng.below(seen) as usize;
                if j < SAMPLE {
                    sample[i][j] = v.clone();
                }
            }
        }
    }
    let mut cols = Vec::with_capacity(ncols);
    for i in 0..ncols {
        let mut s = std::mem::take(&mut sample[i]);
        s.sort_by(|a, b| a.total_cmp(b));
        let histogram: Vec<Value> = if s.is_empty() {
            Vec::new()
        } else {
            let b = BUCKETS.min(s.len());
            (0..b).map(|k| s[(((k + 1) * s.len()) / b).saturating_sub(1).min(s.len() - 1)].clone()).collect()
        };
        cols.push(ColStats { distinct: distinct[i].len() as u64, nulls: nulls[i], min: min[i].take(), max: max[i].take(), histogram });
    }
    let mut p = sh.pager.lock().unwrap();
    let tinfo = BTree::open(t.root).check(&mut p)?;
    let mut index_leaf_pages = std::collections::HashMap::new();
    for idx in cat.indexes_of(&t.name) {
        index_leaf_pages.insert(idx.name.clone(), BTree::open(idx.root).check(&mut p)?.leaf_pages);
    }
    Ok(TableStats { rows, cols, index_leaf_pages, table_pages: tinfo.leaf_pages + tinfo.internal_pages + tinfo.overflow_pages })
}

fn compile_for_run(sh: &Shared, s: &Stmt) -> Result<Compiled> {
    let cat = sh.catalog();
    let hints = if matches!(s, Stmt::Select(_) | Stmt::Explain(_) | Stmt::Update { .. } | Stmt::Delete { .. }) { sh.row_hints(&cat) } else { Default::default() };
    compile(&cat, &hints, s)
}

/// The value of one lowered subquery for the current statement run.
enum SubVal {
    Corr(RunHandle, CorrKind),
    Scalar(Value),
    Exists(bool),
    List(Vec<Value>),
    Table(Arc<Vec<Vec<Value>>>),
}

/// Results of CTE / FROM-subquery placeholders, by placeholder table name.
fn table_rows(subs: &[SubPlan], vals: &[SubVal]) -> std::collections::HashMap<String, Arc<Vec<Vec<Value>>>> {
    let mut m = std::collections::HashMap::new();
    for (s, v) in subs.iter().zip(vals) {
        if let SubVal::Table(rows) = v {
            m.insert(s.table.clone(), rows.clone());
        }
    }
    m
}

/// Run every subquery of a statement once (inner ones first) and keep the results.
/// Runs a correlated subquery for each distinct set of outer values (results are remembered).
fn make_runner(sh: &Arc<Shared>, plan: Plan, kind: SubKind, params: &[Value], tx: crate::table::TxCtx) -> (RunHandle, CorrKind) {
    let sh = sh.clone();
    let params: Vec<Value> = params.to_vec();
    let memo: Mutex<std::collections::HashMap<Vec<u8>, CorrResult>> = Mutex::new(Default::default());
    let ck = match kind {
        SubKind::Exists => CorrKind::Exists,
        SubKind::In => CorrKind::In,
        _ => CorrKind::Scalar,
    };
    let run = move |outer: &[Value]| -> Result<CorrResult> {
        let mut key = Vec::new();
        for v in outer {
            encode_key_value_norm(&mut key, v);
        }
        if let Some(r) = memo.lock().unwrap().get(&key) {
            return Ok(r.clone());
        }
        let mut p = plan.clone();
        map_plan_exprs(&mut p, &mut |e| {
            e.map(&mut |x| match x {
                Expr::Param(i) if i >= OUTER_BASE => Expr::Lit(outer.get(i - OUTER_BASE).cloned().unwrap_or(Value::Null)),
                other => other,
            })
        });
        let cx = Cx { pager: &sh.pager, params: &params, tx };
        let rows = exec::run(&p, &cx)?;
        let r = match kind {
            SubKind::Exists => CorrResult::Exists(!rows.is_empty()),
            SubKind::In => CorrResult::List(rows.into_iter().map(|mut r| r.swap_remove(0)).collect()),
            _ => CorrResult::Scalar(rows.into_iter().next().map(|mut r| r.swap_remove(0)).unwrap_or(Value::Null)),
        };
        let mut m = memo.lock().unwrap();
        if m.len() > 100_000 {
            m.clear();
        }
        m.insert(key, r.clone());
        Ok(r)
    };
    (RunHandle(Arc::new(run)), ck)
}

fn resolve_subs(sh: &Arc<Shared>, subs: &[SubPlan], cx: &Cx) -> Result<Vec<SubVal>> {
    let mut vals: Vec<SubVal> = Vec::new();
    for s in subs {
        let mut p = s.plan.clone();
        if !vals.is_empty() {
            map_plan_exprs(&mut p, &mut |e| subst(e, &vals));
            inline_tables(&mut p, &table_rows(subs, &vals));
        }
        if let Some(rec) = &s.rec {
            let rows = run_recursive(rec, p, subs, &vals, cx)?;
            vals.push(SubVal::Table(Arc::new(rows)));
            continue;
        }
        if s.corr {
            let (run, ck) = make_runner(sh, p, s.kind, cx.params, cx.tx);
            vals.push(SubVal::Corr(run, ck));
            continue;
        }
        let rows = exec::run(&p, cx)?;
        vals.push(match s.kind {
            SubKind::Table => SubVal::Table(Arc::new(rows)),
            SubKind::Scalar => SubVal::Scalar(rows.into_iter().next().map(|mut r| r.swap_remove(0)).unwrap_or(Value::Null)),
            SubKind::Exists => SubVal::Exists(!rows.is_empty()),
            SubKind::In => SubVal::List(rows.into_iter().map(|mut r| r.swap_remove(0)).collect()),
        });
    }
    Ok(vals)
}

/// Evaluate `anchor UNION [ALL] step`: run the step on the rows of the previous round until it yields nothing.
fn run_recursive(rec: &crate::plan::RecInfo, anchor: Plan, subs: &[SubPlan], vals: &[SubVal], cx: &Cx) -> Result<Vec<Vec<Value>>> {
    const MAX_ROWS: usize = 5_000_000;
    const MAX_ROUNDS: usize = 100_000;
    let mut rounds = 0usize;
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let keep = |rows: Vec<Vec<Value>>, seen: &mut HashSet<Vec<u8>>| -> Vec<Vec<Value>> {
        if !rec.distinct {
            return rows;
        }
        rows.into_iter().filter(|r| seen.insert(encode_key(r))).collect()
    };
    let mut all = keep(exec::run(&anchor, cx)?, &mut seen);
    let cap = rec.cap.unwrap_or(usize::MAX);
    let mut frontier = all.clone();
    let base = table_rows(subs, vals);
    while !frontier.is_empty() && all.len() < cap {
        let mut p = rec.step.clone();
        map_plan_exprs(&mut p, &mut |e| subst(e, vals));
        let mut tables = base.clone();
        tables.insert(rec.work.clone(), Arc::new(std::mem::take(&mut frontier)));
        inline_tables(&mut p, &tables);
        let next = keep(exec::run(&p, cx)?, &mut seen);
        all.extend(next.iter().cloned());
        rounds += 1;
        if rec.cap.is_none() && (all.len() > MAX_ROWS || rounds > MAX_ROUNDS) {
            return Err(Error::Sql(format!("recursive CTE did not finish within {MAX_ROUNDS} rounds / {MAX_ROWS} rows (does it terminate?)")));
        }
        frontier = next;
    }
    all.truncate(cap);
    Ok(all)
}

/// Replace lowered subquery references by their results.
fn subst(e: &Expr, vals: &[SubVal]) -> Expr {
    e.map(&mut |x| match x {
        Expr::SubScalar(i) => Expr::Lit(match vals.get(i) {
            Some(SubVal::Scalar(v)) => v.clone(),
            _ => Value::Null,
        }),
        Expr::SubExists(i) => Expr::Lit(Value::Int(matches!(vals.get(i), Some(SubVal::Exists(true))) as i64)),
        Expr::SubCorr { idx, outer, lhs, negated } => match vals.get(idx) {
            Some(SubVal::Corr(run, kind)) => Expr::CorrRun { run: run.clone(), kind: *kind, outer, lhs, negated },
            _ => Expr::Lit(Value::Null),
        },
        Expr::SubIn { expr, idx, negated } => {
            let list = match vals.get(idx) {
                Some(SubVal::List(l)) => l.iter().cloned().map(Expr::Lit).collect(),
                _ => Vec::new(),
            };
            Expr::InList { expr, list, negated }
        }
        other => other,
    })
}

fn run_with_vals(plan: &Plan, subs: &[SubPlan], vals: &[SubVal], cx: &Cx) -> Result<Vec<Vec<Value>>> {
    if subs.is_empty() {
        return exec::run(plan, cx);
    }
    let mut p = plan.clone();
    map_plan_exprs(&mut p, &mut |e| subst(e, vals));
    inline_tables(&mut p, &table_rows(subs, vals));
    exec::run(&p, cx)
}

fn run_with_subs(sh: &Arc<Shared>, plan: &Plan, subs: &[SubPlan], cx: &Cx) -> Result<Vec<Vec<Value>>> {
    if subs.is_empty() {
        return exec::run(plan, cx);
    }
    let vals = resolve_subs(sh, subs, cx)?;
    run_with_vals(plan, subs, &vals, cx)
}

/// Apply defaults, assign automatic keys, coerce types, check NOT NULL. Returns (row, known_new_key).
fn build_insert_row(sh: &Shared, t: &Arc<TableDef>, targets: &[usize], values: &[Value], auto_next: &mut Option<i64>) -> Result<(Vec<Value>, bool)> {
    let mut row: Vec<Value> = t.columns.iter().map(|c| c.default.clone().unwrap_or(Value::Null)).collect();
    for (k, &col) in targets.iter().enumerate() {
        row[col] = values[k].clone();
    }
    let mut known_new = false;
    if t.integer_pk() {
        let pk = t.pk[0];
        match &row[pk] {
            Value::Null => {
                let id = match *auto_next {
                    Some(n) => n,
                    None => {
                        let mut p = sh.pager.lock().unwrap();
                        next_auto_id(&mut p, t)?
                    }
                };
                row[pk] = Value::Int(id);
                *auto_next = Some(id + 1);
                known_new = true;
            }
            Value::Int(i) => {
                if auto_next.is_some_and(|n| *i >= n) {
                    *auto_next = None;
                }
            }
            _ => {}
        }
    }
    check_row(t, &mut row)?;
    Ok((row, known_new))
}

fn check_row(t: &TableDef, row: &mut [Value]) -> Result<()> {
    for (i, c) in t.columns.iter().enumerate() {
        let v = std::mem::replace(&mut row[i], Value::Null);
        row[i] = v.coerce_for_column(c.ty, &c.name)?;
        if row[i].is_null() && c.not_null {
            return Err(Error::Constraint(format!("NOT NULL constraint failed: {}.{}", t.name, c.name)));
        }
    }
    Ok(())
}
