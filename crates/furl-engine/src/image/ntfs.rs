//! What an image has to know of an NTFS volume: which clusters are in use, and where the files lie whose contents nobody needs.
//!
//! Everything in here comes from a disk that somebody may have made up: no number is believed.
use core::ops::Range;
use std::sync::Arc;

use super::Disk;
use crate::base::heap::{self, Roomy};
use crate::base::{Fault, Res};

/// Files at the top of a volume that Windows makes anew when it starts: memory that was written to the disk.
const NOT_NEEDED: [&str; 3] = ["pagefile.sys", "hiberfil.sys", "swapfile.sys"];

// numbers of files
pub const TABLE: u64 = 0;
pub const MIRROR: u64 = 1;
pub const LOG: u64 = 2;
pub const ABOUT: u64 = 3;
pub const TOP: u64 = 5;
pub const BITMAP: u64 = 6;
pub const BAD: u64 = 8;
// kinds of attributes
pub const LIST: u32 = 0x20;
pub const NAME: u32 = 0x30;
const LABEL: u32 = 0x60;
pub const VERSION: u32 = 0x70;
pub const DATA: u32 = 0x80;
const INDEX_ROOT: u32 = 0x90;
const INDEX_BLOCKS: u32 = 0xA0;
/// A list of attributes cannot be larger, says Microsoft.
const LARGEST_LIST: u64 = 256 << 10;
/// Of the folder at the top. Far more than anybody has there.
const LARGEST_INDEX: u64 = 64 << 20;
/// References to files have a number that says how often the entry was used before in their upper bits.
pub const NUMBER: u64 = (1 << 48) - 1;

pub fn sure(b: bool) -> Res {
    if b { Ok(()) } else { Err(Fault::Damaged) }
}
pub fn number(data: &[u8], at: usize, size: usize) -> Res<u64> {
    let mut x = [0; 8];
    x[..size].copy_from_slice(data.get(at..at + size).ok_or(Fault::Damaged)?);
    Ok(u64::from_le_bytes(x))
}
pub fn u16_at(data: &[u8], at: usize) -> Res<usize> {
    Ok(number(data, at, 2)? as usize)
}
pub fn u32_at(data: &[u8], at: usize) -> Res<usize> {
    Ok(number(data, at, 4)? as usize)
}

/// Clusters that follow each other in a file. `at`: where they lie on the volume, unless nothing is stored for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub first: u64,
    pub count: u64,
    pub at: Option<u64>,
}
#[derive(Clone, Default, Debug)]
pub struct Runs(pub Vec<Run>);
impl Runs {
    pub fn end(&self) -> u64 {
        self.0.last().map_or(0, |r| r.first + r.count)
    }
    /// Reads what stands in an attribute that begins with this cluster of the file.
    pub fn add(&mut self, first: u64, code: &[u8], clusters: u64) -> Res {
        sure(first == self.end())?;
        self.go_on(first, code, clusters)
    }
    /// The same, whatever is missing in front of it.
    fn go_on(&mut self, mut first: u64, mut code: &[u8], clusters: u64) -> Res {
        let mut place = 0i64;
        while let Some((&head, rest)) = code.split_first().filter(|x| *x.0 != 0) {
            let (length, offset) = (usize::from(head & 15), usize::from(head >> 4));
            sure((1..=8).contains(&length) && offset <= 8 && rest.len() >= length + offset)?;
            let count = number(rest, 0, length)?;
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
            first += count;
            code = &rest[length + offset..];
        }
        Ok(())
    }
    /// How an attribute says all that, in the way that Windows does it: what lies one behind the other is one run, and no number has more bytes than it needs.
    pub fn code(&self) -> Vec<u8> {
        /// With the bit for its sign.
        fn bytes(n: i64) -> usize {
            let bits = 65 - if n < 0 { !n } else { n }.leading_zeros() as usize;
            bits.div_ceil(8)
        }
        let (mut out, mut place) = (Vec::new(), 0);
        let touch = |a: &Run, b: &Run| match (a.at, b.at) {
            (Some(x), Some(y)) => x + a.count == y,
            (x, y) => x.is_none() && y.is_none(),
        };
        for together in self.0.chunk_by(touch) {
            let count = together.iter().map(|r| r.count).sum::<u64>() as i64;
            let step = together[0].at.map(|at| at as i64 - place);
            let (length, offset) = (bytes(count), step.map_or(0, bytes));
            out.add((offset << 4 | length) as u8);
            out.add_each(count.to_le_bytes()[..length].iter().copied());
            out.add_each(step.unwrap_or(0).to_le_bytes()[..offset].iter().copied());
            place += step.unwrap_or(0);
        }
        out.add(0);
        out
    }
}

