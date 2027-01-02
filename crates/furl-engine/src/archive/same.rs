//! Whether files in an archive have the same contents.
//!
//! That their sizes and checksums are the same does not say so, see `hash_leaf()`. But what a file has in common with others is only stored once. So nearly always the index alone shows it: the bytes of both come from the same
//! places. Only what does not is unpacked and compared: mostly some very small files, and now and then one that was opened in one place and not in the other.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize};

use super::container::Container;
use super::contents::{Memory, Request, thread_count};
use super::decode::Ranges;
use super::group::Job;
use super::index::{Group, Item, Remake, group_at};
use super::older::note;
use super::progress::Status;
use super::read::{Kept, Way, decode_on, restore};
use crate::base::hash::would_show;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::Pool;
use crate::base::{Fault, Res, trace};
use crate::{Phase, StopToken};

/// The contents of a file, as a list has them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub struct Content {
    pub size: u64,
    pub checksum: u64,
    /// Where they begin in the stream; 0 if there are none.
    pub start: u64,
}
impl Content {
    pub fn of(x: &Item) -> Self {
        Self { size: x.size, checksum: x.checksum, start: if x.size == 0 { 0 } else { x.start } }
    }
}

/// What is known about files that have their size and checksum in common with others.
#[derive(Default)]
pub struct Same(HashMap<u64, u64>);
impl Same {
    /// Where the first one begins that has the same contents as the file that begins here.
    pub fn first(&self, start: u64) -> u64 {
        self.0.get(&start).copied().unwrap_or(start)
    }
    /// Whether two files have the same contents, as far as anybody has looked.
    pub fn are(&self, a: &Content, b: &Content) -> bool {
        (a.size, a.checksum, self.first(a.start)) == (b.size, b.checksum, self.first(b.start))
    }
    pub fn note(&mut self, start: u64, first: u64) {
        self.0.make_room();
        self.0.insert(start, first);
    }
}

