//! The model of a ZPAQ block foretells each bit of its data.
//!
//! It consists of up to 255 parts. Each of them says how likely a 1 comes next, by what it has seen in a context, or by what the parts before it say; the last one counts. The archive says which parts
//! there are and how large they are, and its program finds the contexts after every byte. Ported from libzpaq by Matt Mahoney, which is in the public domain.
//!
//! What parts say are logarithms of odds, in steps of a 64th and from -2048 to 2047: `squash()` makes probabilities of them, and `stretch()` goes the other way.
use super::machine::{Machine, Ring};
use super::tables::{first_guess, next_state, squash, step, stretch};
use crate::base::simd::{_MM_HINT_T0, _mm_prefetch};
use crate::base::{Fault, Plain, Res, heap};

/// What a block says about its model.
#[derive(Clone, Default, Debug)]
pub struct Plan {
    /// How large the memories of the program for contexts are, and those of the program that undoes what was done to the data. As powers of two.
    pub h: u8,
    pub m: u8,
    pub after_h: u8,
    pub after_m: u8,
    pub parts: Vec<Kind>,
    /// The program that finds contexts.
    pub finder: Vec<u8>,
}
/// A part and its settings. `bits`: how large it is, as a power of two. Others are named by their numbers, and always come before it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Always says the same.
    Constant { says: u8 },
    /// Remembers for every context how likely a 1 is.
    Direct { bits: u8, limit: u8 },
    /// Remembers what came last in a context, and how likely a 1 is after that.
    Indirect { bits: u8 },
    /// Looks for the last place with the same context, and expects what came there.
    Match { bits: u8, buffer: u8 },
    /// The average of two others.
    Average { of: [u8; 2], weight: u8 },
    /// The same with weights that are learnt.
    Pair { bits: u8, of: [u8; 2], rate: u8, mask: u8 },
    /// Of several, one behind the other.
    Mix { bits: u8, first: u8, count: u8, rate: u8, mask: u8 },
    /// Corrects another one by what came last in a context.
    Refined { bits: u8, of: u8 },
    /// Corrects another one by what has come of it in a context so far.
    Corrected { bits: u8, of: u8, start: u8, limit: u8 },
}
/// The largest hash tables that the format allows.
const MOST_ROWS: u8 = 26;
impl Kind {
    /// Reads one. `number`: how many there are before it.
    pub fn read(number: u8, mut next: impl FnMut() -> Res<u8>) -> Res<Self> {
        let kind = match next()? {
            1 => Self::Constant { says: next()? },
            2 => Self::Direct { bits: next()?, limit: next()? },
            3 => Self::Indirect { bits: next()? },
            4 => Self::Match { bits: next()?, buffer: next()? },
            5 => Self::Average { of: [next()?, next()?], weight: next()? },
            6 => Self::Pair { bits: next()?, of: [next()?, next()?], rate: next()?, mask: next()? },
            7 => Self::Mix { bits: next()?, first: next()?, count: next()?, rate: next()?, mask: next()? },
            8 => Self::Refined { bits: next()?, of: next()? },
            9 => Self::Corrected { bits: next()?, of: next()?, start: next()?, limit: next()? },
            _ => return Err(Fault::Damaged),
        };
        let is_fine = match kind {
            Self::Constant { .. } => true,
            Self::Direct { bits, .. } => bits <= 32,
            Self::Indirect { bits } => bits <= MOST_ROWS,
            Self::Match { bits, buffer } => bits <= 32 && buffer <= 32,
            Self::Average { of, .. } => of.iter().all(|&x| x < number),
            Self::Pair { bits, of, .. } => bits <= 32 && of.iter().all(|&x| x < number),
            Self::Mix { bits, first, count, .. } => {
                bits <= 32 && first < number && count >= 1 && count <= number - first
            }
            Self::Refined { bits, of } => bits <= MOST_ROWS && of < number,
            Self::Corrected { bits, of, start, limit } => {
                bits <= 32 && of < number && u32::from(start) <= u32::from(limit) * 4
            }
        };
        if is_fine { Ok(kind) } else { Err(Fault::Damaged) }
    }
    /// In bytes.
    fn memory(self) -> u64 {
        let size = |bits: u8| 1u64 << bits;
        match self {
            Self::Constant { .. } | Self::Average { .. } => 0,
            Self::Direct { bits, .. } => 4 * size(bits),
            Self::Indirect { bits } => 64 * size(bits) + 1024,
            Self::Match { bits, buffer } => 4 * size(bits) + size(buffer),
            Self::Pair { bits, .. } => 2 * size(bits),
            Self::Mix { bits, count, .. } => size_of::<Eight>() as u64 * size(bits) * u64::from(count).div_ceil(8),
            Self::Refined { bits, .. } => 64 * size(bits) + 2048,
            Self::Corrected { bits, .. } => 128 * size(bits),
        }
    }
}
impl Plan {
    /// How much memory it takes to unpack such a block, in bytes.
    pub fn memory(&self) -> u64 {
        let parts: u64 = self.parts.iter().map(|x| x.memory()).sum();
        let programs = Machine::memory(self.after_h, self.after_m);
        parts + programs + if self.parts.is_empty() { 0 } else { Machine::memory(self.h, self.m) }
    }
}

