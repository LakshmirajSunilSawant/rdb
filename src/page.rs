//! Fixed-size 8 KB page with a 32-byte header.
//!
//! Header layout:
//!   0      page type (u8)
//!   1      flags (u8)
//!   2..4   free-space pointer (u16)
//!   4..8   CRC32C of the whole page with this field zeroed (u32)
//!   8..16  LSN of last change (u64)
//!   16..20 next / right-sibling / free-list link (u32)
//!   20..22 slot count (u16)
//!   22..32 reserved

use crate::crc;

pub const PAGE_SIZE: usize = 8192;
pub const HEADER_SIZE: usize = 32;
pub type PageId = u32;
pub const NO_PAGE: PageId = 0; // page 0 is the meta page, so 0 doubles as "none"

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PageType {
    Free = 0,
    Meta = 1,
    Leaf = 2,
    Internal = 3,
    Overflow = 4,
}

impl PageType {
    pub fn from_u8(b: u8) -> Option<PageType> {
        Some(match b {
            0 => PageType::Free,
            1 => PageType::Meta,
            2 => PageType::Leaf,
            3 => PageType::Internal,
            4 => PageType::Overflow,
            _ => return None,
        })
    }
}

const OFF_TYPE: usize = 0;
const OFF_FREE: usize = 2;
const OFF_CRC: usize = 4;
const OFF_LSN: usize = 8;
const OFF_NEXT: usize = 16;
const OFF_NSLOTS: usize = 20;

#[derive(Clone)]
pub struct Page {
    pub id: PageId,
    pub buf: Box<[u8; PAGE_SIZE]>,
}

impl Page {
    pub fn new(id: PageId, ty: PageType) -> Page {
        let mut p = Page { id, buf: Box::new([0u8; PAGE_SIZE]) };
        p.buf[OFF_TYPE] = ty as u8;
        p.set_free_ptr_usize(PAGE_SIZE);
        p
    }

    pub fn from_bytes(id: PageId, bytes: &[u8]) -> Page {
        let mut buf = Box::new([0u8; PAGE_SIZE]);
        buf.copy_from_slice(bytes);
        Page { id, buf }
    }

    pub fn raw_type(&self) -> u8 {
        self.buf[OFF_TYPE]
    }
    pub fn page_type(&self) -> Option<PageType> {
        PageType::from_u8(self.buf[OFF_TYPE])
    }
    pub fn set_type(&mut self, ty: PageType) {
        self.buf[OFF_TYPE] = ty as u8;
    }

    pub fn get_u16(&self, off: usize) -> u16 {
        u16::from_le_bytes(self.buf[off..off + 2].try_into().unwrap())
    }
    pub fn set_u16(&mut self, off: usize, v: u16) {
        self.buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
    pub fn get_u32(&self, off: usize) -> u32 {
        u32::from_le_bytes(self.buf[off..off + 4].try_into().unwrap())
    }
    pub fn set_u32(&mut self, off: usize, v: u32) {
        self.buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    pub fn get_u64(&self, off: usize) -> u64 {
        u64::from_le_bytes(self.buf[off..off + 8].try_into().unwrap())
    }
    pub fn set_u64(&mut self, off: usize, v: u64) {
        self.buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// Free-space pointer (8192 fits in u16).
    pub fn free_ptr(&self) -> usize {
        self.get_u16(OFF_FREE) as usize
    }
    pub fn set_free_ptr_usize(&mut self, v: usize) {
        debug_assert!(v <= PAGE_SIZE);
        self.set_u16(OFF_FREE, v as u16);
    }

    pub fn lsn(&self) -> u64 {
        self.get_u64(OFF_LSN)
    }
    pub fn set_lsn(&mut self, lsn: u64) {
        self.set_u64(OFF_LSN, lsn);
    }
    pub fn next(&self) -> PageId {
        self.get_u32(OFF_NEXT)
    }
    pub fn set_next(&mut self, n: PageId) {
        self.set_u32(OFF_NEXT, n);
    }
    pub fn nslots(&self) -> usize {
        self.get_u16(OFF_NSLOTS) as usize
    }
    pub fn set_nslots(&mut self, n: usize) {
        self.set_u16(OFF_NSLOTS, n as u16);
    }

    /// Bytes inside the cell area that are dead (freed cells not yet compacted).
    pub fn frag(&self) -> usize {
        self.get_u16(22) as usize
    }
    pub fn set_frag(&mut self, v: usize) {
        self.set_u16(22, v as u16);
    }

    pub fn stored_crc(&self) -> u32 {
        self.get_u32(OFF_CRC)
    }

    /// CRC over the page with the checksum field treated as zero.
    pub fn compute_crc(&self) -> u32 {
        let mut c = crc::update(!0, &self.buf[..OFF_CRC]);
        c = crc::update(c, &[0u8; 4]);
        c = crc::update(c, &self.buf[OFF_CRC + 4..]);
        !c
    }

    /// Stamp the checksum; call right before writing to disk.
    pub fn seal(&mut self) {
        let c = self.compute_crc();
        self.set_u32(OFF_CRC, c);
    }

    pub fn verify(&self) -> bool {
        self.stored_crc() == self.compute_crc()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_verify_and_tamper() {
        let mut p = Page::new(3, PageType::Leaf);
        p.buf[100] = 42;
        p.set_lsn(77);
        p.seal();
        assert!(p.verify());
        p.buf[5000] ^= 1;
        assert!(!p.verify());
    }

    #[test]
    fn header_fields() {
        let mut p = Page::new(1, PageType::Internal);
        assert_eq!(p.free_ptr(), PAGE_SIZE);
        p.set_free_ptr_usize(4000);
        p.set_next(9);
        p.set_nslots(12);
        p.set_lsn(1 << 40);
        assert_eq!(p.free_ptr(), 4000);
        assert_eq!(p.next(), 9);
        assert_eq!(p.nslots(), 12);
        assert_eq!(p.lsn(), 1 << 40);
        assert_eq!(p.page_type(), Some(PageType::Internal));
        p.set_free_ptr_usize(PAGE_SIZE);
        assert_eq!(p.free_ptr(), PAGE_SIZE);
    }
}
