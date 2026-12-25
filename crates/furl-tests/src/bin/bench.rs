//! Times the codecs of the engine one by one, each with a single thread: what it makes of files, and how quickly in both
//! directions.
//!
//! ```text
//! cargo run --release -p furl-tests --bin bench -- [--block MB] [--rounds N] [--only NAME,NAME] files...
//! ```
//!
//! Files are cut into blocks that know nothing of each other: of 1 MB if nothing else is said, and never larger than a
//! codec allows. "taken" is how much of a file a codec had a use for; size and speed are about that alone. Every round goes
//! through the whole file, and the best one counts. Run it through tools/benchlock.py, so that nothing else is timed
//! meanwhile.
use std::process::exit;
use std::time::{Duration, Instant};

use furl_engine::archive::pieces::{lanes_for, least_count};
use furl_engine::base::Buffer;
use furl_engine::base::pool::Pool;
use furl_engine::codec::samples::{self, Shape};
use furl_engine::codec::text::words::{self, Dictionary, WordCounter};
use furl_engine::codec::text::{lzp, wide};
use furl_engine::codec::{Vintage, bwt, exe, lz, quick, runs};

const MB: usize = 1 << 20;

/// A codec with its working memory. What `pack()` has made stays in there for `unpack()`.
trait Codec {
    /// The largest block it takes.
    fn most(&self) -> usize {
        bwt::MAX_BLOCK
    }
    /// Has a look at the whole file first, which is not timed.
    ///
    /// # Safety
    /// The file can be read SLACK bytes past its end.
    unsafe fn begin(&mut self, _file: &[u8]) {}
    /// Returns the size, or nothing if this is no block for it.
    ///
    /// # Safety
    /// The block can be read SLACK bytes past its end.
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize>;
    /// Fills `out`. False when that fails.
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool;
}

/// The block sort, with what codes its result or without.
#[derive(Default)]
struct Sort {
    coded: bool,
    space: bwt::Workspace,
    starts: Vec<u32>,
    sorted: Buffer<u8>,
    runs: runs::Workspace,
    out: Buffer<u8>,
    size: usize,
}
impl Codec for Sort {
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        let n = block.len();
        self.starts.resize(lanes_for(n), 0);
        self.sorted.resize(n);
        bwt::forward(block.as_ptr(), n, self.sorted.mut_ptr(), &mut self.starts, &mut self.space);
        if !self.coded {
            return Some(n);
        }
        self.out.resize(runs::bound(n));
        self.size = runs::encode(self.sorted.ptr(), n, self.out.mut_ptr(), &mut self.runs);
        Some(self.size)
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        let n = out.len();
        unsafe {
            let coded = self.coded;
            (!coded || runs::decode(self.out.ptr(), self.size, self.sorted.mut_ptr(), n, &mut self.runs))
                && bwt::inverse(self.sorted.ptr(), n, &self.starts, out.mut_ptr(), &mut self.space)
        }
    }
}

/// Long repeats, as they are taken out before a block sort.
#[derive(Default)]
struct Repeats {
    space: lzp::Workspace,
    out: Buffer<u8>,
    size: usize,
}
impl Codec for Repeats {
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        let n = block.len();
        self.out.resize(lzp::bound(n));
        self.size = lzp::encode(block.as_ptr(), n, 64, self.out.mut_ptr(), &mut self.space, false);
        (self.size < n).then_some(self.size)
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        let n = out.len();
        unsafe { lzp::decode(self.out.ptr(), self.size, out.mut_ptr(), n, &mut self.space) == Some(n) }
    }
}

/// With the words of the whole file.
#[derive(Default)]
struct Words {
    words: Option<Dictionary>,
    out: Buffer<u8>,
    size: usize,
}
impl Codec for Words {
    unsafe fn begin(&mut self, file: &[u8]) {
        let mut count = WordCounter::default();
        file.chunks(words::MOST).for_each(|part| count.add(part, true));
        let least = least_count(file.len() as u64);
        self.words = Pool::new(1).and_then(|pool| Dictionary::build(&[count], 1, least, &pool)).ok();
    }
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        let words = self.words.as_ref().filter(|w| !w.is_empty())?;
        self.out.resize(Dictionary::bound(block.len()));
        self.size = words.encode(block, true, self.out.mut_ptr());
        (self.size < block.len()).then_some(self.size)
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        let n = out.len();
        self.words.as_ref().is_some_and(|w| unsafe { w.decode(&self.out[..self.size], out.mut_ptr(), n) })
    }
}

