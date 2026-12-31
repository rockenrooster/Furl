//! Takes streams of DEFLATE apart and puts them together again, bit for bit.
//!
//! What lies in ZIP, GZIP and other files is packed already: nothing can be found in it, neither repeats nor words. Its content can be
//! packed much better, but a packer has many ways to write the same content down, and in the end its very own bytes have to be
//! there again. So notes are taken of what it did, as far as it cannot be foretold (`foresight.rs`). For most streams that is next to
//! nothing.
//!
//! A long stream is treated in units of whole blocks, each of which can be made again without the others. The notes of one:
//!
//! ```text
//!   manner of the packer (1 byte), and if that packs in parts: how many bytes of the first one came before the unit
//!   where in its first byte the unit begins, + 8 if it is the last one (1 byte)
//!   the bits of that byte that belong to the unit before, if there are any (1 byte)
//!   number of blocks, and for each: kind, + 4 for the last one of the stream, + 8 if its codes are not as foretold (1 byte),
//!     bytes or tokens in it, and codes that are not: their size in bits, the bits
//!   number of tokens that are not as foretold, and for each: how many were in between, 0 for a byte or length - 2, and
//!     then the distance, or 0 if at least that was right
//! ```
//!
//! Pictures in GIF files are not DEFLATE but made again in the same way, with notes of their own (`gif.rs`).
pub mod codes;
pub mod foresight;
pub mod gif;
pub mod letters;

use codes::{BitWriter, Codes, Often, distance_symbol, length_symbol, usual_codes};
use foresight::{Chains, Foresight, LONGEST, MANNERS, Manner, PART, Token, WINDOW};

use super::deflate::{BitSource, Both, Inflater, Log, Whole, read_lengths};
use crate::base::Buffer;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::heap::{self, Roomy};
use crate::base::per_thread::PerThread;
use crate::base::pool::cancel_point;

/// How much of what came before a unit it may need.
pub const MOST_WINDOW: u64 = WINDOW as u64;
/// In PNG files a stream can be cut into slices. So many other bytes lie between two of them: checksum of a slice, size and name of the next one.
pub const BETWEEN: u64 = 12;

/// A stretch of whole blocks.
#[derive(Clone, Default)]
pub struct Unit {
    /// Where its first bit is in the stream, and the first one behind it.
    pub begin: u64,
    pub end: u64,
    /// Where its content begins, and how much there is.
    pub at: u64,
    pub size: u64,
    /// With the end of the stream.
    pub last: bool,
    /// The content before it, as far as matches can refer to it.
    pub window: Vec<u8>,
}
impl Unit {
    /// The bytes that are made of it: the first one also has the last bits of the unit before.
    pub fn bytes(&self) -> core::ops::Range<u64> {
        self.begin / 8..if self.last { self.end.div_ceil(8) } else { self.end / 8 }
    }
    /// If the stream consists of parts, how much of the one in which this begins came before.
    const fn inside(&self) -> usize {
        (self.at % PART as u64) as usize
    }
}

/// What a thread needs.
pub struct Workspace {
    inflater: Option<Inflater>,
    log: Box<Log>,
    chains: Box<Chains>,
    /// The window, and then the content of a unit.
    bytes: Buffer<u8>,
    /// What was foretold for a unit, and what has been written of a block.
    tokens: Vec<u32>,
    written: Vec<u32>,
}
impl Default for Workspace {
    fn default() -> Self {
        Self {
            inflater: None,
            log: Default::default(),
            chains: Chains::new(),
            bytes: Buffer::new(),
            tokens: Vec::new(),
            written: Vec::new(),
        }
    }
}
thread_local!(static SPACE: PerThread<Workspace> = const { PerThread::new() });

/// How much is done to find out about a packer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effort {
    /// If many manners are alike in the beginning, only a few of them have a go at the rest.
    Quick,
    /// All of them have.
    Normal,
    /// Rather strange packers get a try as well, and if no manner suits all of a stream, those that suit its beginning have a go at it.
    Thorough,
}

