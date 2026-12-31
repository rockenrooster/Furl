//! Packers of DEFLATE as they are found in the world: they do what `replay` foretells, and now and then something else.
use furl_engine::archive::other::crc32;
use furl_engine::codec::replay::codes::*;
use furl_engine::codec::replay::foresight::*;

use crate::handmade::{adler32, join, number};
use crate::{Content, Kind, Rng};

#[derive(Clone, Debug)]
pub struct Packer {
    /// Its number among those that are known.
    pub manner: usize,
    /// Tokens or bytes in a block.
    pub block: usize,
    /// Of its blocks: 0 is stored, 1 has the usual codes, 2 its own.
    pub kinds: &'static [u8],
    /// One of so many tokens is one that nobody expects.
    pub surprise: Option<usize>,
    /// Makes codes in its own way.
    pub odd_codes: bool,
    /// One of so many matches ends before it has to, as with those who look for the shortest way.
    pub cuts: Option<usize>,
}
impl Packer {
    /// Everything as foretold.
    pub fn usual(manner: usize) -> Self {
        Self { manner, block: 16_383, kinds: &[2], surprise: None, odd_codes: false, cuts: None }
    }
    pub fn any(rng: &mut Rng) -> Self {
        let mut p = Self::usual(rng.below(MANNERS.len()));
        if rng.one_in(3) {
            p.kinds = rng.pick(&[&[2u8][..], &[1], &[0, 1, 2], &[2, 2, 0]]);
            p.block = 1 + rng.size(30_000).max(40);
            p.surprise = rng.one_in(2).then(|| 3 + rng.size(1000));
            p.odd_codes = rng.one_in(4);
        }
        p
    }
    pub fn pack(&self, bytes: &[u8], rng: &mut Rng) -> Vec<u8> {
        self.try_to_pack(bytes, rng).0
    }
    /// Also tells whether it takes no longer than anybody is ready to: otherwise nobody opens this stream again.
    pub fn try_to_pack(&self, bytes: &[u8], rng: &mut Rng) -> (Vec<u8>, bool) {
        let mut out = vec![0u8; bytes.len() * 2 + 1000 + (bytes.len() / self.block + bytes.len() / PART) * 200];
        let mut to = BitWriter::new(&mut out, 0, 0);
        let mut chains = Chains::new();
        let mut foresight = Foresight::new(bytes, MANNERS[self.manner], 0, 0, &mut chains);
        let usual = usual_codes();
        let mut at = 0;
        let mut stop = if MANNERS[self.manner].parts { PART.min(bytes.len()) } else { bytes.len() };
        loop {
            let (kind, begin) = (*rng.pick(self.kinds), at);
            if kind == 0 {
                let n = (stop - at).min(self.block).min(65535);
                at += n;
                to.put(u32::from(at == bytes.len()), 3);
                to.to_byte_border();
                to.put(n as u32, 16);
                to.put(!n as u32 & 0xffff, 16);
                to.bytes(&bytes[begin..at]);
                foresight.stored(n, at);
            } else {
                let (mut list, mut often) = (Vec::new(), Often::default());
                while at < stop && list.len() < self.block {
                    let mut token = foresight.guess(at);
                    let mut is_odd = self.surprise.is_some_and(|n| rng.one_in(n));
                    if is_odd {
                        token = surprise(&bytes[..stop], at, rng);
                    }
                    if token.length > 3 && self.cuts.is_some_and(|n| rng.one_in(n)) {
                        token.length = 3 + rng.below(usize::from(token.length) - 3) as u16;
                        is_odd = true;
                    }
                    foresight.settle(at, token, !is_odd);
                    often.count(token, bytes[at]);
                    list.push(token);
                    at += usize::from(token.length);
                }
                to.put(u32::from(at == bytes.len()) | u32::from(kind) << 1, 3);
                if self.odd_codes {
                    often.literals.iter_mut().for_each(|x| *x += u32::from(*x != 0) * 3);
                }
                let own = often.codes();
                if kind == 2 {
                    own.write(&mut to);
                }
                let mut p = begin;
                let put = |s: usize, to: &mut BitWriter| {
                    assert!(if kind == 2 { own.literals.put(s, to) } else { usual.0.put(s, to) });
                };
                for token in list {
                    if token.is_match() {
                        let (s, more, bits) = length_symbol(token.length);
                        put(s, &mut to);
                        to.put(more, bits);
                        let (s, more, bits) = distance_symbol(token.distance);
                        assert!(if kind == 2 { own.distances.put(s, &mut to) } else { usual.1.put(s, &mut to) });
                        to.put(more, bits);
                    } else {
                        put(bytes[p].into(), &mut to);
                    }
                    p += usize::from(token.length);
                }
                put(256, &mut to);
            }
            if at == bytes.len() {
                break;
            }
            if at == stop {
                to.put(0, 3);
                to.to_byte_border();
                to.put(0xffff_0000, 32);
                foresight.stored(0, at);
                stop = (at + PART).min(bytes.len());
            }
        }
        to.to_byte_border();
        let n = to.finish().unwrap();
        out.truncate(n);
        (out, foresight.is_patient())
    }
}
/// A byte, or any match that is there.
fn surprise(bytes: &[u8], at: usize, rng: &mut Rng) -> Token {
    let distance = 1 + rng.below(at.clamp(1, WINDOW));
    let most = LONGEST.min(bytes.len() - at);
    let n = (0..most).take_while(|k| at >= distance && bytes[at + k] == bytes[at + k - distance]).count();
    if n < 3 {
        return Token::BYTE;
    }
    Token { length: 3 + rng.below(n - 2) as u16, distance: distance as u16 }
}

