//! Unpacks DEFLATE, the method of ZIP and GZIP, and its variant with longer matches and twice the window, which Windows
//! uses for large files in ZIP archives.
use core::arch::x86_64::__m128i;

use crate::base::heap::Roomy;
use crate::base::{Buffer, Fault, Res, SLACK, likely, load, store};

/// Input that comes in portions.
pub trait Portions {
    /// The next one, empty at the end. It stays where it is until the next call.
    fn next(&mut self) -> Res<&[u8]>;
}
impl<F: FnMut() -> Res<&'static [u8]>> Portions for F {
    fn next(&mut self) -> Res<&[u8]> {
        self()
    }
}
/// All of it in one portion.
pub struct Whole<'a>(Option<&'a [u8]>);
impl<'a> Whole<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self(Some(data))
    }
}
/// Two portions.
pub struct Both<'a>(pub [&'a [u8]; 2]);
impl Portions for Both<'_> {
    fn next(&mut self) -> Res<&[u8]> {
        let [first, second] = &mut self.0;
        Ok(core::mem::take(if first.is_empty() { second } else { first }))
    }
}
impl Portions for Whole<'_> {
    fn next(&mut self) -> Res<&[u8]> {
        Ok(self.0.take().unwrap_or(&[]))
    }
}

/// Bits from input that comes in portions. When a portion cannot be read, the input seems to end there, and `fault()`
/// tells why.
pub struct BitSource<'a> {
    from: Box<dyn Portions + 'a>,
    fault: Option<Fault>,
    at: *const u8,
    end: *const u8,
    begin: *const u8, // of the portion
    before: u64,      // bytes in the portions before it
    bits: u64,
    count: u32,
    ended: bool,
    single: [u8; 8],
}
unsafe impl Send for BitSource<'_> {}
impl<'a> BitSource<'a> {
    pub fn new(from: impl Portions + 'a) -> Self {
        let none = core::ptr::null();
        Self {
            from: Box::new(from),
            fault: None,
            at: none,
            end: none,
            begin: none,
            before: 0,
            bits: 0,
            count: 0,
            ended: false,
            single: [0; 8],
        }
    }
    /// Whether there was nothing left to read.
    pub fn has_ended(&self) -> bool {
        self.ended
    }
    /// Why the input could not be read, or that it is damaged.
    pub fn fault(&mut self) -> Fault {
        self.fault.take().unwrap_or(Fault::Damaged)
    }
    #[inline(always)]
    fn left(&self) -> usize {
        self.end as usize - self.at as usize
    }

    /// Makes sure that `n` bits are there, 32 at most. False when the input ends before.
    #[inline(always)]
    pub fn need(&mut self, n: u32) -> bool {
        if likely(self.count >= n) {
            return true;
        }
        self.fill();
        self.count >= n
    }
    /// As many as possible, at least 56 unless the input ends.
    #[inline(always)]
    fn fill(&mut self) {
        if likely(self.left() >= 8) {
            unsafe {
                self.bits |= load::<u64>(self.at) << self.count;
                let bytes = (63 - self.count) >> 3;
                self.at = self.at.add(bytes as usize);
                self.count += bytes * 8;
            }
        } else {
            self.fill_slowly();
        }
    }
    fn next_portion(&mut self) -> bool {
        while self.at == self.end && !self.ended {
            self.before += self.at as u64 - self.begin as u64;
            // the memory stays there until the next call, and only this object can make that
            let b: *const [u8] = match self.from.next() {
                Ok(b) => b,
                Err(e) => {
                    self.fault = Some(e);
                    &[]
                }
            };
            self.ended = b.is_empty();
            self.begin = b.cast();
            self.at = self.begin;
            self.end = self.at.wrapping_add(b.len());
        }
        self.at != self.end
    }
    #[cold]
    fn fill_slowly(&mut self) {
        while self.count <= 56 && self.next_portion() {
            unsafe {
                self.bits |= u64::from(*self.at) << self.count;
                self.at = self.at.add(1);
            }
            self.count += 8;
        }
    }
    /// Zeros where nothing is.
    #[inline(always)]
    fn peek(&self) -> usize {
        self.bits as usize
    }
    #[inline(always)]
    fn drop_bits(&mut self, n: u32) {
        self.bits = self.bits.wrapping_shr(n);
        self.count -= n;
    }
    /// Only for bits that `need()` has made sure of.
    #[inline(always)]
    pub fn take(&mut self, n: u32) -> u32 {
        let v = (self.bits & ((1 << n) - 1)) as u32;
        self.drop_bits(n);
        v
    }
    pub fn to_byte_border(&mut self) {
        self.drop_bits(self.count & 7);
    }
    /// How many bits of all input have been taken.
    pub fn position(&self) -> u64 {
        (self.before + (self.at as u64 - self.begin as u64)) * 8 - u64::from(self.count)
    }
    /// From a border on: the next byte. None at the end.
    pub fn byte(&mut self) -> Option<u8> {
        self.need(8).then(|| self.take(8) as u8)
    }
    /// From a border on: up to `most` bytes as they lie in the input. Empty at the end.
    pub fn bytes(&mut self, most: usize) -> &[u8] {
        if self.count != 0 {
            // what has been taken out of the input already
            let n = most.min(self.count as usize / 8);
            for i in 0..n {
                self.single[i] = self.take(8) as u8;
            }
            return &self.single[..n];
        }
        self.bits = 0; // above the count there may be bits of bytes that are now taken from here
        if !self.next_portion() {
            return &[];
        }
        let n = most.min(self.left());
        let b = self.at;
        self.at = b.wrapping_add(n);
        unsafe { core::slice::from_raw_parts(b, n) }
    }
}