/// Four rows of a hash table, which are fetched together. The first byte of a row tells by which context it is, and the others are histories: what came after each beginning of half a byte.
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Rows([[u8; 16]; 4]);
unsafe impl Plain for Rows {}
struct Histories {
    all: Ring<Rows>,
    /// Which of the bits of a context tell it from others that lie in the same place.
    shift: u8,
    /// Where the row for this context lies in the table, in bytes.
    row: u32,
    /// The history that has been asked for: where it lies, and what it is.
    at: u32,
    state: u8,
}
impl Histories {
    fn new(bits: u8) -> Self {
        Self { all: Ring::new(bits), shift: bits + 2, row: 0, at: 0, state: 0 }
    }
    /// Tells the processor that somebody is going to look for this context.
    #[inline(always)]
    fn fetch(&self, context: u32) {
        self.all.fetch(context >> 2);
    }
    /// Looks for a context at the beginning of half a byte. If it has no row yet it gets the one of three that has seen the least.
    #[inline(always)]
    fn find(&mut self, context: u32) {
        let (line, first) = (self.all.place(context >> 2), context as usize % 4);
        let sign = (context >> self.shift) as u8;
        let Rows(rows) = &mut self.all[line];
        let three = [first, first ^ 1, first ^ 2];
        let there = three.iter().copied().find(|&k| rows[k][0] == sign);
        let row = there.unwrap_or_else(|| {
            let [a, b, c] = three.map(|k| rows[k][1]);
            let k = three[if a <= b && a <= c {
                0
            } else if b < c {
                1
            } else {
                2
            }];
            rows[k] = [0; 16];
            rows[k][0] = sign;
            k
        });
        self.row = line << 6 | (row as u32) << 4;
    }
    /// The table as bytes. `row` and what is below 16 lead to one of them.
    #[inline(always)]
    fn byte(&mut self, at: u32) -> &mut u8 {
        let all = self.all.all_mut().as_flattened_rows();
        debug_assert!((at as usize) < all.len());
        unsafe { all.get_unchecked_mut(at as usize) }
    }
    #[inline(always)]
    fn look(&mut self, place: u32) -> usize {
        self.at = self.row | place & 15;
        self.state = *self.byte(self.at);
        usize::from(self.state)
    }
    #[inline(always)]
    fn learn(&mut self, bit: u32) {
        let next = next_state(self.state, bit);
        *self.byte(self.at) = next;
    }
}
trait Flat {
    fn as_flattened_rows(&mut self) -> &mut [u8];
}
impl Flat for [Rows] {
    #[inline(always)]
    fn as_flattened_rows(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.as_mut_ptr().cast(), size_of_val(self)) }
    }
}

/// Probabilities of 22 bits, and how often each has learnt in the 10 bits below. `from`: what they are to begin with, which stands for 0, so that nobody has to go through all of them first.
#[inline(always)]
fn learn(cell: &mut u32, from: u32, limit: u32, bit: u32) {
    let there = *cell ^ from;
    let count = there & 0x3ff;
    let error = (bit * 32767) as i32 - (there >> 17) as i32;
    let change = (error.wrapping_mul(step(count)) & -1024) as u32;
    let next = there.wrapping_add(change).wrapping_add(u32::from(count < limit));
    *cell = next ^ from;
}
/// Weights have 20 bits.
#[inline(always)]
fn weight(x: i32) -> i32 {
    x.clamp(-(1 << 19), (1 << 19) - 1)
}
#[inline(always)]
fn stretched(x: i32) -> i32 {
    x.clamp(-2048, 2047)
}
const HALF: u32 = 0x8000_0000;

