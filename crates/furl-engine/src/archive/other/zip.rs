//! ZIP files. The system's library can write them as well, but only with one thread, and it cannot change them.
use super::library::{FOLDER, KIND_MASK, LINK};
use super::lz4::skipped_in_front;
use super::reader::from_utf8;
use super::seven_zip::kind_of;
use crate::StopToken;
use crate::archive::attributes::{self, A_FILE, HIDDEN, READ_ONLY, SYSTEM, from_mode, is_device};
use crate::archive::io::{HAS_LINKS, HAS_MODES, Readable};
use crate::archive::program::{archive_behind, sections};
use crate::archive::tar;
use crate::base::heap::{self, Roomy};
use crate::base::system::{decoded, from_local_time, old_code_pages};
use crate::base::{Fault, Res};
use crate::codec::deflate::{BitSource, Inflater, Portions};

pub const LOCAL: u32 = 0x0403_4b50;
pub const CENTRAL: u32 = 0x0201_4b50;
pub const END_32: u32 = 0x0605_4b50;
pub const END_64: u32 = 0x0606_4b50;
pub const LOCATOR: u32 = 0x0706_4b50;
pub const LOCAL_SIZE: usize = 30;
pub const CENTRAL_SIZE: usize = 46;
pub const END_SIZE: usize = 22;
pub const LOCATOR_SIZE: usize = 20;
pub const END_64_SIZE: usize = 56;
// Extra fields.
pub const LARGE: u16 = 0x0001;
pub const NTFS: u16 = 0x000a;
pub const UNIX_TIME: u16 = 0x5455;
pub const UNICODE_NAME: u16 = 0x7075;
pub const UTF8_NAMES: u16 = 1 << 11;
/// "Look into the extra field".
pub const FULL: u32 = 0xffff_ffff;

pub fn u16_at(p: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(p[i..i + 2].try_into().unwrap())
}
pub fn u32_at(p: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(p[i..i + 4].try_into().unwrap())
}
pub fn u64_at(p: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(p[i..i + 8].try_into().unwrap())
}
fn size_at(p: &[u8], i: usize) -> usize {
    u16_at(p, i).into()
}

