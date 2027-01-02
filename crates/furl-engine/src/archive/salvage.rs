//! What can still be had from a damaged archive.
//!
//! `decode_items` takes it for granted that all is in order, and ends at the first mistake. If the target keeps a list of what has gone wrong, `decode` looks at the group in which that happened: which of its blocks
//! are not what they were, and what cannot be restored without them. The index tells how that goes on, through copies, copies in later groups, and files that are made again from their contents. The files that it
//! reaches are refused, and all that are still to come begin once more. Stored bytes do not need each other: there the checksums of the files decide which of them are good, and so they do for
//! what is made again from such bytes.
//!
//! An archive that is in order never gets here, and what comes out of a damaged one has gone the same way as always, with all of its checks.
//!
//! A mistake can also come from the memory of a PC, and then there is nothing wrong with the archive. So whatever has gone wrong although all blocks were right is done once more.
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::collections::HashMap;
use std::sync::Mutex;

use super::container::Container;
use super::contents::{Request, Target};
use super::decode::{Ranges, lost_blocks};
use super::group::Job;
use super::index::{Codec, Group, Item, LiveMap, WORDS, group_at};
use super::progress::Status;
use super::read::{Way, decode_on};
use crate::base::Res;
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::lock;
use crate::*;

/// How often a group is looked at again because the disk has refused more of it, and files are tried apart from others at most, if something is wrong although every block has its checksum. An archive that somebody has made up can do that, and maybe a stored block with wrong bytes that something is to be made of.
const MOST_TRIES: usize = 200;
/// How often that has happened so far. Tests look at it.
pub static TRIES: AtomicUsize = AtomicUsize::new(0);

/// Notes which items are done with, one way or another.
struct Watch<'a> {
    target: &'a dyn Target,
    closed: Vec<AtomicBool>,
    /// Files that are complete, and whose checksum is another one, and which. They are not closed: somebody has to find out what that means.
    wrong: Mutex<HashMap<u32, u64>>,
    /// Those for which nobody has found a reason, so far.
    unexplained: Mutex<HashMap<u32, u64>>,
    status: &'a Status,
    /// Whether the target has heard of any that is not good.
    is_told: AtomicBool,
}
impl Watch<'_> {
    fn is_closed(&self, item: u32) -> bool {
        self.closed[item as usize].load(Ordering::Relaxed)
    }
    fn memory_fails(&self) {
        self.status.memory_fails.store(true, Ordering::Relaxed);
    }
    fn done(&self, item: u32, good: bool) {
        self.closed[item as usize].store(true, Ordering::Relaxed);
        if !good {
            self.is_told.store(true, Ordering::Relaxed);
        }
    }
    /// After each pass: what becomes of the files that came out wrong. Returns those that get another try. `damage`: what is known of it if that was the reason in some cases.
    fn judge(&self, damage: &Damage, items: &[Item]) -> Res<Vec<u32>> {
        let mut wrong: Vec<(u32, u64)> = heap::gather(core::mem::take(&mut *lock(&self.wrong)));
        wrong.sort_unstable();
        let mut again = Vec::new();
        let count = || self.status.files_done.fetch_add(1, Ordering::Relaxed);
        for (item, is) in wrong {
            if damage.is_in_stored(&items[item as usize]) {
                // a bad byte in a stored block costs the file that has it
                count();
                self.close(item, false)?;
                continue;
            }
            // All blocks were right, and what has come of them was not.
            let before = {
                let mut unexplained = lock(&self.unexplained);
                unexplained.make_room();
                unexplained.insert(item, is)
            };
            match before {
                None => again.add(item),
                Some(before) if before == is => {
                    count();
                    let detail = "This file was already damaged when the archive was made.";
                    self.refuse(item, Error::new(Errc::Corrupt, detail, ""))?;
                }
                // something else every time
                Some(_) => {
                    count();
                    self.memory_fails();
                    self.close(item, false)?;
                }
            }
        }
        Ok(again)
    }
}
impl Target for Watch<'_> {
    unsafe fn write(&self, item: u32, offset: u64, data: &[u8]) -> Res {
        self.target.write(item, offset, data)
    }
    fn direct(&self, item: u32, offset: u64) -> Res<Option<*mut u8>> {
        self.target.direct(item, offset)
    }
    fn let_go(&self, item: u32, part: usize) {
        self.target.let_go(item, part);
    }
    fn makes_wait(&self) -> bool {
        self.target.makes_wait()
    }
    fn close(&self, item: u32, good: bool) -> Res {
        if good && lock(&self.unexplained).contains_key(&item) {
            self.memory_fails(); // it was wrong before
        }
        self.done(item, good);
        self.target.close(item, good)
    }
    fn close_wrong(&self, item: u32, is: u64) -> Res {
        let mut wrong = lock(&self.wrong);
        wrong.make_room();
        wrong.insert(item, is);
        Ok(())
    }
    fn refuse(&self, item: u32, why: Error) -> Res {
        self.done(item, false);
        self.target.refuse(item, why)
    }
}

