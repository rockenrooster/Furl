//! Takes versions out of an archive and gives their space back.
//!
//! Groups that no other version needs go. Those of which others need a part only are packed once more if enough of them is waste: everything
//! that is needed stays at its place in the stream, so whoever refers to it does not notice, and the rest becomes a hole. Then what lies at
//! the end of the file moves into the gaps, and the file gets as much shorter. In between, a page is turned whenever something is to be
//! overwritten that the pages still know of. So whatever happens, all versions that are to stay are there at any moment.
use core::sync::atomic::{AtomicU64, Ordering};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use super::classify::Survey;
use super::container::{Container, block_context, stored_size};
use super::contents::thread_count;
use super::crypto::Cipher;
use super::decode::{Ends, Ranges, Stretch, decode_group, needed};
use super::encode::encode_group;
use super::group::{FilePart, Job, Owner, PATIENCE, RawBytes, RawGroup};
use super::index::{Group, Item, LiveMap, Remake, Repeat, Vintage, group_at};
use super::io::{File, FrontToBack, is_about_refused};
use super::ledger::{
    Book, Edition, FIRST_DATA, Ledger, MOST_SCATTERED, MOST_SHEETS, PayloadPiece, Scribe, Undo, mistake, pieces_of,
};
use super::older::{Print, Prints, SHORTEST, note, parts_of, write_prints};
use super::progress::{Status, reporting};
use super::read::{Kept, restore};
use super::repeats::RepeatFinder;
use super::versions::refused;
use crate::base::heap::{self, Roomy};
use crate::base::memory::Stock;
use crate::base::pool::{Pool, Priority, attempt};
use crate::base::sha256::sha256;
use crate::base::{Buffer, Fault, Res, Sent, trace};
use crate::*;

/// A group is packed once more when one part in so many of it is waste.
const WASTE: u64 = 8;