/// Which of these files have the same contents, whichever versions of the archive they belong to.
pub fn among(c: &Container, files: Vec<Content>, stop: &StopToken) -> Res<Same> {
    if files.len() < 2 {
        return Ok(Same::default());
    }
    find(c, &c.index.groups, files, &Pool::new(thread_count(0))?, stop)
}
/// Finds out which of these files have the same contents. What cannot be read counts as different. `groups`: those of the archive, and what a new version has added to them.
pub fn find(c: &Container, groups: &[Group], mut files: Vec<Content>, pool: &Pool, stop: &StopToken) -> Res<Same> {
    let _span = trace::span("(the same)");
    files.retain(|x| x.size != 0);
    let mut same = Same::default();
    // Those that are not like the first one may be like each other. Nobody has so many that look the same and are not, unless they are made up. Then the rest counts as different.
    for _ in 0..8 {
        if files.len() < 2 {
            break;
        }
        files = unlike_the_first(c, groups, files, &mut same, pool, stop)?;
    }
    Ok(same)
}
/// Compares all files that have the same size and checksum with the first one of these. Returns those that are not the same.
fn unlike_the_first(
    c: &Container, groups: &[Group], mut files: Vec<Content>, same: &mut Same, pool: &Pool, stop: &StopToken,
) -> Res<Vec<Content>> {
    let check = || if stop.stopped() { Err(Fault::Cancelled) } else { Ok(()) };
    files.sort_unstable();
    files.dedup();
    let (mut unlike, mut doubts) = (Vec::new(), Vec::new());
    for alike in files.chunk_by(|a, b| (a.size, a.checksum) == (b.size, b.checksum)).filter(|all| all.len() > 1) {
        let first = origins(groups, &alike[0]);
        for x in &alike[1..] {
            check()?;
            let (known, mut in_file) = (doubts.len(), Vec::new());
            let may_be = first.as_ref().zip(origins(groups, x)).is_some_and(|(first, other)| {
                side_by_side(first, &other, |at, a, b, size| {
                    doubts.add(Doubt { file: *x, a, b, size });
                    in_file.add(at.map(|at| (at, size)));
                })
            });
            // mostly there are some bytes at the beginning and at the end, too few for a copy
            let shows = in_file.iter().all(Option::is_some) && would_show(x.size, in_file.iter().flatten().copied());
            if !may_be || shows {
                doubts.truncate(known);
            }
            if may_be || unpacked_alike(c, groups, &alike[0], x, pool, stop)? {
                same.note(x.start, alike[0].start);
            } else {
                unlike.add(*x);
            }
        }
    }
    doubts.sort_unstable_by_key(|d| d.a);
    let mut rest = &doubts[..];
    while !rest.is_empty() {
        // so much is in memory at a time
        const AT_ONCE: u64 = 64 << 20;
        let (mut size, mut count) = (0, 0);
        while let Some(d) = rest.get(count).filter(|_| size < AT_ONCE) {
            (size, count) = (size + 2 * d.size, count + 1);
        }
        let (these, more) = rest.split_at(count);
        let mut wanted: Vec<(usize, Ranges)> = Vec::new();
        for (at, d) in these.iter().flat_map(|d| [(d.a, d), (d.b, d)]) {
            let g = group_at(groups, at).ok_or(Fault::Damaged)?;
            note(&mut wanted, g, at - groups[g].held, d.size);
        }
        let mut kept: Vec<Option<Kept>> = heap::list(wanted.len());
        for (g, which) in &wanted {
            check()?;
            let not_counted = AtomicU64::new(0);
            kept.push(match restore(c, &groups[*g], which, Job { pool, stop, bytes_done: &not_counted }, false) {
                Ok(x) => Some(x),
                Err(e @ (Fault::Cancelled | Fault::NoMemory)) => return Err(e),
                Err(_) => None,
            });
        }
        let bytes = |at: u64, size: u64| {
            let g = group_at(groups, at)?;
            kept[wanted.binary_search_by_key(&g, |x| x.0).ok()?].as_ref()?.bytes(at, size as usize)
        };
        for d in these {
            if bytes(d.a, d.size).is_none_or(|x| bytes(d.b, d.size) != Some(x)) {
                unlike.add(d.file);
            }
        }
        rest = more;
    }
    unlike.iter().for_each(|x| same.note(x.start, x.start));
    Ok(unlike)
}