/// All manners, those first that are most likely: what most programs use for files and for pictures.
static LIKELY: [u8; MANNERS.len()] = {
    const FIRST: [u8; 12] = [0, 1, 44, 45, 2, 3, 9, 4, 6, 5, 52, 53];
    let mut all = [0; MANNERS.len()];
    let (mut n, mut i) = (0, 0);
    while n < FIRST.len() {
        all[n] = FIRST[n];
        n += 1;
    }
    while i < MANNERS.len() {
        let (mut k, mut is_there) = (0, false);
        while k < FIRST.len() {
            is_there |= FIRST[k] as usize == i;
            k += 1;
        }
        if !is_there {
            all[n] = i as u8;
            n += 1;
        }
        i += 1;
    }
    assert!(n == MANNERS.len());
    all
};

/// Where a stream goes on: everything about the next unit but its end and its size.
pub type Rest = Unit;

/// Follows a stream from a place between two blocks on, and cuts it into units with about `size` bytes of content. `data`: what comes
/// from there on, but for `skip` bits, in two portions. `window`: the content before. Ends where the stream does, or before anything
/// that makes no sense. If `data` ends sooner, or there are more than `most` bytes of content, the second result tells where it goes on.
pub fn follow(data: [&[u8]; 2], skip: u32, window: &[u8], size: u64, most: u64) -> (Vec<Unit>, Option<Rest>) {
    PerThread::with(&SPACE, |space| {
        let inflater = space.inflater.get_or_insert_with(|| Inflater::new(false));
        inflater.resume(window);
        let mut from = BitSource::new(Both(data));
        let mut units: Vec<Unit> = Vec::new();
        if skip != 0 {
            if !from.need(skip) {
                return (units, None);
            }
            from.take(skip);
        }
        let mut unit = Unit { begin: skip.into(), window: heap::copy_of(window), ..Default::default() };
        let before = window.len() as u64;
        while !unit.last {
            inflater.pause_after(before + unit.at + size);
            loop {
                cancel_point();
                match inflater.next(&mut from).map(|part| part.is_empty()) {
                    Ok(true) => break,
                    Ok(false) if inflater.content() - before <= most => {}
                    Ok(false) => return (units, Some(unit)),
                    Err(_) => return (units, from.has_ended().then_some(unit)),
                }
            }
            (unit.end, unit.last) = (from.position(), inflater.is_done());
            unit.size = inflater.content() - before - unit.at;
            let next = Unit {
                begin: unit.end,
                at: unit.at + unit.size,
                window: if unit.last { Vec::new() } else { heap::copy_of(inflater.window()) },
                last: unit.last,
                ..Default::default()
            };
            units.add(core::mem::replace(&mut unit, next));
        }
        (units, None)
    })
}

/// How much content a stream has for its packed bytes, judging by its beginning: packed bytes, their content, and whether that is all of it.
/// None if it is no stream. Looks at `most` bytes of content and a little more.
pub fn peek(data: &[u8], most: u64) -> Option<(u64, u64, bool)> {
    PerThread::with(&SPACE, |space| {
        let inflater = space.inflater.get_or_insert_with(|| Inflater::new(false));
        inflater.resume(&[]);
        let mut from = BitSource::new(Whole::new(data));
        let mut is_all = false;
        while !is_all && inflater.content() < most {
            match inflater.next(&mut from).map(|part| part.is_empty()) {
                Ok(ends) => is_all = ends,
                Err(_) if from.has_ended() => break,
                Err(_) => return None,
            }
        }
        Some((from.position().div_ceil(8), inflater.content(), is_all))
    })
}

