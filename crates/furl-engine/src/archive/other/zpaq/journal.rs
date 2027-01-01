//! What is in a ZPAQ archive that keeps versions.
//!
//! Every version is a transaction: a block of type c, which says how much comes until the lists begin, then the data (d), a list of the pieces in each block of data (h), and one of what has happened to files (i). Files are made of
//! pieces, and every piece is stored once. If the first number is negative somebody has stopped in the middle, and what follows does not count.
//!
//! All that has checksums. If one of these blocks is damaged, the archive is searched for the next one, and the blocks of data are found by their names. They have the sizes of their pieces at their end, so the
//! lists of pieces can be made again.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::ops::Range;

use super::whole::{Stretch, Whole};
use crate::archive::attributes::{A_FILE, KIND_MASK, from_mode, is_link};
use crate::archive::io::HAS_LINKS;
use crate::archive::other::zip::time_of;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::cancel_point;
use crate::base::sha1::{Digest, Stream, sha1};
use crate::base::{Fault, Res};
use crate::codec::zpaq::{Head, Reader, TAG, digits};
use crate::{Errc, Error, StopToken};

/// A stretch of a file, or of several.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub sum: Digest,
    pub size: u32,
}
/// A block of data.
pub struct Block {
    /// Where it lies, and how much of the archive it takes.
    pub at: u64,
    pub packed: u64,
    /// The number of its first piece. The others have the next ones.
    pub first: u32,
    /// Its pieces in `Journal::pieces`.
    pub pieces: Range<usize>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Deleted,
    File,
    Folder,
    /// Or a device. `true` if this system can make one.
    Link(bool),
}
/// What has happened to a file in some version.
pub struct Record {
    name: u32,
    /// Its place in the list of versions.
    pub version: u32,
    pub what: What,
    pub attributes: u32,
    /// FILETIME
    pub modified: u64,
    /// The numbers of its pieces, in `Journal::numbers`.
    numbers: Range<usize>,
}
#[derive(Default)]
pub struct Edition {
    pub created: u64,
    pub comment: String,
    /// How much of the archive it takes.
    pub packed: u64,
    /// Where it begins.
    at: u64,
    /// The last date of its blocks, as it stands there.
    last: u64,
    /// Where its data begin and end, and how much of that the lists of pieces know of.
    data: Range<u64>,
    listed: u64,
    /// Lists of files that could be read.
    lists: u32,
    /// The number behind its last piece.
    next_piece: u64,
}

/// All names, each of them once.
#[derive(Default)]
struct Names {
    text: Vec<u8>,
    ends: Vec<usize>,
    /// By a number made from the name. If two have the same one, the second has the next one.
    by_number: HashMap<u64, u32>,
    number: RandomState,
}
impl Names {
    fn get(&self, i: u32) -> &[u8] {
        let i = i as usize;
        &self.text[if i == 0 { 0 } else { self.ends[i - 1] }..self.ends[i]]
    }
    /// Its number, or where that would stand.
    fn find(&self, name: &[u8]) -> Result<u32, u64> {
        let mut n = self.number.hash_one(name);
        loop {
            match self.by_number.get(&n) {
                None => return Err(n),
                Some(&i) if self.get(i) == name => return Ok(i),
                Some(_) => n = n.wrapping_add(1),
            }
        }
    }
    fn add(&mut self, name: &[u8]) -> u32 {
        self.find(name).unwrap_or_else(|n| {
            let i = self.ends.len() as u32;
            self.text.add_all(name);
            self.ends.add(self.text.len());
            self.by_number.make_room();
            self.by_number.insert(n, i);
            i
        })
    }
}

