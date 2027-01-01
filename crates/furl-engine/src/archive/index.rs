//! What an archive knows about its contents: groups of coded blocks, and the files cut out of their data.
//!
//! All file contents together form one long stream, in archive order. The stream is cut into groups that are coded
//! independently of each other, except that long repeats of earlier groups are only referred to. A group can have more than that: what
//! was packed in files already lies there once more, unpacked, and the files' own bytes are made of it. Inside a group, data is
//! sorted into lanes by kind (text, tables, programs, ...), cut into pieces, transformed and packed into blocks. A block
//! lists the pieces it restores.
use super::group::RawBytes;
use crate::Level;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{Priority, for_many};
use crate::base::{Buffer, Fault, Res};
pub use crate::codec::Vintage;
use crate::codec::lines::{Lines, MOST_STEP};
use crate::codec::{bwt, columns, foretell, jpeg, lz, mix, quick, replay, samples};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[repr(u8)]
pub enum Lane {
    Stored,
    Text,
    Table,
    Code,
    Samples,
}
pub const LANES: usize = 5;
impl Lane {
    pub const ALL: [Lane; LANES] = [Lane::Stored, Lane::Text, Lane::Table, Lane::Code, Lane::Samples];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Codec {
    /// Pieces as they are.
    Stored,
    /// Block sort and run coder.
    Sorted,
    /// LZ with context-mixed literals; blocks of one lane refer to each other.
    Lz,
    /// Words for the text blocks of the group; restores no pieces.
    Dictionary,
    /// Numbers predicted from their neighbours; always a single piece.
    Samples,
    /// Quick LZ; every block stands alone.
    Quick,
    /// Parts of JPEG pictures, each a piece. From the latest version on.
    Photos,
    /// Text foretold by many contexts; every block stands alone. From the latest version on.
    Mixed,
    /// Records of numbers, column by column; always a single piece. From the latest version on.
    Columns,
    /// Programs and tables foretold bit by bit. Such a block refers to no other, but belongs to the stream of LZ blocks of its lane, and those may refer
    /// to it. From the latest version on.
    Foretold,
    /// A block sort like `Sorted`, but with the coder behind it that weighs opinions. From the latest version on.
    Weighed,
}
impl Codec {
    pub const ALL: [Codec; 11] = [
        Codec::Stored,
        Codec::Sorted,
        Codec::Lz,
        Codec::Dictionary,
        Codec::Samples,
        Codec::Quick,
        Codec::Photos,
        Codec::Mixed,
        Codec::Columns,
        Codec::Foretold,
        Codec::Weighed,
    ];
    /// Whether blocks of a lane that have it form one stream.
    pub const fn is_in_stream(self) -> bool {
        matches!(self, Codec::Lz | Codec::Foretold)
    }
    /// Whether a block has been sorted.
    pub const fn is_sorted(self) -> bool {
        matches!(self, Codec::Sorted | Codec::Weighed)
    }
}

// Transforms of a piece. When encoding, text is first made narrow, then its words are replaced, then repeats are removed;
// tables are reversed before that.
/// Last byte first.
pub const REVERSED: u8 = 1;
/// Frequent words replaced by codes.
pub const WORDS: u8 = 2;
/// Long predictable repeats removed.
pub const REPEATS: u8 = 4;
/// Instruction operands separated.
pub const CODE: u8 = 8;
/// UTF-16 turned into UTF-8.
pub const NARROW: u8 = 16;
/// Programs for ARM64: whom calls lead to, and not how far away that is. From the latest version on. Takes as many bytes as before.
pub const TARGETS: u8 = 32;
/// Pieces with these alone have as many bytes in the block as elsewhere.
pub const SAME_SIZE: u8 = REVERSED | TARGETS;
/// These have a stream beside the piece that says where something was changed.
pub const WITH_SIDE: u8 = CODE | TARGETS;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Piece {
    /// Where its bytes belong, in live bytes of the group (see `LiveMap`).
    pub offset: u64,
    /// Bytes there.
    pub size: u32,
    /// Bytes in the block, after the transforms.
    pub coded: u32,
    pub transform: u8,
    /// Bytes after the first one, if that is `NARROW`.
    pub narrow: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Block {
    pub codec: Codec,
    pub lane: Lane,
    /// Position of the payload, relative to the group's payload.
    pub at: u64,
    /// Payload bytes.
    pub size: u32,
    /// Checksum of the payload.
    pub check: u32,
    pub pieces: Vec<Piece>,
}
impl Default for Block {
    fn default() -> Self {
        Self { codec: Codec::Stored, lane: Lane::Stored, at: 0, size: 0, check: 0, pieces: Vec::new() }
    }
}
impl Block {
    pub fn content(&self) -> u64 {
        self.pieces.iter().map(|p| u64::from(p.coded)).sum()
    }
    /// Whether this is what was stored for it.
    pub fn is(&self, payload: &[u8]) -> bool {
        hash_leaf(payload, 0) as u32 == self.check
    }
}

/// A stretch of a group that is not coded because it repeats an earlier one, or because nothing is there: a hole left by a
/// file that could not be read has from == to.
///
/// What comes from another group is there without a third one: a far source never holds what a far copy or a hole fills,
/// and near copies do not begin in far ones. So nobody has to follow chains.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Repeat {
    pub to: u64,
    /// Counted from the beginning of the group as well, so it is negative for what lies in an earlier one.
    pub from: i64,
    pub size: u64,
}
impl Repeat {
    pub const fn is_hole(&self) -> bool {
        self.from == self.to as i64
    }
    /// Whether it repeats something in an earlier group.
    pub const fn is_far(&self) -> bool {
        self.from < 0
    }
    pub const fn end(&self) -> u64 {
        self.to.wrapping_add(self.size)
    }
}

/// Something in a file that had been packed before, such as a member of a ZIP file. Its content is in the group as well, behind the
/// files, and these bytes are made of that again (`codec/replay`). In the list of repeats there is a hole for them.
///
/// Nobody copies from there, because it is made last.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Remake {
    /// Where the bytes belong in the group, and how many there are, without what lies between slices.
    pub to: u64,
    pub size: u64,
    /// In PNG files a stream can be cut into slices, with `BETWEEN` other bytes after each but the last one. Their sizes, but for
    /// the last one. Empty for all others.
    pub slices: Vec<u32>,
    /// Where the content lies in the group, and how much of what comes before it is needed as well.
    pub from: u64,
    pub content: u64,
    pub window: u64,
    /// Where the notes about the packer lie in the group.
    pub notes: u64,
    pub notes_size: u64,
    /// If the stream is a PNG picture whose line filters have been undone. The positions of the content are those from before.
    pub picture: Option<Picture>,
}
/// All of the content of a stream that is a picture.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Picture {
    /// Where it lies in the group: the filters of all lines, then the dots.
    pub at: u64,
    pub lines: Lines,
}
impl Picture {
    /// Longer lines are left as they are: whoever makes a unit again needs memory for whole ones.
    pub const MOST_LINE: u64 = 1 << 20;
    pub fn end(&self) -> u64 {
        self.at + self.lines.whole() as u64
    }
}
/// Bytes of content that one of them may have. To make them again can take hundreds of times as long as to unpack anything else.
pub const MOST_CONTENT: u64 = 16 << 20;
pub use crate::codec::replay::BETWEEN;
impl Remake {
    pub fn end(&self) -> u64 {
        self.to.wrapping_add(self.size).wrapping_add(self.slices.len() as u64 * BETWEEN)
    }
    /// Where its bytes go: position and size, one after the other.
    pub fn places(&self) -> impl Iterator<Item = (u64, u64)> {
        let (mut at, mut left, mut slices) = (self.to, self.size, self.slices.iter());
        core::iter::from_fn(move || {
            let size = if left == 0 { return None } else { slices.next().map_or(left, |s| left.min((*s).into())) };
            let begin = at;
            (at, left) = (at + size + BETWEEN, left - size);
            Some((begin, size))
        })
    }
    pub fn holes(&self) -> impl Iterator<Item = Repeat> {
        self.places().map(|(to, size)| Repeat { to, from: to as i64, size })
    }
    /// What it takes of the contents in the group to make it again: positions and sizes, which can be zero.
    pub fn needs(&self) -> [(u64, u64); 2] {
        let begin = self.from - self.window;
        let size = self.window + self.content;
        let Some(p) = &self.picture else { return [(begin, size), (begin, 0)] };
        let lines = p.lines.with((begin - p.at) as usize..(begin - p.at + size) as usize);
        p.lines.needed(&lines).map(|r| (p.at + r.start as u64, r.len() as u64))
    }
}

