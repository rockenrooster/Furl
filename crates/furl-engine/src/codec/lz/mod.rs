//! LZ77 with context-mixed literals, for programs, tokenised text and other data full of repeats.
//!
//! Data is cut into blocks of about a megabyte that are coded independently, so blocks can be encoded and entropy
//! decoded in parallel. Matches may nevertheless reach back to the start of the whole stream:
//!
//!   Phase 1 (any order)   decode() restores a block except for bytes copied from before the block. Those read as zero
//!   for now,
//!                         also as context for the literals, which the encoder imitates.
//!   Phase 2 (in order)    resolve() repeats the copies of the block once everything before it is complete.
mod coder;
mod far;
mod models;
mod optimal;
mod parse;

#[cfg(feature = "testing")]
pub use coder::encode_sequences;
pub use coder::{decode, encode, encode_twice, resolve};
pub use far::{FarIndex, MOST_SAMPLES};
pub use models::{ALL_BY_RECORD, BY_FOUR, BY_NOTHING, BY_RECORD, SEGMENT_HEAD}; // for tests
pub use parse::log2_16;

use super::cdf::{Cdf16, Coded};
use crate::base::{Buffer, Plain};

pub const MAX_BLOCK: usize = 1 << 22;
pub const MAX_DISTANCE: u32 = (1 << 30) - 1;

/// A repeat of earlier data that the block's own search may miss, found by a global one (far.rs). A list of them is
/// sorted by position.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C)]
pub struct FarMatch {
    pub at: u32,       // position in the block
    pub distance: u32, // from there; may reach before the block
}
unsafe impl Plain for FarMatch {}
/// The parser follows a FarMatch backwards for so many bytes: at least that much of the stream must precede its source.
pub const HINT_REACH: u32 = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C)]
pub struct Sequence {
    pub literals: u32, // coded before the match
    pub length: u32,   // 0 only for the last one of a block
    pub distance: u32,
}
unsafe impl Plain for Sequence {}

/// What a block is made of, as far as that matters here: whether numbers and records can be in it, whose bytes have their places.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Contents {
    Text,
    Other,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Effort {
    /// The search of the quick codec, only within a block and without far matches; for blocks up to `quick::MAX_BLOCK`.
    Quick,
    Fast,
    Normal,
    Thorough,
}

/// Working memory of `encode()` and `decode()`, sized by the block. Keep it for the next one.
#[derive(Default)]
pub struct Workspace {
    coded: Buffer<Coded>,
    stream: Buffer<u8>,
    models: Buffer<Cdf16>,
    known: Buffer<u8>, // the block as the decoder sees it in phase 1
    // the literals of a segment: position, place for their symbols, expected byte
    lit_at: Buffer<u32>,
    lit_event: Buffer<u16>,
    lit_expected: Buffer<u8>,
    /// For `FarIndex::matches()`.
    pub hints: Buffer<FarMatch>,
    literal_prices: Buffer<u8>, // what it costs to code a byte after another one
    // of the first go in `encode_twice()`: what it has made, and for every byte what the last distance lets expect there
    first: Buffer<u8>,
    expected: Buffer<u8>,
    parsing: Parsing,
}
#[derive(Default)]
struct Parsing {
    sequences: Vec<Sequence>,
    tables: Buffer<u32>, // of the match finder
    search: Buffer<u8>,  // for the cheapest way through the block, or what the quick search finds
    pairs: Buffer<u32>,  // how often a byte follows another one
    /// What every byte of the block would cost as a literal, from the first go through it. `knows_costs`: the search uses these, and begins with the prices that are left in its memory.
    costs: Buffer<u8>,
    knows_costs: bool,
}

/// Worst case size of `encode()` output for n input bytes.
pub const fn bound(n: usize) -> usize {
    n + n / 4 + 1024
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::SLACK;
    use crate::codec::Vintage;

    /// Working memory is sized by the block, so blocks that take the most symbols per byte must not write past it. All
    /// buffers are given far more room than they will ask for, and the rest must stay as it was.
    #[test]
    fn working_memory_is_enough() {
        const ROOM: usize = 1 << 20;
        const MARK: u8 = 0xa7;
        fn fill<T: Plain>(b: &mut Buffer<T>) {
            b.resize(ROOM);
            unsafe { b.mut_ptr().cast::<u8>().write_bytes(MARK, ROOM * size_of::<T>()) };
        }
        #[track_caller]
        fn look<T: Plain>(name: &str, b: &mut Buffer<T>) {
            let used = (b.len() * size_of::<T>() + SLACK).min(ROOM * size_of::<T>());
            assert!(b.capacity() >= ROOM, "{name}");
            let all = unsafe { core::slice::from_raw_parts(b.ptr().cast::<u8>(), ROOM * size_of::<T>()) };
            assert!(all[used..].iter().all(|b| *b == MARK), "wrote past {name}");
        }
        macro_rules! each {
            ($f:ident($w:expr)) => {{
                let w = $w;
                each!($f, w.coded, w.stream, w.models, w.known, w.lit_at, w.lit_event, w.lit_expected);
                each!($f, w.literal_prices, w.parsing.tables, w.parsing.search, w.parsing.pairs);
            }};
            (fill, $($b:expr),*) => { $(fill(&mut $b);)* };
            (look, $($b:expr),*) => { $(look(stringify!($b), &mut $b);)* };
        }
        let mut seed = 6u64;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            ((seed >> 33) % n as u64) as usize
        };
        let mut ws = Workspace::default();
        for round in 0..200 {
            let n = if round % 4 == 0 { 1 + below(1000) } else { 1000 + below(30_000) };
            let mut b: Vec<u8> = (0..n + SLACK).map(|_| below(256) as u8).collect();
            // nearly incompressible, with as many short matches as possible: two or three bytes from not far away
            let (gap, most, window) = (below(5), 2 + below(3), 16 << below(11));
            let mut i = 8;
            while i + 8 < n {
                i += below(gap + 1);
                let from = i - 1 - below(i.min(window));
                for k in 0..2 + below(most) {
                    b[i] = b[from + k];
                    i += 1;
                }
            }
            each!(fill(&mut ws));
            let effort = [Effort::Quick, Effort::Fast, Effort::Normal, Effort::Thorough][round % 4 ^ round / 4 % 4];
            let (mut out, mut back) = (Buffer::<u8>::with_size(bound(n)), Buffer::<u8>::with_size(n));
            let of = if round % 3 == 0 { Contents::Text } else { Contents::Other };
            let size = unsafe { encode(b.as_ptr(), 0, n, of, &[], effort, out.mut_ptr(), &mut ws) };
            each!(look(&mut ws));
            if size != 0 {
                let (mut copies, mut open) = (Vec::new(), false);
                let to = back.mut_ptr();
                let good =
                    unsafe { decode(out.ptr(), size, to, n, 0, Vintage::Latest, &mut copies, &mut open, &mut ws) };
                assert!(good && back[..] == b[..n], "round {round}, {n} bytes");
            }
        }
    }
}
