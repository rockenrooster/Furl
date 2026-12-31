//! Coder for Burrows-Wheeler output in which eight opinions are weighed for every bit: 2 to 6 % smaller than `runs`, for several times as much work.
//!
//! The transform groups equal bytes, so its output is coded as runs: the byte of the next run, then its length. What comes next depends on what came just
//! before, and hardly on anything farther away. So all opinions are statistics of the same kind. They differ in how quickly they forget, and in
//! which of the last bytes they know.
//!
//! **Rows.** Half of a byte is decided in four bits, so there are fifteen questions that it can come to. A row has a number for each of them, the logarithm of the odds of a one.
//! It moves towards every bit that comes, the less the more the row has seen and the surer it was, and a whole row does that at once.
//!
//! **Weights** are added up from three sets, and all of them learn from the same error. What comes out is corrected by what has come of such probabilities before.
use crate::base::simd::*;

use super::contexts::{A, B, chance};
use super::segments::{self, HIGH, Io, LOW, SEGMENT};
use crate::base::{Buffer, Plain, SLACK, each, likely, load, store, unlikely};

/// So many bytes can be coded at once.
pub const MAX_BLOCK: usize = 16 << 20;

/// Scratch memory, reusable between calls.
#[derive(Default)]
pub struct Workspace {
    models: Buffer<Models>,
    space: segments::Space,
}

// ---- rows

/// 4096ths of a logarithm, for fifteen nodes. In front of them stands how much the row has seen.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Row([i16; 16]);
/// For a whole byte: the first half, and the second one after each of these.
type Letter = [Row; 17];

/// How much each of the eight rows counts at most. Rows that stop early forget quickly.
const MOST: [i16; 8] = [0, 27, 10, 10, 20, 30, 30, 30];
/// Rows of contexts of two bytes, as a power of two.
const TWO_BITS: u32 = 13;

/// How far a number goes towards the bit that has come, in 32nds of a logarithm: by how much its row has seen, and by its upper four bits seen from there, from 0 to 7
/// and then from -8 to -1. A row that has seen n bytes goes 1 / (n + 1.8) of the way, as a probability.
#[repr(C, align(64))]
struct Steps([[u8; 16]; 32]);
static STEPS: Steps = {
    let mut t = [[0; 16]; 32];
    let mut n = 0;
    while n < 32 {
        let rate = 1.0 / (n as f64 + 1.8);
        let mut k = 0;
        while k < 16 {
            // the middle of what has these upper bits
            let u = if k < 8 { k as f64 + 0.5 } else { k as f64 - 15.5 };
            let step = 32.0 * (ln((exp(u) + rate) / (1.0 - rate)) - u) + 0.5;
            t[n][k] = if step > 255.0 { 255 } else { step as u8 };
            k += 1;
        }
        n += 1;
    }
    Steps(t)
};
// These run in the compiler alone, whose numbers are the same everywhere.
const fn exp(x: f64) -> f64 {
    let (mut sum, mut part, mut k) = (1.0, 1.0, 1);
    while k < 60 {
        part *= x / k as f64;
        sum += part;
        k += 1;
    }
    sum
}
const fn ln(x: f64) -> f64 {
    // by halves and doubles close to 1
    let (mut x, mut twos) = (x, 0);
    while x > 1.5 {
        x /= 2.0;
        twos += 1;
    }
    while x < 0.75 {
        x *= 2.0;
        twos -= 1;
    }
    let y = (x - 1.0) / (x + 1.0);
    let (mut sum, mut part, mut k) = (0.0, y, 1);
    while k < 60 {
        sum += part / k as f64;
        part *= y * y;
        k += 2;
    }
    2.0 * sum + twos as f64 * core::f64::consts::LN_2
}

/// The nodes on the way to each half, and where it went to a zero from there.
#[repr(C, align(32))]
struct Ways([[u16; 16]; 16]);
static PATH: Ways = Ways(ways(false));
static ZEROS: Ways = Ways(ways(true));
const fn ways(only_zeros: bool) -> [[u16; 16]; 16] {
    let mut t = [[0; 16]; 16];
    let mut h = 0;
    while h < 16 {
        let (mut node, mut d) = (1, 0);
        while d < 4 {
            let bit = h >> (3 - d) & 1;
            t[h][node] = if only_zeros && bit == 1 { 0 } else { 0xffff };
            node = 2 * node + bit;
            d += 1;
        }
        h += 1;
    }
    t
}

