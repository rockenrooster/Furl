//! Partition tables: which volumes there are on a disk, and the table for a disk that is made up around a single one.
use std::path::Path;
use std::sync::Mutex;

use super::ntfs::Ntfs;
use super::{Disk, MB};
use crate::Result;
use crate::archive::other::crc32;
use crate::base::Res;
use crate::base::heap::{self, Roomy};
use crate::base::pool::lock;

/// A part of a disk, in bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Part {
    pub at: u64,
    pub size: u64,
}
/// What the beginning of a disk says about it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Layout {
    /// There are no partitions: all of it is one volume.
    Volume,
    Parts(Vec<Part>),
    /// Nothing that anybody here knows.
    Unknown,
}

#[cfg(any(windows, test))] // only Windows has anything to compare with
impl Layout {
    /// Whether each of these volumes lies in one of the partitions.
    pub fn has_all(&self, volumes: &[Part]) -> bool {
        let Layout::Parts(parts) = self else { return *self == Layout::Volume };
        let is_in = |v: &Part, p: &Part| p.at <= v.at && v.at + v.size <= p.at + p.size;
        volumes.iter().all(|v| parts.iter().any(|p| is_in(v, p)))
    }
}

/// More than anybody can make with Windows.
const MOST_PARTS: usize = 128;
const SIGNATURE: &[u8] = b"EFI PART";

fn u32_at(data: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()).into()
}
fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

