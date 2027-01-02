//! Volumes that are made up here, so that a change can leave exactly the trace that a test wants it to leave.
use core::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use super::super::ntfs::{BITMAP, LIST, LOG, Run, Runs, TABLE, protect};
use super::super::tests::Bytes;
use super::super::{Disk, Image, Known, Since, image_since, images_since};
use super::*;
use crate::archive::io::MadeUp;
use crate::base::hash::hash_combine;
use crate::{CreateOptions, Errc, Error, ImageInfo, StopToken, forget, open_version};

const CLUSTER: usize = 4096;
const SIZE: usize = 32 << 20;
const RECORD: usize = 1024;
const RECORDS: u64 = 64;
/// Where these lie, in clusters: the table of files, the map, the log, and what there is of the journal. Files come behind the second megabyte.
const PLACES: [(u64, u64); 4] = [(16, 16), (32, 1), (40, 64), (128, 64)];
const JOURNAL: u64 = 30;
/// So much of the journal has gone already.
const GONE: u64 = 1 << 20;
const HOUR: u64 = 3600 * 10_000_000;
/// Windows has started at this time.
const START: u64 = 1_000_000 * HOUR;
const OVERWRITE: u32 = 1;

#[derive(Clone)]
struct Made {
    parent: u64,
    name: &'static str,
    is_folder: bool,
    attributes: u32,
    flags: u16,
    /// How often its entry was used.
    uses: u16,
    /// Clusters: where they begin, and how many.
    runs: Vec<(u64, u64)>,
    /// So much of the last cluster is not in the file.
    rest: u64,
    /// The entry where that stands, if it has no room in its own.
    apart: Option<u64>,
    /// Its name has no room in its own either.
    is_name_apart: bool,
    /// More names, and their folders.
    links: Vec<(&'static str, u64)>,
    last: Option<u64>,
    written: u64,
    seen: u64,
    log: u64,
}
#[derive(Clone)]
struct World {
    files: BTreeMap<u64, Made>,
    data: Vec<u8>,
    /// File, time, reasons.
    entries: Vec<(u64, u64, u32)>,
    /// The first of them that is still there.
    first: usize,
    journal: Option<u64>,
    serial: u64,
    is_dirty: bool,
}

fn units(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}
fn resident(kind: u32, name: &str, value: &[u8]) -> Vec<u8> {
    let text = units(name);
    let at = (24 + text.len()).next_multiple_of(8);
    let mut a = vec![0; (at + value.len()).next_multiple_of(8)];
    let size = a.len() as u32;
    a[..4].copy_from_slice(&kind.to_le_bytes());
    a[4..8].copy_from_slice(&size.to_le_bytes());
    (a[9], a[10]) = (name.len() as u8, 24);
    a[16..20].copy_from_slice(&(value.len() as u32).to_le_bytes());
    a[20..22].copy_from_slice(&(at as u16).to_le_bytes());
    a[24..24 + text.len()].copy_from_slice(&text);
    a[at..at + value.len()].copy_from_slice(value);
    a
}
/// `runs`: None for what is not there.
fn elsewhere(kind: u32, name: &str, runs: &[(Option<u64>, u64)], size: u64) -> Vec<u8> {
    let text = units(name);
    let (mut all, mut first) = (Vec::new(), 0);
    for &(at, count) in runs {
        all.push(Run { first, count, at });
        first += count;
    }
    let code = Runs(all).code();
    let at = (64 + text.len()).next_multiple_of(8);
    let mut a = vec![0; (at + code.len() + 1).next_multiple_of(8)];
    let whole = a.len() as u32;
    a[..4].copy_from_slice(&kind.to_le_bytes());
    a[4..8].copy_from_slice(&whole.to_le_bytes());
    (a[8], a[9], a[10]) = (1, name.len() as u8, 64);
    a[24..32].copy_from_slice(&first.wrapping_sub(1).to_le_bytes());
    a[32..34].copy_from_slice(&(at as u16).to_le_bytes());
    a[40..48].copy_from_slice(&(first * CLUSTER as u64).to_le_bytes());
    a[48..56].copy_from_slice(&size.to_le_bytes());
    a[56..64].copy_from_slice(&size.to_le_bytes());
    a[64..64 + text.len()].copy_from_slice(&text);
    a[at..at + code.len()].copy_from_slice(&code);
    a
}
impl Made {
    fn new(name: &'static str, parent: u64) -> Self {
        Self {
            parent,
            name,
            is_folder: false,
            attributes: 0x20,
            flags: 1,
            uses: 1,
            runs: Vec::new(),
            rest: 0,
            apart: None,
            is_name_apart: false,
            links: Vec::new(),
            last: None,
            written: 5,
            seen: 6,
            log: 7,
        }
    }
    fn attributes(&self) -> Vec<Vec<u8>> {
        let mut about = vec![0; if self.last.is_some() { 72 } else { 48 }];
        about[8..16].copy_from_slice(&self.written.to_le_bytes());
        about[24..32].copy_from_slice(&self.seen.to_le_bytes());
        about[32..36].copy_from_slice(&self.attributes.to_le_bytes());
        if let Some(last) = self.last {
            about[64..].copy_from_slice(&last.to_le_bytes());
        }
        let called = |&(name, folder): &(&str, u64)| {
            let mut value = vec![0; 66];
            value[..8].copy_from_slice(&folder.to_le_bytes());
            value[64] = name.encode_utf16().count() as u8;
            value.extend(units(name));
            resident(NAME, "", &value)
        };
        let mut all = vec![resident(ABOUT_FILE, "", &about)];
        all.extend(self.links.iter().chain([&(self.name, self.parent)]).map(called));
        all
    }
}
/// `main`: the file that it goes on with, if it is not one of its own.
fn record(number: u64, [flags, uses]: [u16; 2], log: u64, main: u64, attributes: &[Vec<u8>]) -> Vec<u8> {
    let mut r = vec![0; RECORD];
    r[..4].copy_from_slice(b"FILE");
    (r[4], r[6], r[18], r[20], r[48]) = (48, 3, 1, 56, 7);
    r[8..16].copy_from_slice(&log.to_le_bytes());
    r[16..18].copy_from_slice(&uses.to_le_bytes());
    r[22..24].copy_from_slice(&flags.to_le_bytes());
    r[32..40].copy_from_slice(&main.to_le_bytes());
    r[44..48].copy_from_slice(&(number as u32).to_le_bytes());
    let mut at = 56;
    for a in attributes {
        r[at..at + a.len()].copy_from_slice(a);
        at += a.len();
    }
    r[at..at + 4].fill(0xFF);
    r[24..28].copy_from_slice(&(at as u32 + 8).to_le_bytes());
    protect(&mut r).ok().unwrap();
    r
}

impl World {
    fn new() -> Self {
        let mut noise = 1u64;
        let mut data = vec![0; SIZE];
        data[2 << 20..].iter_mut().for_each(|b| {
            noise = noise.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            *b = (noise >> 40) as u8;
        });
        let (files, entries) = (BTreeMap::new(), Vec::new());
        Self { files, data, entries, first: 0, journal: Some(START - 100 * HOUR), serial: 77, is_dirty: false }
    }
    /// A file of so many megabytes, which begins at one.
    fn add(&mut self, number: u64, megabyte: u64, count: u64) -> &mut Made {
        let runs = vec![(megabyte * 256, count * 256)];
        self.files.insert(number, Made { runs, ..Made::new("file", TOP) });
        self.file(number)
    }
    fn file(&mut self, number: u64) -> &mut Made {
        self.files.get_mut(&number).unwrap()
    }
    fn place(i: usize) -> u64 {
        GONE + i as u64 * 64
    }
    /// An entry in the journal, and the file knows of it.
    fn note(&mut self, file: u64, time: u64, reasons: u32) {
        let place = Self::place(self.entries.len());
        self.entries.push((file, time, reasons));
        if let Some(f) = self.files.get_mut(&file) {
            f.last = Some(place);
        }
    }
    /// Something else in the contents of a file, and nothing tells of it.
    fn write(&mut self, file: u64) {
        let at = self.files[&file].runs[0].0 as usize * CLUSTER + 300_000;
        self.data[at] ^= 1;
    }
    fn bytes(&self) -> Vec<u8> {
        let mut v = self.data.clone();
        v[..2 << 20].fill(0);
        v[3..11].copy_from_slice(b"NTFS    ");
        v[11..13].copy_from_slice(&512u16.to_le_bytes());
        v[13] = 8;
        v[40..48].copy_from_slice(&(SIZE as u64 / 512 - 1).to_le_bytes());
        v[48..56].copy_from_slice(&PLACES[0].0.to_le_bytes());
        v[56..64].copy_from_slice(&1u64.to_le_bytes());
        v[64] = -10i8 as u8;
        v[72..80].copy_from_slice(&self.serial.to_le_bytes());
        v[510..512].copy_from_slice(&[0x55, 0xAA]);

        let clusters = SIZE / CLUSTER - 1;
        let mut map = vec![0u8; clusters.div_ceil(8)];
        let taken = PLACES.iter().chain(self.files.values().flat_map(|f| &f.runs)).chain(&[(0, 2)]);
        for c in taken.flat_map(|&(at, count)| at..at + count) {
            map[c as usize / 8] |= 1 << (c % 8);
        }
        v[PLACES[1].0 as usize * CLUSTER..][..map.len()].copy_from_slice(&map);
        // nobody has ever written into it
        v[PLACES[2].0 as usize * CLUSTER..][..64 * CLUSTER].fill(0xFF);
        for (i, (file, time, reasons)) in self.entries.iter().enumerate() {
            let e = &mut v[PLACES[3].0 as usize * CLUSTER + i * 64..][..64];
            e[..4].copy_from_slice(&64u32.to_le_bytes());
            e[4] = 2;
            e[8..16].copy_from_slice(&(file | 1 << 48).to_le_bytes());
            e[24..32].copy_from_slice(&Self::place(i).to_le_bytes());
            e[32..40].copy_from_slice(&time.to_le_bytes());
            e[40..44].copy_from_slice(&reasons.to_le_bytes());
        }

        let there = |i: usize, size: u64| elsewhere(DATA, "", &[(Some(PLACES[i].0), PLACES[i].1)], size);
        let mut put = |number: u64, r: Vec<u8>| {
            v[PLACES[0].0 as usize * CLUSTER + number as usize * RECORD..][..RECORD].copy_from_slice(&r);
        };
        put(TABLE, record(TABLE, [1, 1], 0, 0, &[there(0, RECORDS * RECORD as u64)]));
        put(LOG, record(LOG, [1, 1], 0, 0, &[there(2, 64 * CLUSTER as u64)]));
        let mut about = [0; 12];
        (about[8], about[9], about[10]) = (3, 1, u8::from(self.is_dirty));
        put(ABOUT, record(ABOUT, [1, 1], 0, 0, &[resident(VERSION, "", &about)]));
        // an index with nothing in it but its end
        let mut root = vec![0; 48];
        (root[16], root[20], root[40], root[44]) = (16, 32, 16, 2);
        put(TOP, record(TOP, [3, 1], 0, 0, &[resident(0x90, "$I30", &root)]));
        put(BITMAP, record(BITMAP, [1, 1], 0, 0, &[there(1, map.len() as u64)]));
        for (&n, f) in &self.files {
            let mut all = f.attributes();
            let runs: Vec<_> = f.runs.iter().map(|&(at, count)| (Some(at), count)).collect();
            let size = f.runs.iter().map(|r| r.1).sum::<u64>() * CLUSTER as u64 - f.rest;
            let (kind, name) = if f.is_folder { (0xA0, "$I30") } else { (DATA, "") };
            let contents = elsewhere(kind, name, &runs, size);
            let how = [f.flags | u16::from(f.is_folder) * 2, f.uses];
            if let Some(apart) = f.apart {
                let more = if f.is_name_apart { all.split_off(1) } else { Vec::new() };
                let mut list = vec![0; 32];
                (list[0], list[4], list[7]) = (DATA as u8, 32, 26);
                list[16..24].copy_from_slice(&(apart | 1 << 48).to_le_bytes());
                all.insert(1, resident(LIST, "", &list));
                put(apart, record(apart, [1, 1], f.log, n | u64::from(f.uses) << 48, &[more, vec![contents]].concat()));
            } else {
                all.push(contents);
            }
            put(n, record(n, how, f.log, 0, &all));
        }
        if let Some(name) = self.journal {
            let about = [1 << 25, 1 << 23, name, Self::place(self.first)].map(u64::to_le_bytes);
            let mut all = Made { attributes: 6, ..Made::new("$UsnJrnl", EXTEND) }.attributes();
            all.push(resident(DATA, "$Max", about.as_flattened()));
            let runs = [(None, GONE / CLUSTER as u64), (Some(PLACES[3].0), PLACES[3].1)];
            all.push(elsewhere(DATA, "$J", &runs, Self::place(self.entries.len())));
            put(JOURNAL, record(JOURNAL, [1, 1], 0, 0, &all));
        }
        v
    }
}

/// What the next image knows of this one, and which megabytes of the volume this one takes from `old`.
fn see<'a>(world: &World, moment: impl Into<When<'a>>, old: Option<&Kept>) -> (Kept, Vec<u64>) {
    let (image, _) = Image::of_all(Arc::new(Bytes(world.bytes(), 512)), true, true, Some(moment.into())).ok().unwrap();
    let blocks = &image.blocks;
    let taken = old.map_or_else(Vec::new, |old| image.facts.taken(blocks, old));
    // there is a megabyte in front of the volume
    let all = blocks.iter().zip(&taken).filter(|x| x.1.is_some()).map(|x| u64::from(*x.0) - 1).collect();
    (image.facts.keep("volume", &vec![1; blocks.len() + 1], blocks, &taken, |_| true), all)
}
const LIVE: Closed = Closed::Since(START);