#[derive(Default)]
pub struct Journal {
    /// In the order of their pieces.
    pub blocks: Vec<Block>,
    pub pieces: Vec<Piece>,
    pub records: Vec<Record>,
    numbers: Vec<u32>,
    names: Names,
    pub versions: Vec<Edition>,
    /// Something other than contents is damaged, so files can be missing.
    pub is_damaged: bool,
    /// The first version that this concerns, by its place in the list. All later ones build upon it.
    pub first_damaged: usize,
    /// The last version has no list of files, because the archive has been cut off. It is not among the others.
    pub is_cut: bool,
    /// Where the last whole transaction ends.
    pub end: u64,
    /// Somebody has stopped in the middle of what comes behind that. This is no damage.
    pub is_unfinished: bool,
    /// The data are somewhere else: this is only the list of what is there.
    pub is_index: bool,
    /// The number of the first piece that the first version may have added: 1, if this is not the later part of something. 0 if nobody can tell.
    pub first_piece: u32,
}
impl Journal {
    /// Whether this index tells of the same versions as an archive. One of the two can have more of them, but in those that both have everything has to be the same: which pieces there are, and what has happened to which file. That two archives were begun
    /// in the same second says nothing.
    pub fn is_about(&self, all: &Self) -> bool {
        let shared = self.versions.len().min(all.versions.len());
        let dates = |x: &Self| heap::gather(x.versions[..shared].iter().map(|v| v.created));
        if shared == 0 || dates(self) != dates(all) {
            return false;
        }
        if self.is_damaged || all.is_damaged {
            // Then not everything is there, but nobody has the checksums of another archive's pieces.
            let (mut there, mut count) = (all.numbered().peekable(), 0);
            for (number, piece) in self.numbered() {
                while there.next_if(|x| x.0 < number).is_some() {}
                match there.next_if(|x| x.0 == number) {
                    Some((_, other)) if other != piece => return false,
                    other => count += u32::from(other.is_some()),
                }
            }
            return count != 0;
        }
        let ends = |x: &Self| heap::gather(x.versions[..shared].iter().map(|v| v.next_piece));
        let end = self.versions[shared - 1].next_piece;
        let pieces = |x: &'_ Self| x.numbered().take_while(|x| u64::from(x.0) < end).map(|x| *x.1).collect::<Vec<_>>();
        let records = |x: &Self| x.records.partition_point(|r| (r.version as usize) < shared);
        let is_same = |(a, b): (&Record, &Record)| {
            (a.version, a.what, a.attributes, a.modified) == (b.version, b.what, b.attributes, b.modified)
                && (self.name(a), self.numbers(a)) == (all.name(b), all.numbers(b))
        };
        ends(self) == ends(all)
            && pieces(self) == pieces(all)
            && records(self) == records(all)
            && self.records[..records(self)].iter().zip(&all.records).all(is_same)
    }
    /// All pieces with their numbers, in that order.
    fn numbered(&self) -> impl Iterator<Item = (u32, &Piece)> {
        self.blocks.iter().flat_map(|b| (b.first..).zip(&self.pieces[b.pieces.clone()]))
    }
    pub fn name(&self, record: &Record) -> &[u8] {
        self.names.get(record.name)
    }
    pub fn numbers(&self, record: &Record) -> &[u32] {
        &self.numbers[record.numbers.clone()]
    }
    /// The block that has a piece, and which one of its pieces that is.
    pub fn find(&self, number: u32) -> Option<(usize, usize)> {
        let block = self.blocks.partition_point(|b| b.first <= number).checked_sub(1)?;
        let k = (number - self.blocks[block].first) as usize;
        (k < self.blocks[block].pieces.len()).then_some((block, k))
    }
    pub fn piece(&self, number: u32) -> Option<&Piece> {
        self.find(number).map(|(block, k)| &self.pieces[self.blocks[block].pieces.start + k])
    }
    /// The bytes of a file, as far as anybody knows of its pieces.
    pub fn size(&self, record: &Record) -> u64 {
        let of = |some: &[u32]| -> u64 {
            cancel_point();
            some.iter().filter_map(|&n| self.piece(n)).map(|p| u64::from(p.size)).sum()
        };
        self.numbers(record).chunks(AT_A_TIME).map(of).fold(0, u64::saturating_add)
    }
    /// Which records make up the state of a version, by its place in the list. `seen` hears of all of them, in their order, with the one that it replaces.
    pub fn state_of(&self, version: usize, mut seen: impl FnMut(&Record, Option<&Record>)) -> Vec<u32> {
        const NONE: u32 = u32::MAX;
        let mut last = heap::filled(NONE, self.names.ends.len());
        let mut state = None;
        for (i, r) in self.records.iter().enumerate() {
            if r.version as usize > version && state.is_none() {
                state = Some(last.clone());
            }
            let place = &mut last[r.name as usize];
            let before = Some(*place).filter(|&k| k != NONE).map(|k| &self.records[k as usize]);
            seen(r, before.filter(|b| b.what != What::Deleted));
            *place = i as u32;
        }
        let mut state = state.unwrap_or(last);
        state.retain(|&i| i != NONE && self.records[i as usize].what != What::Deleted);
        state.sort_unstable();
        state
    }

