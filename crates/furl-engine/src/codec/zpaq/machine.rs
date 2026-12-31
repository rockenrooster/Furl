//! The machine that runs the programs in ZPAQ archives.
//!
//! Every block of such an archive brings along the program that finds contexts for its model, and mostly another one that undoes what was done before the model
//! got to see the data. Both come from the archive, so they can be anything: they may never end, ask for all the memory there is, or jump into the middle of an
//! instruction. The machine has two memories, whose sizes are powers of two and in which every address counts modulo the size. So none leads outside, and that takes no
//! comparison (`Ring`). It asks whether the job has been cancelled for every so many instructions, wherever the program is.
//!
//! Nothing is made of a program but a table that says for every position what stands there, and where it goes on.
use core::ops::{Index, IndexMut};

use crate::base::heap::{self, Roomy};
use crate::base::pool::cancel_point;
use crate::base::simd::{_MM_HINT_T0, _mm_prefetch};
use crate::base::{Fault, Plain, Res};

/// As many numbers as a power of two. Whichever one somebody asks for, it is one of these.
pub struct Ring<T> {
    data: Vec<T>,
    mask: u32,
}
impl<T: Plain> Ring<T> {
    /// The most that has addresses.
    pub const MOST_BITS: u8 = 32;
    /// Zeros. They only take memory as far as somebody touches them.
    pub fn new(bits: u8) -> Self {
        assert!(bits <= Self::MOST_BITS);
        Self { data: heap::zeros(1usize << bits), mask: ((1u64 << bits) - 1) as u32 }
    }
    pub fn all(&self) -> &[T] {
        &self.data
    }
    pub fn all_mut(&mut self) -> &mut [T] {
        &mut self.data
    }
    /// The number of the one that somebody gets who asks for this.
    #[inline(always)]
    pub fn place(&self, i: u32) -> u32 {
        i & self.mask
    }
    /// Tells the processor that this one is needed soon.
    #[inline(always)]
    pub fn fetch(&self, i: u32) {
        unsafe { _mm_prefetch::<_MM_HINT_T0>(self.data.as_ptr().add((i & self.mask) as usize).cast()) };
    }
}
impl<T: Plain> Index<u32> for Ring<T> {
    type Output = T;
    #[inline(always)]
    fn index(&self, i: u32) -> &T {
        debug_assert_eq!(self.data.len() - 1, self.mask as usize);
        // there are as many as the mask can say, and one more
        unsafe { self.data.get_unchecked((i & self.mask) as usize) }
    }
}
impl<T: Plain> IndexMut<u32> for Ring<T> {
    #[inline(always)]
    fn index_mut(&mut self, i: u32) -> &mut T {
        debug_assert_eq!(self.data.len() - 1, self.mask as usize);
        unsafe { self.data.get_unchecked_mut((i & self.mask) as usize) }
    }
}

/// Where the output of a program goes.
pub type Sink<'a> = &'a mut dyn FnMut(&[u8]) -> Res;

