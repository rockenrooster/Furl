//! Blocks of ZPAQ archives. The format is described by its author at mattmahoney.net/dc/zpaq206.pdf, and libzpaq, which this follows, is in the public domain.
//!
//! A block says which model has foretold its data (`model`), and mostly begins with a program that undoes what was done to them before that (`machine`). It has one or more segments: files, or parts of
//! files. The programs that zpaq and zpaqfranz write for their usual methods are known here, and what they do is done without them (`known`).
use crate::base::heap::{self, Roomy};
use crate::base::pool::cancel_point;
use crate::base::sha1::Digest;
use crate::base::{Fault, Res};

mod known;
mod machine;
mod model;
mod pack;
mod tables;

pub use known::Known;
pub use machine::{Machine, Sink};
use model::Model;
pub use model::{Kind, Plan};
pub use pack::Writer;

/// Where the bytes of an archive come from.
pub trait Source {
    /// Puts the next piece in place of what is in there. Nothing at the end.
    fn next(&mut self, piece: &mut Vec<u8>) -> Res;
    /// Passes over so many bytes, or as many as there are.
    fn pass(&mut self, bytes: u64) -> Res;
    /// Goes to this place, counted from where it began. False if it can only go on.
    fn go_to(&mut self, _at: u64) -> Res<bool> {
        Ok(false)
    }
}
/// A source that somebody reads byte by byte.
pub struct Input<S> {
    source: S,
    piece: Vec<u8>,
    at: usize,
    /// Bytes in front of this piece.
    before: u64,
    /// How many the source had to read, without those that were passed over.
    fetched: u64,
}
impl<S: Source> Input<S> {
    pub fn new(source: S) -> Self {
        Self { source, piece: Vec::new(), at: 0, before: 0, fetched: 0 }
    }
    pub fn source(&mut self) -> &mut S {
        &mut self.source
    }
    /// How many bytes have been read.
    pub fn position(&self) -> u64 {
        self.before + self.at as u64
    }
    /// What has been fetched and not been read. Empty only at the end.
    #[inline(always)]
    fn rest(&mut self) -> Res<&[u8]> {
        if self.at == self.piece.len() {
            self.before += self.piece.len() as u64;
            self.at = 0;
            self.source.next(&mut self.piece)?;
            self.fetched += self.piece.len() as u64;
        }
        Ok(&self.piece[self.at..])
    }
    /// None at the end.
    #[inline(always)]
    fn next(&mut self) -> Res<Option<u8>> {
        let b = self.rest()?.first().copied();
        self.at += usize::from(b.is_some());
        Ok(b)
    }
    /// An error at the end.
    #[inline(always)]
    fn byte(&mut self) -> Res<u8> {
        self.next()?.ok_or(Fault::Damaged)
    }
    fn number(&mut self) -> Res<u32> {
        let b = [self.byte()?, self.byte()?, self.byte()?, self.byte()?];
        Ok(u32::from_be_bytes(b))
    }
    fn pass(&mut self, bytes: u64) -> Res {
        let there = ((self.piece.len() - self.at) as u64).min(bytes);
        self.at += there as usize;
        if there != bytes {
            self.source.pass(bytes - there)?;
            self.before += bytes - there;
        }
        Ok(())
    }
    /// Goes back to this position, if the source can do that.
    fn go_back(&mut self, to: u64) -> Res {
        if self.source.go_to(to)? {
            self.piece.clear();
            (self.at, self.before) = (0, to);
        }
        Ok(())
    }
}

/// So that blocks can be found in anything, most of them have this in front. It was chosen by chance.
pub const TAG: [u8; 13] = *b"\x37\x6b\x53\x74\xa0\x31\x83\xd3\x8c\xb2\x28\xb0\xd3";
pub const SIGNATURE: [u8; 3] = *b"zPQ";
/// Whether an archive can begin like that.
pub fn is_beginning(bytes: &[u8]) -> bool {
    let rest = bytes.strip_prefix(&TAG).unwrap_or(bytes);
    matches!(rest.strip_prefix(&SIGNATURE), Some([1 | 2, 1, ..]))
}

