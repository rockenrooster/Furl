//! Packers of DEFLATE as they are found in the world: they do what `replay` foretells, and now and then something else.
use furl_engine::archive::other::crc32;
use furl_engine::codec::replay::codes::*;
use furl_engine::codec::replay::foresight::*;

use crate::Rng;
use crate::handmade::{join, number};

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
}
impl Packer {
    /// Everything as foretold.
    pub fn usual(manner: usize) -> Self {
        Self { manner, block: 16_383, kinds: &[2], surprise: None, odd_codes: false }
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
                    let is_odd = self.surprise.is_some_and(|n| rng.one_in(n));
                    if is_odd {
                        token = surprise(&bytes[..stop], at, rng);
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
            Wrap::Zlib => join(&[b"\x78\x9c", stream, &sum]),
            Wrap::Png => {
                let all = join(&[b"\x78\x5e", stream, &sum]);
                // as they are usually cut, and small ones into very small slices now and then
                let slice = match rng.below(4) {
                    0 if all.len() < 20_000 => 1 + rng.size(2000),
                    0 | 1 => all.len(),
                    2 => 8192,
                    _ => 65536,
                };
                let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
                // a single line of grey dots
                let mut head = (bytes.len().max(1) as u32 - 1).to_be_bytes().to_vec();
                head.extend([0, 0, 0, 1, 8, 0, 0, 0, 0]);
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
    }
}
