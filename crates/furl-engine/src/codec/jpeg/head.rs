//! What a JPEG file says about itself: its components, how they are cut into blocks, and its Huffman codes.
use crate::base::bytes::{ByteReader, ByteWriter};

pub const MAX_COMPONENTS: usize = 4;
/// Longest Huffman code.
const LONGEST: usize = 16;

/// The colours of a picture are packed apart, and some of them with fewer dots.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Component {
    pub id: u8,
    /// Blocks in every unit, across and down.
    pub wide: u8,
    pub high: u8,
    /// Which of the tables say how it was rounded, and which codes it has.
    pub steps: u8,
    pub dc: u8,
    pub ac: u8,
}

/// A Huffman code as files have it: how many codes there are of every length, and what they stand for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Codes {
    counts: [u8; LONGEST],
    symbols: [u8; 256],
    used: u16,
}
impl Default for Codes {
    fn default() -> Self {
        Self { counts: [0; LONGEST], symbols: [0; 256], used: 0 }
    }
}
impl Codes {
    pub fn is_empty(&self) -> bool {
        self.used == 0
    }
    /// None if there are more codes than fit, or two for the same symbol: nobody could tell which one to write.
    pub fn new(counts: [u8; LONGEST], symbols: &[u8]) -> Option<Self> {
        let used = counts.iter().map(|n| usize::from(*n)).sum::<usize>();
        let mut c = Self { counts, symbols: [0; 256], used: used as u16 };
        c.symbols.get_mut(..used)?.copy_from_slice(symbols.get(..used)?);
        let mut known = [false; 256];
        if c.symbols[..used].iter().any(|s| core::mem::replace(&mut known[usize::from(*s)], true)) {
            return None;
        }
        let mut next = 0u32;
        for n in counts {
            next = next * 2 + u32::from(n);
        }
        (used != 0 && next <= 1 << LONGEST).then_some(c)
    }
    /// Calls f(symbol, code, its length) for all of them.
    pub fn each(&self, mut f: impl FnMut(u8, u32, u32)) {
        let (mut next, mut i) = (0, 0);
        for (k, n) in self.counts.iter().enumerate() {
            for _ in 0..*n {
                f(self.symbols[i], next, k as u32 + 1);
                (next, i) = (next + 1, i + 1);
            }
            next *= 2;
        }
    }
    fn write(&self, w: &mut ByteWriter) {
        w.bytes(&self.counts);
        w.bytes(&self.symbols[..usize::from(self.used)]);
    }
    fn read(r: &mut ByteReader) -> Option<Self> {
        let counts: [u8; LONGEST] = r.bytes(LONGEST as u64).try_into().ok()?;
        let used = counts.iter().map(|n| u64::from(*n)).sum();
        Self::new(counts, r.bytes(used))
    }
}

// The codes that the standard gives as an example. Cameras and most programs that are in a hurry take these.
const USUAL_DC: [[u8; LONGEST]; 2] =
    [[0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0]];
const USUAL_AC: [([u8; LONGEST], [u8; 162]); 2] = [
    (
        [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d],
        [
            0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71,
            0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72,
            0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37,
            0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
            0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83,
            0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3,
            0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
            0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
            0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
        ],
    ),
    (
        [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77],
        [
            0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22,
            0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1,
            0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36,
            0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58,
            0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
            0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a,
            0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba,
            0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
            0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
        ],
    ),
];
/// By number: for DC of brightness and colour, then for AC.
fn usual(number: usize) -> Option<Codes> {
    const DIGITS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    match number {
        0 | 1 => Codes::new(USUAL_DC[number], &DIGITS),
        2 | 3 => Codes::new(USUAL_AC[number - 2].0, &USUAL_AC[number - 2].1),
        _ => None,
    }
}