/// Where a list that is sorted and does not overlap has something in [begin, end).
pub fn any_between(all: &[(u64, u64)], begin: u64, end: u64) -> bool {
    let first = all.partition_point(|x| x.1 <= begin);
    all.get(first).is_some_and(|x| x.0 < end)
}

/// The bytes of a group that repeats leave over, numbered without gaps. Lanes and pieces only know these numbers, so
/// taking out many small repeats does not cut the rest into small pieces.
#[derive(Default)]
pub struct LiveMap {
    segments: Vec<Segment>,
    size: u64,
}
#[derive(Clone, Copy)]
struct Segment {
    live: u64,
    raw: u64,
    size: u64,
}
impl LiveMap {
    /// `repeats` must be sorted by target and lie inside [0, raw_size).
    pub fn new(repeats: &[Repeat], raw_size: u64) -> Self {
        let mut map = Self::default();
        let mut at = 0;
        for r in repeats {
            map.add(at, r.to);
            at = r.to + r.size;
        }
        map.add(at, raw_size);
        map
    }
    fn add(&mut self, begin: u64, end: u64) {
        if end > begin {
            self.segments.add(Segment { live: self.size, raw: begin, size: end - begin });
            self.size += end - begin;
        }
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    /// The segment that holds a live position.
    fn find(&self, live: u64) -> usize {
        self.segments.partition_point(|s| s.live <= live).saturating_sub(1)
    }
    /// Number of live bytes before a raw position.
    pub fn live_at(&self, raw: u64) -> u64 {
        match self.segments.partition_point(|s| s.raw <= raw) {
            0 => 0,
            i => {
                let s = &self.segments[i - 1];
                s.live + (raw - s.raw).min(s.size)
            }
        }
    }
    pub fn raw_at(&self, live: u64) -> u64 {
        self.segments.get(self.find(live)).map_or(0, |s| s.raw + (live - s.live))
    }
    /// What is left in one piece at a raw position or, if that is a copy, behind it: where it begins, live and raw, and its size.
    pub fn stretch_from(&self, raw: u64) -> Option<(u64, u64, u64)> {
        let s = self.segments.get(self.segments.partition_point(|s| s.raw + s.size <= raw))?;
        let skip = raw.saturating_sub(s.raw);
        Some((s.live + skip, s.raw + skip, s.size - skip))
    }
    /// Calls f(raw offset, size) for the parts of live [offset, offset + size), one after the other.
    pub fn each(&self, mut offset: u64, mut size: u64, mut f: impl FnMut(u64, u64)) {
        let mut i = self.find(offset);
        while size != 0 && i < self.segments.len() {
            let s = &self.segments[i];
            let skip = offset - s.live;
            let n = size.min(s.size - skip);
            f(s.raw + skip, n);
            offset += n;
            size -= n;
            i += 1;
        }
    }
    /// Where a live stretch lies, if it does in one piece.
    pub fn in_one_piece(&self, offset: u64, size: u64) -> Option<u64> {
        let s = self.segments.get(self.find(offset))?;
        let skip = offset - s.live;
        (size <= s.size - skip).then_some(s.raw + skip)
    }
    /// The live stretch in one piece of memory: directly in the group if it is contiguous there, otherwise gathered in
    /// `aside`. `SLACK` bytes behind it are readable in both cases.
    ///
    /// # Safety
    /// `raw` is a group for which this map was made, and stays for as long as the result is used.
    pub unsafe fn view<'a>(&self, raw: RawBytes, offset: u64, size: usize, aside: &'a mut Buffer<u8>) -> &'a [u8] {
        if size == 0 {
            return &[];
        }
        if let Some(at) = self.in_one_piece(offset, size as u64) {
            return raw.part(at as usize, size);
        }
        aside.resize(size);
        let mut to = 0;
        self.each(offset, size as u64, |at, n| {
            aside[to..to + n as usize].copy_from_slice(raw.part(at as usize, n as usize));
            to += n as usize;
        });
        aside.clear_slack();
        aside
    }
}