    fn add_block(&mut self, block: Block) {
        let i = self.blocks.partition_point(|b| b.first <= block.first);
        let end = |b: &Block| u64::from(b.first) + b.pieces.len() as u64;
        // nobody makes two pieces with the same number
        let is_free = i.checked_sub(1).is_none_or(|k| end(&self.blocks[k]) <= u64::from(block.first))
            && self.blocks.get(i).is_none_or(|b| end(&block) <= u64::from(b.first));
        if !is_free {
            (self.is_damaged, self.first_damaged) = (true, 0); // nobody can tell which of the two is wrong
        } else if !block.pieces.is_empty() {
            self.blocks.make_room(1);
            self.blocks.insert(i, block);
        }
    }
    fn next_piece(&self) -> u64 {
        self.blocks.last().map_or(1, |b| u64::from(b.first) + b.pieces.len() as u64)
    }
}

/// A list can have a billion numbers. So many are gone through before somebody asks whether the job goes on.
pub const AT_A_TIME: usize = 1 << 16;

/// The name of a block: "jDC20261230120000d0000000001".
struct Name {
    kind: u8,
    /// Year, month, day, hour, minute and second, as digits.
    date: u64,
    number: u32,
}
/// At the end of the comments of all blocks in such an archive.
const MARK: &[u8] = b"jDC\x01";
fn is_journal(head: &Head) -> bool {
    head.comment.ends_with(MARK)
}
impl Name {
    fn of(name: &[u8]) -> Option<Self> {
        let rest = name.strip_prefix(b"jDC")?;
        if rest.len() != 25 || !matches!(rest[14], b'c' | b'd' | b'h' | b'i') {
            return None;
        }
        Some(Self { kind: rest[14], date: digits(&rest[..14])?, number: digits(&rest[15..])?.try_into().ok()? })
    }
}
/// FILETIME of a date that is written as 14 digits. 0 if there is none.
pub fn time_from(date: u64) -> u64 {
    let part = |of: u64, n: u64| date / of % n;
    time_of(
        [date / 10_000_000_000, part(100_000_000, 100), part(1_000_000, 100)],
        [part(10_000, 100), part(100, 100), part(1, 100)],
    )
    .unwrap_or(0)
}
/// What the first bytes that stand with a file say about it, as `Item::attributes` has it. "w" stands in front of the marks of Windows, "u" in front of a mode. None: this is something that archives cannot have.
pub fn attributes_from(bytes: &[u8]) -> Option<u32> {
    match bytes {
        // the upper ones have other meanings here
        [b'w', low, high, ..] => Some(u32::from(u16::from_le_bytes([*low, *high])) & 0x7fff),
        [b'u', low, high, ..] => match u32::from(u16::from_le_bytes([*low, *high])) {
            mode if mode & KIND_MASK == 0 => from_mode(mode | A_FILE),
            mode => from_mode(mode),
        },
        _ => Some(0),
    }
}

/// Whether this is the block with the data of the pieces from `first` on.
pub fn is_data(head: &Head, first: u32) -> bool {
    Name::of(&head.name).is_some_and(|name| name.kind == b'd' && name.number == first)
}
/// The number of the first piece that the first transaction may add: 1 in a new archive. None if this is no archive that keeps versions.
pub fn first_piece(whole: &Whole, stop: &StopToken) -> Res<Option<u32>> {
    let mut r = Reader::new(whole.stretch(whole.begin(), u64::MAX, stop));
    let head = r.block().and_then(|_| r.segment());
    // if its beginning is damaged this says something about a later one
    let is_first = r.begin() <= TAG.len() as u64;
    let head = unless_damaged(head)?.flatten().filter(|head| is_first && is_journal(head));
    Ok(head.and_then(|head| Name::of(&head.name)).filter(|name| name.kind == b'c').map(|name| name.number))
}