/// How much every coefficient was rounded, in the order of the file.
pub type Steps = [u16; 64];
/// The example that the standard gives for brightness and for colour, for medium quality.
const USUAL_STEPS: [[u8; 64]; 2] = [
    [
        16, 11, 12, 14, 12, 10, 16, 14, 13, 14, 18, 17, 16, 19, 24, 40, 26, 24, 22, 22, 24, 49, 35, 37, 29, 40, 58, 51,
        61, 60, 57, 51, 56, 55, 64, 72, 92, 78, 64, 68, 87, 69, 55, 56, 80, 109, 81, 87, 95, 98, 103, 104, 103, 62, 77,
        113, 121, 112, 100, 120, 92, 101, 103, 99,
    ],
    [
        17, 18, 18, 24, 21, 24, 47, 26, 26, 47, 99, 66, 56, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99,
    ],
];
/// The same for any quality from 1 to 100, as libjpeg and most others make them.
fn usual_steps(which: usize, quality: u32) -> Steps {
    let percent = if quality < 50 { 5000 / quality } else { 200 - 2 * quality };
    USUAL_STEPS[which].map(|s| ((u32::from(s) * percent + 50) / 100).clamp(1, 255) as u16)
}
/// 0: bytes follow, 1: words, 2 and more: the usual ones.
fn write_steps(steps: &Steps, w: &mut ByteWriter) {
    let known = (0..200).find(|i| usual_steps(i / 100, (i % 100) as u32 + 1) == *steps);
    let wide = steps.iter().any(|s| *s > 255);
    match known {
        Some(i) => w.byte(i as u32 + 2),
        None if wide => {
            w.byte(1);
            steps.iter().for_each(|s| w.bytes(&s.to_le_bytes()));
        }
        None => {
            w.byte(0);
            steps.iter().for_each(|s| w.byte((*s).into()));
        }
    }
}
fn read_steps(r: &mut ByteReader) -> Option<Steps> {
    let steps = match r.byte() {
        0 => core::array::from_fn(|_| r.byte().into()),
        1 => core::array::from_fn(|_| u16::from_le_bytes([r.byte(), r.byte()])),
        i => usual_steps(usize::from(i - 2) / 100 % 2, u32::from(i - 2) % 100 + 1),
    };
    (r.ok() && !steps.contains(&0)).then_some(steps)
}

/// What it takes to read or write a scan.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Head {
    pub width: u32,
    pub height: u32,
    /// All components of the picture; those of the scan are the same, unless it is progressive.
    pub components: Vec<Component>,
    pub steps: [Option<Steps>; 4],
    pub dc: [Codes; 4],
    pub ac: [Codes; 4],
    /// Units between two marks where a reader can begin; 0: none.
    pub restart: u32,
    pub progressive: bool,
}

/// What a scan of a progressive picture brings: some coefficients, or one more bit of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Band {
    pub first: u8,
    pub last: u8,
    /// Bits below this one are left to other scans, and up to that one others have brought them. 0: none has.
    pub low: u8,
    pub high: u8,
}
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Scan {
    /// Numbers of the components in it.
    pub components: Vec<u8>,
    pub band: Band,
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(b.get(at..at + 2)?.try_into().unwrap())))
}

