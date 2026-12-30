//! Which files have the same contents, for whoever compares two versions.
//!
//! Every piece has a checksum, so mostly these tell, and nothing has to be unpacked. But the same contents can be cut into other pieces: by zpaqfranz, or because somebody has asked for larger ones. So files are the same up to some place, and go on together
//! from there as long as their pieces do. Where their cuts lie in different places the bytes are compared, up to the next place where all of them are cut.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::{Journal, Want, ZpaqArchive};
use crate::StopToken;
use crate::archive::contents::{Memory, Target, thread_count};
use crate::archive::group::Job;
use crate::archive::same::{Content, Same};
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::Pool;
use crate::base::sha1::{Digest, Stream, sha1};
use crate::base::{Fault, Res};

/// How far somebody has got in a file.
#[derive(Clone, Copy)]
struct Place {
    /// `Content::start`.
    file: u64,
    /// The next of its pieces, and how much of that is behind us.
    next: usize,
    inside: u64,
}
/// Files that are the same up to these places. All of them have the same size.
struct Class {
    all: Vec<Place>,
    left: u64,
    /// How much of them is unpacked if somebody has to look.
    step: u64,
}
const FIRST_STEP: u64 = 256 << 10;
const LONGEST_STEP: u64 = 32 << 20;
/// So much is in memory at a time, and at least one step of a file.
const AT_ONCE: u64 = 256 << 20;

impl Journal {
    fn numbers_of(&self, file: u64) -> &[u32] {
        self.records.get((file as usize).wrapping_sub(1)).map_or(&[], |r| self.numbers(r))
    }
    /// The number of a piece, its size and its checksum. None at the end, or if the piece is not there.
    fn piece_of(&self, p: &Place) -> Option<(u32, u64, Digest)> {
        let n = *self.numbers_of(p.file).get(p.next)?;
        self.piece(n).map(|piece| (n, u64::from(piece.size), piece.sum))
    }
    /// Goes on by so many bytes, and over pieces with nothing in them.
    fn go_on(&self, p: &mut Place, bytes: u64) {
        p.inside += bytes;
        while let Some((_, size, _)) = self.piece_of(p).filter(|x| x.1 <= p.inside) {
            (p.next, p.inside) = (p.next + 1, p.inside - size);
        }
    }
    /// How far it is to the next place where all of these files are cut, or `most` if that is further away.
    fn next_common_cut(&self, all: &[Place], most: u64) -> u64 {
        let mut ends: Vec<(Place, u64)> = heap::gather(all.iter().map(|p| (*p, 0)));
        let mut to = 1;
        loop {
            for (p, end) in &mut ends {
                while *end < to {
                    let Some((_, size, _)) = self.piece_of(p) else { return most };
                    *end += size - p.inside;
                    (p.next, p.inside) = (p.next + 1, 0);
                }
            }
            let furthest = ends.iter().map(|x| x.1).max().unwrap_or(most);
            if furthest >= most || ends.iter().all(|x| x.1 == furthest) {
                return furthest.min(most);
            }
            to = furthest;
        }
    }
}

