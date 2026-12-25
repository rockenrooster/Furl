//! Made-up contents of all kinds.
use furl_engine::codec::samples::{self, Shape};

use crate::{Packer, Rng, Wrap, photo};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Zeros,
    Random,
    Text,
    Code,
    Table,
    Program,
    Repeats,
    Sound,
    Picture,
    Dense,
    Wide,
    Foreign,
    Keys,
    Packed,
    Photos,
    Mixed,
}
impl Kind {
    pub const ALL: [Kind; 16] = {
        use Kind::*;
        [
            Zeros, Random, Text, Code, Table, Program, Repeats, Sound, Picture, Dense, Wide, Foreign, Keys, Packed,
            Photos, Mixed,
        ]
    };
}

pub struct Content {
    pub rng: Rng,
    words: Vec<String>,
    /// This one, and some of Windows if they are there: also for 32 bits.
    programs: Vec<Vec<u8>>,
}
impl Content {
    pub fn new(name: &str) -> Self {
        let mut rng = Rng::new(name);
        let letter = |rng: &mut Rng| (b'a' + rng.below(26).min(rng.below(26)) as u8) as char;
        let words = (0..700).map(|_| (0..2 + rng.below(9)).map(|_| letter(&mut rng)).collect()).collect();
        let windows = std::env::var("SystemRoot").unwrap_or_default();
        let others = ["SysWOW64\\msvcrt.dll", "System32\\shlwapi.dll"].map(|s| format!("{windows}\\{s}").into());
        let programs = [std::env::current_exe().unwrap()].into_iter().chain(others);
        let programs = programs.filter_map(|p| std::fs::read(p).ok()).filter(|b| !b.is_empty()).collect();
        Self { rng, words, programs }
    }
    /// Some words come much more often than others.
    fn word(&mut self) -> &str {
        let most = 1 + self.rng.below(self.words.len());
        &self.words[self.rng.below(most)]
    }
    pub fn any(&mut self, n: usize) -> Vec<u8> {
        let kind = *self.rng.pick(&Kind::ALL);
        self.make(kind, n)
    }
    pub fn make(&mut self, kind: Kind, n: usize) -> Vec<u8> {
        let mut b = Vec::with_capacity(n + 64);
        match kind {
            Kind::Zeros => b.resize(n, 0),
            Kind::Random => {
                while b.len() < n {
                    b.extend_from_slice(&self.rng.number().to_le_bytes());
                }
            }
            Kind::Text => {
                while b.len() < n {
                    let at = b.len();
                    b.extend_from_slice(self.word().as_bytes());
                    if self.rng.one_in(9) {
                        b[at].make_ascii_uppercase();
                    }
                    let end = if self.rng.one_in(11) {
                        ". "
                    } else if self.rng.one_in(14) {
                        "\r\n"
                    } else {
                        " "
                    };
                    b.extend_from_slice(end.as_bytes());
                }
            }
            Kind::Code => {
                while b.len() < n {
                    let (r, w) = (&mut self.rng, &self.words);
                    let (a, c, number, d) = (r.below(40), r.below(9), r.below(100), r.below(30));
                    let line = format!("    if ({}_{} == {number}) return {};\n", w[a], w[c], w[d]);
                    b.extend_from_slice(line.as_bytes());
                }
            }
            Kind::Table => {
                for i in 0.. {
                    if b.len() >= n {
                        break;
                    }
                    let row = [i, 1000 + i * 7 + self.rng.below(5) as u32, self.rng.below(300) as u32, 0x3f80_0000];
                    row.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
                }
            }
            Kind::Program => {
                while b.len() < n {
                    let program = self.rng.pick(&self.programs);
                    let (size, left) = (program.len(), n - b.len());
                    let at = if size > left { self.rng.below(size - left) } else { 0 };
                    b.extend_from_slice(&program[at..size.min(at + left)]);
                }
            }
            Kind::Repeats => {
                let size = 700 + self.rng.below(3000);
                let part = self.make(Kind::Random, size);
                while b.len() < n {
                    b.extend_from_slice(&part);
                    if self.rng.one_in(4) {
                        b.extend_from_slice(self.rng.pick(&self.words).as_bytes());
                    }
                }
            }
            // two channels, mostly of 16 bits; every other one has a head that says so
            Kind::Sound => {
                let of = self.rng.below(8);
                if self.rng.one_in(2) {
                    b = head_of_sound(of, n as u32);
                }
                for i in 0u32.. {
                    if b.len() >= n {
                        break;
                    }
                    for pitch in [97, 131] {
                        let at = i.wrapping_mul(pitch) % 32768;
                        let wave = if at < 16384 { at } else { 32768 - at };
                        let v = (wave / 2) as i32 - 4096 + self.rng.below(32) as i32;
                        let more = v << 8 | self.rng.below(256) as i32;
                        match of {
                            // 24 bits: all of them, or some that are always zero
                            0 => b.extend_from_slice(&more.to_le_bytes()[..3]),
                            1 => b.extend_from_slice(&(v << 6).to_be_bytes()[1..]),
                            2 => b.extend_from_slice(&(more << 8).to_le_bytes()),
                            // floats: as they come out of a file of 16 bits, and louder
                            3 => b.extend_from_slice(&(v as f32 / 32768.0).to_le_bytes()),
                            4 => b.extend_from_slice(&(v as f32 * 5.3e-5).to_le_bytes()),
                            _ => b.extend_from_slice(&(v as i16).to_le_bytes()),
                        }
                    }
                }
            }
            // three colours, 200 dots to a row
            Kind::Picture => {
                for dot in 0.. {
                    if b.len() >= n {
                        break;
                    }
                    let (x, y) = ((dot % 200) as f64, (dot / 200 % 90) as f64);
                    for colour in [0.0, 0.9, 1.8] {
                        let v = 100.0 + 50.0 * (x * 0.03 + colour).sin() + y + self.rng.below(4) as f64;
                        b.push(v as u8);
                    }
                }
            }
            // like the pictures of a camera: not random, but next to nothing can be saved
            Kind::Dense => {
                while b.len() < n {
                    let r = self.rng.number();
                    b.push(if r % 10 != 0 { (r >> 8) as u8 } else { (r >> 8) as u8 & 0xf0 });
                }
            }
            // UTF-16 with its mark, and now and then a letter of another kind
            Kind::Wide => {
                b.extend_from_slice(b"\xff\xfe");
                while b.len() < n {
                    let word = self.word().to_string() + " ";
                    for c in word.encode_utf16() {
                        let c = if self.rng.one_in(99) { self.rng.number() as u16 } else { c };
                        b.extend_from_slice(&c.to_le_bytes());
                    }
                    if self.rng.one_in(5000) {
                        b.push(7); // the rest lies one byte further on
                    }
                }
            }
            // UTF-8 with two bytes to a letter
            Kind::Foreign => {
                while b.len() < n {
                    let word: String =
                        self.word().bytes().map(|c| char::from_u32(0x430 + u32::from(c - b'a')).unwrap()).collect();
                    b.extend_from_slice(word.as_bytes());
                    b.extend_from_slice(if self.rng.one_in(11) { b".\n" } else { b" " });
                }
            }
            // values that look random and come again and again, sometimes with a number beside them
            Kind::Keys => {
                let (width, number) = (*self.rng.pick(&[8, 12, 16, 20, 32]), self.rng.one_in(3));
                let values = self.make(Kind::Random, width * (1 + n / width / 8));
                for i in 0u32.. {
                    if b.len() >= n {
                        break;
                    }
                    let at = self.rng.below(values.len() / width) * width;
                    b.extend_from_slice(&values[at..at + width]);
                    if number {
                        b.extend_from_slice(&i.to_le_bytes());
                    }
                }
            }
            // streams of DEFLATE as in ZIP files, pictures and the like, and some bytes in between
            Kind::Packed => {
                while b.len() < n {
                    let kind = Kind::ALL[self.rng.below(Kind::ALL.len() - 1)];
                    let size = 1 + self.rng.below((3 * n).min(2 << 20));
                    let content = self.make(kind, size);
                    let stream = Packer::any(&mut self.rng).pack(&content, &mut self.rng);
                    let wrap = *self.rng.pick(&Wrap::ALL);
                    b.extend(wrap.around(&stream, &content, &mut self.rng));
                    for _ in 0..self.rng.below(12) {
                        b.push(self.rng.number() as u8);
                    }
                }
            }
            // JPEG files, one behind the other, with some bytes in between
            Kind::Photos => {
                while b.len() < n {
                    b.extend(photo(&mut self.rng));
                    for _ in 0..self.rng.below(5) {
                        b.push(self.rng.number() as u8);
                    }
                }
            }
            Kind::Mixed => {
                while b.len() < n {
                    let kind = Kind::ALL[self.rng.below(Kind::ALL.len() - 1)];
                    let size = 1 + self.rng.below(n / 3 + 1);
                    b.extend_from_slice(&self.make(kind, size));
                }
            }
        }
        b.truncate(n);
        b
    }
}