/// Three files: 40 lies in the megabytes 4 to 6, 41 in 8 and 9, and 42 in 12. Only the first one has an entry in the journal.
fn usual() -> World {
    let mut w = World::new();
    w.add(40, 4, 3);
    w.add(41, 8, 2);
    w.add(42, 12, 1);
    // otherwise nobody would know that the journal goes back to before Windows started
    w.note(63, START - 10 * HOUR, OVERWRITE | CLOSE);
    w.note(40, START + HOUR, OVERWRITE);
    w.note(40, START + HOUR, OVERWRITE | CLOSE);
    // and some time goes by before anybody makes a copy
    w.note(63, START + 2 * HOUR, OVERWRITE | CLOSE);
    w
}
const ALL: [u64; 6] = [4, 5, 6, 8, 9, 12];

/// Nothing tells of a change, so there was none. Without this, all others could be right by accident.
#[test]
fn what_is_the_same() {
    for apart in [None, Some(45)] {
        let mut w = usual();
        w.file(41).apart = apart;
        let (known, _) = see(&w, LIVE, None);
        assert_eq!(see(&w, LIVE, Some(&known)).1, ALL);
        // somebody has read a file, and something else has happened on the drive
        let mut next = w.clone();
        (next.file(40).seen, next.file(40).log, next.file(41).log) = (99, 999, 1000);
        next.note(63, START + 2 * HOUR, OVERWRITE | CLOSE);
        assert_eq!(see(&next, LIVE, Some(&known)).1, ALL);
    }
}
/// Each megabyte that isn't taken over has one reason, and only one.
#[test]
fn why_something_is_read() {
    let mut w = usual();
    // somebody has just written to 42, so nobody relies on it the next time
    w.note(42, START + 2 * HOUR, OVERWRITE);
    w.write(42);
    let (known, _) = see(&w, LIVE, None);
    w.add(44, 14, 1);
    w.write(41);
    w.note(41, START + 3 * HOUR, OVERWRITE | CLOSE);
    let (image, _) = Image::of_all(Arc::new(Bytes(w.bytes(), 512)), true, true, Some(LIVE.into())).ok().unwrap();
    let taken = image.facts.taken(&image.blocks, &known);
    let of = image.facts.reasons(&image.blocks, &known, &taken);
    assert_eq!((of.new, of.changed, of.unsure, of.stored), (MB, 2 * MB, MB, 0), "{of:?}");
    let all = taken.iter().filter(|x| x.is_none()).count() as u64 * MB;
    assert_eq!(of.new + of.changed + of.unsure + of.always, all);
}
#[test]
fn what_somebody_keeps() {
    let (known, _) = see(&usual(), LIVE, None);
    let bytes = write(std::slice::from_ref(&known));
    assert_eq!(read(&bytes), [known]);
    for i in (0..bytes.len()).step_by(7) {
        let mut bytes = bytes.clone();
        bytes[i] ^= 4;
        assert!(read(&bytes).is_empty() && read(&bytes[..i]).is_empty(), "byte {i}");
    }
}