/// Its lists can become large, so the programs have to use `copy()`, which can deal with a refusal. Only tests may `clone()`.
#[cfg_attr(any(test, feature = "testing"), derive(Clone))]
#[derive(PartialEq, Eq, Default, Debug)]
pub struct Group {
    /// Position in the stream.
    pub start: u64,
    /// Bytes of the stream it covers.
    pub raw_size: u64,
    /// What it has besides, behind those: the contents of what was packed in there, and then the notes about it.
    pub opened: u64,
    /// Position of all this among what all groups have. Far copies are counted there. The same as in the stream if no group has
    /// opened anything.
    pub held: u64,
    /// Position of its payload in the archive file.
    pub at: u64,
    /// Where that goes on if it does not lie in one piece: from which byte of it on, as it is stored, and the position of that. Only in
    /// archives that keep versions, see `ledger.rs`.
    pub cuts: Vec<(u64, u64)>,
    /// Payload bytes.
    pub size: u64,
    pub blocks: Vec<Block>,
    pub repeats: Vec<Repeat>,
    /// Sorted by target, like the contents and the notes.
    pub remakes: Vec<Remake>,
    /// Of the codecs that made its blocks.
    pub vintage: Vintage,
}
impl Group {
    pub fn copy(&self) -> Self {
        let block = |b: &Block| Block { pieces: heap::copy_of(&b.pieces), ..*b };
        Self {
            cuts: heap::copy_of(&self.cuts),
            blocks: heap::gather(self.blocks.iter().map(block)),
            repeats: heap::copy_of(&self.repeats),
            remakes: heap::gather(self.remakes.iter().map(|x| Remake { slices: heap::copy_of(&x.slices), ..*x })),
            ..*self
        }
    }
    pub fn end(&self) -> u64 {
        self.start + self.raw_size
    }
    fn has_pictures(&self) -> bool {
        self.remakes.iter().any(|x| x.picture.is_some())
    }
    /// Everything it has in memory.
    pub fn whole(&self) -> u64 {
        self.raw_size + self.opened
    }
    pub fn held_end(&self) -> u64 {
        self.held + self.whole()
    }
    /// Where its files and contents end. Notes about packers follow, if there are any.
    pub fn notes_begin(&self) -> u64 {
        self.remakes.first().map_or(self.whole(), |m| m.notes)
    }
    /// Where its contents and notes lie among all that groups have, if it may have been packed once more. Up to Furl 1.7.1, notes could take the place of contents then while a fingerprint still told of these, and one could be written over another. Deleted files leave a hole, as do
    /// those that an earlier version has already and what is made again, so without any more holes than these last ones nothing has moved.
    pub fn unsure(&self) -> Option<(u64, u64)> {
        let made_again: usize = self.remakes.iter().map(|m| m.holes().count()).sum();
        let is_unsure = self.opened != 0 && self.repeats.iter().filter(|r| r.is_hole()).count() > made_again;
        is_unsure.then(|| (self.held + self.raw_size, self.held_end()))
    }
    pub fn far_copies(&self) -> impl Iterator<Item = &Repeat> {
        self.repeats.iter().filter(|r| r.is_far())
    }
    /// Where the source of a far copy begins, among what all groups have.
    pub fn source_of(&self, r: &Repeat) -> u64 {
        self.held.wrapping_add_signed(r.from)
    }
}
/// What has to be known of the groups before while one after the other is read.
#[derive(Default)]
pub struct SoFar {
    /// Payloads may lie anywhere and in several pieces.
    anywhere: bool,
    stream_end: u64,
    held_end: u64,
    payloads: u64,
    /// Of every group what comes from elsewhere or is not there: nobody may refer to that from another group.
    barred: Vec<Vec<(u64, u64)>>,
    /// See `Index::parse`.
    overlaps: bool,
}
impl SoFar {
    /// For archives that keep versions. Whoever reads such groups has to find out whether their payloads overlap.
    pub fn anywhere() -> Self {
        Self { anywhere: true, ..Default::default() }
    }
}

/// The group that has something at this position, see `Group::held`. There may be gaps between groups.
pub fn group_at(groups: &[Group], at: u64) -> Option<usize> {
    let i = groups.partition_point(|g| g.held <= at).checked_sub(1)?;
    (at < groups[i].held_end()).then_some(i)
}

#[derive(Clone, Default, Debug)]
pub struct Item {
    /// '/' separated
    pub path: String,
    pub folder: bool,
    pub size: u64,
    pub modified: u64,
    pub attributes: u32,
    pub checksum: u64,
    /// Position of its content in the stream.
    pub start: u64,
}

/// Last position in the stream.
pub const MOST_RAW: u64 = 1 << 60;

// Versions of the format. Furl reads all of them and writes the latest one, whatever is in an archive: older versions of Furl
// don't have to understand new archives.
/// What every Furl can read.
pub const FIRST_VERSION: u8 = 1;
/// Copies from earlier groups, from Furl 1.3 on. Their groups may be larger, copies are listed in another order, and
/// packed metadata may consist of parts.
pub const WITH_FAR_COPIES: u8 = 2;
/// What was packed in files is opened and made again, from Furl 1.4 on.
pub const WITH_REMAKES: u8 = 3;
/// Groups say of which vintage the codecs were, from Furl 1.5 on. Archives may keep versions, and photographs have a codec of their own.
pub const WITH_VINTAGES: u8 = 4;
/// Text foretold by many contexts, programs bit by bit, tables column by column, pictures without the filters of their lines, other models for LZ, and
/// more that is authenticated along with what is encrypted.
pub const WITH_FORETELLING: u8 = 5;
/// The one that is written. Whatever a version has brought asks for the name of that version, never for this: the next one has it as well.
pub const LATEST_VERSION: u8 = WITH_FORETELLING;
/// Together with the vintage of a group: some of what has been opened are pictures whose lines have lost their filters.
const WITH_PICTURES: u8 = 0x80;
/// Furl 1.5.0 has made archives of this version in which copies overlap, see `cut_overlaps()`.
const WITH_OVERLAPS: u8 = 4;
/// The oldest one in which these groups can be written down, for tests: Furl made such archives up to version 1.4.
pub fn oldest_version_for(groups: &[Group]) -> u8 {
    let is_new = |g: &Group| {
        g.blocks.iter().any(|b| matches!(b.codec, Codec::Mixed | Codec::Columns | Codec::Foretold | Codec::Weighed))
    };
    if groups.iter().any(|g| g.vintage == Vintage::Latest || g.has_pictures() || is_new(g)) {
        WITH_FORETELLING
    } else if groups.iter().any(|g| g.vintage != Vintage::First) {
        WITH_VINTAGES
    } else if groups.iter().any(|g| g.opened != 0 || g.held != g.start) {
        WITH_REMAKES
    } else if groups.iter().any(|g| g.far_copies().next().is_some()) {
        WITH_FAR_COPIES
    } else {
        FIRST_VERSION
    }
}

/// Whether a name can stand in an archive: nothing that leaves the destination folder or means something special to
/// Windows. An index with any other name in it is refused as a whole.
pub fn path_is_plain(p: &str) -> bool {
    // counted as Windows does it
    if p.is_empty() || (p.len() > 32000 && p.encode_utf16().count() > 32000) {
        return false;
    }
    p.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && !part.bytes().any(|c| c < 32 || matches!(c, b'\\' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|'))
    })
}

/// What `create()` makes at most: it closes a group at 256 MB, though not within a leaf of a file. Decoding needs up to
/// four times as much memory, whatever the size of the archive.
const MOST_GROUP: u64 = (256 << 20) + (1 << 20);
/// With what is copied from earlier groups, which only takes its place in the group, and what is made again there.
pub const MOST_WITH_COPIES: u64 = 512 << 20;
/// Furl 1.5.0 sometimes copied to the first or last bytes of a photo twice, fewer than 64 of them. Both copies bring the same bytes, and it counted
/// what is left as if there was only one. But the next copy begins before the end of this one then: a gap below zero, which it refused
/// to read itself. So this one ends where the next one begins. The positions are still gaps here, and `from` is a distance.
fn cut_overlaps(copies: &mut [Repeat]) -> Option<()> {
    for i in 1..copies.len() {
        let over = copies[i].to.wrapping_neg();
        if (1..64).contains(&over) {
            let before = &mut copies[i - 1];
            (before.size > over && before.from != 0).then_some(())?;
            before.size -= over;
            copies[i].to = 0;
        }
    }
    Some(())
}
/// `create()` cuts pieces of at most 4 MB. Threads keep memory for the largest piece they have seen.
const MOST_PIECE: u32 = 16 << 20;
/// All paths together, in bytes. Each may repeat most of the one before, so a few bytes can stand for a long one: what a
/// legitimate archive could need is allowed, a small archive that fills the memory is not.
const fn most_letters(packed: u64) -> u64 {
    (1 << 28) + 4096 * packed
}

#[cfg_attr(any(test, feature = "testing"), derive(Clone))]
#[derive(Default, Debug)]
pub struct Index {
    pub level: Level,
    pub created: u64,
    pub comment: String,
    pub groups: Vec<Group>,
    /// Sorted by stream position within the order they were added.
    pub items: Vec<Item>,
}

