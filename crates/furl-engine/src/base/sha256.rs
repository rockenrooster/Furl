//! SHA-256, for contents that nobody can compare any more: two that differ do not have the same, whoever has made them.
use core::arch::x86_64::*;

use super::load;

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];
const BLOCK: usize = 64;

/// Most processors with AVX2 have instructions for it, but not all.
fn has_instructions() -> bool {
    std::is_x86_feature_detected!("sha")
}

#[target_feature(enable = "sha,sse4.1,ssse3")]
unsafe fn add_blocks_quickly(state: &mut [u32; 8], data: &[u8]) {
    let order = _mm_set_epi64x(0x0c0d_0e0f_0809_0a0b, 0x0405_0607_0001_0203);
    let at = |i: usize| -> __m128i { load(state.as_ptr().add(i).cast()) };
    // the instructions want a, b, e, f in one register and c, d, g, h in the other
    let (cdab, efgh) = (_mm_shuffle_epi32::<0xb1>(at(0)), _mm_shuffle_epi32::<0x1b>(at(4)));
    let (mut abef, mut cdgh) = (_mm_alignr_epi8::<8>(cdab, efgh), _mm_blend_epi16::<0xf0>(efgh, cdab));
    for block in data.chunks_exact(BLOCK) {
        let before = (abef, cdgh);
        let mut w = [_mm_setzero_si128(); 16];
        for i in 0..16 {
            w[i] = if i < 4 {
                _mm_shuffle_epi8(load(block.as_ptr().add(16 * i)), order)
            } else {
                let sum =
                    _mm_add_epi32(_mm_sha256msg1_epu32(w[i - 4], w[i - 3]), _mm_alignr_epi8::<4>(w[i - 1], w[i - 2]));
                _mm_sha256msg2_epu32(sum, w[i - 1])
            };
            let k = _mm_add_epi32(w[i], load(K.as_ptr().add(4 * i).cast()));
            cdgh = _mm_sha256rnds2_epu32(cdgh, abef, k);
            abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_shuffle_epi32::<0x0e>(k));
        }
        abef = _mm_add_epi32(abef, before.0);
        cdgh = _mm_add_epi32(cdgh, before.1);
    }
    let (feba, dchg) = (_mm_shuffle_epi32::<0x1b>(abef), _mm_shuffle_epi32::<0xb1>(cdgh));
    let parts = [_mm_blend_epi16::<0xf0>(feba, dchg), _mm_alignr_epi8::<8>(dchg, feba)];
    *state = core::mem::transmute::<[__m128i; 2], [u32; 8]>(parts);
}

fn add_blocks(state: &mut [u32; 8], data: &[u8]) {
    for block in data.chunks_exact(BLOCK) {
        let mut w = [0u32; 64];
        for (w, x) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *w = u32::from_be_bytes(*x);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let (a, b) =
                (a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3, b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10);
            w[i] = w[i - 16].wrapping_add(a).wrapping_add(w[i - 7]).wrapping_add(b);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (w, k) in w.iter().zip(K) {
            let x = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let x = h.wrapping_add(x).wrapping_add(e & f ^ !e & g).wrapping_add(k).wrapping_add(*w);
            let y = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let y = y.wrapping_add(a & b ^ a & c ^ b & c);
            (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(x), c, b, a, x.wrapping_add(y));
        }
        for (s, x) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(x);
        }
    }
}

/// The digest of something that comes bit by bit.
#[derive(Clone)]
pub struct Stream {
    state: [u32; 8],
    size: u64,
    /// What does not fill a block yet.
    rest: [u8; BLOCK],
    quickly: bool,
}
impl Stream {
    pub fn new() -> Self {
        Self::with(has_instructions())
    }
    fn with(quickly: bool) -> Self {
        let state = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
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
    pub fn finish(mut self) -> [u8; 32] {
        let there = (self.size % BLOCK as u64) as usize;
        let mut last = [0; 2 * BLOCK];
        last[..there].copy_from_slice(&self.rest[..there]);
        last[there] = 0x80;
        let end = if there < BLOCK - 8 { BLOCK } else { 2 * BLOCK };
        last[end - 8..end].copy_from_slice(&(self.size * 8).to_be_bytes());
        self.blocks(&last[..end]);
        let mut out = [0; 32];
        for (to, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            *to = x.to_be_bytes();
        }
        out
    }
}
fn digest(data: &[u8], quickly: bool) -> [u8; 32] {
    let mut all = Stream::with(quickly);
    all.add(data);
    all.finish()
}
pub fn sha256(data: &[u8]) -> [u8; 32] {
    digest(data, has_instructions())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_digests() {
        let hex = |d: [u8; 32]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let million = vec![b'a'; 1_000_000];
        for (data, expected) in [
            (&b""[..], "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            (b"abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (&million, "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"),
        ] {
            assert_eq!(hex(digest(data, false)), expected);
            assert_eq!(hex(sha256(data)), expected);
        }
    }
    #[test]
    fn both_ways_are_the_same() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * i >> 3) as u8).collect();
        for n in 0..data.len() {
            let whole = sha256(&data[..n]);
            assert_eq!(digest(&data[..n], false), whole, "{n} bytes");
            let mut parts = Stream::new();
            data[..n].chunks(1 + n % 150).for_each(|part| parts.add(part));
            assert_eq!(parts.finish(), whole, "{n} bytes in parts");
        }
    }
}