/// What an attribute has.
pub enum Contents {
    Here(Vec<u8>),
    /// And how many bytes these are.
    There(Runs, u64),
}

/// An attribute as it stands in the entry of a file.
pub struct Attribute<'a> {
    pub kind: u32,
    name: &'a [u8],
    pub data: &'a [u8],
}
impl Attribute<'_> {
    pub fn is(&self, kind: u32, name: &str) -> bool {
        self.kind == kind && self.name.iter().copied().eq(name.encode_utf16().flat_map(u16::to_le_bytes))
    }
    pub fn is_resident(&self) -> bool {
        self.data[8] == 0
    }
    /// Behind its name, counted from where it begins itself.
    pub fn name_ends(&self) -> Res<usize> {
        Ok(if self.name.is_empty() { 0 } else { u16_at(self.data, 10)? + self.name.len() })
    }
    pub fn first_cluster(&self) -> Res<u64> {
        if self.is_resident() { Ok(0) } else { number(self.data, 16, 8) }
    }
    /// What is there, if it is there itself.
    fn value(&self) -> Res<&[u8]> {
        sure(self.is_resident())?;
        let (size, at) = (u32_at(self.data, 16)?, u16_at(self.data, 20)?);
        self.data.get(at..at + size).ok_or(Fault::Damaged)
    }
    /// Where otherwise it says in which clusters it lies.
    pub fn runs(&self) -> Res<&[u8]> {
        sure(!self.is_resident())?;
        self.data.get(u16_at(self.data, 32)?..).ok_or(Fault::Damaged)
    }
    /// These clusters. Others of the same file can stand in other entries.
    pub fn places(&self, clusters: u64) -> Res<Runs> {
        let (first, mut runs) = (self.first_cluster()?, Runs::default());
        runs.go_on(first, self.runs()?, clusters)?;
        // it says itself which is the last one, one less than none if there are none
        let end = runs.0.last().map_or(first, |r| r.first + r.count);
        sure(number(self.data, 24, 8)?.wrapping_add(1) == end)?;
        Ok(runs)
    }
}
/// Those in one entry.
pub fn attributes(entry: &[u8]) -> Res<Vec<Attribute<'_>>> {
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
pub fn mend(data: &mut [u8]) -> Res {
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

/// The other way round, after something in there has changed.
pub fn protect(data: &mut [u8]) -> Res {
    let (at, count) = (u16_at(data, 4)?, u16_at(data, 6)?);
    sure(count == data.len() / 512 + 1 && at + 2 * count <= 510)?;
    let mark = [data[at], data[at + 1]];
    for i in 1..count {
        let end = i * 512 - 2;
        data.copy_within(end..end + 2, at + 2 * i);
        data[end..end + 2].copy_from_slice(&mark);
    }
    Ok(())
}

/// One bit for every cluster: whether anybody needs what is in it.
#[derive(Clone, PartialEq, Eq)]
pub struct Used {
    pub bits: Vec<u8>,
    pub clusters: u64,
}
impl Used {
    /// Nobody needs any of them.
    pub fn nothing(clusters: u64) -> Self {
        Self { bits: heap::filled(0, clusters.div_ceil(8) as usize), clusters }
    }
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
    /// Somebody may need any of them.
    pub fn all(clusters: u64) -> Self {
        Self { bits: heap::filled(0xFF, clusters.div_ceil(8) as usize), clusters }
    }
    /// Marks them as used. False if somebody has one of them already.
    pub fn take(&mut self, from: u64, count: u64) -> bool {
        let mut free = true;
        let mut c = from;
        while c < from + count {
            let byte = &mut self.bits[(c / 8) as usize];
            if c % 8 == 0 && from + count - c >= 8 {
                free &= *byte == 0;
                *byte = 0xFF;
                c += 8;
            } else {
                free &= *byte >> (c % 8) & 1 == 0;
                *byte |= 1 << (c % 8);
                c += 1;
            }
        }
        free
    }
    pub fn set(&mut self, from: u64, count: u64) {
        for c in from..from + count {
            self.bits[(c / 8) as usize] |= 1 << (c % 8);
        }
    }
    pub fn clear(&mut self, from: u64, count: u64) {
        for c in from..from + count {
            self.bits[(c / 8) as usize] &= !(1 << (c % 8));
        }
    }
    pub fn count(&self) -> u64 {
        self.count_in(0..self.clusters)
    }
    /// Of these clusters. The first one is a multiple of eight.
    pub fn count_in(&self, clusters: Range<u64>) -> u64 {
        let (from, whole) = (clusters.start / 8, clusters.end / 8);
        let bytes = &self.bits[from as usize..whole as usize];
        let (words, rest) = bytes.as_chunks::<8>();
        let in_words = words.iter().map(|w| u64::from(u64::from_le_bytes(*w).count_ones())).sum::<u64>();
        let in_rest = rest.iter().map(|b| u64::from(b.count_ones())).sum::<u64>();
        in_words + in_rest + (whole * 8..clusters.end).filter(|&c| self.has(c)).count() as u64
    }
    /// The one that is used and has `before` other ones in front of it that are as well, counted from this multiple of eight on.
    pub fn nth(&self, from: u64, mut before: u64) -> u64 {
        for (i, byte) in self.bits.iter().enumerate().skip((from / 8) as usize) {
            let here = u64::from(byte.count_ones());
            if before < here {
                let bit = (0..8).filter(|b| byte >> b & 1 != 0).nth(before as usize);
                return 8 * i as u64 + bit.unwrap_or(0);
            }
            before -= here;
        }
        self.clusters
    }
    /// Whether the same clusters are used. What stands behind the last one means nothing.
    pub fn is_like(&self, other: &Self) -> bool {
        let whole = (self.clusters / 8) as usize;
        self.clusters == other.clusters
            && self.bits[..whole] == other.bits[..whole]
            && (whole as u64 * 8..self.clusters).all(|c| self.has(c) == other.has(c))
    }
}

pub struct Ntfs {
    pub disk: Arc<dyn Disk>,
    /// In bytes.
    pub sector: u64,
    pub cluster: u64,
    pub clusters: u64,
    /// Size of an entry in the table of all files, and where that lies.
    pub entry: usize,
    pub table: Runs,
    /// So many entries it has. Behind them nobody has written anything yet.
    pub entries: u64,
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
        let mut x = Self { disk, sector, cluster, clusters, entry, table: start, entries: 1 };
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
        let written = number(first.data, 56, 8)?;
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
        // what is missing at the end would be missed by whoever wants to read it
        self.entries = written.min(self.table.end().saturating_mul(self.cluster)) / self.entry as u64;
        Ok(())
    }
    /// Goes through all entries, one after the other, whether they are in use or not.
    pub fn each_entry(&self, f: &mut dyn FnMut(u64, &mut [u8]) -> Res) -> Res {
        const AT_ONCE: usize = 4 << 20;
        let mut some: Vec<u8> = heap::filled(0, AT_ONCE.min(self.entries.saturating_mul(self.entry as u64) as usize));
        let mut number_of = 0;
        while number_of < self.entries {
            let count = (some.len() / self.entry).min((self.entries - number_of) as usize);
            let some = &mut some[..count * self.entry];
            self.read_in(&self.table, number_of * self.entry as u64, some)?;
            for entry in some.chunks_exact_mut(self.entry) {
                f(number_of, entry)?;
                number_of += 1;
            }
        }
        Ok(())
    }

    pub fn read_in(&self, runs: &Runs, mut at: u64, mut to: &mut [u8]) -> Res {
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
    pub fn read_entry(&self, file: u64) -> Res<Option<Vec<u8>>> {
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
        while !rest.is_empty() {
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
    pub fn contents(&self, entry: &[u8], file: u64, kind: u32, name: &str) -> Res<Option<Contents>> {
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

    /// Where the contents of a file lie that has them in clusters, and how many bytes they have.
    pub fn place_of(&self, file: u64) -> Res<(Runs, u64)> {
        let entry = self.read_entry(file)?.ok_or(Fault::Damaged)?;
        match self.contents(&entry, file, DATA, "")? {
            Some(Contents::There(runs, size)) => Ok((runs, size)),
            _ => Err(Fault::Damaged),
        }
    }
    /// Where people find a file, as far as its entries tell.
    pub fn path_of(&self, file: u64) -> String {
        let (mut path, mut at) = (String::new(), file);
        for _ in 0..64 {
            if at == TOP {
                return path;
            }
            let entry = self.read_entry(at).ok().flatten();
            let value = entry.and_then(|entry| self.contents(&entry, at, NAME, "").ok().flatten());
            let Some(Contents::Here(value)) = value else { break };
            let (Ok(parent), Ok(name)) = (number(&value, 0, 8), name_of(&value)) else { break };
            path = format!("\\{name}{path}");
            at = parent & NUMBER;
        }
        format!("?{path}")
    }
    /// Where the table of all files lies: beginnings and sizes, in bytes.
    pub fn table_places(&self) -> Vec<(u64, u64)> {
        places_of(&self.table, self.cluster)
    }
    /// Where the rights lie, which all files have in common. A list of all files needs these besides that table. They aren't much, but they grow a little at a time, so they lie in hundreds of places all over the disk.
    pub fn rights_places(&self) -> Res<Vec<(u64, u64)>> {
        const RIGHTS: u64 = 9;
        const NUMBER: u64 = (1 << 48) - 1;
        let mut all = Vec::new();
        self.each_entry(&mut |n, entry| {
            if &entry[..4] != b"FILE" || entry[22] & 1 == 0 {
                return Ok(());
            }
            // what doesn't fit into an entry stands in others, which say whose they are
            if n != RIGHTS && number(entry, 32, 8)? & NUMBER != RIGHTS {
                return Ok(());
            }
            mend(entry)?;
            for a in attributes(entry)?.iter().filter(|a| a.is(DATA, "$SDS") && !a.is_resident()) {
                all.add_each(places_of(&a.places(self.clusters)?, self.cluster));
            }
            Ok(())
        })?;
        Ok(all)
    }
    /// What people call the volume. Nothing if they do not.
    pub fn label(&self) -> Res<String> {
        let entry = self.read_entry(ABOUT)?.ok_or(Fault::Damaged)?;
        let Some(Contents::Here(value)) = self.contents(&entry, ABOUT, LABEL, "")? else { return Ok(String::new()) };
        let units = value.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
        Ok(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect())
    }
    /// That of the file system, such as 3 and 1.
    pub fn version(&self) -> Res<[u8; 2]> {
        let entry = self.read_entry(ABOUT)?.ok_or(Fault::Damaged)?;
        match self.contents(&entry, ABOUT, VERSION, "")? {
            Some(Contents::Here(value)) if value.len() >= 10 => Ok([value[8], value[9]]),
            _ => Err(Fault::Damaged),
        }
    }
    /// Newer versions of Windows set clusters aside for their updates. So many of these nobody has used yet. They are free, but not for anybody else: when there are no others left, the volume is full. None if it says so in a way that nobody here knows.
    pub fn set_aside(&self) -> Res<Option<u64>> {
        let entry = self.read_entry(BITMAP)?.ok_or(Fault::Damaged)?;
        let about = match self.contents(&entry, BITMAP, DATA, "$SRAT")? {
            None => return Ok(Some(0)),
            Some(Contents::Here(about)) => about,
            // a handful of numbers, which have always had room there
            Some(Contents::There(..)) => return Ok(None),
        };
        // The head says where two lists begin. In the first one, every kind of these clusters has its number, something about it, and how many there are. In the second one stands how many of them are in use.
        const EACH: usize = 12;
        let read = || -> Res<u64> {
            let (first, second) = (u16_at(&about, 8)?, u16_at(&about, 4)?);
            let kinds = about.len().checked_sub(second).ok_or(Fault::Damaged)? / 4;
            sure(u16_at(&about, 10)? == EACH && first >= 16 && first + kinds * EACH <= second && kinds != 0)?;
            let mut sum = 0;
            for i in 0..kinds {
                sure(u32_at(&about, first + i * EACH)? == i + 1)?;
                let (all, used) = (u32_at(&about, first + i * EACH + 8)?, u32_at(&about, second + i * 4)?);
                sum += all.saturating_sub(used) as u64;
            }
            Ok(sum)
        };
        match read() {
            Ok(sum) => Ok(Some(sum)),
            Err(Fault::Damaged) => Ok(None),
            Err(e) => Err(e),
        }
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
        for (name, reference) in self.at_the_top(&NOT_NEEDED)? {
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
    /// Whether a PC may start with something that lies on this volume: a Windows, or what looks for one.
    pub fn starts_a_pc(&self) -> Res<bool> {
        Ok(!self.at_the_top(&["Windows", "bootmgr"])?.is_empty())
    }
    /// Those of these files and folders that the folder at the top may have.
    fn at_the_top(&self, wanted: &[&str]) -> Res<Vec<(String, u64)>> {
        let entry = self.read_entry(TOP)?.ok_or(Fault::Damaged)?;
        let Some(Contents::Here(root)) = self.contents(&entry, TOP, INDEX_ROOT, "$I30")? else {
            return Err(Fault::Damaged);
        };
        let mut found = Vec::new();
        names_in(root.get(16..).ok_or(Fault::Damaged)?, wanted, &mut found)?;
        let block = u32_at(&root, 8)?;
        let blocks = self.contents(&entry, TOP, INDEX_BLOCKS, "$I30")?;
        if let Some(Contents::There(runs, size)) = blocks {
            sure(block.is_power_of_two() && (512..=65536).contains(&block))?;
            let mut all = self.read_all(&runs, size, LARGEST_INDEX)?;
            // some of them may not be in use any more, which does no harm: somebody asks the files themselves
            for data in all.chunks_exact_mut(block).filter(|data| &data[..4] == b"INDX") {
                mend(data)?;
                names_in(&data[24..], wanted, &mut found)?;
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
fn places_of(runs: &Runs, cluster: u64) -> Vec<(u64, u64)> {
    heap::gather(runs.0.iter().filter_map(|r| Some((r.at? * cluster, r.count * cluster))))
}
/// Of a name as entries of files and of folders have it.
pub fn name_of(value: &[u8]) -> Res<String> {
    let length = usize::from(*value.get(64).ok_or(Fault::Damaged)?);
    let text = value.get(66..66 + 2 * length).ok_or(Fault::Damaged)?;
    let units = text.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    Ok(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect())
}
/// Goes through a part of a folder, `data` beginning with its head, and picks out what is `wanted`.
fn names_in(data: &[u8], wanted: &[&str], found: &mut Vec<(String, u64)>) -> Res {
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
        if let Some(known) = wanted.iter().find(|n| n.eq_ignore_ascii_case(&name)) {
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

    /// What is written down can be read, and it is as short as Windows writes it.
    #[test]
    fn places_of_clusters_written_down() {
        let run = |first, count, at| Run { first, count, at };
        let code = |all: &[Run]| Runs(all.to_vec()).code();
        let example = [run(0, 24, Some(0x5634)), run(24, 8, None), run(32, 3, Some(0x5624))];
        assert_eq!(code(&example), [0x21, 0x18, 0x34, 0x56, 0x01, 0x08, 0x11, 0x03, 0xF0, 0x00]);
        // the highest bit is that of the sign, for both numbers
        assert_eq!(code(&[run(0, 127, Some(127))]), [0x11, 0x7F, 0x7F, 0]);
        assert_eq!(code(&[run(0, 128, Some(128))]), [0x22, 0x80, 0, 0x80, 0, 0]);
        assert_eq!(code(&[run(0, 1, Some(500)), run(1, 1, Some(372))]), [0x21, 1, 0xF4, 1, 0x11, 1, 0x80, 0]);
        assert_eq!(code(&[run(0, 1, Some(500)), run(1, 1, Some(371))]), [0x21, 1, 0xF4, 1, 0x21, 1, 0x7F, 0xFF, 0]);
        assert_eq!(code(&[]), [0]);
        // one behind the other is one, also of what is not stored
        assert_eq!(
            code(&[run(0, 5, Some(9)), run(5, 6, Some(14)), run(11, 1, None), run(12, 2, None)]),
            [0x11, 11, 9, 1, 3, 0]
        );
        let mut state = 3u64;
        let mut below = |n: u64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 24) % n
        };
        for _ in 0..3000 {
            let (mut runs, mut first) = (Vec::new(), below(1000));
            let begin = first;
            for _ in 0..below(9) {
                let (most, far) = (1 << below(38), 1 << (1 + below(39)));
                let (count, at) = (1 + below(most), below(far));
                runs.push(run(first, count, (below(4) != 0).then_some(at)));
                first += count;
            }
            let mut back = Runs(Vec::new());
            if begin != 0 {
                back.0.push(run(0, begin, None));
            }
            assert!(back.add(begin, &code(&runs), 1 << 41).is_ok(), "{runs:?}");
            // cluster by cluster the same, if there are few, and otherwise at the borders
            let at = |all: &[Run], c: u64| {
                let r = all.iter().find(|r| (r.first..r.first + r.count).contains(&c)).unwrap();
                r.at.map(|at| at + c - r.first)
            };
            for c in runs.iter().flat_map(|r| [r.first, r.first + r.count / 2, r.first + r.count - 1]) {
                assert_eq!(at(&back.0, c), at(&runs, c), "{runs:?}");
            }
            assert_eq!(back.end(), first.max(begin));
        }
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
        let mut again = data.clone();
        assert!(protect(&mut again).is_ok() && again == torn, "as it was");
        torn[1022] = 6;
        assert!(mend(&mut torn).is_err());
        assert!(mend(&mut vec![0; 1024]).is_err() && mend(&mut [0; 6]).is_err());
    }
}