/// Eight tables that take eight bytes at a time.
static CRC: [[u32; 256]; 8] = {
    let mut t = [[0; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let (mut c, mut k) = (i as u32, 0);
        while k < 8 {
            c = c >> 1 ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    i = 0;
    while i < 256 {
        let mut k = 1;
        while k < 8 {
            let x = t[k - 1][i];
            t[k][i] = x >> 8 ^ t[0][(x & 255) as usize];
            k += 1;
        }
        i += 1;
    }
    t
};
/// The checksum of ZIP and GZIP; begins with 0.
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    let (eights, rest) = data.as_chunks::<8>();
    for x in eights {
        let v = u64::from_le_bytes(*x) ^ u64::from(c);
        let of = |table: usize, shift: u32| CRC[table][(v >> shift & 255) as usize];
        c = of(7, 0) ^ of(6, 8) ^ of(5, 16) ^ of(4, 24) ^ of(3, 32) ^ of(2, 40) ^ of(1, 48) ^ of(0, 56);
    }
    for &b in rest {
        c = c >> 8 ^ CRC[0][((c ^ u32::from(b)) & 255) as usize];
    }
    !c
}

/// The fields behind a name, by their numbers.
pub fn extra_fields(mut extra: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    core::iter::from_fn(move || {
        let head = extra.split_off(..4)?;
        Some((u16_at(head, 0), extra.split_off(..size_at(head, 2))?))
    })
}
fn extra_field(extra: &[u8], id: u16) -> Option<&[u8]> {
    extra_fields(extra).find(|f| f.0 == id).map(|f| f.1)
}

/// An entry of the directory.
#[derive(Clone, Debug)]
pub struct ZipEntry {
    /// Of the local header.
    pub at: u64,
    /// Of all that belongs to it: where the next one begins, or the directory.
    pub end: u64,
    pub packed: u64,
    pub size: u64,
    /// In the directory.
    record: core::ops::Range<usize>,
}
/// What the end of a ZIP file says about its contents.
#[derive(Default)]
pub struct ZipDirectory {
    bytes: Vec<u8>,
    /// In the order in which they lie in the file.
    pub entries: Vec<ZipEntry>,
    pub comment: Vec<u8>,
    // Whether there is something else: a program, or anything.
    pub in_front: bool,
    pub behind: bool,
    /// What is in front is nothing that anybody knows, and the archive does not know of it.
    pub is_strange: bool,
}
/// macOS makes ZIP files over 4 GB as if they were smaller: all numbers begin at zero again. They are off by whole turns then, and the archive is this one
/// all the same. 7-Zip knows how to read that.
const fn is_whole_turns(moved: u64) -> bool {
    moved.is_multiple_of(1 << 32)
}
/// Whether the last end of a ZIP file in there, whole or not, says that its directory is where it is not. The library does not mind.
fn has_foreign_end(file: &impl Readable, program: u64) -> Option<bool> {
    let whole = file.size().ok()?;
    let from = whole.saturating_sub((END_SIZE + 0xffff + LOCATOR_SIZE) as u64);
    let mut tail = heap::filled(0, (whole - from) as usize);
    let there = file.read_at(from, &mut tail).ok()?;
    let k = tail[..there].windows(END_SIZE).rposition(|x| u32_at(x, 0) == END_32)?;
    let at = from + k as u64;
    if k >= LOCATOR_SIZE && u32_at(&tail, k - LOCATOR_SIZE) == LOCATOR {
        // where it is, or would be if nobody has told the archive of the program
        let is_there = |at: u64| {
            let mut mark = [0; 4];
            file.read_at(at, &mut mark).is_ok() && u32::from_le_bytes(mark) == END_64
        };
        let said = u64_at(&tail, k - LOCATOR_SIZE + 8);
        return Some(!is_there(said) && !said.checked_add(program).is_some_and(is_there));
    }
    let said = u64::from(u32_at(&tail, k + 12)) + u64::from(u32_at(&tail, k + 16));
    Some(!is_whole_turns(at.abs_diff(said)) && said + program != at)
}
/// Why there is no directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Without {
    /// There is none, or it makes no sense.
    Any,
    /// The one that is there belongs to a ZIP file that lies in this one, as the last thing that is left of it or close to its end.
    Another,
}
/// Whether something begins here that is an archive itself, so that a ZIP file further on can only be a part of it.
fn begins_archive(file: &impl Readable, from: u64) -> bool {
    let read = |at: u64, to: &mut [u8]| Ok(file.read_at(from.saturating_add(at), to).unwrap_or(0));
    let from = from.saturating_add(skipped_in_front(read).unwrap_or(0));
    let mut head = [0; 512];
    let there = file.read_at(from, &mut head).unwrap_or(0);
    let known = [&b"0707"[..], b"!<arch>\n", b"\x04\x22\x4d\x18", b"\x02\x21\x4c\x18", b"LZIP"];
    kind_of(file, from).is_some() || tar::begins(&head[..there]) || known.iter().any(|x| head.starts_with(x))
}
/// What the directory says of an entry: 46 bytes, then name, extra fields and comment.
#[derive(Clone, Copy)]
pub struct Record<'a>(pub &'a [u8]);
impl<'a> Record<'a> {
    fn sizes(self) -> (usize, usize, usize) {
        (size_at(self.0, 28), size_at(self.0, 30), size_at(self.0, 32))
    }
    /// As it stands there.
    pub fn name(self) -> &'a [u8] {
        &self.0[CENTRAL_SIZE..][..self.sizes().0]
    }
    pub fn extra(self) -> &'a [u8] {
        &self.0[CENTRAL_SIZE + self.sizes().0..][..self.sizes().1]
    }
    pub fn comment(self) -> &'a [u8] {
        &self.0[self.0.len() - self.sizes().2..]
    }
    pub fn flags(self) -> u16 {
        u16_at(self.0, 8)
    }
    pub fn method(self) -> u16 {
        u16_at(self.0, 10)
    }
    pub fn crc(self) -> u32 {
        u32_at(self.0, 16)
    }
}
impl ZipDirectory {
    pub fn record(&self, entry: &ZipEntry) -> Record<'_> {
        Record(&self.bytes[entry.record.clone()])
    }

    /// None if the file is no ZIP file, one of several parts, or damaged. The library can often still read it.
    pub fn read(file: &impl Readable) -> Option<Self> {
        Self::look_for(file).ok()
    }
    pub fn look_for(file: &impl Readable) -> Result<Self, Without> {
        let mut why = Without::Any;
        Self::find(file, &mut why).ok_or_else(|| {
            let program = sections(file).ok().flatten().map_or(0, |(_, end)| end);
            let another =
                why == Without::Any && begins_archive(file, program) && has_foreign_end(file, program) == Some(true);
            if another { Without::Another } else { why }
        })
    }
    fn find(file: &impl Readable, why: &mut Without) -> Option<Self> {
        let whole = file.size().ok()?;
        let read = |at: u64, n: usize| {
            let mut bytes = heap::filled(0, n);
            (file.read_at(at, &mut bytes).ok()? == n).then_some(bytes)
        };
        if whole < END_SIZE as u64 {
            return None;
        }
        let tail_size = whole.min((END_SIZE + 0xffff + LOCATOR_SIZE) as u64) as usize;
        let tail_at = whole - tail_size as u64;
        let tail = read(tail_at, tail_size)?;
        // The end is followed by nothing but the comment it announces, or else by something that does not belong here.
        let mut found = None;
        for k in (0..=tail_size - END_SIZE).rev() {
            if u32_at(&tail, k) != END_32 {
                continue;
            }
            let over = k + END_SIZE + size_at(&tail, k + 20);
            if over == tail_size || (over < tail_size && found.is_none()) {
                found = Some(k);
            }
            if over == tail_size {
                break;
            }
        }
        let found = found?;
        let end = &tail[found..];
        let mut count = u64::from(u16_at(end, 10));
        let (mut size, mut begin) = (u64::from(u32_at(end, 12)), u64::from(u32_at(end, 16)));
        if u16_at(end, 4) != 0 || u16_at(end, 6) != 0 || u64::from(u16_at(end, 8)) != count {
            return None; // one of several parts
        }
        let mut stop = tail_at + found as u64; // of the directory
        let mut d = Self { comment: end[END_SIZE..][..size_at(end, 20)].to_vec(), ..Default::default() };
        d.behind = found + END_SIZE + d.comment.len() != tail_size;
        let mut most = 0xffff; // that the number of entries can say
        if found >= LOCATOR_SIZE && u32_at(&tail, found - LOCATOR_SIZE) == LOCATOR {
            // where it should be, or right in front if everything has moved
            let places =
                [u64_at(&tail, found - LOCATOR_SIZE + 8), stop.wrapping_sub((LOCATOR_SIZE + END_64_SIZE) as u64)];
            let mut large = None;
            for at in places.into_iter().filter(|&at| at <= stop) {
                if let Some(bytes) = read(at, END_64_SIZE).filter(|b| u32_at(b, 0) == END_64) {
                    stop = at;
                    large = Some(bytes);
                    break;
                }
            }
            let large = large?;
            if u32_at(&large, 16) != 0 || u32_at(&large, 20) != 0 {
                return None;
            }
            (count, size, begin) = (u64_at(&large, 32), u64_at(&large, 40), u64_at(&large, 48));
            most = u64::MAX;
        }
        if size > stop || begin > stop - size || size > 1 << 31 {
            return None;
        }
        // something was put in front, and nobody told the archive
        let moved = stop - size - begin;
        // or it is not the archive of this file, but one inside of it, and the end of this one is missing or no ZIP's
        let program = if moved != 0 { sections(file).ok()?.map(|(_, end)| end) } else { None };
        if !is_whole_turns(moved) && program.is_none() && begins_archive(file, 0) {
            *why = Without::Another;
            return None;
        }
        begin += moved;
        d.bytes = read(begin, size as usize)?;
        let mut at = 0;
        while at < d.bytes.len() {
            let p = &d.bytes[at..];
            if p.len() < CENTRAL_SIZE || u32_at(p, 0) != CENTRAL {
                return None;
            }
            let (name, extra, note) = Record(p).sizes();
            let record = at..at + CENTRAL_SIZE + name + extra + note;
            let p = d.bytes.get(record.clone())?;
            // the value of a 64-bit field, which is there only if the 32-bit one is full
            let mut large = extra_field(Record(p).extra(), LARGE).unwrap_or(&[]);
            let mut wide = |v: u32| {
                if v == FULL { large.split_off(..8).map(|x| u64_at(x, 0)) } else { Some(v.into()) }
            };
            let (size, packed, place) = (wide(u32_at(p, 24))?, wide(u32_at(p, 20))?, wide(u32_at(p, 42))?);
            if u16_at(p, 34) != 0 || place > stop {
                return None;
            }
            at = record.end;
            d.entries.add(ZipEntry { at: place + moved, end: 0, packed, size, record });
        }
        if d.entries.len() as u64 & most != count & most {
            return None; // many programs just let it overflow
        }
        heap::sort_by_key(&mut d.entries, |x| x.at);
        for i in 0..d.entries.len() {
            let end = d.entries.get(i + 1).map_or(begin, |next| next.at);
            let x = &mut d.entries[i];
            x.end = end;
            let room = end.checked_sub(x.at).and_then(|n| n.checked_sub(LOCAL_SIZE as u64))?;
            if x.packed > room {
                return None;
            }
        }
        let first = d.entries.first().map_or(begin, |x| x.at);
        d.in_front = first != 0;
        if let Some(program) = program.filter(|&program| program != first) {
            // programs that unpack themselves can have others inside as well
            let behind = archive_behind(file).ok()?.is_some_and(|b| b.start < first);
            if behind || (program < first && begins_archive(file, program)) {
                *why = Without::Another;
                return None;
            }
        }
        d.is_strange = moved != 0 && program != Some(first);
        // or is it just a wrong number?
        if moved != 0 && !d.entries.is_empty() && u32_at(&read(first, 4)?, 0) != LOCAL {
            return None;
        }
        Some(d)
    }
}

