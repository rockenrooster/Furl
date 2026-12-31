//! Unpacks what Zstandard has packed (RFC 8878). ZPAQ archives of zpaqfranz have such data in them, next to a program that unpacks them hundreds of times as slowly.
//!
//! Dictionaries are not known here, and nobody looks at the checksum that may stand behind a frame: whoever calls has one of his own. Every number may be damaged. Whatever is not as the standard has it is an error.
use crate::base::pool::cancel_point;
use crate::base::{Buffer, SLACK, load};

const FRAME: [u8; 4] = 0xfd2f_b528u32.to_le_bytes();
/// No block has more in it, packed or not.
const BLOCK: usize = 128 << 10;
/// In front of whatever is read from its end there are at least so many bytes: the head of the frame and that of the block. `Back` counts on that.
const IN_FRONT: usize = 8;

/// Unpacks all frames that stand one behind the other. None if something is wrong, or if more comes out than `out` has room for. Returns how much it was.
pub fn unpack(mut data: &[u8], out: &mut Buffer<u8>) -> Option<usize> {
    let mut at = 0;
    while !data.is_empty() {
        let (magic, rest) = data.split_first_chunk::<4>()?;
        if *magic == FRAME {
            data = unpack_frame(data, out, &mut at)?;
        } else if u32::from_le_bytes(*magic) >> 4 == 0x0184_d2a5 {
            // somebody else's data
            let (size, rest) = rest.split_first_chunk::<4>()?;
            data = rest.get(u32::from_le_bytes(*size) as usize..)?;
        } else {
            return None;
        }
    }
    Some(at)
}
/// Returns what stands behind it.
fn unpack_frame<'a>(data: &'a [u8], out: &mut Buffer<u8>, at: &mut usize) -> Option<&'a [u8]> {
    let how = *data.get(4)?;
    let (is_single, has_sum) = (how & 0x20 != 0, how & 4 != 0);
    if how & 0x08 != 0 {
        return None; // for later versions
    }
    let window = usize::from(!is_single);
    let dictionary = [0, 1, 2, 4][usize::from(how & 3)];
    let size = [usize::from(is_single), 2, 4, 8][usize::from(how >> 6)];
    let head = 5 + window + dictionary + size;
    if data.get(5 + window..5 + window + dictionary)?.iter().any(|&b| b != 0) {
        return None;
    }
    let begin = *at;
    let mut coder = Box::<Coder>::default();
    let mut here = head;
    loop {
        cancel_point();
        let [a, b, c] = *data.get(here..)?.first_chunk()?;
        let head = u32::from_le_bytes([a, b, c, 0]);
        here += 3;
        let n = (head >> 3) as usize;
        if n > BLOCK {
            return None;
        }
        match head >> 1 & 3 {
            0 => {
                out.get_mut(*at..*at + n)?.copy_from_slice(data.get(here..here + n)?);
                *at += n;
                here += n;
            }
            1 => {
                out.get_mut(*at..*at + n)?.fill(*data.get(here)?);
                *at += n;
                here += 1;
            }
            2 => {
                coder.unpack_block(data.get(..here + n)?, here, out, begin, at)?;
                here += n;
            }
            _ => return None,
        }
        if head & 1 != 0 {
            break;
        }
    }
    if size != 0 {
        let mut whole = [0; 8];
        whole[..size].copy_from_slice(&data[head - size..head]);
        let whole = u64::from_le_bytes(whole) + if size == 2 { 256 } else { 0 };
        if whole != (*at - begin) as u64 {
            return None;
        }
    }
    data.get(here + if has_sum { 4 } else { 0 }..)
}