/// The contents of file 41 have changed, and each time only one thing says so. And nothing else is read because of it.
#[test]
fn every_sign_of_a_change() {
    type Change = fn(&mut World);
    const REST: &[u64] = &[4, 5, 6, 12];
    const LATER: u64 = START + 2 * HOUR;
    let signs: [(&str, Change, &[u64]); 16] = [
        ("an entry in the journal, and another number in the file", |w| w.note(41, LATER, OVERWRITE | CLOSE), REST),
        (
            "only an entry in the journal",
            |w| {
                w.note(41, LATER, OVERWRITE | CLOSE);
                w.file(41).last = None;
            },
            REST,
        ),
        (
            "only an entry that doesn't say that the file was closed",
            |w| {
                w.note(41, LATER, OVERWRITE);
                w.file(41).last = None;
            },
            REST,
        ),
        ("only another date", |w| w.file(41).written += 1, REST),
        ("only another number", |w| w.file(41).last = Some(5), REST),
        ("only another size, in the same clusters", |w| w.file(41).rest = 9, REST),
        ("other places", |w| w.file(41).runs = vec![(9 * 256, 256), (8 * 256, 256)], REST),
        ("another file with its entry and its clusters", |w| w.file(41).uses += 1, REST),
        (
            "another file with its clusters",
            |w| {
                let f = w.files.remove(&41).unwrap();
                w.files.insert(43, f);
            },
            REST,
        ),
        ("another journal with the same numbers", |w| *w.journal.as_mut().unwrap() += 1, &[]),
        (
            "a journal that was switched off and on again",
            |w| {
                w.journal = Some(LATER);
                w.entries.truncate(1);
                w.files.values_mut().for_each(|f| f.last = None);
            },
            &[],
        ),
        ("no journal", |w| w.journal = None, &[]),
        (
            "a journal that doesn't go back far enough",
            |w| {
                (0..5).for_each(|_| w.note(63, LATER, OVERWRITE | CLOSE));
                w.first = 5;
            },
            // the others have no room for the number of their last entry
            &[4, 5, 6],
        ),
        ("a journal that ends earlier than it did", |w| w.entries.truncate(2), &[]),
        ("another volume", |w| w.serial += 1, &[]),
        ("a volume that Windows wants to check", |w| w.is_dirty = true, &[]),
    ];
    let w = usual();
    let (known, _) = see(&w, LIVE, None);
    for (what, change, taken) in signs {
        let mut next = w.clone();
        next.write(41);
        change(&mut next);
        assert_eq!(see(&next, LIVE, Some(&known)).1, taken, "{what}");
    }
    // the file has an entry that goes on with it, and only that one is another one
    let mut w = usual();
    w.file(41).apart = Some(45);
    let (known, _) = see(&w, LIVE, None);
    w.write(41);
    w.file(41).rest = 9;
    assert_eq!(see(&w, LIVE, Some(&known)).1, REST);
    // an entry of the journal that makes no sense
    let mut bytes = usual().bytes();
    bytes[PLACES[3].0 as usize * CLUSTER + 64 + 24] ^= 1;
    let volume = Ntfs::open(Arc::new(Bytes(bytes, 512))).ok().unwrap();
    assert!(!look(&volume, 0, LIVE.into()).is_ok_and(|x| x.is_some()));
}

