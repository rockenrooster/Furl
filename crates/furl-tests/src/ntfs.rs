//! NTFS as the tests see it: read after its description, and not with the help of the engine. Only as much of it as it takes to say whether two volumes have the same in them, wherever it lies, and whether every cluster belongs to somebody.
//!
//! Nothing in here ends the program because of what is on a volume: the fuzzer wants to compare damaged ones as well.
use std::collections::BTreeMap;

type Said<T = ()> = Result<T, String>;

fn bytes(data: &[u8], at: u64, size: u64) -> Said<&[u8]> {
    let end = at.checked_add(size).filter(|end| *end <= data.len() as u64);
    let end = end.ok_or_else(|| format!("{size} bytes at {at} are behind the end"))?;
    Ok(&data[at as usize..end as usize])
}
fn number(data: &[u8], at: usize, size: usize) -> Said<u64> {
    let mut x = [0; 8];
    x[..size].copy_from_slice(bytes(data, at as u64, size as u64)?);
    Ok(u64::from_le_bytes(x))
}
fn sure(b: bool, what: impl FnOnce() -> String) -> Said {
    if b { Ok(()) } else { Err(what()) }
}

/// So many clusters, and where the first of them lies. None: nothing is stored for them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub count: u64,
    pub at: Option<u64>,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Body {
    /// All of the attribute as it stands in the record.
    Here(Vec<u8>),
    /// Its first and last cluster, its three sizes, how it is packed, and where it lies.
    There { first: u64, last: u64, sizes: [u64; 3], unit: u64, runs: Vec<Run> },
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Attribute {
    pub kind: u64,
    pub name: String,
    pub flags: u64,
    pub id: u64,
    pub body: Body,
}
/// The entry of a file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Record {
    pub number: u64,
    pub is_used: bool,
    /// The number of the last change in the log, how often it was used, names, flags, the file that it belongs to, and the number for the next attribute.
    pub head: [u64; 6],
    pub attributes: Vec<Attribute>,
}
impl Record {
    /// What an attribute has if it lies in clusters and its file is this one.
    fn is(&self, a: &Attribute, file: u64, name: &str) -> bool {
        // the upper bits say how often that one was used: with them, even the first file of all is not 0
        let owner = if self.head[4] == 0 { self.number } else { self.head[4] & ((1 << 48) - 1) };
        owner == file && a.kind == 0x80 && a.name == name
    }
}

/// A volume, from its first sector to the copy of it at the end.
pub struct Volume<'a> {
    data: &'a [u8],
    pub sector: u64,
    pub cluster: u64,
    pub clusters: u64,
    sectors: u64,
    record: u64,
    table: Vec<Run>,
    pub records: Vec<Record>,
}
const LIST: u64 = 0x20;
const DATA: u64 = 0x80;