// ---- everything that learns

/// 1 is 2^15.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Weights([i16; 8]);
/// Which of the last letters are alike, and how long the last two runs were.
const PATTERNS: usize = 128;
/// How likely something is, in the upper 22 bits, and how often it was asked.
type Odds = u32;
const EVEN: Odds = 1 << 31;
/// Steps of the length of a run: is it longer than 1, 2, ... 8, and from there on in classes that are twice as large each time. That is enough for `MAX_BLOCK`.
const STEPS_OF_RUNS: usize = 32;
const DIRECT: usize = 8;

#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Models {
    /// Those that know no other byte.
    plain: [Letter; 2],
    /// By the last byte, the one before it, the one before that, and the one that has come most often of late.
    by_last: [Letter; 256],
    by_second: [Letter; 256],
    by_third: [Letter; 256],
    by_usual: [Letter; 256],
    /// By the last two, and by the usual one and the last one.
    by_two: [[Row; 1 << TWO_BITS]; 2],
    of_bits: [Weights; 256],
    of_last: [Weights; 256 * 8],
    of_pattern: [Weights; PATTERNS * 8],
    /// What came of a probability, in 65536ths: for 33 of them half a logit apart, by the bits so far.
    corrected: [[u16; 33]; 256],
    /// Whether a run goes on: by its byte, by how long those usually are and what came before, and by the last two lengths.
    of_byte: [Odds; 256 * STEPS_OF_RUNS],
    of_usual: [Odds; 16 * 4 * 8 * STEPS_OF_RUNS],
    of_lengths: [Odds; 256 * STEPS_OF_RUNS],
    of_step: [Weights; 16 * STEPS_OF_RUNS],
    of_letter: [Weights; 256],
}
unsafe impl Plain for Models {}
impl Models {
    fn new(room: &mut Buffer<Self>) -> &mut Self {
        const { assert!(size_of::<Self>() < 1400 << 10) };
        room.resize(1);
        room.fill_with_zeros();
        let m = &mut room[0];
        m.of_bits.fill(Weights([4915; 8]));
        let mut row = [0; 33];
        for (k, x) in row.iter_mut().enumerate() {
            *x = (chance((k as i32 - 16) << 15) * 2) as u16;
        }
        m.corrected.fill(row);
        m.of_byte.fill(EVEN);
        m.of_usual.fill(EVEN);
        m.of_lengths.fill(EVEN);
        m.of_step.fill(Weights([9830, 9830, 9830, 9830, 0, 0, 0, 0]));
        m
    }
}

/// What a whole error moves a weight by.
const RATE: i32 = 6300;
const RATE_OF_RUNS: i32 = 16800;

/// The last runs.
struct Past {
    /// Letters, the latest first.
    letters: [usize; 4],
    /// The one that cannot come now, or 512 before the first one.
    not: usize,
    /// Their lengths.
    lengths: [usize; 2],
    /// How often each letter came of late. What counts today is worth more than what counted yesterday, so nothing old has to be made smaller.
    counts: [u64; 256],
    today: u64,
    /// The two that have the most.
    most: [usize; 2],
    /// The usual length of the runs of each letter: sixteenths of a class.
    usual: [u8; 256],
}
impl Past {
    fn new() -> Self {
        Self {
            letters: [0; 4],
            not: 512,
            lengths: [1; 2],
            counts: [0; 256],
            today: 1 << 16,
            most: [0, 1],
            usual: [16; 256],
        }
    }
    /// The one that came most often but for the last one, which cannot come now.
    #[inline(always)]
    fn usual_letter(&self) -> usize {
        self.most[usize::from(self.most[0] == self.letters[0])]
    }
    #[inline(always)]
    fn pattern(&self) -> usize {
        let [a, b, c, d] = self.letters;
        let alike = usize::from(c == a) | usize::from(d == b) << 1 | usize::from(d == a) << 2;
        let long = |n: usize| (n.ilog2() as usize).min(3);
        alike * 16 + long(self.lengths[1]) * 4 + long(self.lengths[0])
    }
    #[inline(always)]
    fn add(&mut self, letter: usize, length: usize) {
        let count = self.counts[letter] + self.today;
        self.counts[letter] = count;
        let [first, second] = self.most;
        if letter != first {
            if count > self.counts[first] {
                self.most = [letter, first];
            } else if letter != second && count > self.counts[second] {
                self.most[1] = letter;
            }
        }
        self.today += self.today / 6;
        if unlikely(self.today >> 56 != 0) {
            self.counts.iter_mut().for_each(|x| *x >>= 40);
            self.today >>= 40;
        }
        let (now, before) = ((length.ilog2() as i32 * 16 + 16).min(240), i32::from(self.usual[letter]));
        self.usual[letter] = (before + ((now - before) * 5 >> 4)) as u8;
        self.letters = [letter, self.letters[0], self.letters[1], self.letters[2]];
        self.not = letter;
        self.lengths = [length, self.lengths[0]];
    }
}

