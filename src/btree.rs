//! B+ tree over the pager.
//!
//! * Keys and values are byte strings; keys compare lexicographically.
//! * Slotted pages: slot array grows up from the header, cells grow down from the end.
//! * Leaf cell:     [klen u16][flag u8][vlen u32][key][value | overflow page id u32]
//! * Internal cell: [child u32][klen u16][key]; the right-most child lives in header `next`.
//!   Keys `< key_i` are under `child_i`; keys `>= key_i` are to its right.
//! * Leaves are chained left to right through header `next`.
//! * The root page id never changes (root splits copy the old root into a new child).
//! * Values larger than `MAX_INLINE` go to a chain of overflow pages.
//! * Deletes rebalance: underfull nodes merge with, or borrow from, a sibling.

use crate::error::{Error, Result};
use crate::page::{Page, PageId, PageType, HEADER_SIZE, NO_PAGE, PAGE_SIZE};
use crate::pager::Pager;
use std::collections::HashSet;
use std::ops::Bound;

pub const MAX_KEY: usize = 512;
pub const MAX_INLINE: usize = 1400;
const OVF_DATA: usize = PAGE_SIZE - HEADER_SIZE;
const OFF_OVF_LEN: usize = 24;
const CAPACITY: usize = PAGE_SIZE - HEADER_SIZE;
/// A node with fewer used bytes than this is a merge candidate.
const UNDERFLOW: usize = PAGE_SIZE / 4;

// ---------------------------------------------------------------- slotted page helpers

fn slot_off(p: &Page, i: usize) -> usize {
    p.get_u16(HEADER_SIZE + 2 * i) as usize
}

fn contig_free(p: &Page) -> usize {
    p.free_ptr().saturating_sub(HEADER_SIZE + 2 * p.nslots())
}

fn total_free(p: &Page) -> usize {
    contig_free(p) + p.frag()
}

/// Bytes used by slots and live cells.
fn used_bytes(p: &Page) -> usize {
    CAPACITY.saturating_sub(total_free(p))
}

fn cell_size_at(p: &Page, off: usize) -> usize {
    match p.page_type() {
        Some(PageType::Leaf) => {
            let klen = p.get_u16(off) as usize;
            let flag = p.buf[off + 2];
            let vlen = p.get_u32(off + 3) as usize;
            7 + klen + if flag == 0 { vlen } else { 4 }
        }
        _ => 6 + p.get_u16(off + 4) as usize,
    }
}

fn cell_at(p: &Page, i: usize) -> &[u8] {
    let off = slot_off(p, i);
    &p.buf[off..off + cell_size_at(p, off)]
}

fn reset(p: &mut Page) {
    p.set_nslots(0);
    p.set_free_ptr_usize(PAGE_SIZE);
    p.set_frag(0);
}

fn compact(p: &mut Page) {
    let cells: Vec<Vec<u8>> = (0..p.nslots()).map(|i| cell_at(p, i).to_vec()).collect();
    reset(p);
    for c in &cells {
        let ok = insert_cell(p, p.nslots(), c);
        debug_assert!(ok);
    }
}

fn insert_cell(p: &mut Page, idx: usize, cell: &[u8]) -> bool {
    let need = cell.len() + 2;
    if total_free(p) < need {
        return false;
    }
    if contig_free(p) < need {
        compact(p);
    }
    let n = p.nslots();
    let new_free = p.free_ptr() - cell.len();
    p.buf[new_free..new_free + cell.len()].copy_from_slice(cell);
    let base = HEADER_SIZE;
    p.buf.copy_within(base + 2 * idx..base + 2 * n, base + 2 * idx + 2);
    p.set_u16(base + 2 * idx, new_free as u16);
    p.set_nslots(n + 1);
    p.set_free_ptr_usize(new_free);
    true
}

fn remove_cell(p: &mut Page, idx: usize) {
    let off = slot_off(p, idx);
    let sz = cell_size_at(p, off);
    let n = p.nslots();
    let base = HEADER_SIZE;
    p.buf.copy_within(base + 2 * (idx + 1)..base + 2 * n, base + 2 * idx);
    p.set_nslots(n - 1);
    if n == 1 {
        reset(p);
    } else if off == p.free_ptr() {
        p.set_free_ptr_usize(off + sz);
    } else {
        p.set_frag(p.frag() + sz);
    }
}

fn rebuild(p: &mut Page, cells: &[Vec<u8>]) -> bool {
    reset(p);
    for c in cells {
        if !insert_cell(p, p.nslots(), c) {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------- cell codecs

fn leaf_cell_key(cell: &[u8]) -> &[u8] {
    let kl = u16::from_le_bytes([cell[0], cell[1]]) as usize;
    &cell[7..7 + kl]
}

fn internal_cell_key(cell: &[u8]) -> &[u8] {
    let kl = u16::from_le_bytes([cell[4], cell[5]]) as usize;
    &cell[6..6 + kl]
}

fn internal_cell_child(cell: &[u8]) -> PageId {
    u32::from_le_bytes(cell[0..4].try_into().unwrap())
}

fn make_internal_cell(child: PageId, key: &[u8]) -> Vec<u8> {
    let mut c = Vec::with_capacity(6 + key.len());
    c.extend_from_slice(&child.to_le_bytes());
    c.extend_from_slice(&(key.len() as u16).to_le_bytes());
    c.extend_from_slice(key);
    c
}

fn make_leaf_cell(key: &[u8], inline: Option<&[u8]>, ovf: Option<(u32, PageId)>) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&(key.len() as u16).to_le_bytes());
    match (inline, ovf) {
        (Some(v), _) => {
            c.push(0);
            c.extend_from_slice(&(v.len() as u32).to_le_bytes());
            c.extend_from_slice(key);
            c.extend_from_slice(v);
        }
        (None, Some((total, pid))) => {
            c.push(1);
            c.extend_from_slice(&total.to_le_bytes());
            c.extend_from_slice(key);
            c.extend_from_slice(&pid.to_le_bytes());
        }
        _ => unreachable!(),
    }
    c
}

fn leaf_key(p: &Page, i: usize) -> &[u8] {
    leaf_cell_key(cell_at(p, i))
}

fn internal_key(p: &Page, i: usize) -> &[u8] {
    internal_cell_key(cell_at(p, i))
}

/// Child pointer at position `idx` (0..=nslots); `nslots` is the right-most child.
fn child_at(p: &Page, idx: usize) -> PageId {
    if idx == p.nslots() {
        p.next()
    } else {
        p.get_u32(slot_off(p, idx))
    }
}

fn set_child(p: &mut Page, idx: usize, child: PageId) {
    if idx == p.nslots() {
        p.set_next(child);
    } else {
        let off = slot_off(p, idx);
        p.set_u32(off, child);
    }
}

/// Ok(i) = key found at i, Err(i) = insertion point.
fn search_leaf(p: &Page, key: &[u8]) -> std::result::Result<usize, usize> {
    let (mut lo, mut hi) = (0, p.nslots());
    while lo < hi {
        let mid = (lo + hi) / 2;
        match leaf_key(p, mid).cmp(key) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return Ok(mid),
        }
    }
    Err(lo)
}

