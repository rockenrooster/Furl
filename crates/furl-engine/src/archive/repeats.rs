//! Finds long stretches of a group that repeat earlier ones, whatever they contain and however far apart they are: other
//! versions of a file, the same picture in several documents, copied folders. They are taken out before anything else looks
//! at the data, which saves space and time.
//!
//! Sampling is separate because it is cheapest while the data is still in the cache from being read.
use core::arch::x86_64::*;
use core::slice::from_raw_parts;
use std::sync::OnceLock;

use super::classify::{Cell, Survey};
use super::group::{FilePart, RawBytes, Repeats};
use super::index::Repeat;
use crate::base::heap::{self, Roomy};
use crate::base::per_thread::PerThread;
use crate::base::pool::{Pool, Priority};
use crate::base::{Res, load, log2_floor, trace, unlikely};

pub const SHORTEST: u64 = 512;
/// Bytes behind a sampled position that are hashed.
pub const WINDOW: usize = 48;

#[inline(always)]
fn mix(a: u64, b: u64) -> u64 {
    crate::base::hash::fold_multiply(a ^ 0x9E37_79B9_7F4A_7C15, b ^ 0xD6E8_FEB8_6659_FD93)
}
#[inline(always)]
pub unsafe fn hash_window(p: *const u8) -> u64 {
    let at = |k: usize| load::<u64>(p.add(k));
    mix(mix(at(0), at(8)).wrapping_add(at(16)), mix(at(24), at(32)).wrapping_add(at(40)))
}

/// Bit k is set when position p + k is sampled: one in 64 is, chosen by the eight bytes there. Reads up to p + 39.
#[inline(always)]
pub unsafe fn chosen(p: *const u8) -> u32 {
    // every byte is replaced by a random one ...
    let low = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        37, -114, 91, 6, -63, 122, -29, -88, 55, -5, 104, -47, 19, 73, -98, -76,
    ));
    let high = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        -19, 83, 44, -71, 109, -126, 14, 61, -52, 97, -105, 28, -34, 118, -83, 3,
    ));
    let nibble = _mm256_set1_epi8(15);
    let mapped = |k: usize| {
        let v: __m256i = load(p.add(k));
        _mm256_xor_si256(
            _mm256_shuffle_epi8(low, _mm256_and_si256(v, nibble)),
            _mm256_shuffle_epi8(high, _mm256_and_si256(_mm256_srli_epi16::<4>(v), nibble)),
        )
    };
    // ... and they are added up, each doubled as often as it lies before the last
    let mut h = mapped(0);
    let mut k = 1;
    while k < 8 {
        h = _mm256_add_epi8(_mm256_add_epi8(h, h), mapped(k));
        k += 1;
    }
    // 4 of 256 values
    _mm256_movemask_epi8(_mm256_cmpgt_epi8(_mm256_set1_epi8(-124), h)) as u32
}

/// Equal bytes from a and b onwards, at most `most`.
unsafe fn common_forward(a: *const u8, b: *const u8, most: usize) -> usize {
    let mut n = 0;
    while n + 32 <= most {
        let ne = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(load(a.add(n)), load(b.add(n)))) as u32);
        if ne != 0 {
            return n + ne.trailing_zeros() as usize;
        }
        n += 32;
    }
    while n < most && *a.add(n) == *b.add(n) {
        n += 1;
    }
    n
}
/// The same for those before a and b.
unsafe fn common_backward(a: *const u8, b: *const u8, most: usize) -> usize {
    let mut n = 0;
    while n < most && *a.sub(n + 1) == *b.sub(n + 1) {
        n += 1;
    }
    n
}

#[derive(Clone, Copy)]
struct Sample {
    hash: u32,
    at: u32,
}
const PARTITION_BITS: u32 = 6;
const PARTITIONS: usize = 1 << PARTITION_BITS;
struct Stretch {
    /// Grouped by the top bits of the hash.
    samples: Vec<Sample>,
    bounds: [u32; PARTITIONS + 1],
}
impl Stretch {
    fn part(&self, p: usize) -> &[Sample] {
        &self.samples[self.bounds[p] as usize..self.bounds[p + 1] as usize]
    }
}

/// Repeats are left in as long as a block or stream sees both ends. Farther away they are taken out from `shortest` on.
#[derive(Clone, Copy)]
pub struct Reach {
    far: u64,
    shortest: u64,
}
impl Reach {
    /// Blocks for sorting, of text ...
    pub const SMALL_BLOCKS: Self = Self { far: 2 << 20, shortest: SHORTEST };
    /// ... and of anything else, which knows nothing outside of its block.
    pub const ALONE: Self = Self { far: 1 << 20, shortest: 1024 };
    /// The thorough way has larger blocks, and LZ, which sees all of the text there. It finds repeats itself and has less to
    /// write down for them.
    pub const ONE_STREAM: Self = Self { far: 8 << 20, shortest: 2048 };
    /// LZ alone.
    pub const EVERYTHING: Self = Self { far: u64::MAX, shortest: SHORTEST };
}
/// Of the ways that text and everything else go.
#[derive(Clone, Copy)]
pub struct Ways {
    pub text: Reach,
    pub other: Reach,
}

