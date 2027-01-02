//! Virtual disks as Windows has them (VHDX): what stands in front of the contents of a new one, and reading those of others.
//!
//! The order of a new one: names and heads, 1 MB; a log that is empty, 1 MB; facts about the disk, 1 MB; the table with the places of all
//! blocks; then the blocks. A block of the disk in which there is nothing has no place.
use crate::base::simd::{_mm_crc32_u8, _mm_crc32_u64};
use std::path::Path;

use super::{Disk, MB, unusable};
use crate::archive::io::File;
use crate::base::Res;
use crate::base::bytes::ByteWriter;
use crate::base::heap::{self, Roomy};
use crate::{Error, Result};

/// The smallest that there is: that way the least of what is free comes along.
pub const BLOCK: u64 = MB;
/// The largest disk that can be described.
pub const LARGEST: u64 = 64 << 40;

const KB: usize = 1 << 10;
const NAME: &[u8; 8] = b"vhdxfile";
const TABLE: Id = id(0x2DC27766, 0xF623, 0x4200, 0x9D64115E9BFD4A08);
const FACTS: Id = id(0x8B7CA206, 0x4790, 0x4B9A, 0xB8FE575F050F886E);
const PARAMETERS: Id = id(0xCAA16737, 0xFA36, 0x4D43, 0xB3B633F0AA44E76B);
const DISK_SIZE: Id = id(0x2FA54224, 0xCD1B, 0x4876, 0xB2115DBED83BF4B8);
const DISK_ID: Id = id(0xBECA12AB, 0xB2E6, 0x4523, 0x93EFC309E000C746);
const SECTOR: Id = id(0x8141BF1D, 0xA96F, 0x4709, 0xBA47F233A8FAAB5F);
const PHYSICAL_SECTOR: Id = id(0xCDA348C7, 0x445D, 0x4471, 0x9CC9E9885251C556);

