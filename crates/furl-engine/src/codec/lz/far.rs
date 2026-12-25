//! Finds distant repeats: for places in a block, the latest earlier places with the same six and the same sixteen
//! bytes, in an earlier block or farther back in the same one than the block's own search remembers. Works on the whole
//! stream at once by sorting sampled hashes, so no block needs to index what came before it.
//!
//! Three passes over the whole stream, each of them parallel:
//!   sample   every chunk picks some of its positions by content, so that repeats are sampled alike wherever they are,
//!   hashes the bytes there and
//!            sorts the samples into partitions by hash
//!   match    every partition walks its samples in stream order with a small hash table
//!   order    every block gathers what was found for it
//! Memory traffic is what limits this. Samples are few and small, and partitions are small enough for their tables to
//! stay in the L2 cache.
use core::arch::x86_64::*;
use std::sync::Mutex;
use std::thread::ThreadId;

use super::{Effort, FarMatch, HINT_REACH, MAX_BLOCK, MAX_DISTANCE};
use crate::base::heap::{self, Roomy};
use crate::base::pool::{Pool, Priority, lock};
use crate::base::trace::span;
use crate::base::{Buffer, Res, Sent, load, log2_floor, store, unlikely};

// Closer repeats are for the block's own search, which knows the last places with the same six bytes. It does not see
// that well which of them go on for long.
const NEAR_SHORT: u32 = 1 << 14;
const NEAR_LONG: u32 = 1 << 11;
/// The quick search has a single table, which has forgotten most of what is farther back.
const NEAR_QUICK: u32 = 1 << 16;
const CHUNK_BITS: u32 = 17; // chunks are small enough to spread evenly over the threads
const MIN_PARTITION_BITS: u32 = 6;
const MAX_PARTITION_BITS: u32 = 12;
const SMALL: usize = 64 << 20; // a stream that is searched more closely

// ---- which positions are sampled
//
// Every position gets a hash of the first eight bytes there, or six; a sample is a position whose hash is the smallest
// of some neighbours in a row. That spreads the samples evenly, and repeats always share one if they are long enough:
// with rows of two, one byte more than what is hashed will do. The hash looks at the difference between four bytes and
// those that follow (or overlap them, if six bytes have to do), which leaves out runs and other patterns with a short
// period: they are full of repeats of themselves.

const TILE: usize = 1024; // positions handled at once, so that everything stays in the L1 cache
const MARGIN: usize = 16; // hashes needed on either side

type Numbers = [u16; MARGIN + TILE + 64];
#[repr(C, align(32))]
struct Row(Numbers);
struct Tile {
    hash: Row,
    least: Row,
    most: Row,
    aside: Row,
}

/// Hashes of the 32 positions from p on.
#[inline(always)]
unsafe fn hash_positions<const STEP: usize>(p: *const u8, to: *mut u16) {
    let at = |i: usize| load::<__m256i>(p.add(i));
    let factor = _mm256_set1_epi32(0x9E37_79B1u32 as i32);
    // lane k of mixed(j) belongs to position 4k + j; its upper half counts, minus one so that 0 becomes the largest
    let mixed = |j: usize| _mm256_mullo_epi32(_mm256_sub_epi32(at(j), at(j + STEP)), factor);
    let one = _mm256_set1_epi16(1);
    let pair =
        |j: usize| _mm256_sub_epi16(_mm256_blend_epi16::<0xAA>(_mm256_srli_epi32::<16>(mixed(j)), mixed(j + 2)), one);
    let (even, odd) = (pair(0), pair(1));
    let (low, high) = (_mm256_unpacklo_epi16(even, odd), _mm256_unpackhi_epi16(even, odd));
    store(to.cast(), _mm256_permute2x128_si256::<0x20>(low, high));
    store(to.add(16).cast(), _mm256_permute2x128_si256::<0x31>(low, high));
}