/// Repeats must have this length to be worth a copy. Block sorting sees what is up to a few megabytes away and LZ all of
/// its lane, and both make more of a repeat than a copy does, which also tears apart what surrounds it. Data that is packed
/// already will hardly shrink otherwise and may go out as it is.
fn shortest_copy(cell: Option<&Cell>, distance: u64, ways: Ways) -> u64 {
    let Some(x) = cell.map(Cell::seen) else { return SHORTEST };
    let way = if x.look.is_text() { ways.text } else { ways.other };
    if distance > way.far {
        way.shortest
    } else if x.dense {
        SHORTEST
    } else {
        64 << 10
    }
}

/// The coders make use of where in a number of two, four or eight bytes they are. What follows a copy, or several without
/// a gap, stays in step when they are a multiple of four bytes long, also if that belongs to the next file. Files that go
/// as a whole leave nothing behind. `files` are sorted, as the copies are.
pub fn keep_in_step(copies: &mut [Repeat], files: &[FilePart]) {
    let mut first = 0;
    for i in 0..copies.len() {
        if copies.get(i + 1).is_some_and(|next| next.to == copies[i].end()) {
            continue;
        }
        let (begin, end) = (copies[first].to, copies[i].end());
        let over = (end - begin) % 4;
        let ends = files.binary_search_by_key(&end, |f| f.offset + f.size).is_ok();
        if over != 0 && !ends {
            copies[i].size -= over;
        } else if over != 0 && files.binary_search_by_key(&begin, |f| f.offset).is_err() {
            let c = &mut copies[first];
            (c.to, c.from, c.size) = (c.to + over, c.from + over as i64, c.size - over);
        }
        first = i + 1;
    }
}
#[test]
fn copies_keep_in_step() {
    let file = |offset, size| FilePart { offset, size, file_offset: 0 };
    let files = [file(0, 100), file(100, 101), file(201, 200)];
    let after = |all: &[(u64, u64)]| {
        let mut all: Vec<_> = all.iter().map(|&(to, size)| Repeat { to, from: to as i64 - 1000, size }).collect();
        keep_in_step(&mut all, &files);
        assert!(all.iter().all(|c| c.from == c.to as i64 - 1000));
        all.iter().map(|c| (c.to, c.size)).collect::<Vec<_>>()
    };
    // alone, and two without a gap, which count as one
    assert_eq!(after(&[(3, 15), (30, 5), (35, 6)]), [(3, 12), (30, 5), (35, 3)]);
    // up to the end of a file; a whole file; from the beginning of one; beyond a border
    assert_eq!(after(&[(50, 50), (100, 101)]), [(53, 47), (100, 101)]);
    assert_eq!(after(&[(45, 50), (100, 101)]), [(45, 48), (100, 101)]);
    assert_eq!(after(&[(150, 51)]), [(153, 48)]);
    assert_eq!(after(&[(201, 27), (300, 40)]), [(201, 24), (300, 40)]);
}

/// What is free in front of number i of the far copies.
fn between(far: &[Repeat], i: usize, size: u64) -> (u64, u64) {
    (if i == 0 { 0 } else { far[i - 1].end() }, far.get(i).map_or(size, |f| f.to))
}
/// What is free around a position that no far copy fills.
fn around(far: &[Repeat], at: u64, size: u64) -> (u64, u64) {
    between(far, far.partition_point(|f| f.end() <= at), size)
}

/// A place in the group, and the first one that probably has the same content.
#[derive(Clone, Copy)]
pub struct Pair {
    pub at: u32,
    pub first: u32,
    /// So many bytes are certain to be the same.
    pub size: u32,
}

pub struct RepeatFinder {
    size: usize,
    stretches: Vec<OnceLock<Stretch>>,
    /// If others have looked already: what they have found, in order.
    known: Option<Vec<Pair>>,
}
/// Bytes of the group, and where they lie in it.
pub struct Window<'a> {
    pub bytes: &'a [u8],
    pub at: u64,
}
impl RepeatFinder {
    /// Data is sampled in stretches of so many bytes, each once, in any order and by any thread.
    pub const STRETCH: usize = 1 << 20;