impl Index {
    // In two halves, because the items are known long before the last group is packed. Numbers of one kind are written
    // next to each other, which compresses much better than records. Nothing here minds numbers that make no sense: tests
    // write such archives.

    /// The groups, and what concerns the archive as a whole, as `version` of the format has it.
    pub fn serialize_groups(&self, out: &mut ByteWriter, version: u8) {
        out.byte(self.level as u32);
        out.fixed64(self.created);
        out.sized(self.comment.as_bytes());
        Self::write_groups(&self.groups, out, version);
    }
    pub fn write_groups(groups: &[Group], out: &mut ByteWriter, version: u8) {
        out.number(groups.len() as u64);
        let mut held = 0;
        for g in groups {
            let pieces = || g.blocks.iter().flat_map(|b| &b.pieces);
            out.number(g.start);
            out.number(g.raw_size);
            if version >= WITH_REMAKES {
                out.number(g.opened);
                out.number(g.held.wrapping_sub(held));
                held = g.held.wrapping_add(g.raw_size).wrapping_add(g.opened);
            }
            if version >= WITH_VINTAGES {
                out.byte(g.vintage as u32 | if g.has_pictures() { WITH_PICTURES.into() } else { 0 });
            }
            out.number(g.at);
            out.number(g.size);
            if version >= WITH_VINTAGES {
                out.number(g.cuts.len() as u64);
                for &(from, at) in &g.cuts {
                    out.number(from);
                    out.number(at);
                }
            }
            out.number(g.blocks.len() as u64);
            for b in &g.blocks {
                out.byte(b.codec as u32 | (b.lane as u32) << 4);
            }
            for b in &g.blocks {
                out.number(b.size.into());
            }
            for b in &g.blocks {
                out.bytes(&b.check.to_le_bytes());
            }
            for b in &g.blocks {
                out.number(b.pieces.len() as u64);
            }
            let mut expected = 0;
            for p in pieces() {
                out.number_signed(p.offset.wrapping_sub(expected) as i64);
                expected = p.offset.wrapping_add(p.size.into());
            }
            for p in pieces() {
                out.byte(p.transform.into());
            }
            for p in pieces() {
                out.number(p.size.into());
            }
            for p in pieces().filter(|p| p.transform & !SAME_SIZE != 0) {
                out.number(p.coded.into());
                if p.transform & NARROW != 0 {
                    out.number(p.narrow.into());
                }
            }
            // the holes of what is made again are clear without that
            let mut holes = g.remakes.iter().flat_map(Remake::holes).peekable();
            let mut is_listed = |r: &Repeat| {
                while holes.next_if(|x| x.to < r.to).is_some() {}
                holes.peek() != Some(r)
            };
            let repeats: Vec<Repeat> = heap::gather(g.repeats.iter().filter(|r| is_listed(r)).copied());
            out.number(repeats.len() as u64);
            let mut done = 0;
            let gaps = repeats.iter().map(|r| r.to.wrapping_sub(core::mem::replace(&mut done, r.end())));
            let distance = |r: &Repeat| r.to.wrapping_sub(r.from as u64);
            if version == FIRST_VERSION {
                for (r, gap) in repeats.iter().zip(gaps) {
                    out.number(gap);
                    out.number(distance(r));
                    out.number(r.size);
                }
                continue;
            }
            gaps.for_each(|gap| out.number(gap));
            // what was copied from one place before often goes on there
            let mut last = 0;
            for d in repeats.iter().map(distance) {
                out.number_signed(d.wrapping_sub(last) as i64);
                last = d;
            }
            repeats.iter().for_each(|r| out.number(r.size));
            if version < WITH_REMAKES {
                continue;
            }
            out.number(g.remakes.len() as u64);
            let (mut done, mut content) = (0, g.raw_size);
            for r in &g.remakes {
                out.number(r.to.wrapping_sub(done));
                done = r.end();
            }
            g.remakes.iter().for_each(|r| out.number(r.size));
            for r in &g.remakes {
                out.number(r.from.wrapping_sub(content));
                content = r.from.wrapping_add(r.content);
            }
            g.remakes.iter().for_each(|r| out.number(r.content));
            g.remakes.iter().for_each(|r| out.number(r.window));
            g.remakes.iter().for_each(|r| out.number(r.notes_size)); // they lie one behind the other at the very end
            g.remakes.iter().for_each(|r| out.number(r.slices.len() as u64));
            let mut last = 0;
            for &s in g.remakes.iter().flat_map(|r| &r.slices) {
                out.number_signed(i64::from(s) - i64::from(last));
                last = s;
            }
            if version < WITH_FORETELLING || !g.has_pictures() {
                continue;
            }
            let mut last = None;
            for r in &g.remakes {
                let Some(p) = &r.picture else {
                    out.byte(0);
                    continue;
                };
                if last == r.picture {
                    out.byte(SAME_PICTURE.into());
                    continue;
                }
                last = r.picture;
                out.byte(p.lines.step as u32);
                out.number(p.lines.size as u64);
                out.number(p.lines.count as u64);
                out.number(r.from.wrapping_sub(p.at));
            }
        }
    }

    pub fn serialize_items(&self, out: &mut ByteWriter) {
        Self::write_items(&self.items, out);
    }
    pub fn write_items(items: &[Item], out: &mut ByteWriter) {
        let files = || items.iter().filter(|f| !f.folder);
        out.number(items.len() as u64);
        // paths: length of the prefix shared with the previous path, then the rest
        let (mut before, mut text): (&[u8], _) = (&[], Vec::new());
        for f in items {
            let p = f.path.as_bytes();
            let same = p.iter().zip(before).take_while(|(a, b)| a == b).count();
            out.number(same as u64);
            out.number((p.len() - same) as u64);
            text.add_all(&p[same..]);
            before = p;
        }
        out.sized(&text);
        for f in items {
            out.number(u64::from(f.attributes) << 1 | u64::from(f.folder));
        }
        let mut time = 0;
        for f in items {
            out.number_signed(f.modified.wrapping_sub(time) as i64);
            time = f.modified;
        }
        for f in files() {
            out.number(f.size);
        }
        let mut expected = 0;
        for f in files().filter(|f| f.size != 0) {
            out.number(f.start.wrapping_sub(expected));
            expected = f.start.wrapping_add(f.size);
        }
        for f in files() {
            out.fixed64(f.checksum);
        }
    }

    /// Checks everything that decoding relies on: ranges, sums and orders, and that memory and time stay in proportion to
    /// the archive. `Damaged` when anything is off. `packed`: what the items took in the archive. `overlaps`: whether copies may overlap as in some
    /// archives of Furl 1.5.0, see `cut_overlaps()`. Never for what has just been made, or nobody would notice such a mistake any more.
    pub fn parse(groups: &[u8], items: &[u8], payload_end: u64, packed: u64, version: u8, overlaps: bool) -> Res<Self> {
        let mut index = Self::default();
        index.parse_groups(groups, payload_end, version, overlaps).ok_or(Fault::Damaged)?;
        index.items = Self::read_items(&index.groups, items, packed)?;
        Ok(index)
    }

