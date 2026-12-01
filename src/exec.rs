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

    /// Like `next`, but writes the row into `out`, reusing its allocation. Returns false at the end.
    /// Operators on the hot path override this; the rest fall back to `next`.
    fn next_into(&mut self, cx: &Cx, out: &mut Row) -> Result<bool> {
        match self.next(cx)? {
            Some(r) => {
                *out = r;
                Ok(true)
            }
            None => Ok(false),
        }
    }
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
        let mut row = Vec::with_capacity(self.table.columns.len());
        Ok(if self.next_into(cx, &mut row)? { Some(row) } else { None })
    }

    fn next_into(&mut self, cx: &Cx, row: &mut Row) -> Result<bool> {
        if self.cursor.is_none() {
            self.exact.set(true);
            self.cursor = Some(self.open(cx)?);
        }
        let exact = self.exact.get();
        loop {
            let got = match self.cursor.as_mut().unwrap() {
                Cursor::Table(c) => c.next_into_lazy(cx.pager, row)?,
                Cursor::Index(c) => {
                    let mut pager = cx.pager.lock().unwrap();
                    match c.next(&mut pager)? {
                        Some((_, r)) => {
                            *row = r;
                            true
                        }
                        None => false,
                    }
                }
                Cursor::Empty => false,
            };
            if !got {
                return Ok(false);
            }
            if let Some(f) = &self.filter {
                if eval(f, row, cx.params)?.truth() != Some(true) {
                    continue;
                }
            }
            if !exact {
                if let Some(f) = &self.recheck {
                    if eval(f, row, cx.params)?.truth() != Some(true) {
                        continue;
                    }
                }
            }
            return Ok(true);
        }
    }
}

struct ValuesOp {
    rows: Arc<Vec<Row>>,
    pos: usize,
}
impl Op for ValuesOp {
    fn next(&mut self, _: &Cx) -> Result<Option<Row>> {
        let r = self.rows.get(self.pos).cloned();
        self.pos += 1;
        Ok(r)
    }