/// UTF-16.
#[derive(Default)]
struct Wide {
    runs: Vec<u32>,
    out: Buffer<u8>,
    size: usize,
}
impl Codec for Wide {
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        self.out.resize(wide::narrow_bound(block.len()));
        self.size = wide::narrow(block, self.out.mut_ptr(), &mut self.runs);
        (self.size != 0).then_some(self.size)
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        wide::widen(&self.out[..self.size], out)
    }
}

/// Pictures and sound.
#[derive(Default)]
struct Samples {
    shape: Option<Shape>,
    space: samples::Workspace,
    out: Buffer<u8>,
    size: usize,
}
impl Codec for Samples {
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        self.shape = samples::guess(block).all().next();
        let n = block.len();
        self.out.resize(samples::bound(n));
        let shape = self.shape.as_mut()?;
        if !shape.settle(block) {
            return None;
        }
        self.size = samples::encode(block.as_ptr(), n, shape, self.out.mut_ptr(), &mut self.space);
        (self.size < n).then_some(self.size)
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        let n = out.len();
        let Some(shape) = &self.shape else { return false };
        unsafe { samples::decode(self.out.ptr(), self.size, out.mut_ptr(), n, shape, Vintage::Latest, &mut self.space) }
    }
}

/// The operands of machine code, coded; what remains of the program is counted as it is.
#[derive(Default)]
struct Programs {
    regions: Vec<exe::Region>,
    encoder: exe::Encoder,
    decoder: exe::Decoder,
    main: Buffer<u8>,
    side: Vec<u8>,
    operands: Buffer<u8>,
}
impl Codec for Programs {
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        exe::find_code(block, 0, &mut self.regions);
        if self.regions.is_empty() {
            return None;
        }
        self.encoder.encode(block, &self.regions, &mut self.main, &mut self.side);
        self.operands = Buffer::copy_of(&self.side); // the decoder reads past the end
        Some(self.main.len() + self.side.len())
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        let n = out.len();
        unsafe { self.decoder.decode(&self.main, &self.operands, out.mut_ptr(), n) }
    }
}

#[derive(Default)]
struct Quick {
    space: quick::Workspace,
    out: Buffer<u8>,
    size: usize,
}
impl Codec for Quick {
    fn most(&self) -> usize {
        quick::MAX_BLOCK
    }
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        self.out.resize(quick::bound(block.len()));
        self.size = quick::encode(block.as_ptr(), block.len(), self.out.mut_ptr(), &mut self.space);
        (self.size != 0).then_some(self.size)
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        let n = out.len();
        unsafe { quick::decode(self.out.ptr(), self.size, out.mut_ptr(), n, &mut self.space) }
    }
}

/// LZ with one of its ways to search.
struct Lz {
    effort: lz::Effort,
    space: lz::Workspace,
    copies: Vec<lz::Sequence>,
    out: Buffer<u8>,
    size: usize,
}
impl Lz {
    fn new(effort: lz::Effort) -> Self {
        Self { effort, space: lz::Workspace::default(), copies: Vec::new(), out: Buffer::new(), size: 0 }
    }
}
impl Codec for Lz {
    fn most(&self) -> usize {
        if self.effort == lz::Effort::Quick { quick::MAX_BLOCK } else { lz::MAX_BLOCK }
    }
    unsafe fn pack(&mut self, block: &[u8]) -> Option<usize> {
        let n = block.len();
        self.out.resize(lz::bound(n));
        self.size = lz::encode(block.as_ptr(), 0, n, &[], self.effort, self.out.mut_ptr(), &mut self.space);
        (self.size != 0).then_some(self.size)
    }
    fn unpack(&mut self, out: &mut Buffer<u8>) -> bool {
        let (n, to, mut open) = (out.len(), out.mut_ptr(), false);
        let (copies, space) = (&mut self.copies, &mut self.space);
        unsafe { lz::decode(self.out.ptr(), self.size, to, n, 0, copies, &mut open, space) && !open }
    }
}

