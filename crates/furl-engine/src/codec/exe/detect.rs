//! Finding code: by the headers of programs, and by its looks where there are none.
use crate::base::simd::*;
use core::mem::MaybeUninit;

use super::evidence::{BYTE_EVIDENCE, EVIDENCE};
use super::heads::{MAP_SIZE, TokenMap, shape};
use super::scan::*;
use super::tables::check_relocations;
use super::{Kind, Region};
use crate::base::heap::{self, Roomy};
use crate::base::{SLACK, load};

/// What the headers say, for callers that know where files begin: a stretch of code in a file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CodeRange {
    /// Relative to the file.
    pub offset: u64,
    pub size: u64,
    pub address: u32,
    pub kind: Kind,
}

/// Bounds-checked little-endian reads: zero outside the data.
struct Bytes<'a>(&'a [u8]);
impl Bytes<'_> {
    fn get<const N: usize>(&self, at: u64) -> [u8; N] {
        let end = at.checked_add(N as u64).filter(|&end| end <= self.0.len() as u64);
        end.map_or([0; N], |end| self.0[at as usize..end as usize].try_into().unwrap())
    }
    fn u8(&self, at: u64) -> u8 {
        self.get::<1>(at)[0]
    }
    fn u16(&self, at: u64) -> u16 {
        u16::from_le_bytes(self.get(at))
    }
    fn u32(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.get(at))
    }
    fn u64(&self, at: u64) -> u64 {
        u64::from_le_bytes(self.get(at))
    }
}

/// Bytes of the file that the headers account for; 0: not an executable.
type Extent = u64;

fn parse_pe(file: &Bytes, out: &mut Vec<CodeRange>) -> Extent {
    let pe = file.u32(0x3c) as u64;
    if file.u32(pe) != 0x4550 {
        return 0;
    }
    let (sections, optional_size, magic) = (file.u16(pe + 6), file.u16(pe + 20), file.u16(pe + 24));
    if sections == 0 || sections > 96 || (magic != 0x10b && magic != 0x20b) {
        return 0;
    }
    let directories = pe + 24 + if magic == 0x20b { 112 } else { 96 };
    let mut extent = file.u32(pe + 24 + 60) as u64;
    let managed = file.u32(directories + 14 * 8) != 0; // .NET: "code" is mostly not machine code
    let kind = match file.u16(pe + 4) {
        0x014c => Some(Kind::X86),
        0x8664 => Some(Kind::X64),
        _ => None,
    };
    for i in 0..sections as u64 {
        let s = pe + 24 + optional_size as u64 + 40 * i;
        let (virtual_size, address) = (file.u32(s + 8), file.u32(s + 12));
        let (size, offset, flags) = (file.u32(s + 16), file.u32(s + 20), file.u32(s + 36));
        extent = extent.max(offset as u64 + size as u64);
        let used = if virtual_size != 0 { size.min(virtual_size) } else { size };
        if let Some(kind) = kind
            && flags & 0x2000_0000 != 0
            && used != 0
            && !managed
        {
            out.add(CodeRange { offset: offset as u64, size: used as u64, address, kind });
        }
    }
    extent
}

