//! Pager: 8 KB pages on disk, checksum verification on every disk read,
//! LRU page cache with pinning, free-list, and a meta page (page 0).
//!
//! Pages are handed out by value (`read`) and put back with `write`; the cache
//! owns the canonical copy.
//!
//! Transactions (`begin_txn` .. `commit_txn` / `rollback_txn`) keep an undo journal of
//! before-images. When a WAL is attached the pager also enforces write-ahead logging:
//!   * commit appends one record per modified page (before + after image) and a COMMIT record;
//!   * a dirty page that is evicted mid-transaction ("steal") is logged first;
//!   * no page reaches the data file before the WAL is durable up to that page's LSN.

use crate::error::{Error, Result};
use crate::io::{Io, RealFile};
use crate::page::{Page, PageId, PageType, HEADER_SIZE, PAGE_SIZE};
use crate::wal::Wal;
use crate::sync::FxMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"RDBFILE1";
const META_MAGIC: usize = HEADER_SIZE; // 8 bytes
const META_PAGE_SIZE: usize = HEADER_SIZE + 8; // u32
const META_PAGE_COUNT: usize = HEADER_SIZE + 12; // u32
pub const META_PAGE_COUNT_OFF: usize = META_PAGE_COUNT;
const META_FREE_HEAD: usize = HEADER_SIZE + 16; // u32
const META_CATALOG: usize = HEADER_SIZE + 20; // u32
/// First meta-page byte free for upper layers.
pub const META_USER: usize = HEADER_SIZE + 64;

pub fn read_exact_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    let mut io = RealFileRef(f);
    io.read(buf, off)
}

pub fn write_all_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<()> {
    let mut io = RealFileRef(f);
    io.write(buf, off)
}

struct RealFileRef<'a>(&'a File);
impl RealFileRef<'_> {
    #[cfg(unix)]
    fn read(&mut self, mut buf: &mut [u8], mut off: u64) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = std::os::unix::fs::FileExt::read_at(self.0, buf, off)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    #[cfg(windows)]
    fn read(&mut self, mut buf: &mut [u8], mut off: u64) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = std::os::windows::fs::FileExt::seek_read(self.0, buf, off)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    #[cfg(unix)]
    fn write(&mut self, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = std::os::unix::fs::FileExt::write_at(self.0, buf, off)?;
            buf = &buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    #[cfg(windows)]
    fn write(&mut self, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = std::os::windows::fs::FileExt::seek_write(self.0, buf, off)?;
            buf = &buf[n..];
            off += n as u64;
        }
        Ok(())
    }
}

/// Diagnostics for the crash tests: pages logged by eviction mid-transaction / compensated on rollback.
pub static STEAL_LOGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static ABORT_LOGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

const NIL: usize = usize::MAX;

struct LNode {
    prev: usize,
    next: usize,
    id: PageId,
}

/// Intrusive doubly-linked LRU list over a slab: touch/insert/remove are O(1) pointer updates with
/// no allocation (the page cache is hit on every page access, under the global pager lock).
struct LruList {
    nodes: Vec<LNode>,
    head: usize, // most recently used
    tail: usize, // least recently used
    free: Vec<usize>,
}

impl LruList {
    fn new() -> LruList {
        LruList { nodes: Vec::new(), head: NIL, tail: NIL, free: Vec::new() }
    }

    fn unlink(&mut self, i: usize) {
        let (p, n) = (self.nodes[i].prev, self.nodes[i].next);
        if p != NIL {
            self.nodes[p].next = n;
        } else {
            self.head = n;
        }
        if n != NIL {
            self.nodes[n].prev = p;
        } else {
            self.tail = p;
        }
    }

    fn link_front(&mut self, i: usize) {
        self.nodes[i].prev = NIL;
        self.nodes[i].next = self.head;
        if self.head != NIL {
            let h = self.head;
            self.nodes[h].prev = i;
        } else {
            self.tail = i;
        }
        self.head = i;
    }

    fn insert(&mut self, id: PageId) -> usize {
        let i = match self.free.pop() {
            Some(i) => {
                self.nodes[i].id = id;
                i
            }
            None => {
                self.nodes.push(LNode { prev: NIL, next: NIL, id });
                self.nodes.len() - 1
            }
        };
        self.link_front(i);
        i
    }

    fn touch(&mut self, i: usize) {
        if self.head != i {
            self.unlink(i);
            self.link_front(i);
        }
    }