/// What is known of the damage.
struct Damage<'a> {
    c: &'a Container,
    /// As in the index, but for the checksums of stored blocks that are damaged: they are those of what is there. One bad byte in such a block costs the file that has it, and not all that lie beside that one: every file has a
    /// checksum of its own.
    groups: Vec<Group>,
    /// Of every group that has been looked at: what is lost with its own blocks. In the bytes of the group.
    own: Vec<Option<Ranges>>,
    /// Of every group that has been looked at: what `Refused::changes` said then.
    seen: Vec<u32>,
    /// Of every group: all that is lost, also because of others.
    all: Vec<Ranges>,
    /// Of every group that has been looked at: whether there is a block whose checksum does not agree.
    is_wrong: Vec<bool>,
    /// Of every group: what lies in stored blocks that are damaged, and what is made of that. Empty if there are none at all.
    stored: Vec<Ranges>,
}
impl<'a> Damage<'a> {
    fn new(c: &'a Container) -> Self {
        let groups = heap::gather(c.index.groups.iter().map(Group::copy));
        let count = groups.len();
        let (own, all) = (heap::filled(None, count), heap::filled(Ranges::default(), count));
        let (seen, is_wrong) = (heap::filled(0, count), heap::filled(false, count));
        Self { c, groups, own, seen, all, is_wrong, stored: Vec::new() }
    }
    /// Whether everything is known that is wrong with a group. A disk that dies may have refused something since then that it could read before.
    fn knows(&self, k: usize) -> bool {
        self.own[k].is_some() && self.seen[k] == self.c.refused.changes()
    }
    /// Reads all of a group to find out what is wrong with it. False if that is known.
    fn look_at(&mut self, k: usize, job: Job) -> Res<bool> {
        if self.knows(k) {
            return Ok(false);
        }
        let g = &self.c.index.groups[k];
        let lost = lost_blocks(g, &|b| self.c.read_what_is_left(g, b, job.stop), job)?;
        self.is_wrong[k] = lost.contains(&true);
        let live = LiveMap::new(&g.repeats, g.whole());
        let no_words = g.blocks.iter().zip(&lost).any(|(b, &lost)| lost && b.codec == Codec::Dictionary);
        let (mut own, mut stored) = (Ranges::default(), Ranges::default());
        for (i, (b, &lost)) in g.blocks.iter().zip(&lost).enumerate() {
            // encrypted ones are all or nothing
            if lost && b.codec == Codec::Stored {
                match self.c.read_what_is_left(g, i, job.stop) {
                    Ok(there) => {
                        self.groups[k].blocks[i].check = hash_leaf(&there, 0) as u32;
                        b.pieces.iter().for_each(|p| live.each(p.offset, p.size.into(), |at, n| stored.add(at, n)));
                        continue;
                    }
                    Err(e) if e.is_damage() => {}
                    // the drive has gone: that is no damage
                    Err(e) => return Err(e),
                }
            }
            for p in b.pieces.iter().filter(|p| lost || (no_words && p.transform & WORDS != 0)) {
                live.each(p.offset, p.size.into(), |at, n| own.add(at, n));
            }
        }
        (self.own[k], self.seen[k]) = (Some(own), self.c.refused.changes());
        if !stored.is_empty() {
            let groups = &self.c.index.groups;
            let mut all = heap::filled(Ranges::default(), groups.len());
            follow_on(groups, k, |x| if x == k { stored.clone() } else { Ranges::default() }, &mut all);
            if self.stored.is_empty() {
                self.stored = all;
            } else {
                self.stored.iter_mut().zip(&all).for_each(|(to, x)| x.iter().for_each(|s| to.add(s.offset, s.size)));
            }
        }
        Ok(true)
    }
    /// The same for some of those behind it, in case that these are damaged as well: every one that is found later costs another round. What cannot be read there may be something that nobody needs.
    fn look_ahead(&mut self, k: usize, count: usize, job: Job) {
        let mut left = count;
        for next in k + 1..self.own.len() {
            if left == 0 {
                break;
            }
            match self.look_at(next, job) {
                Ok(true) => left -= 1,
                Ok(false) => {}
                Err(_) => break,
            }
        }
    }
    /// How far it reaches, from group number `first` on: they only copy from earlier ones.
    fn follow(&mut self, first: usize) {
        follow_on(&self.c.index.groups, first, |k| self.own[k].clone().unwrap_or_default(), &mut self.all);
    }
    /// Whether a file has a part in what is lost.
    fn reaches(&self, f: &Item) -> bool {
        meets(&self.c.index.groups, &self.all, f)
    }
    /// Whether it has one in stored blocks that are damaged.
    fn is_in_stored(&self, f: &Item) -> bool {
        !self.stored.is_empty() && meets(&self.c.index.groups, &self.stored, f)
    }
}
/// Whether a file has any of these bytes, which are told by group.
fn meets(groups: &[Group], which: &[Ranges], f: &Item) -> bool {
    let end = f.start + f.size;
    let first = groups.partition_point(|g| g.end() <= f.start);
    let its = groups[first..].iter().zip(&which[first..]).take_while(|(g, _)| g.start < end);
    its.into_iter().any(|(g, which)| {
        let (from, to) = (f.start.max(g.start), end.min(g.end()));
        from < to && which.touches(from - g.start, to - from)
    })
}
/// How far something reaches, from group number `first` on. `own`: of a group, what it is about there. `all`: that and everything that is copied from it or made of it.
fn follow_on(groups: &[Group], first: usize, own: impl Fn(usize) -> Ranges, all: &mut [Ranges]) {
    for (k, g) in groups.iter().enumerate().skip(first) {
        let mut reach = own(k);
        for c in g.far_copies() {
            let at = g.source_of(c);
            if let Some(from) = group_at(groups, at) {
                let begin = at - groups[from].held;
                all[from].each(begin, c.size, |x, n| reach.add(c.to + (x - begin), n));
            }
        }
        if !reach.is_empty() {
            follow_within(g, &mut reach);
        }
        all[k] = reach;
    }
}
/// Adds what is copied from there within the group, and what is made again from it.
fn follow_within(g: &Group, lost: &mut Ranges) {
    // A copy only takes from what lies before it. The decoder only makes whole ones, also for a file that has nothing but the end of one.
    for c in g.repeats.iter().filter(|c| !c.is_hole() && !c.is_far()) {
        if lost.touches(c.from as u64, c.size) {
            lost.add(c.to, c.size);
        }
    }
    // nobody copies from these
    for x in &g.remakes {
        if lost.touches(x.notes, x.notes_size) || x.needs().into_iter().any(|(at, size)| lost.touches(at, size)) {
            x.places().for_each(|(at, n)| lost.add(at, n));
        }
    }
}

