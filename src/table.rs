//! Versioned row storage on top of the B+ tree (snapshot isolation by multi-versioning).
//!
//! Table tree entry:  key = enc(primary key) ++ BE(!xmin)   value = [flags][row]
//!   * every write adds a new version entry; newer versions sort first (larger xmin -> smaller !xmin)
//!   * a delete is a tombstone version (flags bit 0)
//!   * a version is visible to a transaction when xmin <= snapshot, or xmin is its own id
//! Index tree entry:  key = enc(index columns) ++ enc(primary key)   value = enc(primary key)
//!   * an entry is "live" for a snapshot when the visible row of that primary key
//!     recomputes to exactly the same entry key (so stale entries are harmless)

use crate::btree::BTree;
use crate::catalog::{IndexDef, TableDef};
use crate::error::{Error, Result};
use crate::pager::Pager;
use crate::value::*;
use std::collections::VecDeque;
use std::ops::Bound;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct TxCtx {
    pub snap: u64,
    pub txid: Option<u64>,
}

impl TxCtx {
    pub fn sees(&self, xmin: u64) -> bool {
        xmin <= self.snap || self.txid == Some(xmin)
    }
}

pub const SUFFIX: usize = 8;
const FLAG_TOMBSTONE: u8 = 1;

pub fn version_key(pk: &[u8], xmin: u64) -> Vec<u8> {
    let mut k = Vec::with_capacity(pk.len() + SUFFIX);
    k.extend_from_slice(pk);
    k.extend_from_slice(&(!xmin).to_be_bytes());
    k
}

pub fn split_key(key: &[u8]) -> (&[u8], u64) {
    let (pk, suf) = key.split_at(key.len() - SUFFIX);
    (pk, !u64::from_be_bytes(suf.try_into().unwrap()))
}

#[derive(Clone, Debug)]
pub struct RowVersion {
    pub xmin: u64,
    pub tombstone: bool,
    pub row: Vec<Value>,
}

/// Value of column `i` in a stored row that predates it (see ALTER TABLE ADD COLUMN): its DEFAULT.
fn default_of(t: &TableDef, i: usize) -> Value {
    t.columns[i].default.clone().unwrap_or(Value::Null)
}

fn decode_version(key: &[u8], val: &[u8], t: &TableDef) -> Result<RowVersion> {
    let (_, xmin) = split_key(key);
    let flags = *val.first().ok_or_else(|| Error::Corruption("empty row value".into()))?;
    let tombstone = flags & FLAG_TOMBSTONE != 0;
    let mut row = Vec::new();
    if !tombstone {
        decode_row_with(&val[1..], t.columns.len(), None, &mut row, &|i| default_of(t, i))?;
    }
    Ok(RowVersion { xmin, tombstone, row })
}

fn encode_version(row: Option<&[Value]>) -> Vec<u8> {
    match row {
        Some(r) => {
            let mut v = Vec::with_capacity(32);
            v.push(0);
            encode_row(&mut v, r);
            v
        }
        None => vec![FLAG_TOMBSTONE],
    }
}

/// Newest version of a primary key (any visibility).
pub fn latest(pager: &mut Pager, t: &TableDef, pk: &[u8]) -> Result<Option<RowVersion>> {
    let tree = BTree::open(t.root);
    let mut end = pk.to_vec();
    end.extend_from_slice(&[0xFF; SUFFIX]);
    let mut found: Option<RowVersion> = None;
    tree.range_visit(pager, Bound::Included(pk), Bound::Included(&end), 1, &mut |k, v| {
        found = Some(decode_version(k, v, t)?);
        Ok(())
    })?;
    Ok(found)
}

/// The version of `pk` that `ctx` sees (None if no row, or the visible version is a tombstone).
pub fn visible_row(pager: &mut Pager, t: &TableDef, pk: &[u8], ctx: &TxCtx) -> Result<Option<Vec<Value>>> {
    visible_row_masked(pager, t, pk, ctx, None)
}