// ---- codes

/// Base and further bits.
static LENGTHS: [(u16, u8); 32] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
    (0, 0),
    (0, 0),
    (0, 0),
];
static DISTANCES: [(u16, u8); 32] = [
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 1),
    (7, 1),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 4),
    (49, 4),
    (65, 5),
    (97, 5),
    (129, 6),
    (193, 6),
    (257, 7),
    (385, 7),
    (513, 8),
    (769, 8),
    (1025, 9),
    (1537, 9),
    (2049, 10),
    (3073, 10),
    (4097, 11),
    (6145, 11),
    (8193, 12),
    (12289, 12),
    (16385, 13),
    (24577, 13),
    (32769, 14),
    (49153, 14),
];

fn reversed(code: u32, bits: u32) -> usize {
    (code.reverse_bits() >> (32 - bits)) as usize
}

const WINDOW: usize = 1 << 16;
const ROOM: usize = WINDOW + (256 << 10);
const LITERAL_BITS: u32 = 11;
const DISTANCE_BITS: u32 = 9;
const LONGEST: usize = 15;

#[derive(Clone, Copy)]
struct Entry {
    value: u16, // literal, base of a length or distance, or where another table begins
    bits: u8,   // to drop; of a further table: how many bits choose there
    kind: u8,   // up to 16: base plus so many bits; else see below
}
const LITERAL: u8 = 32;
const END: u8 = 33;
const TABLE: u8 = 34;
const NOTHING: u8 = 35;
const NO_ENTRY: Entry = Entry { value: 0, bits: 0, kind: NOTHING };

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Between,
    Stored,
    Coded,
    Done,
}