type Id = [u8; 16];
/// As they are written in documents. The first three numbers stand in the file with their last byte first.
const fn id(a: u32, b: u16, c: u16, d: u64) -> Id {
    let (a, b, c, d) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes(), d.to_be_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// CRC-32C, for which processors have an instruction.
fn checksum(data: &[u8]) -> u32 {
    // every processor on which Furl runs has it
    unsafe {
        let mut c = u64::from(u32::MAX);
        let (eights, rest) = data.as_chunks::<8>();
        for x in eights {
            c = _mm_crc32_u64(c, u64::from_le_bytes(*x));
        }
        !rest.iter().fold(c as u32, |c, &b| _mm_crc32_u8(c, b))
    }
}
/// The checksum of a part of the file that has it behind its first four bytes.
pub fn put_checksum(part: &mut [u8]) {
    part[4..8].fill(0);
    let check = checksum(part);
    part[4..8].copy_from_slice(&check.to_le_bytes());
}
fn is_right(part: &[u8]) -> bool {
    let mut copy = part.to_vec();
    copy[4..8].fill(0);
    checksum(&copy).to_le_bytes() == part[4..8]
}

/// How many blocks of the disk come between two entries of the table that are not about blocks, but about which sectors of them are in
/// this file. Only disks that go on with another one use these.
fn per_bitmap(sector: u64, block: u64) -> u64 {
    (sector << 23) / block
}

/// All that stands in front of the first block, for a disk of this size in which there is something in these blocks.
pub fn head(size: u64, sector: u64, blocks: &[u32], ids: [Id; 3]) -> Vec<u8> {
    let count = size.div_ceil(BLOCK);
    let ratio = per_bitmap(sector, BLOCK);
    let entries = count + count.saturating_sub(1) / ratio;
    let table = (entries * 8).next_multiple_of(MB);
    let total = 3 * MB + table;
    let mut out: Vec<u8> = heap::filled(0, total as usize);
    out[..8].copy_from_slice(NAME);
    sign(&mut out, &[]);
    // two heads that take turns, of which the one with the higher number counts
    for (number, at) in [(1u64, 64 * KB), (2, 128 * KB)] {
        let mut w = ByteWriter::new();
        w.bytes(b"head\0\0\0\0");
        w.fixed64(number);
        w.bytes(&ids[0]);
        w.bytes(&ids[1]);
        w.bytes(&[0; 16]); // nothing in the log is still to be done
        w.bytes(&[0, 0, 1, 0]); // versions of the log and of the format
        w.bytes(&(MB as u32).to_le_bytes());
        w.fixed64(MB);
        let head = &mut out[at..at + 4 * KB];
        let data = w.into_data();
        head[..data.len()].copy_from_slice(&data);
        put_checksum(head);
    }
    let mut w = ByteWriter::new();
    w.bytes(b"regi\0\0\0\0");
    w.bytes(&2u64.to_le_bytes());
    for (what, at, size) in [(&TABLE, 3 * MB, table), (&FACTS, 2 * MB, MB)] {
        w.bytes(what);
        w.fixed64(at);
        w.bytes(&(size as u32).to_le_bytes());
        w.bytes(&1u32.to_le_bytes()); // nobody may ignore it
    }
    let regions = w.into_data();
    for at in [192 * KB, 256 * KB] {
        let part = &mut out[at..at + 64 * KB];
        part[..regions.len()].copy_from_slice(&regions);
        put_checksum(part);
    }

    // The facts: a table with their places, and 64 KB behind its beginning they themselves
    /// They are about the disk and not only about the file. Nobody may ignore them.
    const OF_DISK: u32 = 2 | 4;
    let mut parameters = [0; 8];
    parameters[..4].copy_from_slice(&(BLOCK as u32).to_le_bytes());
    let facts: [(&Id, &[u8], u32); 5] = [
        (&PARAMETERS, &parameters, 4),
        (&DISK_SIZE, &size.to_le_bytes(), OF_DISK),
        (&DISK_ID, &ids[2], OF_DISK),
        (&SECTOR, &(sector as u32).to_le_bytes(), OF_DISK),
        (&PHYSICAL_SECTOR, &4096u32.to_le_bytes(), OF_DISK),
    ];
    let (mut list, mut values) = (ByteWriter::new(), ByteWriter::new());
    list.bytes(b"metadata\0\0");
    list.bytes(&(facts.len() as u16).to_le_bytes());
    list.bytes(&[0; 20]);
    for (what, value, flags) in facts {
        list.bytes(what);
        for n in [(64 * KB + values.len()) as u32, value.len() as u32, flags, 0] {
            list.bytes(&n.to_le_bytes());
        }
        values.bytes(value);
    }
    let at = 2 * MB as usize;
    for (at, data) in [(at, list.into_data()), (at + 64 * KB, values.into_data())] {
        out[at..at + data.len()].copy_from_slice(&data);
    }

    /// The block is there, with all that is in it.
    const PRESENT: u64 = 6;
    for (i, &block) in blocks.iter().enumerate() {
        let block = u64::from(block);
        let at = (3 * MB + 8 * (block + block / ratio)) as usize;
        let place = total + i as u64 * BLOCK;
        out[at..at + 8].copy_from_slice(&(place / MB << 20 | PRESENT).to_le_bytes());
    }
    out
}

/// Who has made the file stands behind its first bytes, in any words, and nobody else reads that.
const MAKER: core::ops::Range<usize> = 8..8 + 512;
const IN_USE: &str = "Furl, read while in use: ";
/// Says that it was Furl. `in_use`: drives that others could write to while they were read, for whoever restores them some day.
pub fn sign(head: &mut [u8], in_use: &[String]) {
    let text = if in_use.is_empty() { "Furl".into() } else { format!("{IN_USE}{}", in_use.join("|")) };
    head[MAKER].fill(0);
    // at least one zero stays at the end
    for (to, c) in head[MAKER].chunks_exact_mut(2).zip(text.encode_utf16().take(255)) {
        to.copy_from_slice(&c.to_le_bytes());
    }
}
/// The drives that were in use, if `sign` has written that there are any.
fn in_use(maker: &[u8]) -> Vec<String> {
    let units = maker.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0);
    let text: String = char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect();
    text.strip_prefix(IN_USE).map_or(Vec::new(), |names| names.split('|').map(String::from).collect())
}

