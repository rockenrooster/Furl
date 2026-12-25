//! Cutting a group into pieces, and putting finished blocks in order: what the two ways of packing a group have in common.
//! The thorough one (`thorough`) passes all data of a kind through a chain of steps, the direct one (`direct`) makes every
//! block in one go.
use core::ops::Range;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::classify::{
    CELL, Look, Recurring, SHAPE_TRIAL, Survey, TRIAL, Trial, TrialSpace, count_words, stand_a_trial, try_matches,
    try_middle, try_numbers, try_sorting,
};
use super::group::{BlockSink, FilePart, Job, Owner, RawBytes, pack_small};
use super::index::{Block, Codec, Lane, LiveMap, Piece, Repeat};
use super::photos::Photo;
use super::sounds::Sound;
use crate::base::bytes::ByteWriter;
use crate::base::capture;
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy};
use crate::base::memory::{Arena, Stock, outside};
use crate::base::pool::{Pool, Priority, lock};
use crate::base::{Buffer, Res, trace};
use crate::codec::text::words::{Dictionary, WordCounter};
use crate::codec::{bwt, exe, lz, samples};
use crate::{Errc, Error};

/// A stretch of the group's live bytes that is all of one kind.
#[derive(Clone, Copy, Debug)]
pub struct Extent {
    pub offset: u64,
    pub size: u64,
    pub look: Look,
    /// How much of the text is prose.
    pub prose: u64,
}

/// The bytes of a piece, wherever they are.
#[derive(Default)]
pub enum Bytes {
    #[default]
    Nowhere,
    /// In the group's own memory, which the piece has to keep that long.
    There(RawBytes),
    /// A part of memory of its own.
    Own(Buffer<u8>, Range<usize>),
}

/// A piece on its way through the transforms.
pub struct Work {
    pub piece: Piece,
    pub look: Look,
    /// Text, some of it in UTF-16.
    pub wide: bool,
    /// To be replaced like words.
    pub separators: bool,
    /// Binary, for the most part packed already.
    pub dense: bool,
    /// So much is probably going to be left.
    pub percent: u8,
    pub data: Bytes,
    /// Of the group's memory, as long as it is needed.
    pub owner: Option<Arc<Owner>>,
    /// Operands taken out of code.
    pub side: Vec<u8>,
    pub regions: Vec<exe::Region>,
    /// Of a file's checksum: is made when the piece is read.
    pub leaf: Option<usize>,
    /// When it could be a picture or sound.
    pub shape: Option<samples::Shape>,
    /// It is one: whoever has made it says so.
    pub is_sound: bool,
}
impl Default for Work {
    fn default() -> Self {
        Self {
            piece: Piece::default(),
            look: Look::Binary,
            wide: false,
            separators: false,
            dense: false,
            percent: 25,
            data: Bytes::Nowhere,
            owner: None,
            side: Vec::new(),
            regions: Vec::new(),
            leaf: None,
            shape: None,
            is_sound: false,
        }
    }
}
impl Work {
    pub fn data(&self) -> &[u8] {
        match &self.data {
            Bytes::Nowhere => &[],
            Bytes::There(raw) => {
                assert!(self.owner.is_some(), "nobody keeps the group's memory");
                unsafe { raw.all() }
            }
            Bytes::Own(own, part) => &own[part.clone()],
        }
    }
    /// From here on its bytes are in that part of `own`.
    pub fn has(&mut self, own: Buffer<u8>, part: Range<usize>) {
        self.data = Bytes::Own(own, part);
        self.owner = None;
    }
    pub fn release(&mut self) {
        self.data = Bytes::Nowhere;
        self.owner = None;
    }
}