/// What a stream consists of, for whoever wants to make it again.
#[derive(Default)]
pub struct Log {
    /// 0 for a byte, or length << 16 | distance.
    pub tokens: Vec<u32>,
    pub blocks: Vec<BlockSeen>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BlockSeen {
    /// 0: stored, 1: the usual codes, 2: its own.
    pub kind: u8,
    pub last: bool,
    /// Bytes of a stored one, else tokens.
    pub count: usize,
    /// Where its own codes begin and end in the stream, in bits.
    pub codes: (u64, u64),
}

pub struct Inflater {
    large: bool,
    state: State,
    last_at: u64,
    last: bool,  // block
    before: u64, // content that is not in the buffer any more
    pause: u64,  // from so much content on, see `pause_after()`
    log: Option<Box<Log>>,
    stored_left: usize, // of a stored block
    match_left: usize,  // of a match that did not fit
    distance: usize,
    at: usize, // in the buffer
    out: Buffer<u8>,
    literals: Box<[Entry; 2048 + 1024]>,
    distances: Box<[Entry; 512 + 512]>,
}

/// Codes come with their first bit in the lowest place, so tables are indexed by reversed codes. Those longer than
/// `primary` bits go on in further tables behind the first one. False if they do not fit together.
fn build(table: &mut [Entry], primary: u32, lengths: &[u8], entry_of: impl Fn(usize) -> Option<(u16, u8)>) -> bool {
    let (mut count, mut next) = ([0u32; LONGEST + 1], [0u32; LONGEST + 1]);
    for l in lengths {
        count[usize::from(*l)] += 1;
    }
    count[0] = 0;
    let (mut code, mut used) = (0, 0);
    let mut space = 0u64; // of 2^15 that all codes take together
    for b in 1..=LONGEST {
        code = (code + count[b - 1]) << 1;
        next[b] = code;
        used += count[b];
        space += u64::from(count[b]) << (LONGEST - b);
    }
    // Too many codes make no sense. Too few are allowed if there is just one, of one bit, or none at all because there
    // are no matches.
    if space > 1 << LONGEST || (space < 1 << LONGEST && used != 0 && (used > 1 || count[1] == 0)) {
        return false;
    }
    let first = 1usize << primary;
    table[..first].fill(NO_ENTRY);
    let mut end = first; // of what is used of the table
    // the longest code with the same first bits decides on the size of a further table
    let mut longest = [0u8; 1 << LITERAL_BITS];
    let mut c = next;
    for l in lengths {
        let b = u32::from(*l);
        if b != 0 {
            let r = reversed(c[b as usize], b);
            c[b as usize] += 1;
            if b > primary {
                let most = &mut longest[r & (first - 1)];
                *most = (*most).max(*l);
            }
        }
    }
    for (i, l) in lengths.iter().enumerate() {
        let b = u32::from(*l);
        if b == 0 {
            continue;
        }
        let mut e = entry_of(i).map_or(NO_ENTRY, |(value, kind)| Entry { value, bits: *l, kind });
        let r = reversed(next[b as usize], b);
        next[b as usize] += 1;
        if b <= primary {
            for x in table[r..first].iter_mut().step_by(1 << b) {
                *x = e;
            }
            continue;
        }
        let low = r & (first - 1);
        let more = u32::from(longest[low]) - primary;
        if table[low].kind != TABLE {
            if end + (1 << more) > table.len() {
                return false;
            }
            table[low] = Entry { value: end as u16, bits: more as u8, kind: TABLE };
            table[end..end + (1 << more)].fill(NO_ENTRY);
            end += 1 << more;
        }
        if e.kind != NOTHING {
            e.bits = (b - primary) as u8;
        }
        let further = usize::from(table[low].value);
        for x in table[further + (r >> primary)..further + (1 << more)].iter_mut().step_by(1 << (b - primary)) {
            *x = e;
        }
    }
    true
}

/// The lengths of the codes of a block, first those for literals and lengths, then those for distances; how many the first ones are,
/// and all together.
pub fn read_lengths(from: &mut BitSource<'_>, large: bool) -> Option<([u8; 286 + 32], usize, usize)> {
    if !from.need(14) {
        return None;
    }
    let (literals, distances) = (from.take(5) as usize + 257, from.take(5) as usize + 1);
    let n = from.take(4) as usize + 4;
    if literals > 286 || (distances > 30 && !large) {
        return None;
    }
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let mut code_lengths = [0u8; 19];
    for i in &ORDER[..n] {
        if !from.need(3) {
            return None;
        }
        code_lengths[*i] = from.take(3) as u8;
    }
    // these codes have seven bits at most
    let mut symbol = [0xffu8; 128];
    let (mut code, mut space) = (0u32, 0);
    for b in 1..=7u32 {
        for (s, l) in code_lengths.iter().enumerate() {
            if u32::from(*l) != b {
                continue;
            }
            if code >= 1 << b {
                return None;
            }
            for x in symbol[reversed(code, b)..].iter_mut().step_by(1 << b) {
                *x = s as u8;
            }
            code += 1;
            space += 128 >> b;
        }
        code <<= 1;
    }
    if space != 128 {
        return None;
    }
    let mut lengths = [0u8; 286 + 32];
    let all = literals + distances;
    let mut i = 0;
    while i < all {
        from.fill();
        let s = symbol[from.peek() & 127];
        if s == 0xff || from.count < u32::from(code_lengths[usize::from(s)]) {
            return None;
        }
        from.drop_bits(u32::from(code_lengths[usize::from(s)]));
        if s < 16 {
            lengths[i] = s;
            i += 1;
            continue;
        }
        let (bits, least) = match s {
            16 => (2, 3),
            17 => (3, 3),
            _ => (7, 11),
        };
        if !from.need(bits) || (s == 16 && i == 0) {
            return None;
        }
        let times = from.take(bits) as usize + least;
        if times > all - i {
            return None;
        }
        let v = if s == 16 { lengths[i - 1] } else { 0 };
        lengths[i..i + times].fill(v);
        i += times;
    }
    // without that one the block would have no end
    (lengths[256] != 0).then_some((lengths, literals, all))
}

impl Inflater {
    /// `large`: the variant with a window of 64 KB.
    pub fn new(large: bool) -> Self {
        Self {
            large,
            state: State::Between,
            last_at: 0,
            last: false,
            before: 0,
            pause: u64::MAX,
            log: None,
            stored_left: 0,
            match_left: 0,
            distance: 0,
            at: 0,
            out: Buffer::with_size(ROOM + SLACK),
            literals: Box::new([NO_ENTRY; 2048 + 1024]),
            distances: Box::new([NO_ENTRY; 512 + 512]),
        }
    }
    /// Where the last block begins, see `BitSource::position()`. Known at the end.
    pub fn last_block(&self) -> u64 {
        self.last_at
    }