    fn next_into(&mut self, _: &Cx, out: &mut Row) -> Result<bool> {
        match self.rows.get(self.pos) {
            Some(r) => {
                out.clear();
                out.extend_from_slice(r);
                self.pos += 1;
                Ok(true)
            }
            None => Ok(false),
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

    fn next_into(&mut self, cx: &Cx, out: &mut Row) -> Result<bool> {
        while self.input.next_into(cx, out)? {
            if eval(&self.pred, out, cx.params)?.truth() == Some(true) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct ProjectOp {
    input: Box<dyn Op>,
    exprs: Vec<Expr>,
    /// all expressions are plain column references
    slots: Option<Vec<usize>>,
    /// ... and each input column is used at most once, so values can be moved instead of cloned
    movable: bool,
    /// input row buffer reused across `next_into` calls
    scratch: Row,
}

impl ProjectOp {
    fn new(input: Box<dyn Op>, exprs: Vec<Expr>) -> ProjectOp {
        let slots: Option<Vec<usize>> = exprs.iter().map(|e| if let Expr::Slot(i) = e { Some(*i) } else { None }).collect();
        let movable = slots.as_ref().is_some_and(|s| {
            let mut seen = std::collections::HashSet::new();
            s.iter().all(|i| seen.insert(*i))
        });
        ProjectOp { input, exprs, slots, movable, scratch: Vec::new() }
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

    fn next_into(&mut self, cx: &Cx, out: &mut Row) -> Result<bool> {
        if !self.input.next_into(cx, &mut self.scratch)? {
            return Ok(false);
        }
        out.clear();
        if let Some(slots) = &self.slots {
            for &i in slots {
                out.push(if self.movable { std::mem::replace(&mut self.scratch[i], Value::Null) } else { self.scratch[i].clone() });
            }
        } else {
            for e in &self.exprs {
                out.push(eval(e, &self.scratch, cx.params)?);
            }
        }
        Ok(true)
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

#[derive(Clone)]
enum AggState {
    Count(i64),
    Sum { int: i64, real: f64, is_real: bool, any: bool },
    Avg { sum: f64, n: i64 },
    Min(Option<Value>),
    Max(Option<Value>),
}

#[derive(Clone)]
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
            let mut row: Row = Vec::new();
            let mut single: Option<GroupState> = None;
            while self.input.next_into(cx, &mut row)? {
                if self.groups.is_empty() {
                    // no GROUP BY: one running state, no hashing
                    let st = single.get_or_insert_with(|| new_group(Vec::new(), &self.aggs));
                    update_group(st, &self.aggs, &row, cx.params)?;
                    continue;
                }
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
            if let Some(st) = single {
                map.insert(Vec::new(), st);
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

// ---------------------------------------------------------------- window functions

struct WindowOp {
    input: Box<dyn Op>,
    specs: Vec<WinSpec>,
    out: Option<std::vec::IntoIter<Row>>,
}

impl Op for WindowOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        if self.out.is_none() {
            let mut rows = drain(self.input.as_mut(), cx)?;
            for spec in &self.specs {
                let col = window_column(spec, &rows, cx.params)?;
                for (r, v) in rows.iter_mut().zip(col) {
                    r.push(v);
                }
            }
            self.out = Some(rows.into_iter());
        }
        Ok(self.out.as_mut().unwrap().next())
    }
}

fn cmp_order_keys(a: &[Value], b: &[Value], order: &[(Expr, bool)]) -> std::cmp::Ordering {
    for (i, (_, desc)) in order.iter().enumerate() {
        let o = a[i].total_cmp(&b[i]);
        let o = if *desc { o.reverse() } else { o };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    std::cmp::Ordering::Equal
}

/// Positions `[lo, hi)` of the frame of every row of one sorted partition.
fn frame_ranges(fr: &crate::ast::Frame, spec: &WinSpec, idxs: &[usize], okeys: &[Vec<Value>], peer_start: &[usize], peer_end: &[usize], params: &[Value]) -> Result<Vec<(usize, usize)>> {
    let len = idxs.len();
    // offsets: whole numbers for ROWS / GROUPS, any non-negative number for RANGE
    let offset = |b: &crate::ast::FrameBound| -> Result<f64> {
        let e = match b {
            crate::ast::FrameBound::Preceding(e) | crate::ast::FrameBound::Following(e) => e,
            _ => return Ok(0.0),
        };
        let v = eval(e, &[], params)?;
        let x = match (&v, fr.unit) {
            (Value::Int(n), _) => *n as f64,
            (Value::Real(r), crate::ast::FrameUnit::Range) => *r,
            _ => return Err(Error::Sql("frame offset must be a non-negative integer".into())),
        };
        if x < 0.0 || x.is_nan() {
            return Err(Error::Sql("frame offset must be a non-negative integer".into()));
        }
        Ok(x)
    };
    let (so, eo) = (offset(&fr.start)?, offset(&fr.end)?);
    let mut out = Vec::with_capacity(len);
    // peer groups (for GROUPS frames)
    let mut gid = vec![0usize; len];
    let mut gstart: Vec<usize> = Vec::new();
    let mut gend: Vec<usize> = Vec::new();
    if fr.unit == crate::ast::FrameUnit::Groups {
        for j in 0..len {
            if j == 0 || peer_start[j] == j {
                gstart.push(j);
                gend.push(peer_end[j]);
            }
            gid[j] = gstart.len() - 1;
        }
    }
    // numeric sort key for RANGE with offsets (NULLs sort first ascending, last descending)
    let mut skeys: Vec<f64> = Vec::new();
    let mut knull: Vec<bool> = Vec::new();
    let has_off = fr.bound_exprs().next().is_some();
    if fr.unit == crate::ast::FrameUnit::Range && has_off {
        let desc = spec.order[0].1;
        for j in 0..len {
            let v = &okeys[idxs[j]][0];
            let (k, isnull) = match v {
                Value::Null => (if desc { f64::INFINITY } else { f64::NEG_INFINITY }, true),
                Value::Int(n) => (*n as f64, false),
                Value::Real(r) => (*r, false),
                _ => return Err(Error::Sql("a RANGE frame with an offset needs a numeric ORDER BY term".into())),
            };
            skeys.push(if isnull || !desc { k } else { -k });
            knull.push(isnull);
        }
    }
    for j in 0..len {
        let lo = match (&fr.start, fr.unit) {
            (crate::ast::FrameBound::UnboundedPreceding, _) => 0,
            (crate::ast::FrameBound::CurrentRow, crate::ast::FrameUnit::Rows) => j,
            (crate::ast::FrameBound::CurrentRow, _) => peer_start[j],
            (crate::ast::FrameBound::Preceding(_), crate::ast::FrameUnit::Rows) => j.saturating_sub(so as usize),
            (crate::ast::FrameBound::Following(_), crate::ast::FrameUnit::Rows) => (j as f64 + so).min(len as f64) as usize,
            (crate::ast::FrameBound::Preceding(_), crate::ast::FrameUnit::Groups) => gstart[gid[j].saturating_sub(so as usize)],
            (crate::ast::FrameBound::Following(_), crate::ast::FrameUnit::Groups) => {
                let g = gid[j] as f64 + so;
                if g >= gstart.len() as f64 {
                    len
                } else {
                    gstart[g as usize]
                }
            }
            (crate::ast::FrameBound::Preceding(_), crate::ast::FrameUnit::Range) | (crate::ast::FrameBound::Following(_), crate::ast::FrameUnit::Range) => {
                if knull[j] {
                    peer_start[j]
                } else {
                    let d = if matches!(fr.start, crate::ast::FrameBound::Preceding(_)) { -so } else { so };
                    let target = skeys[j] + d;
                    skeys.partition_point(|x| *x < target)
                }
            }
            (crate::ast::FrameBound::UnboundedFollowing, _) => len,
        };
        let hi = match (&fr.end, fr.unit) {
            (crate::ast::FrameBound::UnboundedFollowing, _) => len,
            (crate::ast::FrameBound::CurrentRow, crate::ast::FrameUnit::Rows) => j + 1,
            (crate::ast::FrameBound::CurrentRow, _) => peer_end[j] + 1,
            (crate::ast::FrameBound::Following(_), crate::ast::FrameUnit::Rows) => (j as f64 + eo + 1.0).min(len as f64) as usize,
            (crate::ast::FrameBound::Preceding(_), crate::ast::FrameUnit::Rows) => (j + 1).saturating_sub(eo as usize),
            (crate::ast::FrameBound::Following(_), crate::ast::FrameUnit::Groups) => {
                let g = gid[j] as f64 + eo;
                if g >= gstart.len() as f64 {
                    len
                } else {
                    gend[g as usize] + 1
                }
            }
            (crate::ast::FrameBound::Preceding(_), crate::ast::FrameUnit::Groups) => {
                if (gid[j] as f64) < eo {
                    0
                } else {
                    gend[gid[j] - eo as usize] + 1
                }
            }
            (crate::ast::FrameBound::Preceding(_), crate::ast::FrameUnit::Range) | (crate::ast::FrameBound::Following(_), crate::ast::FrameUnit::Range) => {
                if knull[j] {
                    peer_end[j] + 1
                } else {
                    let d = if matches!(fr.end, crate::ast::FrameBound::Preceding(_)) { -eo } else { eo };
                    let target = skeys[j] + d;
                    skeys.partition_point(|x| *x <= target)
                }
            }
            (crate::ast::FrameBound::UnboundedPreceding, _) => 0,
        };
        out.push((lo, hi));
    }
    Ok(out)
}


/// One value per input row for a window function (rows keep their input order).
fn window_column(spec: &WinSpec, rows: &[Row], params: &[Value]) -> Result<Vec<Value>> {
    let n = rows.len();
    let mut out = vec![Value::Null; n];
    // partitions, in order of first appearance
    let mut index: FxMap<Vec<u8>, usize> = FxMap::default();
    let mut parts: Vec<Vec<usize>> = Vec::new();
    let mut kb: Vec<u8> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        kb.clear();
        for e in &spec.partition {
            let v = eval_ref(e, r, params)?;
            encode_key_value_norm(&mut kb, &v);
        }
        match index.get(kb.as_slice()) {
            Some(&p) => parts[p].push(i),
            None => {
                index.insert(kb.clone(), parts.len());
                parts.push(vec![i]);
            }
        }
    }
    let ordered = !spec.order.is_empty();
    let mut okeys: Vec<Vec<Value>> = Vec::new();
    if ordered {
        for r in rows {
            let mut k = Vec::with_capacity(spec.order.len());
            for (e, _) in &spec.order {
                k.push(eval(e, r, params)?);
            }
            okeys.push(k);
        }
    }
    let agg_spec = AggSpec { func: spec.name.clone(), arg: spec.args.first().cloned(), distinct: false };
    let is_agg = matches!(spec.name.as_str(), "count" | "sum" | "avg" | "min" | "max");
    for mut idxs in parts {
        let len = idxs.len();
        if ordered {
            idxs.sort_by(|&a, &b| cmp_order_keys(&okeys[a], &okeys[b], &spec.order));
        }
        // peer groups: rows that compare equal on the ORDER BY keys (all rows when there is no ORDER BY)
        let mut peer_start = vec![0usize; len];
        for j in 1..len {
            let same = !ordered || cmp_order_keys(&okeys[idxs[j]], &okeys[idxs[j - 1]], &spec.order) == std::cmp::Ordering::Equal;
            peer_start[j] = if same { peer_start[j - 1] } else { j };
        }
        let mut peer_end = vec![len.saturating_sub(1); len];
        for j in (0..len.saturating_sub(1)).rev() {
            peer_end[j] = if peer_start[j + 1] == peer_start[j] { peer_end[j + 1] } else { j };
        }
        // explicit frame: [lo, hi) positions in the sorted partition for every row
        let frames: Option<Vec<(usize, usize)>> = match &spec.frame {
            Some(fr) => Some(frame_ranges(fr, spec, &idxs, &okeys, &peer_start, &peer_end, params)?),
            None => None,
        };
        let frame_of = |j: usize| -> (usize, usize) {
            match &frames {
                Some(f) => f[j],
                None => (0, if ordered { peer_end[j] + 1 } else { len }),
            }
        };
        if is_agg && frames.is_some() {
            let aggs = std::slice::from_ref(&agg_spec);
            let mut g = new_group(Vec::new(), aggs);
            let mut cur: Option<(usize, usize)> = None;
            for j in 0..len {
                let (lo, hi) = frame_of(j);
                let v = if lo >= hi {
                    finish_group(new_group(Vec::new(), aggs)).swap_remove(0)
                } else {
                    match cur {
                        Some((clo, chi)) if clo == lo && hi >= chi => {
                            for &i in &idxs[chi..hi] {
                                update_group(&mut g, aggs, &rows[i], params)?;
                            }
                        }
                        _ => {
                            g = new_group(Vec::new(), aggs);
                            for &i in &idxs[lo..hi] {
                                update_group(&mut g, aggs, &rows[i], params)?;
                            }
                        }
                    }
                    cur = Some((lo, hi));
                    finish_group(g.clone()).swap_remove(0)
                };
                out[idxs[j]] = v;
            }
            continue;
        }
        if is_agg {
            let aggs = std::slice::from_ref(&agg_spec);
            if !ordered {
                let mut g = new_group(Vec::new(), aggs);
                for &i in &idxs {
                    update_group(&mut g, aggs, &rows[i], params)?;
                }
                let v = finish_group(g).swap_remove(0);
                for &i in &idxs {
                    out[i] = v.clone();
                }
            } else {
                // default frame: from the partition start through the last peer of the current row
                let mut g = new_group(Vec::new(), aggs);
                let mut j = 0;
                while j < len {
                    let end = peer_end[j];
                    for &i in &idxs[j..=end] {
                        update_group(&mut g, aggs, &rows[i], params)?;
                    }
                    let v = finish_group(g.clone()).swap_remove(0);
                    for &i in &idxs[j..=end] {
                        out[i] = v.clone();
                    }
                    j = end + 1;
                }
            }
            continue;
        }
        let mut dense = 0i64;
        for j in 0..len {
            let i = idxs[j];
            if j == 0 || peer_start[j] == j {
                dense += 1;
            }
            out[i] = match spec.name.as_str() {
                "row_number" => Value::Int(j as i64 + 1),
                "rank" => Value::Int(peer_start[j] as i64 + 1),
                "dense_rank" => Value::Int(dense),
                "percent_rank" => Value::Real(if len <= 1 { 0.0 } else { peer_start[j] as f64 / (len - 1) as f64 }),
                "cume_dist" => Value::Real((peer_end[j] + 1) as f64 / len as f64),
                "ntile" => {
                    let nb = match eval(&spec.args[0], &rows[i], params)? {
                        Value::Int(k) if k > 0 => k as usize,
                        _ => return Err(Error::Sql("argument of ntile must be a positive integer".into())),
                    };
                    let (base, extra) = (len / nb, len % nb);
                    let bucket = if j < extra * (base + 1) { j / (base + 1) } else { extra + (j - extra * (base + 1)) / base.max(1) };
                    Value::Int(bucket as i64 + 1)
                }
                "lag" | "lead" => {
                    let off = match spec.args.get(1) {
                        Some(e) => match eval(e, &rows[i], params)? {
                            Value::Int(k) if k >= 0 => k as usize,
                            _ => return Err(Error::Sql(format!("argument of {} must be a non-negative integer", spec.name))),
                        },
                        None => 1,
                    };
                    let target = if spec.name == "lag" { j.checked_sub(off) } else { j.checked_add(off).filter(|t| *t < len) };
                    match target {
                        Some(t) => eval(&spec.args[0], &rows[idxs[t]], params)?,
                        None => match spec.args.get(2) {
                            Some(e) => eval(e, &rows[i], params)?,
                            None => Value::Null,
                        },
                    }
                }
                "first_value" => {
                    let (lo, hi) = frame_of(j);
                    if lo < hi { eval(&spec.args[0], &rows[idxs[lo]], params)? } else { Value::Null }
                }
                "last_value" => {
                    let (lo, hi) = frame_of(j);
                    if lo < hi { eval(&spec.args[0], &rows[idxs[hi - 1]], params)? } else { Value::Null }
                }
                "nth_value" => {
                    let (lo, hi) = frame_of(j);
                    match eval(&spec.args[1], &rows[i], params)? {
                        Value::Int(k) if k >= 1 => {
                            let pos = lo + (k as usize - 1);
                            if pos < hi { eval(&spec.args[0], &rows[idxs[pos]], params)? } else { Value::Null }
                        }
                        _ => return Err(Error::Sql("argument of nth_value must be a positive integer".into())),
                    }
                }
                other => return Err(Error::Sql(format!("no such window function: {other}"))),
            };
        }
    }
    Ok(out)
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

/// How a row hashes in a join.
enum JoinKey {
    Null,
    /// a single integer-valued key (integral reals included, so 1 and 1.0 still meet)
    Int(i64),
    /// encoded bytes in the buffer
    Bytes,
}

fn join_key(buf: &mut Vec<u8>, exprs: &[Expr], row: &[Value], params: &[Value]) -> Result<JoinKey> {
    if exprs.len() == 1 {
        let v = eval_ref(&exprs[0], row, params)?;
        match &*v {
            Value::Null => return Ok(JoinKey::Null),
            Value::Int(i) => return Ok(JoinKey::Int(*i)),
            Value::Real(r) if r.fract() == 0.0 && r.abs() < 9.0e15 => return Ok(JoinKey::Int(*r as i64)),
            _ => {}
        }
    }
    Ok(if hash_key_into(buf, exprs, row, params)? { JoinKey::Bytes } else { JoinKey::Null })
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
    lwidth: usize,
    /// RIGHT / FULL: which right rows matched some left row, and the next one to check at the end
    rmatched: Vec<bool>,
    tail: usize,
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
            if matches!(self.kind, JoinKind::Right | JoinKind::Full) {
                self.rmatched = vec![false; self.rrows.as_ref().unwrap().len()];
            }
        }
        loop {
            if self.cur.is_none() {
                match self.left.next(cx)? {
                    None => {
                        if matches!(self.kind, JoinKind::Right | JoinKind::Full) {
                            let rrows = self.rrows.as_ref().unwrap();
                            while self.tail < rrows.len() {
                                let i = self.tail;
                                self.tail += 1;
                                if !self.rmatched[i] {
                                    return Ok(Some(concat(&vec![Value::Null; self.lwidth], &rrows[i])));
                                }
                            }
                        }
                        return Ok(None);
                    }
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
                let ri = self.pos;
                let r = &rrows[ri];
                self.pos += 1;
                let c = concat(l, r);
                if passes(&self.on, &c, cx.params)? {
                    self.matched = true;
                    if !self.rmatched.is_empty() {
                        self.rmatched[ri] = true;
                    }
                    return Ok(Some(c));
                }
            }
            let l = self.cur.take().unwrap();
            if matches!(self.kind, JoinKind::Left | JoinKind::Full) && !self.matched {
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
    built: Option<(Vec<Row>, FxMap<Vec<u8>, usize>, Vec<Vec<usize>>, FxMap<i64, usize>)>,
    lwidth: usize,
    /// RIGHT / FULL: which build rows matched, and the next one to check once the probe side is done
    bmatched: Vec<bool>,
    tail: usize,
    cur: Option<Row>,
    /// probe-row buffer kept between rows
    spare: Option<Row>,
    group: Option<usize>,
    kbuf: Vec<u8>,
    pos: usize,
    matched: bool,
}

impl Op for HashJoinOp {
    fn next(&mut self, cx: &Cx) -> Result<Option<Row>> {
        let mut out = Vec::new();
        Ok(if self.next_into(cx, &mut out)? { Some(out) } else { None })
    }

    fn next_into(&mut self, cx: &Cx, out: &mut Row) -> Result<bool> {
        if self.built.is_none() {
            let (rows, keys) = if self.build_left {
                (drain(self.left.as_mut(), cx)?, &self.lkeys)
            } else {
                (drain(self.right.as_mut(), cx)?, &self.rkeys)
            };
            let mut map: FxMap<Vec<u8>, usize> = FxMap::default();
            let mut imap: FxMap<i64, usize> = FxMap::with_capacity_and_hasher(rows.len().min(1 << 20), Default::default());
            let mut groups: Vec<Vec<usize>> = Vec::new();
            let mut kb: Vec<u8> = Vec::new();
            for (i, r) in rows.iter().enumerate() {
                match join_key(&mut kb, keys, r, cx.params)? {
                    JoinKey::Null => {}
                    JoinKey::Int(k) => match imap.get(&k) {
                        Some(&g) => groups[g].push(i),
                        None => {
                            imap.insert(k, groups.len());
                            groups.push(vec![i]);
                        }
                    },
                    JoinKey::Bytes => match map.get(kb.as_slice()) {
                        Some(&g) => groups[g].push(i),
                        None => {
                            map.insert(kb.clone(), groups.len());
                            groups.push(vec![i]);
                        }
                    },
                }
            }
            if matches!(self.kind, JoinKind::Right | JoinKind::Full) {
                self.bmatched = vec![false; rows.len()];
            }
            self.built = Some((rows, map, groups, imap));
        }
        loop {
            if self.cur.is_none() {
                let mut p = self.spare.take().unwrap_or_default();
                let more = if self.build_left { self.right.next_into(cx, &mut p)? } else { self.left.next_into(cx, &mut p)? };
                if !more {
                    // probe side exhausted: RIGHT / FULL still owe the build rows nobody matched
                    if matches!(self.kind, JoinKind::Right | JoinKind::Full) {
                        let rows = &self.built.as_ref().unwrap().0;
                        while self.tail < rows.len() {
                            let i = self.tail;
                            self.tail += 1;
                            if !self.bmatched[i] {
                                out.clear();
                                out.resize(self.lwidth, Value::Null);
                                out.extend_from_slice(&rows[i]);
                                return Ok(true);
                            }
                        }
                    }
                    return Ok(false);
                }
                let keys = if self.build_left { &self.rkeys } else { &self.lkeys };
                let built = self.built.as_ref().unwrap();
                self.group = match join_key(&mut self.kbuf, keys, &p, cx.params)? {
                    JoinKey::Null => None,
                    JoinKey::Int(k) => built.3.get(&k).copied(),
                    JoinKey::Bytes => built.1.get(self.kbuf.as_slice()).copied(),
                };
                self.cur = Some(p);
                self.pos = 0;
                self.matched = false;
            }
            let (rows, _, groups, _) = self.built.as_ref().unwrap();
            let p = self.cur.as_ref().unwrap();
            let matches: &[usize] = match self.group {
                Some(g) => &groups[g],
                None => &[],
            };
            while self.pos < matches.len() {
                let bi = matches[self.pos];
                let b = &rows[bi];
                self.pos += 1;
                out.clear();
                if self.build_left {
                    out.extend_from_slice(b);
                    out.extend_from_slice(p);
                } else {
                    out.extend_from_slice(p);
                    out.extend_from_slice(b);
                }
                if passes(&self.residual, out, cx.params)? {
                    self.matched = true;
                    if !self.bmatched.is_empty() {
                        self.bmatched[bi] = true;
                    }
                    return Ok(true);
                }
            }
            let p = self.cur.take().unwrap();
            if matches!(self.kind, JoinKind::Left | JoinKind::Full) && !self.matched {
                out.clear();
                out.extend_from_slice(&p);
                out.resize(p.len() + self.rwidth, Value::Null);
                self.spare = Some(p);
                return Ok(true);
            }
            self.spare = Some(p);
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
        Node::Values { rows } => Box::new(ValuesOp { rows: rows.clone(), pos: 0 }),
        Node::Window { input, specs } => Box::new(WindowOp { input: build(input), specs: specs.clone(), out: None }),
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
                JoinStrategy::Nested { on } => Box::new(NestedLoopJoinOp { left: build(left), right: build(right), lwidth: left.schema.len(), rmatched: Vec::new(), tail: 0, rrows: None, on: on.clone(), kind: *kind, rwidth, cur: None, pos: 0, matched: false }),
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
                    lwidth: left.schema.len(),
                    bmatched: Vec::new(),
                    tail: 0,
                    cur: None,
                    spare: None,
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
    let width = plan.schema.len();
    let mut out = Vec::new();
    let mut row: Row = Vec::with_capacity(width);
    while op.next_into(cx, &mut row)? {
        out.push(std::mem::replace(&mut row, Vec::with_capacity(width)));
    }
    Ok(out)
}

#[allow(dead_code)]
fn _unused(_: &IndexDef) {}
