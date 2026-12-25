//! Works out which linear filter would have foretold the latest samples of a sound best, by least squares. For that it keeps the products of all inputs
//! with each other, added up; what is older counts less and less. After every block of samples the equations are solved once more.
//!
//! All of it is IEEE arithmetic in a fixed order, so whoever unpacks arrives at the same weights.
use core::arch::x86_64::*;

/// Samples between two solutions.
pub const BLOCK: usize = 256;
/// Inputs: the latest samples of the channel, newest first; the last ones of these make room for some of the channel before, if there is one.
pub const TAPS: usize = 24;
pub const OWN: usize = 16;
pub const OTHER: usize = TAPS - OWN;
/// How many samples of the other channel are taken from beyond the present place.
pub const AHEAD: usize = 2;
/// How far back of a block the sums look.
pub const BACK: usize = TAPS + 4;

/// What is left of older blocks each time.
const KEEP: f64 = 0.2;

pub type Row = [f64; TAPS];

/// Of one channel in one lane.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub struct Sums {
    /// Input i by input i + d is at [i][d]. With another channel its inputs have rows of their own here ...
    square: [Row; TAPS],
    /// ... and this is input i of the channel by those of the other one.
    cross: [[f64; OTHER]; OWN],
    /// Input by the sample that came next.
    next: Row,
}
unsafe impl crate::base::Plain for Sums {}

/// Samples of a channel around a block in reverse order, as numbers that keep all digits when they are multiplied.
#[repr(C, align(32))]
struct Around([f64; BLOCK + BACK]);
impl Around {
    /// `last`: the first one, the latest.
    unsafe fn new(last: *const f32) -> Self {
        const { assert!((BLOCK + BACK).is_multiple_of(4)) };
        let mut x = Self([0.0; BLOCK + BACK]);
        for k in (0..BLOCK + BACK).step_by(4) {
            let v = _mm_loadu_ps(last.sub(k + 3));
            _mm256_store_pd(x.0.as_mut_ptr().add(k), _mm256_cvtps_pd(_mm_shuffle_ps::<0b00_01_10_11>(v, v)));
        }
        x
    }
}

/// p[m] * q[m + j] added up over a block, for four j from `j` on.
#[inline(always)]
unsafe fn products(p: &Around, q: &Around, j: usize) -> __m256d {
    let (p, q) = (p.0.as_ptr(), q.0.as_ptr().add(j));
    let mut s = [_mm256_setzero_pd(); 4];
    for m in (0..BLOCK).step_by(4) {
        let x = _mm256_load_pd(p.add(m));
        for (k, s) in s.iter_mut().enumerate() {
            *s = _mm256_add_pd(*s, _mm256_mul_pd(x, _mm256_loadu_pd(q.add(m + k))));
        }
    }
    across(s)
}
/// The sums of four vectors.
#[inline(always)]
unsafe fn across([a, b, c, d]: [__m256d; 4]) -> __m256d {
    let (ab, cd) = (_mm256_hadd_pd(a, b), _mm256_hadd_pd(c, d));
    _mm256_add_pd(_mm256_permute2f128_pd::<0x21>(ab, cd), _mm256_blend_pd::<0b1100>(ab, cd))
}
/// From the products of inputs i and j those of i + 1 and j + 1, for four j from `j` on: they are the same ones but for the first and the last.
#[inline(always)]
unsafe fn one_back(before: __m256d, p: &Around, i: usize, q: &Around, j: usize) -> __m256d {
    let (p, q) = (p.0.as_ptr().add(i), q.0.as_ptr().add(j));
    let new = _mm256_mul_pd(_mm256_broadcast_sd(&*p.add(BLOCK)), _mm256_loadu_pd(q.add(BLOCK)));
    let old = _mm256_mul_pd(_mm256_broadcast_sd(&*p), _mm256_loadu_pd(q));
    _mm256_sub_pd(_mm256_add_pd(before, new), old)
}
#[inline(always)]
unsafe fn add_to(to: *mut f64, new: __m256d) {
    let old = _mm256_mul_pd(_mm256_loadu_pd(to), _mm256_set1_pd(KEEP));
    _mm256_storeu_pd(to, _mm256_add_pd(old, new));
}
#[inline(always)]
const fn vectors(n: usize) -> usize {
    n.div_ceil(4)
}