    /// To go on in the middle of a stream, between two blocks. `window`: the content before, as much of it as there is, 32 KB
    /// at most. What follows is written down.
    pub fn resume(&mut self, window: &[u8]) {
        self.out[..window.len()].copy_from_slice(window);
        (self.at, self.before, self.pause) = (window.len(), 0, u64::MAX);
        (self.state, self.last, self.stored_left, self.match_left) = (State::Between, false, 0, 0);
    }
    /// Writes down what comes, or not any more. Returns what there is so far.
    pub fn log(&mut self, log: Option<Box<Log>>) -> Option<Box<Log>> {
        if self.large && log.is_some() {
            return core::mem::take(&mut self.log);
        }
        core::mem::replace(&mut self.log, log)
    }
    /// All content so far, with the window from which it went on.
    pub fn content(&self) -> u64 {
        self.before + self.at as u64
    }
    /// Stops at the end of the block that brings the content to this size. `next()` is empty then until this is called again.
    pub fn pause_after(&mut self, content: u64) {
        self.pause = content;
    }
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }
    pub fn is_between_blocks(&self) -> bool {
        self.state == State::Between && !self.last
    }
    /// The last 32 KB of the content, or all if there is less.
    pub fn window(&self) -> &[u8] {
        &self.out[self.at.saturating_sub(WINDOW / 2)..self.at]
    }

    fn build(&mut self, literals: &[u8], distances: &[u8]) -> bool {
        let large = self.large;
        let literal = |i: usize| match i {
            0..256 => Some((i as u16, LITERAL)),
            256 => Some((0, END)),
            285 if large => Some((3, 16)),
            _ => Some(LENGTHS[i - 257]).filter(|x| x.0 != 0),
        };
        let distance = |i: usize| (large || i < 30).then(|| DISTANCES[i]);
        build(&mut *self.literals, LITERAL_BITS, literals, literal)
            && build(&mut *self.distances, DISTANCE_BITS, distances, distance)
    }