fn parse_elf(file: &Bytes, out: &mut Vec<CodeRange>) -> Extent {
    let bits = file.u8(4);
    if (bits != 1 && bits != 2) || file.u8(5) != 1 {
        return 0; // little-endian only
    }
    let wide = bits == 2;
    let word = |at: u64| if wide { file.u64(at) } else { file.u32(at) as u64 };
    let either = |a: u64, b: u64| if wide { a } else { b };
    let kind = match file.u16(18) {
        3 => Some(Kind::X86),
        62 => Some(Kind::X64),
        _ => None,
    };
    let (segments, table) = (word(either(32, 28)), word(either(40, 32)));
    let tail = either(54, 42); // sizes and numbers of the table entries
    let (segment_size, segment_count) = (file.u16(tail) as u64, file.u16(tail + 2) as u64);
    let (section_size, section_count) = (file.u16(tail + 4) as u64, file.u16(tail + 6) as u64);
    if segment_count > 256 {
        return 0;
    }
    let mut extent = 64;
    let before = out.len();
    // Section headers sit at the end of the file and are more precise; segments are always at hand.
    let table_end = table.wrapping_add(section_size * section_count);
    if section_size >= 40 && table != 0 && table_end <= file.0.len() as u64 {
        extent = table_end;
        for i in 0..section_count {
            let s = table.wrapping_add(section_size * i);
            let at = |x: u64| s.wrapping_add(x);
            let what = file.u32(at(4));
            let (flags, address) = (word(at(8)), word(at(either(16, 12))));
            let (offset, size) = (word(at(either(24, 16))), word(at(either(32, 20))));
            if let Some(kind) = kind
                && what == 1
                && flags & 4 != 0
                && size != 0
            {
                out.add(CodeRange { offset, size, address: address as u32, kind });
            }
        }
    }
    for i in 0..segment_count {
        let s = segments.wrapping_add(segment_size * i);
        let at = |x: u64| s.wrapping_add(x);
        let (what, flags) = (file.u32(s), file.u32(at(either(4, 24))));
        let (offset, address) = (word(at(either(8, 4))), word(at(either(16, 8))));
        let size = word(at(either(32, 16)));
        extent = extent.max(offset.wrapping_add(size));
        if let Some(kind) = kind
            && what == 1
            && flags & 1 != 0
            && size != 0
            && out.len() == before
        {
            out.add(CodeRange { offset, size, address: address as u32, kind });
        }
    }
    extent
}

fn parse_image(data: &[u8], out: &mut Vec<CodeRange>) -> Extent {
    let file = Bytes(data);
    if file.u16(0) == 0x5a4d {
        return parse_pe(&file, out);
    }
    if file.u32(0) == 0x464c_457f {
        return parse_elf(&file, out);
    }
    0
}

// ------------------------------------------------------------------------------------------------------------------
// Recognising code by its looks
// ------------------------------------------------------------------------------------------------------------------

const WINDOW: usize = 4096;
/// Enough for most windows.
const GLANCE: usize = 512;
const STRETCH: usize = 16 * WINDOW;

/// What comes out when a stretch is read as code.
struct Reading {
    /// How often each opcode occurs, numbered like `EVIDENCE`.
    seen: [u16; 512],
    /// Instructions.
    count: u32,
    /// REX prefixes.
    rex: u32,
    /// Jumps to somewhere in the stretch, and those of them that lead to an instruction.
    jumps: u32,
    good: u32,
}

/// Follows the instructions in p[0, size). Reads up to 40 bytes more.
#[inline(never)]
unsafe fn read_as<const WIDE: bool>(p: *const u8, size: usize) -> Reading {
    const { assert!(MAP_SIZE >= WINDOW) };
    let mut map = TokenMap::new();
    let mut starts = [0u64; WINDOW / 64];
    let mut targets = [MaybeUninit::<u16>::uninit(); WINDOW];
    let mut r = Reading { seen: [0; 512], count: 0, rex: 0, jumps: 0, good: 0 };
    let (mut last, mut at) = (0, 0);
    map.build::<WIDE>(p, size, false);
    while at < size {
        let (mut head, mut shape) = (map.head(at), map.shape(at));
        if head == 0 {
            crate::base::cold();
            let t = scan::<WIDE>(p.add(at), at - last == 1 && *p.add(last) == 0x66);
            head = t.head();
            shape = shape::of(t);
        }
        starts[at / 64] |= 1 << (at % 64);
        let prefix = WIDE && *p.add(at) & 0xf0 == 0x40;
        r.rex += prefix as u32;
        let op = p.add(at + prefix as usize);
        r.seen[if *op == 0x0f { 256 + *op.add(1) as usize } else { *op as usize }] += 1;
        let t = shape::TOKENS.get_unchecked(shape as usize);
        last = at;
        at += (head + t.size()) as usize;
        if t.imm_kind() >= REL8 && t.imm_kind() <= JMP32 {
            let distance =
                if t.imm_kind() == REL8 { load::<i8>(p.add(at - 1)) as i64 } else { load::<i32>(p.add(at - 4)) as i64 };
            let to = at as i64 + distance;
            // The first few instructions may be off, and the last ones are not known yet.
            targets[r.jumps as usize].write(to as u16);
            r.jumps += (to >= 64 && to < size as i64 - 16) as u32;
        }
        r.count += 1;
    }
    for t in &targets[..r.jumps as usize] {
        let t = t.assume_init();
        r.good += (starts[t as usize / 64] >> (t % 64) & 1) as u32;
    }
    r
}