/// Unpacks the segment that a reader stands in front of, and compares its checksum. No more than `most` bytes. Also returns whether there is a checksum.
fn unpack_all(r: &mut Reader<Stretch>, most: u64) -> Res<(Vec<u8>, bool)> {
    let (mut out, mut sum) = (Vec::new(), Stream::new());
    r.unpack(&mut |data| {
        if (out.len() + data.len()) as u64 > most {
            return Err(Fault::Damaged);
        }
        out.add_all(data);
        sum.add(data);
        Ok(())
    })?;
    match r.sum()? {
        Some(x) if x != sum.finish() => Err(Fault::Damaged),
        x => Ok((out, x.is_some())),
    }
}
/// Damage is noted, and everything else is an error.
fn unless_damaged<T>(r: Res<T>) -> Res<Option<T>> {
    match r {
        Err(fault) if fault.is_damage() => Ok(None),
        r => r.map(Some),
    }
}

struct Reading<'a> {
    whole: &'a Whole,
    stop: &'a StopToken,
    all: Journal,
    /// Where the next block of data lies, if the ones before it are known.
    next_data: Option<u64>,
    /// Blocks of data that somebody has looked for, by the number of their first piece, and where they end.
    found: BTreeMap<u32, Range<u64>>,
    /// Whether something was wrong since the last block that was in order.
    is_lost: bool,
    /// Versions in which something is damaged.
    damaged: BTreeSet<usize>,
}
/// Nobody has larger ones: sizes have 32 bits.
const MOST: u64 = u32::MAX as u64;