/// Restores some files, and of a damaged archive all that can be had. What cannot is refused, with the reason, and counts as told.
pub fn decode(c: &Container, items: &[Item], chained: bool, request: Request) -> Res {
    let Request { items: wanted, target, job, status, limit } = request;
    let closed = heap::gather(items.iter().map(|_| AtomicBool::new(false)));
    let (wrong, unexplained) = (Mutex::default(), Mutex::default());
    let watch = Watch { target, closed, wrong, unexplained, status, is_told: AtomicBool::new(false) };
    let at = AtomicUsize::new(0);
    let go = |files: &[u32], damage: Option<&Damage>| {
        let request = Request { items: heap::copy_of(files), target: &watch, job, status, limit };
        let way = Way {
            at: &at,
            groups: damage.map(|d| &d.groups[..]),
            careful: true,
            once: damage.is_none() && target.is_a_test(),
        };
        decode_on(c, items, chained, request, way)
    };
    let first = match go(&wanted, None) {
        Err(e) if e.is_damage() => e,
        done => return done,
    };
    let size = |i: u32| items[i as usize].size;
    let is_open = |i: &u32| !items[*i as usize].folder && size(*i) != 0 && !watch.is_closed(*i);
    let why = || {
        let detail = "Part of the archive needed to extract this file is damaged.";
        Error { path: c.file.path().to_path_buf(), ..Error::new(Errc::Corrupt, detail, "") }
    };
    let refuse = |i: u32| {
        status.files_done.fetch_add(1, Ordering::Relaxed);
        watch.refuse(i, why())
    };
    let (mut damage, mut tries) = (Damage::new(c), 0);
    // One bad place is all there is in most cases. With each further one more groups are looked at together, or an archive with thousands of them would take as many rounds.
    let mut ahead = 0;
    // Tried together, and that ended with a mistake in group number `at`. Others wait until it is their turn.
    let (mut files, mut todo): (Vec<u32>, Vec<Vec<u32>>) = (wanted, Vec::new());
    // A group in which nothing was wrong although that is where it ended.
    let mut unexplained: Option<usize> = None;
    loop {
        let again = watch.judge(&damage, items)?;
        files.retain(is_open);
        let k = at.load(Ordering::Relaxed);
        let is_new = damage.own.get(k).is_some_and(|own| own.is_none());
        // A file that has come out wrong instead is no better than the mistake before: what is made again from the wrong contents ends one pass, and in the next one it is made as far as that goes.
        if unexplained.take().is_some_and(|before| before != k) && again.is_empty() {
            watch.memory_fails(); // it was right this time
        }
        if k == c.index.groups.len() {
            // Every group was good. Those that get no other try never got complete: a part of them belongs to nobody.
            files.drain(..).filter(|i| again.binary_search(i).is_err()).try_for_each(refuse)?;
            todo.add(again);
        } else if (is_new || tries < MOST_TRIES) && damage.look_at(k, job)? {
            tries += usize::from(!is_new);
            unexplained = (!damage.is_wrong[k]).then_some(k);
            damage.look_ahead(k, ahead, job);
            damage.follow(k);
            ahead = 2 * ahead + 1;
            todo.add(files);
            let reached = todo.iter().flatten().filter(|i| is_open(i) && damage.reaches(&items[**i as usize]));
            let reached: Vec<u32> = heap::gather(reached.copied());
            reached.into_iter().try_for_each(refuse)?;
        } else if files.len() < 2 || tries == MOST_TRIES {
            files.drain(..).try_for_each(refuse)?;
        } else {
            tries += 1;
            TRIES.fetch_add(1, Ordering::Relaxed);
            let half = files.split_off(files.len() / 2);
            todo.add_each([half, files]);
        }
        files = loop {
            let Some(mut next) = todo.pop() else {
                // Nobody needs what is damaged. But whoever asks about the archive has to hear of it, unless nothing was wrong with that at all.
                let is_told = watch.is_told.load(Ordering::Relaxed);
                let is_sound = !damage.is_wrong.contains(&true);
                return if is_told || is_sound || !target.is_a_test() { Ok(()) } else { Err(first) };
            };
            next.retain(is_open);
            if next.is_empty() {
                continue;
            }
            // what has been begun begins once more, from the first byte on
            next.iter().try_for_each(|&i| target.again(i))?;
            let open: u64 = next.iter().chain(todo.iter().flatten().filter(|i| is_open(i))).map(|&i| size(i)).sum();
            let all = status.bytes_total.load(Ordering::Relaxed);
            status.bytes_done.store(all.saturating_sub(open), Ordering::Relaxed);
            match go(&next, Some(&damage)) {
                Err(e) if e.is_damage() => break next,
                done => done?,
            }
            if unexplained.take().is_some() {
                watch.memory_fails(); // so is this time
            }
        };
    }
}
