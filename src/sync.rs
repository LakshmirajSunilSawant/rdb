//! A mutex for very short critical sections: spin (then yield) before parking the thread.
//!
//! The pager lock is held for about a microsecond per operation. With the standard mutex a
//! contended acquire parks the thread, and waking it costs tens of microseconds - far more than the
//! work being protected - so concurrent readers collapse to a fraction of one reader's throughput.
//! Spinning briefly first keeps the hand-off cheap. Same API as `std::sync::Mutex::lock`.

use std::sync::{LockResult, Mutex, MutexGuard, TryLockError, TryLockResult};

pub struct Mu<T>(Mutex<T>);

impl<T> Mu<T> {
    pub fn new(v: T) -> Mu<T> {
        Mu(Mutex::new(v))
    }

    pub fn lock(&self) -> LockResult<MutexGuard<'_, T>> {
        let mut spins = 0u32;
        loop {
            match self.0.try_lock() {
                Ok(g) => return Ok(g),
                Err(TryLockError::Poisoned(e)) => return Err(e),
                Err(TryLockError::WouldBlock) => {
                    spins += 1;
                    if spins < 64 {
                        for _ in 0..(1u32 << (spins / 8).min(5)) {
                            std::hint::spin_loop();
                        }
                    } else if spins < 400 {
                        std::thread::yield_now();
                    } else {
                        return self.0.lock(); // long wait (e.g. a checkpoint): park
                    }
                }
            }
        }
    }

    pub fn try_lock(&self) -> TryLockResult<MutexGuard<'_, T>> {
        self.0.try_lock()
    }
}

/// Fast non-cryptographic hasher for the executor's hash tables (keys are short byte strings).
#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut b = [0u8; 8];
            b[..chunk.len()].copy_from_slice(chunk);
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn finish(&self) -> u64 {
        let x = self.0;
        (x ^ (x >> 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (x >> 29)
    }
}

pub type FxBuild = std::hash::BuildHasherDefault<FxHasher>;
pub type FxMap<K, V> = std::collections::HashMap<K, V, FxBuild>;
pub type FxSet<K> = std::collections::HashSet<K, FxBuild>;
