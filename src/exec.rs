//! Pull-based (Volcano) executor: every operator yields one row per `next` call.

use crate::catalog::{IndexDef, TableDef};
use crate::error::Result;
use crate::expr::*;
use crate::pager::Pager;
use crate::ast::JoinKind;
use crate::error::Error;
use crate::plan::*;
use crate::table::*;
use crate::value::*;
use std::ops::Bound;
use crate::sync::{FxMap, FxSet, Mu};
use std::sync::Arc;

pub type Row = Vec<Value>;

/// Execution context shared by all operators of one statement.
pub struct Cx<'a> {
    pub pager: &'a Mu<Pager>,
    pub params: &'a [Value],
    pub tx: TxCtx,
}

pub trait Op {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>>;
}

// ---------------------------------------------------------------- key ranges

enum Coerced {
    Ok(Value),
    /// value can never equal anything in a column of this type (or is NULL)
    Never,
}

fn coerce_key(v: Value, ty: ColType) -> Coerced {
    match (v, ty) {
        (Value::Null, _) => Coerced::Never,
        (Value::Int(i), ColType::Integer | ColType::Boolean) => Coerced::Ok(Value::Int(i)),
        (Value::Int(i), ColType::Real) => Coerced::Ok(Value::Real(i as f64)),
        (Value::Real(r), ColType::Real) => Coerced::Ok(Value::Real(r)),
        (Value::Real(r), ColType::Integer) if r.fract() == 0.0 && r.abs() < 9.0e18 => Coerced::Ok(Value::Int(r as i64)),
        (v @ Value::Text(_), ColType::Text) => Coerced::Ok(v),
        (v @ Value::Blob(_), ColType::Blob) => Coerced::Ok(v),
        _ => Coerced::Never,
    }
}

pub enum Bounds {
    /// nothing can match
    Empty,
    /// the bounds, and whether they enforce every key predicate exactly (no bound was dropped)
    Range(KeyBounds, bool),
}

/// Evaluate the constant key expressions and turn them into byte-string bounds.
pub fn key_bounds(types: &[ColType], kp: &KeyPlan, row: &[Value], params: &[Value]) -> Result<Bounds> {
    let mut prefix = Vec::new();
    for (i, e) in kp.eq.iter().enumerate() {
        match coerce_key(eval(e, row, params)?, types[i]) {
            Coerced::Ok(v) => encode_key_value(&mut prefix, &v),
            Coerced::Never => return Ok(Bounds::Empty),
        }
    }
    let next_ty = types.get(kp.eq.len()).copied();
    let mut exact = true;
    let mut lo_key: Option<(Vec<u8>, bool)> = None;
    let mut hi_key: Option<(Vec<u8>, bool)> = None;
    if let Some(ty) = next_ty {
        if let Some((e, inc)) = &kp.lo {
            let v = eval(e, row, params)?;
            if v.is_null() {
                return Ok(Bounds::Empty);
            }
            if let Coerced::Ok(v) = coerce_key(v, ty) {
                let mut k = prefix.clone();
                encode_key_value(&mut k, &v);
                lo_key = Some((k, *inc));
            } else {
                exact = false;
            }
        }
        if let Some((e, inc)) = &kp.hi {
            let v = eval(e, row, params)?;
            if v.is_null() {
                return Ok(Bounds::Empty);
            }
            if let Coerced::Ok(v) = coerce_key(v, ty) {
                let mut k = prefix.clone();
                encode_key_value(&mut k, &v);
                hi_key = Some((k, *inc));
            } else {
                exact = false;
            }
        }
    }
    let lo = match lo_key {
        Some((k, true)) => Bound::Included(k),
        Some((k, false)) => match prefix_successor(&k) {
            Some(s) => Bound::Included(s),
            None => return Ok(Bounds::Empty),
        },
        None => {
            if hi_key.is_some() {
                let mut k = prefix.clone();
                k.push(0x01); // skip NULLs
                Bound::Included(k)
            } else if prefix.is_empty() {
                Bound::Unbounded
            } else {
                Bound::Included(prefix.clone())
            }
        }
    };
    let hi = match hi_key {
        Some((k, false)) => Bound::Excluded(k),
        Some((k, true)) => match prefix_successor(&k) {
            Some(s) => Bound::Excluded(s),
            None => Bound::Unbounded,
        },
        None => match prefix_successor(&prefix) {
            Some(s) if !prefix.is_empty() => Bound::Excluded(s),
            _ => Bound::Unbounded,
        },
    };
    Ok(Bounds::Range((lo, hi), exact))
}