/// The evidence for code per 64 instructions: positive for code, far below 0 for anything else.
fn score_of<const WIDE: bool>(r: &Reading) -> i32 {
    // Jumps in code lead to instructions; in other data less than half of them do.
    let mut sum = 9 * r.good as i32 / 2 - 14 * (r.jumps - r.good) as i32;
    // The same instruction over and over is a sign of data, whatever it is.
    let n = r.count as i32;
    let most = n.max(8) / 8;
    let mut counted = 0;
    for (&seen, &evidence) in r.seen.iter().zip(&EVIDENCE[WIDE as usize]) {
        let times = (seen as i32).min(most);
        sum += evidence as i32 * times;
        counted += times;
    }
    sum -= 6 * (n - counted);
    if WIDE {
        sum += 16 * (r.rex as i32).min(n / 3) - 2 * n;
    }
    64 * sum / n
}

// Scores.
const SURE: i32 = 100;
const POSSIBLE: i32 = -100;
const CLEAR: i32 = 400;
const HOPELESS: i32 = -350;

/// The first test: whether the `GLANCE` bytes at the start of `p` could be code at all. Most other data ends here.
fn smells_like_code(p: &[u8]) -> bool {
    let sum: i32 = p[..GLANCE].iter().map(|&b| BYTE_EVIDENCE[b as usize] as i32).sum();
    sum > -(GLANCE as i32) * 16 / 5
}

#[derive(Clone, Copy)]
struct Opinion {
    score: i32,
    wide: bool,
}
/// Whether p[0, size) is code. `known`: what kind it would be. Needs `WINDOW` readable bytes or `size` + 40.
unsafe fn judge(p: *const u8, size: usize, known: Option<Kind>) -> Opinion {
    let look = |n: usize| {
        let mut wide = -9999;
        if known != Some(Kind::X86) {
            let r = read_as::<true>(p, n);
            wide = score_of::<true>(&r);
            // Reading 32-bit code as 64-bit code works too well to tell them apart, but only one has prefixes.
            if known.is_some() || r.rex * 12 >= r.count {
                return Opinion { score: wide, wide: true };
            }
        }
        Opinion { score: wide.max(score_of::<false>(&read_as::<false>(p, n))), wide: false }
    };
    let glance = size.min(GLANCE);
    let first = look(glance);
    if glance == size || first.score > CLEAR || first.score < HOPELESS { first } else { look(size) }
}