const ERROR: u8 = 0;
const JUMP_IF: u8 = 39;
const JUMP_IF_NOT: u8 = 47;
const HALT: u8 = 56;
const JUMP: u8 = 63;
const LONG_JUMP: u8 = 255;
/// Those with a number behind them: 7, 15, 23 and so on. 255 has two of them.
const fn length_of(code: u8) -> usize {
    match code {
        LONG_JUMP => 3,
        code if code % 8 == 7 => 2,
        _ => 1,
    }
}
/// Instructions that often follow each other, and a number that no instruction has, which stands for all of them. What is found first counts.
const TOGETHER: [(u8, &[u8]); 37] = [
    // a=r N, a>>=N, d=a, a=*d: how programs that hold bytes in the large memory get one of them
    (29, &[7, 215, 88, 70]),
    (30, &[215, 88, 70]),
    (37, &[215, 88]),
    // a=r N, a+=N, rN=a, and other ways to get and put away
    (38, &[7, 135, 55]),
    (124, &[7, 1, 55]),
    (251, &[7, 223, JUMP_IF_NOT]),
    (252, &[7, 223, JUMP_IF]),
    (122, &[7, 112, 25]),
    (45, &[7, 135]),
    (46, &[7, 55]),
    (61, &[55, 80, 7]),
    (53, &[55, 7]),
    (126, &[135, 55]),
    (127, &[70, 55]),
    (121, &[25, 67, 55]),
    (254, &[67, 55]),
    (240, &[31, 70]),
    (241, &[31, 7]),
    (62, &[80, 7]),
    (120, &[72, 7]),
    (125, &[23, 130]),
    // c=a, a<<=N, c<>a, a>>=N: which byte of a number it is
    (54, &[80, 207, 16, 215]),
    (58, &[72, 207, 8, 215]),
    (123, &[31, 195, 139]),
    // a==N, a<N, a>N, and a jump
    (5, &[223, JUMP_IF]),
    (6, &[223, JUMP_IF_NOT]),
    (13, &[231, JUMP_IF]),
    (14, &[231, JUMP_IF_NOT]),
    (21, &[239, JUMP_IF]),
    (22, &[239, JUMP_IF_NOT]),
    // d++, hash, b++, *d=a, and what else finds contexts
    (242, &[25, 59, 9, 112]),
    (243, &[25, 59, 112]),
    (244, &[95, 52]),
    (245, &[112, 95]),
    (246, &[74, 70]),
    (247, &[68, 60]),
    // a=*c, *b=a, c++, b++: copies
    (248, &[69, 96, 17, 9]),
];

/// As many places as a program can have, and as many again. Whoever jumps out of it, to whatever side, gets there, and nothing stands there: that is an error.
const PLACES: usize = 1 << 17;
/// More than any of `TOGETHER` takes, with the numbers in there.
const LONGEST: usize = 8;
struct Program {
    /// What to do for whoever comes to a place.
    what: Box<[u8; PLACES]>,
    /// The program itself, for the numbers in it.
    code: Box<[u8; PLACES + LONGEST]>,
}
impl Program {
    fn new(program: &[u8], together: &[(u8, &[u8])]) -> Self {
        let (mut what, mut code): (Box<[u8; PLACES]>, Box<[u8; PLACES + LONGEST]>) =
            unsafe { (heap::zeroed(), heap::zeroed()) };
        code[..program.len()].copy_from_slice(program);
        for (at, &first) in program.iter().enumerate() {
            let some = together.iter().find(|x| x.1[0] == first && follow(program, at, x.1));
            what[at] = some.map_or(if is_none(first) { ERROR } else { first }, |x| x.0);
        }
        Self { what, code }
    }
}
/// Whether these instructions stand there one behind the other.
fn follow(program: &[u8], mut at: usize, some: &[u8]) -> bool {
    some.iter().all(|&x| {
        let is_there = program.get(at) == Some(&x);
        at += length_of(x);
        is_there
    })
}
/// Whether no instruction has this number.
const fn is_none(code: u8) -> bool {
    matches!(code, ERROR | 58 | 61 | 62 | 120..=127 | 240..=254) || (code < 56 && matches!(code % 8, 5 | 6))
}

/// So many bytes of a program are gone through before somebody asks whether the job goes on. That takes some milliseconds.
const PATIENCE: i64 = 1 << 23;
/// The output is handed over in such pieces.
const PIECE: usize = 1 << 16;

