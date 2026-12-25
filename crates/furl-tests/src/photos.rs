//! Made-up photographs: JPEG files in all the ways there are to write them, and some that nobody would write. What is in the pictures does
//! not matter, only that neighbouring blocks have something in common.
use crate::Rng;

/// Of a component.
type Blocks = Vec<[i32; 64]>;
struct Component {
    wide: usize,
    high: usize,
    /// With those that only fill up units.
    across: usize,
    blocks: Blocks,
}

/// Coefficients `first..=last` of some components, all bits above `low`, or this one alone if there is a `high`.
#[derive(Clone)]
struct Scan {
    of: Vec<usize>,
    first: usize,
    last: usize,
    high: u32,
    low: u32,
}

/// How a file is written.
#[derive(Clone, Debug)]
pub struct Camera {
    pub width: usize,
    pub height: usize,
    /// Blocks of every component in a unit, across and down.
    pub shape: Vec<(usize, usize)>,
    /// How much there is in the picture: 1 is hardly anything, 100 a lot.
    pub detail: usize,
    /// Units between two marks.
    pub restart: usize,
    pub progressive: bool,
    /// One scan for all components, if it is not progressive.
    pub together: bool,
    /// Codes from the standard instead of some that fit.
    pub usual: bool,
    /// The last byte before a mark is filled up with these.
    pub ones: bool,
}
impl Camera {
    pub fn any(rng: &mut Rng) -> Self {
        let shapes: [&[(usize, usize)]; 9] = [
            &[(1, 1)],
            &[(2, 2)],
            &[(1, 1), (1, 1), (1, 1)],
            &[(2, 2), (1, 1), (1, 1)],
            &[(2, 1), (1, 1), (1, 1)],
            &[(1, 2), (1, 1), (1, 1)],
            &[(4, 1), (1, 1), (1, 1)],
            &[(1, 1), (1, 1), (1, 1), (1, 1)],
            &[(2, 2), (2, 1), (1, 2)],
        ];
        let shape = shapes[if rng.one_in(3) { rng.below(9) } else { 2 + rng.below(2) }].to_vec();
        let most = 1 + rng.below(700);
        let (width, height) = (1 + rng.below(most), 1 + rng.below(most));
        let units = width.div_ceil(8 * shape.iter().map(|s| s.0).max().unwrap());
        Self {
            width,
            height,
            shape,
            detail: 1 + rng.below(100),
            restart: match rng.below(4) {
                0 => units * (1 + rng.below(3)),
                1 => 1 + rng.below(40),
                _ => 0,
            },
            progressive: rng.one_in(3),
            together: !rng.one_in(6),
            usual: rng.one_in(2),
            ones: !rng.one_in(5),
        }
    }

    fn components(&self, rng: &mut Rng) -> Vec<Component> {
        let (most_wide, most_high) = self.most();
        let (units, rows) = (self.width.div_ceil(8 * most_wide), self.height.div_ceil(8 * most_high));
        let alone = self.shape.len() == 1;
        let mut out = Vec::new();
        for (c, &(wide, high)) in self.shape.iter().enumerate() {
            let (w, h) = if alone { (1, 1) } else { (wide, high) };
            let (across, down) =
                if alone { (self.width.div_ceil(8), self.height.div_ceil(8)) } else { (units * w, rows * h) };
            let mut blocks = Blocks::new();
            let detail = if c == 0 { self.detail } else { 1 + self.detail / 4 } as f64;
            let (px, py, start) =
                (0.05 + rng.below(100) as f64 * 0.004, 0.05 + rng.below(90) as f64 * 0.004, rng.below(7) as f64);
            for y in 0..down {
                for x in 0..across {
                    let mut b = [0i32; 64];
                    let wave = (x as f64 * px + start).sin() + (y as f64 * py).cos();
                    b[0] = (wave * 60.0 + detail * 0.1 * (rng.below(21) as f64 - 10.0)) as i32;
                    // some places have much more in them than others
                    let here = detail * (0.2 + (x as f64 * 0.11).sin().abs() * (y as f64 * 0.07 + start).cos().abs());
                    for (k, v) in b.iter_mut().enumerate().skip(1) {
                        let most = here / (1.0 + 0.35 * k as f64 * (1.0 + 0.02 * k as f64));
                        let r = rng.below(2001) as f64 / 1000.0 - 1.0;
                        *v = ((r * r * r * most * 3.0) as i32).clamp(-1023, 1023);
                    }
                    if rng.one_in(3000) {
                        b[1 + rng.below(63)] = if rng.one_in(2) { 1023 } else { -1023 };
                    }
                    blocks.push(b);
                }
            }
            out.push(Component { wide: w, high: h, across, blocks });
        }
        out
    }
    fn most(&self) -> (usize, usize) {
        (self.shape.iter().map(|s| s.0).max().unwrap(), self.shape.iter().map(|s| s.1).max().unwrap())
    }
    fn scans(&self, rng: &mut Rng) -> Vec<Scan> {
        let all: Vec<usize> = (0..self.shape.len()).collect();
        let whole = |of| Scan { of, first: 0, last: 63, high: 0, low: 0 };
        if !self.progressive {
            return if self.together { vec![whole(all)] } else { all.iter().map(|c| whole(vec![*c])).collect() };
        }
        // the means first, then some bands of every component, and bit by bit what was left out of them
        let low = rng.below(3) as u32;
        let mut out = vec![Scan { of: all.clone(), first: 0, last: 0, high: 0, low }];
        let mut later = Vec::new();
        (0..low).rev().for_each(|low| later.push(Scan { of: all.clone(), first: 0, last: 0, high: low + 1, low }));
        for &c in &all {
            let mut first = 1;
            while first < 64 {
                let last = if rng.one_in(2) { 63 } else { first + rng.below(64 - first) };
                let low = rng.below(4) as u32;
                out.push(Scan { of: vec![c], first, last, high: 0, low });
                (0..low).rev().for_each(|low| later.push(Scan { of: vec![c], first, last, high: low + 1, low }));
                first = last + 1;
            }
        }
        out.extend(later);
        out
    }