/// Puts finished blocks into the order they have in the group, whenever they are done, and passes them on as soon as
/// everything before them is there.
pub struct Sequence<'a> {
    sink: BlockSink<'a>,
    pool: &'a Pool,
    order: [Slot; Slot::ALL.len()],
    state: Mutex<Passing>,
}
/// Kinds of blocks, in the order that they have in the group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Slot {
    Dictionary,
    Text,
    MatchedText,
    Table,
    Samples,
    Photos,
    Code,
    Dense,
    Stored,
}
impl Slot {
    pub const ALL: [Slot; 9] = [
        Slot::Dictionary,
        Slot::Text,
        Slot::MatchedText,
        Slot::Table,
        Slot::Samples,
        Slot::Photos,
        Slot::Code,
        Slot::Dense,
        Slot::Stored,
    ];
}
impl Slot {
    /// With text at the end: the first blocks can go to the file while it is still being packed.
    pub const TEXT_LAST: [Slot; 9] = [
        Slot::Dictionary,
        Slot::Table,
        Slot::Samples,
        Slot::Photos,
        Slot::Code,
        Slot::Dense,
        Slot::Stored,
        Slot::Text,
        Slot::MatchedText,
    ];
}
/// What a block consists of in the archive.
pub enum Payload {
    Own(Buffer<u8>),
    /// Bytes of the group as they are, and who keeps them there.
    There(RawBytes, Arc<Owner>),
}
impl Payload {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Payload::Own(own) => own,
            Payload::There(raw, _) => unsafe { raw.all() },
        }
    }
}
type Done = Option<(Block, Payload)>;
#[derive(Default)]
struct Passing {
    blocks: Vec<Block>,
    size: u64,
    slots: [Vec<Done>; Slot::ALL.len()],
    known: [bool; Slot::ALL.len()],
    /// In the order of the archive.
    slot: usize,
    next: usize,
}
impl<'a> Sequence<'a> {
    pub fn new(sink: BlockSink<'a>, pool: &'a Pool, order: [Slot; Slot::ALL.len()]) -> Self {
        Self { sink, pool, order, state: Mutex::default() }
    }
    /// How many blocks a slot will have. Needed once for every slot before anything behind it can go on.
    pub fn expect(&self, slot: Slot, count: usize) -> Res {
        let mut s = lock(&self.state);
        s.slots[slot as usize].resize_with(count, || None);
        s.known[slot as usize] = true;
        self.pass_on(s)
    }
    pub fn put(&self, slot: Slot, index: usize, block: Block, payload: Payload) -> Res {
        let mut s = lock(&self.state);
        s.slots[slot as usize][index] = Some((block, payload));
        self.pass_on(s)
    }
    fn pass_on(&self, mut guard: MutexGuard<'_, Passing>) -> Res {
        struct Ready {
            number: usize,
            at: u64,
            payload: Option<Payload>,
        }
        let s = &mut *guard;
        let mut ready: Vec<Ready> = Vec::new();
        let before = s.size;
        while let Some(&slot) = self.order.get(s.slot).filter(|x| s.known[**x as usize]) {
            let list = &mut s.slots[slot as usize];
            if s.next == list.len() {
                s.slot += 1;
                s.next = 0;
                continue;
            }
            let Some((mut block, payload)) = list[s.next].take() else { break };
            s.next += 1;
            block.at = s.size;
            ready.add(Ready { number: s.blocks.len(), at: s.size, payload: Some(payload) });
            s.size += u64::from(block.size);
            s.blocks.add(block);
        }
        let bytes = s.size - before;
        drop(guard);
        let write = |x: &mut Ready| {
            // it goes as soon as it is written
            x.payload.take().map_or(Ok(()), |payload| (self.sink)(x.number, x.at, payload.bytes()))
        };
        // Many may have waited for a single one. That is a lot of work for one thread, at a time when others may have nothing
        // left to do.
        if bytes > 4 << 20 {
            return self.pool.each_of(&mut ready, Priority::Urgent, |_, x| write(x));
        }
        ready.iter_mut().try_for_each(write)
    }
    /// The blocks of the group and the size of all payloads.
    pub fn into_blocks(self) -> (Vec<Block>, u64) {
        let s = self.state.into_inner().unwrap_or_else(|e| e.into_inner());
        (s.blocks, s.size)
    }
}

/// The group and its division into pieces.
pub struct Pieces<'a> {
    pub raw: RawBytes,
    pub files: &'a [FilePart],
    pub live: LiveMap,
    pub job: Job<'a>,
    /// Where finished blocks go.
    pub sequence: &'a Sequence<'a>,
    /// Repeats that were not taken out.
    pub left: &'a [Repeat],
    /// They have a lane of their own. All of them are live.
    pub photos: &'a [Photo],
    /// What is known to be sound. Every one is an extent by itself.
    pub sounds: &'a [Sound],
    /// Where big files begin and end in the group, also those that lie in others. In order.
    pub borders: &'a [Border],
}
/// Neighbours in different files are hardly ever alike.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Border {
    pub at: u64,
    /// The file is so large that nothing outside of it may have a say in how it is packed.
    pub is_large: bool,
}

