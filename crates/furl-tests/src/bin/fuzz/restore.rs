//! Volumes with nonsense in them that somebody wants to have on a drive of another size. Either Furl says no, or everything is there afterwards that was there before. That says `furl_tests::ntfs`, which reads them without the help of the engine.
use std::fs;
use std::path::Path;

use furl_engine::*;
use furl_tests::ntfs::Volume;
use furl_tests::{Rng, open_with};

use crate::damage::odd_number;
use crate::desk::Desk;
use crate::watch::{begin_case, check, count, end_case, fail, full, note};

const MB: u64 = 1 << 20;

/// What Windows has made, and what Linux has made.
pub fn volumes() -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    for name in ["windows.furl", "volumes.furl"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/images").join(name);
        let a = open_with(&path, "").expect("the volumes of the tests");
        let images = a.entries().iter().enumerate().filter(|(_, e)| e.path.ends_with(".img"));
        all.extend(images.map(|(i, _)| a.read(i as u32, u64::MAX).unwrap()));
    }
    all
}

/// Another number in the place of one that is there.
fn spoil(data: &mut [u8], at: usize, rng: &mut Rng) {
    let size = *rng.pick(&[1, 2, 4, 8]);
    let at = at.min(data.len() - 8);
    let mut old = [0; 8];
    old[..size].copy_from_slice(&data[at..at + size]);
    let old = u64::from_le_bytes(old);
    let odd = odd_number(old, rng);
    note(format!("{size} bytes at {at}: {old:#x} -> {odd:#x}"));
    data[at..at + size].copy_from_slice(&odd.to_le_bytes()[..size]);
}
/// Where things lie on a volume that is in order.
struct Places {
    records: Vec<u64>,
    map: (usize, usize),
    log: Vec<usize>,
}
fn places(volume: &[u8]) -> Places {
    let v = Volume::open(volume).expect("a good volume");
    let place = |file: usize, at: u64| v.place(v.runs_of(file, ""), at).unwrap();
    // the pages of the log that say something, the last entry among them
    let pages = v.runs_of(2, "").iter().map(|r| r.count).sum::<u64>() * v.cluster / 4096;
    let log = (0..pages).map(|i| place(2, i * 4096)).filter(|&at| volume[at..at + 4] != [0xFF; 4]).collect();
    Places {
        records: v.records.iter().filter(|r| r.is_used).map(|r| r.number).collect(),
        map: (place(6, 0), v.clusters as usize / 8),
        log,
    }
}
/// One of the things that say where something is.
fn change(volume: &mut [u8], places: &Places, rng: &mut Rng) {
    match rng.below(9) {
        0 => {
            note("first sector");
            let at = *rng.pick(&[11, 13, 40, 48, 56, 64, 68, 0x1E00, 0x1E30]);
            spoil(volume, at, rng);
        }
        1 => {
            let at = places.map.0 + rng.below(places.map.1);
            note(format!("the map, {:#x}", volume[at]));
            volume[at] ^= 1 << rng.below(8);
        }
        2 if !places.log.is_empty() => {
            note("log");
            let page = *rng.pick(&places.log);
            let at = page + if rng.one_in(2) { rng.below(128) } else { rng.below(4096) };
            spoil(volume, at, rng);
        }
        _ => {
            // records of the volume itself count as much as those of all files together
            let own = rng.one_in(3);
            let number_of = if own { rng.below(12) as u64 } else { *rng.pick(&places.records) };
            note(format!("record {number_of}"));
            // nothing happens if somebody has been here before, and nobody can read it any more
            Volume::change_record(volume, number_of, |r| {
                let used = u32::from_le_bytes(r[24..28].try_into().unwrap()) as usize;
                // not where the ends of sectors stand, or nobody reads it at all
                let at = if rng.one_in(4) { 8 + rng.below(56) } else { 48 + rng.below(used.clamp(64, r.len()) - 48) };
                spoil(r, at, rng);
            });
        }
    }
}

pub struct Restore {
    volumes: Vec<(Vec<u8>, Places)>,
}
impl Restore {
    pub fn new() -> Self {
        Self { volumes: volumes().into_iter().map(|v| (places(&v), v)).map(|(p, v)| (v, p)).collect() }
    }
    pub fn case(&self, desk: &Desk, rng: &mut Rng) {
        // the smaller ones are there several times while a large one is written once
        let small: Vec<usize> = (0..self.volumes.len()).filter(|&k| self.volumes[k].0.len() < 30 << 20).collect();
        let k = if rng.one_in(6) { rng.below(self.volumes.len()) } else { *rng.pick(&small) };
        note(format!("restore volume {k}"));
        let (volume, places) = &self.volumes[k];
        let mut volume = volume.clone();
        let changes = rng.below(4);
        (0..changes).for_each(|_| change(&mut volume, places, rng));
        let (image, to) = (desk.more.join("volume.img"), desk.more.join("new.img"));
        fs::write(&image, &volume).unwrap();
        // between nothing at all and twice as much, and now and then the same
        let same = volume.len() as u64 / MB + 2;
        let size = if rng.one_in(8) { same } else { 3 + rng.below(2 * same as usize) as u64 } * MB;
        note(format!("{size} bytes"));
        begin_case();
        let options = RestoreOptions { size: Some(size), free: Some(0), replace: true, ..Default::default() };
        let r = restore(&image, &to, &options, NO_PROGRESS, &StopToken::new());
        end_case();
        count(format!("restore {}", if r.is_ok() { "succeeds" } else { "fails" }));
        match r {
            Err(e) => {
                note(&e);
                check(matches!(e.code, Errc::Corrupt | Errc::Unsupported), format!("restore fails with {}", full(&e)));
                check(!to.exists(), "there is a file although it did not work");
                check(changes != 0 || size < same * MB, format!("a good volume cannot be restored: {}", full(&e)));
            }
            Ok(info) => {
                let new = fs::read(&to).unwrap();
                check(new.len() as u64 == size && info.size == size, format!("it has {} bytes", new.len()));
                if let Err(e) = compare(&volume, &new, &info) {
                    fail(e);
                }
                let _ = fs::remove_file(&to);
            }
        }
    }
}
/// What is on the new disk, if its volume has another size.
fn compare(old: &[u8], new: &[u8], info: &RestoreInfo) -> std::result::Result<(), String> {
    let [p] = &info.partitions[..] else { return Ok(()) }; // not taken for a volume
    let there = &new[MB as usize..][..p.size as usize];
    if p.size == p.size_before {
        return Ok(());
    }
    let said = |what: &str, e: String| format!("{what}: {e}");
    // the partition around it has whole megabytes, and the volume may end before
    let old = Volume::open(old).map_err(|e| said("what nobody can read has got another size", e))?;
    old.owners().map_err(|e| said("what is damaged has got another size", e))?;
    let new = Volume::open(there).map_err(|e| said("nobody can read the new volume", e))?;
    new.check().map_err(|e| said("the new volume is not in order", e))?;
    old.compare(&new).map_err(|e| said("the new volume has something else in it", e))?;
    Ok(())
}
