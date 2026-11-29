//! CRC32C (Castagnoli). Hardware path on x86_64 with SSE4.2, table fallback otherwise.

const POLY: u32 = 0x82F6_3B78;

const fn make_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if c & 1 == 1 { (c >> 1) ^ POLY } else { c >> 1 };
            j += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static TABLE: [u32; 256] = make_table();

/// Raw (non-inverted) state update, software.
pub fn update_soft(mut c: u32, data: &[u8]) -> u32 {
    for &b in data {
        c = TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    c
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.2")]
unsafe fn update_hw(c: u32, data: &[u8]) -> u32 {
    use std::arch::x86_64::*;
    let mut c64 = c as u64;
    let mut chunks = data.chunks_exact(8);
    for ch in &mut chunks {
        c64 = _mm_crc32_u64(c64, u64::from_le_bytes(ch.try_into().unwrap()));
    }
    let mut c32 = c64 as u32;
    for &b in chunks.remainder() {
        c32 = _mm_crc32_u8(c32, b);
    }
    c32
}

/// Raw (non-inverted) state update; picks the fastest available path.
pub fn update(c: u32, data: &[u8]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("sse4.2") {
            return unsafe { update_hw(c, data) };
        }
    }
    update_soft(c, data)
}

pub fn crc32c(data: &[u8]) -> u32 {
    !update(!0, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vector() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(!update_soft(!0, b"123456789"), 0xE306_9283);
    }

    #[test]
    fn hw_matches_soft() {
        let mut x = 12345u64;
        for len in [0usize, 1, 7, 8, 9, 100, 8192] {
            let v: Vec<u8> = (0..len)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x as u8
                })
                .collect();
            assert_eq!(!update(!0, &v), !update_soft(!0, &v), "len {len}");
        }
    }

    #[test]
    fn split_update_equals_whole() {
        let v: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let whole = crc32c(&v);
        let split = !update(update(!0, &v[..333]), &v[333..]);
        assert_eq!(whole, split);
    }
}