    fn remove(&mut self, i: usize) {
        self.unlink(i);
        self.free.push(i);
    }

}

struct Frame {
    page: Page,
    dirty: bool,
    pins: u32,
    node: usize,
}

#[derive(Default, Clone, Debug)]
pub struct PagerStats {
    pub hits: u64,
    pub misses: u64,
    pub disk_reads: u64,
    pub disk_writes: u64,
    pub evictions: u64,
}

/// Undo journal: before-images of every page first modified inside a transaction/statement.
/// `None` means the page did not exist when the journal started.
pub struct Journal {
    txid: u64,
    start_count: u32,
    before: FxMap<PageId, Option<Page>>,
    /// some change of this transaction was appended to the WAL (steal or commit)
    logged: bool,
}

pub type FlushHook = Box<dyn FnMut(u64) -> Result<()> + Send>;

pub struct Pager {
    io: Box<dyn Io>,
    cache: FxMap<PageId, Frame>,
    lru: LruList,
    capacity: usize,
    pub stats: PagerStats,
    flush_hook: Option<FlushHook>,
    txn: Option<Journal>,
    stmt: Option<Journal>,
    wal: Option<Arc<Wal>>,
}

impl Pager {
    /// Open (creating if needed) a database file with a cache of `capacity` pages and no WAL.
    pub fn open<P: AsRef<Path>>(path: P, capacity: usize) -> Result<Pager> {
        Self::open_with(Box::new(RealFile::open(path)?), capacity, None)
    }

    pub fn open_with(mut io: Box<dyn Io>, capacity: usize, wal: Option<Arc<Wal>>) -> Result<Pager> {
        let len = io.len()?;
        let mut pager = Pager {
            io,
            cache: FxMap::default(),
            lru: LruList::new(),
            capacity: capacity.max(8),
            stats: PagerStats::default(),
            flush_hook: None,
            txn: None,
            stmt: None,
            wal,
        };
        let mut fresh = len < PAGE_SIZE as u64;
        if !fresh && len == PAGE_SIZE as u64 {
            // a torn first write of a brand-new file: nothing else exists, so start over
            let mut buf = vec![0u8; PAGE_SIZE];
            pager.io.read_at(0, &mut buf)?;
            if !Page::from_bytes(0, &buf).verify() {
                fresh = true;
            }
        }
        if fresh {
            pager.io.set_len(0)?;
            let mut meta = Page::new(0, PageType::Meta);
            meta.buf[META_MAGIC..META_MAGIC + 8].copy_from_slice(MAGIC);
            meta.set_u32(META_PAGE_SIZE, PAGE_SIZE as u32);
            meta.set_u32(META_PAGE_COUNT, 1);
            meta.set_u32(META_FREE_HEAD, 0);
            meta.set_u32(META_CATALOG, 0);
            pager.insert(meta, true)?;
            pager.pin(0)?;
            pager.flush()?;
        } else {
            if len % PAGE_SIZE as u64 != 0 {
                return Err(Error::Corruption(format!("file length {len} is not a multiple of page size")));
            }
            let meta = pager.load_from_disk(0)?;
            if &meta.buf[META_MAGIC..META_MAGIC + 8] != MAGIC {
                return Err(Error::Corruption("bad magic".into()));
            }
            if meta.get_u32(META_PAGE_SIZE) as usize != PAGE_SIZE {
                return Err(Error::Corruption("page size mismatch".into()));
            }
            pager.insert(meta, false)?;
            pager.pin(0)?;
        }
        Ok(pager)
    }

    pub fn wal(&self) -> Option<Arc<Wal>> {
        self.wal.clone()
    }

    pub fn set_flush_hook(&mut self, hook: Option<FlushHook>) {
        self.flush_hook = hook;
    }

    fn touch(&mut self, id: PageId) {
        if let Some(f) = self.cache.get(&id) {
            self.lru.touch(f.node);
        }
    }