/// Whether a stream is what its packer has made: it comes to an end, and if zlib has written a checksum behind it, that is the one of its content. None if `data` ends before that, or if there are more than
/// `most` bytes of content.
pub fn is_right(data: &[u8], has_checksum: bool, most: u64) -> Option<bool> {
    PerThread::with(&SPACE, |space| {
        let inflater = space.inflater.get_or_insert_with(|| Inflater::new(false));
        inflater.resume(&[]);
        let mut from = BitSource::new(Whole::new(data));
        let mut sum = 1;
        loop {
            cancel_point();
            match inflater.next(&mut from) {
                Ok([]) => break,
                Ok(part) => sum = if has_checksum { adler32(sum, part) } else { sum },
                Err(_) => return (!from.has_ended()).then_some(false),
            }
            if inflater.content() > most {
                return None;
            }
        }
        let there = data.get(from.position().div_ceil(8) as usize..)?.first_chunk();
        if has_checksum { there.map(|x| u32::from_be_bytes(*x) == sum) } else { Some(true) }
    })
}
/// The checksum of zlib, which begins with 1.
fn adler32(before: u32, data: &[u8]) -> u32 {
    let (mut a, mut b) = (before & 0xffff, before >> 16);
    // so many bytes until the second one could get too large
    for part in data.chunks(5552) {
        for x in part {
            a += u32::from(*x);
            b += a;
        }
        (a, b) = (a % 65521, b % 65521);
    }
    b << 16 | a
}

/// Length and distance as they stand in the log.
const fn token_of(x: u32) -> Token {
    if x == 0 { Token::BYTE } else { Token { length: (x >> 16) as u16, distance: x as u16 } }
}
const fn number_of(x: Token) -> u32 {
    (x.length as u32) << 16 | x.distance as u32
}