// ---------------------------------------------------------------- operators

enum Cursor {
    Table(TableCursor),
    Index(IndexCursor),
    Empty,
}

struct ScanOp {
    table: Arc<TableDef>,
    access: Access,
    filter: Option<Expr>,
    recheck: Option<Expr>,
    exact: std::cell::Cell<bool>,
    needed: Option<Arc<Vec<bool>>>,
    cursor: Option<Cursor>,
}

use crate::ast::Expr;

impl ScanOp {
    fn open(&self, cx: &Cx) -> Result<Cursor> {
        let full = (Bound::Unbounded, Bound::Unbounded);
        let mk = |b: KeyBounds| Cursor::Table(TableCursor::new(self.table.clone(), cx.tx, b).with_needed(self.needed.clone()).with_pk(false));
        Ok(match &self.access {
            Access::Seq => mk(full),
            Access::Pk(kp) => {
                let types: Vec<ColType> = self.table.pk.iter().map(|&c| self.table.columns[c].ty).collect();
                match key_bounds(&types, kp, &[], cx.params)? {
                    Bounds::Empty => Cursor::Empty,
                    Bounds::Range(b, exact) => {
                        self.exact.set(exact);
                        mk(b)
                    }
                }
            }
            Access::Index(idx, kp) => {
                let types: Vec<ColType> = idx.columns.iter().map(|&c| self.table.columns[c].ty).collect();
                match key_bounds(&types, kp, &[], cx.params)? {
                    Bounds::Empty => Cursor::Empty,
                    Bounds::Range(b, exact) => {
                        self.exact.set(exact);
                        Cursor::Index(IndexCursor::new(self.table.clone(), idx.clone(), cx.tx, b))
                    }
                }
            }
        })
    }
}

impl Op for ScanOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        if self.cursor.is_none() {
            self.exact.set(true);
            self.cursor = Some(self.open(cx)?);
        }
        let exact = self.exact.get();
        loop {
            let got = match self.cursor.as_mut().unwrap() {
                Cursor::Table(c) => c.next_lazy(cx.pager)?,
                Cursor::Index(c) => {
                    let mut pager = cx.pager.lock().unwrap();
                    c.next(&mut pager)?
                }
                Cursor::Empty => None,
            };
            let Some((_, row)) = got else { return Ok(None) };
            if let Some(f) = &self.filter {
                if eval(f, &row, cx.params)?.truth() != Some(true) {
                    continue;
                }
            }
            if !exact {
                if let Some(f) = &self.recheck {
                    if eval(f, &row, cx.params)?.truth() != Some(true) {
                        continue;
                    }
                }
            }
            return Ok(Some(row));
        }
    }
}

struct OneRowOp(bool);
impl Op for OneRowOp {
    fn next(&mut self, _: &Cx) -> Result<Option<Row>> {
        if self.0 {
            return Ok(None);
        }
        self.0 = true;
        Ok(Some(vec![]))
    }
}

struct FilterOp {
    input: Box<dyn Op>,
    pred: Expr,
}
impl Op for FilterOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        while let Some(r) = self.input.next(cx)? {
            if eval(&self.pred, &r, cx.params)?.truth() == Some(true) {
                return Ok(Some(r));
            }
        }
        Ok(None)
    }
}

struct ProjectOp {
    input: Box<dyn Op>,
    exprs: Vec<Expr>,
    /// all expressions are plain column references
    slots: Option<Vec<usize>>,
    /// ... and each input column is used at most once, so values can be moved instead of cloned
    movable: bool,
}

impl ProjectOp {
    fn new(input: Box<dyn Op>, exprs: Vec<Expr>) -> ProjectOp {
        let slots: Option<Vec<usize>> = exprs.iter().map(|e| if let Expr::Slot(i) = e { Some(*i) } else { None }).collect();
        let movable = slots.as_ref().is_some_and(|s| {
            let mut seen = std::collections::HashSet::new();
            s.iter().all(|i| seen.insert(*i))
        });
        ProjectOp { input, exprs, slots, movable }
    }
}