/// Which bits are set in a byte, as a list.
static BITS_OF: [[u8; 8]; 256] = {
    let mut t = [[0; 8]; 256];
    let mut b = 0;
    while b < 256 {
        let (mut i, mut n) = (0, 0);
        while i < 8 {
            if b >> i & 1 != 0 {
                t[b][n] = i as u8;
                n += 1;
            }
            i += 1;
        }
        b += 1;
    }
    t
};

/// The largest, or smallest, of 1, 2 or 4 numbers `step` apart, for the sixteen rows that begin at p, p + 1 and so on.
#[inline(always)]
unsafe fn best_of<const LARGEST: bool>(p: *const u16, row: usize, step: usize) -> __m256i {
    let at = |i: usize| load::<__m256i>(p.add(i * step).cast());
    let best = |a, b| if LARGEST { _mm256_max_epu16(a, b) } else { _mm256_min_epu16(a, b) };
    match row {
        1 => at(0),
        2 => best(at(0), at(1)),
        _ => best(best(at(0), at(1)), best(at(2), at(3))),
    }
}
/// The same for every row that begins in [begin, end). Long rows are put together from shorter ones.
#[inline(always)]
unsafe fn best_of_rows<const ROW: usize, const LARGEST: bool>(
    from: *const u16, to: *mut u16, aside: *mut u16, begin: isize, end: isize,
) {
    if ROW <= 4 {
        let mut i = begin;
        while i < end {
            store(to.offset(i).cast(), best_of::<LARGEST>(from.offset(i), ROW, 1));
            i += 16;
        }
    } else {
        let mut i = begin;
        while i < end + 16 {
            store(aside.offset(i).cast(), best_of::<LARGEST>(from.offset(i), 4, 1));
            i += 16;
        }
        let mut i = begin;
        while i < end {
            store(to.offset(i).cast(), best_of::<LARGEST>(aside.offset(i), ROW / 4, 4));
            i += 16;
        }
    }
}

/// Lists the samples among the positions [at, at + n) of the stream as numbers relative to `base`. May write 8 more.
#[inline(always)]
unsafe fn list_samples<const ROW: usize, const STEP: usize>(
    stream: *const u8, at: usize, n: usize, base: usize, t: &mut Tile, mut out: *mut u32,
) -> *mut u32 {
    let before = ROW as isize - 1;
    let hash = t.hash.0.as_mut_ptr().add(MARGIN);
    let least = t.least.0.as_mut_ptr().add(MARGIN);
    let most = t.most.0.as_mut_ptr().add(MARGIN);
    let aside = t.aside.0.as_mut_ptr().add(MARGIN);
    if at >= MARGIN {
        let mut i = 0;
        while i < MARGIN + n + 16 {
            hash_positions::<STEP>(stream.add(at - MARGIN + i), hash.sub(MARGIN).add(i));
            i += 32;
        }
    } else {
        core::ptr::write_bytes(hash.sub(MARGIN), 0xff, MARGIN);
        let mut i = 0;
        while i < n + 16 {
            hash_positions::<STEP>(stream.add(at + i), hash.add(i));
            i += 32;
        }
    }
    // a hash is the smallest of some row if it is as large as the largest minimum of the rows it belongs to
    best_of_rows::<ROW, false>(hash, least, aside, -before, n as isize);
    best_of_rows::<ROW, true>(least, most, aside, -before, n as isize - before);
    let limit = _mm256_set1_epi16(0xfffeu16 as i16);
    let mut i = 0;
    while i < n {
        let picked = |j: usize| {
            let highest: __m256i = load(most.offset(-before).add(i + j).cast());
            _mm256_cmpeq_epi16(_mm256_min_epu16(highest, limit), load(hash.add(i + j).cast()))
        };
        let both = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi16(picked(0), picked(16)));
        let mut picks = _mm256_movemask_epi8(both) as u32;
        if unlikely(n - i < 32) {
            picks &= (1 << (n - i)) - 1;
        }
        let mut first = (at + i - base) as u32;
        for _ in 0..4 {
            let byte = (picks & 255) as usize;
            let places = _mm256_cvtepu8_epi32(_mm_loadl_epi64(BITS_OF.as_ptr().add(byte).cast()));
            store(out.cast(), _mm256_add_epi32(places, _mm256_set1_epi32(first as i32)));
            out = out.add(byte.count_ones() as usize);
            first += 8;
            picks >>= 8;
        }
        i += 32;
    }
    out
}