/// Where such streams are found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wrap {
    /// A member of a ZIP file, without the directory at its end.
    Zip,
    Gzip,
    Zlib,
    /// In one chunk or in several slices.
    Png,
}
impl Wrap {
    pub const ALL: [Wrap; 4] = [Wrap::Zip, Wrap::Gzip, Wrap::Zlib, Wrap::Png];

    pub fn around(self, stream: &[u8], bytes: &[u8], rng: &mut Rng) -> Vec<u8> {
        let (sum, size) = (number(crc32(0, bytes).into(), 4), number(bytes.len() as u64, 4));
        match self {
            Wrap::Zip => {
                let name = format!("member {}", rng.below(1000));
                let sizes = [&number(stream.len() as u64, 4)[..], &size, &number(name.len() as u64, 2)].concat();
                join(&[b"PK\x03\x04\x14\0\0\0\x08\0\x21\x5a\0\x60", &sum, &sizes, b"\0\0", name.as_bytes(), stream])
            }
            Wrap::Gzip => join(&[b"\x1f\x8b\x08\x08\0\0\0\0\0\x0bname\0", stream, &sum, &size]),
            Wrap::Zlib => join(&[b"\x78\x9c", stream, &adler32(bytes).to_be_bytes()]),
            // a single line of grey dots
            Wrap::Png => Self::png((bytes.len().max(1) as u32 - 1, 1, 8, 0), stream, bytes, rng),
        }
    }
    /// `size`: width and height, bits of a value, and what kind of colours it has.
    fn png((width, height, depth, colours): (u32, u32, u8, u8), stream: &[u8], bytes: &[u8], rng: &mut Rng) -> Vec<u8> {
        let all = join(&[b"\x78\x5e", stream, &adler32(bytes).to_be_bytes()]);
        // as they are usually cut, and small ones into very small slices now and then
        let slice = match rng.below(4) {
            0 if all.len() < 20_000 => 1 + rng.size(2000),
            0 | 1 => all.len(),
            2 => 8192,
            _ => 65536,
        };
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let head = join(&[&width.to_be_bytes(), &height.to_be_bytes(), &[depth, colours, 0, 0, 0]]);
        for (name, data) in core::iter::once((b"IHDR", &head[..]))
            .chain(all.chunks(slice).map(|x| (b"IDAT", x)))
            .chain([(b"IEND", &[][..])])
        {
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(join(&[name, data]));
            out.extend(crc32(crc32(0, name), data).to_be_bytes());
        }
        out
    }
}

