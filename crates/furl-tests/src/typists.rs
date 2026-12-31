//! Bytes set in letters as other programs do it: base64 and hexadecimal numbers. Written bit by bit, so that it has nothing in common with how Furl does it.
use furl_engine::codec::replay::letters::{self, Inner, Run};
use furl_engine::codec::replay::{Effort, follow, note, recognise};

use super::{Content, Kind, Packer, Rng, Wrap};

#[derive(Clone, Debug)]
pub struct Typist {
    /// 64 or 16 of them.
    pub letters: &'static str,
    /// With `=` up to a multiple of four letters.
    pub fills: bool,
    /// Letters in a line, 0: all in one. The first one may have fewer.
    pub width: usize,
    pub first: usize,
    pub between: Vec<u8>,
}
impl Typist {
    pub const BASE64: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    pub const SMALL: &str = "0123456789abcdef";
    pub const CAPITAL: &str = "0123456789ABCDEF";

    /// As e-mails have it.
    pub fn of_mail() -> Self {
        Self { letters: Self::BASE64, fills: true, width: 76, first: 76, between: b"\r\n".to_vec() }
    }
    pub fn any(rng: &mut Rng) -> Self {
        let letters = *rng.pick(&[Self::BASE64, Self::BASE64, Self::SMALL, Self::CAPITAL]);
        let between: &[&[u8]] =
            &[b"\n", b"\r\n", b"\\n", b"\\r\\n", b"\r\n        ", b"\",\n      \"", b"\\n\",\n   \"", b"\n\t"];
        let between = rng.pick(between).to_vec();
        let odd = 60 + rng.below(200);
        let width = *rng.pick(&[0, 0, 60, 64, 64, 72, 76, 76, 76, 80, 128, 1000, odd]);
        let first = if width != 0 && rng.one_in(3) { 16 + rng.below(width - 15) } else { width };
        Self { letters, fills: letters.len() == 64 && !rng.one_in(3), width, first, between }
    }
    pub fn set(&self, bytes: &[u8]) -> Vec<u8> {
        let (letters, wide) = (self.letters.as_bytes(), self.letters.len().ilog2());
        let mut all: Vec<u8> = Vec::with_capacity(bytes.len() * 2 + 4);
        // bits that no letter has yet, and how many
        let (mut bits, mut n) = (0u32, 0);
        for b in bytes {
            (bits, n) = (bits << 8 | u32::from(*b), n + 8);
            while n >= wide {
                n -= wide;
                all.push(letters[(bits >> n) as usize % letters.len()]);
            }
        }
        if n != 0 {
            all.push(letters[(bits << (wide - n)) as usize % letters.len()]);
        }
        while self.fills && all.len() % 4 != 0 {
            all.push(b'=');
        }
        if self.width == 0 {
            return all;
        }
        let (first, rest) = all.split_at(self.first.min(all.len()));
        let mut text = first.to_vec();
        for line in rest.chunks(self.width) {
            text.extend_from_slice(&self.between);
            text.extend_from_slice(line);
        }
        text
    }
}

/// All runs of letters that Furl finds in a file.
pub fn runs_of_letters(file: &[u8]) -> Vec<Run> {
    let (mut all, mut places) = (Vec::new(), Vec::new());
    letters::stretches(file, 0..file.len(), |x| places.push(x));
    letters::runs(file, places, 0, letters::MOST, |x| all.push(x));
    assert!(all.windows(2).all(|x| x[0].at + x[0].size <= x[1].at), "one in the other: {all:?}");
    all
}
/// Some text, and behind it so many members of ZIP files with up to `most` bytes of content each. Also where their packed bytes begin.
pub fn bytes_with_streams(content: &mut Content, count: usize, most: usize) -> (Vec<u8>, Vec<usize>) {
    let mut bytes = content.make(Kind::Text, 700);
    let mut streams = Vec::new();
    for _ in 0..count {
        let size = 2000 + content.rng.below(most);
        let data = content.make(Kind::Code, size);
        let stream = Packer::usual(5).pack(&data, &mut content.rng);
        let file = Wrap::Zip.around(&stream, &data, &mut content.rng);
        let at = file.windows(stream.len()).position(|w| w == stream).unwrap();
        streams.push(bytes.len() + at);
        bytes.extend(file);
    }
    (bytes, streams)
}
/// Everything packed that begins at one of these places, with notes about its packer, and then all contents. `cut`: in parts of about so many bytes.
pub fn opened_in(bytes: &[u8], streams: &[usize], cut: u64) -> (Vec<Inner>, Vec<u8>) {
    let (mut inner, mut contents) = (Vec::new(), Vec::new());
    for &at in streams {
        let (units, _) = follow([&bytes[at..], &[]], 0, &[], cut, u64::MAX);
        let mut manner = recognise(&bytes[at..], &units[0], 0, Effort::Quick).expect("a strange packer");
        for u in &units {
            let mut content = vec![0; u.size as usize];
            let notes = note(&bytes[at..], u, &mut content, &mut manner, true, Effort::Quick).expect("strange");
            let place = u.bytes();
            inner.push(Inner {
                at: at + place.start as usize,
                size: (place.end - place.start) as usize,
                slices: Vec::new(),
                content: content.len(),
                window: u.window.len(),
                notes,
            });
            contents.extend(content);
        }
    }
    (inner, contents)
}

/// An e-mail with several things attached to it, some of them packed. `n`: about how much.
pub fn any_mail(content: &mut Content, n: usize) -> Vec<u8> {
    let typist = if content.rng.one_in(2) { Typist::of_mail() } else { Typist::any(&mut content.rng) };
    let mut mail = content.make(Kind::Text, 300);
    while mail.len() < n {
        mail.extend_from_slice(b"\r\n--=_part\r\nContent-Transfer-Encoding: base64\r\n\r\n");
        let kind = *content.rng.pick(&[Kind::Text, Kind::Table, Kind::Program, Kind::Random, Kind::Code]);
        let size = 1 + content.rng.below(n);
        let bytes = content.make(kind, size);
        let attached = if content.rng.one_in(3) {
            bytes
        } else {
            let stream = Packer::any(&mut content.rng).pack(&bytes, &mut content.rng);
            content.rng.pick(&Wrap::ALL).around(&stream, &bytes, &mut content.rng)
        };
        mail.extend(typist.set(&attached));
    }
    mail.extend_from_slice(b"\r\n--=_part--\r\n");
    mail
}