pub fn visible_row_masked(pager: &mut Pager, t: &TableDef, pk: &[u8], ctx: &TxCtx, needed: Option<&[bool]>) -> Result<Option<Vec<Value>>> {
    let tree = BTree::open(t.root);
    let mut end = pk.to_vec();
    end.extend_from_slice(&[0xFF; SUFFIX]);
    let ncols = t.columns.len();
    let mut start: Bound<Vec<u8>> = Bound::Included(pk.to_vec());
    loop {
        let mut result: Option<Option<Vec<Value>>> = None;
        let mut last: Vec<u8> = Vec::new();
        let n = tree.range_visit(pager, as_ref_bound(&start), Bound::Included(&end), 4, &mut |k, v| {
            if result.is_some() {
                return Ok(());
            }
            let (_, xmin) = split_key(k);
            if ctx.sees(xmin) {
                result = Some(if v.first().is_some_and(|f| f & FLAG_TOMBSTONE != 0) {
                    None
                } else {
                    let mut row = Vec::with_capacity(ncols);
                    decode_row_with(&v[1..], ncols, needed, &mut row, &|i| default_of(t, i))?;
                    Some(row)
                });
            } else {
                last.clear();
                last.extend_from_slice(k);
            }
            Ok(())
        })?;
        if let Some(r) = result {
            return Ok(r);
        }
        if n < 4 {
            return Ok(None);
        }
        start = Bound::Excluded(last);
    }
}

fn conflict(t: &TableDef) -> Error {
    Error::Conflict(format!("write-write conflict on table '{}': row changed by a concurrent transaction", t.name))
}

fn writer_txid(ctx: &TxCtx) -> Result<u64> {
    ctx.txid.ok_or_else(|| Error::Invalid("write without a write transaction".into()))
}

/// Next automatic INTEGER PRIMARY KEY value: one more than the largest live key.
pub fn next_auto_id(pager: &mut Pager, t: &TableDef) -> Result<i64> {
    let tree = BTree::open(t.root);
    let mut key = tree.last_key(pager)?;
    loop {
        let Some(k) = key else { return Ok(1) };
        if k.len() < 9 + SUFFIX || k[0] != 0x10 {
            return Err(Error::Corruption("bad integer key".into()));
        }
        let pk = &k[..k.len() - SUFFIX];
        if let Some(ver) = latest(pager, t, pk)? {
            if !ver.tombstone {
                let u = u64::from_be_bytes(pk[1..9].try_into().unwrap()) ^ 0x8000_0000_0000_0000;
                return Ok((u as i64).saturating_add(1));
            }
        }
        key = tree.pred_key(pager, pk)?;
    }
}

fn index_put(pager: &mut Pager, idx: &IndexDef, row: &[Value], pk: &[u8]) -> Result<()> {
    let key = idx.entry_key(row, pk);
    BTree::open(idx.root).insert(pager, &key, pk)?;
    Ok(())
}

fn check_unique(pager: &mut Pager, t: &TableDef, idx: &IndexDef, row: &[Value], pk: &[u8], ctx: &TxCtx) -> Result<()> {
    match unique_conflict(pager, t, idx, row, pk, ctx)? {
        None => Ok(()),
        Some(_) => {
            let cols: Vec<&str> = idx.columns.iter().map(|&c| t.columns[c].name.as_str()).collect();
            Err(Error::Constraint(format!("UNIQUE constraint failed: {}.{}", t.name, cols.join(", "))))
        }
    }
}

/// The primary key of a live row (other than `pk`) that already holds this row's unique-index key.
fn unique_conflict(pager: &mut Pager, t: &TableDef, idx: &IndexDef, row: &[Value], pk: &[u8], ctx: &TxCtx) -> Result<Option<Vec<u8>>> {
    if !idx.unique || idx.columns.iter().any(|&c| row[c].is_null()) {
        return Ok(None);
    }
    let mut prefix = Vec::new();
    for &c in &idx.columns {
        encode_key_value(&mut prefix, &row[c]);
    }
    let hi = prefix_successor(&prefix);
    let tree = BTree::open(idx.root);
    let hi_b = match &hi {
        Some(h) => Bound::Excluded(h.as_slice()),
        None => Bound::Unbounded,
    };
    let entries = tree.range(pager, Bound::Included(&prefix), hi_b, usize::MAX)?;
    for (ekey, other_pk) in entries {
        if other_pk == pk {
            continue;
        }
        if let Some(ver) = latest(pager, t, &other_pk)? {
            if ver.tombstone {
                continue;
            }
            if idx.entry_key(&ver.row, &other_pk) != ekey {
                continue; // stale entry
            }
            if ver.xmin > ctx.snap && ctx.txid != Some(ver.xmin) {
                return Err(conflict(t));
            }
            return Ok(Some(other_pk));
        }
    }
    Ok(None)
}