fn runs(code: &[u8]) -> Said<Vec<Run>> {
    let (mut all, mut at, mut place) = (Vec::new(), 0, 0i64);
    while number(code, at, 1)? != 0 {
        let head = code[at];
        let (length, offset) = (usize::from(head & 15), usize::from(head >> 4));
        sure((1..=8).contains(&length) && offset <= 8, || "numbers of more than eight bytes".into())?;
        let count = number(code, at + 1, length)?;
        let step = number(code, at + 1 + length, offset)?;
        if offset != 0 {
            let unused = 64 - 8 * offset as u32;
            place = place.wrapping_add((step << unused) as i64 >> unused);
        }
        sure(count != 0 && count < 1 << 40 && (0..1 << 48).contains(&place), || {
            format!("{count} clusters at {place}")
        })?;
        all.push(Run { count, at: (offset != 0).then_some(place as u64) });
        at += 1 + length + offset;
    }
    Ok(all)
}
/// The record as it was before the last two bytes of every sector went to another place.
fn whole(raw: &[u8]) -> Said<Vec<u8>> {
    let mut all = raw.to_vec();
    let (at, count) = (number(raw, 4, 2)? as usize, number(raw, 6, 2)? as usize);
    sure(count == raw.len() / 512 + 1 && at + 2 * count <= 510, || "no places for the ends of sectors".into())?;
    for i in 1..count {
        sure(raw[i * 512 - 2..i * 512] == raw[at..at + 2], || "a record that was not written to its end".into())?;
        all[i * 512 - 2..i * 512].copy_from_slice(&raw[at + 2 * i..at + 2 * i + 2]);
    }
    Ok(all)
}
fn record(number_of: u64, raw: &[u8]) -> Said<Record> {
    let nobody = Record { number: number_of, is_used: false, head: [0; 6], attributes: Vec::new() };
    if !raw.starts_with(b"FILE") || raw[22] & 1 == 0 {
        return Ok(nobody);
    }
    let all = whole(raw)?;
    let field = |at, size| number(&all, at, size);
    let head = [field(8, 8)?, field(16, 2)?, field(18, 2)?, field(22, 2)?, field(32, 8)?, field(40, 2)?];
    let (mut at, used, mut attributes) = (field(20, 2)? as usize, field(24, 4)? as usize, Vec::new());
    let all = bytes(&all, 0, used as u64)?;
    while number(all, at, 4)? != 0xFFFF_FFFF {
        let size = number(all, at + 4, 4)?;
        sure(size >= 24 && size % 8 == 0, || format!("record {number_of}: an attribute of {size} bytes"))?;
        let a = bytes(all, at as u64, size)?;
        let (length, from) = (number(a, 9, 1)?, number(a, 10, 2)?);
        let name = if length == 0 { &[] } else { bytes(a, from, 2 * length)? };
        let units: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let body = if a[8] == 0 {
            Body::Here(a.to_vec())
        } else {
            let runs = runs(&a[number(a, 32, 2)?.min(size) as usize..])?;
            let sizes = [number(a, 40, 8)?, number(a, 48, 8)?, number(a, 56, 8)?];
            Body::There { first: number(a, 16, 8)?, last: number(a, 24, 8)?, sizes, unit: number(a, 34, 2)?, runs }
        };
        let (flags, id) = (number(a, 12, 2)?, number(a, 14, 2)?);
        attributes.push(Attribute { kind: number(a, 0, 4)?, name: String::from_utf16_lossy(&units), flags, id, body });
        at += size as usize;
    }
    sure(at + 8 == used, || format!("record {number_of}: {used} bytes, but it ends at {at}"))?;
    Ok(Record { is_used: true, head, attributes, ..nobody })
}