/// Where the eight rows for half a letter are.
struct Rows {
    at: [*mut Row; 8],
    rows: [__m256i; 8],
}
impl Rows {
    /// The nodes side by side, eight numbers for each: node k and k + 8 in the halves of the kth vector.
    #[inline(always)]
    unsafe fn turned(&self) -> [__m256i; 8] {
        let r = &self.rows;
        let pair = |a: usize, b: usize| (_mm256_unpacklo_epi16(r[a], r[b]), _mm256_unpackhi_epi16(r[a], r[b]));
        let ((a, b), (c, d), (e, f), (g, h)) = (pair(0, 1), pair(2, 3), pair(4, 5), pair(6, 7));
        let two = |a, b| (_mm256_unpacklo_epi32(a, b), _mm256_unpackhi_epi32(a, b));
        let ((a, c), (e, g)) = (two(a, c), two(e, g));
        let ((b, d), (f, h)) = (two(b, d), two(f, h));
        let four = |a, b| [_mm256_unpacklo_epi64(a, b), _mm256_unpackhi_epi64(a, b)];
        let ([a, b], [c, d], [e, f], [g, h]) = (four(a, e), four(c, g), four(b, f), four(d, h));
        [a, b, c, d, e, f, g, h]
    }
    #[inline(always)]
    unsafe fn find(at: [*mut Row; 8]) -> Self {
        Self { at, rows: each(at, |p| _mm256_load_si256(p.cast())) }
    }
    /// All of them go towards this half.
    #[inline(always)]
    unsafe fn learn(&self, half: usize) {
        let path = _mm256_load_si256(PATH.0.as_ptr().add(half).cast());
        let zeros = _mm256_load_si256(ZEROS.0.as_ptr().add(half).cast());
        for k in 0..8 {
            let seen = (*self.at[k]).0[0];
            let steps = _mm256_broadcastsi128_si256(load(STEPS.0.as_ptr().add(seen as usize & 31).cast()));
            // seen from the bit that came, everything goes up
            let u = _mm256_xor_si256(self.rows[k], zeros);
            let class = _mm256_or_si256(_mm256_srli_epi16::<12>(u), _mm256_set1_epi16(0x80 << 8));
            let step = _mm256_slli_epi16::<7>(_mm256_shuffle_epi8(steps, class));
            let r = _mm256_xor_si256(_mm256_adds_epi16(u, _mm256_and_si256(step, path)), zeros);
            let more = _mm256_zextsi128_si256(_mm_cvtsi32_si128(i32::from(seen < MOST[k])));
            _mm256_store_si256(self.at[k].cast(), _mm256_add_epi16(r, more));
        }
    }
}

#[inline(always)]
unsafe fn sum(x: __m128i) -> i32 {
    let x = _mm_add_epi32(x, _mm_shuffle_epi32::<0x4e>(x));
    _mm_cvtsi128_si32(_mm_add_epi32(x, _mm_shuffle_epi32::<0xb1>(x)))
}
#[inline(always)]
unsafe fn teach<const N: usize>(sets: [*mut __m128i; N], x: __m128i, error: i32) {
    let d = _mm_mulhrs_epi16(x, _mm_set1_epi16(error as i16));
    for set in sets {
        _mm_store_si128(set, _mm_adds_epi16(d, _mm_load_si128(set)));
    }
}

