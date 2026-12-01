//! Logical/physical plan and the planner.
//!
//! A `Plan` node carries its output schema and an estimated row count. The planner binds names,
//! pushes predicates into scans, picks an access path (sequential scan, primary-key range or
//! secondary-index range) by cost, and layers filter / project / sort / limit on top.

use crate::ast::*;
use crate::catalog::{Catalog, ColStats, Column, IndexDef, TableDef, TableStats};
use crate::error::{Error, Result};
use crate::expr::*;
use crate::value::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Constant expressions describing a key range: equality on a prefix of the key columns,
/// then an optional range on the next column.
#[derive(Clone, Debug, Default)]
pub struct KeyPlan {
    pub eq: Vec<Expr>,
    pub lo: Option<(Expr, bool)>, // (bound, inclusive)
    pub hi: Option<(Expr, bool)>,
}

#[derive(Clone, Debug)]
pub enum Access {
    Seq,
    Pk(KeyPlan),
    Index(Arc<IndexDef>, KeyPlan),
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub node: Node,
    pub schema: Vec<ColRef>,
    pub est: f64,
}

#[derive(Clone, Debug)]
pub enum Node {
    OneRow,
    /// rows computed at run time (a CTE or FROM-subquery, substituted for its placeholder scan)
    Values { rows: Arc<Vec<Vec<Value>>> },
    /// the input rows plus one computed column per window function
    Window { input: Box<Plan>, specs: Vec<WinSpec> },
    Scan { table: Arc<TableDef>, alias: String, access: Access, filter: Option<Expr>, recheck: Option<Expr>, needed: Option<Arc<Vec<bool>>> },
    Filter { input: Box<Plan>, pred: Expr },
    Project { input: Box<Plan>, exprs: Vec<Expr> },
    Sort { input: Box<Plan>, keys: Vec<(usize, bool)> },
    Limit { input: Box<Plan>, limit: Option<Expr>, offset: Option<Expr> },
    Distinct { input: Box<Plan> },
    Join { left: Box<Plan>, right: Box<Plan>, kind: JoinKind, strat: JoinStrategy },
    Aggregate { input: Box<Plan>, groups: Vec<Expr>, aggs: Vec<AggSpec> },
    SetOp { left: Box<Plan>, right: Box<Plan>, op: SetOp },
}

/// One window function call, bound against the window operator's input schema.
#[derive(Clone, Debug)]
pub struct WinSpec {
    pub name: String,
    pub args: Vec<Expr>,
    pub star: bool,
    pub partition: Vec<Expr>,
    pub order: Vec<(Expr, bool)>,
    pub frame: Option<Frame>,
}

/// A subquery lowered out of an expression: planned once, executed once per statement run, and
/// substituted into the statement's expressions as literals (uncorrelated subqueries only).
#[derive(Clone, Debug)]
pub struct SubPlan {
    pub plan: Plan,
    pub kind: SubKind,
    /// for `SubKind::Table`: name of the placeholder table whose scans this result replaces
    pub table: String,
    /// reads columns of the enclosing query: re-run per distinct set of outer values
    pub corr: bool,
    /// recursive CTE: `plan` is the anchor, this the repeated part
    pub rec: Option<Box<RecInfo>>,
}

/// The repeated part of a recursive CTE (`WITH RECURSIVE t AS (anchor UNION [ALL] step)`).
#[derive(Clone, Debug)]
pub struct RecInfo {
    pub step: Plan,
    /// placeholder table the step reads: the rows produced by the previous round
    pub work: String,
    /// UNION (not UNION ALL): drop rows already produced
    pub distinct: bool,
    /// stop after this many rows (a LIMIT that cannot change the answer)
    pub cap: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubKind {
    Scalar,
    Exists,
    In,
    /// a CTE or FROM-subquery: all rows, substituted for scans of its placeholder table
    Table,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AggSpec {
    pub func: String,
    pub arg: Option<Expr>,
    pub distinct: bool,
}

/// How a join is executed. Expression slots: `Nested.on`, `Hash.residual` and `IndexNl.on`
/// refer to the combined (left ++ right) row; `lkeys`/`access` keys to the left row; `rkeys` and
/// `right_filter` to the right row.
#[derive(Clone, Debug)]
pub enum JoinStrategy {
    Nested { on: Option<Expr> },
    Hash { lkeys: Vec<Expr>, rkeys: Vec<Expr>, residual: Option<Expr>, build_left: bool },
    IndexNl { table: Arc<TableDef>, access: Access, right_filter: Option<Expr>, on: Option<Expr> },
}

pub struct Planned {
    pub plan: Plan,
    pub names: Vec<String>,
    pub subs: Vec<SubPlan>,
}

pub const DEFAULT_ROWS: f64 = 1000.0;

pub fn table_schema(t: &TableDef, alias: &str) -> Vec<ColRef> {
    t.columns.iter().map(|c| ColRef { table: alias.to_string(), name: c.name.clone(), hidden: c.hidden }).collect()
}

pub fn split_and(e: &Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::Binary(BinOp::And, a, b) => {
            split_and(a, out);
            split_and(b, out);
        }
        other => out.push(other.clone()),
    }
}

pub fn join_and(mut v: Vec<Expr>) -> Option<Expr> {
    let first = if v.is_empty() { return None } else { v.remove(0) };
    Some(v.into_iter().fold(first, |a, b| Expr::Binary(BinOp::And, Box::new(a), Box::new(b))))
}

// ---------------------------------------------------------------- predicate analysis

#[derive(Default, Debug)]
struct ColPred {
    eq: Vec<Expr>,
    lo: Vec<(Expr, bool)>,
    hi: Vec<(Expr, bool)>,
}

fn flip(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Gt,
        BinOp::Le => BinOp::Ge,
        BinOp::Gt => BinOp::Lt,
        BinOp::Ge => BinOp::Le,
        o => o,
    }
}

/// Column-vs-constant predicates found among the conjuncts (slots refer to the scan's schema).
fn collect_preds(conj: &[Expr]) -> HashMap<usize, ColPred> {
    let mut m: HashMap<usize, ColPred> = HashMap::new();
    let mut add = |slot: usize, op: BinOp, c: &Expr| {
        let p = m.entry(slot).or_default();
        match op {
            BinOp::Eq => p.eq.push(c.clone()),
            BinOp::Lt => p.hi.push((c.clone(), false)),
            BinOp::Le => p.hi.push((c.clone(), true)),
            BinOp::Gt => p.lo.push((c.clone(), false)),
            BinOp::Ge => p.lo.push((c.clone(), true)),
            _ => {}
        }
    };
    for c in conj {
        match c {
            Expr::Binary(op @ (BinOp::Eq | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), l, r) => match (&**l, &**r) {
                (Expr::Slot(i), k) if is_constant(k) => add(*i, *op, k),
                (k, Expr::Slot(i)) if is_constant(k) => add(*i, flip(*op), k),
                _ => {}
            },
            Expr::Between { expr, lo, hi, negated: false } => {
                if let Expr::Slot(i) = &**expr {
                    if is_constant(lo) && is_constant(hi) {
                        add(*i, BinOp::Ge, lo);
                        add(*i, BinOp::Le, hi);
                    }
                }
            }
            _ => {}
        }
    }
    m
}

/// Longest usable key prefix over `cols` (slots) given the predicates; returns the key plan
/// and the number of key columns constrained.
fn key_plan_for(cols: &[usize], preds: &HashMap<usize, ColPred>) -> Option<(KeyPlan, usize)> {
    let mut kp = KeyPlan::default();
    let mut used = 0;
    for &c in cols {
        let Some(p) = preds.get(&c) else { break };
        if let Some(e) = p.eq.first() {
            kp.eq.push(e.clone());
            used += 1;
            continue;
        }
        if !p.lo.is_empty() || !p.hi.is_empty() {
            kp.lo = p.lo.first().cloned();
            kp.hi = p.hi.first().cloned();
            used += 1;
        }
        break;
    }
    if used == 0 {
        None
    } else {
        Some((kp, used))
    }
}

/// Fraction of non-null values `< v` (or `<= v`), from the equi-depth histogram.
fn frac_below(cs: &ColStats, v: &Value, inclusive: bool) -> Option<f64> {
    let h = &cs.histogram;
    if h.is_empty() {
        return None;
    }
    let b = h.len() as f64;
    // number of bucket upper bounds strictly below (or at) v
    let below = h.iter().filter(|x| if inclusive { x.total_cmp(v) != std::cmp::Ordering::Greater } else { x.total_cmp(v) == std::cmp::Ordering::Less }).count();
    let mut f = below as f64 / b;
    // interpolate inside the bucket for numeric values
    if let (Some(x), Some(lo_v)) = (v.as_f64(), if below == 0 { cs.min.as_ref().and_then(|m| m.as_f64()) } else { h[below - 1].as_f64() }) {
        if below < h.len() {
            if let Some(hi_v) = h[below].as_f64() {
                if hi_v > lo_v {
                    f += ((x - lo_v) / (hi_v - lo_v)).clamp(0.0, 1.0) / b;
                }
            }
        }
    }
    Some(f.clamp(0.0, 1.0))
}

fn lit_value(e: &Expr) -> Option<Value> {
    match e {
        Expr::Lit(v) => Some(v.clone()),
        _ => None,
    }
}

/// Estimated rows produced by a key plan over `cols` of a table with `total` rows.
fn estimate_matches(total: f64, kp: &KeyPlan, cols: &[usize], unique_full: bool, stats: Option<&TableStats>) -> f64 {
    if kp.eq.len() == cols.len() && unique_full {
        return 1.0;
    }
    let mut sel = 1.0f64;
    for (i, _) in kp.eq.iter().enumerate() {
        let col = cols[i];
        match stats.and_then(|s| s.cols.get(col)) {
            Some(cs) if cs.distinct > 0 => {
                let nonnull = 1.0 - (cs.nulls as f64 / total.max(1.0)).min(1.0);
                sel *= nonnull / cs.distinct as f64;
            }
            // SQLite's default without statistics: an equality returns about 10 rows
            _ => sel *= if i == 0 { (10.0 / total).min(1.0) } else { 0.1 },
        }
    }
    if kp.lo.is_some() || kp.hi.is_some() {
        let col = cols.get(kp.eq.len()).copied();
        let cs = col.and_then(|c| stats.and_then(|s| s.cols.get(c)));
        let lo = kp.lo.as_ref().and_then(|(e, inc)| lit_value(e).map(|v| (v, *inc)));
        let hi = kp.hi.as_ref().and_then(|(e, inc)| lit_value(e).map(|v| (v, *inc)));
        let hist_sel = cs.and_then(|cs| {
            let nonnull = 1.0 - (cs.nulls as f64 / total.max(1.0)).min(1.0);
            let below_hi = match (&kp.hi, &hi) {
                (None, _) => Some(1.0),
                (Some(_), Some((v, inc))) => frac_below(cs, v, *inc),
                _ => None,
            };
            let below_lo = match (&kp.lo, &lo) {
                (None, _) => Some(0.0),
                (Some(_), Some((v, inc))) => frac_below(cs, v, !*inc),
                _ => None,
            };
            Some(((below_hi? - below_lo?).max(0.0)) * nonnull)
        });
        sel *= hist_sel.unwrap_or(if kp.lo.is_some() && kp.hi.is_some() { 0.05 } else { 0.25 });
    }
    (total * sel).max(1.0)
}

/// Split conjuncts into (not enforced by the key range, enforced by it).
fn split_consumed(conj: &[Expr], cols: &[usize], kp: &KeyPlan) -> (Option<Expr>, Option<Expr>) {
    let is_key = |slot: usize, pos: usize| cols.get(pos) == Some(&slot);
    let mut rest = Vec::new();
    let mut used = Vec::new();
    for c in conj {
        let hit = match c {
            Expr::Binary(op @ (BinOp::Eq | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), l, r) => {
                let (slot, op, k) = match (&**l, &**r) {
                    (Expr::Slot(i), k) if is_constant(k) => (*i, *op, k),
                    (k, Expr::Slot(i)) if is_constant(k) => (*i, flip(*op), k),
                    _ => (usize::MAX, *op, &**l),
                };
                slot != usize::MAX
                    && match op {
                        BinOp::Eq => kp.eq.iter().enumerate().any(|(i, e)| is_key(slot, i) && e == k),
                        BinOp::Ge | BinOp::Gt => is_key(slot, kp.eq.len()) && kp.lo.as_ref().is_some_and(|(e, inc)| e == k && *inc == (op == BinOp::Ge)),
                        _ => is_key(slot, kp.eq.len()) && kp.hi.as_ref().is_some_and(|(e, inc)| e == k && *inc == (op == BinOp::Le)),
                    }
            }
            Expr::Between { expr, lo, hi, negated: false } => match &**expr {
                Expr::Slot(i) => is_key(*i, kp.eq.len()) && kp.lo.as_ref().is_some_and(|(e, inc)| e == &**lo && *inc) && kp.hi.as_ref().is_some_and(|(e, inc)| e == &**hi && *inc),
                _ => false,
            },
            _ => false,
        };
        if hit {
            used.push(c.clone());
        } else {
            rest.push(c.clone());
        }
    }
    (join_and(rest), join_and(used))
}