    /// Write one page to the data file, honouring the write-ahead rule.
    fn write_to_disk(&mut self, mut page: Page) -> Result<()> {
        if let Some(wal) = self.wal.clone() {
            // a page of the running transaction that was never logged: log it now ("steal")
            if let Some(j) = self.txn.as_mut() {
                if let Some(before) = j.before.get(&page.id) {
                    wal.log_page(j.txid, before.as_ref(), &mut page);
                    j.logged = true;
                    STEAL_LOGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if let Some(f) = self.cache.get_mut(&page.id) {
                        f.page.set_lsn(page.lsn());
                    }
                }
            }
            wal.sync_to(page.lsn())?;
            debug_assert!(wal.durable_lsn() >= page.lsn(), "write-ahead rule violated for page {}", page.id);
        }
        if let Some(h) = self.flush_hook.as_mut() {
            h(page.lsn())?;
        }
        page.seal();
        self.io.write_at(page.id as u64 * PAGE_SIZE as u64, &page.buf[..])?;
        self.stats.disk_writes += 1;
        Ok(())
    }

    fn evict_one(&mut self) -> Result<()> {
        // least recently used page that is not pinned
        let mut cur = self.lru.tail;
        let mut victim = None;
        while cur != NIL {
            let id = self.lru.nodes[cur].id;
            if self.cache[&id].pins == 0 {
                victim = Some(id);
                break;
            }
            cur = self.lru.nodes[cur].prev;
        }
        let id = victim.ok_or(Error::CacheFull)?;
        let frame = self.cache.remove(&id).unwrap();
        self.lru.remove(frame.node);
        if frame.dirty {
            if let Err(e) = self.write_to_disk(frame.page.clone()) {
                // keep the page in the cache so nothing is lost
                let node = self.lru.insert(id);
                self.cache.insert(id, Frame { node, ..frame });
                return Err(e);
            }
        }
        self.stats.evictions += 1;
        Ok(())
    }

    fn record_before(&mut self, id: PageId) -> Result<()> {
        let need_txn = self.txn.as_ref().is_some_and(|j| !j.before.contains_key(&id));
        let need_stmt = self.stmt.as_ref().is_some_and(|j| !j.before.contains_key(&id));
        if !need_txn && !need_stmt {
            return Ok(());
        }
        let existing = |j: &Journal| id < j.start_count;
        let want_cur = (need_txn && existing(self.txn.as_ref().unwrap())) || (need_stmt && existing(self.stmt.as_ref().unwrap()));
        let cur: Option<Page> = if want_cur {
            self.ensure_cached(id)?;
            Some(self.cache[&id].page.clone())
        } else {
            None
        };
        if need_txn {
            let j = self.txn.as_mut().unwrap();
            let b = if existing(j) { cur.clone() } else { None };
            j.before.insert(id, b);
        }
        if need_stmt {
            let j = self.stmt.as_mut().unwrap();
            let b = if existing(j) { cur } else { None };
            j.before.insert(id, b);
        }
        Ok(())
    }

    fn insert(&mut self, page: Page, dirty: bool) -> Result<()> {
        if dirty {
            self.record_before(page.id)?;
        }
        let id = page.id;
        if let Some(f) = self.cache.get_mut(&id) {
            f.page = page;
            f.dirty |= dirty;
            self.touch(id);
            return Ok(());
        }
        while self.cache.len() >= self.capacity {
            self.evict_one()?;
        }
        let node = self.lru.insert(id);
        self.cache.insert(id, Frame { page, dirty, pins: 0, node });
        Ok(())
    }

    fn load_from_disk(&mut self, id: PageId) -> Result<Page> {
        let mut buf = vec![0u8; PAGE_SIZE];
        self.io
            .read_at(id as u64 * PAGE_SIZE as u64, &mut buf)
            .map_err(|e| Error::Corruption(format!("page {id}: short read ({e})")))?;
        self.stats.disk_reads += 1;
        let page = Page::from_bytes(id, &buf);
        if !page.verify() {
            return Err(Error::Corruption(format!("page {id}: checksum mismatch")));
        }
        Ok(page)
    }

    fn ensure_cached(&mut self, id: PageId) -> Result<()> {
        if self.cache.contains_key(&id) {
            self.stats.hits += 1;
            self.touch(id);
            return Ok(());
        }
        if id >= self.page_count_inner() {
            return Err(Error::Invalid(format!("page {id} out of range")));
        }
        self.stats.misses += 1;
        let p = self.load_from_disk(id)?;
        self.insert(p, false)
    }

    fn page_count_inner(&self) -> u32 {
        // meta page is pinned for the pager's whole life
        self.cache[&0].page.get_u32(META_PAGE_COUNT)
    }

