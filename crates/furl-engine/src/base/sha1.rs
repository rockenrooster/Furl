//! SHA-1. Archives of the kind ZPAQ have it for every piece of a file. It tells damage from what is right, but not whether somebody has changed something on purpose.
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

use super::load;

pub type Digest = [u8; 20];
const K: [u32; 4] = [0x5a82_7999, 0x6ed9_eba1, 0x8f1b_bcdc, 0xca62_c1d6];
const BLOCK: usize = 64;

/// Those for SHA-1 and SHA-256 come together.
fn has_instructions() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::is_x86_feature_detected!("sha");
    #[cfg(target_arch = "aarch64")]
    return std::arch::is_aarch64_feature_detected!("sha2");
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    false
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha,sse4.1,ssse3")]
unsafe fn add_blocks_quickly(state: &mut [u32; 5], data: &[u8]) {
    let order = _mm_set_epi64x(0x0001_0203_0405_0607, 0x0809_0a0b_0c0d_0e0f);
    let mut abcd = _mm_shuffle_epi32::<0x1b>(load(state.as_ptr().cast()));
    let mut e = _mm_set_epi32(state[4] as i32, 0, 0, 0);
    for block in data.chunks_exact(BLOCK) {
        let before = (abcd, e);
        let mut w = [_mm_setzero_si128(); 20];
        for i in 0..20 {
            w[i] = if i < 4 {
                _mm_shuffle_epi8(load(block.as_ptr().add(16 * i)), order)
            } else {
                let sum = _mm_xor_si128(_mm_sha1msg1_epu32(w[i - 4], w[i - 3]), w[i - 2]);
                _mm_sha1msg2_epu32(sum, w[i - 1])
            };
            let x = if i == 0 { _mm_add_epi32(e, w[0]) } else { _mm_sha1nexte_epu32(e, w[i]) };
            e = abcd;
            abcd = match i / 5 {
                0 => _mm_sha1rnds4_epu32::<0>(abcd, x),
                1 => _mm_sha1rnds4_epu32::<1>(abcd, x),
                2 => _mm_sha1rnds4_epu32::<2>(abcd, x),
                _ => _mm_sha1rnds4_epu32::<3>(abcd, x),
            };
        }
        e = _mm_sha1nexte_epu32(e, before.1);
        abcd = _mm_add_epi32(abcd, before.0);
    }
    let four = core::mem::transmute::<__m128i, [u32; 4]>(_mm_shuffle_epi32::<0x1b>(abcd));
    state[..4].copy_from_slice(&four);
    state[4] = _mm_extract_epi32::<3>(e) as u32;
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "sha2")]
unsafe fn add_blocks_quickly(state: &mut [u32; 5], data: &[u8]) {
    use core::arch::aarch64::*;
    let (mut abcd, mut e) = (vld1q_u32(state.as_ptr()), state[4]);
    for block in data.chunks_exact(BLOCK) {
        let before = (abcd, e);
        let mut w = [vdupq_n_u32(0); 20];
        for i in 0..20 {
            w[i] = if i < 4 {
                vreinterpretq_u32_u8(vrev32q_u8(load(block.as_ptr().add(16 * i))))
            } else {
                vsha1su1q_u32(vsha1su0q_u32(w[i - 4], w[i - 3], w[i - 2]), w[i - 1])
            };
            let x = vaddq_u32(w[i], vdupq_n_u32(K[i / 5]));
            let next = vsha1h_u32(vgetq_lane_u32::<0>(abcd));
            abcd = match i / 5 {
                0 => vsha1cq_u32(abcd, e, x),
                2 => vsha1mq_u32(abcd, e, x),
                _ => vsha1pq_u32(abcd, e, x),
            };
            e = next;
        }
        abcd = vaddq_u32(abcd, before.0);
        e = e.wrapping_add(before.1);
    }
    vst1q_u32(state.as_mut_ptr(), abcd);
    state[4] = e;
}
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
unsafe fn add_blocks_quickly(state: &mut [u32; 5], data: &[u8]) {
    add_blocks(state, data)
}