    /// The whole file.
    pub fn shoot(&self, rng: &mut Rng) -> Vec<u8> {
        let components = self.components(rng);
        let mut out = vec![0xff, 0xd8];
        let segment = |out: &mut Vec<u8>, kind: u8, body: &[u8]| {
            out.extend([0xff, kind]);
            out.extend((body.len() as u16 + 2).to_be_bytes());
            out.extend(body);
        };
        segment(&mut out, 0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        if rng.one_in(3) {
            let text: Vec<u8> = (0..rng.below(3000)).map(|i| (i * 7 % 251) as u8).collect();
            segment(&mut out, 0xe1, &text);
        }
        for table in 0..2u8 {
            let quality = 1 + rng.below(40);
            let mut body = vec![table];
            body.extend((0..64).map(|k| (1 + quality * (4 + k) / 20).min(255) as u8));
            segment(&mut out, 0xdb, &body);
        }
        let mut frame = vec![8];
        frame.extend((self.height as u16).to_be_bytes());
        frame.extend((self.width as u16).to_be_bytes());
        frame.push(self.shape.len() as u8);
        for (c, s) in self.shape.iter().enumerate() {
            frame.extend([c as u8 + 1, (s.0 << 4 | s.1) as u8, u8::from(c != 0)]);
        }
        segment(&mut out, if self.progressive { 0xc2 } else { 0xc0 }, &frame);
        if self.restart != 0 {
            segment(&mut out, 0xdd, &(self.restart as u16).to_be_bytes());
        }
        for scan in self.scans(rng) {
            // once to see which symbols there are, and once more with codes for them
            let all = Codes::usual();
            let (_, counts) = self.write(&components, &scan, &all);
            // progressive pictures have symbols that the usual codes do not know
            let codes = if self.usual && !self.progressive { all } else { Codes::fitting(&counts) };
            for table in 0..2 {
                for kind in 0..2 {
                    let used = counts[kind][table].iter().any(|n| *n != 0);
                    if used {
                        let c = &codes.0[kind][table];
                        let mut body = vec![(kind << 4 | table) as u8];
                        body.extend(c.lengths);
                        body.extend(&c.symbols);
                        segment(&mut out, 0xc4, &body);
                    }
                }
            }
            let mut head = vec![scan.of.len() as u8];
            scan.of.iter().for_each(|c| head.extend([*c as u8 + 1, if *c == 0 { 0 } else { 0x11 }]));
            head.extend([scan.first as u8, scan.last as u8, (scan.high << 4 | scan.low) as u8]);
            segment(&mut out, 0xda, &head);
            out.extend(self.write(&components, &scan, &codes).0);
        }
        out.extend([0xff, 0xd9]);
        out
    }

    /// The data of a scan, and how often every symbol comes in there.
    fn write(&self, components: &[Component], scan: &Scan, codes: &Codes) -> (Vec<u8>, Counts) {
        let mut w = Writer::new(codes, self.ones);
        let (most_wide, most_high) = self.most();
        let (mut units, mut rows) = (self.width.div_ceil(8 * most_wide), self.height.div_ceil(8 * most_high));
        let alone = scan.of.len() == 1;
        if alone {
            let (wide, high) = self.shape[scan.of[0]];
            units = (self.width * wide).div_ceil(most_wide).div_ceil(8);
            rows = (self.height * high).div_ceil(most_high).div_ceil(8);
        }
        let mut before = [0; 4];
        for unit in 0..units * rows {
            if self.restart != 0 && unit != 0 && unit % self.restart == 0 {
                w.end_of_run();
                w.fill_up();
                w.out.extend([0xff, 0xd0 + (unit / self.restart - 1) as u8 % 8]);
                before = [0; 4];
            }
            let (x, y) = (unit % units, unit / units);
            for &c in &scan.of {
                let p = &components[c];
                let (wide, high) = if alone { (1, 1) } else { (p.wide, p.high) };
                for v in 0..high {
                    for h in 0..wide {
                        let b = &p.blocks[(y * high + v) * p.across + x * wide + h];
                        w.block(b, scan, usize::from(c != 0), &mut before[c]);
                    }
                }
            }
        }
        w.end_of_run();
        w.fill_up();
        (w.out, w.counts)
    }
}

type Counts = [[Vec<usize>; 2]; 2];
#[derive(Clone)]
struct Code {
    lengths: [u8; 16],
    symbols: Vec<u8>,
    /// Code and length of every symbol.
    of: Vec<(u32, u32)>,
}
impl Code {
    fn new(lengths: [u8; 16], symbols: Vec<u8>) -> Self {
        let mut of = vec![(0, 0); 256];
        let (mut code, mut next) = (0, symbols.iter());
        for (n, count) in lengths.iter().enumerate() {
            for _ in 0..*count {
                of[usize::from(*next.next().unwrap())] = (code, n as u32 + 1);
                code += 1;
            }
            code *= 2;
        }
        Self { lengths, symbols, of }
    }
}
/// For means and for all others, of brightness and of colour.
struct Codes([[Code; 2]; 2]);
const FOR_MEANS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const FOR_OTHERS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
impl Codes {
    /// Not those of the standard, whose order of symbols is another one, but as long.
    fn usual() -> Self {
        let means = Code::new(FOR_MEANS, (0..12).collect());
        // every pair of a run and a size, and for progressive pictures the ends of up to 32,767 blocks
        let mut symbols: Vec<u8> = vec![0, 0xf0];
        for size in 1..=10 {
            (0..16).for_each(|run| symbols.push(run << 4 | size));
        }
        let plain = Code::new(FOR_OTHERS, symbols.clone());
        Self([[means.clone(), means], [plain.clone(), plain]])
    }
    /// The shortest ones for what comes most often. `counts` may have symbols that `usual()` does not know.
    fn fitting(counts: &Counts) -> Self {
        let code = |counts: &[usize], usual: [u8; 16]| {
            let mut symbols: Vec<u8> = (0..=255).filter(|s| counts[usize::from(*s)] != 0).collect();
            symbols.sort_by_key(|s| std::cmp::Reverse(counts[usize::from(*s)]));
            let mut lengths = usual;
            let mut left = symbols.len();
            for n in &mut lengths {
                *n = (*n).min(left.min(255) as u8);
                left -= usize::from(*n);
            }
            if left != 0 || symbols.is_empty() {
                lengths = [0; 16];
                if symbols.is_empty() {
                    symbols.push(0);
                }
                // all of eight bits, but for a few, as the last code must not have ones only
                let short = symbols.len().min(200);
                lengths[7] = short as u8;
                lengths[15] = (symbols.len() - short) as u8;
            }
            Code::new(lengths, symbols)
        };
        Self([0, 1].map(|kind| [0, 1].map(|t| code(&counts[kind][t], if kind == 0 { FOR_MEANS } else { FOR_OTHERS }))))
    }
}

struct Writer<'a> {
    out: Vec<u8>,
    bits: u64,
    count: u32,
    ones: bool,
    codes: &'a Codes,
    counts: Counts,
    /// Blocks that have ended, and the bits that belong to them.
    run: u32,
    waiting: Vec<bool>,
    table: usize,
}
impl<'a> Writer<'a> {
    fn new(codes: &'a Codes, ones: bool) -> Self {
        let counts = [0, 1].map(|_| [0, 1].map(|_| vec![0; 256]));
        Self { out: Vec::new(), bits: 0, count: 0, ones, codes, counts, run: 0, waiting: Vec::new(), table: 0 }
    }
    fn put(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            self.bits = self.bits << 1 | u64::from(v >> i & 1);
            self.count += 1;
            if self.count == 8 {
                self.out.push(self.bits as u8);
                if self.bits as u8 == 0xff {
                    self.out.push(0);
                }
                (self.bits, self.count) = (0, 0);
            }
        }
    }
    fn fill_up(&mut self) {
        while self.count != 0 {
            self.put(self.ones.into(), 1);
        }
    }
    fn symbol(&mut self, kind: usize, table: usize, s: u32) {
        self.counts[kind][table][s as usize] += 1;
        let (code, n) = self.codes.0[kind][table].of[s as usize];
        self.put(code, n);
    }
    fn number(&mut self, v: i32, n: u32) {
        self.put((if v < 0 { v - 1 } else { v }) as u32 & ((1 << n) - 1), n);
    }
    fn end_of_run(&mut self) {
        if self.run != 0 {
            let n = self.run.ilog2();
            self.symbol(1, self.table, n << 4);
            self.put(self.run - (1 << n), n);
            self.run = 0;
            let bits = std::mem::take(&mut self.waiting);
            bits.into_iter().for_each(|b| self.put(b.into(), 1));
        }
    }
    fn block(&mut self, b: &[i32; 64], s: &Scan, table: usize, before: &mut i32) {
        let size = |v: i32| 32 - v.unsigned_abs().leading_zeros();
        self.table = table;
        if s.first == 0 {
            let now = b[0] >> s.low;
            if s.high != 0 {
                return self.put(now as u32 & 1, 1);
            }
            let step = now - std::mem::replace(before, now);
            self.symbol(0, table, size(step));
            self.number(step, size(step));
            if s.last == 0 {
                return;
            }
        }
        let first = s.first.max(1);
        let cut = |k: usize| (b[k].abs() >> s.low) * b[k].signum();
        let last = (first..=s.last).rev().find(|k| if s.high != 0 { cut(*k).abs() == 1 } else { cut(*k) != 0 });
        let (mut zeros, mut own) = (0, Vec::new());
        for k in first..=s.last {
            let v = cut(k);
            if v == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 && last.is_some_and(|last| k <= last) {
                self.end_of_run();
                self.symbol(1, table, 0xf0);
                own.drain(..).for_each(|b: bool| self.put(b.into(), 1));
                zeros -= 16;
            }
            if s.high != 0 && v.abs() > 1 {
                own.push(v & 1 != 0);
                continue;
            }
            self.end_of_run();
            let n = if s.high != 0 { 1 } else { size(v) };
            self.symbol(1, table, zeros << 4 | n);
            self.number(v, n);
            own.drain(..).for_each(|b: bool| self.put(b.into(), 1));
            zeros = 0;
        }
        if zeros != 0 || !own.is_empty() {
            if s.first == 0 {
                return self.symbol(1, table, 0); // whole blocks do not wait for others
            }
            self.run += 1;
            self.waiting.append(&mut own);
            if self.run == 0x7fff || self.waiting.len() > 937 {
                self.end_of_run();
            }
        }
    }
}

