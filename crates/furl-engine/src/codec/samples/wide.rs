//! Samples of three and four bytes, and floats. What is predicted of them is a whole number of up to 24 bits and a sign; anything below that goes
//! out as it is, because nobody can foretell it.
//!
//! Floats are doubled until they are such numbers: those of 16 or 24 bits that some program has divided by a power of two have nothing left
//! behind the point then. If it has made them louder as well, or divided them by 32,767, they are multiples of some other number, which can be found.
use core::arch::x86_64::*;

use super::Shape;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::heap::{self, Roomy};
use crate::base::load;

/// What a number can be at most, up or down.
pub const MOST: i32 = 1 << 24;

/// How samples and numbers belong together.
#[derive(Clone, Copy)]
pub struct Wide {
    float: bool,
    big: bool,
    three: bool,
    flip: u32,
    /// Bits below the number when a sample fills 32 bits from the top, those of them that are zero, and those that a sample does not have.
    down: u32,
    zeros: u32,
    unused: u32,
    scale: i32,
    rest: bool,
    /// Floats are multiples of the first, unless it is zero; the second is its inverse.
    gain: f64,
    per: f64,
}
impl Wide {
    pub fn new(s: &Shape) -> Self {
        let bits = 8 * u32::from(s.width);
        let used = bits.saturating_sub(if s.float { 0 } else { s.scale.max(0) as u32 }).max(1);
        Self {
            float: s.float,
            big: s.big,
            three: s.width == 3,
            flip: if s.negative { 0 } else { 1 << 31 },
            down: 32 - used.min(24),
            zeros: 32 - used,
            unused: 32 - bits,
            scale: s.scale.into(),
            rest: s.rest,
            gain: f64::from_bits(s.gain),
            per: 1.0 / f64::from_bits(s.gain),
        }
    }
    /// The sample as it stands there, from the top of 32 bits on.
    #[inline(always)]
    unsafe fn plain(&self, p: *const u8) -> u32 {
        if self.three {
            let (a, b, c) = (u32::from(*p), u32::from(*p.add(1)), u32::from(*p.add(2)));
            return if self.big { a << 24 | b << 16 | c << 8 } else { c << 24 | b << 16 | a << 8 };
        }
        let v: u32 = load(p);
        if self.big { v.swap_bytes() } else { v }
    }
    /// The number that is predicted, and what is below it.
    #[inline(always)]
    pub unsafe fn get(&self, p: *const u8) -> (i32, u32) {
        let v = self.plain(p);
        if self.float {
            return self.of_float(v).unwrap_or((0, 0));
        }
        let v = v ^ self.flip;
        (v as i32 >> self.down, (v & ((1 << self.down) - 1)) >> self.zeros)
    }
    /// How many bits there are below a number.
    #[inline(always)]
    pub fn rest_of(&self, x: i32) -> u32 {
        if !self.float {
            self.down - self.zeros
        } else if self.rest && x != 0 {
            // together they are the 24 digits of a float
            x.unsigned_abs().leading_zeros().saturating_sub(8)
        } else {
            0
        }
    }
    /// Whatever the input says, it is a number that can be there.
    #[inline(always)]
    pub fn within(&self, x: i32) -> i32 {
        x.clamp(-MOST, MOST - 1)
    }
    #[inline(always)]
    pub unsafe fn put(&self, p: *mut u8, x: i32, rest: u32) {
        let v = if self.float {
            self.to_float(x, rest)
        } else {
            ((x as u32) << self.down | rest << self.zeros) ^ self.flip
        };
        let bytes = if self.three {
            let [_, a, b, c] = v.to_le_bytes();
            let own = if self.big { [c, b, a] } else { [a, b, c] };
            return core::ptr::copy_nonoverlapping(own.as_ptr(), p, 3);
        } else if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, 4);
    }
    /// None if it is too large, too small or no number at all.
    #[inline(always)]
    fn of_float(&self, v: u32) -> Option<(i32, u32)> {
        if v == 0 {
            return Some((0, 0));
        }
        if self.gain != 0.0 {
            // far too large ones become the smallest number there is
            let x = unsafe { _mm_cvtsd_si32(_mm_set_sd(f64::from(f32::from_bits(v)) * self.per)) };
            return (x > -MOST && x < MOST && self.to_float(x, 0) == v).then_some((x, 0));
        }
        let exponent = (v >> 23 & 255) as i32;
        // digits behind the point
        let behind = 150 - self.scale - exponent;
        if exponent == 0 || exponent == 255 || !(0..24).contains(&behind) {
            return None;
        }
        let digits = v & 0x7f_ffff | 0x80_0000;
        let (x, rest) = ((digits >> behind) as i32, digits & ((1 << behind) - 1));
        if rest != 0 && !self.rest {
            return None;
        }
        Some((if v >> 31 != 0 { -x } else { x }, rest))
    }
    #[inline(always)]
    fn to_float(&self, x: i32, rest: u32) -> u32 {
        if x == 0 {
            return 0;
        }
        if self.gain != 0.0 {
            return ((f64::from(x) * self.gain) as f32).to_bits();
        }
        let size = x.unsigned_abs();
        let behind = size.leading_zeros().saturating_sub(8);
        let digits = size << behind | rest; // `size` may be 2^24 if the input is damaged
        let exponent = (150 - self.scale - behind as i32) as u32 & 255;
        u32::from(x < 0) << 31 | exponent << 23 | digits & 0x7f_ffff
    }
}

