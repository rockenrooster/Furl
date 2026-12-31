//! Cutting a group into pieces, and putting finished blocks in order: what the two ways of packing a group have in common.
//! The thorough one (`thorough`) passes all data of a kind through a chain of steps, the direct one (`direct`) makes every
//! block in one go.
use core::ops::Range;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::classify::{
    CELL, CLOSE_TRIAL, Look, Neighbours, Numbers, Recurring, SHAPE_TRIAL, Survey, TRIAL, Trial, TrialSpace,
    count_words, is_table_in_more, needs_strong_coding, stand_a_trial, try_matches, try_middle, try_numbers,
    try_sorting, try_sound,
};
use super::group::{BlockSink, FilePart, Job, Owner, RawBytes, pack_small};
use super::index::{Block, CODE, Codec, Lane, LiveMap, Piece, Repeat, TARGETS};
use super::photos::Photo;
use super::sounds::Known;
use crate::base::bytes::ByteWriter;
use crate::base::capture;
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy};
use crate::base::memory::{Arena, Stock, outside};
use crate::base::pool::{Pool, Priority, lock};
use crate::base::{Apart, Buffer, Res, trace};
use crate::codec::text::words::{Dictionary, WordCounter};
use crate::codec::{bwt, columns, exe, lz, samples, targets};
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