/// Nothing at all says that file 41 has changed: because of how it was when the last version was made, or because there never is an entry for such a file.
#[test]
fn what_changes_without_a_sign() {
    type Setting = fn(&mut World);
    let cases: [(&str, Setting, Closed, bool); 16] = [
        (
            "closed",
            |w| {
                w.note(41, START + 2 * HOUR, OVERWRITE | CLOSE);
                w.note(63, START + 3 * HOUR, OVERWRITE | CLOSE);
            },
            LIVE,
            true,
        ),
        ("closed, but a moment ago", |w| w.note(41, START + 2 * HOUR, OVERWRITE | CLOSE), LIVE, false),
        ("still open", |w| w.note(41, START + HOUR, OVERWRITE), LIVE, false),
        (
            "closed, and open once more",
            |w| {
                w.note(41, START + HOUR, OVERWRITE | CLOSE);
                w.note(41, START + HOUR, OVERWRITE);
            },
            LIVE,
            false,
        ),
        (
            "open before Windows started",
            |w| {
                w.entries[1] = (41, START - HOUR, OVERWRITE);
                w.file(41).last = Some(World::place(1));
            },
            LIVE,
            true,
        ),
        ("open, and the clock was wrong for a while", |w| w.note(41, START - 50 * HOUR, OVERWRITE), LIVE, false),
        ("open, but on a drive that nobody uses", |w| w.note(41, START + HOUR, OVERWRITE), Closed::All, true),
        ("nobody knows when Windows started", |_| {}, Closed::Unknown, false),
        ("its entry has gone, and the journal is older than the start", |w| w.file(41).last = Some(5), LIVE, true),
        (
            "its entry has gone, and nobody knows from when it was",
            |w| {
                w.file(41).last = Some(5);
                w.first = 1;
            },
            LIVE,
            false,
        ),
        ("never an entry, and the journal is newer than the start", |w| w.journal = Some(START + HOUR), LIVE, false),
        ("a file of the system at the top", |w| w.file(41).attributes |= 4, LIVE, false),
        ("a file of NTFS", |w| w.file(41).flags |= 4, LIVE, false),
        ("in the folder of NTFS", |w| w.file(41).parent = EXTEND, LIVE, false),
        (
            "what Windows keeps for shadow copies",
            |w| {
                let folder = w.add(50, 14, 1);
                (folder.is_folder, folder.name) = (true, "System Volume Information");
                let folder = w.add(49, 16, 1);
                (folder.is_folder, folder.parent) = (true, 50);
                w.file(41).parent = 49;
            },
            LIVE,
            false,
        ),
        ("the blocks of a folder", |w| w.file(41).is_folder = true, LIVE, false),
    ];
    for (what, setting, closed, is_taken) in cases {
        let mut w = usual();
        setting(&mut w);
        let (known, _) = see(&w, closed, None);
        w.write(41);
        let taken = see(&w, closed, Some(&known)).1;
        assert_eq!([8, 9].map(|m| taken.contains(&m)), [is_taken; 2], "{what}: {taken:?}");
    }
}

/// Entries of the journal that were made since the version before have gone again. What the files say themselves has to do then.
#[test]
fn a_journal_with_a_gap() {
    type Setting = fn(&mut World);
    let nothing: Setting = |_| {};
    const NOT_41: &[u64] = &[4, 5, 6, 12];
    // what is different already in the version before, what happens then, and what is taken over
    let cases: [(&str, Setting, Setting, &[u64]); 9] = [
        ("nothing has happened to these files", nothing, nothing, &ALL),
        ("somebody has only read one", nothing, |w| w.file(41).seen += 1, &ALL),
        ("its entry has gone, and the number tells", nothing, |w| w.file(41).last = Some(World::place(5)), NOT_41),
        ("its entry is still there", nothing, |w| w.note(41, START + 4 * HOUR, OVERWRITE | CLOSE), NOT_41),
        ("without a number, but with another date", nothing, |w| w.file(41).written += 1, NOT_41),
        ("no room for a number", |w| w.file(41).last = None, nothing, NOT_41),
        // the same number as then, as nobody has closed it since
        ("it was open then", |w| w.note(41, START + 2 * HOUR, OVERWRITE), nothing, NOT_41),
        ("another journal", nothing, |w| w.journal = Some(START - 99 * HOUR), &[]),
        ("another volume", nothing, |w| w.serial += 1, &[]),
    ];
    for (what, then, since, expected) in cases {
        let mut w = usual();
        // one had its last entry long ago, and the other one never had any
        (w.file(41).last, w.file(42).last) = (Some(5), Some(0));
        then(&mut w);
        let (known, _) = see(&w, LIVE, None);
        w.write(41);
        (0..9).for_each(|_| w.note(63, START + 3 * HOUR, OVERWRITE | CLOSE));
        w.first = w.entries.len() - 1;
        since(&mut w);
        assert_eq!(see(&w, LIVE, Some(&known)).1, expected, "{what}");
    }
    // that only goes forward
    let (w, mut later) = (usual(), usual());
    later.note(63, START + 3 * HOUR, OVERWRITE | CLOSE);
    let (known, _) = see(&later, LIVE, None);
    assert!(see(&w, LIVE, Some(&known)).1.is_empty(), "somebody has put the drive back as it was");
}

/// Windows has been on for longer than the journal goes back. A position from before its start says which files nobody has open any more.
#[test]
fn a_position_from_before_the_start() {
    let journal = START - 100 * HOUR;
    let at = |next| Position { serial: 77, journal, next };
    let begin = World::place(1);
    type Setting = fn(&mut World);
    let old: Setting = |w| w.file(41).last = Some(5);
    let cases: [(&str, Setting, Option<Position>, bool); 11] = [
        ("nobody has written one down", old, None, false),
        ("its last entry is from before that", old, Some(at(6)), true),
        ("and here from after that", old, Some(at(5)), false),
        ("of another volume", old, Some(Position { serial: 78, ..at(6) }), false),
        ("of another journal", old, Some(Position { journal: journal + 1, ..at(6) }), false),
        ("the volume has less than that, so somebody has put it back", old, Some(at(World::place(99))), false),
        ("still open, from before that", |w| w.entries[1].0 = 41, Some(at(begin + 1)), true),
        ("still open, from after that", |w| w.entries[1].0 = 41, Some(at(begin)), false),
        ("never an entry", |w| w.file(41).last = Some(0), None, true),
        ("no room for its number, and the entry may have gone", |w| w.file(41).last = None, Some(at(6)), false),
        ("no room for its number, and there is no entry", |w| w.file(41).last = None, Some(at(begin)), true),
    ];
    for (what, setting, position, is_taken) in cases {
        for closed in [LIVE, Closed::Unknown] {
            let mut w = usual();
            w.first = 1;
            // this one is the first that is still there
            w.entries[1] = (40, START + HOUR, OVERWRITE);
            setting(&mut w);
            if w.entries[1].0 == 41 {
                w.file(41).last = Some(begin);
            }
            let earlier = position.as_slice();
            let (known, _) = see(&w, When { closed, earlier }, None);
            let taken = see(&w, When { closed, earlier }, Some(&known)).1;
            // if the clock has been set, only such a position says anything
            let is_taken = is_taken && (closed == LIVE || position.is_some());
            assert_eq!([8, 9].map(|m| taken.contains(&m)), [is_taken; 2], "{what}, {closed:?}: {taken:?}");
        }
    }
}

/// A megabyte with a little in it that is no file is taken over if that little is still the same.
#[test]
fn a_folder_in_between() {
    let mut w = usual();
    w.file(41).runs = vec![(8 * 256, 100), (8 * 256 + 110, 402)];
    let folder = w.add(50, 0, 0);
    (folder.is_folder, folder.runs) = (true, vec![(8 * 256 + 100, 10)]);
    let (known, _) = see(&w, LIVE, None);
    assert_eq!(see(&w, LIVE, Some(&known)).1, ALL);
    let mut next = w.clone();
    next.data[(8 * 256 + 105) * CLUSTER + 7] ^= 1;
    assert_eq!(see(&next, LIVE, Some(&known)).1, [4, 5, 6, 9, 12]);
    // clusters that nobody needs any more are zeros in the next image
    w.files.remove(&50);
    assert_eq!(see(&w, LIVE, Some(&known)).1, [4, 5, 6, 9, 12]);
}