impl Op for ProjectOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        match self.input.next(cx)? {
            None => Ok(None),
            Some(mut r) => {
                if let Some(slots) = &self.slots {
                    let mut out = Vec::with_capacity(slots.len());
                    for &i in slots {
                        out.push(if self.movable { std::mem::replace(&mut r[i], Value::Null) } else { r[i].clone() });
                    }
                    return Ok(Some(out));
                }
                let mut out = Vec::with_capacity(self.exprs.len());
                for e in &self.exprs {
                    out.push(eval(e, &r, cx.params)?);
                }
                Ok(Some(out))
            }
        }
    }
}

struct SortOp {
    input: Box<dyn Op>,
    keys: Vec<(usize, bool)>,
    rows: Option<std::vec::IntoIter<Row>>,
}
impl Op for SortOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        if self.rows.is_none() {
            let mut all = Vec::new();
            while let Some(r) = self.input.next(cx)? {
                all.push(r);
            }
            let keys = self.keys.clone();
            all.sort_by(|a, b| {
                for &(i, desc) in &keys {
                    let o = a[i].total_cmp(&b[i]);
                    let o = if desc { o.reverse() } else { o };
                    if o != std::cmp::Ordering::Equal {
                        return o;
                    }
                }
                std::cmp::Ordering::Equal
            });
            self.rows = Some(all.into_iter());
        }
        Ok(self.rows.as_mut().unwrap().next())
    }
}

struct LimitOp {
    input: Box<dyn Op>,
    limit: Option<Expr>,
    offset: Option<Expr>,
    state: Option<(i64, i64)>, // (remaining to skip, remaining to return; <0 = unlimited)
}
impl Op for LimitOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        if self.state.is_none() {
            let lim = match &self.limit {
                Some(e) => match eval_const(e, cx.params)? {
                    Value::Null => -1,
                    v => v.as_f64().map(|f| f as i64).unwrap_or(-1),
                },
                None => -1,
            };
            let off = match &self.offset {
                Some(e) => eval_const(e, cx.params)?.as_f64().map(|f| f as i64).unwrap_or(0).max(0),
                None => 0,
            };
            self.state = Some((off, lim));
        }
        let (skip, left) = self.state.as_mut().unwrap();
        if *left == 0 {
            return Ok(None);
        }
        loop {
            match self.input.next(cx)? {
                None => return Ok(None),
                Some(r) => {
                    if *skip > 0 {
                        *skip -= 1;
                        continue;
                    }
                    if *left > 0 {
                        *left -= 1;
                    }
                    return Ok(Some(r));
                }
            }
        }
    }
}

struct DistinctOp {
    input: Box<dyn Op>,
    seen: FxSet<Vec<u8>>,
}
impl Op for DistinctOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        while let Some(r) = self.input.next(cx)? {
            let mut k = Vec::with_capacity(r.len() * 9);
            for v in &r {
                encode_key_value_norm(&mut k, v);
            }
            if self.seen.insert(k) {
                return Ok(Some(r));
            }
        }
        Ok(None)
    }
}

// ---------------------------------------------------------------- aggregation

enum AggState {
    Count(i64),
    Sum { int: i64, real: f64, is_real: bool, any: bool },
    Avg { sum: f64, n: i64 },
    Min(Option<Value>),
    Max(Option<Value>),
}

struct GroupState {
    keys: Vec<Value>,
    states: Vec<AggState>,
    seen: Vec<Option<FxSet<Vec<u8>>>>,
}

fn new_group(keys: Vec<Value>, aggs: &[AggSpec]) -> GroupState {
    let states = aggs
        .iter()
        .map(|a| match a.func.as_str() {
            "count" => AggState::Count(0),
            "sum" => AggState::Sum { int: 0, real: 0.0, is_real: false, any: false },
            "avg" => AggState::Avg { sum: 0.0, n: 0 },
            "min" => AggState::Min(None),
            _ => AggState::Max(None),
        })
        .collect();
    let seen = aggs.iter().map(|a| if a.distinct { Some(FxSet::default()) } else { None }).collect();
    GroupState { keys, states, seen }
}

