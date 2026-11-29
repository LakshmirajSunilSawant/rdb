//! Crash recovery: analyse the log, redo committed changes, undo uncommitted ones.
//!
//! Analysis: a transaction is a *winner* if the log holds its COMMIT (or ABORT_DONE, whose
//! compensation page images are ordinary redo records). Everything else is a *loser*.
//! Redo:     winners' after-images are written in LSN order (idempotent full-page images).
//! Undo:     losers' before-images are written in reverse LSN order.
//! Afterwards the data file is cut back to the page count recorded in the meta page.

use crate::error::{Error, Result};
use crate::io::Io;
use crate::page::{Page, PAGE_SIZE};
use crate::wal::{Rec, Wal};
use std::collections::HashSet;

#[derive(Debug, Default, Clone)]
pub struct RecoveryReport {
    pub records: usize,
    pub winners: usize,
    pub losers: usize,
    pub pages_redone: usize,
    pub pages_undone: usize,
    /// LSN the next log must start after
    pub next_lsn: u64,
}

fn put_page(data: &mut dyn Io, id: u32, image: &[u8; PAGE_SIZE]) -> Result<()> {
    let mut p = Page::from_bytes(id, image);
    p.seal();
    data.write_at(id as u64 * PAGE_SIZE as u64, &p.buf[..])?;
    Ok(())
}

/// Run recovery against the raw data and WAL files. On return the WAL has been reset.
pub fn recover(data: &mut dyn Io, wal_io: &mut dyn Io) -> Result<(RecoveryReport, u64)> {
    let (base, recs, _end) = Wal::read_all(wal_io)?;
    let mut report = RecoveryReport { records: recs.len(), ..Default::default() };
    let mut winners: HashSet<u64> = HashSet::new();
    let mut all_tx: HashSet<u64> = HashSet::new();
    let mut max_lsn = base.saturating_sub(1);
    for r in &recs {
        max_lsn = max_lsn.max(r.lsn());
        match r {
            Rec::Commit { txid, .. } | Rec::AbortDone { txid, .. } => {
                winners.insert(*txid);
                all_tx.insert(*txid);
            }
            Rec::Page { txid, .. } => {
                all_tx.insert(*txid);
            }
        }
    }
    report.winners = winners.len();
    report.losers = all_tx.difference(&winners).count();

    // redo
    for r in &recs {
        if let Rec::Page { txid, page_id, after, .. } = r {
            if winners.contains(txid) {
                put_page(data, *page_id, after)?;
                report.pages_redone += 1;
            }
        }
    }
    // undo
    for r in recs.iter().rev() {
        if let Rec::Page { txid, page_id, before: Some(before), .. } = r {
            if !winners.contains(txid) {
                put_page(data, *page_id, before)?;
                report.pages_undone += 1;
            }
        }
    }
    if !recs.is_empty() {
        data.sync()?;
    }
    // trim the data file to the recorded page count
    let len = data.len()?;
    if len >= PAGE_SIZE as u64 {
        let mut buf = vec![0u8; PAGE_SIZE];
        data.read_at(0, &mut buf)?;
        let meta = Page::from_bytes(0, &buf);
        if meta.verify() {
            let count = meta.get_u32(crate::pager::META_PAGE_COUNT_OFF) as u64;
            if count >= 1 && len > count * PAGE_SIZE as u64 {
                data.set_len(count * PAGE_SIZE as u64)?;
            }
        } else if !recs.is_empty() {
            return Err(Error::Corruption("meta page invalid after recovery".into()));
        }
    }
    report.next_lsn = max_lsn + 1;
    Ok((report, max_lsn + 1))
}
