//! File I/O abstraction. `RealFile` is the production implementation; `SimFile` simulates a disk
//! with a volatile write cache so tests can "pull the plug" at any I/O operation:
//! writes that were not fsynced may be dropped, applied, or torn at sector granularity.

use crate::rng::Rng;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub trait Io: Send {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()>;
    /// Make every earlier write durable.
    fn sync(&mut self) -> io::Result<()>;
    fn len(&mut self) -> io::Result<u64>;
    fn set_len(&mut self, len: u64) -> io::Result<()>;
}

// ---------------------------------------------------------------- real files

pub struct RealFile {
    f: File,
}

impl RealFile {
    pub fn open<P: AsRef<Path>>(path: P) -> io::Result<RealFile> {
        let f = OpenOptions::new().read(true).write(true).create(true).open(path)?;
        Ok(RealFile { f })
    }
}

#[cfg(unix)]
fn raw_read(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, off)
}
#[cfg(unix)]
fn raw_write(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(f, buf, off)
}
#[cfg(windows)]
fn raw_read(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, off)
}
#[cfg(windows)]
fn raw_write(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(f, buf, off)
}

impl Io for RealFile {
    fn read_at(&mut self, mut off: u64, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = raw_read(&self.f, buf, off)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    fn write_at(&mut self, mut off: u64, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = raw_write(&self.f, buf, off)?;
            buf = &buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    fn sync(&mut self) -> io::Result<()> {
        self.f.sync_data()
    }
    fn len(&mut self) -> io::Result<u64> {
        Ok(self.f.metadata()?.len())
    }
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.f.set_len(len)
    }
}

// ---------------------------------------------------------------- simulated crashing disk

const SECTOR: usize = 512;

struct SimInner {
    real: RealFile,
    pending: Vec<(u64, Vec<u8>)>, // writes not yet fsynced, in issue order
    pending_len: Option<u64>,     // file length including pending writes
}

/// Shared crash controller for all simulated files of one database.
pub struct SimCtl {
    state: Mutex<CtlState>,
}

struct CtlState {
    ops: u64,
    crash_at: Option<u64>,
    crashed: bool,
    rng: Rng,
    files: Vec<Arc<Mutex<SimInner>>>,
}

impl SimCtl {
    /// `crash_at`: crash when the n-th I/O operation (write or sync, 1-based) is attempted.
    pub fn new(seed: u64, crash_at: Option<u64>) -> Arc<SimCtl> {
        Arc::new(SimCtl { state: Mutex::new(CtlState { ops: 0, crash_at, crashed: false, rng: Rng::new(seed), files: Vec::new() }) })
    }

    pub fn crashed(&self) -> bool {
        self.state.lock().unwrap().crashed
    }

    pub fn ops(&self) -> u64 {
        self.state.lock().unwrap().ops
    }

    /// Power loss now: keep a random subset of the unsynced writes (possibly torn).
    pub fn crash_now(&self) {
        let mut st = self.state.lock().unwrap();
        Self::do_crash(&mut st);
    }

    fn do_crash(st: &mut CtlState) {
        if st.crashed {
            return;
        }
        st.crashed = true;
        let files = st.files.clone();
        for f in files {
            let mut inner = f.lock().unwrap();
            let pending = std::mem::take(&mut inner.pending);
            inner.pending_len = None;
            for (off, data) in pending {
                let choice = st.rng.below(10);
                let apply: Option<usize> = match choice {
                    0..=3 => None,                                    // lost
                    4..=7 => Some(data.len()),                        // landed
                    _ => Some((st.rng.below((data.len() / SECTOR + 1) as u64) as usize * SECTOR).min(data.len())), // torn
                };
                if let Some(n) = apply {
                    if n > 0 {
                        let _ = inner.real.write_at(off, &data[..n]);
                    }
                }
            }
            let _ = inner.real.sync();
        }
    }

    /// Count an operation; returns Err if the crash point is reached (the crash is applied).
    fn tick(&self) -> io::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.crashed {
            return Err(io::Error::new(io::ErrorKind::Other, "simulated crash"));
        }
        st.ops += 1;
        if st.crash_at == Some(st.ops) {
            Self::do_crash(&mut st);
            return Err(io::Error::new(io::ErrorKind::Other, "simulated crash"));
        }
        Ok(())
    }
}

pub struct SimFile {
    inner: Arc<Mutex<SimInner>>,
    ctl: Arc<SimCtl>,
}

impl SimFile {
    pub fn open<P: AsRef<Path>>(path: P, ctl: &Arc<SimCtl>) -> io::Result<SimFile> {
        let inner = Arc::new(Mutex::new(SimInner { real: RealFile::open(path)?, pending: Vec::new(), pending_len: None }));
        ctl.state.lock().unwrap().files.push(inner.clone());
        Ok(SimFile { inner, ctl: ctl.clone() })
    }
}

