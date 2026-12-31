//! How long the server takes with a large archive. Only by hand, and twice: the first time it makes the archive, 200 MB, and the second time it measures.
//!
//! ```text
//! FURL_LARGE=large.furl server-*.exe --ignored --nocapture large
//! ```
use furl_engine::archive::index::{Index, Item, LATEST_VERSION};
use furl_engine::archive::ledger::{Book, begin};
use furl_engine::base::pool::Pool;

use super::*;

const FILES: u64 = 1_000_000;
const VERSIONS: u64 = 1000;
/// In each version so many files have changed.
const CHANGED: u64 = 1000;
/// Bytes of a file, which makes 4 TB, and of a group.
const FILE: u64 = 4 << 20;
const GROUP: u64 = 256 << 20;
const BLOCKS: u64 = 80;

fn file(i: u64, start: u64, rng: &mut Rng) -> Item {
    let path = format!("Users/somebody/Documents/project {}/part {}/file {i}.dat", i / 5000, i / 100 % 50);
    let modified = 133_000_000_000_000_000 + rng.number() % (1 << 50);
    Item { path, size: FILE, modified, attributes: 0x20, checksum: rng.number(), start, ..Default::default() }
}
/// Nobody ever reads the payload, so it only has to be somewhere.
fn group(start: u64, at: u64) -> Group {
    let size = (GROUP / BLOCKS) as u32;
    let block = |i: u64| {
        let from = i * u64::from(size);
        let size = if i == BLOCKS - 1 { (GROUP - from) as u32 } else { size };
        let pieces = vec![Piece { offset: from, size, coded: size, ..Default::default() }];
        Block { codec: Codec::Sorted, lane: Lane::Text, at: 50 * i, size: 50, check: i as u32, pieces }
    };
    let blocks = (0..BLOCKS).map(block).collect();
    Group { start, held: start, raw_size: GROUP, at, size: 50 * BLOCKS, blocks, ..Default::default() }
}
struct Pen {
    file: io::File,
    pool: Pool,
    at: u64,
    serial: u64,
}
impl Pen {
    fn sheet(&mut self, plain: &[u8]) -> Sheet {
        let packed = furl_engine::archive::group::pack_in_parts(plain, &self.pool).unwrap_or_else(|_| panic!("pack"));
        self.file.write_at(self.at, &packed).unwrap();
        let (at, size, serial) = (self.at, packed.len() as u64, self.serial);
        (self.at, self.serial) = (at + size, serial + 1);
        Sheet { at, size, check: hash_leaf(&packed, 0), serial, plain: plain.len() as u64 }
    }
    fn groups(&mut self, from: u64, bytes: u64) -> Vec<Group> {
        let all: Vec<Group> =
            (0..bytes.div_ceil(GROUP)).map(|i| group(from + i * GROUP, self.at + i * 50 * BLOCKS)).collect();
        self.file.write_at(self.at, &vec![7; all.len() * 50 * BLOCKS as usize]).unwrap();
        self.at += all.len() as u64 * 50 * BLOCKS;
        all
    }
}
/// The next version: a list as the difference to the one before. `files`: which they are and where they begin, in the order of the list.
fn difference(files: &mut [(u64, u64)], stream: u64, rng: &mut Rng) -> Vec<u8> {
    // whatever has changed goes to the end of the list, so what is in front of it is still in order
    let mut gone: Vec<usize> = (0..CHANGED).map(|_| rng.below(FILES as usize)).collect();
    gone.sort_unstable();
    gone.dedup();
    let moved: Vec<(u64, u64)> = gone.iter().zip(0..).map(|(&k, i)| (files[k].0, stream + i * FILE)).collect();
    let mut w = ByteWriter::new();
    w.number(gone.len() as u64);
    let mut next = 0;
    for &k in &gone {
        w.number((k - next) as u64);
        next = k + 1;
    }
    write_files(&moved, rng, &mut w);
    let (mut to, mut gone) = (0, gone.into_iter().peekable());
    for from in 0..files.len() {
        if gone.next_if_eq(&from).is_none() {
            files[to] = files[from];
            to += 1;
        }
    }
    files[to..].copy_from_slice(&moved);
    w.into_data()
}
fn write_files(files: &[(u64, u64)], rng: &mut Rng, w: &mut ByteWriter) {
    let items: Vec<Item> = files.iter().map(|&(i, start)| file(i, start, rng)).collect();
    Index::write_items(&items, w);
}
fn all_files() -> Vec<(u64, u64)> {
    (0..FILES).map(|i| (i, i * FILE)).collect()
}
fn edition(number: u64, back: u32, items: Sheet) -> Edition {
    let about = Version {
        number: number as u32,
        created: 133_500_000_000_000_000 + 2 * number,
        files: FILES as u32,
        bytes: FILES * FILE,
        ..Default::default()
    };
    Edition { about, level: Level::Balanced, by: VERSION_NUMBER, proven: true, back, items }
}
fn write_groups(groups: &[Group]) -> Vec<u8> {
    let mut w = ByteWriter::new();
    Index::write_groups(groups, &mut w, LATEST_VERSION);
    w.into_data()
}