impl Sums {
    /// Adds a block of samples that begins at `own`, and what the other channel has at the same place.
    ///
    /// # Safety
    /// Both have `BACK` samples before the block, and `other` has `AHEAD` behind it.
    pub unsafe fn add(&mut self, own: *const f32, other: Option<*const f32>) {
        let x = Around::new(own.add(BLOCK - 1));
        let count = if other.is_some() { OWN } else { TAPS };
        let mut lags = [_mm256_setzero_pd(); vectors(TAPS + 1)];
        for (v, to) in lags.iter_mut().enumerate().take(vectors(count + 1)) {
            *to = products(&x, &x, 4 * v);
        }
        let next = self.next.as_mut_ptr();
        for v in 0..count / 4 {
            // the next four after the first one
            let (a, b) = (lags[v], lags[v + 1]);
            let middle = _mm256_permute2f128_pd::<0x21>(a, b);
            add_to(next.add(4 * v), _mm256_shuffle_pd::<0b0101>(a, middle));
        }
        for i in 0..count {
            let row = self.square[i].as_mut_ptr();
            for (v, lag) in lags.iter_mut().enumerate().take(vectors(count - i)) {
                *lag = one_back(*lag, &x, i, &x, i + 4 * v);
                add_to(row.add(4 * v), *lag);
            }
        }
        let Some(other) = other else { return };
        const { assert!(OTHER == 8) };
        let y = Around::new(other.add(BLOCK - 1 + AHEAD));
        let mut first = [0.0; OWN];
        for i in (0..OWN).step_by(4) {
            _mm256_storeu_pd(first.as_mut_ptr().add(i), products(&y, &x, 1 + i));
        }
        let (mut a, mut b) = (products(&x, &y, 0), products(&x, &y, 4));
        add_to(next.add(OWN), a);
        add_to(next.add(OWN + 4), b);
        for (i, first) in first.iter().enumerate() {
            // these are for the next input of both channels: everything moves by one, and what comes in front has no one before it
            (a, b) = (one_back(a, &x, i, &y, 0), one_back(b, &x, i, &y, 4));
            let (a1, b1) = (_mm256_permute4x64_pd::<0b10_01_00_11>(a), _mm256_permute4x64_pd::<0b10_01_00_11>(b));
            (a, b) = (_mm256_blend_pd::<1>(a1, _mm256_broadcast_sd(first)), _mm256_blend_pd::<1>(b1, a1));
            let row = self.cross[i].as_mut_ptr();
            add_to(row, a);
            add_to(row.add(4), b);
        }
        let mut lags = [products(&y, &y, 0), products(&y, &y, 4)];
        for i in 0..OTHER {
            let row = self.square[OWN + i].as_mut_ptr();
            for (v, lag) in lags.iter_mut().enumerate().take(vectors(OTHER - i)) {
                if i != 0 {
                    *lag = one_back(*lag, &y, i - 1, &y, i - 1 + 4 * v);
                }
                add_to(row.add(4 * v), *lag);
            }
        }
    }
}