impl Io for SimFile {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        if self.ctl.crashed() {
            return Err(io::Error::new(io::ErrorKind::Other, "simulated crash"));
        }
        let mut g = self.inner.lock().unwrap();
        let len = {
            let real_len = g.real.len()?;
            g.pending_len.unwrap_or(real_len)
        };
        if off + buf.len() as u64 > len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // base content from the durable file (zeros past its end), then overlay pending writes
        let real_len = g.real.len()?;
        for b in buf.iter_mut() {
            *b = 0;
        }
        if off < real_len {
            let n = ((real_len - off) as usize).min(buf.len());
            g.real.read_at(off, &mut buf[..n])?;
        }
        for (poff, data) in &g.pending {
            let (s, e) = (off.max(*poff), (off + buf.len() as u64).min(*poff + data.len() as u64));
            if s < e {
                buf[(s - off) as usize..(e - off) as usize].copy_from_slice(&data[(s - poff) as usize..(e - poff) as usize]);
            }
        }
        Ok(())
    }

    fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
        self.ctl.tick()?;
        let mut g = self.inner.lock().unwrap();
        let real_len = g.real.len()?;
        let cur = g.pending_len.unwrap_or(real_len);
        g.pending_len = Some(cur.max(off + buf.len() as u64));
        g.pending.push((off, buf.to_vec()));
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        self.ctl.tick()?;
        let mut g = self.inner.lock().unwrap();
        let pending = std::mem::take(&mut g.pending);
        g.pending_len = None;
        for (off, data) in pending {
            g.real.write_at(off, &data)?;
        }
        Ok(()) // durability is modelled by `pending`; skip the real fsync so crash tests run fast
    }

    fn len(&mut self) -> io::Result<u64> {
        let mut g = self.inner.lock().unwrap();
        let real_len = g.real.len()?;
        Ok(g.pending_len.unwrap_or(real_len))
    }

    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.ctl.tick()?;
        let mut g = self.inner.lock().unwrap();
        // flush earlier writes first so truncation order is well defined
        let pending = std::mem::take(&mut g.pending);
        g.pending_len = None;
        for (off, data) in pending {
            g.real.write_at(off, &data)?;
        }
        g.real.set_len(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pager::tests::tmp;

    #[test]
    fn real_file_roundtrip() {
        let p = tmp("io_real");
        let mut f = RealFile::open(&p).unwrap();
        f.write_at(10, b"hello").unwrap();
        let mut b = [0u8; 5];
        f.read_at(10, &mut b).unwrap();
        assert_eq!(&b, b"hello");
        assert_eq!(f.len().unwrap(), 15);
        assert!(f.read_at(14, &mut b).is_err());
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn sim_file_reads_its_own_pending_writes() {
        let p = tmp("io_sim");
        let ctl = SimCtl::new(1, None);
        let mut f = SimFile::open(&p, &ctl).unwrap();
        f.write_at(0, &[1u8; 100]).unwrap();
        f.sync().unwrap();
        f.write_at(50, &[9u8; 100]).unwrap(); // unsynced, extends the file
        assert_eq!(f.len().unwrap(), 150);
        let mut b = [0u8; 150];
        f.read_at(0, &mut b).unwrap();
        assert_eq!(b[49], 1);
        assert_eq!(b[50], 9);
        assert_eq!(b[149], 9);
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn crash_loses_or_tears_unsynced_writes_but_never_synced_ones() {
        for seed in 0..40u64 {
            let p = tmp(&format!("io_crash{seed}"));
            let ctl = SimCtl::new(seed, Some(4));
            let mut f = SimFile::open(&p, &ctl).unwrap();
            f.write_at(0, &vec![7u8; 2048]).unwrap(); // op 1
            f.sync().unwrap(); // op 2
            f.write_at(2048, &vec![8u8; 4096]).unwrap(); // op 3 (unsynced)
            assert!(f.write_at(0, &[1]).is_err()); // op 4 = crash
            assert!(ctl.crashed());
            assert!(f.sync().is_err());
            let mut real = RealFile::open(&p).unwrap();
            let len = real.len().unwrap();
            assert!(len >= 2048);
            let mut b = vec![0u8; 2048];
            real.read_at(0, &mut b).unwrap();
            assert!(b.iter().all(|&x| x == 7), "synced data must survive");
            if len > 2048 {
                let mut t = vec![0u8; (len - 2048) as usize];
                real.read_at(2048, &mut t).unwrap();
                assert!(t.iter().all(|&x| x == 8 || x == 0));
            }
            std::fs::remove_file(&p).ok();
        }
    }
}
