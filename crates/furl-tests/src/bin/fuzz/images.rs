//! Images of drives: volumes, disks and virtual disks whose tables have nonsense in them.
use std::fs;
use std::path::Path;

use furl_engine::archive::other::crc32;
use furl_engine::base::memory;
use furl_engine::image;
use furl_engine::image::vhdx::put_checksum;
use furl_engine::*;
use furl_tests::{Quietly, Rng, open_with};

use crate::damage::odd_number;
use crate::desk::Desk;
use crate::restore::Restore;
use crate::watch::{begin_case, check, count, end_case, fail, full, note, options, print_tally, run_cases};

const MB: usize = 1 << 20;
const KB: usize = 1 << 10;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Volume,
    /// With partitions of the older kind.
    Disk,
    /// With those of the newer kind.
    NewDisk,
    Virtual,
}
struct Base {
    kind: Kind,
    data: Vec<u8>,
    /// Where volumes begin.
    volumes: Vec<usize>,
}

fn number(data: &[u8], at: usize, size: usize) -> u64 {
    let mut x = [0; 8];
    x[..size].copy_from_slice(&data[at..at + size]);
    u64::from_le_bytes(x)
}
/// Another number in the place of one that is there.
fn spoil(data: &mut [u8], at: usize, rng: &mut Rng) {
    let size = *rng.pick(&[1, 2, 4, 8]);
    let at = at.min(data.len() - 8);
    let old = number(data, at, size);
    let odd = if rng.one_in(6) { rng.number() } else { odd_number(old, rng) };
    note(format!("{size} bytes at {at}: {old:#x} -> {odd:#x}"));
    data[at..at + size].copy_from_slice(&odd.to_le_bytes()[..size]);
}
/// Somewhere in what describes the volume.
fn spoil_volume(data: &mut [u8], volume: usize, rng: &mut Rng) {
    let (sector, per_cluster) = (number(data, volume + 11, 2) as usize, number(data, volume + 13, 1) as usize);
    let cluster = sector * per_cluster;
    let entry = if sector == 4096 { 4096 } else { 1024 };
    // the first sector may be spoiled already
    let table = (number(data, volume + 48, 8) as usize).saturating_mul(cluster).min(data.len()) + volume;
    match rng.below(8) {
        0 => {
            note("first sector");
            let at = *rng.pick(&[3, 11, 12, 13, 40, 44, 48, 52, 64, 68, 72, 510]);
            spoil(data, volume + at, rng);
        }
        1 => {
            // a part of the folder at the top, or of another one
            let all: Vec<usize> =
                (volume..data.len() - 4096).step_by(512).filter(|&i| &data[i..i + 4] == b"INDX").collect();
            if let Some(&at) = all.get(rng.below(all.len().max(1))) {
                note("folder");
                let inside = if rng.one_in(2) { 64 } else { 4096 };
                spoil(data, at + rng.below(inside), rng);
            }
        }
        _ => {
            let name: Vec<u8> = "pagefile.sys".encode_utf16().flat_map(u16::to_le_bytes).collect();
            let file = match rng.below(6) {
                0 => rng.below(100),
                // one of those that count: the page file, wherever its entry is
                n @ (1 | 2) => {
                    let has = |i: &usize| {
                        let e = data.get(table + i * entry..table + (i + 1) * entry);
                        e.is_some_and(|e| &e[..4] == b"FILE" && e.windows(name.len()).any(|w| w == name))
                    };
                    let there: Vec<usize> = (0..200).filter(has).collect();
                    there.get(rng.below(there.len().max(1))).map_or(0, |i| i + n - 1)
                }
                _ => *rng.pick(&[0, 5, 6]),
            };
            note(format!("file {file}"));
            let inside = if rng.one_in(2) { 64 } else { 700 };
            let at = table + file * entry + rng.below(inside);
            if at + 8 < data.len() {
                spoil(data, at, rng);
            }
        }
    }
}
impl Base {
    fn spoiled(&self, rng: &mut Rng) -> Vec<u8> {
        let mut data = self.data.clone();
        for _ in 0..1 + rng.below(3) {
            let volume = *rng.pick(&self.volumes);
            match self.kind {
                Kind::Disk if rng.one_in(2) => {
                    note("table");
                    let at = *rng.pick(&[0, 11 * MB]);
                    spoil(&mut data, at + 446 + rng.below(66), rng);
                }
                Kind::NewDisk if rng.one_in(2) => {
                    note("table");
                    let at = if rng.one_in(2) { rng.below(92) } else { 512 + rng.below(256) };
                    spoil(&mut data, 512 + at, rng);
                    if !rng.one_in(8) {
                        let all = crc32(0, &data[1024..1024 + 128 * 128]);
                        data[512 + 88..512 + 92].copy_from_slice(&all.to_le_bytes());
                        data[528..532].fill(0);
                        let head = crc32(0, &data[512..512 + 92]);
                        data[528..532].copy_from_slice(&head.to_le_bytes());
                    }
                }
                Kind::Virtual if !rng.one_in(4) => {
                    note("virtual disk");
                    let places = [64 * KB, 128 * KB, 192 * KB, 256 * KB, 2 * MB, 2 * MB + 64 * KB, 3 * MB, 3 * MB];
                    let at = *rng.pick(&places);
                    spoil(&mut data, at + rng.below(200), rng);
                    for (at, size) in [(64, 4), (128, 4), (192, 64), (256, 64)] {
                        put_checksum(&mut data[at * KB..(at + size) * KB]);
                    }
                }
                _ => spoil_volume(&mut data, volume, rng),
            }
        }
        if rng.one_in(30) {
            data.truncate(rng.below(data.len()));
            note(format!("only {} bytes", data.len()));
        }
        data
    }
}