/// A disk that notes what has been read of it.
struct Noting<'a> {
    disk: &'a dyn Disk,
    read: Mutex<Vec<Part>>,
}
impl Disk for Noting<'_> {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn sector(&self) -> u32 {
        self.disk.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        lock(&self.read).add(Part { at, size: to.len() as u64 });
        self.disk.read(at, to)
    }
    fn path(&self) -> &Path {
        self.disk.path()
    }
}
/// What is known of a disk.
pub struct Table {
    pub layout: Layout,
    /// The size of a sector in which it counts.
    pub sector: u64,
    /// All places where that stands. They can lie anywhere on the disk, and a copy without one of them has other partitions, or none.
    pub places: Vec<Part>,
}
pub fn look(disk: &dyn Disk) -> Res<Table> {
    let disk = Noting { disk, read: Mutex::default() };
    let (layout, sector) = find(&disk)?;
    Ok(Table { layout, sector, places: core::mem::take(&mut *lock(&disk.read)) })
}
fn find(disk: &dyn Disk) -> Res<(Layout, u64)> {
    let mut start = [0; 512];
    if disk.size() < 512 {
        return Ok((Layout::Unknown, 512));
    }
    disk.read(0, &mut start)?;
    if Ntfs::is_one(&start) {
        return Ok((Layout::Volume, Ntfs::sector_and_size(&start)?.0));
    }
    let sectors: &[u64] = match disk.sector() {
        0 => &[512, 4096],
        512 => &[512],
        _ => &[4096],
    };
    for &sector in sectors {
        for at in [1, (disk.size() / sector).saturating_sub(1)] {
            if let Some(table) = gpt(disk, sector, at)? {
                // There are two of these tables, and the other one is read as well, so that it is known where it lies: a disk that has become larger can have it in the middle.
                _ = gpt(disk, sector, table.other);
                return Ok((Layout::Parts(without_numbers(table.parts)), sector));
            }
        }
    }
    for &sector in sectors {
        if let Some(parts) = mbr(disk, sector, &start)? {
            // without anybody to tell the size of a sector, a volume has to be where it would be
            let mut boot = [0; 512];
            let begins = |p: &Part| disk.read(p.at, &mut boot).is_ok() && Ntfs::is_one(&boot);
            if sectors.len() == 1 || parts.iter().any(begins) {
                return Ok((Layout::Parts(parts), sector));
            }
        }
    }
    Ok((Layout::Unknown, sectors[0]))
}
#[test]
fn volumes_in_partitions() {
    let part = |at: u64, size: u64| Part { at, size };
    let layout = Layout::Parts(vec![part(100, 50), part(200, 100)]);
    assert!(layout.has_all(&[]) && layout.has_all(&[part(200, 100), part(110, 40)]));
    for v in [part(150, 10), part(90, 20), part(290, 20), part(100, 200)] {
        assert!(!layout.has_all(&[part(200, 100), v]), "{v:?}");
    }
    assert!(!Layout::Unknown.has_all(&[]) && Layout::Volume.has_all(&[part(0, 1000)]));
}
/// They lie on the disk, one behind the other. Each has the number of its entry.
fn in_order(mut parts: Vec<(usize, Part)>, disk: &dyn Disk) -> Option<Vec<(usize, Part)>> {
    parts.sort_unstable_by_key(|p| p.1.at);
    let fit = parts.windows(2).all(|p| p[0].1.at + p[0].1.size <= p[1].1.at);
    (fit && parts.last().is_none_or(|p| p.1.at + p.1.size <= disk.size())).then_some(parts)
}
fn without_numbers(parts: Vec<(usize, Part)>) -> Vec<Part> {
    heap::gather(parts.into_iter().map(|p| p.1))
}
/// A table of the newer kind, as it stands on the disk.
struct Gpt {
    head: Vec<u8>,
    entries: Vec<u8>,
    /// So many bytes one of them has.
    each: usize,
    /// Where the head of the other table is.
    other: u64,
    /// The partitions in their order on the disk, and which entry each has.
    parts: Vec<(usize, Part)>,
}
/// The table with its head in this sector. None if there is none, or a damaged one.
fn gpt(disk: &dyn Disk, sector: u64, at: u64) -> Res<Option<Gpt>> {
    let mut head: Vec<u8> = heap::filled(0, sector as usize);
    if at >= disk.size() / sector {
        return Ok(None);
    }
    disk.read(at * sector, &mut head)?;
    let size = u32_at(&head, 12) as usize;
    if &head[..8] != SIGNATURE || !(92..=512).contains(&size) {
        return Ok(None);
    }
    let (check, other, first) = (u32_at(&head, 16), u64_at(&head, 32), u64_at(&head, 72));
    let (count, each, of_all) = (u32_at(&head, 80), u32_at(&head, 84), u32_at(&head, 88));
    head[16..20].fill(0);
    let fits = (1..=1024).contains(&count) && each % 128 == 0 && (128..=4096).contains(&each);
    let end = first.checked_mul(sector).and_then(|from| from.checked_add(count * each));
    if u64::from(crc32(0, &head[..size])) != check || !fits || end.is_none_or(|end| end > disk.size()) {
        return Ok(None);
    }
    let mut entries: Vec<u8> = heap::filled(0, (count * each) as usize);
    disk.read(first * sector, &mut entries)?;
    if u64::from(crc32(0, &entries)) != of_all {
        return Ok(None);
    }
    let mut parts = Vec::new();
    for (i, entry) in entries.chunks_exact(each as usize).enumerate().filter(|(_, e)| e[..16] != [0; 16]) {
        let (first, last) = (u64_at(entry, 32), u64_at(entry, 40));
        let size = last.checked_sub(first).and_then(|n| n.checked_add(1)?.checked_mul(sector));
        let (Some(at), Some(size)) = (first.checked_mul(sector), size) else { return Ok(None) };
        if at.checked_add(size).is_none() || parts.len() == MOST_PARTS {
            return Ok(None);
        }
        parts.add((i, Part { at, size }));
    }
    Ok(in_order(parts, disk).map(|parts| Gpt { head, entries, each: each as usize, other, parts }))
}
/// Partitions with others in them.
const CHAIN: [u8; 3] = [0x05, 0x0F, 0x85];
/// Stands in front of the other kind of table, so that nobody takes the disk for an empty one.
const PROTECTIVE: u8 = 0xEE;
/// The older kind: four entries in the first sector, one of which can lead to a chain of others.
fn mbr(disk: &dyn Disk, sector: u64, start: &[u8; 512]) -> Res<Option<Vec<Part>>> {
    struct Entry {
        kind: u8,
        first: u64,
        count: u64,
    }
    /// None if these are no entries at all.
    fn entries(data: &[u8; 512]) -> Option<Vec<Entry>> {
        if data[510..] != [0x55, 0xAA] || (0..4).any(|i| data[446 + 16 * i] & 0x7F != 0) {
            return None;
        }
        let entry = |e: &[u8]| Entry { kind: e[4], first: u32_at(e, 8), count: u32_at(e, 12) };
        Some(data[446..510].chunks_exact(16).map(entry).filter(|e| e.kind != 0 && e.count != 0).collect())
    }
    let Some(first) = entries(start) else { return Ok(None) };
    let mut parts = Vec::new();
    for e in &first {
        if !CHAIN.contains(&e.kind) {
            if e.kind == PROTECTIVE || e.first == 0 {
                return Ok(None);
            }
            parts.push((0, Part { at: e.first * sector, size: e.count * sector }));
            continue;
        }
        let (mut at, mut tables) = (e.first, 0);
        loop {
            // every one has a partition, but a damaged chain can lead back to where it was
            tables += 1;
            if tables > MOST_PARTS {
                return Ok(None);
            }
            let mut data = [0; 512];
            if (at + 1) * sector > disk.size() {
                return Ok(None);
            }
            disk.read(at * sector, &mut data)?;
            let Some(here) = entries(&data) else { return Ok(None) };
            for x in here.iter().filter(|x| !CHAIN.contains(&x.kind)) {
                parts.push((0, Part { at: (at + x.first) * sector, size: x.count * sector }));
            }
            let Some(next) = here.iter().find(|x| CHAIN.contains(&x.kind)) else { break };
            at = e.first + next.first;
        }
    }
    Ok(if parts.is_empty() { None } else { in_order(parts, disk).map(without_numbers) })
}

