//! Lists of bytes, coded with Huffman codes: literals, tokens, distance classes, rests of lengths.
//!
//! The code for a byte may depend on the byte before it in the list. There are at most eight codes, and a table that
//! says which one follows which byte. A list of literals also knows where a run of literals begins: the byte before is
//! not a neighbour there, so the first code is reserved for these.
//!
//! A list is coded as four streams of equal length that are decoded side by side. Each one is written from its last
//! byte to its first and read backwards, so that a plain load brings the next bits to the top of a register.
use core::arch::x86_64::*;

use crate::base::{Buffer, load, store};

const MAX_BITS: u32 = 10; // longest code
const TABLE_SIZE: usize = 1 << MAX_BITS;
pub const MAX_CONTEXTS: usize = 8;
const STREAMS: usize = 4;

const PLAIN: u8 = 0;
const CONSTANT: u8 = 1;
const CODED: u8 = 2; // + number of contexts - 1

/// What a byte's place in the list says about its code: INSIDE keeps the choice made by the byte before, BREAK selects
/// the first code.
pub const INSIDE: u16 = 0x7000;
pub const BREAK: u16 = 0;

/// Space `encode_list()` may need for n bytes. What it returns is never more than n + 1.
pub const fn list_space(n: usize) -> usize {
    n + 2048
}

// An entry of a decoding table: length of the code (4 bits), the byte (8), and which table comes next (3), which makes
// twice its offset in bytes.
const _: () = assert!(TABLE_SIZE * 2 == 0x1000 / 2);

const STREAM_SIZES: usize = 3 * STREAMS;

// ---- codes

