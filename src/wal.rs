//! Write-ahead log.
//!
//! File: 32-byte header (magic, base LSN, CRC) followed by framed records
//!   [payload_len u32][crc32c(payload) u32][payload]
//!   payload = [lsn u64][txid u64][kind u8] + body
//!     kind 1 PAGE:       [page_id u32][flags u8 (bit0: has before-image)][before 8 KB]?[after 8 KB]
//!     kind 2 COMMIT:     (no body)
//!     kind 3 ABORT_DONE: (no body) - a rolled-back transaction whose undo was itself logged
//!
//! Group commit: `sync_to(lsn)` makes one caller the leader; it writes and fsyncs everything
//! appended so far, so concurrent committers share a single fsync.

use crate::crc::crc32c;
use crate::error::{Error, Result};
use crate::io::Io;
use crate::page::{Page, PageId, PAGE_SIZE};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const MAGIC: &[u8; 8] = b"RDBWAL01";
pub const HEADER: usize = 32;
const KIND_PAGE: u8 = 1;
const KIND_COMMIT: u8 = 2;
const KIND_ABORT_DONE: u8 = 3;

#[derive(Clone)]
pub enum Rec {
    Page { lsn: u64, txid: u64, page_id: PageId, before: Option<Box<[u8; PAGE_SIZE]>>, after: Box<[u8; PAGE_SIZE]> },
    Commit { lsn: u64, txid: u64 },
    AbortDone { lsn: u64, txid: u64 },
}

impl Rec {
    pub fn lsn(&self) -> u64 {
        match self {
            Rec::Page { lsn, .. } | Rec::Commit { lsn, .. } | Rec::AbortDone { lsn, .. } => *lsn,
        }
    }
    pub fn txid(&self) -> u64 {
        match self {
            Rec::Page { txid, .. } | Rec::Commit { txid, .. } | Rec::AbortDone { txid, .. } => *txid,
        }
    }
    pub fn describe(&self) -> String {
        match self {
            Rec::Page { lsn, txid, page_id, before, after } => {
                let ty = after[0];
                format!("lsn={lsn} txid={txid} PAGE id={page_id} type={ty} before={}", if before.is_some() { "yes" } else { "none" })
            }
            Rec::Commit { lsn, txid } => format!("lsn={lsn} txid={txid} COMMIT"),
            Rec::AbortDone { lsn, txid } => format!("lsn={lsn} txid={txid} ABORT_DONE"),
        }
    }
}

struct Inner {
    buf: Vec<u8>,
    next_lsn: u64,
    last_appended: u64,
    file_len: u64, // bytes already written to the file (durable or not)
    base_lsn: u64,
}

pub struct Wal {
    inner: Mutex<Inner>,
    io: Mutex<Box<dyn Io>>,
    sync_lock: Mutex<()>,
    durable: AtomicU64,
    pub fsyncs: AtomicU64,
    pub records: AtomicU64,
}

fn header_bytes(base_lsn: u64) -> [u8; HEADER] {
    let mut h = [0u8; HEADER];
    h[..8].copy_from_slice(MAGIC);
    h[8..16].copy_from_slice(&base_lsn.to_le_bytes());
    let c = crc32c(&h[..16]);
    h[16..20].copy_from_slice(&c.to_le_bytes());
    h
}

fn parse_header(h: &[u8]) -> Option<u64> {
    if h.len() < HEADER || &h[..8] != MAGIC {
        return None;
    }
    let c = u32::from_le_bytes(h[16..20].try_into().unwrap());
    if c != crc32c(&h[..16]) {
        return None;
    }
    Some(u64::from_le_bytes(h[8..16].try_into().unwrap()))
}

impl Wal {
    /// Start a fresh log (any previous content is discarded).
    pub fn create(mut io: Box<dyn Io>, base_lsn: u64) -> Result<Wal> {
        io.set_len(0)?;
        io.write_at(0, &header_bytes(base_lsn))?;
        io.sync()?;
        Ok(Wal {
            inner: Mutex::new(Inner { buf: Vec::new(), next_lsn: base_lsn, last_appended: base_lsn.saturating_sub(1), file_len: HEADER as u64, base_lsn }),
            io: Mutex::new(io),
            sync_lock: Mutex::new(()),
            durable: AtomicU64::new(base_lsn.saturating_sub(1)),
            fsyncs: AtomicU64::new(0),
            records: AtomicU64::new(0),
        })
    }

