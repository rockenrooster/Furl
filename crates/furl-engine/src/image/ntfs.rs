//! What an image has to know of an NTFS volume: which clusters are in use, and where the files lie whose contents nobody needs.
//!
//! Everything in here comes from a disk that somebody may have made up: no number is believed.
use std::sync::Arc;

use super::Disk;
use crate::base::heap::{self, Roomy};
use crate::base::{Fault, Res};

/// Files at the top of a volume that Windows makes anew when it starts: memory that was written to the disk.
const NOT_NEEDED: [&str; 3] = ["pagefile.sys", "hiberfil.sys", "swapfile.sys"];

// numbers of files
const TABLE: u64 = 0;
const TOP: u64 = 5;
const BITMAP: u64 = 6;
// kinds of attributes
const LIST: u32 = 0x20;
const NAME: u32 = 0x30;
const DATA: u32 = 0x80;
const INDEX_ROOT: u32 = 0x90;
const INDEX_BLOCKS: u32 = 0xA0;
/// A list of attributes cannot be larger, says Microsoft.
const LARGEST_LIST: u64 = 256 << 10;
/// Of the folder at the top. Far more than anybody has there.
const LARGEST_INDEX: u64 = 64 << 20;
/// References to files have a number that says how often the entry was used before in their upper bits.
const NUMBER: u64 = (1 << 48) - 1;

fn sure(b: bool) -> Res {
    if b { Ok(()) } else { Err(Fault::Damaged) }
}
fn number(data: &[u8], at: usize, size: usize) -> Res<u64> {
    let mut x = [0; 8];
    x[..size].copy_from_slice(data.get(at..at + size).ok_or(Fault::Damaged)?);
    Ok(u64::from_le_bytes(x))
}
fn u16_at(data: &[u8], at: usize) -> Res<usize> {
    Ok(number(data, at, 2)? as usize)
}
fn u32_at(data: &[u8], at: usize) -> Res<usize> {
    Ok(number(data, at, 4)? as usize)
}

/// Clusters that follow each other in a file. `at`: where they lie on the volume, unless nothing is stored for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    first: u64,
    count: u64,
    at: Option<u64>,
}
#[derive(Clone, Default, Debug)]
struct Runs(Vec<Run>);
impl Runs {
    fn end(&self) -> u64 {
        self.0.last().map_or(0, |r| r.first + r.count)
    }
    /// Reads what stands in an attribute that begins with this cluster of the file.
    fn add(&mut self, first: u64, mut code: &[u8], clusters: u64) -> Res {
        sure(first == self.end())?;
        let mut place = 0i64;
        while let Some((&head, rest)) = code.split_first().filter(|x| *x.0 != 0) {
            let (length, offset) = (usize::from(head & 15), usize::from(head >> 4));
            sure((1..=8).contains(&length) && offset <= 8 && rest.len() >= length + offset)?;
            let count = number(rest, 0, length)?;
            let first = self.end();
            sure(count != 0 && first.checked_add(count).is_some_and(|end| end <= 1 << 56))?;
            let mut at = None;
            if offset != 0 {
                let unused = 64 - 8 * offset as u32;
                let step = (number(rest, length, offset)? << unused) as i64 >> unused;
                place = place.checked_add(step).ok_or(Fault::Damaged)?;
                let from = u64::try_from(place).map_err(|_| Fault::Damaged)?;
                sure(from.checked_add(count).is_some_and(|end| end <= clusters))?;
                at = Some(from);
            }
            Roomy::add(&mut self.0, Run { first, count, at });
            code = &rest[length + offset..];
        }
        Ok(())
    }
}

/// What an attribute has.
enum Contents {
    Here(Vec<u8>),
    /// And how many bytes these are.
    There(Runs, u64),
}