pub struct AccessChoice {
    pub access: Access,
    pub est: f64,
}

/// Choose the cheapest access path for a base table given the (bound) conjuncts on it.
pub fn choose_access(cat: &Catalog, t: &Arc<TableDef>, conj: &[Expr], total_rows: f64) -> AccessChoice {
    let stats = cat.stats_of(&t.name);
    let stats = stats.as_deref();
    let preds = collect_preds(conj);
    let mut best = AccessChoice { access: Access::Seq, est: total_rows };
    let mut best_cost = total_rows; // sequential scan reads every row once
    // primary key (clustered: a lookup returns the row directly)
    if let Some((kp, used)) = key_plan_for(&t.pk, &preds) {
        let full = used == t.pk.len() && kp.eq.len() == t.pk.len();
        let est = estimate_matches(total_rows, &kp, &t.pk, full, stats);
        let cost = 6.0 + est * 1.1;
        if cost < best_cost {
            best_cost = cost;
            best = AccessChoice { access: Access::Pk(kp), est };
        }
    }
    for idx in cat.indexes_of(&t.name) {
        if let Some((kp, _)) = key_plan_for(&idx.columns, &preds) {
            let full = idx.unique && kp.eq.len() == idx.columns.len();
            let est = estimate_matches(total_rows, &kp, &idx.columns, full, stats);
            let cost = 6.0 + est * 3.0; // index entry + row fetch by primary key
            if cost < best_cost {
                best_cost = cost;
                best = AccessChoice { access: Access::Index(idx.clone(), kp), est };
            }
        }
    }
    best
}

// ---------------------------------------------------------------- expression names

pub fn fmt_window(w: &WindowCall, schema: &[ColRef]) -> String {
    let args: Vec<String> = if w.star { vec!["*".into()] } else { w.args.iter().map(|a| fmt_expr(a, schema)).collect() };
    let mut over = String::new();
    if !w.partition.is_empty() {
        over += &format!("PARTITION BY {}", w.partition.iter().map(|e| fmt_expr(e, schema)).collect::<Vec<_>>().join(", "));
    }
    if !w.order.is_empty() {
        if !over.is_empty() {
            over.push(' ');
        }
        over += &format!("ORDER BY {}", w.order.iter().map(|(e, d)| format!("{}{}", fmt_expr(e, schema), if *d { " DESC" } else { "" })).collect::<Vec<_>>().join(", "));
    }
    format!("{}({}) OVER ({over})", w.name, args.join(", "))
}

pub fn fmt_expr(e: &Expr, schema: &[ColRef]) -> String {
    match e {
        Expr::Lit(Value::Text(s)) => format!("'{s}'"),
        Expr::Lit(v) => v.render(),
        Expr::Param(i) => format!("?{}", i + 1),
        Expr::Column { table: Some(t), name } => format!("{t}.{name}"),
        Expr::Column { name, .. } => name.clone(),
        Expr::Slot(i) => schema.get(*i).map(|c| c.name.clone()).unwrap_or_else(|| format!("#{i}")),
        Expr::Window(w) => fmt_window(w, schema),
        Expr::SubCorr { lhs, negated, .. } | Expr::CorrRun { lhs, negated, .. } => match lhs {
            Some(l) => format!("{} {}IN (correlated subquery)", fmt_expr(l, schema), if *negated { "NOT " } else { "" }),
            None => "(correlated subquery)".to_string(),
        },
        Expr::Unary(UnOp::Neg, x) => format!("-{}", fmt_expr(x, schema)),
        Expr::Unary(UnOp::Plus, x) => fmt_expr(x, schema),
        Expr::Unary(UnOp::Not, x) => format!("NOT {}", fmt_expr(x, schema)),
        Expr::Binary(op, a, b) => format!("{} {} {}", fmt_expr(a, schema), op.symbol(), fmt_expr(b, schema)),
        Expr::IsNull { expr, negated } => format!("{} IS {}NULL", fmt_expr(expr, schema), if *negated { "NOT " } else { "" }),
        Expr::Like { expr, pattern, negated } => format!("{} {}LIKE {}", fmt_expr(expr, schema), if *negated { "NOT " } else { "" }, fmt_expr(pattern, schema)),
        Expr::InList { expr, list, negated } => format!(
            "{} {}IN ({})",
            fmt_expr(expr, schema),
            if *negated { "NOT " } else { "" },
            list.iter().map(|x| fmt_expr(x, schema)).collect::<Vec<_>>().join(", ")
        ),
        Expr::Between { expr, lo, hi, negated } => format!(
            "{} {}BETWEEN {} AND {}",
            fmt_expr(expr, schema),
            if *negated { "NOT " } else { "" },
            fmt_expr(lo, schema),
            fmt_expr(hi, schema)
        ),
        Expr::Func { name, args, distinct, star } => {
            if *star {
                format!("{name}(*)")
            } else {
                format!("{name}({}{})", if *distinct { "DISTINCT " } else { "" }, args.iter().map(|a| fmt_expr(a, schema)).collect::<Vec<_>>().join(", "))
            }
        }
        Expr::Case { .. } => "CASE".into(),
        Expr::Cast { expr, ty } => format!("CAST({} AS {})", fmt_expr(expr, schema), ty.name()),
        Expr::Subquery(_) => "(subquery)".into(),
        Expr::Exists(_) => "EXISTS (subquery)".into(),
        Expr::InSelect { expr, negated, .. } => format!("{} {}IN (subquery)", fmt_expr(expr, schema), if *negated { "NOT " } else { "" }),
        Expr::SubScalar(i) => format!("(subquery #{i})"),
        Expr::SubExists(i) => format!("EXISTS (subquery #{i})"),
        Expr::SubIn { expr, idx, negated } => format!("{} {}IN (subquery #{idx})", fmt_expr(expr, schema), if *negated { "NOT " } else { "" }),
    }
}

fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn go(cur: &mut Vec<usize>, used: &mut Vec<bool>, n: usize, out: &mut Vec<Vec<usize>>) {
        if cur.len() == n {
            out.push(cur.clone());
            return;
        }
        for i in 0..n {
            if !used[i] {
                used[i] = true;
                cur.push(i);
                go(cur, used, n, out);
                cur.pop();
                used[i] = false;
            }
        }
    }
    let mut out = Vec::new();
    go(&mut Vec::new(), &mut vec![false; n], n, &mut out);
    out
}

// ---------------------------------------------------------------- slot helpers

/// Add `delta` to every slot index (negative to rebase onto a sub-schema).
pub fn shift_slots(e: &Expr, delta: isize) -> Expr {
    e.map(&mut |x| match x {
        Expr::Slot(i) => Expr::Slot((i as isize + delta) as usize),
        other => other,
    })
}

fn slots_of(e: &Expr) -> Vec<usize> {
    let mut v = Vec::new();
    e.walk(&mut |x| {
        if let Expr::Slot(i) = x {
            v.push(*i);
        }
    });
    v
}

struct Tab {
    table: Arc<TableDef>,
    alias: String,
    offset: usize,
    kind: JoinKind, // how this table joins to the ones before it (unused for the first)
}

fn table_of_slot(tabs: &[Tab], slot: usize) -> usize {
    tabs.iter().rposition(|t| t.offset <= slot).unwrap_or(0)
}