/// A picture as it is before a PNG file is packed: in front of every line a byte that says what was taken away from each byte of it.
#[derive(Clone)]
pub struct Drawing {
    pub width: u32,
    pub height: u32,
    pub depth: u8,
    /// 0 grey, 2 red, green and blue, 3 numbers of colours, 4 grey and how much one sees of it, 6 colours with that.
    pub colours: u8,
    pub content: Vec<u8>,
}
impl Drawing {
    /// `dots(line, byte)`: of the picture itself, the high byte first if a value has two. `filter(line)`: 0 to 4.
    pub fn new(
        (width, height, depth, colours): (u32, u32, u8, u8), dots: &mut dyn FnMut(usize, usize) -> u8,
        filter: &mut dyn FnMut(usize) -> u8,
    ) -> Self {
        let values = [1, 0, 3, 1, 2, 0, 4][usize::from(colours)];
        let size = (width as usize * values * usize::from(depth)).div_ceil(8);
        let step = (values * usize::from(depth)).div_ceil(8);
        let (mut content, mut above) = (Vec::new(), vec![0u8; size]);
        for y in 0..height as usize {
            let line: Vec<u8> = (0..size).map(|x| dots(y, x)).collect();
            let kind = filter(y);
            content.push(kind);
            for x in 0..size {
                // the words of the standard: a is to the left, b above, c above and to the left
                let before = |line: &[u8]| if x >= step { i32::from(line[x - step]) } else { 0 };
                let (a, b, c) = (before(&line), i32::from(above[x]), before(&above));
                let guess = match kind {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => (a + b) / 2,
                    _ => {
                        let p = a + b - c;
                        let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                        if pa <= pb && pa <= pc {
                            a
                        } else if pb <= pc {
                            b
                        } else {
                            c
                        }
                    }
                };
                content.push(line[x].wrapping_sub(guess as u8));
            }
            above = line;
        }
        Self { width, height, depth, colours, content }
    }
    /// Smooth with a little noise, or made of `kind`, and about so many bytes of it.
    pub fn any(content: &mut Content, size: usize) -> Self {
        let (depth, colours) = *content.rng.pick(&[
            (8, 6),
            (8, 2),
            (8, 3),
            (8, 0),
            (8, 4),
            (16, 2),
            (16, 6),
            (16, 0),
            (4, 3),
            (1, 0),
            (8, 6),
        ]);
        let width = 1 + content.rng.size(if size > 50_000 { 1500 } else { 200 });
        let values = [1, 0, 3, 1, 2, 0, 4][usize::from(colours)];
        let line = (width * values * usize::from(depth)).div_ceil(8);
        let height = (size / (line + 1)).max(1);
        let smooth = content.rng.one_in(2);
        let kind = *content.rng.pick(&[Kind::Zeros, Kind::Random, Kind::Repeats, Kind::Picture, Kind::Text]);
        let other = if smooth { Vec::new() } else { content.make(kind, line * height) };
        let rng = &mut content.rng;
        let noise = 1 + rng.below(6);
        let same = (rng.one_in(3)).then(|| rng.below(5) as u8);
        let mut noises = Rng::from(rng.number());
        let mut dots = |y: usize, x: usize| match other.get(y * line + x) {
            Some(b) => *b,
            None => (x / 3 + y * 2 + noises.below(noise)) as u8,
        };
        let head = (width as u32, height as u32, depth, colours);
        Self::new(head, &mut dots, &mut |_| same.unwrap_or_else(|| rng.below(5) as u8))
    }
    /// The file with it, for a stream that somebody has made of the content.
    pub fn file(&self, stream: &[u8], rng: &mut Rng) -> Vec<u8> {
        Wrap::png((self.width, self.height, self.depth, self.colours), stream, &self.content, rng)
    }
}