/// Primary keys of the live rows that `row` collides with (same primary key, or same unique-index key).
pub fn conflicting_rows(pager: &mut Pager, t: &TableDef, idxs: &[Arc<IndexDef>], row: &[Value], ctx: &TxCtx) -> Result<Vec<Vec<u8>>> {
    let pk = t.pk_key(row);
    let mut out: Vec<Vec<u8>> = Vec::new();
    if let Some(cur) = latest(pager, t, &pk)? {
        if cur.xmin > ctx.snap && ctx.txid != Some(cur.xmin) {
            return Err(conflict(t));
        }
        if !cur.tombstone {
            out.push(pk.clone());
        }
    }
    for idx in idxs {
        if let Some(other) = unique_conflict(pager, t, idx, row, &pk, ctx)? {
            if !out.contains(&other) {
                out.push(other);
            }
        }
    }
    Ok(out)
}

/// Insert a fully validated row (types coerced, NOT NULL checked, defaults applied).
pub fn insert_row(pager: &mut Pager, t: &TableDef, idxs: &[Arc<IndexDef>], row: &[Value], ctx: &TxCtx, known_new: bool) -> Result<Vec<u8>> {
    let xid = writer_txid(ctx)?;
    let pk = t.pk_key(row);
    if !known_new {
        if let Some(cur) = latest(pager, t, &pk)? {
            if cur.xmin > ctx.snap && ctx.txid != Some(cur.xmin) {
                return Err(conflict(t));
            }
            if !cur.tombstone {
                let cols: Vec<&str> = t.pk.iter().map(|&c| t.columns[c].name.as_str()).collect();
                return Err(Error::Constraint(format!("PRIMARY KEY constraint failed: {}.{}", t.name, cols.join(", "))));
            }
        }
    }
    for idx in idxs {
        check_unique(pager, t, idx, row, &pk, ctx)?;
    }
    BTree::open(t.root).insert(pager, &version_key(&pk, xid), &encode_version(Some(row)))?;
    for idx in idxs {
        index_put(pager, idx, row, &pk)?;
    }
    Ok(pk)
}

/// Delete (tombstone) the row with primary key `pk`. Returns false if no visible row.
pub fn delete_row(pager: &mut Pager, t: &TableDef, pk: &[u8], ctx: &TxCtx) -> Result<bool> {
    let xid = writer_txid(ctx)?;
    match latest(pager, t, pk)? {
        None => Ok(false),
        Some(cur) => {
            if cur.xmin > ctx.snap && ctx.txid != Some(cur.xmin) {
                return Err(conflict(t));
            }
            if cur.tombstone {
                return Ok(false);
            }
            BTree::open(t.root).insert(pager, &version_key(pk, xid), &encode_version(None))?;
            Ok(true)
        }
    }
}