/// What becomes of neighbouring pieces of binary data. Programs go to LZ without questions, for the others a sample is
/// tried in different ways.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Fate {
    #[default]
    Matched,
    /// Looks random, but the same values come again all over the group, as in lists of keys and checksums. Only LZ that sees all
    /// of them makes something of that.
    Scattered,
    /// Sorted.
    Table,
    /// Pictures and sound.
    Samples,
    /// Shrinks by a few percent, like pictures by cameras, mostly where little is to be seen. Not worth more than the
    /// quickest way, but that much it is.
    Dense,
    Stored,
}
#[derive(Clone, Copy, Debug)]
pub struct Party {
    pub first: usize,
    pub last: usize,
    pub fate: Fate,
    /// What is probably going to be left.
    pub percent: u8,
    /// Contains machine code.
    code: bool,
    /// A sample had to be tried ...
    pub asked: bool,
    /// ... but only to see whether it is worth strong coding.
    small: bool,
}
/// For `Pieces::decide`: sorting is not considered at all.
pub const NEVER: u64 = !0;
/// Gets all parties before any sample is tried. What happens to those that are not `asked` is clear by then, and their
/// pieces can be taken away.
pub type Certain<'a> = &'a mut dyn FnMut(&[Party], &mut [Work]) -> Res;

impl<'a> Pieces<'a> {
    /// What is left between the repeats and the photos, neighbours of the same kind joined.
    pub fn extents(&self, survey: &Survey) -> Vec<Extent> {
        let mut out: Vec<Extent> = Vec::new();
        let mut photos = self.photos.iter().peekable();
        for c in survey.cells() {
            let look = c.look();
            let mut at = c.offset;
            while at < c.end() {
                while photos.next_if(|x| x.end() <= at).is_some() {}
                // up to the next photo, or to the end of the one that is here
                let (stop, is_photo) = match photos.peek() {
                    Some(x) if x.at <= at => (x.end(), true),
                    Some(x) => (x.at, false),
                    None => (u64::MAX, false),
                };
                let stop = stop.min(c.end());
                let offset = self.live.live_at(at);
                let size = if is_photo { 0 } else { self.live.live_at(stop) - offset };
                at = stop;
                if size == 0 {
                    continue;
                }
                let prose = if look == Look::Prose { size } else { 0 };
                match out.last_mut() {
                    Some(last)
                        if (last.look == look || (last.look.is_text() && look.is_text()))
                            && last.offset + last.size == offset =>
                    {
                        last.size += size;
                        last.prose += prose;
                    }
                    _ => out.add(Extent { offset, size, look, prose }),
                }
            }
        }
        if self.sounds.is_empty() { out } else { self.set_sounds_apart(out) }
    }
    fn set_sounds_apart(&self, extents: Vec<Extent>) -> Vec<Extent> {
        let mut out = Vec::new();
        let mut sounds = self.sounds.iter().peekable();
        for e in extents {
            let (mut at, end) = (e.offset, e.offset + e.size);
            while at < end {
                while sounds.next_if(|x| x.end() <= at).is_some() {}
                let next = sounds.peek().map_or((end, end), |x| (x.offset.clamp(at, end), x.end().min(end)));
                if next.0 > at {
                    let size = next.0 - at;
                    out.add(Extent { offset: at, size, look: e.look, prose: e.prose.min(size) });
                }
                at = next.1.max(next.0);
            }
        }
        let sound = |x: &Sound| Extent { offset: x.offset, size: x.size, look: Look::Binary, prose: 0 };
        out.add_each(self.sounds.iter().map(sound));
        out.sort_unstable_by_key(|e| e.offset);
        out
    }
    /// How the samples of a piece lie, if it is known to be sound.
    pub fn shape_of(&self, p: &Piece) -> Option<samples::Shape> {
        let i = self.sounds.partition_point(|x| x.end() <= p.offset);
        self.sounds.get(i).filter(|x| x.offset <= p.offset).map(|x| x.shape_at(p.offset))
    }

    /// Tells what kind of text every piece is, and which binary ones are dense: neighbours of all kinds have been joined.
    /// Separators are not decided on here, because pieces only have contexts in common if they are treated alike.
    pub fn look_closer(&self, works: &mut [Work], survey: &Survey) {
        let live = |raw| self.live.live_at(raw);
        let mut cells = survey.cells();
        for w in works {
            let (from, to) = (w.piece.offset, w.piece.offset + u64::from(w.piece.size));
            while cells.first().is_some_and(|c| live(c.end()) <= from) {
                cells = &cells[1..];
            }
            let (mut prose, mut dense, mut wide) = (0, 0, false);
            for c in cells {
                let begin = live(c.offset);
                if begin >= to {
                    break;
                }
                let (a, b) = (begin.max(from), live(c.end()).min(to));
                if a >= b {
                    continue;
                }
                let x = c.seen();
                prose += if x.look == Look::Prose { b - a } else { 0 };
                dense += if x.dense { b - a } else { 0 };
                wide |= x.wide;
            }
            let size = u64::from(w.piece.size);
            if w.look.is_text() {
                w.wide = wide;
                w.look = if prose * 2 > size { Look::Prose } else { Look::Text };
            } else {
                w.dense = dense * 4 > size * 3;
            }
        }
    }