/// Who writes a file is a question of what it is, and its name tells. The attribute "system" doesn't, and that of its folder least of all.
#[test]
fn who_writes_past_the_journal() {
    // the name, whether it is a file of the system, what lies beside it, and whether it is read each time
    let cases: [(&str, bool, &str, bool); 25] = [
        // the recovery environment, and fonts
        ("Winre.wim", false, "ReAgent.xml", false),
        ("arial.ttf", false, "desktop.ini", false),
        ("StaticCache.dat", true, "", true),
        // the driver of another program for backups writes to it
        ("00000001.vct", true, "00000001.vct.0001", true),
        ("driver.sys", false, "", false),
        ("setup.log", false, "setup.exe", false),
        ("catalog", false, "catalog.log3", false),
        ("PageFile.sys", false, "", true),
        ("swapfile.sys", true, "", true),
        ("hiberfil.sys", true, "", true),
        // what somebody has called it in the registry
        ("memory.sys", true, "", true),
        ("DumpStack.log.tmp", true, "", true),
        ("bootstat.dat", false, "", true),
        ("SOFTWARE", false, "software.LOG1", true),
        ("SOFTWARE", false, "SOFTWARE.LOG2", true),
        ("BCD", false, "BCD.LOG", true),
        ("BCD", false, "", true),
        // a last letter that is another one in a word of its own
        ("ΑΡΧΕΙΟΣ", false, "ΑΡΧΕΙΟΣ.LOG1", true),
        ("BCD.LOG", false, "BCD", true),
        ("settings.dat", false, "settings.dat.LOG1", true),
        ("SYSTEM.LOG1", true, "", true),
        ("SYSTEM.LOG2", true, "", true),
        ("NTUSER.DAT{1}.TM.blf", true, "", true),
        ("NTUSER.DAT{1}.TMContainer1.regtrans-ms", true, "", true),
        ("NTUSER.DAT{1}.TMContainer1.REGTRANS-MS", false, "", true),
    ];
    for (name, is_system, beside, is_read) in cases {
        let mut w = usual();
        // a folder of the system
        let folder = w.add(50, 14, 1);
        (folder.is_folder, folder.name, folder.attributes) = (true, "Folder", 0x16);
        let other = w.add(49, 16, 1);
        (other.name, other.parent) = (beside, 50);
        let file = w.file(41);
        (file.name, file.parent, file.attributes) = (name, 50, if is_system { 0x26 } else { 0x20 });
        let (known, _) = see(&w, LIVE, None);
        let taken = see(&w, LIVE, Some(&known)).1;
        assert_eq!([8, 9].map(|m| taken.contains(&m)), [!is_read; 2], "{name} beside {beside:?}: {taken:?}");
        // and what is taken over is read as soon as the journal has anything to say about it
        w.write(41);
        w.note(41, START + 3 * HOUR, OVERWRITE | CLOSE);
        let taken = see(&w, LIVE, Some(&known)).1;
        assert_eq!([8, 9].map(|m| taken.contains(&m)), [false; 2], "{name}, after a change: {taken:?}");
    }
    // in another folder it says nothing
    let mut w = usual();
    let folder = w.add(50, 14, 1);
    (folder.is_folder, folder.name) = (true, "Folder");
    let other = w.add(49, 16, 1);
    (other.name, other.parent) = ("SOFTWARE.LOG1", 50);
    w.file(41).name = "SOFTWARE";
    let (known, _) = see(&w, LIVE, None);
    assert!(see(&w, LIVE, Some(&known)).1.contains(&8));
}

/// A file or a folder can have several names, and they can stand in another entry of the table than the rest. Whatever one of them says goes for the file.
#[test]
fn every_name_counts() {
    type Setting = fn(&mut World);
    let cases: [(&str, Setting); 3] = [
        ("another name in the folder of NTFS", |w| w.file(41).links = vec![("other", EXTEND)]),
        ("another name of a file that Windows writes to itself", |w| w.file(41).links = vec![("bootstat.dat", 50)]),
        ("in a folder whose name has no room in its entry", |w| {
            let folder = w.add(49, 16, 1);
            (folder.is_folder, folder.parent, folder.apart, folder.is_name_apart) = (true, 48, Some(46), true);
            let folder = w.add(48, 18, 1);
            (folder.is_folder, folder.name) = (true, "System Volume Information");
            w.file(41).parent = 49;
        }),
    ];
    for (what, setting) in cases {
        let mut w = usual();
        let folder = w.add(50, 14, 1);
        (folder.is_folder, folder.name) = (true, "Folder");
        let (known, _) = see(&w, LIVE, None);
        assert!(see(&w, LIVE, Some(&known)).1.contains(&8), "{what}");
        setting(&mut w);
        let (known, _) = see(&w, LIVE, None);
        let taken = see(&w, LIVE, Some(&known)).1;
        assert!(!taken.contains(&8) && taken.contains(&4), "{what}: {taken:?}");
    }
}

/// Windows writes the old contents for a shadow copy into a file while somebody reads that copy. If there is only a little of it in a megabyte, that isn't taken over either, even if it looks the same.
#[test]
fn a_little_of_a_shadow_copy() {
    let mut w = usual();
    w.file(41).runs = vec![(8 * 256, 100), (8 * 256 + 110, 402)];
    let folder = w.add(50, 14, 1);
    (folder.is_folder, folder.name) = (true, "System Volume Information");
    let (kept, runs) = (w.add(49, 0, 0), vec![(8 * 256 + 100, 10)]);
    (kept.parent, kept.runs) = (50, runs);
    let (known, _) = see(&w, LIVE, None);
    assert_eq!(see(&w, LIVE, Some(&known)).1, [4, 5, 6, 9, 12]);
}