// ---- reading

/// What the record of an entry says.
#[derive(Clone, Default, Debug)]
pub struct ZipFacts {
    pub name: String,
    pub folder: bool,
    /// One that cannot be extracted here, or a device.
    pub link: bool,
    pub encrypted: bool,
    /// `unpack()` can deal with it.
    pub plain: bool,
    /// FILETIME
    pub modified: u64,
    pub attributes: u32,
    pub crc: u32,
}
impl ZipFacts {
    pub fn of(entry: &ZipEntry, record: Record) -> Self {
        let p = record.0;
        let (made_by, flags, method, outside) = (p[5], record.flags(), record.method(), u32_at(p, 38));
        let (raw, extra) = (record.name(), record.extra());
        // Old programs did not say what names are written in. If they can be UTF-8, that is what they are.
        let mut name = String::from_utf8_lossy(raw).into_owned();
        if flags & UTF8_NAMES == 0 {
            let mut known = from_utf8(raw);
            // some kept the old name for old programs, and put the right one beside it
            if let Some([1, rest @ ..]) = extra_field(extra, UNICODE_NAME)
                && let Some((crc, better)) = rest.split_first_chunk::<4>()
                && !better.is_empty()
                && u32::from_le_bytes(*crc) == crc32(0, raw)
            {
                known = Some(String::from_utf8_lossy(better).into_owned());
            }
            name = known.filter(|n| !n.is_empty()).or_else(|| decoded(raw, old_code_pages()[1])).unwrap_or_default();
        }
        let unix_like = made_by == 3 || made_by == 19;
        let kind = if unix_like { outside >> 16 & KIND_MASK } else { 0 };
        const KEEP: u32 = READ_ONLY | HIDDEN | SYSTEM;
        // some only say who may do what with it
        let mode = outside >> 16 | if kind == 0 { A_FILE } else { 0 };
        let of_unix = if HAS_MODES && outside >> 16 != 0 { from_mode(mode).unwrap_or(0) } else { 0 };
        let encrypted = flags & 1 != 0;
        Self {
            folder: name.ends_with(['/', '\\'])
                || kind == FOLDER
                || (!unix_like && outside & attributes::FOLDER != 0 && entry.size == 0),
            name,
            link: (kind == LINK && !HAS_LINKS) || (is_device(kind) && entry.size == 0),
            encrypted,
            plain: !encrypted
                && flags & 0x20 == 0
                && (matches!(method, 8 | 9) || (method == 0 && entry.packed == entry.size)),
            modified: modified(p, extra),
            attributes: if unix_like { of_unix } else { outside & KEEP },
            crc: record.crc(),
        }
    }
}
fn modified(record: &[u8], extra: &[u8]) -> u64 {
    if let Some(t) = extra_field(extra, NTFS)
        && t.len() >= 16
        && u16_at(t, 4) == 1
    {
        return u64_at(t, 8);
    }
    if let Some(t) = extra_field(extra, UNIX_TIME)
        && t.len() >= 5
        && t[0] & 1 != 0
    {
        return ((i64::from(u32_at(t, 1) as i32) + 11_644_473_600) * 10_000_000) as u64;
    }
    from_dos(u16_at(record, 14), u16_at(record, 12)).and_then(from_local_time).unwrap_or(0)
}