    pub fn new(raw_size: usize) -> Self {
        let stretches = heap::gather((0..raw_size.div_ceil(Self::STRETCH)).map(|_| OnceLock::new()));
        Self { size: raw_size, stretches, known: None }
    }
    /// If it is known which places may have the same content, nothing has to be sampled.
    pub fn with(raw_size: usize, known: Vec<Pair>) -> Self {
        Self { size: raw_size, stretches: Vec::new(), known: Some(known) }
    }
    pub fn stretch_count(&self) -> usize {
        self.stretches.len()
    }
    /// Samples as much of a stretch as there are windows, which follow each other. `sparse`: a quarter of the usual samples,
    /// enough for repeats of a hundred kilobytes and more.
    pub fn sample<'a>(&self, index: usize, windows: impl Iterator<Item = Window<'a>>, sparse: bool) {
        let _span = trace::span("dedup sample");
        thread_local!(static FOUND: PerThread<Vec<Sample>> = const { PerThread::new() });
        PerThread::with(&FOUND, |found| {
            found.clear();
            for w in windows {
                let (bytes, size) = (w.bytes.as_ptr(), w.bytes.len());
                if size <= WINDOW {
                    continue;
                }
                let end = size - WINDOW;
                let mut i = 0;
                while i < end {
                    unsafe {
                        let mut m = chosen(bytes.add(i));
                        if unlikely(end - i < 32) {
                            m &= (1 << (end - i)) - 1;
                        }
                        while m != 0 {
                            let k = i + m.trailing_zeros() as usize;
                            m &= m - 1;
                            let p = bytes.add(k);
                            // inside a run of one byte everything looks alike
                            if load::<u64>(p) == load::<u64>(p.add(1)) {
                                continue;
                            }
                            let hash = hash_window(p) as u32;
                            if !sparse || hash % 4 == 0 {
                                found.add(Sample { hash, at: (w.at + k as u64) as u32 });
                            }
                        }
                    }
                    i += 32;
                }
            }
            let part = |x: &Sample| (x.hash >> (32 - PARTITION_BITS)) as usize;
            let mut bounds = [0; PARTITIONS + 1];
            for x in &*found {
                bounds[part(x) + 1] += 1;
            }
            for p in 0..PARTITIONS {
                bounds[p + 1] += bounds[p];
            }
            let mut next = bounds;
            let mut samples = heap::filled(Sample { hash: 0, at: 0 }, found.len());
            for x in &*found {
                let to = &mut next[part(x)];
                samples[*to as usize] = *x;
                *to += 1;
            }
            let _ = self.stretches[index].set(Stretch { samples, bounds });
        });
    }
    /// All of a stretch.
    ///
    /// # Safety
    /// `raw` is where the group begins, though only this stretch has to be there.
    pub unsafe fn sample_all(&self, raw: *const u8, index: usize) {
        let at = index * Self::STRETCH;
        let bytes = from_raw_parts(raw.add(at), (self.size - at).min(Self::STRETCH));
        self.sample(index, core::iter::once(Window { bytes, at: at as u64 }), false);
    }

    /// For every sample the first place with the same hash.
    fn pairs(&self, far: &[Repeat], pool: &Pool) -> Res<Vec<Vec<Pair>>> {
        let stretches: Vec<&Stretch> = heap::gather(self.stretches.iter().filter_map(OnceLock::get));
        let mut pairs: Vec<Vec<Pair>> = vec![Vec::new(); PARTITIONS];
        pool.each_of(&mut pairs, Priority::Urgent, |p, pairs| {
            let _span = trace::span("dedup match");
            let total: usize = stretches.iter().map(|s| s.part(p).len()).sum();
            if total == 0 {
                return Ok(());
            }
            let mut next_far = 0;
            let mut is_own = |at: u64| {
                next_far += far[next_far..].iter().take_while(|f| f.end() <= at).count();
                far.get(next_far).is_none_or(|f| at < f.to)
            };
            let bits = log2_floor(total as u32) + 2;
            const FREE: Sample = Sample { hash: 0, at: !0 };
            thread_local!(static TABLE: PerThread<Vec<Sample>> = const { PerThread::new() });
            PerThread::with(&TABLE, |table| {
                table.clear();
                table.stretch(1 << bits, FREE);
                let mask = (1usize << bits) - 1;
                for x in stretches.iter().flat_map(|s| s.part(p)).filter(|x| is_own(x.at.into())) {
                    let mut at = (x.hash.wrapping_mul(0x9E37_79B1) >> (32 - bits)) as usize;
                    while table[at].at != !0 && table[at].hash != x.hash {
                        at = (at + 1) & mask;
                    }
                    if table[at].at == !0 {
                        table[at] = *x;
                    } else {
                        pairs.add(Pair { at: x.at, first: table[at].at, size: 0 });
                    }
                }
            });
            Ok(())
        })?;
        Ok(pairs)
    }

    /// All stretches must have been sampled, unless pairs are known. `far`: what is going to be copied from earlier groups,
    /// sorted by target. That is left alone, and nothing is copied from there: later groups may only copy what is this
    /// group's own.
    ///
    /// # Safety
    /// The bytes stay for as long as this takes.
    pub unsafe fn find(
        &self, raw: RawBytes, files: &[FilePart], survey: &Survey, ways: Ways, far: &[Repeat], pool: &Pool,
    ) -> Res<Repeats> {
        let mut result = Repeats::default();
        if raw.len() < 2 * SHORTEST as usize {
            return Ok(result);
        }
        // each in order of `at`
        let sampled = if self.known.is_none() { self.pairs(far, pool)? } else { Vec::new() };
        let pairs: Vec<&[Pair]> = match &self.known {
            Some(known) => vec![known],
            None => sampled.iter().map(Vec::as_slice).collect(),
        };

        // grow every hit as far as it goes, one stretch at a time; a copy may run on beyond its stretch
        let stretches = self.size.div_ceil(Self::STRETCH);
        let mut found: Vec<Repeats> = heap::gather((0..stretches).map(|_| Repeats::default()));
        let size = raw.len() as u64;
        pool.each_of(&mut found, Priority::Urgent, |k, found| {
            let data = raw.ptr();
            let _span = trace::span("dedup verify");
            let begin = (k * Self::STRETCH) as u64;
            let end = size.min(begin + Self::STRETCH as u64);
            let mut all: Vec<Pair> = Vec::new();
            for p in &pairs {
                let from = |at: u64| p.partition_point(|x| u64::from(x.at) < at);
                all.add_all(&p[from(begin)..from(end)]);
            }
            all.sort_unstable_by_key(|x| x.at);
            let (mut done, mut hopeless) = (begin, 0);
            let mut next_far = 0;
            let cells = survey.cells();
            let mut cell = cells.partition_point(|c| c.offset <= begin);
            for p in &all {
                let (at, first) = (u64::from(p.at), u64::from(p.first));
                if at < done || at < hopeless {
                    continue;
                }
                next_far += far[next_far..].iter().take_while(|f| f.end() <= at).count();
                let (room, source) = (between(far, next_far, size), around(far, first, size));
                done = done.max(room.0);
                let (here, there) = (data.add(at as usize), data.add(first as usize));
                let back = common_backward(there, here, (at - done).min(first - source.0) as usize);
                let (to, from) = (at - back as u64, first - back as u64);
                let most = (room.1 - to).min(to - from).min(source.1 - from) as usize;
                let sure = (back + p.size as usize).min(most);
                let (here, there) = (here.sub(back).add(sure), there.sub(back).add(sure));
                let n = (sure + common_forward(there, here, most - sure)) as u64;
                while cell < cells.len() && cells[cell].offset <= at {
                    cell += 1;
                }
                let of = if cell == 0 { None } else { Some(&cells[cell - 1]) };
                if n < shortest_copy(of, to - from, ways) {
                    hopeless = at + (n / 4).max(16); // the next samples most likely belong to the same repeat
                    if n < SHORTEST {
                        continue;
                    }
                    let before = found.left.last().map_or(begin, Repeat::end);
                    if to + n > before {
                        let cut = before.saturating_sub(to);
                        found.left.add(Repeat { to: to + cut, from: (from + cut) as i64, size: n - cut });
                    }
                    continue;
                }
                found.taken.add(Repeat { to, from: from as i64, size: n });
                done = to + n;
            }
            Ok(())
        })?;

        // join what belongs together across stretches and clip what overlaps
        let out = &mut result.taken;
        for mut c in found.iter().flat_map(|f| f.taken.iter().copied()) {
            if let Some(last) = out.last_mut() {
                let end = last.end();
                if c.to < end {
                    let cut = (end - c.to).min(c.size);
                    c.to += cut;
                    c.from += cut as i64;
                    c.size -= cut;
                }
                if c.size == 0 {
                    continue;
                }
                let goes_on = c.to == end && last.from + last.size as i64 == c.from;
                if goes_on && c.from + c.size as i64 <= last.to as i64 {
                    last.size += c.size;
                    continue;
                }
                if c.size < SHORTEST / 4 {
                    continue;
                }
            }
            out.add(c);
        }
        keep_in_step(out, files);
        for f in &found {
            result.left.add_all(&f.left);
        }
        if cfg!(any(test, feature = "testing")) {
            result.taken.iter().chain(&result.left).for_each(|c| raw.check(c));
        }
        Ok(result)
    }
}