    /// Parse every valid record. Stops silently at the first torn/corrupt frame.
    /// Returns (base_lsn, records, byte offset of the end of the valid prefix).
    pub fn read_all(io: &mut dyn Io) -> Result<(u64, Vec<Rec>, u64)> {
        let len = io.len()?;
        if len < HEADER as u64 {
            return Ok((1, Vec::new(), 0));
        }
        let mut h = [0u8; HEADER];
        io.read_at(0, &mut h)?;
        let Some(base) = parse_header(&h) else { return Ok((1, Vec::new(), 0)) };
        let mut data = vec![0u8; (len - HEADER as u64) as usize];
        if !data.is_empty() {
            io.read_at(HEADER as u64, &mut data)?;
        }
        let mut recs = Vec::new();
        let mut pos = 0usize;
        loop {
            if pos + 8 > data.len() {
                break;
            }
            let plen = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            let crc = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap());
            if plen < 17 || plen > 2 * PAGE_SIZE + 64 || pos + 8 + plen > data.len() {
                break;
            }
            let payload = &data[pos + 8..pos + 8 + plen];
            if crc32c(payload) != crc {
                break;
            }
            let lsn = u64::from_le_bytes(payload[0..8].try_into().unwrap());
            let txid = u64::from_le_bytes(payload[8..16].try_into().unwrap());
            let rec = match payload[16] {
                KIND_PAGE => {
                    if plen < 17 + 5 {
                        break;
                    }
                    let page_id = u32::from_le_bytes(payload[17..21].try_into().unwrap());
                    let has_before = payload[21] & 1 != 0;
                    let need = 22 + PAGE_SIZE * if has_before { 2 } else { 1 };
                    if plen != need {
                        break;
                    }
                    let mut off = 22;
                    let before = if has_before {
                        let mut b = Box::new([0u8; PAGE_SIZE]);
                        b.copy_from_slice(&payload[off..off + PAGE_SIZE]);
                        off += PAGE_SIZE;
                        Some(b)
                    } else {
                        None
                    };
                    let mut after = Box::new([0u8; PAGE_SIZE]);
                    after.copy_from_slice(&payload[off..off + PAGE_SIZE]);
                    Rec::Page { lsn, txid, page_id, before, after }
                }
                KIND_COMMIT => Rec::Commit { lsn, txid },
                KIND_ABORT_DONE => Rec::AbortDone { lsn, txid },
                _ => break,
            };
            recs.push(rec);
            pos += 8 + plen;
        }
        Ok((base, recs, (HEADER + pos) as u64))
    }

    fn append(&self, txid: u64, kind: u8, body: &[&[u8]]) -> u64 {
        let mut g = self.inner.lock().unwrap();
        let lsn = g.next_lsn;
        g.next_lsn += 1;
        g.last_appended = lsn;
        let plen: usize = 17 + body.iter().map(|b| b.len()).sum::<usize>();
        let mut payload = Vec::with_capacity(plen);
        payload.extend_from_slice(&lsn.to_le_bytes());
        payload.extend_from_slice(&txid.to_le_bytes());
        payload.push(kind);
        for b in body {
            payload.extend_from_slice(b);
        }
        g.buf.extend_from_slice(&(plen as u32).to_le_bytes());
        g.buf.extend_from_slice(&crc32c(&payload).to_le_bytes());
        g.buf.extend_from_slice(&payload);
        self.records.fetch_add(1, Ordering::Relaxed);
        lsn
    }

    /// Log a page change. Stamps the new LSN into `after` before serialising it.
    pub fn log_page(&self, txid: u64, before: Option<&Page>, after: &mut Page) -> u64 {
        // the LSN is allocated inside `append`; reserve it first so the image carries it
        let mut g = self.inner.lock().unwrap();
        let lsn = g.next_lsn;
        g.next_lsn += 1;
        g.last_appended = lsn;
        after.set_lsn(lsn);
        let has_before = before.is_some();
        let plen = 17 + 5 + PAGE_SIZE * if has_before { 2 } else { 1 };
        let mut payload = Vec::with_capacity(plen);
        payload.extend_from_slice(&lsn.to_le_bytes());
        payload.extend_from_slice(&txid.to_le_bytes());
        payload.push(KIND_PAGE);
        payload.extend_from_slice(&after.id.to_le_bytes());
        payload.push(has_before as u8);
        if let Some(b) = before {
            payload.extend_from_slice(&b.buf[..]);
        }
        payload.extend_from_slice(&after.buf[..]);
        g.buf.extend_from_slice(&(plen as u32).to_le_bytes());
        g.buf.extend_from_slice(&crc32c(&payload).to_le_bytes());
        g.buf.extend_from_slice(&payload);
        self.records.fetch_add(1, Ordering::Relaxed);
        lsn
    }

    pub fn log_commit(&self, txid: u64) -> u64 {
        self.append(txid, KIND_COMMIT, &[])
    }

    pub fn log_abort_done(&self, txid: u64) -> u64 {
        self.append(txid, KIND_ABORT_DONE, &[])
    }

    pub fn durable_lsn(&self) -> u64 {
        self.durable.load(Ordering::SeqCst)
    }

    pub fn next_lsn(&self) -> u64 {
        self.inner.lock().unwrap().next_lsn
    }

    /// Bytes in the log (written + buffered).
    pub fn size(&self) -> u64 {
        let g = self.inner.lock().unwrap();
        g.file_len + g.buf.len() as u64
    }

    /// Block until every record up to `lsn` is fsynced. One caller becomes the leader and
    /// flushes everything appended so far; the others find their record already durable.
    pub fn sync_to(&self, lsn: u64) -> Result<()> {
        if lsn == 0 || self.durable.load(Ordering::SeqCst) >= lsn {
            return Ok(());
        }
        let _leader = self.sync_lock.lock().unwrap();
        if self.durable.load(Ordering::SeqCst) >= lsn {
            return Ok(());
        }
        let (buf, upto, off) = {
            let mut g = self.inner.lock().unwrap();
            let buf = std::mem::take(&mut g.buf);
            let off = g.file_len;
            g.file_len += buf.len() as u64;
            (buf, g.last_appended, off)
        };
        let mut io = self.io.lock().unwrap();
        if !buf.is_empty() {
            io.write_at(off, &buf).map_err(Error::Io)?;
        }
        io.sync().map_err(Error::Io)?;
        self.fsyncs.fetch_add(1, Ordering::Relaxed);
        self.durable.store(upto, Ordering::SeqCst);
        Ok(())
    }

    /// All valid records currently in the log file (flushes buffered records first).
    pub fn records(&self) -> Result<Vec<Rec>> {
        self.sync_all()?;
        let _leader = self.sync_lock.lock().unwrap();
        let mut io = self.io.lock().unwrap();
        Ok(Self::read_all(io.as_mut())?.1)
    }

    pub fn sync_all(&self) -> Result<()> {
        let last = self.inner.lock().unwrap().last_appended;
        self.sync_to(last)
    }

    /// Discard the log after a checkpoint (all earlier changes are in the data file).
    pub fn reset(&self) -> Result<()> {
        self.sync_all()?;
        let _leader = self.sync_lock.lock().unwrap();
        let mut g = self.inner.lock().unwrap();
        let base = g.next_lsn;
        g.buf.clear();
        g.file_len = HEADER as u64;
        g.base_lsn = base;
        let mut io = self.io.lock().unwrap();
        io.set_len(0).map_err(Error::Io)?;
        io.write_at(0, &header_bytes(base)).map_err(Error::Io)?;
        io.sync().map_err(Error::Io)?;
        self.durable.store(base.saturating_sub(1), Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::{RealFile, SimCtl, SimFile};
    use crate::page::PageType;
    use crate::pager::tests::tmp;
    use std::sync::Arc;

    fn page(id: u32, fill: u8) -> Page {
        let mut p = Page::new(id, PageType::Leaf);
        p.buf[100..200].fill(fill);
        p
    }

    #[test]
    fn append_sync_and_read_back() {
        let path = tmp("wal_rt");
        let w = Wal::create(Box::new(RealFile::open(&path).unwrap()), 10).unwrap();
        let before = page(3, 1);
        let mut after = page(3, 2);
        let l1 = w.log_page(7, Some(&before), &mut after);
        let mut fresh = page(4, 5);
        let l2 = w.log_page(7, None, &mut fresh);
        let l3 = w.log_commit(7);
        assert_eq!((l1, l2, l3), (10, 11, 12));
        assert_eq!(after.lsn(), 10);
        w.sync_to(l3).unwrap();
        assert_eq!(w.durable_lsn(), 12);
        let mut io = RealFile::open(&path).unwrap();
        let (base, recs, end) = Wal::read_all(&mut io).unwrap();
        assert_eq!(base, 10);
        assert_eq!(recs.len(), 3);
        assert_eq!(end, io.len().unwrap());
        match &recs[0] {
            Rec::Page { page_id, before, after, lsn, txid } => {
                assert_eq!((*page_id, *lsn, *txid), (3, 10, 7));
                assert_eq!(before.as_ref().unwrap()[150], 1);
                assert_eq!(after[150], 2);
            }
            _ => panic!(),
        }
        assert!(matches!(&recs[1], Rec::Page { before: None, .. }));
        assert!(matches!(&recs[2], Rec::Commit { txid: 7, .. }));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn reader_stops_at_torn_tail_and_corruption() {
        let path = tmp("wal_torn");
        let w = Wal::create(Box::new(RealFile::open(&path).unwrap()), 1).unwrap();
        for i in 0..5u64 {
            let mut p = page(1, i as u8);
            w.log_page(i, None, &mut p);
            w.log_commit(i);
        }
        w.sync_all().unwrap();
        let full = std::fs::read(&path).unwrap();
        // truncate at every possible byte inside the last record: the valid prefix is always 9 records
        let (_, all, _) = Wal::read_all(&mut RealFile::open(&path).unwrap()).unwrap();
        assert_eq!(all.len(), 10);
        let last_start = full.len() - 8 - 17; // the final COMMIT frame
        for cut in last_start..full.len() {
            std::fs::write(&path, &full[..cut]).unwrap();
            let (_, recs, _) = Wal::read_all(&mut RealFile::open(&path).unwrap()).unwrap();
            assert_eq!(recs.len(), 9, "cut at {cut}");
        }
        // flip a byte in the middle record: reading stops there
        let mut bad = full.clone();
        let mid = HEADER + (full.len() - HEADER) / 2;
        bad[mid] ^= 0xFF;
        std::fs::write(&path, &bad).unwrap();
        let (_, recs, _) = Wal::read_all(&mut RealFile::open(&path).unwrap()).unwrap();
        assert!(recs.len() < 10);
        // garbage / empty file
        std::fs::write(&path, b"nonsense").unwrap();
        assert!(Wal::read_all(&mut RealFile::open(&path).unwrap()).unwrap().1.is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn group_commit_shares_fsyncs() {
        let path = tmp("wal_group");
        let w = Arc::new(Wal::create(Box::new(RealFile::open(&path).unwrap()), 1).unwrap());
        let mut handles = vec![];
        for t in 0..8u64 {
            let w = w.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..40u64 {
                    let lsn = w.log_commit(t * 1000 + i);
                    w.sync_to(lsn).unwrap();
                    assert!(w.durable_lsn() >= lsn);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let commits = 8 * 40;
        let fsyncs = w.fsyncs.load(Ordering::Relaxed);
        assert!(fsyncs <= commits as u64, "fsyncs {fsyncs}");
        let (_, recs, _) = Wal::read_all(&mut RealFile::open(&path).unwrap()).unwrap();
        assert_eq!(recs.len(), commits);
        let mut lsns: Vec<u64> = recs.iter().map(|r| r.lsn()).collect();
        let sorted = {
            let mut s = lsns.clone();
            s.sort();
            s
        };
        assert_eq!(lsns, sorted, "records are in LSN order");
        lsns.dedup();
        assert_eq!(lsns.len(), commits);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn reset_restarts_log_but_keeps_lsns_monotonic() {
        let path = tmp("wal_reset");
        let w = Wal::create(Box::new(RealFile::open(&path).unwrap()), 1).unwrap();
        w.log_commit(1);
        w.log_commit(2);
        w.reset().unwrap();
        assert!(w.size() as usize == HEADER);
        let l = w.log_commit(3);
        assert_eq!(l, 3);
        w.sync_all().unwrap();
        let (base, recs, _) = Wal::read_all(&mut RealFile::open(&path).unwrap()).unwrap();
        assert_eq!(base, 3);
        assert_eq!(recs.len(), 1);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn unsynced_records_can_vanish_in_a_crash_but_synced_ones_cannot() {
        for seed in 0..30u64 {
            let path = tmp(&format!("wal_sim{seed}"));
            let ctl = SimCtl::new(seed, None);
            let w = Wal::create(Box::new(SimFile::open(&path, &ctl).unwrap()), 1).unwrap();
            for i in 0..3 {
                let mut p = page(1, i);
                w.log_page(1, None, &mut p);
            }
            let c = w.log_commit(1);
            w.sync_to(c).unwrap(); // durable
            for i in 0..3 {
                let mut p = page(2, i);
                w.log_page(2, None, &mut p);
            }
            let c2 = w.log_commit(2);
            let _ = w.sync_to(c2 - 1); // flushes everything buffered... then crash before more
            ctl.crash_now();
            let (_, recs, _) = Wal::read_all(&mut RealFile::open(&path).unwrap()).unwrap();
            assert!(recs.len() >= 4, "durable records lost (seed {seed})");
            assert!(recs.iter().take(4).all(|r| r.txid() == 1));
            std::fs::remove_file(&path).ok();
        }
    }
}