// The date and time of DOS, in years from 1980 to 2107 and steps of two seconds. FILETIME counts steps of 100 ns from 1601 on.
const SECOND: u64 = 10_000_000;
const DAY: u64 = 86_400 * SECOND;
/// Days from March 1st of the year 0 on, so that February comes last.
const fn days_until(year: u64, month: u64, day: u64) -> u64 {
    let (y, m) = if month < 3 { (year - 1, month + 9) } else { (year, month - 3) };
    365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1
}
const IN_1601: u64 = days_until(1601, 1, 1);
/// Nothing if there is no such day or time.
fn from_dos(date: u16, time: u16) -> Option<u64> {
    let (date, time) = (u64::from(date), u64::from(time));
    let (year, month, day) = (1980 + (date >> 9), date >> 5 & 15, date & 31);
    time_of([year, month, day], [time >> 11, time >> 5 & 63, (time & 31) * 2])
}
/// FILETIME of a day, from 1601 on, and a time. Nothing if there is no such thing.
pub fn time_of([year, month, day]: [u64; 3], [hour, minute, second]: [u64; 3]) -> Option<u64> {
    let next = if month < 12 { (year, month + 1) } else { (year + 1, 1) };
    let there = (1601..=9999).contains(&year)
        && (1..=12).contains(&month)
        && day != 0
        && days_until(year, month, 1) + day <= days_until(next.0, next.1, 1)
        && hour < 24
        && minute < 60
        && second < 60;
    there.then(|| (days_until(year, month, day) - IN_1601) * DAY + (hour * 3600 + minute * 60 + second) * SECOND)
}
/// Date and time. What lies between two steps becomes the later one, as Windows does it.
pub fn to_dos(t: u64) -> Option<(u16, u16)> {
    let t = t.checked_add(2 * SECOND - 1)?;
    let (days, seconds) = (t / DAY, t % DAY / SECOND);
    // the year begins with March for this, and a guess is at most one too high
    let days = days + IN_1601;
    let mut y = (days * 400 + 591) / 146_097 + 1;
    while days_until(y, 3, 1) > days {
        y -= 1;
    }
    let rest = days - days_until(y, 3, 1);
    let m = (5 * rest + 2) / 153;
    let day = rest - (153 * m + 2) / 5 + 1;
    let (year, month) = if m < 10 { (y, m + 3) } else { (y + 1, m - 9) };
    let date = year.checked_sub(1980).filter(|y| *y < 128)? << 9 | month << 5 | day;
    Some((date as u16, (seconds / 3600 << 11 | seconds / 60 % 60 << 5 | seconds % 60 / 2) as u16))
}