    fn parse_groups(&mut self, data: &[u8], payload_end: u64, version: u8, overlaps: bool) -> Option<()> {
        let mut r = ByteReader::new(data);
        self.level = *Level::ALL.get(usize::from(r.byte()))?;
        (self.level < Level::Ultra || version >= WITH_FORETELLING).then_some(())?;
        self.created = r.fixed64();
        self.comment = String::from_utf8_lossy(r.sized()).into_owned();
        r.ok().then_some(())?;
        self.read_groups(r.rest(), payload_end, version, &mut SoFar { overlaps, ..Default::default() })
    }
    /// Adds groups to those that are there already. `so_far`: what there is to know of these.
    pub fn read_groups(&mut self, data: &[u8], payload_end: u64, version: u8, so_far: &mut SoFar) -> Option<()> {
        let check = |b: bool| b.then_some(());
        let mut r = ByteReader::new(data);
        // Counts are checked against the bytes that so many things take at least, before there is memory for them.
        let group_count = r.number_up_to(data.len() as u64 / 6);
        let SoFar { anywhere, stream_end, held_end, payloads, barred, overlaps } = so_far;
        for i in 0..group_count {
            check(r.ok())?;
            let mut g = Group {
                start: r.number_up_to(MOST_RAW),
                raw_size: r.number_up_to(if version == FIRST_VERSION { MOST_GROUP } else { MOST_WITH_COPIES }),
                ..Default::default()
            };
            g.held = g.start;
            if version >= WITH_REMAKES {
                g.opened = r.number_up_to(MOST_WITH_COPIES - g.raw_size);
                // the first one of a list has nothing before it that this could be counted from
                let before = if i == 0 { 0 } else { *held_end };
                g.held = before + r.number_up_to(MOST_RAW);
                check(g.held <= MOST_RAW && g.held >= *held_end)?;
            }
            g.vintage = Vintage::First;
            let mut with_pictures = false;
            if version >= WITH_VINTAGES {
                let x = r.byte();
                with_pictures = x & WITH_PICTURES != 0;
                g.vintage = *Vintage::ALL.get(usize::from(x & !WITH_PICTURES))?;
                check(version >= WITH_FORETELLING || !with_pictures && g.vintage != Vintage::Latest)?;
            }
            *held_end = g.held_end();
            let whole = g.whole();
            g.at = r.number_up_to(payload_end);
            g.size = r.number_up_to(if *anywhere { payload_end } else { payload_end - g.at });
            // payloads lie one behind the other: shared ones would let a small archive hold any amount of work
            check(g.start >= *stream_end && (*anywhere || g.at >= *payloads))?;
            *stream_end = g.start + g.raw_size;
            *payloads = g.at + g.size;
            if version >= WITH_VINTAGES {
                let count = r.number_up_to(if *anywhere { r.left() as u64 / 2 } else { 0 });
                let mut last = 0;
                for _ in 0..count {
                    let cut = (r.number(), r.number_up_to(payload_end));
                    check(cut.0 > last)?;
                    last = cut.0;
                    g.cuts.add(cut);
                }
            }
            g.blocks.stretch(r.number_up_to(r.left() as u64 / 7) as usize, Block::default());
            for b in &mut g.blocks {
                let v = usize::from(r.byte());
                b.codec = *Codec::ALL.get(v & 15)?;
                b.lane = *Lane::ALL.get(v >> 4)?;
            }
            let mut at = 0;
            for b in &mut g.blocks {
                b.at = at;
                b.size = r.number_up_to(0x7fff_ffff) as u32;
                at += u64::from(b.size);
            }
            check(at == g.size)?;
            for b in &mut g.blocks {
                b.check = r.bytes(4).try_into().map_or(0, u32::from_le_bytes);
            }
            let mut room = r.left() as u64 / 3;
            for b in &mut g.blocks {
                let count = r.number_up_to(room);
                b.pieces.stretch(count as usize, Piece::default());
                room -= count;
            }
            // Offsets were written relative to the end of the piece before, which needs the sizes: they follow.
            let mut expected = 0u64;
            for p in g.blocks.iter_mut().flat_map(|b| &mut b.pieces) {
                p.offset = expected.wrapping_add(r.number_signed() as u64);
                expected = p.offset;
            }
            for p in g.blocks.iter_mut().flat_map(|b| &mut b.pieces) {
                p.transform = r.byte();
            }
            let mut sum = 0;
            for p in g.blocks.iter_mut().flat_map(|b| &mut b.pieces) {
                p.size = r.number_up_to(0x7fff_ffff) as u32;
                p.offset = p.offset.wrapping_add(sum);
                sum += u64::from(p.size);
                check(p.offset <= whole && u64::from(p.size) <= whole - p.offset)?;
                check(p.size != 0 && p.size <= MOST_PIECE)?;
            }
            let mut dictionaries = 0;
            for b in &mut g.blocks {
                dictionaries += u32::from(b.codec == Codec::Dictionary);
                // blocks that restore nothing, or that no lane would look at
                check(b.pieces.is_empty() == (b.codec == Codec::Dictionary))?;
                check(!b.codec.is_in_stream() || matches!(b.lane, Lane::Text | Lane::Code))?;
                check(b.codec != Codec::Mixed || b.lane == Lane::Text)?;
                let allowed = match b.codec {
                    Codec::Sorted | Codec::Weighed => REVERSED | WORDS | REPEATS | NARROW,
                    Codec::Lz | Codec::Quick | Codec::Foretold if version >= WITH_FORETELLING => {
                        CODE | WORDS | NARROW | TARGETS
                    }
                    Codec::Lz | Codec::Quick => CODE | WORDS | NARROW,
                    Codec::Mixed => WORDS | NARROW,
                    _ => 0,
                };
                let mut content = 0;
                for p in &mut b.pieces {
                    let shorter = p.transform & !SAME_SIZE != 0;
                    p.coded = if shorter { r.number_up_to(0x7fff_ffff) as u32 } else { p.size };
                    check(p.coded <= p.size)?; // transforms that make a piece larger are not used
                    content += p.coded as usize;
                    check(p.transform & !allowed == 0)?;
                    // only text has words, and it is neither turned around nor full of instructions
                    check(p.transform & (WORDS | NARROW) == 0 || p.transform & (REVERSED | WITH_SIDE) == 0)?;
                    if p.transform & NARROW != 0 {
                        p.narrow = r.number_up_to(p.size.into()) as u32;
                        check(p.narrow >= p.size / 2)?; // a byte becomes two at most
                    }
                }
                check(match b.codec {
                    Codec::Sorted => content <= bwt::MAX_BLOCK,
                    Codec::Weighed => version >= WITH_FORETELLING && content <= bwt::MAX_BLOCK,
                    Codec::Lz => content <= lz::MAX_BLOCK,
                    Codec::Quick => content <= quick::MAX_BLOCK,
                    Codec::Stored => content == b.size as usize,
                    Codec::Dictionary => true,
                    Codec::Samples => b.pieces.len() == 1 && content != 0 && content <= samples::MAX_BLOCK,
                    Codec::Photos => version >= WITH_VINTAGES && content <= jpeg::MAX_BLOCK,
                    Codec::Mixed => version >= WITH_FORETELLING && content <= mix::MAX_BLOCK,
                    Codec::Foretold => version >= WITH_FORETELLING && content <= foretell::MAX_BLOCK,
                    Codec::Columns => {
                        version >= WITH_FORETELLING
                            && b.pieces.len() == 1
                            && content != 0
                            && content <= columns::MAX_BLOCK
                    }
                })?;
            }
            check(dictionaries <= 1)?;
            g.repeats.stretch(r.number_up_to(r.left() as u64 / 3) as usize, Repeat::default());
            // first the gap, the distance and the size
            if version == FIRST_VERSION {
                for c in &mut g.repeats {
                    c.to = r.number_up_to(g.raw_size);
                    c.from = r.number_up_to(g.raw_size) as i64; // nothing comes from other groups
                    c.size = r.number_up_to(g.raw_size);
                }
            } else {
                g.repeats.iter_mut().for_each(|c| c.to = r.number()); // what is too much is refused below
                let mut last = 0i64;
                for c in &mut g.repeats {
                    last = last.wrapping_add(r.number_signed());
                    c.from = last;
                }
                g.repeats.iter_mut().for_each(|c| c.size = r.number_up_to(whole));
                if *overlaps && version == WITH_OVERLAPS {
                    cut_overlaps(&mut g.repeats)?;
                }
            }
            if version >= WITH_REMAKES {
                parse_remakes(&mut r, &mut g)?;
            }
            if with_pictures {
                parse_pictures(&mut r, &mut g)?;
                check(g.has_pictures())?;
            }
            // Nobody may refer to what is made again: `far` is what copies in here must not begin in.
            let mut far: Vec<(u64, u64)> =
                heap::gather(g.remakes.iter().flat_map(|x| x.holes()).map(|x| (x.to, x.end())));
            let mut closed = heap::copy_of(&far);
            let mut done = 0;
            for c in &mut g.repeats {
                let (gap, distance) = (c.to, c.from);
                check(gap <= whole - done)?;
                c.to = done + gap;
                check((0..=(g.held + c.to) as i64).contains(&distance))?;
                c.from = c.to as i64 - distance;
                check(c.size != 0 && c.size <= whole - c.to)?;
                done = c.end();
                if c.is_far() || c.is_hole() {
                    closed.add((c.to, c.end()));
                }
                if c.is_far() {
                    far.add((c.to, c.end()));
                }
            }
            for all in [&mut far, &mut closed] {
                all.sort_unstable();
                check(all.windows(2).all(|x| x[0].1 <= x[1].0))?;
            }
            for c in &g.repeats {
                if c.is_far() {
                    let at = g.held.wrapping_add_signed(c.from);
                    let from = group_at(&self.groups, at)?;
                    let begin = at - self.groups[from].held;
                    check(c.size <= self.groups[from].whole() - begin)?;
                    check(!any_between(&barred[from], begin, begin + c.size))?;
                } else if !c.is_hole() {
                    let begin = c.from as u64;
                    check(begin + c.size <= c.to && !any_between(&far, begin, begin + c.size))?;
                }
            }
            if !g.remakes.is_empty() {
                let holes: Vec<Repeat> = heap::gather(g.remakes.iter().flat_map(Remake::holes));
                g.repeats.add_all(&holes);
                g.repeats.sort_unstable_by_key(|c| c.to);
                // some may lie in what is made again, which only shows now
                check(g.repeats.windows(2).all(|x| x[0].end() <= x[1].to))?;
            }
            check(r.ok() && pieces_fit(&g))?;
            check(version >= WITH_REMAKES || whole - far.iter().map(|x| x.1 - x.0).sum::<u64>() <= MOST_GROUP)?;
            self.groups.add(g);
            barred.add(closed);
        }
        check(r.ok() && r.at_end())
    }

