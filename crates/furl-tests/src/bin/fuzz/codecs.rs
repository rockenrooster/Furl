//! Spoiled input for each decoder on its own, between pages that nobody may touch.
use std::thread;

use furl_engine::archive::decode::unpack_small;
use furl_engine::archive::group::pack_small;
use furl_engine::base::pool::Pool;
use furl_engine::base::{Buffer, SLACK, system};
use furl_engine::codec::exe::{self, Region};
use furl_engine::codec::jpeg::{self, Decoder, Piece};
use furl_engine::codec::quick::odd::odd_block;
use furl_engine::codec::replay::{self, foresight::MANNERS, gif, letters};
use furl_engine::codec::samples;
use furl_engine::codec::text::lzp;
use furl_engine::codec::text::wide::{narrow, narrow_bound, widen};
use furl_engine::codec::text::words::{self, Dictionary, WordCounter};
use furl_engine::codec::{Vintage, bwt, columns, foretell, lz, mix, quick, runs, targets, weighed};
use furl_tests::{
    Content, GifPacker, Kind, Packer, Rng, Typist, any_dots, any_layout, any_shape, bytes_with_streams, opened_in,
    photo, runs_of_letters,
};

use crate::damage::{below, odd_number, spoil_bytes};
use crate::model::{Bytes, odd_sequences, with_slack, write_sequences};
use crate::watch::{begin_case, check, count, die, end_case, note, options, print_tally, run_cases};
use crate::zpaq;

/// Memory between two pages that nobody may touch. It is handed out so that it lies directly at one of them: then the
/// smallest step too far ends the process.
struct Fence {
    base: *mut u8,
    size: usize,
}
impl Fence {
    const PAGE: usize = 4096;
    fn new() -> Self {
        let size = 1_504_256;
        unsafe {
            let base = system::reserve(size + 2 * Self::PAGE);
            if base.is_null() || !system::commit(base.add(Self::PAGE), size.next_multiple_of(Self::PAGE)) {
                die("no memory for the fences", 1);
            }
            Self { base, size }
        }
    }
    /// Room for n bytes, mostly at the back.
    fn place(&self, n: usize, rng: &mut Rng) -> *mut u8 {
        if n > self.size {
            die(format!("a fence is too small for {n} bytes"), 1);
        }
        self.base.wrapping_add(Self::PAGE + if rng.one_in(8) { 0 } else { self.size - n })
    }
    /// Only the bytes.
    fn exactly(&self, b: &[u8], rng: &mut Rng) -> &[u8] {
        let p = self.place(b.len(), rng);
        unsafe {
            b.as_ptr().copy_to_nonoverlapping(p, b.len());
            std::slice::from_raw_parts(p, b.len())
        }
    }
    /// The bytes, followed by the slack that every decoder may look at but must not rely on.
    fn with_slack(&self, b: &[u8], rng: &mut Rng) -> *const u8 {
        let p = self.place(b.len() + SLACK, rng);
        unsafe {
            b.as_ptr().copy_to_nonoverlapping(p, b.len());
            p.add(b.len()).write_bytes(rng.number() as u8, SLACK);
        }
        p
    }
}

struct Vocabulary {
    words: Bytes,
    tokens: Bytes,
    text: Bytes,
}
fn vocabulary(text: Bytes, separators: bool, rng: &mut Rng, pool: &Pool) -> Vocabulary {
    let input = with_slack(&text);
    let mut counts = WordCounter::default();
    for part in input.chunks(words::MOST) {
        unsafe { counts.add(part, separators) };
    }
    let counts = [counts];
    // in so little text not every word occurs twenty times
    let mut least = 1 + rng.below(20) as u32;
    let mut d = Dictionary::build(&counts, 1, least, pool).unwrap();
    while d.is_empty() && least > 1 {
        least /= 2;
        d = Dictionary::build(&counts, 1, least, pool).unwrap();
    }
    if d.is_empty() {
        die("no words found", 1);
    }
    let mut tokens = Buffer::<u8>::with_size(Dictionary::bound(text.len()));
    let n = unsafe { d.encode(&input, separators, tokens.mut_ptr()) };
    Vocabulary { words: d.serialize(), tokens: tokens[..n].to_vec(), text }
}

const MOST: usize = 300_000;
struct Codecs {
    content: Content,
    vocabularies: Vec<Vocabulary>,
    source: Fence,
    second: Fence,
    target: Fence,
}