/// What programs go through before the search for repeats.
#[derive(Default)]
pub struct Filter {
    /// Much memory, which most pieces do not need.
    encoder: Option<exe::Encoder>,
    aside: Buffer<u8>,
    /// What becomes of a piece, never more than it was, and what stands beside it.
    pub main: Buffer<u8>,
    pub side: Vec<u8>,
}
impl Filter {
    /// Takes operands out of instructions for x86, and tables. In programs for ARM64 calls say whom they call, before that. `bytes`: a piece that begins at this
    /// place in its file, and `regions` what has been found in it. Returns which transforms that was; 0: there was nothing to do.
    pub fn run(&mut self, bytes: &[u8], place: u32, regions: &[exe::Region]) -> u8 {
        self.main.resize(bytes.len());
        let mut main = core::mem::take(&mut self.main);
        let (done, size) = unsafe { self.run_to(bytes, place, regions, main.mut_ptr()) };
        main.resize(size);
        self.main = main;
        done
    }
    /// The same, but what becomes of the piece goes to `to`. Returns its size as well.
    ///
    /// # Safety
    /// There is room for the piece and `SLACK` more bytes.
    pub unsafe fn run_to(&mut self, bytes: &[u8], place: u32, regions: &[exe::Region], to: *mut u8) -> (u8, usize) {
        let mut calls = Vec::new();
        if !regions.iter().any(|r| r.kind.is_code()) {
            targets::find(bytes, place, &mut calls);
        }
        let mut list = Vec::new();
        let bytes = if calls.is_empty() {
            bytes
        } else {
            self.aside.resize(bytes.len());
            self.aside.copy_from_slice(bytes);
            self.aside.clear_slack();
            targets::apply(&mut self.aside, place, &calls, &mut list);
            &self.aside[..]
        };
        if regions.is_empty() {
            if calls.is_empty() {
                return (0, 0);
            }
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
            let size = bytes.len();
            self.side = list;
            return (TARGETS, size);
        }
        let size = self.encoder.get_or_insert_default().encode_to(bytes, regions, to, &mut self.side);
        if calls.is_empty() {
            return (CODE, size);
        }
        let mut both = ByteWriter::new();
        both.sized(&self.side);
        both.bytes(&list);
        self.side = both.into_data();
        (CODE | TARGETS, size)
    }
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
    /// Where the piece begins that this one was cut out of.
    pub part_of: Option<u64>,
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
    /// When it could be records of numbers, and how many thousandths of it that would leave.
    pub table: Option<(columns::Layout, u32)>,
    /// Whether that is worth it is still open: whoever packs the piece tries both.
    pub is_open: bool,
    /// Whoever has made it says so: it is sound, or it is a picture.
    pub is_sound: bool,
    pub is_picture: bool,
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
            part_of: None,
            data: Bytes::Nowhere,
            owner: None,
            side: Vec::new(),
            regions: Vec::new(),
            leaf: None,
            shape: None,
            table: None,
            is_open: false,
            is_sound: false,
            is_picture: false,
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
    /// `at`: where the bytes begin that are to be tried.
    fn numbers(&self, at: usize) -> Option<Numbers<'_>> {
        self.shape.as_ref().map(Numbers::Samples).or(self.table.as_ref().map(|t| Numbers::Table(&t.0, at)))
    }
    /// Whether both may be tables, or samples, or none of that.
    fn is_like(&self, other: &Self) -> bool {
        self.shape.is_some() == other.shape.is_some()
            && match (&self.table, &other.table) {
                (Some((a, left)), Some((b, other))) => a.record() == b.record() && left.abs_diff(*other) * 8 <= *left,
                (a, b) => a.is_none() && b.is_none(),
            }
    }
    /// Cuts a piece that is open into parts of up to `most` bytes, each of which can go its own way.
    pub fn divide(self, most: usize, out: &mut Vec<Self>) {
        let size = self.data().len();
        let count = size.div_ceil(most);
        // as in `Pieces::cut()`
        let border = |i: usize| (size * i / count).next_multiple_of(16).min(size);
        for i in 0..count {
            let (from, to) = (border(i), border(i + 1));
            let mut part = Self {
                piece: Piece { offset: self.piece.offset + from as u64, size: (to - from) as u32, ..self.piece },
                look: self.look,
                separators: self.separators,
                part_of: Some(self.piece.offset),
                ..Self::default()
            };
            match &self.data {
                Bytes::There(all) => {
                    part.data = Bytes::There(RawBytes::new(all.ptr().wrapping_add(from), to - from));
                    part.owner = self.owner.clone();
                }
                _ => {
                    let mut own = Buffer::copy_of(&self.data()[from..to]);
                    own.clear_slack();
                    part.has(own, 0..to - from);
                }
            }
            out.add(part);
        }
    }
    /// Whether `next` is the next part of the same piece.
    pub fn goes_on_in(&self, next: &Self) -> bool {
        self.part_of.is_some()
            && self.part_of == next.part_of
            && self.piece.offset + u64::from(self.piece.size) == next.piece.offset
    }
    /// Whether the next part has the same numbers, seen from there.
    pub fn is_same_in(&self, next: &Self) -> bool {
        let size = self.piece.size as usize;
        match (&self.table, &next.table) {
            (Some((a, _)), Some((b, _))) => a.moved(size as i64) == b.moved(0),
            (None, None) => match (&self.shape, &next.shape) {
                (Some(a), Some(b)) => {
                    let (a, frame) = (a.moved(size), u32::from(a.width) * u32::from(a.channels));
                    samples::Shape { skip: a.skip % frame, ..a } == samples::Shape { skip: b.skip % frame, ..*b }
                }
                _ => false,
            },
            _ => false,
        }
    }
    /// Appends the next part.
    pub fn join(&mut self, next: Self) {
        let (a, b) = (self.data().len(), next.data().len());
        match (&self.data, &next.data) {
            (Bytes::There(x), Bytes::There(_)) => self.data = Bytes::There(RawBytes::new(x.ptr(), a + b)),
            _ => {
                let mut own = Buffer::with_size(a + b);
                own[..a].copy_from_slice(self.data());
                own[a..].copy_from_slice(next.data());
                own.clear_slack();
                self.has(own, 0..a + b);
            }
        }
        self.percent = ((usize::from(self.percent) * a + usize::from(next.percent) * b) / (a + b).max(1)) as u8;
        self.piece.size += next.piece.size;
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
    MixedText,
    Table,
    Samples,
    Photos,
    Code,
    Dense,
    Stored,
}
impl Slot {
    pub const ALL: [Slot; 10] = [
        Slot::Dictionary,
        Slot::Text,
        Slot::MatchedText,
        Slot::MixedText,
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
    pub const TEXT_LAST: [Slot; 10] = [
        Slot::Dictionary,
        Slot::Table,
        Slot::Samples,
        Slot::Photos,
        Slot::Code,
        Slot::Dense,
        Slot::Stored,
        Slot::Text,
        Slot::MatchedText,
        Slot::MixedText,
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
    /// All blocks of a slot that others in front of it have held up: every one if nobody has said how many the first slot has.
    pub fn held_up(&self, slot: Slot) -> Vec<(Block, Payload)> {
        heap::gather(core::mem::take(&mut lock(&self.state).slots[slot as usize]).into_iter().flatten())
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
    /// The same for text and shorter ones, for blocks that know nothing of each other ...
    pub between: &'a [Repeat],
    /// ... and which of them became copies after all. No piece has these bytes, though they still count as live ones.
    pub late: Mutex<Vec<Repeat>>,
    /// They have a lane of their own. All of them are live.
    pub photos: &'a [Photo],
    /// What is known to be sound, and after that the dots of pictures. Every one is an extent by itself.
    pub sounds: &'a [Known],
    pub pictures: &'a [Known],
    /// Where big files begin and end in the group, also those that lie in others. In order.
    pub borders: &'a [Border],
}
/// Neighbours in different files are hardly ever alike.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Border {
    pub at: u64,
    /// Whether a file begins here, and not ends. Where one follows the other, the end comes first.
    pub begins: bool,
    /// Of that file.
    pub size: u64,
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
#[derive(Clone, Copy, Debug, Default)]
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
    /// Tables, and better off as such: that has been tried.
    is_table: bool,
    /// Tables, as far as the sample tells: see `Work::is_open`.
    pub is_open: bool,
    /// They look like tables, but LZ is better if it sees everything.
    comes_again: bool,
}
/// How `Pieces::decide` tries the pieces.
#[derive(Clone, Copy)]
pub struct Asking {
    /// With which LZ works afterwards.
    pub effort: lz::Effort,
    /// So many neighbouring bytes of a kind share an answer.
    pub together: u64,
    /// Tries all of a piece instead of some of it.
    pub try_all: bool,
}
/// For `Pieces::decide`: sorting is not considered at all.
pub const NEVER: u64 = !0;
/// Gets all parties while samples are tried. What happens to those that are not `asked` is clear by then, and their
/// pieces can be taken away; nobody else may touch the others.
pub type Certain<'a> = &'a mut dyn FnMut(&[Party], Apart<Work>) -> Res;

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
        let mut known: Vec<Known> = heap::gather(self.sounds.iter().chain(self.pictures).copied());
        // both can be anywhere: sounds in what was packed in files as well
        known.sort_unstable_by_key(|x| x.offset);
        if known.is_empty() { out } else { Self::set_apart(&known, out) }
    }
    /// `known`: in order. None of them has something of another one.
    fn set_apart(known: &[Known], extents: Vec<Extent>) -> Vec<Extent> {
        let mut out = Vec::new();
        let mut sounds = known.iter().peekable();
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
        let own = |x: &Known| Extent { offset: x.offset, size: x.size, look: Look::Binary, prose: 0 };
        out.add_each(known.iter().map(own));
        out.sort_unstable_by_key(|e| e.offset);
        out
    }
    /// How the samples of a piece lie, if that is known, and whether they are sound.
    pub fn shape_of(&self, p: &Piece) -> Option<(samples::Shape, bool)> {
        let of = |all: &[Known], is_sound: bool| {
            let i = all.partition_point(|x| x.end() <= p.offset);
            all.get(i).filter(|x| x.offset <= p.offset).map(|x| (x.shape_at(p.offset), is_sound))
        };
        of(self.sounds, true).or_else(|| of(self.pictures, false))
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

    /// What a piece consists of if it is a table. `bytes` and `copy`: see `guess_shape()`.
    pub fn find_table(
        size: usize, bytes: &[u8], copy: &dyn Fn(usize, &mut [u8]), arenas: &Stock<Arena>,
    ) -> Option<(columns::Layout, u32)> {
        // To look for one takes as long as to pack so much, and TAR files are full of small stretches between texts.
        const LEAST: usize = 32 << 10;
        if size < LEAST {
            return None;
        }
        let _span = trace::span("find table");
        let arena = arenas.take();
        let _use = unsafe { arena.enter() };
        unsafe { columns::find(bytes, size, copy, &mut columns::Workspace::default()) }
    }

    /// So little that nobody notices if some of it is packed twice.
    pub fn has_little(&self) -> bool {
        self.live.size() <= 8 << 20
    }
    /// Where neighbouring pieces begin and end in the group.
    fn place_of(&self, works: &[Work]) -> (u64, u64) {
        let (Some(first), Some(last)) = (works.first(), works.last()) else { return (0, 0) };
        let end = self.live.raw_at(last.piece.offset + u64::from(last.piece.size) - 1) + 1;
        (self.live.raw_at(first.piece.offset), end)
    }
    /// Whether neighbouring pieces lie in a single file, or in one inside of a TAR file.
    fn are_of_one_file(&self, works: &[Work]) -> bool {
        let (begin, end) = self.place_of(works);
        let next = self.borders.partition_point(|b| b.at <= begin);
        let before = next.checked_sub(1).map(|i| &self.borders[i]);
        before.is_some_and(|b| b.begins) && self.borders.get(next).is_some_and(|b| !b.begins && b.at >= end)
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

    /// `sample` brings so many bytes from the middle of a piece, or all of them, and says where they begin; for code no more than `seen` bytes of each have been
    /// looked at. Pieces that look like pictures agree on their rows. Sorting is only considered for `least` neighbouring
    /// bytes and more. `together`: neighbours of one kind get one answer for up to so many bytes.
    pub fn decide(
        &self, survey: &Survey, works: &mut [Work],
        sample: impl for<'b> Fn(&'b Work, usize, &'b mut Buffer<u8>) -> (&'b [u8], usize) + Sync, seen: usize,
        least: u64, asking: Asking, arenas: &Stock<Arena>, certain: Option<Certain<'_>>,
    ) -> Res<Vec<Party>> {
        let Asking { effort, together, try_all } = asking;
        let mut parties: Vec<Party> = Vec::new();
        let mut asked: Vec<usize> = Vec::new();
        // From this size on nothing outside of a file has a say in how it is packed. The thorough LZ sees all that goes there, and it does it no good to lose some
        // of that: there it goes for those that nobody would put together with others anyway.
        let large = if effort == lz::Effort::Quick { 1 << 20 } else { 2 * together };
        let large = self.borders.iter().filter(|b| b.size >= large).map(|b| self.live.live_at(b.at));
        let large: Vec<u64> = heap::gather(large);
        // pieces between the same two have the same number
        let region = |w: &Work| large.partition_point(|b| *b <= w.piece.offset);
        let mut i = 0;
        while i < works.len() {
            let (look, shaped, dense) = (works[i].look, works[i].numbers(0).is_some(), works[i].dense);
            let most = if look == Look::Random { together.max(8 << 20) } else { together };
            let mut p = Party { first: i, last: i, fate: Fate::Matched, percent: 40, ..Default::default() };
            let (mut size, mut code, mut checked) = (0, 0, 0);
            let here = region(&works[i]);
            while let Some(w) = works.get(i) {
                let n = u64::from(w.piece.size);
                let alike = w.look == look && w.is_like(&works[p.first]) && w.dense == dense;
                // no two sounds or pictures are alike, and hardly two parts of one
                let is_known = |w: &Work| w.is_sound || w.is_picture;
                let alone = is_known(w) || is_known(&works[p.first]);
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
        let apart = Apart::new(works);
        let middle = |k: usize| {
            let p = &parties[asked[k]];
            // those that somebody takes away meanwhile are not asked
            unsafe { &*apart.at((p.first + p.last) / 2) }
        };
        let mut recurring = None;
        // Trials have to be in the queue before that: everything else waits for them, and what is certain keeps all threads busy for a long time.
        let meanwhile = || {
            if let Some(certain) = certain {
                certain(&parties, apart)?;
            }
            recurring = Some(Recurring::find(survey, &self.live, self.job.pool)?);
            Ok(())
        };
        // Calls f(work, sample, space) for a question.
        fn answer<R>(
            job: &Job, arenas: &Stock<Arena>, w: &Work,
            sample: &impl for<'b> Fn(&'b Work, usize, &'b mut Buffer<u8>) -> (&'b [u8], usize), most: usize,
            f: impl FnOnce(&Work, (&[u8], usize), &mut TrialSpace) -> R,
        ) -> Res<R> {
            job.check()?;
            let _span = trace::span("trial");
            let arena = arenas.take();
            let _use = unsafe { arena.enter() };
            let mut room = Buffer::new();
            Ok(f(w, sample(w, most, &mut room), &mut TrialSpace::default()))
        }
        let mut trials = heap::filled(Trial::default(), asked.len());
        if effort != lz::Effort::Quick {
            let results = Apart::new(&mut trials);
            let trial = |k: usize| {
                let p = &parties[asked[k]];
                let (own, t) = unsafe { (&*apart.part(p.first, p.last - p.first), results.at(k)) };
                let alone = self.are_of_one_file(own);
                *t = answer(&self.job, arenas, middle(k), &sample, TRIAL, |w, (bytes, at), space| {
                    // The quick search gives up on what looks random, even if it repeats itself: a small sample leaves that to `Recurring`.
                    let most = match w.shape {
                        _ if try_all && w.look != Look::Random => usize::MAX,
                        Some(_) => SHAPE_TRIAL,
                        None => TRIAL,
                    };
                    let t = try_middle(bytes, most, w.numbers(at), effort, alone, space);
                    match w.shape {
                        Some(shape) if w.is_sound && !try_all && t.predicted > t.sorted.min(t.matched) => {
                            try_sound(bytes, &shape, effort, space)
                        }
                        _ => t,
                    }
                })?;
                Ok(())
            };
            self.job.pool.each_while(asked.len(), Priority::Urgent, trial, meanwhile)?;
        } else {
            // Everything else may have to wait for this, so all ways are tried side by side, the slowest first.
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Way {
                Sorting,
                Numbers,
                Matches,
            }
            const WHOLE: u64 = TRIAL as u64;
            let mut list: Vec<(Way, usize, u64, bool)> = Vec::new();
            for way in [Way::Sorting, Way::Numbers, Way::Matches] {
                for k in 0..asked.len() {
                    let w = middle(k);
                    let useful = match way {
                        Way::Sorting => {
                            least != NEVER && w.look != Look::Random && !w.dense && !parties[asked[k]].small
                        }
                        Way::Numbers => w.numbers(0).is_some(),
                        Way::Matches => true,
                    };
                    if useful {
                        list.add((way, k, WHOLE, false));
                    }
                }
            }
            let (n, questions) = (list.len(), Apart::new(&mut list));
            let trial = |i: usize| {
                let (way, k, result, needs_strong) = unsafe { questions.at(i) };
                let small = parties[asked[*k]].small;
                *result = answer(&self.job, arenas, middle(*k), &sample, TRIAL, |w, (mut bytes, at), space| {
                    if small {
                        bytes = &bytes[..bytes.len().min(TRIAL / 4)];
                    } else if *way != Way::Numbers && w.shape.is_some() {
                        // numbers are known sooner, and all ways need the same chance
                        let n = bytes.len().min(SHAPE_TRIAL);
                        bytes = &bytes[(bytes.len() - n) / 2..][..n];
                    }
                    let size = match way {
                        Way::Sorting => try_sorting(bytes, space),
                        Way::Numbers => try_numbers(bytes, w.numbers(at).unwrap(), false),
                        Way::Matches => {
                            let packed = w.look == Look::Random || w.dense || small;
                            let coded = try_matches(bytes, packed, space);
                            *needs_strong = needs_strong_coding(bytes, packed, coded, space);
                            coded
                        }
                    };
                    size * WHOLE / bytes.len() as u64
                })?;
                Ok(())
            };
            self.job.pool.each_while(n, Priority::Urgent, trial, meanwhile)?;
            let nothing = Trial { raw: WHOLE, sorted: WHOLE, matched: WHOLE, predicted: WHOLE, ..Default::default() };
            trials.fill(nothing);
            for (way, k, result, needs_strong) in list {
                let t = &mut trials[k];
                t.needs_strong |= needs_strong;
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
        let (recurring, works) = (recurring.unwrap(), unsafe { &*apart.part(0, apart.len()) });
        // What looks like a table, and how many percent of it LZ would find elsewhere.
        let mut tables: Vec<(usize, usize, Option<bool>)> = Vec::new();
        for (k, t) in trials.iter().enumerate().filter(|(k, _)| middle(*k).table.is_some()) {
            let p = &parties[asked[k]];
            let saved = recurring.saved(self.place_of(&works[p.first..p.last]));
            tables.add((k, saved, t.is_table(if least == NEVER { 0 } else { saved })));
        }
        // The blocks of the quickest level see only themselves. If several tables are going to share one, they are tried together, both ways, as they may be versions of each other. One
        // that has a block for itself is not: whoever packs it can do that, and nobody has to wait.
        if least == NEVER {
            let pieces_of = |k: usize| &works[parties[asked[k]].first..parties[asked[k]].last];
            let size_of = |k: usize| pieces_of(k).iter().map(|w| w.piece.size as usize).sum::<usize>();
            let mut blocks: Vec<(Vec<usize>, usize, Option<bool>)> = Vec::new();
            for (i, &(k, ..)) in tables.iter().enumerate().filter(|(_, x)| x.2 != Some(false)) {
                match blocks.last_mut().filter(|b| b.1 + size_of(k) <= Neighbours::MOST) {
                    Some(b) => {
                        b.0.add(i);
                        b.1 += size_of(k);
                    }
                    None => blocks.add((heap::gather([i]), size_of(k), None)),
                }
            }
            self.job.pool.each_of(&mut blocks, Priority::Urgent, |_, (all, _, are_tables)| {
                self.job.check()?;
                let pieces = || all.iter().flat_map(|i| pieces_of(tables[*i].0));
                let first_two = pieces().take(2).map(|w| w.piece.size as usize);
                if first_two.clone().count() < 2 || first_two.sum::<usize>() > Neighbours::MOST {
                    return Ok(());
                }
                let _span = trace::span("trial");
                let arena = arenas.take();
                let _use = unsafe { arena.enter() };
                let mut block = Neighbours::new();
                for w in pieces() {
                    let (size, mut room) = (w.piece.size as usize, Buffer::new());
                    if !block.has_room_for(size) {
                        break;
                    }
                    let (bytes, at) = sample(w, size, &mut room);
                    block.add(bytes, w.table.as_ref().map(|t| (&t.0, at)));
                }
                *are_tables = Some(block.are_tables());
                Ok(())
            })?;
            for (all, _, are_tables) in blocks.into_iter().filter(|b| b.2.is_some()) {
                all.into_iter().for_each(|i| tables[i].2 = are_tables);
            }
        }
        self.job.pool.each_of(&mut tables, Priority::Urgent, |_, (k, _, is_table)| {
            // everything else waits for this at the quicker levels, so there it stays open
            if is_table.is_none() && effort != lz::Effort::Quick {
                *is_table =
                    Some(answer(&self.job, arenas, middle(*k), &sample, CLOSE_TRIAL, |w, (bytes, at), space| {
                        is_table_in_more(&trials[*k], bytes, (&w.table.as_ref().unwrap().0, at), effort, space)
                    })?);
            }
            Ok(())
        })?;
        for &(k, saved, is_table) in &tables {
            let (t, p) = (&mut trials[k], &mut parties[asked[k]]);
            if effort == lz::Effort::Quick {
                // with so much that stands elsewhere as well, a small sample says nothing
                let comes_again = saved >= if least == NEVER { 20 } else { 40 };
                p.is_open = is_table.is_none() || is_table == Some(true) && comes_again;
                p.comes_again = is_table == Some(false) && t.is_table(0) != Some(false) && least != NEVER;
            }
            p.is_table = is_table == Some(true);
            if !p.is_table {
                t.predicted = t.raw;
            }
        }
        for (t, &i) in trials.iter().zip(&asked) {
            let here = region(&works[parties[i].first]);
            let in_reach = |p: &Party| effort == lz::Effort::Quick || region(&works[p.first]) == here;
            let next_to_code =
                parties[i.saturating_sub(1)..parties.len().min(i + 2)].iter().any(|p| p.code && in_reach(p));
            let p = &mut parties[i];
            let own = &works[p.first..p.last];
            // LZ gains nothing from seeing other sounds, so it gets no bonus here
            let lane = if p.is_table || (own[0].is_sound && t.predicted <= t.sorted.min(t.matched)) {
                Lane::Samples
            } else {
                t.verdict(next_to_code, effort != lz::Effort::Quick)
            };
            p.fate = match lane {
                Lane::Samples => Fate::Samples,
                Lane::Table if least != NEVER => Fate::Table,
                // whoever packs those tries LZ as well, but does not sort
                _ if p.is_open => Fate::Samples,
                // blocks that see only themselves would find little of that
                _ if p.comes_again => Fate::Scattered,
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
            } else if effort == lz::Effort::Quick
                && p.fate == Fate::Matched
                && t.matched * 10 > t.raw * 9
                && !t.needs_strong
            {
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

/// The payload of a table, if it gets any smaller as one.
pub fn table_payload(bytes: &[u8], layout: &columns::Layout, space: &mut columns::Workspace) -> Option<Buffer<u8>> {
    Some(joined(&[&unsafe { columns::encode(bytes, layout, space) }?]))
}
/// Whether a piece packed as numbers came out much larger than its sample promised, in percent. The sample was not typical then, and LZ may do much better.
pub fn is_no_promise_kept(packed: usize, size: u32, promised: u8) -> bool {
    packed as u64 * 400 > u64::from(size) * (5 * u64::from(promised) + 20)
}
/// For a table that does not: single bytes, of which every fourth has something in common.
pub fn no_table() -> samples::Shape {
    samples::Shape { width: 1, channels: 4, ..Default::default() }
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

/// The words of the group's text as the archive has them, if there are any.
pub fn pack_words(words: &Dictionary) -> Option<Buffer<u8>> {
    (!words.is_empty()).then(|| Buffer::copy_of(&pack_small(&words.serialize())))
}
/// `packed`: what `pack_words()` has made, or nothing if no block needs it.
pub fn put_dictionary(packed: Option<Buffer<u8>>, sequence: &Sequence) -> Res {
    sequence.expect(Slot::Dictionary, usize::from(packed.is_some()))?;
    let Some(payload) = packed else { return Ok(()) };
    let block = Pieces::finish(Codec::Dictionary, Lane::Text, Vec::new(), &payload);
    sequence.put(Slot::Dictionary, 0, block, Payload::Own(payload))
}
#[test]
fn parts_of_a_piece() {
    const N: usize = 1_300_001;
    let bytes: Vec<u8> = (0..N as u32).flat_map(|i| (i.wrapping_mul(i) >> 3).to_le_bytes()).take(N).collect();
    let owner = Owner::new(|| ());
    let shape = |skip| Some(samples::Shape { width: 2, channels: 3, skip, ..Default::default() });
    for own in [false, true] {
        let piece = Piece { offset: 4096, size: N as u32, ..Default::default() };
        let mut whole = Work { piece, percent: 50, ..Default::default() };
        if own {
            whole.has(Buffer::copy_of(&bytes), 0..N);
        } else {
            whole.data = Bytes::There(RawBytes::new(bytes.as_ptr(), N));
            whole.owner = Some(owner.clone());
        }
        let mut parts = Vec::new();
        whole.divide(512 << 10, &mut parts);
        assert_eq!(parts.len(), 3);
        let mut at = 0;
        for w in &mut parts {
            assert_eq!((w.piece.offset, w.data().len()), (4096 + at as u64, w.piece.size as usize));
            assert!(w.data() == &bytes[at..][..w.data().len()] && at % 16 == 0);
            w.shape = shape(((6 - at % 6) % 6) as u32);
            at += w.data().len();
        }
        assert_eq!(at, N);
        assert!(parts[0].goes_on_in(&parts[1]) && !parts[0].goes_on_in(&parts[2]) && !parts[1].goes_on_in(&parts[0]));
        assert!(parts[0].is_same_in(&parts[1]) && parts[1].is_same_in(&parts[2]));
        parts[2].shape = shape((parts[2].shape.unwrap().skip + 1) % 6);
        assert!(!parts[1].is_same_in(&parts[2]), "the same samples, one byte further on");
        let all = parts.into_iter().reduce(|mut a, b| {
            assert!(a.goes_on_in(&b));
            a.join(b);
            a
        });
        let all = all.unwrap();
        assert_eq!((all.piece.offset, all.piece.size), (piece.offset, piece.size));
        assert!(all.data() == bytes);
    }
}