/// Adds what looks like code in data[from, to). `known`: the headers say that there is code of this kind; still,
/// linkers mix all sorts of data into it. `address` belongs to data[from].
fn find_x86(data: &[u8], from: usize, to: usize, address: u32, known: Option<Kind>, out: &mut Vec<Region>) {
    // The walk may look a little beyond a window; at the very end of the data it needs a copy.
    let look = |at: usize, size: usize, known: Option<Kind>| unsafe {
        if at + size + SLACK > data.len() {
            let mut copy = [0; WINDOW + SLACK];
            copy[..size].copy_from_slice(&data[at..at + size]);
            return judge(copy.as_ptr(), size, known);
        }
        judge(data.as_ptr().add(at), size, known)
    };
    // Most data without headers has no code in it. A few glances at every stretch of 64 KB tell where a closer look is
    // worth the time, there and next to it.
    let promising = |stretch: usize| {
        let begin = from + stretch * STRETCH;
        if begin >= to {
            return false;
        }
        if to - begin < 2 * WINDOW {
            return true; // too short to be skipped
        }
        let mut at = begin + WINDOW;
        while at < begin + STRETCH && at + GLANCE <= to {
            if smells_like_code(&data[at..]) && look(at, GLANCE, None).score > POSSIBLE {
                return true;
            }
            at += 4 * WINDOW;
        }
        false
    };
    let (mut before, mut here) = (false, known.is_none() && promising(0));
    let first = out.len();
    let (mut begin, mut end) = (0, 0); // the region being built
    let (mut sure, mut doubts) = (0, 0);
    let mut votes = [0usize; 2];
    let mut close = |begin: usize, end: usize, sure: &mut u32| {
        // A single window proves little.
        if *sure >= if known.is_some() { 1 } else { 2 } {
            let address = address.wrapping_add((begin - from) as u32);
            out.add(Region { offset: begin as u32, size: (end - begin) as u32, address, kind: Kind::X64 });
        }
        *sure = 0;
    };
    let mut at = from;
    while at < to {
        if known.is_none() && (at - from) % STRETCH == 0 {
            let next = promising((at - from) / STRETCH + 1);
            let skip = !(before || here || next);
            before = core::mem::replace(&mut here, next);
            if skip {
                if sure != 0 {
                    close(begin, end, &mut sure);
                }
                at = (at + STRETCH).min(to);
                continue;
            }
        }
        let size = WINDOW.min(to - at);
        // Too little to tell.
        let mut opinion = Opinion {
            score: if known.is_some() || (sure != 0 && doubts == 0) { CLEAR } else { HOPELESS },
            wide: known == Some(Kind::X64),
        };
        if size >= GLANCE {
            // Inside of code, a window may begin with a table.
            if known.is_some()
                || sure != 0
                || smells_like_code(&data[at..])
                || smells_like_code(&data[at + size - GLANCE..])
            {
                opinion = look(at, size, known);
            } else {
                opinion.score = HOPELESS;
            }
        }
        if opinion.score > SURE {
            if sure == 0 {
                begin = at;
            }
            sure += 1;
            votes[opinion.wide as usize] += 1;
            doubts = 0;
            end = at + size;
        } else if sure != 0 {
            doubts += if opinion.score > POSSIBLE { 1 } else { 2 };
            if doubts > 3 {
                close(begin, end, &mut sure);
            }
        }
        at += size;
    }
    close(begin, end, &mut sure);
    // One file is of one kind.
    let kind = known.unwrap_or(if votes[1] * 4 >= votes[0] { Kind::X64 } else { Kind::X86 });
    for r in &mut out[first..] {
        r.kind = kind;
    }
}

// ------------------------------------------------------------------------------------------------------------------
// Tables of PE files. They have so much structure that they are recognised by it; headers would seldom be at hand, as
// big files come in pieces.
// ------------------------------------------------------------------------------------------------------------------

/// An entry of the exception table that is followed by the one of a later function, or the last one.
unsafe fn is_exception_entry(p: *const u8, last: bool) -> bool {
    let (begin, end, info) = (load::<u32>(p), load::<u32>(p.add(4)), load::<u32>(p.add(8)));
    begin != 0
        && end.wrapping_sub(begin).wrapping_sub(1) < 1 << 22
        && info != 0
        && info % 4 == 0
        && (last || load::<u32>(p.add(12)).wrapping_sub(end) < 1 << 18)
}
/// An entry of a list of aligned addresses that is followed by a higher one, or the last one.
unsafe fn is_list_entry<const STRIDE: usize>(p: *const u8, last: bool) -> bool {
    let address = load::<u32>(p);
    if address == 0 || address % 16 != 0 || (STRIDE == 5 && *p.add(4) >= 16) {
        return false;
    }
    let next = || load::<u32>(p.add(STRIDE));
    last || (next() % 16 == 0 && next().wrapping_sub(address).wrapping_sub(1) < 1 << 22)
}