/// An error that says what is wrong with the disk.
fn judge<T>(what: &str, r: &Result<T>) {
    count(format!("{what} {}", if r.is_ok() { "succeeds" } else { "fails" }));
    match r {
        Ok(_) => note("ok"),
        Err(e) => {
            note(e);
            check(matches!(e.code, Errc::Corrupt | Errc::Unsupported), format!("{what} fails with {}", full(e)));
        }
    }
}

pub fn run(seconds: f64) {
    let desk = Desk::new();
    let frozen = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/images/volumes.furl");
    let a = open_with(Path::new(frozen), "").expect("the volumes of the tests");
    let read = |name: &str| {
        let i = a.entries().iter().position(|e| e.path == name).unwrap();
        a.read(i as u32, u64::MAX).unwrap()
    };
    let (small, large) = (read("small clusters.img"), read("large sectors.img"));
    let source = desk.more.join("disk.img");
    fs::create_dir_all(&desk.more).unwrap();
    let all_of = |data: &[u8]| {
        fs::write(&source, data).unwrap();
        let (made, _) = image::open(&source).expect("a good disk");
        let mut all = vec![0; made.size() as usize];
        assert_eq!(made.read_at(0, &mut all).unwrap(), all.len());
        all
    };
    let mut disk = vec![0; 24 * MB];
    for (table, i, kind, from, size) in
        [(0, 0, 7, MB, small.len()), (0, 1, 0x0F, 11 * MB, 10 * MB), (11 * MB, 0, 7, MB, small.len())]
    {
        let e = &mut disk[table + 446 + 16 * i..][..16];
        e[4] = kind;
        e[8..12].copy_from_slice(&((from / 512) as u32).to_le_bytes());
        e[12..].copy_from_slice(&((size / 512) as u32).to_le_bytes());
        disk[table + 510..table + 512].copy_from_slice(&[0x55, 0xAA]);
    }
    disk[MB..MB + small.len()].copy_from_slice(&small);
    disk[12 * MB..12 * MB + small.len()].copy_from_slice(&small);
    // the blocks of a virtual disk that has one volume are in order, so its beginning is that of a disk
    let made = all_of(&small);
    let head = made.windows(8).position(|w| w == b"EFI PART").unwrap() - 512;
    let new_disk = made[head..].to_vec();
    let bases = [
        Base { kind: Kind::Volume, data: small, volumes: vec![0] },
        Base { kind: Kind::Volume, data: large, volumes: vec![0] },
        Base { kind: Kind::Disk, data: disk, volumes: vec![MB, 12 * MB] },
        Base { kind: Kind::NewDisk, data: new_disk, volumes: vec![MB] },
        Base { kind: Kind::Virtual, volumes: vec![head + MB], data: made },
    ];
    let restore = Restore::new();
    run_cases("images", seconds, |rng| {
        if rng.one_in(2) {
            return restore.case(&desk, rng);
        }
        let k = rng.below(bases.len());
        note(format!("disk {k}"));
        fs::write(&source, bases[k].spoiled(rng)).unwrap();
        memory::trim();
        begin_case();
        let r = image::open(&source);
        judge("image", &r);
        if let Ok((made, _)) = r {
            // read in any order it is always the same
            let size = made.size() as usize;
            if check(size < 80 * MB, format!("an image of {size} bytes")) {
                let mut all = vec![0; size];
                let r = made.read_at(0, &mut all);
                judge("read", &r);
                for _ in 0..if r.is_ok() { 6 } else { 0 } {
                    let (at, n) = (rng.below(size), rng.below(3 * MB));
                    let mut part = vec![1; n];
                    let there = made.read_at(at as u64, &mut part).unwrap_or(usize::MAX);
                    let same = there == n.min(size - at) && part[..there] == all[at..at + there];
                    check(same, format!("{n} bytes at {at} are not the same"));
                }
            }
            drop(made);
            if rng.one_in(6) || options().one.is_some() {
                let r = image(
                    &desk.archive,
                    std::slice::from_ref(&source),
                    &CreateOptions::default(),
                    NO_PROGRESS,
                    &StopToken::new(),
                );
                judge("archive", &r);
                if r.is_ok()
                    && let Err(e) = open_with(&desk.archive, "").and_then(|a| a.check())
                {
                    fail(format!("the archive with the image cannot be read: {}", full(&e)));
                }
                let _ = fs::remove_file(&desk.archive);
            }
        }
        end_case();
    });
    print_tally();
}