/// Content that makes sorting and the search for repeats work hard.
pub fn hard_content(n: usize, rng: &mut Rng) -> Vec<u8> {
    let first = if rng.one_in(2) { b'a' } else { rng.number() as u8 };
    let most = if rng.one_in(2) { 4 } else { 256 };
    let letters = 1 + rng.below(most);
    let letter = |rng: &mut Rng| first.wrapping_add(rng.below(letters) as u8);
    let mut b = Vec::new();
    match rng.below(8) {
        // a period
        0 => {
            let p = 1 + rng.size(n);
            while b.len() < n {
                b.push(if b.len() < p { letter(rng) } else { b[b.len() - p] });
            }
        }
        // the words of Fibonacci
        1 => {
            let mut before = vec![letter(rng)];
            b = vec![before[0], letter(rng)];
            while b.len() < n {
                let next = [&b[..], &before].concat();
                before = std::mem::replace(&mut b, next);
            }
        }
        // the sequence of Thue and Morse
        2 => {
            let two = [letter(rng), letter(rng)];
            b.extend((0..n).map(|i| two[i.count_ones() as usize & 1]));
        }
        // runs that get longer and longer
        3 => {
            let (step, mut k) = (rng.below(20), 1);
            while b.len() < n {
                b.resize(b.len() + k, letter(rng));
                b.push(letter(rng));
                k += step;
            }
        }
        // a few blocks in any order
        4 => {
            let size = 1 + rng.size(100_000);
            let count = 1 + rng.below(20);
            let blocks: Vec<Vec<u8>> = (0..count).map(|_| (0..size).map(|_| letter(rng)).collect()).collect();
            while b.len() < n {
                b.extend_from_slice(rng.pick(&blocks));
            }
        }
        // the same forwards and backwards
        5 => {
            while b.len() < n {
                b.push(if b.len() <= n / 2 { letter(rng) } else { b[n - b.len()] });
            }
        }
        // counting
        6 => {
            let first = rng.number() as u32;
            for i in 0..n.div_ceil(4) as u32 {
                let v = first.wrapping_add(i);
                b.extend(if letters & 1 != 0 { v.to_le_bytes() } else { v.to_be_bytes() });
            }
        }
        _ => b.extend((0..n).map(|_| letter(rng))),
    }
    b.resize(n, 0);
    if n != 0 && rng.one_in(2) {
        for _ in 0..rng.below(1000) {
            let at = rng.below(n);
            b[at] = letter(rng);
        }
    }
    b
}