/// What stands in front of the data of a segment.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Head {
    pub name: Vec<u8>,
    pub comment: Vec<u8>,
}
impl Head {
    /// How much it says that comes out of the segment: the number at the beginning of the comment.
    pub fn size(&self) -> Option<u64> {
        digits(self.comment.split(|&b| b == b' ').next()?)
    }
}
pub fn digits(text: &[u8]) -> Option<u64> {
    let is_number = !text.is_empty() && text.len() <= 19 && text.iter().all(u8::is_ascii_digit);
    is_number.then(|| text.iter().fold(0, |n, b| n * 10 + u64::from(b - b'0')))
}
/// No name or comment is longer.
const LONGEST: usize = 65535;

/// The arithmetic decoder. It goes on from segment to segment.
struct Coder {
    low: u32,
    high: u32,
    /// The bytes that it looks at. 0 between two segments.
    now: u32,
    /// The segment has come to its end, and only its last piece is still to be handed over.
    is_over: bool,
}
impl Coder {
    /// Whether the next bit is a 1. `p`: how likely that is, of 65536.
    #[inline(always)]
    fn bit<S: Source>(&mut self, p: u32, input: &mut Input<S>) -> Res<u32> {
        if self.now < self.low || self.now > self.high {
            return Err(Fault::Damaged);
        }
        let middle = self.low + (u64::from(self.high - self.low) * u64::from(p) >> 16) as u32;
        let bit = self.now <= middle;
        if bit {
            self.high = middle;
        } else {
            self.low = middle + 1;
        }
        while (self.high ^ self.low) < 1 << 24 {
            self.high = self.high << 8 | 255;
            self.low = (self.low << 8).max(1);
            self.now = self.now << 8 | u32::from(input.byte()?);
        }
        Ok(u32::from(bit))
    }
}
/// How the data of a block are packed.
enum Packed {
    /// They are not. So many bytes come until the next number that says how many.
    Stored(u32),
    Coded(Box<(Coder, Model)>, Vec<u8>),
}
/// So much is unpacked at a time.
const STEP: usize = 4096;
impl Packed {
    fn new(plan: &Plan) -> Res<Self> {
        if plan.parts.is_empty() {
            return Ok(Self::Stored(0));
        }
        let coder = Coder { low: 1, high: u32::MAX, now: 0, is_over: false };
        Ok(Self::Coded(Box::new((coder, Model::new(plan)?)), Vec::with_capacity(STEP)))
    }
    /// The next piece of the data. Nothing at the end of the segment.
    fn next<'a, S: Source>(&'a mut self, input: &'a mut Input<S>) -> Res<&'a [u8]> {
        cancel_point();
        match self {
            Self::Stored(left) => {
                if *left == 0 {
                    *left = input.number()?;
                    if *left == 0 {
                        return Ok(&[]);
                    }
                }
                let n = input.rest()?.len().min(*left as usize);
                if n == 0 {
                    return Err(Fault::Damaged);
                }
                *left -= n as u32;
                input.at += n;
                Ok(&input.piece[input.at - n..input.at])
            }
            Self::Coded(both, out) => {
                let (coder, model) = &mut **both;
                out.clear();
                if core::mem::take(&mut coder.is_over) {
                    return Ok(out);
                }
                if coder.now == 0 {
                    coder.now = input.number()?;
                }
                while out.len() < STEP {
                    if coder.bit(0, input)? == 1 {
                        if coder.now != 0 {
                            return Err(Fault::Damaged);
                        }
                        coder.is_over = !out.is_empty();
                        break;
                    }
                    let mut byte = 1;
                    while byte < 256 {
                        let bit = coder.bit(model.next, input)?;
                        model.learn(bit)?;
                        byte = byte * 2 + bit;
                    }
                    out.push(byte as u8);
                }
                Ok(out)
            }
        }
    }
    /// Goes to the end of a segment. Returns the byte behind its data.
    fn pass<S: Source>(plan: &Plan, input: &mut Input<S>) -> Res<u8> {
        if plan.parts.is_empty() {
            loop {
                match input.number()? {
                    0 => return input.byte(),
                    n => input.pass(n.into())?,
                }
            }
        }
        // four zeros stand at the end, and nowhere else
        let mut last = 0;
        while last == 0 {
            last = u32::from(input.byte()?);
        }
        while last != 0 {
            let rest = input.rest()?;
            if rest.is_empty() {
                return Err(Fault::Damaged);
            }
            let mut n = 0;
            while n < rest.len() && last != 0 {
                last = last << 8 | u32::from(rest[n]);
                n += 1;
            }
            input.at += n;
            cancel_point();
        }
        loop {
            let b = input.byte()?;
            if b != 0 {
                return Ok(b);
            }
        }
    }
}