fn tables_of(tabs: &[Tab], e: &Expr) -> Vec<usize> {
    let mut v: Vec<usize> = slots_of(e).into_iter().map(|s| table_of_slot(tabs, s)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Find an access path on `t` whose key columns are bound by equi-join pairs
/// `(expr over the left side, right column index)`.
fn join_access(cat: &Catalog, t: &Arc<TableDef>, pairs: &[(Expr, usize)], total: f64) -> Option<(Access, f64, bool)> {
    let stats = cat.stats_of(&t.name);
    let per_key = |cols: &[usize], used: usize| -> f64 {
        // rows per lookup: total / distinct combinations of the used key columns
        match stats.as_ref() {
            Some(s) => {
                let d: f64 = cols[..used].iter().map(|&c| s.cols.get(c).map(|x| x.distinct.max(1) as f64).unwrap_or(10.0)).product();
                (total / d.min(total)).max(1.0)
            }
            None => 10.0f64.min(total),
        }
    };
    let build = |cols: &[usize]| -> Option<KeyPlan> {
        let mut kp = KeyPlan::default();
        for &c in cols {
            match pairs.iter().find(|(_, rc)| *rc == c) {
                Some((l, _)) => kp.eq.push(l.clone()),
                None => break,
            }
        }
        if kp.eq.is_empty() {
            None
        } else {
            Some(kp)
        }
    };
    let mut best: Option<(Access, f64, bool)> = None;
    let mut consider = |access: Access, matches: f64, unique: bool| {
        if best.as_ref().map_or(true, |b| matches < b.1) {
            best = Some((access, matches, unique));
        }
    };
    if let Some(kp) = build(&t.pk) {
        let full = kp.eq.len() == t.pk.len();
        let m = if full { 1.0 } else { per_key(&t.pk, kp.eq.len()) };
        consider(Access::Pk(kp), m, full);
    }
    for idx in cat.indexes_of(&t.name) {
        if let Some(kp) = build(&idx.columns) {
            let full = idx.unique && kp.eq.len() == idx.columns.len();
            let m = if full { 1.0 } else { per_key(&idx.columns, kp.eq.len()) };
            consider(Access::Index(idx.clone(), kp), m, full);
        }
    }
    best
}

// ---------------------------------------------------------------- column pruning

fn mark_slots(e: &Expr, need: &mut [bool]) {
    e.walk(&mut |x| {
        if let Expr::Slot(i) = x {
            if let Some(n) = need.get_mut(*i) {
                *n = true;
            }
        }
    });
}

/// Mark in `need_l` / `need_r` the slots of an expression bound to a combined (left ++ right) row.
fn mark_combined(e: &Expr, lw: usize, need_l: &mut [bool], need_r: &mut [bool]) {
    e.walk(&mut |x| {
        if let Expr::Slot(i) = x {
            if *i < lw {
                need_l[*i] = true;
            } else if let Some(n) = need_r.get_mut(*i - lw) {
                *n = true;
            }
        }
    });
}

/// Tell every scan which columns its ancestors actually read; the rest are not decoded.
/// `need[i]` says whether output column `i` of `plan` is used by the parent.
pub fn prune_columns(plan: &mut Plan, need: &[bool]) {
    match &mut plan.node {
        Node::OneRow | Node::Values { .. } => {}
        Node::Window { input, .. } => {
            let all = vec![true; input.schema.len()];
            prune_columns(input, &all);
        }
        Node::Scan { filter, recheck, needed, .. } => {
            let mut n = need.to_vec();
            if let Some(f) = filter {
                mark_slots(f, &mut n);
            }
            if let Some(f) = recheck {
                mark_slots(f, &mut n);
            }
            *needed = if n.iter().all(|x| *x) { None } else { Some(Arc::new(n)) };
        }
        Node::Filter { input, pred } => {
            let mut n = need.to_vec();
            mark_slots(pred, &mut n);
            prune_columns(input, &n);
        }
        Node::Project { input, exprs } => {
            let mut n = vec![false; input.schema.len()];
            for (i, e) in exprs.iter().enumerate() {
                if need.get(i).copied().unwrap_or(true) {
                    mark_slots(e, &mut n);
                }
            }
            prune_columns(input, &n);
        }
        Node::Sort { input, keys } => {
            let mut n = need.to_vec();
            for (i, _) in keys.iter() {
                n[*i] = true;
            }
            prune_columns(input, &n);
        }
        Node::Limit { input, .. } => prune_columns(input, need),
        Node::Distinct { input } => {
            let n = vec![true; input.schema.len()];
            prune_columns(input, &n);
        }
        Node::SetOp { left, right, .. } => {
            let n = vec![true; left.schema.len()];
            prune_columns(left, &n);
            prune_columns(right, &n);
        }
        Node::Aggregate { input, groups, aggs } => {
            let mut n = vec![false; input.schema.len()];
            for g in groups.iter() {
                mark_slots(g, &mut n);
            }
            for a in aggs.iter() {
                if let Some(e) = &a.arg {
                    mark_slots(e, &mut n);
                }
            }
            prune_columns(input, &n);
        }
        Node::Join { left, right, strat, .. } => {
            let lw = left.schema.len();
            let mut nl = need[..lw.min(need.len())].to_vec();
            nl.resize(lw, false);
            let mut nr = need.get(lw..).map(|s| s.to_vec()).unwrap_or_default();
            nr.resize(right.schema.len(), false);
            let mut right_pruned = true;
            match strat {
                JoinStrategy::Nested { on } => {
                    if let Some(e) = on {
                        mark_combined(e, lw, &mut nl, &mut nr);
                    }
                }
                JoinStrategy::Hash { lkeys, rkeys, residual, .. } => {
                    for e in lkeys.iter() {
                        mark_slots(e, &mut nl);
                    }
                    for e in rkeys.iter() {
                        mark_slots(e, &mut nr);
                    }
                    if let Some(e) = residual {
                        mark_combined(e, lw, &mut nl, &mut nr);
                    }
                }
                JoinStrategy::IndexNl { access, on, .. } => {
                    right_pruned = false; // the probe side is read through its own cursor
                    let kp = match access {
                        Access::Pk(kp) | Access::Index(_, kp) => Some(kp),
                        Access::Seq => None,
                    };
                    if let Some(kp) = kp {
                        for e in kp.eq.iter() {
                            mark_slots(e, &mut nl);
                        }
                    }
                    if let Some(e) = on {
                        let mut dummy = vec![false; right.schema.len()];
                        mark_combined(e, lw, &mut nl, &mut dummy);
                    }
                }
            }
            prune_columns(left, &nl);
            if right_pruned {
                prune_columns(right, &nr);
            }
        }
    }
}

// ---------------------------------------------------------------- planner

pub struct Planner<'a> {
    pub cat: &'a Catalog,
    /// subqueries lowered while planning this statement
    pub subs: std::cell::RefCell<Vec<SubPlan>>,
    /// cheap row-count estimates for tables without ANALYZE statistics
    pub hints: std::collections::HashMap<String, f64>,
    /// CTEs in scope, innermost last: (name, placeholder table)
    ctes: std::cell::RefCell<Vec<(String, Arc<TableDef>)>>,
    /// placeholder tables of CTEs and FROM-subqueries by their synthetic name
    virt: std::cell::RefCell<std::collections::HashMap<String, Arc<TableDef>>>,
    /// views already expanded in this statement (a view named twice is computed once)
    views: std::cell::RefCell<std::collections::HashMap<String, Arc<TableDef>>>,
    view_depth: std::cell::Cell<usize>,
    /// schemas of the enclosing SELECTs while a subquery is being planned (innermost last)
    outer: std::cell::RefCell<Vec<Vec<ColRef>>>,
    /// per subquery being planned: the enclosing-query columns it reads (see `OUTER_BASE`)
    corr: std::cell::RefCell<Vec<Vec<Expr>>>,
}

struct Resolved {
    exprs: Vec<Expr>,
    names: Vec<String>,
    visible: usize,
    order_keys: Vec<(usize, bool)>,
}

impl<'a> Planner<'a> {
    pub fn new(cat: &'a Catalog) -> Self {
        Planner { cat, subs: std::cell::RefCell::new(Vec::new()), hints: std::collections::HashMap::new(), ctes: Default::default(), virt: Default::default(), views: Default::default(), view_depth: Default::default(), outer: Default::default(), corr: Default::default() }
    }

    pub fn with_hints(mut self, hints: &std::collections::HashMap<String, f64>) -> Self {
        self.hints = hints.clone();
        self
    }

    pub fn rows_of(&self, t: &TableDef) -> f64 {
        match self.cat.stats_of(&t.name) {
            Some(s) => s.rows as f64,
            // tiny tables are treated as default-sized so a plan prepared early stays sensible as the table grows
            None => self.hints.get(&t.name.to_ascii_lowercase()).copied().unwrap_or(DEFAULT_ROWS).max(DEFAULT_ROWS),
        }
        .max(1.0)
    }

    /// Rough cost of producing the rows of a scan.
    fn scan_cost(&self, p: &Plan) -> f64 {
        match &p.node {
            Node::Scan { table, access, .. } => match access {
                Access::Seq => self.rows_of(table),
                Access::Pk(_) => 6.0 + p.est * 1.1,
                Access::Index(..) => 6.0 + p.est * 3.0,
            },
            _ => p.est,
        }
    }

    /// Scan of one table with `where_` (already bound to the table's schema) pushed down.
    pub fn plan_scan(&self, t: &Arc<TableDef>, alias: &str, where_: Option<Expr>) -> Plan {
        let mut conj = Vec::new();
        if let Some(w) = &where_ {
            split_and(w, &mut conj);
        }
        let total = self.rows_of(t);
        let choice = choose_access(self.cat, t, &conj, total);
        let mut est = choice.est;
        if where_.is_some() && matches!(choice.access, Access::Seq) {
            est = (total * 0.33).max(1.0);
        }
        // Conjuncts that the chosen key range already enforces need no per-row check, unless a
        // bound could not be applied exactly at run time (type coercion): then `recheck` runs too.
        let (filter, recheck) = match &choice.access {
            Access::Seq => (where_, None),
            Access::Pk(kp) => split_consumed(&conj, &t.pk, kp),
            Access::Index(idx, kp) => split_consumed(&conj, &idx.columns, kp),
        };
        Plan {
            node: Node::Scan { table: t.clone(), alias: alias.to_string(), access: choice.access, filter, recheck, needed: None },
            schema: table_schema(t, alias),
            est,
        }
    }

    /// Plan a SELECT (possibly a compound) together with every subquery it contains.
    pub fn plan_select(&self, sel: &Select) -> Result<Planned> {
        let mut p = self.plan_select_inner(sel)?;
        p.subs = self.subs.take();
        Ok(p)
    }

    fn plan_select_inner(&self, sel: &Select) -> Result<Planned> {
        let mark = self.ctes.borrow().len();
        let r = self.plan_select_scoped(sel);
        self.ctes.borrow_mut().truncate(mark);
        r
    }

    fn plan_select_scoped(&self, sel: &Select) -> Result<Planned> {
        for c in &sel.ctes {
            if select_refs_table(&c.select, &c.name) {
                let def = self.plan_recursive_cte(c, sel)?;
                self.ctes.borrow_mut().push((c.name.clone(), def));
                continue;
            }
            let p = self.plan_select_inner(&c.select)?;
            let def = self.make_virtual(p, &c.cols)?;
            self.ctes.borrow_mut().push((c.name.clone(), def));
        }
        if sel.compound.is_empty() {
            self.plan_select_simple(sel)
        } else {
            self.plan_compound(sel)
        }
    }

    /// `name AS (anchor UNION [ALL] step)` where `step` reads `name`: planned as an anchor plus a
    /// step plan whose scans of the CTE read the previous round's rows (see `resolve_subs`).
    fn plan_recursive_cte(&self, c: &Cte, outer: &Select) -> Result<Arc<TableDef>> {
        let s = &c.select;
        let n = s.compound.len();
        if n == 0 || select_refs_table(&Select { compound: Vec::new(), ..s.clone() }, &c.name) || s.compound[..n - 1].iter().any(|(_, x)| select_refs_table(x, &c.name)) {
            return Err(Error::Sql(format!("recursive reference to {} must be in the last part of a UNION / UNION ALL", c.name)));
        }
        if !matches!(s.compound[n - 1].0, SetOp::Union | SetOp::UnionAll) {
            return Err(Error::Sql("a recursive CTE must be combined with UNION or UNION ALL".into()));
        }
        if !s.order_by.is_empty() || s.offset.is_some() {
            return Err(Error::Sql("ORDER BY / OFFSET in a recursive CTE is not supported".into()));
        }
        let distinct = s.compound.iter().any(|(op, _)| *op == SetOp::Union);
        let mut anchor = s.clone();
        anchor.compound.truncate(n - 1);
        anchor.ctes.clear();
        anchor.limit = None;
        let step_sel = &s.compound[n - 1].1;
        let anchor_p = self.plan_select_inner(&anchor)?;
        if !c.cols.is_empty() && c.cols.len() != anchor_p.names.len() {
            return Err(Error::Sql(format!("table {} has {} values for {} columns", c.name, anchor_p.names.len(), c.cols.len())));
        }
        let names: Vec<String> = if c.cols.is_empty() { anchor_p.names.clone() } else { c.cols.clone() };
        let mk = |name: String| {
            let columns = names.iter().map(|n| Column { name: n.clone(), ty: ColType::Integer, not_null: false, default: None, hidden: false }).collect();
            Arc::new(TableDef { name, columns, pk: Vec::new(), root: 0 })
        };
        let work_def = mk(format!("$d{}r", self.subs.borrow().len()));
        self.virt.borrow_mut().insert(work_def.name.clone(), work_def.clone());
        self.ctes.borrow_mut().push((c.name.clone(), work_def.clone()));
        let step_p = self.plan_select_inner(step_sel);
        self.ctes.borrow_mut().pop();
        let step_p = step_p?;
        if step_p.plan.schema.len() != anchor_p.plan.schema.len() {
            return Err(Error::Sql("SELECTs to the left and right of a compound operator do not have the same number of result columns".into()));
        }
        // a LIMIT inside the CTE, or an outer `SELECT .. FROM cte LIMIT n` that reads the rows unchanged, bounds the recursion
        let lit = |e: &Option<Expr>| match e {
            Some(Expr::Lit(Value::Int(k))) if *k >= 0 => Some(*k as usize),
            _ => None,
        };
        let mut cap = lit(&s.limit);
        let plain_outer = outer.from.as_ref().is_some_and(|f| f.subquery.is_none() && f.name.eq_ignore_ascii_case(&c.name))
            && outer.joins.is_empty()
            && outer.filter.is_none()
            && outer.group_by.is_empty()
            && outer.having.is_none()
            && outer.order_by.is_empty()
            && outer.compound.is_empty()
            && !outer.distinct
            && outer.windows.is_empty()
            && outer.items.iter().all(|i| match i {
                SelectItem::Expr(e, _) => !e.contains_aggregate() && {
                    let mut w = false;
                    e.walk(&mut |x| w |= matches!(x, Expr::Window(_) | Expr::Subquery(_) | Expr::Exists(_) | Expr::InSelect { .. }));
                    !w
                },
                _ => true,
            });
        if plain_outer {
            if let Some(k) = lit(&outer.limit) {
                let total = k.saturating_add(lit(&outer.offset).unwrap_or(0));
                cap = Some(cap.map_or(total, |c0| c0.min(total)));
            }
        }
        let result = mk(format!("$d{}", self.subs.borrow().len()));
        self.virt.borrow_mut().insert(result.name.clone(), result.clone());
        let rec = RecInfo { step: step_p.plan, work: work_def.name.clone(), distinct, cap };
        self.subs.borrow_mut().push(SubPlan { plan: anchor_p.plan, kind: SubKind::Table, table: result.name.clone(), corr: false, rec: Some(Box::new(rec)) });
        Ok(result)
    }

    /// Register a planned SELECT as a table-like subquery: its rows are computed once per run and
    /// replace the scans of the returned placeholder table (see `inline_tables`).
    fn make_virtual(&self, p: Planned, col_names: &[String]) -> Result<Arc<TableDef>> {
        if !col_names.is_empty() && col_names.len() != p.names.len() {
            return Err(Error::Sql(format!("table has {} columns but {} column names were given", p.names.len(), col_names.len())));
        }
        let names: Vec<String> = if col_names.is_empty() { p.names.clone() } else { col_names.to_vec() };
        let name = format!("$d{}", self.subs.borrow().len());
        let columns = names.into_iter().map(|n| Column { name: n, ty: ColType::Integer, not_null: false, default: None, hidden: false }).collect();
        let def = Arc::new(TableDef { name: name.clone(), columns, pk: Vec::new(), root: 0 });
        self.subs.borrow_mut().push(SubPlan { plan: p.plan, kind: SubKind::Table, table: name.clone(), corr: false, rec: None });
        self.virt.borrow_mut().insert(name, def.clone());
        Ok(def)
    }

    /// A table named in FROM: a CTE in scope, a FROM-subquery placeholder, or a catalog table.
    fn table_named(&self, name: &str) -> Result<Arc<TableDef>> {
        if let Some((_, d)) = self.ctes.borrow().iter().rev().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            return Ok(d.clone());
        }
        if let Some(d) = self.virt.borrow().get(name) {
            return Ok(d.clone());
        }
        let key = name.to_ascii_lowercase();
        if !self.cat.tables.contains_key(&key) {
            if let Some(v) = self.cat.views.get(&key) {
                if let Some(d) = self.views.borrow().get(&key) {
                    return Ok(d.clone());
                }
                if self.view_depth.get() >= 16 {
                    return Err(Error::Sql(format!("view {name} is nested too deeply (circular definition?)")));
                }
                let select = match crate::parser::parse_one(&v.sql)? {
                    Stmt::Select(s) => s,
                    _ => return Err(Error::Corruption(format!("view {name} does not hold a SELECT"))),
                };
                // the body is planned without the caller's CTEs in scope
                let saved = self.ctes.replace(Vec::new());
                let saved_outer = self.outer.replace(Vec::new());
                self.view_depth.set(self.view_depth.get() + 1);
                let planned = self.plan_select_inner(&select);
                self.view_depth.set(self.view_depth.get() - 1);
                *self.ctes.borrow_mut() = saved;
                *self.outer.borrow_mut() = saved_outer;
                let def = self.make_virtual(planned?, &v.cols)?;
                self.views.borrow_mut().insert(key, def.clone());
                return Ok(def);
            }
        }
        self.cat.table(name)
    }

    fn bind_derived(&self, t: &mut TableRef) -> Result<()> {
        if let Some(sub) = t.subquery.take() {
            let p = self.plan_select_inner(&sub)?;
            t.name = self.make_virtual(p, &[])?.name.clone();
        }
        Ok(())
    }

    /// Plan a subquery found in an expression. Returns its index and the enclosing-query columns it reads.
    fn push_sub(&self, sel: &Select, kind: SubKind) -> Result<(usize, Vec<Expr>)> {
        self.corr.borrow_mut().push(Vec::new());
        let planned = self.plan_select_inner(sel);
        let outer = self.corr.borrow_mut().pop().unwrap_or_default();
        let p = planned?;
        if kind != SubKind::Exists && p.plan.schema.len() != 1 {
            return Err(Error::Sql("a subquery used as a value must return exactly one column".into()));
        }
        let mut v = self.subs.borrow_mut();
        v.push(SubPlan { plan: p.plan, kind, table: String::new(), corr: !outer.is_empty(), rec: None });
        Ok((v.len() - 1, outer))
    }

    /// Replace subquery syntax inside an expression by references into the statement's subquery list.
    pub fn lower_expr(&self, e: &Expr) -> Result<Expr> {
        let mut err: Option<Error> = None;
        let out = e.map(&mut |x| match x {
            Expr::Subquery(s) => match self.push_sub(&s, SubKind::Scalar) {
                Ok((idx, outer)) if !outer.is_empty() => Expr::SubCorr { idx, outer, lhs: None, negated: false },
                Ok((i, _)) => Expr::SubScalar(i),
                Err(e) => {
                    err.get_or_insert(e);
                    Expr::Lit(Value::Null)
                }
            },
            Expr::Exists(s) => match self.push_sub(&s, SubKind::Exists) {
                Ok((idx, outer)) if !outer.is_empty() => Expr::SubCorr { idx, outer, lhs: None, negated: false },
                Ok((i, _)) => Expr::SubExists(i),
                Err(e) => {
                    err.get_or_insert(e);
                    Expr::Lit(Value::Null)
                }
            },
            Expr::InSelect { expr, select, negated } => match self.push_sub(&select, SubKind::In) {
                Ok((idx, outer)) if !outer.is_empty() => Expr::SubCorr { idx, outer, lhs: Some(expr), negated },
                Ok((idx, _)) => Expr::SubIn { expr, idx, negated },
                Err(e) => {
                    err.get_or_insert(e);
                    Expr::Lit(Value::Null)
                }
            },
            other => other,
        });
        match err {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }

    fn lower_select(&self, sel: &Select) -> Result<Select> {
        let mut s = sel.clone();
        if let Some(t) = &mut s.from {
            self.bind_derived(t)?;
        }
        for j in &mut s.joins {
            self.bind_derived(&mut j.table)?;
        }
        self.desugar_using(&mut s)?;
        // names that belong to an enclosing query become parameters of this (correlated) subquery
        let my_scope = self.scope_of(&s)?;
        let scopes = self.outer.borrow().clone();
        if !scopes.is_empty() {
            self.rewrite_outer(&mut s, &my_scope, &scopes);
        }
        self.outer.borrow_mut().push(my_scope);
        let r = self.lower_clauses(s);
        self.outer.borrow_mut().pop();
        r
    }

    /// Turn `JOIN ... USING (...)` and `NATURAL JOIN` into plain ON conditions. The shared columns
    /// appear once in `SELECT *`, and an unqualified reference to one means the left side (or
    /// `coalesce(left, right)` after a RIGHT / FULL join).
    fn desugar_using(&self, s: &mut Select) -> Result<()> {
        if !s.joins.iter().any(|j| j.natural || !j.using.is_empty()) {
            return Ok(());
        }
        let mut tabs: Vec<(String, Arc<TableDef>)> = Vec::new();
        if let Some(t) = &s.from {
            tabs.push((t.visible_name().to_string(), self.table_named(&t.name)?));
        }
        // (column, left table, right table, right/full join)
        let mut merged: Vec<(String, String, String, bool)> = Vec::new();
        for ji in 0..s.joins.len() {
            let (vis, def) = {
                let t = &s.joins[ji].table;
                (t.visible_name().to_string(), self.table_named(&t.name)?)
            };
            let j = &mut s.joins[ji];
            if j.natural || !j.using.is_empty() {
                let cols: Vec<String> = if j.natural {
                    def.columns.iter().filter(|c| !c.hidden && tabs.iter().any(|(_, d)| d.columns.iter().any(|x| !x.hidden && x.name.eq_ignore_ascii_case(&c.name)))).map(|c| c.name.clone()).collect()
                } else {
                    j.using.clone()
                };
                let mut conds = Vec::new();
                for c in &cols {
                    if !def.columns.iter().any(|x| !x.hidden && x.name.eq_ignore_ascii_case(c)) {
                        return Err(Error::Sql(format!("cannot join using column {c} - column not present in both tables")));
                    }
                    let left = tabs
                        .iter()
                        .find(|(_, d)| d.columns.iter().any(|x| !x.hidden && x.name.eq_ignore_ascii_case(c)))
                        .map(|(v, _)| v.clone())
                        .ok_or_else(|| Error::Sql(format!("cannot join using column {c} - column not present in both tables")))?;
                    conds.push(Expr::Binary(BinOp::Eq, Box::new(Expr::Column { table: Some(left.clone()), name: c.clone() }), Box::new(Expr::Column { table: Some(vis.clone()), name: c.clone() })));
                    merged.push((c.clone(), left, vis.clone(), matches!(j.kind, JoinKind::Right | JoinKind::Full)));
                }
                j.on = join_and(conds);
                if j.on.is_none() {
                    // no shared columns: a cross join (or an always-true condition for outer kinds)
                    if j.kind == JoinKind::Inner {
                        j.kind = JoinKind::Cross;
                    } else {
                        j.on = Some(Expr::Lit(Value::Int(1)));
                    }
                }
                j.using.clear();
                j.natural = false;
            }
            tabs.push((vis, def));
        }
        if merged.is_empty() {
            return Ok(());
        }
        let is_right_dup = |t: &str, c: &str| merged.iter().any(|(n, _, r, _)| r.eq_ignore_ascii_case(t) && n.eq_ignore_ascii_case(c));
        let merged_expr = |c: &str| -> Option<Expr> {
            merged.iter().find(|(n, ..)| n.eq_ignore_ascii_case(c)).map(|(n, l, r, outer)| {
                let lc = Expr::Column { table: Some(l.clone()), name: n.clone() };
                if *outer {
                    Expr::Func { name: "coalesce".into(), args: vec![lc, Expr::Column { table: Some(r.clone()), name: n.clone() }], distinct: false, star: false }
                } else {
                    lc
                }
            })
        };
        // expand * so that each shared column appears once
        let mut items = Vec::new();
        for it in std::mem::take(&mut s.items) {
            let want = |v: &str| match &it {
                SelectItem::Star => true,
                SelectItem::QualStar(q) => q.eq_ignore_ascii_case(v),
                _ => false,
            };
            if matches!(it, SelectItem::Star | SelectItem::QualStar(_)) {
                for (vis, def) in tabs.iter().filter(|(v, _)| want(v)) {
                    for c in def.columns.iter().filter(|c| !c.hidden) {
                        if is_right_dup(vis, &c.name) {
                            continue;
                        }
                        let first_of_merge = merged.iter().find(|(n, l, ..)| n.eq_ignore_ascii_case(&c.name) && l.eq_ignore_ascii_case(vis));
                        let e = match first_of_merge {
                            Some(_) => merged_expr(&c.name).unwrap(),
                            None => Expr::Column { table: Some(vis.clone()), name: c.name.clone() },
                        };
                        items.push(SelectItem::Expr(e, Some(c.name.clone())));
                    }
                }
            } else {
                items.push(it);
            }
        }
        s.items = items;
        let fix = |e: &Expr| -> Expr {
            e.map(&mut |x| match x {
                Expr::Column { table: None, name } => match merged_expr(&name) {
                    Some(m) => m,
                    None => Expr::Column { table: None, name },
                },
                other => other,
            })
        };
        for it in &mut s.items {
            if let SelectItem::Expr(e, alias) = it {
                if alias.is_none() {
                    if let Expr::Column { table: None, name } = e {
                        *alias = Some(name.clone());
                    }
                }
                *e = fix(e);
            }
        }
        for j in &mut s.joins {
            if let Some(e) = &mut j.on {
                if !matches!(e, Expr::Lit(_)) {
                    *e = fix(e);
                }
            }
        }
        if let Some(f) = &mut s.filter {
            *f = fix(f);
        }
        if let Some(h) = &mut s.having {
            *h = fix(h);
        }
        for g in &mut s.group_by {
            *g = fix(g);
        }
        for (e, _) in &mut s.order_by {
            *e = fix(e);
        }
        Ok(())
    }

    /// Lower an expression of a DML statement, whose subqueries may refer to the target table's columns.
    pub fn lower_expr_scoped(&self, e: &Expr, scope: &[ColRef]) -> Result<Expr> {
        self.outer.borrow_mut().push(scope.to_vec());
        let r = self.lower_expr(e);
        self.outer.borrow_mut().pop();
        r
    }

    /// Columns the FROM clause of `sel` provides.
    fn scope_of(&self, sel: &Select) -> Result<Vec<ColRef>> {
        let mut v = Vec::new();
        for t in sel.from.iter().chain(sel.joins.iter().map(|j| &j.table)) {
            let def = self.table_named(&t.name)?;
            v.extend(table_schema(&def, t.visible_name()));
        }
        Ok(v)
    }

    /// Make column `col`, which belongs to the enclosing query `s` levels out, available to the subquery
    /// whose correlation list is `corr[i]`: every query in between passes it down as one of its own
    /// outer values. Returns the parameter that stands for it inside that subquery.
    fn lift_outer(&self, i: usize, s: usize, col: &Expr) -> Option<Expr> {
        let entry = if i == s {
            col.clone()
        } else if i == 0 {
            return None;
        } else {
            self.lift_outer(i - 1, s, col)?
        };
        let mut st = self.corr.borrow_mut();
        let list = st.get_mut(i)?;
        let k = match list.iter().position(|c| *c == entry) {
            Some(k) => k,
            None => {
                list.push(entry);
                list.len() - 1
            }
        };
        Some(Expr::Param(OUTER_BASE + k))
    }

    fn rewrite_outer(&self, s: &mut Select, mine: &[ColRef], scopes: &[Vec<ColRef>]) {
        let resolves = |schema: &[ColRef], table: &Option<String>, name: &str| {
            schema.iter().any(|c| table.as_ref().map_or(true, |t| c.table.eq_ignore_ascii_case(t)) && c.name.eq_ignore_ascii_case(name))
        };
        let aliases: Vec<String> = s.items.iter().filter_map(|i| if let SelectItem::Expr(_, Some(a)) = i { Some(a.to_ascii_lowercase()) } else { None }).collect();
        let rewrite = |e: &Expr| -> Expr {
            e.map(&mut |x| match x {
                Expr::Column { table, name } => {
                    let local = resolves(mine, &table, &name) || (table.is_none() && aliases.contains(&name.to_ascii_lowercase()));
                    // the nearest enclosing query that has the column
                    let found = if local { None } else { (0..scopes.len()).rev().find(|&k| resolves(&scopes[k], &table, &name)) };
                    let Some(level) = found else {
                        return Expr::Column { table, name };
                    };
                    let col = Expr::Column { table, name };
                    let nlists = self.corr.borrow().len();
                    if nlists == 0 {
                        return col;
                    }
                    // one correlation list per enclosing scope, except in odd cases (views) where only the nearest scope is reachable
                    let target = if nlists == scopes.len() {
                        level
                    } else if level == scopes.len() - 1 {
                        nlists - 1
                    } else {
                        return col;
                    };
                    self.lift_outer(nlists - 1, target, &col).unwrap_or(col)
                }
                other => other,
            })
        };
        for it in &mut s.items {
            if let SelectItem::Expr(e, _) = it {
                *e = rewrite(e);
            }
        }
        for j in &mut s.joins {
            if let Some(e) = &mut j.on {
                *e = rewrite(e);
            }
        }
        if let Some(f) = &mut s.filter {
            *f = rewrite(f);
        }
        if let Some(h) = &mut s.having {
            *h = rewrite(h);
        }
        for g in &mut s.group_by {
            *g = rewrite(g);
        }
        for (e, _) in &mut s.order_by {
            *e = rewrite(e);
        }
    }

    fn lower_clauses(&self, mut s: Select) -> Result<Select> {
        for it in &mut s.items {
            if let SelectItem::Expr(e, _) = it {
                *e = self.lower_expr(e)?;
            }
        }
        for j in &mut s.joins {
            if let Some(e) = &mut j.on {
                *e = self.lower_expr(e)?;
            }
        }
        if let Some(f) = &mut s.filter {
            *f = self.lower_expr(f)?;
        }
        if let Some(h) = &mut s.having {
            *h = self.lower_expr(h)?;
        }
        for g in &mut s.group_by {
            *g = self.lower_expr(g)?;
        }
        for (e, _) in &mut s.order_by {
            *e = self.lower_expr(e)?;
        }
        Ok(s)
    }

    /// `a UNION b INTERSECT c ...` with a trailing ORDER BY / LIMIT over the combined result.
    fn plan_compound(&self, sel: &Select) -> Result<Planned> {
        let mut first = sel.clone();
        first.compound.clear();
        first.order_by.clear();
        first.limit = None;
        first.offset = None;
        let p0 = self.plan_select_simple(&first)?;
        let names = p0.names.clone();
        let width = p0.plan.schema.len();
        let mut plan = p0.plan;
        for (op, s) in &sel.compound {
            let pn = self.plan_select_simple(s)?;
            if pn.plan.schema.len() != width {
                return Err(Error::Sql("SELECTs to the left and right of a compound operator do not have the same number of result columns".into()));
            }
            let est = match op {
                SetOp::UnionAll => plan.est + pn.plan.est,
                SetOp::Union => (plan.est + pn.plan.est) * 0.8,
                SetOp::Intersect => plan.est.min(pn.plan.est) * 0.5,
                SetOp::Except => plan.est * 0.7,
            };
            let schema = plan.schema.clone();
            plan = Plan { est: est.max(1.0), schema, node: Node::SetOp { left: Box::new(plan), right: Box::new(pn.plan), op: *op } };
        }
        let mut keys: Vec<(usize, bool)> = Vec::new();
        for (e, desc) in &sel.order_by {
            let slot = match e {
                Expr::Lit(Value::Int(n)) if *n >= 1 && (*n as usize) <= width => (*n - 1) as usize,
                Expr::Column { table: None, name } => names
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(name))
                    .ok_or_else(|| Error::Sql(format!("ORDER BY term does not match any column in the result set: {name}")))?,
                _ => return Err(Error::Sql("ORDER BY on a compound SELECT must name an output column or its position".into())),
            };
            keys.push((slot, *desc));
        }
        if !keys.is_empty() {
            let (est, schema) = (plan.est, plan.schema.clone());
            plan = Plan { est, schema, node: Node::Sort { input: Box::new(plan), keys } };
        }
        if sel.limit.is_some() || sel.offset.is_some() {
            let (est, schema) = (plan.est, plan.schema.clone());
            plan = Plan { est, schema, node: Node::Limit { input: Box::new(plan), limit: sel.limit.clone(), offset: sel.offset.clone() } };
        }
        let all = vec![true; plan.schema.len()];
        prune_columns(&mut plan, &all);
        Ok(Planned { plan, names, subs: Vec::new() })
    }

    fn plan_select_simple(&self, sel: &Select) -> Result<Planned> {
        // window functions next to aggregates / GROUP BY: aggregate in a derived table, window over its rows
        let raw_win = |e: &Expr| {
            let mut f = false;
            e.walk(&mut |x| f |= matches!(x, Expr::Window(_)));
            f
        };
        let item_win = sel.items.iter().any(|i| matches!(i, SelectItem::Expr(e, _) if raw_win(e))) || sel.order_by.iter().any(|(e, _)| raw_win(e));
        let agg_here = sel.items.iter().any(|i| matches!(i, SelectItem::Expr(e, _) if e.contains_aggregate()))
            || sel.having.as_ref().is_some_and(|h| h.contains_aggregate())
            || sel.order_by.iter().any(|(e, _)| e.contains_aggregate())
            || !sel.group_by.is_empty()
            || sel.having.is_some();
        if item_win && agg_here {
            let rewritten = windows_over_groups(sel)?;
            return self.plan_select_simple(&rewritten);
        }
        let mut lowered = self.lower_select(sel)?;
        let mut from_plan = self.plan_from(&lowered)?;
        let mut in_schema = from_plan.schema.clone();

        let any_agg = lowered.items.iter().any(|i| matches!(i, SelectItem::Expr(e, _) if e.contains_aggregate()))
            || lowered.having.as_ref().is_some_and(|h| h.contains_aggregate())
            || lowered.order_by.iter().any(|(e, _)| e.contains_aggregate());
        let is_agg = any_agg || !lowered.group_by.is_empty() || lowered.having.is_some();

        // window functions: computed by one operator below the projection
        let has_win = |e: &Expr| {
            let mut f = false;
            e.walk(&mut |x| f |= matches!(x, Expr::Window(_)));
            f
        };
        if lowered.filter.iter().chain(lowered.having.iter()).chain(lowered.group_by.iter()).any(has_win) || lowered.joins.iter().filter_map(|j| j.on.as_ref()).any(has_win) {
            return Err(Error::Sql("misuse of window function: not allowed in WHERE, GROUP BY, HAVING or ON".into()));
        }
        let item_win = lowered.items.iter().any(|i| matches!(i, SelectItem::Expr(e, _) if has_win(e))) || lowered.order_by.iter().any(|(e, _)| has_win(e));
        if item_win {
            if is_agg {
                return Err(Error::Sql("window functions cannot be combined with aggregates or GROUP BY in the same query level (use a subquery)".into()));
            }
            self.apply_windows(&mut lowered, &mut from_plan, &mut in_schema)?;
        }
        let sel = &lowered;

        if !is_agg {
            let r = self.resolve(sel, &in_schema, &mut |e| bind(e, &in_schema))?;
            return self.assemble(sel, from_plan, r);
        }

        // ---- aggregate query
        if sel.items.iter().any(|i| !matches!(i, SelectItem::Expr(..))) {
            return Err(Error::Sql("SELECT * is not supported together with aggregates / GROUP BY".into()));
        }
        // GROUP BY may name output positions or aliases
        let mut groups: Vec<Expr> = Vec::new();
        for g in &sel.group_by {
            if g.contains_aggregate() {
                return Err(Error::Sql("aggregate functions are not allowed in the GROUP BY clause".into()));
            }
            let raw: Expr = match g {
                Expr::Lit(Value::Int(n)) => match sel.items.get((*n - 1).max(0) as usize) {
                    Some(SelectItem::Expr(e, _)) if *n >= 1 => e.clone(),
                    _ => return Err(Error::Sql(format!("GROUP BY term out of range - should be between 1 and {}", sel.items.len()))),
                },
                Expr::Column { table: None, name } if bind(g, &in_schema).is_err() => {
                    match sel.items.iter().find_map(|i| match i {
                        SelectItem::Expr(e, Some(a)) if a.eq_ignore_ascii_case(name) => Some(e.clone()),
                        _ => None,
                    }) {
                        Some(e) => e,
                        None => return Err(Error::Sql(format!("no such column: {name}"))),
                    }
                }
                other => other.clone(),
            };
            if raw.contains_aggregate() {
                return Err(Error::Sql("aggregate functions are not allowed in the GROUP BY clause".into()));
            }
            groups.push(bind(&raw, &in_schema)?);
        }
        let mut aggs: Vec<AggSpec> = Vec::new();
        let ng = groups.len();
        let r = {
            let mut rw = |e: &Expr| rewrite_agg(e, &in_schema, &groups, &mut aggs);
            self.resolve(sel, &in_schema, &mut rw)?
        };
        let having = match &sel.having {
            Some(h) => Some(rewrite_agg(h, &in_schema, &groups, &mut aggs)?),
            None => None,
        };
        let mut schema: Vec<ColRef> = groups.iter().enumerate().map(|(i, g)| ColRef { table: String::new(), name: fmt_expr(g, &in_schema), hidden: false }.tap_name(i)).collect();
        for a in &aggs {
            let arg = a.arg.as_ref().map(|x| fmt_expr(x, &in_schema)).unwrap_or_else(|| "*".into());
            schema.push(ColRef { table: String::new(), name: format!("{}({}{})", a.func, if a.distinct { "DISTINCT " } else { "" }, arg), hidden: false });
        }
        let est = if ng == 0 { 1.0 } else { (from_plan.est / 2.0).max(1.0) };
        let mut plan = Plan { est, schema, node: Node::Aggregate { input: Box::new(from_plan), groups, aggs } };
        if let Some(h) = having {
            plan = Plan { est: (plan.est * 0.5).max(1.0), schema: plan.schema.clone(), node: Node::Filter { input: Box::new(plan), pred: h } };
        }
        self.assemble(sel, plan, r)
    }

    /// Replace window calls in the SELECT list and ORDER BY by hidden columns `$wN`, and put an
    /// operator that computes them on top of the FROM plan.
    fn apply_windows(&self, sel: &mut Select, plan: &mut Plan, in_schema: &mut Vec<ColRef>) -> Result<()> {
        let base = in_schema.clone();
        let sel_windows = sel.windows.clone();
        let mut werr: Option<Error> = None;
        let mut found: Vec<WindowCall> = Vec::new();
        {
            let mut sub = |e: &Expr| -> Expr {
                e.map(&mut |x| match x {
                    Expr::Window(w) => {
                        match resolve_window(*w, &sel_windows) {
                            Ok(w) => found.push(w),
                            Err(e) => {
                                werr.get_or_insert(e);
                                found.push(WindowCall { name: String::new(), args: vec![], star: false, base: None, partition: vec![], order: vec![], frame: None });
                            }
                        }
                        Expr::Column { table: None, name: format!("$w{}", found.len() - 1) }
                    }
                    other => other,
                })
            };
            for item in sel.items.iter_mut() {
                if let SelectItem::Expr(e, alias) = item {
                    if alias.is_none() {
                        if let Expr::Window(w) = e {
                            *alias = Some(fmt_window(w, &[]));
                        }
                    }
                    *e = sub(e);
                }
            }
            for (e, _) in sel.order_by.iter_mut() {
                *e = sub(e);
            }
        }
        if let Some(e) = werr {
            return Err(e);
        }
        let mut specs: Vec<WinSpec> = Vec::new();
        for w in &found {
            let nested = |e: &Expr| {
                let mut f = false;
                e.walk(&mut |x| f |= matches!(x, Expr::Window(_)));
                f
            };
            if w.args.iter().chain(w.partition.iter()).chain(w.order.iter().map(|(e, _)| e)).any(nested) {
                return Err(Error::Sql("window function calls cannot be nested".into()));
            }
            let bind_all = |v: &[Expr]| -> Result<Vec<Expr>> { v.iter().map(|e| bind(e, &base)).collect() };
            let mut order = Vec::new();
            for (e, d) in &w.order {
                order.push((bind(e, &base)?, *d));
            }
            let frame = match &w.frame {
                Some(fr) => {
                    let mut err = None;
                    let nf = fr.map_bounds(&mut |x| match bind(x, &base) {
                        Ok(v) => v,
                        Err(e) => {
                            err.get_or_insert(e);
                            x.clone()
                        }
                    });
                    if let Some(e) = err {
                        return Err(e);
                    }
                    Some(nf)
                }
                None => None,
            };
            let spec = WinSpec { name: w.name.clone(), args: bind_all(&w.args)?, star: w.star, partition: bind_all(&w.partition)?, order, frame };
            validate_window(&spec)?;
            specs.push(spec);
        }
        let mut schema = base;
        for k in 0..specs.len() {
            schema.push(ColRef { table: String::new(), name: format!("$w{k}"), hidden: true });
        }
        let inner = std::mem::replace(plan, Plan { node: Node::OneRow, schema: vec![], est: 1.0 });
        *plan = Plan { est: inner.est, schema: schema.clone(), node: Node::Window { input: Box::new(inner), specs } };
        *in_schema = schema;
        Ok(())
    }

    // ------------------------------------------------------------ FROM / WHERE / joins

    fn plan_from(&self, sel: &Select) -> Result<Plan> {
        if sel.from.is_none() {
            let mut plan = Plan { node: Node::OneRow, schema: vec![], est: 1.0 };
            if let Some(f) = &sel.filter {
                if f.contains_aggregate() {
                    return Err(Error::Sql("aggregate functions are not allowed in the WHERE clause".into()));
                }
                let pred = bind(f, &[])?;
                plan = Plan { est: 0.5, schema: vec![], node: Node::Filter { input: Box::new(plan), pred } };
            }
            return Ok(plan);
        }
        let n = 1 + sel.joins.len();
        let identity: Vec<usize> = (0..n).collect();
        let (base_plan, base_cost) = self.plan_from_order(sel, &identity)?;
        // Inner/cross joins of up to four tables: try every join order and keep a clearly cheaper one.
        let reorderable = (2..=4).contains(&n) && sel.joins.iter().all(|j| !matches!(j.kind, JoinKind::Left | JoinKind::Right | JoinKind::Full));
        if !reorderable {
            return Ok(base_plan);
        }
        let mut best: Option<(Vec<usize>, Plan, f64)> = None;
        let mut cur_best = base_cost;
        for perm in permutations(n) {
            if perm == identity {
                continue;
            }
            if let Ok((p, c)) = self.plan_from_order(sel, &perm) {
                if c < cur_best * 0.8 {
                    cur_best = c;
                    best = Some((perm, p, c));
                }
            }
        }
        let Some((perm, plan, _)) = best else { return Ok(base_plan) };
        // put the columns back in FROM-clause order so `SELECT *` and name resolution are unaffected
        let mut tables: Vec<(Arc<TableDef>, String)> = Vec::new();
        tables.push((self.table_named(&sel.from.as_ref().unwrap().name)?, sel.from.as_ref().unwrap().visible_name().to_string()));
        for j in &sel.joins {
            tables.push((self.table_named(&j.table.name)?, j.table.visible_name().to_string()));
        }
        let mut offset_in_perm = vec![0usize; n];
        let mut acc = 0;
        for &o in &perm {
            offset_in_perm[o] = acc;
            acc += tables[o].0.columns.len();
        }
        let mut exprs = Vec::new();
        let mut schema = Vec::new();
        for (o, (t, alias)) in tables.iter().enumerate() {
            for c in 0..t.columns.len() {
                exprs.push(Expr::Slot(offset_in_perm[o] + c));
            }
            schema.extend(table_schema(t, alias));
        }
        Ok(Plan { est: plan.est, schema, node: Node::Project { input: Box::new(plan), exprs } })
    }

    fn plan_from_order(&self, sel: &Select, order: &[usize]) -> Result<(Plan, f64)> {
        let Some(from) = &sel.from else { unreachable!("plan_from handles SELECT without FROM") };
        // tables and combined schema
        let mut tabs: Vec<Tab> = Vec::new();
        let mut schema: Vec<ColRef> = Vec::new();
        let add = |tr: &TableRef, kind: JoinKind, tabs: &mut Vec<Tab>, schema: &mut Vec<ColRef>| -> Result<()> {
            let t = self.table_named(&tr.name)?;
            let alias = tr.visible_name().to_string();
            if tabs.iter().any(|x| x.alias.eq_ignore_ascii_case(&alias)) {
                return Err(Error::Sql(format!("ambiguous table name or alias: {alias}")));
            }
            let offset = schema.len();
            schema.extend(table_schema(&t, &alias));
            tabs.push(Tab { table: t, alias, offset, kind });
            Ok(())
        };
        let all: Vec<(&TableRef, JoinKind, Option<&Expr>)> = std::iter::once((from, JoinKind::Inner, None)).chain(sel.joins.iter().map(|j| (&j.table, j.kind, j.on.as_ref()))).collect();
        let identity = order.iter().enumerate().all(|(p, &o)| p == o);
        // With a RIGHT or FULL join in the chain no filter is pushed below a join: WHERE terms run after
        // all joins and ON terms stay at their own join, which is always correct.
        let outer_rf = all.iter().any(|(_, k, _)| matches!(k, JoinKind::Right | JoinKind::Full));
        for (pos, &o) in order.iter().enumerate() {
            let kind = if pos == 0 || !identity { JoinKind::Inner } else { all[o].1 };
            add(all[o].0, kind, &mut tabs, &mut schema)?;
        }
        let n = tabs.len();
        let pos_of = |o: usize| order.iter().position(|&x| x == o).unwrap();
        let width = |i: usize| tabs[i].table.columns.len();

        // conjunct pools
        let mut where_conj: Vec<Expr> = Vec::new();
        if let Some(f) = &sel.filter {
            if f.contains_aggregate() {
                return Err(Error::Sql("aggregate functions are not allowed in the WHERE clause".into()));
            }
            split_and(&bind(f, &schema)?, &mut where_conj);
        }
        let mut pushed: Vec<Vec<Expr>> = vec![Vec::new(); n]; // single-table filters, in combined-slot numbering
        let mut join_conj: Vec<Vec<Expr>> = vec![Vec::new(); n]; // conditions evaluated at join i
        let mut post: Vec<Vec<Expr>> = vec![Vec::new(); n]; // filters applied right after join i
        let mut final_filters: Vec<Expr> = Vec::new();

        let place = |c: Expr, from_where: bool, tabs: &[Tab], pushed: &mut Vec<Vec<Expr>>, join_conj: &mut Vec<Vec<Expr>>, post: &mut Vec<Vec<Expr>>, fin: &mut Vec<Expr>| {
            let r = tables_of(tabs, &c);
            match r.len() {
                0 => fin.push(c),
                1 => {
                    let t = r[0];
                    if t == 0 || tabs[t].kind != JoinKind::Left {
                        pushed[t].push(c);
                    } else if from_where {
                        post[t].push(c);
                    } else {
                        join_conj[t].push(c);
                    }
                }
                _ => {
                    let m = *r.last().unwrap();
                    if tabs[m].kind == JoinKind::Left {
                        if from_where {
                            post[m].push(c);
                        } else {
                            join_conj[m].push(c);
                        }
                    } else {
                        join_conj[m].push(c);
                    }
                }
            }
        };
        for c in where_conj {
            if outer_rf {
                final_filters.push(c);
            } else {
                place(c, true, &tabs, &mut pushed, &mut join_conj, &mut post, &mut final_filters);
            }
        }
        let mut left_on: Vec<Vec<Expr>> = vec![Vec::new(); n];
        for o in 1..n {
            let (_, jkind, on_opt) = all[o];
            let i = pos_of(o);
            if let Some(on) = on_opt {
                if on.contains_aggregate() {
                    return Err(Error::Sql("aggregate functions are not allowed in the ON clause".into()));
                }
                let scope = if identity { tabs[i].offset + width(i) } else { schema.len() };
                let bound = bind(on, &schema[..scope])?;
                let mut parts = Vec::new();
                split_and(&bound, &mut parts);
                for c in parts {
                    if jkind == JoinKind::Left && identity {
                        let r = tables_of(&tabs, &c);
                        if r == vec![i] {
                            pushed[i].push(c); // right-only ON term filters the right input
                        } else {
                            left_on[i].push(c);
                        }
                    } else if matches!(jkind, JoinKind::Right | JoinKind::Full) {
                        left_on[i].push(c);
                    } else if outer_rf {
                        join_conj[i].push(c);
                    } else {
                        place(c, false, &tabs, &mut pushed, &mut join_conj, &mut post, &mut final_filters);
                    }
                }
            }
        }

        // build the left-deep tree
        let scan_of = |i: usize, pushed: &Vec<Vec<Expr>>| -> Plan {
            let shifted: Vec<Expr> = pushed[i].iter().map(|c| shift_slots(c, -(tabs[i].offset as isize))).collect();
            self.plan_scan(&tabs[i].table, &tabs[i].alias, join_and(shifted))
        };
        let mut plan = scan_of(0, &pushed);
        let mut cost = self.scan_cost(&plan);
        for i in 1..n {
            let right = scan_of(i, &pushed);
            let kind = tabs[i].kind;
            let conds: Vec<Expr> = if matches!(kind, JoinKind::Left | JoinKind::Right | JoinKind::Full) { left_on[i].clone() } else { join_conj[i].clone() };
            let off = tabs[i].offset;
            let rw = width(i);
            // equi pairs: (left expr over [0,off), right column of table i)
            let mut pairs: Vec<(Expr, Expr)> = Vec::new(); // (left expr, right expr rebased)
            let mut residual: Vec<Expr> = Vec::new();
            for c in &conds {
                let mut taken = false;
                if let Expr::Binary(BinOp::Eq, a, b) = c {
                    let (ta, tb) = (tables_of(&tabs, a), tables_of(&tabs, b));
                    let only_left = |t: &Vec<usize>| !t.is_empty() && t.iter().all(|&x| x < i);
                    let only_right = |t: &Vec<usize>| !t.is_empty() && t.iter().all(|&x| x == i);
                    if only_left(&ta) && only_right(&tb) {
                        pairs.push(((**a).clone(), shift_slots(b, -(off as isize))));
                        taken = true;
                    } else if only_left(&tb) && only_right(&ta) {
                        pairs.push(((**b).clone(), shift_slots(a, -(off as isize))));
                        taken = true;
                    }
                }
                if !taken {
                    residual.push(c.clone());
                }
            }
            let on_all = join_and(conds.clone());
            let est_l = plan.est;
            let est_r = right.est;
            let total_r = self.rows_of(&tabs[i].table);
            let mut strat = JoinStrategy::Nested { on: on_all.clone() };
            let mut est = (est_l * est_r).max(1.0);
            let mut join_cost = est_l * est_r + self.scan_cost(&right);
            if !pairs.is_empty() {
                est = est_l.max(est_r).max(1.0);
                let rkeys: Vec<Expr> = pairs.iter().map(|p| p.1.clone()).collect();
                let lkeys: Vec<Expr> = pairs.iter().map(|p| p.0.clone()).collect();
                let rscan = self.scan_cost(&right);
                let hash_cost = est_l + rscan + est_r;
                // index nested loop: every key must be a plain right column
                let col_pairs: Vec<(Expr, usize)> = pairs.iter().filter_map(|(l, r)| if let Expr::Slot(c) = r { Some((l.clone(), *c)) } else { None }).collect();
                join_cost = hash_cost;
                let mut chosen = JoinStrategy::Hash { lkeys, rkeys, residual: join_and(residual.clone()), build_left: false };
                if let Some((access, matches, _)) = join_access(self.cat, &tabs[i].table, &col_pairs, total_r).filter(|_| !matches!(kind, JoinKind::Right | JoinKind::Full)) {
                    // calibrated against a measured 100k x 1M join: probing the index cost about 4x the hash join
                    let nl_cost = est_l * (12.0 + 8.0 * matches);
                    if nl_cost < hash_cost {
                        join_cost = nl_cost;
                        let right_filter = join_and(pushed[i].iter().map(|c| shift_slots(c, -(off as isize))).collect());
                        chosen = JoinStrategy::IndexNl { table: tabs[i].table.clone(), access, right_filter, on: on_all.clone() };
                    }
                }
                // an inner hash join may build on the smaller input
                if let JoinStrategy::Hash { build_left, .. } = &mut chosen {
                    if matches!(kind, JoinKind::Inner | JoinKind::Cross) && est_l < est_r {
                        *build_left = true;
                    }
                }
                strat = chosen;
            }
            let mut sch = plan.schema.clone();
            sch.extend(right.schema.iter().cloned());
            let _ = rw;
            cost += join_cost;
            plan = Plan { est, schema: sch, node: Node::Join { left: Box::new(plan), right: Box::new(right), kind, strat } };
            if !post[i].is_empty() {
                let pred = join_and(post[i].clone()).unwrap();
                plan = Plan { est: (plan.est * 0.5).max(1.0), schema: plan.schema.clone(), node: Node::Filter { input: Box::new(plan), pred } };
            }
        }
        if let Some(pred) = join_and(final_filters) {
            plan = Plan { est: (plan.est * 0.5).max(1.0), schema: plan.schema.clone(), node: Node::Filter { input: Box::new(plan), pred } };
        }
        Ok((plan, cost))
    }

    // ------------------------------------------------------------ select list / ORDER BY

    fn resolve(&self, sel: &Select, in_schema: &[ColRef], binder: &mut dyn FnMut(&Expr) -> Result<Expr>) -> Result<Resolved> {
        let mut exprs: Vec<Expr> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for item in &sel.items {
            match item {
                SelectItem::Star => {
                    if in_schema.is_empty() {
                        return Err(Error::Sql("no tables specified".into()));
                    }
                    for (i, c) in in_schema.iter().enumerate() {
                        if !c.hidden {
                            exprs.push(Expr::Slot(i));
                            names.push(c.name.clone());
                        }
                    }
                }
                SelectItem::QualStar(t) => {
                    let mut any = false;
                    for (i, c) in in_schema.iter().enumerate() {
                        if c.table.eq_ignore_ascii_case(t) && !c.hidden {
                            exprs.push(Expr::Slot(i));
                            names.push(c.name.clone());
                            any = true;
                        }
                    }
                    if !any {
                        return Err(Error::Sql(format!("no such table: {t}")));
                    }
                }
                SelectItem::Expr(e, alias) => {
                    let b = binder(e)?;
                    names.push(match (alias, e) {
                        (Some(a), _) => a.clone(),
                        (None, Expr::Column { name, .. }) => name.clone(),
                        (None, other) => fmt_expr(other, &[]),
                    });
                    exprs.push(b);
                }
            }
        }
        let visible = exprs.len();
        let mut order_keys: Vec<(usize, bool)> = Vec::new();
        for (oe, desc) in &sel.order_by {
            let slot = match oe {
                Expr::Lit(Value::Int(n)) => {
                    if *n < 1 || *n as usize > visible {
                        return Err(Error::Sql(format!("ORDER BY term out of range - should be between 1 and {visible}")));
                    }
                    (*n - 1) as usize
                }
                Expr::Column { table: None, name } if names.iter().any(|n| n.eq_ignore_ascii_case(name)) => names.iter().position(|n| n.eq_ignore_ascii_case(name)).unwrap(),
                other => {
                    let b = binder(other)?;
                    match exprs.iter().position(|x| *x == b) {
                        Some(p) => p,
                        None => {
                            if sel.distinct {
                                return Err(Error::Sql("for SELECT DISTINCT, ORDER BY expressions must appear in select list".into()));
                            }
                            exprs.push(b);
                            exprs.len() - 1
                        }
                    }
                }
            };
            order_keys.push((slot, *desc));
        }
        Ok(Resolved { exprs, names, visible, order_keys })
    }

    fn assemble(&self, sel: &Select, input: Plan, r: Resolved) -> Result<Planned> {
        let Resolved { exprs, names, visible, order_keys } = r;
        let proj_schema: Vec<ColRef> = exprs
            .iter()
            .enumerate()
            .map(|(i, _)| ColRef { table: String::new(), name: names.get(i).cloned().unwrap_or_else(|| format!("_order{i}")), hidden: i >= visible })
            .collect();
        let mut plan = Plan { est: input.est, schema: proj_schema, node: Node::Project { input: Box::new(input), exprs } };
        if sel.distinct {
            plan = Plan { est: plan.est * 0.5, schema: plan.schema.clone(), node: Node::Distinct { input: Box::new(plan) } };
        }
        if !order_keys.is_empty() {
            plan = Plan { est: plan.est, schema: plan.schema.clone(), node: Node::Sort { input: Box::new(plan), keys: order_keys } };
        }
        if sel.limit.is_some() || sel.offset.is_some() {
            if let Some(l) = &sel.limit {
                if !is_constant(l) {
                    return Err(Error::Sql("LIMIT must be a constant expression".into()));
                }
            }
            plan = Plan { est: plan.est.min(1e9), schema: plan.schema.clone(), node: Node::Limit { input: Box::new(plan), limit: sel.limit.clone(), offset: sel.offset.clone() } };
        }
        if plan.schema.len() > visible {
            let schema: Vec<ColRef> = plan.schema[..visible].to_vec();
            let exprs = (0..visible).map(Expr::Slot).collect();
            plan = Plan { est: plan.est, schema, node: Node::Project { input: Box::new(plan), exprs } };
        }
        let mut plan = plan;
        let all = vec![true; plan.schema.len()];
        prune_columns(&mut plan, &all);
        Ok(Planned { plan, names: names[..visible].to_vec(), subs: Vec::new() })
    }
}

