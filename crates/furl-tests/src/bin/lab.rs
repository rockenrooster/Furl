//! Replays what the archiver has handed to its codecs. A furl.exe with the feature `capture` writes that down, see `base/capture.rs`;
//! `tools/lab.py` makes such recordings, builds this program and compares what it says.
//!
//! ```text
//! lab sizes FOLDER... [--tests runs,lz3.text,...] [--threads N]
//!     What becomes of every block, with all processors. Prints for each folder and test: blocks, bytes, their coded size, the size that the
//!     archiver got, how many blocks have another size than there, and milliseconds of processor time.
//! lab pick FOLDER... --to FOLDER [--tests ...] [--every N] [--most MB]
//!     A small recording made of other ones, with every N-th block of each test until there are so many megabytes.
//! lab serve FOLDER [--tests ...] [--processor N]
//!     One thread, bound to a processor, does what it is told: "e 12" encodes block 12, "d 12" decodes it. Answers with the cycles
//!     that took and the size. tools/pairs.py lets two of these take turns.
//! ```
//!
//! Tests are named after the files of a recording:
//!
//! ```text
//! runs      what the run coder is given, part by part
//! sorted    blocks before they are sorted: the block sort and the run coder
//! lz1       LZ with the search of the quick codec      lz2   the normal one     lz3   the thorough one
//! quick     the quick codec
//! samples   pictures and sound
//! ```
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::exit;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;
use std::{env, fs, thread};

use furl_engine::archive::pieces::{lanes_for, part_begin, samples_payload};
use furl_engine::base::Buffer;
use furl_engine::base::pool::{Pool, Priority};
use furl_engine::codec::samples::{self, Shape};
use furl_engine::codec::{Vintage, bwt, lz, quick, runs};
use furl_tests::system::stay_on;

#[derive(Clone, Copy, PartialEq)]
enum Test {
    Runs,
    Sorted,
    /// How the blocks are searched, and the whole stream.
    Lz(lz::Effort, lz::Effort),
    Quick,
    Samples,
}
fn test_of(name: &str) -> Test {
    match name.split('.').next().unwrap() {
        "runs" => Test::Runs,
        "sorted" => Test::Sorted,
        "lz1" => Test::Lz(lz::Effort::Quick, lz::Effort::Quick),
        "lz2" => Test::Lz(lz::Effort::Normal, lz::Effort::Normal),
        "lz3" => Test::Lz(lz::Effort::Thorough, lz::Effort::Thorough),
        "lz-much" => Test::Lz(lz::Effort::Normal, lz::Effort::Quick),
        "lz-scattered" => Test::Lz(lz::Effort::Fast, lz::Effort::Fast),
        "quick" => Test::Quick,
        "samples" => Test::Samples,
        _ => stop(&format!("there is no test for {name}")),
    }
}
fn stop(why: &str) -> ! {
    eprintln!("{why}");
    exit(1);
}