/// The most memory that this process has had so far.
fn most_memory() -> String {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};
        let mut m = PROCESS_MEMORY_COUNTERS::default();
        GetProcessMemoryInfo(GetCurrentProcess(), &mut m, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
        format!("{} MB of memory", m.PeakPagefileUsage >> 20)
    }
    #[cfg(not(windows))]
    String::new()
}

#[test]
#[ignore = "takes minutes, see above"]
fn a_thousand_versions_and_a_million_files() {
    let path = PathBuf::from(std::env::var_os("FURL_LARGE").expect("FURL_LARGE says where the archive is to be"));
    if !path.exists() {
        return make(&path);
    }
    // the first run has also made what somebody sends for one more version
    let sent = load(path.with_extension("sent"));
    let (page, data) = sent.split_first_chunk::<PAGE>().unwrap();
    let archive = path.with_file_name("one more.furl");
    fs::copy(&path, &archive).unwrap();
    let time = |what: &str, act: &mut dyn FnMut()| {
        let began = Instant::now();
        act();
        println!("{what}: {:.2?}, {}", began.elapsed(), most_memory());
    };
    println!("{} MB, {}", fs::metadata(&archive).unwrap().len() >> 20, most_memory());
    let mut kept = None;
    time("the server opens it", &mut || kept = Some(Kept::begin(&archive).unwrap_or_else(|e| panic!("begin: {e:?}"))));
    let mut kept = kept.unwrap();
    time("a new version arrives", &mut || kept.add(kept.end(), data).unwrap_or_else(|_| panic!("add")));
    time("the server checks it, and lets it count", &mut || {
        kept.commit(page).unwrap_or_else(|e| panic!("commit: {e:?}"));
    });
    drop(kept);
    let far = path.with_extension("far");
    time("a PC opens it", &mut || {
        mount(&far, Arc::new(Served::new(path.parent().unwrap(), "one more", Wants::ToRead).unwrap()));
        let a = good(open_with(&far, ""), "open through the server");
        assert!(a.entries().len() == FILES as usize && a.info().versions.len() == VERSIONS as usize + 1);
    });
    unmount(&far);
    fs::remove_file(pages_of(&archive)).unwrap();
    fs::remove_file(archive).unwrap();
}
fn make(path: &Path) {
    let rng = &mut Rng::from(5);
    let file = io::File::create(path, false).unwrap();
    let header = begin(&file, Header::default(), None).unwrap_or_else(|_| panic!("begin"));
    let mut pen = Pen { file, pool: Pool::new(6).unwrap_or_else(|_| panic!("threads")), at: FIRST_DATA, serial: 0 };
    let mut stream = FILES * FILE;
    let mut groups = pen.groups(0, stream);
    let mut files = all_files();
    let complete = |files: &[(u64, u64)], rng: &mut Rng| {
        let mut w = ByteWriter::new();
        w.number(0);
        write_files(files, rng, &mut w);
        w.into_data()
    };
    let mut versions = vec![edition(1, 0, pen.sheet(&complete(&files, rng)))];
    for number in 2..=VERSIONS {
        let is_complete = number % 32 == 1;
        groups.extend(pen.groups(stream, CHANGED * FILE));
        let mut list = difference(&mut files, stream, rng);
        if is_complete {
            list = complete(&files, rng);
        }
        stream = groups.last().unwrap().end();
        versions.push(edition(number, u32::from(!is_complete), pen.sheet(&list)));
        if number % 100 == 0 {
            println!("version {number}, {} MB", pen.at >> 20);
        }
    }
    let mut ledger = Ledger {
        count: VERSIONS,
        stream,
        held: stream,
        next_version: VERSIONS + 1,
        groups: vec![pen.sheet(&write_groups(&groups))],
        versions: vec![pen.sheet(&Book::write_versions(&versions))],
        program: VERSION_NUMBER,
        ..Default::default()
    };
    (ledger.end, ledger.next_serial) = (pen.at, pen.serial);
    let page_of = |ledger: &Ledger| ledger.page(&header.pack(), None).unwrap_or_else(|_| panic!("a page"));
    pen.file.write_at(ledger.place(), &page_of(&ledger)).unwrap();
    let end = pen.at;
    // One more version goes behind that. It comes off again, and whoever measures sends it.
    let new = pen.groups(stream, CHANGED * FILE);
    let list = difference(&mut files, stream, rng);
    let last = edition(VERSIONS + 1, 1, pen.sheet(&list));
    ledger.groups.push(pen.sheet(&write_groups(&new)));
    ledger.versions.push(pen.sheet(&Book::write_versions(&[last])));
    (ledger.count, ledger.next_version) = (ledger.count + 1, ledger.next_version + 1);
    ledger.stream = new.last().unwrap().end();
    (ledger.held, ledger.end, ledger.next_serial) = (ledger.stream, pen.at, pen.serial);
    let mut data = vec![0; (pen.at - end) as usize];
    assert_eq!(pen.file.read_at(end, &mut data).unwrap(), data.len());
    save(path.with_extension("sent"), [&page_of(&ledger)[..], &data].concat());
    pen.file.set_size(end).unwrap();
    pen.file.flush().unwrap();
    let unpacked: u64 = ledger.groups.iter().chain(&ledger.versions).map(|s| s.plain).sum();
    println!(
        "{} groups, {} MB, and {} MB on the sheets that have to be opened",
        groups.len(),
        end >> 20,
        unpacked >> 20
    );
}