trait TapName {
    fn tap_name(self, i: usize) -> Self;
}
impl TapName for ColRef {
    fn tap_name(mut self, i: usize) -> Self {
        if self.name.is_empty() {
            self.name = format!("group{i}");
        }
        self
    }
}

/// Rewrite an expression of an aggregate query so it only refers to the aggregate node's output:
/// group expressions become `Slot(i)`, aggregate calls become `Slot(ngroups + j)`.
fn rewrite_agg(e: &Expr, in_schema: &[ColRef], groups: &[Expr], aggs: &mut Vec<AggSpec>) -> Result<Expr> {
    if e.is_aggregate_call() {
        let Expr::Func { name, args, distinct, star } = e else { unreachable!() };
        if args.iter().any(|a| a.contains_aggregate()) {
            return Err(Error::Sql("misuse of aggregate function: aggregates cannot be nested".into()));
        }
        if *distinct && name != "count" && name != "sum" && name != "avg" && name != "min" && name != "max" {
            return Err(Error::Sql(format!("DISTINCT is not supported for {name}")));
        }
        let arg = if *star { None } else { Some(bind(&args[0], in_schema)?) };
        let spec = AggSpec { func: name.clone(), arg, distinct: *distinct };
        let idx = match aggs.iter().position(|a| *a == spec) {
            Some(i) => i,
            None => {
                aggs.push(spec);
                aggs.len() - 1
            }
        };
        return Ok(Expr::Slot(groups.len() + idx));
    }
    if !e.contains_aggregate() {
        if let Ok(b) = bind(e, in_schema) {
            if let Some(i) = groups.iter().position(|g| *g == b) {
                return Ok(Expr::Slot(i));
            }
        }
    }
    match e {
        Expr::Column { table, name } => Err(Error::Sql(format!(
            "column {}{name} must appear in the GROUP BY clause or be used in an aggregate function",
            table.as_ref().map(|t| format!("{t}.")).unwrap_or_default()
        ))),
        Expr::Slot(_) | Expr::Lit(_) | Expr::Param(_) => Ok(e.clone()),
        other => other.try_map_children(&mut |c| rewrite_agg(c, in_schema, groups, aggs)),
    }
}