/// What a codec was given in one go.
struct Record {
    test: Test,
    bytes: Buffer<u8>,
    /// Where its blocks lie, and what size the archiver got for each.
    blocks: Vec<(usize, usize, usize)>,
    /// Of a sorted block.
    parts: usize,
    /// All that were tried.
    shapes: Vec<Shape>,
}
impl Record {
    fn new(test: Test, numbers: &[u32], bytes: &[u8]) -> Self {
        let mut own = Buffer::copy_of(bytes);
        own.clear_slack();
        let n = |i: usize| numbers[i] as usize;
        let whole = |size: usize| vec![(0, bytes.len(), size)];
        let mut r = Self { test, bytes: own, blocks: Vec::new(), parts: 1, shapes: Vec::new() };
        match test {
            Test::Runs => r.blocks = whole(n(0)),
            Test::Sorted => (r.parts, r.blocks) = (n(0), whole(n(1))),
            // borders of blocks, then their sizes
            Test::Lz(..) | Test::Quick => {
                let count = numbers.len() / 2;
                r.blocks = (0..count).map(|b| (n(b), n(b + 1), n(count + 1 + b))).collect();
            }
            Test::Samples => {
                r.blocks = whole(n(0));
                let shape = |s: &[u32]| {
                    let (width, float) = (s[0] as u8, s[0] >> 8 != 0);
                    let (big, negative, channels) = (s[1] != 0, s[2] != 0, s[3] as u8);
                    let (row, skip) = (s[4], s[5]);
                    let mut shape = Shape { width, float, big, negative, channels, row, skip, ..Default::default() };
                    // the rest shows in the numbers themselves
                    shape.settle(bytes);
                    shape
                };
                r.shapes = numbers[1..].chunks(6).map(shape).collect();
            }
        }
        r
    }
}
fn load(path: &Path) -> Vec<Record> {
    let all = fs::read(path).unwrap_or_else(|e| stop(&format!("{}: {e}", path.display())));
    let test = test_of(path.file_name().unwrap().to_str().unwrap());
    let number = |at: usize| u32::from_le_bytes(all[at..at + 4].try_into().unwrap());
    let (mut out, mut at) = (Vec::new(), 0);
    while at < all.len() {
        let (n, size) = (number(at) as usize, number(at + 4) as usize);
        let numbers: Vec<u32> = (0..n).map(|i| number(at + 8 + 4 * i)).collect();
        at += 8 + 4 * n;
        out.push(Record::new(test, &numbers, &all[at..at + size]));
        at += size;
    }
    out
}

/// Working memory of one thread.
#[derive(Default)]
struct Space {
    sort: bwt::Workspace,
    runs: runs::Workspace,
    lz: lz::Workspace,
    quick: quick::Workspace,
    samples: samples::Workspace,
    sorted: Buffer<u8>,
    out: Buffer<u8>,
    copies: Vec<lz::Sequence>,
}
/// Codes a block as the archiver does and returns the size it takes. The coded bytes, if there are any, are in `s.out`; those of a sorted
/// block are the ones of its last part.
fn pack(r: &Record, block: usize, far: Option<&lz::FarIndex>, s: &mut Space) -> usize {
    let (begin, end, _) = r.blocks[block];
    let n = end - begin;
    // what does not shrink goes out as it is
    let or_plain = |size: usize, n: usize| if size == 0 || size >= n { n } else { size };
    unsafe {
        let from = r.bytes.ptr().add(begin);
        match r.test {
            Test::Runs => {
                s.out.resize(runs::bound(n));
                or_plain(runs::encode(from, n, s.out.mut_ptr(), &mut s.runs), n)
            }
            Test::Sorted => {
                let mut starts = vec![0; lanes_for(n)];
                s.sorted.resize(n);
                bwt::forward(from, n, s.sorted.mut_ptr(), &mut starts, &mut s.sort);
                s.out.resize(runs::bound(n));
                let part = |k| {
                    let (a, b) = (part_begin(n, k, r.parts), part_begin(n, k + 1, r.parts));
                    or_plain(runs::encode(s.sorted.ptr().add(a), b - a, s.out.mut_ptr(), &mut s.runs), b - a)
                };
                (0..r.parts).map(part).sum()
            }
            Test::Lz(effort, _) => {
                s.out.resize(lz::bound(n));
                let mut room = core::mem::take(&mut s.lz.hints);
                let hints = far.map_or(&[][..], |far| far.matches(block, &mut room));
                let size = lz::encode(r.bytes.ptr(), begin, end, hints, effort, s.out.mut_ptr(), &mut s.lz);
                s.lz.hints = room;
                if size == 0 { n } else { size }
            }
            Test::Quick => {
                s.out.resize(quick::bound(n));
                let size = quick::encode(from, n, s.out.mut_ptr(), &mut s.quick);
                if size == 0 { n } else { size }
            }
            Test::Samples => {
                let mut size = |shape| {
                    samples_payload(&r.bytes, shape, &mut s.out, &mut s.samples).map_or(usize::MAX, |p| p.len())
                };
                r.shapes.iter().map(&mut size).min().unwrap()
            }
        }
    }
}