/// The next letter, which is not the last one.
#[inline(always)]
unsafe fn letter<I: Io>(io: &mut I, m: &mut Models, past: &Past, known: usize) -> usize {
    let [last, second, third, _] = past.letters;
    let usual = past.usual_letter();
    let sets = m.of_last.as_mut_ptr().add(last * 8);
    let of_pattern = m.of_pattern.as_mut_ptr().add(past.pattern() * 8);
    let letters = [
        &raw mut m.plain[0],
        &raw mut m.plain[1],
        m.by_last.as_mut_ptr().add(last),
        m.by_second.as_mut_ptr().add(second),
        m.by_third.as_mut_ptr().add(third),
        m.by_usual.as_mut_ptr().add(usual),
    ];
    let [with_last, with_usual] = [m.by_two[0].as_mut_ptr(), m.by_two[1].as_mut_ptr()];
    let two = each([(last << 8 | second) as u32, (usual << 8 | last) as u32], |x| (x + 1).wrapping_mul(A));
    let mut c = 1usize;
    for half in 0..2usize {
        let (after, high) = (if half == 0 { 0 } else { c - 15 }, c as u32);
        let hashed = each(two, |h| ((h ^ high.wrapping_mul(0x5851_f42d)).wrapping_mul(B) >> (32 - TWO_BITS)) as usize);
        let [a, b, c2, d, e, f] = each(letters, |l| l.cast::<Row>().add(after));
        let rows = Rows::find([a, b, c2, d, e, f, with_last.add(hashed[0]), with_usual.add(hashed[1])]);
        let nodes = rows.turned();
        let nodes = nodes.as_ptr().cast::<__m128i>();
        let bits = if half == 0 { known >> 4 } else { known & 15 };
        let (mut point, mut begin, mut size) = (io.point(HIGH + half), 0u32, 1u32 << 15);
        let mut node = 1usize;
        for d in 0..4usize {
            let x = _mm_srai_epi16::<4>(_mm_load_si128(nodes.add((node & 7) * 2 + (node >> 3))));
            let sets = [m.of_bits.as_mut_ptr().add(c), sets.add(half * 4 + d), of_pattern.add(half * 4 + d)];
            let sets = each(sets, |s| s.cast::<__m128i>());
            let w = _mm_adds_epi16(
                _mm_adds_epi16(_mm_load_si128(sets[0]), _mm_load_si128(sets[1])),
                _mm_load_si128(sets[2]),
            );
            // 8 and 15 bits behind the point
            let z = sum(_mm_madd_epi16(x, w));
            let p = chance(z >> 7);
            // what came of such probabilities, between the two that are nearest
            let at = (z >> 15).clamp(-2047, 2047) + 2048;
            let (k, part) = (at as usize >> 7, at & 127);
            let steps = m.corrected.as_mut_ptr().add(c).cast::<u16>().add(k);
            let (low, high) = (i32::from(*steps), i32::from(*steps.add(1)));
            let q = (p + ((low * (128 - part) + high * part) >> 8)) >> 1;
            let bit = if unlikely(half == 1 && d == 3 && c == (past.not | 256) >> 1) {
                // it would be the last one again
                past.not & 1 == 0
            } else {
                // a one has the first part, and neither is smaller than what the bits after it may need
                let one = (16 >> d) + ((size - (32 >> d)) * q as u32 >> 15);
                let bit = if I::DECODES { point < one } else { bits >> (3 - d) & 1 != 0 };
                let if_zero = one & u32::from(bit).wrapping_sub(1);
                point = point.wrapping_sub(if_zero);
                begin += if_zero;
                size = if bit { one } else { size - one };
                bit
            };
            teach(sets, x, ((i32::from(bit) << 15) - p) * RATE >> 15);
            let near = steps.add(usize::from(part >= 64));
            *near = (i32::from(*near) + ((i32::from(bit) * 0xffff - i32::from(*near)) >> 6)) as u16;
            (c, node) = (c * 2 + usize::from(bit), node * 2 + usize::from(bit));
        }
        io.part(HIGH + half, begin, size);
        rows.learn(node & 15);
    }
    c & 255
}