/// Samples that are no such numbers, such as the head of a file or something that is not zero where all others are: they come back from a list.
#[derive(Default)]
pub struct Exceptions(Vec<(usize, [u8; 4])>);
impl Exceptions {
    /// None if there are too many of them: `settle()` knows better.
    pub fn find(samples: &[u8], s: &Shape) -> Option<Self> {
        let w = Wide::new(s);
        let mut list = Self::default();
        let width = usize::from(s.width);
        let zeros = (1u32 << w.zeros) - 1;
        if s.float || w.zeros > w.unused {
            for (i, b) in samples.chunks_exact(width).enumerate() {
                let v = unsafe { w.plain(b.as_ptr()) };
                if if s.float { w.of_float(v).is_none() } else { v & zeros != 0 } {
                    let mut own = [0; 4];
                    own[..width].copy_from_slice(b);
                    list.0.add((i, own));
                }
            }
        }
        (list.0.len() <= samples.len() / width / 16 + 1).then_some(list)
    }
    pub fn write(&self, width: usize) -> Vec<u8> {
        let mut w = ByteWriter::new();
        w.number(self.0.len() as u64);
        let mut next = 0;
        for (i, b) in &self.0 {
            w.number((i - next) as u64);
            w.bytes(&b[..width]);
            next = i + 1;
        }
        w.into_data()
    }
    /// Returns how much of the input it takes as well.
    pub fn read(input: &[u8], samples: usize, width: usize) -> Option<(Self, usize)> {
        let mut r = ByteReader::new(input);
        let count = r.number_up_to((input.len() / (1 + width)) as u64) as usize;
        let mut list = Self::default();
        let mut next = 0;
        for _ in 0..count {
            let i = next + r.number_up_to(samples as u64) as usize;
            let b = r.bytes(width as u64);
            if i >= samples || b.len() != width {
                return None;
            }
            let mut own = [0; 4];
            own[..width].copy_from_slice(b);
            list.0.add((i, own));
            next = i + 1;
        }
        r.ok().then_some((list, input.len() - r.left()))
    }
    pub fn put_back(&self, samples: &mut [u8], width: usize) {
        for (i, b) in &self.0 {
            samples[width * i..][..width].copy_from_slice(&b[..width]);
        }
    }
}