/// An attribute as it stands in the entry of a file.
struct Attribute<'a> {
    kind: u32,
    name: &'a [u8],
    data: &'a [u8],
}
impl Attribute<'_> {
    fn is(&self, kind: u32, name: &str) -> bool {
        self.kind == kind && self.name.iter().copied().eq(name.encode_utf16().flat_map(u16::to_le_bytes))
    }
    fn is_resident(&self) -> bool {
        self.data[8] == 0
    }
    fn first_cluster(&self) -> Res<u64> {
        if self.is_resident() { Ok(0) } else { number(self.data, 16, 8) }
    }
    /// What is there, if it is there itself.
    fn value(&self) -> Res<&[u8]> {
        sure(self.is_resident())?;
        let (size, at) = (u32_at(self.data, 16)?, u16_at(self.data, 20)?);
        self.data.get(at..at + size).ok_or(Fault::Damaged)
    }
    /// Where otherwise it says in which clusters it lies.
    fn runs(&self) -> Res<&[u8]> {
        sure(!self.is_resident())?;
        self.data.get(u16_at(self.data, 32)?..).ok_or(Fault::Damaged)
    }
}
/// Those in one entry.
fn attributes(entry: &[u8]) -> Res<Vec<Attribute<'_>>> {
    let used = u32_at(entry, 24)?;
    let entry = entry.get(..used).ok_or(Fault::Damaged)?;
    let (mut at, mut all) = (u16_at(entry, 20)?, Vec::new());
    loop {
        let kind = u32_at(entry, at)? as u32;
        if kind == u32::MAX {
            return Ok(all);
        }
        let size = u32_at(entry, at + 4)?;
        sure(size >= 24 && size % 8 == 0)?;
        let data = entry.get(at..at + size).ok_or(Fault::Damaged)?;
        let (length, from) = (usize::from(data[9]), u16_at(data, 10)?);
        let name = if length == 0 { &[] } else { data.get(from..from + 2 * length).ok_or(Fault::Damaged)? };
        sure(data[8] == 0 || size >= 64)?;
        Roomy::add(&mut all, Attribute { kind, name, data });
        at += size;
    }
}

/// The last two bytes of every 512 are somewhere else, so that half written entries can be found out. Puts them back.
fn mend(data: &mut [u8]) -> Res {
    let (at, count) = (u16_at(data, 4)?, u16_at(data, 6)?);
    sure(count == data.len() / 512 + 1 && at + 2 * count <= 510)?;
    let mark = [data[at], data[at + 1]];
    for i in 1..count {
        let end = i * 512 - 2;
        sure(data[end..end + 2] == mark)?;
        data[end] = data[at + 2 * i];
        data[end + 1] = data[at + 2 * i + 1];
    }
    Ok(())
}

/// One bit for every cluster: whether anybody needs what is in it.
pub struct Used {
    bits: Vec<u8>,
    pub clusters: u64,
}
impl Used {
    pub fn has(&self, cluster: u64) -> bool {
        self.bits[(cluster / 8) as usize] >> (cluster % 8) & 1 != 0
    }
    /// How many follow that are all like this one, up to `end`.
    pub fn alike(&self, cluster: u64, end: u64) -> u64 {
        let (on, mut c) = (self.has(cluster), cluster + 1);
        let all = if on { 0xFF } else { 0 };
        while c < end {
            if c % 8 == 0 && self.bits[(c / 8) as usize] == all {
                c += 8;
            } else if self.has(c) == on {
                c += 1;
            } else {
                break;
            }
        }
        c.min(end) - cluster
    }
    fn clear(&mut self, from: u64, count: u64) {
        for c in from..from + count {
            self.bits[(c / 8) as usize] &= !(1 << (c % 8));
        }
    }
    pub fn count(&self) -> u64 {
        let whole = &self.bits[..(self.clusters / 8) as usize];
        let rest = (self.clusters / 8 * 8..self.clusters).filter(|&c| self.has(c)).count() as u64;
        whole.iter().map(|b| u64::from(b.count_ones())).sum::<u64>() + rest
    }
}