    /// `groups`: all there are. `packed`: what this took in the archive.
    pub fn read_items(groups: &[Group], data: &[u8], packed: u64) -> Res<Vec<Item>> {
        let check = |b: bool| if b { Ok(()) } else { Err(Fault::Damaged) };
        let stream_end = groups.last().map_or(0, |g| g.start + g.raw_size);
        let mut r = ByteReader::new(data);
        let mut items = heap::filled(Item::default(), r.number_up_to(r.left() as u64 / 4) as usize);
        let mut spans = heap::filled((0usize, 0usize), items.len());
        for (same, more) in &mut spans {
            *same = r.number_up_to(1 << 20) as usize;
            *more = r.number_up_to(1 << 20) as usize;
        }
        let mut text = r.sized();
        check(r.ok())?;
        // Every path begins like the one before it, so one thread has to go through all of them. What takes long is to make a string of each and to look at its letters: that is for several threads.
        struct Part<'a> {
            items: &'a mut [Item],
            spans: &'a [(usize, usize)],
            /// The one before the first of them.
            path: Vec<u8>,
            text: &'a [u8],
        }
        const PART: usize = 4096;
        let mut parts = heap::list(items.len().div_ceil(PART));
        let mut path: Vec<u8> = Vec::new();
        let mut letters = 0;
        for (items, spans) in items.chunks_mut(PART).zip(spans.chunks(PART)) {
            parts.push(Part { items, spans, path: heap::copy_of(&path), text });
            for &(same, more) in spans {
                check(same <= path.len())?;
                let (rest, after) = text.split_at_checked(more).ok_or(Fault::Damaged)?;
                text = after;
                path.truncate(same);
                path.add_all(rest);
                letters += path.len() as u64;
                check(letters <= most_letters(packed))?;
            }
        }
        check(text.is_empty())?;
        let make = |_: usize, p: &mut Part| {
            for (f, &(same, more)) in p.items.iter_mut().zip(p.spans) {
                p.path.truncate(same);
                p.path.add_all(p.text.split_off(..more).unwrap());
                // version 1.1 kept halves of characters, which some programs leave in names
                f.path = String::from_utf8_lossy(&p.path).into_owned();
                check(path_is_plain(&f.path))?;
            }
            Ok(())
        };
        match for_many(parts.len() * PART) {
            Some(pool) => pool.each_of(&mut parts, Priority::Urgent, make)?,
            None => parts.iter_mut().try_for_each(|p| make(0, p))?,
        }
        drop(parts);
        for f in &mut items {
            let v = r.number();
            f.folder = v & 1 != 0;
            f.attributes = (v >> 1) as u32;
        }
        let mut time = 0u64;
        for f in &mut items {
            time = time.wrapping_add(r.number_signed() as u64);
            f.modified = time;
        }
        for f in items.iter_mut().filter(|f| !f.folder) {
            f.size = r.number_up_to(MOST_RAW);
        }
        let mut expected = 0;
        let mut groups = groups.iter().peekable();
        for f in items.iter_mut().filter(|f| !f.folder && f.size != 0) {
            f.start = expected + r.number_up_to(MOST_RAW);
            check(f.start <= stream_end && f.size <= stream_end - f.start)?;
            expected = f.start + f.size;
            // no part of a file may lie between groups
            while groups.next_if(|g| g.start + g.raw_size <= f.start).is_some() {}
            let mut at = f.start;
            loop {
                let g = groups.peek().ok_or(Fault::Damaged)?;
                check(g.start <= at)?;
                at = g.start + g.raw_size;
                if at >= expected {
                    break; // the next file may begin here
                }
                groups.next();
            }
        }
        for f in items.iter_mut().filter(|f| !f.folder) {
            f.checksum = r.fixed64();
        }
        check(r.ok() && r.at_end())?;
        Ok(items)
    }
}

