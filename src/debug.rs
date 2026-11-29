//! Debug / inspection helpers behind the shell's `.pages`, `.page`, `.tree` and `.wal` commands.

use crate::btree::BTree;
use crate::db::Database;
use crate::error::{Error, Result};
use crate::page::PageId;

pub fn page_headers(db: &Database, from: PageId, count: u32) -> Result<Vec<String>> {
    let mut p = db.shared.pager.lock().unwrap();
    let total = p.page_count();
    let mut out = Vec::new();
    for id in from..total.min(from.saturating_add(count)) {
        match p.read(id) {
            Ok(pg) => out.push(format!(
                "page {id:>6}  {:<9} lsn={:<8} slots={:<5} free_ptr={:<5} next={:<6} crc={}",
                format!("{:?}", pg.page_type()).replace("Some(", "").replace(')', ""),
                pg.lsn(),
                pg.nslots(),
                pg.free_ptr(),
                pg.next(),
                if pg.verify() { "ok" } else { "BAD" }
            )),
            Err(e) => out.push(format!("page {id:>6}  unreadable: {e}")),
        }
    }
    Ok(out)
}

pub fn page_detail(db: &Database, id: PageId, max_cells: usize) -> Result<String> {
    let mut p = db.shared.pager.lock().unwrap();
    if id >= p.page_count() {
        return Err(Error::Invalid(format!("page {id} out of range (file has {} pages)", p.page_count())));
    }
    let pg = p.read(id)?;
    Ok(BTree::describe_page(&pg, max_cells))
}

/// Shape of a table's or index's B+ tree.
pub fn tree_summary(db: &Database, name: &str) -> Result<String> {
    let cat = db.shared.catalog.read().unwrap().clone();
    let (what, root) = if let Some(t) = cat.tables.get(&name.to_ascii_lowercase()) {
        ("table", t.root)
    } else if let Some(i) = cat.indexes.get(&name.to_ascii_lowercase()) {
        ("index", i.root)
    } else {
        return Err(Error::Sql(format!("no such table or index: {name}")));
    };
    let mut p = db.shared.pager.lock().unwrap();
    let info = BTree::open(root).check(&mut p)?;
    Ok(format!(
        "{what} {name}: root page {root}, depth {}, {} leaf pages, {} internal pages, {} overflow pages, {} entries (row versions)",
        info.depth, info.leaf_pages, info.internal_pages, info.overflow_pages, info.entries
    ))
}

pub fn wal_records(db: &Database, limit: usize) -> Result<Vec<String>> {
    let recs = db.shared.wal.records()?;
    let n = recs.len();
    let mut out: Vec<String> = recs.iter().take(limit).map(|r| r.describe()).collect();
    if n > limit {
        out.push(format!("... {} more records", n - limit));
    }
    out.insert(0, format!("{n} records, {} bytes, durable LSN {}", db.shared.wal.size(), db.shared.wal.durable_lsn()));
    Ok(out)
}