/// What a partition is for, as its table says it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Old(u8),
    New([u8; 16]),
}
impl Kind {
    /// It belongs to a storage pool, as Windows calls several drives that it uses as one.
    pub fn is_in_pool(self) -> bool {
        const SPACES: [u8; 16] =
            [0x8F, 0xAF, 0x5C, 0xE7, 0x80, 0xF6, 0xEE, 0x4C, 0xAF, 0xA3, 0xB0, 0x01, 0xE5, 0x6E, 0xFC, 0x2D];
        self == Kind::New(SPACES)
    }
    /// It belongs to a dynamic disk, whose volumes can lie on several.
    pub fn is_dynamic(self) -> bool {
        const DYNAMIC: [[u8; 16]; 2] = [
            [0xAA, 0xC8, 0x08, 0x58, 0x8F, 0x7E, 0xE0, 0x42, 0x85, 0xD2, 0xE1, 0xE9, 0x04, 0x34, 0xCF, 0xB3],
            [0xA0, 0x60, 0x9B, 0xAF, 0x31, 0x14, 0x62, 0x4F, 0xBC, 0x68, 0x33, 0x11, 0x71, 0x4A, 0x69, 0xAD],
        ];
        self == Kind::Old(0x42) || matches!(self, Kind::New(kind) if DYNAMIC.contains(&kind))
    }
    /// Windows keeps it for itself, and nothing that people have is in it.
    pub fn is_reserved(self) -> bool {
        self == Kind::New([
            0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE,
        ])
    }
    /// If what is in such a partition says at which place of the disk something is, or something belongs to it that lies in no partition: what there is to say about an image with one.
    pub fn holds_on(self) -> Option<&'static str> {
        const GRUB: [u8; 16] =
            [0x48, 0x61, 0x68, 0x21, 0x49, 0x64, 0x6F, 0x6E, 0x74, 0x4E, 0x65, 0x65, 0x64, 0x45, 0x46, 0x49];
        match self {
            _ if self.is_dynamic() => Some("is from a dynamic disk"),
            _ if self.is_in_pool() => Some("is from a drive in Storage Spaces"),
            Kind::New(GRUB) => Some("has a boot loader of Linux"),
            _ => None,
        }
    }
}
/// A partition, and what stands about it in the table. One that has others in it is a single one here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    pub part: Part,
    pub kind: Kind,
    /// Which entry it has, from 0 on.
    pub number: usize,
}
/// A table that can be written once more, for a disk of another size and with other places for its partitions. All the rest of it stays: names, numbers, and the program with which a PC starts.
pub struct Book {
    pub sector: u64,
    /// In the order in which they lie on the disk.
    pub entries: Vec<Entry>,
    /// The first sector, which both kinds have.
    start: [u8; 512],
    new: Option<Gpt>,
}
impl Book {
    /// None if there are no partitions, or if nobody here knows the table.
    pub fn read(disk: &dyn Disk) -> Res<Option<Self>> {
        let (Layout::Parts(_), sector) = find(disk)? else { return Ok(None) };
        let mut start = [0; 512];
        disk.read(0, &mut start)?;
        for at in [1, (disk.size() / sector).saturating_sub(1)] {
            if let Some(new) = gpt(disk, sector, at)? {
                let kind = |i: usize| Kind::New(new.entries[i * new.each..][..16].try_into().unwrap());
                let entry = |&(number, part): &(usize, Part)| Entry { part, kind: kind(number), number };
                return Ok(Some(Self {
                    sector,
                    entries: heap::gather(new.parts.iter().map(entry)),
                    start,
                    new: Some(new),
                }));
            }
        }
        let mut parts = Vec::new();
        for (i, e) in start[446..510].chunks_exact(16).enumerate() {
            let (first, count) = (u32_at(e, 8), u32_at(e, 12));
            if e[4] != 0 && count != 0 {
                parts.add((i, Part { at: first * sector, size: count * sector }));
            }
        }
        let Some(parts) = in_order(parts, disk) else { return Ok(None) };
        let entry =
            |(number, part): (usize, Part)| Entry { part, kind: Kind::Old(start[446 + 16 * number + 4]), number };
        Ok(Some(Self { sector, entries: heap::gather(parts.into_iter().map(entry)), start, new: None }))
    }
    /// Of the newer kind, which can have the numbers of partitions of the older one besides. Macs did that.
    pub fn has_both(&self) -> bool {
        let is_other = |e: &[u8]| ![0, PROTECTIVE].contains(&e[4]);
        self.new.is_some() && self.start[446..510].chunks_exact(16).any(is_other)
    }
    /// Whether the PC starts from this partition if it has a BIOS, and the table is one of the older kind.
    pub fn is_marked(&self, e: &Entry) -> bool {
        self.new.is_none() && self.start[446 + 16 * e.number] & 0x80 != 0
    }
    /// Where the last partition may end on a disk of this size: in front of the second table, and where the older kind can count. That is a whole megabyte, unless the last one (`last`) ends behind it and still fits.
    pub fn end(&self, size: u64, last: u64) -> u64 {
        let end = match &self.new {
            Some(new) => (size / self.sector).saturating_sub(1 + new.sectors(self.sector)) * self.sector,
            None => size.min((u64::from(u32::MAX) + 1) * self.sector),
        };
        let whole = end / MB * MB;
        if last <= end { whole.max(last) } else { whole }
    }
    /// All that has to stand on a disk of this size to have its partitions there, in the order of `entries`: at which byte, and what.
    pub fn written(&self, parts: &[Part], size: u64) -> Vec<(u64, Vec<u8>)> {
        let (sector, mut start) = (self.sector, self.start.to_vec());
        let last = size / sector - 1;
        let Some(new) = &self.new else {
            for (e, part) in self.entries.iter().zip(parts).filter(|(e, part)| e.part != **part) {
                let (first, count) = (part.at / sector, part.size / sector);
                let entry = &mut start[446 + 16 * e.number..][..16];
                entry[1..4].copy_from_slice(&in_cylinders(first));
                entry[5..8].copy_from_slice(&in_cylinders(first + count - 1));
                entry[8..12].copy_from_slice(&(first as u32).to_le_bytes());
                entry[12..].copy_from_slice(&(count as u32).to_le_bytes());
            }
            return heap::gather([(0, start)]);
        };
        for e in start[446..510].chunks_exact_mut(16).filter(|e| e[4] == PROTECTIVE) {
            e[12..].copy_from_slice(&(last.min(u32::MAX.into()) as u32).to_le_bytes());
        }
        let mut entries = heap::copy_of(&new.entries);
        for (e, part) in self.entries.iter().zip(parts) {
            let entry = &mut entries[e.number * new.each..][..new.each];
            entry[32..40].copy_from_slice(&(part.at / sector).to_le_bytes());
            entry[40..48].copy_from_slice(&((part.at + part.size) / sector - 1).to_le_bytes());
        }
        let sectors = new.sectors(sector);
        let head = |own: u64, other: u64, at: u64| {
            let mut head = heap::copy_of(&new.head);
            for (place, n) in [(24, own), (32, other), (48, last - 1 - sectors), (72, at)] {
                head[place..place + 8].copy_from_slice(&n.to_le_bytes());
            }
            head[88..92].copy_from_slice(&crc32(0, &entries).to_le_bytes());
            head[16..20].fill(0);
            let size = u32_at(&head, 12) as usize;
            let check = crc32(0, &head[..size]);
            head[16..20].copy_from_slice(&check.to_le_bytes());
            head
        };
        // Behind the first sector and the head, as everybody has it. Only the first table says so itself.
        let at = if u64_at(&new.head, 24) == 1 { u64_at(&new.head, 72) } else { 2 };
        let (front, back) = (head(1, last, at), head(last, 1, last - sectors));
        heap::gather([
            (0, start),
            (sector, front),
            (at * sector, heap::copy_of(&entries)),
            ((last - sectors) * sector, entries),
            (last * sector, back),
        ])
    }
}
impl Gpt {
    fn sectors(&self, sector: u64) -> u64 {
        (self.entries.len() as u64).div_ceil(sector)
    }
}
/// How the older table also says where something is, for programs of the last century: head, sector and cylinder.
fn in_cylinders(sector: u64) -> [u8; 3] {
    const HEADS: u64 = 255;
    const SECTORS: u64 = 63;
    let cylinder = sector / (HEADS * SECTORS);
    if cylinder > 1023 {
        return [0xFE, 0xFF, 0xFF];
    }
    let (head, rest) = (sector / SECTORS % HEADS, sector % SECTORS + 1);
    [head as u8, rest as u8 | (cylinder >> 8 << 6) as u8, cylinder as u8]
}