// ---- samples by partition

/// Memory that is needed for longer comes in big pieces: getting and returning many small ones takes too long.
#[derive(Default)]
struct Pieces {
    all: Vec<Buffer<u8>>,
    used: usize,
    size: usize,
}
impl Pieces {
    /// Aligned to 64 bytes, with room up to the next multiple of 64.
    fn take(&mut self, bytes: usize) -> *mut u8 {
        let bytes = bytes.next_multiple_of(64);
        if self.used + bytes > self.size {
            let size = bytes.max(1 << 20);
            self.all.push(Buffer::with_size(size));
            self.size = size;
            self.used = 0;
        }
        let at = self.used;
        self.used += bytes;
        unsafe { self.all.last_mut().unwrap().mut_ptr().add(at) }
    }
}

const RECENT: usize = 1 << 12;
/// What a thread that takes part in a search works with. It stays with its thread, and so in that core's cache.
struct Scratch {
    tile: Tile,
    places: [u32; TILE + 8],
    recent: [u32; RECENT],
    count: [u32; (1 << MAX_PARTITION_BITS) + 1],
    kept: Buffer<u64>,
    table: Buffer<u64>,
    sorted: Buffer<u8>,
    found: Buffer<FarMatch>,
    by_block: Buffer<FarMatch>,
    bounds: Buffer<u32>,
    samples: Pieces,
    finds: Pieces,
}
impl Scratch {
    fn new() -> Box<Self> {
        let row = || Row([0; MARGIN + TILE + 64]);
        Box::new(Self {
            tile: Tile { hash: row(), least: row(), most: row(), aside: row() },
            places: [0; TILE + 8],
            recent: [0; RECENT],
            count: [0; (1 << MAX_PARTITION_BITS) + 1],
            kept: Buffer::new(),
            table: Buffer::new(),
            sorted: Buffer::new(),
            found: Buffer::new(),
            by_block: Buffer::new(),
            bounds: Buffer::new(),
            samples: Pieces::default(),
            finds: Pieces::default(),
        })
    }
}
#[derive(Default)]
struct Scratches(Mutex<Vec<(ThreadId, Option<Box<Scratch>>)>>);
impl Scratches {
    fn with(&self, f: impl FnOnce(&mut Scratch)) {
        let me = std::thread::current().id();
        let mine = lock(&self.0).iter_mut().find(|x| x.0 == me).and_then(|x| x.1.take());
        let mut mine = mine.unwrap_or_else(Scratch::new);
        // others look at what is in there, whatever becomes of this task
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut mine)));
        let mut all = lock(&self.0);
        match all.iter_mut().find(|x| x.0 == me) {
            Some(x) => x.1 = Some(mine),
            None => all.push((me, Some(mine))),
        }
        drop(all);
        if let Err(why) = r {
            std::panic::resume_unwind(why);
        }
    }
}

/// Copies to memory that is not in the cache, without reading it first. `to` must be aligned to 32 bytes; writes up to
/// the next multiple of 32.
unsafe fn stream_out(to: *mut u8, from: *const u8, bytes: usize) {
    let mut i = 0;
    while i < bytes {
        _mm256_stream_si256(to.add(i).cast(), load(from.add(i)));
        i += 32;
    }
    _mm_sfence();
}

/// A sample in five bytes: position in its chunk, then what the partition does not tell about the hash.
const SAMPLE_BYTES: usize = 5;
const KEY_MASK: u32 = (1 << (40 - CHUNK_BITS)) - 1;