/// Whether two files are the same that are not stored in the same way: what is packed in there may have been opened in one of them, and lie in the other as it is. Both are unpacked, a part at a time.
fn unpacked_alike(
    c: &Container, groups: &[Group], a: &Content, b: &Content, pool: &Pool, stop: &StopToken,
) -> Res<bool> {
    const AT_ONCE: u64 = 32 << 20;
    let part = |x: &Content, from: u64, size: u64| {
        let (item, memory) = (Item { start: x.start + from, size, ..Default::default() }, Memory::new(size as usize));
        let status = Status::new(Phase::Testing, stop);
        let job = Job { pool, stop, bytes_done: &status.bytes_done };
        // no part has a checksum of its own, but those of the blocks count
        let request = Request { items: vec![0], target: &memory, job, status: &status, limit: Some(size) };
        let way = Way { at: &AtomicUsize::new(0), groups: Some(groups), careful: false, once: false };
        match decode_on(c, &[item], false, request, way) {
            Ok(()) => Ok(Some(memory.take())),
            Err(e @ (Fault::Cancelled | Fault::NoMemory)) => Err(e),
            Err(_) => Ok(None),
        }
    };
    for from in (0..a.size).step_by(AT_ONCE as usize) {
        let size = AT_ONCE.min(a.size - from);
        let first = part(a, from, size)?;
        if first.is_none() || first != part(b, from, size)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Bytes of a file and of the first one like it that lie at different places among all that groups have. Each of them lies in one group.
struct Doubt {
    file: Content,
    a: u64,
    b: u64,
    size: u64,
}
/// Where bytes of a file come from.
#[derive(Clone, Copy)]
enum Origin<'a> {
    /// So many lie there among all that groups have.
    Place(u64, u64),
    /// They are made again. What of follows, and then a hole for every stretch of them.
    Made(&'a Remake),
    /// Where in that, and how many.
    Hole(u64, u64),
}
/// Whoever wants the same contents to be packed in the same way asks for this. The notes about the packer are left out: a packed stream in which something has changed places does not unpack to the same any more.
fn is_made_alike(a: &Remake, b: &Remake) -> bool {
    let picture = |x: &Remake| x.picture.map(|p| (p.lines, x.from.wrapping_sub(p.at)));
    (a.size, a.content, a.window, &a.slices, picture(a)) == (b.size, b.content, b.window, &b.slices, picture(b))
}
/// Calls differ(where in the file, place of the first, place of the second, size) for all that comes from different places. Contents that something is made of are nowhere in the file. False if they cannot be compared like that.
fn side_by_side(a: &[Origin], b: &[Origin], mut differ: impl FnMut(Option<u64>, u64, u64, u64)) -> bool {
    const MOST: u64 = 16 << 20;
    let (mut a, mut b) = (a.iter().copied(), b.iter().copied());
    let (mut x, mut y) = (a.next(), b.next());
    let (mut at, mut is_content) = (0, false);
    loop {
        match (x, y) {
            (None, None) => return true,
            (Some(Origin::Place(p, m)), Some(Origin::Place(q, n))) => {
                let size = m.min(n);
                if p != q {
                    let here = |k: u64| (!is_content).then_some(at + k);
                    (0..size).step_by(MOST as usize).for_each(|k| differ(here(k), p + k, q + k, MOST.min(size - k)));
                }
                at += if is_content { 0 } else { size };
                x = if m == size { a.next() } else { Some(Origin::Place(p + size, m - size)) };
                y = if n == size { b.next() } else { Some(Origin::Place(q + size, n - size)) };
                continue;
            }
            (Some(Origin::Made(m)), Some(Origin::Made(n))) if is_made_alike(m, n) => is_content = true,
            (Some(Origin::Hole(p, m)), Some(Origin::Hole(q, n))) if (p, m) == (q, n) => {
                (at, is_content) = (at + m, false)
            }
            _ => return false,
        }
        (x, y) = (a.next(), b.next());
    }
}

/// Front to back. None if nobody can tell.
fn origins<'a>(groups: &'a [Group], x: &Content) -> Option<Vec<Origin<'a>>> {
    let mut finder = Finder { groups, found: Vec::new(), steps: 0 };
    let (mut at, end) = (x.start, x.start.checked_add(x.size)?);
    for (i, g) in groups.iter().enumerate().skip(groups.partition_point(|g| g.end() <= at)) {
        if at == end {
            break;
        }
        let to = end.min(g.end());
        finder.add(i, at.checked_sub(g.start)?, to.checked_sub(g.start)?, 0)?;
        at = to;
    }
    (at == end).then_some(finder.found)
}
struct Finder<'a> {
    groups: &'a [Group],
    found: Vec<Origin<'a>>,
    steps: usize,
}
impl Finder<'_> {
    /// A copy can be one of a copy and so on, inside of a group. Whoever has gone so far back takes the bytes from there.
    const FAR_ENOUGH: u32 = 64;
    /// Honest files are far from that.
    const MOST_STEPS: usize = 1 << 22;

    fn place(&mut self, g: usize, at: u64, size: u64) {
        let place = self.groups[g].held + at;
        match self.found.last_mut() {
            // what follows is one piece with it, but only in the same group
            Some(Origin::Place(from, n)) if at != 0 && *from + *n == place => *n += size,
            _ => self.found.add(Origin::Place(place, size)),
        }
    }
    /// What lies between two places of a group. Copies lead to what they are copies of.
    fn add(&mut self, g: usize, mut at: u64, end: u64, depth: u32) -> Option<()> {
        let x = &self.groups[g];
        if end > x.whole() {
            return None;
        }
        let mut made = usize::MAX;
        for c in &x.repeats[x.repeats.partition_point(|c| c.end() <= at)..] {
            self.steps += 1;
            if c.to >= end {
                break;
            }
            if self.steps > Self::MOST_STEPS {
                return None;
            }
            if at < c.to {
                self.place(g, at, c.to - at);
                at = c.to;
            }
            let (to, skip) = (end.min(c.end()), at - c.to);
            let size = to - at;
            let is_far_enough = depth >= Self::FAR_ENOUGH;
            if c.is_hole() {
                let i = x.remakes.partition_point(|m| m.end() <= at);
                // nobody knows what else should be in a hole
                let m = x.remakes.get(i).filter(|m| m.to <= at && !is_far_enough)?;
                if core::mem::replace(&mut made, i) != i {
                    self.found.add(Origin::Made(m));
                    for (from, size) in m.needs().into_iter().filter(|x| x.1 != 0) {
                        self.add(g, from, from.checked_add(size)?, depth + 1)?;
                    }
                }
                self.found.add(Origin::Hole(at - m.to, size));
            } else if c.is_far() {
                let place = x.source_of(c).checked_add(skip)?;
                let source = group_at(self.groups, place).filter(|_| !is_far_enough)?;
                let from = place - self.groups[source].held;
                self.add(source, from, from.checked_add(size)?, depth + 1)?;
            } else if is_far_enough {
                self.place(g, at, size);
            } else {
                let from = c.from as u64 + skip;
                self.add(g, from, from.checked_add(size)?, depth + 1)?;
            }
            at = to;
        }
        if at < end {
            self.place(g, at, end - at);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::index::Repeat;

    /// Each begins where the one before ends. `opened`: how much of it is not in the stream.
    fn groups(all: &[(u64, u64, &[(u64, i64, u64)])]) -> Vec<Group> {
        let (mut start, mut held) = (0, 0);
        let mut group = |&(raw_size, opened, repeats): &(u64, u64, &[(u64, i64, u64)])| {
            let repeats = repeats.iter().map(|&(to, from, size)| Repeat { to, from, size }).collect();
            let g = Group { start, raw_size, opened, held, repeats, ..Default::default() };
            (start, held) = (start + raw_size, held + raw_size + opened);
            g
        };
        all.iter().map(&mut group).collect()
    }
    fn places(groups: &[Group], start: u64, size: u64) -> Option<Vec<(u64, u64)>> {
        let place = |x: &Origin| if let Origin::Place(at, n) = *x { (at, n) } else { panic!("made again") };
        Some(origins(groups, &Content { size, checksum: 0, start })?.iter().map(place).collect())
    }
    /// What has to be compared to know whether two files are the same.
    fn doubts(groups: &[Group], a: u64, b: u64, size: u64) -> Option<Vec<(u64, u64, u64)>> {
        let of = |start| origins(groups, &Content { size, checksum: 0, start });
        let mut all = Vec::new();
        side_by_side(&of(a)?, &of(b)?, |_, a, b, size| all.push((a, b, size))).then_some(all)
    }

    #[test]
    fn where_bytes_come_from() {
        let g = groups(&[
            // a copy, and a copy of that and what is around it
            (1000, 0, &[(600, 100, 100), (800, 550, 200)]),
            // what the first one has, and more than half of it once more
            (2000, 500, &[(0, -1000, 1000), (1200, 100, 600)]),
            (100, 0, &[(20, -80, 70)]),
        ]);
        assert_eq!(places(&g, 0, 600), Some(vec![(0, 600)]));
        assert_eq!(places(&g, 0, 1000), Some(vec![(0, 600), (100, 100), (700, 100), (550, 50), (100, 100), (700, 50)]));
        assert_eq!(places(&g, 1000, 1000), places(&g, 0, 1000), "from another group");
        assert_eq!(places(&g, 2200, 600), places(&g, 100, 600), "from there, and once more in the same one");
        assert_eq!(places(&g, 2150, 60), Some(vec![(2150, 50), (100, 10)]));
        assert_eq!(places(&g, 900, 200), Some(vec![(150, 50), (700, 50), (0, 100)]), "over the end of a group");
        // contents that were packed in there take places as well
        assert_eq!(places(&g, 3000, 100), Some(vec![(3500, 20), (3420, 70), (3590, 10)]));
        assert_eq!(places(&g, 2990, 20), Some(vec![(2990, 10), (3500, 10)]), "one piece never lies in two groups");
        assert_eq!(places(&g, 3000, 101), None, "there is no more");

        assert_eq!(doubts(&g, 0, 1000, 1000), Some(vec![]));
        assert_eq!(doubts(&g, 0, 2000, 150), Some(vec![(0, 2000, 150)]));
        assert_eq!(doubts(&g, 550, 1550, 250), Some(vec![]));
        assert_eq!(doubts(&g, 50, 2150, 100), Some(vec![(50, 2150, 50)]), "only the first half");
    }
    /// Nobody who has made up an archive can keep us busy for long.
    #[test]
    fn copies_of_copies() {
        // the same ten bytes over and over
        let g = groups(&[(1 << 40, 0, &[(10, 0, (1 << 40) - 10)])]);
        let all = places(&g, 0, 1 << 40).unwrap();
        assert!(all.len() < 100 && all.iter().map(|x| x.1).sum::<u64>() == 1 << 40);
        // each is a copy of all that comes before it
        let double: Vec<_> = (3..40).map(|i| (1 << i, 0, 1 << i)).collect();
        let g = groups(&[(1 << 40, 0, &double)]);
        assert_eq!(places(&g, 0, 1 << 40), None);
        assert_eq!(places(&g, 0, 64), Some(vec![(0, 8); 8]));
        // from nowhere, and from itself
        for repeat in [(10, -5, 20), (10, 10, 20)] {
            let g = groups(&[(100, 0, &[repeat])]);
            assert_eq!(places(&g, 0, 100), None);
            assert_eq!(places(&g, 30, 70), Some(vec![(30, 70)]));
        }
        let mut g = groups(&[(100, 0, &[(50, -10, 50)]), (100, 0, &[(50, -10, 50)])]);
        g[0].repeats[0].from = 150;
        assert_eq!(places(&g, 0, 100), None);
    }
    /// What was packed in files is the same if its contents are, and if it is made again in the same way.
    #[test]
    fn contents_that_are_made_again() {
        let unit = |to: u64, from: u64| Remake { to, size: 30, from, content: 100, notes: 900, ..Default::default() };
        // two files of 50 bytes with something packed in the middle, the contents of the second one are a copy, and a third one with others
        let mut g = groups(&[(150, 850, &[(10, 10, 30), (60, 60, 30), (110, 110, 30), (250, 150, 100)])]);
        g[0].remakes = vec![unit(10, 150), unit(60, 250), unit(110, 350)];
        assert_eq!(doubts(&g, 0, 50, 50), Some(vec![(0, 50, 10), (40, 90, 10)]), "only what is around it");
        assert_eq!(doubts(&g, 0, 100, 50), Some(vec![(0, 100, 10), (150, 350, 100), (40, 140, 10)]));
        g[0].remakes[1].window = 1;
        assert_eq!(doubts(&g, 0, 50, 50), None, "made in another way");
        // one that says of itself what it is made of
        g[0].remakes[0].from = 0;
        assert_eq!(doubts(&g, 0, 100, 50), None);
    }
}