// ---------------------------------------------------------------- EXPLAIN

fn key_desc(cols: &[usize], t: &TableDef, kp: &KeyPlan, schema: &[ColRef]) -> String {
    let mut parts = Vec::new();
    for (i, e) in kp.eq.iter().enumerate() {
        parts.push(format!("{}={}", t.columns[cols[i]].name, fmt_expr(e, schema)));
    }
    let next = kp.eq.len();
    if next < cols.len() {
        let cn = &t.columns[cols[next]].name;
        if let Some((e, inc)) = &kp.lo {
            parts.push(format!("{cn}{}{}", if *inc { ">=" } else { ">" }, fmt_expr(e, schema)));
        }
        if let Some((e, inc)) = &kp.hi {
            parts.push(format!("{cn}{}{}", if *inc { "<=" } else { "<" }, fmt_expr(e, schema)));
        }
    }
    parts.join(" AND ")
}

pub fn explain(p: &Plan, depth: usize, out: &mut Vec<String>) {
    let pad = "  ".repeat(depth);
    let est = format!(" (~{} rows)", p.est.round() as u64);
    match &p.node {
        Node::OneRow => out.push(format!("{pad}ONE ROW")),
        Node::Values { rows } => out.push(format!("{pad}SUBQUERY RESULT ({} rows){est}", rows.len())),
        Node::Window { input, specs } => {
            let names: Vec<String> = specs.iter().map(|s| s.name.clone()).collect();
            out.push(format!("{pad}WINDOW [{}]{est}", names.join(", ")));
            explain(input, depth + 1, out);
        }
        Node::Scan { table, alias, access, filter, needed, .. } => {
            let name = if table.name.starts_with('$') {
                format!("subquery result AS {alias}")
            } else if alias.eq_ignore_ascii_case(&table.name) {
                table.name.clone()
            } else {
                format!("{} AS {alias}", table.name)
            };
            let line = match access {
                Access::Seq => format!("SCAN {name}"),
                Access::Pk(kp) => format!("SEARCH {name} USING PRIMARY KEY ({})", key_desc(&table.pk, table, kp, &[])),
                Access::Index(idx, kp) => format!("SEARCH {name} USING INDEX {} ({})", idx.name, key_desc(&idx.columns, table, kp, &[])),
            };
            let cols = match needed {
                Some(n) => format!(" [reads {} of {} columns]", n.iter().filter(|x| **x).count(), n.len()),
                None => String::new(),
            };
            out.push(format!("{pad}{line}{est}{cols}"));
            if let Some(f) = filter {
                out.push(format!("{pad}  filter: {}", fmt_expr(f, &p.schema)));
            }
        }
        Node::Filter { input, pred } => {
            out.push(format!("{pad}FILTER {}{est}", fmt_expr(pred, &input.schema)));
            explain(input, depth + 1, out);
        }
        Node::Project { input, exprs } => {
            let cols: Vec<String> = exprs.iter().map(|e| fmt_expr(e, &input.schema)).collect();
            out.push(format!("{pad}PROJECT {}", cols.join(", ")));
            explain(input, depth + 1, out);
        }
        Node::Sort { input, keys } => {
            let ks: Vec<String> = keys.iter().map(|(i, d)| format!("{}{}", input.schema[*i].name, if *d { " DESC" } else { "" })).collect();
            out.push(format!("{pad}SORT BY {}{est}", ks.join(", ")));
            explain(input, depth + 1, out);
        }
        Node::Limit { input, limit, offset } => {
            let l = limit.as_ref().map(|e| fmt_expr(e, &[])).unwrap_or_else(|| "-".into());
            let o = offset.as_ref().map(|e| format!(" OFFSET {}", fmt_expr(e, &[]))).unwrap_or_default();
            out.push(format!("{pad}LIMIT {l}{o}"));
            explain(input, depth + 1, out);
        }
        Node::Distinct { input } => {
            out.push(format!("{pad}DISTINCT"));
            explain(input, depth + 1, out);
        }
        Node::SetOp { left, right, op } => {
            let name = match op {
                SetOp::UnionAll => "UNION ALL",
                SetOp::Union => "UNION",
                SetOp::Intersect => "INTERSECT",
                SetOp::Except => "EXCEPT",
            };
            out.push(format!("{pad}{name}{est}"));
            explain(left, depth + 1, out);
            explain(right, depth + 1, out);
        }
        Node::Aggregate { input, groups, aggs } => {
            let g: Vec<String> = groups.iter().map(|e| fmt_expr(e, &input.schema)).collect();
            let a: Vec<String> = aggs.iter().map(|s| format!("{}({}{})", s.func, if s.distinct { "DISTINCT " } else { "" }, s.arg.as_ref().map(|e| fmt_expr(e, &input.schema)).unwrap_or_else(|| "*".into()))).collect();
            out.push(format!("{pad}AGGREGATE (hash) group by [{}] compute [{}]{est}", g.join(", "), a.join(", ")));
            explain(input, depth + 1, out);
        }
        Node::Join { left, right, kind, strat } => {
            let k = match kind {
                JoinKind::Inner => "INNER",
                JoinKind::Left => "LEFT",
                JoinKind::Right => "RIGHT",
                JoinKind::Full => "FULL",
                JoinKind::Cross => "CROSS",
            };
            match strat {
                JoinStrategy::Nested { on } => {
                    out.push(format!("{pad}NESTED LOOP {k} JOIN{}{est}", on.as_ref().map(|e| format!(" ON {}", fmt_expr(e, &p.schema))).unwrap_or_default()));
                    explain(left, depth + 1, out);
                    explain(right, depth + 1, out);
                }
                JoinStrategy::Hash { lkeys, rkeys, build_left, .. } => {
                    let ks: Vec<String> = lkeys.iter().zip(rkeys.iter()).map(|(l, r)| format!("{} = {}", fmt_expr(l, &left.schema), fmt_expr(r, &right.schema))).collect();
                    out.push(format!("{pad}HASH {k} JOIN ON {} (build {}){est}", ks.join(" AND "), if *build_left { "left" } else { "right" }));
                    explain(left, depth + 1, out);
                    explain(right, depth + 1, out);
                }
                JoinStrategy::IndexNl { table, access, .. } => {
                    let how = match access {
                        Access::Pk(kp) => format!("PRIMARY KEY ({})", key_desc(&table.pk, table, kp, &left.schema)),
                        Access::Index(idx, kp) => format!("INDEX {} ({})", idx.name, key_desc(&idx.columns, table, kp, &left.schema)),
                        Access::Seq => "SCAN".into(),
                    };
                    out.push(format!("{pad}INDEX NESTED LOOP {k} JOIN: probe {} USING {how}{est}", table.name));
                    explain(left, depth + 1, out);
                }
            }
        }
    }
}

