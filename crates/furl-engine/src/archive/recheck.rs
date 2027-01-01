//! Whether an archive is still what was written: every block is read and compared with its checksum. Nothing is unpacked, so that takes little more than reading the file.
//!
//! That finds whatever has changed on the disk since, and nothing else. Whether files really come out of the archive as they went in only `Archive::test` can say.
//!
//! Whoever is interrupted can go on later. Each group has a number (`number_of`), and whoever has read one already passes it over. A group that `forget` has moved has another number, as it was copied and the copy may be bad. New versions bring groups of
//! their own. So a round is over when all groups have been read where they lie now.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::container::Container;
use super::contents::{Nowhere, Request};
use super::decode::Ranges;
use super::group::Job;
use super::index::{Group, Item, group_at};
use super::progress::{Status, reporting};
use super::read::decode_items;
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{Pool, attempt};
use crate::base::{Fault, Res};
use crate::*;

/// Groups that somebody has read, by their numbers, and whether all of their blocks were good.
pub type KnownGroups = BTreeMap<u64, bool>;

/// What has come of a round that is over.
#[derive(Default, Debug)]
pub struct Rechecked {
    /// Files that are lost, and why.
    pub damaged: Vec<Skipped>,
    /// What is wrong with the archive itself, in words for people. Otherwise empty.
    pub flaw: String,
    /// Of the blocks, in bytes, and how much of that was read this time.
    pub size: u64,
    pub read: u64,
    /// Groups in which something is damaged. If no file is lost, nobody needs what it was.
    pub bad: usize,
}

/// From where it lies and what it should have there.
fn number_of(g: &Group) -> u64 {
    let mut all = Vec::new();
    let mut add = |x: u64| all.add_each(x.to_le_bytes());
    [g.start, g.at, g.size].into_iter().for_each(&mut add);
    g.cuts.iter().for_each(|&(from, at)| [from, at].into_iter().for_each(&mut add));
    g.blocks.iter().for_each(|b| [b.at, b.size.into(), b.check.into()].into_iter().for_each(&mut add));
    hash_leaf(&all, 0)
}

/// Reads all groups of one of Furl's own archives without a password that aren't `known`. `done` hears of each one right after it was read, so whoever keeps that can go on there after an error, also after `Errc::Cancelled`.
pub fn recheck(
    archive: &Path, known: &KnownGroups, done: &mut dyn FnMut(u64, bool), progress: Option<ProgressFn<'_>>,
    stop: &StopToken,
) -> Result<Rechecked> {
    let status = Status::new(Phase::Testing, stop);
    let work = || attempt(|| heap::lay_in().and_then(|()| look_at_all(archive, known, done, &status, stop)));
    reporting(&status, progress, work).map_err(|e| e.into_error(archive))
}
fn look_at_all(
    archive: &Path, known: &KnownGroups, done: &mut dyn FnMut(u64, bool), status: &Status, stop: &StopToken,
) -> Res<Rechecked> {
    use core::sync::atomic::Ordering::Relaxed;
    let c = Container::open(archive, "", stop)?;
    let groups = &c.index.groups;
    let sizes = groups.iter().map(|g| g.blocks.iter().map(|b| u64::from(b.size)).sum::<u64>());
    let sizes: Vec<u64> = heap::gather(sizes);
    let mut r = Rechecked { size: sizes.iter().sum(), ..Default::default() };
    status.bytes_total.store(r.size, Relaxed);
    let mut bad: Vec<usize> = Vec::new();
    for (k, (g, size)) in groups.iter().zip(&sizes).enumerate() {
        let number = number_of(g);
        let is_good = match known.get(&number) {
            Some(is_good) => *is_good,
            None => {
                let mut is_good = true;
                for b in 0..g.blocks.len() {
                    if stop.stopped() {
                        return Err(Fault::Cancelled);
                    }
                    // the others as well: where one place is bad the disk may have more, and it hears of them by now
                    is_good &= c.is_good(g, b, Some(stop))?;
                }
                r.read += size;
                done(number, is_good);
                is_good
            }
        };
        if !is_good {
            bad.add(k);
        }
        status.bytes_done.fetch_add(*size, Relaxed);
    }
    let files = match (&c.book, c.versions) {
        (Some(_), Some(v)) => match (v.all_files)(&c) {
            Err(e) if e.is_damage() => {
                r.flaw = e.into_error(archive).detail;
                if r.flaw.is_empty() {
                    r.flaw = "The list of files of one version is damaged.".into();
                }
                Vec::new()
            }
            files => files?,
        },
        _ => heap::gather(c.index.items.iter().cloned()),
    };
    r.bad = bad.len();
    if !bad.is_empty() {
        r.damaged = what_is_lost(&c, &files, &bad, status, stop)?;
    }
    Ok(r)
}
/// The files for which it matters that something in these groups isn't good. They are tested as always, which finds out what can still be had.
fn what_is_lost(c: &Container, files: &[Item], bad: &[usize], status: &Status, stop: &StopToken) -> Res<Vec<Skipped>> {
    let groups = &c.index.groups;
    let (mut stream, mut concerned) = (Ranges::default(), heap::filled(false, groups.len()));
    for (k, g) in groups.iter().enumerate() {
        // groups only copy from earlier ones
        let copies = || g.far_copies().any(|x| group_at(groups, g.source_of(x)).is_some_and(|from| concerned[from]));
        if bad.contains(&k) || copies() {
            concerned[k] = true;
            stream.add(g.start, g.raw_size);
        }
    }
    let is_there = |i: &u32| {
        let x = &files[*i as usize];
        !x.folder && stream.touches(x.start, x.size)
    };
    let items: Vec<u32> = heap::gather((0..files.len() as u32).filter(is_there));
    let (pool, nowhere) = (Pool::new(1)?, Nowhere::default());
    let job = Job { pool: &pool, stop, bytes_done: &status.bytes_done };
    let request = Request { items, target: &nowhere, job, status, limit: None };
    decode_items(c, files, c.index.level >= Level::Maximum, request)?;
    let name = |(i, reason): (u32, Error)| Skipped { path: PathBuf::from(&files[i as usize].path), reason };
    let mut lost: Vec<Skipped> = heap::gather(nowhere.take().into_iter().map(name));
    // several versions can have a file of the same name
    lost.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    lost.dedup_by(|a, b| a.path == b.path);
    Ok(lost)
}