    /// Copy of a page (checksum verified if it had to come from disk).
    pub fn read(&mut self, id: PageId) -> Result<Page> {
        self.ensure_cached(id)?;
        Ok(self.cache[&id].page.clone())
    }

    /// Zero-copy read access.
    pub fn with_page<R>(&mut self, id: PageId, f: impl FnOnce(&Page) -> R) -> Result<R> {
        // one lookup on a cache hit
        if let Some(fr) = self.cache.get(&id) {
            self.stats.hits += 1;
            self.lru.touch(fr.node);
            return Ok(f(&fr.page));
        }
        self.ensure_cached(id)?;
        Ok(f(&self.cache[&id].page))
    }

    /// Store a page into the cache and mark it dirty.
    pub fn write(&mut self, page: Page) -> Result<()> {
        if page.id >= self.page_count_inner() {
            return Err(Error::Invalid(format!("write to unallocated page {}", page.id)));
        }
        self.insert(page, true)
    }

    pub fn pin(&mut self, id: PageId) -> Result<()> {
        self.ensure_cached(id)?;
        self.cache.get_mut(&id).unwrap().pins += 1;
        Ok(())
    }

    pub fn unpin(&mut self, id: PageId) {
        if let Some(f) = self.cache.get_mut(&id) {
            f.pins = f.pins.saturating_sub(1);
        }
    }

    /// Allocate a page of the given type (reusing the free list first).
    pub fn allocate(&mut self, ty: PageType) -> Result<PageId> {
        let mut meta = self.read(0)?;
        let head = meta.get_u32(META_FREE_HEAD);
        let id = if head != 0 {
            let freed = self.read(head)?;
            if freed.page_type() != Some(PageType::Free) {
                return Err(Error::Corruption(format!("free-list page {head} is not free")));
            }
            meta.set_u32(META_FREE_HEAD, freed.next());
            head
        } else {
            let n = meta.get_u32(META_PAGE_COUNT);
            meta.set_u32(META_PAGE_COUNT, n + 1);
            n
        };
        self.write(meta)?;
        self.insert(Page::new(id, ty), true)?;
        Ok(id)
    }

    /// Return a page to the free list.
    pub fn free(&mut self, id: PageId) -> Result<()> {
        if id == 0 {
            return Err(Error::Invalid("cannot free meta page".into()));
        }
        let mut meta = self.read(0)?;
        let mut p = Page::new(id, PageType::Free);
        p.set_next(meta.get_u32(META_FREE_HEAD));
        meta.set_u32(META_FREE_HEAD, id);
        self.write(p)?;
        self.write(meta)?;
        Ok(())
    }

    // ------------------------------------------------------------ transactions

    pub fn begin_txn(&mut self) -> Result<()> {
        self.begin_txn_as(0)
    }

    pub fn begin_txn_as(&mut self, txid: u64) -> Result<()> {
        if self.txn.is_some() {
            return Err(Error::Invalid("transaction already active".into()));
        }
        self.txn = Some(Journal { txid, start_count: self.page_count_inner(), before: FxMap::default(), logged: false });
        Ok(())
    }

    pub fn begin_stmt(&mut self) -> Result<()> {
        let txid = self.txn.as_ref().map(|j| j.txid).unwrap_or(0);
        self.stmt = Some(Journal { txid, start_count: self.page_count_inner(), before: FxMap::default(), logged: false });
        Ok(())
    }

    pub fn end_stmt(&mut self) {
        self.stmt = None;
    }

    /// Pages modified so far in the active transaction.
    pub fn txn_pages(&self) -> Vec<PageId> {
        self.txn.as_ref().map(|j| j.before.keys().copied().collect()).unwrap_or_default()
    }

    pub fn in_txn(&self) -> bool {
        self.txn.is_some()
    }

    fn restore(&mut self, j: &mut Journal) -> Result<Vec<PageId>> {
        // journaling is off while restoring (callers take the journals out first)
        let mut restored = Vec::new();
        let entries: Vec<(PageId, Option<Page>)> = j.before.drain().collect();
        for (id, before) in entries {
            match before {
                Some(p) => {
                    self.insert(p, true)?;
                    restored.push(id);
                }
                None => {
                    if let Some(f) = self.cache.remove(&id) {
                        self.lru.remove(f.node);
                    }
                }
            }
        }
        Ok(restored)
    }