/// Most input is damaged. What is not has to come out right.
fn spoil(b: &mut Bytes, rng: &mut Rng) -> bool {
    if rng.one_in(10) {
        return false;
    }
    let before = b.clone();
    for _ in 0..1 + rng.below(3) {
        spoil_bytes(b, rng);
    }
    b.truncate(2 * MOST);
    *b != before
}
fn judge(what: &str, ok: bool, spoiled: bool, got: &[u8], wanted: &[u8]) {
    count(format!(
        "{what}, {}",
        match (spoiled, ok) {
            (false, _) => "good",
            (true, true) => "spoiled but accepted",
            (true, false) => "spoiled",
        }
    ));
    if !spoiled {
        check(ok && got == wanted, format!("{what}: good data does not come back"));
    }
}
unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
    std::slice::from_raw_parts(p, n)
}

impl Codecs {
    fn some_data(&mut self, rng: &mut Rng, most: usize) -> Bytes {
        let size = 1 + rng.size(most);
        self.content.any(size)
    }
    /// Now and then enough for several segments, so that one of them can be damaged when those before it were good.
    fn data_in_segments(&mut self, rng: &mut Rng) -> Bytes {
        if rng.one_in(8) {
            let size = MOST / 2 + rng.below(MOST / 2);
            return self.content.any(size);
        }
        self.some_data(rng, 60_000)
    }
    fn one(&mut self, rng: &mut Rng) {
        let cases = [
            Self::runs,
            Self::weighed,
            Self::sorted,
            Self::repeats,
            Self::words,
            Self::lz,
            Self::lz,
            Self::code,
            Self::targets,
            Self::code,
            Self::quick,
            Self::quick,
            Self::samples,
            Self::columns,
            Self::mixed,
            Self::foretold,
            Self::photos,
            Self::photos,
            Self::small,
            Self::wide,
            Self::gif,
            Self::letters,
            Self::replay,
            Self::replay,
            Self::zpaq,
            Self::zpaq,
        ];
        unsafe { rng.pick(&cases)(self, rng) };
    }

    unsafe fn runs(&mut self, rng: &mut Rng) {
        note("runs");
        let data = self.some_data(rng, 40_000);
        let (input, mut space) = (with_slack(&data), runs::Workspace::default());
        let mut out = Buffer::<u8>::with_size(runs::bound(data.len()));
        let size = runs::encode(input.ptr(), data.len(), out.mut_ptr(), &mut space);
        let mut coded = out[..size].to_vec();
        let mut spoiled = spoil(&mut coded, rng);
        let mut n = data.len();
        if rng.one_in(8) {
            n = 1 + rng.size(60_000);
            spoiled |= n != data.len();
        }
        let to = self.target.place(n, rng);
        let ok = runs::decode(self.source.with_slack(&coded, rng), coded.len(), to, n, &mut space);
        judge("runs", ok, spoiled, bytes(to, n), &data);
    }

    unsafe fn weighed(&mut self, rng: &mut Rng) {
        note("weighed runs");
        let data = self.some_data(rng, 40_000);
        let (input, mut space) = (with_slack(&data), weighed::Workspace::default());
        let mut out = Buffer::<u8>::with_size(data.len());
        let size = weighed::encode(input.ptr(), data.len(), out.mut_ptr(), &mut space);
        if size == 0 {
            return;
        }
        let mut coded = out[..size].to_vec();
        let mut spoiled = spoil(&mut coded, rng);
        let mut n = data.len();
        if rng.one_in(8) {
            n = 1 + rng.size(60_000);
            spoiled |= n != data.len();
        }
        let to = self.target.place(n, rng);
        let ok = weighed::decode(self.source.with_slack(&coded, rng), coded.len(), to, n, &mut space);
        judge("weighed runs", ok, spoiled, bytes(to, n), &data);
    }

    unsafe fn sorted(&mut self, rng: &mut Rng) {
        note("block sort");
        let data = if rng.one_in(40) { self.content.any(1_000_000) } else { self.some_data(rng, 60_000) };
        let most = if rng.one_in(2) { bwt::MAX_LANES } else { 8 };
        let mut starts = vec![0; 1 + rng.below(most)];
        let (input, mut space) = (with_slack(&data), bwt::Workspace::default());
        let mut out = Buffer::<u8>::with_size(data.len());
        bwt::forward(input.ptr(), data.len(), out.mut_ptr(), &mut starts, &mut space);
        let mut text = out.to_vec();
        let mut spoiled = !rng.one_in(4) && spoil(&mut text, rng);
        if text.is_empty() {
            return;
        }
        let n = text.len();
        if rng.one_in(2) {
            let s = rng.below(starts.len());
            let s = &mut starts[s];
            let old = *s;
            *s = if rng.one_in(2) { odd_number(old.into(), rng) as u32 } else { rng.below(n + 1) as u32 };
            note(format!("start {old} -> {s}"));
            spoiled |= *s != old;
        }
        let from = self.source.with_slack(&text, rng);
        let to = self.target.place(n + SLACK, rng);
        let ok = bwt::inverse(from, n, &starts, to, &mut space);
        judge("block sort", ok, spoiled, bytes(to, n), &data);
        if !rng.one_in(6) {
            return;
        }
        // the same by several threads: also for damaged data, their number must not make a difference
        note("by several threads");
        let mut other = Buffer::<u8>::with_size(n);
        let mut space = bwt::Workspace::default();
        let job = bwt::InverseJob::new(from, n, &starts, other.mut_ptr(), &mut space, rng.one_in(2));
        thread::scope(|s| (0..3).for_each(|_| _ = s.spawn(|| job.work())));
        check(job.finish() == ok, "several threads judge differently than one");
        if ok && n < 700_000 {
            check(other[..] == *bytes(to, n), "several threads get something else than one");
        }
    }