/// `ends`: where the files end that an archive in several parts consists of. If one of them does not go on where the one before it has ended, it belongs to something else: then the archive ends there, which `Journal::end` tells.
/// None if this is no archive of this kind.
pub fn read(whole: &Whole, ends: &[u64], stop: &StopToken) -> Res<Option<Journal>> {
    let mut all = Reading {
        whole,
        stop,
        all: Journal::default(),
        next_data: None,
        found: BTreeMap::new(),
        is_lost: false,
        damaged: BTreeSet::new(),
    };
    let mut at = whole.begin();
    all.all.end = at;
    let mut is_known = false;
    while let Some(next) = all.go_on(at, ends, &mut is_known)? {
        at = next;
    }
    if !is_known {
        return Ok(None);
    }
    all.look_for_lost_ones()?;
    Ok(Some(all.finish()))
}
impl Reading<'_> {
    fn damage(&mut self) {
        self.is_lost = true;
        self.next_data = None;
        self.damaged.insert(self.all.versions.len().saturating_sub(1));
    }
    /// Reads blocks one after the other. Returns where to go on after passing over data. None at the end.
    fn go_on(&mut self, from: u64, ends: &[u64], is_known: &mut bool) -> Res<Option<u64>> {
        let mut r = Reader::new(self.whole.stretch(from, u64::MAX, self.stop));
        loop {
            r.give_up()?;
            let before = from + r.input.position();
            let is_border = before != self.whole.size() && ends.contains(&before);
            let Some(is_there) = unless_damaged(r.block())? else {
                self.damage();
                continue;
            };
            let begin = from + if is_there { r.begin() } else { r.input.position() };
            // Blocks stand one behind the other. What is in between is one that nobody can recognise any more.
            let is_off = ![before, before + TAG.len() as u64].contains(&begin);
            let may_be_another = is_border && !self.is_lost;
            if is_off && !may_be_another {
                self.damage();
            }
            if !is_there {
                return Ok(None);
            }
            let Some(Some(head)) = unless_damaged(r.segment())? else {
                self.damage();
                continue;
            };
            let name = Name::of(&head.name);
            if is_off && may_be_another {
                // The next part does not begin with a block. If what comes later in there fits, its beginning is damaged.
                if name.as_ref().is_none_or(|x| x.kind != b'i' && u64::from(x.number) < self.all.next_piece()) {
                    return Ok(None);
                }
                self.damage();
            }
            if name.is_none() && !is_journal(&head) {
                if !*is_known {
                    return Ok(None);
                }
                // Another kind of block, or one of which nothing is left but the beginning.
                if unless_damaged(unpack_all(&mut r, u64::MAX))?.is_some_and(|x| x.1) {
                    let detail = "This ZPAQ archive combines two formats, which Furl doesn't support.";
                    return Err(Error::new(Errc::Unsupported, detail, "").into());
                }
            }
            *is_known = true;
            let Some(name) = name else {
                self.damage();
                continue;
            };
            // Without its mark the comment is damaged, which does no harm.
            let most = head.size().filter(|_| is_journal(&head)).unwrap_or(MOST).min(MOST);
            if name.kind == b'd' {
                // Only here if nobody knows where the lists begin.
                self.begin_version_without_head(&name, begin);
                let end = unless_damaged(r.sum().and_then(|_| r.segment()))?;
                match end {
                    Some(None) => _ = self.found.insert(name.number, begin..from + r.input.position()),
                    _ => self.damage(),
                }
                continue;
            }
            let done = unless_damaged(unpack_all(&mut r, most).and_then(|(data, has_sum)| {
                let is_whole = r.segment()?.is_none() && (most == MOST || data.len() as u64 == most);
                let is_certain = has_sum || !self.whole.is_refused(begin..from + r.input.position());
                if is_whole && is_certain { Ok(data) } else { Err(Fault::Damaged) }
            }))?;
            let Some(data) = done else {
                if name.kind == b'c' {
                    // that a version begins here is clear at least
                    self.begin_version(&name, before);
                }
                self.damage();
                continue;
            };
            let end = from + r.input.position();
            match name.kind {
                b'c' => {
                    let Some(jump) = data.first_chunk().map(|b| i64::from_le_bytes(*b)) else {
                        self.damage();
                        continue;
                    };
                    let is_next = u64::from(name.number) == self.all.next_piece()
                        && self.all.versions.last().is_none_or(|last| name.date > last.last);
                    if may_be_another && !is_next {
                        // the first part of something else, or one in between is missing
                        return Ok(None);
                    }
                    if before == self.whole.begin() && !is_off {
                        self.all.first_piece = name.number;
                    }
                    if jump < 0 {
                        // The next part goes on as if this one had never been there.
                        let next = ends.iter().find(|&&end| end > before && end < self.whole.size());
                        self.all.is_unfinished = next.is_none();
                        return Ok(next.copied());
                    }
                    self.is_lost = false;
                    self.begin_version(&name, before);
                    self.next_data = Some(end);
                    self.all.end = end;
                    let last = self.all.versions.last_mut().unwrap();
                    last.data = end..end.saturating_add(jump as u64);
                    if jump != 0 {
                        if last.data.end <= self.whole.size() {
                            return Ok(Some(last.data.end));
                        }
                        // it is cut off, so what is there of the data is looked at
                        self.damage();
                    }
                }
                b'h' => {
                    self.begin_version_without_head(&name, begin);
                    self.add_pieces(&name, &data)?;
                    self.all.end = end;
                }
                _ => {
                    self.begin_version_without_head(&name, begin);
                    if self.add_files(&data).is_none() {
                        self.damage();
                    }
                    self.all.versions.last_mut().unwrap().lists += 1;
                    self.all.end = end;
                }
            }
        }
    }
    fn begin_version(&mut self, name: &Name, at: u64) {
        let (created, last, next_piece) = (time_from(name.date), name.date, self.all.next_piece());
        self.all.versions.add(Edition { created, at, last, next_piece, ..Default::default() });
    }
    /// If a head is damaged, the other blocks tell by their dates that they belong to another version.
    fn begin_version_without_head(&mut self, name: &Name, at: u64) {
        match self.all.versions.last_mut() {
            Some(last) if !self.is_lost || name.date <= last.last => last.last = last.last.max(name.date),
            _ => {
                self.begin_version(name, at);
                self.damaged.insert(self.all.versions.len() - 1);
            }
        }
        self.is_lost = false;
    }
    /// A list of pieces: how large the block is, and then their checksums and sizes.
    fn add_pieces(&mut self, name: &Name, data: &[u8]) -> Res {
        let last = self.all.versions.len() - 1;
        let number = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        if data.len() % 24 != 4 || name.number == 0 {
            self.damage();
            return Ok(());
        }
        let packed = u64::from(number(&data[..4]));
        self.all.versions[last].listed += packed;
        if self.all.versions[last].data.is_empty() && packed != 0 && self.damaged.is_empty() {
            self.all.is_index = true;
        }
        let known = self.found.get(&name.number).cloned();
        let at = match (known, self.next_data) {
            (Some(range), _) => range.start,
            (None, Some(at)) => at,
            // something in front of it was damaged
            (None, None) => {
                self.look_for_data(last)?;
                self.found.get(&name.number).map_or(u64::MAX, |range| range.start)
            }
        };
        self.next_data = self.next_data.map(|at| at.saturating_add(packed));
        let first = self.all.pieces.len();
        self.all.pieces.add_each(
            data[4..].chunks_exact(24).map(|x| Piece { sum: x[..20].try_into().unwrap(), size: number(&x[20..]) }),
        );
        let pieces = first..self.all.pieces.len();
        if u64::from(name.number) + pieces.len() as u64 > MOST + 1 {
            self.damage();
            return Ok(());
        }
        self.all.add_block(Block { at, packed, first: name.number, pieces });
        self.all.versions[last].next_piece = self.all.next_piece();
        Ok(())
    }
    /// A list of files: a date, a name, some bytes about it, and the numbers of its pieces. Without a date the file is gone. None if that makes no sense.
    fn add_files(&mut self, mut data: &[u8]) -> Option<()> {
        let version = self.all.versions.len() as u32 - 1;
        /// A number, and so many times `unit` bytes.
        fn sized<'a>(data: &mut &'a [u8], unit: usize) -> Option<&'a [u8]> {
            let (n, rest) = data.split_first_chunk::<4>()?;
            let n = (u32::from_le_bytes(*n) as usize).checked_mul(unit)?;
            let some = rest.get(..n)?;
            *data = &rest[n..];
            Some(some)
        }
        // zpaq does not look at less than that either
        while data.len() > 8 {
            let (date, rest) = data.split_first_chunk::<8>()?;
            let date = u64::from_le_bytes(*date);
            let end = rest.iter().position(|&b| b == 0)?;
            let name = &rest[..end];
            data = &rest[end + 1..];
            if date == 0 {
                self.delete(name, version);
                continue;
            }
            let about = attributes_from(sized(&mut data, 1)?);
            let numbers = sized(&mut data, 4)?;
            let what = match about {
                _ if name.ends_with(b"/") => What::Folder,
                None => What::Link(false),
                Some(x) if is_link(x) => What::Link(HAS_LINKS),
                _ => What::File,
            };
            let first = self.all.numbers.len();
            self.all.numbers.add_each(numbers.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())));
            let name = self.all.names.add(name);
            self.all.records.add(Record {
                name,
                version,
                what,
                attributes: about.unwrap_or(0),
                modified: time_from(date),
                numbers: first..self.all.numbers.len(),
            });
        }
        Some(())
    }
    fn delete(&mut self, name: &[u8], version: u32) {
        // zpaqfranz writes comments like that: others pass over them, as there is no such file
        let comment = || {
            let text = name.strip_prefix(b"VCOMMENT ")?.strip_suffix(b":$DATA")?;
            (text.len() > 9 && digits(&text[..8]).is_some()).then(|| String::from_utf8_lossy(&text[9..]).into_owned())
        };
        if let Ok(name) = self.all.names.find(name) {
            let (what, numbers) = (What::Deleted, 0..0);
            self.all.records.add(Record { name, version, what, attributes: 0, modified: 0, numbers });
        } else if let Some(comment) = comment() {
            self.all.versions[version as usize].comment = comment;
        }
    }

    /// Goes through the data of a version and notes where its blocks are.
    fn look_for_data(&mut self, version: usize) -> Res {
        let data = self.all.versions[version].data.clone();
        if data.is_empty() {
            return Ok(());
        }
        let mut r = Reader::new(self.whole.stretch(data.start, data.end, self.stop));
        loop {
            match unless_damaged(r.block())? {
                Some(false) => return Ok(()),
                None => continue,
                _ => {}
            }
            let begin = data.start + r.begin();
            let Some(Some(head)) = unless_damaged(r.segment())? else { continue };
            let Some(name) = Name::of(&head.name).filter(|x| x.kind == b'd') else { continue };
            if let Some(None) = unless_damaged(r.sum().and_then(|_| r.segment()))? {
                self.found.insert(name.number, begin..data.start + r.input.position());
            }
        }
    }
    /// Blocks of data whose list of pieces is damaged. The sizes stand at their end as well.
    fn look_for_lost_ones(&mut self) -> Res {
        for version in self.damaged.clone() {
            // if all of the data are known no list of pieces is missing
            let Some(v) = self.all.versions.get(version) else { continue };
            if v.listed != v.data.end - v.data.start {
                self.look_for_data(version)?;
            }
        }
        for (number, range) in core::mem::take(&mut self.found) {
            if self.all.find(number).is_some() || number == 0 {
                continue;
            }
            let mut r = Reader::new(self.whole.stretch(range.start, range.end, self.stop));
            let data = r.block().and_then(|_| {
                let head = r.segment()?.ok_or(Fault::Damaged)?;
                unpack_all(&mut r, head.size().unwrap_or(MOST).min(MOST))
            });
            // without a checksum of its own nobody knows whether the sizes are right
            let Some((data, true)) = unless_damaged(data)? else { continue };
            let sizes = || {
                let (rest, count) = data.split_last_chunk::<4>()?;
                let rest = &rest[..rest.len().checked_sub(4)?];
                let sizes = (u32::from_le_bytes(*count) as usize).checked_mul(4)?;
                let (rest, sizes) = rest.split_at_checked(rest.len().checked_sub(sizes)?)?;
                let sizes: Vec<u32> =
                    heap::gather(sizes.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())));
                (sizes.iter().map(|&n| u64::from(n)).sum::<u64>() == rest.len() as u64).then_some((rest, sizes))
            };
            let Some((mut rest, sizes)) = sizes() else { continue };
            let first = self.all.pieces.len();
            for size in sizes {
                let (piece, later) = rest.split_at(size as usize);
                self.all.pieces.add(Piece { sum: sha1(piece), size });
                rest = later;
            }
            let pieces = first..self.all.pieces.len();
            self.all.add_block(Block { at: range.start, packed: range.end - range.start, first: number, pieces });
        }
        Ok(())
    }
    fn finish(mut self) -> Journal {
        let all = &mut self.all;
        let mut end = all.end;
        for v in all.versions.iter_mut().rev() {
            v.packed = end.saturating_sub(v.at);
            end = v.at;
        }
        // A version whose list of files has not come any more is as good as none.
        if all.versions.pop_if(|v| v.lists == 0).is_some() {
            all.is_cut = true;
        }
        let without = all.versions.iter().position(|v| v.lists == 0);
        let wrong = self.damaged.first().copied().filter(|&v| v < all.versions.len());
        if let Some(first) = without.into_iter().chain(wrong).min() {
            all.first_damaged = if all.is_damaged { first.min(all.first_damaged) } else { first };
            all.is_damaged = true;
        }
        self.all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::pool::{attempt, works_for};

    /// A file can have a billion pieces in a list, and its size is made of all of them. Whoever cancels does not wait for that.
    #[test]
    fn cancelling_a_long_list() {
        let (mut all, stop) = (Journal::default(), StopToken::new());
        all.pieces.push(Piece { sum: Digest::default(), size: 5 });
        all.add_block(Block { at: 0, packed: 5, first: 1, pieces: 0..1 });
        all.numbers = vec![1; 3 * AT_A_TIME + 7];
        let numbers = 0..all.numbers.len();
        let record = Record { name: 0, version: 0, what: What::File, attributes: 0, modified: 0, numbers };
        let size = || {
            attempt(|| {
                works_for(&stop);
                Ok(all.size(&record))
            })
        };
        assert_eq!(size().unwrap(), 5 * (3 * AT_A_TIME as u64 + 7));
        stop.stop();
        assert!(matches!(size(), Err(Fault::Cancelled)));
    }
}