    /// Pieces of about `size` bytes, or up to that with `at_most`. All of them begin at the same place within numbers of up
    /// to sixteen bytes: sounds are full of them.
    pub fn cut(e: &Extent, size: u64, out: &mut Vec<Work>, at_most: bool) {
        let parts = if at_most {
            e.size.div_ceil(size)
        } else {
            ((e.size + size / 2) / size).max(e.size.div_ceil(lz::MAX_BLOCK as u64))
        };
        const { assert!(lz::MAX_BLOCK.is_multiple_of(16) && crate::codec::quick::MAX_BLOCK.is_multiple_of(16)) };
        let border = |i: u64| (e.size * i / parts).next_multiple_of(16).min(e.size);
        for i in 0..parts {
            let (a, b) = (border(i), border(i + 1));
            out.add(Work {
                piece: Piece { offset: e.offset + a, size: (b - a) as u32, ..Default::default() },
                look: e.look,
                separators: e.prose * 4 > e.size * 3,
                ..Default::default()
            });
        }
    }

    /// Cuts binary data where big files begin and end: neighbours rarely have the same alignment.
    pub fn end_at_files(&self, extents: &[Extent]) -> Vec<Extent> {
        let mut borders = self.borders.iter().map(|b| self.live.live_at(b.at)).peekable();
        let mut out = Vec::new();
        for e in extents {
            let (mut at, end) = (e.offset, e.offset + e.size);
            while at < end {
                while borders.next_if(|&b| b <= at).is_some() {}
                let stop = borders.peek().map_or(end, |&b| b.min(end));
                out.add(Extent { offset: at, size: stop - at, look: e.look, prose: 0 });
                at = stop;
            }
        }
        out
    }

    /// What samples a piece could consist of. `bytes`: what is there from `at` on. `copy(from, to)` gets some more of it from any other place.
    pub fn guess_shape(
        size: usize, at: usize, bytes: &[u8], copy: &dyn Fn(usize, &mut [u8]), arenas: &Stock<Arena>, sees_all: bool,
    ) -> Option<samples::Shape> {
        const PLACES: usize = 8;
        const SOME: usize = 8 << 10;
        let stands = |shape: samples::Shape| {
            // what pictures gain from the row above does not show in so little
            if shape.row != 0 || size < 2 * PLACES * SOME {
                return true;
            }
            let _span = trace::span("trial");
            let arena = arenas.take();
            let _use = unsafe { arena.enter() };
            // whole samples from all over the piece, joined as if they followed each other
            let frame = usize::from(shape.width) * usize::from(shape.channels);
            let n = SOME / frame * frame;
            let mut sample = Buffer::<u8>::with_size(PLACES * n);
            for (i, to) in sample.chunks_exact_mut(n).enumerate() {
                let place = (size - n - 64) * i / (PLACES - 1);
                copy(place + shape.from(at, place).skip as usize, to);
            }
            sample.clear_slack();
            stand_a_trial(&sample, &samples::Shape { skip: 0, ..shape }, sees_all, &mut TrialSpace::default())
        };
        let found = samples::guess(bytes);
        found.bold.filter(|x| stands(*x)).or(found.plain)
    }

    /// Where neighbouring pieces begin and end in the group.
    fn place_of(&self, works: &[Work]) -> (u64, u64) {
        let (Some(first), Some(last)) = (works.first(), works.last()) else { return (0, 0) };
        let end = self.live.raw_at(last.piece.offset + u64::from(last.piece.size) - 1) + 1;
        (self.live.raw_at(first.piece.offset), end)
    }
    /// Whether distant repeats make up more than a few percent of neighbouring pieces.
    fn repeats_much(&self, works: &[Work]) -> bool {
        let (begin, end) = self.place_of(works);
        let left = &self.left[self.left.partition_point(|r| r.to + r.size <= begin)..];
        let here = left.iter().take_while(|r| r.to < end);
        let bytes: u64 = here.map(|r| (r.to + r.size).min(end).wrapping_sub(r.to.max(begin))).sum();
        bytes * 32 > end - begin
    }

    /// The place of a piece in the file it begins in, which keeps addresses in programs consistent between pieces.
    pub fn place_in_file(&self, p: &Piece) -> u32 {
        let at = self.live.raw_at(p.offset);
        match self.files.partition_point(|f| f.offset <= at) {
            0 => at as u32,
            i => (at - self.files[i - 1].offset + self.files[i - 1].file_offset) as u32,
        }
    }