/// The table that has an entry at `at`, in data[from, to). Tolerates a few odd entries.
unsafe fn table_around(
    data: *const u8, from: usize, mut at: usize, to: usize, stride: usize, check: unsafe fn(*const u8, bool) -> bool,
) -> (usize, usize) {
    let (mut begin, mut end) = (at, at);
    while begin >= from + stride && check(data.add(begin - stride), false) {
        begin -= stride;
    }
    let mut odd = 0;
    while at + 2 * stride <= to && odd < 4 {
        if check(data.add(at), false) {
            odd = 0;
            end = at + stride;
        } else {
            odd += 1;
        }
        at += stride;
    }
    // The last entry has no successor.
    if end + stride <= to && check(data.add(end), true) {
        end += stride;
    }
    (begin, end)
}

/// Whether most of the 16 words at p look like entries of relocations: the upper four bits are the type.
unsafe fn has_relocation_types(p: *const u8) -> bool {
    let types = _mm256_and_si256(_mm256_loadu_si256(p.cast()), _mm256_set1_epi16(0xf000u16 as i16));
    let narrow = _mm256_cmpeq_epi16(types, _mm256_set1_epi16(0x3000));
    let wide = _mm256_cmpeq_epi16(types, _mm256_set1_epi16(0xa000u16 as i16));
    _mm256_movemask_epi8(_mm256_or_si256(narrow, wide)).count_ones() >= 16
}

#[derive(Clone, Copy)]
struct Table {
    begin: usize,
    end: usize,
    kind: Kind,
}
impl Table {
    const NONE: Table = Table { begin: 0, end: 0, kind: Kind::X86 };
    fn size(&self) -> usize {
        self.end - self.begin
    }
}

/// Relocations whose first page header is in data[at, stop), with all that follow up to `to`.
unsafe fn find_relocations(p: *const u8, mut at: usize, stop: usize, to: usize, smallest: usize) -> Table {
    while at < stop && at + 40 <= to {
        // Places where an address of a page is followed by a plausible size.
        let page = _mm256_loadu_si256(p.add(at).cast());
        let size = _mm256_sub_epi32(_mm256_loadu_si256(p.add(at + 4).cast()), _mm256_set1_epi32(12));
        let aligned = _mm256_cmpeq_epi32(_mm256_slli_epi32::<20>(page), _mm256_setzero_si256());
        let small = _mm256_cmpeq_epi32(_mm256_srli_epi32::<13>(size), _mm256_setzero_si256());
        let mut hits = _mm256_movemask_ps(_mm256_castsi256_ps(_mm256_and_si256(aligned, small))) as u32;
        while hits != 0 {
            let begin = at + 4 * hits.trailing_zeros() as usize;
            let (mut end, mut last) = (begin, 0);
            while end + 12 <= to && load::<u32>(p.add(end)) > last && check_relocations(p.add(end), to - end) != 0 {
                last = load(p.add(end));
                end += load::<u32>(p.add(end + 4)) as usize;
            }
            if end - begin >= smallest {
                return Table { begin, end, kind: Kind::Relocations };
            }
            hits &= hits - 1;
        }
        at += 32;
    }
    Table::NONE
}