    /// Undo everything since `begin_stmt`.
    pub fn rollback_stmt(&mut self) -> Result<()> {
        let Some(mut j) = self.stmt.take() else { return Ok(()) };
        let txn = self.txn.take();
        let r = self.restore(&mut j).map(|_| ());
        self.txn = txn;
        r
    }

    /// Undo everything since `begin_txn`. If part of the transaction already reached the log,
    /// the undo is logged too (compensation records + ABORT_DONE) so recovery stays correct.
    pub fn rollback_txn(&mut self) -> Result<()> {
        self.stmt = None;
        let Some(mut j) = self.txn.take() else { return Ok(()) };
        let restored = self.restore(&mut j)?;
        if j.logged {
            if let Some(wal) = self.wal.clone() {
                for id in restored {
                    let mut page = self.cache[&id].page.clone();
                    wal.log_page(j.txid, None, &mut page);
                    self.cache.get_mut(&id).unwrap().page.set_lsn(page.lsn());
                }
                wal.log_abort_done(j.txid);
                ABORT_LOGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        Ok(())
    }

    /// Finish the transaction. With a WAL this appends every modified page and the COMMIT
    /// record (not yet fsynced) and returns the commit LSN; callers `sync_to` it (group commit).
    pub fn commit_txn(&mut self) -> Result<u64> {
        self.stmt = None;
        let Some(j) = self.txn.take() else { return Ok(0) };
        let Some(wal) = self.wal.clone() else { return Ok(0) };
        let mut ids: Vec<PageId> = j.before.keys().copied().collect();
        ids.sort_unstable();
        if ids.is_empty() {
            return Ok(0);
        }
        let count = self.page_count_inner();
        for id in ids {
            if id >= count {
                continue; // allocated and then rolled back by a failed statement
            }
            let mut page = self.read(id)?;
            let before = j.before.get(&id).and_then(|b| b.as_ref());
            wal.log_page(j.txid, before, &mut page);
            self.insert(page, true)?; // keeps the stamped LSN in the cache
        }
        Ok(wal.log_commit(j.txid))
    }

    pub fn page_count(&self) -> u32 {
        self.page_count_inner()
    }
    pub fn free_head(&mut self) -> Result<PageId> {
        self.with_page(0, |m| m.get_u32(META_FREE_HEAD))
    }
    pub fn catalog_root(&mut self) -> Result<PageId> {
        self.with_page(0, |m| m.get_u32(META_CATALOG))
    }
    pub fn set_catalog_root(&mut self, id: PageId) -> Result<()> {
        let mut m = self.read(0)?;
        m.set_u32(META_CATALOG, id);
        self.write(m)
    }
    pub fn user_u64(&mut self, slot: usize) -> Result<u64> {
        self.with_page(0, |m| m.get_u64(META_USER + slot * 8))
    }
    pub fn set_user_u64(&mut self, slot: usize, v: u64) -> Result<()> {
        let mut m = self.read(0)?;
        m.set_u64(META_USER + slot * 8, v);
        self.write(m)
    }
    pub fn cached_pages(&self) -> usize {
        self.cache.len()
    }
    pub fn dirty_pages(&self) -> usize {
        self.cache.values().filter(|f| f.dirty).count()
    }

    /// Write every dirty page and fsync the data file.
    pub fn flush(&mut self) -> Result<()> {
        let mut dirty: Vec<PageId> = self.cache.iter().filter(|(_, f)| f.dirty).map(|(&id, _)| id).collect();
        dirty.sort_unstable();
        for id in dirty {
            let page = self.cache[&id].page.clone();
            self.write_to_disk(page)?;
            self.cache.get_mut(&id).unwrap().dirty = false;
        }
        self.io.sync()?;
        Ok(())
    }

    /// Checkpoint: write all dirty pages back and truncate the log. No transaction may be active.
    pub fn checkpoint(&mut self) -> Result<()> {
        if self.txn.is_some() {
            return Err(Error::Invalid("cannot checkpoint inside a transaction".into()));
        }
        self.flush()?;
        if let Some(w) = &self.wal {
            w.reset()?;
        }
        Ok(())
    }

    /// Scan the whole file and report every problem found.
    pub fn integrity_check(&mut self) -> Result<Vec<String>> {
        if self.txn.is_none() {
            self.flush()?;
        }
        let len = self.io.len()?;
        let mut problems = Vec::new();
        if len % PAGE_SIZE as u64 != 0 {
            problems.push(format!("file length {len} not a multiple of {PAGE_SIZE}"));
        }
        let n = len / PAGE_SIZE as u64;
        if n < self.page_count() as u64 {
            problems.push(format!("file has {n} pages but meta says {}", self.page_count()));
        }
        let n = n.min(self.page_count() as u64);
        let mut buf = vec![0u8; PAGE_SIZE];
        for id in 0..n {
            // pages still dirty in the cache (open transaction) are checked through the cache
            if let Some(f) = self.cache.get(&(id as u32)) {
                if f.dirty {
                    continue;
                }
            }
            match self.io.read_at(id * PAGE_SIZE as u64, &mut buf) {
                Ok(()) => {
                    let p = Page::from_bytes(id as u32, &buf);
                    if !p.verify() {
                        problems.push(format!("page {id}: checksum mismatch"));
                    } else if p.page_type().is_none() {
                        problems.push(format!("page {id}: unknown page type {}", p.raw_type()));
                    }
                }
                Err(e) => problems.push(format!("page {id}: read error {e}")),
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut cur = self.free_head()?;
        while cur != 0 {
            if !seen.insert(cur) {
                problems.push(format!("free list cycle at page {cur}"));
                break;
            }
            match self.read(cur) {
                Ok(p) => {
                    if p.page_type() != Some(PageType::Free) {
                        problems.push(format!("free-list page {cur} has type {:?}", p.page_type()));
                        break;
                    }
                    cur = p.next();
                }
                Err(e) => {
                    problems.push(format!("free list: {e}"));
                    break;
                }
            }
        }
        Ok(problems)
    }
}

impl Drop for Pager {
    fn drop(&mut self) {
        if self.txn.is_none() {
            let _ = self.flush();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rng::Rng;
    use std::fs::OpenOptions;

    pub fn tmp(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("rdb_test_{}_{}", std::process::id(), name));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn fill(id: u32) -> Vec<u8> {
        let mut r = Rng::new(id as u64 + 1);
        r.bytes(PAGE_SIZE - HEADER_SIZE)
    }

    #[test]
    fn create_reopen_roundtrip() {
        let path = tmp("roundtrip");
        let mut ids = vec![];
        {
            let mut p = Pager::open(&path, 16).unwrap();
            for _ in 0..100 {
                let id = p.allocate(PageType::Leaf).unwrap();
                let mut pg = p.read(id).unwrap();
                pg.buf[HEADER_SIZE..].copy_from_slice(&fill(id));
                pg.set_lsn(id as u64 * 10);
                p.write(pg).unwrap();
                ids.push(id);
            }
            p.set_catalog_root(ids[3]).unwrap();
        }
        let mut p = Pager::open(&path, 16).unwrap();
        assert_eq!(p.page_count(), 101);
        assert_eq!(p.catalog_root().unwrap(), ids[3]);
        for id in ids {
            let pg = p.read(id).unwrap();
            assert_eq!(&pg.buf[HEADER_SIZE..], &fill(id)[..]);
            assert_eq!(pg.lsn(), id as u64 * 10);
        }
        assert!(p.integrity_check().unwrap().is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn eviction_keeps_data_and_respects_capacity() {
        let path = tmp("evict");
        let mut p = Pager::open(&path, 8).unwrap();
        let mut ids = vec![];
        for _ in 0..200 {
            let id = p.allocate(PageType::Leaf).unwrap();
            let mut pg = p.read(id).unwrap();
            pg.buf[HEADER_SIZE..].copy_from_slice(&fill(id));
            p.write(pg).unwrap();
            ids.push(id);
            assert!(p.cached_pages() <= 8);
        }
        assert!(p.stats.evictions > 150);
        for id in ids {
            assert_eq!(&p.read(id).unwrap().buf[HEADER_SIZE..], &fill(id)[..]);
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn pinning_blocks_eviction() {
        let path = tmp("pin");
        let mut p = Pager::open(&path, 8).unwrap();
        let ids: Vec<_> = (0..6).map(|_| p.allocate(PageType::Leaf).unwrap()).collect();
        for &id in &ids {
            p.pin(id).unwrap();
        }
        // meta + 6 pinned = 7 of 8; one free slot cycles
        for _ in 0..20 {
            p.allocate(PageType::Leaf).unwrap();
        }
        for &id in &ids {
            assert!(p.cache.contains_key(&id));
        }
        let extra = p.allocate(PageType::Leaf).unwrap();
        p.pin(extra).unwrap(); // now all 8 frames pinned
        assert!(matches!(p.allocate(PageType::Leaf), Err(Error::CacheFull)));
        p.unpin(extra);
        assert!(p.allocate(PageType::Leaf).is_ok());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn lru_evicts_least_recent() {
        let path = tmp("lru");
        let mut p = Pager::open(&path, 8).unwrap();
        let ids: Vec<_> = (0..7).map(|_| p.allocate(PageType::Leaf).unwrap()).collect();
        // cache full: meta + 7. touch ids[0] so ids[1] is the oldest unpinned.
        p.read(ids[0]).unwrap();
        let _new = p.allocate(PageType::Leaf).unwrap();
        assert!(p.cache.contains_key(&ids[0]));
        assert!(!p.cache.contains_key(&ids[1]));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn freelist_reuses_pages() {
        let path = tmp("free");
        let mut p = Pager::open(&path, 32).unwrap();
        let a = p.allocate(PageType::Leaf).unwrap();
        let b = p.allocate(PageType::Leaf).unwrap();
        let c = p.allocate(PageType::Leaf).unwrap();
        let count = p.page_count();
        p.free(b).unwrap();
        p.free(a).unwrap();
        assert_eq!(p.allocate(PageType::Leaf).unwrap(), a);
        assert_eq!(p.allocate(PageType::Leaf).unwrap(), b);
        assert_eq!(p.page_count(), count);
        let d = p.allocate(PageType::Leaf).unwrap();
        assert!(d > c);
        assert!(p.integrity_check().unwrap().is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn detects_corruption_on_read_and_in_integrity_check() {
        let path = tmp("corrupt");
        let id;
        {
            let mut p = Pager::open(&path, 16).unwrap();
            id = p.allocate(PageType::Leaf).unwrap();
            let mut pg = p.read(id).unwrap();
            pg.buf[500] = 7;
            p.write(pg).unwrap();
        }
        {
            let f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
            let off = id as u64 * PAGE_SIZE as u64 + 4000;
            let mut b = [0u8; 1];
            read_exact_at(&f, &mut b, off).unwrap();
            b[0] ^= 0x10;
            write_all_at(&f, &b, off).unwrap();
        }
        let mut p = Pager::open(&path, 16).unwrap();
        match p.read(id) {
            Err(Error::Corruption(m)) => assert!(m.contains("checksum")),
            _ => panic!("expected corruption error"),
        }
        let problems = p.integrity_check().unwrap();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains(&format!("page {id}")));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn corrupt_meta_fails_open() {
        let path = tmp("badmeta");
        {
            let mut p = Pager::open(&path, 16).unwrap();
            p.allocate(PageType::Leaf).unwrap(); // a real database has more than the meta page
        }
        {
            let f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
            write_all_at(&f, &[0xFF], 100).unwrap();
        }
        assert!(matches!(Pager::open(&path, 16), Err(Error::Corruption(_))));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn torn_creation_of_an_empty_database_is_recreated() {
        let path = tmp("torn_create");
        drop(Pager::open(&path, 16).unwrap());
        {
            let f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
            write_all_at(&f, &[0xFF; 64], 100).unwrap();
        }
        let mut p = Pager::open(&path, 16).unwrap();
        assert_eq!(p.page_count(), 1);
        assert!(p.integrity_check().unwrap().is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn flush_hook_called_before_page_write_with_page_lsn() {
        use std::sync::{Arc, Mutex};
        let path = tmp("hook");
        let mut p = Pager::open(&path, 8).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        p.set_flush_hook(Some(Box::new(move |lsn| {
            s2.lock().unwrap().push(lsn);
            Ok(())
        })));
        let id = p.allocate(PageType::Leaf).unwrap();
        let mut pg = p.read(id).unwrap();
        pg.set_lsn(4242);
        p.write(pg).unwrap();
        p.flush().unwrap();
        assert!(seen.lock().unwrap().contains(&4242));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn out_of_range_and_unallocated() {
        let path = tmp("range");
        let mut p = Pager::open(&path, 16).unwrap();
        assert!(matches!(p.read(999), Err(Error::Invalid(_))));
        assert!(matches!(p.write(Page::new(999, PageType::Leaf)), Err(Error::Invalid(_))));
        assert!(p.free(0).is_err());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn txn_rollback_restores_pages_allocations_and_freelist() {
        let path = tmp("txn_rb");
        let mut p = Pager::open(&path, 16).unwrap();
        let a = p.allocate(PageType::Leaf).unwrap();
        let mut pg = p.read(a).unwrap();
        pg.buf[100] = 1;
        p.write(pg).unwrap();
        p.flush().unwrap();
        let count = p.page_count();
        p.begin_txn().unwrap();
        let mut pg = p.read(a).unwrap();
        pg.buf[100] = 99;
        p.write(pg).unwrap();
        let b = p.allocate(PageType::Leaf).unwrap();
        p.free(a).unwrap();
        assert!(p.page_count() > count && b >= count);
        // force evictions mid-transaction (steal) so rollback must restore over file contents
        for _ in 0..40 {
            p.allocate(PageType::Leaf).unwrap();
        }
        p.rollback_txn().unwrap();
        assert_eq!(p.page_count(), count);
        assert_eq!(p.read(a).unwrap().buf[100], 1);
        assert_eq!(p.read(a).unwrap().page_type(), Some(PageType::Leaf));
        assert_eq!(p.free_head().unwrap(), 0);
        assert!(p.integrity_check().unwrap().is_empty());
        assert_eq!(p.allocate(PageType::Leaf).unwrap(), count);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn stmt_rollback_inside_txn_keeps_earlier_work() {
        let path = tmp("stmt_rb");
        let mut p = Pager::open(&path, 16).unwrap();
        let a = p.allocate(PageType::Leaf).unwrap();
        p.begin_txn().unwrap();
        p.begin_stmt().unwrap();
        let mut pg = p.read(a).unwrap();
        pg.buf[50] = 5;
        p.write(pg).unwrap();
        p.end_stmt();
        p.begin_stmt().unwrap();
        let mut pg = p.read(a).unwrap();
        pg.buf[50] = 6;
        p.write(pg).unwrap();
        let c = p.allocate(PageType::Leaf).unwrap();
        p.rollback_stmt().unwrap();
        assert_eq!(p.read(a).unwrap().buf[50], 5);
        assert!(p.read(c).is_err());
        p.rollback_txn().unwrap();
        assert_eq!(p.read(a).unwrap().buf[50], 0);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn committed_txn_survives_reopen() {
        let path = tmp("txn_commit");
        let a;
        {
            let mut p = Pager::open(&path, 16).unwrap();
            p.begin_txn().unwrap();
            a = p.allocate(PageType::Leaf).unwrap();
            let mut pg = p.read(a).unwrap();
            pg.buf[77] = 7;
            p.write(pg).unwrap();
            p.set_user_u64(0, 1234).unwrap();
            p.commit_txn().unwrap();
        }
        let mut p = Pager::open(&path, 16).unwrap();
        assert_eq!(p.read(a).unwrap().buf[77], 7);
        assert_eq!(p.user_u64(0).unwrap(), 1234);
        std::fs::remove_file(&path).ok();
    }

    /// PRD gate: raw pages round-trip with checksums verified.
    /// Default 20k pages; set RDB_GATE_PAGES=1000000 for the full gate.
    #[test]
    fn gate_raw_pages_roundtrip() {
        let n: u32 = std::env::var("RDB_GATE_PAGES").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000);
        let path = tmp("gate");
        {
            let mut p = Pager::open(&path, 512).unwrap();
            for _ in 0..n {
                let id = p.allocate(PageType::Leaf).unwrap();
                let mut pg = p.read(id).unwrap();
                let pat = Rng::new(id as u64).next_u64().to_le_bytes();
                for (i, b) in pg.buf[HEADER_SIZE..].iter_mut().enumerate() {
                    *b = pat[i & 7] ^ (i as u8);
                }
                p.write(pg).unwrap();
            }
        }
        let mut p = Pager::open(&path, 512).unwrap();
        assert_eq!(p.page_count(), n + 1);
        for id in 1..=n {
            let pg = p.read(id).unwrap(); // checksum verified on disk read
            let pat = Rng::new(id as u64).next_u64().to_le_bytes();
            for (i, b) in pg.buf[HEADER_SIZE..].iter().enumerate() {
                assert_eq!(*b, pat[i & 7] ^ (i as u8));
            }
        }
        assert!(p.integrity_check().unwrap().is_empty());
        std::fs::remove_file(&path).ok();
    }
}
