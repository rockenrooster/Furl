//! Entropy coder for Burrows-Wheeler output.
//!
//! The transform groups equal bytes, so its output is coded as runs: the byte of the next run, then its length.
//! Bytes are predicted by mixing how often they occurred just now, how often lately, and what followed the last two
//! runs' bytes before; lengths by what is usual for that byte. The mixing weights adapt as well.
//!
//! The models learn quickly: cutting a block into independent parts of 1 MB costs about 0.1 %, which is how blocks
//! are spread over threads.
use core::arch::x86_64::*;

use super::cdf::*;
use crate::base::{Buffer, SLACK, likely, load, log2_floor, store, unlikely};

/// Scratch memory, reusable between calls.
#[derive(Default)]
pub struct Workspace {
    coded: Buffer<Coded>,
    stream: Buffer<u8>,
    models: Buffer<Cdf16>,
}

/// Worst case size of `encode()` output for n input bytes.
pub const fn bound(n: usize) -> usize {
    n + n / 3 + 1024
}

// rANS states: one per kind of symbol, so the symbols of a run overlap in the processor.
const HIGH: usize = 0;
const LOW: usize = 1;
const LEN: usize = 2;
const STATES: usize = 3;

const LATELY_RATE: i32 = 6;
const NOW_RATE: i32 = 2;
const AFTER_RATE: i32 = 5;
const LEN_RATE: u8 = 6;
const WEIGHT_RATE: u32 = 4; // weights learn on every eighth run
const WEIGHT_EVERY: u32 = 8;
const SEGMENT_RUNS: u32 = 16 * 1024; // the coder restarts this often so its buffer stays in L2

/// Runs of 1 to 11 are coded directly; classes cover 12..15, 16..23, 24..39, 40..71 and 72 up.
const DIRECT: u32 = 11;
const BASE: [u32; 5] = [12, 16, 24, 40, 72];

#[repr(C)]
struct RunModels {
    lately: CdfByte,             // order 0, slow
    just_now: CdfByte,           // order 0, fast
    after: [CdfByte; 256],       // by the byte of the last run
    after2: [Cdf16; 256],        // high nibble by the byte of the run before that
    len_byte: [Cdf16; 256 * 4],  // run length by byte and its usual length
    len_usual: [Cdf16; 16 * 32], // by usual length, how long ago the byte was last seen, last run short or not
    len_more: [Cdf16; 4],
    len_log: [Cdf16; 1],
}
unsafe impl Models for RunModels {}

struct Mixing {
    high: Weights<4>,
    low: Weights<3>,
    len: Weights<2>,
}

/// What both sides know before the next run.
struct History {
    usual: [u8; 256], // smoothed length class of each byte
    seen: [u32; 256], // run number at which each byte last occurred
    last: u32,        // bytes of the last two runs
    before: u32,
    run: u32, // number of the current run
    was_short: u32,
}

#[inline(always)]
unsafe fn run_length(p: *const u8, end: *const u8) -> usize {
    let first = _mm256_set1_epi8(*p as i8);
    let mut q = p;
    loop {
        let ne = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(first, load(q))) as u32);
        if likely(ne != 0) {
            q = q.add(ne.trailing_zeros() as usize);
            break;
        }
        q = q.add(32);
        if q >= end {
            break;
        }
    }
    q.min(end).offset_from(p) as usize
}

/// The two directions. The kernel below is written once; an `Io` either codes a known symbol or decodes and returns
/// it.
trait Io {
    unsafe fn at_end(&self) -> bool;
    unsafe fn next(&self) -> (u32, u32);
    unsafe fn code<const KIND: usize>(&mut self, dist: __m256i, s: u32) -> u32;
    unsafe fn raw(&mut self, v: u32, n: u32) -> u32;
    unsafe fn finish_run(&mut self, byte: u32, len: u32) -> bool;
    unsafe fn begin_segment(&mut self) -> bool;
    unsafe fn end_segment(&mut self) -> bool;
}

struct Encoder {
    pos: *const u8,
    end: *const u8,
    out: *mut u8,
    out_end: *mut u8,
    coded: *mut Coded,
    stream_end: *mut u8,
    sink: Collector<STATES>,
}
impl Io for Encoder {
    #[inline(always)]
    unsafe fn at_end(&self) -> bool {
        self.pos >= self.end
    }
    #[inline(always)]
    unsafe fn next(&self) -> (u32, u32) {
        const MAX_RUN: usize = 67_108_935;
        let len = run_length(self.pos, self.end).min(MAX_RUN);
        (u32::from(*self.pos), len as u32)
    }
    #[inline(always)]
    unsafe fn code<const KIND: usize>(&mut self, dist: __m256i, s: u32) -> u32 {
        self.sink.put::<KIND>(dist, s);
        s
    }
    #[inline(always)]
    unsafe fn raw(&mut self, v: u32, n: u32) -> u32 {
        self.sink.bits::<LEN>(v, n);
        v
    }
    #[inline(always)]
    unsafe fn finish_run(&mut self, _: u32, len: u32) -> bool {
        self.pos = self.pos.add(len as usize);
        true
    }
    unsafe fn begin_segment(&mut self) -> bool {
        self.sink.start(self.coded);
        true
    }
    unsafe fn end_segment(&mut self) -> bool {
        let first = self.sink.flush(self.stream_end);
        let size = self.stream_end.offset_from(first) as usize;
        if (self.out_end.offset_from(self.out) as usize) < size + 3 {
            return false;
        }
        *self.out = size as u8;
        *self.out.add(1) = (size >> 8) as u8;
        *self.out.add(2) = (size >> 16) as u8;
        core::ptr::copy_nonoverlapping(first, self.out.add(3), size);
        self.out = self.out.add(size + 3);
        true
    }
}