    /// Looks for machine code. What the filter gets is in order, whatever the guesses about the data were.
    pub fn find_code(bytes: &[u8], place: u32, regions: &mut Vec<exe::Region>) {
        exe::find_code(bytes, place, regions);
        let mut end = 0;
        for r in &*regions {
            let begin = r.offset as usize;
            if r.size == 0 || begin < end || begin + r.size as usize > bytes.len() {
                return regions.clear();
            }
            end = begin + r.size as usize;
        }
    }

    /// `sample` brings bytes from the middle of a piece, or all of them; for code no more than `seen` bytes of each have been
    /// looked at. Pieces that look like pictures agree on their rows. Sorting is only considered for `least` neighbouring
    /// bytes and more. `together`: neighbours of one kind get one answer for up to so many bytes.
    pub fn decide(
        &self, survey: &Survey, works: &mut [Work],
        sample: impl for<'b> Fn(&'b Work, &'b mut Buffer<u8>) -> &'b [u8] + Sync, seen: usize, least: u64,
        (effort, together): (lz::Effort, u64), arenas: &Stock<Arena>, certain: Option<Certain<'_>>,
    ) -> Res<Vec<Party>> {
        let mut parties: Vec<Party> = Vec::new();
        let mut asked: Vec<usize> = Vec::new();
        // the thorough LZ sees all that goes there, and it does it no good to lose some of that
        let counts = |b: &&Border| b.is_large && effort == lz::Effort::Quick;
        let large: Vec<u64> = heap::gather(self.borders.iter().filter(counts).map(|b| self.live.live_at(b.at)));
        // pieces between the same two have the same number
        let region = |w: &Work| large.partition_point(|b| *b <= w.piece.offset);
        let mut i = 0;
        while i < works.len() {
            let (look, shaped, dense) = (works[i].look, works[i].shape.is_some(), works[i].dense);
            let most = if look == Look::Random { together.max(8 << 20) } else { together };
            let mut p =
                Party { first: i, last: i, fate: Fate::Matched, percent: 40, code: false, asked: false, small: false };
            let (mut size, mut code, mut checked) = (0, 0, 0);
            let here = region(&works[i]);
            while let Some(w) = works.get(i) {
                let n = u64::from(w.piece.size);
                let alike = w.look == look && w.shape.is_some() == shaped && w.dense == dense;
                // no two sounds are alike, and hardly two parts of one
                let alone = w.is_sound || works[p.first].is_sound;
                if !alike || (size != 0 && (alone || size + n > most || region(w) != here)) {
                    break;
                }
                size += n;
                checked += n.min(seen as u64);
                code += w.regions.iter().map(|r| u64::from(r.size)).sum::<u64>();
                p.code |= !w.regions.is_empty();
                i += 1;
            }
            p.last = i;
            if shaped {
                agree_on_row(&mut works[p.first..p.last]);
            }
            if look == Look::Random && size < 4 * CELL {
                p.fate = Fate::Dense; // crumbs of what is packed already
            } else if works[p.first].is_sound && effort == lz::Effort::Quick {
                p.fate = Fate::Samples;
            } else if look == Look::Random || shaped || (code * 8 <= checked && size >= least) {
                p.asked = true;
            } else if effort == lz::Effort::Quick && least != NEVER && code * 8 <= checked {
                // Too little for a close look, but strong coding may be wasted on it: that shows quickly.
                p.asked = true;
                p.small = true;
            }
            if p.asked {
                asked.add(parties.len());
            }
            parties.add(p);
        }
        if let Some(certain) = certain {
            certain(&parties, works)?;
        }
        let works = &*works;
        let recurring = Recurring::find(survey, &self.live, self.job.pool)?;
        let middle = |k: usize| {
            let p = &parties[asked[k]];
            &works[(p.first + p.last) / 2]
        };
        // Calls f(work, sample, space) for a question.
        fn answer<R>(
            job: &Job, arenas: &Stock<Arena>, w: &Work,
            sample: &impl for<'b> Fn(&'b Work, &'b mut Buffer<u8>) -> &'b [u8],
            f: impl FnOnce(&Work, &[u8], &mut TrialSpace) -> R,
        ) -> Res<R> {
            job.check()?;
            let _span = trace::span("trial");
            let arena = arenas.take();
            let _use = unsafe { arena.enter() };
            let mut room = Buffer::new();
            Ok(f(w, sample(w, &mut room), &mut TrialSpace::default()))
        }
        let mut trials = heap::filled(Trial::default(), asked.len());
        if effort != lz::Effort::Quick {
            self.job.pool.each_of(&mut trials, Priority::Urgent, |k, t| {
                *t = answer(&self.job, arenas, middle(k), &sample, |w, bytes, space| {
                    let most = if w.shape.is_some() { SHAPE_TRIAL } else { TRIAL };
                    try_middle(bytes, most, w.shape.as_ref(), effort, space)
                })?;
                Ok(())
            })?;
        } else {
            // Everything else may have to wait for this, so all ways are tried side by side, the slowest first.
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Way {
                Sorting,
                Numbers,
                Matches,
            }
            const WHOLE: u64 = TRIAL as u64;
            let mut list: Vec<(Way, usize, u64)> = Vec::new();
            for way in [Way::Sorting, Way::Numbers, Way::Matches] {
                for k in 0..asked.len() {
                    let w = middle(k);
                    let useful = match way {
                        Way::Sorting => w.look != Look::Random && !w.dense && !parties[asked[k]].small,
                        Way::Numbers => w.shape.is_some(),
                        Way::Matches => true,
                    };
                    if useful {
                        list.add((way, k, WHOLE));
                    }
                }
            }
            self.job.pool.each_of(&mut list, Priority::Urgent, |_, (way, k, result)| {
                let small = parties[asked[*k]].small;
                *result = answer(&self.job, arenas, middle(*k), &sample, |w, mut bytes, space| {
                    if small {
                        bytes = &bytes[..bytes.len().min(TRIAL / 4)];
                    } else if *way != Way::Numbers && w.shape.is_some() {
                        // numbers are known sooner, and all ways need the same chance
                        let n = bytes.len().min(SHAPE_TRIAL);
                        bytes = &bytes[(bytes.len() - n) / 2..][..n];
                    }
                    let size = match way {
                        Way::Sorting => try_sorting(bytes, space),
                        Way::Numbers => try_numbers(bytes, w.shape.as_ref().unwrap(), space),
                        Way::Matches => try_matches(bytes, w.look == Look::Random || w.dense || small, space),
                    };
                    size * WHOLE / bytes.len() as u64
                })?;
                Ok(())
            })?;
            trials.fill(Trial { raw: WHOLE, sorted: WHOLE, matched: WHOLE, predicted: WHOLE, hopeless: false });
            for (way, k, result) in list {
                let t = &mut trials[k];
                *match way {
                    Way::Sorting => &mut t.sorted,
                    Way::Numbers => &mut t.predicted,
                    Way::Matches => &mut t.matched,
                } = result;
            }
            for t in &mut trials {
                t.hopeless = t.best() * 100 > t.raw * 98;
            }
        }
        for (t, &i) in trials.iter().zip(&asked) {
            let next_to_code = parties[i.saturating_sub(1)..parties.len().min(i + 2)].iter().any(|p| p.code);
            let p = &mut parties[i];
            let own = &works[p.first..p.last];
            // a short sample says little about a sound, unless that is so simple that LZ hardly leaves anything of it
            let lane = if own[0].is_sound && t.predicted <= t.sorted.min(t.matched) * 4 {
                Lane::Samples
            } else {
                t.verdict(next_to_code, effort != lz::Effort::Quick)
            };
            p.fate = match lane {
                Lane::Samples => Fate::Samples,
                Lane::Table if least != NEVER => Fate::Table,
                _ => Fate::Matched,
            };
            // a sample does not show what repeats at a distance
            let left = t.best() * 100 / t.raw.max(1);
            let comes_again = if left < 50 || least == NEVER { 0 } else { recurring.percent(self.place_of(own)) };
            if p.fate == Fate::Samples && comes_again >= 60 {
                p.fate = Fate::Matched;
            }
            if p.fate != Fate::Samples && comes_again >= if t.hopeless { 5 } else { 25 } {
                p.fate = Fate::Scattered;
            } else if t.hopeless && !self.repeats_much(own) {
                p.fate = if own[0].look == Look::Random { Fate::Stored } else { Fate::Dense };
            } else if effort == lz::Effort::Quick && p.fate == Fate::Matched && t.matched * 10 > t.raw * 9 {
                // photographs and the like: strong coding takes many times as long and gains a percent at most
                p.fate = Fate::Dense;
            }
            p.percent = left as u8;
        }
        Ok(parties)
    }