/// What is needed of a group.
struct Live {
    /// By files of other versions, and by later groups.
    wanted: Ranges,
    /// All that it takes to restore that.
    all: Ranges,
    /// The parts of far copies among it.
    far: Vec<Repeat>,
}
/// Of every group, or nothing if nobody needs it. `files`: where they lie in the stream, sorted. `prints`: what the archive remembers.
fn what_is_needed(
    groups: &[Group], files: &BTreeMap<u64, u64>, prints: &Prints, check: &dyn Fn() -> Res,
) -> Res<Vec<Option<Live>>> {
    let mut wanted: Vec<Ranges> = heap::gather(groups.iter().map(|_| Ranges::default()));
    for (&start, &size) in files {
        let end = start + size;
        let first = groups.partition_point(|g| g.end() <= start);
        for (g, to) in groups.iter().zip(&mut wanted).skip(first).take_while(|(g, _)| g.start < end) {
            let (a, b) = (start.max(g.start), end.min(g.end()));
            to.add(a - g.start, b - a);
        }
    }
    let live = with_sources(groups, heap::gather(wanted.iter().cloned()));
    // Copies end a few bytes earlier than what they come from if what follows stays in step then, and very short ones are not made at all. So there are pieces that nobody needs all of, although they are in a file. If next to nothing
    // is missing, that stays as well: the next version finds such a piece by its fingerprint, and does not have to look for it.
    let mut is_complete = true;
    for some in prints.own.all.chunks(4096).chain(prints.scattered.all.chunks(4096)) {
        check()?;
        for p in some {
            let (parts, size, mut there) = (parts_of(groups, p).unwrap_or_default(), u64::from(p.size), 0);
            for &(g, from, size) in &parts {
                live[g].iter().for_each(|live| live.all.each(from, size, |_, n| there += n));
            }
            if there < size && there + FEW.min(size / 64) >= size {
                parts.iter().for_each(|&(g, from, size)| wanted[g].add(from, size));
                is_complete = false;
            }
        }
    }
    Ok(if is_complete { live } else { with_sources(groups, wanted) })
}
/// So many bytes of a piece. What only a version had that goes has to go as well, and blocks of a disk, for example, are larger than that.
const FEW: u64 = 2 * SHORTEST;
/// What it takes to restore this, in all groups.
fn with_sources(groups: &[Group], mut wanted: Vec<Ranges>) -> Vec<Option<Live>> {
    let mut out: Vec<Option<Live>> = heap::gather(groups.iter().map(|_| None));
    // copies always come from earlier groups
    for (i, g) in groups.iter().enumerate().rev() {
        if wanted[i].is_empty() {
            continue;
        }
        let wanted_here = core::mem::take(&mut wanted[i]);
        let (all, far) = needed(g, wanted_here.clone());
        for c in &far {
            let at = g.source_of(c);
            let from = group_at(groups, at).unwrap();
            wanted[from].add(at - groups[from].held, c.size);
        }
        out[i] = Some(Live { wanted: wanted_here, all, far });
    }
    out
}
/// About how much of a group's payload is there for nobody.
fn waste_in(g: &Group, live: &Live) -> u64 {
    let map = LiveMap::new(&g.repeats, g.whole());
    let mut waste = 0;
    for b in g.blocks.iter().filter(|b| !b.pieces.is_empty()) {
        let (mut size, mut used) = (0, 0);
        for p in &b.pieces {
            size += u64::from(p.size);
            map.each(p.offset, p.size.into(), |at, n| live.all.each(at, n, |_, n| used += n));
        }
        waste += (u128::from(b.size) * u128::from(size - used) / u128::from(size.max(1))) as u64;
    }
    waste
}
/// Those that lie in a group.
fn pieces_in<'a>(g: &Group, all: &'a [Print]) -> &'a [Print] {
    &all[all.partition_point(|p| p.at < g.held)..all.partition_point(|p| p.at < g.held_end())]
}
/// Which stretches of the old groups are still there, and still their own.
struct Rest {
    live: Vec<Option<Live>>,
    /// Of groups that are packed again: what these have then.
    renewed: Vec<Option<Ranges>>,
}
impl Rest {
    /// `group`: one of the old ones, `from`: in it.
    fn has(&self, group: usize, from: u64, size: u64) -> bool {
        let Some(own) = &self.renewed[group] else { return self.live[group].is_some() };
        let mut there = 0;
        own.each(from, size, |_, n| there += n);
        there == size
    }
    fn has_all_parts_of(&self, groups: &[Group], p: &Print) -> bool {
        parts_of(groups, p).is_some_and(|all| all.iter().all(|&(g, from, size)| self.has(g, from, size)))
    }
}
/// Far copies that nobody needs become holes: what they were copied from may be one.
fn without_dead_copies(g: &Group, live: &Live) -> Group {
    let mut repeats = heap::list(g.repeats.len());
    let mut far = live.far.iter().peekable();
    for c in &g.repeats {
        if !c.is_far() {
            repeats.add(*c);
            continue;
        }
        let mut at = c.to;
        while let Some(x) = far.next_if(|x| x.to < c.end()) {
            hole(at, x.to, &mut repeats);
            repeats.add(*x);
            at = x.end();
        }
        hole(at, c.end(), &mut repeats);
    }
    Group { repeats, ..g.copy() }
}
fn hole(at: u64, end: u64, repeats: &mut Vec<Repeat>) {
    if at < end {
        repeats.add(Repeat { to: at, from: at as i64, size: end - at });
    }
}
/// The other way round: copies that the group had once come back where there are holes now, as far as they lie in one of the `pieces` of it. These can still be found by their fingerprints then.
fn with_copies_in(pieces: &Ranges, g: Group, old: &Group) -> Group {
    if pieces.is_empty() {
        return g;
    }
    let mut copies: Vec<Repeat> = Vec::new();
    for c in old.far_copies() {
        pieces.each(c.to, c.size, |to, size| copies.add(Repeat { to, from: c.from + (to - c.to) as i64, size }));
    }
    let mut repeats = heap::list(g.repeats.len() + 2 * copies.len());
    for r in &g.repeats {
        let mut at = r.to;
        if r.is_hole() {
            let first = copies.partition_point(|c| c.end() <= r.to);
            for c in copies[first..].iter().take_while(|c| c.to < r.end()) {
                let (from, to) = (c.to.max(r.to), c.end().min(r.end()));
                hole(at, from, &mut repeats);
                repeats.add(Repeat { to: from, from: c.from + (from - c.to) as i64, size: to - from });
                at = to;
            }
            hole(at, r.end(), &mut repeats);
        } else {
            repeats.add(*r);
        }
    }
    Group { repeats, ..g }
}

