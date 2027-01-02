//! What a test of all versions doesn't have to make a second time.
//!
//! An archive with ten versions of a drive has ten files of the same size, and nearly every megabyte of the later ones is a copy of one in the first. Copies are places in older groups, so the index says which
//! megabytes consist of the very same stored bytes. The first of them is unpacked, like everything else, and its checksum is made from what came out. For the others that checksum counts, because nothing but the same
//! bytes from the same places could come out for them.
//!
//! **Nothing is checked less.** Every block that was unpacked before still is: a megabyte that has even one byte of its own group in it is none of these. And every file still has to have its own checksum, which is made of those
//! of its megabytes. So if the index sends a file to the wrong place, or if that has other contents now, its checksum is another one.
//!
//! As soon as anything is wrong, nobody relies on this any more: whatever files are left go the usual way, see `salvage`.
use core::sync::atomic::{AtomicU64, Ordering};
use std::collections::HashMap;

use super::decode::Ranges;
use super::index::{Codec, Group, LiveMap, Remake, WORDS};
use super::older::each_own;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::sha256::sha256;

/// So many bytes were not restored once more so far. Tests look at it.
pub static SAVED: AtomicU64 = AtomicU64::new(0);

/// A megabyte of a file, or what its end has of one: the number of the file, and that of the megabyte in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Leaf {
    pub file: usize,
    pub number: usize,
    pub size: u64,
    /// Where it lies in the group.
    pub at: u64,
}
/// The first one with certain contents.
struct First {
    leaf: Leaf,
    group: usize,
    /// Where its checksum goes, if anybody needs it.
    slot: Option<usize>,
}
/// Of one group.
#[derive(Default)]
struct Here {
    /// Those whose checksum is needed later.
    lent: Vec<(Leaf, usize)>,
    /// Those that are the same as an earlier one. Sorted by place.
    same: Vec<(Leaf, usize)>,
}
/// Goes through the groups twice, both times from the first to the last: `add` for all of them, and then `same` and `learn`.
#[derive(Default)]
pub struct Proven {
    /// By the places that the contents come from.
    first: HashMap<[u8; 32], First>,
    groups: HashMap<usize, Here>,
    checksums: Vec<AtomicU64>,
}
impl Proven {
    /// The megabytes of files in the next group, sorted by place. `others`: where the rest lies that somebody wants, and its size.
    pub fn add(&mut self, groups: &[Group], k: usize, leaves: &[Leaf], others: &[(u64, u64)]) {
        let g = &groups[k];
        let mut same: Vec<(Leaf, [u8; 32])> = Vec::new();
        for leaf in leaves {
            let Some(places) = places_of(groups, k, leaf) else { continue };
            match self.first.get(&places) {
                // what comes in the same group isn't there yet
                Some(x) if x.group != k => same.add((*leaf, places)),
                Some(_) => {}
                None => {
                    self.first.make_room();
                    self.first.insert(places, First { leaf: *leaf, group: k, slot: None });
                }
            }
        }
        if same.is_empty() || !is_all_unpacked(g, leaves, others, &same) {
            return;
        }
        for (leaf, places) in same {
            let first = self.first.get_mut(&places).unwrap();
            let slot = match first.slot {
                Some(slot) => slot,
                None => {
                    let slot = self.checksums.len();
                    self.checksums.add(AtomicU64::default());
                    first.slot = Some(slot);
                    here(&mut self.groups, first.group).lent.add((first.leaf, slot));
                    slot
                }
            };
            SAVED.fetch_add(leaf.size, Ordering::Relaxed);
            here(&mut self.groups, k).same.add((leaf, slot));
        }
    }
    /// That is all. Only what is needed from now on stays in memory.
    pub fn is_complete(&mut self) {
        self.first = HashMap::new();
    }
    /// What nobody has to restore in a group, and the checksums of that. Sorted by place.
    pub fn same(&self, k: usize) -> Vec<(Leaf, u64)> {
        let here = self.groups.get(&k).map_or(&[][..], |x| &x.same);
        heap::gather(here.iter().map(|(leaf, slot)| (*leaf, self.checksums[*slot].load(Ordering::Relaxed))))
    }
    /// A group has been restored. `checksum`: of one of the megabytes in it.
    pub fn learn(&self, k: usize, checksum: impl Fn(&Leaf) -> u64) {
        for (leaf, slot) in self.groups.get(&k).iter().flat_map(|x| &x.lent) {
            self.checksums[*slot].store(checksum(leaf), Ordering::Relaxed);
        }
    }
}
fn here(groups: &mut HashMap<usize, Here>, k: usize) -> &mut Here {
    groups.make_room();
    groups.entry(k).or_default()
}

/// Stands for all the places among what groups have from which this megabyte comes, in order. Those in its own group count as well. None if there is something that lies nowhere.
fn places_of(groups: &[Group], k: usize, leaf: &Leaf) -> Option<[u8; 32]> {
    let (mut all, mut sum) = (Vec::<(u64, u64)>::new(), 0);
    each_own(groups, k, leaf.at, leaf.at + leaf.size, &mut |s| {
        let place = groups[s.group].held + s.from;
        sum += s.size;
        match all.last_mut() {
            // however many copies it has been cut into
            Some((at, size)) if *at + *size == place => *size += s.size,
            _ => all.add((place, s.size)),
        }
    });
    if sum != leaf.size {
        return None;
    }
    let mut bytes: Vec<u8> = heap::list(16 * all.len());
    all.iter().for_each(|(at, size)| bytes.add_each(at.to_le_bytes().into_iter().chain(size.to_le_bytes())));
    Some(sha256(&bytes))
}
/// Whether every block is still unpacked if nobody asks for these megabytes, in case that files have all of the group: then all of it was, also what nobody needs.
fn is_all_unpacked(g: &Group, leaves: &[Leaf], others: &[(u64, u64)], same: &[(Leaf, [u8; 32])]) -> bool {
    if leaves.iter().map(|x| x.size).chain(others.iter().map(|x| x.1)).sum::<u64>() != g.raw_size {
        return true;
    }
    let (live, mut left, mut same) = (LiveMap::new(&g.repeats, g.whole()), Ranges::default(), same.iter().peekable());
    for x in leaves.iter().filter(|x| same.next_if(|s| s.0 == **x).is_none()) {
        left.add(x.at, x.size);
    }
    others.iter().for_each(|(at, size)| left.add(*at, *size));
    // what has been opened in files is there for these files only
    let remakes: Vec<&Remake> = heap::gather(g.remakes.iter().filter(|x| left.has_some_of(x)));
    for x in remakes {
        x.needs().into_iter().chain([(x.notes, x.notes_size)]).for_each(|(at, size)| left.add(at, size));
    }
    let mut has_words = false;
    let is_open = g.blocks.iter().filter(|b| b.codec != Codec::Dictionary).all(|b| {
        let mut is_asked_for = false;
        for p in &b.pieces {
            let mut is_mine = false;
            live.each(p.offset, p.size.into(), |at, n| is_mine |= left.touches(at, n));
            has_words |= is_mine && p.transform & WORDS != 0;
            is_asked_for |= is_mine;
        }
        is_asked_for
    });
    is_open && (has_words || g.blocks.iter().all(|b| b.codec != Codec::Dictionary))
}