const STEP: usize = 256 << 10;
/// The packed data of an entry, bit by bit.
struct Packed<'a, F> {
    file: &'a F,
    at: u64,
    end: u64,
    buffer: Vec<u8>,
    /// What came along with the header.
    ready: core::ops::Range<usize>,
    stop: &'a StopToken,
}
impl<F: Readable> Portions for Packed<'_, F> {
    fn next(&mut self) -> Res<&[u8]> {
        if !self.ready.is_empty() {
            return Ok(&self.buffer[core::mem::take(&mut self.ready)]);
        }
        if self.at == self.end {
            return Ok(&[]);
        }
        if self.stop.stopped() {
            return Err(Fault::Cancelled);
        }
        let n = (self.end - self.at).min(STEP as u64) as usize;
        if self.file.read_at(self.at, &mut self.buffer[..n])? != n {
            return Err(Fault::Damaged);
        }
        self.at += n as u64;
        Ok(&self.buffer[..n])
    }
}

/// Unpacks an entry that is `plain`, or the first `limit` bytes of it, and hands it to `take(offset, data)`. Returns whether
/// it is complete and its checksum agrees.
pub fn unpack(
    file: &impl Readable, entry: &ZipEntry, record: Record, limit: Option<u64>, stop: &StopToken,
    mut take: impl FnMut(u64, &[u8]) -> Res,
) -> Res<bool> {
    let good = |b: bool| if b { Ok(()) } else { Err(Fault::Damaged) };
    // the local header and the beginning of the data in one go
    let all = entry.end - entry.at;
    let first = all.min(STEP as u64) as usize;
    let mut buffer = heap::filled(0, if first < STEP { first } else { STEP });
    let got = file.read_at(entry.at, &mut buffer)?;
    good(got == first && first >= LOCAL_SIZE && u32_at(&buffer, 0) == LOCAL)?;
    let begin = LOCAL_SIZE + size_at(&buffer, 26) + size_at(&buffer, 28);
    good(begin as u64 + entry.packed <= all)?;
    let at = entry.at + begin as u64;
    let ready = if begin < first { begin..first.min(begin + entry.packed as usize) } else { 0..0 };
    let mut packed = Packed { file, at: at + ready.len() as u64, end: at + entry.packed, buffer, ready, stop };

    let (mut crc, mut done) = (0, 0);
    let mut arrived = |mut data: &[u8]| {
        // returns whether to go on
        good(data.len() as u64 <= entry.size - done)?;
        match limit {
            None => crc = crc32(crc, data),
            Some(limit) => data = &data[..(data.len() as u64).min(limit - done) as usize],
        }
        if !data.is_empty() {
            take(done, data)?;
        }
        done += data.len() as u64;
        Res::Ok(limit.is_none_or(|limit| done < limit))
    };
    let method = record.method();
    if method == 0 {
        loop {
            let data = packed.next()?;
            if data.is_empty() {
                break;
            }
            if !arrived(data)? {
                return Ok(true);
            }
        }
    } else {
        let mut input = BitSource::new(packed);
        let mut inflate = Inflater::new(method == 9);
        loop {
            let data = inflate.next(&mut input)?;
            if data.is_empty() {
                break;
            }
            if !arrived(data)? {
                return Ok(true);
            }
        }
    }
    Ok(limit.is_some() || (done == entry.size && crc == record.crc()))
}