    /// Without its position in the group.
    pub fn finish(codec: Codec, lane: Lane, pieces: Vec<Piece>, payload: &[u8]) -> Block {
        Block { codec, lane, at: 0, size: payload.len() as u32, check: hash_leaf(payload, 0) as u32, pieces }
    }
}

/// Rows of a picture are found piece by piece, which goes wrong now and then: the majority is right.
fn agree_on_row(works: &mut [Work]) {
    // rows are counted in samples, so only pieces with the same ones have a say
    let Some(first) = works[0].shape else { return };
    let is_one = |s: &samples::Shape| s.is_like(&first);
    let mut votes: BTreeMap<u32, usize> = BTreeMap::new();
    for row in works.iter().filter_map(|w| w.shape).filter(is_one).map(|s| s.row).filter(|&row| row != 0) {
        *votes.entry(row).or_default() += 1;
    }
    // the first of those that have the most
    let Some((&row, &count)) = votes.iter().rev().max_by_key(|v| v.1) else { return };
    if count * 2 < works.len() || count < 2 {
        return;
    }
    for s in works.iter_mut().filter_map(|w| w.shape.as_mut()).filter(|s| is_one(s)) {
        s.row = row;
    }
}
#[test]
fn rows_of_the_same_samples() {
    let shape = |width, row| samples::Shape { width, row, ..Default::default() };
    let after = |all: &[samples::Shape]| {
        let mut works: Vec<Work> = all.iter().map(|s| Work { shape: Some(*s), ..Default::default() }).collect();
        agree_on_row(&mut works);
        assert!(works.iter().all(|w| w.shape.unwrap().valid()));
        works.iter().map(|w| w.shape.unwrap().row).collect::<Vec<_>>()
    };
    assert_eq!(after(&[shape(2, 100), shape(2, 0), shape(2, 100), shape(2, 200)]), [100; 4]);
    assert_eq!(after(&[shape(2, 100), shape(1, 300), shape(2, 100)]), [100, 300, 100]);
    // samples of four bytes never have any
    assert_eq!(after(&[shape(4, 0), shape(2, 199), shape(2, 199), shape(2, 199)]), [0, 199, 199, 199]);
}