    unsafe fn repeats(&mut self, rng: &mut Rng) {
        note("repeats");
        let data = self.some_data(rng, 60_000);
        let (input, mut space) = (with_slack(&data), lzp::Workspace::default());
        let mut out = Buffer::<u8>::with_size(lzp::bound(data.len()));
        let shortest = 8 * (4 + rng.below(60)) as u32;
        let size = lzp::encode(input.ptr(), data.len(), shortest, out.mut_ptr(), &mut space, false);
        let mut coded = out[..size].to_vec();
        let mut spoiled = spoil(&mut coded, rng);
        // escapes with lengths that nobody would write
        if rng.one_in(2) && coded.len() > 40 {
            spoiled = true;
            for _ in 0..1 + rng.below(20) {
                let at = 2 + rng.below(coded.len() - 6);
                note(format!("escape at {at}"));
                coded[at] = coded[0];
                coded[at + 1..at + 4].fill_with(|| rng.number() as u8);
            }
        }
        let capacity = if rng.one_in(2) { data.len() } else { rng.size(MOST) };
        let to = self.target.place(capacity + SLACK, rng);
        let n = lzp::decode(self.source.with_slack(&coded, rng), coded.len(), to, capacity, &mut space);
        check(n.is_none_or(|n| n <= capacity), "repeats: more bytes than there is room for");
        let got = bytes(to, n.unwrap_or(0).min(capacity));
        judge("repeats", n.is_some(), spoiled || capacity < data.len(), got, &data);
    }

    unsafe fn wide(&mut self, rng: &mut Rng) {
        note("UTF-16");
        let data = if rng.one_in(4) {
            self.some_data(rng, 60_000)
        } else {
            let size = 1 + rng.size(60_000);
            self.content.make(Kind::Wide, size)
        };
        let input = with_slack(&data);
        let mut out = Buffer::<u8>::with_size(narrow_bound(data.len()));
        let size = narrow(&input, out.mut_ptr(), &mut Vec::new());
        if size == 0 {
            return; // nothing to gain
        }
        let mut coded = out[..size].to_vec();
        let mut spoiled = spoil(&mut coded, rng);
        let mut n = data.len();
        if rng.one_in(4) {
            n = rng.size(MOST);
            spoiled |= n != data.len();
        }
        let to = std::slice::from_raw_parts_mut(self.target.place(n, rng), n);
        let ok = widen(self.source.exactly(&coded, rng), to);
        judge("UTF-16", ok, spoiled, to, &data);
    }

    unsafe fn words(&mut self, rng: &mut Rng) {
        note("words");
        let v = rng.pick(&self.vocabularies);
        let (mut list, mut tokens) = (v.words.clone(), v.tokens.clone());
        let mut spoiled = rng.one_in(2) && spoil(&mut list, rng);
        spoiled |= rng.one_in(2) && spoil(&mut tokens, rng);
        // the list is only read inside its bounds
        let list = self.source.exactly(&list, rng);
        let words = Dictionary::parse(list).filter(|w| !w.is_empty());
        let Some(words) = words else { return judge("words", false, spoiled, &[], &v.text) };
        if rng.one_in(3) {
            spoiled = true;
            tokens.resize(1 + rng.size(5000), 0);
            let codes = (list.len() - 4).min(255);
            tokens.fill_with(|| list[4 + rng.below(codes)]);
        }
        let mut n = v.text.len();
        if rng.one_in(4) {
            n = rng.size(MOST);
            spoiled |= n != v.text.len();
        }
        let to = self.target.place(n, rng);
        let from = bytes(self.second.with_slack(&tokens, rng), tokens.len());
        judge("words", words.decode(from, to, n), spoiled, bytes(to, n), &v.text);
    }