pub struct Ntfs {
    disk: Arc<dyn Disk>,
    /// In bytes.
    pub cluster: u64,
    pub clusters: u64,
    /// Size of an entry in the table of all files, and where that lies.
    entry: usize,
    table: Runs,
}
impl Ntfs {
    /// Whether that is how a volume with NTFS begins.
    pub fn is_one(boot: &[u8]) -> bool {
        boot.len() >= 512 && &boot[3..11] == b"NTFS    " && boot[510..512] == [0x55, 0xAA]
    }
    /// Of the volume that begins like this: bytes in a sector, and in all of it.
    pub fn sector_and_size(boot: &[u8]) -> Res<(u64, u64)> {
        let (sector, sectors) = (number(boot, 11, 2)?, number(boot, 40, 8)?);
        sure(sector.is_power_of_two() && (512..=4096).contains(&sector) && sectors != 0)?;
        // its first sector stands once more behind all others
        let size = sectors.checked_add(1).and_then(|n| n.checked_mul(sector)).ok_or(Fault::Damaged)?;
        Ok((sector, size))
    }
    /// The whole disk is one volume.
    pub fn open(disk: Arc<dyn Disk>) -> Res<Self> {
        let mut boot = [0; 512];
        disk.read(0, &mut boot)?;
        sure(Self::is_one(&boot))?;
        let (sector, size) = Self::sector_and_size(&boot)?;
        // more than 128 sectors are written as a power of two
        let per_cluster = match boot[13] {
            n @ 1..=128 if n.is_power_of_two() => u64::from(n),
            n @ 244..=255 => 1 << (256 - u32::from(n)),
            _ => return Err(Fault::Damaged),
        };
        let cluster = per_cluster * sector;
        let clusters = (size / sector - 1) / per_cluster;
        sure(cluster <= 2 << 20 && size - sector <= disk.size() && clusters != 0)?;
        let entry = match boot[64] as i8 {
            n @ 1.. => n as u64 * cluster,
            n @ -16..=-9 => 1 << -n,
            _ => return Err(Fault::Damaged),
        } as usize;
        sure(entry.is_power_of_two() && (512..=65536).contains(&entry))?;
        let first = number(&boot, 48, 8)?;
        sure(first < clusters)?;
        // the first entry of the table is about the table itself
        let count = (entry as u64).div_ceil(cluster);
        let start = Runs(heap::gather([Run { first: 0, count, at: Some(first) }]));
        let mut x = Self { disk, cluster, clusters, entry, table: start };
        x.find_table()?;
        Ok(x)
    }
    /// Its place can be written down in several entries, each of which lies in what the ones before it tell of.
    fn find_table(&mut self) -> Res {
        let entry = self.read_entry(TABLE)?.ok_or(Fault::Damaged)?;
        let own = attributes(&entry)?;
        let mut table = Runs::default();
        let first = own.iter().find(|a| a.is(DATA, "")).ok_or(Fault::Damaged)?;
        table.add(first.first_cluster()?, first.runs()?, self.clusters)?;
        self.table = table;
        for (at, other) in self.elsewhere(&own, TABLE, DATA, "")? {
            if at != 0 {
                let entry = self.part_of(other, TABLE)?;
                let all = attributes(&entry)?;
                let a = all.iter().find(|a| a.is(DATA, "") && a.first_cluster().ok() == Some(at));
                let clusters = self.clusters;
                self.table.add(at, a.ok_or(Fault::Damaged)?.runs()?, clusters)?;
            }
        }
        Ok(())
    }