/// Index of the child subtree that may contain `key`.
fn child_index(p: &Page, key: &[u8]) -> usize {
    let (mut lo, mut hi) = (0, p.nslots());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if internal_key(p, mid) <= key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Where in a leaf the scan of `>= key` begins.
fn lower_bound_leaf(p: &Page, key: &[u8]) -> usize {
    match search_leaf(p, key) {
        Ok(i) | Err(i) => i,
    }
}

fn all_cells(p: &Page) -> Vec<Vec<u8>> {
    (0..p.nslots()).map(|i| cell_at(p, i).to_vec()).collect()
}

fn cells_bytes(cells: &[Vec<u8>]) -> usize {
    cells.iter().map(|c| c.len() + 2).sum()
}

/// First index at which the running size reaches half of the total (clamped to [1, n-1]).
fn split_point(cells: &[Vec<u8>]) -> usize {
    let total = cells_bytes(cells);
    let mut acc = 0;
    for (i, c) in cells.iter().enumerate() {
        acc += c.len() + 2;
        if acc * 2 >= total {
            return (i + 1).clamp(1, cells.len() - 1);
        }
    }
    cells.len() - 1
}

// ---------------------------------------------------------------- overflow chains

fn write_overflow(pager: &mut Pager, data: &[u8]) -> Result<PageId> {
    let n = data.len().div_ceil(OVF_DATA);
    let mut ids = Vec::with_capacity(n);
    for _ in 0..n {
        ids.push(pager.allocate(PageType::Overflow)?);
    }
    for (i, chunk) in data.chunks(OVF_DATA).enumerate() {
        let mut p = Page::new(ids[i], PageType::Overflow);
        p.buf[HEADER_SIZE..HEADER_SIZE + chunk.len()].copy_from_slice(chunk);
        p.set_u32(OFF_OVF_LEN, chunk.len() as u32);
        p.set_next(if i + 1 < n { ids[i + 1] } else { NO_PAGE });
        pager.write(p)?;
    }
    Ok(ids[0])
}

fn read_overflow(pager: &mut Pager, first: PageId, total: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(total);
    let mut cur = first;
    while cur != NO_PAGE {
        if out.len() > total {
            return Err(Error::Corruption("overflow chain longer than value".into()));
        }
        cur = pager.with_page(cur, |p| {
            if p.page_type() != Some(PageType::Overflow) {
                return Err(Error::Corruption(format!("page {} is not an overflow page", p.id)));
            }
            let len = p.get_u32(OFF_OVF_LEN) as usize;
            if len > OVF_DATA {
                return Err(Error::Corruption("bad overflow length".into()));
            }
            out.extend_from_slice(&p.buf[HEADER_SIZE..HEADER_SIZE + len]);
            Ok(p.next())
        })??;
    }
    if out.len() != total {
        return Err(Error::Corruption("overflow chain length mismatch".into()));
    }
    Ok(out)
}

fn free_overflow(pager: &mut Pager, first: PageId) -> Result<()> {
    let mut cur = first;
    while cur != NO_PAGE {
        let next = pager.with_page(cur, |p| p.next())?;
        pager.free(cur)?;
        cur = next;
    }
    Ok(())
}

/// Free the overflow chain (if any) owned by leaf cell `i`.
fn free_cell_value(pager: &mut Pager, p: &Page, i: usize) -> Result<()> {
    let cell = cell_at(p, i);
    if cell[2] == 1 {
        let kl = u16::from_le_bytes([cell[0], cell[1]]) as usize;
        let pid = u32::from_le_bytes(cell[7 + kl..7 + kl + 4].try_into().unwrap());
        free_overflow(pager, pid)?;
    }
    Ok(())
}

fn cell_value(pager: &mut Pager, cell: &[u8]) -> Result<Vec<u8>> {
    let kl = u16::from_le_bytes([cell[0], cell[1]]) as usize;
    let vlen = u32::from_le_bytes(cell[3..7].try_into().unwrap()) as usize;
    if cell[2] == 0 {
        Ok(cell[7 + kl..7 + kl + vlen].to_vec())
    } else {
        let pid = u32::from_le_bytes(cell[7 + kl..7 + kl + 4].try_into().unwrap());
        read_overflow(pager, pid, vlen)
    }
}

// ---------------------------------------------------------------- the tree

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BTree {
    pub root: PageId,
}

#[derive(Debug, Default, Clone)]
pub struct TreeInfo {
    pub entries: u64,
    pub leaf_pages: u64,
    pub internal_pages: u64,
    pub overflow_pages: u64,
    pub depth: usize,
    pub pages: HashSet<PageId>,
}

type Split = Option<(Vec<u8>, PageId)>;

impl BTree {
    pub fn create(pager: &mut Pager) -> Result<BTree> {
        let root = pager.allocate(PageType::Leaf)?;
        Ok(BTree { root })
    }

    pub fn open(root: PageId) -> BTree {
        BTree { root }
    }

    fn check_sizes(key: &[u8]) -> Result<()> {
        if key.len() > MAX_KEY {
            return Err(Error::Invalid(format!("key too large ({} > {MAX_KEY})", key.len())));
        }
        Ok(())
    }

    // ------------------------------------------------------------ get

    pub fn get(&self, pager: &mut Pager, key: &[u8]) -> Result<Option<Vec<u8>>> {
        enum Step {
            Down(PageId),
            Leaf(Option<Vec<u8>>),
        }
        let mut pid = self.root;
        loop {
            let step = pager.with_page(pid, |p| match p.page_type() {
                Some(PageType::Internal) => Ok(Step::Down(child_at(p, child_index(p, key)))),
                Some(PageType::Leaf) => Ok(Step::Leaf(match search_leaf(p, key) {
                    Ok(i) => Some(cell_at(p, i).to_vec()),
                    Err(_) => None,
                })),
                t => Err(Error::Corruption(format!("page {} has unexpected type {t:?} in tree", p.id))),
            })??;
            match step {
                Step::Down(c) => pid = c,
                Step::Leaf(None) => return Ok(None),
                Step::Leaf(Some(cell)) => return Ok(Some(cell_value(pager, &cell)?)),
            }
        }
    }

    // ------------------------------------------------------------ insert / upsert

    /// Insert or replace. Returns true if an existing key was replaced.
    pub fn insert(&self, pager: &mut Pager, key: &[u8], val: &[u8]) -> Result<bool> {
        Self::check_sizes(key)?;
        let (replaced, split) = self.insert_rec(pager, self.root, key, val)?;
        if let Some((sep, right)) = split {
            // keep root id stable: move the (left half) root content into a new page
            let root = pager.read(self.root)?;
            let left_id = pager.allocate(root.page_type().unwrap())?;
            let mut left = root.clone();
            left.id = left_id;
            pager.write(left)?;
            let mut newroot = Page::new(self.root, PageType::Internal);
            insert_cell(&mut newroot, 0, &make_internal_cell(left_id, &sep));
            newroot.set_next(right);
            pager.write(newroot)?;
        }
        Ok(replaced)
    }

    fn make_cell(pager: &mut Pager, key: &[u8], val: &[u8]) -> Result<Vec<u8>> {
        if val.len() <= MAX_INLINE {
            Ok(make_leaf_cell(key, Some(val), None))
        } else {
            let pid = write_overflow(pager, val)?;
            Ok(make_leaf_cell(key, None, Some((val.len() as u32, pid))))
        }
    }

    fn insert_rec(&self, pager: &mut Pager, pid: PageId, key: &[u8], val: &[u8]) -> Result<(bool, Split)> {
        let mut page = pager.read(pid)?;
        match page.page_type() {
            Some(PageType::Leaf) => {
                let mut replaced = false;
                let idx = match search_leaf(&page, key) {
                    Ok(i) => {
                        free_cell_value(pager, &page, i)?;
                        remove_cell(&mut page, i);
                        replaced = true;
                        i
                    }
                    Err(i) => i,
                };
                let cell = Self::make_cell(pager, key, val)?;
                if insert_cell(&mut page, idx, &cell) {
                    pager.write(page)?;
                    return Ok((replaced, None));
                }
                // split
                let mut cells = all_cells(&page);
                cells.insert(idx, cell);
                let append_at_end = idx == cells.len() - 1 && page.next() == NO_PAGE;
                let s = if append_at_end { cells.len() - 1 } else { split_point(&cells) };
                let right_id = pager.allocate(PageType::Leaf)?;
                let mut right = Page::new(right_id, PageType::Leaf);
                right.set_next(page.next());
                page.set_next(right_id);
                if !rebuild(&mut page, &cells[..s]) || !rebuild(&mut right, &cells[s..]) {
                    return Err(Error::Corruption("leaf split produced oversized half".into()));
                }
                let sep = leaf_cell_key(&cells[s]).to_vec();
                pager.write(page)?;
                pager.write(right)?;
                Ok((replaced, Some((sep, right_id))))
            }
            Some(PageType::Internal) => {
                let idx = child_index(&page, key);
                let child = child_at(&page, idx);
                let (replaced, split) = self.insert_rec(pager, child, key, val)?;
                let Some((sep, right_id)) = split else {
                    return Ok((replaced, None));
                };
                // child (at idx) split into child + right_id
                if idx < page.nslots() {
                    set_child(&mut page, idx, right_id);
                } else {
                    page.set_next(right_id);
                }
                let new_cell = make_internal_cell(child, &sep);
                if insert_cell(&mut page, idx, &new_cell) {
                    pager.write(page)?;
                    return Ok((replaced, None));
                }
                // split this internal node
                let mut cells = all_cells(&page);
                cells.insert(idx, new_cell);
                let rightmost = page.next();
                let m = split_point(&cells).min(cells.len() - 2).max(1);
                let up_key = internal_cell_key(&cells[m]).to_vec();
                let up_child = internal_cell_child(&cells[m]);
                let new_right_id = pager.allocate(PageType::Internal)?;
                let mut nr = Page::new(new_right_id, PageType::Internal);
                nr.set_next(rightmost);
                page.set_next(up_child);
                if !rebuild(&mut page, &cells[..m]) || !rebuild(&mut nr, &cells[m + 1..]) {
                    return Err(Error::Corruption("internal split produced oversized half".into()));
                }
                pager.write(page)?;
                pager.write(nr)?;
                Ok((replaced, Some((up_key, new_right_id))))
            }
            t => Err(Error::Corruption(format!("page {pid} has unexpected type {t:?} in tree"))),
        }
    }

    // ------------------------------------------------------------ delete

    /// Delete a key; returns true if it existed.
    pub fn delete(&self, pager: &mut Pager, key: &[u8]) -> Result<bool> {
        let found = self.delete_rec(pager, self.root, key)?;
        if found {
            let root = pager.read(self.root)?;
            if root.page_type() == Some(PageType::Internal) && root.nslots() == 0 {
                let child = root.next();
                let mut c = pager.read(child)?;
                c.id = self.root;
                pager.write(c)?;
                pager.free(child)?;
            }
        }
        Ok(found)
    }

    fn delete_rec(&self, pager: &mut Pager, pid: PageId, key: &[u8]) -> Result<bool> {
        let mut page = pager.read(pid)?;
        match page.page_type() {
            Some(PageType::Leaf) => match search_leaf(&page, key) {
                Ok(i) => {
                    free_cell_value(pager, &page, i)?;
                    remove_cell(&mut page, i);
                    pager.write(page)?;
                    Ok(true)
                }
                Err(_) => Ok(false),
            },
            Some(PageType::Internal) => {
                let idx = child_index(&page, key);
                let child = child_at(&page, idx);
                if !self.delete_rec(pager, child, key)? {
                    return Ok(false);
                }
                let c = pager.read(child)?;
                let underfull = used_bytes(&c) < UNDERFLOW || (c.page_type() == Some(PageType::Internal) && c.nslots() == 0);
                if underfull && page.nslots() > 0 && Self::rebalance(pager, &mut page, idx)? {
                    pager.write(page)?;
                }
                Ok(true)
            }
            t => Err(Error::Corruption(format!("page {pid} has unexpected type {t:?} in tree"))),
        }
    }

    /// Merge or redistribute child `idx` of `parent` with a neighbour.
    /// Returns true if `parent` was modified (caller must write it).
    fn rebalance(pager: &mut Pager, parent: &mut Page, idx: usize) -> Result<bool> {
        let n = parent.nslots();
        let li = if idx < n { idx } else { idx - 1 };
        let left_id = child_at(parent, li);
        let right_id = child_at(parent, li + 1);
        let mut left = pager.read(left_id)?;
        let right = pager.read(right_id)?;
        let sep_key = internal_key(parent, li).to_vec();
        let is_leaf = left.page_type() == Some(PageType::Leaf);

        let mut cells = all_cells(&left);
        if !is_leaf {
            cells.push(make_internal_cell(left.next(), &sep_key));
        }
        cells.extend(all_cells(&right));

        if cells_bytes(&cells) <= CAPACITY {
            // merge right into left
            if is_leaf {
                left.set_next(right.next());
            } else {
                left.set_next(right.next());
            }
            if !rebuild(&mut left, &cells) {
                return Ok(false);
            }
            pager.write(left)?;
            pager.free(right_id)?;
            set_child(parent, li + 1, left_id);
            remove_cell(parent, li);
            return Ok(true);
        }

        // redistribute
        let (new_left_cells, new_right_cells, new_sep, left_rightmost): (&[Vec<u8>], &[Vec<u8>], Vec<u8>, PageId) = if is_leaf {
            let s = split_point(&cells);
            (&cells[..s], &cells[s..], leaf_cell_key(&cells[s]).to_vec(), 0)
        } else {
            let m = split_point(&cells).min(cells.len() - 2).max(1);
            (
                &cells[..m],
                &cells[m + 1..],
                internal_cell_key(&cells[m]).to_vec(),
                internal_cell_child(&cells[m]),
            )
        };
        // The parent separator may grow; make sure it still fits before touching anything.
        let old_len = cell_at(parent, li).len();
        let new_parent_cell = make_internal_cell(left_id, &new_sep);
        if new_parent_cell.len() > old_len && new_parent_cell.len() - old_len > total_free(parent) {
            return Ok(false);
        }
        let mut right = right;
        let right_next = right.next();
        let left_next = left.next();
        if is_leaf {
            left.set_next(right_id);
            right.set_next(right_next);
        } else {
            left.set_next(left_rightmost);
            right.set_next(right_next);
        }
        let _ = left_next;
        if !rebuild(&mut left, new_left_cells) || !rebuild(&mut right, new_right_cells) {
            return Err(Error::Corruption("redistribution produced oversized node".into()));
        }
        pager.write(left)?;
        pager.write(right)?;
        remove_cell(parent, li);
        if !insert_cell(parent, li, &new_parent_cell) {
            return Err(Error::Corruption("parent separator no longer fits".into()));
        }
        Ok(true)
    }

    // ------------------------------------------------------------ range scan

    /// Up to `max` entries in key order within the bounds. Re-seek with the last key
    /// (as `Excluded`) to continue; safe even if the tree changed in between.
    pub fn range(&self, pager: &mut Pager, start: Bound<&[u8]>, end: Bound<&[u8]>, max: usize) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        self.range_visit(pager, start, end, max, &mut |k, v| {
            out.push((k.to_vec(), v.to_vec()));
            Ok(())
        })?;
        Ok(out)
    }

    /// Like `range` but hands each entry to `f` as borrowed slices straight out of the cached
    /// page (no copies for inline values). Returns the number of entries visited.
    pub fn range_visit(&self, pager: &mut Pager, start: Bound<&[u8]>, end: Bound<&[u8]>, max: usize, f: &mut dyn FnMut(&[u8], &[u8]) -> Result<()>) -> Result<usize> {
        let seek: &[u8] = match start {
            Bound::Included(k) | Bound::Excluded(k) => k,
            Bound::Unbounded => &[],
        };
        let unbounded = matches!(start, Bound::Unbounded);
        // descend to the leaf without copying any page
        enum Down {
            Child(PageId),
            Leaf,
        }
        let mut pid = self.root;
        loop {
            let step = pager.with_page(pid, |p| match p.page_type() {
                Some(PageType::Internal) => Ok(Down::Child(if unbounded { child_at(p, 0) } else { child_at(p, child_index(p, seek)) })),
                Some(PageType::Leaf) => Ok(Down::Leaf),
                t => Err(Error::Corruption(format!("page {pid} has unexpected type {t:?} in tree"))),
            })??;
            match step {
                Down::Child(c) => pid = c,
                Down::Leaf => break,
            }
        }
        // walk the leaf chain in place
        enum Out {
            Done,
            NextLeaf(PageId),
            /// an overflow value needs the pager: (cell bytes, index of the following cell)
            Overflow(Vec<u8>, usize),
        }
        let mut count = 0usize;
        let mut first = true;
        let mut resume = 0usize;
        loop {
            let out = pager.with_page(pid, |leaf| -> Result<Out> {
                let mut i = if first && !unbounded { lower_bound_leaf(leaf, seek) } else { resume };
                while i < leaf.nslots() {
                    let cell = cell_at(leaf, i);
                    let k = leaf_cell_key(cell);
                    if let Bound::Excluded(s) = start {
                        if first && k == s {
                            i += 1;
                            continue;
                        }
                    }
                    let past_end = match end {
                        Bound::Included(e) => k > e,
                        Bound::Excluded(e) => k >= e,
                        Bound::Unbounded => false,
                    };
                    if past_end || count >= max {
                        return Ok(Out::Done);
                    }
                    if cell[2] != 0 {
                        return Ok(Out::Overflow(cell.to_vec(), i + 1));
                    }
                    let kl = k.len();
                    let vlen = u32::from_le_bytes(cell[3..7].try_into().unwrap()) as usize;
                    f(k, &cell[7 + kl..7 + kl + vlen])?;
                    count += 1;
                    i += 1;
                }
                Ok(if leaf.next() == NO_PAGE { Out::Done } else { Out::NextLeaf(leaf.next()) })
            })??;
            first = false;
            match out {
                Out::Done => return Ok(count),
                Out::NextLeaf(n) => {
                    pid = n;
                    resume = 0;
                }
                Out::Overflow(cell, next_idx) => {
                    let v = cell_value(pager, &cell)?;
                    f(leaf_cell_key(&cell), &v)?;
                    count += 1;
                    resume = next_idx;
                }
            }
        }
    }

    /// Convenience: all entries (tests, small trees).
    pub fn scan_all(&self, pager: &mut Pager) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.range(pager, Bound::Unbounded, Bound::Unbounded, usize::MAX)
    }

    /// Largest key in the tree.
    pub fn last_key(&self, pager: &mut Pager) -> Result<Option<Vec<u8>>> {
        let mut pid = self.root;
        loop {
            enum S {
                Down(PageId),
                Key(Option<Vec<u8>>),
            }
            let s = pager.with_page(pid, |p| match p.page_type() {
                Some(PageType::Internal) => Ok(S::Down(p.next())),
                Some(PageType::Leaf) => {
                    let n = p.nslots();
                    Ok(S::Key(if n == 0 { None } else { Some(leaf_key(p, n - 1).to_vec()) }))
                }
                t => Err(Error::Corruption(format!("page {} has unexpected type {t:?} in tree", p.id))),
            })??;
            match s {
                S::Down(c) => pid = c,
                S::Key(Some(k)) => return Ok(Some(k)),
                S::Key(None) => {
                    // rare: an empty right-most leaf left by a skipped rebalance; fall back to a scan
                    let all = self.range(pager, Bound::Unbounded, Bound::Unbounded, usize::MAX)?;
                    return Ok(all.last().map(|(k, _)| k.clone()));
                }
            }
        }
    }

    /// Largest key strictly smaller than `key`.
    pub fn pred_key(&self, pager: &mut Pager, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.pred_rec(pager, self.root, key)
    }

    fn max_key_of(&self, pager: &mut Pager, pid: PageId) -> Result<Option<Vec<u8>>> {
        let p = pager.read(pid)?;
        match p.page_type() {
            Some(PageType::Leaf) => Ok(if p.nslots() == 0 { None } else { Some(leaf_key(&p, p.nslots() - 1).to_vec()) }),
            Some(PageType::Internal) => {
                for i in (0..=p.nslots()).rev() {
                    if let Some(k) = self.max_key_of(pager, child_at(&p, i))? {
                        return Ok(Some(k));
                    }
                }
                Ok(None)
            }
            t => Err(Error::Corruption(format!("page {pid} has unexpected type {t:?} in tree"))),
        }
    }

    fn pred_rec(&self, pager: &mut Pager, pid: PageId, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let p = pager.read(pid)?;
        match p.page_type() {
            Some(PageType::Leaf) => {
                let i = lower_bound_leaf(&p, key);
                Ok(if i == 0 { None } else { Some(leaf_key(&p, i - 1).to_vec()) })
            }
            Some(PageType::Internal) => {
                // child j holds [sep_{j-1}, sep_j); keys < `key` can only be in children 0..=j
                let (mut lo, mut hi) = (0, p.nslots());
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if internal_key(&p, mid) < key {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                let j = lo;
                if let Some(k) = self.pred_rec(pager, child_at(&p, j), key)? {
                    return Ok(Some(k));
                }
                for i in (0..j).rev() {
                    if let Some(k) = self.max_key_of(pager, child_at(&p, i))? {
                        return Ok(Some(k));
                    }
                }
                Ok(None)
            }
            t => Err(Error::Corruption(format!("page {pid} has unexpected type {t:?} in tree"))),
        }
    }

    pub fn count(&self, pager: &mut Pager) -> Result<u64> {
        let mut pid = self.root;
        loop {
            let p = pager.read(pid)?;
            if p.page_type() == Some(PageType::Internal) {
                pid = child_at(&p, 0);
            } else {
                break;
            }
        }
        let mut total = 0u64;
        let mut cur = pid;
        while cur != NO_PAGE {
            let (n, next) = pager.with_page(cur, |p| (p.nslots() as u64, p.next()))?;
            total += n;
            cur = next;
        }
        Ok(total)
    }

    // ------------------------------------------------------------ validation

    /// Verify every structural invariant; returns statistics and the set of pages owned.
    pub fn check(&self, pager: &mut Pager) -> Result<TreeInfo> {
        let mut info = TreeInfo::default();
        let mut leaves: Vec<(PageId, PageId)> = Vec::new(); // (leaf id, its next)
        let mut leaf_depth: Option<usize> = None;
        self.check_node(pager, self.root, None, None, 1, &mut info, &mut leaves, &mut leaf_depth)?;
        for w in leaves.windows(2) {
            if w[0].1 != w[1].0 {
                return Err(Error::Corruption(format!("leaf {} next={} but expected {}", w[0].0, w[0].1, w[1].0)));
            }
        }
        if let Some(last) = leaves.last() {
            if last.1 != NO_PAGE {
                return Err(Error::Corruption("last leaf has a next pointer".into()));
            }
        }
        info.depth = leaf_depth.unwrap_or(0);
        Ok(info)
    }

    #[allow(clippy::too_many_arguments)]
    fn check_node(
        &self,
        pager: &mut Pager,
        pid: PageId,
        lo: Option<&[u8]>,
        hi: Option<&[u8]>,
        depth: usize,
        info: &mut TreeInfo,
        leaves: &mut Vec<(PageId, PageId)>,
        leaf_depth: &mut Option<usize>,
    ) -> Result<()> {
        let bad = |m: String| Error::Corruption(format!("page {pid}: {m}"));
        if !info.pages.insert(pid) {
            return Err(bad("reachable twice".into()));
        }
        let p = pager.read(pid)?;
        // slotted-layout sanity
        let n = p.nslots();
        let mut live = 0usize;
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for i in 0..n {
            let off = slot_off(&p, i);
            if off < p.free_ptr() || off >= PAGE_SIZE {
                return Err(bad(format!("slot {i} offset {off} outside cell area")));
            }
            let sz = cell_size_at(&p, off);
            if off + sz > PAGE_SIZE {
                return Err(bad(format!("cell {i} runs off the page")));
            }
            live += sz;
            spans.push((off, off + sz));
        }
        spans.sort();
        for w in spans.windows(2) {
            if w[0].1 > w[1].0 {
                return Err(bad("overlapping cells".into()));
            }
        }
        if PAGE_SIZE - p.free_ptr() != live + p.frag() {
            return Err(bad(format!("space accounting off: area={} live={} frag={}", PAGE_SIZE - p.free_ptr(), live, p.frag())));
        }
        if HEADER_SIZE + 2 * n > p.free_ptr() {
            return Err(bad("slot array overlaps cells".into()));
        }
        match p.page_type() {
            Some(PageType::Leaf) => {
                match leaf_depth {
                    None => *leaf_depth = Some(depth),
                    Some(d) if *d != depth => return Err(bad(format!("leaf at depth {depth}, others at {d}"))),
                    _ => {}
                }
                info.leaf_pages += 1;
                let mut prev: Option<Vec<u8>> = None;
                for i in 0..n {
                    let cell = cell_at(&p, i);
                    let k = leaf_cell_key(cell);
                    if k.len() > MAX_KEY {
                        return Err(bad("oversized key".into()));
                    }
                    if let Some(l) = lo {
                        if k < l {
                            return Err(bad("key below lower bound".into()));
                        }
                    }
                    if let Some(h) = hi {
                        if k >= h {
                            return Err(bad("key at/above upper bound".into()));
                        }
                    }
                    if let Some(pk) = &prev {
                        if pk.as_slice() >= k {
                            return Err(bad("keys not strictly ascending".into()));
                        }
                    }
                    prev = Some(k.to_vec());
                    if cell[2] == 1 {
                        let kl = k.len();
                        let first = u32::from_le_bytes(cell[7 + kl..7 + kl + 4].try_into().unwrap());
                        let total = u32::from_le_bytes(cell[3..7].try_into().unwrap()) as usize;
                        let mut cur = first;
                        let mut got = 0usize;
                        while cur != NO_PAGE {
                            if !info.pages.insert(cur) {
                                return Err(bad("overflow page reachable twice".into()));
                            }
                            info.overflow_pages += 1;
                            let (len, next, ty) = pager.with_page(cur, |o| (o.get_u32(OFF_OVF_LEN) as usize, o.next(), o.page_type()))?;
                            if ty != Some(PageType::Overflow) {
                                return Err(bad("overflow chain hits non-overflow page".into()));
                            }
                            got += len;
                            cur = next;
                        }
                        if got != total {
                            return Err(bad("overflow length mismatch".into()));
                        }
                    }
                    info.entries += 1;
                }
                leaves.push((pid, p.next()));
                Ok(())
            }
            Some(PageType::Internal) => {
                info.internal_pages += 1;
                let mut prev: Option<Vec<u8>> = None;
                for i in 0..n {
                    let k = internal_key(&p, i);
                    if let Some(l) = lo {
                        if k < l {
                            return Err(bad("separator below lower bound".into()));
                        }
                    }
                    if let Some(h) = hi {
                        if k >= h {
                            return Err(bad("separator at/above upper bound".into()));
                        }
                    }
                    if let Some(pk) = &prev {
                        if pk.as_slice() >= k {
                            return Err(bad("separators not strictly ascending".into()));
                        }
                    }
                    prev = Some(k.to_vec());
                }
                if n == 0 && pid != self.root {
                    return Err(bad("empty non-root internal node".into()));
                }
                for i in 0..=n {
                    let child_lo = if i == 0 { lo.map(|x| x.to_vec()) } else { Some(internal_key(&p, i - 1).to_vec()) };
                    let child_hi = if i == n { hi.map(|x| x.to_vec()) } else { Some(internal_key(&p, i).to_vec()) };
                    let c = child_at(&p, i);
                    self.check_node(pager, c, child_lo.as_deref(), child_hi.as_deref(), depth + 1, info, leaves, leaf_depth)?;
                }
                Ok(())
            }
            t => Err(bad(format!("unexpected page type {t:?}"))),
        }
    }

    /// Human-readable dump of one tree page (debug command).
pub fn describe_page(p: &Page, max_cells: usize) -> String {
    use crate::value::decode_key_values;
    let fmt_key = |k: &[u8]| -> String {
        let (vals, rest) = decode_key_values(k);
        let mut s: Vec<String> = vals.iter().map(|v| v.render()).collect();
        if !rest.is_empty() {
            s.push(format!("+0x{}", rest.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        }
        s.join(", ")
    };
    let mut out = format!(
        "page {} type={:?} lsn={} cells={} next={} free_ptr={} frag={} used={}B crc={}
",
        p.id,
        p.page_type(),
        p.lsn(),
        p.nslots(),
        p.next(),
        p.free_ptr(),
        p.frag(),
        used_bytes(p),
        if p.verify() { "ok" } else { "BAD" }
    );
    match p.page_type() {
        Some(PageType::Leaf) => {
            for i in 0..p.nslots().min(max_cells) {
                let c = cell_at(p, i);
                let k = leaf_cell_key(c);
                let vlen = u32::from_le_bytes(c[3..7].try_into().unwrap());
                out += &format!("  [{i}] key=({}) value={}B{}
", fmt_key(k), vlen, if c[2] == 1 { " (overflow)" } else { "" });
            }
        }
        Some(PageType::Internal) => {
            for i in 0..p.nslots().min(max_cells) {
                let c = cell_at(p, i);
                out += &format!("  [{i}] child={} < key=({})
", internal_cell_child(c), fmt_key(internal_cell_key(c)));
            }
            out += &format!("  right-most child={}
", p.next());
        }
        Some(PageType::Overflow) => out += &format!("  overflow chunk of {} bytes, next={}
", p.get_u32(OFF_OVF_LEN), p.next()),
        _ => {}
    }
    if p.nslots() > max_cells {
        out += &format!("  ... {} more cells
", p.nslots() - max_cells);
    }
    out
}

/// Free every page of the tree except the root, then empty the root (used by DROP).
    pub fn destroy(&self, pager: &mut Pager) -> Result<()> {
        let info = self.check(pager)?;
        for pid in info.pages {
            pager.free(pid)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pager::tests::tmp;
    use crate::rng::Rng;
    use std::collections::BTreeMap;

    fn leak_free(pager: &mut Pager, tree: &BTree) {
        let info = tree.check(pager).unwrap();
        let mut free = HashSet::new();
        let mut cur = pager.free_head().unwrap();
        while cur != 0 {
            assert!(free.insert(cur));
            cur = pager.with_page(cur, |p| p.next()).unwrap();
        }
        assert!(info.pages.is_disjoint(&free), "tree page also in free list");
        assert_eq!(
            info.pages.len() + free.len() + 1,
            pager.page_count() as usize,
            "page leak: tree={} free={} total={}",
            info.pages.len(),
            free.len(),
            pager.page_count()
        );
    }

    fn key(n: u32) -> Vec<u8> {
        n.to_be_bytes().to_vec()
    }

    #[test]
    fn basic_insert_get_replace_delete() {
        let path = tmp("bt_basic");
        let mut pg = Pager::open(&path, 64).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        assert_eq!(t.get(&mut pg, b"a").unwrap(), None);
        assert!(!t.insert(&mut pg, b"a", b"1").unwrap());
        assert!(!t.insert(&mut pg, b"b", b"2").unwrap());
        assert!(t.insert(&mut pg, b"a", b"11").unwrap());
        assert_eq!(t.get(&mut pg, b"a").unwrap().unwrap(), b"11");
        assert_eq!(t.get(&mut pg, b"b").unwrap().unwrap(), b"2");
        assert!(t.delete(&mut pg, b"a").unwrap());
        assert!(!t.delete(&mut pg, b"a").unwrap());
        assert_eq!(t.get(&mut pg, b"a").unwrap(), None);
        assert_eq!(t.count(&mut pg).unwrap(), 1);
        // empty key and empty value
        t.insert(&mut pg, b"", b"").unwrap();
        assert_eq!(t.get(&mut pg, b"").unwrap().unwrap(), b"");
        assert!(t.insert(&mut pg, &vec![0u8; MAX_KEY + 1], b"x").is_err());
        t.insert(&mut pg, &vec![7u8; MAX_KEY], b"x").unwrap();
        leak_free(&mut pg, &t);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn ascending_descending_and_random_order_inserts() {
        for mode in 0..3 {
            let path = tmp(&format!("bt_order{mode}"));
            let mut pg = Pager::open(&path, 128).unwrap();
            let t = BTree::create(&mut pg).unwrap();
            let n = 30_000u32;
            let mut order: Vec<u32> = (0..n).collect();
            match mode {
                1 => order.reverse(),
                2 => {
                    let mut r = Rng::new(5);
                    for i in (1..order.len()).rev() {
                        order.swap(i, r.below(i as u64 + 1) as usize);
                    }
                }
                _ => {}
            }
            for &k in &order {
                t.insert(&mut pg, &key(k), &k.to_le_bytes()).unwrap();
            }
            let info = t.check(&mut pg).unwrap();
            assert_eq!(info.entries, n as u64);
            assert!(info.depth >= 2);
            let all = t.scan_all(&mut pg).unwrap();
            assert_eq!(all.len(), n as usize);
            for (i, (k, v)) in all.iter().enumerate() {
                assert_eq!(k, &key(i as u32));
                assert_eq!(v, &(i as u32).to_le_bytes());
            }
            leak_free(&mut pg, &t);
            std::fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn sequential_fill_factor_is_high() {
        let path = tmp("bt_fill");
        let mut pg = Pager::open(&path, 128).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        for k in 0..50_000u32 {
            t.insert(&mut pg, &key(k), &[0u8; 20]).unwrap();
        }
        let info = t.check(&mut pg).unwrap();
        // 50k * (7+4+20+2) bytes = ~1.6MB => ~205 pages if perfectly packed
        assert!(info.leaf_pages < 260, "leaf pages = {}", info.leaf_pages);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn delete_all_collapses_tree_and_frees_pages() {
        let path = tmp("bt_delall");
        let mut pg = Pager::open(&path, 128).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        let n = 20_000u32;
        for k in 0..n {
            t.insert(&mut pg, &key(k), &[k as u8; 30]).unwrap();
        }
        let peak = pg.page_count();
        let mut order: Vec<u32> = (0..n).collect();
        let mut r = Rng::new(9);
        for i in (1..order.len()).rev() {
            order.swap(i, r.below(i as u64 + 1) as usize);
        }
        for (i, &k) in order.iter().enumerate() {
            assert!(t.delete(&mut pg, &key(k)).unwrap());
            if i % 4000 == 0 {
                t.check(&mut pg).unwrap();
            }
        }
        let info = t.check(&mut pg).unwrap();
        assert_eq!(info.entries, 0);
        assert_eq!(info.pages.len(), 1, "only the root should remain");
        leak_free(&mut pg, &t);
        // pages are reused, file does not grow when refilling
        for k in 0..n {
            t.insert(&mut pg, &key(k), &[1u8; 30]).unwrap();
        }
        assert!(pg.page_count() <= peak + 2, "file grew {} -> {}", peak, pg.page_count());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn overflow_values() {
        let path = tmp("bt_ovf");
        let mut pg = Pager::open(&path, 64).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        let mut r = Rng::new(3);
        let sizes = [MAX_INLINE, MAX_INLINE + 1, 8160, 8161, 20_000, 100_000];
        let vals: Vec<Vec<u8>> = sizes.iter().map(|&s| r.bytes(s)).collect();
        for (i, v) in vals.iter().enumerate() {
            t.insert(&mut pg, &key(i as u32), v).unwrap();
        }
        for (i, v) in vals.iter().enumerate() {
            assert_eq!(&t.get(&mut pg, &key(i as u32)).unwrap().unwrap(), v);
        }
        leak_free(&mut pg, &t);
        // replace big with small and small with big
        t.insert(&mut pg, &key(5), b"tiny").unwrap();
        let big = r.bytes(50_000);
        t.insert(&mut pg, &key(0), &big).unwrap();
        assert_eq!(t.get(&mut pg, &key(5)).unwrap().unwrap(), b"tiny");
        assert_eq!(t.get(&mut pg, &key(0)).unwrap().unwrap(), big);
        leak_free(&mut pg, &t);
        for i in 0..sizes.len() {
            t.delete(&mut pg, &key(i as u32)).unwrap();
        }
        let info = t.check(&mut pg).unwrap();
        assert_eq!(info.pages.len(), 1);
        leak_free(&mut pg, &t);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn pred_key_matches_model() {
        let path = tmp("bt_pred");
        let mut pg = Pager::open(&path, 64).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        let mut model = BTreeMap::new();
        let mut r = Rng::new(77);
        for _ in 0..6000 {
            let k = key(r.below(20_000) as u32 * 3);
            t.insert(&mut pg, &k, b"v").unwrap();
            model.insert(k, ());
        }
        for _ in 0..3000 {
            let k = key(r.below(61_000) as u32);
            let want = model.range(..k.clone()).next_back().map(|(a, _)| a.clone());
            assert_eq!(t.pred_key(&mut pg, &k).unwrap(), want);
        }
        assert_eq!(t.pred_key(&mut pg, &[]).unwrap(), None);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn range_scans_and_bounds() {
        let path = tmp("bt_range");
        let mut pg = Pager::open(&path, 64).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        for k in (0..5000u32).step_by(2) {
            t.insert(&mut pg, &key(k), &key(k)).unwrap();
        }
        let a = key(100);
        let b = key(200);
        let v = t.range(&mut pg, Bound::Included(&a), Bound::Included(&b), usize::MAX).unwrap();
        assert_eq!(v.len(), 51);
        let v = t.range(&mut pg, Bound::Excluded(&a), Bound::Excluded(&b), usize::MAX).unwrap();
        assert_eq!(v.len(), 49);
        assert_eq!(v[0].0, key(102));
        // start at an absent key
        let c = key(101);
        let v = t.range(&mut pg, Bound::Included(&c), Bound::Unbounded, 3).unwrap();
        assert_eq!(v.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), vec![key(102), key(104), key(106)]);
        // chunked continuation reproduces the full scan
        let mut got = Vec::new();
        let mut start: Bound<Vec<u8>> = Bound::Unbounded;
        loop {
            let chunk = {
                let s = match &start {
                    Bound::Unbounded => Bound::Unbounded,
                    Bound::Excluded(k) => Bound::Excluded(k.as_slice()),
                    Bound::Included(k) => Bound::Included(k.as_slice()),
                };
                t.range(&mut pg, s, Bound::Unbounded, 97).unwrap()
            };
            if chunk.is_empty() {
                break;
            }
            start = Bound::Excluded(chunk.last().unwrap().0.clone());
            got.extend(chunk);
        }
        assert_eq!(got.len(), 2500);
        let empty = t.range(&mut pg, Bound::Included(&key(9999)), Bound::Unbounded, 10).unwrap();
        assert!(empty.is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn persists_across_reopen() {
        let path = tmp("bt_persist");
        let root;
        {
            let mut pg = Pager::open(&path, 32).unwrap();
            let t = BTree::create(&mut pg).unwrap();
            root = t.root;
            pg.set_catalog_root(root).unwrap();
            for k in 0..10_000u32 {
                t.insert(&mut pg, &key(k), &k.to_le_bytes()).unwrap();
            }
        }
        let mut pg = Pager::open(&path, 32).unwrap();
        let t = BTree::open(pg.catalog_root().unwrap());
        assert_eq!(t.root, root);
        assert_eq!(t.check(&mut pg).unwrap().entries, 10_000);
        assert_eq!(t.get(&mut pg, &key(7777)).unwrap().unwrap(), 7777u32.to_le_bytes());
        assert!(pg.integrity_check().unwrap().is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn variable_length_keys_with_shared_prefixes() {
        let path = tmp("bt_varkeys");
        let mut pg = Pager::open(&path, 64).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        let mut model = BTreeMap::new();
        let mut r = Rng::new(21);
        for _ in 0..8000 {
            let len = r.below(300) as usize;
            let mut k = vec![b'p'; 20];
            k.extend(r.bytes(len).iter().map(|b| b % 4));
            let vl = r.below(50) as usize;
            let v = r.bytes(vl);
            t.insert(&mut pg, &k, &v).unwrap();
            model.insert(k, v);
        }
        let got = t.scan_all(&mut pg).unwrap();
        let want: Vec<_> = model.into_iter().collect();
        assert_eq!(got, want);
        leak_free(&mut pg, &t);
        std::fs::remove_file(&path).ok();
    }

    /// PRD gate: 1,000,000 random operations keep the tree valid and equal to a model.
    /// Default 200k ops; RDB_GATE_OPS=1000000 for the full gate.
    #[test]
    fn gate_random_operations_keep_tree_valid() {
        let ops: usize = std::env::var("RDB_GATE_OPS").ok().and_then(|v| v.parse().ok()).unwrap_or(200_000);
        let path = tmp("bt_gate");
        let mut pg = Pager::open(&path, 256).unwrap();
        let t = BTree::create(&mut pg).unwrap();
        let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        let mut r = Rng::new(0xC0FFEE);
        let space = 40_000u64;
        let check_every = (ops / 20).max(1);
        for i in 0..ops {
            let kn = r.below(space) as u32;
            let mut k = key(kn);
            if kn % 7 == 0 {
                k.extend(r.bytes((kn % 40) as usize));
            }
            match r.below(10) {
                0..=4 => {
                    let sz = match r.below(100) {
                        0 => 1500 + r.below(30_000) as usize,
                        1..=6 => 100 + r.below(1300) as usize,
                        _ => r.below(100) as usize,
                    };
                    let v = r.bytes(sz);
                    let replaced = t.insert(&mut pg, &k, &v).unwrap();
                    assert_eq!(replaced, model.insert(k, v).is_some());
                }
                5..=7 => {
                    let removed = t.delete(&mut pg, &k).unwrap();
                    assert_eq!(removed, model.remove(&k).is_some());
                }
                8 => {
                    assert_eq!(t.get(&mut pg, &k).unwrap(), model.get(&k).cloned());
                }
                _ => {
                    let lim = 1 + r.below(20) as usize;
                    let got = t.range(&mut pg, Bound::Included(&k), Bound::Unbounded, lim).unwrap();
                    let want: Vec<_> = model.range(k.clone()..).take(lim).map(|(a, b)| (a.clone(), b.clone())).collect();
                    assert_eq!(got, want);
                }
            }
            if (i + 1) % check_every == 0 {
                let info = t.check(&mut pg).unwrap();
                assert_eq!(info.entries as usize, model.len());
            }
        }
        let got = t.scan_all(&mut pg).unwrap();
        assert_eq!(got.len(), model.len());
        assert!(got.iter().zip(model.iter()).all(|(a, b)| &a.0 == b.0 && &a.1 == b.1));
        leak_free(&mut pg, &t);
        // drain and verify full reclamation
        for k in model.keys().cloned().collect::<Vec<_>>() {
            assert!(t.delete(&mut pg, &k).unwrap());
        }
        assert_eq!(t.check(&mut pg).unwrap().pages.len(), 1);
        leak_free(&mut pg, &t);
        assert!(pg.integrity_check().unwrap().is_empty());
        std::fs::remove_file(&path).ok();
    }
}