    unsafe fn lz(&mut self, rng: &mut Rng) {
        note("LZ");
        let data = self.some_data(rng, 60_000);
        // the second part of the data is the block, the first is what lies before it
        let before = if rng.one_in(2) { 0 } else { below(rng, data.len()) };
        let block = &data[before..];
        let n = block.len();
        let mut space = lz::Workspace::default();
        let (mut coded, mut spoiled);
        if rng.one_in(3) {
            note("odd sequences");
            coded = write_sequences(block, &odd_sequences(n, before, rng, false));
            spoiled = true;
            if rng.one_in(4) {
                spoil(&mut coded, rng);
            }
        } else {
            let input = with_slack(&data);
            let mut out = Buffer::<u8>::with_size(lz::bound(n));
            use lz::Effort::*;
            let effort = *rng.pick(&[Quick, Fast, Normal, Thorough]);
            let of = *rng.pick(&[lz::Contents::Text, lz::Contents::Other]);
            let pack = if rng.one_in(2) { lz::encode } else { lz::encode_twice };
            let size = pack(input.ptr(), before, data.len(), of, &[], effort, out.mut_ptr(), &mut space);
            coded = out[..size].to_vec();
            spoiled = spoil(&mut coded, rng);
        }
        if coded.is_empty() {
            return;
        }
        let all = self.target.place(before + n, rng);
        data.as_ptr().copy_to_nonoverlapping(all, before);
        let to = all.add(before);
        let (mut copies, mut open) = (Vec::new(), false);
        let from = self.source.with_slack(&coded, rng);
        let ok =
            lz::decode(from, coded.len(), to, n, before as u64, Vintage::Latest, &mut copies, &mut open, &mut space);
        if ok && open {
            lz::resolve(to, n, &copies);
        }
        spoiled |= false;
        judge("LZ", ok, spoiled, bytes(to, n), block);
    }

    unsafe fn quick(&mut self, rng: &mut Rng) {
        note("quick");
        let mut space = quick::Workspace::default();
        let (data, mut coded);
        if rng.one_in(2) {
            data = self.some_data(rng, 300_000);
            let input = with_slack(&data);
            let mut out = Buffer::<u8>::with_size(quick::bound(data.len()));
            let size = quick::encode(input.ptr(), data.len(), out.mut_ptr(), &mut space);
            if size == 0 {
                return; // does not get smaller
            }
            coded = out[..size].to_vec();
        } else {
            note("odd sequences");
            let size = 1 + rng.size(600_000);
            let b = odd_block(size, &mut || rng.number());
            (data, coded) = (b.content, b.coded);
        }
        let mut spoiled = spoil(&mut coded, rng);
        let mut n = data.len();
        if rng.one_in(8) {
            n = 1 + rng.size(quick::MAX_BLOCK);
            spoiled |= n != data.len();
        }
        let to = self.target.place(n, rng);
        let ok = quick::decode(self.source.with_slack(&coded, rng), coded.len(), to, n, &mut space);
        judge("quick", ok, spoiled, bytes(to, n), &data);
    }

    unsafe fn code(&mut self, rng: &mut Rng) {
        note("programs");
        let size = 1 + rng.size(200_000);
        let data = if rng.one_in(8) { self.content.any(size) } else { self.content.make(Kind::Program, size) };
        let mut regions = Vec::new();
        let input = with_slack(&data);
        if !rng.one_in(4) {
            exe::find_code(&input, rng.number() as u32, &mut regions);
        } else {
            // anything can be called code, or a table
            let mut at = 0;
            loop {
                use exe::Kind::*;
                let shift = rng.below(32);
                let r = Region {
                    offset: (at + rng.below(100)) as u32,
                    size: 1 + rng.size(40_000) as u32,
                    address: rng.number() as u32 >> shift,
                    kind: *rng.pick(&[X86, X64, Exceptions, Targets, FlaggedTargets, Relocations]),
                };
                at = (r.offset + r.size) as usize;
                if at > size {
                    break;
                }
                regions.push(r);
            }
        }
        let (mut main, mut side) = (Buffer::<u8>::new(), Vec::new());
        exe::Encoder::default().encode(&input, &regions, &mut main, &mut side);
        let (mut main, mut spoiled) = (main.to_vec(), false);
        if !rng.one_in(3) {
            note("operands");
            spoiled |= spoil(&mut side, rng);
        }
        if rng.one_in(3) {
            note("instructions");
            spoiled |= spoil(&mut main, rng);
        }
        let to = self.target.place(size + SLACK, rng);
        let main = bytes(self.source.with_slack(&main, rng), main.len());
        let side = bytes(self.second.with_slack(&side, rng), side.len());
        let ok = exe::Decoder::default().decode(main, side, to, size);
        judge("programs", ok, spoiled, bytes(to, size), &data);
    }