enum Part {
    Constant,
    Direct { cells: Ring<u32>, limit: u32, at: u32 },
    Indirect { seen: Histories, map: Box<[u32; 256]> },
    Match { last: Ring<u32>, buffer: Ring<u8>, mask: u32, context: u32, at: u32, distance: u32, length: u32, bit: u32 },
    Average { of: [u8; 2], weight: i32 },
    Pair { weights: Ring<u16>, of: [u8; 2], rate: i32, mask: u32, at: u32 },
    Mix { weights: Vec<Eight>, contexts: u32, first: u8, count: u8, eights: u8, rate: i32, mask: u32, at: usize },
    Refined { seen: Histories, of: u8, weights: Box<[[i32; 2]; 256]> },
    Corrected { cells: Ring<u32>, of: u8, start: u32, limit: u32, at: u32 },
}
/// The weights of a mix for one context, and what they belong to, come in eights. What is more than there are inputs has the weight 0 and never learns.
#[derive(Clone, Copy)]
#[repr(align(32))]
struct Eight([i32; 8]);
unsafe impl Plain for Eight {}
/// So many are in the last eight of them: -1 for each of these, and 0 for the others.
static IS_INPUT: [[i32; 8]; 8] = {
    let (mut all, mut n) = ([[-1; 8]; 8], 1);
    while n < 8 {
        let mut i = n;
        while i < 8 {
            all[n][i] = 0;
            i += 1;
        }
        n += 1;
    }
    all
};
/// What a `Corrected` part says of each of 32 steps before it has seen anything.
#[inline(always)]
fn as_it_is(step: u32, start: u32) -> u32 {
    (squash((step % 32) as i32 * 64 - 992) as u32) << 17 | start
}