fn update_group(g: &mut GroupState, aggs: &[AggSpec], row: &[Value], params: &[Value]) -> Result<()> {
    for (i, a) in aggs.iter().enumerate() {
        let v = match &a.arg {
            None => {
                if let AggState::Count(n) = &mut g.states[i] {
                    *n += 1;
                }
                continue;
            }
            Some(e) => eval_ref(e, row, params)?,
        };
        if v.is_null() {
            continue;
        }
        if let Some(set) = &mut g.seen[i] {
            if !set.insert(hash_key_one(&v)) {
                continue;
            }
        }
        match &mut g.states[i] {
            AggState::Count(n) => *n += 1,
            AggState::Sum { int, real, is_real, any } => {
                *any = true;
                let num = match &*v {
                    Value::Text(s) => parse_numeric_prefix(s),
                    Value::Blob(_) => Value::Int(0),
                    other => other.clone(),
                };
                match num {
                    Value::Int(x) if !*is_real => {
                        *int = int.checked_add(x).ok_or_else(|| Error::Sql("integer overflow".into()))?;
                    }
                    other => {
                        if !*is_real {
                            *is_real = true;
                            *real = *int as f64;
                        }
                        *real += other.as_f64().unwrap_or(0.0);
                    }
                }
            }
            AggState::Avg { sum, n } => {
                let num = match &*v {
                    Value::Text(s) => parse_numeric_prefix(s),
                    Value::Blob(_) => Value::Int(0),
                    other => other.clone(),
                };
                *sum += num.as_f64().unwrap_or(0.0);
                *n += 1;
            }
            AggState::Min(cur) => {
                if cur.as_ref().map_or(true, |c| v.total_cmp(c) == std::cmp::Ordering::Less) {
                    *cur = Some(v.into_owned());
                }
            }
            AggState::Max(cur) => {
                if cur.as_ref().map_or(true, |c| v.total_cmp(c) == std::cmp::Ordering::Greater) {
                    *cur = Some(v.into_owned());
                }
            }
        }
    }
    Ok(())
}

fn finish_group(g: GroupState) -> Row {
    let mut out = g.keys;
    for s in g.states {
        out.push(match s {
            AggState::Count(n) => Value::Int(n),
            AggState::Sum { int, real, is_real, any } => {
                if !any {
                    Value::Null
                } else if is_real {
                    Value::Real(real)
                } else {
                    Value::Int(int)
                }
            }
            AggState::Avg { sum, n } => {
                if n == 0 {
                    Value::Null
                } else {
                    Value::Real(sum / n as f64)
                }
            }
            AggState::Min(v) | AggState::Max(v) => v.unwrap_or(Value::Null),
        });
    }
    out
}

struct AggregateOp {
    input: Box<dyn Op>,
    groups: Vec<Expr>,
    aggs: Vec<AggSpec>,
    out: Option<std::vec::IntoIter<Row>>,
}

impl Op for AggregateOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        if self.out.is_none() {
            let mut map: FxMap<Vec<u8>, GroupState> = FxMap::default();
            let mut kb: Vec<u8> = Vec::new();
            while let Some(row) = self.input.next(cx)? {
                kb.clear();
                for g in &self.groups {
                    let v = eval_ref(g, &row, cx.params)?;
                    encode_key_value_norm(&mut kb, &v);
                }
                if let Some(st) = map.get_mut(kb.as_slice()) {
                    update_group(st, &self.aggs, &row, cx.params)?;
                } else {
                    let mut keys = Vec::with_capacity(self.groups.len());
                    for g in &self.groups {
                        keys.push(eval(g, &row, cx.params)?);
                    }
                    let mut st = new_group(keys, &self.aggs);
                    update_group(&mut st, &self.aggs, &row, cx.params)?;
                    map.insert(kb.clone(), st);
                }
            }
            if map.is_empty() && self.groups.is_empty() {
                map.insert(Vec::new(), new_group(Vec::new(), &self.aggs));
            }
            let mut v: Vec<(Vec<u8>, GroupState)> = map.into_iter().collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            self.out = Some(v.into_iter().map(|(_, g)| finish_group(g)).collect::<Vec<_>>().into_iter());
        }
        Ok(self.out.as_mut().unwrap().next())
    }
}