/// A piece of a block. Samples are sorted by partition; within one they keep their order.
struct Chunk {
    begin: usize,
    end: usize,
    block: u32,
    memory: Sent<*const u8>, // number of the first sample of every partition, and the end; then the samples
}
impl Chunk {
    #[inline(always)]
    unsafe fn bound(&self, partition: usize) -> usize {
        *self.memory.0.cast::<u32>().add(partition) as usize
    }
    #[inline(always)]
    unsafe fn samples(&self, partition_bits: u32) -> *const u8 {
        self.memory.0.add(samples_at(partition_bits))
    }
}
const fn samples_at(partition_bits: u32) -> usize {
    ((1 << partition_bits) + 1) * size_of::<u32>()
}

/// `WINDOW` bytes have to agree. Positions so close to the end that the choice would depend on what lies behind it are
/// left out.
#[inline(never)]
unsafe fn sample<const ROW: usize, const WINDOW: usize>(
    stream: *const u8, size: usize, c: &mut Chunk, partition_bits: u32, s: &mut Scratch,
) {
    let tail = WINDOW.max(8) + ROW;
    let end = c.end.min(size.saturating_sub(tail));
    let n = end.saturating_sub(c.begin);
    let partitions = 1usize << partition_bits;
    let shift = 32 - partition_bits;
    s.kept.resize(n + 1);
    s.recent.fill(0);
    s.count[..partitions].fill(0);
    let (seen, count) = (s.recent.as_mut_ptr(), s.count.as_mut_ptr());
    let base = stream.add(c.begin);
    let first = s.kept.mut_ptr();
    let mut out = first;
    let mut i = 0;
    while i < n {
        let places = s.places.as_mut_ptr();
        let here = TILE.min(n - i);
        let stop = if WINDOW < 8 {
            list_samples::<ROW, 2>(stream, c.begin + i, here, c.begin, &mut s.tile, places)
        } else {
            list_samples::<ROW, 4>(stream, c.begin + i, here, c.begin, &mut s.tile, places)
        };
        let mut p = places;
        while p != stop {
            let at = base.add(*p as usize);
            let head = load::<u64>(at) << if WINDOW < 8 { 64 - 8 * WINDOW } else { 0 };
            let mut h64 = _mm_crc32_u64(0x9E37_79B9, head);
            if WINDOW > 8 {
                h64 = _mm_crc32_u64(h64, load::<u64>(at.add(WINDOW - 8)));
            }
            let h = h64 as u32;
            // a repeat close by is for the block's own search; the first occurrence represents it here
            let last = seen.add(h as usize % RECENT);
            let fresh = u32::from(*last != h);
            *last = h;
            *out = u64::from(h) << 32 | u64::from(*p);
            out = out.add(fresh as usize);
            *count.add((h >> shift) as usize) += fresh;
            p = p.add(1);
        }
        i += TILE;
    }
    let total = out.offset_from(first) as usize;
    let bytes = samples_at(partition_bits) + total * SAMPLE_BYTES + 8;
    s.sorted.resize(bytes);
    let bounds: *mut u32 = s.sorted.mut_ptr().cast();
    let mut sum = 0;
    for p in 0..partitions {
        *bounds.add(p) = sum;
        let here = *count.add(p);
        *count.add(p) = sum;
        sum += here;
    }
    *bounds.add(partitions) = sum;
    let to = s.sorted.mut_ptr().add(samples_at(partition_bits));
    for k in 0..total {
        let q = *first.add(k);
        let h = (q >> 32) as u32;
        let v = u64::from(h << partition_bits >> partition_bits) << CHUNK_BITS | u64::from(q as u32);
        let place = count.add((h >> shift) as usize);
        let p = to.add(SAMPLE_BYTES * *place as usize);
        *place += 1;
        store(p, v as u32);
        *p.add(4) = (v >> 32) as u8;
    }
    let memory = s.samples.take(bytes);
    stream_out(memory, s.sorted.ptr(), bytes);
    c.memory = Sent(memory);
}