/// What is done with the data after that.
enum After {
    /// The first bytes of the block will say so, and these have come so far.
    Unknown(Vec<u8>),
    Nothing,
    /// The program is known, and its input is gathered.
    Known(Known, Vec<u8>, Vec<u8>),
    Program(Box<Machine>),
}
impl After {
    fn take(&mut self, plan: &Plan, by_itself: bool, mut data: &[u8], sink: Sink) -> Res {
        if let After::Unknown(there) = self {
            while !data.is_empty() {
                let wanted = match there[..] {
                    [] => 1,
                    [_] | [_, _] => 3,
                    [_, low, high, ..] => 3 + usize::from(low) + 256 * usize::from(high),
                };
                let n = data.len().min(wanted - there.len());
                there.add_all(&data[..n]);
                data = &data[n..];
                match there[..] {
                    [0] => {
                        *self = After::Nothing;
                        break;
                    }
                    [1] | [1, _] => {}
                    [1, 0, 0] => return Err(Fault::Damaged),
                    [1, low, high, ref code @ ..] => {
                        if code.len() == usize::from(low) + 256 * usize::from(high) {
                            let known = if by_itself { None } else { Known::of(code, plan.after_h, plan.after_m) };
                            *self = match known {
                                Some(known) => After::Known(known, heap::copy_of(code), Vec::new()),
                                None => After::Program(Box::new(Machine::new(code, plan.after_h, plan.after_m)?)),
                            };
                            break;
                        }
                    }
                    _ => return Err(Fault::Damaged),
                }
            }
        }
        if data.is_empty() {
            return Ok(());
        }
        match self {
            After::Unknown(_) => Ok(()),
            After::Nothing => sink(data),
            After::Known(known, _, gathered) => {
                gathered.add_all(data);
                if gathered.len() as u64 > known.most(plan.after_m) { self.run_by_itself(plan, sink) } else { Ok(()) }
            }
            After::Program(machine) => data.iter().try_for_each(|&b| machine.make(b.into(), sink)),
        }
    }
    /// The program has to do its work after all. It gets what has been gathered for it.
    fn run_by_itself(&mut self, plan: &Plan, sink: Sink) -> Res {
        if let After::Known(_, code, gathered) = self {
            let mut machine = Box::new(Machine::new(code, plan.after_h, plan.after_m)?);
            let gathered = core::mem::take(gathered);
            *self = After::Nothing;
            gathered.iter().try_for_each(|&b| machine.make(b.into(), sink))?;
            *self = After::Program(machine);
        }
        Ok(())
    }
    /// At the end of a segment. `alone`: it is the first and the last one of the block. `expected`: how much should come out.
    fn finish(&mut self, plan: &Plan, alone: bool, expected: Option<u64>, sink: Sink) -> Res {
        if let After::Known(known, _, gathered) = self
            && alone
            && known.undo(gathered, plan.after_m, expected, sink)?
        {
            *gathered = Vec::new();
            return Ok(());
        }
        self.run_by_itself(plan, sink)?;
        match self {
            After::Unknown(_) => Err(Fault::Damaged),
            After::Program(machine) => machine.make(u32::MAX, sink).and_then(|()| machine.flush(sink)),
            After::Nothing | After::Known(..) => Ok(()),
        }
    }
}