/// What stands around a single volume to make a disk of it.
pub struct Frame {
    /// The volume begins behind it.
    pub front: Vec<u8>,
    /// The end of the disk.
    pub back: Vec<u8>,
    /// Of the whole disk.
    pub size: u64,
}
/// Two random numbers of 16 bytes: Windows does not want to have two disks with the same ones at a time.
pub fn frame(volume: u64, sector: u64, ids: [[u8; 16]; 2]) -> Frame {
    /// "Basic data", as Windows calls all partitions with files of people.
    const BASIC: [u8; 16] =
        [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
    const ENTRIES: u64 = 128 * 128;
    let size = (2 * MB + volume).next_multiple_of(MB);
    let (last, table) = (size / sector - 1, ENTRIES / sector);
    let (first, end) = (MB / sector, (MB + volume) / sector - 1);

    let mut entries: Vec<u8> = heap::filled(0, ENTRIES as usize);
    entries[..16].copy_from_slice(&BASIC);
    entries[16..32].copy_from_slice(&ids[1]);
    entries[32..40].copy_from_slice(&first.to_le_bytes());
    entries[40..48].copy_from_slice(&end.to_le_bytes());
    for (to, c) in entries[56..128].chunks_exact_mut(2).zip("Basic data partition".encode_utf16()) {
        to.copy_from_slice(&c.to_le_bytes());
    }
    let head = |own: u64, other: u64, entries_at: u64| {
        let mut h: Vec<u8> = heap::filled(0, sector as usize);
        h[..8].copy_from_slice(SIGNATURE);
        h[8..12].copy_from_slice(&0x10000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        for (at, n) in [(24, own), (32, other), (40, 2 + table), (48, last - 1 - table), (72, entries_at)] {
            h[at..at + 8].copy_from_slice(&n.to_le_bytes());
        }
        h[56..72].copy_from_slice(&ids[0]);
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&crc32(0, &entries).to_le_bytes());
        let check = crc32(0, &h[..92]);
        h[16..20].copy_from_slice(&check.to_le_bytes());
        h
    };
    let mut front: Vec<u8> = heap::filled(0, MB as usize);
    // what older programs see: one partition of a kind that they do not know, all over the disk
    front[446..462].copy_from_slice(&[0, 0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF, 1, 0, 0, 0, 0, 0, 0, 0]);
    front[458..462].copy_from_slice(&(last.min(u32::MAX.into()) as u32).to_le_bytes());
    front[510..512].copy_from_slice(&[0x55, 0xAA]);
    let at = sector as usize;
    front[at..2 * at].copy_from_slice(&head(1, last, 2));
    front[2 * at..2 * at + entries.len()].copy_from_slice(&entries);
    let mut back = entries.clone();
    back.extend(head(last, 1, last - table));
    Frame { front, back, size }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Bytes;
    use super::*;

    fn part(at: u64, size: u64) -> Part {
        Part { at, size }
    }
    fn seen(disk: &[u8], sector: u32) -> (Layout, u64) {
        let table = look(&Bytes(disk.to_vec(), sector)).ok().unwrap();
        (table.layout, table.sector)
    }
    /// An entry of the older kind of table.
    fn put(disk: &mut [u8], table: usize, i: usize, kind: u8, first: u32, count: u32) {
        let e = &mut disk[table + 446 + 16 * i..][..16];
        (e[0], e[4]) = (if i == 0 { 0x80 } else { 0 }, kind);
        e[8..12].copy_from_slice(&first.to_le_bytes());
        e[12..].copy_from_slice(&count.to_le_bytes());
        disk[table + 510..table + 512].copy_from_slice(&[0x55, 0xAA]);
    }

    #[test]
    fn around_a_volume() {
        for sector in [512, 4096] {
            let volume = 5 * MB + 4096;
            let f = frame(volume, sector, [[1; 16], [2; 16]]);
            assert_eq!(f.size, 8 * MB);
            let mut disk = vec![0; f.size as usize];
            disk[..f.front.len()].copy_from_slice(&f.front);
            let end = disk.len() - f.back.len();
            disk[end..].copy_from_slice(&f.back);
            let layout = (Layout::Parts(vec![part(MB, volume)]), sector);
            assert_eq!(seen(&disk, 0), layout);
            // the front one is damaged: there is another one at the end
            disk[sector as usize + 40] ^= 1;
            assert_eq!(seen(&disk, sector as u32), layout);
            // both are
            let last = disk.len() - sector as usize;
            disk[last + 40] ^= 1;
            assert_eq!(seen(&disk, sector as u32).0, Layout::Unknown);
        }
    }

    #[test]
    fn the_older_kind() {
        let mut disk = vec![0; 4 << 20];
        put(&mut disk, 0, 0, 7, 100, 200);
        put(&mut disk, 0, 1, 0x0F, 1000, 5000);
        put(&mut disk, 1000 * 512, 0, 7, 10, 90);
        put(&mut disk, 1000 * 512, 1, 5, 500, 100);
        put(&mut disk, 1500 * 512, 0, 7, 1, 20);
        let of = |at: u64, size: u64| part(at * 512, size * 512);
        let parts = Layout::Parts(vec![of(100, 200), of(1010, 90), of(1501, 20)]);
        assert_eq!(seen(&disk, 512), (parts, 512));
        assert_eq!(seen(&disk, 0).0, Layout::Unknown, "nobody can tell the size of a sector");

        // a chain that leads back to itself, partitions one over the other, or beyond the end
        let bad = |change: &dyn Fn(&mut [u8])| {
            let mut disk = disk.clone();
            change(&mut disk);
            seen(&disk, 512).0 == Layout::Unknown
        };
        assert!(bad(&|d| put(d, 1500 * 512, 1, 5, 500, 100)));
        // the same with nothing in it, which would go on for ever
        assert!(bad(&|d| put(d, 1500 * 512, 0, 5, 500, 100)));
        assert!(bad(&|d| put(d, 0, 0, 7, 100, 1000)));
        assert!(bad(&|d| put(d, 0, 0, 7, 100, 100_000)));
        assert!(bad(&|d| put(d, 0, 1, 0x0F, u32::MAX, 5000)));
        assert!(bad(&|d| d[510] = 0));
    }
}