/// Rewrite every expression stored anywhere in a plan.
pub fn map_plan_exprs(plan: &mut Plan, f: &mut dyn FnMut(&Expr) -> Expr) {
    fn kp(k: &mut KeyPlan, f: &mut dyn FnMut(&Expr) -> Expr) {
        for e in k.eq.iter_mut() {
            *e = f(e);
        }
        if let Some((e, _)) = &mut k.lo {
            *e = f(e);
        }
        if let Some((e, _)) = &mut k.hi {
            *e = f(e);
        }
    }
    fn opt(e: &mut Option<Expr>, f: &mut dyn FnMut(&Expr) -> Expr) {
        if let Some(x) = e {
            *x = f(x);
        }
    }
    match &mut plan.node {
        Node::OneRow | Node::Values { .. } => {}
        Node::Window { input, specs } => {
            for s in specs.iter_mut() {
                for e in s.args.iter_mut().chain(s.partition.iter_mut()) {
                    *e = f(e);
                }
                for (e, _) in s.order.iter_mut() {
                    *e = f(e);
                }
            }
            map_plan_exprs(input, f);
        }
        Node::Scan { access, filter, recheck, .. } => {
            match access {
                Access::Pk(k) | Access::Index(_, k) => kp(k, f),
                Access::Seq => {}
            }
            opt(filter, f);
            opt(recheck, f);
        }
        Node::Filter { input, pred } => {
            *pred = f(pred);
            map_plan_exprs(input, f);
        }
        Node::Project { input, exprs } => {
            for e in exprs.iter_mut() {
                *e = f(e);
            }
            map_plan_exprs(input, f);
        }
        Node::Sort { input, .. } | Node::Distinct { input } => map_plan_exprs(input, f),
        Node::Limit { input, limit, offset } => {
            opt(limit, f);
            opt(offset, f);
            map_plan_exprs(input, f);
        }
        Node::Aggregate { input, groups, aggs } => {
            for e in groups.iter_mut() {
                *e = f(e);
            }
            for a in aggs.iter_mut() {
                opt(&mut a.arg, f);
            }
            map_plan_exprs(input, f);
        }
        Node::SetOp { left, right, .. } => {
            map_plan_exprs(left, f);
            map_plan_exprs(right, f);
        }
        Node::Join { left, right, strat, .. } => {
            match strat {
                JoinStrategy::Nested { on } => opt(on, f),
                JoinStrategy::Hash { lkeys, rkeys, residual, .. } => {
                    for e in lkeys.iter_mut().chain(rkeys.iter_mut()) {
                        *e = f(e);
                    }
                    opt(residual, f);
                }
                JoinStrategy::IndexNl { access, right_filter, on, .. } => {
                    match access {
                        Access::Pk(k) | Access::Index(_, k) => kp(k, f),
                        Access::Seq => {}
                    }
                    opt(right_filter, f);
                    opt(on, f);
                }
            }
            map_plan_exprs(left, f);
            map_plan_exprs(right, f);
        }
    }
}