/// How long the run is.
#[inline(always)]
unsafe fn length<I: Io>(io: &mut I, m: &mut Models, past: &Past, letter: usize, known: usize) -> usize {
    let [_, second, third, fourth] = past.letters;
    let usual = usize::from(past.usual[letter]) / 16;
    let before = [second, third, fourth].iter().position(|x| *x == letter).unwrap_or(3);
    let [last, other] = past.lengths;
    let mut step = 0;
    loop {
        // the first ones by themselves, then 1, 2, 4, ... of them at a time
        let least = if step <= DIRECT { step + 1 } else { DIRECT + (1 << (step - DIRECT)) };
        let next = if step < DIRECT { step + 2 } else { DIRECT + (2 << (step - DIRECT)) };
        let odds = [
            m.of_byte.as_mut_ptr().add(letter * STEPS_OF_RUNS + step),
            m.of_usual.as_mut_ptr().add(((step * 16 + usual) * 4 + last.min(4) - 1) * 8 + before),
            m.of_lengths.as_mut_ptr().add((step * 16 + last.min(15)) * 16 + other.min(15)),
        ];
        let [a, b, c] = each(odds, |p| logit(*p));
        let x = _mm_setr_epi16(a, b, c, 100, 0, 0, 0, 0);
        let sets = [m.of_step.as_mut_ptr().add(step * 16 + usual), m.of_letter.as_mut_ptr().add(letter)];
        let sets = each(sets, |s| s.cast::<__m128i>());
        let p = chance(sum(_mm_madd_epi16(x, _mm_adds_epi16(_mm_load_si128(sets[0]), _mm_load_si128(sets[1])))) >> 7);
        let goes_on = io.is_so(p as u32, known >= next);
        teach(sets, x, ((i32::from(goes_on) << 15) - p) * RATE_OF_RUNS >> 15);
        for (p, most) in odds.into_iter().zip([60, 60, 250]) {
            learn(&mut *p, goes_on, most);
        }
        if !goes_on {
            // which one of them
            let mut left = step.saturating_sub(DIRECT) as u32;
            let (value, mut more) = (known.wrapping_sub(least) as u32, 0);
            while left != 0 {
                let n = left.min(8);
                left -= n;
                let part = if I::DECODES { io.point(LOW) >> (15 - n) } else { value >> left & ((1 << n) - 1) };
                io.part(LOW, part << (15 - n), 1 << (15 - n));
                more = more << n | part as usize;
            }
            return least + more;
        }
        step += 1;
        if unlikely(step == STEPS_OF_RUNS || step % 8 == 0 && I::DECODES && io.exhausted()) {
            return 0; // nobody has written that
        }
    }
}
/// 256ths of the logarithm of the odds.
#[inline(always)]
fn logit(p: Odds) -> i16 {
    static LOGITS: [i16; 4096] = {
        let mut t = [0; 4096];
        let mut k = 0;
        while k < 2048 {
            let p = (k as f64 + 0.5) / 4096.0;
            let x = (256.0 * ln((1.0 - p) / p) + 0.5) as i16;
            (t[k], t[4095 - k]) = (-x, x);
            k += 1;
        }
        t
    };
    LOGITS[p as usize >> 20]
}
#[inline(always)]
fn learn(p: &mut Odds, yes: bool, most: u32) {
    /// Parts of the way, by how often it was asked.
    static PARTS: [u32; 256] = {
        let mut t = [0; 256];
        let mut n = 0;
        while n < 256 {
            t[n] = (65536.0 / (n as f64 + 1.6)) as u32;
            n += 1;
        }
        t
    };
    let n = *p & 1023;
    let value = i64::from(*p >> 10);
    let to = if yes { (1 << 22) - 1 } else { 0 };
    let value = value + ((to - value) * i64::from(PARTS[n as usize & 255]) >> 16);
    *p = (value as u32) << 10 | n + u32::from(n < most);
}

unsafe fn run_length(p: *const u8, end: *const u8) -> usize {
    let mut q = p.add(1);
    while end.offset_from(q) >= 32 {
        let same = _mm256_cmpeq_epi8(_mm256_set1_epi8(*p as i8), load(q));
        let differs = !(_mm256_movemask_epi8(same) as u32);
        if likely(differs != 0) {
            return q.offset_from(p) as usize + differs.trailing_zeros() as usize;
        }
        q = q.add(32);
    }
    while q < end && *q == *p {
        q = q.add(1);
    }
    q.offset_from(p) as usize
}

