//! Pictures in GIF files: takes their LZW apart, and makes it again, bit for bit.
//!
//! Dots are packed with a table of strings that both sides fill in the same way: every code stands for a string that is known, and adds that string with the dot behind it.
//! Whoever packs has little choice. Nearly every program takes the longest string that is known, so the codes follow from the dots, and all that can differ is when a table
//! is full enough to begin a new one, and how the codes are cut into blocks. The notes of one picture:
//!
//! ```text
//!   GIF (1 byte), where streams of DEFLATE have the manner of their packer
//!   bits of a dot (1 byte), as they stand in front of the data
//!   + 1 if it begins with the code for a new table, + 2 if it ends with the code for the end, + 4 if something stands behind that (1 byte)
//!   size of the blocks but for the last one (1 byte)
//!   after how many codes there is a new table, 0: never
//!   how many tables end somewhere else, all of them before the others, and after how many codes each
//!   if something stands behind the end: bits of the last byte that belong to no code, how many bytes there are, and these
//! ```
use core::cell::Cell;

use super::Unit;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::heap::{self, Roomy};
use crate::base::per_thread::PerThread;
use crate::base::pool::cancel_point;

/// What notes begin with.
pub const GIF: u8 = 255;

/// Codes have twelve bits at most.
const MOST: usize = 1 << 12;
const WIDEST: u32 = 12;
/// Of a dot. Fewer than two are not allowed, and more do not fit into a byte.
const DEPTHS: core::ops::RangeInclusive<u32> = 2..=8;

/// A picture in a file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Place {
    /// Of the byte that tells the bits of a dot. The blocks follow.
    pub at: usize,
    /// All of them, with their sizes and the empty one at the end.
    pub packed: u64,
    /// What the header says. That need not be true.
    pub dots: u64,
}
/// All pictures of the file that begins at `at`, as far as they are there as a whole. Returns how far it has looked, which is `at` if that is no GIF file: whoever
/// begins again before that place would only go the same way once more.
pub fn places(file: &[u8], at: usize, mut found: impl FnMut(Place)) -> usize {
    let number = |i: usize| file.get(i..i + 2).map(|x| u64::from(u16::from_le_bytes([x[0], x[1]])));
    let seen = Cell::new(at);
    // The one behind the last of some blocks, each with its size in front of it.
    let behind = |mut i: usize| -> Option<usize> {
        loop {
            seen.set(i);
            let size = usize::from(*file.get(i)?);
            i += 1 + size;
            if size == 0 {
                return Some(i);
            }
        }
    };
    let colours = |flags: u8| if flags & 0x80 != 0 { 6 << (flags & 7) } else { 0 };
    if !file[at..].starts_with(b"GIF87a") && !file[at..].starts_with(b"GIF89a") {
        return at;
    }
    let Some(flags) = file.get(at + 10) else { return at };
    let mut i = at + 13 + colours(*flags);
    // Whatever comes is a picture or something else that consists of blocks, until somebody says that this is the end.
    let mut next = || -> Option<()> {
        match *file.get(i)? {
            b'!' => i = behind(i + 2)?,
            b',' => {
                let (width, height, flags) = (number(i + 5)?, number(i + 7)?, *file.get(i + 9)?);
                let begin = i + 10 + colours(flags);
                i = behind(begin + 1)?;
                found(Place { at: begin, packed: (i - begin - 1) as u64, dots: width * height });
            }
            _ => return None,
        }
        Some(())
    };
    while next().is_some() {}
    seen.get().max(i)
}

/// What a thread needs.
struct Workspace {
    /// The codes without the sizes of the blocks.
    codes: Vec<u8>,
    /// Where each string stands among the dots, and how long it is.
    strings: [(u32, u32); MOST],
    /// Which code a string with one more dot has: (that of the string << 8 | dot) + 1 in the upper bits, then the code.
    longer: [u32; SLOTS],
}
const SLOTS: usize = 1 << 13;
impl Default for Workspace {
    fn default() -> Self {
        Self { codes: Vec::new(), strings: [(0, 0); MOST], longer: [0; SLOTS] }
    }
}
thread_local!(static SPACE: PerThread<Workspace> = const { PerThread::new() });