// ---------------------------------------------------------------- joins

fn hash_key_one(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    encode_key_value_norm(&mut out, v);
    out
}

/// Equality-join key; None when any component is NULL (NULL never joins).
fn hash_key_into(out: &mut Vec<u8>, exprs: &[Expr], row: &[Value], params: &[Value]) -> Result<bool> {
    out.clear();
    for e in exprs {
        let v = eval_ref(e, row, params)?;
        if v.is_null() {
            return Ok(false);
        }
        encode_key_value_norm(out, &v);
    }
    Ok(true)
}

fn concat(l: &[Value], r: &[Value]) -> Row {
    let mut o = Vec::with_capacity(l.len() + r.len());
    o.extend_from_slice(l);
    o.extend_from_slice(r);
    o
}

fn passes(pred: &Option<Expr>, row: &[Value], params: &[Value]) -> Result<bool> {
    match pred {
        None => Ok(true),
        Some(p) => Ok(eval(p, row, params)?.truth() == Some(true)),
    }
}

fn drain(op: &mut dyn Op, cx: &Cx) -> Result<Vec<Row>> {
    let mut v = Vec::new();
    while let Some(r) = op.next(cx)? {
        v.push(r);
    }
    Ok(v)
}

struct NestedLoopJoinOp {
    left: Box<dyn Op>,
    right: Box<dyn Op>,
    rrows: Option<Vec<Row>>,
    on: Option<Expr>,
    kind: JoinKind,
    rwidth: usize,
    cur: Option<Row>,
    pos: usize,
    matched: bool,
}

impl Op for NestedLoopJoinOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        if self.rrows.is_none() {
            self.rrows = Some(drain(self.right.as_mut(), cx)?);
        }
        loop {
            if self.cur.is_none() {
                match self.left.next(cx)? {
                    None => return Ok(None),
                    Some(l) => {
                        self.cur = Some(l);
                        self.pos = 0;
                        self.matched = false;
                    }
                }
            }
            let rrows = self.rrows.as_ref().unwrap();
            let l = self.cur.as_ref().unwrap();
            while self.pos < rrows.len() {
                let r = &rrows[self.pos];
                self.pos += 1;
                let c = concat(l, r);
                if passes(&self.on, &c, cx.params)? {
                    self.matched = true;
                    return Ok(Some(c));
                }
            }
            let l = self.cur.take().unwrap();
            if self.kind == JoinKind::Left && !self.matched {
                return Ok(Some(concat(&l, &vec![Value::Null; self.rwidth])));
            }
        }
    }
}

struct HashJoinOp {
    left: Box<dyn Op>,
    right: Box<dyn Op>,
    lkeys: Vec<Expr>,
    rkeys: Vec<Expr>,
    residual: Option<Expr>,
    build_left: bool,
    kind: JoinKind,
    rwidth: usize,
    built: Option<(Vec<Row>, FxMap<Vec<u8>, usize>, Vec<Vec<usize>>)>,
    cur: Option<Row>,
    group: Option<usize>,
    kbuf: Vec<u8>,
    pos: usize,
    matched: bool,
}