/// Who says what comes next, when a unit is made again.
trait Guess {
    fn guess(&mut self, at: usize) -> Token;
    fn settle(&mut self, at: usize, token: Token, expected: bool);
    fn stored(&mut self, size: usize, end: usize);
    fn is_patient(&self) -> bool;
}
impl Guess for Foresight<'_> {
    fn guess(&mut self, at: usize) -> Token {
        self.guess(at)
    }
    fn settle(&mut self, at: usize, token: Token, expected: bool) {
        self.settle(at, token, expected);
    }
    fn stored(&mut self, size: usize, end: usize) {
        self.stored(size, end);
    }
    fn is_patient(&self) -> bool {
        self.is_patient()
    }
}
/// What was foretold when the notes were taken. It would be the same once more.
struct Remembered<'a>(core::slice::Iter<'a, u32>);
impl Guess for Remembered<'_> {
    fn guess(&mut self, _: usize) -> Token {
        self.0.next().map_or(Token::BYTE, |x| Token { length: (x >> 16) as u16, distance: *x as u16 })
    }
    fn settle(&mut self, _: usize, _: Token, _: bool) {}
    fn stored(&mut self, _: usize, _: usize) {}
    fn is_patient(&self) -> bool {
        true
    }
}
impl Workspace {
    /// Takes a unit apart. `data`: from where its positions count. Without a log there is only the content.
    fn take(&mut self, data: &[u8], unit: &Unit, with_log: bool) -> bool {
        let Self { inflater, log, bytes, .. } = self;
        let inflater = inflater.get_or_insert_with(|| Inflater::new(false));
        inflater.resume(&unit.window);
        // there can be empty blocks at the end of a stream
        inflater.pause_after(if unit.last { u64::MAX } else { unit.window.len() as u64 + unit.size });
        log.tokens.clear();
        log.blocks.clear();
        inflater.log(with_log.then(|| core::mem::take(log)));
        let first = unit.begin / 8;
        let mut from = BitSource::new(Whole::new(&data[first as usize..]));
        let skip = (unit.begin % 8) as u32;
        let mut good = skip == 0 || from.need(skip);
        if good {
            from.take(skip);
        }
        let mut at = unit.window.len();
        bytes.resize(at + unit.size as usize);
        bytes[..at].copy_from_slice(&unit.window);
        while good {
            match inflater.next(&mut from) {
                Ok([]) => break,
                Ok(part) if part.len() <= bytes.len() - at => {
                    bytes[at..at + part.len()].copy_from_slice(part);
                    at += part.len();
                }
                _ => good = false,
            }
        }
        *log = inflater.log(None).unwrap_or_default();
        for block in &mut log.blocks {
            block.codes = (block.codes.0 + 8 * first, block.codes.1 + 8 * first);
        }
        good && at == bytes.len() && from.position() + 8 * first == unit.end
    }
    /// How often a packer of this manner would have done something else in the first `tokens`, up to `limit`.
    fn misses(&mut self, manner: usize, unit: &Unit, tokens: usize, limit: usize) -> usize {
        self.misses_from(manner, unit, 0, tokens, limit)
    }
    /// The same for `tokens` behind the first `skip` ones.
    fn misses_from(&mut self, manner: usize, unit: &Unit, mut skip: usize, tokens: usize, limit: usize) -> usize {
        let Self { log, chains, bytes, .. } = self;
        let mut at = unit.window.len();
        let mut all = log.tokens.iter();
        let mut blocks = log.blocks.iter();
        // what is left of the block in which it begins
        let mut rest = 0;
        while skip != 0
            && let Some(block) = blocks.next()
        {
            if block.kind == 0 {
                at += block.count;
                continue;
            }
            let here = block.count.min(skip);
            at += all.by_ref().take(here).map(|x| usize::from(token_of(*x).length)).sum::<usize>();
            (skip, rest) = (skip - here, block.count - here);
        }
        let begin = at.saturating_sub(WINDOW);
        let inside = (unit.inside() + at - unit.window.len()) % PART;
        let bytes = &bytes[begin..];
        at -= begin;
        let mut foresight = Foresight::new(bytes, MANNERS[manner], at, inside, chains);
        let (mut wrong, mut left) = (0, tokens);
        let first = (rest != 0).then_some((1, rest));
        for (kind, count) in first.into_iter().chain(blocks.map(|b| (b.kind, b.count))) {
            if kind == 0 {
                at += count;
                foresight.stored(count, at);
                continue;
            }
            for &x in all.by_ref().take(count.min(left)) {
                let token = token_of(x);
                let right = foresight.guess(at) == token;
                foresight.settle(at, token, right);
                at += usize::from(token.length);
                if !right {
                    wrong += 1;
                    if wrong >= limit {
                        return wrong;
                    }
                }
            }
            left -= count.min(left);
            if left == 0 {
                break;
            }
        }
        if foresight.is_patient() { wrong } else { limit }
    }
    /// Whether it is plain that no manner explains it, without trying any. All of them take a match for as long as it goes. Packers that look for the shortest way (Zopfli, 7-Zip, those that make
    /// pictures smaller) cut a tenth to a half of them short, and the notes would take as much as they save.
    fn is_strange(&self, unit: &Unit, effort: Effort) -> bool {
        const SOME: usize = 2000;
        let (matches, short) = self.cut_short(unit, SOME);
        matches >= 32 && short * if effort == Effort::Thorough { 3 } else { 6 } > matches
    }
    /// Of the first matches: how many there are, and how many could have been longer.
    fn cut_short(&self, unit: &Unit, most: usize) -> (usize, usize) {
        let bytes = &self.bytes[..];
        let (mut at, mut matches, mut short) = (unit.window.len(), 0, 0);
        let mut all = self.log.tokens.iter();
        for block in &self.log.blocks {
            if block.kind == 0 {
                at += block.count;
                continue;
            }
            for &x in all.by_ref().take(block.count) {
                let token = token_of(x);
                let end = at + usize::from(token.length);
                if token.is_match() {
                    matches += 1;
                    let more = usize::from(token.length) < LONGEST && end < bytes.len();
                    short += usize::from(more && bytes[end] == bytes[end - usize::from(token.distance)]);
                    if matches == most {
                        return (matches, short);
                    }
                }
                at = end;
            }
        }
        (matches, short)
    }
    /// So many tokens tell which manner it is.
    fn enough_tokens(&self) -> usize {
        self.tokens_in(200 << 10).clamp(2000, 24_000).min(self.log.tokens.len())
    }
    /// The manner that explains most of what has been taken apart. None if none does so.
    fn best_manner(&mut self, unit: &Unit, effort: Effort) -> Option<usize> {
        // Everybody has a go at the first tokens, the better ones at four times as many, and the best of these at all it takes.
        let first = self.tokens_in(24 << 10).clamp(200, 1500).min(self.log.tokens.len());
        let more = self.enough_tokens();
        let mut left: Vec<(usize, usize)> = heap::gather(LIKELY.iter().copied().map(|m| (0, usize::from(m))));
        let is_all = first == self.log.tokens.len(); // as in icons, of which programs have thousands
        for tokens in [first, more.min(4 * first)] {
            let mut least = tokens / 4; // whoever does worse knows nothing, and the notes would be too long
            for x in &mut left {
                x.0 = self.misses(x.1, unit, tokens, least + least / 4 + 3);
                least = least.min(x.0);
                if is_all && self.is_good(x.0, tokens) {
                    return Some(x.1); // nobody does any better
                }
            }
            left.retain(|x| x.0 < least + least / 4 + 3);
            left.sort_by_key(|x| x.0);
            // Many can be as good as each other in the beginning. If all of them are bad, a few of those will do.
            if least > tokens / 50 || effort == Effort::Quick {
                left.truncate(6);
            }
        }
        if let [(_, only)] = left[..] {
            return Some(only); // whether it is good enough shows when it is used
        }
        let (mut best, mut least) = (None, more / 2 + 1);
        for (_, manner) in left {
            let wrong = self.misses(manner, unit, more, least);
            if wrong < least {
                (best, least) = (Some(manner), wrong);
            }
            if self.is_good(least, more) {
                break;
            }
        }
        best
    }
    /// Where nothing comes again, all manners do the same, and a stream can begin with a good deal of that. So if the one that was chosen by the beginning does not suit the rest, those that suit the
    /// beginning as well have a go at all of it. None if there are no others.
    fn manner_for_all(&mut self, unit: &Unit) -> Option<usize> {
        let (some, all) = (self.enough_tokens(), self.log.tokens.len());
        if some == all {
            return None;
        }
        let mut enough = 1;
        while self.is_good(enough, some) {
            enough += 1;
        }
        let alike: Vec<usize> =
            heap::gather((0..MANNERS.len()).filter(|&m| self.misses(m, unit, some, enough) < enough));
        if alike.len() < 2 {
            return None;
        }
        // the middle tells as much as all of it
        let (skip, tokens) = if all > 4 * some { (all / 2, some) } else { (0, all) };
        let (mut best, mut least) = (None, tokens / 2 + 1);
        for manner in alike {
            let wrong = self.misses_from(manner, unit, skip, tokens, least);
            if wrong < least {
                (best, least) = (Some(manner), wrong);
            }
            if self.is_good(least, tokens) {
                break;
            }
        }
        best
    }
    /// How many tokens it takes for so much content.
    fn tokens_in(&self, bytes: usize) -> usize {
        let mut left = bytes as u64;
        let mut stored = self.log.blocks.iter().filter(|b| b.kind == 0).map(|b| b.count as u64).sum::<u64>();
        // where stored blocks are does not matter so much
        stored = stored.min(left / 2);
        left -= stored;
        let there = |x: &&u32| {
            let is_there = left != 0;
            left = left.saturating_sub(token_of(**x).length.into());
            is_there
        };
        self.log.tokens.iter().take_while(there).count()
    }
    /// So few wrong guesses that nobody has to look for a better manner.
    const fn is_good(&self, wrong: usize, tokens: usize) -> bool {
        wrong <= tokens / 8000 + 1
    }