/// Finds out how many of the lowest bits are zero, or how often floats have to be doubled. False if floats are not made for this.
pub fn settle(s: &mut Shape, data: &[u8]) -> bool {
    let samples = data.get(s.skip as usize..).unwrap_or(&[]);
    (s.scale, s.rest, s.gain) = (0, false, 0);
    let w = Wide::new(s);
    let all = samples.len() / usize::from(s.width);
    if !s.float {
        // samples by the zeros at their ends; nothing but zeros fits everything
        let mut ends = [0usize; 33];
        for b in samples.chunks_exact(s.width.into()) {
            ends[unsafe { w.plain(b.as_ptr()) }.trailing_zeros() as usize] += 1;
        }
        // every bit that goes is one less for each sample, and those that have it cost some bytes
        let price = 8 * (usize::from(s.width) + 2);
        let (mut others, mut best) = (0, 0);
        for zeros in 1..8 * usize::from(s.width) {
            others += ends[w.unused as usize + zeros - 1];
            let gain = (zeros * all) as i64 - (others * price) as i64;
            if others <= all / 32 && gain > best {
                (best, s.scale) = (gain, zeros as i8);
            }
        }
        return true;
    }
    // how many there are with each exponent, and with each place of the last digit
    let (mut exponents, mut ends) = ([0usize; 256], [0usize; 256]);
    let (mut count, mut odd) = (0, 0);
    for b in samples.as_chunks::<4>().0 {
        let v = unsafe { w.plain(b.as_ptr()) };
        let exponent = (v >> 23 & 255) as usize;
        if exponent == 0 || exponent == 255 {
            odd += usize::from(v != 0); // silence fits everything
            continue;
        }
        count += 1;
        exponents[exponent] += 1;
        ends[exponent.saturating_sub(23) + (v | 0x80_0000).trailing_zeros() as usize] += 1;
    }
    // A few may be different: they cost five bytes each. Those that are too large had better be very few, because in any sound some are louder.
    fn without_few(counts: &[usize; 256], mut few: usize, mut order: impl Iterator<Item = usize>) -> usize {
        let first = order.find(|e| {
            let is_few = counts[*e] <= few;
            few -= if is_few { counts[*e] } else { 0 };
            !is_few
        });
        first.unwrap_or(127)
    }
    let largest = without_few(&exponents, all / 1024, (0..256).rev());
    let last = without_few(&ends, all / 64, 0..256);
    // the last digit becomes one, unless there are too many before it
    let whole = largest as i32 - (last as i32) < 24;
    let scale = if whole { 127 - last as i32 } else { 150 - largest as i32 };
    s.scale = scale.clamp(-100, 100) as i8;
    if all == 0 || odd > all / 2 {
        return false;
    }
    if count == 0 {
        s.scale = 0;
        return Exceptions::find(samples, s).is_some();
    }
    if !whole {
        // sound has numbers of all sizes up to some loudness; those of other data are not like that
        let near: usize = exponents[largest.saturating_sub(24)..=largest].iter().sum();
        if near >= count / 8 * 7
            && let Some(gain) = find_gain(samples, &w)
        {
            let own = Shape { scale: 0, gain: gain.to_bits(), ..*s };
            if Exceptions::find(samples, &own).is_some_and(|e| e.0.len() <= all / 32 + 1) {
                *s = own;
                return true;
            }
        }
    }
    s.rest = !whole;
    Exceptions::find(samples, s).is_some()
}