/// Replace scans of CTE / FROM-subquery placeholder tables by their computed rows.
pub fn inline_tables(plan: &mut Plan, rows: &std::collections::HashMap<String, Arc<Vec<Vec<Value>>>>) {
    if let Node::Scan { table, filter, recheck, .. } = &plan.node {
        if let Some(r) = rows.get(&table.name) {
            let values = Plan { node: Node::Values { rows: r.clone() }, schema: plan.schema.clone(), est: (r.len() as f64).max(1.0) };
            let pred = join_and(filter.iter().chain(recheck.iter()).cloned().collect());
            *plan = match pred {
                Some(p) => Plan { est: plan.est, schema: plan.schema.clone(), node: Node::Filter { input: Box::new(values), pred: p } },
                None => values,
            };
        }
        return;
    }
    match &mut plan.node {
        Node::OneRow | Node::Values { .. } | Node::Scan { .. } => {}
        Node::Filter { input, .. } | Node::Project { input, .. } | Node::Sort { input, .. } | Node::Limit { input, .. } | Node::Distinct { input } | Node::Aggregate { input, .. } | Node::Window { input, .. } => inline_tables(input, rows),
        Node::SetOp { left, right, .. } | Node::Join { left, right, .. } => {
            inline_tables(left, rows);
            inline_tables(right, rows);
        }
    }
}