// ---- repeats

const GROUP: usize = 8; // partitions that share a task: their bounds share a cache line

/// What one part of the search found, block after block.
#[derive(Clone, Copy)]
struct Finds {
    matches: *const FarMatch,
    first: *const u32, // number of the first match of every block, and the end
}
unsafe impl Send for Finds {}
unsafe impl Sync for Finds {}
impl Finds {
    unsafe fn of_block(&self, block: usize) -> &[FarMatch] {
        let (a, b) = (*self.first.add(block) as usize, *self.first.add(block + 1) as usize);
        core::slice::from_raw_parts(self.matches.add(a), b - a)
    }
}

unsafe fn find_repeats(
    chunks: &[Chunk], borders: &[usize], partition_bits: u32, group: usize, near: u32, s: &mut Scratch,
) -> Finds {
    let blocks = borders.len() - 1;
    let first = group * GROUP;
    let mut totals = [0usize; GROUP];
    for c in chunks {
        for (k, t) in totals.iter_mut().enumerate() {
            *t += c.bound(first + k + 1) - c.bound(first + k);
        }
    }
    let most = totals.iter().copied().max().unwrap_or(0);
    let all: usize = totals.iter().sum();
    // Two entries for every hash, the newer one first: key in the upper half, position in the lower one.
    let bits_for = |samples: usize| usize::BITS - (samples / 2 + 4).leading_zeros();
    s.table.resize(2 << bits_for(most));
    s.found.resize(all + 1);
    s.bounds.resize(GROUP * borders.len());
    let t = s.table.mut_ptr();
    let found = s.found.mut_ptr();
    let mut f = found;
    let count = |f: *mut FarMatch| f.offset_from(found) as u32;
    for k in 0..GROUP {
        let p = first + k;
        let bits = bits_for(totals[k]);
        let bounds = s.bounds.mut_ptr().add(k * borders.len());
        core::ptr::write_bytes(t, 0xff, 2 << bits);
        let mut block = 0;
        *bounds = count(f);
        const AHEAD: usize = 8;
        for (i, c) in chunks.iter().enumerate() {
            // the samples of a partition are spread over all of memory
            if let Some(soon) = chunks.get(i + AHEAD) {
                let samples = soon.samples(partition_bits);
                let mut q = samples.add(SAMPLE_BYTES * soon.bound(p));
                let stop = samples.add(SAMPLE_BYTES * soon.bound(p + 1));
                while q < stop {
                    _mm_prefetch::<_MM_HINT_T0>(q.cast());
                    q = q.wrapping_add(64);
                }
            }
            while block < c.block as usize {
                block += 1;
                *bounds.add(block) = count(f);
            }
            let (begin, base) = (borders[block] as u32, c.begin as u32);
            let samples = c.samples(partition_bits);
            let mut q = samples.add(SAMPLE_BYTES * c.bound(p));
            let stop = samples.add(SAMPLE_BYTES * c.bound(p + 1));
            while q != stop {
                let v = load::<u64>(q);
                q = q.add(SAMPLE_BYTES);
                let key = (v >> CHUNK_BITS) as u32 & KEY_MASK;
                let here = base + (v as u32 & ((1 << CHUNK_BITS) - 1));
                let e = t.add(2 * (key.wrapping_mul(0x9E37_79B1) >> (32 - bits)) as usize);
                let (newer, older) = (*e, *e.add(1));
                let in_newer = (newer >> 32) as u32 == key;
                let last = (if in_newer { newer } else { older }) as u32;
                let known = in_newer | ((older >> 32) as u32 == key);
                *e = u64::from(key) << 32 | u64::from(here);
                *e.add(1) = if in_newer { older } else { newer };
                // The parser looks at the bytes themselves, so an unlucky hash does no harm. It also follows the match
                // backwards, which must not lead out of the stream.
                let distance = here.wrapping_sub(last);
                *f = FarMatch { at: here.wrapping_sub(begin), distance };
                let good =
                    known & ((last < begin) | (distance > near)) & (distance <= MAX_DISTANCE) & (last >= HINT_REACH);
                f = f.add(usize::from(good));
            }
        }
        while block + 1 < borders.len() {
            block += 1;
            *bounds.add(block) = count(f);
        }
    }
    // now block after block, so that a block finds all of its own in one place
    let n = count(f) as usize;
    s.by_block.resize(n + 4);
    let first_of: *mut u32 = s.finds.take(size_of_val(borders)).cast();
    let by_block = s.by_block.mut_ptr();
    let mut to = 0;
    for b in 0..blocks {
        *first_of.add(b) = to as u32;
        for k in 0..GROUP {
            let at = k * borders.len() + b;
            let (from, stop) = (s.bounds[at] as usize, s.bounds[at + 1] as usize);
            core::ptr::copy_nonoverlapping(found.add(from), by_block.add(to), stop - from);
            to += stop - from;
        }
    }
    *first_of.add(blocks) = n as u32;
    let matches = s.finds.take(n * size_of::<FarMatch>());
    stream_out(matches, by_block.cast(), n * size_of::<FarMatch>());
    Finds { matches: matches.cast(), first: first_of }
}