    /// The notes for a unit that has been taken apart, and how many tokens are not as foretold. None if it is odd, or if they take more than `most` bytes. `is_guess`: gives up as
    /// soon as it is clear that this is the wrong manner.
    fn note(&mut self, data: &[u8], unit: &Unit, manner: usize, is_guess: bool, most: usize) -> (Option<Vec<u8>>, u64) {
        let Self { log, chains, bytes, tokens: guesses, .. } = self;
        guesses.clear();
        guesses.make_room(log.tokens.len());
        let window = unit.window.len();
        let mut w = ByteWriter::new();
        w.byte(manner as u32);
        if MANNERS[manner].parts {
            w.number(unit.inside() as u64);
        }
        let skip = (unit.begin % 8) as u32;
        w.byte(skip | u32::from(unit.last) << 3);
        if skip != 0 {
            w.byte(u32::from(data[unit.begin as usize / 8]) & ((1 << skip) - 1));
        }
        w.number(log.blocks.len() as u64);
        let mut foresight = Foresight::new(bytes, MANNERS[manner], window, unit.inside(), chains);
        let (mut others, mut count, mut gap) = (ByteWriter::new(), 0u64, 0u64);
        let (mut at, mut all) = (window, &log.tokens[..]);
        for block in &log.blocks {
            let head = u32::from(block.kind) | u32::from(block.last) << 2;
            if block.kind == 0 {
                w.byte(head);
                w.number(block.count as u64);
                at += block.count;
                foresight.stored(block.count, at);
                continue;
            }
            let Some(tokens) = all.split_off(..block.count) else { return (None, 0) };
            let mut often = Often::default();
            for &x in tokens {
                let token = token_of(x);
                let guess = foresight.guess(at);
                guesses.push(number_of(guess));
                foresight.settle(at, token, guess == token);
                often.count(token, bytes[at]);
                at += usize::from(token.length);
                if guess == token {
                    gap += 1;
                    continue;
                }
                others.number(gap);
                others.number(if token.is_match() { u64::from(token.length) - 2 } else { 0 });
                if token.is_match() {
                    others.number(if token.distance == guess.distance { 0 } else { token.distance.into() });
                }
                (count, gap) = (count + 1, 0);
                if others.len() > most || is_guess && count >= 50 && count > guesses.len() as u64 / 200 {
                    return (None, count);
                }
            }
            let own = if block.kind == 2 { Some(bits_of(data, block.codes)) } else { None };
            let as_expected = own.as_ref().is_none_or(|own| {
                let mut same = heap::filled(0u8, own.len() + 8);
                let mut to = BitWriter::new(&mut same, 0, 0);
                often.codes().write(&mut to);
                let bits = to.position() as u64;
                to.to_byte_border();
                to.finish().is_some() && bits == block.codes.1 - block.codes.0 && same[..own.len()] == own[..]
            });
            w.byte(head | u32::from(!as_expected) << 3);
            w.number(block.count as u64);
            if let Some(own) = own.filter(|_| !as_expected) {
                w.number(block.codes.1 - block.codes.0);
                w.bytes(&own);
            }
        }
        w.number(count);
        w.bytes(others.data());
        (foresight.is_patient().then(|| w.into_data()), count)
    }
}
/// Bits of a stream, from a new byte on.
fn bits_of(data: &[u8], (begin, end): (u64, u64)) -> Vec<u8> {
    let mut from = BitSource::new(Whole::new(&data[(begin / 8) as usize..]));
    let skip = (begin % 8) as u32;
    if from.need(skip) {
        from.take(skip);
    }
    let mut left = end - begin;
    let mut out = heap::list(left.div_ceil(8) as usize);
    while left != 0 {
        let n = left.min(8) as u32;
        out.push(if from.need(n) { from.take(n) as u8 } else { 0 });
        left -= u64::from(n);
    }
    out
}