/// Bits that are read from the end of a stretch to its beginning.
#[derive(Clone, Copy)]
struct Back {
    begin: *const u8,
    /// How many are left. Below zero if somebody has read more than there are: then what he got means nothing.
    left: isize,
}
impl Back {
    /// The last byte has a 1 above the first bit. `range`: at least `IN_FRONT` bytes come before it.
    fn new(data: &[u8], range: core::ops::Range<usize>) -> Option<Self> {
        let all = data.get(range.clone())?;
        assert!(range.start >= IN_FRONT);
        let last = *all.last()?;
        (last != 0)
            .then(|| Self { begin: all.as_ptr(), left: all.len() as isize * 8 - 1 - last.leading_zeros() as isize })
    }
    /// The next 57 bits or more, from the uppermost one on.
    #[inline(always)]
    fn look(&self) -> u64 {
        let left = self.left.max(0);
        let end = (left + 7) >> 3;
        // `new()` has made sure that there are so many bytes in front
        let bits = unsafe { load::<u64>(self.begin.offset(end - 8)) };
        u64::from_le(bits) << (end * 8 - left)
    }
    #[inline(always)]
    fn take(&mut self, bits: u32) -> u32 {
        let x = top(self.look(), bits);
        self.left -= bits as isize;
        x
    }
}
/// The upper `n` bits, at most 32. None are 0.
#[inline(always)]
fn top(bits: u64, n: u32) -> u32 {
    (bits >> 1 >> (63 - n)) as u32
}