/// The equations, and later what is left of them: rows with zeros up to the diagonal.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub struct Equations {
    /// The last column has what should come out. Nothing to the left of the diagonal means anything.
    row: [[f64; TAPS + 4]; TAPS],
    /// The same with one on the diagonal.
    unit: [[f64; TAPS + 4]; TAPS],
    inverse: Row,
    weight: Row,
    least: f64,
    /// 15, or something else if there is no solution.
    good: i32,
}
unsafe impl crate::base::Plain for Equations {}
impl Equations {
    #[inline(always)]
    unsafe fn set(&mut self, s: &mut Sums, stereo: bool) {
        let all = s.square.iter().fold(0.0, |all, row| all + row[0]);
        self.good = 15;
        if all < 1e-3 {
            // it has been silent for so long that numbers become too small to be handled quickly
            s.square.as_flattened_mut().fill(0.0);
            s.cross.as_flattened_mut().fill(0.0);
            s.next.fill(0.0);
            self.good = 0;
        }
        // A little on the diagonal, so that inputs which say the same share their weight. More for louder sounds makes them larger.
        let little = 100.0 + all * 1e-12;
        self.least = little * 1e-3;
        for (i, row) in self.row.iter_mut().enumerate() {
            let own = if stereo && i < OWN { OWN } else { TAPS };
            let from = s.square.as_ptr().cast::<f64>().add(i * TAPS);
            for j in (i & !3..own).step_by(4) {
                _mm256_store_pd(row.as_mut_ptr().add(j), _mm256_loadu_pd(from.offset(j as isize - i as isize)));
            }
            if own == OWN {
                row[OWN..TAPS].copy_from_slice(&s.cross[i]);
            }
            row[i] += little;
            _mm256_store_pd(row.as_mut_ptr().add(TAPS), _mm256_setr_pd(s.next[i], 0.0, 0.0, 0.0));
        }
    }
    /// Takes the rows above from four of them, as often as makes the numbers below these zero: some vectors from column `first` on.
    #[inline(always)]
    unsafe fn clear<const VECTORS: usize>(&mut self, k: usize, first: usize) {
        let at = |i: usize, v: usize| self.row.as_ptr().add(i).cast::<f64>().add(first + 4 * v);
        let mut a: [[__m256d; VECTORS]; 4] =
            core::array::from_fn(|r| core::array::from_fn(|v| _mm256_load_pd(at(k + r, v))));
        for i in 0..k {
            for (r, a) in a.iter_mut().enumerate() {
                let f = _mm256_broadcast_sd(&self.unit[i][k + r]);
                for (v, a) in a.iter_mut().enumerate() {
                    *a = _mm256_sub_pd(*a, _mm256_mul_pd(f, _mm256_load_pd(at(i, v))));
                }
            }
        }
        for (r, a) in a.iter().enumerate() {
            for (v, a) in a.iter().enumerate() {
                _mm256_store_pd(at(k + r, v).cast_mut(), *a);
            }
        }
    }
    /// And now each of the four from those below it.
    #[inline(always)]
    unsafe fn finish<const VECTORS: usize>(&mut self, k: usize) {
        let at = |i: usize, v: usize| self.row.as_ptr().add(i).cast::<f64>().add(k + 4 * v);
        let mut a: [[__m256d; VECTORS]; 4] =
            core::array::from_fn(|r| core::array::from_fn(|v| _mm256_load_pd(at(k + r, v))));
        #[inline(always)]
        unsafe fn lane<const L: usize>(v: __m256d) -> __m256d {
            match L {
                0 => _mm256_permute4x64_pd::<0b00_00_00_00>(v),
                1 => _mm256_permute4x64_pd::<0b01_01_01_01>(v),
                2 => _mm256_permute4x64_pd::<0b10_10_10_10>(v),
                _ => _mm256_permute4x64_pd::<0b11_11_11_11>(v),
            }
        }
        #[inline(always)]
        unsafe fn take<const L: usize, const VECTORS: usize>(
            from: &mut [__m256d; VECTORS], unit: __m256d, row: &[__m256d; VECTORS],
        ) {
            let f = lane::<L>(unit);
            for (a, x) in from.iter_mut().zip(row) {
                *a = _mm256_sub_pd(*a, _mm256_mul_pd(f, *x));
            }
        }
        let unit = self.keep(k, &a[0], lane::<0>(a[0][0]));
        let [first, second, third, fourth] = &mut a;
        take::<1, VECTORS>(second, unit, first);
        take::<2, VECTORS>(third, unit, first);
        take::<3, VECTORS>(fourth, unit, first);
        let unit = self.keep(k + 1, second, lane::<1>(second[0]));
        take::<2, VECTORS>(third, unit, second);
        take::<3, VECTORS>(fourth, unit, second);
        let unit = self.keep(k + 2, third, lane::<2>(third[0]));
        take::<3, VECTORS>(fourth, unit, third);
        self.keep(k + 3, fourth, lane::<3>(fourth[0]));
    }
    /// This row is finished. Returns the first numbers of it as they are with one on the diagonal.
    #[inline(always)]
    unsafe fn keep<const VECTORS: usize>(&mut self, k: usize, a: &[__m256d; VECTORS], pivot: __m256d) -> __m256d {
        let first = k & !3;
        let (row, unit) = (self.row[k].as_mut_ptr().add(first), self.unit[k].as_mut_ptr().add(first));
        // also if it is no number
        let is_good = _mm256_cmp_pd::<_CMP_GT_OQ>(pivot, _mm256_set1_pd(self.least));
        self.good &= _mm256_movemask_pd(is_good);
        let inverse = _mm256_and_pd(_mm256_div_pd(_mm256_set1_pd(1.0), pivot), is_good);
        self.inverse[k] = _mm256_cvtsd_f64(inverse);
        for (v, a) in a.iter().enumerate() {
            _mm256_store_pd(row.add(4 * v), *a);
            _mm256_store_pd(unit.add(4 * v), _mm256_mul_pd(*a, inverse));
        }
        _mm256_mul_pd(a[0], inverse)
    }
    #[inline(always)]
    unsafe fn clear_four(&mut self, k: usize) {
        const { assert!(TAPS == 24) };
        // no more at a time than there are registers for
        match k / 4 {
            0 => self.finish::<7>(k),
            1 => {
                self.clear::<3>(k, k);
                self.clear::<3>(k, k + 12);
                self.finish::<6>(k);
            }
            2 => {
                self.clear::<3>(k, k);
                self.clear::<2>(k, k + 12);
                self.finish::<5>(k);
            }
            3 => {
                self.clear::<2>(k, k);
                self.clear::<2>(k, k + 8);
                self.finish::<4>(k);
            }
            4 => {
                self.clear::<3>(k, k);
                self.finish::<3>(k);
            }
            _ => {
                self.clear::<2>(k, k);
                self.finish::<2>(k);
            }
        }
    }
    /// The weights of four inputs, when those of all behind them are known.
    #[inline(always)]
    unsafe fn four_weights(&mut self, k: usize) {
        let mut s = [_mm256_setzero_pd(); 4];
        for j in (k + 4..TAPS).step_by(4) {
            let w = _mm256_loadu_pd(self.weight.as_ptr().add(j));
            for (i, s) in s.iter_mut().enumerate() {
                *s = _mm256_add_pd(*s, _mm256_mul_pd(w, _mm256_load_pd(self.row[k + i].as_ptr().add(j))));
            }
        }
        let known: [f64; 4] = core::mem::transmute(across(s));
        let (row, inverse) = (&self.row[k..k + 4], &self.inverse[k..k + 4]);
        let d = (row[3][TAPS] - known[3]) * inverse[3];
        let c = (row[2][TAPS] - known[2] - row[2][k + 3] * d) * inverse[2];
        let b = (row[1][TAPS] - known[1] - row[1][k + 3] * d - row[1][k + 2] * c) * inverse[1];
        let a = (row[0][TAPS] - known[0] - row[0][k + 3] * d - row[0][k + 2] * c - row[0][k + 1] * b) * inverse[0];
        _mm256_storeu_pd(self.weight.as_mut_ptr().add(k), _mm256_setr_pd(a, b, c, d));
    }
    fn result(&self) -> Option<Row> {
        let size = self.weight.iter().fold(0.0, |all, w| all + w.abs());
        (self.good == 15 && size < 1e4).then_some(self.weight)
    }
}