/// The number that all of these are multiples of, before they were rounded to floats.
fn find_gain(samples: &[u8], w: &Wide) -> Option<f64> {
    const ENOUGH: usize = 8192;
    let all = samples.as_chunks::<4>().0;
    let some = all.iter().step_by(all.len().div_ceil(ENOUGH).max(1));
    let sizes = some.map(|b| f32::from_bits(unsafe { w.plain(b.as_ptr()) }).abs()).filter(|v| v.is_normal());
    let mut v: Vec<f32> = heap::gather(sizes);
    v.sort_unstable_by(f32::total_cmp);
    v.dedup();
    if v.len() < 64 {
        return None;
    }
    // how far a float can be from what it was
    let off = |v: f32| f64::from(f32::from_bits(v.to_bits() + 1) - v) / 2.0;
    // Among so many there are some that follow each other. Their distance is known least well for large ones.
    let mut close = (f64::MAX, 0.0);
    let mut before = 0.0;
    for &v in &v {
        let (distance, off) = (f64::from(v) - f64::from(before), 2.0 * off(v));
        if distance > 16.0 * off && distance < close.0 {
            close = (distance, off);
        }
        before = v;
    }
    let largest = f64::from(*v.last()?);
    // perhaps there are none, but some that have one or two between them
    (1..=3).find_map(|parts| {
        let first = close.0 / f64::from(parts);
        // with so many steps up to the largest one anything would fit
        if largest > first * f64::from(1 << 20) {
            return None;
        }
        let (mut low, mut high) = ((close.0 - close.1) / f64::from(parts), (close.0 + close.1) / f64::from(parts));
        let mut patience = v.len() / 64;
        for &v in &v {
            let (x, off) = (f64::from(v), off(v));
            let (least, most) = ((x / high).round_ties_even(), (x / low).round_ties_even());
            if least != most {
                continue; // it is not known well enough for this one
            }
            let own = ((x - off) / least, (x + off) / least);
            if least == 0.0 || own.0 > high || own.1 < low {
                patience = patience.checked_sub(1)?;
                continue;
            }
            (low, high) = (low.max(own.0), high.min(own.1));
        }
        // the shortest number that fits is the most likely one
        let middle = (low + high) / 2.0;
        let short = f64::from(middle as f32);
        Some(if (low..=high).contains(&short) { short } else { middle })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(width: u8, big: bool, negative: bool) -> Shape {
        Shape { width, big, negative, ..Default::default() }
    }
    #[test]
    fn whole_numbers() {
        for (width, big, negative) in
            [(3, false, true), (3, true, false), (4, false, true), (4, true, true), (4, false, false)]
        {
            for zeros in [0, 1, 8, 13] {
                let mut data = Vec::new();
                for i in 0..999u32 {
                    let v = i.wrapping_mul(0x9e37_79b9) >> zeros << zeros;
                    let b = v.to_be_bytes();
                    let mut own = b[4 - usize::from(width)..].to_vec();
                    if !big {
                        own.reverse();
                    }
                    data.extend(own);
                }
                let mut s = shape(width, big, negative);
                assert!(settle(&mut s, &data) && s.valid() && s.scale == zeros, "{s:?}");
                let w = Wide::new(&s);
                for b in data.chunks_exact(width.into()) {
                    let (x, rest) = unsafe { w.get(b.as_ptr()) };
                    assert!(x.abs() <= MOST && rest >> w.rest_of(x) == 0);
                    let mut back = [0; 4];
                    unsafe { w.put(back.as_mut_ptr(), x, rest) };
                    assert_eq!(&back[..b.len()], b);
                }
            }
        }
    }
    /// Sixteen bits in three bytes, behind a head.
    #[test]
    fn a_head_and_zeros() {
        let mut data: Vec<u8> = (0..90).map(|i| i * 7 + 1).collect();
        (0..9000u32).for_each(|i| data.extend(&(i * 77 % 60_000 << 8).to_le_bytes()[..3]));
        let mut s = shape(3, false, true);
        assert!(settle(&mut s, &data) && s.scale == 8, "{s:?}");
        let list = Exceptions::find(&data, &s).unwrap();
        assert!((25..=30).contains(&list.0.len()));
        let (list, _) = Exceptions::read(&list.write(3), data.len() / 3, 3).unwrap();
        let mut back = data.clone();
        back[..90].fill(0);
        list.put_back(&mut back, 3);
        assert!(back == data);
    }
    /// Sound of 16 bits that has been made louder, or divided by something odd.
    #[test]
    fn multiples() {
        let waves = |i: i32| ((f64::from(i) * 0.013).sin() * 9000.0 + f64::from(i * 7919 % 77)) as i32;
        let gains = [0.6131f32 / 32768.0, 1.0 / 32767.0, 1.9e-5];
        for (gain, single) in gains.iter().flat_map(|g| [(f64::from(*g), true), (f64::from(*g) * 1.000_000_01, false)])
        {
            let of = |x: i32| if single { x as f32 * gain as f32 } else { (f64::from(x) * gain) as f32 };
            let mut data: Vec<u8> = (0..20_000).flat_map(|i| of(waves(i)).to_le_bytes()).collect();
            data[4000..4004].copy_from_slice(&0.123_f32.to_le_bytes());
            let mut s = Shape { float: true, ..shape(4, false, true) };
            assert!(settle(&mut s, &data) && s.valid() && s.gain != 0, "{gain}: {s:?}");
            let (w, e) = (Wide::new(&s), Exceptions::find(&data, &s).unwrap());
            assert!(e.0.len() < 10, "{gain}: {} exceptions", e.0.len());
            for (i, b) in data.as_chunks::<4>().0.iter().enumerate().filter(|x| e.0.iter().all(|e| e.0 != x.0)) {
                let (x, rest) = unsafe { w.get(b.as_ptr()) };
                assert_eq!((x, rest), (waves(i as i32), 0));
                let mut back = [0; 4];
                unsafe { w.put(back.as_mut_ptr(), x, rest) };
                assert_eq!(back, *b);
            }
        }
    }
    #[test]
    fn floats() {
        let of = |all: &[f32]| all.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let float = Shape { float: true, ..shape(4, false, true) };
        let waves: Vec<f32> = (0..2000).map(|i| ((i as f32) * 0.01).sin() * 0.7).collect();
        let whole: Vec<f32> = waves.iter().map(|v| (v * 32768.0).round() / 32768.0).collect();
        let large: Vec<f32> = whole.iter().map(|v| v * 65536.0).collect();
        for (all, scale, rest) in [(&whole, Some(15), false), (&large, Some(-1), false), (&waves, Some(24), true)] {
            for odd in [&[][..], &[-0.0, f32::NAN, f32::INFINITY, 1e-30, 3e30]] {
                let mut all = all.clone();
                all.extend(odd);
                let (data, mut s) = (of(&all), float);
                assert!(settle(&mut s, &data) && s.valid(), "{s:?}");
                if odd.is_empty() {
                    assert_eq!((Some(s.scale), s.rest), (scale, rest));
                }
                let e = Exceptions::find(&data, &s).unwrap();
                let (list, n) = Exceptions::read(&e.write(4), all.len(), 4).unwrap();
                assert_eq!((list.0.len(), n), (e.0.len(), e.write(4).len()));
                let w = Wide::new(&s);
                let mut back = vec![0; data.len()];
                for (b, to) in data.chunks_exact(4).zip(back.chunks_exact_mut(4)) {
                    let (x, rest) = unsafe { w.get(b.as_ptr()) };
                    assert!(rest >> w.rest_of(x) == 0);
                    unsafe { w.put(to.as_mut_ptr(), x, rest) };
                }
                list.put_back(&mut back, 4);
                assert!(back == data, "{s:?}");
            }
        }
        // mostly silence, or nothing else
        for some in [0, 300] {
            let data = [vec![0; 9000], of(&whole[..some])].concat();
            let mut s = float;
            assert!(settle(&mut s, &data) && s.valid() && !s.rest, "{s:?}");
            assert!(Exceptions::find(&data, &s).unwrap().0.is_empty());
        }
        // small whole numbers, which are far too small as floats, and nothing at all
        let mut s = float;
        assert!(!settle(&mut s, &[1, 2, 0, 0].repeat(1000)) && !settle(&mut s, b""));
    }
}