/// Where the pieces of a stretch begin, and their sizes.
fn in_megabytes(s: Stretch) -> impl Iterator<Item = (usize, usize)> {
    let (at, size) = (s.offset as usize, s.size as usize);
    (0..size).step_by(1 << 20).map(move |skip| (at + skip, (size - skip).min(1 << 20)))
}
/// What tells whether pieces are still the same. The checksum of files would not see everything, see `hash_leaf()`.
fn sums<'x>(
    pool: &Pool, pieces: Vec<(usize, usize)>, bytes: impl Fn(usize, usize) -> &'x [u8] + Sync,
) -> Res<Vec<[u8; 32]>> {
    let mut all: Vec<((usize, usize), [u8; 32])> = heap::gather(pieces.into_iter().map(|p| (p, [0; 32])));
    pool.each_of(&mut all, Priority::Normal, |_, ((at, n), sum)| {
        *sum = sha256(bytes(*at, *n));
        Ok(())
    })?;
    Ok(heap::gather(all.into_iter().map(|x| x.1)))
}
/// What lies between two places, but not in `others`, which are in order: positions and sizes.
fn without(others: &[(u64, u64)], mut at: u64, end: u64, mut f: impl FnMut(u64, u64)) {
    for &(from, to) in others[others.partition_point(|x| x.1 <= at)..].iter().take_while(|x| x.0 < end) {
        if at < from {
            f(at, from - at);
        }
        at = at.max(to);
    }
    if at < end {
        f(at, end - at);
    }
}