    unsafe fn targets(&mut self, rng: &mut Rng) {
        note("programs for ARM64");
        let size = rng.size(200_000);
        let data = if rng.one_in(4) { self.content.any(size) } else { self.content.make(Kind::Arm, size) };
        let (place, mut list) = (rng.number() as u32, Vec::new());
        if !rng.one_in(4) {
            targets::find(&data, place, &mut list);
        } else {
            // anything can be called code
            let mut at = 0;
            loop {
                let (gap, count) = (rng.below(5000), rng.size(10_000));
                if at + gap + 4 * count > size {
                    break;
                }
                list.push(targets::Stretch { at: (at + gap) as u32, count: count as u32 });
                at += gap + 4 * count;
            }
        }
        let (mut changed, mut side) = (data.clone(), Vec::new());
        targets::apply(&mut changed, place, &list, &mut side);
        let mut spoiled = !rng.one_in(3) && spoil(&mut side, rng);
        if rng.one_in(3) {
            note("instructions");
            spoiled |= spoil(&mut changed, rng);
        }
        let to = core::slice::from_raw_parts_mut(self.target.place(changed.len(), rng), changed.len());
        to.copy_from_slice(&changed);
        let side = bytes(self.second.with_slack(&side, rng), side.len());
        let ok = targets::restore(to, side);
        judge("programs for ARM64", ok, spoiled, to, &data);
    }

    unsafe fn samples(&mut self, rng: &mut Rng) {
        note("samples");
        let size = 1 + rng.size(200_000);
        let data = if rng.one_in(4) {
            self.content.any(size)
        } else {
            let kind = *rng.pick(&[Kind::Sound, Kind::Picture]);
            self.content.make(kind, size)
        };
        let mut shape = any_shape(rng);
        if !shape.settle(&data) {
            // no floats
            (shape.float, shape.width, shape.scale, shape.rest) = (false, 1 + rng.below(2) as u8, 0, false);
        }
        let mut space = samples::Workspace::default();
        let mut out = Buffer::<u8>::with_size(samples::bound(size));
        let coded_size = samples::encode(data.as_ptr(), size, &shape, out.mut_ptr(), &mut space);
        if !check(coded_size != 0, "samples: cannot be coded") {
            return;
        }
        let mut coded = out[..coded_size].to_vec();
        let mut spoiled = spoil(&mut coded, rng);
        if rng.one_in(4) {
            let old = shape;
            shape.row = odd_number(shape.row.into(), rng) as u32;
            shape.channels = rng.below(12) as u8;
            shape.skip = rng.below(80) as u32;
            if rng.one_in(2) {
                (shape.width, shape.scale, shape.rest) = (rng.below(6) as u8, rng.number() as i8, rng.one_in(2));
                shape.gain = if rng.one_in(2) { rng.number() } else { (0.1f64 / 30_000.0).to_bits() };
            }
            note("another shape");
            spoiled |= shape != old;
        }
        let mut n = size;
        if rng.one_in(8) {
            n = 1 + rng.size(MOST);
            spoiled |= n != size;
        }
        let to = self.target.place(n, rng);
        let from = self.source.with_slack(&coded, rng);
        let ok = samples::decode(from, coded.len(), to, n, &shape, Vintage::Latest, &mut space);
        judge("samples", ok, spoiled, bytes(to, n), &data);
    }

    /// Tables of numbers, and other data as if it was one.
    unsafe fn columns(&mut self, rng: &mut Rng) {
        note("columns");
        let size = 1 + rng.size(200_000);
        let data = if rng.one_in(4) { self.content.any(size) } else { self.content.make(Kind::Readings, size) };
        let mut space = columns::Workspace::default();
        let input = with_slack(&data);
        let copy = |at: usize, to: &mut [u8]| to.copy_from_slice(&data[at..at + to.len()]);
        let layout = match columns::find(&input, size, &copy, &mut space) {
            Some((layout, _)) if !rng.one_in(4) => layout,
            _ => any_layout(rng),
        };
        let Some(mut coded) = columns::encode(self.source.exactly(&data, rng), &layout, &mut space) else { return };
        let mut spoiled = spoil(&mut coded, rng);
        let mut n = size;
        if rng.one_in(8) {
            n = 1 + rng.size(MOST);
            spoiled |= n != size;
        }
        let to = self.target.place(n, rng);
        let from = bytes(self.source.with_slack(&coded, rng), coded.len());
        let ok = columns::decode(from, std::slice::from_raw_parts_mut(to, n), &mut space);
        judge("columns", ok, spoiled, bytes(to, n), &data);
    }