unsafe fn run<I: Io>(io: &mut I, m: &mut Models, text: *mut u8, n: usize) -> bool {
    /// What a run takes at most: both halves, every step of its length, and which one it is.
    const ROOM: usize = 2 + STEPS_OF_RUNS + 3;
    const { assert!(ROOM < segments::MARGIN) };
    /// So many symbols are read at most before somebody looks whether there is any input left: eight steps, and which length it is or both halves.
    const UNSEEN: usize = 8 + 3;
    const { assert!(SLACK >= 2 * UNSEEN + 4) };
    let mut past = Past::new();
    let (mut i, mut symbols) = (0, 0);
    while i < n {
        if unlikely(symbols >= SEGMENT) {
            symbols = 0;
            if !io.next_segment(i) {
                return false;
            }
        }
        if I::DECODES && unlikely(io.exhausted()) {
            return false;
        }
        let (known, known_length) =
            if I::DECODES { (0, 0) } else { (usize::from(*text.add(i)), run_length(text.add(i), text.add(n))) };
        let c = letter(io, m, &past, known);
        let size = length(io, m, &past, c, known_length);
        if I::DECODES {
            if size == 0 || size > n - i {
                return false;
            }
            let to = text.add(i);
            if likely(size <= 32 && n - i >= 32) {
                store(to, _mm256_set1_epi8(c as i8));
            } else {
                to.write_bytes(c as u8, size);
            }
        }
        symbols += 3 + size.min(ROOM - 3);
        i += size;
        past.add(c, size);
    }
    true
}

/// Codes n bytes and returns how many that takes, or 0 if it is not less.
///
/// # Safety
/// `text` has n bytes, and so does `out`.
pub unsafe fn encode(text: *const u8, n: usize, out: *mut u8, ws: &mut Workspace) -> usize {
    assert!(n <= MAX_BLOCK);
    if n == 0 {
        return 0;
    }
    let models = &mut ws.models;
    // nobody writes to the text in this direction
    segments::encode(n, out, n - 1, &mut ws.space, |io| run(io, Models::new(models), text.cast_mut(), n))
}
/// Restores n bytes and writes nothing past the end. False when the input is damaged.
///
/// # Safety
/// `input` can be read SLACK bytes past its end, and `out` has n bytes.
pub unsafe fn decode(input: *const u8, size: usize, out: *mut u8, n: usize, ws: &mut Workspace) -> bool {
    if n == 0 {
        return size == 0;
    }
    segments::decode(input, size, true, &mut |_| (), |io| run(io, Models::new(&mut ws.models), out, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_what_they_stand_for() {
        for (n, row) in STEPS.0.iter().enumerate() {
            let rate = 1.0 / (n as f64 + 1.8);
            for (k, &step) in row.iter().enumerate() {
                let u = if k < 8 { k as f64 + 0.5 } else { k as f64 - 15.5 };
                let right = 32.0 * (((u.exp() + rate) / (1.0 - rate)).ln() - u);
                assert!((f64::from(step) - right.min(255.0)).abs() <= 0.5001, "{n} {k}: {step} instead of {right}");
            }
        }
        for k in 0..4096u32 {
            let p = (f64::from(k) + 0.5) / 4096.0;
            assert!((f64::from(logit(k << 20)) - 256.0 * (p / (1.0 - p)).ln()).abs() <= 0.5001, "{k}");
        }
    }
    /// The one that came most often but for the last one, told from counts that are never made smaller, is the one that a plain count says.
    #[test]
    fn who_came_most_often() {
        let (mut past, mut counts, mut x) = (Past::new(), [0f64; 256], 1u32);
        for _ in 0..20_000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            // some letters are frequent for a while
            let letter = (x >> 16) as usize % 7 + (x >> 24) as usize % 3 * 5 + past.today.leading_zeros() as usize / 16;
            if letter == past.letters[0] {
                continue;
            }
            past.add(letter, 1);
            counts.iter_mut().for_each(|c| *c *= 6.0 / 7.0);
            counts[letter] += 1.0;
            let best = (0..256).filter(|c| *c != letter).max_by(|a, b| counts[*a].total_cmp(&counts[*b])).unwrap();
            let ours = past.usual_letter();
            assert!(counts[ours] >= counts[best] * 0.9999, "{ours} instead of {best}");
        }
    }
}
