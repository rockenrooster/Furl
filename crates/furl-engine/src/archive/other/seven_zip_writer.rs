//! Writes 7z archives, packed with LZMA2. With a password everything is encrypted, the names as well.
//!
//! The format is described by 7-Zip's 7zFormat.txt: the packed contents, then a header that says what is in them, and in
//! front of all of it where that header lies.
use core::sync::atomic::Ordering;

use super::pack::{Method, ParallelPacker, dictionary, pack_part};
use super::write::{New, Writer};
use super::zip::crc32;
use crate::archive::attributes::FOLDER;
use crate::archive::crypto::SevenZipCipher;
use crate::archive::io::File;
use crate::archive::progress::Status;
use crate::base::Res;
use crate::base::heap::{self, Roomy};
use crate::base::pool::Pool;
use crate::{Errc, Error, Level, StopToken};

const END: u8 = 0x00;
const HEADER: u8 = 0x01;
const MAIN_STREAMS: u8 = 0x04;
const FILES: u8 = 0x05;
const PACK_INFO: u8 = 0x06;
const UNPACK_INFO: u8 = 0x07;
const SUB_STREAMS: u8 = 0x08;
const SIZES: u8 = 0x09;
const CHECKSUMS: u8 = 0x0a;
const FOLDERS: u8 = 0x0b;
const UNPACK_SIZES: u8 = 0x0c;
const COUNTS: u8 = 0x0d;
const NO_STREAM: u8 = 0x0e;
const NO_CONTENT: u8 = 0x0f;
const NAMES: u8 = 0x11;
const MODIFIED: u8 = 0x14;
const ATTRIBUTES: u8 = 0x15;
const PACKED_HEADER: u8 = 0x17;
const START_SIZE: u64 = 32;

#[derive(Default)]
struct Out(Vec<u8>);
impl Out {
    fn byte(&mut self, v: u8) {
        self.0.add(v);
    }
    fn put(&mut self, b: &[u8]) {
        self.0.add_all(b);
    }
    /// The first byte tells with its upper bits how many more there are.
    fn number(&mut self, v: u64) {
        let more = (0..8).find(|&more| v < 1 << (7 * (more + 1))).unwrap_or(8);
        let marks = !(0xffu32 >> more) as u8;
        self.byte(marks | if more < 8 { (v >> (8 * more)) as u8 } else { 0 });
        self.put(&v.to_le_bytes()[..more]);
    }
    /// The first one is the highest.
    fn bits(&mut self, v: &[bool]) {
        for some in v.chunks(8) {
            self.byte(some.iter().enumerate().fold(0, |x, (k, &b)| x | u8::from(b) << (7 - k)));
        }
    }
    fn property(&mut self, id: u8, content: Out) {
        self.byte(id);
        self.number(content.0.len() as u64);
        self.put(&content.0);
    }
}

struct Item {
    name: String,
    size: u64,
    modified: u64,
    attributes: u32,
    crc: u32,
    folder: bool,
}
/// Several files that are packed together.
#[derive(Default)]
struct Solid {
    size: u64,
    files: u64,
    packed: u64,
    /// With zeros behind it when it is encrypted.
    stored: u64,
    start: [u8; 8],
}

/// Where what is packed goes: to the file, through the cipher if there is one.
struct Store<'a> {
    file: &'a File,
    status: &'a Status,
    cipher: Option<SevenZipCipher>,
    /// Not encrypted yet.
    rest: Vec<u8>,
    at: u64,
    solid: Solid,
}
const BLOCK: usize = 16;
impl Store<'_> {
    fn store(&mut self, data: &[u8]) -> Res {
        self.file.write_at(self.at, data)?;
        self.at += data.len() as u64;
        self.solid.stored += data.len() as u64;
        self.status.bytes_packed.store(self.at, Ordering::Relaxed);
        Ok(())
    }
    fn write(&mut self, data: &[u8]) -> Res {
        self.solid.packed += data.len() as u64;
        if self.cipher.is_none() {
            return self.store(data);
        }
        // that takes whole blocks only
        self.rest.add_all(data);
        self.encrypt(self.rest.len() / BLOCK * BLOCK)
    }
    fn encrypt(&mut self, n: usize) -> Res {
        let mut all = core::mem::take(&mut self.rest);
        if let Some(cipher) = &mut self.cipher {
            cipher.encrypt(&mut all[..n])?;
        }
        self.store(&all[..n])?;
        all.drain(..n);
        self.rest = all;
        Ok(())
    }
    /// Ends what is encrypted in one go, and begins the next.
    fn cut(&mut self) -> Res<Solid> {
        if !self.rest.is_empty() {
            self.rest.resize(BLOCK, 0);
            self.encrypt(BLOCK)?;
        }
        let done = core::mem::take(&mut self.solid);
        if let Some(cipher) = &mut self.cipher {
            self.solid.start = cipher.begin()?;
        }
        Ok(done)
    }
}