struct Args {
    folders: Vec<String>,
    to: String,
    tests: Vec<String>,
    threads: usize,
    processor: usize,
    every: usize,
    most: usize,
}
fn arguments() -> Args {
    let threads = thread::available_parallelism().map_or(1, |n| n.get());
    let mut a =
        Args { folders: vec![], to: String::new(), tests: vec![], threads, processor: 0, every: 1, most: usize::MAX };
    let mut list = env::args().skip(2);
    while let Some(x) = list.next() {
        let mut value = || list.next().unwrap_or_else(|| stop(&format!("{x} needs a value")));
        let mut number = || value().parse().unwrap_or_else(|_| stop(&format!("{x} needs a number")));
        match &x[..] {
            "--threads" => a.threads = number(),
            "--processor" => a.processor = number(),
            "--every" => a.every = number(),
            "--most" => a.most = number() << 20,
            "--tests" => a.tests = value().split(',').map(String::from).collect(),
            "--to" => a.to = value(),
            _ => a.folders.push(x),
        }
    }
    a
}
/// The files of a recording that somebody wants.
fn names_in(folder: &str, tests: &[String]) -> Vec<String> {
    let all = fs::read_dir(folder).unwrap_or_else(|e| stop(&format!("{folder}: {e}")));
    let mut names: Vec<String> = all.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.retain(|n| tests.is_empty() || tests.iter().any(|t| n == t || n.starts_with(&format!("{t}."))));
    names.sort();
    names
}

/// Calls f(i, space) for all i below n with so many threads.
fn each(n: usize, threads: usize, f: impl Fn(usize, &mut Space) + Sync) {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..threads.min(n) {
            scope.spawn(|| {
                let mut space = Space::default();
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= n {
                        break;
                    }
                    f(i, &mut space);
                }
            });
        }
    });
}

fn sizes(a: &Args) {
    let files: Vec<(&String, String)> =
        a.folders.iter().flat_map(|f| names_in(f, &a.tests).into_iter().map(move |n| (f, n))).collect();
    let loaded: Vec<std::sync::OnceLock<Vec<Record>>> = files.iter().map(|_| Default::default()).collect();
    each(files.len(), a.threads.min(8), |i, _| {
        _ = loaded[i].set(load(&Path::new(files[i].0).join(&files[i].1)));
    });
    let records: Vec<(usize, &Record)> =
        loaded.iter().enumerate().flat_map(|(i, l)| l.get().unwrap().iter().map(move |r| (i, r))).collect();
    let pool = Pool::new(a.threads as u32).unwrap_or_else(|_| stop("there are no threads"));
    let far: Vec<Option<lz::FarIndex>> = (records.iter())
        .map(|(_, r)| match r.test {
            Test::Lz(search, effort) if search != lz::Effort::Quick => {
                let borders: Vec<usize> = [0].into_iter().chain(r.blocks.iter().map(|b| b.1)).collect();
                unsafe { lz::FarIndex::new(&r.bytes, &borders, effort, &pool, Priority::Urgent) }.ok()
            }
            _ => None,
        })
        .collect();
    // the longest first, so that all threads run out of work at about the same time
    let mut jobs: Vec<(usize, usize)> =
        records.iter().enumerate().flat_map(|(r, (_, x))| (0..x.blocks.len()).map(move |b| (r, b))).collect();
    jobs.sort_by_key(|&(r, b)| std::cmp::Reverse(records[r].1.blocks[b].1 - records[r].1.blocks[b].0));
    let results: Vec<(AtomicUsize, AtomicU64)> = jobs.iter().map(|_| Default::default()).collect();
    each(jobs.len(), a.threads, |j, space| {
        let (r, b) = jobs[j];
        let start = cycles();
        results[j].0.store(pack(records[r].1, b, far[r].as_ref(), space), Relaxed);
        results[j].1.store(cycles() - start, Relaxed);
    });
    #[derive(Default)]
    struct Sum {
        blocks: usize,
        bytes: usize,
        size: usize,
        recorded: usize,
        differ: usize,
        cycles: u64,
    }
    let mut sums: BTreeMap<usize, Sum> = BTreeMap::new();
    for (&(r, b), (size, cycles)) in jobs.iter().zip(&results) {
        let (file, record) = records[r];
        let ((begin, end, recorded), size) = (record.blocks[b], size.load(Relaxed));
        let s = sums.entry(file).or_default();
        s.blocks += 1;
        s.bytes += end - begin;
        s.size += size;
        s.recorded += recorded;
        s.differ += usize::from(size != recorded);
        s.cycles += cycles.load(Relaxed);
    }
    for (file, s) in sums {
        let (folder, test) = (Path::new(files[file].0).file_name().unwrap().to_string_lossy(), &files[file].1);
        println!("{folder}\t{test}\t{}\t{}\t{}\t{}\t{}\t{}", s.blocks, s.bytes, s.size, s.recorded, s.differ, s.cycles);
    }
}