impl Head {
    /// Reads up to the next scan: from the beginning of the file, or from behind another scan. Returns where its data begins. None if
    /// that is nothing that can be made again, or if there is none.
    pub fn read(&mut self, b: &[u8], mut at: usize) -> Option<(Scan, usize)> {
        loop {
            if *b.get(at)? != 0xff {
                return None;
            }
            let kind = *b.get(at + 1)?;
            if kind == 0xff {
                at += 1; // there may be any number of them
                continue;
            }
            if kind == 0xd8 || kind == 0x01 {
                at += 2;
                continue;
            }
            let size = u16_at(b, at + 2)?;
            let own = b.get(at + 4..at + 2 + size)?;
            at += 2 + size;
            match kind {
                0xc0..=0xc2 => self.frame(own, kind == 0xc2)?,
                0xc4 => self.codes(own)?,
                0xdb => self.rounding(own)?,
                0xdd => self.restart = u16_at(own, 0)? as u32,
                0xda => return Some((self.scan(own)?, at)),
                0xe0..=0xef | 0xfe => {}
                // the end, arithmetic coding, pictures without loss, sizes that come later
                _ => return None,
            }
        }
    }
    fn frame(&mut self, b: &[u8], progressive: bool) -> Option<()> {
        if !self.components.is_empty() || *b.first()? != 8 {
            return None;
        }
        (self.height, self.width) = (u16_at(b, 1)? as u32, u16_at(b, 3)? as u32);
        self.progressive = progressive;
        let count = usize::from(*b.get(5)?);
        if self.width == 0 || self.height == 0 || count == 0 || count > MAX_COMPONENTS || b.len() != 6 + 3 * count {
            return None;
        }
        for x in b[6..].chunks_exact(3) {
            let c = Component { id: x[0], wide: x[1] >> 4, high: x[1] & 15, steps: x[2], ..Default::default() };
            let known = self.components.iter().any(|o| o.id == c.id);
            if known || !(1..=4).contains(&c.wide) || !(1..=4).contains(&c.high) || c.steps > 3 {
                return None;
            }
            self.components.push(c);
        }
        self.is_sound().then_some(())
    }
    /// Whether the numbers of the frame and of blocks in a unit make sense.
    pub fn is_sound(&self) -> bool {
        let units = |c: &Component| u32::from(c.wide) * u32::from(c.high);
        let c = &self.components[..];
        !c.is_empty()
            && c.len() <= MAX_COMPONENTS
            && c.iter().all(|c| (1..=4).contains(&c.wide) && (1..=4).contains(&c.high))
            && c.iter().all(|c| c.steps < 4 && c.dc < 4 && c.ac < 4)
            && (c.len() == 1 || c.iter().map(units).sum::<u32>() <= 10)
            && (1..=65535).contains(&self.width)
            && (1..=65535).contains(&self.height)
    }
    fn codes(&mut self, mut b: &[u8]) -> Option<()> {
        while !b.is_empty() {
            let (kind, number) = (b[0] >> 4, usize::from(b[0] & 15));
            let counts: [u8; LONGEST] = b.get(1..17)?.try_into().unwrap();
            let codes = Codes::new(counts, &b[17..])?;
            b = &b[17 + usize::from(codes.used)..];
            *match kind {
                0 => self.dc.get_mut(number)?,
                1 => self.ac.get_mut(number)?,
                _ => return None,
            } = codes;
        }
        Some(())
    }
    fn rounding(&mut self, mut b: &[u8]) -> Option<()> {
        while !b.is_empty() {
            let (wide, number) = (b[0] >> 4, usize::from(b[0] & 15));
            let n = if wide == 0 { 64 } else { 128 };
            let own = b.get(1..1 + n)?;
            let mut steps = [0; 64];
            for (k, s) in steps.iter_mut().enumerate() {
                *s = if wide == 0 { own[k].into() } else { u16_at(own, 2 * k)? as u16 };
            }
            if wide > 1 || steps.contains(&0) {
                return None;
            }
            *self.steps.get_mut(number)? = Some(steps);
            b = &b[1 + n..];
        }
        Some(())
    }
    fn scan(&mut self, b: &[u8]) -> Option<Scan> {
        let count = usize::from(*b.first()?);
        if count == 0 || count > self.components.len() || b.len() != 4 + 2 * count {
            return None;
        }
        let mut scan = Scan::default();
        for x in b[1..1 + 2 * count].chunks_exact(2) {
            let i = self.components.iter().position(|c| c.id == x[0])?;
            // in the order of the frame, as the standard wants it
            if scan.components.last().is_some_and(|last| usize::from(*last) >= i) {
                return None;
            }
            scan.components.push(i as u8);
            let (dc, ac) = (x[1] >> 4, x[1] & 15);
            if dc > 3 || ac > 3 {
                return None;
            }
            (self.components[i].dc, self.components[i].ac) = (dc, ac);
        }
        let end = &b[1 + 2 * count..];
        scan.band = Band { first: end[0], last: end[1], high: end[2] >> 4, low: end[2] & 15 };
        let whole = Band { first: 0, last: 63, high: 0, low: 0 };
        // some programs write nonsense there for pictures that are not progressive, which nobody minds
        if !self.progressive {
            scan.band = whole;
        }
        let x = scan.band;
        let good = if x.first == 0 { x.last == 0 || !self.progressive } else { x.first <= x.last && count == 1 };
        (good && x.last < 64 && x.low < 14 && (x.high == 0 || x.high == x.low + 1)).then_some(scan)
    }