    /// Text that many contexts foretell, all of it or the first part.
    unsafe fn mixed(&mut self, rng: &mut Rng) {
        note("mixed");
        let data = self.data_in_segments(rng);
        let (size, input, mut space) = (data.len(), with_slack(&data), mix::Workspace::default());
        let mut out = Buffer::<u8>::with_size(size);
        let coded_size = mix::encode(input.ptr(), size, out.mut_ptr(), &mut space);
        if coded_size == 0 {
            return;
        }
        let mut coded = out[..coded_size].to_vec();
        let mut spoiled = spoil(&mut coded, rng);
        let mut n = size;
        if rng.one_in(8) {
            n = 1 + rng.size(MOST);
            spoiled |= n != size;
        }
        let wanted = if rng.one_in(4) { rng.below(n + 1) } else { n };
        // some more can be read behind the text, but nobody writes there
        let to = self.target.place(n + SLACK, rng);
        to.add(n).write_bytes(0xa5, SLACK);
        let mut done = 0;
        let mut ready = |x: usize| {
            check(x >= done && x <= wanted, "mixed: something is ready that cannot be");
            done = x;
        };
        let from = self.source.with_slack(&coded, rng);
        let ok = mix::decode(from, coded.len(), to, n, wanted, &mut space, &mut ready);
        check(bytes(to.add(n), SLACK).iter().all(|b| *b == 0xa5), "mixed: something was written behind the text");
        judge("mixed", ok, spoiled, bytes(to, wanted), &data[..wanted.min(size)]);
    }

    /// Programs and tables that are foretold bit by bit.
    unsafe fn foretold(&mut self, rng: &mut Rng) {
        note("foretold");
        let data = self.data_in_segments(rng);
        let (size, input, mut space) = (data.len(), with_slack(&data), foretell::Workspace::default());
        let mut out = Buffer::<u8>::with_size(size);
        let coded_size = foretell::encode(input.ptr(), size, rng.below(foretell::SIZES), out.mut_ptr(), &mut space);
        if coded_size == 0 {
            return;
        }
        let mut coded = out[..coded_size].to_vec();
        let mut spoiled = spoil(&mut coded, rng);
        let mut n = size;
        if rng.one_in(8) {
            n = 1 + rng.size(MOST);
            spoiled |= n != size;
        }
        let to = self.target.place(n + SLACK, rng);
        to.add(n).write_bytes(0xa5, SLACK);
        let from = self.source.with_slack(&coded, rng);
        let ok = foretell::decode(from, coded.len(), to, n, &mut space);
        check(bytes(to.add(n), SLACK).iter().all(|b| *b == 0xa5), "foretold: something was written behind the data");
        judge("foretold", ok, spoiled, bytes(to, n), &data);
    }

