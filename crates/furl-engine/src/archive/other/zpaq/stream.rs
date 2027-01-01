//! ZPAQ archives of the older kind. A file is a segment of a block, or several that follow each other, and nothing but these says what there is.
use super::Budget;
use super::journal::{attributes_from, time_from};
use super::whole::Whole;
use crate::StopToken;
use crate::base::heap::Roomy;
use crate::base::pool::{Priority, for_tasks, works_for};
use crate::base::{Fault, Res};
use crate::codec::zpaq::Reader;

pub struct Segment {
    /// Its block in `Streamed::blocks`, and its place in there.
    pub block: u32,
    pub number: u32,
    /// Where it begins in its file, and how much it is.
    pub offset: u64,
    pub size: u64,
}
pub struct File {
    pub name: Vec<u8>,
    pub modified: u64,
    /// See `Item::attributes`. None if archives cannot have such a thing.
    pub attributes: Option<u32>,
    pub segments: core::ops::Range<usize>,
    pub size: u64,
    /// Something was damaged right behind what is there of it, so there may have been more.
    pub is_doubtful: bool,
}
#[derive(Default)]
pub struct Streamed {
    pub files: Vec<File>,
    pub segments: Vec<Segment>,
    /// Where they begin and end.
    pub blocks: Vec<core::ops::Range<u64>>,
    pub has_sums: bool,
    pub is_damaged: bool,
}

/// Goes through all of the archive. If it does not say how large its files are, their contents have to be unpacked for that.
pub fn read(whole: &Whole, stop: &StopToken) -> Res<Streamed> {
    let mut all = Streamed { has_sums: true, ..Default::default() };
    let mut unknown = Vec::new();
    let from = whole.begin();
    let mut r = Reader::new(whole.stretch(from, u64::MAX, stop));
    let mut is_lost = false;
    loop {
        let before = r.input.position();
        let is_there = match r.block() {
            Err(fault) if fault.is_damage() => {
                is_lost = true;
                continue;
            }
            r => r?,
        };
        let begin = if is_there { r.begin() } else { r.input.position() };
        // The format allows something else between blocks, but whoever makes such archives leaves nothing there. What is in one of them can be anything.
        is_lost |= ![before, before + 13].contains(&begin);
        let mut number = 0;
        let mut go_on = || -> Res<bool> {
            let Some(head) = r.segment()? else { return Ok(false) };
            let size = head.size();
            if is_lost {
                all.is_damaged = true;
                if let Some(last) = all.files.last_mut() {
                    last.is_doubtful = true;
                }
            }
            if !head.name.is_empty() || all.files.is_empty() || (is_lost && number == 0) {
                // "123 20261230120000 w32"
                let mut words = head.comment.split(|&b| b == b' ').skip(1);
                let modified =
                    words.next().and_then(|w| core::str::from_utf8(w).ok()?.parse().ok()).map_or(0, time_from);
                let attributes = words.next().map_or(Some(0), |w| {
                    let n: u32 = w.get(1..).and_then(|n| core::str::from_utf8(n).ok()?.parse().ok()).unwrap_or(0);
                    let [low, high, ..] = n.to_le_bytes();
                    attributes_from(&[w.first().copied().unwrap_or(0), low, high])
                });
                // without a name it is the end of something else
                let is_doubtful = is_lost && head.name.is_empty();
                let first = all.segments.len();
                all.files.add(File {
                    name: head.name,
                    modified,
                    attributes,
                    segments: first..first,
                    size: 0,
                    is_doubtful,
                });
            }
            is_lost = false;
            let block = all.blocks.len() as u32;
            if size.is_none() {
                unknown.add(block);
            }
            all.segments.add(Segment { block, number, offset: 0, size: size.unwrap_or(0) });
            all.files.last_mut().unwrap().segments.end += 1;
            number += 1;
            all.has_sums &= r.sum()?.is_some();
            Ok(true)
        };
        if !is_there {
            break;
        }
        let done = loop {
            match go_on() {
                Ok(true) => {}
                done => break done,
            }
        };
        match done {
            Err(fault) if !fault.is_damage() => return Err(fault),
            done => is_lost |= done.is_err(),
        }
        if number != 0 {
            all.blocks.add(from + begin..from + r.input.position());
        }
    }
    if is_lost {
        all.is_damaged = true;
        if let Some(last) = all.files.last_mut() {
            last.is_doubtful = true;
        }
    }
    unknown.dedup();
    all.find_sizes(whole, &unknown, stop)?;
    for file in &mut all.files {
        for segment in &mut all.segments[file.segments.clone()] {
            segment.offset = file.size;
            file.size = file.size.saturating_add(segment.size);
        }
    }
    Ok(all)
}
impl Streamed {
    /// Unpacks some blocks to see how much is in their segments. What is damaged shows later.
    fn find_sizes(&mut self, whole: &Whole, blocks: &[u32], stop: &StopToken) -> Res {
        if blocks.is_empty() {
            return Ok(());
        }
        let pool = for_tasks(blocks.len());
        // old ones can take hundreds of megabytes each
        let budget = Budget::new(pool.as_ref().map_or(1, |pool| pool.size()));
        let find = |k: usize| -> Res<Vec<u64>> {
            works_for(stop);
            let range = self.blocks[blocks[k] as usize].clone();
            let mut r = Reader::new(whole.stretch(range.start, range.end, stop));
            let mut sizes = Vec::new();
            let turn = budget.begin();
            r.block()?;
            match turn.take(r.plan().memory().saturating_add(1 << 20), stop) {
                // whoever wants to unpack it hears why that does not work, and the others are none the worse for it
                Err(Fault::Error(_)) => return Ok(sizes),
                done => done?,
            }
            while r.segment()?.is_some() {
                let mut size = 0;
                let done = r.unpack(&mut |data| {
                    size += data.len() as u64;
                    Ok(())
                });
                sizes.add(size);
                match done.and_then(|()| r.sum()) {
                    Err(fault) if fault.is_damage() => break,
                    done => _ = done?,
                }
            }
            Ok(sizes)
        };
        let mut all = Vec::new();
        all.resize_with(blocks.len(), Vec::new);
        match pool {
            Some(pool) => pool.each_of(&mut all, Priority::Normal, |k, to| find(k).map(|x| *to = x))?,
            None => all.iter_mut().enumerate().try_for_each(|(k, to)| find(k).map(|x| *to = x))?,
        }
        for s in &mut self.segments {
            if let Ok(k) = blocks.binary_search(&s.block)
                && let Some(&size) = all[k].get(s.number as usize)
            {
                s.size = size;
            }
        }
        Ok(())
    }
}