/// Some programs save a small preview with a photo, and even the same one twice, each time behind the same words.
pub fn with_previews(file: &[u8], words: &[u8], preview: &[u8]) -> Vec<u8> {
    let mut out = file[..2].to_vec();
    for more in [1500, 0] {
        out.extend([0xff, 0xed]);
        out.extend(((2 + words.len() + preview.len() + more) as u16).to_be_bytes());
        out.extend_from_slice(words);
        out.extend_from_slice(preview);
        out.extend((0..more).map(|i| (i * i >> 3) as u8 & 0x7f));
    }
    out.extend_from_slice(&file[2..]);
    out
}

/// A file of any kind. Some have previews, or something behind the end, or are cut off.
pub fn photo(rng: &mut Rng) -> Vec<u8> {
    let mut file = Camera::any(rng).shoot(rng);
    if file.starts_with(&[0xff, 0xd8]) && rng.one_in(5) {
        let words: Vec<u8> = (0..rng.below(800) as u32).map(|i| (i.wrapping_mul(0x9E37_79B1) >> 24) as u8).collect();
        let preview = Camera { width: 64 + 8 * rng.below(12), height: 80, restart: 0, ..Camera::any(rng) }.shoot(rng);
        if preview.len() < 40_000 {
            file = with_previews(&file, &words, &preview);
        }
    }
    match rng.below(8) {
        0 => file.truncate(rng.below(file.len())),
        1 => (0..rng.below(100)).for_each(|_| file.push(rng.number() as u8)),
        _ => {}
    }
    file
}