/// Does the SELECT (any part of a compound, FROM items and FROM-subqueries) read the table `name`?
fn select_refs_table(sel: &Select, name: &str) -> bool {
    let tref = |t: &TableRef| match &t.subquery {
        Some(s) => select_refs_table(s, name),
        None => t.name.eq_ignore_ascii_case(name),
    };
    sel.from.iter().chain(sel.joins.iter().map(|j| &j.table)).any(tref) || sel.compound.iter().any(|(_, s)| select_refs_table(s, name))
}

/// Replace group expressions and aggregate calls by columns of the derived table that computes them.
fn subst_groups(e: &Expr, groups: &[Expr], aggs: &mut Vec<Expr>) -> Result<Expr> {
    if let Some(i) = groups.iter().position(|g| g == e) {
        return Ok(Expr::Column { table: None, name: format!("$g{i}") });
    }
    if e.is_aggregate_call() {
        if let Expr::Func { args, .. } = e {
            if args.iter().any(|a| a.contains_aggregate()) {
                return Err(Error::Sql("misuse of aggregate function: aggregates cannot be nested".into()));
            }
        }
        let j = match aggs.iter().position(|a| a == e) {
            Some(j) => j,
            None => {
                aggs.push(e.clone());
                aggs.len() - 1
            }
        };
        return Ok(Expr::Column { table: None, name: format!("$a{j}") });
    }
    match e {
        Expr::Column { .. } | Expr::Lit(_) | Expr::Param(_) | Expr::Slot(_) => Ok(e.clone()),
        other => other.try_map_children(&mut |c| subst_groups(c, groups, aggs)),
    }
}

/// `SELECT ..window.. FROM t GROUP BY g` becomes
/// `SELECT ..window.. FROM (SELECT g AS $g0, SUM(x) AS $a0 FROM t GROUP BY g)`.
fn windows_over_groups(sel: &Select) -> Result<Select> {
    if sel.items.iter().any(|i| !matches!(i, SelectItem::Expr(..))) {
        return Err(Error::Sql("SELECT * is not supported together with aggregates / GROUP BY".into()));
    }
    let item_expr = |k: usize| match sel.items.get(k) {
        Some(SelectItem::Expr(e, _)) => Some(e.clone()),
        _ => None,
    };
    let mut groups: Vec<Expr> = Vec::new();
    for g in &sel.group_by {
        let e = match g {
            Expr::Lit(Value::Int(n)) if *n >= 1 => item_expr(*n as usize - 1).ok_or_else(|| Error::Sql(format!("GROUP BY term out of range - should be between 1 and {}", sel.items.len())))?,
            Expr::Column { table: None, name } => sel
                .items
                .iter()
                .find_map(|i| match i {
                    SelectItem::Expr(e, Some(a)) if a.eq_ignore_ascii_case(name) && !matches!(e, Expr::Column { name: n, .. } if n.eq_ignore_ascii_case(name)) => Some(e.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| g.clone()),
            other => other.clone(),
        };
        if e.contains_aggregate() {
            return Err(Error::Sql("aggregate functions are not allowed in the GROUP BY clause".into()));
        }
        let mut has_win = false;
        e.walk(&mut |x| has_win |= matches!(x, Expr::Window(_)));
        if has_win {
            return Err(Error::Sql("misuse of window function: not allowed in GROUP BY".into()));
        }
        if !groups.contains(&e) {
            groups.push(e);
        }
    }
    let mut aggs: Vec<Expr> = Vec::new();
    let mut outer = sel.clone();
    for it in outer.items.iter_mut() {
        if let SelectItem::Expr(e, alias) = it {
            if alias.is_none() {
                *alias = Some(match &*e {
                    Expr::Column { name, .. } => name.clone(),
                    other => fmt_expr(other, &[]),
                });
            }
            *e = subst_groups(e, &groups, &mut aggs)?;
        }
    }
    for (e, _) in outer.order_by.iter_mut() {
        *e = subst_groups(e, &groups, &mut aggs)?;
    }
    for w in outer.windows.iter_mut() {
        for e in w.partition.iter_mut() {
            *e = subst_groups(e, &groups, &mut aggs)?;
        }
        for (e, _) in w.order.iter_mut() {
            *e = subst_groups(e, &groups, &mut aggs)?;
        }
    }
    let mut inner_items: Vec<SelectItem> = groups.iter().enumerate().map(|(i, g)| SelectItem::Expr(g.clone(), Some(format!("$g{i}")))).collect();
    inner_items.extend(aggs.iter().enumerate().map(|(j, a)| SelectItem::Expr(a.clone(), Some(format!("$a{j}")))));
    if inner_items.is_empty() {
        inner_items.push(SelectItem::Expr(Expr::Lit(Value::Int(1)), Some("$one".into())));
    }
    let inner = Select { items: inner_items, from: sel.from.clone(), joins: sel.joins.clone(), filter: sel.filter.clone(), group_by: groups, having: sel.having.clone(), ..Default::default() };
    outer.from = Some(TableRef { name: String::new(), alias: Some("$g".into()), subquery: Some(Box::new(inner)) });
    outer.joins.clear();
    outer.filter = None;
    outer.group_by.clear();
    outer.having = None;
    Ok(outer)
}

/// Fill in a window call from the named window it refers to (`OVER w`, `OVER (w ORDER BY ...)`).
fn resolve_window(mut w: WindowCall, defs: &[WindowDef]) -> Result<WindowCall> {
    let mut depth = 0;
    let mut next = w.base.take();
    while let Some(name) = next {
        depth += 1;
        if depth > 16 {
            return Err(Error::Sql("circular window definition".into()));
        }
        let d = defs.iter().find(|d| d.name.eq_ignore_ascii_case(&name)).ok_or_else(|| Error::Sql(format!("no such window: {name}")))?;
        if !d.partition.is_empty() {
            if !w.partition.is_empty() {
                return Err(Error::Sql(format!("cannot override PARTITION BY clause of window {name}")));
            }
            w.partition = d.partition.clone();
        }
        if !d.order.is_empty() {
            if !w.order.is_empty() {
                return Err(Error::Sql(format!("cannot override ORDER BY clause of window {name}")));
            }
            w.order = d.order.clone();
        }
        if d.frame.is_some() {
            if w.frame.is_some() {
                return Err(Error::Sql(format!("cannot override frame specification of window {name}")));
            }
            w.frame = d.frame.clone();
        }
        next = d.base.clone();
    }
    Ok(w)
}

fn validate_window(s: &WinSpec) -> Result<()> {
    if let Some(fr) = &s.frame {
        if fr.unit == FrameUnit::Range && s.order.len() != 1 && fr.bound_exprs().next().is_some() {
            return Err(Error::Sql("a RANGE frame with an offset needs exactly one ORDER BY term".into()));
        }
        if fr.unit == FrameUnit::Groups && s.order.is_empty() {
            return Err(Error::Sql("GROUPS frames need an ORDER BY".into()));
        }
    }
    let n = s.args.len();
    let ok = match s.name.as_str() {
        "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist" => n == 0 && !s.star,
        "ntile" | "first_value" | "last_value" => n == 1 && !s.star,
        "nth_value" => n == 2 && !s.star,
        "lag" | "lead" => (1..=3).contains(&n) && !s.star,
        "count" => s.star || n == 1,
        "sum" | "avg" | "min" | "max" => n == 1 && !s.star,
        other => return Err(Error::Sql(format!("no such window function: {other}"))),
    };
    if ok {
        Ok(())
    } else {
        Err(Error::Sql(format!("wrong number of arguments to window function {}()", s.name)))
    }
}