impl<'a> Volume<'a> {
    /// `data`: all of its partition.
    pub fn open(data: &'a [u8]) -> Said<Self> {
        sure(data.get(3..11) == Some(b"NTFS    "), || "no NTFS".into())?;
        let sector = number(data, 11, 2)?;
        let per_cluster = match data[13] {
            n @ 0..=128 => u64::from(n),
            n => 1 << (256 - u32::from(n)).min(20),
        };
        let (sectors, table) = (number(data, 40, 8)?, number(data, 48, 8)?);
        let cluster = sector * per_cluster;
        let record = match data[64] as i8 {
            n @ 0.. => n as u64 * cluster,
            n => 1 << (-i32::from(n)).min(20),
        };
        sure(cluster.is_power_of_two() && record.is_power_of_two() && record >= 512, || "odd sizes".into())?;
        let clusters = sectors / per_cluster;
        let mut v = Self { data, sector, cluster, clusters, sectors, record, table: Vec::new(), records: Vec::new() };
        let first = self::record(0, bytes(data, table.checked_mul(cluster).ok_or("far away")?, record)?)?;
        let size = v.find_table(&first)?;
        for n in 0..size / record {
            let raw = v.read(&v.table, n * record, record)?;
            v.records.push(self::record(n, &raw)?);
        }
        Ok(v)
    }
    /// Its places can stand in several records. Returns how much of it somebody has written.
    fn find_table(&mut self, first: &Record) -> Said<u64> {
        let mut parts = BTreeMap::new();
        let take = |parts: &mut BTreeMap<u64, Vec<Run>>, r: &Record| {
            for a in r.attributes.iter().filter(|a| a.kind == DATA && a.name.is_empty()) {
                if let Body::There { first, runs, .. } = &a.body {
                    parts.insert(*first, runs.clone());
                }
            }
        };
        take(&mut parts, first);
        self.table = parts.values().flatten().copied().collect();
        if let Some(a) = first.attributes.iter().find(|a| a.kind == LIST) {
            let mut list = self.contents(a)?;
            if let Body::There { sizes, .. } = &a.body {
                list.truncate(sizes[1] as usize); // what stands behind it in its last cluster means nothing
            }
            let mut at = 0;
            while at + 26 <= list.len() {
                let (kind, size) = (number(&list, at, 4)?, number(&list, at + 4, 2)? as usize);
                let (from, other) = (number(&list, at + 8, 8)?, number(&list, at + 16, 6)?);
                if kind == DATA && from != 0 {
                    let raw = self.read(&self.table, other * self.record, self.record)?;
                    take(&mut parts, &record(other, &raw)?);
                    self.table = parts.values().flatten().copied().collect();
                }
                sure(size >= 26, || "the list of attributes ends nowhere".into())?;
                at += size;
            }
        }
        let size = first.attributes.iter().find_map(|a| match &a.body {
            Body::There { first: 0, sizes, .. } if a.kind == DATA && a.name.is_empty() => Some(sizes[2]),
            _ => None,
        });
        size.ok_or_else(|| "the table of files has no size".into())
    }
    fn read(&self, runs: &[Run], mut at: u64, size: u64) -> Said<Vec<u8>> {
        let (mut out, mut begin) = (Vec::new(), 0);
        for run in runs {
            let end = begin + run.count * self.cluster;
            while at < end && (out.len() as u64) < size {
                let n = (end - at).min(size - out.len() as u64);
                match run.at {
                    Some(place) => out.extend(bytes(self.data, place * self.cluster + at - begin, n)?),
                    None => out.resize(out.len() + n as usize, 0),
                }
                at += n;
            }
            begin = end;
        }
        sure(out.len() as u64 == size, || "it has fewer clusters than that".into())?;
        Ok(out)
    }
    /// Everything that is stored of an attribute, whether it stands in its record or lies in clusters.
    pub fn contents(&self, a: &Attribute) -> Said<Vec<u8>> {
        match &a.body {
            Body::Here(a) => Ok(bytes(a, number(a, 20, 2)?, number(a, 16, 4)?)?.to_vec()),
            Body::There { runs, .. } => self.read(runs, 0, runs.iter().map(|r| r.count).sum::<u64>() * self.cluster),
        }
    }
    /// On which byte of the volume a byte of such an attribute lies. None if nothing is stored for it.
    pub fn place(&self, runs: &[Run], at: u64) -> Option<usize> {
        let mut begin = 0;
        for run in runs {
            let end = begin + run.count * self.cluster;
            if at < end {
                return run.at.map(|place| (place * self.cluster + at - begin) as usize);
            }
            begin = end;
        }
        None
    }
    /// Where a record begins. All of it lies there, unless a cluster is smaller than that.
    pub fn place_of_record(&self, number_of: u64) -> Option<usize> {
        self.place(&self.table, number_of * self.record)
    }
    /// Where what is in a file lies.
    pub fn runs_of(&self, file: usize, name: &str) -> &[Run] {
        match &self.stream(file, name).unwrap().body {
            Body::There { runs, .. } => runs,
            Body::Here(_) => &[],
        }
    }
    /// Changes a record of a volume: what `change` gets is as it was before the ends of its sectors went to another place. False if there is no such record.
    pub fn change_record(data: &mut [u8], number_of: u64, change: impl FnOnce(&mut Vec<u8>)) -> bool {
        let Ok(v) = Volume::open(data) else { return false };
        let size = v.record as usize;
        let Some(at) = v.place_of_record(number_of).filter(|at| at + size <= data.len()) else { return false };
        let Ok(mut all) = whole(&data[at..at + size]) else { return false };
        change(&mut all);
        assert_eq!(all.len(), size);
        let (list, count) = (usize::from(all[4]), usize::from(all[6]));
        for i in 1..count {
            all.copy_within(i * 512 - 2..i * 512, list + 2 * i);
            all.copy_within(list..list + 2, i * 512 - 2);
        }
        data[at..at + size].copy_from_slice(&all);
        true
    }
    fn stream(&self, file: usize, name: &str) -> Said<&Attribute> {
        let r = self.records.get(file).ok_or("no such file")?;
        r.attributes
            .iter()
            .find(|a| a.kind == DATA && a.name == name)
            .ok_or_else(|| format!("file {file} has nothing in it"))
    }
    /// Every cluster that is in use belongs to one file, and the map says the same.
    pub fn owners(&self) -> Said<Vec<Option<u64>>> {
        let mut owner = vec![None; self.clusters as usize];
        for r in &self.records {
            for a in &r.attributes {
                let Body::There { first, last, runs, .. } = &a.body else { continue };
                let what = || format!("record {}, {:#x}:{}", r.number, a.kind, a.name);
                let count: u64 = runs.iter().map(|r| r.count).sum();
                sure(first + count == last.wrapping_add(1), || format!("{}: another number of clusters", what()))?;
                for run in runs {
                    let Some(at) = run.at else { continue };
                    sure(at + run.count <= self.clusters, || format!("{}: behind the end", what()))?;
                    for c in &mut owner[at as usize..(at + run.count) as usize] {
                        sure(c.is_none(), || format!("{}: has a cluster of record {c:?}", what()))?;
                        *c = Some(r.number);
                    }
                }
            }
        }
        let map = self.contents(self.stream(6, "")?)?;
        for (i, c) in owner.iter().enumerate() {
            let is_used = map.get(i / 8).ok_or("the map is too short")? >> (i % 8) & 1 != 0;
            sure(is_used == c.is_some(), || format!("cluster {i} belongs to {c:?}, and the map says {is_used}"))?;
        }
        Ok(owner)
    }
    /// The same, and all that has to be true besides if somebody has given it its size a moment ago: nothing is left in what is free, and the copies are like what they are copies of.
    pub fn check(&self) -> Said {
        for (i, _) in self.owners()?.iter().enumerate().filter(|(_, c)| c.is_none()) {
            let there = bytes(self.data, i as u64 * self.cluster, self.cluster)?;
            sure(there.iter().all(|b| *b == 0), || format!("there is something in cluster {i}, which is free"))?;
        }
        let map = self.contents(self.stream(6, "")?)?;
        // behind the last one all are in use, up to a multiple of 64
        for i in self.clusters..self.clusters.next_multiple_of(64) {
            sure(map.get(i as usize / 8).is_some_and(|b| b >> (i % 8) & 1 != 0), || {
                format!("cluster {i} is not there")
            })?;
        }
        // the copies: of the first sector, and of the first records
        let (size, all) = (self.sector, self.data);
        let last = bytes(all, self.sectors * size, size)?;
        sure(last == bytes(all, 0, size)?, || "the copy of the first sector is another one".into())?;
        sure(self.sectors + 1 == all.len() as u64 / size, || "it does not fill its partition".into())?;
        let mirror = self.stream(1, "")?;
        let copy = self.contents(mirror)?;
        for n in 0..4 {
            let here = self.read(&self.table, n * self.record, self.record)?;
            let there = bytes(&copy, n * self.record, self.record)?;
            sure(here == there, || format!("the copy of record {n} is another one"))?;
        }
        let begins = |a: &Attribute| match &a.body {
            Body::There { runs, .. } => runs.first().and_then(|r| r.at),
            Body::Here(_) => None,
        };
        let says = |at| number(all, at, 8).map(Some);
        sure(begins(mirror) == says(56)? && self.table[0].at == says(48)?, || "the tables are not there".into())
    }
    /// Whether the same is stored in these clusters, and nothing for the same ones of them. `skip`: bytes that can be others.
    fn same_clusters(&self, runs: &[Run], other: &Self, others: &[Run], skip: &[(usize, usize)]) -> Said<bool> {
        let (mut ours, mut theirs) = (runs.iter().copied(), others.iter().copied());
        let (mut a, mut b, mut done) = (ours.next(), theirs.next(), 0);
        while let (Some(x), Some(y)) = (a, b) {
            let count = x.count.min(y.count);
            let size = count * self.cluster;
            match (x.at, y.at) {
                (Some(x), Some(y)) => {
                    let x = bytes(self.data, x * self.cluster, size)?;
                    let y = bytes(other.data, y * self.cluster, size)?;
                    let is_skipped = |i: usize| skip.iter().any(|s| (s.0..s.1).contains(&(done + i)));
                    if x != y && x.iter().zip(y).enumerate().any(|(i, (x, y))| x != y && !is_skipped(i)) {
                        return Ok(false);
                    }
                }
                (None, None) => {}
                _ => return Ok(false),
            }
            done += size as usize;
            let rest = |r: Run| Run { count: r.count - count, at: r.at.map(|at| at + count) };
            (a, b) = (Some(rest(x)).filter(|r| r.count != 0), Some(rest(y)).filter(|r| r.count != 0));
            a = a.or_else(|| ours.next());
            b = b.or_else(|| theirs.next());
        }
        Ok(a.is_none() && b.is_none())
    }
    /// The copies of the first records. Those of the first four are always right. A large cluster has room for more, and some of these are from an earlier day: they stay what they were, and the others go with their records.
    fn compare_copies(&self, ours: &Attribute, other: &Self, theirs: &Attribute) -> Said {
        let (was, now) = (self.contents(ours)?, other.contents(theirs)?);
        let size = self.record as usize;
        for (n, (was, now)) in was.chunks_exact(size).zip(now.chunks_exact(size)).enumerate() {
            let record = |v: &Self| v.read(&v.table, n as u64 * v.record, v.record);
            let right = if n < 4 || was == record(self)? { record(other)? } else { was.to_vec() };
            sure(now == right, || format!("the copy of record {n} is not what it should be"))?;
        }
        Ok(())
    }
    /// Whether the other one has the same files with the same in them, down to the last attribute, wherever all that lies. Returns how many attributes lie somewhere else.
    pub fn compare(&self, other: &Self) -> Said<usize> {
        sure((self.cluster, self.sector) == (other.cluster, other.sector), || "other sizes of clusters".into())?;
        sure(self.records.len() == other.records.len(), || "another number of records".into())?;
        let mut moved = 0;
        for (r, s) in self.records.iter().zip(&other.records) {
            sure(r.is_used == s.is_used && r.head == s.head, || format!("another head: {r:?} {s:?}"))?;
            sure(r.attributes.len() == s.attributes.len(), || format!("record {}: other attributes", r.number))?;
            for (a, b) in r.attributes.iter().zip(&s.attributes) {
                let what = || format!("record {}, {:#x}:{}", r.number, a.kind, a.name);
                sure((a.kind, &a.name, a.flags, a.id) == (b.kind, &b.name, b.flags, b.id), || {
                    format!("{}: another one", what())
                })?;
                match (&a.body, &b.body) {
                    (Body::Here(x), Body::Here(y)) => sure(x == y, || format!("{}: other contents", what()))?,
                    (
                        Body::There { first, last, sizes, unit, runs },
                        Body::There { first: f, last: l, sizes: s, unit: u, runs: rs },
                    ) => {
                        moved += usize::from(runs != rs);
                        // the map, and the list of clusters that cannot be read, are as large as the volume
                        if r.is(a, 6, "") || r.is(a, 8, "$Bad") {
                            continue;
                        }
                        sure((first, last, sizes, unit) == (f, l, s, u), || format!("{}: other sizes", what()))?;
                        if r.is(a, 0, "") {
                            continue; // the records, which are compared one by one
                        }
                        if r.is(a, 1, "") {
                            self.compare_copies(a, other, b)?;
                            continue;
                        }
                        // how large it is, where the tables are, and where the list of shadow copies is
                        let skip: &[(usize, usize)] = if r.is(a, 7, "") { &[(40, 64), (0x1E30, 0x1E38)] } else { &[] };
                        let is_same = self.same_clusters(runs, other, rs, skip)?;
                        sure(is_same, || format!("{}: other contents", what()))?;
                    }
                    _ => return Err(format!("{}: lies in clusters in only one of them", what())),
                }
            }
        }
        Ok(moved)
    }
}