fn add_blocks(state: &mut [u32; 5], data: &[u8]) {
    for block in data.chunks_exact(BLOCK) {
        let mut w = [0u32; 80];
        for (w, x) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *w = u32::from_be_bytes(*x);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = *state;
        for (i, w) in w.iter().enumerate() {
            let f = match i / 20 {
                0 => b & c | !b & d,
                2 => b & c | b & d | c & d,
                _ => b ^ c ^ d,
            };
            let x = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(K[i / 20]).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, x);
        }
        for (s, x) in state.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(x);
        }
    }
}

/// The digest of something that comes bit by bit.
#[derive(Clone)]
pub struct Stream {
    state: [u32; 5],
    size: u64,
    /// What does not fill a block yet.
    rest: [u8; BLOCK],
    quickly: bool,
}
impl Default for Stream {
    fn default() -> Self {
        Self::new()
    }
}
impl Stream {
    pub fn new() -> Self {
        Self::with(has_instructions())
    }
    fn with(quickly: bool) -> Self {
        let state = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
        Self { state, size: 0, rest: [0; BLOCK], quickly }
    }
    fn blocks(&mut self, blocks: &[u8]) {
        if self.quickly {
            unsafe { add_blocks_quickly(&mut self.state, blocks) }
        } else {
            add_blocks(&mut self.state, blocks)
        }
    }
    pub fn add(&mut self, mut data: &[u8]) {
        let there = (self.size % BLOCK as u64) as usize;
        self.size += data.len() as u64;
        if there != 0 {
            let n = data.len().min(BLOCK - there);
            self.rest[there..there + n].copy_from_slice(&data[..n]);
            data = &data[n..];
            if there + n < BLOCK {
                return;
            }
            let full = self.rest;
            self.blocks(&full);
        }
        let (blocks, rest) = data.split_at(data.len() / BLOCK * BLOCK);
        self.blocks(blocks);
        self.rest[..rest.len()].copy_from_slice(rest);
    }
    pub fn finish(mut self) -> Digest {
        let there = (self.size % BLOCK as u64) as usize;
        let mut last = [0; 2 * BLOCK];
        last[..there].copy_from_slice(&self.rest[..there]);
        last[there] = 0x80;
        let end = if there < BLOCK - 8 { BLOCK } else { 2 * BLOCK };
        last[end - 8..end].copy_from_slice(&(self.size * 8).to_be_bytes());
        self.blocks(&last[..end]);
        let mut out = [0; 20];
        for (to, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            *to = x.to_be_bytes();
        }
        out
    }
}
fn digest(data: &[u8], quickly: bool) -> Digest {
    let mut all = Stream::with(quickly);
    all.add(data);
    all.finish()
}
pub fn sha1(data: &[u8]) -> Digest {
    digest(data, has_instructions())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_digests() {
        let hex = |d: Digest| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let million = vec![b'a'; 1_000_000];
        for (data, expected) in [
            (&b""[..], "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            (b"abc", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq", "84983e441c3bd26ebaae4aa1f95129e5e54670f1"),
            (&million, "34aa973cd4c4daa4f61eeb2bdbad27316534016f"),
        ] {
            assert_eq!(hex(digest(data, false)), expected);
            assert_eq!(hex(sha1(data)), expected);
        }
    }
    #[test]
    fn both_ways_are_the_same() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * i >> 3) as u8).collect();
        for n in 0..data.len() {
            let whole = sha1(&data[..n]);
            assert_eq!(digest(&data[..n], false), whole, "{n} bytes");
            let mut parts = Stream::new();
            data[..n].chunks(1 + n % 150).for_each(|part| parts.add(part));
            assert_eq!(parts.finish(), whole, "{n} bytes in parts");
        }
    }
}