/// A state of the entropy coder for lengths and distances.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct State {
    /// What it stands for, with so many more bits.
    base: u32,
    more: u8,
    /// How the next one is found: `next` and so many bits.
    bits: u8,
    next: u16,
}
const MOST_STATES: usize = 512;
struct States {
    all: [State; MOST_STATES],
    /// How many bits their numbers have. None: there are no states yet.
    log: Option<u32>,
}
impl Default for States {
    fn default() -> Self {
        Self { all: [State::default(); MOST_STATES], log: None }
    }
}
/// What a symbol stands for: from which number on, and how many bits are to be added.
type Meaning = fn(usize) -> (u32, u8);
fn literals(code: usize) -> (u32, u8) {
    const MORE: [u8; 20] = [1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    match code.checked_sub(16) {
        None => (code as u32, 0),
        Some(k) => (16 + MORE[..k].iter().map(|b| 1 << b).sum::<u32>(), MORE[k]),
    }
}
fn matches(code: usize) -> (u32, u8) {
    const MORE: [u8; 21] = [1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    match code.checked_sub(32) {
        None => (code as u32 + 3, 0),
        Some(k) => (35 + MORE[..k].iter().map(|b| 1 << b).sum::<u32>(), MORE[k]),
    }
}
fn distances(code: usize) -> (u32, u8) {
    (1 << code, code as u8)
}
/// The three kinds of numbers in a sequence: how many symbols there are, the most states, what they mean, and how often each comes if nobody says it.
struct Lane {
    symbols: usize,
    log: u32,
    meaning: Meaning,
    usual: &'static [i16],
    usual_log: u32,
}
static LANES: [Lane; 3] = [
    Lane {
        symbols: 36,
        log: 9,
        meaning: literals,
        usual: &[
            4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1,
            -1,
        ],
        usual_log: 6,
    },
    Lane {
        symbols: 32,
        log: 8,
        meaning: distances,
        usual: &[1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1],
        usual_log: 5,
    },
    Lane {
        symbols: 53,
        log: 9,
        meaning: matches,
        usual: &[
            1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
        ],
        usual_log: 6,
    },
];
impl States {
    /// From how often each symbol comes, of 2^log. -1: hardly ever.
    fn fill(&mut self, counts: &[i16], log: u32, meaning: Meaning) -> Option<()> {
        self.log = None;
        let size = 1usize << log;
        let mut symbols = [0u8; MOST_STATES];
        let mut next = [0u32; 256];
        let mut high = size;
        for (symbol, &count) in counts.iter().enumerate() {
            next[symbol] = u32::from(count.unsigned_abs());
            if count == -1 {
                high = high.checked_sub(1)?;
                symbols[high] = symbol as u8;
            }
        }
        let (mut at, step) = (0, (size >> 1) + (size >> 3) + 3);
        for (symbol, &count) in counts.iter().enumerate() {
            for _ in 0..count.max(0) {
                if high == 0 {
                    return None;
                }
                symbols[at] = symbol as u8;
                loop {
                    at = (at + step) & (size - 1);
                    if at < high {
                        break;
                    }
                }
            }
        }
        if at != 0 {
            return None;
        }
        for (state, &symbol) in self.all[..size].iter_mut().zip(&symbols) {
            let n = &mut next[usize::from(symbol)];
            let bits = log.checked_sub(n.checked_ilog2()?)?;
            let (base, more) = meaning(symbol.into());
            *state = State { base, more, bits: bits as u8, next: ((*n << bits) - size as u32) as u16 };
            *n += 1;
        }
        self.log = Some(log);
        Some(())
    }
    /// The same symbol again and again.
    fn fill_with_one(&mut self, symbol: usize, meaning: Meaning) {
        let (base, more) = meaning(symbol);
        self.all[0] = State { base, more, bits: 0, next: 0 };
        self.log = Some(0);
    }
}
/// Reads how often each symbol comes. Returns the number of bits of a state, and how many bytes that has taken.
fn read_counts(data: &[u8], most_log: u32, counts: &mut Vec<i16>, most: usize) -> Option<(u32, usize)> {
    counts.clear();
    let mut at = 0; // in bits
    let look = |at: usize| {
        let mut four = [0; 4];
        let rest = data.get(at / 8..).unwrap_or_default();
        let n = rest.len().min(4);
        four[..n].copy_from_slice(&rest[..n]);
        u32::from_le_bytes(four) >> (at % 8)
    };
    let log = (look(at) & 15) + 5;
    at += 4;
    if log > most_log {
        return None;
    }
    let mut left = 1i32 << log;
    while left > 0 {
        if counts.len() >= most {
            return None;
        }
        // from 0 to left + 1. The smaller ones take a bit less
        let bits = (left + 1).ilog2() + 1;
        let fewer = (1i32 << bits) - 1 - (left + 1);
        let low = (look(at) & ((1 << (bits - 1)) - 1)) as i32;
        let count = if low < fewer {
            at += bits as usize - 1;
            low
        } else {
            let all = (look(at) & ((1 << bits) - 1)) as i32;
            at += bits as usize;
            if all < 1 << (bits - 1) { all } else { all - fewer }
        } - 1;
        left -= count.abs();
        counts.push(count as i16);
        if count == 0 {
            loop {
                let zeros = look(at) & 3;
                at += 2;
                counts.extend((0..zeros).map(|_| 0));
                if zeros != 3 {
                    break;
                }
                if counts.len() > most {
                    return None;
                }
            }
        }
    }
    let bytes = at.div_ceil(8);
    (left == 0 && counts.len() <= most && bytes <= data.len()).then_some((log, bytes))
}

/// A byte and how many bits it takes, by the next bits.
#[derive(Clone, Copy, Default)]
struct Letter {
    byte: u8,
    bits: u8,
}
const MOST_LETTERS: u32 = 11;

struct Coder {
    letters: [Letter; 1 << MOST_LETTERS],
    /// How many bits of the input tell a letter. 0: there are no letters yet.
    log: u32,
    lanes: [States; 3],
    /// The last three distances.
    before: [u32; 3],
    counts: Vec<i16>,
    literals: Vec<u8>,
}
impl Default for Coder {
    fn default() -> Self {
        Self {
            letters: [Letter::default(); 1 << MOST_LETTERS],
            log: 0,
            lanes: Default::default(),
            before: [1, 4, 8],
            counts: Vec::with_capacity(256),
            literals: Vec::with_capacity(BLOCK + SLACK),
        }
    }
}
impl Coder {
    /// `data` ends where the block does, which begins at `here`. `begin`: where the content of the frame begins in `out`.
    fn unpack_block(
        &mut self, data: &[u8], mut here: usize, out: &mut Buffer<u8>, begin: usize, at: &mut usize,
    ) -> Option<()> {
        here += self.read_literals(data, here)?;
        let b = |k: usize| data.get(here + k).copied().map(usize::from);
        let (count, head) = match b(0)? {
            0 => {
                return if here + 1 == data.len() { self.finish(out, at, 0) } else { None };
            }
            n @ 1..128 => (n, 1),
            n @ 128..255 => ((n - 128 << 8) + b(1)?, 2),
            _ => (b(1)? + (b(2)? << 8) + 0x7f00, 3),
        };
        let modes = b(head)?;
        here += head + 1;
        if modes & 3 != 0 {
            return None;
        }
        for (k, lane) in LANES.iter().enumerate() {
            let states = &mut self.lanes[k];
            match modes >> (6 - 2 * k) & 3 {
                0 => states.fill(lane.usual, lane.usual_log, lane.meaning)?,
                1 => {
                    let symbol = usize::from(*data.get(here)?);
                    if symbol >= lane.symbols {
                        return None;
                    }
                    states.fill_with_one(symbol, lane.meaning);
                    here += 1;
                }
                2 => {
                    let (log, bytes) = read_counts(data.get(here..)?, lane.log, &mut self.counts, lane.symbols)?;
                    states.fill(&self.counts, log, lane.meaning)?;
                    here += bytes;
                }
                _ => _ = states.log?,
            }
        }
        let bits = Back::new(data, here..data.len())?;
        let used = self.copy(bits, count, out, begin, at)?;
        self.finish(out, at, used)
    }
    /// The literals behind the last sequence.
    fn finish(&self, out: &mut Buffer<u8>, at: &mut usize, used: usize) -> Option<()> {
        let rest = &self.literals[used..];
        out.get_mut(*at..*at + rest.len())?.copy_from_slice(rest);
        *at += rest.len();
        Some(())
    }

    /// Goes through the sequences: some literals, and then a copy of what has come before. Returns how many literals that has taken.
    fn copy(
        &mut self, mut bits: Back, count: usize, out: &mut Buffer<u8>, begin: usize, at: &mut usize,
    ) -> Option<usize> {
        let [lengths, distances, matches] = &self.lanes;
        let mut state = [0u32; 3];
        for (state, lane) in state.iter_mut().zip([lengths, distances, matches]) {
            *state = bits.take(lane.log?);
        }
        let [mut l, mut d, mut m] = state.map(|x| x as usize);
        let [mut first, mut second, mut third] = self.before;
        let (mut used, mut to, end) = (0, *at, out.len());
        let block = to;
        for left in (0..count).rev() {
            // their numbers never have more bits than there are states
            let (length, distance, matched) =
                (lengths.all[l % MOST_STATES], distances.all[d % MOST_STATES], matches.all[m % MOST_STATES]);
            let some = bits.look();
            let x = distance.base.wrapping_add(top(some, distance.more.into()));
            bits.left -= isize::from(distance.more);
            let some = bits.look();
            let size = (matched.base + top(some, matched.more.into())) as usize;
            let some = some << matched.more;
            let n = (length.base + top(some, length.more.into())) as usize;
            bits.left -= isize::from(matched.more) + isize::from(length.more);
            if left != 0 {
                let some = bits.look();
                l = usize::from(length.next) + top(some, length.bits.into()) as usize;
                let some = some << length.bits;
                m = usize::from(matched.next) + top(some, matched.bits.into()) as usize;
                let some = some << matched.bits;
                d = usize::from(distance.next) + top(some, distance.bits.into()) as usize;
                bits.left -= isize::from(length.bits) + isize::from(matched.bits) + isize::from(distance.bits);
            }
            if bits.left < 0 {
                return None;
            }
            // 1 to 3 stand for the last distances. Without literals the last one would only make the copy before longer, so then they mean something else.
            if x > 3 {
                (first, second, third) = (x - 3, first, second);
            } else {
                match x + u32::from(n == 0) {
                    1 => {}
                    2 => (first, second) = (second, first),
                    3 => (first, second, third) = (third, first, second),
                    _ => (first, second, third) = (first.wrapping_sub(1), first, second),
                }
            }
            let from = first as usize;
            let after = to + n;
            if from == 0 || n > self.literals.len() - used || after + size > end || from > after - begin {
                return None;
            }
            // Literals have SLACK bytes behind them, and so has the output.
            unsafe {
                let (all, some) = (out.as_mut_ptr(), self.literals.as_ptr().add(used));
                copy_some(some, all.add(to), n);
                copy_before(all.add(after), from, size);
            }
            used += n;
            to = after + size;
            if to - block > BLOCK {
                return None;
            }
        }
        if bits.left != 0 {
            return None;
        }
        self.before = [first, second, third];
        *at = to;
        Some(used)
    }

    /// Returns how many bytes that has taken.
    fn read_literals(&mut self, data: &[u8], here: usize) -> Option<usize> {
        let b = |k: usize| data.get(here + k).copied().map_or(0, usize::from);
        let (kind, form) = (b(0) & 3, b(0) >> 2 & 3);
        let whole = b(0) | b(1) << 8 | b(2) << 16 | b(3) << 24 | b(4) << 32;
        self.literals.clear();
        if kind < 2 {
            let (size, head) = match form {
                1 => (whole >> 4 & 0xfff, 2),
                3 => (whole >> 4 & 0xf_ffff, 3),
                _ => (whole >> 3 & 0x1f, 1),
            };
            if size > BLOCK {
                return None;
            }
            let bytes = if kind == 0 { size } else { 1 };
            let some = data.get(here + head..)?.get(..bytes)?;
            if kind == 0 {
                self.literals.extend_from_slice(some);
            } else {
                self.literals.resize(size, some[0]);
            }
            return Some(head + bytes);
        }
        let (bits, head) = [(10, 3), (10, 3), (14, 4), (18, 5)][form];
        let mask = (1 << bits) - 1;
        let (size, packed) = (whole >> 4 & mask, whole >> (4 + bits) & mask);
        if size > BLOCK {
            return None;
        }
        let end = here + head + packed;
        let data = data.get(..end)?;
        let mut from = here + head;
        if kind == 2 {
            from += self.read_letters(data, from)?;
        } else if self.log == 0 {
            return None;
        }
        self.literals.resize(size, 0);
        if form == 0 {
            self.unpack_letters([Back::new(data, from..end)?], size)?;
        } else {
            let sizes = data.get(from..)?.first_chunk::<6>()?;
            let [a, b, c] = [0, 2, 4].map(|k| usize::from(u16::from_le_bytes([sizes[k], sizes[k + 1]])));
            from += 6;
            let ends = [from + a, from + a + b, from + a + b + c];
            if ends[2] > end || size < 6 {
                return None;
            }
            let four = [from..ends[0], ends[0]..ends[1], ends[1]..ends[2], ends[2]..end];
            let mut all = [Back { begin: core::ptr::null(), left: 0 }; 4];
            for (to, range) in all.iter_mut().zip(four) {
                *to = Back::new(data, range)?;
            }
            self.unpack_letters(all, size.div_ceil(4))?;
        }
        Some(end - here)
    }
    /// How many bits each letter has. Returns how many bytes that takes.
    fn read_letters(&mut self, data: &[u8], here: usize) -> Option<usize> {
        self.log = 0;
        let head = usize::from(*data.get(here)?);
        let mut weights = [0u8; 256];
        let mut n = 0;
        let bytes = if head >= 128 {
            n = head - 127;
            let some = data.get(here + 1..)?.get(..n.div_ceil(2))?;
            for (i, w) in weights[..n].iter_mut().enumerate() {
                *w = some[i / 2] >> (4 * (1 - i % 2)) & 15;
            }
            some.len()
        } else {
            let all = here + 1..here + 1 + head;
            let (log, used) = read_counts(data.get(all.clone())?, 6, &mut self.counts, 13)?;
            let mut states = States::default();
            states.fill(&self.counts, log, |symbol| (symbol as u32, 0))?;
            let mut bits = Back::new(data, all.start + used..all.end)?;
            // two take turns
            let mut both = [bits.take(log), bits.take(log)];
            let mut turn = 0;
            loop {
                let state = states.all[both[turn] as usize % MOST_STATES];
                *weights[..255].get_mut(n)? = state.base as u8;
                n += 1;
                both[turn] = u32::from(state.next) + bits.take(state.bits.into());
                turn = 1 - turn;
                if bits.left < 0 {
                    *weights[..255].get_mut(n)? = states.all[both[turn] as usize % MOST_STATES].base as u8;
                    n += 1;
                    break;
                }
            }
            head
        };
        // The last one makes the sum a power of two.
        let sum: u32 = weights[..n].iter().map(|&w| 1u32 << w >> 1).sum();
        let log = sum.checked_ilog2()? + 1;
        let rest = (1 << log) - sum;
        if log > MOST_LETTERS || !rest.is_power_of_two() || weights[..n].iter().any(|&w| u32::from(w) > log) {
            return None;
        }
        weights[n] = rest.ilog2() as u8 + 1;
        let mut to = 0;
        for weight in 1..=log {
            for (byte, _) in weights[..=n].iter().enumerate().filter(|(_, w)| u32::from(**w) == weight) {
                let letter = Letter { byte: byte as u8, bits: (log + 1 - weight) as u8 };
                let some = 1 << (weight - 1);
                self.letters[to..to + some].fill(letter);
                to += some;
            }
        }
        self.log = log;
        Some(1 + bytes)
    }
    /// Each of `N` streams has so many letters, but the last one, which has the rest.
    fn unpack_letters<const N: usize>(&mut self, mut all: [Back; N], each: usize) -> Option<()> {
        let shift = 64 - self.log;
        let letters = &self.letters;
        let last = self.literals.len().checked_sub(each * (N - 1))?;
        let to = self.literals.as_mut_ptr();
        /// So many letters fit into what `look()` returns.
        const AT_ONCE: usize = 57 / MOST_LETTERS as usize;
        let mut done = 0;
        while done + AT_ONCE <= last {
            for (k, bits) in all.iter_mut().enumerate() {
                let mut some = bits.look();
                for i in 0..AT_ONCE {
                    let letter = letters[(some >> shift) as usize % (1 << MOST_LETTERS)];
                    some <<= letter.bits;
                    bits.left -= isize::from(letter.bits);
                    // the streams before the last one have at least as many
                    unsafe { *to.add(k * each + done + i) = letter.byte };
                }
            }
            done += AT_ONCE;
        }
        for (k, bits) in all.iter_mut().enumerate() {
            for i in done..if k == N - 1 { last } else { each } {
                let letter = letters[(bits.look() >> shift) as usize % (1 << MOST_LETTERS)];
                bits.left -= isize::from(letter.bits);
                self.literals[k * each + i] = letter.byte;
            }
        }
        all.iter().all(|bits| bits.left == 0).then_some(())
    }
}

/// Copies up to 15 bytes more, which nobody needs.
#[inline(always)]
unsafe fn copy_some(from: *const u8, to: *mut u8, n: usize) {
    let mut i = 0;
    loop {
        to.add(i).cast::<[u8; 16]>().write_unaligned(load(from.add(i)));
        i += 16;
        if i >= n {
            break;
        }
    }
}
/// The same for what lies `distance` bytes before it, and may reach into the copy itself.
#[inline(always)]
unsafe fn copy_before(to: *mut u8, distance: usize, n: usize) {
    if distance >= 16 {
        return copy_some(to.sub(distance), to, n);
    }
    for i in 0..n {
        *to.add(i) = *to.add(i).sub(distance);
    }
}