/// Some way to take data as samples: all of them have to work with whatever comes, but `settle()` may say no to floats.
pub fn any_shape(rng: &mut Rng) -> Shape {
    let (width, float) =
        *rng.pick(&[(1, false), (2, false), (1, false), (2, false), (3, false), (4, false), (4, true)]);
    let rows = if rng.one_in(8) { samples::MAX_ROW - samples::MIN_ROW } else { 700 } as usize;
    Shape {
        width,
        float,
        big: rng.one_in(2),
        negative: float || rng.one_in(2),
        channels: 1 + rng.below(samples::MAX_CHANNELS) as u8,
        row: if width > 2 || rng.one_in(2) { 0 } else { samples::MIN_ROW + rng.below(rows) as u32 },
        skip: rng.below(64) as u32,
        ..Default::default()
    }
}

/// What stands before so many bytes of `Kind::Sound`: as in a WAV file, or in AIFF if the high bytes come first.
fn head_of_sound(of: usize, size: u32) -> Vec<u8> {
    if of == 1 {
        let comm = [&[0, 0, 0, 18, 0, 2][..], &(size / 6).to_be_bytes(), &[0, 24], &[0; 10]].concat();
        let ssnd = [&(size + 8).to_be_bytes()[..], &[0; 8]].concat();
        return [b"FORM", &(size + 46).to_be_bytes()[..], b"AIFFCOMM", &comm, b"SSND", &ssnd].concat();
    }
    let (tag, bytes): (u16, u16) = [(1, 3), (0, 0), (1, 4), (3, 4), (3, 4)].get(of).copied().unwrap_or((1, 2));
    let format = [tag, 2, 0xac44, 0, 0, 0, 2 * bytes, 8 * bytes].map(u16::to_le_bytes).concat();
    let fmt = [&b"WAVEfmt "[..], &16u32.to_le_bytes(), &format].concat();
    [b"RIFF", &(size + 36).to_le_bytes()[..], &fmt, b"data", &size.to_le_bytes()].concat()
}