/// Lengths of the best prefix code with at most `most` bits; 0 for bytes that do not occur, 1 if only one does.
fn make_lengths(count: &[u32; 256], most: usize) -> [u8; 256] {
    let mut length = [0; 256];
    let mut order = [0u32; 256];
    let mut n = 0;
    for (s, c) in count.iter().enumerate() {
        order[n] = c << 8 | s as u32;
        n += usize::from(*c != 0);
    }
    let order = &mut order[..n];
    if n < 2 {
        if n != 0 {
            length[(order[0] & 255) as usize] = 1;
        }
        return length;
    }
    order.sort_unstable();
    // Joins the two lightest nodes until one is left. Joined nodes come in ascending order by themselves.
    let (mut weight, mut up) = ([0u32; 512], [0u32; 512]);
    for (w, x) in weight.iter_mut().zip(order.iter()) {
        *w = x >> 8;
    }
    let (mut leaf, mut node, mut last) = (0, n, n);
    while last < 2 * n - 1 {
        let mut sum = 0;
        for _ in 0..2 {
            let i = if leaf < n && (node == last || weight[leaf] <= weight[node]) {
                leaf += 1;
                leaf - 1
            } else {
                node += 1;
                node - 1
            };
            sum += weight[i];
            up[i] = last as u32;
        }
        weight[last] = sum;
        last += 1;
    }
    let (mut depth, mut codes) = ([0u32; 512], [0u32; 33]);
    for i in (0..last - 1).rev() {
        depth[i] = depth[up[i] as usize] + 1;
        if i < n {
            codes[(depth[i] as usize).min(most)] += 1;
        }
    }
    // Too long ones were cut to `most`, which takes more room than there is; longer codes for others make up for it.
    let mut used: u32 = (1..=most).map(|l| codes[l] << (most - l)).sum();
    while used > 1 << most {
        codes[most] -= 1;
        let mut l = most - 1;
        while codes[l] == 0 {
            l -= 1;
        }
        codes[l] -= 1;
        codes[l + 1] += 2;
        used -= 1;
    }
    let mut i = 0;
    for l in (1..=most).rev() {
        for _ in 0..codes[l] {
            length[(order[i] & 255) as usize] = l as u8;
            i += 1;
        }
    }
    length
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Code {
    bits: u16,
    length: u16,
}

/// Shorter codes come first, equally long ones in the order of their bytes.
fn make_codes(length: &[u8; 256], most: usize) -> [Code; 256] {
    let (mut count, mut next) = ([0u32; 16], [0u32; 17]);
    for l in length {
        count[usize::from(*l)] += 1;
    }
    count[0] = 0;
    for l in 1..=most {
        next[l + 1] = (next[l] + count[l]) << 1;
    }
    core::array::from_fn(|s| {
        let l = usize::from(length[s]);
        let bits = if l != 0 { next[l] as u16 } else { 0 };
        next[l] += u32::from(l != 0);
        Code { bits, length: l as u16 }
    })
}

// ---- small bit streams for the description of the codes

struct BitWriter {
    out: *mut u8,
    bits: u64,
    count: u32,
}
impl BitWriter {
    #[inline(always)]
    unsafe fn put(&mut self, v: u32, n: u32) {
        self.bits |= u64::from(v) << self.count;
        self.count += n;
        store(self.out, self.bits);
        self.out = self.out.add((self.count >> 3) as usize);
        self.bits >>= self.count & !7;
        self.count &= 7;
    }
    unsafe fn finish(self) -> *mut u8 {
        self.out.add(usize::from(self.count != 0))
    }
}

struct BitReader {
    input: *const u8,
    size: usize,
    at: usize, // in bits
}
impl BitReader {
    #[inline(always)]
    unsafe fn peek(&self, n: u32) -> u32 {
        if self.at >> 3 < self.size {
            load::<u32>(self.input.add(self.at >> 3)) >> (self.at & 7) & ((1 << n) - 1)
        } else {
            0
        }
    }
    #[inline(always)]
    unsafe fn get(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.at += n as usize;
        v
    }
    /// Null when more was read than there was.
    unsafe fn finish(self) -> *const u8 {
        let used = self.at.div_ceil(8);
        if used <= self.size { self.input.add(used) } else { core::ptr::null() }
    }
}

const fn bits_for(contexts: usize) -> u32 {
    match contexts {
        5.. => 3,
        3..5 => 2,
        n => n as u32 - 1,
    }
}

const LENGTH_BITS: usize = 7; // longest code for a code length

fn reversed(v: u32, n: u32) -> u32 {
    (0..n).fold(0, |r, i| r | (v >> i & 1) << (n - 1 - i))
}

unsafe fn write_codes(next: &[u8], lengths: &[[u8; 256]], out: *mut u8) -> *mut u8 {
    let mut used = [0u8; 256];
    let mut n = 0;
    let (mut groups, mut members) = (0u32, [0u32; 16]);
    for s in 0..256 {
        if lengths.iter().any(|l| l[s] != 0) {
            used[n] = s as u8;
            n += 1;
            groups |= 1 << (s >> 4);
            members[s >> 4] |= 1 << (s & 15);
        }
    }
    let used = &used[..n];
    let mut w = BitWriter { out, bits: 0, count: 0 };
    w.put(groups, 16);
    for m in members {
        if m != 0 {
            w.put(m, 16);
        }
    }
    let b = bits_for(lengths.len());
    if b != 0 {
        for s in used {
            w.put(u32::from(next[usize::from(*s)]), b);
        }
    }
    // the lengths have a code themselves
    let mut count = [0u32; 256];
    for l in lengths {
        for s in used {
            count[usize::from(l[usize::from(*s)])] += 1;
        }
    }
    let length = make_lengths(&count, LENGTH_BITS);
    let mut code = make_codes(&length, LENGTH_BITS);
    for l in &length[..=MAX_BITS as usize] {
        w.put(u32::from(*l), 3);
    }
    for c in &mut code[..=MAX_BITS as usize] {
        c.bits = reversed(u32::from(c.bits), u32::from(c.length)) as u16;
    }
    for l in lengths {
        for s in used {
            let c = code[usize::from(l[usize::from(*s)])];
            w.put(u32::from(c.bits), u32::from(c.length));
        }
    }
    w.finish()
}

/// Fills a table for decoding. `order` lists the bytes in use, and `length` those of their codes. False unless the
/// codes fit together exactly.
unsafe fn fill_table(length: &[u8], order: &[u8], entries: &[u16; 256], table: *mut u16) -> bool {
    let n = order.len();
    let mut count = [0u32; 16];
    for l in length {
        count[usize::from(l & 15)] += 1;
    }
    let (mut room, mut k, mut at) = (0, 0, [0u32; 16]);
    for l in 1..=MAX_BITS as usize {
        at[l] = k;
        k += count[l];
        room += count[l] << (MAX_BITS as usize - l);
    }
    let mut sorted = [0u8; 256];
    for (l, s) in length.iter().zip(order) {
        if *l != 0 {
            let to = &mut at[usize::from(l & 15)];
            sorted[(*to & 255) as usize] = *s;
            *to += 1;
        }
    }
    if room as usize != TABLE_SIZE {
        // a byte that is always the same needs no bits, a context that never occurs no table
        if (count[0] + count[1]) as usize != n || count[1] > 1 {
            return false;
        }
        let e = if count[1] != 0 { entries[usize::from(sorted[0])] } else { 0 };
        core::slice::from_raw_parts_mut(table, TABLE_SIZE).fill(e);
        return true;
    }
    let mut t = table;
    let mut k = 0;
    for l in 1..=MAX_BITS {
        let run = 1usize << (MAX_BITS - l);
        for _ in 0..count[l as usize] {
            let e = _mm256_set1_epi16((entries[usize::from(sorted[k])] | l as u16) as i16);
            let mut i = 0;
            while i < run {
                store(t.add(i).cast(), e);
                i += 16;
            }
            k += 1;
            t = t.add(run);
        }
    }
    true
}

unsafe fn read_codes(input: *const u8, size: usize, contexts: usize, tables: *mut u16) -> *const u8 {
    let none = core::ptr::null();
    let mut r = BitReader { input, size, at: 0 };
    let mut used = [0u8; 256];
    let mut n = 0;
    let groups = r.get(16);
    for g in 0..16 {
        if groups >> g & 1 != 0 {
            let members = r.get(16);
            for i in 0..16 {
                if members >> i & 1 != 0 {
                    used[n] = g << 4 | i;
                    n += 1;
                }
            }
        }
    }
    let used = &used[..n];
    if used.is_empty() {
        return none;
    }
    let mut entries = [0u16; 256];
    let b = bits_for(contexts);
    for s in used {
        let next = r.get(b);
        if next as usize >= contexts {
            return none;
        }
        entries[usize::from(*s)] = u16::from(*s) << 4 | (next as u16) << 12;
    }
    // the code of the lengths
    let mut lengths = [0u32; MAX_BITS as usize + 1];
    let (mut room, mut count, mut first) = (0, [0u32; 8], [0u32; 9]);
    for l in &mut lengths {
        *l = r.get(3);
        if *l != 0 {
            room += 1 << (LENGTH_BITS as u32 - *l);
        }
        count[(*l & 7) as usize] += 1;
    }
    if room != 1 << LENGTH_BITS && !(count[1] == 1 && count[0] == MAX_BITS) {
        return none;
    }
    count[0] = 0;
    for l in 1..=LENGTH_BITS {
        first[l + 1] = (first[l] + count[l]) << 1;
    }
    let mut quick = [0u8; 1 << LENGTH_BITS];
    for (l, k) in lengths.into_iter().enumerate() {
        if k != 0 {
            let mut i = reversed(first[k as usize], k) as usize;
            first[k as usize] += 1;
            while i < 1 << LENGTH_BITS {
                quick[i] = (l as u8) << 4 | k as u8;
                i += 1 << k;
            }
        }
    }
    for k in 0..contexts {
        let mut length = [0u8; 256];
        for l in &mut length[..n] {
            let q = quick[r.peek(LENGTH_BITS as u32) as usize & 127];
            if q & 15 == 0 {
                return none;
            }
            r.at += usize::from(q & 15);
            *l = q >> 4;
        }
        if !fill_table(&length[..n], used, &entries, tables.add(k * TABLE_SIZE)) {
            return none;
        }
    }
    r.finish()
}

// ---- which bytes share a code

const ROWS: usize = 257; // one per byte before, one for breaks

/// log2(x) * 256 for 0 < x < 2^24. The conversion to floating point is exact for these and does most of the work: the
/// exponent is the whole part, the mantissa nearly the fraction.
#[inline(always)]
unsafe fn logs(x: __m256i) -> __m256i {
    let v = _mm256_sub_epi32(
        _mm256_srli_epi32::<15>(_mm256_castps_si256(_mm256_cvtepi32_ps(x))),
        _mm256_set1_epi32(127 << 8),
    );
    let m = _mm256_and_si256(v, _mm256_set1_epi32(255));
    let bend = _mm256_mullo_epi16(m, _mm256_sub_epi32(_mm256_set1_epi32(256), m));
    _mm256_add_epi32(v, _mm256_mulhi_epu16(bend, _mm256_set1_epi32(88)))
}

#[inline(always)]
unsafe fn sum_of(v: __m256i) -> u32 {
    let a = _mm_add_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
    let b = _mm_add_epi32(a, _mm_shuffle_epi32::<0x4e>(a));
    _mm_cvtsi128_si32(_mm_add_epi32(b, _mm_shuffle_epi32::<0xb1>(b))) as u32
}

#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Prices([i16; 256]);
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Counts([u32; 256]);

/// Cost of each byte with a code made for these counts, in 1/256 bits.
unsafe fn prices_of(count: &Counts) -> Prices {
    let from = count.0.as_ptr();
    let at = |s: usize| load::<__m256i>(from.add(s).cast());
    let mut total = _mm256_setzero_si256();
    for s in (0..256).step_by(8) {
        total = _mm256_add_epi32(total, at(s));
    }
    // bytes that did not occur count as a quarter
    let all = logs(_mm256_set1_epi32((4 * sum_of(total) + 256) as i32));
    let one = _mm256_set1_epi32(1);
    let cost = |s: usize| _mm256_sub_epi32(all, logs(_mm256_or_si256(_mm256_slli_epi32::<2>(at(s)), one)));
    let mut price = Prices([0; 256]);
    for s in (0..256).step_by(16) {
        let v = _mm256_permute4x64_epi64::<0xd8>(_mm256_packs_epi32(cost(s), cost(s + 8)));
        store(price.0.as_mut_ptr().add(s).cast(), v);
    }
    price
}

#[inline(always)]
unsafe fn row_cost(row: *const u16, price: &Prices) -> u32 {
    let mut sum = _mm256_setzero_si256();
    let most = _mm256_set1_epi16(32767);
    for s in (0..256).step_by(16) {
        let n = _mm256_min_epu16(load(row.add(s).cast()), most);
        sum = _mm256_add_epi32(sum, _mm256_madd_epi16(n, load(price.0.as_ptr().add(s).cast())));
    }
    sum_of(sum) >> 4
}

#[inline(always)]
unsafe fn add_row(row: *const u16, sum: &mut Counts) {
    for s in (0..256).step_by(8) {
        let v = _mm256_cvtepu16_epi32(load(row.add(s).cast()));
        let to = sum.0.as_mut_ptr().add(s).cast();
        store(to, _mm256_add_epi32(v, load(to)));
    }
}

struct Groups {
    count: usize,
    of: [u8; ROWS],
    bytes: [Counts; MAX_CONTEXTS],
}

/// Finds groups of rows with similar contents (k-means). The more frequent rows decide, the others join in the end.
unsafe fn find_groups(pairs: *const u16, most: usize, g: &mut Groups) {
    const LEADERS: usize = 64;
    const ROUNDS: u32 = 2;
    let row = |r: usize| pairs.add(r << 8);
    let mut order = [0u32; ROWS];
    let mut n = 0;
    for r in 0..ROWS {
        let mut sum = _mm256_setzero_si256();
        for s in (0..256).step_by(16) {
            let v: __m256i = load(row(r).add(s).cast());
            sum = _mm256_add_epi32(
                sum,
                _mm256_add_epi32(_mm256_and_si256(v, _mm256_set1_epi32(0xffff)), _mm256_srli_epi32::<16>(v)),
            );
        }
        let t = sum_of(sum);
        if t != 0 {
            order[n] = t << 9 | r as u32;
            n += 1;
        }
    }
    let order = &mut order[..n];
    order.sort_unstable_by(|a, b| b.cmp(a));
    let order: [usize; ROWS] = core::array::from_fn(|i| order.get(i).map_or(0, |x| (x & 511) as usize));
    let leaders = n.min(LEADERS);

    let mut price = [Prices([0; 256]); MAX_CONTEXTS];
    let price_of_row = |r: usize| {
        let mut count = Counts([0; 256]);
        add_row(row(r), &mut count);
        prices_of(&count)
    };
    // what a row costs with a code of its own, and with the best of the present ones
    let (mut alone, mut best) = ([0u32; LEADERS], [u32::MAX; LEADERS]);
    for i in 0..leaders {
        alone[i] = row_cost(row(order[i]), &price_of_row(order[i]));
    }
    // Start with the most frequent row, then always add the one that loses most in the present groups.
    let (mut k, mut next, mut loss) = (0, 0, 1);
    while k < most && loss != 0 {
        price[k] = price_of_row(order[next]);
        loss = 0;
        for i in 0..leaders {
            let cost = row_cost(row(order[i]), &price[k]);
            if cost < best[i] {
                best[i] = cost;
                g.of[order[i]] = k as u8;
            }
            if best[i] > alone[i] + loss {
                loss = best[i] - alone[i];
                next = i;
            }
        }
        k += 1;
    }
    let best_of = |r: usize, price: &[Prices; MAX_CONTEXTS]| {
        let (mut least, mut which) = (u32::MAX, 0);
        for (c, p) in price[..k].iter().enumerate() {
            let cost = row_cost(row(r), p);
            if cost < least {
                least = cost;
                which = c;
            }
        }
        which as u8
    };
    let mut round = 0;
    loop {
        g.bytes = [Counts([0; 256]); MAX_CONTEXTS];
        for r in &order[..leaders] {
            add_row(row(*r), &mut g.bytes[usize::from(g.of[*r])]);
        }
        for c in 0..k {
            price[c] = prices_of(&g.bytes[c]);
        }
        if round == ROUNDS {
            break;
        }
        for r in &order[..leaders] {
            g.of[*r] = best_of(*r, &price);
        }
        round += 1;
    }
    for r in &order[leaders..n] {
        g.of[*r] = best_of(*r, &price);
        add_row(row(*r), &mut g.bytes[usize::from(g.of[*r])]);
    }
    g.count = k;
}

/// One code instead of several where these do not save enough to pay for their description.
unsafe fn merge_if_cheaper(g: &mut Groups) {
    let cost = |count: &Counts| -> u64 {
        let p = prices_of(count);
        count.0.iter().zip(p.0).map(|(n, p)| u64::from(*n) * u64::from(p as u32)).sum()
    };
    let mut all = Counts([0; 256]);
    let mut apart = 0;
    for bytes in &g.bytes[..g.count] {
        for (sum, n) in all.0.iter_mut().zip(bytes.0) {
            *sum += n;
        }
        apart += cost(bytes);
    }
    let used = all.0.iter().filter(|n| **n != 0).count();
    const DESCRIPTION: usize = 3 * 256; // of a byte in one more code
    if apart + ((g.count - 1) * used * DESCRIPTION) as u64 >= cost(&all) {
        g.count = 1;
        g.of = [0; ROWS];
        g.bytes[0] = all;
    }
}

// ---- coding

#[inline(always)]
fn slice(n: usize, stream: usize) -> (usize, usize) {
    let each = n.div_ceil(STREAMS);
    (n.min(stream * each), n.min((stream + 1) * each))
}

/// Writes list[begin, end) from back to front and ends it with a one bit.
unsafe fn write_stream<const CONTEXTS: bool, const PLACES: bool>(
    list: *const u8, places: *const u16, (begin, end): (usize, usize), after: &[u16; 256], code: *const Code,
    mut out: *mut u8,
) -> *mut u8 {
    let mut bits = 0u64;
    let mut count = 0u32;
    macro_rules! put {
        ($c:expr) => {
            let c: Code = $c;
            bits |= u64::from(c.bits) << count;
            count += u32::from(c.length);
        };
    }
    macro_rules! flush {
        () => {
            store(out, bits);
            out = out.add((count >> 3) as usize);
            bits >>= count & !7;
            count &= 7;
        };
    }
    let code_of = |i: usize| {
        let mut context = 0;
        if CONTEXTS {
            let place = if PLACES { *places.add(i) } else { INSIDE };
            context = usize::from(after[usize::from(*list.add(i - 1))] & place);
        }
        *code.add(context >> 4 | usize::from(*list.add(i)))
    };
    if end > begin {
        let mut i = end - 1;
        while i >= begin + 5 {
            put!(code_of(i));
            put!(code_of(i - 1));
            put!(code_of(i - 2));
            put!(code_of(i - 3));
            put!(code_of(i - 4));
            flush!();
            i -= 5;
        }
        while i > begin {
            put!(code_of(i));
            flush!();
            i -= 1;
        }
        put!(*code.add(usize::from(*list.add(begin)))); // the first one of a stream has nothing before it
    }
    put!(Code { bits: 1, length: 1 });
    flush!();
    let _ = bits;
    out.add(usize::from(count != 0))
}

/// Counts how often a byte follows another one.
unsafe fn count_pairs<const PLACES: bool>(list: *const u8, places: *const u16, n: usize, pairs: *mut u16) {
    let add = |row: usize, byte: u8| {
        let x = pairs.add(row << 8 | usize::from(byte));
        *x = (*x).saturating_add(1);
    };
    for s in 0..STREAMS {
        let (begin, end) = slice(n, s);
        if begin == end {
            continue;
        }
        add(256, *list.add(begin));
        for i in begin + 1..end {
            let mut row = u32::from(*list.add(i - 1));
            if PLACES {
                let inside = 0u32.wrapping_sub(u32::from(*places.add(i) >> 14));
                row = (row.wrapping_sub(256) & inside).wrapping_add(256);
            }
            add(row as usize, *list.add(i));
        }
    }
}

/// `places` may be null: no breaks.
///
/// # Safety
/// Everything can be read SLACK bytes past its end, and `out` has `list_space(n)` bytes.
pub unsafe fn encode_list(
    list: *const u8, n: usize, places: *const u16, contexts: usize, out: *mut u8, pairs: &mut Buffer<u16>,
) -> usize {
    let plain = move || {
        *out = PLAIN;
        core::ptr::copy_nonoverlapping(list, out.add(1), n);
        n + 1
    };
    if n < 64 {
        return plain();
    }
    let contexts = contexts.min(1 + n / 2048); // each one has to pay for its description
    let mut g = Groups { count: 1, of: [0; ROWS], bytes: [Counts([0; 256]); MAX_CONTEXTS] };
    if contexts > 1 {
        pairs.resize(ROWS * 256);
        pairs.fill_with_zeros();
        let pairs = pairs.mut_ptr();
        if places.is_null() {
            count_pairs::<false>(list, places, n, pairs);
        } else {
            count_pairs::<true>(list, places, n, pairs);
        }
        find_groups(pairs, contexts, &mut g);
        merge_if_cheaper(&mut g);
        // breaks have the first code
        let b = g.of[256];
        if b != 0 {
            for x in &mut g.of {
                *x = if *x == b {
                    0
                } else if *x == 0 {
                    b
                } else {
                    *x
                };
            }
            g.bytes.swap(0, usize::from(b));
        }
    } else {
        for i in 0..n {
            g.bytes[0].0[usize::from(*list.add(i))] += 1;
        }
    }
    if g.count == 1 && g.bytes[0].0.iter().filter(|n| **n == 0).count() == 255 {
        *out = CONSTANT;
        *out.add(1) = *list;
        return 2;
    }
    let mut lengths = [[0u8; 256]; MAX_CONTEXTS];
    let mut code = [[Code::default(); 256]; MAX_CONTEXTS];
    let mut bits = 0;
    for k in 0..g.count {
        lengths[k] = make_lengths(&g.bytes[k].0, MAX_BITS as usize);
        code[k] = make_codes(&lengths[k], MAX_BITS as usize);
        let mut used = 0;
        for (n, c) in g.bytes[k].0.iter().zip(&code[k]) {
            bits += *n as usize * usize::from(c.length);
            used += usize::from(c.length != 0);
        }
        if used == 1 {
            code[k] = [Code::default(); 256]; // nothing to tell apart
        }
    }
    *out = CODED + g.count as u8 - 1;
    let sizes = write_codes(&g.of, &lengths[..g.count], out.add(1));
    if sizes.offset_from(out) as usize + STREAM_SIZES + bits / 8 + STREAMS >= n {
        return plain();
    }
    let mut to = sizes.add(STREAM_SIZES);
    let after: [u16; 256] = core::array::from_fn(|b| u16::from(g.of[b]) << 12);
    let code = code.as_ptr().cast::<Code>();
    for s in 0..STREAMS {
        let part = slice(n, s);
        let end = if g.count == 1 {
            write_stream::<false, false>(list, places, part, &after, code, to)
        } else if !places.is_null() {
            write_stream::<true, true>(list, places, part, &after, code, to)
        } else {
            write_stream::<true, false>(list, places, part, &after, code, to)
        };
        let size = end.offset_from(to) as usize;
        for b in 0..3 {
            *sizes.add(3 * s + b) = (size >> (8 * b)) as u8;
        }
        to = end;
    }
    to.offset_from(out) as usize
}

// ---- decoding

#[derive(Clone, Copy)]
struct Stream {
    begin: *const u8,
    size: usize,
    left: usize, // bits not used yet
    next: usize, // places in the list
    end: usize,
    table: *const u16,
}

#[inline(always)]
unsafe fn table_for(tables: *const u16, entry: u32) -> *const u16 {
    tables.byte_add((entry >> 1) as usize)
}

/// Restores the rest of a stream with a check at every step. False unless it ends exactly.
unsafe fn finish_stream<const CONTEXTS: bool, const PLACES: bool>(
    s: &mut Stream, places: *const u16, list: *mut u8, tables: *const u16,
) -> bool {
    while s.next < s.end {
        // the next MAX_BITS bits end at `left`, zeros take the place of missing ones
        let from = if s.left > 64 { (s.left - 57) >> 3 } else { 0 };
        let have = s.left - from * 8;
        let v = if have != 0 { load::<u64>(s.begin.add(from)) << (64 - have) } else { 0 };
        let e = u32::from(*s.table.add((v >> (64 - MAX_BITS)) as usize));
        let used = (e & 15) as usize;
        if used > s.left {
            return false;
        }
        s.left -= used;
        *list.add(s.next) = (e >> 4) as u8;
        s.next += 1;
        if CONTEXTS {
            let place = if PLACES { *places.add(s.next) } else { INSIDE };
            s.table = table_for(tables, e & u32::from(place));
        }
    }
    s.left == 0
}

unsafe fn decode_streams<const CONTEXTS: bool, const PLACES: bool>(
    s: &mut [Stream; STREAMS], places: *const u16, list: *mut u8, tables: *const u16,
) -> bool {
    const { assert!(STREAMS == 4 && 5 * MAX_BITS + 7 < 63) };
    if s.iter().all(|x| x.size >= 8) {
        // where the next bits come from, and these at the top of a number, with a mark below the last one
        let mut from: [*const u8; 4] = core::array::from_fn(|k| s[k].begin.add(s[k].size - 8));
        let mut bits: [u64; 4] = core::array::from_fn(|k| (load::<u64>(from[k]) | 1) << (s[k].size * 8 - s[k].left));
        let mut table = [tables; 4];
        let each = s[0].end;
        let shortest = s[3].end - s[3].next;
        let mut i = 0;
        loop {
            // five bytes take at most seven bytes of each stream
            let mut rounds = (shortest - i) / 5;
            for k in 0..4 {
                rounds = rounds.min(from[k].offset_from(s[k].begin) as usize / 7);
            }
            if rounds == 0 {
                break;
            }
            let stop = i + rounds * 5;
            while i < stop {
                macro_rules! step {
                    ($k:literal, $at:expr) => {
                        let at = $at;
                        let e = u32::from(*table[$k].add((bits[$k] >> (64 - MAX_BITS)) as usize));
                        bits[$k] <<= e & 15;
                        *list.add(at) = (e >> 4) as u8;
                        if CONTEXTS {
                            let place = if PLACES { load::<u32>(places.add(at + 1).cast()) } else { INSIDE as u32 };
                            table[$k] = table_for(tables, e & place);
                        }
                    };
                }
                macro_rules! all {
                    ($at:expr) => {
                        step!(0, $at);
                        step!(1, $at + each);
                        step!(2, $at + 2 * each);
                        step!(3, $at + 3 * each);
                    };
                }
                all!(i);
                all!(i + 1);
                all!(i + 2);
                all!(i + 3);
                all!(i + 4);
                for k in 0..4 {
                    let used = bits[k].trailing_zeros();
                    from[k] = from[k].sub((used >> 3) as usize);
                    bits[k] = (load::<u64>(from[k]) | 1) << (used & 7);
                }
                i += 5;
            }
        }
        for k in 0..4 {
            s[k].next += i;
            s[k].left = from[k].offset_from(s[k].begin) as usize * 8 + 64 - bits[k].trailing_zeros() as usize;
            s[k].table = table[k];
        }
    }
    let mut good = true;
    for x in s {
        good &= finish_stream::<CONTEXTS, PLACES>(x, places, list, tables);
    }
    good
}

/// Decodes n bytes to `list`, which has room for SLACK more. Returns the end of the input used, null when it is
/// damaged.
///
/// # Safety
/// The input can be read SLACK bytes past its end; so can `places`, which may be null.
pub unsafe fn decode_list(
    input: *const u8, end: *const u8, places: *const u16, list: *mut u8, n: usize, tables: &mut Buffer<u16>,
) -> *const u8 {
    let none = core::ptr::null();
    if input >= end {
        return none;
    }
    let mode = *input;
    let mut input = input.add(1);
    let left = |input: *const u8| end.offset_from(input) as usize;
    if mode == PLAIN {
        if left(input) < n {
            return none;
        }
        core::ptr::copy_nonoverlapping(input, list, n);
        return input.add(n);
    }
    if mode == CONSTANT {
        if input == end {
            return none;
        }
        core::ptr::write_bytes(list, *input, n);
        return input.add(1);
    }
    let contexts = usize::from(mode - CODED) + 1;
    if contexts > MAX_CONTEXTS {
        return none;
    }
    tables.resize(MAX_CONTEXTS * TABLE_SIZE + 16);
    let tables = tables.mut_ptr();
    input = read_codes(input, left(input), contexts, tables);
    if input.is_null() || left(input) < STREAM_SIZES {
        return none;
    }
    let sizes = input;
    input = input.add(STREAM_SIZES);
    let mut s = [Stream { begin: none, size: 0, left: 0, next: 0, end: 0, table: tables }; STREAMS];
    for (k, x) in s.iter_mut().enumerate() {
        let size = (load::<u32>(sizes.add(3 * k)) & 0xff_ffff) as usize;
        if size == 0 || size > left(input) || *input.add(size - 1) == 0 {
            return none;
        }
        (x.next, x.end) = slice(n, k);
        x.begin = input;
        x.size = size;
        x.left = size * 8 - (*input.add(size - 1)).leading_zeros() as usize - 1;
        input = input.add(size);
    }
    let good = if contexts == 1 {
        decode_streams::<false, false>(&mut s, places, list, tables)
    } else if !places.is_null() {
        decode_streams::<true, true>(&mut s, places, list, tables)
    } else {
        decode_streams::<true, false>(&mut s, places, list, tables)
    };
    if good { input } else { none }
}