/// What the two lists at the beginning say about where the table of blocks and the facts are, and how much room these have.
fn places_in(regions: &[u8]) -> Option<[Option<(u64, usize)>; 2]> {
    if !regions.starts_with(b"regi") || !is_right(regions) {
        return None;
    }
    let count = u32::from_le_bytes(regions[8..12].try_into().unwrap()).min(2047) as usize;
    let place = |what: Id| {
        let entry = regions[16..].chunks_exact(32).take(count).rfind(|e| e[..16] == what)?;
        let size = u32::from_le_bytes(entry[24..28].try_into().unwrap());
        Some((u64::from_le_bytes(entry[16..24].try_into().unwrap()), size as usize))
    };
    Some([TABLE, FACTS].map(place))
}
/// Where one of the facts stands behind the beginning of their list, and its size.
fn fact_in(list: &[u8], what: Id) -> Option<(usize, usize)> {
    let count = usize::from(u16::from_le_bytes([list[10], list[11]])).min(2047);
    let entry = list[32..].chunks_exact(32).take(count).find(|e| e[..16] == what)?;
    let number = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
    Some((number(16), number(20)))
}
/// Where the size of the disk stands in such a file, and that size, by the file's own tables. None if they make no sense: whoever reads the disk finds out what is wrong. `read`: so many bytes from that place, if all of them are there.
pub fn place_of_size(read: &dyn Fn(u64, usize) -> Option<Vec<u8>>) -> Option<(u64, u64)> {
    if read(0, NAME.len())? != NAME {
        return None;
    }
    let mut lists = [192 * KB, 256 * KB].into_iter().filter_map(|at| places_in(&read(at as u64, 64 * KB)?));
    let (facts, room) = lists.next()?[1]?;
    let list = read(facts, 64 * KB).filter(|x| x.starts_with(b"metadata"))?;
    let (at, size) = fact_in(&list, DISK_SIZE).filter(|&(at, size)| size == 8 && at + size <= room)?;
    let at = facts.checked_add(at as u64)?;
    Some((at, u64::from_le_bytes(read(at, size)?.try_into().ok()?)))
}