pub struct SevenZipWriter<'a> {
    level: Level,
    stop: &'a StopToken,
    out: Store<'a>,
    packer: Option<ParallelPacker<'a>>,
    items: Vec<Item>,
    solids: Vec<Solid>,
    content: u64,
    expected: u64,
}
impl<'a> SevenZipWriter<'a> {
    pub fn new(
        file: &'a File, level: Level, password: &str, pool: &'a Pool, status: &'a Status, stop: &'a StopToken,
    ) -> Res<Self> {
        let mut out = Store { file, status, cipher: None, rest: Vec::new(), at: START_SIZE, solid: Solid::default() };
        if !password.is_empty() {
            let cipher = out.cipher.insert(SevenZipCipher::new(password)?);
            out.solid.start = cipher.begin()?;
        }
        let packer = || ParallelPacker::new(Method::Lzma2, level, pool, status, stop);
        Ok(Self {
            level,
            stop,
            out,
            packer: (level != Level::Store).then(packer),
            items: Vec::new(),
            solids: Vec::new(),
            content: 0,
            expected: 0,
        })
    }

    fn end_solid(&mut self) -> Res {
        if self.out.solid.size == 0 {
            return Ok(());
        }
        if let Some(packer) = &mut self.packer {
            packer.finish(&mut |data| self.out.write(data))?;
        }
        let solid = self.out.cut()?;
        self.solids.add(solid);
        Ok(())
    }
    /// How something is packed. With two methods the first one gets what the second one has decrypted.
    fn method(&self, o: &mut Out, s: &Solid) {
        let (packed, encrypted) = (self.packer.is_some(), self.out.cipher.is_some());
        o.number((u64::from(packed) + u64::from(encrypted)).max(1));
        if packed {
            o.put(&[1 | 0x20, 0x21, 1, dictionary(self.level)]);
        } else if !encrypted {
            o.put(&[1, 0]);
        }
        if !encrypted {
            return;
        }
        o.put(&[4 | 0x20, 0x06, 0xf1, 0x07, 0x01, 10]);
        o.byte(SevenZipCipher::ROUNDS as u8 | 0x40); // no salt, but a vector
        o.byte(s.start.len() as u8 - 1);
        o.put(&s.start);
        if packed {
            o.number(0);
            o.number(1);
        }
    }
    fn sizes(&self, o: &mut Out, s: &Solid) {
        o.number(s.size);
        if self.packer.is_some() && self.out.cipher.is_some() {
            o.number(s.packed);
        }
    }