pub struct Model {
    parts: Vec<Part>,
    /// Those that look for something in large tables at every half of a byte, and those that do so for every bit. Whoever does not say so early waits for the memory most of the time.
    halves: Vec<u8>,
    bits_of: Vec<u8>,
    /// What each of them says, and what it has said about the bit before. They take turns. Somebody may read eight at a time from any of them on.
    voices: [[i32; 256 + 8]; 2],
    turn: usize,
    contexts: [u32; 256],
    finder: Machine,
    /// The bits of this byte so far, with a 1 in front.
    bits: u32,
    /// The same, so that the bits of each half of a byte lie side by side in a table.
    place: u32,
    /// How likely the next bit is a 1, of 65536.
    pub next: u32,
}
impl Model {
    pub fn new(plan: &Plan) -> Res<Self> {
        let mut says = [0; 256 + 8];
        let mut parts = Vec::with_capacity(plan.parts.len());
        for (i, kind) in plan.parts.iter().enumerate() {
            parts.push(match *kind {
                Kind::Constant { says: x } => {
                    says[i] = (i32::from(x) - 128) * 4;
                    Part::Constant
                }
                Kind::Direct { bits, limit } => {
                    Part::Direct { cells: Ring::new(bits), limit: u32::from(limit) * 4, at: 0 }
                }
                Kind::Indirect { bits } => Part::Indirect {
                    seen: Histories::new(bits),
                    map: Box::new(core::array::from_fn(|state| first_guess(state as u8))),
                },
                Kind::Match { bits, buffer } => {
                    let mut all = Ring::<u8>::new(buffer);
                    all[0] = 1;
                    let mask = (all.all().len() - 1) as u32;
                    let last = Ring::new(bits);
                    Part::Match { last, buffer: all, mask, context: 0, at: 0, distance: 0, length: 0, bit: 0 }
                }
                Kind::Average { of, weight } => Part::Average { of, weight: weight.into() },
                Kind::Pair { bits, of, rate, mask } => {
                    let mut weights = Ring::new(bits);
                    weights.all_mut().fill(1 << 15);
                    Part::Pair { weights, of, rate: rate.into(), mask: mask.into(), at: 0 }
                }
                Kind::Mix { bits, first, count, rate, mask } => {
                    let eights = usize::from(count).div_ceil(8);
                    let mut weights = heap::zeros::<Eight>((1usize << bits) * eights);
                    let from = (1 << 16) / i32::from(count);
                    for row in weights.chunks_exact_mut(eights) {
                        row.iter_mut().for_each(|x| x.0 = [from; 8]);
                        let last = &mut row[eights - 1].0;
                        last.iter_mut().zip(&IS_INPUT[usize::from(count % 8)]).for_each(|(x, is)| *x &= is);
                    }
                    Part::Mix {
                        weights,
                        contexts: ((1u64 << bits) - 1) as u32,
                        first,
                        count,
                        eights: eights as u8,
                        rate: rate.into(),
                        mask: mask.into(),
                        at: 0,
                    }
                }
                Kind::Refined { bits, of } => Part::Refined {
                    seen: Histories::new(bits),
                    of,
                    weights: Box::new(core::array::from_fn(|state| {
                        [1 << 15, weight(stretch(first_guess(state as u8) >> 8) * 1024)]
                    })),
                },
                Kind::Corrected { bits, of, start, limit } => {
                    let cells = Ring::new(bits.checked_add(5).filter(|&b| b <= 32).ok_or(Fault::NoMemory)?);
                    Part::Corrected { cells, of, start: start.into(), limit: u32::from(limit) * 4, at: 0 }
                }
            });
        }
        let finder = Machine::new(&plan.finder, plan.h, plan.m)?;
        let numbers = |is_one: fn(&Kind) -> bool| {
            (0..=255u8).zip(&plan.parts).filter(|(_, kind)| is_one(kind)).map(|(i, _)| i).collect()
        };
        // what fits into the nearest cache is there anyway
        let halves = numbers(|kind| match kind {
            Kind::Direct { bits, .. } | Kind::Match { bits, .. } => *bits > 13,
            Kind::Indirect { bits } | Kind::Refined { bits, .. } => *bits > 9,
            _ => false,
        });
        let bits_of = numbers(|kind| match kind {
            Kind::Mix { bits, count, .. } => u64::from(*count) << bits > 1 << 13,
            Kind::Corrected { bits, .. } => *bits > 8,
            _ => false,
        });
        let contexts = [0; 256];
        let voices = [says; 2];
        let mut all = Self { parts, halves, bits_of, voices, turn: 0, contexts, finder, bits: 1, place: 1, next: 0 };
        all.go_on::<false>(0);
        Ok(all)
    }

    /// Before the first bit of a byte, and as soon as it is nearly clear how its second half begins: `half` are the bits that all contexts are going to have in front then.
    #[inline(always)]
    fn fetch_rows(&self, half: u32) {
        for &i in &self.halves {
            let context = self.contexts[usize::from(i)];
            match &self.parts[usize::from(i)] {
                Part::Direct { cells, .. } => {
                    cells.fetch(context ^ if half == 1 { 1 } else { half >> 1 << 5 | (half & 1) << 4 | 1 });
                }
                Part::Indirect { seen, .. } | Part::Refined { seen, .. } => seen.fetch(context.wrapping_add(16 * half)),
                Part::Match { last, .. } if half == 1 => last.fetch(context),
                _ => {}
            }
        }
    }