    /// Files that are read, and then the parts of some of them in one block.
    unsafe fn photos(&mut self, rng: &mut Rng) {
        note("photos");
        let mut files = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let mut file = photo(rng);
            if rng.one_in(3) {
                spoil_bytes(&mut file, rng);
            }
            file.truncate(MOST);
            let own = std::slice::from_raw_parts(self.source.with_slack(&file, rng), file.len());
            if let Some(p) = jpeg::find(own, 100 + rng.size(100_000)) {
                let inside = p.parts.iter().all(|x| x.0.start < x.0.end && x.0.end <= file.len());
                if !check(inside, "photos: a part lies outside of the file") {
                    return;
                }
                files.push((with_slack(&file), p));
            }
        }
        let pieces: Vec<Piece> = (files.iter())
            .flat_map(|(file, p)| p.parts.iter().map(move |x| (file, p, x)))
            .map(|(file, p, (at, part))| Piece {
                head: &p.head,
                part: *part,
                scans: p.scans.as_ref(),
                bytes: &file[at.clone()],
            })
            .collect();
        if pieces.is_empty() {
            return count("photos, none");
        }
        let mut space = jpeg::Workspace::default();
        // where rows begin with marks nobody has read what lies between them
        let Some(mut coded) = jpeg::encode(&pieces, &mut space) else {
            return count("photos, not coded");
        };
        let spoiled = spoil(&mut coded, rng);
        let from = std::slice::from_raw_parts(self.source.with_slack(&coded, rng), coded.len());
        let mut d = Decoder::new(from, pieces.len(), &mut space);
        for p in &pieces {
            let n = if spoiled && rng.one_in(8) { 1 + rng.size(MOST) } else { p.bytes.len() };
            let to = self.target.place(n, rng);
            let ok = d.as_mut().is_some_and(|d| d.next(std::slice::from_raw_parts_mut(to, n)));
            judge("photos", ok, spoiled, bytes(to, n), p.bytes);
            if !ok {
                return;
            }
        }
        check(spoiled || d.is_some_and(Decoder::is_done), "photos: something is left");
    }
    unsafe fn replay(&mut self, rng: &mut Rng) {
        note("streams of DEFLATE");
        let data = self.some_data(rng, 100_000);
        let packer = Packer::any(rng);
        let packed = packer.pack(&data, rng);
        let size = *rng.pick(&[3000, 30_000, u64::MAX]);
        // a stream that somebody has spoiled ends somewhere, and that is all
        let mut spoiled = packed.clone();
        if spoil(&mut spoiled, rng) {
            let part = rng.below(spoiled.len() + 1);
            let two = [self.source.exactly(&spoiled[..part], rng), self.second.exactly(&spoiled[part..], rng)];
            let (units, _) = replay::follow(two, rng.below(8) as u32, &[], size, 1 << 22);
            count(format!("streams of DEFLATE, spoiled, {}", if units.is_empty() { "nothing" } else { "something" }));
            let whole = self.source.exactly(&spoiled, rng);
            for u in units.iter().filter(|u| u.begin >= 8) {
                let mut content = vec![0; u.size as usize];
                let known = rng.one_in(2);
                let effort = *rng.pick(&[replay::Effort::Quick, replay::Effort::Normal, replay::Effort::Thorough]);
                let mut manner = replay::recognise(whole, u, rng.below(MANNERS.len()), effort).unwrap_or(0);
                replay::note(whole, u, &mut content, &mut manner, known, effort);
                replay::peek(whole, rng.size(1 << 20) as u64);
            }
            return;
        }
        let (units, _) = replay::follow([&packed, &[]], 0, &[], size, u64::MAX);
        check(units.last().is_some_and(|u| u.last), "streams of DEFLATE: a good one does not come to its end");
        let Some(u) = units.get(rng.below(units.len().max(1))) else { return };
        let mut content = vec![0; u.size as usize];
        let Some(mut notes) =
            replay::note(&packed, u, &mut content, &mut packer.manner.clone(), true, replay::Effort::Thorough)
        else {
            return count("streams of DEFLATE, stay closed");
        };
        let range = u.bytes();
        let wanted = &packed[range.start as usize..range.end as usize];
        let mut bad = spoil(&mut notes, rng);
        let mut n = wanted.len();
        let mut window = u.window.len();
        let mut all = [&u.window[..], &content].concat();
        match rng.below(12) {
            0 => n = rng.size(200_000),
            1 => window = odd_number(window as u64, rng) as usize,
            2 => all.truncate(rng.below(all.len() + 1)),
            3 => spoil_bytes(&mut all, rng),
            _ => {}
        }
        all.truncate(MOST);
        bad |= n != wanted.len() || window != u.window.len() || all != [&u.window[..], &content].concat();
        let to = std::slice::from_raw_parts_mut(self.target.place(n, rng), n);
        let ok = replay::play(self.source.exactly(&notes, rng), self.second.exactly(&all, rng), window, to);
        judge("streams of DEFLATE", ok, bad, to, wanted);
    }

    unsafe fn gif(&mut self, rng: &mut Rng) {
        note("pictures of GIF files");
        let mut packer = GifPacker::any(rng);
        packer.short = rng.one_in(8).then(|| 2 + rng.size(500));
        let size = 1 + rng.size(100_000);
        let dots = any_dots(&mut self.content, size, packer.depth);
        let mut packed = packer.pack(&dots, rng);
        // whatever comes out of a picture that somebody has spoiled goes in again
        if spoil(&mut packed, rng) {
            let whole = self.source.exactly(&packed, rng);
            let all = whole.len().max(1) - 1;
            let n = if rng.one_in(4) { rng.below(all + 3) } else { all };
            let Some(u) = gif::follow(whole, n as u64, 1 << 22) else {
                return count("pictures of GIF files, spoiled, nothing");
            };
            count("pictures of GIF files, spoiled, something");
            let (mut same, mut again) = (vec![0; u.size as usize], vec![0; n]);
            check(gif::unpack(whole, &u, &mut same), "pictures of GIF files: not unpacked");
            if let Some(notes) = gif::note(whole, &u, &mut same) {
                let good = replay::play(&notes, &same, 0, &mut again) && again == whole[1..][..n];
                check(good, "pictures of GIF files: made again wrong");
            }
            return;
        }
        // without a code for the end there can be more dots than somebody has packed
        let u = gif::follow(&packed, packed.len() as u64 - 1, u64::MAX);
        check(u.is_some(), "pictures of GIF files: a good one is none");
        let Some(u) = u else { return };
        let mut content = vec![0; u.size as usize];
        let Some(mut notes) = gif::note(&packed, &u, &mut content) else {
            return count("pictures of GIF files, stay closed");
        };
        check(content.starts_with(&dots), "pictures of GIF files: other dots");
        let mut bad = spoil(&mut notes, rng);
        let (mut size, before) = (packed.len() - 1, content.clone());
        match rng.below(8) {
            0 => size = rng.size(200_000),
            1 => content.truncate(rng.below(content.len() + 1)),
            2 => spoil_bytes(&mut content, rng),
            _ => {}
        }
        content.truncate(MOST);
        bad |= size != packed.len() - 1 || content != before;
        let to = std::slice::from_raw_parts_mut(self.target.place(size, rng), size);
        let ok = replay::play(self.source.exactly(&notes, rng), self.second.exactly(&content, rng), 0, to);
        judge("pictures of GIF files", ok, bad, to, &packed[1..]);
    }

    unsafe fn letters(&mut self, rng: &mut Rng) {
        note("letters");
        let (typist, count_of) = (Typist::any(rng), rng.below(3));
        let (bytes, streams) = bytes_with_streams(&mut self.content, count_of, 20_000);
        let mut text = typist.set(&bytes);
        // whatever is found in letters that somebody has spoiled goes in again
        if spoil(&mut text, rng) {
            let whole = self.source.exactly(&text, rng);
            for run in runs_of_letters(whole) {
                let (bytes, mut again) = (letters::read(whole, &run), vec![0; run.size]);
                let good = replay::play(&letters::note(&run.setting, &[]), &bytes, 0, &mut again);
                check(good && again == whole[run.at..][..run.size], "letters: made again wrong");
                count("letters, spoiled, something");
            }
            return;
        }
        let runs = runs_of_letters(&text);
        // two `=` can stand in different lines
        let Some(run) = runs.first().filter(|r| r.at == 0 && r.bytes == bytes.len()) else {
            return count("letters, not all of them found");
        };
        let (inner, contents) = opened_in(&bytes, &streams, 1000 + rng.size(20_000) as u64);
        let mut content = [letters::take_out(&bytes, &inner), contents].concat();
        let mut notes = letters::note(&run.setting, &inner);
        let mut bad = spoil(&mut notes, rng);
        let (mut size, before) = (run.size, content.clone());
        match rng.below(8) {
            0 => size = rng.size(200_000),
            1 => content.truncate(rng.below(content.len() + 1)),
            2 => spoil_bytes(&mut content, rng),
            _ => {}
        }
        content.truncate(MOST);
        bad |= size != run.size || content != before;
        let to = std::slice::from_raw_parts_mut(self.target.place(size, rng), size);
        let ok = replay::play(self.source.exactly(&notes, rng), self.second.exactly(&content, rng), 0, to);
        judge("letters", ok, bad, to, &text[..run.size]);
    }

    unsafe fn zpaq(&mut self, rng: &mut Rng) {
        let data = self.some_data(rng, 20_000);
        zpaq::one(rng, &data);
    }

    unsafe fn small(&mut self, rng: &mut Rng) {
        note("small metadata");
        let data = self.some_data(rng, 20_000);
        let mut packed = pack_small(&data);
        let spoiled = spoil(&mut packed, rng);
        let back = unpack_small(self.source.exactly(&packed, rng));
        judge("small metadata", back.is_some(), spoiled, &back.unwrap_or_default(), &data);
    }
}

pub fn run(seconds: f64) {
    let mut rng = Rng::from(options().seed);
    let mut content = Content::new("codecs");
    let pool = Pool::new(2).unwrap();
    let kinds = [Kind::Text, Kind::Code, Kind::Code];
    let vocabularies = kinds
        .map(|kind| vocabulary(content.make(kind, 60_000), kind == Kind::Text, &mut rng, &pool))
        .into_iter()
        .collect();
    let (source, second, target) = (Fence::new(), Fence::new(), Fence::new());
    let mut codecs = Codecs { content, vocabularies, source, second, target };
    run_cases("codecs", seconds, |rng| {
        // everything that is random comes from the case, so that it can be repeated alone
        codecs.content.rng = Rng::from(rng.number());
        begin_case();
        codecs.one(rng);
        end_case();
    });
    print_tally();
}