struct Decoder {
    pos: *mut u8,
    end: *mut u8,
    input: *const u8,
    input_end: *const u8,
    source: RansReader<STATES>,
}
impl Io for Decoder {
    #[inline(always)]
    unsafe fn at_end(&self) -> bool {
        self.pos >= self.end
    }
    #[inline(always)]
    unsafe fn next(&self) -> (u32, u32) {
        (0, 0)
    }
    #[inline(always)]
    unsafe fn code<const KIND: usize>(&mut self, dist: __m256i, _: u32) -> u32 {
        self.source.decode::<KIND>(dist)
    }
    #[inline(always)]
    unsafe fn raw(&mut self, _: u32, n: u32) -> u32 {
        self.source.bits::<LEN>(n)
    }
    #[inline(always)]
    unsafe fn finish_run(&mut self, byte: u32, len: u32) -> bool {
        let p = self.pos;
        let room = self.end.offset_from(p) as usize;
        let len = len as usize;
        if unlikely(len > room || self.source.overrun()) {
            return false;
        }
        if likely(room >= 32) {
            store(p, _mm256_set1_epi8(byte as i8));
            if unlikely(len > 32) {
                core::ptr::write_bytes(p.add(32), byte as u8, len - 32);
            }
        } else {
            core::ptr::write_bytes(p, byte as u8, len);
        }
        self.pos = p.add(len);
        true
    }
    unsafe fn begin_segment(&mut self) -> bool {
        let left = self.input_end.offset_from(self.input) as usize;
        if left < 3 {
            return false;
        }
        let p = self.input;
        let size = usize::from(*p) | usize::from(*p.add(1)) << 8 | usize::from(*p.add(2)) << 16;
        let p = p.add(3);
        if left - 3 < size || !self.source.init(p, p.add(size)) {
            return false;
        }
        self.input = p.add(size);
        true
    }
    unsafe fn end_segment(&mut self) -> bool {
        self.source.finished_cleanly()
    }
}

#[inline(always)]
unsafe fn single<I: Io>(io: &mut I, c: &mut Cdf16, known: u32) -> u32 {
    let s = io.code::<LEN>(alone(c), known);
    adapt_warm::<5>(c, s);
    s
}