/// A disk in a file that somebody else has made.
pub struct Vhdx {
    /// Drives on it that others could write to while the image was made.
    pub in_use: Vec<String>,
    file: File,
    size: u64,
    sector: u64,
    block: u64,
    /// Where its blocks lie; 0 for those in which there is nothing.
    places: Vec<u64>,
}
impl Vhdx {
    /// Where a stretch of the disk lies in the file, without what has nothing in it.
    pub fn places_of(&self, mut at: u64, size: u64) -> Vec<(u64, u64)> {
        let (mut all, end) = (Vec::new(), at.saturating_add(size).min(self.size));
        while at < end {
            let inside = at % self.block;
            let n = (self.block - inside).min(end - at);
            let place = self.places[(at / self.block) as usize];
            if place != 0 {
                all.add((place + inside, n));
            }
            at += n;
        }
        all
    }
    pub fn is_one(file: &File) -> bool {
        let mut start = [0; 8];
        file.read_at(0, &mut start).is_ok_and(|n| n == 8) && &start == NAME
    }
    pub fn open(file: File) -> Res<Self> {
        let damaged = || unusable("This virtual disk is damaged.", file.path());
        let end = file.size()?;
        let part = |at: u64, size: usize| -> Res<Vec<u8>> {
            if at.checked_add(size as u64).is_none_or(|last| last > end) {
                return Err(damaged());
            }
            let mut data = heap::filled(0, size);
            if file.read_at(at, &mut data)? != size { Err(damaged()) } else { Ok(data) }
        };
        let u64_at = |data: &[u8], at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        let mut newest: Option<(u64, Vec<u8>)> = None;
        for at in [64 * KB, 128 * KB] {
            let head = part(at as u64, 4 * KB)?;
            if &head[..4] == b"head" && is_right(&head) && newest.as_ref().is_none_or(|n| u64_at(&head, 8) > n.0) {
                newest = Some((u64_at(&head, 8), head));
            }
        }
        let (_, head) = newest.ok_or_else(damaged)?;
        if head[48..64] != [0; 16] {
            let what = "This virtual disk was not closed properly. Let Windows open it once, that repairs it.";
            return Err(unusable(what, file.path()));
        }

        let mut places = None;
        for at in [192 * KB, 256 * KB] {
            places = places_in(&part(at as u64, 64 * KB)?);
            if places.is_some() {
                break;
            }
        }
        let Some([Some((table, table_size)), Some((facts, facts_size))]) = places else { return Err(damaged()) };
        let list = part(facts, 64 * KB)?;
        if &list[..8] != b"metadata" {
            return Err(damaged());
        }
        let value = |what: Id| -> Res<u64> {
            let (at, size) = fact_in(&list, what).ok_or_else(damaged)?;
            if !(4..=8).contains(&size) || at + size > facts_size {
                return Err(damaged());
            }
            let mut value = [0; 8];
            value[..size].copy_from_slice(&part(facts + at as u64, size)?);
            Ok(u64::from_le_bytes(value))
        };
        let (parameters, size, sector) = (value(PARAMETERS)?, value(DISK_SIZE)?, value(SECTOR)?);
        let (block, flags) = (parameters & 0xFFFF_FFFF, parameters >> 32);
        if flags & 2 != 0 {
            return Err(unusable("This virtual disk goes on with another one, which Furl cannot follow.", file.path()));
        }
        let fits = block.is_power_of_two() && (MB..=256 * MB).contains(&block) && matches!(sector, 512 | 4096);
        if !fits || size % sector != 0 || !(1..=LARGEST).contains(&size) {
            return Err(damaged());
        }
        let (count, ratio) = (size.div_ceil(block), per_bitmap(sector, block));
        let entries = count + (count - 1) / ratio;
        if entries * 8 > table_size as u64 {
            return Err(damaged());
        }
        let table = part(table, entries as usize * 8)?;
        let mut places = Vec::new();
        for block_number in 0..count {
            let entry = u64_at(&table, 8 * (block_number + block_number / ratio) as usize);
            let place = entry >> 20 << 20;
            match entry & 7 {
                // not there, nobody knows, zeros, given back
                0..=3 => places.add(0),
                6 if place >= MB && place.checked_add(block).is_some_and(|e| e <= end) => places.add(place),
                _ => return Err(damaged()),
            }
        }
        let in_use = in_use(&part(MAKER.start as u64, MAKER.len())?);
        Ok(Self { in_use, file, size, sector, block, places })
    }
}
impl Disk for Vhdx {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector(&self) -> u32 {
        self.sector as u32
    }
    fn read(&self, mut at: u64, mut to: &mut [u8]) -> Result {
        if at.checked_add(to.len() as u64).is_none_or(|end| end > self.size) {
            return Err(super::behind_the_end(self.path()));
        }
        while !to.is_empty() {
            let inside = at % self.block;
            let n = (self.block - inside).min(to.len() as u64) as usize;
            let (part, rest) = to.split_at_mut(n);
            match self.places[(at / self.block) as usize] {
                0 => part.fill(0),
                place if self.file.read(place + inside, part, true)? == n => {}
                _ => return Err(Error::new(crate::Errc::Corrupt, "The virtual disk ends too early.", self.path())),
            }
            (at, to) = (at + n as u64, rest);
        }
        Ok(())
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        let blocks = at / self.block..(at + size).min(self.size).div_ceil(self.block);
        blocks.into_iter().all(|b| self.places[b as usize] == 0)
    }
    fn path(&self) -> &Path {
        self.file.path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums() {
        // from RFC 3720
        assert_eq!(checksum(&[0; 32]), 0x8A91_36AA);
        assert_eq!(checksum(&[0xFF; 32]), 0x62A8_AB43);
        assert_eq!(checksum(b"123456789"), 0xE306_9283);
    }

    /// People hear of it when they restore the image, whatever their drives are called.
    #[test]
    fn who_has_made_it() {
        let mut head = vec![7; 1000];
        let with = |head: &mut [u8], names: &[&str]| {
            sign(head, &names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
            in_use(&head[MAKER])
        };
        assert!(with(&mut head, &[]).is_empty() && head[8..20] == *b"F\0u\0r\0l\0\0\0\0\0");
        assert_eq!(with(&mut head, &["D:\\", "C:\\mounted h\u{e4}re\\"]), ["D:\\", "C:\\mounted h\u{e4}re\\"]);
        let long = "x".repeat(400);
        assert_eq!(with(&mut head, &["D:\\", &long])[0], "D:\\");
        assert!(head[..8] == [7; 8] && head[520..].iter().all(|b| *b == 7), "nothing else is touched");
        assert!(in_use(&[0xFF; 512]).is_empty());
    }

    /// Whatever is in the file: it says where the size is, or that it doesn't know.
    #[test]
    fn where_the_size_is() {
        let file = head(9000 * MB + 512, 512, &[0], [[1; 16], [2; 16], [3; 16]]);
        let look = |file: &[u8]| {
            place_of_size(&|at, size| {
                let at = usize::try_from(at).ok()?;
                Some(file.get(at..at.checked_add(size)?)?.to_vec())
            })
        };
        let (at, size) = look(&file).unwrap();
        assert_eq!(size, 9000 * MB + 512);
        assert_eq!(file[at as usize..][..8], size.to_le_bytes());
        // one list is enough
        let with = |change: &dyn Fn(&mut [u8])| {
            let mut file = file.clone();
            change(&mut file);
            look(&file)
        };
        assert_eq!(with(&|f| f[192 * KB + 20] ^= 1), Some((at, size)));
        assert_eq!(with(&|f| [192, 256].iter().for_each(|k| f[k * KB + 20] ^= 1)), None);
        assert_eq!(with(&|f| f[0] = b'V'), None);
        assert_eq!(look(&file[..2 * MB as usize + 100]), None, "the file ends in front of it");
        // the facts themselves have no checksum: the place, and the size of the size
        let entry = 2 * MB as usize + 32 + 32;
        for (at, number) in [(16, u32::MAX), (16, MB as u32 - 7), (20, 4), (20, u32::MAX)] {
            let put = |f: &mut [u8]| f[entry + at..][..4].copy_from_slice(&number.to_le_bytes());
            assert_eq!(with(&put), None, "{number} at {at}");
        }
        // and lists that are right, but lead to nowhere
        for place in [u64::MAX, u64::MAX - 65535, 1 << 40] {
            let found = with(&|f| {
                for list in [192 * KB, 256 * KB] {
                    let list = &mut f[list..list + 64 * KB];
                    list[16 + 32 + 16..][..8].copy_from_slice(&place.to_le_bytes());
                    put_checksum(list);
                }
            });
            assert_eq!(found, None);
        }
    }

    #[test]
    fn there_and_back() {
        let folder = std::env::temp_dir().join(format!("furl-vhdx-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (sector, size) in [(512, 9000 * MB + 512), (4096, 40000 * MB), (512, MB)] {
            let last = (size.div_ceil(BLOCK) - 1) as u32;
            let blocks: Vec<u32> =
                [0, 3, 4095, 4096, 4097, 8192, 32768, last].into_iter().filter(|b| *b <= last).collect();
            let blocks: std::collections::BTreeSet<u32> = blocks.into_iter().collect();
            let blocks: Vec<u32> = blocks.into_iter().collect();
            let mut file = head(size, sector, &blocks, [[1; 16], [2; 16], [3; 16]]);
            assert_eq!(file.len() as u64 % MB, 0);
            for b in &blocks {
                file.extend(std::iter::repeat_n(*b as u8 | 1, MB as usize));
            }
            let path = folder.join("a.vhdx");
            std::fs::write(&path, &file).unwrap();
            let there = File::open(&path).unwrap();
            assert!(Vhdx::is_one(&there));
            let disk = Vhdx::open(there).ok().unwrap();
            assert_eq!((disk.size(), u64::from(disk.sector())), (size, sector));
            for b in 0..=last {
                let mut data = [7; 512];
                let at = u64::from(b) * MB;
                disk.read(at, &mut data).unwrap();
                let has = blocks.contains(&b);
                assert_eq!(data, [if has { b as u8 | 1 } else { 0 }; 512], "{b}");
                assert_eq!(disk.is_empty(at, MB), !has);
            }
            assert!(disk.read(size - 100, &mut [0; 101]).is_err());
            // whatever is wrong with it, somebody notices
            for at in [64 * KB + 100, 192 * KB + 20, 2 * MB as usize + 40, 3 * MB as usize] {
                let mut bad = file.clone();
                bad[at] ^= 2;
                if at < MB as usize {
                    bad[at + 64 * KB] ^= 2; // both copies
                }
                std::fs::write(&path, &bad).unwrap();
                let worked = Vhdx::open(File::open(&path).unwrap());
                assert!(worked.is_err() || at == 64 * KB + 100, "{at}");
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