fn parse_remakes(r: &mut ByteReader, g: &mut Group) -> Option<()> {
    let check = |b: bool| b.then_some(());
    let whole = g.whole();
    g.remakes.stretch(r.number_up_to(r.left() as u64 / 6) as usize, Remake::default());
    let fields: [fn(&mut Remake) -> &mut u64; 7] = [
        |x| &mut x.to,
        |x| &mut x.size,
        |x| &mut x.from,
        |x| &mut x.content,
        |x| &mut x.window,
        |x| &mut x.notes_size,
        |x| &mut x.notes, // how many slices, for now
    ];
    for field in fields {
        g.remakes.iter_mut().for_each(|x| *field(x) = r.number_up_to(whole));
    }
    let mut last = 0i64;
    for x in &mut g.remakes {
        check(x.notes <= r.left() as u64)?;
        x.slices.make_room(x.notes as usize);
        for _ in 0..x.notes {
            last = last.wrapping_add(r.number_signed());
            check(last > 0 && last < x.size as i64)?;
            x.slices.push(last as u32);
        }
        check(x.slices.iter().map(|s| u64::from(*s)).sum::<u64>() < x.size.max(1))?; // so none of them is empty
    }
    let notes: u64 = g.remakes.iter().map(|x| x.notes_size).sum();
    check(r.ok() && notes <= g.opened)?;
    // files, contents, notes
    let (mut to, mut from, mut notes) = (0, g.raw_size, whole - notes);
    let notes_begin = notes;
    for x in &mut g.remakes {
        check(x.to <= g.raw_size - to && x.from <= notes_begin - from)?;
        (x.to, x.from) = (x.to + to, x.from + from);
        check(x.size != 0 && x.size + x.slices.len() as u64 * BETWEEN <= g.raw_size - x.to)?;
        check(x.content <= notes_begin - x.from && x.window <= x.from - g.raw_size)?;
        check(x.window <= replay::MOST_WINDOW && x.content <= MOST_CONTENT && x.notes_size != 0)?;
        x.notes = notes;
        (to, from, notes) = (x.end(), x.from + x.content, notes + x.notes_size);
    }
    Some(())
}

/// In place of the step of the lines: the same picture as that of the last unit that has one.
const SAME_PICTURE: u8 = 255;
/// Whoever makes a unit again needs whole lines for it, and the units of a picture may have as little as a byte each. So all of them together may take so many times
/// what there is of contents. Furl's own have a megabyte or more but for the last one of a picture, and lines have no more than that: five times and a bit is the most that they come to.
const MOST_OF_LINES: u64 = 8;

/// Which of the streams have pictures in them whose filters have been undone.
fn parse_pictures(r: &mut ByteReader, g: &mut Group) -> Option<()> {
    let check = |b: bool| b.then_some(());
    let (begin_of_contents, end) = (g.raw_size, g.remakes.first().map_or(g.raw_size, |x| x.notes));
    let mut last: Option<Picture> = None;
    let mut lines = 0;
    for x in &mut g.remakes {
        x.picture = match r.byte() {
            0 => continue,
            SAME_PICTURE => last,
            step => {
                check(usize::from(step) <= MOST_STEP)?;
                let size = r.number_up_to(Picture::MOST_LINE);
                let count = r.number_up_to(end - begin_of_contents);
                check(size != 0 && count != 0 && count.checked_mul(size + 1)? <= end - begin_of_contents)?;
                let lines = Lines { count: count as usize, size: size as usize, step: step.into() };
                Some(Picture { at: x.from - r.number_up_to(x.from - begin_of_contents), lines })
            }
        };
        last = x.picture;
        // everything that this unit is made of belongs to the picture
        let p = x.picture?;
        check(p.at <= x.from - x.window && x.from + x.content <= p.end() && p.end() <= end)?;
        let begin = (x.from - x.window - p.at) as usize;
        let needed = p.lines.with(begin..begin + (x.window + x.content) as usize);
        lines += needed.len() as u64 * (p.lines.size as u64 + 1);
        check(lines <= MOST_OF_LINES * (end - begin_of_contents))?;
    }
    check(r.ok())
}

