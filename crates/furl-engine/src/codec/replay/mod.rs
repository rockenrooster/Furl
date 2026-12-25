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
pub mod codes;
pub mod foresight;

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
        let Self { log, chains, bytes, .. } = self;
        let window = unit.window.len();
        let mut foresight = Foresight::new(bytes, MANNERS[manner], window, unit.inside(), chains);
        let (mut at, mut wrong, mut left) = (window, 0, tokens);
        let mut all = log.tokens.iter();
        for block in &log.blocks {
            if block.kind == 0 {
                at += block.count;
                foresight.stored(block.count, at);
                continue;
            }
            for &x in all.by_ref().take(block.count.min(left)) {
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
            left -= block.count.min(left);
            if left == 0 {
                break;
            }
        }
        if foresight.is_patient() { wrong } else { limit }
    }
    /// So many tokens tell which manner it is.
    fn enough_tokens(&self) -> usize {
        self.tokens_in(200 << 10).clamp(2000, 24_000).min(self.log.tokens.len())
    }
    /// The manner that explains most of what has been taken apart. None if none does so. `in_a_hurry`: takes the best of a few if many are
    /// alike in the beginning.
    fn best_manner(&mut self, unit: &Unit, in_a_hurry: bool) -> Option<usize> {
        // Everybody has a go at the first tokens, the better ones at four times as many, and the best of these at all it takes.
        let first = self.tokens_in(24 << 10).clamp(200, 1500).min(self.log.tokens.len());
        let more = self.enough_tokens();
        let mut left: Vec<(usize, usize)> = heap::gather((0..MANNERS.len()).map(|m| (0, m)));
        for tokens in [first, more.min(4 * first)] {
            let mut least = tokens / 2; // whoever does worse knows nothing
            for x in &mut left {
                x.0 = self.misses(x.1, unit, tokens, least + least / 4 + 3);
                least = least.min(x.0);
            }
            left.retain(|x| x.0 < least + least / 4 + 3);
            left.sort_by_key(|x| x.0);
            // Many can be as good as each other in the beginning. If all of them are bad, a few of those will do.
            if least > tokens / 50 || in_a_hurry {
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

    /// The notes for a unit that has been taken apart, and how many tokens are not as foretold. None if it is odd. `is_guess`: gives up as
    /// soon as it is clear that this is the wrong manner.
    fn note(&mut self, data: &[u8], unit: &Unit, manner: usize, is_guess: bool) -> (Option<Vec<u8>>, u64) {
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
                if is_guess && count >= 50 && count > guesses.len() as u64 / 200 {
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
pub fn recognise(data: &[u8], unit: &Unit, guess: usize, in_a_hurry: bool) -> Option<usize> {
    PerThread::with(&SPACE, |space| {
        if !space.take(data, unit, true) {
            return None;
        }
        let tokens = space.enough_tokens();
        let mut enough = 1;
        while space.is_good(enough, tokens) {
            enough += 1;
        }
        // there it gives up
        let wrong = space.misses(guess, unit, tokens, enough);
        if wrong < enough { Some(guess) } else { space.best_manner(unit, in_a_hurry) }
    })
}

/// Notes for a unit, after trying them. Its content goes to `content`. `manner`: that of the stream, if it is known already, and if
/// not a guess, which is replaced. None if this packer is too strange: then the unit stays as it is.
pub fn note(
    data: &[u8], unit: &Unit, content: &mut [u8], manner: &mut usize, is_known: bool, in_a_hurry: bool,
) -> Option<Vec<u8>> {
    PerThread::with(&SPACE, |space| {
        if !space.take(data, unit, true) {
            return None;
        }
        let window = unit.window.len();
        content.copy_from_slice(&space.bytes[window..]);
        let bytes = unit.bytes();
        let packed = &data[bytes.start as usize..bytes.end as usize];
        let fits = |notes: &Vec<u8>| notes.len() <= packed.len() / 3;
        let (notes, others) = space.note(data, unit, *manner, !is_known);
        let is_good = space.is_good(others as usize, space.log.tokens.len());
        let gave_up = notes.is_none();
        let mut notes = notes.filter(fits);
        if notes.is_none() || !(is_known || is_good) {
            let better = space.best_manner(unit, in_a_hurry)?;
            if better != *manner || gave_up {
                *manner = better;
                notes = space.note(data, unit, better, false).0.filter(fits);
            }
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
fn play_with<G: Guess>(
    notes: &[u8], bytes: &[u8], window: usize, to: &mut [u8], who: impl FnOnce(Manner, usize) -> G,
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
    // first all blocks, and then the exceptions
    struct Block<'a> {
        head: u8,
        count: usize,
        codes: (u64, &'a [u8]),
    }
    let mut blocks: Vec<Block> = Vec::new();
    let count = r.number_up_to(r.left() as u64 / 2);
    for _ in 0..count {
        let head = r.byte();
        let count = r.number_up_to(bytes.len() as u64) as usize;
        let mut codes = (0, &[][..]);
        if head & 8 != 0 {
            let bits = r.number_up_to(8 * 320);
            codes = (bits, r.bytes(bits.div_ceil(8)));
        }
        if !r.ok() || head > 15 || head & 3 == 3 || (head & 8 != 0 && head & 3 != 2) {
            return false;
        }
        blocks.add(Block { head, count, codes });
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
    for block in &blocks {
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