    fn read_in(&self, runs: &Runs, mut at: u64, mut to: &mut [u8]) -> Res {
        while !to.is_empty() {
            let cluster = at / self.cluster;
            let i = runs.0.partition_point(|r| r.first + r.count <= cluster);
            let run = runs.0.get(i).ok_or(Fault::Damaged)?;
            let inside = at - run.first * self.cluster;
            let n = (run.count * self.cluster - inside).min(to.len() as u64) as usize;
            let (part, rest) = to.split_at_mut(n);
            match run.at {
                Some(place) => self.disk.read(place * self.cluster + inside, part)?,
                None => part.fill(0),
            }
            to = rest;
            at += n as u64;
        }
        Ok(())
    }
    /// The entry of a file. None if there is none with this number.
    fn read_entry(&self, file: u64) -> Res<Option<Vec<u8>>> {
        let mut entry = heap::filled(0, self.entry);
        self.read_in(&self.table, file.checked_mul(self.entry as u64).ok_or(Fault::Damaged)?, &mut entry)?;
        if &entry[..4] != b"FILE" {
            return Ok(None);
        }
        mend(&mut entry)?;
        let in_use = entry[22] & 1 != 0;
        Ok(in_use.then_some(entry))
    }
    /// An entry that goes on with what does not fit into that of `file`.
    fn part_of(&self, reference: u64, file: u64) -> Res<Vec<u8>> {
        let entry = self.read_entry(reference & NUMBER)?.ok_or(Fault::Damaged)?;
        sure(number(&entry, 32, 8)? & NUMBER == file)?;
        Ok(entry)
    }
    /// Where the parts of an attribute stand that have no room in the entry of the file: their first clusters and the other entries.
    fn elsewhere(&self, own: &[Attribute], file: u64, kind: u32, name: &str) -> Res<Vec<(u64, u64)>> {
        let mut all = Vec::new();
        let Some(list) = own.iter().find(|a| a.kind == LIST) else { return Ok(all) };
        let list = match list.is_resident() {
            true => heap::copy_of(list.value()?),
            false => {
                let mut runs = Runs::default();
                runs.add(list.first_cluster()?, list.runs()?, self.clusters)?;
                self.read_all(&runs, number(list.data, 48, 8)?, LARGEST_LIST)?
            }
        };
        let mut rest = &list[..];
        while rest.len() >= 26 {
            let size = u16_at(rest, 4)?;
            sure(size >= 26 && size <= rest.len())?;
            let (length, from) = (usize::from(rest[6]), usize::from(rest[7]));
            let text = if length == 0 { &[] } else { rest.get(from..from + 2 * length).ok_or(Fault::Damaged)? };
            let (at, other) = (number(rest, 8, 8)?, number(rest, 16, 8)?);
            if (Attribute { kind: u32_at(rest, 0)? as u32, name: text, data: &[] }).is(kind, name)
                && other & NUMBER != file
            {
                all.add((at, other));
            }
            rest = &rest[size..];
        }
        all.sort_unstable();
        Ok(all)
    }
    fn read_all(&self, runs: &Runs, size: u64, most: u64) -> Res<Vec<u8>> {
        sure(size <= most && size <= runs.end().saturating_mul(self.cluster))?;
        let mut data = heap::filled(0, size as usize);
        self.read_in(runs, 0, &mut data)?;
        Ok(data)
    }
    /// None if the file has no such attribute.
    fn contents(&self, entry: &[u8], file: u64, kind: u32, name: &str) -> Res<Option<Contents>> {
        let own = attributes(entry)?;
        let mut parts: Vec<(u64, Vec<u8>, u64)> = Vec::new();
        let mut take = |a: &Attribute| -> Res<()> {
            parts.add((a.first_cluster()?, heap::copy_of(a.runs()?), number(a.data, 48, 8)?));
            Ok(())
        };
        for a in own.iter().filter(|a| a.is(kind, name)) {
            if a.is_resident() {
                return Ok(Some(Contents::Here(heap::copy_of(a.value()?))));
            }
            take(a)?;
        }
        for (at, other) in self.elsewhere(&own, file, kind, name)? {
            let entry = self.part_of(other, file)?;
            let all = attributes(&entry)?;
            let a = all.iter().find(|a| a.is(kind, name) && a.first_cluster().ok() == Some(at));
            let a = a.ok_or(Fault::Damaged)?;
            if a.is_resident() {
                return Ok(Some(Contents::Here(heap::copy_of(a.value()?))));
            }
            take(a)?;
        }
        parts.sort_unstable_by_key(|p| p.0);
        let Some(size) = parts.first().map(|p| p.2) else { return Ok(None) };
        let mut runs = Runs::default();
        for (first, code, _) in &parts {
            runs.add(*first, code, self.clusters)?;
        }
        Ok(Some(Contents::There(runs, size)))
    }