// ---- payloads

pub const fn part_begin(symbols: usize, part: usize, parts: usize) -> usize {
    symbols * part / parts
}
/// How many places the restoring can begin at: enough for a whole team of threads, each following many at once.
pub fn lanes_for(symbols: usize) -> usize {
    (symbols >> 14).clamp(1, bwt::MAX_LANES)
}
/// One behind the other, in memory that outlasts the task.
pub fn joined(parts: &[&[u8]]) -> Buffer<u8> {
    let _lasting = outside();
    let mut out = Buffer::with_size(parts.iter().map(|p| p.len()).sum());
    let mut at = 0;
    for p in parts {
        out[at..at + p.len()].copy_from_slice(p);
        at += p.len();
    }
    out
}

/// The payload of a sorted block: the symbols in their new order, coded in parts that can be decoded side by side. `parts`
/// cut them as evenly as possible; an empty one goes out as it is.
///
/// Number of symbols, lanes, starts, number of parts, their sizes, parts.
pub fn sorted_payload(symbols: &[u8], starts: &[u32], parts: &[&[u8]]) -> Buffer<u8> {
    let n = symbols.len();
    let mut head = ByteWriter::new();
    head.number(n as u64);
    head.number(starts.len() as u64);
    for start in starts {
        head.bytes(&start.to_le_bytes());
    }
    head.number(parts.len() as u64);
    for part in parts {
        head.number(part.len() as u64);
    }
    let mut all = vec![head.data()];
    for (k, part) in parts.iter().enumerate() {
        let plain = &symbols[part_begin(n, k, parts.len())..part_begin(n, k + 1, parts.len())];
        all.add(if part.is_empty() { plain } else { part });
    }
    joined(&all)
}

/// The payload of a block of matches: size of the coded data (0: the content follows as it is), data, operands of every
/// filtered piece.
pub fn matched_payload(content: &[u8], coded: &[u8], sides: &ByteWriter) -> Buffer<u8> {
    let mut head = ByteWriter::new();
    head.number(coded.len() as u64);
    joined(&[head.data(), if coded.is_empty() { content } else { coded }, sides.data()])
}

/// The payload of a block of numbers.
pub fn samples_payload(
    bytes: &[u8], s: &samples::Shape, room: &mut Buffer<u8>, space: &mut samples::Workspace,
) -> Res<Buffer<u8>> {
    room.resize(samples::bound(bytes.len()));
    let mut s = *s;
    // only a sample of it may have been seen; single bytes are always possible
    if !s.settle(bytes) || !s.valid() {
        s = samples::Shape { width: 1, channels: (s.channels * s.width).min(4), skip: s.skip, ..Default::default() };
    }
    let size = unsafe { samples::encode(bytes.as_ptr(), bytes.len(), &s, room.mut_ptr(), space) };
    if size == 0 {
        return Err(Error::new(Errc::Io, "samples", "").into()); // bound() holds for any input
    }
    let mut head = ByteWriter::new();
    let flags = u32::from(s.big) | u32::from(s.negative) << 1;
    head.byte(u32::from(s.width - 1) | flags << 2 | u32::from(s.channels - 1) << 4);
    if s.width > 2 {
        head.byte(u32::from(s.float) | u32::from(s.rest) << 1 | u32::from(s.gain != 0) << 2);
        head.byte(u32::from(s.scale as u8));
        if s.gain != 0 {
            head.bytes(&s.gain.to_le_bytes());
        }
    }
    head.number(s.row.into());
    head.number(s.skip.into());
    Ok(joined(&[head.data(), &room[..size]]))
}