    /// The next bit was this one. Learns that, and says how likely the one behind it is a 1.
    #[inline]
    pub fn learn(&mut self, bit: u32) -> Res {
        self.bits = self.bits * 2 + bit;
        self.place = match self.bits {
            256.. => {
                self.finder.find(self.bits - 256)?;
                self.bits = 1;
                for (i, x) in self.contexts.iter_mut().enumerate().take(self.parts.len()) {
                    *x = self.finder.h[i as u32];
                }
                1
            }
            16..32 => (self.place & 0xf) << 5 | bit << 4 | 1,
            _ => self.place & 0x1f0 | (self.place & 0xf) * 2 + bit & 0xf,
        };
        self.turn = 1 - self.turn;
        self.go_on::<true>(bit);
        Ok(())
    }
    /// Every part learns what the last bit was, if there was one, and says something about the next one.
    #[inline(always)]
    fn go_on<const LEARN: bool>(&mut self, bit: u32) {
        let (bits, place) = (self.bits, self.place);
        if bits == 1 {
            self.fetch_rows(1);
        } else if bits & 0xf8 == 8 {
            // one of two, and by the time that everybody else has said something it is there
            self.fetch_rows(2 * bits);
            self.fetch_rows(2 * bits + 1);
        }
        let Self { parts, bits_of, voices: [one, two], turn, contexts, .. } = self;
        let (says, said) = if *turn == 0 { (one, two) } else { (two, one) };
        for &i in &*bits_of {
            let context = contexts[usize::from(i)];
            match &parts[usize::from(i)] {
                Part::Mix { weights, contexts, eights, mask, .. } => {
                    let row = (context.wrapping_add(bits & mask) & contexts) as usize * usize::from(*eights);
                    let row = weights[row..row + usize::from(*eights)].as_ptr();
                    for k in (0..*eights).step_by(2) {
                        unsafe { _mm_prefetch::<_MM_HINT_T0>(row.add(k.into()).cast()) };
                    }
                }
                Part::Corrected { cells, .. } => {
                    let row = context.wrapping_add(bits).wrapping_mul(32);
                    cells.fetch(row);
                    cells.fetch(row + 16);
                }
                _ => {}
            }
        }
        // a new half of a byte
        let is_new = bits == 1 || bits & 0xf0 == 16;
        let wanted = (bit * 32767) as i32;
        let mut last = 0;
        for (i, part) in parts.iter_mut().enumerate() {
            let i = i % 256;
            let context = contexts[i];
            last = match part {
                Part::Constant => says[i],
                Part::Direct { cells, limit, at } => {
                    if LEARN {
                        learn(&mut cells[*at], HALF, *limit, bit);
                    }
                    *at = context ^ place;
                    stretch((cells[*at] ^ HALF) >> 17)
                }
                Part::Indirect { seen, map } => {
                    if LEARN {
                        let cell = &mut map[usize::from(seen.state)];
                        *cell = cell.wrapping_add(((wanted - (*cell >> 8) as i32) >> 2) as u32);
                        seen.learn(bit);
                    }
                    if is_new {
                        seen.find(context.wrapping_add(16 * bits));
                    }
                    stretch(map[seen.look(place)] >> 8)
                }
                Part::Match { last, buffer, mask, context: before, at, distance, length, bit: expected } => {
                    if LEARN {
                        if *expected != bit {
                            *length = 0;
                        }
                        let byte = &mut buffer[*at];
                        *byte = byte.wrapping_mul(2).wrapping_add(bit as u8);
                        if bits == 1 {
                            *at = at.wrapping_add(1) & *mask;
                            let place = &mut last[*before];
                            if *length == 0 {
                                *distance = at.wrapping_sub(*place);
                                if *distance & *mask != 0 {
                                    let same = |k: u32| {
                                        let there = at.wrapping_sub(k + 1);
                                        buffer[there] == buffer[there.wrapping_sub(*distance)]
                                    };
                                    *length = (0..255).find(|&k| !same(k)).unwrap_or(255);
                                }
                            } else {
                                *length = (*length + 1).min(255);
                            }
                            *place = *at;
                        }
                    }
                    if bits == 1 {
                        *before = context;
                    }
                    if *length == 0 {
                        0
                    } else {
                        // how many bits of this byte there are already
                        let there = bits.ilog2();
                        *expected = u32::from(buffer[at.wrapping_sub(*distance)]) >> (7 - there) & 1;
                        let sure = 2048 / *length as i32;
                        stretch((if *expected == 1 { -sure } else { sure }) as u32 & 32767)
                    }
                }
                Part::Average { of: [j, k], weight } => {
                    (says[usize::from(*j)] * *weight + says[usize::from(*k)] * (256 - *weight)) >> 8
                }
                Part::Pair { weights, of: [j, k], rate, mask, at } => {
                    let (j, k) = (usize::from(*j), usize::from(*k));
                    if LEARN {
                        let error = ((wanted - squash(said[i])) * *rate) >> 5;
                        let w = &mut weights[*at];
                        *w = (i32::from(*w) + ((error * (said[j] - said[k]) + (1 << 12)) >> 13)).clamp(0, 65535) as u16;
                    }
                    *at = context.wrapping_add(bits & *mask);
                    let w = i32::from(weights[*at]);
                    (says[j] * w + says[k] * (65536 - w)) >> 16
                }
                Part::Mix { weights, contexts, first, count, eights, rate, mask, at } => {
                    let (first, eights) = (usize::from(*first), usize::from(*eights));
                    if LEARN {
                        let error = ((wanted - squash(said[i])) * *rate) >> 4;
                        let inputs = said[first..].as_chunks::<8>().0;
                        let row = &mut weights[*at..*at + eights];
                        for (n, (w, x)) in row.iter_mut().zip(inputs).enumerate() {
                            let is_input = &IS_INPUT[if n == eights - 1 { usize::from(*count % 8) } else { 0 }];
                            for k in 0..8 {
                                let by = error.wrapping_mul(x[k]).wrapping_add(1 << 12) >> 13;
                                w.0[k] = weight(w.0[k] + (by & is_input[k]));
                            }
                        }
                    }
                    *at = (context.wrapping_add(bits & *mask) & *contexts) as usize * eights;
                    let inputs = says[first..].as_chunks::<8>().0;
                    let mut sums = [0i32; 8];
                    for (w, x) in weights[*at..*at + eights].iter().zip(inputs) {
                        for k in 0..8 {
                            sums[k] = sums[k].wrapping_add((w.0[k] >> 8).wrapping_mul(x[k]));
                        }
                    }
                    stretched(sums.iter().fold(0, |sum: i32, x| sum.wrapping_add(*x)) >> 8)
                }
                Part::Refined { seen, of, weights } => {
                    let of = usize::from(*of);
                    if LEARN {
                        let error = wanted - squash(said[i]);
                        let [w, add] = &mut weights[usize::from(seen.state)];
                        *w = weight(*w + ((error * said[of] + (1 << 12)) >> 13));
                        *add = weight(*add + ((error + 16) >> 5));
                        seen.learn(bit);
                    }
                    if is_new {
                        seen.find(context.wrapping_add(16 * bits));
                    }
                    let [w, add] = weights[seen.look(place)];
                    stretched((w * says[of] + add * 64) >> 16)
                }
                Part::Corrected { cells, of, start, limit, at } => {
                    if LEARN {
                        learn(&mut cells[*at], as_it_is(*at, *start), *limit, bit);
                    }
                    let x = (says[usize::from(*of)] + 992).clamp(0, 1983) as u32;
                    let (step, part) = (x >> 6, x & 63);
                    *at = context.wrapping_add(bits).wrapping_mul(32).wrapping_add(step);
                    let [low, high] = [0, 1].map(|k| (cells[*at + k] ^ as_it_is(step + k, *start)) >> 10);
                    // the nearer one learns
                    *at += part >> 5;
                    stretch((low * (64 - part) + high * part) >> 13)
                }
            };
            says[i] = last;
        }
        self.next = squash(last) as u32 * 2 + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a block says that it needs is what it gets. Somebody lets as many blocks be unpacked at the same time as fit into the memory.
    #[test]
    fn as_much_memory_as_it_says() {
        let constant = Kind::Constant { says: 1 };
        let kinds = [
            Kind::Direct { bits: 9, limit: 1 },
            Kind::Indirect { bits: 9 },
            Kind::Match { bits: 9, buffer: 9 },
            Kind::Pair { bits: 9, of: [0, 0], rate: 1, mask: 0 },
            Kind::Mix { bits: 9, first: 0, count: 1, rate: 1, mask: 0 },
            Kind::Refined { bits: 9, of: 0 },
            Kind::Corrected { bits: 9, of: 0, start: 1, limit: 1 },
        ];
        for kind in kinds {
            let plan = Plan { parts: vec![constant, kind], finder: vec![56, 0], ..Default::default() };
            let rows = |x: &Histories| size_of_val(x.all.all());
            let takes = match &Model::new(&plan).unwrap().parts[1] {
                Part::Constant | Part::Average { .. } => 0,
                Part::Direct { cells, .. } | Part::Corrected { cells, .. } => size_of_val(cells.all()),
                Part::Indirect { seen, .. } | Part::Refined { seen, .. } => rows(seen),
                Part::Match { last, buffer, .. } => size_of_val(last.all()) + buffer.all().len(),
                Part::Pair { weights, .. } => size_of_val(weights.all()),
                Part::Mix { weights, .. } => size_of_val(&weights[..]),
            } as u64;
            assert!((takes..takes + 4096).contains(&kind.memory()), "{kind:?}: {takes}, not {}", kind.memory());
        }
    }
}