/// Only the content of a unit. False if that is not what it was.
pub fn unpack(data: &[u8], unit: &Unit, content: &mut [u8]) -> bool {
    PerThread::with(&SPACE, |space| {
        let good = space.take(data, unit, false);
        if good {
            content.copy_from_slice(&space.bytes[unit.window.len()..]);
        }
        good
    })
}

/// The manner of whoever packed a unit. `guess` is tried before all others. None if this packer is too strange.
pub fn recognise(data: &[u8], unit: &Unit, guess: usize, effort: Effort) -> Option<usize> {
    PerThread::with(&SPACE, |space| {
        if !space.take(data, unit, true) {
            return None;
        }
        if space.is_strange(unit, effort) {
            return None;
        }
        let tokens = space.enough_tokens();
        let mut enough = 1;
        while space.is_good(enough, tokens) {
            enough += 1;
        }
        // there it gives up
        let wrong = space.misses(guess, unit, tokens, enough);
        if wrong < enough { Some(guess) } else { space.best_manner(unit, effort) }
    })
}

/// Notes for a unit, after trying them. Its content goes to `content`, or zeros if there is none. `manner`: that of the stream, if it is known already, and if
/// not a guess, which is replaced. None if this packer is too strange: then the unit stays as it is.
pub fn note(
    data: &[u8], unit: &Unit, content: &mut [u8], manner: &mut usize, is_known: bool, effort: Effort,
) -> Option<Vec<u8>> {
    PerThread::with(&SPACE, |space| {
        if !space.take(data, unit, true) {
            content.fill(0);
            return None;
        }
        let window = unit.window.len();
        content.copy_from_slice(&space.bytes[window..]);
        let bytes = unit.bytes();
        let packed = &data[bytes.start as usize..bytes.end as usize];
        let most = packed.len() / 3;
        let fits = |notes: &Vec<u8>| notes.len() <= most;
        if !is_known && space.is_strange(unit, effort) {
            return None;
        }
        let (notes, others) = space.note(data, unit, *manner, !is_known, most);
        let is_good = space.is_good(others as usize, space.log.tokens.len());
        let gave_up = notes.is_none();
        let mut notes = notes.filter(fits);
        if notes.is_none() || !(is_known || is_good) {
            let better = space.best_manner(unit, effort)?;
            if better != *manner || gave_up {
                *manner = better;
                notes = space.note(data, unit, better, false, most).0.filter(fits);
            }
        }
        if notes.is_none()
            && effort == Effort::Thorough
            && let Some(other) = space.manner_for_all(unit).filter(|m| m != manner)
        {
            *manner = other;
            notes = space.note(data, unit, other, false, most).0.filter(fits);
        }
        let notes = notes?;
        // whoever unpacks it does exactly this, but has to find out once more what was foretold
        let mut again = heap::filled(0u8, packed.len());
        let Workspace { bytes, tokens, written, .. } = space;
        let good = play_with(&notes, bytes, window, &mut again, |_, _| Remembered(tokens.iter()), written);
        (good && again == packed).then_some(notes)
    })
}