/// That this thread has really been running.
fn cycles() -> u64 {
    furl_engine::base::system::thread_time()
}

/// Blocks of streams stand for themselves in there.
fn pick(a: &Args) {
    let mut found: BTreeMap<String, Vec<Record>> = BTreeMap::new();
    for folder in &a.folders {
        for name in names_in(folder, &a.tests) {
            found.entry(name.clone()).or_default().extend(load(&Path::new(folder).join(&name)));
        }
    }
    fs::create_dir_all(&a.to).unwrap();
    // a few of all kinds of a test, not only of the first one
    let mut sums: BTreeMap<String, usize> = BTreeMap::new();
    let kinds = |test: &str| found.keys().filter(|n| n.split('.').next() == Some(test)).count();
    for (name, records) in &found {
        let test = name.split('.').next().unwrap();
        let (mut count, mut out, most) = (0, Vec::new(), a.most / kinds(test));
        for r in records {
            for &(begin, end, size) in &r.blocks {
                count += 1;
                let sum = sums.entry(name.clone()).or_default();
                if count % a.every != 0 || (*sum != 0 && *sum + end - begin > most) {
                    continue;
                }
                *sum += end - begin;
                let (n, size) = ((end - begin) as u32, size as u32);
                let numbers: Vec<u32> = match r.test {
                    Test::Runs => vec![size],
                    Test::Sorted => vec![r.parts as u32, size],
                    Test::Lz(..) | Test::Quick => vec![0, n, size],
                    Test::Samples => {
                        let s = &r.shapes[0];
                        let flags = [u32::from(s.big), u32::from(s.negative), s.channels.into()];
                        [size, u32::from(s.width) | u32::from(s.float) << 8]
                            .into_iter()
                            .chain(flags)
                            .chain([s.row, s.skip])
                            .collect()
                    }
                };
                let head = [numbers.len() as u32, n].into_iter().chain(numbers);
                out.extend(head.flat_map(u32::to_le_bytes));
                out.extend_from_slice(&r.bytes[begin..end]);
            }
        }
        fs::write(Path::new(&a.to).join(name), out).unwrap();
    }
}