impl Op for HashJoinOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        if self.built.is_none() {
            let (rows, keys) = if self.build_left {
                (drain(self.left.as_mut(), cx)?, &self.lkeys)
            } else {
                (drain(self.right.as_mut(), cx)?, &self.rkeys)
            };
            let mut map: FxMap<Vec<u8>, usize> = FxMap::with_capacity_and_hasher(rows.len().min(1 << 20), Default::default());
            let mut groups: Vec<Vec<usize>> = Vec::new();
            let mut kb: Vec<u8> = Vec::new();
            for (i, r) in rows.iter().enumerate() {
                if hash_key_into(&mut kb, keys, r, cx.params)? {
                    match map.get(kb.as_slice()) {
                        Some(&g) => groups[g].push(i),
                        None => {
                            map.insert(kb.clone(), groups.len());
                            groups.push(vec![i]);
                        }
                    }
                }
            }
            self.built = Some((rows, map, groups));
        }
        loop {
            if self.cur.is_none() {
                let probe = if self.build_left { self.right.next(cx)? } else { self.left.next(cx)? };
                let Some(p) = probe else { return Ok(None) };
                let keys = if self.build_left { &self.rkeys } else { &self.lkeys };
                self.group = if hash_key_into(&mut self.kbuf, keys, &p, cx.params)? { self.built.as_ref().unwrap().1.get(self.kbuf.as_slice()).copied() } else { None };
                self.cur = Some(p);
                self.pos = 0;
                self.matched = false;
            }
            let (rows, _, groups) = self.built.as_ref().unwrap();
            let p = self.cur.as_ref().unwrap();
            let matches: &[usize] = match self.group {
                Some(g) => &groups[g],
                None => &[],
            };
            while self.pos < matches.len() {
                let b = &rows[matches[self.pos]];
                self.pos += 1;
                let c = if self.build_left { concat(b, p) } else { concat(p, b) };
                if passes(&self.residual, &c, cx.params)? {
                    self.matched = true;
                    return Ok(Some(c));
                }
            }
            let p = self.cur.take().unwrap();
            if self.kind == JoinKind::Left && !self.matched {
                return Ok(Some(concat(&p, &vec![Value::Null; self.rwidth])));
            }
        }
    }
}

struct IndexNlJoinOp {
    left: Box<dyn Op>,
    table: Arc<TableDef>,
    access: Access,
    right_filter: Option<Expr>,
    on: Option<Expr>,
    kind: JoinKind,
    rwidth: usize,
    cur: Option<Row>,
    cursor: Option<Cursor>,
    matched: bool,
}

impl Op for IndexNlJoinOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        loop {
            if self.cur.is_none() {
                let Some(l) = self.left.next(cx)? else { return Ok(None) };
                let cursor = match &self.access {
                    Access::Pk(kp) => {
                        let types: Vec<ColType> = self.table.pk.iter().map(|&c| self.table.columns[c].ty).collect();
                        match key_bounds(&types, kp, &l, cx.params)? {
                            Bounds::Empty => Cursor::Empty,
                            Bounds::Range(b, _) => Cursor::Table(TableCursor::new(self.table.clone(), cx.tx, b).with_pk(false)),
                        }
                    }
                    Access::Index(idx, kp) => {
                        let types: Vec<ColType> = idx.columns.iter().map(|&c| self.table.columns[c].ty).collect();
                        match key_bounds(&types, kp, &l, cx.params)? {
                            Bounds::Empty => Cursor::Empty,
                            Bounds::Range(b, _) => Cursor::Index(IndexCursor::new(self.table.clone(), idx.clone(), cx.tx, b)),
                        }
                    }
                    Access::Seq => Cursor::Table(TableCursor::new(self.table.clone(), cx.tx, (Bound::Unbounded, Bound::Unbounded)).with_pk(false)),
                };
                self.cursor = Some(cursor);
                self.cur = Some(l);
                self.matched = false;
            }
            loop {
                let got = match self.cursor.as_mut().unwrap() {
                    Cursor::Table(c) => c.next_lazy(cx.pager)?,
                    Cursor::Index(c) => {
                        let mut pager = cx.pager.lock().unwrap();
                        c.next(&mut pager)?
                    }
                    Cursor::Empty => None,
                };
                let Some((_, r)) = got else { break };
                if !passes(&self.right_filter, &r, cx.params)? {
                    continue;
                }
                let c = concat(self.cur.as_ref().unwrap(), &r);
                if passes(&self.on, &c, cx.params)? {
                    self.matched = true;
                    return Ok(Some(c));
                }
            }
            let l = self.cur.take().unwrap();
            self.cursor = None;
            if self.kind == JoinKind::Left && !self.matched {
                return Ok(Some(concat(&l, &vec![Value::Null; self.rwidth])));
            }
        }
    }
}

struct SetOpOp {
    left: Box<dyn Op>,
    right: Box<dyn Op>,
    op: crate::ast::SetOp,
    out: Option<std::vec::IntoIter<Row>>,
}