#[inline(always)]
unsafe fn code_run<I: Io>(io: &mut I, m: &mut RunModels, w: &mut Mixing, st: &mut History) -> bool {
    let (r_byte, n) = io.next();
    let learn = st.run % WEIGHT_EVERY == 0;

    // the byte, as two nibbles
    let after: *mut CdfByte = &raw mut m.after[(st.last & 255) as usize];
    let after2: *mut Cdf16 = &raw mut m.after2[(st.before & 255) as usize];
    let highs: [*const Cdf16; 4] =
        [&raw const m.lately.high, &raw const m.just_now.high, &raw const (*after).high, after2];
    let hi = io.code::<HIGH>(mix(highs, &w.high), r_byte >> 4);
    let h = (hi & 15) as usize;
    let lows: [*const Cdf16; 3] =
        [&raw const m.lately.low[h], &raw const m.just_now.low[h], &raw const (*after).low[h]];
    let lo = io.code::<LOW>(mix(lows, &w.low), r_byte & 15);
    let byte = hi << 4 | lo;
    if unlikely(learn) {
        w.high.learn::<WEIGHT_RATE>(highs, hi);
        w.low.learn::<WEIGHT_RATE>(lows, lo);
    }
    adapt::<AFTER_RATE>(&mut (*after).high, hi);
    adapt::<AFTER_RATE>(&mut *after2, hi);
    adapt::<AFTER_RATE>(&mut (*after).low[h], lo);
    // The byte of the last run could not come next, so the order-0 models learn about it only now.
    let (ph, pl) = (st.last >> 4, st.last & 15);
    let p = (ph & 15) as usize;
    adapt::<LATELY_RATE>(&mut m.lately.high, ph);
    adapt::<LATELY_RATE>(&mut m.lately.low[p], pl);
    adapt::<NOW_RATE>(&mut m.just_now.high, ph);
    adapt::<NOW_RATE>(&mut m.just_now.low[p], pl);

    // the length
    let b = (byte & 255) as usize;
    let u = u32::from(st.usual[b]);
    let age = log2_floor(st.run - st.seen[b] + 1).min(15);
    let by_byte: *mut Cdf16 = &raw mut m.len_byte[b * 4 + (u >> 1).min(3) as usize];
    let by_usual: *mut Cdf16 = &raw mut m.len_usual[((u << 5 | age << 1 | st.was_short) & 511) as usize];
    let lens: [*const Cdf16; 2] = [by_byte, by_usual];
    let known = match n {
        0..=DIRECT => n.wrapping_sub(1),
        12..16 => 11,
        16..24 => 12,
        24..40 => 13,
        40..72 => 14,
        _ => 15,
    };
    let ls = io.code::<LEN>(mix(lens, &w.len), known);
    if unlikely(learn) {
        w.len.learn::<WEIGHT_RATE>(lens, ls);
    }
    adapt_warm::<LEN_RATE>(&mut *by_byte, ls);
    adapt_warm::<LEN_RATE>(&mut *by_usual, ls);
    let mut len = ls + 1;
    if unlikely(ls >= DIRECT) {
        let c = ((ls - DIRECT) & 7).min(4) as usize;
        let e = n.wrapping_sub(BASE[c]); // only meaningful when encoding, like everything derived from n
        if c < 3 {
            len = BASE[c] + single(io, &mut m.len_more[c], e);
        } else if c == 3 {
            let top = single(io, &mut m.len_more[3], e >> 1);
            len = BASE[c] + (top << 1 | io.raw(e & 1, 1));
        } else {
            let known = log2_floor(e.wrapping_add(1));
            let mut g = single(io, &mut m.len_log[0], known.min(15));
            if g == 15 {
                g += io.raw(known.wrapping_sub(15), 4);
            }
            g = g.min(25);
            let rest = e.wrapping_add(1).wrapping_sub(1 << known);
            let mut v = 0;
            if g > 12 {
                v = io.raw(rest >> 12, g - 12) << 12;
            }
            v |= io.raw(rest & ((1 << g.min(12)) - 1), g.min(12));
            len = BASE[c] + v + (1 << g) - 1;
        }
    }

    let class = if len <= 6 { len - 1 } else { (4 + log2_floor(len)).min(15) };
    st.usual[b] = ((u + class + 1) >> 1) as u8;
    st.seen[b] = st.run;
    st.run += 1;
    st.was_short = u32::from(len < 3);
    st.before = st.last;
    st.last = byte;
    io.finish_run(byte, len)
}

unsafe fn code_all<I: Io>(io: &mut I, models: &mut Buffer<Cdf16>, impossible_first: u32) -> bool {
    models.resize(RunModels::COUNT);
    let m = &mut *models.mut_ptr().cast::<RunModels>();
    m.reset();
    let mut w = Mixing { high: Weights::new(), low: Weights::new(), len: Weights::new() };
    let mut st = History {
        usual: [0; 256],
        seen: [0; 256],
        last: impossible_first,
        before: impossible_first,
        run: 1,
        was_short: 0,
    };
    while !io.at_end() {
        crate::base::pool::cancel_point();
        if !io.begin_segment() {
            return false;
        }
        let stop = st.run + SEGMENT_RUNS;
        while st.run < stop && !io.at_end() {
            if unlikely(!code_run(io, m, &mut w, &mut st)) {
                return false;
            }
        }
        if !io.end_segment() {
            return false;
        }
    }
    true
}

/// Codes data[0, n) into out and returns the number of bytes used, or 0 when the result would not fit the bound (store
/// the data then).
///
/// # Safety
/// `data` can be read SLACK bytes past its end, and `out` has at least bound(n) bytes.
pub unsafe fn encode(data: *const u8, n: usize, out: *mut u8, ws: &mut Workspace) -> usize {
    if n == 0 {
        return 0;
    }
    // a run takes at most 3 symbols, 2 more for long lengths and 3 groups of raw bits
    ws.coded.resize(n.min(SEGMENT_RUNS as usize) * 8 + 16);
    ws.stream.resize(Collector::<STATES>::worst_bytes(ws.coded.len()));
    let mut io = Encoder {
        pos: data,
        end: data.add(n),
        out: out.add(1),
        out_end: out.add(bound(n)),
        coded: ws.coded.mut_ptr(),
        stream_end: ws.stream.mut_ptr().add(ws.stream.len()),
        sink: Collector::default(),
    };
    *out = *data ^ 1; // the model of the first run needs a predecessor that is a different byte
    if !code_all(&mut io, &mut ws.models, u32::from(*out)) {
        return 0;
    }
    io.out.offset_from(out) as usize
}

/// Restores exactly n bytes and writes nothing past them. False when the input is damaged.
///
/// # Safety
/// `input` can be read SLACK bytes past its end, and `out` has n bytes.
pub unsafe fn decode(input: *const u8, size: usize, out: *mut u8, n: usize, ws: &mut Workspace) -> bool {
    const { assert!(SLACK >= 32) };
    if n == 0 {
        return size == 0;
    }
    if size < 1 {
        return false;
    }
    let mut io = Decoder {
        pos: out,
        end: out.add(n),
        input: input.add(1),
        input_end: input.add(size),
        source: RansReader::default(),
    };
    code_all(&mut io, &mut ws.models, u32::from(*input)) && io.input == io.input_end
}