/// What a packer did that does not follow from the dots.
#[derive(Default)]
struct Story {
    block: usize,
    begins: bool,
    ends: bool,
    /// How many codes each table had but for the last one, and that one.
    tables: Vec<u64>,
    last: u64,
    /// The bits of the last byte that belong to no code, and all bytes behind it.
    spare: u8,
    behind: Vec<u8>,
    dots: usize,
}

/// Takes the blocks out of `data`, which begins with the bits of a dot. Returns the size of the first one, which nearly always is that of all but the last.
fn join(data: &[u8], codes: &mut Vec<u8>) -> Option<usize> {
    codes.clear();
    let mut rest = data.get(1..)?;
    let size = usize::from(*rest.first()?);
    loop {
        match usize::from(*rest.split_off_first()?) {
            0 => return (size != 0).then_some(size),
            n => codes.add_all(rest.split_off(..n)?),
        }
    }
}

/// Follows the codes. `dots`: where they go, or nothing, to count them. None if that is no picture or something is missing.
fn read(data: &[u8], space: &mut Workspace, mut dots: Option<&mut [u8]>) -> Option<Story> {
    let depth = u32::from(*data.first()?);
    if !DEPTHS.contains(&depth) {
        return None;
    }
    let Workspace { codes, strings, .. } = space;
    let mut story = Story { block: join(data, codes)?, ..Default::default() };
    let clear = 1usize << depth;
    let (mut bits, mut there, mut taken) = (0u64, 0u32, 0usize);
    let (mut next, mut width) = (clear + 2, depth + 1);
    // of the last string, before the first of a table: nothing
    let (mut from, mut long) = (0usize, 0usize);
    let mut at = 0usize;
    let mut is_first = true;
    loop {
        while there < width {
            // whoever does without the code for the end stops with the last byte
            let Some(&b) = codes.get(taken) else {
                story.spare = bits as u8;
                if there >= 8 || long == 0 {
                    return None;
                }
                story.dots = at;
                return Some(story);
            };
            bits |= u64::from(b) << there;
            there += 8;
            taken += 1;
        }
        let code = bits as usize & ((1 << width) - 1);
        bits >>= width;
        there -= width;
        if code == clear {
            if is_first {
                story.begins = true;
            } else {
                story.tables.add(core::mem::take(&mut story.last));
                if story.tables.len() % 256 == 0 {
                    cancel_point();
                }
            }
            (next, width, long, is_first) = (clear + 2, depth + 1, 0, false);
            continue;
        }
        is_first = false;
        if code == clear + 1 {
            story.ends = true;
            story.spare = bits as u8;
            story.behind.add_all(&codes[taken..]);
            story.dots = at;
            return Some(story);
        }
        let n = if code < clear {
            1
        } else if long != 0 && code < next.min(MOST) {
            strings[code].1 as usize
        } else if long != 0 && code == next && next < MOST {
            // the one that this very code adds
            long + 1
        } else {
            return None;
        };
        if long != 0 && next < MOST {
            // the last string, and the first dot of this one, which stands right behind it
            strings[next] = (from as u32, long as u32 + 1);
            next += 1;
            width += u32::from(next == 1 << width && width < WIDEST);
        }
        if let Some(dots) = &mut dots {
            if n > dots.len() - at {
                return None;
            }
            if code < clear {
                dots[at] = code as u8;
            } else {
                let from = strings[code].0 as usize;
                if from + n <= at {
                    dots.copy_within(from..from + n, at);
                } else {
                    // it ends with its own first dot
                    (0..n).for_each(|k| dots[at + k] = dots[from + k]);
                }
            }
        }
        (from, long) = (at, n);
        at += n;
        if at > u32::MAX as usize {
            return None;
        }
        story.last += 1;
    }
}