/// The weights of all inputs, unless there is no solution that could be trusted.
#[inline(never)]
pub fn solve(sums: &mut Sums, stereo: bool, e: &mut Equations) -> Option<Row> {
    unsafe {
        e.set(sums, stereo);
        for k in (0..TAPS).step_by(4) {
            e.clear_four(k);
        }
        for k in (0..TAPS).step_by(4).rev() {
            e.four_weights(k);
        }
    }
    e.result()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing() -> Sums {
        Sums { square: [[0.0; TAPS]; TAPS], cross: [[0.0; OTHER]; OWN], next: [0.0; TAPS] }
    }
    fn solve(sums: &mut Sums, stereo: bool) -> Option<Row> {
        super::solve(sums, stereo, &mut crate::base::Buffer::with_size(1)[0])
    }

    /// The short way gives the same sums as adding up every product.
    #[test]
    fn sums() {
        let mut state = 1u32;
        let mut noise = |i: usize| {
            state = state.wrapping_mul(0x915f_77f5).wrapping_add(1);
            ((i as f32 * 0.07).sin() * 9000.0).round() + (state >> 24) as f32
        };
        let x: Vec<f32> = (0..50 + 3 * BLOCK).map(&mut noise).collect();
        let y: Vec<f32> = (0..50 + 3 * BLOCK).map(&mut noise).collect();
        for stereo in [false, true] {
            let mut s = nothing();
            let mut plain = [[0.0f64; TAPS + 1]; TAPS];
            for at in [40, 40 + BLOCK, 40 + 2 * BLOCK] {
                unsafe { s.add(x.as_ptr().add(at), stereo.then_some(y.as_ptr().add(at))) };
                plain.iter_mut().flatten().for_each(|v| *v *= KEEP);
                for t in at..at + BLOCK {
                    let input =
                        |u: usize| f64::from(if stereo && u >= OWN { y[t + AHEAD - (u - OWN)] } else { x[t - 1 - u] });
                    for (u, row) in plain.iter_mut().enumerate() {
                        for (v, to) in row.iter_mut().enumerate() {
                            *to += input(u) * if v < TAPS { input(v) } else { f64::from(x[t]) };
                        }
                    }
                }
            }
            for (u, row) in plain.iter().enumerate() {
                for v in u..TAPS {
                    let found = if stereo && u < OWN && v >= OWN { s.cross[u][v - OWN] } else { s.square[u][v - u] };
                    assert!((row[v] - found).abs() <= 1e-6 * row[u].abs(), "{u} {v}");
                }
                assert!((row[TAPS] - s.next[u]).abs() <= 1e-6 * row[u].abs(), "{u}");
            }
            // what it finds is better than what comes from anything nearby
            let w = solve(&mut s, stereo).expect("a solution");
            let error = |w: &Row| {
                (40..40 + 3 * BLOCK).fold(0.0, |all, t| {
                    let input =
                        |u: usize| f64::from(if stereo && u >= OWN { y[t + AHEAD - (u - OWN)] } else { x[t - 1 - u] });
                    let guess: f64 = (0..TAPS).map(|u| input(u) * w[u]).sum();
                    let age = (40 + 3 * BLOCK - 1 - t) / BLOCK;
                    all + (f64::from(x[t]) - guess).powi(2) * KEEP.powi(age as i32)
                })
            };
            let best = error(&w);
            for u in 0..TAPS {
                for more in [-0.01, 0.01] {
                    let mut other = w;
                    other[u] += more;
                    assert!(error(&other) > best, "{u}");
                }
            }
        }
        // silence, and numbers that are none
        let mut s = nothing();
        s.square[0][0] = 1e-300;
        assert!(solve(&mut s, false).is_none() && s.square[0][0] == 0.0);
        s.square[0][0] = 10.0;
        assert!(solve(&mut s, false) == Some([0.0; TAPS]));
        s.square[3][5] = f64::NAN;
        assert!(solve(&mut s, false).is_none());
    }
}