/// Lists what one kind of search found for a block, sorted by position. Returns the number.
unsafe fn order(finds: &[Finds], block: usize, list: *mut FarMatch) -> usize {
    // First by stretches of the block. One of them fits into the L1 cache, where every match goes straight to its
    // place: there is at most one for a position.
    const STRETCH: usize = 2048;
    let mut first = [0u32; MAX_BLOCK / STRETCH + 1];
    for x in finds {
        for m in x.of_block(block) {
            first[m.at as usize / STRETCH] += 1;
        }
    }
    let mut n = 0;
    for x in &mut first {
        let count = *x;
        *x = n;
        n += count;
    }
    for x in finds {
        for m in x.of_block(block) {
            let to = &mut first[m.at as usize / STRETCH];
            *list.add(*to as usize) = *m;
            *to += 1;
        }
    }
    let mut distance = [0u32; STRETCH];
    let mut done = 0;
    let mut s = 0;
    while done < n as usize {
        // now first[s] is the end of stretch s
        let mut present = [0u64; STRETCH / 64];
        for i in done..first[s] as usize {
            let m = *list.add(i);
            let place = m.at as usize % STRETCH;
            distance[place] = m.distance;
            present[place / 64] |= 1 << (place % 64);
        }
        for (w, bits) in present.into_iter().enumerate() {
            let mut bits = bits;
            while bits != 0 {
                let place = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                *list.add(done) = FarMatch { at: (s * STRETCH + place) as u32, distance: distance[place] };
                done += 1;
            }
        }
        s += 1;
    }
    n as usize
}