/// Whether what stands in front of the data says the same about the file as the directory does. Unpacking does not depend on
/// it, but where they differ one of them is damaged.
pub fn headers_agree(file: &impl Readable, entry: &ZipEntry, record: Record) -> Res<bool> {
    let (c, name) = (record.0, record.name());
    let mut l = vec![0; LOCAL_SIZE + name.len()];
    if file.read_at(entry.at, &mut l)? != l.len()
        || u32_at(&l, 0) != LOCAL
        || size_at(&l, 26) != name.len()
        || u16_at(&l, 8) != record.method()
        || (u16_at(&l, 6) ^ record.flags()) & 1 != 0
    // encrypted
    {
        return Ok(false);
    }
    let slash = |b: &u8| if *b == b'\\' { b'/' } else { *b };
    if !l[LOCAL_SIZE..].iter().map(slash).eq(name.iter().map(slash)) {
        return Ok(false);
    }
    if u16_at(&l, 6) & 8 != 0 {
        return Ok(true); // checksum and sizes follow behind the data
    }
    Ok([0, 4, 8].iter().all(|i| {
        let (x, y) = (u32_at(&l, 14 + i), u32_at(c, 16 + i));
        x == y || *i != 0 && (x == FULL || y == FULL) // all bits set: the size stands elsewhere
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_of_dos() {
        let days = |y, m, d| days_until(y, m, d) - IN_1601;
        assert_eq!((days(1601, 1, 2), days(1970, 1, 1), days(2000, 3, 1) - days(2000, 2, 28)), (1, 134_774, 2));
        let time = |y, m, d, seconds: u64| days(y, m, d) * DAY + seconds * SECOND;
        let packed = |y: u16, m: u16, d: u16| (y - 1980) << 9 | m << 5 | d;
        assert_eq!(to_dos(time(2026, 12, 25, 3661)), Some((packed(2026, 12, 25), 1 << 11 | 1 << 5 | 1)));
        assert_eq!(to_dos(time(2027, 12, 31, 86399)), Some((packed(2028, 1, 1), 0)));
        assert_eq!((to_dos(time(1979, 12, 31, 0)), to_dos(time(2108, 1, 1, 0)), to_dos(u64::MAX)), (None, None, None));
        assert_eq!(from_dos(packed(2024, 2, 29), 0), Some(time(2024, 2, 29, 0)));
        for bad in
            [packed(2023, 2, 29), packed(2023, 13, 1), packed(2023, 0, 1), packed(2023, 4, 31), packed(2023, 4, 0)]
        {
            assert_eq!(from_dos(bad, 0), None);
        }
        assert_eq!((from_dos(packed(2023, 1, 1), 24 << 11), from_dos(packed(2023, 1, 1), 30)), (None, None));
        for date in (0..=u16::MAX).filter(|d| from_dos(*d, 0).is_some()) {
            let clock = date.wrapping_mul(40_503);
            if let Some(t) = from_dos(date, clock) {
                assert_eq!(to_dos(t), Some((date, clock)));
                assert_eq!(to_dos(t - 1), Some((date, clock)));
            }
        }
    }
    /// What Windows says is what ZIP files have had since the beginning.
    #[cfg(windows)]
    #[test]
    fn dates_as_windows_has_them() {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::WindowsProgramming::{DosDateTimeToFileTime, FileTimeToDosDateTime};
        let mut n = 1u64;
        for _ in 0..1_000_000 {
            n = n.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            let (date, time, mut t) = ((n >> 40) as u16, (n >> 24) as u16, FILETIME::default());
            let good = unsafe { DosDateTimeToFileTime(date, time, &mut t) } != 0;
            let theirs = good.then_some(u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime));
            assert_eq!(from_dos(date, time), theirs, "{date:x} {time:x}");
            let some = n >> 5; // until about 3400
            let t = FILETIME { dwLowDateTime: some as u32, dwHighDateTime: (some >> 32) as u32 };
            let (mut date, mut time) = (0, 0);
            let good = unsafe { FileTimeToDosDateTime(&t, &mut date, &mut time) } != 0;
            assert_eq!(to_dos(some), good.then_some((date, time)), "{some}");
        }
    }

    #[test]
    fn checksum() {
        assert_eq!(crc32(0, b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xcbf4_3926);
        let data: Vec<u8> = (0..1000u32).map(|i| (i * i) as u8).collect();
        assert_eq!(crc32(crc32(0, &data[..333]), &data[333..]), crc32(0, &data));
    }

    #[test]
    fn fields_behind_a_name() {
        let extra = [1, 0, 2, 0, 7, 8, 0x55, 0x54, 1, 0, 9, 10, 0, 5, 0, 1];
        let all: Vec<_> = extra_fields(&extra).collect();
        assert_eq!(all, [(1, &[7u8, 8][..]), (0x5455, &[9])]);
        assert_eq!(extra_field(&extra, UNIX_TIME), Some(&[9][..]));
        assert_eq!(extra_field(&extra, 10), None);
    }
}