pub struct Machine {
    program: Program,
    b: u32,
    c: u32,
    d: u32,
    flag: bool,
    more: Box<[u32; 256]>,
    pub h: Ring<u32>,
    m: Ring<u8>,
    left: i64,
    out: Vec<u8>,
}
impl Machine {
    /// `h` and `m`: how large its memories are, as powers of two.
    pub fn new(code: &[u8], h: u8, m: u8) -> Res<Self> {
        Self::with(code, h, m, &TOGETHER)
    }
    fn with(code: &[u8], h: u8, m: u8, together: &[(u8, &[u8])]) -> Res<Self> {
        if h > Ring::<u32>::MOST_BITS || m > Ring::<u8>::MOST_BITS || code.len() >= PLACES / 2 {
            return Err(Fault::Damaged);
        }
        Ok(Self {
            program: Program::new(code, together),
            b: 0,
            c: 0,
            d: 0,
            flag: false,
            more: Box::new([0; 256]),
            h: Ring::new(h),
            m: Ring::new(m),
            left: PATIENCE,
            out: Vec::new(),
        })
    }
    /// How much memory one takes, in bytes.
    pub fn memory(h: u8, m: u8) -> u64 {
        (4u64 << h.min(40)) + (1u64 << m.min(40))
    }
    /// Runs a program that finds contexts: what it puts out goes nowhere.
    #[inline]
    pub fn find(&mut self, input: u32) -> Res {
        self.go::<false>(input, &mut |_| Ok(()))
    }
    /// Runs one that makes contents of what it is given.
    #[inline]
    pub fn make(&mut self, input: u32, sink: Sink) -> Res {
        self.go::<true>(input, sink)
    }
    /// Hands over the rest of the output.
    pub fn flush(&mut self, sink: Sink) -> Res {
        let done = if self.out.is_empty() { Ok(()) } else { sink(&self.out) };
        self.out.clear();
        done
    }
    #[cold]
    fn look_up() -> i64 {
        cancel_point();
        PATIENCE
    }