/// A disk on which one place changes after the first look at it.
struct Moving {
    disk: Bytes,
    place: Range<u64>,
    looks: AtomicI64,
    /// What is there from the second look on. None: the same as before.
    then: Option<u8>,
}
impl Disk for Moving {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn sector(&self) -> u32 {
        512
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        self.disk.read(at, to)?;
        let (from, end) = (self.place.start.max(at), self.place.end.min(at + to.len() as u64));
        if from < end {
            let byte = self.then.filter(|_| self.looks.fetch_add(1, Relaxed) > 0).unwrap_or(0);
            to[(from - at) as usize..(end - at) as usize].fill(byte);
        }
        Ok(())
    }
    fn path(&self) -> &Path {
        Path::new("X:")
    }
}
/// That's how the first mistake was made with a real Windows: what somebody looked at was the same as in the version before, and what came into the archive a minute later was not.
#[test]
fn what_changes_after_the_first_look() {
    let folder = std::env::temp_dir().join(format!("furl-moving-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let stop = StopToken::new();
    let options = CreateOptions { read_all: true, ..Default::default() };
    let mut w = usual();
    let file = w.add(50, 0, 0);
    (file.attributes, file.runs) = (0x24, vec![(14 * 256 + 232, 24)]);
    let place = (14 * 256 + 232) * CLUSTER as u64..15 * MB;
    let make = |archive: &Path, then: Option<u8>, since: Since<'_>| {
        let open = |_: &Path| {
            let (disk, looks) = (Bytes(w.bytes(), 512), AtomicI64::new(0));
            let disk = Arc::new(Moving { disk, place: place.clone(), looks, then });
            let (image, about) =
                Image::of_all(disk, true, true, Some(LIVE.into())).map_err(|e| e.into_error(Path::new("X:")))?;
            Ok((image, ImageInfo { name: "X.vhdx".into(), ..about }))
        };
        images_since(archive, &["X:".into()], &open, since, &options, None, &stop).unwrap().2
    };
    // if nothing changes, that megabyte is taken over like the others
    let still = folder.join("still.furl");
    let first = make(&still, None, Since::Nothing);
    let second = make(&still, None, Since::Before(&first.bytes));
    assert_eq!(second.unread, 7 * MB);
    // it only changes now, and then the version before had what was there at the first look
    let third = make(&still, Some(9), Since::Check(&second.bytes));
    assert_eq!((third.checked, third.missed), (6 * MB, 0));
    assert_eq!(make(&still, None, Since::Before(&third.bytes)).unread, 6 * MB);

    let moving = folder.join("moving.furl");
    let first = make(&moving, Some(1), Since::Nothing);
    let second = make(&moving, Some(2), Since::Before(&first.bytes));
    assert_eq!(second.unread, 6 * MB, "it looked the same");
    let third = make(&moving, Some(3), Since::Check(&second.bytes));
    assert_eq!((third.checked, third.missed, third.missed_at.len()), (6 * MB, 0, 0));
    // the place is named if something has changed without a sign after all
    w.write(42);
    let wrong = make_again(&moving, &w, Since::Check(&third.bytes), &options);
    assert_eq!((wrong.missed, wrong.missed_at.len()), (MB, 1));
    assert!(wrong.missed_at[0].starts_with("X.vhdx, megabyte 13: \\file (file 42, "), "{:?}", wrong.missed_at);
    std::fs::remove_dir_all(&folder).unwrap();
}
fn make_again(archive: &Path, w: &World, since: Since<'_>, options: &CreateOptions) -> Known {
    let open = |_: &Path| {
        let (image, about) =
            Image::of_all(Arc::new(Bytes(w.bytes(), 512)), true, true, Some(LIVE.into())).ok().unwrap();
        Ok((image, ImageInfo { name: "X.vhdx".into(), ..about }))
    };
    images_since(archive, &["X:".into()], &open, since, options, None, &StopToken::new()).unwrap().2
}

/// What was certain stays certain as long as nothing happens to it, also when its entry has long gone from the journal. What wasn't doesn't become so by itself.
#[test]
fn from_version_to_version() {
    let mut w = usual();
    w.note(41, START + 2 * HOUR, OVERWRITE);
    let (mut known, _) = see(&w, LIVE, None);
    for _ in 0..3 {
        // so much has gone that only the last version can know of it
        w.first = w.entries.len();
        (0..6).for_each(|_| w.note(63, START + 2 * HOUR, OVERWRITE | CLOSE));
        let taken;
        (known, taken) = see(&w, LIVE, Some(&known));
        assert_eq!(taken, [4, 5, 6, 12], "41 was open all the time");
    }
}

/// A copy that Windows gives up after so many looks at it, for example because there is no room for it any more.
struct Gone {
    disk: Bytes,
    left: AtomicI64,
}
impl Disk for Gone {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn sector(&self) -> u32 {
        512
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        if self.left.fetch_sub(1, Relaxed) <= 0 {
            return Err(Error { os_code: 3, ..Error::new(Errc::NotFound, "", self.path()) });
        }
        self.disk.read(at, to)
    }
    fn path(&self) -> &Path {
        Path::new("X:")
    }
}
/// Whenever that happens, there is an error and no new version, and the next backup goes on from the one before.
#[test]
fn a_copy_that_goes_away() {
    let folder = std::env::temp_dir().join(format!("furl-gone-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (archive, stop) = (folder.join("a.furl"), StopToken::new());
    let options = CreateOptions { read_all: true, ..Default::default() };
    let make = |w: &World, since: Since<'_>, most: i64| {
        let disk = Arc::new(Gone { disk: Bytes(w.bytes(), 512), left: AtomicI64::new(most) });
        let open = |_: &Path| {
            let (image, about) = Image::of_all(disk.clone(), true, true, Some(LIVE.into()))
                .map_err(|e| e.into_error(Path::new("X:")))?;
            Ok((image, ImageInfo { name: "X.vhdx".into(), ..about }))
        };
        let r = images_since(&archive, &["X:".into()], &open, since, &options, None, &stop);
        (r.map(|r| r.2), disk.left.load(Relaxed))
    };
    const MANY: i64 = 1 << 40;
    let mut w = usual();
    let known = make(&w, Since::Nothing, MANY).0.unwrap();
    w.write(41);
    w.note(41, START + 2 * HOUR, OVERWRITE | CLOSE);
    let before = std::fs::read(&archive).unwrap();
    let (right, left) = make(&w, Since::Before(&known.bytes), MANY);
    assert_eq!(right.unwrap().unread, 4 << 20);
    let all = MANY - left;
    assert!(all > 10, "{all} looks");
    for since in [Since::Before(&known.bytes), Since::Check(&known.bytes), Since::Nothing] {
        for most in 0..all {
            std::fs::write(&archive, &before).unwrap();
            let (r, left) = make(&w, since, most);
            // a few more or less, as several threads look
            assert_eq!(r.is_err(), left < 0, "{most} of {all} looks: {r:?}");
            if let Err(e) = r {
                assert_eq!((e.code, e.os_code), (Errc::NotFound, 3), "{most} of {all} looks: {e:?}");
                assert!(
                    std::fs::read(&archive).unwrap() == before,
                    "{most} of {all} looks: the archive is another one"
                );
            }
        }
    }
    std::fs::write(&archive, &before).unwrap();
    assert_eq!(make(&w, Since::Before(&known.bytes), MANY).0.unwrap().unread, 4 << 20);
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Somebody has deleted the newest version, or the whole archive. What is known was about that one, so nothing is taken over, although it's all true for the drive: the version that is the newest now has an older state of it.
#[test]
fn a_version_that_was_deleted() {
    let folder = std::env::temp_dir().join(format!("furl-deleted-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (archive, stop) = (folder.join("a.furl"), StopToken::new());
    let options = CreateOptions { read_all: true, ..Default::default() };
    let make = |archive: &Path, w: &World, since: Since<'_>| {
        let open = |_: &Path| {
            let (image, about) = Image::of_all(Arc::new(Bytes(w.bytes(), 512)), true, true, Some(LIVE.into()))
                .map_err(|e| e.into_error(Path::new("X:")))?;
            Ok((image, ImageInfo { name: "X.vhdx".into(), ..about }))
        };
        images_since(archive, &["X:".into()], &open, since, &options, None, &stop).unwrap().2
    };
    let mut w = usual();
    let first = make(&archive, &w, Since::Nothing);
    // In front of the blocks are numbers that are new each time, and so they are in the partition tables around the volume: the first megabyte and the last one.
    let front = read(&first.bytes).remove(0);
    let front = (front.leaves.len() - front.blocks.len()) << 20;
    let newest = |archive: &Path| {
        let to = folder.join("out");
        crate::open(archive, "", &stop).unwrap().extract(&[], &to, &Default::default(), None, &stop).unwrap();
        let bytes = std::fs::read(to.join("X.vhdx")).unwrap();
        std::fs::remove_dir_all(&to).unwrap();
        assert!(front > 0 && bytes.len() > front + (4 << 20));
        bytes[front + (1 << 20)..bytes.len() - (1 << 20)].to_vec()
    };
    w.write(41);
    w.note(41, START + 2 * HOUR, OVERWRITE | CLOSE);
    let second = make(&archive, &w, Since::Before(&first.bytes));
    assert!(second.unread > 0, "otherwise this says nothing");
    let right = newest(&archive);
    let both = std::fs::read(&archive).unwrap();
    crate::forget(&archive, &[2], &options, None, &stop).unwrap();
    assert!(newest(&archive) != right);
    assert_eq!(make(&archive, &w, Since::Before(&second.bytes)).unread, 0);
    assert!(newest(&archive) == right, "the next one has what is on the drive now");
    // the one before it has gone, and nobody notices anything
    std::fs::write(&archive, &both).unwrap();
    crate::forget(&archive, &[1], &options, None, &stop).unwrap();
    assert!(make(&archive, &w, Since::Before(&second.bytes)).unread > 0 && newest(&archive) == right);
    std::fs::remove_file(&archive).unwrap();
    assert_eq!(make(&archive, &w, Since::Before(&second.bytes)).unread, 0);
    assert!(newest(&archive) == right, "nor from another archive");
    std::fs::remove_dir_all(&folder).unwrap();
}

/// A disk that can't read one of its places.
struct Bad(Bytes, u64);
impl Disk for Bad {
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn sector(&self) -> u32 {
        512
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        if at <= self.1 && self.1 < at + to.len() as u64 {
            let os_code = if cfg!(windows) { 23 } else { 5 };
            return Err(Error { os_code, ..Error::new(Errc::Io, "", self.path()) });
        }
        self.0.read(at, to)
    }
    fn path(&self) -> &Path {
        Path::new("Y:")
    }
}
/// A bad place on one drive is no reason to go without the others. But if a copy has gone, all of it has to be done once more.
#[test]
fn one_of_two_drives() {
    let folder = std::env::temp_dir().join(format!("furl-two-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (archive, stop) = (folder.join("a.furl"), StopToken::new());
    let options = CreateOptions { read_all: true, ..Default::default() };
    // `bad`: a place on Y:
    let make = |drives: &[&str], w: &World, bad: Option<u64>, is_gone: bool, since: Since<'_>| {
        let open = |drive: &Path| {
            let bytes = Bytes(w.bytes(), 512);
            let disk: Arc<dyn Disk> = match drive.to_str() {
                Some("Y:") if is_gone => Arc::new(Gone { disk: bytes, left: AtomicI64::new(12) }),
                Some("Y:") => Arc::new(Bad(bytes, bad.unwrap_or(u64::MAX))),
                _ => Arc::new(bytes),
            };
            let (image, about) = Image::of_all(disk, true, true, Some(LIVE.into())).map_err(|e| e.into_error(drive))?;
            let name = format!("Disk with {}.vhdx", &drive.to_str().unwrap()[..1]);
            Ok((image, ImageInfo { name, ..about }))
        };
        let drives: Vec<_> = drives.iter().map(Into::into).collect();
        images_since(&archive, &drives, &open, since, &options, None, &stop)
    };
    let image = |number: u32, name: &str| {
        let a = open_version(&archive, "", number, &stop).unwrap();
        let i = a.entries().iter().position(|e| e.path == name).unwrap();
        a.read(i as u32, u64::MAX).unwrap()
    };
    let both = ["X:", "Y:"];
    let mut w = usual();
    let (_, _, first) = make(&both, &w, None, false, Since::Nothing).unwrap();
    w.write(41);
    w.note(41, START + 2 * HOUR, OVERWRITE | CLOSE);
    w.note(63, START + 3 * HOUR, OVERWRITE | CLOSE);
    let before = std::fs::read(&archive).unwrap();
    // in file 41, which is read, and in the journal, which is looked at before
    for bad in [8 * MB + 5000, PLACES[3].0 * CLUSTER as u64 + 70] {
        std::fs::write(&archive, &before).unwrap();
        let (stats, _, second) = make(&both, &w, Some(bad), false, Since::Before(&first.bytes)).unwrap();
        assert!(stats.version.unwrap().number == 2 && stats.stale.is_some(), "no old version may go now");
        assert_eq!(stats.skipped.iter().map(|x| x.path.to_str().unwrap()).collect::<Vec<_>>(), ["Y:"]);
        assert!(image(2, "Disk with X.vhdx") != image(1, "Disk with X.vhdx"));
        assert!(image(2, "Disk with Y.vhdx") == image(1, "Disk with Y.vhdx"), "as it was before");
        // only of one of them anything is known
        assert_eq!(read(&second.bytes).iter().map(|x| &x.name[..]).collect::<Vec<_>>(), ["Disk with X.vhdx"]);
        let (stats, _, third) = make(&both, &w, None, false, Since::Before(&second.bytes)).unwrap();
        assert!(stats.skipped.is_empty() && third.unread == 6 * MB && read(&third.bytes).len() == 2);
        // all of these files: behind them is only the end of the disk
        let files =
            |name: &str| image(3, name).iter().rev().skip(MB as usize).take(6 << 20).copied().collect::<Vec<_>>();
        assert!(files("Disk with X.vhdx") == files("Disk with Y.vhdx"));

        std::fs::write(&archive, &before).unwrap();
        let e = make(&["Y:"], &w, Some(bad), false, Since::Before(&first.bytes)).unwrap_err();
        assert!(e.to_string().starts_with("The disk with Y: can't be read completely"), "{e:?}");
        assert!(std::fs::read(&archive).unwrap() == before);
    }
    let e = make(&both, &w, None, true, Since::Before(&first.bytes)).unwrap_err();
    assert!((e.code, e.os_code) == (Errc::NotFound, 3) && std::fs::read(&archive).unwrap() == before, "{e:?}");
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Random work on a drive over many rounds. Each time there are two images, a quick one and one for which everything was read, and they have the same contents.
#[test]
fn quick_and_in_full() {
    let folder = std::env::temp_dir().join(format!("furl-since-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (stop, options) = (StopToken::new(), CreateOptions { read_all: true, ..Default::default() });
    let source = [folder.join("drive.img")];
    let (quick, full, other) = (folder.join("quick.furl"), folder.join("full.furl"), folder.join("other.furl"));
    let make =
        |archive: &Path, since: Since<'_>| image_since(archive, &source, since, &[], &options, None, &stop).unwrap().2;
    // the volume, without what is in front of it and behind it: there are random numbers in there that name the virtual disk
    let contents = |archive: &Path, number: u32| {
        let a = open_version(archive, "", number, &stop).unwrap();
        let all = a.read(0, u64::MAX).unwrap();
        let front = Image::open(&source[0], None).ok().unwrap().0.head.len() + (1 << 20);
        all[front..all.len() - (1 << 20)].to_vec()
    };
    let mut seed = 5u64;
    let mut any = |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    let (mut w, mut known, mut unread, mut there) = (usual(), Vec::new(), 0, Vec::new());
    let mut touched = Vec::new();
    for round in 1..=25u32 {
        std::fs::write(&source[0], w.bytes()).unwrap();
        let now = make(&quick, if round == 1 { Since::Nothing } else { Since::Before(&known) });
        assert_eq!(make(&full, Since::Nothing).unread, 0);
        let (a, b) = (contents(&quick, round), contents(&full, round));
        assert!(a.len() > 5 << 20 && a == b, "round {round}");
        there.push(round);
        if round % 5 == 0 {
            // only the newest version stays, and the next one still knows it
            there.pop();
            forget(&quick, &std::mem::replace(&mut there, vec![round]), &options, None, &stop).unwrap();
            assert!(contents(&quick, round) == a, "round {round}, without the ones before");
        }
        if round == 12 {
            std::fs::copy(&quick, &other).unwrap();
            let same = make(&other, Since::Check(&now.bytes));
            assert!(same.checked >= 6 << 20 && (same.missed, same.unread) == (0, 0), "{same:?}");
            // somebody writes past everything, and only reading all of it finds that
            w.write(42);
            std::fs::write(&source[0], w.bytes()).unwrap();
            std::fs::copy(&quick, &other).unwrap();
            assert_eq!(make(&other, Since::Check(&now.bytes)).missed, 1 << 20);
            w.write(42);
        }
        // all files to which nothing has happened, and nothing else
        let same = w.files.iter().filter(|(n, _)| round != 1 && !touched.contains(*n));
        let right: u64 = same.map(|(_, f)| f.runs[0].1 * CLUSTER as u64).sum();
        assert_eq!(now.unread, right, "round {round}, after changes to {touched:?}");
        touched.clear();
        unread += now.unread;
        known = now.bytes;

        let time = START + u64::from(round) * HOUR;
        for _ in 0..1 + any(3) {
            let file = [40, 41, 42][any(3) as usize];
            match any(6) {
                0..3 => {
                    w.write(file);
                    w.note(file, time, OVERWRITE | CLOSE);
                    touched.push(file);
                }
                3 => {
                    // to another place, with all that is in it
                    let (from, count) = w.files[&file].runs[0];
                    let to = (15 + any(12)) * 256;
                    let is_beside = |f: &Made| f.runs.iter().all(|r| r.0 + r.1 <= to || to + count <= r.0);
                    if w.files.values().all(is_beside) {
                        let (from, size) = (from as usize * CLUSTER, count as usize * CLUSTER);
                        w.data.copy_within(from..from + size, to as usize * CLUSTER);
                        w.file(file).runs[0].0 = to;
                        touched.push(file);
                    }
                }
                4 => w.file(file).seen += 1,
                _ => w.note(63, time, OVERWRITE | CLOSE),
            }
        }
        // the next copy isn't made right away
        w.note(63, time + HOUR / 2, OVERWRITE | CLOSE);
    }
    assert!(unread > 50 << 20, "{} MB were not read in all rounds, so this says little", unread >> 20);
    // without a journal everything is read, and nobody is told anything else
    w.journal = None;
    std::fs::write(&source[0], w.bytes()).unwrap();
    for _ in 0..2 {
        let now = make(&quick, Since::Before(&known));
        assert_eq!((now.unread, now.checked), (0, 0));
        assert_eq!(make(&quick, Since::Check(&now.bytes)).checked, 0);
        known = now.bytes;
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

/// What has changed in some megabytes is compared with what was there before. They have another place in the image now, and each of them knows where that was. And what was damaged in the archive since then is read from the drive, although nothing has changed there.
#[test]
fn a_few_bytes_further_behind() {
    let folder = std::env::temp_dir().join(format!("furl-since-few-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (stop, source) = (StopToken::new(), [folder.join("drive.img")]);
    let make = |archive: &Path, since: Since<'_>, threads| {
        let options = CreateOptions { read_all: true, threads, ..Default::default() };
        let (stats, _, known) = image_since(archive, &source, since, &[], &options, None, &stop).unwrap();
        (stats.version.unwrap().added, stats.skipped.len(), known)
    };
    // where the files lie, behind a megabyte of the virtual disk and one in front of the volume
    let contents = |archive: &Path, w: &World| {
        let all = open_version(archive, "", 2, &stop).unwrap().read(0, u64::MAX).unwrap();
        let is_there = |at: usize| all.windows(1 << 20).step_by(4096).any(|x| x == &w.data[at << 20..(at + 1) << 20]);
        ALL.iter().all(|at| is_there(*at as usize))
    };
    let mut w = usual();
    std::fs::write(&source[0], w.bytes()).unwrap();
    let first = folder.join("first.furl");
    let known = make(&first, Since::Nothing, 2).2.bytes;

    // three megabytes more in front of it, with nothing in them
    for (number, at, count) in [(43, 2, 2), (44, 7, 1)] {
        w.add(number, at, count);
        w.data[(at as usize) << 20..((at + count) as usize) << 20].fill(0);
    }
    // so often that no large piece stays as it was
    (4 << 20..7 << 20).step_by(16 << 10).for_each(|at| w.data[at] ^= 1);
    w.note(40, START + 2 * HOUR, OVERWRITE | CLOSE);
    std::fs::write(&source[0], w.bytes()).unwrap();
    // every megabyte knows where it was, and the new ones know that they weren't there
    let (mut image, _) = Image::open(&source[0], Some(&[])).ok().unwrap();
    let old = read(&known).remove(0);
    image.goes_on_from(old.clone(), false);
    assert_eq!(image.in_place_of(1), None, "nobody has said yet what the version before has");
    let size = old.leaves.len() as u64 * MB;
    image.comes_after(size, hash_combine(&old.leaves, size));
    let (now, then) = (image.head.len() as u64 / MB, (old.leaves.len() - old.blocks.len()) as u64);
    for (i, b) in image.blocks.iter().enumerate() {
        let place = old.blocks.iter().position(|x| x == b).map(|k| then + k as u64);
        assert_eq!(image.in_place_of(now + i as u64), Some(place));
        // the volume begins at the second megabyte of the disk
        assert_eq!(place.is_none(), [3, 4, 8].contains(b), "megabyte {b}");
    }
    assert_eq!(image.in_place_of(0), Some(Some(0)));
    drop(image);

    let again = |threads| {
        let archive = folder.join(format!("{threads}.furl"));
        std::fs::copy(&first, &archive).unwrap();
        let (added, skipped, now) = make(&archive, Since::Before(&known), threads);
        assert!(contents(&archive, &w), "{threads} threads");
        assert_eq!((now.unread, skipped), (3 << 20, 0));
        added
    };
    let added = again(1);
    assert!(added < 50_000, "{added} bytes for 192");
    // random numbers name the virtual disk, and they take a few bytes more or less
    assert!([3, 8].iter().all(|n| again(*n).abs_diff(added) < 100));

    let mut bytes = std::fs::read(&first).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    let damaged = folder.join("damaged.furl");
    std::fs::write(&damaged, bytes).unwrap();
    let (_, skipped, now) = make(&damaged, Since::Before(&known), 4);
    assert!(skipped == 1 && now.unread < 3 << 20 && contents(&damaged, &w), "{skipped}, {} not read", now.unread);
    std::fs::remove_dir_all(&folder).unwrap();
}