    fn begin_block(&mut self, from: &mut BitSource<'_>) -> bool {
        if !from.need(3) {
            return false;
        }
        self.last_at = from.position();
        self.last = from.take(1) != 0;
        let kind = from.take(2);
        if let Some(log) = &mut self.log {
            log.blocks.add(BlockSeen { kind: kind as u8, last: self.last, count: 0, codes: (0, 0) });
        }
        match kind {
            0 => {
                from.to_byte_border();
                if !from.need(32) {
                    return false;
                }
                let n = from.take(16);
                self.stored_left = n as usize;
                if let Some(block) = self.log.as_mut().and_then(|log| log.blocks.last_mut()) {
                    block.count = n as usize;
                }
                self.state = State::Stored;
                n ^ from.take(16) == 0xffff
            }
            1 => {
                let lengths: [u8; 288] = core::array::from_fn(|i| match i {
                    0..144 => 8,
                    144..256 => 9,
                    256..280 => 7,
                    _ => 8,
                });
                self.state = State::Coded;
                self.build(&lengths, &[5; 32])
            }
            2 => {
                self.state = State::Coded;
                let begin = from.position();
                let good = self.read_codes(from);
                if let Some(block) = self.log.as_mut().and_then(|log| log.blocks.last_mut()) {
                    block.codes = (begin, from.position());
                }
                good
            }
            _ => false,
        }
    }

    fn read_codes(&mut self, from: &mut BitSource<'_>) -> bool {
        read_lengths(from, self.large)
            .is_some_and(|(lengths, literals, all)| self.build(&lengths[..literals], &lengths[literals..all]))
    }

    fn stored(&mut self, from: &mut BitSource<'_>) -> bool {
        while self.stored_left != 0 && self.at < ROOM {
            let b = from.bytes(self.stored_left.min(ROOM - self.at));
            if b.is_empty() {
                return false;
            }
            self.out[self.at..self.at + b.len()].copy_from_slice(b);
            self.at += b.len();
            self.stored_left -= b.len();
        }
        if self.stored_left == 0 {
            self.state = State::Between;
        }
        true
    }

    /// Copies as much of a match as there is room for.
    #[inline(always)]
    fn copy_match(&mut self) {
        let n = self.match_left.min(ROOM - self.at);
        unsafe {
            let to = self.out.mut_ptr().add(self.at);
            let from = to.sub(self.distance);
            if self.distance >= 16 {
                // there is slack behind the buffer
                let mut k = 0;
                while k < n {
                    store(to.add(k), load::<__m128i>(from.add(k)));
                    k += 16;
                }
            } else {
                for k in 0..n {
                    *to.add(k) = *from.add(k);
                }
            }
        }
        self.at += n;
        self.match_left -= n;
    }

    fn coded<const LOG: bool>(&mut self, from: &mut BitSource<'_>) -> bool {
        let mut log = if LOG { self.log.take() } else { None };
        let good = self.coded_with::<LOG>(from, log.as_deref_mut());
        if LOG {
            self.log = log;
        }
        good
    }
    #[inline(always)]
    fn coded_with<const LOG: bool>(&mut self, from: &mut BitSource<'_>, mut log: Option<&mut Log>) -> bool {
        const LITERAL_MASK: usize = (1 << LITERAL_BITS) - 1;
        const DISTANCE_MASK: usize = (1 << DISTANCE_BITS) - 1;
        let first = log.as_ref().map_or(0, |log| log.tokens.len());
        let count = |log: Option<&mut Log>| {
            if let Some(log) = log
                && let Some(block) = log.blocks.last_mut()
            {
                block.count += log.tokens.len() - first;
            }
        };
        while self.at < ROOM {
            if LOG && let Some(log) = &mut log {
                log.tokens.make_room(1);
            }
            // Up to 48 bits are needed for a length and a distance, 63 in the variant. Where the input ends they are
            // zeros, and the count shows it.
            from.fill();
            let mut e = self.literals[from.peek() & LITERAL_MASK];
            if e.kind == TABLE {
                let more = from.peek() >> LITERAL_BITS & ((1 << e.bits) - 1);
                e = self.literals[usize::from(e.value) + more];
                if from.count < LITERAL_BITS {
                    return false;
                }
                from.drop_bits(LITERAL_BITS);
            }
            if e.kind == NOTHING || from.count < u32::from(e.bits) {
                return false;
            }
            from.drop_bits(u32::from(e.bits));
            if e.kind == LITERAL {
                self.out[self.at] = e.value as u8;
                self.at += 1;
                if LOG && let Some(log) = &mut log {
                    log.tokens.push(0);
                }
                continue;
            }
            if e.kind == END {
                self.state = State::Between;
                count(log);
                return true;
            }
            if !from.need(u32::from(e.kind)) {
                return false;
            }
            let length = usize::from(e.value) + from.take(u32::from(e.kind)) as usize;
            from.fill();
            let mut d = self.distances[from.peek() & DISTANCE_MASK];
            if d.kind == TABLE {
                let more = from.peek() >> DISTANCE_BITS & ((1 << d.bits) - 1);
                d = self.distances[usize::from(d.value) + more];
                if from.count < DISTANCE_BITS {
                    return false;
                }
                from.drop_bits(DISTANCE_BITS);
            }
            if d.kind == NOTHING || from.count < u32::from(d.bits) + u32::from(d.kind) {
                return false;
            }
            from.drop_bits(u32::from(d.bits));
            self.distance = usize::from(d.value) + from.take(u32::from(d.kind)) as usize;
            // the buffer always holds as much of what came before as is allowed
            if self.distance > self.at {
                return false;
            }
            if LOG && let Some(log) = &mut log {
                log.tokens.push((length << 16 | self.distance) as u32);
            }
            self.match_left = length;
            self.copy_match();
            if self.match_left != 0 {
                break; // the buffer is full
            }
        }
        count(log);
        true
    }