/// Replace the row stored under `old_pk` with `new_row` (which may change the key).
pub fn update_row(pager: &mut Pager, t: &TableDef, idxs: &[Arc<IndexDef>], old_pk: &[u8], new_row: &[Value], ctx: &TxCtx) -> Result<()> {
    let xid = writer_txid(ctx)?;
    let new_pk = t.pk_key(new_row);
    if new_pk != old_pk {
        if !delete_row(pager, t, old_pk, ctx)? {
            return Err(Error::Invalid("update of missing row".into()));
        }
        insert_row(pager, t, idxs, new_row, ctx, false)?;
        return Ok(());
    }
    match latest(pager, t, old_pk)? {
        None => return Err(Error::Invalid("update of missing row".into())),
        Some(cur) => {
            if cur.xmin > ctx.snap && ctx.txid != Some(cur.xmin) {
                return Err(conflict(t));
            }
            if cur.tombstone {
                return Err(Error::Invalid("update of deleted row".into()));
            }
        }
    }
    for idx in idxs {
        check_unique(pager, t, idx, new_row, old_pk, ctx)?;
    }
    BTree::open(t.root).insert(pager, &version_key(old_pk, xid), &encode_version(Some(new_row)))?;
    for idx in idxs {
        index_put(pager, idx, new_row, old_pk)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- vacuum

/// Which of one row's versions (newest first) must be kept: those some open snapshot resolves to,
/// the newest committed one, and anything newer than the last published commit.
fn dead_versions(group: &[(Vec<u8>, u64, bool)], snaps: &[u64], last: u64, dead: &mut Vec<Vec<u8>>) {
    let mut keep = vec![false; group.len()];
    for (i, g) in group.iter().enumerate() {
        if g.1 > last {
            keep[i] = true;
        }
    }
    for &s in snaps {
        if let Some(i) = group.iter().position(|g| g.1 <= s) {
            keep[i] = true;
        }
    }
    // a delete marker only matters while an older version it hides is still kept
    while let Some(i) = keep.iter().rposition(|&k| k) {
        if group[i].2 {
            keep[i] = false;
        } else {
            break;
        }
    }
    for (i, g) in group.iter().enumerate() {
        if !keep[i] {
            dead.push(g.0.clone());
        }
    }
}

/// Remove row versions that no snapshot can see any more, and index entries that no retained
/// version still produces. `snaps` are the snapshots of all open transactions plus the newest
/// committed state; `last` is the newest published commit. The caller must hold the writer slot.
/// Returns (row versions removed, index entries removed).
pub fn vacuum_table(pager: &crate::sync::Mu<Pager>, t: &TableDef, idxs: &[Arc<IndexDef>], snaps: &[u64], last: u64) -> Result<(u64, u64)> {
    let tree = BTree::open(t.root);
    let mut dead: Vec<Vec<u8>> = Vec::new();
    // pass 1: decide per primary key which versions survive
    let mut start: Bound<Vec<u8>> = Bound::Unbounded;
    let mut cur_pk: Vec<u8> = Vec::new();
    let mut group: Vec<(Vec<u8>, u64, bool)> = Vec::new();
    loop {
        let chunk = {
            let mut p = pager.lock().unwrap();
            tree.range(&mut p, as_ref_bound(&start), Bound::Unbounded, 512)?
        };
        if chunk.is_empty() {
            break;
        }
        for (k, v) in &chunk {
            let (pk, xmin) = split_key(k);
            if pk != cur_pk.as_slice() {
                dead_versions(&group, snaps, last, &mut dead);
                group.clear();
                cur_pk = pk.to_vec();
            }
            group.push((k.clone(), xmin, v.first().is_some_and(|f| f & FLAG_TOMBSTONE != 0)));
        }
        start = Bound::Excluded(chunk.last().unwrap().0.clone());
    }
    dead_versions(&group, snaps, last, &mut dead);
    let removed_versions = dead.len() as u64;
    for batch in dead.chunks(256) {
        let mut p = pager.lock().unwrap();
        for k in batch {
            tree.delete(&mut p, k)?;
        }
    }
    // pass 2: drop index entries that none of the remaining versions of their row produces
    let mut removed_entries = 0u64;
    for idx in idxs {
        let itree = BTree::open(idx.root);
        let mut dead_entries: Vec<Vec<u8>> = Vec::new();
        let mut start: Bound<Vec<u8>> = Bound::Unbounded;
        loop {
            let mut p = pager.lock().unwrap();
            let chunk = itree.range(&mut p, as_ref_bound(&start), Bound::Unbounded, 512)?;
            if chunk.is_empty() {
                break;
            }
            for (ekey, pk) in &chunk {
                let mut end = pk.clone();
                end.extend_from_slice(&[0xFF; SUFFIX]);
                let versions = tree.range(&mut p, Bound::Included(pk), Bound::Included(&end), usize::MAX)?;
                let mut live = false;
                for (vk, vv) in versions {
                    let ver = decode_version(&vk, &vv, &t)?;
                    if !ver.tombstone && idx.entry_key(&ver.row, pk) == *ekey {
                        live = true;
                        break;
                    }
                }
                if !live {
                    dead_entries.push(ekey.clone());
                }
            }
            start = Bound::Excluded(chunk.last().unwrap().0.clone());
        }
        removed_entries += dead_entries.len() as u64;
        for batch in dead_entries.chunks(256) {
            let mut p = pager.lock().unwrap();
            for k in batch {
                itree.delete(&mut p, k)?;
            }
        }
    }
    Ok((removed_versions, removed_entries))
}

// ---------------------------------------------------------------- cursors

pub type KeyBounds = (Bound<Vec<u8>>, Bound<Vec<u8>>);
const CHUNK: usize = 256;

fn as_ref_bound(b: &Bound<Vec<u8>>) -> Bound<&[u8]> {
    match b {
        Bound::Included(k) => Bound::Included(k.as_slice()),
        Bound::Excluded(k) => Bound::Excluded(k.as_slice()),
        Bound::Unbounded => Bound::Unbounded,
    }
}

/// Snapshot-consistent scan of a table over a primary-key range.
/// Holds no locks between calls: it re-seeks from its last key every chunk.
pub struct TableCursor {
    table: Arc<TableDef>,
    ctx: TxCtx,
    start: Bound<Vec<u8>>,
    end: Bound<Vec<u8>>,
    buf: VecDeque<(Vec<u8>, Vec<Value>)>,
    /// rows decoded back to back (`ncols` values each) when the primary key is not requested
    flat: Vec<Value>,
    flat_pos: usize,
    exhausted: bool,
    group: Vec<u8>, // pk of the group currently being resolved
    has_group: bool,
    resolved: bool,
    needed: Option<Arc<Vec<bool>>>,
    want_pk: bool,
}

impl TableCursor {
    pub fn new(table: Arc<TableDef>, ctx: TxCtx, bounds: KeyBounds) -> TableCursor {
        TableCursor { table, ctx, start: bounds.0, end: bounds.1, buf: VecDeque::new(), flat: Vec::new(), flat_pos: 0, exhausted: false, group: Vec::new(), has_group: false, resolved: false, needed: None, want_pk: true }
    }

    /// Materialise only these columns (the rest read as NULL).
    pub fn with_needed(mut self, needed: Option<Arc<Vec<bool>>>) -> Self {
        self.needed = needed;
        self
    }

    /// Whether `next` must return the primary-key bytes (costs an allocation per row).
    pub fn with_pk(mut self, yes: bool) -> Self {
        self.want_pk = yes;
        self
    }

    fn fill(&mut self, pager: &mut Pager) -> Result<()> {
        let tree = BTree::open(self.table.root);
        let ncols = self.table.columns.len();
        let ctx = self.ctx;
        let want_pk = self.want_pk;
        let needed = self.needed.clone();
        let mut last: Vec<u8> = Vec::new();
        let (group, has_group, resolved, buf) = (&mut self.group, &mut self.has_group, &mut self.resolved, &mut self.buf);
        let flat = &mut self.flat;
        let table = self.table.clone();
        if !want_pk {
            flat.clear();
            self.flat_pos = 0;
        }
        let n = tree.range_visit(pager, as_ref_bound(&self.start), as_ref_bound(&self.end), CHUNK, &mut |k, v| {
            last.clear();
            last.extend_from_slice(k);
            let (pk, xmin) = split_key(k);
            if !(*has_group && group.as_slice() == pk) {
                group.clear();
                group.extend_from_slice(pk);
                *has_group = true;
                *resolved = false;
            }
            if *resolved || !ctx.sees(xmin) {
                return Ok(());
            }
            *resolved = true;
            let flags = *v.first().ok_or_else(|| Error::Corruption("empty row value".into()))?;
            if flags & FLAG_TOMBSTONE != 0 {
                return Ok(());
            }
            let mask = needed.as_deref().map(|x| x.as_slice());
            if want_pk {
                let mut row = Vec::with_capacity(ncols);
                decode_row_with(&v[1..], ncols, mask, &mut row, &|i| default_of(&table, i))?;
                buf.push_back((pk.to_vec(), row));
            } else {
                decode_row_with(&v[1..], ncols, mask, flat, &|i| default_of(&table, i))?;
            }
            Ok(())
        })?;
        if n < CHUNK {
            self.exhausted = true;
        }
        if n > 0 {
            self.start = Bound::Excluded(last);
        }
        Ok(())
    }

    /// Next row of the flat buffer as an owned row (when the primary key was not requested).
    fn pop_flat(&mut self) -> Option<(Vec<u8>, Vec<Value>)> {
        let nc = self.table.columns.len();
        if self.flat_pos < self.flat.len() {
            let row = self.flat[self.flat_pos..self.flat_pos + nc].iter_mut().map(|v| std::mem::replace(v, Value::Null)).collect();
            self.flat_pos += nc;
            return Some((Vec::new(), row));
        }
        None
    }

    /// Move the next buffered row into `out` (reusing its allocation); false when the buffer is empty.
    fn pop_into(&mut self, out: &mut Vec<Value>) -> bool {
        let nc = self.table.columns.len();
        if self.flat_pos < self.flat.len() {
            out.clear();
            for v in &mut self.flat[self.flat_pos..self.flat_pos + nc] {
                out.push(std::mem::replace(v, Value::Null));
            }
            self.flat_pos += nc;
            return true;
        }
        if let Some((_, row)) = self.buf.pop_front() {
            *out = row;
            return true;
        }
        false
    }

    /// Fill `out` with the next visible row, taking the pager lock only when the buffer runs out.
    pub fn next_into_lazy(&mut self, pager: &crate::sync::Mu<Pager>, out: &mut Vec<Value>) -> Result<bool> {
        loop {
            if self.pop_into(out) {
                return Ok(true);
            }
            if self.exhausted {
                return Ok(false);
            }
            let mut g = pager.lock().unwrap();
            self.fill(&mut g)?;
        }
    }

    /// Next visible row: (primary key bytes if requested, row).
    pub fn next(&mut self, pager: &mut Pager) -> Result<Option<(Vec<u8>, Vec<Value>)>> {
        loop {
            if let Some(item) = self.pop_flat() {
                return Ok(Some(item));
            }
            if let Some(item) = self.buf.pop_front() {
                return Ok(Some(item));
            }
            if self.exhausted {
                return Ok(None);
            }
            self.fill(pager)?;
        }
    }

    /// Like `next`, but takes the pager lock only when the buffered rows run out.
    pub fn next_lazy(&mut self, pager: &crate::sync::Mu<Pager>) -> Result<Option<(Vec<u8>, Vec<Value>)>> {
        loop {
            if let Some(item) = self.pop_flat() {
                return Ok(Some(item));
            }
            if let Some(item) = self.buf.pop_front() {
                return Ok(Some(item));
            }
            if self.exhausted {
                return Ok(None);
            }
            let mut g = pager.lock().unwrap();
            self.fill(&mut g)?;
        }
    }
}

/// Snapshot-consistent scan through a secondary index.
pub struct IndexCursor {
    table: Arc<TableDef>,
    index: Arc<IndexDef>,
    ctx: TxCtx,
    start: Bound<Vec<u8>>,
    end: Bound<Vec<u8>>,
    buf: VecDeque<(Vec<u8>, Vec<u8>)>,
    exhausted: bool,
}

impl IndexCursor {
    pub fn new(table: Arc<TableDef>, index: Arc<IndexDef>, ctx: TxCtx, bounds: KeyBounds) -> IndexCursor {
        IndexCursor { table, index, ctx, start: bounds.0, end: bounds.1, buf: VecDeque::new(), exhausted: false }
    }

    pub fn next(&mut self, pager: &mut Pager) -> Result<Option<(Vec<u8>, Vec<Value>)>> {
        loop {
            if self.buf.is_empty() {
                if self.exhausted {
                    return Ok(None);
                }
                let tree = BTree::open(self.index.root);
                let chunk = tree.range(pager, as_ref_bound(&self.start), as_ref_bound(&self.end), CHUNK)?;
                if chunk.len() < CHUNK {
                    self.exhausted = true;
                }
                if let Some((k, _)) = chunk.last() {
                    self.start = Bound::Excluded(k.clone());
                }
                self.buf = chunk.into();
                if self.buf.is_empty() {
                    return Ok(None);
                }
            }
            let (ekey, pk) = self.buf.pop_front().unwrap();
            if let Some(row) = visible_row(pager, &self.table, &pk, &self.ctx)? {
                if self.index.entry_key(&row, &pk) == ekey {
                    return Ok(Some((pk, row)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Column;
    use crate::pager::tests::tmp;

    fn col(name: &str, ty: ColType) -> Column {
        Column { name: name.into(), ty, not_null: false, default: None, hidden: false }
    }

    fn setup(path: &std::path::Path) -> (Pager, Arc<TableDef>, Arc<IndexDef>, Arc<IndexDef>) {
        let mut p = Pager::open(path, 256).unwrap();
        let t = Arc::new(TableDef { name: "t".into(), columns: vec![col("id", ColType::Integer), col("a", ColType::Text), col("b", ColType::Integer)], pk: vec![0], root: BTree::create(&mut p).unwrap().root });
        let ia = Arc::new(IndexDef { name: "ia".into(), table: "t".into(), columns: vec![1], unique: false, root: BTree::create(&mut p).unwrap().root, auto: false });
        let ib = Arc::new(IndexDef { name: "ib".into(), table: "t".into(), columns: vec![2], unique: true, root: BTree::create(&mut p).unwrap().root, auto: false });
        (p, t, ia, ib)
    }

    fn row(id: i64, a: &str, b: i64) -> Vec<Value> {
        vec![Value::Int(id), Value::Text(a.into()), Value::Int(b)]
    }

    fn scan(p: &mut Pager, t: &Arc<TableDef>, ctx: TxCtx) -> Vec<Vec<Value>> {
        let mut c = TableCursor::new(t.clone(), ctx, (Bound::Unbounded, Bound::Unbounded));
        let mut out = vec![];
        while let Some((_, r)) = c.next(p).unwrap() {
            out.push(r);
        }
        out
    }

    #[test]
    fn versions_and_snapshot_visibility() {
        let path = tmp("tbl_mvcc");
        let (mut p, t, ia, ib) = setup(&path);
        let idx = vec![ia.clone(), ib.clone()];
        let w1 = TxCtx { snap: 0, txid: Some(1) };
        insert_row(&mut p, &t, &idx, &row(1, "x", 10), &w1, false).unwrap();
        insert_row(&mut p, &t, &idx, &row(2, "y", 20), &w1, false).unwrap();
        // reader before commit sees nothing; the writer sees its own rows
        assert_eq!(scan(&mut p, &t, TxCtx { snap: 0, txid: None }).len(), 0);
        assert_eq!(scan(&mut p, &t, w1).len(), 2);
        // after txn 1 "commits", a reader at snapshot 1 sees both
        let r1 = TxCtx { snap: 1, txid: None };
        assert_eq!(scan(&mut p, &t, r1).len(), 2);
        // txn 2 updates row 1 and deletes row 2
        let w2 = TxCtx { snap: 1, txid: Some(2) };
        let pk1 = t.pk_key(&row(1, "", 0));
        let pk2 = t.pk_key(&row(2, "", 0));
        update_row(&mut p, &t, &idx, &pk1, &row(1, "x2", 11), &w2).unwrap();
        assert!(delete_row(&mut p, &t, &pk2, &w2).unwrap());
        // old snapshot is unchanged; new snapshot sees the changes
        let old = scan(&mut p, &t, r1);
        assert_eq!(old.len(), 2);
        assert_eq!(old[0][1], Value::Text("x".into()));
        let new = scan(&mut p, &t, TxCtx { snap: 2, txid: None });
        assert_eq!(new.len(), 1);
        assert_eq!(new[0][1], Value::Text("x2".into()));
        // point reads
        assert!(visible_row(&mut p, &t, &pk2, &r1).unwrap().is_some());
        assert!(visible_row(&mut p, &t, &pk2, &TxCtx { snap: 2, txid: None }).unwrap().is_none());
        assert!(BTree::open(t.root).check(&mut p).is_ok());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn constraints_and_conflicts() {
        let path = tmp("tbl_constraints");
        let (mut p, t, ia, ib) = setup(&path);
        let idx = vec![ia, ib];
        let w1 = TxCtx { snap: 0, txid: Some(1) };
        insert_row(&mut p, &t, &idx, &row(1, "x", 10), &w1, false).unwrap();
        assert!(matches!(insert_row(&mut p, &t, &idx, &row(1, "z", 99), &w1, false), Err(Error::Constraint(m)) if m.contains("PRIMARY KEY")));
        assert!(matches!(insert_row(&mut p, &t, &idx, &row(2, "z", 10), &w1, false), Err(Error::Constraint(m)) if m.contains("UNIQUE")));
        // NULL does not violate UNIQUE
        let nul = |id| vec![Value::Int(id), Value::Text("n".into()), Value::Null];
        insert_row(&mut p, &t, &idx, &nul(5), &w1, false).unwrap();
        insert_row(&mut p, &t, &idx, &nul(6), &w1, false).unwrap();
        // a later transaction whose snapshot predates a committed change gets a conflict
        let stale = TxCtx { snap: 0, txid: Some(2) };
        let pk1 = t.pk_key(&row(1, "", 0));
        assert!(matches!(delete_row(&mut p, &t, &pk1, &stale), Err(Error::Conflict(_))));
        assert!(matches!(update_row(&mut p, &t, &idx, &pk1, &row(1, "q", 77), &stale), Err(Error::Conflict(_))));
        let fresh = TxCtx { snap: 1, txid: Some(2) };
        assert!(delete_row(&mut p, &t, &pk1, &fresh).unwrap());
        // re-insert after delete works, and the unique value 10 is free again
        insert_row(&mut p, &t, &idx, &row(1, "again", 10), &fresh, false).unwrap();
        // delete of a non-existent row
        assert!(!delete_row(&mut p, &t, &t.pk_key(&row(777, "", 0)), &fresh).unwrap());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn index_scan_ignores_stale_entries_and_respects_snapshots() {
        let path = tmp("tbl_index");
        let (mut p, t, ia, ib) = setup(&path);
        let idx = vec![ia.clone(), ib];
        let w1 = TxCtx { snap: 0, txid: Some(1) };
        for i in 0..50 {
            insert_row(&mut p, &t, &idx, &row(i, if i % 2 == 0 { "even" } else { "odd" }, i * 3), &w1, false).unwrap();
        }
        let w2 = TxCtx { snap: 1, txid: Some(2) };
        // move row 4 from "even" to "odd"
        update_row(&mut p, &t, &idx, &t.pk_key(&row(4, "", 0)), &row(4, "odd", 12), &w2).unwrap();
        let eq = |s: &str| {
            let k = encode_key(&[Value::Text(s.into())]);
            let hi = prefix_successor(&k).unwrap();
            (Bound::Included(k), Bound::Excluded(hi))
        };
        let count = |p: &mut Pager, ctx: TxCtx, s: &str| {
            let mut c = IndexCursor::new(t.clone(), ia.clone(), ctx, eq(s));
            let mut n = 0;
            while c.next(p).unwrap().is_some() {
                n += 1;
            }
            n
        };
        assert_eq!(count(&mut p, TxCtx { snap: 1, txid: None }, "even"), 25);
        assert_eq!(count(&mut p, TxCtx { snap: 1, txid: None }, "odd"), 25);
        assert_eq!(count(&mut p, TxCtx { snap: 2, txid: None }, "even"), 24);
        assert_eq!(count(&mut p, TxCtx { snap: 2, txid: None }, "odd"), 26);
        assert!(IndexCursor::new(t.clone(), ia.clone(), w2, eq("none")).next(&mut p).unwrap().is_none());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn range_scan_bounds_and_auto_id() {
        let path = tmp("tbl_range");
        let (mut p, t, _, _) = setup(&path);
        let w = TxCtx { snap: 0, txid: Some(1) };
        assert_eq!(next_auto_id(&mut p, &t).unwrap(), 1);
        for i in 1..=1000 {
            insert_row(&mut p, &t, &[], &row(i, "r", i), &w, false).unwrap();
        }
        assert_eq!(next_auto_id(&mut p, &t).unwrap(), 1001);
        let lo = encode_key(&[Value::Int(100)]);
        let hi = encode_key(&[Value::Int(200)]);
        let mut c = TableCursor::new(t.clone(), w, (Bound::Included(lo.clone()), Bound::Excluded(hi.clone())));
        let mut n = 0;
        while c.next(&mut p).unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, 100);
        // negative ids sort correctly
        insert_row(&mut p, &t, &[], &row(-5, "neg", 0), &w, false).unwrap();
        assert_eq!(scan(&mut p, &t, w)[0][0], Value::Int(-5));
        std::fs::remove_file(&path).ok();
    }
}