    pub fn most_wide(&self) -> u32 {
        self.components.iter().map(|c| c.wide.into()).max().unwrap_or(1)
    }
    pub fn most_high(&self) -> u32 {
        self.components.iter().map(|c| c.high.into()).max().unwrap_or(1)
    }
    /// Units across and down if a scan has all components in turns, or just one.
    pub fn units(&self, component: Option<usize>) -> (u32, u32) {
        let (wide, high) = (self.most_wide(), self.most_high());
        match component {
            None => (self.width.div_ceil(8 * wide), self.height.div_ceil(8 * high)),
            // one alone has no more blocks than it takes
            Some(i) => {
                let c = &self.components[i];
                let across = (self.width * u32::from(c.wide)).div_ceil(wide);
                let down = (self.height * u32::from(c.high)).div_ceil(high);
                (across.div_ceil(8), down.div_ceil(8))
            }
        }
    }

    /// Units in a row, and rows, of a scan with all components.
    pub fn across(&self) -> u32 {
        self.units((self.components.len() == 1).then_some(0)).0
    }
    pub fn down(&self) -> u32 {
        self.units((self.components.len() == 1).then_some(0)).1
    }

    /// The same as `write_short()`, but in next to nothing if it is like the one before: 0 the same, 1 of another size.
    pub fn write_after(&self, before: Option<&Self>, w: &mut ByteWriter) {
        let alike = |o: &&Self| {
            let same = |a: &Component, b: &Component| {
                (a.wide, a.high) == (b.wide, b.high)
                    && self.steps[usize::from(a.steps) & 3] == o.steps[usize::from(b.steps) & 3]
                    && self.dc[usize::from(a.dc) & 3] == o.dc[usize::from(b.dc) & 3]
                    && self.ac[usize::from(a.ac) & 3] == o.ac[usize::from(b.ac) & 3]
            };
            self.components.len() == o.components.len()
                && self.components.iter().zip(&o.components).all(|(a, b)| same(a, b))
        };
        match before.filter(alike) {
            Some(o) if (o.width, o.height, o.restart) == (self.width, self.height, self.restart) => w.byte(0),
            Some(_) => {
                w.byte(1);
                [self.width, self.height, self.restart].iter().for_each(|n| w.number((*n).into()));
            }
            None => {
                w.byte(2);
                self.write_short(false, w);
            }
        }
    }
    /// None if it cannot be read, and nothing in it if it is the one before.
    pub fn read_after(before: Option<&Self>, r: &mut ByteReader) -> Option<Option<Self>> {
        match r.byte() {
            0 => before.is_some().then_some(None),
            1 => {
                let mut head = before?.clone();
                head.width = r.number_up_to(65535) as u32;
                head.height = r.number_up_to(65535) as u32;
                head.restart = r.number_up_to(65535) as u32;
                (r.ok() && head.is_sound()).then_some(Some(head))
            }
            2 => Self::read_short(r).map(Some),
            _ => None,
        }
    }
    /// What it takes to write a scan with all components again, in few bytes. `named`: also what it takes to read heads of other scans, which
    /// may use codes that this one does not.
    pub fn write_short(&self, named: bool, w: &mut ByteWriter) {
        w.byte(self.components.len() as u32 | u32::from(named) << 3 | u32::from(self.progressive) << 4);
        w.number(self.width.into());
        w.number(self.height.into());
        w.number(self.restart.into());
        for c in &self.components {
            w.byte(u32::from(c.wide - 1) | u32::from(c.high - 1) << 2 | u32::from(c.steps) << 4);
            w.byte(u32::from(c.dc) | u32::from(c.ac) << 4);
            if named {
                w.byte(c.id.into());
            }
        }
        for i in 0..4 {
            if self.components.iter().any(|c| usize::from(c.steps) == i) {
                write_steps(&self.steps[i].unwrap_or([1; 64]), w);
            }
            if named || self.components.iter().any(|c| usize::from(c.dc) == i) {
                write_codes(&self.dc[i], 0, w);
            }
            if named || self.components.iter().any(|c| usize::from(c.ac) == i) {
                write_codes(&self.ac[i], 2, w);
            }
        }
    }
    pub fn read_short(r: &mut ByteReader) -> Option<Self> {
        let kind = r.byte();
        let (count, named) = (usize::from(kind & 7), kind & 8 != 0);
        let mut head = Self {
            progressive: kind & 16 != 0,
            width: r.number_up_to(65535) as u32,
            height: r.number_up_to(65535) as u32,
            restart: r.number_up_to(65535) as u32,
            ..Default::default()
        };
        if count > MAX_COMPONENTS || kind >= 32 {
            return None;
        }
        for i in 0..count {
            let (x, y) = (r.byte(), r.byte());
            head.components.push(Component {
                id: if named { r.byte() } else { i as u8 },
                wide: 1 + (x & 3),
                high: 1 + (x >> 2 & 3),
                steps: x >> 4 & 3,
                dc: y & 3,
                ac: y >> 4 & 3,
            });
        }
        if !r.ok() || !head.is_sound() {
            return None;
        }
        for i in 0..4 {
            if head.components.iter().any(|c| usize::from(c.steps) == i) {
                head.steps[i] = Some(read_steps(r)?);
            }
            if named || head.components.iter().any(|c| usize::from(c.dc) == i) {
                head.dc[i] = read_codes(r)?;
            }
            if named || head.components.iter().any(|c| usize::from(c.ac) == i) {
                head.ac[i] = read_codes(r)?;
            }
        }
        r.ok().then_some(head)
    }
}
/// The usual ones take a single byte. `first`: where to look first for them.
fn write_codes(codes: &Codes, first: usize, w: &mut ByteWriter) {
    match (first..first + 2).find(|i| usual(*i).as_ref() == Some(codes)) {
        _ if codes.is_empty() => w.byte(NO_CODES.into()),
        Some(i) => w.byte(i as u32 + 1),
        None => {
            w.byte(0);
            codes.write(w);
        }
    }
}
/// A progressive picture may bring them later.
const NO_CODES: u8 = 255;
fn read_codes(r: &mut ByteReader) -> Option<Codes> {
    match r.byte() {
        0 => Codes::read(r),
        NO_CODES => Some(Codes::default()),
        i => usual(usize::from(i) - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        for i in 0..4 {
            let c = usual(i).unwrap();
            let mut list = Vec::new();
            c.each(|s, code, n| list.push((s, code, n)));
            assert_eq!(list.len(), if i < 2 { 12 } else { 162 });
            // no code begins with another one
            for (k, a) in list.iter().enumerate() {
                assert!(a.1 < 1 << a.2);
                assert!(list[k + 1..].iter().all(|b| b.2 >= a.2 && b.1 >> (b.2 - a.2) != a.1));
            }
        }
        let mut counts = [0; LONGEST];
        assert!(Codes::new(counts, &[]).is_none());
        counts[0] = 3;
        assert!(Codes::new(counts, &[1, 2, 3]).is_none(), "three codes of one bit");
        counts[0] = 2;
        assert!(Codes::new(counts, &[1, 1]).is_none(), "the same twice");
        assert!(Codes::new(counts, &[1]).is_none() && Codes::new(counts, &[1, 2]).is_some());
    }
    #[test]
    fn short_heads() {
        let mut head = Head { width: 300, height: 7, restart: 9, ..Default::default() };
        for (i, (wide, high)) in [(2, 2), (1, 1), (1, 1)].into_iter().enumerate() {
            let table = u8::from(i != 0);
            head.components.push(Component { id: i as u8, wide, high, steps: table, dc: table, ac: table });
        }
        (head.dc[0], head.dc[1]) = (usual(0).unwrap(), usual(1).unwrap());
        (head.steps[0], head.steps[1]) = (Some(usual_steps(0, 90)), Some([7; 64]));
        let mut counts = [0; LONGEST];
        counts[1] = 3;
        (head.ac[0], head.ac[1]) = (usual(2).unwrap(), Codes::new(counts, &[0, 1, 0x11]).unwrap());
        let mut w = ByteWriter::new();
        head.write_short(false, &mut w);
        assert!(w.len() < 110);
        let mut r = ByteReader::new(w.data());
        assert_eq!(Head::read_short(&mut r).unwrap(), head);
        assert!(r.ok() && r.at_end());
        for n in 0..w.len() {
            assert!(Head::read_short(&mut ByteReader::new(&w.data()[..n])).is_none(), "{n}");
        }
        assert_eq!((head.units(None), head.units(Some(0)), head.units(Some(1))), ((19, 1), (38, 1), (19, 1)));
    }
}