    fn go<const OUT: bool>(&mut self, input: u32, sink: Sink) -> Res {
        let Self { program: Program { what, code }, more: r, h, m, out, .. } = self;
        let (mut a, mut b, mut c, mut d, mut f) = (input, self.b, self.c, self.d, self.flag);
        let mut left = self.left;
        if OUT && out.capacity() == 0 {
            out.make_room_exactly(PIECE);
        }
        // Always behind the number of the instruction, and behind all of it when it is done.
        let mut at = 0u32;
        macro_rules! look_up_after {
            ($bytes:expr) => {
                left -= i64::from($bytes);
                if left < 0 {
                    left = Self::look_up();
                }
            };
        }
        macro_rules! jump {
            ($by:expr) => {{
                let by = i32::from($by as i8);
                at = at.wrapping_add_signed(by);
                // As far as it goes back it has come forward before, so this counts all of the program that is gone through. Whatever goes on for ever comes by here.
                if by < 0 {
                    look_up_after!(-by);
                }
            }};
        }
        macro_rules! swap_byte {
            ($at:ident) => {{
                let there = m[$at];
                m[$at] = a as u8;
                a = a & !0xff | u32::from(there);
            }};
        }
        loop {
            let here = at as usize % PLACES;
            let code = u64::from_le_bytes(code[here..here + LONGEST].try_into().unwrap());
            /// The byte so far behind the beginning of the instruction.
            macro_rules! n {
                ($k:literal) => {
                    (code >> (8 * $k)) as u8
                };
            }
            // It takes so many bytes besides the first one.
            macro_rules! long {
                ($bytes:literal) => {
                    at = at.wrapping_add($bytes)
                };
            }
            // `=> [codes] x: what` stands for eight instructions: x is A, B, C, D, what these three point to, or the number behind it.
            macro_rules! run {
                ($([$a:literal $b:literal $c:literal $d:literal $of_b:literal $of_c:literal $of_d:literal $n:literal] $x:ident: $what:expr;)* others: $($code:pat => $does:expr,)*) => {
                    match what[here] {
                        $(
                            $a => { let $x = a; $what }
                            $b => { let $x = b; $what }
                            $c => { let $x = c; $what }
                            $d => { let $x = d; $what }
                            $of_b => { let $x = u32::from(m[b]); $what }
                            $of_c => { let $x = u32::from(m[c]); $what }
                            $of_d => { let $x = h[d]; $what }
                            $n => { let $x = u32::from(n!(1)); long!(1); $what }
                        )*
                        $($code => $does,)*
                    }
                };
            }
            at = at.wrapping_add(1);
            run!(
                [64 65 66 67 68 69 70 71] x: a = x;
                [72 73 74 75 76 77 78 79] x: b = x;
                [80 81 82 83 84 85 86 87] x: c = x;
                [88 89 90 91 92 93 94 95] x: d = x;
                [96 97 98 99 100 101 102 103] x: m[b] = x as u8;
                [104 105 106 107 108 109 110 111] x: m[c] = x as u8;
                [112 113 114 115 116 117 118 119] x: h[d] = x;
                [128 129 130 131 132 133 134 135] x: a = a.wrapping_add(x);
                [136 137 138 139 140 141 142 143] x: a = a.wrapping_sub(x);
                [144 145 146 147 148 149 150 151] x: a = a.wrapping_mul(x);
                [152 153 154 155 156 157 158 159] x: a = a.checked_div(x).unwrap_or(0);
                [160 161 162 163 164 165 166 167] x: a = a.checked_rem(x).unwrap_or(0);
                [168 169 170 171 172 173 174 175] x: a &= x;
                [176 177 178 179 180 181 182 183] x: a &= !x;
                [184 185 186 187 188 189 190 191] x: a |= x;
                [192 193 194 195 196 197 198 199] x: a ^= x;
                [200 201 202 203 204 205 206 207] x: a <<= x & 31;
                [208 209 210 211 212 213 214 215] x: a >>= x & 31;
                [216 217 218 219 220 221 222 223] x: f = a == x;
                [224 225 226 227 228 229 230 231] x: f = a < x;
                [232 233 234 235 236 237 238 239] x: f = a > x;
                others:
                1 => a = a.wrapping_add(1),
                2 => a = a.wrapping_sub(1),
                3 => a = !a,
                4 => a = 0,
                7 => { a = r[usize::from(n!(1))]; long!(1) },
                8 => core::mem::swap(&mut a, &mut b),
                9 => b = b.wrapping_add(1),
                10 => b = b.wrapping_sub(1),
                11 => b = !b,
                12 => b = 0,
                15 => { b = r[usize::from(n!(1))]; long!(1) },
                16 => core::mem::swap(&mut a, &mut c),
                17 => c = c.wrapping_add(1),
                18 => c = c.wrapping_sub(1),
                19 => c = !c,
                20 => c = 0,
                23 => { c = r[usize::from(n!(1))]; long!(1) },
                24 => core::mem::swap(&mut a, &mut d),
                25 => d = d.wrapping_add(1),
                26 => d = d.wrapping_sub(1),
                27 => d = !d,
                28 => d = 0,
                31 => { d = r[usize::from(n!(1))]; long!(1) },
                32 => swap_byte!(b),
                33 => m[b] = m[b].wrapping_add(1),
                34 => m[b] = m[b].wrapping_sub(1),
                35 => m[b] = !m[b],
                36 => m[b] = 0,
                40 => swap_byte!(c),
                41 => m[c] = m[c].wrapping_add(1),
                42 => m[c] = m[c].wrapping_sub(1),
                43 => m[c] = !m[c],
                44 => m[c] = 0,
                48 => core::mem::swap(&mut a, &mut h[d]),
                49 => h[d] = h[d].wrapping_add(1),
                50 => h[d] = h[d].wrapping_sub(1),
                51 => h[d] = !h[d],
                52 => h[d] = 0,
                55 => { r[usize::from(n!(1))] = a; long!(1) },
                HALT => {
                    look_up_after!(at);
                    break;
                },
                57 => if OUT {
                    out.push(a as u8);
                    if out.len() == PIECE {
                        sink(out)?;
                        out.clear();
                    }
                },
                59 => a = hashed(a, m[b].into()),
                60 => h[d] = hashed(h[d], a),
                JUMP_IF => { long!(1); if f { jump!(n!(1)) } },
                JUMP_IF_NOT => { long!(1); if !f { jump!(n!(1)) } },
                JUMP => { long!(1); jump!(n!(1)) },
                LONG_JUMP => {
                    let to = u32::from(n!(1)) | u32::from(n!(2)) << 8;
                    if to < at {
                        look_up_after!(at - to);
                    }
                    at = to;
                },

                // what stands for several
                29 => { a = r[usize::from(n!(1))] >> (n!(3) & 31); d = a; a = h[d]; long!(5) },
                30 => { a >>= n!(1) & 31; d = a; a = h[d]; long!(3) },
                37 => { a >>= n!(1) & 31; d = a; long!(2) },
                38 => { a = r[usize::from(n!(1))].wrapping_add(n!(3).into()); r[usize::from(n!(5))] = a; long!(5) },
                124 => { a = r[usize::from(n!(1))].wrapping_add(1); r[usize::from(n!(4))] = a; long!(4) },
                251 => { a = r[usize::from(n!(1))]; f = a == n!(3).into(); long!(5); if !f { jump!(n!(5)) } },
                252 => { a = r[usize::from(n!(1))]; f = a == n!(3).into(); long!(5); if f { jump!(n!(5)) } },
                122 => { a = r[usize::from(n!(1))]; h[d] = a; d = d.wrapping_add(1); long!(3) },
                45 => { a = r[usize::from(n!(1))].wrapping_add(n!(3).into()); long!(3) },
                46 => { a = r[usize::from(n!(1))]; r[usize::from(n!(3))] = a; long!(3) },
                61 => { r[usize::from(n!(1))] = a; c = a; a = r[usize::from(n!(4))]; long!(4) },
                53 => { r[usize::from(n!(1))] = a; a = r[usize::from(n!(3))]; long!(3) },
                126 => { a = a.wrapping_add(n!(1).into()); r[usize::from(n!(3))] = a; long!(3) },
                127 => { a = h[d]; r[usize::from(n!(2))] = a; long!(2) },
                121 => { d = d.wrapping_add(1); a = d; r[usize::from(n!(3))] = a; long!(3) },
                254 => { a = d; r[usize::from(n!(2))] = a; long!(2) },
                240 => { d = r[usize::from(n!(1))]; a = h[d]; long!(2) },
                241 => { d = r[usize::from(n!(1))]; a = r[usize::from(n!(3))]; long!(3) },
                62 => { c = a; a = r[usize::from(n!(2))]; long!(2) },
                120 => { b = a; a = r[usize::from(n!(2))]; long!(2) },
                125 => { c = r[usize::from(n!(1))]; a = a.wrapping_add(c); long!(2) },
                54 => { (c, a) = (a << (n!(2) & 31), a >> (n!(5) & 31)); long!(5) },
                58 => { (b, a) = (a << (n!(2) & 31), a >> (n!(5) & 31)); long!(5) },
                123 => { d = r[usize::from(n!(1))]; a = (a ^ d).wrapping_sub(d); long!(3) },
                5 => { f = a == n!(1).into(); long!(3); if f { jump!(n!(3)) } },
                6 => { f = a == n!(1).into(); long!(3); if !f { jump!(n!(3)) } },
                13 => { f = a < n!(1).into(); long!(3); if f { jump!(n!(3)) } },
                14 => { f = a < n!(1).into(); long!(3); if !f { jump!(n!(3)) } },
                21 => { f = a > n!(1).into(); long!(3); if f { jump!(n!(3)) } },
                22 => { f = a > n!(1).into(); long!(3); if !f { jump!(n!(3)) } },
                242 => { d = d.wrapping_add(1); a = hashed(a, m[b].into()); b = b.wrapping_add(1); h[d] = a; long!(3) },
                243 => { d = d.wrapping_add(1); a = hashed(a, m[b].into()); h[d] = a; long!(2) },
                244 => { d = n!(1).into(); h[d] = 0; long!(2) },
                245 => { h[d] = a; d = n!(2).into(); long!(2) },
                246 => { b = c; a = h[d]; long!(1) },
                247 => { a = m[b].into(); h[d] = hashed(h[d], a); long!(1) },
                248 => { a = m[c].into(); m[b] = a as u8; c = c.wrapping_add(1); b = b.wrapping_add(1); long!(3) },
                _ => return Err(Fault::Damaged),
            );
        }
        (self.b, self.c, self.d, self.flag, self.left) = (b, c, d, f, left);
        Ok(())
    }
}
#[inline(always)]
fn hashed(x: u32, by: u32) -> u32 {
    x.wrapping_add(by).wrapping_add(512).wrapping_mul(773)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All that is told from outside, and what stays inside.
    fn run(code: &[u8], together: &[(u8, &[u8])], input: &[u32]) -> (Vec<u8>, Vec<u32>, bool) {
        let mut machine = Machine::with(code, 6, 8, together).unwrap();
        let mut out = Vec::new();
        let mut sink = |data: &[u8]| {
            out.extend_from_slice(data);
            Ok(())
        };
        let done = input.iter().try_for_each(|&x| machine.make(x, &mut sink)).and_then(|()| machine.flush(&mut sink));
        let Machine { b, c, d, flag, more, h, m, .. } = machine;
        let mut inside = vec![b, c, d, flag.into()];
        inside.extend_from_slice(&more[..]);
        inside.extend_from_slice(h.all());
        inside.extend(m.all().iter().map(|&x| u32::from(x)));
        (out, inside, done.is_ok())
    }
    /// What stands for several instructions does what they do.
    #[test]
    fn several_at_once() {
        let mut state = 1u64;
        let mut any = |below: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) as usize % below
        };
        assert!(
            TOGETHER
                .iter()
                .all(|(code, some)| is_none(*code) && some.iter().map(|&x| length_of(x)).sum::<usize>() <= LONGEST)
        );
        let (mut good, mut seen) = (0, [false; 256]);
        for turn in 0..3000 {
            let mut code = Vec::new();
            // so that not everything is zero
            for n in 0..8 {
                code.extend([135, any(256) as u8, 55, any(8) as u8, 151, any(256) as u8, 72 + 8 * (n % 3), 57]);
            }
            for _ in 0..40 {
                let op = any(256) as u8;
                let some = match any(3) {
                    0 if !is_none(op) && op != LONG_JUMP => &[op][..],
                    _ => TOGETHER[any(TOGETHER.len())].1,
                };
                for &x in some {
                    code.push(x);
                    if length_of(x) == 2 {
                        // registers that have something in them, and jumps forward, now and then into the middle of something
                        let most = if any(8) == 0 && !matches!(x, JUMP_IF | JUMP_IF_NOT | JUMP) { 256 } else { 8 };
                        code.push(any(most) as u8);
                    }
                }
            }
            code.extend([57, HALT]);
            code.extend([57, HALT].repeat(8));
            let input: Vec<u32> = (0..6).map(|_| any(1 << 20) as u32).collect();
            let all = Program::new(&code, &TOGETHER);
            all.what[..code.len()].iter().for_each(|&x| seen[usize::from(x)] = true);
            let (one, several) = (run(&code, &[], &input), run(&code, &TOGETHER, &input));
            good += u32::from(one.2);
            assert!(one == several, "turn {turn}: {code:?}");
        }
        assert!(good > 1000 && TOGETHER.iter().all(|x| seen[usize::from(x.0)]), "{good}");
    }
    /// Whatever leads out of a program is an error, and nobody gets into another instruction that way.
    #[test]
    fn jumps_that_lead_out() {
        let done = |code: &[u8]| run(code, &TOGETHER, &[0]).2;
        assert!(
            done(&[HALT])
                && !done(&[])
                && !done(&[1])
                && !done(&[ERROR])
                && !done(&[JUMP, 0x80])
                && !done(&[JUMP, 0x7f])
        );
        assert!(!done(&[LONG_JUMP, 0xff, 0xff]) && !done(&[LONG_JUMP, 3, 0]) && done(&[LONG_JUMP, 3, 0, HALT]));
        let longest = [vec![JUMP, 0x80], vec![1; PLACES / 2 - 3]].concat();
        assert!(!done(&longest) && Machine::new(&[0; PLACES / 2], 0, 0).is_err());
        // a number that no instruction has is an error, but may stand behind another one
        for x in (0..=255).filter(|&x| is_none(x)) {
            assert!(!done(&[x, HALT]) && done(&[71, x, HALT]), "{x}");
        }
    }
}