/// Finds tables in data[from, to). `align`: where multiples of 4 of the file are.
fn find_tables(data: &[u8], mut from: usize, to: usize, align: u32, out: &mut Vec<Region>) {
    const STEP: usize = 1024; // how far apart the looks are
    const SMALLEST: usize = 256; // not worth it below
    const PROOF: usize = 6; // entries in a row
    debug_assert!(to <= data.len());
    let p = data.as_ptr();
    let after = |at: usize| at + (align.wrapping_sub(at as u32) & 3) as usize;
    let mut at = after(from);
    let mut searched = 0; // no relocations start before this

    // Tries one kind of table at a place. Follows it only if it is longer than what was found before: with some
    // alignments, the bytes of an address and its neighbours look like an address as well.
    type Check = unsafe fn(*const u8, bool) -> bool;
    let attempt = |best: &mut Table, from: usize, place: usize, stride: usize, kind: Kind, check: Check| unsafe {
        if (0..PROOF).any(|i| !check(p.add(place + i * stride), false)) {
            return;
        }
        // Functions are not all of the same size. What grows by the same number every time is a counter, and tables of numbers do better with these.
        let address = |i: usize| load::<u32>(p.add(place + i * stride));
        let step = |i: usize| address(i + 1).wrapping_sub(address(i));
        if (1..PROOF - 1).all(|i| step(i) == step(0)) {
            return;
        }
        let (begin, end) = table_around(p, from, place, to, stride, check);
        if end - begin > best.size() {
            *best = Table { begin, end, kind };
        }
    };
    while at + SMALLEST <= to {
        let mut found = Table::NONE;
        // Relocations first: pairs of them can look like an address.
        if unsafe { has_relocation_types(p.add(at)) } {
            // The table began somewhere since the last look, or its first pages were too odd to be noticed.
            let begin = from.max(searched).max(at.saturating_sub(2 * STEP));
            let stop = (at + 8 * STEP).min(to);
            found = unsafe { find_relocations(p, after(begin), stop, to, SMALLEST) };
            searched = stop;
        }
        if found.size() == 0 {
            attempt(&mut found, from, at, 4, Kind::Targets, is_list_entry::<4>);
            for i in 0..5 {
                attempt(&mut found, from, at + i, 5, Kind::FlaggedTargets, is_list_entry::<5>);
            }
        }
        // Three addresses in order can look like an entry of the exception table.
        for i in [0, 4, 8] {
            if found.size() == 0 {
                attempt(&mut found, from, at + i, 12, Kind::Exceptions, is_exception_entry);
            }
        }
        if found.size() >= SMALLEST {
            out.add(Region { offset: found.begin as u32, size: found.size() as u32, address: 0, kind: found.kind });
            from = found.end;
            at = after(from);
        } else {
            at += STEP;
        }
    }
}

/// Files can lie inside of each other, and headers can say anything: brings regions into order and cuts what overlaps.
fn untangle(regions: &mut Vec<Region>) {
    heap::sort_by_key(regions, |r| r.offset);
    let mut end = 0;
    regions.retain_mut(|r| {
        let stop = r.offset as usize + r.size as usize;
        if stop <= end {
            return false;
        }
        if (r.offset as usize) < end {
            if !r.kind.is_code() {
                return false; // a table without its beginning is none
            }
            let cut = (end - r.offset as usize) as u32;
            r.offset += cut;
            r.address = r.address.wrapping_add(cut);
            r.size -= cut;
        }
        end = stop;
        true
    });
}

/// Reads the ranges of code once from the first bytes of a file (4 KB is plenty, though ELF files are described better
/// by the whole file) ...
pub fn code_ranges(file_begin: &[u8]) -> Vec<CodeRange> {
    let mut ranges = Vec::new();
    parse_image(file_begin, &mut ranges);
    heap::sort_by_key(&mut ranges, |r| r.offset);
    ranges
}
/// ... and appends the regions of every block that holds bytes [begin, begin + size) of the file at offset `at`.
pub fn clip(ranges: &[CodeRange], begin: u64, size: u32, out: &mut Vec<Region>, at: u32) {
    for r in ranges {
        let from = r.offset.max(begin);
        let to = r.offset.wrapping_add(r.size).min(begin + size as u64);
        let last = out.last().map_or(0, |r| r.offset as u64 + r.size as u64);
        if from >= to || from - begin + (at as u64) < last {
            continue; // outside, or overlapping sections
        }
        out.add(Region {
            offset: (from - begin) as u32 + at,
            size: (to - from) as u32,
            address: r.address.wrapping_add((from - r.offset) as u32),
            kind: r.kind,
        });
    }
}