struct Work<'a> {
    options: &'a CreateOptions,
    status: &'a Status,
    stop: &'a StopToken,
}
impl Work<'_> {
    fn check(&self) -> Res {
        if self.stop.stopped() { Err(Fault::Cancelled) } else { Ok(()) }
    }

    fn run(&self, target: &Path, numbers: &[u32]) -> Res<Stats> {
        // nobody may be reading: what is there is going to move
        let file = File::open_to_change(target, true)?;
        let c = Container::to_change(file, &self.options.password, self.stop).map_err(|e| match e {
            Fault::Error(e) if e.code == Errc::NotAnArchive => {
                refused("Furl can only delete versions from .furl archives.", target)
            }
            e => e,
        })?;
        let Some(book) = c.book.as_deref() else {
            return Err(refused("This archive has no version history.", target));
        };
        if let Some(n) = numbers.iter().find(|n| book.find(Some(**n)).is_none()) {
            return Err(refused(&format!("There is no version {n} in this archive."), target));
        }
        let stay: Vec<usize> =
            heap::gather((0..book.versions.len()).filter(|&k| !numbers.contains(&book.versions[k].about.number)));
        let Some(&last) = stay.last() else {
            let why = "Keep at least one version. To remove all versions, delete the archive.";
            return Err(refused(why, target));
        };
        self.status.phase(Phase::Compressing);
        let pool = Pool::new(thread_count(self.options.threads))?;
        let file = &c.file;
        let _undo = Undo::new(file, book);
        let write = |at: u64, data: &[u8]| -> Res { Ok(file.write_at(at, data)?) };
        let (at, serial) = (book.ledger.end, book.ledger.next_serial);
        let mut scribe = Scribe { write: &write, cipher: c.cipher.as_deref(), pool: &pool, at, serial };

        let mut new = Book::new();
        new.ledger = Ledger { versions: Vec::new(), groups: Vec::new(), ..book.ledger.clone() };
        let files = self.rewrite_lists(&c, book, &stay, &mut new, &mut scribe)?;
        let prints = Prints::load(&c)?;
        let live = what_is_needed(&c.index.groups, &files, &prints, &|| self.check())?;
        let mut groups = heap::list(live.len());
        let old = &c.index.groups;
        let dead: Vec<u64> = heap::gather(old.iter().zip(&live).map(|(g, l)| l.as_ref().map_or(0, |l| waste_in(g, l))));
        let is_waste = |i: usize| dead[i] * WASTE >= old[i].size.max(1);
        let total = (0..live.len()).filter(|&i| live[i].is_some() && is_waste(i)).map(|i| old[i].whole()).sum();
        self.status.bytes_total.store(total, Ordering::Relaxed);
        let mut rest = Rest { renewed: heap::filled(None, live.len()), live };
        let Prints { own, scattered, .. } = prints;
        let mut only_files = false;
        for (i, g) in old.iter().enumerate() {
            self.check()?;
            let mut new = None;
            while let Some(l) = rest.live[i].as_ref().filter(|_| is_waste(i)) {
                match self.renew(&c, i, l, &files, scribe.at, &pool) {
                    // Something is damaged that perhaps only a fingerprint keeps. Nobody needs that so much: otherwise a version with damaged contents could never go. So from here on only files count.
                    Err(e) if e.is_damage() && !only_files => {
                        only_files = true;
                        let live = what_is_needed(old, &files, &Prints::default(), &|| self.check())?;
                        rest.live.splice(i.., live.into_iter().skip(i));
                    }
                    done => {
                        let size = |g: &Group| stored_size(g, c.cipher.is_some());
                        new = done?.filter(|(new, _)| size(new) < size(g));
                        break;
                    }
                }
            }
            let Some(l) = &rest.live[i] else { continue };
            let new = match new {
                Some((new, own)) => {
                    scribe.at += stored_size(&new, c.cipher.is_some());
                    rest.renewed[i] = Some(own);
                    new
                }
                None => without_dead_copies(g, l),
            };
            // copies come from groups before this one, and what becomes of these is known by now
            let mut pieces = Ranges::default();
            for p in pieces_in(g, &scattered.all).iter().filter(|p| rest.has_all_parts_of(old, p)) {
                pieces.add(p.at - g.held, p.size.into());
            }
            groups.add(with_copies_in(&pieces, new, g));
        }

        let is_there = |p: &Print| group_at(old, p.at).is_some_and(|i| rest.has(i, p.at - old[i].held, p.size.into()));
        let places = |all: &[Group], p: &Print| -> Option<Vec<(u64, u64)>> {
            parts_of(all, p).map(|x| heap::gather(x.into_iter().map(|(g, from, size)| (all[g].held + from, size))))
        };
        // of those that lie apart, every part has to be where it was
        let is_the_same = |p: &Print| {
            rest.has_all_parts_of(old, p) && places(&groups, p).is_some_and(|now| Some(now) == places(old, p))
        };
        let Ledger { prints: own_sheets, scattered: scattered_sheets, .. } = &mut new.ledger;
        let shelves: [(_, _, _, &dyn Fn(&Print) -> bool); 2] =
            [(own, own_sheets, MOST_SHEETS, &is_there), (scattered, scattered_sheets, MOST_SCATTERED, &is_the_same)];
        for (shelf, sheets, most, stays) in shelves {
            let is_changed = shelf.drop_lost(sheets);
            let mut prints = shelf.all;
            let before = prints.len();
            prints.retain(stays);
            if is_changed || prints.len() != before {
                sheets.clear();
                scribe.shelve(sheets, most, &mut Vec::new(), prints.len(), |from| write_prints(&prints[from..]))?;
            }
        }
        new.ledger.next_serial = scribe.serial;
        self.check()?;
        // The versions are gone as soon as a page says so. What is left to do then only makes the archive smaller. Whoever cancels gets less space back, but the next one who tries gets the rest.
        let done = new.rewrite(scribe.at, &groups, file, &c.cipher, &pool).and_then(|()| {
            self.status.phase(Phase::Finishing);
            self.close_gaps(&mut new, &mut groups, file, &c.cipher, &pool)
        });
        let is_of_the_disk = |e: &Error| is_about_refused(e) || (e.code == Errc::Io && e.os_code == 0);
        // If the disk does not read that either, most likely. But if it is not there any more, or a connection to it, nobody knows how far this has come.
        let is_done = || match Ledger::is_newer(file, book.ledger.count) {
            Err(Fault::Error(e)) => is_about_refused(&e),
            is_newer => is_newer.unwrap_or(false),
        };
        let disk_fails = match done {
            Ok(()) => false,
            // The same if the disk cannot read something, or not what has just been written.
            Err(Fault::Error(e)) if is_of_the_disk(&e) && is_done() => true,
            Err(fault) => return Err(fault),
        };

        let v = new.versions.last().unwrap().about.clone();
        debug_assert_eq!(v.number, book.versions[last].about.number);
        pool.trim_memory();
        Ok(Stats {
            bytes_in: v.bytes,
            bytes_packed: if disk_fails { file.size().unwrap_or(new.ledger.end) } else { new.ledger.end },
            files: v.files,
            folders: v.folders,
            seconds: self.status.seconds(),
            archive: target.to_path_buf(),
            disk_fails,
            ..Default::default()
        })
    }

    /// Versions that were told as the difference to one that goes are told in another way. Returns all files of those that stay.
    fn rewrite_lists(
        &self, c: &Container, book: &Book, stay: &[usize], new: &mut Book, scribe: &mut Scribe,
    ) -> Res<BTreeMap<u64, u64>> {
        let mut files = BTreeMap::new();
        let mut before: Option<Vec<Item>> = None;
        for &k in stay {
            self.check()?;
            let list = c.items_of(k)?;
            for x in list.iter().filter(|x| !x.folder && x.size != 0) {
                // a hostile archive may have several of different size there
                let size: &mut u64 = files.entry(x.start).or_default();
                *size = x.size.max(*size);
            }
            let v = &book.versions[k];
            let count = new.versions.len();
            let base = k.checked_sub(v.back as usize).filter(|_| v.back != 0).map(|b| stay.binary_search(&b));
            match base {
                None => new.versions.add(v.clone()),
                Some(Ok(b)) => new.versions.add(Edition { back: (count - b) as u32, ..v.clone() }),
                Some(Err(_)) => {
                    let base = before.as_ref().map(|list| (count - 1, &list[..]));
                    new.add(v.clone(), &list, base, &[], scribe)?;
                }
            }
            before = Some(list);
        }
        Ok(files)
    }

    /// Packs what is needed of a group once more. None if that cannot be done. Also returns what has its own contents at the same place as before.
    fn renew(
        &self, c: &Container, i: usize, live: &Live, files: &BTreeMap<u64, u64>, position: u64, pool: &Pool,
    ) -> Res<Option<(Group, Ranges)>> {
        let _span = trace::span("(renew)");
        let groups = &c.index.groups;
        let old = &groups[i];
        // Contents stay behind the files as far as something is made of them or somebody copies from there. Notes follow.
        let mut all = live.wanted.clone();
        let remakes: Vec<&Remake> = heap::gather(old.remakes.iter().filter(|m| live.wanted.has_some_of(m)));
        // A file has all of what is made again in it, and nobody else may refer to that. If the list of files says something else, the archive is damaged.
        if !remakes.iter().flat_map(|m| m.places()).all(|(at, size)| live.wanted.has_all_of(at, size)) {
            return Err(Fault::Damaged);
        }
        remakes.iter().flat_map(|m| m.needs()).for_each(|(at, size)| all.add(at, size));
        let contents_end = all.iter().last().map_or(0, |s| s.offset + s.size).max(old.raw_size);
        let notes: u64 = remakes.iter().map(|m| m.notes_size).sum();
        let whole = contents_end + notes;
        // Up to 1.5.2, a file that went on behind some content by chance like the notes there was copied from these as well. Such bytes have to
        // stay where they are, but the notes lie behind everything else, and the next group begins where this one ended.
        if whole > old.whole() {
            return Ok(None);
        }

        // what is made again is not needed for that
        let mut wanted = Ranges::default();
        let mut made = old.remakes.iter().flat_map(Remake::holes).peekable();
        for s in all.iter() {
            let (mut at, end) = (s.offset, s.offset + s.size);
            while let Some(h) = made.next_if(|h| h.end() <= at || h.to < end) {
                if h.end() <= at {
                    continue;
                }
                wanted.add(at, h.to.saturating_sub(at));
                at = h.end();
            }
            wanted.add(at, end.saturating_sub(at));
        }
        remakes.iter().for_each(|m| wanted.add(m.notes, m.notes_size));
        let (_, far) = needed(old, wanted.clone());
        let mut sources: Vec<(usize, Ranges)> = Vec::new();
        for c in &far {
            let at = old.source_of(c);
            let from = group_at(groups, at).unwrap();
            note(&mut sources, from, at - groups[from].held, c.size);
        }
        let not_counted = AtomicU64::new(0);
        let job = Job { pool, stop: self.stop, bytes_done: &not_counted };
        let mut kept: Vec<(usize, Kept)> = heap::list(sources.len());
        for (from, which) in &sources {
            kept.push((*from, restore(c, &groups[*from], which, job, false)?));
        }
        let mut memory = Buffer::<u8>::with_size(old.whole() as usize);
        memory.fill_with_zeros();
        memory.clear_slack();
        let raw = Sent(memory.mut_ptr());
        let earlier = |at: u64, to: &mut [u8]| {
            let from = group_at(groups, at).ok_or(Fault::Damaged)?;
            let k = kept.binary_search_by_key(&from, |x| x.0).map_err(|_| Fault::Damaged)?;
            kept[k].1.copy(at, to)
        };
        let payload = |b: usize| c.read(old, b);
        let ends = Ends {
            raw: &|| Ok(raw.get()),
            payload: &payload,
            ready: &|_, _| Ok(()),
            earlier: &earlier,
            goes_on: false,
        };
        let stretches: Vec<Stretch> = heap::gather(wanted.iter());
        if !stretches.is_empty() {
            decode_group(old, &stretches, ends, job, false, None)?;
        }
        drop(kept);
        // If somebody wants what was there, they go further back than they were. So all of them are picked up before the first one is put down.
        let mut all_notes = heap::list(notes as usize);
        let mut moved = heap::list(remakes.len());
        for m in &remakes {
            moved.push(Remake { notes: contents_end + all_notes.len() as u64, ..(*m).clone() });
            all_notes.add_all(&memory[m.notes as usize..(m.notes + m.notes_size) as usize]);
        }
        memory[contents_end as usize..whole as usize].copy_from_slice(&all_notes);
        memory.resize(whole as usize);
        memory.clear_slack();

        // files, what others copy from beside them, contents and notes
        let mut parts: Vec<FilePart> = Vec::new();
        let first = files.range(..=old.start).next_back().map_or(old.start, |x| *x.0);
        for (&start, &size) in files.range(first..old.end()) {
            let (a, b) = (start.max(old.start), (start + size).min(old.end()));
            let begin = (a - old.start).max(parts.last().map_or(0, |p: &FilePart| p.offset + p.size));
            if begin < b.saturating_sub(old.start) {
                let size = b - old.start - begin;
                parts.add(FilePart { offset: begin, size, file_offset: old.start + begin - start });
            }
        }
        let mut others = Vec::new();
        for s in all.iter() {
            let (mut at, end) = (s.offset, s.offset + s.size);
            for p in parts[parts.partition_point(|p| p.offset + p.size <= at)..].iter().take_while(|p| p.offset < end) {
                if at < p.offset {
                    others.add(FilePart { offset: at, size: p.offset - at, file_offset: 0 });
                }
                at = at.max(p.offset + p.size);
            }
            if at < end {
                others.add(FilePart { offset: at, size: end - at, file_offset: 0 });
            }
        }
        if notes != 0 {
            others.add(FilePart { offset: contents_end, size: notes, file_offset: 0 });
        }
        parts.add_each(others);
        parts.sort_unstable_by_key(|p| p.offset);
        // What has only been restored because something was copied from there is in none of these, so it becomes a hole that nobody copies from.

        let bytes = RawBytes::new(memory.ptr(), whole as usize);
        // what is this group's own, and a fingerprint of every megabyte of it
        let mut own = Ranges::default();
        {
            let mut others: Vec<(u64, u64)> = heap::gather(far.iter().map(|c| (c.to, c.end())));
            others.add_each(moved.iter().flat_map(Remake::holes).map(|h| (h.to, h.end())));
            others.sort_unstable();
            for p in &parts {
                without(&others, p.offset, p.offset + p.size, |at, n| own.add(at, n));
            }
        }
        let before = sums(pool, own.iter().flat_map(in_megabytes).collect(), |at, n| unsafe { bytes.part(at, n) })?;
        let survey = Survey::new(&parts, bytes.len(), false);
        let repeats = RepeatFinder::new(bytes.len());
        let base = Sent(bytes.ptr());
        pool.each(bytes.len().div_ceil(Survey::STRETCH), Priority::Normal, |i| {
            self.check()?;
            unsafe {
                survey.look(base.get(), i);
                repeats.sample_all(base.get(), i);
            }
            Ok(())
        })?;
        let level = c.index.level;
        let (count, sum) = (parts.len() as u64, parts.iter().map(|p| p.size).sum::<u64>());
        // the group must not get larger than it was, and it may be from a large folder
        let [few, folder] = [&PATIENCE.few, &PATIENCE.folder].map(|x| x.load(Ordering::Relaxed));
        let small = sum <= few || sum <= count.saturating_mul(folder);
        let mut holes: Vec<Repeat> = heap::gather(moved.iter().flat_map(Remake::holes));
        holes.sort_unstable_by_key(|h| h.to);
        let space = Stock::new();
        let from = RawGroup {
            bytes,
            scratch: true,
            owner: Some(Owner::new(move || drop(memory))),
            read: None,
            view: None,
            leaves: &[],
            words: &[],
            space: &space,
            opened: whole - old.raw_size,
            remakes: moved,
            holes: &holes,
            last: true,
            alone: false,
            small,
            thorough: level >= Level::Maximum || (level == Level::Balanced && small),
            much: false,
            nearly_done: &|| {},
        };
        let order = FrontToBack::new(position);
        let sink = |block: usize, at: u64, payload: &[u8]| -> Res {
            let mut sealed = Buffer::<u8>::new();
            let (mut at, mut data) = (position + at, payload);
            if let Some(cipher) = &c.cipher {
                sealed.resize(payload.len() + Cipher::OVERHEAD);
                cipher.seal(payload, &block_context(Vintage::Latest, old.start, block), &mut sealed)?;
                (at, data) = (at + (block * Cipher::OVERHEAD) as u64, &sealed);
            }
            Ok(unsafe { order.write(&c.file, at, data, false) }?)
        };
        let job = Job { pool, stop: self.stop, bytes_done: &self.status.bytes_done };
        let new = encode_group(from, &parts, &survey, Some(&repeats), &far, level, job, &sink)?;
        if !order.settle() {
            return Err(Error::new(Errc::Io, "Writing failed.", c.file.path()).into());
        }
        let new = Group { start: old.start, held: old.held, at: position, ..new };
        // The only other copy is about to go, so somebody looks whether this one is as good.
        let after = restore(c, &new, &own, job, false).and_then(|k| {
            let mut all: Vec<(usize, usize)> = Vec::new();
            for s in own.iter() {
                let begin = all.last().map_or(0, |x: &(usize, usize)| x.0 + x.1) as u64;
                all.add_each(in_megabytes(Stretch { offset: begin, size: s.size }));
            }
            sums(pool, all, |at, n| &k.data[at..at + n])
        });
        match after {
            Ok(after) if after == before => {
                // The notes lie somewhere else now, where there may have been contents.
                let mut stays = Ranges::default();
                for s in own.iter().filter(|s| s.offset < contents_end) {
                    stays.add(s.offset, s.size.min(contents_end - s.offset));
                }
                Ok(Some((new, stays)))
            }
            Ok(_) | Err(Fault::Damaged) => Err(mistake(c.file.path())),
            Err(e) => Err(e),
        }
    }

    /// Moves what lies at the end of the file into the gaps in front of it, and cuts the file.
    fn close_gaps(
        &self, book: &mut Book, groups: &mut [Group], file: &Arc<File>, cipher: &Option<Arc<Cipher>>, pool: &Pool,
    ) -> Res {
        let _span = trace::span("(close gaps)");
        let mut pieces: Vec<(PayloadPiece, usize)> = Vec::new();
        for (i, g) in groups.iter().enumerate() {
            pieces.add_each(pieces_of(g, cipher.is_some()).filter(|p| p.size != 0).map(|p| (p, i)));
        }
        pieces.sort_unstable_by_key(|x| x.0.at);
        let end = FIRST_DATA + pieces.iter().map(|x| x.0.size).sum::<u64>();
        let mut gaps = Vec::new();
        let mut at = FIRST_DATA;
        for (p, _) in &pieces {
            if at < p.at.min(end) {
                gaps.add((at, p.at.min(end)));
            }
            at = p.at + p.size;
        }
        // what lies behind the new end, and where it goes
        let (mut there, mut moves) = (Vec::new(), Vec::new());
        let mut gaps = gaps.into_iter();
        let mut gap = (0, 0);
        for (p, i) in pieces {
            let mut p = p;
            if p.at < end {
                let stays = PayloadPiece { size: p.size.min(end - p.at), ..p };
                there.add((i, stays));
                p = PayloadPiece { from: p.from + stays.size, at: p.at + stays.size, size: p.size - stays.size };
            }
            while p.size != 0 {
                if gap.0 == gap.1 {
                    // all gaps together are as large as all that has to go there
                    gap = gaps.next().ok_or(Fault::Damaged)?;
                }
                let n = p.size.min(gap.1 - gap.0);
                moves.add((p.at, gap.0, n));
                there.add((i, PayloadPiece { at: gap.0, size: n, ..p }));
                gap.0 += n;
                p = PayloadPiece { from: p.from + n, at: p.at + n, size: p.size - n };
            }
        }
        if !moves.is_empty() {
            let (mut buffer, mut again) = (Buffer::<u8>::new(), Buffer::<u8>::new());
            for (from, to, size) in moves {
                let mut done = 0;
                while done < size {
                    if self.stop.stopped() {
                        return Ok(());
                    }
                    buffer.resize((size - done).min(16 << 20) as usize);
                    if file.read(from + done, &mut buffer, false)? != buffer.len() {
                        return Err(Fault::Damaged);
                    }
                    file.write_at(to + done, &buffer)?;
                    again.resize(buffer.len());
                    if file.read(to + done, &mut again, false)? != buffer.len() || again[..] != buffer[..] {
                        // so everything stays where it is, which only takes more room
                        return Ok(());
                    }
                    done += buffer.len() as u64;
                }
            }
            there.sort_unstable_by_key(|(i, p)| (*i, p.from));
            groups.iter_mut().for_each(|g| (g.at, g.cuts) = (FIRST_DATA, Vec::new()));
            let mut last = None;
            for (i, p) in there {
                let g = &mut groups[i];
                if p.from == 0 {
                    g.at = p.at;
                } else if last != Some((i, p.at)) {
                    g.cuts.add((p.from, p.at));
                }
                last = Some((i, p.at + p.size));
            }
            book.rewrite(book.ledger.end, groups, file, cipher, pool)?;
        } else {
            groups.iter_mut().filter(|g| g.size == 0).for_each(|g| g.at = FIRST_DATA);
        }
        // The sheets lie side by side now, somewhere behind the rest. There they go in the end, but never over themselves.
        let sheets = book.versions.iter().map(|v| &v.items).chain(&book.ledger.versions);
        let sheets = sheets.chain(&book.ledger.groups).chain(&book.ledger.prints).chain(&book.ledger.scattered);
        let (mut first, mut size) = (u64::MAX, 0);
        sheets.for_each(|s| (first, size) = (first.min(s.at), size + s.size));
        if first > end {
            let room = end + size + size / 16 + 4096;
            if first < room {
                book.rewrite(book.ledger.end.max(room), groups, file, cipher, pool)?;
            }
            book.rewrite(end, groups, file, cipher, pool)?;
        }
        if file.size()? > book.ledger.end {
            file.set_size(book.ledger.end)?;
        }
        Ok(())
    }
}

/// Takes versions out of an archive that keeps them, by their numbers. What only they had goes, and the file gets smaller. One version
/// has to stay. Nobody else may have the archive open.
pub fn forget(
    archive: &Path, numbers: &[u32], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Stats> {
    let status = Status::new(Phase::Scanning, stop);
    let work = Work { options, status: &status, stop };
    reporting(&status, progress, || attempt(|| work.run(archive, numbers))).map_err(|e| e.into_error(archive))
}