/// The pieces of a group must cover its live bytes exactly once.
pub fn pieces_fit(g: &Group) -> bool {
    let pieces = g.blocks.iter().flat_map(|b| &b.pieces);
    let mut all: Vec<(u64, u64)> = heap::gather(pieces.map(|p| (p.offset, p.offset + u64::from(p.size))));
    all.sort_unstable();
    let mut at = 0;
    for (begin, end) in all {
        if begin != at {
            return false;
        }
        at = end;
    }
    at == LiveMap::new(&g.repeats, g.whole()).size()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::SLACK;

    #[test]
    fn live_positions() {
        let repeat = |to: u64, from: i64, size| Repeat { to, from, size };
        let map = LiveMap::new(&[repeat(10, 0, 5), repeat(20, 20, 10), repeat(30, 1, 5)], 100);
        assert_eq!(map.size(), 80);
        for (raw, live) in [(0, 0), (9, 9), (10, 10), (14, 10), (15, 10), (19, 14), (25, 15), (35, 15), (99, 79)] {
            assert_eq!(map.live_at(raw), live, "{raw}");
        }
        for (live, raw) in [(0, 0), (9, 9), (10, 15), (14, 19), (15, 35), (79, 99)] {
            assert_eq!(map.raw_at(live), raw, "{live}");
        }
        let mut parts = Vec::new();
        map.each(8, 10, |at, n| parts.push((at, n)));
        assert_eq!(parts, [(8, 2), (15, 5), (35, 3)]);
        let raw: Vec<u8> = (0..100 + SLACK as u8).collect();
        let mut aside = Buffer::new();
        unsafe {
            let raw = RawBytes::new(raw.as_ptr(), 100);
            assert_eq!(map.view(raw, 8, 10, &mut aside), [8, 9, 15, 16, 17, 18, 19, 35, 36, 37]);
            assert_eq!(map.view(raw, 20, 3, &mut aside), [40, 41, 42]);
        }
        assert_eq!(LiveMap::new(&[repeat(0, 0, 7)], 7).size(), 0);
    }

    /// All versions of the format say the same, and nobody gets around the rules for copies.
    #[test]
    fn copies_in_the_index() {
        let block = |size: u32| Block {
            size,
            pieces: vec![Piece { size, coded: size, ..Default::default() }],
            ..Default::default()
        };
        let group = |start: u64, own: u32, at: u64, repeats: &[(u64, i64, u64)]| Group {
            start,
            raw_size: u64::from(own) + repeats.iter().map(|r| r.2).sum::<u64>(),
            at,
            size: own.into(),
            held: start,
            blocks: vec![block(own)],
            repeats: repeats.iter().map(|&(to, from, size)| Repeat { to, from, size }).collect(),
            vintage: Vintage::First,
            ..Default::default()
        };
        let read_with = |groups: &[Group], version: u8, overlaps: bool| {
            let index = Index { groups: groups.to_vec(), created: 7, ..Default::default() };
            let (mut first, mut second) = (ByteWriter::new(), ByteWriter::new());
            index.serialize_groups(&mut first, version);
            index.serialize_items(&mut second);
            Index::parse(first.data(), second.data(), 1 << 40, 1000, version, overlaps).ok().map(|x| x.groups)
        };
        let read = |groups: &[Group], version: u8| read_with(groups, version, false);
        let near = [group(0, 100, 64, &[(20, 0, 10), (50, 50, 5), (60, 10, 30)]), group(200, 100, 164, &[])];
        for version in FIRST_VERSION..=LATEST_VERSION {
            let back = read(&near, version).unwrap();
            assert!(back.iter().zip(&near).all(|(a, b)| a.repeats == b.repeats && a.raw_size == b.raw_size));
            assert!(back.iter().all(|g| g.vintage == Vintage::First));
        }
        for version in FIRST_VERSION..=LATEST_VERSION {
            let index = Index { level: Level::Ultra, ..Default::default() };
            let (mut first, mut second) = (ByteWriter::new(), ByteWriter::new());
            index.serialize_groups(&mut first, version);
            index.serialize_items(&mut second);
            let back = Index::parse(first.data(), second.data(), 1 << 40, 1000, version, false);
            assert_eq!(
                back.ok().map(|x| x.level),
                (version == LATEST_VERSION).then_some(Level::Ultra),
                "older ones had no Ultra"
            );
        }
        let mut new = near.clone();
        new[1].vintage = Vintage::Latest;
        let back = read(&new, LATEST_VERSION).unwrap();
        assert_eq!([back[0].vintage, back[1].vintage], [Vintage::First, Vintage::Latest]);
        // the group before this one lies at [1000, 1160): its own, 20 from elsewhere, 10 of nothing, 30 from itself
        let first = group(0, 100, 64, &[]);
        let second = group(1000, 100, 164, &[(100, -990, 20), (120, 120, 10), (130, 0, 30)]);
        let with = |repeats: &[(u64, i64, u64)]| [first.clone(), second.clone(), group(2000, 100, 264, repeats)];
        let good = with(&[(10, -2000, 100), (200, -1000, 100), (300, 0, 10), (310, -870, 30)]);
        assert_eq!(read(&good, WITH_FAR_COPIES).unwrap()[2].repeats, good[2].repeats);
        assert!(read(&good, FIRST_VERSION).is_none(), "the first version knows nothing of that");
        for (bad, why) in [
            ((100, -2001, 10), "from before everything"),
            ((100, -1901, 10), "on into a gap"),
            ((100, -1500, 10), "from a gap"),
            ((100, -900, 1), "what was copied there from elsewhere"),
            ((100, -910, 11), "with the beginning of that"),
            ((100, -875, 1), "from a hole"),
            ((100, -840, 1), "from behind a group"),
            ((100, -10, 5), "from right before the group"),
            ((100, -1000, 0), "of nothing"),
        ] {
            assert!(read(&with(&[bad]), WITH_FAR_COPIES).is_none(), "{why}");
        }
        let chain = with(&[(100, -2000, 50), (150, 120, 10)]);
        assert!(read(&chain, WITH_FAR_COPIES).is_none(), "within the group from what comes from elsewhere");
        // Furl 1.5.0 has made archives in which copies overlap a little, as it counted: [1000, 1500) and what begins so many bytes before the end of that
        let overlapping = |first: Repeat, over: u64| {
            let second = Repeat { to: first.end() - over, from: 600, size: 100 };
            let raw_size = second.end() + 400;
            let live = LiveMap::new(&[first, second], raw_size).size();
            [Group { raw_size, repeats: vec![first, second], ..group(0, live as u32, 64, &[]) }]
        };
        let first = Repeat { to: 1000, from: 0, size: 500 };
        for over in [0, 1, 12, 63] {
            let made = overlapping(first, over);
            assert_eq!(
                read(&made, WITH_OVERLAPS).is_some(),
                over == 0,
                "only somebody who opens an archive is lenient"
            );
            let back = read_with(&made, WITH_OVERLAPS, true).unwrap();
            assert_eq!(back[0].repeats, [Repeat { size: 500 - over, ..first }, made[0].repeats[1]], "{over}");
            assert_eq!(LiveMap::new(&back[0].repeats, back[0].raw_size).size(), 1400);
        }
        assert!(read_with(&overlapping(first, 64), WITH_OVERLAPS, true).is_none(), "more than it has ever been");
        assert!(read_with(&overlapping(first, 12), WITH_REMAKES, true).is_none(), "in a version that has no photos");
        let small = Repeat { size: 12, ..first };
        assert!(read_with(&overlapping(small, 12), WITH_OVERLAPS, true).is_none(), "nothing is left of the first");
        let hole = Repeat { from: 1000, ..first };
        assert!(read_with(&overlapping(hole, 12), WITH_OVERLAPS, true).is_none(), "into a hole");
        // more than the first version allows, but no more than there is memory for
        let copies: Vec<_> = (0..3).map(|i| (100 + i * (200 << 20), -(300 << 20), 200 << 20)).collect();
        for (n, fits) in [(2, true), (3, false)] {
            let mut large = group(300 << 20, 100, 200 << 20, &copies[..n]);
            large.repeats.iter_mut().enumerate().for_each(|(i, r)| r.from -= 100 + i as i64 * (200 << 20) - 100);
            let mut source = group(0, 0, 64, &[]);
            source.blocks = vec![block(1 << 20); 200];
            source.blocks.iter_mut().enumerate().for_each(|(i, b)| b.pieces[0].offset = (i as u64) << 20);
            (source.raw_size, source.size) = (200 << 20, 200 << 20);
            large.at = 64 + source.size;
            large.repeats.iter_mut().for_each(|r| r.from = -(300 << 20));
            assert_eq!(read(&[source, large], WITH_FAR_COPIES).is_some(), fits, "{n} copies of 200 MB");
        }
    }

    /// Several threads read a long list. It comes back as it was, and one bad name is noticed wherever it stands.
    #[test]
    fn very_many_files() {
        let item = |i: usize| Item {
            path: format!("folder {}/deep/{i:06} Käfer.txt", i / 700),
            folder: i % 9 == 0,
            modified: i as u64 * 7,
            attributes: 32,
            ..Default::default()
        };
        let items: Vec<Item> = (0..50_000).map(item).collect();
        let read = |items: &[Item]| {
            let mut w = ByteWriter::new();
            Index::write_items(items, &mut w);
            Index::read_items(&[], w.data(), w.len() as u64)
        };
        let known = |x: &Item| (x.path.clone(), x.folder, x.modified, x.attributes);
        assert!(read(&items).unwrap().iter().map(known).eq(items.iter().map(known)));
        for i in [0, 4095, 4096, 33_333, 49_999] {
            let mut bad = items.clone();
            bad[i].path = "folder/../x".into();
            assert!(matches!(read(&bad), Err(Fault::Damaged)), "{i}");
        }
    }

    #[test]
    fn names_for_windows() {
        for good in ["a", "a/b", "a.b/c d/ü", "...", "a/.b", "a ", "con"] {
            assert!(path_is_plain(good), "{good}");
        }
        for bad in ["", "/", "a/", "/a", "a//b", ".", "..", "a/..", "../a", "a\\b", "c:", "a\n", "x?", "\"", "a|b"] {
            assert!(!path_is_plain(bad), "{bad}");
        }
        assert!(path_is_plain(&"ü".repeat(32000)) && !path_is_plain(&"ü".repeat(32001)));
    }
}