    fn header(&self) -> Vec<u8> {
        let (items, solids) = (&self.items, &self.solids);
        let mut o = Out::default();
        o.byte(HEADER);
        if !solids.is_empty() {
            o.byte(MAIN_STREAMS);
            o.byte(PACK_INFO);
            o.number(0);
            o.number(solids.len() as u64);
            o.byte(SIZES);
            solids.iter().for_each(|s| o.number(s.stored));
            o.byte(END);
            o.byte(UNPACK_INFO);
            o.byte(FOLDERS);
            o.number(solids.len() as u64);
            o.byte(0);
            solids.iter().for_each(|s| self.method(&mut o, s));
            o.byte(UNPACK_SIZES);
            solids.iter().for_each(|s| self.sizes(&mut o, s));
            o.byte(END);
            o.byte(SUB_STREAMS);
            o.byte(COUNTS);
            solids.iter().for_each(|s| o.number(s.files));
            o.byte(SIZES); // of all but the last one of each
            let mut filled = items.iter().filter(|x| x.size != 0);
            for s in solids {
                for k in 1..=s.files {
                    let size = filled.next().map_or(0, |x| x.size);
                    if k < s.files {
                        o.number(size);
                    }
                }
            }
            o.byte(CHECKSUMS);
            o.byte(1);
            items.iter().filter(|x| x.size != 0).for_each(|x| o.put(&x.crc.to_le_bytes()));
            o.byte(END);
            o.byte(END);
        }
        o.byte(FILES);
        o.number(items.len() as u64);
        let none: Vec<bool> = heap::gather(items.iter().map(|x| x.size == 0));
        let empty: Vec<bool> = heap::gather(items.iter().filter(|x| x.size == 0).map(|x| !x.folder));
        let timed: Vec<bool> = heap::gather(items.iter().map(|x| x.modified != 0));
        for (id, bits) in [(NO_STREAM, none), (NO_CONTENT, empty)] {
            if bits.contains(&true) {
                let mut p = Out::default();
                p.bits(&bits);
                o.property(id, p);
            }
        }
        let mut names = Out::default();
        names.byte(0);
        for x in items {
            x.name.encode_utf16().chain([0]).for_each(|c| names.put(&c.to_le_bytes()));
        }
        o.property(NAMES, names);
        if timed.contains(&true) {
            let mut times = Out::default();
            let all = !timed.contains(&false);
            times.byte(all.into());
            if !all {
                times.bits(&timed);
            }
            times.byte(0);
            items.iter().filter(|x| x.modified != 0).for_each(|x| times.put(&x.modified.to_le_bytes()));
            o.property(MODIFIED, times);
        }
        let mut attributes = Out(vec![1, 0]);
        items.iter().for_each(|x| attributes.put(&x.attributes.to_le_bytes()));
        o.property(ATTRIBUTES, attributes);
        o.byte(END);
        o.byte(END);
        o.0
    }
    /// The header can be packed like the files, and is encrypted like them. Then another one says how.
    fn packed(&mut self, plain: Vec<u8>) -> Res<Vec<u8>> {
        if self.out.cipher.is_none() && (self.packer.is_none() || plain.len() < 200) {
            return Ok(plain);
        }
        let at = self.out.at - START_SIZE;
        self.out.solid.size = plain.len() as u64;
        if self.packer.is_some() {
            let small = pack_part(Method::Lzma2, self.level, &plain, self.stop)?;
            self.out.write(&small)?;
        } else {
            self.out.write(&plain)?;
        }
        let s = self.out.cut()?;
        let mut o = Out(vec![PACKED_HEADER, PACK_INFO]);
        o.number(at);
        o.number(1);
        o.byte(SIZES);
        o.number(s.stored);
        o.byte(END);
        o.byte(UNPACK_INFO);
        o.byte(FOLDERS);
        o.number(1);
        o.byte(0);
        self.method(&mut o, &s);
        o.byte(UNPACK_SIZES);
        self.sizes(&mut o, &s);
        o.byte(CHECKSUMS);
        o.byte(1);
        o.put(&crc32(0, &plain).to_le_bytes());
        o.byte(END);
        o.byte(END);
        Ok(o.0)
    }
}
impl Writer for SevenZipWriter<'_> {
    fn begin(&mut self, new: &New) -> Res {
        self.items.add(Item {
            name: new.name.into(),
            size: 0,
            modified: new.modified,
            attributes: new.attributes | if new.folder { FOLDER } else { 0 },
            crc: 0,
            folder: new.folder,
        });
        self.expected = if new.folder { 0 } else { new.size };
        Ok(())
    }
    fn put(&mut self, data: &[u8]) -> Res {
        let n = data.len() as u64;
        if let Some(x) = self.items.last_mut() {
            x.crc = crc32(x.crc, data);
            x.size += n;
        }
        self.out.solid.size += n;
        self.content += n;
        if let Some(packer) = &mut self.packer {
            return packer.put(data, self.content, &mut |data| self.out.write(data));
        }
        self.out.write(data)?;
        self.out.status.bytes_done.fetch_add(n, Ordering::Relaxed);
        Ok(())
    }
    fn end(&mut self) -> Res {
        let size = self.items.last().map_or(0, |x| x.size);
        if size != self.expected {
            return Err(Error::new(Errc::Io, "", self.out.file.path()).into());
        }
        self.out.solid.files += u64::from(size != 0);
        // Whoever wants a single file has to unpack all that lies in front of it. That should not take for ever.
        const SOLID: u64 = 256 << 20;
        if self.out.solid.size >= SOLID { self.end_solid() } else { Ok(()) }
    }
    fn finish(&mut self) -> Res<u64> {
        self.end_solid()?;
        let header = if self.items.is_empty() { Vec::new() } else { self.packed(self.header())? };
        let at = self.out.at;
        self.out.store(&header)?;
        let mut start = Out::default();
        start.put(&(at - START_SIZE).to_le_bytes());
        start.put(&(header.len() as u64).to_le_bytes());
        start.put(&crc32(0, &header).to_le_bytes());
        let mut head = Out(b"7z\xbc\xaf\x27\x1c\0\x04".to_vec()); // version 0.4
        head.put(&crc32(0, &start.0).to_le_bytes());
        head.put(&start.0);
        self.out.file.write_at(0, &head.0)?;
        Ok(self.out.at)
    }
}

#[cfg(test)]
mod tests {
    use super::Out;

    #[test]
    fn numbers() {
        let of = |v| {
            let mut o = Out::default();
            o.number(v);
            o.0
        };
        assert_eq!(of(0), [0]);
        assert_eq!(of(0x7f), [0x7f]);
        assert_eq!(of(0x80), [0x80, 0x80]);
        assert_eq!(of(0x1234), [0x92, 0x34]);
        assert_eq!(of(0x4000), [0xc0, 0x00, 0x40]);
        assert_eq!(of(u64::MAX), [0xff; 9]);
        assert_eq!(of(1 << 49), [0xfe, 0, 0, 0, 0, 0, 0, 2]);
        assert_eq!(of(1 << 56), [0xff, 0, 0, 0, 0, 0, 0, 0, 1]);
        let mut o = Out::default();
        o.bits(&[true, false, false, false, false, false, false, true, true]);
        assert_eq!(o.0, [0x81, 0x80]);
    }
}
