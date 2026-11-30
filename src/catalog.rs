//! System catalog: table and index definitions, persisted in a B+ tree.

use crate::btree::BTree;
use crate::error::{Error, Result};
use crate::page::PageId;
use crate::pager::Pager;
use crate::value::*;
use std::collections::HashMap;
use std::ops::Bound;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    pub ty: ColType,
    pub not_null: bool,
    pub default: Option<Value>,
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct TableDef {
    pub name: String,
    pub columns: Vec<Column>,
    pub pk: Vec<usize>,
    pub root: PageId,
}

#[derive(Clone, Debug)]
pub struct IndexDef {
    pub name: String,
    pub table: String,
    pub columns: Vec<usize>,
    pub unique: bool,
    pub root: PageId,
    /// created implicitly by a UNIQUE constraint
    pub auto: bool,
}

/// Planner statistics (FR-10), produced by ANALYZE.
#[derive(Clone, Debug, Default)]
pub struct TableStats {
    pub rows: u64,
    pub cols: Vec<ColStats>,
    pub index_leaf_pages: HashMap<String, u64>,
    pub table_pages: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ColStats {
    pub distinct: u64,
    pub nulls: u64,
    pub min: Option<Value>,
    pub max: Option<Value>,
    /// equi-depth histogram bucket upper bounds (sorted)
    pub histogram: Vec<Value>,
}

impl TableDef {
    pub fn col_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name.eq_ignore_ascii_case(name))
    }

    pub fn visible_columns(&self) -> impl Iterator<Item = (usize, &Column)> {
        self.columns.iter().enumerate().filter(|(_, c)| !c.hidden)
    }

    /// True when the primary key is a single INTEGER column (auto-assignable).
    pub fn integer_pk(&self) -> bool {
        self.pk.len() == 1 && self.columns[self.pk[0]].ty == ColType::Integer
    }

    pub fn pk_key(&self, row: &[Value]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        for &i in &self.pk {
            encode_key_value(&mut out, &row[i]);
        }
        out
    }
}

impl IndexDef {
    pub fn entry_key(&self, row: &[Value], pk_key: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        for &i in &self.columns {
            encode_key_value(&mut out, &row[i]);
        }
        out.extend_from_slice(pk_key);
        out
    }
}

// ---------------------------------------------------------------- serialization

struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        put_varint(&mut self.0, s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn val(&mut self, v: &Value) {
        let mut b = Vec::new();
        encode_row(&mut b, std::slice::from_ref(v));
        self.0.extend_from_slice(&b);
    }
}