// ---- what the codecs were given, for tools/lab.py

pub fn name_of(lane: Lane) -> &'static str {
    match lane {
        Lane::Text => "text",
        Lane::Table => "table",
        Lane::Code => "code",
        _ => "dense",
    }
}
/// A sorted block before and after sorting, and its coded parts.
pub fn record_sorting(lane: Lane, plain: &[u8], symbols: &[u8], coded: &[&[u8]]) {
    let (n, parts, kind) = (symbols.len(), coded.len(), name_of(lane));
    let mut sum = 0;
    for (k, c) in coded.iter().enumerate() {
        let part = &symbols[part_begin(n, k, parts)..part_begin(n, k + 1, parts)];
        let size = if c.is_empty() { part.len() } else { c.len() };
        capture::put(&format!("runs.{kind}"), &[size as u32], part);
        sum += size;
    }
    capture::put(&format!("sorted.{kind}"), &[parts as u32, sum as u32], plain);
}
/// Numbers in all the shapes that were tried, and the size of the smallest payload.
pub fn record_samples(bytes: &[u8], shapes: &[samples::Shape], size: usize) {
    let width = |s: &samples::Shape| u32::from(s.width) | u32::from(s.float) << 8;
    let of = |s: &samples::Shape| [width(s), s.big.into(), s.negative.into(), s.channels.into(), s.row, s.skip];
    let numbers: Vec<u32> = [size as u32].into_iter().chain(shapes.iter().flat_map(of)).collect();
    capture::put("samples.any", &numbers, bytes);
}

// ---- words

/// How often a word has to occur in so much text to be worth a code: the more there is, the more words lie in passages
/// that repeat others, where they cost next to nothing anyway.
pub fn least_count(text: u64) -> u32 {
    (text >> 22).clamp(8, 16) as u32
}

/// Finds the words of a group's text that are worth a code. Looks at samples, repeats included. `closed`: what comes from other groups or is
/// made again. Only if that is nearly everything it is left out: a list of its words would take more than what is left of the text.
///
/// # Safety
/// The bytes stay for as long as this takes.
pub unsafe fn choose_words(raw: RawBytes, survey: &Survey, closed: &[Repeat], job: &Job) -> Res<Dictionary> {
    let copied: u64 = closed.iter().map(|c| c.size).sum();
    let closed = if copied * 4 > raw.len() as u64 * 3 { closed } else { &[] };
    let is_own = |at: usize, size: usize| {
        let first = closed.partition_point(|c| c.end() <= at as u64);
        closed.get(first).is_none_or(|c| c.to >= (at + size) as u64)
    };
    let total = survey.text().saturating_sub(if closed.is_empty() { 0 } else { copied });
    let every = if total > 64 << 20 {
        8
    } else if total > 8 << 20 {
        4
    } else {
        1
    };
    const BATCH: usize = 128;
    let mut samples = survey.text_samples(every);
    samples.retain(|&(at, size, _)| is_own(at, size));
    let mut counts: Vec<WordCounter> = Vec::new();
    counts.resize_with(samples.len().div_ceil(BATCH), WordCounter::default);
    job.pool.each_of(&mut counts, Priority::Urgent, |b, counts| {
        job.check()?;
        let _span = trace::span("count");
        for &(at, size, x) in &samples[b * BATCH..samples.len().min((b + 1) * BATCH)] {
            count_words(raw.part(at, size), x, counts);
        }
        Ok(())
    })?;
    let _span = trace::span("dictionary");
    Dictionary::build(&counts, every as u32, least_count(total), job.pool)
}

/// Codes the words of the group's text, if there are any.
pub fn put_dictionary(words: &Dictionary, sequence: &Sequence) -> Res {
    sequence.expect(Slot::Dictionary, usize::from(!words.is_empty()))?;
    if words.is_empty() {
        return Ok(());
    }
    let payload = Buffer::copy_of(&pack_small(&words.serialize()));
    let block = Pieces::finish(Codec::Dictionary, Lane::Text, Vec::new(), &payload);
    sequence.put(Slot::Dictionary, 0, block, Payload::Own(payload))
}