/// Next position from `from` on where a PE or ELF file could start, or the end.
fn next_header(block: &[u8], mut from: usize) -> usize {
    unsafe {
        let (m, z) = (_mm256_set1_epi8(b'M' as i8), _mm256_set1_epi8(b'Z' as i8));
        let (del, e) = (_mm256_set1_epi8(0x7f), _mm256_set1_epi8(b'E' as i8));
        while from + 33 <= block.len() {
            let a = _mm256_loadu_si256(block.as_ptr().add(from).cast());
            let b = _mm256_loadu_si256(block.as_ptr().add(from + 1).cast());
            let hit = _mm256_or_si256(
                _mm256_and_si256(_mm256_cmpeq_epi8(a, m), _mm256_cmpeq_epi8(b, z)),
                _mm256_and_si256(_mm256_cmpeq_epi8(a, del), _mm256_cmpeq_epi8(b, e)),
            );
            let bits = _mm256_movemask_epi8(hit) as u32;
            if bits != 0 {
                return from + bits.trailing_zeros() as usize;
            }
            from += 32;
        }
    }
    block.len()
}

/// Code and tables in a block of anything: files that are concatenated, or a piece from the middle of a file. PE and
/// ELF headers are used where the block contains them. Everything else is recognised by its looks, and gets addresses
/// that start at `position` for the first byte of the block; for a piece that should be its position in the file, as
/// tables are aligned there. Replaces the contents of `out`. Data without code takes about 0.1 ns per byte.
pub fn find_code(block: &[u8], position: u32, out: &mut Vec<Region>) {
    /// Parts of the block that belong to the same file, and the place in the block where that file begins.
    struct Part {
        from: usize,
        to: usize,
        origin: u32,
    }
    out.clear();
    let mut ranges = Vec::new();
    let mut parts = Vec::new();
    let n = block.len();
    let mut done = 0; // everything before is settled
    let mut i = next_header(block, 0);
    while i < n {
        ranges.clear();
        let extent = parse_image(&block[i..], &mut ranges);
        if extent < 64 {
            i = next_header(block, i + 1);
            continue;
        }
        find_x86(block, done, i, position.wrapping_add(done as u32), None, out);
        parts.add(Part { from: done, to: i, origin: position.wrapping_neg() });
        heap::sort_by_key(&mut ranges, |r| r.offset);
        let left = (n - i) as u64;
        let mut after = i; // end of the last range: sections should not overlap, but who knows
        for r in &ranges {
            let from = i + r.offset.min(left) as usize;
            let to = i + r.offset.wrapping_add(r.size).min(left) as usize;
            if from < after || from >= to {
                continue;
            }
            find_x86(block, from, to, r.address, Some(r.kind), out);
            after = to;
        }
        let end = i + extent.min(left) as usize;
        parts.add(Part { from: i, to: end, origin: i as u32 });
        done = done.max(end); // a file inside of another one ends before that
        // Look for more files behind this one's code: installers carry programs in their resources.
        i = (i + 64).max(out.last().map_or(0, |r| r.offset as usize + r.size as usize));
        i = next_header(block, i);
    }
    find_x86(block, done, n, position.wrapping_add(done as u32), None, out);
    parts.add(Part { from: done, to: n, origin: position.wrapping_neg() });

    // Tables are between the code.
    untangle(out);
    let code = out.len();
    let (mut next, mut covered) = (0, 0);
    for part in &parts {
        let mut from = part.from.max(covered);
        if from >= part.to {
            continue;
        }
        covered = part.to;
        while next < code && (out[next].offset as usize) < part.to {
            let r = out[next];
            if from < r.offset as usize {
                find_tables(block, from, r.offset as usize, part.origin, out);
            }
            from = from.max(r.offset as usize + r.size as usize);
            next += 1;
        }
        if from < part.to {
            find_tables(block, from, part.to, part.origin, out);
        }
    }
    untangle(out);
}