struct R<'a>(&'a [u8], usize);
impl<'a> R<'a> {
    fn u8(&mut self) -> Result<u8> {
        let b = *self.0.get(self.1).ok_or_else(|| Error::Corruption("catalog truncated".into()))?;
        self.1 += 1;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32> {
        let s = self.0.get(self.1..self.1 + 4).ok_or_else(|| Error::Corruption("catalog truncated".into()))?;
        self.1 += 4;
        Ok(u32::from_le_bytes(s.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String> {
        let n = get_varint(self.0, &mut self.1)? as usize;
        let s = self.0.get(self.1..self.1 + n).ok_or_else(|| Error::Corruption("catalog truncated".into()))?;
        self.1 += n;
        String::from_utf8(s.to_vec()).map_err(|_| Error::Corruption("catalog utf8".into()))
    }
    fn val(&mut self) -> Result<Value> {
        // decode one value from the remaining bytes, then advance by re-encoding its length
        let rest = &self.0[self.1..];
        let v = decode_row(rest, 1)?.pop().unwrap();
        let mut tmp = Vec::new();
        encode_row(&mut tmp, std::slice::from_ref(&v));
        self.1 += tmp.len();
        Ok(v)
    }
}

impl TableDef {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        w.str(&self.name);
        w.u32(self.root);
        w.u32(self.columns.len() as u32);
        for c in &self.columns {
            w.str(&c.name);
            w.u8(c.ty.to_u8());
            w.u8(c.not_null as u8 | (c.hidden as u8) << 1 | (c.default.is_some() as u8) << 2);
            if let Some(d) = &c.default {
                w.val(d);
            }
        }
        w.u32(self.pk.len() as u32);
        for &p in &self.pk {
            w.u32(p as u32);
        }
        w.0
    }

    pub fn decode(buf: &[u8]) -> Result<TableDef> {
        let mut r = R(buf, 0);
        let name = r.str()?;
        let root = r.u32()?;
        let n = r.u32()? as usize;
        let mut columns = Vec::new();
        for _ in 0..n {
            let cname = r.str()?;
            let ty = ColType::from_u8(r.u8()?).ok_or_else(|| Error::Corruption("bad column type".into()))?;
            let flags = r.u8()?;
            let default = if flags & 4 != 0 { Some(r.val()?) } else { None };
            columns.push(Column { name: cname, ty, not_null: flags & 1 != 0, hidden: flags & 2 != 0, default });
        }
        let np = r.u32()? as usize;
        let mut pk = Vec::new();
        for _ in 0..np {
            pk.push(r.u32()? as usize);
        }
        Ok(TableDef { name, columns, pk, root })
    }
}

impl IndexDef {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        w.str(&self.name);
        w.str(&self.table);
        w.u32(self.root);
        w.u8(self.unique as u8 | (self.auto as u8) << 1);
        w.u32(self.columns.len() as u32);
        for &c in &self.columns {
            w.u32(c as u32);
        }
        w.0
    }

    pub fn decode(buf: &[u8]) -> Result<IndexDef> {
        let mut r = R(buf, 0);
        let name = r.str()?;
        let table = r.str()?;
        let root = r.u32()?;
        let flags = r.u8()?;
        let n = r.u32()? as usize;
        let mut columns = Vec::new();
        for _ in 0..n {
            columns.push(r.u32()? as usize);
        }
        Ok(IndexDef { name, table, columns, unique: flags & 1 != 0, auto: flags & 2 != 0, root })
    }
}

impl TableStats {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        w.u32((self.rows >> 32) as u32);
        w.u32(self.rows as u32);
        w.u32(self.table_pages as u32);
        w.u32(self.cols.len() as u32);
        for c in &self.cols {
            w.u32(c.distinct as u32);
            w.u32(c.nulls as u32);
            w.u8(c.min.is_some() as u8 | (c.max.is_some() as u8) << 1);
            if let Some(m) = &c.min {
                w.val(m);
            }
            if let Some(m) = &c.max {
                w.val(m);
            }
            w.u32(c.histogram.len() as u32);
            for h in &c.histogram {
                w.val(h);
            }
        }
        w.u32(self.index_leaf_pages.len() as u32);
        let mut names: Vec<_> = self.index_leaf_pages.iter().collect();
        names.sort();
        for (n, p) in names {
            w.str(n);
            w.u32(*p as u32);
        }
        w.0
    }

    pub fn decode(buf: &[u8]) -> Result<TableStats> {
        let mut r = R(buf, 0);
        let hi = r.u32()? as u64;
        let lo = r.u32()? as u64;
        let table_pages = r.u32()? as u64;
        let n = r.u32()? as usize;
        let mut cols = Vec::new();
        for _ in 0..n {
            let distinct = r.u32()? as u64;
            let nulls = r.u32()? as u64;
            let f = r.u8()?;
            let min = if f & 1 != 0 { Some(r.val()?) } else { None };
            let max = if f & 2 != 0 { Some(r.val()?) } else { None };
            let hn = r.u32()? as usize;
            let mut histogram = Vec::new();
            for _ in 0..hn {
                histogram.push(r.val()?);
            }
            cols.push(ColStats { distinct, nulls, min, max, histogram });
        }
        let ni = r.u32()? as usize;
        let mut index_leaf_pages = HashMap::new();
        for _ in 0..ni {
            let name = r.str()?;
            index_leaf_pages.insert(name, r.u32()? as u64);
        }
        Ok(TableStats { rows: hi << 32 | lo, cols, index_leaf_pages, table_pages })
    }
}

// ---------------------------------------------------------------- the catalog

/// A stored SELECT, expanded where it is named in FROM.
#[derive(Clone, Debug)]
pub struct ViewDef {
    pub name: String,
    pub cols: Vec<String>,
    pub sql: String,
}

impl ViewDef {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        w.str(&self.name);
        w.u32(self.cols.len() as u32);
        for c in &self.cols {
            w.str(c);
        }
        w.str(&self.sql);
        w.0
    }