/// Where a reader is.
enum Place {
    /// In front of a block, or somewhere else.
    Outside,
    /// In a block, in front of a segment or of the end.
    Between,
    /// In front of the data of a segment.
    Data,
    /// Behind them. This byte stands there.
    Behind(u8),
}
/// Reads blocks one after the other, and unpacks them if somebody wants that.
pub struct Reader<S> {
    pub input: Input<S>,
    plan: Plan,
    place: Place,
    begin: u64,
    /// How the block goes on. None if nothing of it has been unpacked. What is behind a segment that somebody has passed over cannot be unpacked.
    work: Option<(Packed, After)>,
    segments: u32,
    /// See `Head::size()`, for the segment that comes now.
    expected: Option<u64>,
    /// Every program does its own work, also if it is a known one.
    by_itself: bool,
    /// Behind the signature of this block, as long as nobody has seen its end.
    open: Option<u64>,
    /// The last place that somebody has come to.
    furthest: u64,
}
/// What is wrong in a block can say that the next 4 GB belong to it. So the next block is looked for behind the beginning of this one. But if that goes on and on somebody has made the archive for it. So nobody goes back any more once so much has been read: all of it so many times, and some megabytes for small archives.
const MOST_READ: (u64, u64) = (16, 16 << 20);
impl<S: Source> Reader<S> {
    pub fn new(source: S) -> Self {
        Self {
            input: Input::new(source),
            plan: Plan::default(),
            place: Place::Outside,
            begin: 0,
            work: None,
            segments: 0,
            expected: None,
            by_itself: false,
            open: None,
            furthest: 0,
        }
    }
    /// Lets every program do its own work, also those that are known. For tests, which compare both.
    pub fn without_shortcuts(mut self) -> Self {
        self.by_itself = true;
        self
    }
    /// If the last block has not come to its end, something in it is damaged. Then this goes back to where it began, as nobody knows where it ends.
    pub fn give_up(&mut self) -> Res {
        self.place = Place::Outside;
        if let Some(begin) = self.open.take() {
            self.furthest = self.furthest.max(self.input.position());
            if self.input.fetched <= self.furthest.saturating_mul(MOST_READ.0).saturating_add(MOST_READ.1) {
                self.input.go_back(begin)?;
            }
        }
        Ok(())
    }
    /// Goes to the next block, whatever is in front of it. False if there is none.
    pub fn block(&mut self) -> Res<bool> {
        const WHOLE: u128 = {
            let (mut all, mut i) = (0u128, 0);
            while i < 16 {
                all = all << 8 | (if i < 13 { TAG[i] } else { SIGNATURE[i - 13] }) as u128;
                i += 1;
            }
            all
        };
        self.give_up()?;
        self.work = None;
        self.segments = 0;
        // Right here a block may begin without its tag.
        let mut last = WHOLE >> 24;
        loop {
            let rest = self.input.rest()?;
            if rest.is_empty() {
                return Ok(false);
            }
            let found = rest.iter().position(|&b| {
                last = last << 8 | u128::from(b);
                last == WHOLE
            });
            self.input.at += found.map_or(rest.len(), |n| n + 1);
            cancel_point();
            if found.is_some() {
                break;
            }
        }
        self.open = Some(self.input.position());
        self.begin = self.input.position() - SIGNATURE.len() as u64;
        let level = self.input.byte()?;
        if !matches!(level, 1 | 2) || self.input.byte()? != 1 {
            return Err(Fault::Damaged);
        }
        self.plan = read_plan(&mut self.input)?;
        if level == 1 && self.plan.parts.is_empty() {
            return Err(Fault::Damaged);
        }
        self.place = Place::Between;
        Ok(true)
    }
    /// Where the block begins. There may be a tag in front of that.
    pub fn begin(&self) -> u64 {
        self.begin
    }
    /// What the block says about its model.
    pub fn plan(&self) -> &Plan {
        &self.plan
    }
    /// The next segment of the block. None at its end.
    pub fn segment(&mut self) -> Res<Option<Head>> {
        if !matches!(self.place, Place::Between) {
            return Err(Fault::Damaged);
        }
        match self.input.byte()? {
            1 => {}
            255 => {
                self.place = Place::Outside;
                self.open = None;
                return Ok(None);
            }
            _ => return Err(Fault::Damaged),
        }
        let mut text = || {
            let mut text = Vec::new();
            loop {
                match self.input.byte()? {
                    0 => return Ok(text),
                    _ if text.len() == LONGEST => return Err(Fault::Damaged),
                    b => text.push(b),
                }
            }
        };
        let head = Head { name: text()?, comment: text()? };
        if self.input.byte()? != 0 {
            return Err(Fault::Damaged);
        }
        self.segments += 1;
        self.expected = head.size();
        self.place = Place::Data;
        Ok(Some(head))
    }
    /// Unpacks the segment.
    pub fn unpack(&mut self, sink: Sink) -> Res {
        if !matches!(self.place, Place::Data) || (self.segments > 1 && self.work.is_none()) {
            return Err(Fault::Damaged);
        }
        // after a mistake nothing in this block can be unpacked any more
        let (mut packed, mut after) = match self.work.take() {
            Some(work) => work,
            None => (Packed::new(&self.plan)?, After::Unknown(Vec::new())),
        };
        loop {
            let piece = packed.next(&mut self.input)?;
            if piece.is_empty() {
                break;
            }
            after.take(&self.plan, self.by_itself, piece, sink)?;
        }
        let behind = self.input.byte()?;
        self.place = Place::Behind(behind);
        // Programs keep what they know from one segment to the next. Shortcuts do not, so whoever takes one has to see the end of the block.
        let alone = self.segments == 1 && {
            let sum = if behind == 253 { 20 } else { 0 };
            self.input.peek(sum)? == Some(255)
        };
        after.finish(&self.plan, alone, self.expected, sink)?;
        self.work = Some((packed, after));
        Ok(())
    }
    /// The checksum of the segment, if there is one. Its data are passed over if nobody has unpacked them.
    pub fn sum(&mut self) -> Res<Option<Digest>> {
        let behind = match self.place {
            Place::Data => {
                self.work = None;
                Packed::pass(&self.plan, &mut self.input)?
            }
            Place::Behind(b) => b,
            _ => return Err(Fault::Damaged),
        };
        let sum = match behind {
            254 => None,
            253 => {
                let mut sum = Digest::default();
                for b in &mut sum {
                    *b = self.input.byte()?;
                }
                Some(sum)
            }
            _ => return Err(Fault::Damaged),
        };
        self.place = Place::Between;
        Ok(sum)
    }
}
impl<S: Source> Input<S> {
    /// The byte so far ahead, which is not much.
    fn peek(&mut self, ahead: usize) -> Res<Option<u8>> {
        let mut more = Vec::new();
        while self.piece.len() - self.at <= ahead {
            self.source.next(&mut more)?;
            if more.is_empty() {
                break;
            }
            self.before += self.at as u64;
            self.piece.drain(..self.at);
            self.at = 0;
            self.piece.add_all(&more);
        }
        Ok(self.piece.get(self.at + ahead).copied())
    }
}
fn read_plan<S: Source>(input: &mut Input<S>) -> Res<Plan> {
    let size = usize::from(input.byte()?) + 256 * usize::from(input.byte()?);
    let mut left = size;
    let mut next = || {
        left = left.checked_sub(1).ok_or(Fault::Damaged)?;
        input.byte()
    };
    let mut plan =
        Plan { h: next()?, m: next()?, after_h: next()?, after_m: next()?, parts: Vec::new(), finder: Vec::new() };
    for number in 0..next()? {
        plan.parts.push(Kind::read(number, &mut next)?);
    }
    if next()? != 0 || left == 0 {
        return Err(Fault::Damaged);
    }
    plan.finder = Vec::with_capacity(left);
    for _ in 0..left {
        plan.finder.push(input.byte()?);
    }
    if plan.finder.last() != Some(&0) || [plan.h, plan.m, plan.after_h, plan.after_m].iter().any(|&bits| bits > 32) {
        return Err(Fault::Damaged);
    }
    Ok(plan)
}

/// Bytes that are in memory already.
impl Source for &[u8] {
    fn next(&mut self, piece: &mut Vec<u8>) -> Res {
        let (now, later) = self.split_at(self.len().min(1 << 16));
        piece.clear();
        piece.add_all(now);
        *self = later;
        Ok(())
    }
    fn pass(&mut self, bytes: u64) -> Res {
        *self = &self[(self.len() as u64).min(bytes) as usize..];
        Ok(())
    }
}