fn row_key(r: &[Value]) -> Vec<u8> {
    let mut k = Vec::with_capacity(r.len() * 9);
    for v in r {
        encode_key_value_norm(&mut k, v);
    }
    k
}

impl Op for SetOpOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        use crate::ast::SetOp;
        if self.out.is_none() {
            let l = drain(self.left.as_mut(), cx)?;
            let r = drain(self.right.as_mut(), cx)?;
            let mut seen: FxSet<Vec<u8>> = FxSet::default();
            let mut out: Vec<Row> = Vec::new();
            match self.op {
                SetOp::UnionAll => {
                    out = l;
                    out.extend(r);
                }
                SetOp::Union => {
                    for row in l.into_iter().chain(r) {
                        if seen.insert(row_key(&row)) {
                            out.push(row);
                        }
                    }
                }
                SetOp::Intersect | SetOp::Except => {
                    let rs: FxSet<Vec<u8>> = r.iter().map(|x| row_key(x)).collect();
                    let keep_if_present = self.op == SetOp::Intersect;
                    for row in l {
                        let k = row_key(&row);
                        if rs.contains(&k) == keep_if_present && seen.insert(k) {
                            out.push(row);
                        }
                    }
                }
            }
            self.out = Some(out.into_iter());
        }
        Ok(self.out.as_mut().unwrap().next())
    }
}

pub fn build(plan: &Plan) -> Box<dyn Op> {
    match &plan.node {
        Node::OneRow => Box::new(OneRowOp(false)),
        Node::Scan { table, access, filter, recheck, needed, .. } => Box::new(ScanOp { table: table.clone(), access: access.clone(), filter: filter.clone(), recheck: recheck.clone(), exact: std::cell::Cell::new(true), needed: needed.clone(), cursor: None }),
        Node::Filter { input, pred } => Box::new(FilterOp { input: build(input), pred: pred.clone() }),
        Node::Project { input, exprs } => Box::new(ProjectOp::new(build(input), exprs.clone())),
        Node::Sort { input, keys } => Box::new(SortOp { input: build(input), keys: keys.clone(), rows: None }),
        Node::Limit { input, limit, offset } => Box::new(LimitOp { input: build(input), limit: limit.clone(), offset: offset.clone(), state: None }),
        Node::Distinct { input } => Box::new(DistinctOp { input: build(input), seen: FxSet::default() }),
        Node::SetOp { left, right, op } => Box::new(SetOpOp { left: build(left), right: build(right), op: *op, out: None }),
        Node::Aggregate { input, groups, aggs } => Box::new(AggregateOp { input: build(input), groups: groups.clone(), aggs: aggs.clone(), out: None }),
        Node::Join { left, right, kind, strat } => {
            let rwidth = right.schema.len();
            match strat {
                JoinStrategy::Nested { on } => Box::new(NestedLoopJoinOp { left: build(left), right: build(right), rrows: None, on: on.clone(), kind: *kind, rwidth, cur: None, pos: 0, matched: false }),
                JoinStrategy::Hash { lkeys, rkeys, residual, build_left } => Box::new(HashJoinOp {
                    left: build(left),
                    right: build(right),
                    lkeys: lkeys.clone(),
                    rkeys: rkeys.clone(),
                    residual: residual.clone(),
                    build_left: *build_left,
                    kind: *kind,
                    rwidth,
                    built: None,
                    cur: None,
                    group: None,
                    kbuf: Vec::new(),
                    pos: 0,
                    matched: false,
                }),
                JoinStrategy::IndexNl { table, access, right_filter, on } => Box::new(IndexNlJoinOp {
                    left: build(left),
                    table: table.clone(),
                    access: access.clone(),
                    right_filter: right_filter.clone(),
                    on: on.clone(),
                    kind: *kind,
                    rwidth,
                    cur: None,
                    cursor: None,
                    matched: false,
                }),
            }
        }
    }
}

pub fn run(plan: &Plan, cx: &Cx) -> Result<Vec<Row>> {
    let mut op = build(plan);
    let mut out = Vec::new();
    while let Some(r) = op.next(cx)? {
        out.push(r);
    }
    Ok(out)
}

#[allow(dead_code)]
fn _unused(_: &IndexDef) {}