    pub fn decode(buf: &[u8]) -> Result<ViewDef> {
        let mut r = R(buf, 0);
        let name = r.str()?;
        let n = r.u32()? as usize;
        let mut cols = Vec::with_capacity(n);
        for _ in 0..n {
            cols.push(r.str()?);
        }
        Ok(ViewDef { name, cols, sql: r.str()? })
    }
}

#[derive(Default, Clone)]
pub struct Catalog {
    pub views: HashMap<String, Arc<ViewDef>>,
    pub tables: HashMap<String, Arc<TableDef>>,
    pub indexes: HashMap<String, Arc<IndexDef>>,
    pub stats: HashMap<String, Arc<TableStats>>,
    /// bumped on every schema/statistics change; prepared plans check it
    pub version: u64,
}

fn lk(s: &str) -> String {
    s.to_ascii_lowercase()
}

impl Catalog {
    pub fn table(&self, name: &str) -> Result<Arc<TableDef>> {
        self.tables.get(&lk(name)).cloned().ok_or_else(|| Error::Sql(format!("no such table: {name}")))
    }

    pub fn indexes_of(&self, table: &str) -> Vec<Arc<IndexDef>> {
        let mut v: Vec<_> = self.indexes.values().filter(|i| i.table.eq_ignore_ascii_case(table)).cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn stats_of(&self, table: &str) -> Option<Arc<TableStats>> {
        self.stats.get(&lk(table)).cloned()
    }

    /// Catalog entries live in the tree rooted at the meta page's catalog pointer.
    pub fn tree(pager: &mut Pager) -> Result<BTree> {
        let root = pager.catalog_root()?;
        if root == 0 {
            let t = BTree::create(pager)?;
            pager.set_catalog_root(t.root)?;
            Ok(t)
        } else {
            Ok(BTree::open(root))
        }
    }

    pub fn load(pager: &mut Pager) -> Result<Catalog> {
        let tree = Self::tree(pager)?;
        let mut cat = Catalog::default();
        for (k, v) in tree.scan_all(pager)? {
            match k.first() {
                Some(b'T') => {
                    let t = TableDef::decode(&v)?;
                    cat.tables.insert(lk(&t.name), Arc::new(t));
                }
                Some(b'I') => {
                    let i = IndexDef::decode(&v)?;
                    cat.indexes.insert(lk(&i.name), Arc::new(i));
                }
                Some(b'V') => {
                    let v = ViewDef::decode(&v)?;
                    cat.views.insert(lk(&v.name), Arc::new(v));
                }
                Some(b'S') => {
                    let name = String::from_utf8_lossy(&k[1..]).into_owned();
                    cat.stats.insert(name, Arc::new(TableStats::decode(&v)?));
                }
                _ => return Err(Error::Corruption("unknown catalog entry".into())),
            }
        }
        cat.version = 1;
        Ok(cat)
    }

    pub fn save_table(pager: &mut Pager, t: &TableDef) -> Result<()> {
        let tree = Self::tree(pager)?;
        let mut k = vec![b'T'];
        k.extend_from_slice(lk(&t.name).as_bytes());
        tree.insert(pager, &k, &t.encode())?;
        Ok(())
    }

    pub fn save_index(pager: &mut Pager, i: &IndexDef) -> Result<()> {
        let tree = Self::tree(pager)?;
        let mut k = vec![b'I'];
        k.extend_from_slice(lk(&i.name).as_bytes());
        tree.insert(pager, &k, &i.encode())?;
        Ok(())
    }

    pub fn save_view(pager: &mut Pager, v: &ViewDef) -> Result<()> {
        let tree = Self::tree(pager)?;
        let mut k = vec![b'V'];
        k.extend_from_slice(lk(&v.name).as_bytes());
        tree.insert(pager, &k, &v.encode())?;
        Ok(())
    }

    pub fn save_stats(pager: &mut Pager, table: &str, s: &TableStats) -> Result<()> {
        let tree = Self::tree(pager)?;
        let mut k = vec![b'S'];
        k.extend_from_slice(lk(table).as_bytes());
        tree.insert(pager, &k, &s.encode())?;
        Ok(())
    }

    pub fn remove(pager: &mut Pager, kind: u8, name: &str) -> Result<()> {
        let tree = Self::tree(pager)?;
        let mut k = vec![kind];
        k.extend_from_slice(lk(name).as_bytes());
        tree.delete(pager, &k)?;
        Ok(())
    }

    pub fn dump(pager: &mut Pager) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let tree = Self::tree(pager)?;
        tree.range(pager, Bound::Unbounded, Bound::Unbounded, usize::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pager::tests::tmp;

    fn sample() -> TableDef {
        TableDef {
            name: "Users".into(),
            columns: vec![
                Column { name: "id".into(), ty: ColType::Integer, not_null: true, default: None, hidden: false },
                Column { name: "name".into(), ty: ColType::Text, not_null: false, default: Some(Value::Text("anon".into())), hidden: false },
                Column { name: "score".into(), ty: ColType::Real, not_null: false, default: Some(Value::Real(-1.5)), hidden: false },
                Column { name: "rowid".into(), ty: ColType::Integer, not_null: true, default: None, hidden: true },
            ],
            pk: vec![0],
            root: 7,
        }
    }

    #[test]
    fn table_roundtrip() {
        let t = sample();
        let d = TableDef::decode(&t.encode()).unwrap();
        assert_eq!(d.name, "Users");
        assert_eq!(d.root, 7);
        assert_eq!(d.pk, vec![0]);
        assert_eq!(d.columns.len(), 4);
        assert!(d.columns[3].hidden && d.columns[0].not_null);
        assert_eq!(d.columns[1].default, Some(Value::Text("anon".into())));
        assert_eq!(d.columns[2].default, Some(Value::Real(-1.5)));
        assert_eq!(d.col_index("NAME"), Some(1));
        assert!(d.integer_pk());
    }

    #[test]
    fn index_and_stats_roundtrip() {
        let i = IndexDef { name: "i1".into(), table: "t".into(), columns: vec![2, 0], unique: true, root: 9, auto: true };
        let d = IndexDef::decode(&i.encode()).unwrap();
        assert_eq!((d.columns.clone(), d.unique, d.auto, d.root), (vec![2, 0], true, true, 9));
        let mut s = TableStats { rows: 5_000_000_000, table_pages: 12, ..Default::default() };
        s.cols.push(ColStats { distinct: 10, nulls: 2, min: Some(Value::Int(1)), max: Some(Value::Text("z".into())), histogram: vec![Value::Int(3), Value::Int(9)] });
        s.index_leaf_pages.insert("i1".into(), 4);
        let d = TableStats::decode(&s.encode()).unwrap();
        assert_eq!(d.rows, 5_000_000_000);
        assert_eq!(d.cols[0].histogram.len(), 2);
        assert_eq!(d.cols[0].max, Some(Value::Text("z".into())));
        assert_eq!(d.index_leaf_pages["i1"], 4);
    }

    #[test]
    fn catalog_persists() {
        let path = tmp("catalog");
        {
            let mut p = Pager::open(&path, 32).unwrap();
            let mut t = sample();
            t.root = BTree::create(&mut p).unwrap().root;
            Catalog::save_table(&mut p, &t).unwrap();
            Catalog::save_index(&mut p, &IndexDef { name: "ix".into(), table: "users".into(), columns: vec![1], unique: false, root: 3, auto: false }).unwrap();
        }
        let mut p = Pager::open(&path, 32).unwrap();
        let c = Catalog::load(&mut p).unwrap();
        assert!(c.table("USERS").is_ok());
        assert!(c.table("nope").is_err());
        assert_eq!(c.indexes_of("users").len(), 1);
        std::fs::remove_file(&path).ok();
    }
}
