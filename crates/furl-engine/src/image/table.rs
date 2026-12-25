//! Partition tables: which volumes there are on a disk, and the table for a disk that is made up around a single one.
use super::ntfs::Ntfs;
use super::{Disk, MB};
use crate::archive::other::crc32;
use crate::base::Res;
use crate::base::heap::{self, Roomy};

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

/// More than anybody can make with Windows.
const MOST_PARTS: usize = 128;
const SIGNATURE: &[u8] = b"EFI PART";

fn u32_at(data: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()).into()
}
fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

/// With the size of a sector in which it counts.
pub fn look(disk: &dyn Disk) -> Res<(Layout, u64)> {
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
            if let Some(parts) = gpt(disk, sector, at)? {
                return Ok((Layout::Parts(parts), sector));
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
/// They lie on the disk, one behind the other.
fn in_order(mut parts: Vec<Part>, disk: &dyn Disk) -> Option<Vec<Part>> {
    parts.sort_unstable_by_key(|p| p.at);
    let fit = parts.windows(2).all(|p| p[0].at + p[0].size <= p[1].at);
    (fit && parts.last().is_none_or(|p| p.at + p.size <= disk.size())).then_some(parts)
}
/// The table with its head in this sector. None if there is none, or a damaged one.
fn gpt(disk: &dyn Disk, sector: u64, at: u64) -> Res<Option<Vec<Part>>> {
    let mut head: Vec<u8> = heap::filled(0, sector as usize);
    if (at + 1) * sector > disk.size() {
        return Ok(None);
    }
    disk.read(at * sector, &mut head)?;
    let size = u32_at(&head, 12) as usize;
    if &head[..8] != SIGNATURE || !(92..=512).contains(&size) {
        return Ok(None);
    }
    let (check, first) = (u32_at(&head, 16), u64_at(&head, 72));
    let (count, each, of_all) = (u32_at(&head, 80), u32_at(&head, 84), u32_at(&head, 88));
    head[16..20].fill(0);
    let fits = (1..=1024).contains(&count) && each % 128 == 0 && (128..=4096).contains(&each);
    let end = first.checked_mul(sector).and_then(|from| from.checked_add(count * each));
    if u64::from(crc32(0, &head[..size])) != check || !fits || end.is_none_or(|end| end > disk.size()) {
        return Ok(None);
    }
    let mut table: Vec<u8> = heap::filled(0, (count * each) as usize);
    disk.read(first * sector, &mut table)?;
    if u64::from(crc32(0, &table)) != of_all {
        return Ok(None);
    }
    let mut parts = Vec::new();
    for entry in table.chunks_exact(each as usize).filter(|e| e[..16] != [0; 16]) {
        let (first, last) = (u64_at(entry, 32), u64_at(entry, 40));
        let size = last.checked_sub(first).and_then(|n| n.checked_add(1)?.checked_mul(sector));
        let (Some(at), Some(size)) = (first.checked_mul(sector), size) else { return Ok(None) };
        if at.checked_add(size).is_none() || parts.len() == MOST_PARTS {
            return Ok(None);
        }
        parts.add(Part { at, size });
    }
    Ok(in_order(parts, disk))
}
/// The older kind: four entries in the first sector, one of which can lead to a chain of others.
fn mbr(disk: &dyn Disk, sector: u64, start: &[u8; 512]) -> Res<Option<Vec<Part>>> {
    const CHAIN: [u8; 3] = [0x05, 0x0F, 0x85];
    /// Stands in front of the other kind of table, so that nobody takes the disk for an empty one.
    const PROTECTIVE: u8 = 0xEE;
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
            parts.push(Part { at: e.first * sector, size: e.count * sector });
            continue;
        }
        let mut at = e.first;
        while parts.len() < MOST_PARTS {
            let mut data = [0; 512];
            if (at + 1) * sector > disk.size() {
                return Ok(None);
            }
            disk.read(at * sector, &mut data)?;
            let Some(here) = entries(&data) else { return Ok(None) };
            for x in here.iter().filter(|x| !CHAIN.contains(&x.kind)) {
                parts.push(Part { at: (at + x.first) * sector, size: x.count * sector });
            }
            let Some(next) = here.iter().find(|x| CHAIN.contains(&x.kind)) else { break };
            at = e.first + next.first;
        }
    }
    Ok(if parts.is_empty() { None } else { in_order(parts, disk) })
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
            assert_eq!(look(&Bytes(disk.clone(), 0)).ok().unwrap(), layout);
            // the front one is damaged: there is another one at the end
            disk[sector as usize + 40] ^= 1;
            assert_eq!(look(&Bytes(disk.clone(), sector as u32)).ok().unwrap(), layout);
            // both are
            let last = disk.len() - sector as usize;
            disk[last + 40] ^= 1;
            assert_eq!(look(&Bytes(disk, sector as u32)).ok().unwrap().0, Layout::Unknown);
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
        assert_eq!(look(&Bytes(disk.clone(), 512)).ok().unwrap(), (parts, 512));
        assert_eq!(
            look(&Bytes(disk.clone(), 0)).ok().unwrap().0,
            Layout::Unknown,
            "nobody can tell the size of a sector"
        );

        // a chain that leads back to itself, partitions one over the other, or beyond the end
        let bad = |change: &dyn Fn(&mut [u8])| {
            let mut disk = disk.clone();
            change(&mut disk);
            look(&Bytes(disk, 512)).ok().unwrap().0 == Layout::Unknown
        };
        assert!(bad(&|d| put(d, 1500 * 512, 1, 5, 500, 100)));
        assert!(bad(&|d| put(d, 0, 0, 7, 100, 1000)));
        assert!(bad(&|d| put(d, 0, 0, 7, 100, 100_000)));
        assert!(bad(&|d| put(d, 0, 1, 0x0F, u32::MAX, 5000)));
        assert!(bad(&|d| d[510] = 0));
    }
}