/// Makes the bytes of a unit again. `bytes`: `window` bytes of what came before, then its content. False if the notes do not fit.
pub fn play(notes: &[u8], bytes: &[u8], window: usize, to: &mut [u8]) -> bool {
    match notes.first() {
        Some(&gif::GIF) => return window == 0 && gif::play(notes, bytes, to),
        Some(&letters::LETTERS) => return window == 0 && letters::play(notes, bytes, to),
        _ => {}
    }
    PerThread::with(&SPACE, |space| {
        let Workspace { chains, written, .. } = space;
        play_with(
            notes,
            bytes,
            window,
            to,
            |manner, inside| Foresight::new(bytes, manner, window, inside, chains),
            written,
        )
    })
}
fn play_with<'a, G: Guess>(
    notes: &'a [u8], bytes: &[u8], window: usize, to: &mut [u8], who: impl FnOnce(Manner, usize) -> G,
    tokens: &mut Vec<u32>,
) -> bool {
    if window > WINDOW || window > bytes.len() {
        return false;
    }
    let mut r = ByteReader::new(notes);
    let Some(manner) = MANNERS.get(usize::from(r.byte())) else { return false };
    let inside = if manner.parts { r.number_up_to(PART as u64) as usize } else { 0 };
    let how = r.byte();
    let (skip, last) = (u32::from(how & 7), how & 8 != 0);
    let bits = if skip != 0 { r.byte() } else { 0 };
    if how > 15 || u32::from(bits) >= 1 << skip {
        return false;
    }
    // First all blocks, and then the exceptions. A few kilobytes can hold a hundred million blocks with nothing in them, so nobody makes a list of these: they are read once more when it is their turn.
    struct Block<'a> {
        head: u8,
        count: usize,
        codes: (u64, &'a [u8]),
    }
    let read_block = |r: &mut ByteReader<'a>| {
        let head = r.byte();
        let count = r.number_up_to(bytes.len() as u64) as usize;
        let mut codes = (0, &[][..]);
        if head & 8 != 0 {
            let bits = r.number_up_to(8 * 320);
            codes = (bits, r.bytes(bits.div_ceil(8)));
        }
        let good = r.ok() && head < 16 && head & 3 != 3 && (head & 8 == 0 || head & 3 == 2);
        good.then_some(Block { head, count, codes })
    };
    let count = r.number_up_to(r.left() as u64 / 2);
    let mut blocks = r.clone();
    if !(0..count).all(|_| read_block(&mut r).is_some()) {
        return false;
    }
    let others = r.number_up_to(r.left() as u64);
    if !r.ok() {
        return false;
    }
    let mut left = others;
    let mut next = |r: &mut ByteReader| {
        left = left.checked_sub(1)?;
        Some(r.number())
    };
    let mut gap = next(&mut r);

    let usual = usual_codes();
    let mut foresight = who(*manner, inside);
    let mut out = BitWriter::new(to, bits, skip);
    let mut at = window;
    for _ in 0..count {
        let Some(block) = read_block(&mut blocks) else { return false };
        let kind = u32::from(block.head & 3);
        out.put(u32::from(block.head >> 2 & 1) | kind << 1, 3);
        if kind == 0 {
            let Some(content) = bytes.get(at..at + block.count).filter(|x| x.len() <= 0xffff) else { return false };
            out.to_byte_border();
            out.put(block.count as u32, 16);
            out.put(!block.count as u32 & 0xffff, 16);
            out.bytes(content);
            at += block.count;
            foresight.stored(block.count, at);
            continue;
        }
        let begin = at;
        let mut often = Often::default();
        tokens.clear();
        tokens.make_room(block.count);
        for _ in 0..block.count {
            if at >= bytes.len() {
                return false;
            }
            let mut token = foresight.guess(at);
            let expected = gap != Some(0);
            if expected {
                gap = gap.map(|n| n - 1);
            } else {
                let length = r.number_up_to(LONGEST as u64 - 2) as u16;
                if length == 0 {
                    token = Token::BYTE;
                } else {
                    let distance = r.number_up_to(WINDOW as u64) as u16;
                    let same = token.distance;
                    token = Token { length: length + 2, distance: if distance == 0 { same } else { distance } };
                    if token.distance == 0 || usize::from(token.length) > bytes.len() - at || token.length < 3 {
                        return false;
                    }
                }
                gap = next(&mut r);
            }
            foresight.settle(at, token, expected);
            often.count(token, bytes[at]);
            tokens.push(number_of(token));
            at += usize::from(token.length);
        }
        let mut at = begin;
        let mut write =
            |out: &mut BitWriter, literals: &dyn Fn(usize, &mut BitWriter) -> bool, distances: &Codes<30>| {
                let mut good = true;
                for &x in tokens.iter() {
                    let (length, distance) = ((x >> 16) as u16, x as u16);
                    if length == 1 {
                        good &= literals(bytes[at].into(), out);
                    } else {
                        let (s, more, bits) = length_symbol(length);
                        good &= literals(s, out);
                        out.put(more, bits);
                        let (s, more, bits) = distance_symbol(distance);
                        good &= distances.put(s, out);
                        out.put(more, bits);
                    }
                    at += usize::from(length);
                }
                good && literals(256, out)
            };
        let good = if kind == 1 {
            write(&mut out, &|s, out| usual.0.put(s, out), &usual.1)
        } else if block.head & 8 == 0 {
            let codes = often.codes();
            codes.write(&mut out);
            write(&mut out, &|s, out| codes.literals.put(s, out), &codes.distances)
        } else {
            let (bits, own) = block.codes;
            let mut from = BitSource::new(Whole::new(own));
            let Some((lengths, literals, all)) = read_lengths(&mut from, false) else { return false };
            if from.position() != bits {
                return false;
            }
            for (i, &x) in own.iter().enumerate() {
                out.put(x.into(), (bits - 8 * i as u64).min(8) as u32);
            }
            let (mut a, mut b) = ([0; 286], [0; 30]);
            a[..literals].copy_from_slice(&lengths[..literals]);
            b[..all - literals].copy_from_slice(&lengths[literals..all]);
            let codes = Codes::new(a);
            write(&mut out, &|s, out| codes.put(s, out), &Codes::new(b))
        };
        if !good {
            return false;
        }
    }
    if last {
        out.to_byte_border();
    }
    let size = to_size(out);
    r.ok() && r.at_end() && gap.is_none() && at == bytes.len() && foresight.is_patient() && size == Some(to.len())
}
fn to_size(out: BitWriter) -> Option<usize> {
    out.finish()
}