impl ZpaqArchive {
    /// What cannot be read counts as different.
    pub fn same_among(&self, journal: &Journal, files: &[Content], stop: &StopToken) -> Res<Same> {
        // each file, and the first one with the very same pieces
        let (mut first, mut leads) = (HashMap::<(u64, Digest), u64>::new(), Vec::<(u64, u64)>::new());
        let mut different: Vec<Content> = Vec::new();
        for x in files {
            let (mut sums, mut is_whole) = (Stream::new(), true);
            for &n in journal.numbers_of(x.start) {
                match journal.piece(n) {
                    Some(piece) if piece.size == 0 => {}
                    Some(piece) => sums.add(&[&piece.sum[..], &piece.size.to_le_bytes()].concat()),
                    // only the same file has the same pieces, if nobody knows what is in them
                    None => (is_whole, _) = (false, sums.add(&n.to_le_bytes())),
                }
            }
            first.make_room();
            let there = *first.entry((x.size, sums.finish())).or_insert(x.start);
            leads.add((x.start, there));
            if there == x.start && is_whole {
                different.add(*x);
            }
        }
        different.sort_unstable();
        different.dedup();
        let mut classes: Vec<Class> = Vec::new();
        for alike in different.chunk_by(|a, b| a.size == b.size).filter(|all| all.len() > 1 && all[0].size != 0) {
            let mut all: Vec<Place> = heap::gather(alike.iter().map(|x| Place { file: x.start, next: 0, inside: 0 }));
            all.iter_mut().for_each(|p| journal.go_on(p, 0));
            classes.add(Class { all, left: alike[0].size, step: FIRST_STEP });
        }
        let mut found = HashMap::<u64, u64>::new();
        let mut pool = None;
        while !classes.is_empty() {
            let mut in_doubt = Vec::new();
            for class in classes {
                if stop.stopped() {
                    return Err(Fault::Cancelled);
                }
                go_by_checksums(journal, class, &mut in_doubt, &mut |all| {
                    for p in all {
                        found.make_room();
                        found.insert(p.file, all[0].file);
                    }
                });
            }
            classes = Vec::new();
            if !in_doubt.is_empty() {
                if pool.is_none() {
                    pool = Some(Pool::new(thread_count(0))?);
                }
                let job = Job { pool: pool.as_ref().unwrap(), stop, bytes_done: &AtomicU64::new(0) };
                classes = self.go_by_contents(journal, in_doubt, &job)?;
            }
        }
        let mut same = Same::default();
        leads.iter().for_each(|(file, lead)| same.note(*file, *found.get(lead).unwrap_or(lead)));
        Ok(same)
    }
    /// One step further, for files that are not cut in the same places.
    fn go_by_contents(&self, journal: &Journal, mut classes: Vec<Class>, job: &Job) -> Res<Vec<Class>> {
        // the step of each file: its place, how much, and what came of it
        let mut steps: Vec<(Place, u64, Option<Digest>)> = Vec::new();
        for class in &mut classes {
            let bytes = journal.next_common_cut(&class.all, class.step.min(class.left));
            steps.add_each(class.all.iter().map(|p| (*p, bytes, None)));
            (class.left, class.step) = (class.left - bytes, (2 * class.step).min(LONGEST_STEP));
        }
        let mut rest = &mut steps[..];
        while !rest.is_empty() {
            let (mut wants, mut size, mut places) = (Vec::<Want>::new(), 0, Vec::<u64>::new());
            for (p, bytes, _) in rest.iter() {
                if size >= AT_ONCE {
                    break;
                }
                places.add(size + p.inside);
                let (mut at, end) = (*p, size + p.inside + bytes);
                while size < end
                    && let Some((n, more, _)) = journal.piece_of(&at)
                    && let Some((block, piece)) = journal.find(n)
                {
                    let file = places.len() as u32 - 1;
                    wants.add(Want { block: block as u32, file, first: piece as u32, count: 1, offset: size });
                    (size, at.next) = (size + more, at.next + 1);
                }
            }
            let bad: Vec<AtomicBool> = heap::gather(places.iter().map(|_| AtomicBool::new(false)));
            let memory = Memory::new(size as usize);
            self.unpack_wanted(journal, wants, job, |w, _, data| match data {
                // everybody has a place of his own
                Ok(data) => unsafe { memory.write(0, w.offset, data) },
                Err(_) => {
                    bad[w.file as usize].store(true, Ordering::Relaxed);
                    Ok(())
                }
            })?;
            let data = memory.take();
            let (these, others) = rest.split_at_mut(places.len());
            for (((_, bytes, sum), at), bad) in these.iter_mut().zip(places).zip(bad) {
                let there = data.get(at as usize..(at + *bytes) as usize);
                *sum = there.filter(|_| !bad.into_inner()).map(sha1);
            }
            rest = others;
        }
        let (mut out, mut steps) = (Vec::new(), steps.into_iter());
        for class in classes {
            let mut all: Vec<(Digest, Place)> = Vec::new();
            for (mut p, bytes, sum) in steps.by_ref().take(class.all.len()) {
                journal.go_on(&mut p, bytes);
                all.add_each(sum.map(|sum| (sum, p)));
            }
            split(all, class.left, class.step, &mut out);
        }
        Ok(out)
    }
}
/// Those that have gone on in the same way stay together.
fn split(mut all: Vec<(Digest, Place)>, left: u64, step: u64, out: &mut Vec<Class>) {
    all.sort_by_key(|x| x.0);
    for alike in all.chunk_by(|a, b| a.0 == b.0).filter(|all| all.len() > 1) {
        out.add(Class { all: heap::gather(alike.iter().map(|x| x.1)), left, step });
    }
}
/// As far as the checksums of pieces lead. `same` hears of files that are the same to their end. The others go to `in_doubt`, if their next pieces have different sizes.
fn go_by_checksums(journal: &Journal, class: Class, in_doubt: &mut Vec<Class>, same: &mut dyn FnMut(&[Place])) {
    let mut classes = vec![class];
    while let Some(mut class) = classes.pop() {
        loop {
            if class.left == 0 {
                same(&class.all);
                break;
            }
            let next = |p: &Place| journal.piece_of(p).filter(|_| p.inside == 0).map(|x| (x.1, x.2));
            let Some((size, sum)) = next(&class.all[0]).filter(|x| x.0 <= class.left) else {
                in_doubt.add(class);
                break;
            };
            if class.all.iter().any(|p| next(p).is_none_or(|x| x.0 != size)) {
                in_doubt.add(class);
                break;
            }
            class.left -= size;
            if class.all.iter().all(|p| next(p) == Some((size, sum))) {
                class.all.iter_mut().for_each(|p| journal.go_on(p, size));
                continue;
            }
            let step = |p: &Place| {
                let (sum, mut p) = (next(p).unwrap_or_default().1, *p);
                journal.go_on(&mut p, size);
                (sum, p)
            };
            split(heap::gather(class.all.iter().map(step)), class.left, class.step, &mut classes);
            break;
        }
    }
}