/// The only unit of a picture, if it is one and has no more than `most` dots. `data` begins with the bits of a dot.
pub fn follow(data: &[u8], packed: u64, most: u64) -> Option<Unit> {
    let data = data.get(..1 + packed as usize)?;
    let dots = PerThread::with(&SPACE, |space| read(data, space, None))?.dots as u64;
    let end = 8 * (1 + packed);
    (dots != 0 && dots <= most).then(|| Unit { begin: 8, end, at: 0, size: dots, last: true, window: Vec::new() })
}
fn whole<'a>(data: &'a [u8], unit: &Unit) -> &'a [u8] {
    &data[..unit.bytes().end as usize]
}
/// The dots of a unit from `follow()`. False if that is not what it was.
pub fn unpack(data: &[u8], unit: &Unit, dots: &mut [u8]) -> bool {
    let n = dots.len();
    PerThread::with(&SPACE, |space| read(whole(data, unit), space, Some(dots))).is_some_and(|x| x.dots == n)
}

/// Notes for a unit, after trying them. Its dots go to `dots`, or zeros if there are none. None if its packer goes other ways: then it stays as it is.
pub fn note(data: &[u8], unit: &Unit, dots: &mut [u8]) -> Option<Vec<u8>> {
    let (data, n) = (whole(data, unit), dots.len());
    let story = PerThread::with(&SPACE, |space| read(data, space, Some(&mut *dots))).filter(|x| x.dots == n);
    let Some(story) = story else {
        dots.fill(0);
        return None;
    };
    let mut again = heap::filled(0, data.len() - 1);
    // All tables but the last one are as long as each other, usually. If not, those that are named end where the others begin.
    let usual = *story.tables.last().unwrap_or(&0);
    let own = story.tables.len() - story.tables.iter().rev().take_while(|x| **x == usual).count();
    // a table that never ended although others did
    let own = if story.last > usual { story.tables.len() } else { own };
    let every = if story.last > usual { 0 } else { usual };
    for (own, every) in [(own, every), (story.tables.len(), 0)] {
        let mut w = ByteWriter::new();
        w.byte(GIF.into());
        w.byte(data[0].into());
        let more = story.spare != 0 || !story.behind.is_empty();
        w.byte(u32::from(story.begins) | u32::from(story.ends) << 1 | u32::from(more) << 2);
        w.byte(story.block as u32);
        w.number(every);
        w.number(own as u64);
        story.tables[..own].iter().for_each(|x| w.number(*x));
        if more {
            w.byte(story.spare.into());
            w.sized(&story.behind);
        }
        let notes = w.into_data();
        if notes.len() < data.len() / 3 && play(&notes, dots, &mut again) && again == data[1..] {
            return Some(notes);
        }
        if every == 0 {
            break;
        }
    }
    None
}

/// The codes on their way into blocks of bytes.
struct Codes<'a> {
    to: &'a mut [u8],
    /// Where the next byte goes, and where the size of its block. What does not fit is only counted.
    at: usize,
    begin: usize,
    block: usize,
    bits: u64,
    there: u32,
}
impl Codes<'_> {
    #[inline(always)]
    fn put(&mut self, place: usize, b: u8) {
        if let Some(x) = self.to.get_mut(place) {
            *x = b;
        }
    }
    #[inline(always)]
    fn byte(&mut self, b: u8) {
        if self.at - self.begin > self.block {
            self.put(self.begin, self.block as u8);
            self.begin = self.at;
            self.at += 1;
        }
        self.put(self.at, b);
        self.at += 1;
    }
    #[inline(always)]
    fn add(&mut self, code: usize, width: u32) {
        self.bits |= (code as u64) << self.there;
        self.there += width;
        while self.there >= 8 {
            self.byte(self.bits as u8);
            self.bits >>= 8;
            self.there -= 8;
        }
    }
    /// The size of the last block and the empty one behind it. False if that is not where it should end.
    fn end(mut self) -> bool {
        self.put(self.begin, (self.at - self.begin - 1) as u8);
        self.put(self.at, 0);
        self.at + 1 == self.to.len()
    }
}