pub struct FarIndex {
    finds: Vec<Finds>,
    ends: Vec<usize>, // of every kind of search in finds
    _memory: Vec<Buffer<u8>>,
}
impl FarIndex {
    /// `borders` holds the start of every block and the end of the last one. More effort means more samples: shorter
    /// repeats are found, at the price of memory traffic.
    ///
    /// # Safety
    /// The stream can be read SLACK bytes past its end.
    pub unsafe fn new(stream: &[u8], borders: &[usize], effort: Effort, pool: &Pool, priority: Priority) -> Res<Self> {
        let mut index = Self { finds: Vec::new(), ends: Vec::new(), _memory: Vec::new() };
        if stream.len() < 2 * NEAR_LONG as usize {
            return Ok(index);
        }
        let mut chunks = Vec::new();
        for (b, w) in borders.windows(2).enumerate() {
            let size = w[1] - w[0];
            let parts = size.div_ceil(1 << CHUNK_BITS);
            for i in 0..parts {
                let (begin, end) = (w[0] + size * i / parts, w[0] + size * (i + 1) / parts);
                chunks.add(Chunk { begin, end, block: b as u32, memory: Sent(core::ptr::null()) });
            }
        }
        // the smaller the rows, the more samples; some four thousand of them are a good number for a partition
        let row = if effort <= Effort::Fast { 4 } else { 2 };
        let partition_bits =
            log2_floor(((stream.len() >> 13) / row) as u32).clamp(MIN_PARTITION_BITS, MAX_PARTITION_BITS);
        type Sampler = unsafe fn(*const u8, usize, &mut Chunk, u32, &mut Scratch);
        let mut look = |sample: Sampler, near: u32| -> Res {
            let scratch = Scratches::default();
            pool.each_of(&mut chunks, priority, |_, c| {
                let _span = span("far sample");
                scratch.with(|s| sample(stream.as_ptr(), stream.len(), c, partition_bits, s));
                Ok(())
            })?;
            let nothing = Finds { matches: core::ptr::null(), first: core::ptr::null() };
            let mut finds = heap::filled(nothing, (1 << partition_bits) / GROUP);
            pool.each_of(&mut finds, priority, |g, out| {
                let _span = span("far match");
                scratch.with(|s| *out = find_repeats(&chunks, borders, partition_bits, g, near, s));
                Ok(())
            })?;
            index.finds.add_each(finds);
            for (_, s) in scratch.0.into_inner().unwrap_or_else(|e| e.into_inner()) {
                index._memory.add_each(s.into_iter().flat_map(|s| s.finds.all));
            }
            index.ends.add(index.finds.len());
            Ok(())
        };
        if effort <= Effort::Fast {
            look(sample::<4, 8>, if effort == Effort::Quick { NEAR_QUICK } else { NEAR_LONG })?;
            return Ok(index);
        }
        // The latest place with the same six bytes is the nearest one, that with the same sixteen often better. To look
        // at every position is worth 0.3 %, but takes five bytes of memory for each of them.
        look(if stream.len() <= SMALL { sample::<1, 6> } else { sample::<2, 6> }, NEAR_SHORT)?;
        look(sample::<2, 16>, NEAR_LONG)?;
        Ok(index)
    }

    /// What was found for a block, sorted by position. The result lives in `room` (Workspace has one for it). May be
    /// called from any thread.
    pub fn matches<'a>(&self, block: usize, room: &'a mut Buffer<FarMatch>) -> &'a [FarMatch] {
        let _span = span("far order");
        unsafe {
            let n: usize = self.finds.iter().map(|x| x.of_block(block).len()).sum();
            let mut all = Buffer::<FarMatch>::with_size(n + 1);
            let mut lists = [(0, 0); 2];
            let (mut begin, mut used) = (0, 0);
            for (k, end) in self.ends.iter().enumerate() {
                let list = all.mut_ptr().add(used);
                let count = order(&self.finds[begin..*end], block, list);
                // A long repeat is found at most of its positions. The parser follows it on its own, so to tell it now
                // and then is enough: half of the matches can go.
                const AGAIN: u32 = 32;
                let mut kept = 0;
                let mut last = FarMatch { at: 0, distance: 0 };
                for i in 0..count {
                    let m = *list.add(i);
                    if m.distance != last.distance || m.at - last.at >= AGAIN {
                        last = m;
                        *list.add(kept) = m;
                        kept += 1;
                    }
                }
                lists[k] = (used, kept);
                used += count;
                begin = *end;
            }
            let part = |(at, count): (usize, usize)| &all[at..at + count];
            let (a, b) = (part(lists[0]), part(lists[1]));
            room.resize(a.len() + b.len() + 1);
            let total = a.len() + b.len();
            let (mut i, mut k) = (0, 0);
            for to in &mut room[..total] {
                // among equals the first list comes first
                let from_b = i == a.len() || (k < b.len() && b[k].at < a[i].at);
                *to = if from_b { b[k] } else { a[i] };
                i += usize::from(!from_b);
                k += usize::from(from_b);
            }
            &room[..total]
        }
    }
}