fn serve(a: &Args) {
    let a_processor = a.processor;
    let mut records: Vec<(String, Record)> = Vec::new();
    for name in names_in(&a.folders[0], &a.tests) {
        records.extend(load(&Path::new(&a.folders[0]).join(&name)).into_iter().map(|r| (name.clone(), r)));
    }
    let items: Vec<(usize, usize)> =
        records.iter().enumerate().flat_map(|(i, (_, r))| (0..r.blocks.len()).map(move |b| (i, b))).collect();
    stay_on(a.processor);
    // The other thread of the core belongs to us as well and does nothing in there. Otherwise somebody else's work would come and go on it,
    // which can double the time that a block takes.
    thread::spawn(move || {
        stay_on(a_processor ^ 1);
        loop {
            (0..1000).for_each(|_| std::hint::spin_loop());
        }
    });
    for &(i, b) in &items {
        let (begin, end, _) = records[i].1.blocks[b];
        println!("{}\t{}", records[i].0, end - begin);
    }
    println!("ready");
    std::io::stdout().flush().unwrap();

    let mut space = Space::default();
    // what each block has been coded to, once it has to be decoded
    let mut coded: Vec<Option<(Buffer<u8>, Vec<u32>)>> = items.iter().map(|_| None).collect();
    let mut back = Buffer::<u8>::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let (what, item) = line.split_once(' ').unwrap_or_else(|| stop("e or d and a number"));
        let item: usize = item.trim().parse().unwrap();
        let (i, b) = items[item];
        let r = &records[i].1;
        let (took, size);
        if what == "e" {
            let start = cycles();
            size = pack(r, b, None, &mut space);
            took = cycles() - start;
        } else {
            let (input, starts) = coded[item].get_or_insert_with(|| ready_to_decode(r, b, &mut space));
            size = input.len();
            let (begin, end, _) = r.blocks[b];
            back.resize(end - begin);
            let start = cycles();
            let good = unpack(r, input, starts, &mut back, &mut space);
            took = cycles() - start;
            if !good || back[..] != r.bytes[begin..end] {
                stop(&format!("block {item} does not come back"));
            }
        }
        println!("{took} {size}");
        std::io::stdout().flush().unwrap();
    }
}
/// The input of the decoder and, for a block that has only been sorted, where its lanes begin.
fn ready_to_decode(r: &Record, block: usize, s: &mut Space) -> (Buffer<u8>, Vec<u32>) {
    let (begin, end, _) = r.blocks[block];
    let n = end - begin;
    let mut input;
    let mut starts = Vec::new();
    if r.test == Test::Sorted {
        starts = vec![0; lanes_for(n)];
        input = Buffer::with_size(n);
        unsafe { bwt::forward(r.bytes.ptr().add(begin), n, input.mut_ptr(), &mut starts, &mut s.sort) };
    } else if r.test == Test::Samples {
        s.out.resize(samples::bound(n));
        let size = unsafe { samples::encode(r.bytes.ptr(), n, &r.shapes[0], s.out.mut_ptr(), &mut s.samples) };
        input = Buffer::copy_of(&s.out[..size]);
    } else {
        let size = pack(r, block, None, s);
        input = if size == n { Buffer::copy_of(&r.bytes[begin..end]) } else { Buffer::copy_of(&s.out[..size]) };
    }
    input.clear_slack();
    (input, starts)
}
/// Of a sorted block only the sort is undone: `runs` has the rest.
fn unpack(r: &Record, input: &Buffer<u8>, starts: &[u32], to: &mut Buffer<u8>, s: &mut Space) -> bool {
    let (from, size, n) = (input.ptr(), input.len(), to.len());
    if size == n && r.test != Test::Sorted {
        to.copy_from_slice(input);
        return true;
    }
    let to = to.mut_ptr();
    unsafe {
        match r.test {
            Test::Runs => runs::decode(from, size, to, n, &mut s.runs),
            Test::Sorted => bwt::inverse(from, n, starts, to, &mut s.sort),
            Test::Lz(..) => {
                s.copies.clear();
                lz::decode(from, size, to, n, 0, &mut s.copies, &mut false, &mut s.lz)
            }
            Test::Quick => quick::decode(from, size, to, n, &mut s.quick),
            Test::Samples => samples::decode(from, size, to, n, &r.shapes[0], Vintage::Latest, &mut s.samples),
        }
    }
}

fn main() {
    let start = Instant::now();
    let a = arguments();
    match env::args().nth(1).as_deref() {
        Some("sizes") => {
            sizes(&a);
            eprintln!("{:.1} s", start.elapsed().as_secs_f64());
        }
        Some("pick") if !a.to.is_empty() => pick(&a),
        Some("serve") if a.folders.len() == 1 => serve(&a),
        _ => stop("lab sizes|pick|serve FOLDER... , see lab.rs"),
    }
}