    /// The next stretch of the content, valid until the next call; empty at the end. A stream may begin in the middle
    /// of the source, and leaves it behind its last bit.
    pub fn next(&mut self, from: &mut BitSource<'_>) -> Res<&[u8]> {
        if self.at == ROOM {
            // what later matches can refer to stays
            self.out.copy_within(ROOM - WINDOW..ROOM, 0);
            self.at = WINDOW;
            self.before += (ROOM - WINDOW) as u64;
        }
        let begin = self.at;
        while self.match_left != 0 && self.at < ROOM {
            self.copy_match();
        }
        let mut empty_blocks = 0u32;
        let mut ticks = 0u32;
        while self.at < ROOM && self.state != State::Done {
            ticks = ticks.wrapping_add(1);
            if ticks & 255 == 0 {
                crate::base::pool::cancel_point();
            }
            let was_between = self.state == State::Between;
            let before_at = self.at;
            let good = match self.state {
                State::Between if self.last => {
                    self.state = State::Done;
                    true
                }
                State::Between if self.content() >= self.pause => break,
                State::Between => self.begin_block(from),
                State::Stored => self.stored(from),
                _ if self.log.is_some() => self.coded::<true>(from),
                _ => self.coded::<false>(from),
            };
            if !good {
                return Err(from.fault());
            }
            if self.at > before_at || self.stored_left > 0 {
                empty_blocks = 0;
            } else if was_between && self.state == State::Between {
                empty_blocks += 1;
                if empty_blocks > 4096 {
                    return Err(Fault::Damaged);
                }
            }
        }
        Ok(&self.out[begin..self.at])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(data: &[u8]) -> Option<Vec<u8>> {
        let mut from = BitSource::new(Whole::new(data));
        let mut inflate = Inflater::new(false);
        let mut out = Vec::new();
        loop {
            let part = inflate.next(&mut from).ok()?;
            if part.is_empty() {
                return Some(out);
            }
            out.extend_from_slice(part);
        }
    }

    #[test]
    fn streams_by_hand() {
        assert_eq!(unpack(&[1, 3, 0, 0xfc, 0xff, b'a', b'b', b'c']).unwrap(), b"abc");
        // "aaaaaaaaaa" with fixed codes: a literal and a match at distance 1
        assert_eq!(unpack(&[0x4b, 0x84, 0x01, 0x00]).unwrap(), b"aaaaaaaaa");
        assert_eq!(unpack(&[3, 0]).unwrap(), b"");
        for bad in [&[1u8, 3, 0, 0xfc, 0xff, b'a'][..], &[1, 3, 0, 0, 0, 1, 2, 3], &[7], &[0x4b, 0x84], &[]] {
            assert!(unpack(bad).is_none(), "{bad:?}");
        }
    }
}