    /// What the volume itself says is in use.
    pub fn used(&self) -> Res<Used> {
        let entry = self.read_entry(BITMAP)?.ok_or(Fault::Damaged)?;
        let size = self.clusters.div_ceil(8);
        let mut bits = match self.contents(&entry, BITMAP, DATA, "")?.ok_or(Fault::Damaged)? {
            Contents::Here(data) => data,
            Contents::There(runs, there) => {
                sure(there >= size)?;
                self.read_all(&runs, size, size)?
            }
        };
        sure(bits.len() as u64 >= size)?;
        bits.truncate(size as usize);
        Ok(Used { bits, clusters: self.clusters })
    }

    /// Forgets the clusters of files that have been memory of Windows until it was shut down. Returns the names of these files, and how
    /// many bytes that are.
    pub fn leave_out(&self, used: &mut Used) -> Res<Vec<(String, u64)>> {
        let mut gone = Vec::new();
        for (name, reference) in self.at_the_top()? {
            let Some(runs) = self.is_file(reference, &name)? else { continue };
            let mut count = 0;
            for run in &runs.0 {
                if let Some(at) = run.at {
                    used.clear(at, run.count);
                    count += run.count;
                }
            }
            gone.add((name, count * self.cluster));
        }
        Ok(gone)
    }
    /// Those of the files in question that the folder at the top may have.
    fn at_the_top(&self) -> Res<Vec<(String, u64)>> {
        let entry = self.read_entry(TOP)?.ok_or(Fault::Damaged)?;
        let Some(Contents::Here(root)) = self.contents(&entry, TOP, INDEX_ROOT, "$I30")? else {
            return Err(Fault::Damaged);
        };
        let mut found = Vec::new();
        names_in(root.get(16..).ok_or(Fault::Damaged)?, &mut found)?;
        let block = u32_at(&root, 8)?;
        let blocks = self.contents(&entry, TOP, INDEX_BLOCKS, "$I30")?;
        if let Some(Contents::There(runs, size)) = blocks {
            sure(block.is_power_of_two() && (512..=65536).contains(&block))?;
            let mut all = self.read_all(&runs, size, LARGEST_INDEX)?;
            // some of them may not be in use any more, which does no harm: somebody asks the files themselves
            for data in all.chunks_exact_mut(block).filter(|data| &data[..4] == b"INDX") {
                mend(data)?;
                names_in(&data[24..], &mut found)?;
            }
        }
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }
    /// Where the contents of a file lie, if there is one with this number that is called that, at the top and nowhere else.
    fn is_file(&self, reference: u64, name: &str) -> Res<Option<Runs>> {
        let file = reference & NUMBER;
        let Some(entry) = self.read_entry(file)? else { return Ok(None) };
        let (times, links, folder) = (number(&entry, 16, 2)?, u16_at(&entry, 18)?, entry[22] & 2 != 0);
        if times != reference >> 48 || links != 1 || folder {
            return Ok(None);
        }
        // even that can stand somewhere else, if the file lies in many pieces
        let Some(Contents::Here(value)) = self.contents(&entry, file, NAME, "")? else { return Ok(None) };
        if number(&value, 0, 8)? & NUMBER != TOP || !name_of(&value)?.eq_ignore_ascii_case(name) {
            return Ok(None);
        }
        Ok(match self.contents(&entry, file, DATA, "")? {
            Some(Contents::There(runs, _)) => Some(runs),
            _ => None, // it is so small that it lies in its entry
        })
    }
}
/// Of a name as entries of files and of folders have it.
fn name_of(value: &[u8]) -> Res<String> {
    let length = usize::from(*value.get(64).ok_or(Fault::Damaged)?);
    let text = value.get(66..66 + 2 * length).ok_or(Fault::Damaged)?;
    let units = text.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    Ok(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect())
}
/// Goes through a part of a folder, `data` beginning with its head, and picks out the files in question.
fn names_in(data: &[u8], found: &mut Vec<(String, u64)>) -> Res {
    let (mut at, end) = (u32_at(data, 0)?, u32_at(data, 4)?);
    let data = data.get(..end).ok_or(Fault::Damaged)?;
    loop {
        let (size, flags) = (u16_at(data, at + 8)?, u16_at(data, at + 12)?);
        if flags & 2 != 0 {
            return Ok(()); // the last one has no name
        }
        sure(size >= 16)?;
        let entry = data.get(at..at + size).ok_or(Fault::Damaged)?;
        let name = name_of(entry.get(16..).ok_or(Fault::Damaged)?)?;
        if let Some(known) = NOT_NEEDED.iter().find(|n| n.eq_ignore_ascii_case(&name)) {
            found.add((known.to_string(), number(entry, 0, 8)?));
        }
        at += size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_of_clusters() {
        // 24 clusters at 0x5634, 8 that are not stored, 3 that lie 16 before the first ones
        let code = [0x21, 0x18, 0x34, 0x56, 0x01, 0x08, 0x11, 0x03, 0xF0, 0x00];
        let mut runs = Runs::default();
        assert!(runs.add(0, &code, 1 << 20).is_ok());
        let run = |first, count, at| Run { first, count, at };
        assert_eq!(runs.0, [run(0, 24, Some(0x5634)), run(24, 8, None), run(32, 3, Some(0x5624))]);
        assert!(runs.add(34, &code, 1 << 20).is_err() && runs.add(35, &code, 1 << 20).is_ok(), "no gaps");
        for bad in
            [&[0x21, 0x18, 0x34][..], &[0x11, 0x03, 0xF0, 0], &[0x10, 0x03, 0], &[0x11, 0x00, 0x05, 0], &[0x9F; 20]]
        {
            assert!(Runs::default().add(0, bad, 1 << 20).is_err(), "{bad:x?}");
        }
        assert!(Runs::default().add(0, &code, 0x5634 + 23).is_err(), "not behind the end");
    }

    #[test]
    fn clusters_in_use() {
        let mut used = Used { bits: vec![0xFF, 0xFF, 0x0F, 0, 0, 0x80, 0xFF, 1], clusters: 57 };
        assert_eq!((used.count(), used.alike(0, 57), used.alike(3, 57), used.alike(3, 9)), (30, 20, 17, 6));
        assert_eq!((used.alike(20, 57), used.alike(47, 57), used.alike(50, 57)), (27, 10, 7));
        used.clear(6, 4);
        assert_eq!((used.count(), used.alike(0, 57), used.alike(6, 57)), (26, 6, 4));
    }

    #[test]
    fn ends_of_sectors() {
        let mut data = vec![0u8; 1024];
        (data[4], data[6]) = (48, 3);
        data[48..54].copy_from_slice(&[7, 7, 1, 2, 3, 4]);
        (data[510], data[511], data[1022], data[1023]) = (7, 7, 7, 7);
        let mut torn = data.clone();
        assert!(mend(&mut data).is_ok());
        assert_eq!((&data[510..512], &data[1022..]), (&[1, 2][..], &[3, 4][..]));
        torn[1022] = 6;
        assert!(mend(&mut torn).is_err());
        assert!(mend(&mut vec![0; 1024]).is_err() && mend(&mut [0; 6]).is_err());
    }
}