/// Makes the blocks of a picture again. False if the notes do not fit.
pub fn play(notes: &[u8], dots: &[u8], to: &mut [u8]) -> bool {
    PerThread::with(&SPACE, |space| try_to_play(notes, dots, to, space).is_some())
}
fn try_to_play(notes: &[u8], dots: &[u8], to: &mut [u8], space: &mut Workspace) -> Option<()> {
    let check = |b: bool| b.then_some(());
    let mut r = ByteReader::new(notes);
    check(r.byte() == GIF)?;
    let (depth, flags, block) = (u32::from(r.byte()), r.byte(), usize::from(r.byte()));
    check(DEPTHS.contains(&depth) && flags < 8 && block != 0 && !dots.is_empty())?;
    let every = r.number();
    let mut named = r.number_up_to(r.left() as u64);
    // The place of the first number, so that nobody needs a list of them.
    let clear = 1usize << depth;
    let mut length_of_next = |r: &mut ByteReader| {
        if named == 0 {
            return every;
        }
        named -= 1;
        r.number()
    };
    let longer = &mut space.longer;
    let most = to.len();
    let mut out = Codes { to, at: 1, begin: 0, block, bits: 0, there: 0 };
    let (mut next, mut width) = (clear + 2, depth + 1);
    // Usually hardly any two strings want the same slot. Whoever has chosen the dots so that all of them do shall not keep anybody waiting for hours.
    let mut patience = (1 << 20) + 64 * dots.len() as u64;
    longer.fill(0);
    if flags & 1 != 0 {
        out.add(clear, width);
    }
    let mut left = length_of_next(&mut r);
    let mut rest = dots;
    let mut string = usize::from(*rest.split_off_first()?);
    check(string < clear)?;
    let mut tables = 0u32;
    'strings: loop {
        // the longest string that is known
        let (slot, dot) = loop {
            let Some(&dot) = rest.split_off_first() else {
                out.add(string, width);
                break 'strings;
            };
            check(usize::from(dot) < clear)?;
            let key = (string as u32) << 8 | u32::from(dot);
            let mut slot = (key.wrapping_mul(0x9E37_79B1) >> (32 - SLOTS.ilog2())) as usize;
            while longer[slot] != 0 && longer[slot] >> WIDEST != key + 1 {
                slot = (slot + 1) % SLOTS;
                patience -= 1;
            }
            check(patience > SLOTS as u64)?;
            if longer[slot] == 0 {
                break (slot, dot);
            }
            string = longer[slot] as usize & (MOST - 1);
        };
        out.add(string, width);
        if next < MOST {
            longer[slot] = ((string as u32) << 8 | u32::from(dot)) + 1 << WIDEST | next as u32;
            next += 1;
            // whoever unpacks knows it a code later
            width += u32::from(next > 1 << width && width < WIDEST);
        }
        left = left.wrapping_sub(1);
        if left == 0 {
            out.add(clear, width);
            check(out.at < most)?;
            tables += 1;
            if tables % 256 == 0 {
                cancel_point();
            }
            longer.fill(0);
            (next, width) = (clear + 2, depth + 1);
            left = length_of_next(&mut r);
        }
        string = usize::from(dot);
    }
    if flags & 2 != 0 {
        // the string before it is one more that whoever unpacks knows by now
        width += u32::from(next == 1 << width && width < WIDEST);
        out.add(clear + 1, width);
    }
    let more = flags & 4 != 0;
    let spare = if more { r.byte() } else { 0 };
    if out.there != 0 {
        out.byte(out.bits as u8 | spare << out.there);
    }
    if more {
        r.sized().iter().for_each(|b| out.byte(*b));
    }
    check(r.ok() && r.left() == 0 && out.end())
}