fn codecs() -> [(&'static str, Box<dyn Codec>); 12] {
    [
        ("sort", Box::new(Sort::default())),
        ("sort+runs", Box::new(Sort { coded: true, ..Default::default() })),
        ("repeats", Box::new(Repeats::default())),
        ("words", Box::new(Words::default())),
        ("utf-16", Box::new(Wide::default())),
        ("samples", Box::new(Samples::default())),
        ("programs", Box::new(Programs::default())),
        ("quick", Box::new(Quick::default())),
        ("lz-quick", Box::new(Lz::new(lz::Effort::Quick))),
        ("lz-fast", Box::new(Lz::new(lz::Effort::Fast))),
        ("lz-normal", Box::new(Lz::new(lz::Effort::Normal))),
        ("lz-thorough", Box::new(Lz::new(lz::Effort::Thorough))),
    ]
}

/// Times one codec and prints a line about it.
fn time(name: &str, codec: &mut dyn Codec, file: &Buffer<u8>, block: usize, rounds: usize) {
    let block = block.min(codec.most());
    let (mut taken, mut size, mut out) = (0, 0, Buffer::new());
    let mut best = [Duration::MAX; 2];
    unsafe { codec.begin(file) };
    for round in 0..rounds {
        let mut took = [Duration::ZERO; 2];
        (taken, size) = (0, 0);
        for (i, part) in file.chunks(block).enumerate() {
            let start = Instant::now();
            let packed = unsafe { codec.pack(part) }; // behind the last one lies the slack of the file
            let packing = start.elapsed();
            let Some(packed) = packed else { continue };
            out.resize(part.len());
            let start = Instant::now();
            let good = codec.unpack(&mut out);
            took = [took[0] + packing, took[1] + start.elapsed()];
            (taken, size) = (taken + part.len(), size + packed);
            if !good || (round == 0 && out[..] != *part) {
                give_up(1, &format!("{name}: block {i} comes back wrong"));
            }
        }
        best = [best[0].min(took[0]), best[1].min(took[1])];
    }
    let blocks = format!("{:.2} MB", block as f64 / MB as f64);
    if taken == 0 {
        return println!("{name:<12}{blocks:>10}{:>15}", "nothing");
    }
    let [pack, unpack] = best.map(|t| taken as f64 / 1e6 / t.as_secs_f64().max(1e-9));
    let share = 100.0 * size as f64 / taken as f64;
    println!("{name:<12}{blocks:>10}{taken:>15}{size:>15}{share:>9.2} %{pack:>9.0}{unpack:>9.0}");
}

fn give_up(code: i32, why: &str) -> ! {
    eprintln!("{why}");
    exit(code)
}

fn main() {
    let (mut block, mut rounds, mut only, mut files) = (1.0, 3, String::new(), Vec::new());
    let mut arguments = std::env::args().skip(1);
    while let Some(a) = arguments.next() {
        let mut value = || arguments.next().unwrap_or_default();
        match &a[..] {
            "--block" => block = value().parse().unwrap_or(0.0),
            "--rounds" => rounds = value().parse().unwrap_or(0),
            "--only" => only = value(),
            _ => files.push(a),
        }
    }
    let block = (block * MB as f64) as usize;
    let wanted: Vec<&str> = only.split(',').filter(|name| !name.is_empty()).collect();
    if files.is_empty() || block == 0 || rounds == 0 {
        give_up(2, "bench [--block MB] [--rounds N] [--only NAME,NAME] files...");
    }
    let names = codecs().map(|(name, _)| name);
    if let Some(strange) = wanted.iter().find(|name| !names.contains(name)) {
        give_up(2, &format!("No codec is called {strange}. There are {}.", names.join(", ")));
    }
    for path in files {
        let data = std::fs::read(&path).unwrap_or_else(|e| give_up(1, &format!("{path}: {e}")));
        let mut file = Buffer::copy_of(&data);
        file.clear_slack();
        println!("{path}: {} bytes, best of {rounds}, speed in MB/s", file.len());
        println!("{:<12}{:>10}{:>15}{:>15}{:>20}{:>9}", "", "blocks", "taken", "size", "pack", "unpack");
        for (name, mut codec) in codecs() {
            if wanted.is_empty() || wanted.contains(&name) {
                time(name, &mut *codec, &file, block, rounds);
            }
        }
    }
}
