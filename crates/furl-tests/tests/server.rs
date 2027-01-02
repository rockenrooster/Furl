//! The server of Furl Backup, and what somebody can try who has taken over a PC: whatever he sends, all older versions come back as they were.
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use furl_backup::*;
use furl_engine::archive::container::{Container, HEADER_SIZE, Header};
use furl_engine::archive::decode::unpack_parts;
use furl_engine::archive::group::{IN_PARTS, most_in_parts, pack_small};
use furl_engine::archive::index::{Block, Codec, Group, Lane, Piece, Vintage};
use furl_engine::archive::io::{self, IN_USE};
use furl_engine::archive::ledger::{Edition, FIRST_DATA, LONGEST_CHAIN, Ledger, PAGE, Sheet};
use furl_engine::base::bytes::ByteWriter;
use furl_engine::base::hash::hash_leaf;
use furl_engine::base::memory;
use furl_engine::*;
use furl_tests::server::*;
use furl_tests::*;

#[path = "server/large.rs"]
mod large;
#[cfg(windows)]
#[path = "server/network.rs"]
mod network;

/// As soon as the other thread has got that far.
fn soon(mut is_so: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !is_so() {
        if began.elapsed() > Duration::from_secs(20) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Of a page in the file with all pages, with the time in front.
const RECORD: usize = 8 + PAGE;

fn keep(archive: &Path, folder: &Path) -> Stats {
    good(snapshot(archive, &inputs_in(folder), &at_level(Level::Fast), NO_PROGRESS, &never()), "a version")
}
/// The same on the server.
fn keep_there(server: &Path, name: &str, folder: &Path) -> Result<Stats> {
    let is_there = server.join(format!("{name}.furl")).exists();
    keep_on(Served::new(server, name, if is_there { Wants::ToAdd } else { Wants::ANewOne })?, server, name, folder)
}
fn keep_on(served: Served, server: &Path, name: &str, folder: &Path) -> Result<Stats> {
    // nothing is there, and nobody else calls it like that at the same time
    let path = server.join(format!("over there/{name}.furl"));
    mount(&path, Arc::new(served));
    let r = snapshot(&path, &inputs_in(folder), &at_level(Level::Fast), NO_PROGRESS, &never());
    unmount(&path);
    r
}
/// A connection as Furl makes it. The server at the other end goes with it.
fn connect(server: &Path) -> Link {
    let (here, there) = line();
    serve_at(there, server);
    good(Link::new(here), "connect")
}
fn open_strictly(archive: &Path) -> Container {
    Container::open(archive, "", &never()).unwrap_or_else(|e| panic!("open {}: {e:?}", archive.display()))
}
fn open_strictly_in(s: &Scratch, bytes: &[u8]) -> Container {
    let path = s.join("to look at.furl");
    save(&path, bytes);
    open_strictly(&path)
}
fn numbers_in(archive: &Path) -> Vec<u32> {
    good(open_with(archive, ""), "open").info().versions.iter().map(|v| v.number).collect()
}
type Versions = BTreeMap<u32, Files>;
/// All versions of an archive as they come out of it, byte by byte.
fn versions_of(s: &Scratch, archive: &Path) -> Versions {
    let of = |number| {
        let (a, to) = (good(open_version(archive, "", number, &never()), "open a version"), s.fresh());
        good(a.check(), "test a version");
        assert!(good(a.extract_all(&to), "extract a version").skipped.is_empty());
        let files = files_in(&to);
        remove_all(&to).unwrap();
        (number, files)
    };
    numbers_in(archive).into_iter().map(of).collect()
}

/// An archive as the server has it, and the same with one more version, as Furl makes it. `gone`: versions that were deleted before that.
struct Base {
    folder: PathBuf,
    before: PathBuf,
    after: PathBuf,
}
fn base(s: &Scratch, name: &str, count: usize, gone: &[u32]) -> Base {
    let (mut c, folder) = (Content::new(name), s.join(format!("{name}/in")));
    let [before, after] = ["before", "after"].map(|x| s.join(format!("{name}/{x}.furl")));
    some_files(&folder, &mut c, 8, 60_000);
    save(folder.join("all.txt"), c.make(Kind::Text, 300_000));
    for i in 1..=count {
        keep(&before, &folder);
        let mut data = load(folder.join("all.txt"));
        data.splice(1000 * i..1000 * i, c.make(Kind::Random, 5000));
        save(folder.join("all.txt"), data);
        save(folder.join(format!("new {i}.txt")), c.make(Kind::Text, 20_000 + i));
    }
    if !gone.is_empty() {
        good(forget(&before, gone, &at_level(Level::Fast), NO_PROGRESS, &never()), "forget");
    }
    fs::copy(&before, &after).unwrap();
    keep(&after, &folder);
    Base { folder, before, after }
}

/// Sends all of it as somebody would who does not care what the server says. Returns that.
fn send(server: &Path, name: &str, parcel: &Parcel, page: &[u8]) -> std::result::Result<(), String> {
    let mut rogue = Rogue::new(server);
    assert_eq!(rogue.try_to(Ask::Begin, name.as_bytes())?, parcel.from.to_le_bytes());
    rogue.add(parcel.from, &parcel.data)?;
    let done = rogue.try_to(Ask::Commit, page).map(|end| assert_eq!(end, parcel.ledger.end.to_le_bytes()));
    if done.is_err() {
        // and it does not go on from there
        let more = [&parcel.ledger.end.to_le_bytes()[..], b"more"].concat();
        assert!(rogue.try_to(Ask::Add, &more).is_err_and(|e| e.contains("Nobody has asked")));
    }
    done
}

const NOT_A_PAGE: &str = "its page isn't one that Furl writes";
const NOT_THE_NEXT: &str = "it isn't the next one";
const VERSIONS_DONT_GO_ON: &str = "the numbers of versions don't go on";
const ENDS_ELSEWHERE: &str = "it doesn't end where the data ends that was sent";
const GOES_BACK: &str = "it goes back behind earlier versions";
const NO_MEMORY: &str = "The backup server doesn't have enough memory to check the new version.";
const UNREADABLE: &str = "it can't be read";
const OVERLAPS: &str = "something in it lies where something else is";
const NO_VERSIONS: &str = "it has no versions";
const OTHER_VERSIONS: &str = "an earlier version is missing or different";
const WRONG_NUMBER: &str = "the new version has the wrong number";
const OTHER_CONTENTS: &str = "contents of earlier versions are missing or different";
const TAKES_PLACES: &str = "it uses places that belong to earlier versions";
const NOT_SENT: &str = "something new in it lies in front of the data that was sent";
const SHEETS_DONT_GO_ON: &str = "the numbers of its sheets don't go on";

/// A server with this archive, to which somebody sends one parcel after the other that he has spoiled.
struct Victim {
    server: PathBuf,
    archive: PathBuf,
    was: Vec<u8>,
    versions: Vec<Edition>,
    honest: Forged,
}
impl Victim {
    fn new(s: &Scratch, b: &Base) -> Self {
        let server = s.fresh();
        Self {
            archive: server.join("Documents.furl"),
            server,
            was: load(&b.before),
            versions: open_strictly(&b.before).book.unwrap().versions,
            honest: Forged::new(&b.before, &b.after),
        }
    }
    /// As if the power had failed at the worst moment: all data has come to the disk, but only a part of the page. The whole page stands beside the archive, where the server takes it from. Returns what it says when the PC comes again.
    fn after_a_power_failure(&self, parcel: &Parcel, page: &[u8]) -> std::result::Result<u64, String> {
        let place = self.honest.put_together().ledger.place() as usize;
        let mut torn = [&self.was[..], &parcel.data].concat();
        torn[place..][..PAGE].copy_from_slice(page);
        torn[place + PAGE - 1] ^= 1;
        save(&self.archive, &torn);
        save(pages_of(&self.archive), [&[0; 8], page].concat());
        let mut rogue = Rogue::new(&self.server);
        let r = rogue.try_to(Ask::Begin, b"Documents").map(|end| u64::from_le_bytes(end.try_into().unwrap()));
        _ = rogue.hang_up();
        fs::remove_file(pages_of(&self.archive)).unwrap();
        assert!(r.is_ok() || load(&self.archive) == torn, "the server doesn't take it, but it has changed something");
        r
    }
    /// `because`: why it has to be refused. If it was another reason, nobody would notice that the rule is missing that this is about. Afterwards the archive is what it was, to the last byte.
    fn refuses(&self, what: &str, because: &str, forge: &dyn Fn(&mut Forged), spoil: &dyn Fn(&mut Parcel)) {
        let mut forged = self.honest.copy();
        forge(&mut forged);
        let mut parcel = forged.put_together();
        spoil(&mut parcel);
        self.refuses_page(what, because, &parcel, &parcel.page());
    }
    fn refuses_page(&self, what: &str, because: &str, parcel: &Parcel, page: &[u8]) {
        save(&self.archive, &self.was);
        let said = send(&self.server, "Documents", parcel, page).expect_err(what);
        assert!(said.contains(because) && said.contains("All earlier versions are unchanged."), "{what}: {said}");
        assert!(load(&self.archive) == self.was, "{what}: the archive is not what it was");
        assert!(!pages_of(&self.archive).exists(), "{what}: this page never counted");
        // So the server can never take it from there. But even then it would not count.
        match self.after_a_power_failure(parcel, page) {
            Err(said) => {
                assert!(said.contains(if because == NO_MEMORY { NO_MEMORY } else { "damaged" }), "{what}: {said}")
            }
            // it claims to be older than what counts, so it is none that the server had begun to write
            Ok(end) => {
                let now = open_strictly(&self.archive).book.unwrap();
                assert!(end >= self.was.len() as u64 && now.lost.is_none() && now.versions == self.versions, "{what}");
            }
        }
    }
}
fn as_it_is(_: &mut Forged) {}
fn as_forged(_: &mut Parcel) {}
/// A group with bytes that lie somewhere as they are.
fn stored(start: u64, held: u64, at: u64, size: u32) -> Group {
    let pieces = vec![Piece { size, coded: size, ..Default::default() }];
    let blocks = vec![Block { codec: Codec::Stored, lane: Lane::Stored, size, pieces, ..Default::default() }];
    Group { start, held, raw_size: size.into(), at, size: size.into(), blocks, ..Default::default() }
}

/// Everything that somebody can do to a new version who has all of Furl: every checksum is right, and only what is named here is not.
#[test]
fn what_a_hacked_pc_sends() {
    let s = Scratch::new("hacked");
    let b = base(&s, "usual", 5, &[]);
    let v = Victim::new(&s, &b);
    let old_end = v.honest.from;
    let c = open_strictly(&b.before);
    let old_groups = c.index.groups.len();
    // in front of the end, and nothing needs it any more: sheets that were written once more since
    let used = c.book.as_ref().unwrap().used(&c.index.groups, false);
    let gaps = used.windows(2).map(|x| (x[0].1, x[1].0 - x[0].1));
    let gap = gaps.max_by_key(|x| x.1).filter(|x| x.1 >= 60).expect("there is no such place").0;
    drop(c);

    // versions
    let refuses = |what, because, forge: &dyn Fn(&mut Forged)| v.refuses(what, because, forge, &as_forged);
    refuses("the first version is gone", OTHER_VERSIONS, &|f| {
        f.versions.remove(0);
        f.versions[0].back = 0;
    });
    refuses("one in the middle is gone", OTHER_VERSIONS, &|f| {
        f.versions.remove(2);
        f.versions[2].back = 0;
    });
    refuses("the last one is gone", OTHER_VERSIONS, &|f| {
        f.versions.remove(4);
        f.versions[4].back = 1;
    });
    refuses("all of them are gone", OTHER_VERSIONS, &|f| {
        f.versions.drain(..5);
        f.versions[0].back = 0;
    });
    refuses("nothing is new", OTHER_VERSIONS, &|f| _ = f.versions.pop());
    refuses("nothing is left", NO_VERSIONS, &|f| f.versions.clear());
    refuses("another comment", OTHER_VERSIONS, &|f| f.versions[1].about.comment = "mine".into());
    refuses("another date", OTHER_VERSIONS, &|f| f.versions[1].about.created -= 2);
    refuses("another number of files", OTHER_VERSIONS, &|f| f.versions[1].about.files += 1);
    refuses("another number of folders", OTHER_VERSIONS, &|f| f.versions[1].about.folders += 1);
    refuses("another size", OTHER_VERSIONS, &|f| f.versions[1].about.bytes += 1);
    refuses("another one of what was read", OTHER_VERSIONS, &|f| f.versions[1].about.read += 1);
    refuses("another one of what was added", OTHER_VERSIONS, &|f| f.versions[1].about.added += 1);
    refuses("something was left out", OTHER_VERSIONS, &|f| f.versions[1].about.left_out += 1);
    refuses("another level", OTHER_VERSIONS, &|f| f.versions[1].level = Level::Maximum);
    refuses("another Furl has made it", OTHER_VERSIONS, &|f| f.versions[1].by += 1);
    refuses("it is not proven", OTHER_VERSIONS, &|f| f.versions[1].proven ^= true);
    refuses("a list that builds on another one", OTHER_VERSIONS, &|f| f.versions[4].back ^= 3);
    refuses("a list with another checksum", OTHER_VERSIONS, &|f| f.versions[2].items.check ^= 1);
    refuses("the list of another version", OTHER_VERSIONS, &|f| {
        // nothing lies twice, so the other one has to go somewhere as well
        let one = f.versions[1].items;
        f.versions[1].items = std::mem::replace(&mut f.versions[2].items, one);
    });
    refuses("a list that somebody has sent now", OTHER_VERSIONS, &|f| {
        // the files of the new version, for example, which ransomware has encrypted
        let at = f.from + f.payload.len() as u64;
        f.payload.extend([0; 40]);
        f.versions[2].items = Sheet { at, size: 40, ..f.versions[2].items };
    });
    refuses("a number that comes twice", UNREADABLE, &|f| f.versions[5].about.number = 5);

    // contents
    refuses("old contents lie in what was sent", OTHER_CONTENTS, &|f| {
        let at = f.from + f.payload.len() as u64;
        f.payload.resize(f.payload.len() + f.groups[0].size as usize, b'!');
        f.groups[0].at = at;
    });
    refuses("a part of them lies there", OTHER_CONTENTS, &|f| {
        let at = f.from + f.payload.len() as u64;
        f.payload.resize(f.payload.len() + f.groups[0].size as usize - 10, b'!');
        f.groups[0].cuts = vec![(10, at)];
    });
    refuses("they have another checksum", OTHER_CONTENTS, &|f| f.groups[0].blocks[0].check ^= 1);
    refuses("they were made in another way", OTHER_CONTENTS, &|f| f.groups[0].vintage = Vintage::Second);
    refuses("the last old group is gone", OTHER_CONTENTS, &|f| {
        // so are the new ones, which may need something of it, and everything that had files in there
        f.groups.truncate(old_groups - 1);
        f.list = Some(vec![0, 0, 0]);
        f.versions[5].back = 0;
    });
    refuses("two groups have changed places", UNREADABLE, &|f| f.groups.swap(0, 1));
    refuses("something new lies in the old data", NOT_SENT, &|f| {
        f.groups.push(stored(f.ends[0], f.ends[1], gap, 50));
        f.ends = f.ends.map(|x| x + 50);
    });
    refuses("something new is what an old version has", UNREADABLE, &|f| {
        f.groups.push(stored(f.ends[0], f.ends[1], f.groups[0].at, 5));
        f.ends = f.ends.map(|x| x + 5);
    });

    // the new version itself
    refuses("the files of an old version", UNREADABLE, &|f| {
        // that sheet belongs to the old one, and nothing lies twice
        f.list = None;
        f.versions[5].items = f.versions[4].items;
    });
    refuses("files that lie in the old data", NOT_SENT, &|f| {
        f.list = None;
        f.versions[5].items = Sheet { at: gap, size: 50, ..f.versions[4].items };
    });
    let claims = |plain: u64| {
        move |f: &mut Forged| {
            let (list, at) = (pack_small(f.list.as_ref().unwrap()), f.from + f.payload.len() as u64);
            let (size, check, serial) = (list.len() as u64, hash_leaf(&list, 0), f.next_serial());
            f.versions[5].items = Sheet { at, size, check, serial, plain };
            f.payload.extend(list);
            f.list = None;
        }
    };
    v.refuses("a list that claims to be large", NO_MEMORY, &claims(1 << 50), &|p| p.ledger.next_serial += 1);
    refuses("a list that makes no sense", UNREADABLE, &|f| f.list = Some(b"nonsense".into()));
    refuses("no list at all", UNREADABLE, &|f| f.list = Some(Vec::new()));
    refuses("a list that builds on nothing", UNREADABLE, &|f| f.versions[5].back = 0);

    // the numbers on the page
    let refuses = |what, because, spoil: &dyn Fn(&mut Parcel)| v.refuses(what, because, &as_it_is, spoil);
    refuses("the same count", NOT_THE_NEXT, &|p| p.ledger.count -= 1);
    refuses("one is left out", NOT_THE_NEXT, &|p| p.ledger.count += 1);
    refuses("the last count that there is", NOT_THE_NEXT, &|p| p.ledger.count = u64::MAX);
    refuses("the first one", NOT_THE_NEXT, &|p| p.ledger.count = 1);
    refuses("one more version than there is", VERSIONS_DONT_GO_ON, &|p| p.ledger.next_version += 1);
    refuses("no more versions after that", VERSIONS_DONT_GO_ON, &|p| p.ledger.next_version = u32::MAX.into());
    refuses("the new one does not count", VERSIONS_DONT_GO_ON, &|p| p.ledger.next_version -= 1);
    refuses("it ends too early", ENDS_ELSEWHERE, &|p| p.ledger.end -= 1);
    refuses("it ends too late", ENDS_ELSEWHERE, &|p| p.ledger.end += 1);
    refuses("it ends where it has ended", ENDS_ELSEWHERE, &|p| p.ledger.end = old_end);
    refuses("no more sheets after that", SHEETS_DONT_GO_ON, &|p| p.ledger.next_serial = u64::MAX);
    refuses("one more sheet than there is", SHEETS_DONT_GO_ON, &|p| p.ledger.next_serial += 1);
    refuses("a sheet that does not count", SHEETS_DONT_GO_ON, &|p| p.ledger.next_serial -= 1);
    refuses("two sheets with one number", SHEETS_DONT_GO_ON, &|p| p.ledger.prints[0].serial += 1);
    refuses("a sheet with an old number", SHEETS_DONT_GO_ON, &|p| p.ledger.prints[0].serial = 0);

    // sheets that lie
    refuses("a sheet that claims to be large", NO_MEMORY, &|p| p.ledger.versions[0].plain = 1 << 50);
    refuses("two that are too large together", NO_MEMORY, &|p| {
        (p.ledger.prints[0].plain, p.ledger.groups[0].plain) = (u64::MAX, u64::MAX);
    });
    // these are there twice, and take many times as much memory as on their sheet
    refuses("groups that would be too large", NO_MEMORY, &|p| p.ledger.groups[0].plain = memory::available() / 16);
    refuses("one that would be large", NO_MEMORY, &|p| {
        // Somebody says so before anybody asks for the memory. That goes for what stands on the page, and a sheet cannot claim to have more on it than that.
        let packed = 64 << 20;
        let claim = most_in_parts(packed) as u64;
        assert!(claim > memory::available() / 8, "this PC has too much memory for this test");
        let mut w = ByteWriter::new();
        w.byte(IN_PARTS.into());
        w.number(claim);
        let mut sheet = w.into_data();
        sheet.resize(packed, 0);
        let at = p.from + p.data.len() as u64;
        p.ledger.versions[0] =
            Sheet { at, size: packed as u64, check: hash_leaf(&sheet, 0), plain: claim, ..p.ledger.versions[0] };
        p.data.extend(sheet);
        p.ledger.end += packed as u64;
    });
    // everything on it is right, but that is more than the page says, and nobody has looked whether there is room for it
    let with_more_than_it_says = |more: u64| {
        move |p: &mut Parcel| {
            let old = p.ledger.versions[0];
            let packed = &p.data[(old.at - p.from) as usize..][..old.size as usize];
            let plain = unpack_parts(packed).unwrap_or_else(|_| panic!("a sheet"));
            let mut w = ByteWriter::new();
            w.byte(IN_PARTS.into());
            w.number(plain.len() as u64);
            w.sized(&pack_small(&plain));
            let (sheet, at) = (w.into_data(), p.from + p.data.len() as u64);
            let (size, check, plain) = (sheet.len() as u64, hash_leaf(&sheet, 0), plain.len() as u64 - more);
            p.ledger.versions[0] = Sheet { at, size, check, plain, ..old };
            p.data.extend(sheet);
            p.ledger.end += size;
        }
    };
    refuses("one with a byte more than its page says", UNREADABLE, &with_more_than_it_says(1));
    refuses("versions with a wrong checksum", UNREADABLE, &|p| p.ledger.versions[0].check ^= 1);
    refuses("groups with a wrong checksum", UNREADABLE, &|p| p.ledger.groups[0].check ^= 1);
    refuses("fingerprints with a wrong checksum", UNREADABLE, &|p| p.ledger.prints[0].check ^= 1);
    refuses("others with a wrong checksum", UNREADABLE, &|p| p.ledger.scattered[0].check ^= 1);
    refuses("a sheet that lies behind the end", UNREADABLE, &|p| p.ledger.groups[0].at = p.ledger.end);
    refuses("a sheet that is the header", UNREADABLE, &|p| p.ledger.prints[0].at = 0);
    refuses("a sheet that is an old one's place", NOT_SENT, &|p| {
        (p.ledger.prints[0].at, p.ledger.prints[0].size) = (gap, 50);
    });
    refuses("fingerprints lie on something else", UNREADABLE, &|p| p.ledger.prints[0].at = p.ledger.groups[0].at);
    refuses("others lie on something else", OVERLAPS, &|p| p.ledger.scattered[0].at = p.ledger.groups[0].at);
    refuses("others lie nowhere", OVERLAPS, &|p| p.ledger.scattered[0].at = 1 << 50);

    // and what stands on the page besides
    let parcel = v.honest.put_together();
    let with = |what: &str, change: &dyn Fn(&mut [u8; PAGE])| {
        v.refuses_page(what, NOT_A_PAGE, &parcel, &parcel.page_with(change));
    };
    let copy = PAGE - HEADER_SIZE;
    let header = |change: &dyn Fn(&mut Header)| {
        let mut h = Header::unpack(&parcel.header, &b.before).unwrap_or_else(|_| panic!("a header"));
        change(&mut h);
        h.pack()
    };
    with("something in the empty part", &|p| p[copy - 1] = 1);
    with("a size that is too large", &|p| p[16..20].copy_from_slice(&4000u32.to_le_bytes()));
    with("a size of nothing", &|p| p[16..20].fill(0));
    with("no copy of the header", &|p| p[copy..].fill(0));
    for (what, other) in [
        ("a header with a password", header(&|h| h.encrypted = true)),
        ("a header of an older version", header(&|h| h.version = 4)),
        ("a header of a newer version", {
            let mut h = parcel.header;
            h[7] = 6;
            let check = hash_leaf(&h[..56], 0);
            h[56..].copy_from_slice(&check.to_le_bytes());
            h
        }),
        ("a header with another salt", header(&|h| h.salt[3] = 1)),
        ("a header with other rounds", header(&|h| h.rounds += 1)),
        ("a header with a wrong checksum", {
            let mut h = parcel.header;
            h[60] ^= 1;
            h
        }),
    ] {
        with(what, &|p| p[copy..].copy_from_slice(&other));
    }
    let mut torn = parcel.page();
    torn[2000] ^= 1;
    v.refuses_page("a page that arrives with a mistake", NOT_A_PAGE, &parcel, &torn);
    v.refuses_page("zeros", NOT_A_PAGE, &parcel, &[0; PAGE]);
    v.refuses_page("the page that is there", NOT_THE_NEXT, &parcel, &v.was[2 * PAGE..3 * PAGE]);
    let nothing = Ledger::new().page(&parcel.header, None).unwrap_or_else(|_| panic!("a page"));
    v.refuses_page("a page that says that there is nothing", NOT_THE_NEXT, &parcel, &nothing);

    let mut parcel = v.honest.put_together();
    with_more_than_it_says(0)(&mut parcel);
    save(&v.archive, &v.was);
    assert_eq!(send(&v.server, "Documents", &parcel, &parcel.page()), Ok(()), "as much as it says");

    // All of it is only refused for what is named, as the same without that is taken. So is a page of another Furl, and fingerprints are nobody's business but the PC's.
    let versions = versions_of(&s, &b.before);
    for (what, forge, by) in [
        ("as it is", &as_it_is as &dyn Fn(&mut Forged), VERSION_NUMBER),
        ("by another Furl", &as_it_is, 0x09_08_07),
        ("fingerprints that make no sense", &|f| f.prints = [b"nonsense".into(), b"nonsense".into()], VERSION_NUMBER),
    ] {
        save(&v.archive, &v.was);
        _ = fs::remove_file(pages_of(&v.archive));
        let mut forged = v.honest.copy();
        forge(&mut forged);
        let mut parcel = forged.put_together();
        parcel.header = header(&|h| h.program = by);
        // what the server takes, it also takes from there
        assert_eq!(v.after_a_power_failure(&parcel, &parcel.page()), Ok(parcel.ledger.end), "{what}");
        assert_eq!(numbers_in(&v.archive), [1, 2, 3, 4, 5, 6], "{what}");
        save(&v.archive, &v.was);
        assert_eq!(send(&v.server, "Documents", &parcel, &parcel.page()), Ok(()), "{what}");
        assert_eq!(load(pages_of(&v.archive))[8..], parcel.page(), "{what}");
        let now = versions_of(&s, &v.archive);
        assert!(now.len() == 6 && versions.iter().all(|(n, files)| now[n] == *files), "{what}");
        assert!(now[&6] == files_in(&b.folder), "{what}");
        // and Furl goes on from there
        good(keep_there(&v.server, "Documents", &b.folder), what);
        assert!(versions_of(&s, &v.archive).iter().take(6).eq(&now), "{what}");
    }
}

/// A PC that adds a little more each time until nobody can open its archive any more, for want of memory: what is there already counts as well.
#[test]
fn an_archive_that_would_take_too_much_memory() {
    let s = Scratch::new("too-much");
    let b = base(&s, "too-much", 2, &[]);
    let v = Victim::new(&s, &b);
    let some = || memory::available() / 40;
    let mut first = v.honest.put_together();
    first.ledger.groups[0].plain = some();
    save(&v.archive, &v.was);
    assert_eq!(send(&v.server, "Documents", &first, &first.page()), Ok(()), "that is not too much yet");
    let [before, after] = ["now", "next"].map(|x| s.join(format!("too-much/{x}.furl")));
    fs::copy(&v.archive, &before).unwrap();
    fs::copy(&v.archive, &after).unwrap();
    keep(&after, &b.folder);
    let v = Victim::new(&s, &Base { folder: b.folder, before, after });
    v.refuses("as much once more", NO_MEMORY, &as_it_is, &|p| {
        p.ledger.groups[0].plain = some();
        p.ledger.groups.insert(0, first.ledger.groups[0]);
    });
    let parcel = v.honest.put_together();
    save(&v.archive, &v.was);
    assert_eq!(
        send(&v.server, "Documents", &parcel, &parcel.page()),
        Ok(()),
        "without the first one it is not too much"
    );
}

/// Whoever has taken over a PC can hang up whenever he likes, also in the middle of a page that the server would refuse, or before he has heard that. The server writes nothing of a page before all of it has come and the check is over. So nothing is
/// there that it could take for a page of its own after a power failure.
#[test]
fn hanging_up_at_the_right_moment() {
    let s = Scratch::new("hangs-up");
    let b = base(&s, "hangs-up", 2, &[]);
    let v = Victim::new(&s, &b);
    let mut forged = v.honest.copy();
    forged.versions.remove(0);
    forged.versions[0].back = 0;
    for (parcel, is_honest) in [(forged.put_together(), false), (v.honest.put_together(), true)] {
        let message = |ask: Ask, body: &[u8]| [&[ask as u8][..], &(body.len() as u32).to_le_bytes(), body].concat();
        let add = message(Ask::Add, &[&parcel.from.to_le_bytes()[..], &parcel.data].concat());
        let commit = message(Ask::Commit, &parcel.page());
        let (all, page) = (add.len(), commit.len());
        for (data, some) in [
            (0, 0),
            (3, 0),
            (HEAD + 8, 0),
            (all / 2, 0),
            (all - 1, 0),
            (all, 0),
            (all, 1),
            (all, HEAD),
            (all, HEAD + 1),
            (all, HEAD + PAGE / 2),
            (all, page - 1),
            (all, page),
        ] {
            let what = format!("honest: {is_honest}, {data} of {all} bytes, {some} of the page");
            save(&v.archive, &v.was);
            let mut rogue = Rogue::new(&v.server);
            rogue.try_to(Ask::Begin, b"Documents").unwrap();
            rogue.send(&add[..data]).unwrap();
            if data == all {
                assert_eq!(rogue.hear().unwrap().0, Said::Done as u8, "{what}");
            }
            rogue.send(&commit[..some]).unwrap();
            _ = rogue.hang_up();
            // it counts if all of it has come and is right, also if nobody has waited for the answer
            let counts = is_honest && some == page;
            assert_eq!(load(&v.archive) == v.was, !counts, "{what}");
            assert_eq!(pages_of(&v.archive).exists(), counts, "{what}");
            assert_eq!(numbers_in(&v.archive).len(), 2 + usize::from(counts), "{what}");
        }
    }
}

/// The newest versions were deleted on the server. Nobody brings them back, or gives their numbers and places to something else.
#[test]
fn what_comes_after_versions_that_have_gone() {
    let s = Scratch::new("newest-gone");
    let b = base(&s, "gone", 5, &[4, 5]);
    let v = Victim::new(&s, &b);
    assert_eq!(numbers_in(&b.after), [1, 2, 3, 6]);
    let refuses = |what, because, forge: &dyn Fn(&mut Forged)| v.refuses(what, because, forge, &as_forged);
    refuses("the number of one that has gone", WRONG_NUMBER, &|f| f.versions[3].about.number = 5);
    refuses("two at once", OTHER_VERSIONS, &|f| {
        let more = f.versions[3].clone();
        f.versions[3].about.number = 5;
        f.versions[3].items = Sheet { at: f.from + f.payload.len() as u64, size: 40, ..more.items };
        f.payload.extend([0; 40]);
        f.versions.push(more);
    });
    let last = open_strictly(&b.before).index.groups.last().map(|g| (g.end(), g.held_end())).unwrap();
    let honest = &v.honest;
    let new = honest.groups.iter().position(|g| g.start >= last.0).unwrap();
    assert!(honest.groups[new].start > last.0 && honest.groups[new].held > last.1, "nothing has gone at the end");
    refuses("the places of what has gone", TAKES_PLACES, &|f| {
        // the new version has nothing but this
        f.groups.truncate(new);
        f.groups.push(stored(last.0, last.1, f.from, 50));
        f.list = Some(vec![0, 0, 0]);
        f.versions[3].back = 0;
    });
    let ends = honest.ends;
    for (what, start, held) in
        [("only in the stream", last.0, ends[1]), ("only among what groups have", ends[0], last.1)]
    {
        refuses(what, TAKES_PLACES, &|f| {
            f.groups.truncate(new);
            f.groups.push(stored(start, held, f.from, 50));
            f.ends = ends.map(|x| x + 50);
            f.list = Some(vec![0, 0, 0]);
            f.versions[3].back = 0;
        });
    }
    refuses("the stream ends earlier", GOES_BACK, &|f| {
        f.groups.truncate(new);
        f.list = Some(vec![0, 0, 0]);
        f.versions[3].back = 0;
        f.ends[0] = last.0;
    });
    refuses("what groups have ends earlier", GOES_BACK, &|f| {
        f.groups.truncate(new);
        f.list = Some(vec![0, 0, 0]);
        f.versions[3].back = 0;
        f.ends[1] = last.1;
    });
    let parcel = honest.put_together();
    save(&v.archive, &v.was);
    assert_eq!(send(&v.server, "Documents", &parcel, &parcel.page()), Ok(()));
    let (before, now) = (versions_of(&s, &b.before), versions_of(&s, &v.archive));
    assert!(now.keys().eq(&[1, 2, 3, 6]) && before.iter().all(|(n, files)| now[n] == *files));
}

/// Whoever wants a version reads its list and all those that it builds on. Furl begins with a complete one again after so many, and somebody else could make the server read thousands of them each time.
#[test]
fn lists_that_build_on_each_other() {
    let s = Scratch::new("chain");
    let (folder, before, after) = (s.join("in"), s.join("before.furl"), s.join("after.furl"));
    some_files(&folder, &mut Content::new("chain"), 5, 10_000);
    (0..LONGEST_CHAIN).for_each(|_| _ = keep(&before, &folder));
    fs::copy(&before, &after).unwrap();
    keep(&after, &folder);
    let v = Victim::new(&s, &Base { folder, before, after });
    let last = LONGEST_CHAIN as usize;
    let backs: Vec<u32> = v.honest.versions.iter().map(|v| v.back).collect();
    assert!(backs[1..last].iter().all(|back| *back != 0) && backs[last] == 0, "{backs:?}");
    v.refuses(
        "one more",
        "its list of files builds on too many others",
        &|f| {
            f.versions[last].back = 1;
            f.list = Some(vec![0, 0, 0]);
        },
        &as_forged,
    );
    let parcel = v.honest.put_together();
    save(&v.archive, &v.was);
    assert_eq!(send(&v.server, "Documents", &parcel, &parcel.page()), Ok(()));
}

/// The first version of an archive goes through the same rules.
#[test]
fn a_first_version_that_is_forged() {
    let s = Scratch::new("first-forged");
    let (folder, server, after) = (s.join("in"), s.join("server"), s.join("after.furl"));
    some_files(&folder, &mut Content::new("first-forged"), 8, 60_000);
    fs::create_dir_all(&server).unwrap();
    // the server makes the beginning
    let mut rogue = Rogue::new(&server);
    assert_eq!(rogue.try_to(Ask::New, b"New"), Ok(FIRST_DATA.to_le_bytes().to_vec()));
    rogue.hang_up().unwrap_err();
    let archive = server.join("New.furl");
    let was = load(&archive);
    assert_eq!(was.len(), FIRST_DATA as usize);
    assert_eq!(open_with(&archive, "").err().unwrap().detail, NO_VERSION_YET);
    keep(&after, &folder);
    let honest = Forged::new_first(&after);
    let refuses = |what: &str, because: &str, forge: &dyn Fn(&mut Forged), spoil: &dyn Fn(&mut Parcel)| {
        let mut forged = honest.copy();
        forge(&mut forged);
        let mut parcel = forged.put_together();
        spoil(&mut parcel);
        let said = send(&server, "New", &parcel, &parcel.page()).expect_err(what);
        assert!(said.contains(because), "{what}: {said}");
        assert!(load(&archive) == was && !pages_of(&archive).exists(), "{what}");
    };
    refuses("no version", NO_VERSIONS, &|f| f.versions.clear(), &as_forged);
    refuses("number 2", UNREADABLE, &|f| f.versions[0].about.number = 2, &as_forged);
    refuses("number 0", UNREADABLE, &|f| f.versions[0].about.number = 0, &as_forged);
    refuses("count 2", NOT_THE_NEXT, &as_it_is, &|p| p.ledger.count = 2);
    refuses("count 0", NOT_A_PAGE, &as_it_is, &|p| p.ledger.count = 0);
    refuses("nothing was sent", ENDS_ELSEWHERE, &as_it_is, &|p| p.ledger.end = FIRST_DATA);
    let parcel = honest.put_together();
    assert_eq!(send(&server, "New", &parcel, &parcel.page()), Ok(()));
    assert!(versions_of(&s, &archive)[&1] == files_in(&folder));
}

/// Cases that have nothing to do with each other.
fn side_by_side<T: Sync>(cases: &[T], look: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    let work = || {
        while let Some(case) = cases.get(next.fetch_add(1, Relaxed)) {
            look(case);
        }
    };
    std::thread::scope(|s| (0..6).for_each(|_| _ = s.spawn(work)));
}

/// Requests that make no sense, that nobody may make, or that come at the wrong time. None of them changes anything, and whoever says what cannot be understood is not listened to any more.
#[test]
fn what_else_somebody_can_say() {
    let s = Scratch::new("requests");
    let b = base(&s, "requests", 3, &[]);
    let root = s.join("root");
    let (mine, theirs) = (root.join("mine"), root.join("theirs"));
    for folder in [&mine, &theirs] {
        save(folder.join("Documents.furl"), load(&b.before));
    }
    save(theirs.join("Secret.furl"), load(&b.before));
    save(root.join("outside.furl"), load(&b.before));
    save(mine.join("notes.txt"), "nothing for the network");
    let was = files_in(&root);
    let size = load(&b.before).len() as u64;
    let nothing_happens = |rogue: Rogue, what: &str| {
        _ = rogue.hang_up();
        let now = files_in(&root);
        assert!(now == was, "{what}: {:?} instead of {:?}", now.keys(), was.keys());
    };

    // what is no request, or more than one can be
    for kind in (0..=255).filter(|kind| Ask::of(*kind).is_none()) {
        let mut rogue = Rogue::new(&mine);
        assert!(rogue.say(kind, b"").is_err(), "{kind}");
        nothing_happens(rogue, "no request");
    }
    for ask in Ask::ALL {
        for more in [1, 1000, u32::MAX as usize - ask.most()] {
            let mut rogue = Rogue::new(&mine);
            rogue.try_to(Ask::Begin, b"Documents").unwrap();
            let head = [&[ask as u8][..], &((ask.most() + more) as u32).to_le_bytes()].concat();
            _ = rogue.send(&head).and_then(|()| rogue.send(&vec![7; ask.most() + 1]));
            assert!(rogue.hear().is_err(), "{ask:?} with {more} bytes too many");
            nothing_happens(rogue, "too long");
        }
    }
    // a PC that the server does not understand, although that goes on as if it did
    let (mut here, there) = line();
    let served = serve_at(there, &mine);
    here.write_all(&Hello { protocol: 9, oldest: 9, ..Hello::OWN }.pack()).unwrap();
    assert_eq!(Hello::receive(&mut here).unwrap(), Hello::OWN);
    _ = here.write_all(&[Ask::List as u8, 0, 0, 0, 0]);
    assert_eq!(here.read(&mut [0; 10]).unwrap(), 0);
    served.join().unwrap().unwrap();
    // names that lead somewhere else, or are none
    let long = "x".repeat(MOST_NAME);
    let mut names: Vec<&[u8]> = vec![
        b"",
        b".",
        b"..",
        b"/",
        b"\\",
        b"..\\theirs\\Secret",
        b"../theirs/Secret",
        b"..\\outside",
        b"../outside",
        b"a/b",
        b"a\\b",
        b"C:x",
        b"C:\\x",
        b"\\\\.\\C:",
        b"Documents:x",
        b"Documents.furl::$DATA",
        b"*",
        b"a?",
        b"a\"b",
        b"a<b",
        b"a|b",
        b"a\0b",
        b"a\nb",
        b"\x1b[2J",
        b"\xff\xfe",
        b"\xc3",
        b"\xc2\x9b",
        b"\x7f",
    ];
    // these only mean something else to Windows
    if cfg!(windows) {
        names.extend([&b"nul"[..], b"CON", b"com1", b"lpt9", b"a.", b"a "]);
    }
    for name in names {
        for ask in [Ask::Open, Ask::Begin, Ask::New] {
            let mut rogue = Rogue::new(&mine);
            let r = rogue.try_to(ask, name);
            let what = String::from_utf8_lossy(name);
            assert!(r.is_err_and(|e| e.contains("can't have this name")), "{ask:?} {what:?}");
            nothing_happens(rogue, &what);
        }
    }
    let mut rogue = Rogue::new(&mine);
    let e = rogue.try_to(Ask::Open, b"Secret").unwrap_err();
    assert!(e.contains("doesn't have this backup"), "that is somebody else's: {e}");
    assert!(rogue.try_to(Ask::Open, long.as_bytes()).is_err());
    assert!(is_a_name(&long) && !is_a_name(&format!("{long}x")) && is_a_name("Anna's laptop (2), größer + 日本.old"));
    // whoever is known can say a code again, but it has to be the right one
    assert!(rogue.try_to(Ask::Pair, &[0; 15]).is_err_and(|e| e.contains("didn't understand")));
    assert!(rogue.try_to(Ask::Pair, &[b'x'; 40]).is_err_and(|e| e.contains(NO_CODE)));
    // nothing is open
    let place = |at: u64, more: &[u8]| [&at.to_le_bytes(), more].concat();
    let some = |at: u64, n: u32| place(at, &n.to_le_bytes());
    assert!(rogue.try_to(Ask::Read, &some(0, 10)).is_err_and(|e| e.contains("No backup is open")));
    assert!(rogue.try_to(Ask::Add, &place(size, b"x")).is_err_and(|e| e.contains("Nobody has asked")));
    assert!(rogue.try_to(Ask::Commit, &[0; PAGE]).is_err_and(|e| e.contains("Nobody has asked")));
    // whoever reads cannot write
    assert_eq!(rogue.try_to(Ask::Open, b"Documents").unwrap(), size.to_le_bytes());
    assert!(rogue.try_to(Ask::Add, &place(size, b"x")).is_err_and(|e| e.contains("Nobody has asked")));
    assert!(rogue.try_to(Ask::Open, b"Documents").is_ok());
    for (at, n, expected) in [
        (0, 7, &b"FURL\x1a\x0d\x0a"[..]),
        (0, 0, b""),
        (size, 100, b""),
        (size - 1, 100, &load(&b.before)[size as usize - 1..]),
        (1 << 50, 100, b""),
    ] {
        assert_eq!(rogue.try_to(Ask::Read, &some(at, n)).unwrap(), expected, "{at}, {n} bytes");
    }
    assert!(
        rogue.try_to(Ask::Read, &some(0, MOST_DATA as u32)).unwrap() == load(&b.before)[..MOST_DATA.min(size as usize)]
    );
    for body in [some(0, MOST_DATA as u32 + 1), some(0, u32::MAX), vec![], vec![0; 7], vec![0; 11]] {
        assert!(rogue.try_to(Ask::Read, &body).is_err_and(|e| e.contains("didn't understand")), "{body:?}");
    }
    // the last places that there are: no answer is fine, but it has to be one
    for at in [u64::MAX, u64::MAX - 1, 1 << 63, (1 << 63) - 1] {
        assert!(rogue.try_to(Ask::Read, &some(at, 100)).map_or(true, |x| x.is_empty()), "{at}");
    }
    nothing_happens(rogue, "whoever reads");
    // Writing is only possible right behind the end. After a mistake it takes a new beginning.
    for at in [
        0,
        64,
        PAGE as u64,
        2 * PAGE as u64,
        FIRST_DATA,
        size - 1,
        size,
        size + 3,
        size + 5,
        1 << 60,
        u64::MAX,
        u64::MAX - 3,
    ] {
        let mut rogue = Rogue::new(&mine);
        rogue.try_to(Ask::Begin, b"Documents").unwrap();
        assert_eq!(rogue.try_to(Ask::Add, &place(size, b"good")), Ok(vec![]));
        assert!(rogue.try_to(Ask::Add, &place(at, b"evil")).is_err_and(|e| e.contains("right behind")), "{at}");
        assert!(rogue.try_to(Ask::Add, &place(size + 4, b"good")).is_err_and(|e| e.contains("Nobody has asked")));
        assert_eq!(rogue.try_to(Ask::Begin, b"Documents").unwrap(), size.to_le_bytes());
        nothing_happens(rogue, "in the wrong place");
    }
    for body in [vec![], vec![1; 7]] {
        let mut rogue = Rogue::new(&mine);
        rogue.try_to(Ask::Begin, b"Documents").unwrap();
        assert!(rogue.try_to(Ask::Add, &body).is_err_and(|e| e.contains("didn't understand")));
        nothing_happens(rogue, "no place");
    }
    for n in [0, 1, PAGE - 1] {
        let mut rogue = Rogue::new(&mine);
        rogue.try_to(Ask::Begin, b"Documents").unwrap();
        assert!(rogue.try_to(Ask::Commit, &vec![0; n]).is_err_and(|e| e.contains("didn't understand")));
        nothing_happens(rogue, "half a page");
    }
    // a hello that is none
    for hello in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0; 16], &[0xff; 100], b"FURL"] {
        let (mut here, there) = line();
        let server = serve_at(there, &mine);
        here.write_all(hello).unwrap();
        drop(here);
        assert!(server.join().unwrap().is_err());
    }
    assert!(files_in(&root) == was);
}

/// One adds at a time, and others can read meanwhile. Whoever hangs up without a page leaves nothing behind.
#[test]
fn one_at_a_time() {
    let s = Scratch::new("one-at-a-time");
    let b = base(&s, "one", 2, &[]);
    let (server, was) = (s.join("server"), load(&b.before));
    save(server.join("A.furl"), &was);
    save(server.join("B.furl"), &was);
    let size = was.len() as u64;
    let (mut one, mut two, mut reader) = (Rogue::new(&server), Rogue::new(&server), Rogue::new(&server));
    assert_eq!(one.try_to(Ask::Begin, b"A").unwrap(), size.to_le_bytes());
    let (said, words) = two.ask(Ask::Begin, b"A").unwrap();
    assert!(said == Said::InUse as u8 && String::from_utf8_lossy(&words).contains("Try again later."));
    let e = Said::error(said, &words);
    assert!(e.code == Errc::AccessDenied && IN_USE.contains(&e.os_code) && e.to_string().contains("Try again later."));
    assert_eq!(two.try_to(Ask::Begin, b"B").unwrap(), size.to_le_bytes(), "another archive is free");
    assert_eq!(reader.try_to(Ask::Open, b"A").unwrap(), size.to_le_bytes(), "everybody can read");
    one.add(size, &[7; 3_000_000]).unwrap();
    // the answer comes before it is on the disk
    assert!(soon(|| load(server.join("A.furl")).len() as u64 == size + 3_000_000));
    // the first one begins once more, or something else
    assert_eq!(one.try_to(Ask::Begin, b"A").unwrap(), size.to_le_bytes());
    assert!(load(server.join("A.furl")) == was, "what did not count is gone");
    one.add(size, &[8; 100]).unwrap();
    assert!(two.try_to(Ask::Begin, b"A").is_err());
    assert_eq!(one.try_to(Ask::Open, b"A").unwrap(), size.to_le_bytes());
    assert_eq!(two.try_to(Ask::Begin, b"A").unwrap(), size.to_le_bytes(), "it is free now");
    two.add(size, &[9; 100]).unwrap();
    _ = two.hang_up();
    assert!(load(server.join("A.furl")) == was && load(server.join("B.furl")) == was);
    // Behind a version that counts comes something that never does.
    let parcel = Forged::new(&b.before, &b.after).put_together();
    save(server.join("C.furl"), &was);
    let mut three = Rogue::new(&server);
    three.try_to(Ask::Begin, b"C").unwrap();
    three.add(size, &parcel.data).unwrap();
    assert_eq!(three.try_to(Ask::Commit, &parcel.page()).unwrap(), parcel.ledger.end.to_le_bytes());
    let now = load(server.join("C.furl"));
    three.add(parcel.ledger.end, &[1; 1000]).unwrap();
    assert!(three.try_to(Ask::Commit, &parcel.page()).is_err_and(|e| e.contains(NOT_THE_NEXT)), "only once");
    _ = three.hang_up();
    assert!(load(server.join("C.furl")) == now && numbers_in(&server.join("C.furl")) == [1, 2, 3]);
    // the server went down, so nobody has cut that off
    save(server.join("A.furl"), [&was[..], &[1; 5000]].concat());
    assert_eq!(one.try_to(Ask::Begin, b"A").unwrap(), size.to_le_bytes());
    assert!(load(server.join("A.furl")) == was);
    // the server itself takes versions out only if nobody has the archive open
    let less = || forget(&server.join("A.furl"), &[1], &at_level(Level::Fast), NO_PROGRESS, &never());
    fails(less(), Errc::AccessDenied, "somebody adds to it");
    _ = one.hang_up();
    fails(less(), Errc::AccessDenied, "somebody reads it");
    _ = reader.hang_up();
    good(less(), "nobody is there any more");
    assert_eq!(numbers_in(&server.join("A.furl")), [2]);
}

/// Every page that has ever counted is kept, with the time by the server's clock. As long as nobody has taken versions out, each leads to the archive as it was then.
#[test]
fn pages_of_the_past() {
    let s = Scratch::new("pages");
    let (server, folder) = (s.join("server"), s.join("in"));
    fs::create_dir_all(&server).unwrap();
    let (mut c, mut then) = (Content::new("pages"), Vec::new());
    for i in 0..4 {
        some_files(&folder, &mut c, 3, 50_000);
        save(folder.join(format!("{i}.txt")), c.make(Kind::Text, 30_000));
        let began = io::now();
        let made = good(keep_there(&server, "Mine", &folder), "a version").version.unwrap();
        assert_eq!(made.number, i + 1);
        then.push((began, io::now(), files_in(&folder)));
    }
    let archive = server.join("Mine.furl");
    let (last, pages) = (load(&archive), load(pages_of(&archive)));
    assert_eq!(pages.len(), 4 * RECORD);
    for (i, record) in pages.chunks(RECORD).enumerate() {
        let time = u64::from_le_bytes(record[..8].try_into().unwrap());
        assert!((then[i].0..=then[i].1).contains(&time), "version {}", i + 1);
        // it takes its place again, and in the other one is the page before, or the one that says that there was nothing
        let mut back = last.clone();
        let nothing = Ledger::new().page(back.first_chunk().unwrap(), None).unwrap_or_else(|_| panic!("a page"));
        let before = if i == 0 { &nothing[..] } else { &pages[(i - 1) * RECORD + 8..i * RECORD] };
        let place = |count: usize| PAGE * (1 + count % 2);
        back[place(i + 1)..][..PAGE].copy_from_slice(&record[8..]);
        back[place(i)..][..PAGE].copy_from_slice(before);
        let old = s.join(format!("{i}.furl"));
        save(&old, back);
        let versions = versions_of(&s, &old);
        assert_eq!(versions.len(), i + 1);
        versions.iter().for_each(|(n, files)| assert!(*files == then[*n as usize - 1].2, "version {n} of {i}"));
    }
    // the power fails while a page is noted down
    save(pages_of(&archive), &pages[..3 * RECORD + 100]);
    good(keep_there(&server, "Mine", &folder), "another version");
    let now = load(pages_of(&archive));
    assert!(now.len() == 4 * RECORD && now[..3 * RECORD] == pages[..3 * RECORD]);
    assert_eq!(now[3 * RECORD + 8..], load(&archive)[2 * PAGE..3 * PAGE], "the fifth one");
}

/// The power fails while the server writes a page, and only some of it comes to the disk. The whole page stands beside the archive by then, so the server goes on by itself.
#[test]
fn half_a_page() {
    let s = Scratch::new("half-a-page");
    let (server, folder) = (s.join("server"), s.join("in"));
    fs::create_dir_all(&server).unwrap();
    let archive = server.join("A.furl");
    let mut c = Content::new("half-a-page");
    // the archive after each version
    let mut then: Vec<Vec<u8>> = Vec::new();
    for i in 1..=3 {
        some_files(&folder, &mut c, 3, 30_000 * i);
        good(keep_there(&server, "A", &folder), "a version");
        then.push(load(&archive));
    }
    let notes = load(pages_of(&archive));
    let nothing = Ledger::new().page(then[0].first_chunk().unwrap(), None).unwrap_or_else(|_| panic!("a page"));
    let begin = || {
        let mut rogue = Rogue::new(&server);
        let r = rogue.try_to(Ask::Begin, b"A").map(|end| u64::from_le_bytes(end.try_into().unwrap()));
        _ = rogue.hang_up();
        r
    };
    let stuck = || Server::new(s.path()).stuck().unwrap().len();
    save(server.join(FINGERPRINT), to_text(&[1; 32]));
    // what is on the disk instead of the page: of the one that was there before, and of the new one
    let ways: [(&str, fn(&[u8], &[u8]) -> Vec<u8>); 5] = [
        ("the beginning", |old, new| [&new[..50], &old[50..]].concat()),
        ("all but the beginning", |old, new| [&old[..50], &new[50..]].concat()),
        ("all but the last byte", |_, new| [&new[..PAGE - 1], &[new[PAGE - 1] ^ 1]].concat()),
        ("zeros", |_, _| vec![0; PAGE]),
        ("rubbish", |_, _| b"rubbish!".repeat(PAGE / 8)),
    ];
    for count in 1..=3 {
        let whole = &then[count - 1];
        let place = PAGE * (1 + count % 2);
        let old = if count == 1 { nothing.to_vec() } else { then[count - 2][place..][..PAGE].to_vec() };
        for (what, tear) in &ways {
            let what = format!("version {count}: {what}");
            let mut torn = whole.clone();
            torn[place..][..PAGE].copy_from_slice(&tear(&old, &whole[place..][..PAGE]));
            assert!(torn != *whole && torn[place..][..PAGE] != old, "{what}");
            save(&archive, &torn);
            save(pages_of(&archive), &notes[..count * RECORD]);
            assert_eq!(stuck(), 0, "{what}");
            assert!(load(&archive) == torn, "{what}: whoever only looks changes nothing");
            assert_eq!(begin(), Ok(whole.len() as u64), "{what}");
            assert!(load(&archive) == *whole, "{what}: it is as it would have been");
            assert_eq!(load(pages_of(&archive)), notes[..count * RECORD], "{what}");

            // nobody knows what stood there, or it leads to something that is damaged, or somebody has sent something behind it: then the server leaves it alone
            let mut other = torn.clone();
            let last = open_strictly_in(&s, whole).book.unwrap().versions.last().unwrap().items.at as usize;
            other[last] ^= 1;
            let mut damaged = notes[..count * RECORD].to_vec();
            damaged[count * RECORD - 1] ^= 1;
            for (why, bytes, notes) in [
                ("no notes", &torn, None),
                ("the note is damaged", &torn, Some(&damaged[..])),
                ("the note of another page", &torn, Some(&notes[..(count % 3 + 1) * RECORD][..])),
                ("its list is damaged", &other, Some(&notes[..count * RECORD])),
                ("there is something else", &[&torn[..], b"x"].concat(), Some(&notes[..count * RECORD])),
            ] {
                if why == "the note of another page" && count == 3 {
                    continue; // that one is older, see below
                }
                save(&archive, bytes);
                _ = fs::remove_file(pages_of(&archive));
                notes.iter().for_each(|notes| save(pages_of(&archive), notes));
                assert!(begin().is_err_and(|e| e.contains("damaged")) && stuck() == 1, "{what}, {why}");
                assert!(load(&archive) == *bytes, "{what}, {why}");
            }
        }
    }
    // The server itself was taking a version out. That does not stand beside the archive, and everything that was there before is still there.
    save(&archive, &then[2]);
    save(pages_of(&archive), &notes);
    good(forget(&archive, &[2], &at_level(Level::Fast), NO_PROGRESS, &never()), "without the second");
    let less = load(&archive);
    let last = open_strictly(&archive).book.unwrap().ledger;
    let versions = versions_of(&s, &archive);
    for (what, tear) in &ways {
        let mut torn = less.clone();
        let place = last.place() as usize;
        torn[place..][..PAGE].copy_from_slice(&tear(&then[2][place..][..PAGE], &less[place..][..PAGE]));
        save(&archive, &torn);
        assert_eq!(stuck(), 0, "{what}");
        begin().unwrap();
        let now = open_strictly(&archive).book.unwrap();
        // both pages have said the same
        assert!(now.lost.is_none() && Ledger { count: last.count, ..now.ledger } == last, "{what}");
        assert!(versions_of(&s, &archive) == versions, "{what}");
        good(keep_there(&server, "A", &folder), "and goes on");
        assert_eq!(numbers_in(&archive), [1, 3, 4], "{what}");
        save(pages_of(&archive), &notes);
    }
    // Or the owner has put an archive there himself that has more versions than the server knows of, and its newest page is damaged. The server goes on from the version before, but nothing of the lost one is written over.
    let (now, place) = (&then[2], PAGE * (1 + 3 % 2));
    let mut torn = now.clone();
    torn[place + 50] ^= 1;
    save(&archive, &torn);
    save(pages_of(&archive), &notes[..2 * RECORD]);
    assert_eq!(begin(), Ok(now.len() as u64));
    good(keep_there(&server, "A", &folder), "and goes on");
    let after = load(&archive);
    assert!(after[3 * PAGE..now.len()] == now[3 * PAGE..], "something of the lost version is gone");
    assert_eq!(numbers_in(&archive), [1, 2, 3], "the lost one was the third, and so is the new one");
    // whoever finds its page again has it back
    let mut found = after[..now.len()].to_vec();
    found[PAGE..3 * PAGE].copy_from_slice(&now[PAGE..3 * PAGE]);
    assert!(found == *now);
}

/// A disk that writes only a part of a page and says so, and goes on afterwards as if nothing had happened.
struct Stumbles {
    file: io::File,
    at_a_page: AtomicBool,
}
impl MadeUp for Stumbles {
    fn size(&self) -> u64 {
        self.file.size().unwrap()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.file.read_at(offset, to)
    }
    fn is_still(&self) -> bool {
        true
    }
    fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        let stumbles = offset < FIRST_DATA && self.at_a_page.swap(false, Relaxed);
        self.file.write_at(offset, if stumbles { &from[..50] } else { from })?;
        if stumbles { Err(Error { os_code: io::DAMAGED, ..Errc::Io.into() }) } else { Ok(()) }
    }
    fn flush(&self) -> Result {
        self.file.flush()
    }
    fn set_size(&self, size: u64) -> Result {
        self.file.set_size(size)
    }
}
/// The server is still there to cut off what does not count, but the page that it has noted needs all of that. So it stays, and the next one who adds something goes on from there.
#[test]
fn a_disk_that_fails_at_a_page() {
    let s = Scratch::new("stumbles");
    let b = base(&s, "stumbles", 2, &[]);
    let v = Victim::new(&s, &b);
    let parcel = v.honest.put_together();
    save(&v.archive, &v.was);
    let file = io::File::open_to_change(&v.archive, false).unwrap();
    mount(&v.archive, Arc::new(Stumbles { file, at_a_page: true.into() }));
    let said = send(&v.server, "Documents", &parcel, &parcel.page());
    unmount(&v.archive);
    assert!(said.is_err_and(|e| e.contains("disk")), "the PC hears that something is wrong");
    let (left, place) = (load(&v.archive), parcel.ledger.place() as usize);
    let page = &left[place..][..PAGE];
    assert!(*page != parcel.page() && *page != v.was[place..][..PAGE], "no page is torn, so this says nothing");
    let mut rogue = Rogue::new(&v.server);
    assert_eq!(rogue.try_to(Ask::Begin, b"Documents"), Ok(parcel.ledger.end.to_le_bytes().to_vec()));
    _ = rogue.hang_up();
    assert_eq!(numbers_in(&v.archive), [1, 2, 3]);
    assert!(versions_of(&s, &v.archive)[&3] == files_in(&b.folder));
}

/// A disk that takes its time for everything that is written, whether it is little or much.
struct Slow {
    file: io::File,
    writes: AtomicUsize,
    /// It breaks with that one.
    fails_at: usize,
}
impl MadeUp for Slow {
    fn size(&self) -> u64 {
        self.file.size().unwrap()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.file.read_at(offset, to)
    }
    fn is_still(&self) -> bool {
        true
    }
    fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        if offset >= FIRST_DATA {
            std::thread::sleep(Duration::from_millis(30));
            if self.writes.fetch_add(1, Relaxed) + 1 == self.fails_at {
                return Err(Error { os_code: io::DAMAGED, ..Errc::Io.into() });
            }
        }
        self.file.write_at(offset, from)
    }
    fn flush(&self) -> Result {
        self.file.flush()
    }
    fn set_size(&self, size: u64) -> Result {
        self.file.set_size(size)
    }
}
/// The PC goes on sending while the disk of the server is still writing, and that gets larger pieces. Nothing counts before all of it is there, whoever hangs up or breaks leaves nothing behind, and the PC hears of a disk that fails.
#[test]
fn a_disk_that_is_slower_than_the_network() {
    let s = Scratch::new("slow-disk");
    let b = base(&s, "slow-disk", 2, &[]);
    let v = Victim::new(&s, &b);
    let parcel = v.honest.put_together();
    let on_a_slow_disk = |fails_at: usize, act: &dyn Fn()| {
        save(&v.archive, &v.was);
        let file = io::File::open_to_change(&v.archive, false).unwrap();
        let disk = Arc::new(Slow { file, writes: AtomicUsize::new(0), fails_at });
        mount(&v.archive, disk.clone());
        act();
        unmount(&v.archive);
        disk.writes.load(Relaxed)
    };
    const MANY: u64 = 60;
    let some = vec![7; 1 << 20];
    let send_many = |rogue: &mut Rogue| (0..MANY).try_for_each(|i| rogue.add(parcel.from + (i << 20), &some));
    let writes = on_a_slow_disk(0, &|| {
        let mut rogue = Rogue::new(&v.server);
        rogue.try_to(Ask::Begin, b"Documents").unwrap();
        send_many(&mut rogue).unwrap();
        // what is read has to be there, also if it was only sent a moment ago
        let last = parcel.from + (MANY << 20) - 10;
        let said = rogue.try_to(Ask::Read, &[&last.to_le_bytes()[..], &10u32.to_le_bytes()].concat());
        assert_eq!(said.unwrap(), [7; 10]);
        let why = rogue.try_to(Ask::Commit, &parcel.page()).unwrap_err();
        assert!(why.contains(ENDS_ELSEWHERE), "{why}");
        _ = rogue.hang_up();
    });
    assert!(writes >= 8 && writes <= MANY as usize / 3, "{writes} writes for {MANY} MB");
    assert!(load(&v.archive) == v.was, "nothing of it stays");

    // whoever hangs up in the middle
    on_a_slow_disk(0, &|| {
        let mut rogue = Rogue::new(&v.server);
        rogue.try_to(Ask::Begin, b"Documents").unwrap();
        send_many(&mut rogue).unwrap();
        _ = rogue.hang_up();
    });
    assert!(load(&v.archive) == v.was, "it was still writing");

    // the disk breaks, and everything that is sent before the PC hears of it is lost with that
    on_a_slow_disk(2, &|| {
        let mut rogue = Rogue::new(&v.server);
        rogue.try_to(Ask::Begin, b"Documents").unwrap();
        let why = send_many(&mut rogue).and_then(|()| rogue.try_to(Ask::Commit, &parcel.page()).map(|_| ()));
        assert!(why.is_err());
        assert!(rogue.try_to(Ask::Commit, &parcel.page()).is_err_and(|e| e.contains("Nobody has asked")));
        _ = rogue.hang_up();
    });
    assert!(load(&v.archive) == v.was, "the disk has failed");

    // and an honest one is good, also on such a disk
    on_a_slow_disk(0, &|| send(&v.server, "Documents", &parcel, &parcel.page()).unwrap());
    assert_eq!(numbers_in(&v.archive), [1, 2, 3]);
    assert!(versions_of(&s, &v.archive)[&3] == files_in(&b.folder));
}

/// Writes down what comes to the disk, one after the other, so that the power can fail after each of them. `None`: how long the file is from then on.
struct Noted {
    file: io::File,
    writes: std::sync::Mutex<Vec<(u64, Option<Vec<u8>>)>>,
}
impl MadeUp for Noted {
    fn size(&self) -> u64 {
        self.file.size().unwrap()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.file.read_at(offset, to)
    }
    fn is_still(&self) -> bool {
        true
    }
    fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        self.writes.lock().unwrap().push((offset, Some(from.to_vec())));
        self.file.write_at(offset, from)
    }
    fn flush(&self) -> Result {
        self.file.flush()
    }
    fn set_size(&self, size: u64) -> Result {
        self.writes.lock().unwrap().push((size, None));
        self.file.set_size(size)
    }
}
/// The owner of the server deletes the newest version and one in the middle, and the power fails at any moment. Every other version is there as it was, and the PC goes on.
#[test]
fn the_power_fails_while_versions_are_deleted() {
    let s = Scratch::new("deleted-and-dark");
    let b = base(&s, "dark", 4, &[]);
    let (folder, name) = (s.join("root/pc"), "Documents");
    let (archive, server) = (folder.join("Documents.furl"), Server::new(&s.join("root")));
    fs::create_dir_all(&folder).unwrap();
    for (i, n) in [1, 3, 5, 7].into_iter().enumerate() {
        save(b.folder.join("more.txt"), format!("{n}").repeat(4000 * n));
        good(keep_there(&folder, name, &b.folder), "a version");
        assert_eq!(numbers_in(&archive).len(), i + 1);
    }
    let (was, notes, versions) = (load(&archive), load(pages_of(&archive)), versions_of(&s, &archive));
    let noted =
        Arc::new(Noted { file: io::File::open_to_change(&archive, false).unwrap(), writes: Default::default() });
    mount(&archive, noted.clone());
    let done = server.delete_versions(&archive, &[2, 4], || Ok(()), NO_PROGRESS, &never());
    unmount(&archive);
    good(done, "delete");
    let writes = std::mem::take(&mut *noted.writes.lock().unwrap());
    drop(noted);
    assert!(numbers_in(&archive) == [1, 3] && writes.len() > 3, "{} writes", writes.len());
    let less = load(pages_of(&archive));
    assert!(less.len() == 2 * RECORD && less[..RECORD] == notes[..RECORD], "the pages of those that are gone as well");
    for dark in 0..=writes.len() {
        // only the first half of the last one comes to the disk
        for half in [false, true] {
            let mut now = was.clone();
            for (i, (at, data)) in writes[..dark].iter().enumerate() {
                let Some(data) = data else {
                    now.truncate(*at as usize);
                    continue;
                };
                let data = if half && i + 1 == dark { &data[..data.len() / 2] } else { &data[..] };
                let end = *at as usize + data.len();
                now.resize(now.len().max(end), 0);
                now[*at as usize..end].copy_from_slice(data);
            }
            save(&archive, &now);
            save(pages_of(&archive), if dark == writes.len() && !half { &less } else { &notes });
            let what = format!("{dark} of {} writes, half: {half}", writes.len());
            let stats = keep_there(&folder, name, &b.folder).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            assert_eq!(stats.version.unwrap().number, 5, "{what}");
            let then = versions_of(&s, &archive);
            assert!(then.contains_key(&1) && then.contains_key(&3), "{what}: {:?}", then.keys());
            assert!(then.iter().all(|(n, files)| *n == 5 || versions[n] == *files), "{what}");
            assert!(then[&5] == files_in(&b.folder), "{what}");
        }
    }
}

/// The owner of the server deletes a whole backup, and only then its PC may begin anew. Whatever the power does meanwhile, it's either there as it was, or that.
#[test]
fn a_backup_that_its_owner_deletes() {
    let s = Scratch::new("owner-deletes");
    let b = base(&s, "owner", 2, &[]);
    let folder = s.join("root/pc");
    let (archive, server) = (folder.join("Documents.furl"), Server::new(&s.join("root")));
    save(&archive, load(&b.before));
    let (pages, note) = (pages_of(&archive), folder.join("Documents.deleted"));
    good(keep_there(&folder, "Documents", &b.folder), "a version");
    let (was, notes) = (load(&archive), load(&pages));
    let wants = |wants| Served::new(&folder, "Documents", wants).map(drop);
    let is_deleted = |r: Result<()>| r.is_err_and(|e| e.code == Errc::NotFound && e.detail == DELETED);

    // somebody has it open, and goes first
    let mut reader = Rogue::at(&server, &folder);
    reader.try_to(Ask::Open, b"Documents").unwrap();
    for done in [
        server.delete_backup(&archive),
        server.delete_versions(&archive, &[1], || panic!("it begins"), NO_PROGRESS, &never()),
    ] {
        assert!(done.is_err_and(|e| IN_USE.contains(&e.os_code)));
    }
    assert!(load(&archive) == was && !note.exists() && reader.ask(Ask::List, b"").is_ok());
    drop(reader);

    good(server.delete_backup(&archive), "delete");
    assert!(!archive.exists() && !pages.exists());
    let said = load(&note);
    // the power has failed right before its pages went
    for notes in [None, Some(&notes)] {
        notes.iter().for_each(|x| save(&pages, x));
        _ = fs::remove_file(&archive);
        save(&note, &said);
        assert!(is_deleted(wants(Wants::ToAdd)));
        assert!(!archive.exists(), "nobody makes one because of that");
        // the first version breaks off, and the next one begins anew just the same
        good(wants(Wants::ANewOne), "a new one");
        assert!(is_deleted(wants(Wants::ToAdd)));
        good(wants(Wants::ANewOne), "once more");
        let served = Served::new(&folder, "Documents", Wants::ANewOne).unwrap();
        good(keep_on(served, &folder, "Documents", &b.folder), "the first version");
        assert!(versions_of(&s, &archive) == Versions::from([(1, files_in(&b.folder))]) && !note.exists());
        assert!(wants(Wants::ANewOne).is_err_and(|e| e.code == Errc::AlreadyExists));
        good(keep_there(&folder, "Documents", &b.folder), "and the second one");
    }
    // the power has failed before the archive went
    save(&archive, &was);
    save(&pages, &notes);
    save(&note, &said);
    assert!(wants(Wants::ANewOne).is_err_and(|e| e.code == Errc::AlreadyExists) && load(&pages) == notes);
    good(wants(Wants::ToAdd), "it is there as it was");
    assert!(load(&archive) == was && !note.exists());
    // and if it goes in any other way, that is noticed
    fs::remove_file(&archive).unwrap();
    assert!(wants(Wants::ToAdd).is_err_and(|e| e.code == Errc::NotFound && e.detail != DELETED));
    assert!(wants(Wants::ANewOne).is_err_and(|e| e.detail.contains("its archive is gone")));
}

/// Only the owner of the server deletes something, on the server itself. Whatever a PC says over its connection, there is nothing that means this.
#[test]
fn no_pc_can_delete_anything() {
    let s = Scratch::new("no-deleting");
    let b = base(&s, "no", 3, &[]);
    let folder = s.join("root/pc");
    save(folder.join("Documents.furl"), load(&b.before));
    let before = files_in(&folder);
    // whoever adds one here has to ask what somebody can do with it who has taken over a PC
    let known = ["Pair", "List", "Open", "Begin", "New", "Read", "Add", "Commit", "About", "Visit"];
    assert_eq!(Ask::ALL.map(|x| format!("{x:?}")), known);
    for kind in (0..=u8::MAX).filter(|x| Ask::of(*x).is_none()) {
        for body in [&b"Documents"[..], b"", &[2, 0, 0, 0]] {
            assert!(Rogue::new(&folder).say(kind, body).is_err(), "{kind} gets an answer");
        }
    }
    // nor can it say that the owner has done so, or begin anew without that
    let mut rogue = Rogue::new(&folder);
    for name in [&b"Documents.deleted"[..], b"Documents.pages", b"../pc/Documents", b"Documents"] {
        assert!(rogue.try_to(Ask::Begin, name).is_err() || name == b"Documents");
        if name == b"Documents" || name.contains(&b'/') {
            assert!(rogue.try_to(Ask::New, name).is_err());
        }
    }
    _ = rogue.hang_up();
    assert!(files_in(&folder) == before);
}

/// Without the version in which everything was new, the one after it looks like any other, although it has the same encrypted files.
#[test]
fn a_suspicion_that_is_handed_on() {
    let of = |number, added| Version { number, added, bytes: 100, files: 10, ..Version::default() };
    let all = [of(1, 100), of(2, 1), of(3, 90), of(4, 1), of(5, 1)];
    let strange = unusual(&all, 0, &[]);
    assert_eq!(strange, [(3, Strange::MuchIsNew)]);
    let without = |gone: &[u32]| {
        let suspects = suspects_without(&all, gone, &strange, &[]);
        let left: Vec<Version> = all.iter().filter(|v| !gone.contains(&v.number)).cloned().collect();
        unusual(&left, 0, &suspects)
    };
    assert_eq!(without(&[2]), [(3, Strange::MuchIsNew)]);
    assert_eq!(without(&[3]), [(4, Strange::MuchIsNew)]);
    assert_eq!(without(&[3, 4]), [(5, Strange::MuchIsNew)]);
    assert!(without(&[3, 4, 5]).is_empty() && without(&[1, 2, 3]).is_empty());
    // it goes on from there, until the owner says that all is well
    let suspects = [(4, Strange::MuchIsNew)];
    let now = [of(1, 100), of(2, 1), of(4, 1), of(5, 1)];
    assert_eq!(suspects_without(&now, &[4], &unusual(&now, 0, &suspects), &suspects), [(5, Strange::MuchIsNew)]);
    assert_eq!(suspects_without(&now, &[2], &unusual(&now, 0, &suspects), &suspects), suspects);
    assert!(unusual(&now, 4, &suspects).is_empty());
}

/// What the server does not go on with: it says why, and leaves everything as it is.
#[test]
fn archives_that_are_not_in_order() {
    let s = Scratch::new("not-in-order");
    let b = base(&s, "order", 3, &[]);
    let (server, was) = (s.join("server"), load(&b.before));
    let archive = server.join("A.furl");
    let ledger = open_strictly(&b.before).book.unwrap().ledger;
    let newest = PAGE * (1 + ledger.count as usize % 2);
    let with = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = was.clone();
        change(&mut bytes);
        bytes
    };
    let ordinary = s.join("ordinary.furl");
    good(pack(&ordinary, &b.folder, &at_level(Level::Fast)), "without versions");
    let locked = s.join("locked.furl");
    let o = CreateOptions { password: "secret".into(), ..at_level(Level::Fast) };
    good(snapshot(&locked, &inputs_in(&b.folder), &o, NO_PROGRESS, &never()), "with a password");
    for (what, bytes, because) in [
        // Furl on this PC would go on from the version before, and write over the newest one
        ("the newest page is damaged", with(&|x| x[newest + 100] ^= 1), Said::Damaged),
        ("so is what it leads to", with(&|x| x[ledger.groups[0].at as usize] ^= 1), Said::Damaged),
        ("both pages have changed places", with(&|x| x[PAGE..3 * PAGE].rotate_left(PAGE)), Said::Damaged),
        (
            "a page stands in the place of the other one",
            with(&|x| x.copy_within(PAGE..2 * PAGE, 2 * PAGE)),
            Said::Damaged,
        ),
        ("the end is missing", with(&|x| x.truncate(was.len() - 1)), Said::Damaged),
        ("the header is damaged", with(&|x| x[20] ^= 1), Said::Damaged),
        ("zeros", vec![0; was.len()], Said::No),
        ("an empty file", vec![], Said::No),
        ("half a beginning", was[..5000].to_vec(), Said::Damaged),
        ("no versions", load(&ordinary), Said::No),
        ("a password", load(&locked), Said::No),
        ("of an older Furl", load("tests/released/1.5.0-2-versions.furl"), Said::No),
    ] {
        save(&archive, &bytes);
        let mut rogue = Rogue::new(&server);
        let (said, words) = rogue.ask(Ask::Begin, b"A").unwrap();
        assert_eq!(said, because as u8, "{what}: {}", String::from_utf8_lossy(&words));
        assert!(rogue.try_to(Ask::Add, &[0; 20]).is_err());
        // to look at what is left of it is another matter
        assert_eq!(rogue.try_to(Ask::Open, b"A").unwrap(), (bytes.len() as u64).to_le_bytes());
        _ = rogue.hang_up();
        assert!(load(&archive) == bytes, "{what}");
    }
    // The server could put back a page that stands beside the archive. But a page in the wrong place is no accident, and nobody can say what was there.
    let swapped = with(&|x| x[PAGE..3 * PAGE].rotate_left(PAGE));
    let twice = with(&|x| x.copy_within(PAGE..2 * PAGE, 2 * PAGE));
    for (what, bytes) in [("both pages have changed places", swapped), ("one page stands in both places", twice)] {
        save(&archive, &bytes);
        save(pages_of(&archive), [&[0; 8], &was[newest..][..PAGE]].concat());
        let said = Rogue::new(&server).try_to(Ask::Begin, b"A");
        assert!(said.is_err_and(|e| e.contains("damaged")) && load(&archive) == bytes, "{what}");
        fs::remove_file(pages_of(&archive)).unwrap();
    }
    // only the older page is damaged, which nobody needs any more
    save(&archive, with(&|x| x[3 * PAGE - newest + 100] ^= 1));
    good(keep_there(&server, "A", &b.folder), "that is no reason");
    assert_eq!(numbers_in(&archive), [1, 2, 3, 4]);
    // it had versions, and now it is gone: nobody begins it again as if there had never been any
    fs::remove_file(&archive).unwrap();
    let ask = |wants| Served::new(&server, "A", wants).err().unwrap();
    let e = ask(Wants::ToAdd);
    assert!(e.code == Errc::NotFound && e.detail.contains("doesn't have this backup"), "{e:?}");
    let e = ask(Wants::ANewOne);
    assert!(e.code == Errc::NotFound && e.detail.contains("its archive is gone"), "{e:?}");
    assert!(!archive.exists());
    fs::remove_file(pages_of(&archive)).unwrap();
    good(keep_there(&server, "A", &b.folder), "from the beginning");
    assert_eq!(numbers_in(&archive), [1]);
}

#[test]
fn what_is_listed() {
    let s = Scratch::new("listed");
    let (server, folder) = (s.join("server"), s.join("in"));
    save(folder.join("a.txt"), "something");
    fs::create_dir_all(server.join("folder.furl.x")).unwrap();
    save(server.join("notes.txt"), "nothing");
    // a folder is no backup, whatever it is called, and nobody can make one with its name
    fs::create_dir_all(server.join("Photos.furl")).unwrap();
    fs::create_dir_all(server.join("Videos.FURL")).unwrap();
    let link = || connect(&server);
    assert_eq!(link().list().unwrap(), []);
    for r in [link().open("Photos"), link().begin("Photos")] {
        assert!(r.is_err_and(|e| e.code == Errc::NotFound && e.detail.contains("doesn't have this backup")));
    }
    assert!(link().begin_new("Photos").is_err_and(|e| e.detail.contains("Something else")));
    for name in ["Größe 日本", "b.2026", "A"] {
        good(keep_there(&server, name, &folder), name);
    }
    let size = |name: &str| fs::metadata(server.join(format!("{name}.furl"))).unwrap().len();
    let expected = ["A", "Größe 日本", "b.2026"].map(|name| Backup { name: name.into(), size: size(name) });
    let mut one = link();
    assert_eq!(one.list().unwrap(), expected);
    assert_eq!(one.list().unwrap(), expected, "as often as somebody wants");
    let far = one.open("b.2026").ok().unwrap();
    assert_eq!(far.size(), size("b.2026"));
    // Somebody has given it another name on the server. On Windows it is still the same one, whatever anybody wants to do with it, and on Linux it's none.
    fs::rename(server.join("A.furl"), server.join("A.FURL")).unwrap();
    let same = &expected[usize::from(cfg!(not(windows)))..];
    assert_eq!(link().list().unwrap(), same);
    for r in [link().open("A"), link().open("a"), link().begin("A")] {
        assert!(r.map_or_else(|e| e.code == Errc::NotFound, |_| cfg!(windows)));
    }
    if cfg!(windows) {
        assert!(link().begin_new("A").is_err_and(|e| e.code == Errc::AlreadyExists));
        good(keep_there(&server, "A", &folder), "another version");
        assert_eq!(numbers_in(&server.join("A.furl")), [1, 2]);
    }
    fs::rename(server.join("A.FURL"), server.join("A.furl")).unwrap();
    // as many as there can be, and no more, by the same rule
    let small = load(server.join("A.furl"));
    let ending = |i: usize| if cfg!(windows) && i.is_multiple_of(2) { "FURL" } else { "furl" };
    (0..MOST_BACKUPS - 3).for_each(|i| save(server.join(format!("{i} {}.{}", "ü".repeat(95), ending(i))), &small));
    assert_eq!(link().list().unwrap().len(), MOST_BACKUPS);
    let e = link().begin_new("one more").err().unwrap();
    assert!(e.detail.contains("too many different backups"), "{e:?}");
    assert!(link().begin("A").is_ok());
    // a folder that cannot be read has not lost its archives
    assert!(connect(&server.join("nowhere")).list().is_err());
}

/// The connection breaks after any number of bytes, on the way there or back. The PC always hears the same, all versions are what they were or there is one more, and the next one can go on.
#[test]
fn a_line_that_breaks_anywhere() {
    let s = Scratch::new("breaks-anywhere");
    let b = base(&s, "breaks", 2, &[]);
    let (was, before) = (load(&b.before), versions_of(&s, &b.before));
    let now = files_in(&b.folder);
    let on = |up: usize, down: usize| {
        let server = s.fresh();
        save(server.join("A.furl"), &was);
        let (here, there) = line();
        let sent = [here.sent(), there.sent()];
        let served = Served::on(here.breaks_after(up), serve_at(there.breaks_after(down), &server), "A", Wants::ToAdd);
        let r = served.and_then(|served| {
            let path = server.join("far.furl");
            mount(&path, Arc::new(served));
            let r = snapshot(&path, &inputs_in(&b.folder), &at_level(Level::Fast), NO_PROGRESS, &never());
            unmount(&path);
            r
        });
        (r, sent.map(|x| x.load(Relaxed)), server)
    };
    let (r, [up, down], _) = on(usize::MAX, usize::MAX);
    good(r, "all of it");
    println!("{up} bytes there and {down} back");
    let mut rng = Rng::new("breaks");
    let mut cases: Vec<(usize, usize)> = Vec::new();
    // the last thing that goes there is the page, and what comes back after that is how it went, and the page once more
    for (total, near) in [(up, 3 * PAGE), (down, 5 * PAGE)] {
        let mut some: Vec<usize> = [0, 1, 15, 16, 17, 20, 21, 22, 30, total - 1].to_vec();
        some.extend((0..or_long(30, 600)).map(|_| rng.below(total)));
        some.extend((0..or_long(30, 600)).map(|_| total - 1 - rng.below(near.min(total))));
        cases.extend(
            some.into_iter().map(|n| if total == up && near == 3 * PAGE { (n, usize::MAX) } else { (usize::MAX, n) }),
        );
    }
    let done = AtomicUsize::new(0);
    side_by_side(&cases, |&(up, down)| {
        let what = format!("{up} bytes there and {down} back");
        let (r, _, server) = on(up, down);
        let archive = server.join("A.furl");
        let there = numbers_in(&archive);
        match &r {
            Err(e) => assert_eq!((e.code, e.os_code, &e.detail[..]), (Errc::Io, 0, LOST), "{what}"),
            Ok(_) => assert_eq!(there, [1, 2, 3], "{what}"),
        }
        let versions = versions_of(&s, &archive);
        assert!(before.iter().all(|(n, files)| versions[n] == *files), "{what}");
        if there.len() == 3 {
            done.fetch_add(1, Relaxed);
            assert!(versions[&3] == now, "{what}: half a version");
        } else {
            assert!(there == [1, 2] && load(&archive) == was, "{what}: something is left behind");
        }
        good(keep_there(&server, "A", &b.folder), &what);
        assert!(versions_of(&s, &archive)[&(there.len() as u32 + 1)] == now, "{what}");
        remove_all(&server).unwrap();
    });
    let done = done.into_inner();
    assert!(done > 5 && done < cases.len() - 20, "{done} of {}", cases.len());
}

/// Somebody has taken over the server, or it has gone mad. The PC hears nothing but that the connection is lost, or what the server gives as a reason, and nobody falls over.
#[test]
fn a_server_that_lies() {
    /// Answers every request with this, whatever it was.
    fn liar(hello: Vec<u8>, answer: Vec<u8>) -> End {
        let (here, mut there) = line();
        std::thread::spawn(move || {
            _ = there.write_all(&hello);
            let mut some = [0; 5000];
            _ = there.read_exact(&mut some[..Hello::SIZE]);
            while there.read(&mut some).is_ok_and(|n| n != 0) && there.write_all(&answer).is_ok() {}
        });
        here
    }
    let hello = |h: Hello| h.pack().to_vec();
    let own = || hello(Hello::OWN);
    let answer = |kind: u8, claims: usize, body: &[u8]| [&[kind][..], &(claims as u32).to_le_bytes(), body].concat();
    let is_lost = |e: Error, what: &str| assert_eq!((e.code, e.os_code, &e.detail[..]), (Errc::Io, 0, LOST), "{what}");
    for (what, bytes) in [
        ("nothing", vec![]),
        ("something else", b"HTTP/1.1 400 Bad Request\r\n".to_vec()),
        ("half", own()[..9].to_vec()),
    ] {
        let (here, mut there) = line();
        there.write_all(&bytes).unwrap();
        drop(there);
        is_lost(Link::new(here).err().unwrap(), what);
    }
    for (other, words) in [
        (Hello { protocol: 9, oldest: 9, ..Hello::OWN }, "Update Furl on this PC."),
        (Hello { format: 4, ..Hello::OWN }, "Update Furl on the server."),
        (Hello { protocol: 0, oldest: 0, ..Hello::OWN }, "Update Furl on the server."),
    ] {
        let e = Link::new(liar(hello(other), vec![])).err().unwrap();
        assert!(e.code == Errc::Unsupported && e.detail.ends_with(words), "{e:?}");
    }
    let size = 100_000u64.to_le_bytes();
    // a number has eight bytes
    for n in [0, 1, 7, 9, 5000] {
        is_lost(Link::new(liar(own(), answer(0, n, &vec![1; n]))).unwrap().open("A").err().unwrap(), "no number");
    }
    // more than anybody has asked for
    let far = Link::new(liar(own(), answer(0, 8, &size))).unwrap().open("A").ok().unwrap();
    assert_eq!((far.size(), far.read_at(0, &mut [0; 8]).unwrap()), (100_000, 8));
    is_lost(far.read_at(0, &mut [0; 7]).unwrap_err(), "more than there is room for");
    is_lost(far.read_at(0, &mut [0; 8]).unwrap_err(), "and it is over");
    is_lost(far.write_at(100_000, b"x").unwrap_err(), "for whatever it is");
    let far = Link::new(liar(own(), answer(0, 8, &size))).unwrap().begin("A").ok().unwrap();
    is_lost(far.write_at(100_000, b"x").unwrap_err(), "there is nothing to say about that");
    // a message without an end
    is_lost(Link::new(liar(own(), answer(0, 1 << 31, b"x"))).unwrap().list().unwrap_err(), "endless");
    is_lost(Link::new(liar(own(), answer(3, 1 << 31, b"x"))).unwrap().list().unwrap_err(), "endless reasons");
    // lists that end in the middle of something
    let entry = [&size[..], &[3], b"abc"].concat();
    for n in 1..entry.len() {
        is_lost(Link::new(liar(own(), answer(0, n, &entry[..n]))).unwrap().list().unwrap_err(), "half an entry");
    }
    let mut link = Link::new(liar(own(), answer(0, 24, &entry.repeat(2)))).unwrap();
    assert_eq!(link.list().unwrap().len(), 2);
    // reasons that it gives, and some that nobody has heard of
    for kind in 1..=255 {
        let words = b"Because\x1b[2J\r\nI say so.";
        let mut link = Link::new(liar(own(), answer(kind, words.len(), words))).unwrap();
        for _ in 0..2 {
            let e = link.list().unwrap_err();
            assert!((e.code, e.os_code) != (Errc::Io, 0) && e.detail == "Because[2JI say so.", "{e:?}");
        }
    }
    // Furl itself never does this, so the answer comes from here
    let far = Link::new(liar(own(), answer(0, 8, &size))).unwrap().begin("A").ok().unwrap();
    for (at, n) in [
        (0, 64),
        (0, PAGE),
        (64, PAGE),
        (PAGE as u64, 64),
        (PAGE as u64, 2 * PAGE),
        (PAGE as u64 + 1, PAGE),
        (3 * PAGE as u64 - 1, 1),
    ] {
        assert_eq!(far.write_at(at, &vec![0; n]).unwrap_err().code, Errc::Unsupported, "{n} bytes at {at}");
    }
    assert_eq!(far.set_size(5).unwrap_err().code, Errc::Unsupported);
    assert!(far.set_size(100_000).is_ok());
}

/// Nobody begins from the beginning without knowing: a backup that has to be there and one that must not be are two requests.
#[test]
fn a_new_one_or_one_that_is_there() {
    let s = Scratch::new("new-or-there");
    let b = base(&s, "new", 2, &[]);
    let server = s.join("server");
    save(server.join("There.furl"), load(&b.before));
    let ask = |name: &str, wants| Served::new(&server, name, wants);
    assert_eq!(ask("Gone", Wants::ToAdd).err().unwrap().code, Errc::NotFound);
    assert_eq!(ask("Gone", Wants::ToRead).err().unwrap().code, Errc::NotFound);
    assert_eq!(files_in(&server).len(), 1, "and nobody has made one because of that");
    let e = ask("There", Wants::ANewOne).err().unwrap();
    assert!(e.code == Errc::AlreadyExists && load(server.join("There.furl")) == load(&b.before), "{e:?}");
    // several want to make it at the same time, and only one of them has
    let made: Vec<_> = std::thread::scope(|scope| {
        let all: Vec<_> = (0..6).map(|_| scope.spawn(|| ask("New", Wants::ANewOne).map(|x| x.size()))).collect();
        all.into_iter().map(|x| x.join().unwrap()).collect()
    });
    let (done, refused): (Vec<_>, Vec<_>) = made.into_iter().partition(|x| x.is_ok());
    assert!(done.len() == 1 && done[0] == Ok(FIRST_DATA), "{done:?}");
    assert!(refused.iter().all(|x| matches!(x, Err(e) if e.code == Errc::AlreadyExists)), "{refused:?}");
    // if nothing came of its first version, it is there all the same
    good(keep_there(&server, "New", &b.folder), "the first version");
    assert_eq!(numbers_in(&server.join("New.furl")), [1]);
}

/// The server wants to take versions out of an archive, and a PC has it open: it can finish, but not for ever.
#[test]
fn alone_with_an_archive() {
    let s = Scratch::new("alone-with");
    let b = base(&s, "alone", 3, &[]);
    let (folder, was) = (s.join("root/pc"), load(&b.before));
    let archive = folder.join("Documents.furl");
    save(&archive, &was);
    save(folder.join("Other.furl"), &was);
    let server = Server::new(&s.join("root"));
    let less = |n: u32| forget(&archive, &[n], &at_level(Level::Fast), NO_PROGRESS, &never());
    let is_in_use = |r: Result<()>| r.is_err_and(|e| e.code == Errc::AccessDenied && IN_USE.contains(&e.os_code));
    let long = Duration::from_secs(60);

    // nobody is there, and nobody gets in meanwhile
    let alone = good(server.alone_with(&archive, long), "nobody is there");
    let mut rogue = Rogue::at(&server, &folder);
    for ask in [Ask::Open, Ask::Begin, Ask::New] {
        let (said, words) = rogue.ask(ask, b"Documents").unwrap();
        assert!(said == Said::InUse as u8 && String::from_utf8_lossy(&words).contains("Try again later."), "{ask:?}");
    }
    assert!(rogue.try_to(Ask::Open, b"Other").is_ok(), "that is another one");
    assert!(is_in_use(server.alone_with(&archive, long).map(|_| ())), "somebody else is at it");
    good(less(1), "without the first one");
    drop(alone);
    let now = load(&archive);
    let size = now.len() as u64;

    // Somebody keeps it open for ever, whatever he does with it, and however he spells it. He has some time, and then his connection ends. What he has added so far is gone.
    let spellings: &[&[u8]] = if cfg!(windows) { &[b"Documents", b"DOCUMENTS", b"documentS"] } else { &[b"Documents"] };
    for (i, name) in spellings.iter().enumerate() {
        let mut reader = Rogue::at(&server, &folder);
        reader.try_to(Ask::Open, name).unwrap();
        let mut writer = Rogue::at(&server, &folder);
        writer.try_to(Ask::Begin, name).unwrap();
        writer.add(size, &[1; 100_000]).unwrap();
        // whoever cleans up can write the path in another way as well
        let text = archive.to_str().unwrap().replace(std::path::MAIN_SEPARATOR, "/./");
        let same = if i == 0 { PathBuf::from(text) } else { archive.clone() };
        let began = Instant::now();
        let alone = good(server.alone_with(&same, Duration::from_millis(300)), "after a while");
        assert!(began.elapsed() >= Duration::from_millis(300) && began.elapsed() < Duration::from_secs(20));
        assert!(load(&archive) == now, "{i}");
        assert!(reader.ask(Ask::Read, &[0; 12]).is_err() && writer.ask(Ask::List, b"").is_err());
        // others are not disturbed by that
        assert_eq!(rogue.try_to(Ask::Read, &[&[0; 8][..], &4u32.to_le_bytes()].concat()), Ok(b"FURL".to_vec()));
        drop(alone);
        // and he can begin again
        let mut again = Rogue::at(&server, &folder);
        assert_eq!(again.try_to(Ask::Begin, name).unwrap(), size.to_le_bytes());
    }

    // A PC that is only slow gets done. Nobody else gets in before it's the server's turn.
    let (here, there) = line();
    let served = Served::on(here, serve_for(&server, there, &folder), "Documents", Wants::ToAdd).unwrap();
    std::thread::scope(|scope| {
        let (server, archive, folder, less) = (&server, &archive, &folder, &less);
        let clean_up = scope.spawn(move || {
            let alone = good(server.alone_with(archive, Duration::from_secs(60)), "as soon as it is done");
            let there = numbers_in(archive);
            good(less(2), "without the second one");
            drop(alone);
            there
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(!clean_up.is_finished());
        assert!(Rogue::at(server, folder).try_to(Ask::Open, b"Documents").is_err_and(|e| e.contains("in use")));
        good(keep_on(served, folder, "Documents", &b.folder), "a slow one");
        assert_eq!(clean_up.join().unwrap(), [2, 3, 4], "its version is there");
    });
    assert_eq!(numbers_in(&archive), [3, 4]);
    assert!(versions_of(&s, &archive)[&4] == files_in(&b.folder));
}

/// What the owner of the server hears of: somebody sends what Furl never does, and archives that nothing can be added to.
#[test]
fn what_the_owner_hears() {
    let s = Scratch::new("news");
    let b = base(&s, "news", 2, &[]);
    let root = s.join("root");
    let server = Server::new(&root);
    for (pc, name) in [("one", "A"), ("one", "B"), ("two", "A"), ("nobody", "A")] {
        save(root.join(pc).join(format!("{name}.furl")), load(&b.before));
        if pc != "nobody" {
            save(root.join(pc).join(FINGERPRINT), to_text(&[pc.len() as u8 + pc.as_bytes()[0]; 32]));
        }
    }
    assert!(server.news().is_empty() && good(server.stuck(), "look").is_empty());
    let (one, archive) = (root.join("one"), root.join("one/A.furl"));
    let parcel = Forged::new(&b.before, &b.after).put_together();
    let mut rogue = Rogue::at(&server, &one);
    rogue.try_to(Ask::Begin, b"A").unwrap();
    rogue.try_to(Ask::Commit, &parcel.page()).unwrap_err();
    let news = server.news();
    assert!(
        matches!(&news[..], [News::Refused { archive: x, why }] if *x == archive && why.contains(ENDS_ELSEWHERE)),
        "{news:?}"
    );
    // mistakes that are nobody's fault, or say nothing about the archive
    rogue.try_to(Ask::Begin, b"none").unwrap_err();
    rogue.try_to(Ask::New, b"A").unwrap_err();
    rogue.try_to(Ask::Add, b"").unwrap_err();
    // nor is it if a backup is too large for a small server
    let mut large = parcel.clone();
    large.ledger.groups[0].plain = 1 << 50;
    rogue.try_to(Ask::Begin, b"A").unwrap();
    rogue.add(large.from, &large.data).unwrap();
    assert!(rogue.try_to(Ask::Commit, &large.page()).unwrap_err().contains(NO_MEMORY));
    assert!(server.news().is_empty());
    // while somebody takes versions out nobody can look, but nothing is wrong
    let busy = io::File::open_to_change(&archive, true).unwrap();
    assert!(good(server.stuck(), "look").is_empty());
    assert_eq!(rogue.ask(Ask::Open, b"A").unwrap().0, Said::InUse as u8);
    drop(busy);
    // the newest version cannot be read
    let mut bytes = load(&b.before);
    let end = bytes.len();
    bytes[end - 5] ^= 1;
    save(&archive, &bytes);
    rogue.try_to(Ask::Begin, b"A").unwrap_err();
    assert_eq!(server.news(), [News::Stuck { archive: archive.clone() }]);
    let stuck = good(server.stuck(), "look");
    assert!(stuck.len() == 1 && stuck[0].0 == archive && stuck[0].1.code == Errc::Corrupt, "{stuck:?}");
    assert!(load(&archive) == bytes);
}

/// What a stranger hears from the server, and what the server knows afterwards.
fn meet_with(
    server: &Arc<Server>, pc: Fingerprint, own: Fingerprint,
) -> (End, std::thread::JoinHandle<std::io::Result<()>>) {
    let (here, mut there) = line();
    let visit = server.enter(there.hang_up()).unwrap();
    (here, std::thread::spawn(move || meet(&mut there, &visit, &pc, &own, true)))
}
/// Somebody types a code on this PC. `own`: how it sees the server.
fn pair_with(server: &Arc<Server>, pc: Fingerprint, own: Fingerprint, code: &Code, name: &str) -> Result<()> {
    let (here, met) = meet_with(server, pc, own);
    let r = Link::new(here).unwrap().pair(code, name, &pc, &own);
    _ = met.join().unwrap();
    r
}
const OWN: Fingerprint = [9; 32];
const NO_CODE: &str = "doesn't work any more";
/// The server shows a code, and somebody types it. After that both know each other, and the code is worth nothing.
#[test]
fn the_right_code() {
    let s = Scratch::new("right-code");
    let server = Server::new(s.path());
    let pair = |n: u8, code: &Code, name: &str| pair_with(&server, [n; 32], OWN, code, name);
    let e = pair(1, &Code::typed("K7QF-2MXR").unwrap(), "Laptop").unwrap_err();
    assert!(!server.is_inviting() && e.detail.contains(NO_CODE), "nobody has asked for a code: {e:?}");
    let code = server.invite().unwrap();
    assert!(server.is_inviting());
    pair(1, &code, "Laptop").unwrap();
    assert!(!server.is_inviting());
    assert_eq!(server.pcs().unwrap(), [Pc { fingerprint: [1; 32], folder: s.join("Laptop"), only_reads: false }]);
    assert!(pair(2, &code, "Another").is_err_and(|e| e.detail.contains(NO_CODE)), "it works once");
    // a new code takes the place of the one before, and somebody can change his mind
    let (old, new) = (server.invite().unwrap(), server.invite().unwrap());
    assert!(pair(2, &old, "Another").is_err() && server.is_inviting());
    pair(2, &new, "Another").unwrap();
    let code = server.invite().unwrap();
    server.stop_inviting();
    assert!(!server.is_inviting() && pair(3, &code, "Three").is_err());
    assert_eq!(server.pcs().unwrap().len(), 2);
    assert_eq!(server.news(), [News::WrongCode { left: 4 }], "but for the old code, nobody has guessed");
}
/// A PC is gone, and its key with it. The owner of the server shows a code for its backups, and somebody reads them. He sees those of no other PC, can't change anything, and leaves nothing behind.
#[test]
fn somebody_reads_what_a_lost_pc_has_saved() {
    let s = Scratch::new("lost-pc");
    let root = s.join("root");
    fs::create_dir_all(&root).unwrap();
    let server = Server::new(&root);
    for (n, name) in [(1, "Laptop"), (2, "Desktop")] {
        pair_with(&server, [n; 32], OWN, &server.invite().unwrap(), name).unwrap();
        let mut c = Content::new(name);
        some_files(&s.join(name), &mut c, 3, 50_000);
        good(keep_there(&root.join(name), if n == 1 { "Documents" } else { "Secret" }, &s.join(name)), name);
    }
    let all = || files_in(&root);
    let (before, laptop) = (all(), server.who_is(&[1; 32]).unwrap().unwrap());
    let visit_with = |n: u8, code: &Code| {
        let (here, met) = meet_with(&server, [n; 32], OWN);
        let r = Link::new(here).unwrap().visit(code, &[n; 32], &OWN);
        _ = met.join().unwrap();
        r.map_err(|e| e.detail)
    };
    // no code opens what the other one is for, and whoever has mixed them up can still use it for the right thing
    let code = server.invite().unwrap();
    assert!(visit_with(7, &code).unwrap_err().contains("connects a new PC") && server.is_inviting());
    let code = server.invite_reader(&laptop).unwrap();
    let e = pair_with(&server, [7; 32], OWN, &code, "Thief").unwrap_err().detail;
    assert!(e.contains("is for restoring a PC") && server.is_inviting(), "{e}");
    assert!(server.who_is(&[7; 32]).unwrap().is_none() && server.readers().is_empty() && server.news().is_empty());
    let wrong = Code::typed(if code.to_string() == "AAAA-AAAA" { "BBBB-BBBB" } else { "AAAA-AAAA" }).unwrap();
    assert!(visit_with(7, &wrong).unwrap_err().contains("isn't the code"));
    assert_eq!(server.news(), [News::WrongCode { left: 3 }], "the try for something else has counted as well");

    visit_with(7, &code).unwrap();
    assert!(visit_with(8, &code).unwrap_err().contains(NO_CODE), "it works once");
    assert_eq!(server.news(), [News::Reader { folder: laptop.folder.clone() }]);
    assert_eq!(server.readers(), std::slice::from_ref(&laptop.folder));
    let reader = server.who_is(&[7; 32]).unwrap().unwrap();
    assert!(reader.only_reads && reader.folder == laptop.folder && server.pcs().unwrap().len() == 2);
    let mut rogue = Rogue::who_is(&server, reader.clone());
    let list = rogue.try_to(Ask::List, b"").unwrap();
    let text = String::from_utf8_lossy(&list).into_owned();
    assert!(text.contains("Documents") && !text.contains("Secret"), "{text:?}");
    for name in ["Secret", "../Desktop/Secret", "..\\Desktop\\Secret"] {
        assert!(rogue.try_to(Ask::Open, name.as_bytes()).is_err(), "{name}");
    }
    let bytes = load(laptop.folder.join("Documents.furl"));
    assert_eq!(rogue.try_to(Ask::Open, b"Documents").unwrap(), (bytes.len() as u64).to_le_bytes());
    let some = [&100u64.to_le_bytes()[..], &5000u32.to_le_bytes()].concat();
    assert!(rogue.try_to(Ask::Read, &some).unwrap() == bytes[100..5100]);
    // everything else, also with what would be right for the PC itself, and with a file open
    for ask in Ask::ALL.into_iter().filter(|x| !matches!(x, Ask::List | Ask::Open | Ask::Read)) {
        for body in [&b""[..], b"Documents", b"New one", &[0; 16], &[0; PAGE]] {
            if body.len() <= ask.most() {
                let e = rogue.try_to(ask, body).unwrap_err();
                assert!(e.contains("can only read"), "{ask:?}: {e}");
            }
        }
    }
    drop(rogue);
    assert!(all() == before, "he has left something behind");

    // the PC itself goes on as if nobody was there, also if it has been found again
    assert!(!server.who_is(&[1; 32]).unwrap().unwrap().only_reads);
    // the owner of the server ends it, while somebody is connected
    let mut rogue = Rogue::who_is(&server, reader.clone());
    assert!(rogue.try_to(Ask::List, b"").is_ok());
    server.end_reading(&root.join("Desktop"));
    assert!(rogue.try_to(Ask::List, b"").is_ok() && server.readers().len() == 1, "that was another one");
    server.end_reading(&laptop.folder);
    assert!(rogue.try_to(Ask::List, b"").is_err() && server.who_is(&[7; 32]).unwrap().is_none());
    drop(rogue);
    // nobody writes it down, so it is also over when the server starts anew
    visit_with(7, &server.invite_reader(&laptop).unwrap()).unwrap();
    assert!(Server::new(&root).who_is(&[7; 32]).unwrap().is_none());
    // somebody who reads can become a PC of his own, which has nothing to do with the other one
    pair_with(&server, [7; 32], OWN, &server.invite().unwrap(), "New laptop").unwrap();
    let new = server.who_is(&[7; 32]).unwrap().unwrap();
    assert!(!new.only_reads && new.folder == root.join("New laptop"));
    visit_with(6, &server.invite_reader(&laptop).unwrap()).unwrap();
    server.forget(&laptop.fingerprint).unwrap();
    assert!(server.who_is(&[6; 32]).unwrap().is_none() && server.readers().is_empty());
}

/// A PC is gone, and a new one goes on with its backups: the owner of the server shows a code for that. No other code leads there, and the old key is worth nothing afterwards.
#[test]
fn a_new_pc_for_the_backups_of_an_old_one() {
    let s = Scratch::new("new-pc");
    let root = s.join("root");
    fs::create_dir_all(&root).unwrap();
    let server = Server::new(&root);
    for (n, name) in [(1, "Laptop"), (2, "Desktop")] {
        pair_with(&server, [n; 32], OWN, &server.invite().unwrap(), name).unwrap();
        some_files(&s.join(name), &mut Content::new(name), 3, 50_000);
        good(keep_there(&root.join(name), "Documents", &s.join(name)), name);
    }
    let folder_of = |n: u8| server.who_is(&[n; 32]).unwrap().map(|x| x.folder);
    let (laptop, desktop) = (root.join("Laptop"), root.join("Desktop"));
    let old = server.who_is(&[1; 32]).unwrap().unwrap();
    let archive = load(laptop.join("Documents.furl"));
    // an ordinary code never leads to another PC, whatever a PC calls itself
    for (n, name) in [(3, "Laptop"), (4, "laptop"), (5, "Desktop")] {
        pair_with(&server, [n; 32], OWN, &server.invite().unwrap(), name).unwrap();
        let own = folder_of(n).unwrap();
        assert!(
            own != laptop
                && own != desktop
                && server.backups_of(&server.who_is(&[n; 32]).unwrap().unwrap()).unwrap().is_empty()
        );
    }
    for name in ["..", "../Laptop", "Laptop/../Desktop"] {
        assert!(pair_with(&server, [6; 32], OWN, &server.invite().unwrap(), name).is_err());
    }
    // nor does one for reading, and with this one nobody can read
    let code = server.invite_reader(&old).unwrap();
    assert!(pair_with(&server, [6; 32], OWN, &code, "New").is_err() && folder_of(6).is_none());
    let code = server.invite_successor(&old).unwrap();
    let (here, met) = meet_with(&server, [6; 32], OWN);
    assert!(Link::new(here).unwrap().visit(&code, &[6; 32], &OWN).is_err());
    _ = met.join().unwrap();
    assert!(server.readers().is_empty() && folder_of(1) == Some(laptop.clone()), "nothing has happened so far");
    _ = server.news();

    // somebody is connected with the old key, and somebody reads with a code
    let mut before = Rogue::who_is(&server, old.clone());
    assert!(before.try_to(Ask::List, b"").is_ok());
    pair_with(&server, [6; 32], OWN, &code, "New").unwrap();
    assert!(before.try_to(Ask::List, b"").is_err(), "his connection has ended");
    drop(before);
    assert_eq!((folder_of(6), folder_of(1), folder_of(2)), (Some(laptop.clone()), None, Some(desktop.clone())));
    assert_eq!(server.news(), [News::HandedOver { folder: laptop.clone() }]);
    assert!(load(laptop.join("Documents.furl")) == archive && !root.join("New").exists());
    assert!(pair_with(&server, [7; 32], OWN, &code, "Another").unwrap_err().detail.contains(NO_CODE), "it works once");
    // also after the server has started anew
    let again = Server::new(&root);
    assert!(again.who_is(&[1; 32]).unwrap().is_none() && again.who_is(&[6; 32]).unwrap().unwrap().folder == laptop);

    // One that has come with an ordinary code and has nothing here so far loses only its empty folder. But nobody's backups are left without a PC by mistake.
    let empty = folder_of(3).unwrap();
    let newer = server.who_is(&[6; 32]).unwrap().unwrap();
    pair_with(&server, [3; 32], OWN, &server.invite_successor(&newer).unwrap(), "Laptop").unwrap();
    assert!(folder_of(3) == Some(laptop.clone()) && !empty.exists() && folder_of(6).is_none());
    let now = server.who_is(&[3; 32]).unwrap().unwrap();
    let e = pair_with(&server, [2; 32], OWN, &server.invite_successor(&now).unwrap(), "Desktop").unwrap_err().detail;
    assert!(e.contains("backups of its own") && e.contains("Desktop"), "{e}");
    assert!(folder_of(2) == Some(desktop) && folder_of(3) == Some(laptop.clone()));
    // the owner changes his mind, or has removed the PC
    let code = server.invite_successor(&now).unwrap();
    server.forget(&now.fingerprint).unwrap();
    assert!(pair_with(&server, [8; 32], OWN, &code, "Late").is_err() && folder_of(8).is_none());
}

/// The owner of the server has shown a code for the backups of a PC, and then changes his mind: he ends the reading, or removes the PC. Nobody can use that code any more.
#[test]
fn a_code_goes_with_its_pc() {
    let s = Scratch::new("code-goes");
    let root = s.join("root");
    fs::create_dir_all(&root).unwrap();
    let server = Server::new(&root);
    for (n, name) in [(1, "Laptop"), (2, "Desktop")] {
        pair_with(&server, [n; 32], OWN, &server.invite().unwrap(), name).unwrap();
    }
    let [desktop, laptop] = &server.pcs().unwrap()[..] else { panic!("two PCs") };
    let visit_with = |n: u8, code: &Code| {
        let (here, met) = meet_with(&server, [n; 32], OWN);
        let r = Link::new(here).unwrap().visit(code, &[n; 32], &OWN);
        _ = met.join().unwrap();
        r.map_err(|e| e.detail)
    };
    let code = server.invite_reader(laptop).unwrap();
    server.end_reading(&desktop.folder);
    assert!(server.is_inviting(), "that is about another PC");
    server.end_reading(&laptop.folder);
    assert!(!server.is_inviting() && visit_with(7, &code).unwrap_err().contains(NO_CODE), "the reading is over");

    let code = server.invite_reader(laptop).unwrap();
    server.forget(&desktop.fingerprint).unwrap();
    assert!(server.is_inviting(), "that was another PC");
    server.forget(&laptop.fingerprint).unwrap();
    assert!(visit_with(7, &code).unwrap_err().contains(NO_CODE), "the PC is removed");
    // it goes at the very moment in which somebody types the code
    let code = server.invite_reader(laptop).unwrap();
    assert!(visit_with(7, &code).unwrap_err().contains(NO_CODE), "the code was there, and the PC isn't any more");
    assert!(server.readers().is_empty() && server.who_is(&[7; 32]).unwrap().is_none());
    // the one for a new PC has nothing to do with all that
    let code = server.invite().unwrap();
    server.end_reading(&laptop.folder);
    pair_with(&server, [3; 32], OWN, &code, "New laptop").unwrap();
}

/// A line to a server for somebody who may only read there. `breaks`: after how many bytes from the server it is gone, for one connection after the other. 0: nobody gets through at all. Afterwards it lasts.
fn lines_that_break(server: &Arc<Server>, folder: &Path, breaks: Vec<usize>) -> (DialServer, Arc<AtomicUsize>) {
    let (server, tries) = (server.clone(), Arc::new(AtomicUsize::new(0)));
    let (pc, its) = (Pc { fingerprint: [5; 32], folder: folder.into(), only_reads: true }, tries.clone());
    let dial = move |_: Duration| {
        let bytes = breaks.get(its.fetch_add(1, Relaxed)).copied().unwrap_or(usize::MAX);
        if bytes == 0 {
            return Err(Error::new(Errc::NotFound, "nobody is there", ""));
        }
        let (here, there) = line();
        drop(serve_this(&server, there.breaks_after(bytes), pc.clone()));
        Link::new(here)
    };
    (Box::new(dial), tries)
}
/// A PC is restored over a network that breaks again and again. Every byte comes, each from its place, and nobody who reads hears of it.
#[test]
fn a_restore_over_lines_that_break() {
    let s = Scratch::new("lasting");
    let folder = s.join("root").join("Laptop");
    fs::create_dir_all(&folder).unwrap();
    let (disk, archive) = (s.join("C.img"), folder.join("Daily.furl"));
    let mut c = Content::new("lasting");
    let mut contents = c.make(Kind::Random, 9 << 20);
    for n in 1..=2 {
        contents[n << 20..][..1 << 20].copy_from_slice(&c.make(Kind::Random, 1 << 20));
        save(&disk, &contents);
        good(image(&archive, std::slice::from_ref(&disk), &at_level(Level::Fast), NO_PROGRESS, &never()), "an image");
    }
    let (server, bytes) = (Server::new(&s.join("root")), load(&archive));
    let how = || Persistence { patience: Duration::from_secs(60), ..Persistence::new(&never()) };
    let mut rng = Rng::from(7);
    let breaks: Vec<usize> = (0..30).map(|i| if i % 5 == 4 { 0 } else { 20_000 + rng.below(3 << 20) }).collect();

    // as a file, from several threads at once
    let (dial, tries) = lines_that_break(&server, &folder, breaks.clone());
    let far = Lasting::open(dial, None, "Daily", how()).unwrap();
    assert_eq!(far.size(), bytes.len() as u64);
    std::thread::scope(|scope| {
        for t in 0..4 {
            let (far, bytes) = (&far, &bytes);
            scope.spawn(move || {
                let mut rng = Rng::from(t);
                for _ in 0..12 {
                    let at = rng.below(bytes.len());
                    let mut to = vec![1; rng.below(3 << 20)];
                    let n = far.read_at(at as u64, &mut to).unwrap();
                    assert!(n == to.len().min(bytes.len() - at) && to[..n] == bytes[at..at + n]);
                }
            });
        }
    });
    assert!(tries.load(Relaxed) > 10, "the lines have hardly ever broken");
    drop(far);

    // and as the archive that the engine restores a disk from
    let (dial, tries) = lines_that_break(&server, &folder, breaks);
    let (path, to) = (s.join("far.furl"), s.join("new.img"));
    let how = how();
    mount(&path, Arc::new(Lasting::open(dial, None, "Daily", how.clone()).unwrap()));
    let options = RestoreOptions { version: Some(2), ..Default::default() };
    let done = restore(&path.join("C.vhdx"), &to, &options, None, &never());
    unmount(&path);
    good(done, "restore");
    assert!(load(&to) == contents, "the disk isn't what was saved");
    assert!(tries.load(Relaxed) > 2 && !how.is_trying.load(Relaxed), "{tries:?}");
}
/// How long it goes on trying, and what ends that earlier.
#[test]
fn a_line_that_stays_broken() {
    let s = Scratch::new("stays-broken");
    let root = s.join("root");
    let folder = root.join("Laptop");
    let mut c = Content::new("stays broken");
    some_files(&s.join("files"), &mut c, 3, 400_000);
    fs::create_dir_all(&folder).unwrap();
    good(keep_there(&folder, "Files", &s.join("files")), "a version");
    let (server, bytes) = (Server::new(&root), load(folder.join("Files.furl")));
    let lasting = |breaks: Vec<usize>, patience: u64, stop: &StopToken| {
        let how = Persistence { patience: Duration::from_millis(patience), ..Persistence::new(stop) };
        let (dial, tries) = lines_that_break(&server, &folder, breaks);
        (Lasting::open(dial, None, "Files", how.clone()).unwrap(), how.is_trying, tries)
    };
    let mut to = vec![0; bytes.len()];
    // the first connection is good for the start of the archive and no more
    const FIRST: usize = 13_000;

    let gone = || [vec![FIRST], vec![0; 1000]].concat();
    let (far, is_trying, tries) = lasting(gone(), 1000, &never());
    let began = Instant::now();
    let e = far.read_at(0, &mut to).unwrap_err();
    assert!(e.detail == LOST && e.code == Errc::Io && e.os_code == 0, "{e:?}");
    assert!((300..20_000).contains(&began.elapsed().as_millis()) && !is_trying.load(Relaxed), "{:?}", began.elapsed());
    // nobody has to wait for that twice
    let n = tries.load(Relaxed);
    assert!(n > 3 && far.read_at(0, &mut to).is_err() && tries.load(Relaxed) == n);
    // but whoever opens it anew needs no code for it
    let (far, ..) = lasting(Vec::new(), 1000, &never());
    assert!(far.read_at(0, &mut to).unwrap() == bytes.len() && to == bytes);

    // somebody doesn't want to wait any longer
    let stop = StopToken::new();
    let (far, is_trying, _) = lasting(gone(), 600_000, &stop);
    std::thread::scope(|scope| {
        let reads = scope.spawn(|| far.read_at(0, &mut vec![0; bytes.len()]).unwrap_err().code);
        assert!(soon(|| is_trying.load(Relaxed)), "people can see that it tries again");
        stop.stop();
        assert_eq!(reads.join().unwrap(), Errc::Cancelled);
    });
    assert!(!is_trying.load(Relaxed));

    // the server cleans up in there just then, and waits for nobody who isn't there
    let (far, is_trying, _) = lasting(vec![FIRST], 60_000, &never());
    let alone = server.alone_with(&folder.join("Files.furl"), Duration::ZERO).unwrap();
    std::thread::scope(|scope| {
        let reads = scope.spawn(|| far.read_at(0, &mut vec![0; bytes.len()]));
        assert!(soon(|| is_trying.load(Relaxed)));
        drop(alone);
        assert_eq!(reads.join().unwrap().unwrap(), bytes.len());
    });
    // and if it's another archive afterwards, nothing of that one gets in between
    let (far, ..) = lasting(vec![FIRST], 60_000, &never());
    save(s.join("files").join("new.txt"), "one more");
    good(keep_there(&folder, "Files", &s.join("files")), "another version");
    let e = far.read_at(0, &mut to).unwrap_err();
    assert!(e.detail.contains("has changed in the meantime"), "{e:?}");
    // the same if it isn't there any more
    let (far, ..) = lasting(vec![FIRST], 60_000, &never());
    fs::remove_file(folder.join("Files.furl")).unwrap();
    assert_eq!(far.read_at(0, &mut to).unwrap_err().code, Errc::NotFound);
}

/// What the PCs are called on the server.
#[test]
fn names_of_pcs() {
    let s = Scratch::new("names-of-pcs");
    let server = Server::new(s.path());
    // one of the same name, one that has forgotten the server, and one with a long name
    let long = "x".repeat(MOST_NAME);
    for (n, name, folder) in
        [(1, "Laptop", "Laptop"), (2, "Laptop", "Laptop (2)"), (1, "New name", "Laptop"), (3, &long, &long)]
    {
        pair_with(&server, [n; 32], OWN, &server.invite().unwrap(), name).unwrap();
        assert_eq!(server.who_is(&[n; 32]).unwrap().unwrap().folder, s.join(folder));
    }
    assert_eq!(server.pcs().unwrap().len(), 3);
    // names that lead somewhere else cost no try, as nobody can guess with them
    server.invite().unwrap();
    let only_there: &[&str] = if cfg!(windows) { &["nul", "a."] } else { &[] };
    for name in ["", "..", "a/b", "a\\b", "x:y", "\u{7f}", "\u{0}"].iter().chain(only_there) {
        let (mut here, met) = meet_with(&server, [4; 32], OWN);
        Hello::send(&mut here).unwrap();
        Hello::receive(&mut here).unwrap();
        let mut message = Message::default();
        message.begin(Ask::Pair as u8, 100).unwrap();
        message.add(&[0; 16]);
        message.add(name.as_bytes());
        message.send(&mut here).unwrap();
        assert_eq!(message.receive(&mut here, |_| Some(1000)).unwrap(), Said::No as u8);
        assert!(String::from_utf8_lossy(message.body()).contains("can't use the name"), "{name:?}");
        met.join().unwrap().unwrap();
    }
    let code = Code::typed("K7QF-2MXR").unwrap();
    let e = pair_with(&server, [4; 32], OWN, &code, &format!("{long}x")).unwrap_err();
    assert!(e.detail.contains("too long") && server.is_inviting() && server.news().is_empty());
    // without its file the server does not know a PC any more, and the backups stay
    save(s.join("Laptop/A.furl"), "a backup");
    fs::remove_file(s.join("Laptop").join(FINGERPRINT)).unwrap();
    assert!(server.who_is(&[1; 32]).unwrap().is_none() && s.join("Laptop/A.furl").exists());
}

/// Five wrong codes, one after the other or all at once: after that the right one does not work either, and the owner hears of it.
#[test]
fn wrong_codes() {
    let s = Scratch::new("wrong-codes");
    let server = Server::new(s.path());
    let code = server.invite().unwrap();
    let wrong = Code::typed(if code.to_string() == "AAAA-AAAA" { "BBBB-BBBB" } else { "AAAA-AAAA" }).unwrap();
    let try_it = |n: u8, code: &Code| pair_with(&server, [n; 32], OWN, code, "Guess").map_err(|e| e.detail);
    // eight at once, from different PCs, and three of them come too late
    let said: Vec<_> = std::thread::scope(|scope| {
        let all: Vec<_> = (0..8)
            .map(|n| {
                scope.spawn({
                    let (try_it, wrong) = (&try_it, &wrong);
                    move || try_it(n, wrong)
                })
            })
            .collect();
        all.into_iter().map(|x| x.join().unwrap().unwrap_err()).collect()
    });
    let count = |words: &str| said.iter().filter(|x| x.contains(words)).count();
    assert_eq!((count("isn't the code"), count(NO_CODE)), (5, 3), "{said:?}");
    assert!(!server.is_inviting() && try_it(1, &code).unwrap_err().contains(NO_CODE));
    let mut left: Vec<u32> =
        server.news().into_iter().map(|x| if let News::WrongCode { left } = x { left } else { 9 }).collect();
    left.sort_unstable();
    assert_eq!(left, [0, 1, 2, 3, 4]);
    assert!(server.pcs().unwrap().is_empty() && files_in(s.path()).is_empty());
}

/// Somebody is between the PC and the server, and has certificates of his own for both. What he hears from one side is worth nothing on the other, and if he says something himself, that is wrong.
#[test]
fn somebody_in_between() {
    let s = Scratch::new("in-between");
    let server = Server::new(s.path());
    let (pc, own, his) = ([1; 32], [2; 32], [3; 32]);
    let code = server.invite().unwrap();
    // he hands on every byte
    let (to_server, met) = meet_with(&server, his, own);
    let (here, there) = line();
    let pass = |mut from: End, mut to: End, n: usize| {
        let mut some = [0; 1000];
        for _ in 0..n {
            let n = from.read(&mut some).unwrap();
            to.write_all(&some[..n]).unwrap();
            std::mem::swap(&mut from, &mut to);
        }
    };
    let passes = std::thread::spawn(move || pass(there, to_server, 4));
    let e = Link::new(here).unwrap().pair(&code, "Mine", &pc, &his).unwrap_err();
    assert!(e.detail.contains("isn't the code"), "{e:?}");
    passes.join().unwrap();
    met.join().unwrap().unwrap();
    assert_eq!(server.news(), [News::WrongCode { left: 4 }]);
    assert!(server.pcs().unwrap().is_empty());
    // he plays the server himself: gives back what he has heard, or anything else
    for answer in [None, Some(vec![0; 16]), Some(vec![]), Some(vec![7; 15])] {
        let (here, mut there) = line();
        let plays = std::thread::spawn(move || {
            Hello::receive(&mut there).unwrap();
            Hello::send(&mut there).unwrap();
            let mut message = Message::default();
            message.receive(&mut there, |_| Some(1000)).unwrap();
            let answer = answer.unwrap_or_else(|| message.body()[..16].to_vec());
            message.begin(Said::Done as u8, 16).unwrap();
            message.add(&answer);
            message.send(&mut there).unwrap();
        });
        let e = Link::new(here).unwrap().pair(&code, "Mine", &pc, &his).unwrap_err();
        assert!(e.code == Errc::AccessDenied && e.detail.contains("doesn't know its own code"), "{e:?}");
        plays.join().unwrap();
    }
    // and the real one still works
    pair_with(&server, pc, own, &code, "Mine").unwrap();
}

/// Whoever is not known can say a code and nothing else, and only once.
#[test]
fn what_a_stranger_can_say() {
    let s = Scratch::new("stranger");
    save(s.join("PC/A.furl"), "a backup");
    save(s.join("PC").join(FINGERPRINT), to_text(&[1; 32]));
    let server = Server::new(s.path());
    let was = files_in(s.path());
    let own = [9; 32];
    let say = |kind: u8, body: &[u8], is_certain: bool| {
        let (mut here, mut there) = line();
        let visit = server.enter(there.hang_up()).unwrap();
        let met = std::thread::spawn(move || meet(&mut there, &visit, &[2; 32], &own, is_certain));
        Hello::send(&mut here).unwrap();
        Hello::receive(&mut here).unwrap();
        _ = here.write_all(&[&[kind][..], &(body.len() as u32).to_le_bytes(), body].concat());
        let mut message = Message::default();
        let said = message
            .receive(&mut here, |_| Some(1000))
            .map(|said| (said, String::from_utf8_lossy(message.body()).into_owned()));
        // whatever that was, there is nothing after it
        _ = here.write_all(&[Ask::List as u8, 0, 0, 0, 0]);
        assert_eq!(here.read(&mut [0; 10]).unwrap(), 0);
        _ = met.join().unwrap();
        said.ok()
    };
    for (ask, body) in
        [(Ask::List, &b""[..]), (Ask::Open, b"A"), (Ask::Begin, b"A"), (Ask::New, b"B"), (Ask::Read, &[0; 12])]
    {
        let (said, words) = say(ask as u8, body, true).unwrap();
        assert!(said == Said::No as u8 && words.contains("doesn't know this PC"), "{ask:?}: {words}");
    }
    let (said, words) = say(Ask::Pair as u8, &[0; 15], true).unwrap();
    assert!(said == Said::No as u8 && words.contains("didn't understand"), "{words}");
    for (kind, size) in [(Ask::Add as u8, 20), (Ask::Commit as u8, PAGE), (0, 0), (99, 5), (Ask::Pair as u8, 500)] {
        assert_eq!(say(kind, &vec![0; size], true), None, "{kind}");
    }
    // its disk is away: nobody has to believe that the server has forgotten him
    for (ask, body) in [(Ask::List, &b""[..]), (Ask::Pair, &[b'x'; 20])] {
        let (said, words) = say(ask as u8, body, false).unwrap();
        assert!(said == Said::No as u8 && words.contains("can't read which PCs it knows"), "{ask:?}: {words}");
    }
    assert!(files_in(s.path()) == was && server.news().is_empty());
    // The same if there is a fingerprint that nobody can read: it could be his. Those that it can read are known.
    fs::create_dir_all(s.join("Damaged").join(FINGERPRINT)).unwrap();
    assert!(server.who_is(&[2; 32]).is_err() && server.pcs().unwrap().len() == 1);
    assert_eq!(server.who_is(&[1; 32]).unwrap().unwrap().folder, s.join("PC"));
    fs::remove_dir_all(s.join("Damaged")).unwrap();
    // but not if there is something else in it, or if that is no folder of a PC at all
    save(s.join("Other").join(FINGERPRINT), "\u{fffd}something else");
    save(s.join("a file"), "");
    assert!(server.who_is(&[2; 32]).unwrap().is_none() && server.pcs().unwrap().len() == 1);
    let nowhere = Server::new(&s.join("nowhere"));
    assert!(nowhere.pcs().is_err() && nowhere.who_is(&[1; 32]).is_err() && nowhere.stuck().is_err());
}

/// Old versions go by the clock of the server, whatever the PC says about its own, and only if nothing looks as if somebody had encrypted all files over there.
#[test]
fn old_versions_go_by_the_servers_rule() {
    const DAY: u64 = 24 * 3600 * 10_000_000;
    let (s, mut c) = (Scratch::new("tidy"), Content::new("tidy"));
    let (there, desk) = (s.join("there"), s.join("in"));
    fs::create_dir_all(&there).unwrap();
    save(desk.join("large.bin"), c.make(Kind::Random, 400_000));
    let (archive, server) = (there.join("a.furl"), Server::new(&s.join("")));
    let mut all = Vec::new();
    let add = |all: &mut Vec<Versions>, text: &str| {
        save(desk.join("a.txt"), text);
        good(keep_there(&there, "a", &desk), text);
        all.push(versions_of(&s, &archive));
    };
    (1..=5).for_each(|n| add(&mut all, &format!("text {n}")));
    // one came every day, by the clock of the server; by that of the PC all came today
    let set_times = |from: u64| {
        let mut pages = load(pages_of(&archive));
        for (i, record) in pages.chunks_mut(RECORD).enumerate() {
            record[..8].copy_from_slice(&(from + i as u64 * DAY).to_le_bytes());
        }
        save(pages_of(&archive), &pages);
    };
    let start = io::now() / DAY * DAY - 30 * DAY + DAY / 2;
    set_times(start);
    let tidy = |keep: &str, confirmed| {
        good(
            server.tidy(
                &archive,
                &Keep::parse(keep).unwrap(),
                confirmed,
                &[],
                Duration::ZERO,
                true,
                u64::MAX,
                &never(),
            ),
            keep,
        )
    };
    let before = load(&archive);
    for keep in ["9", "5d", "1,7d"] {
        assert_eq!(tidy(keep, 0), Tidied::default(), "{keep}");
    }
    assert!(load(&archive) == before, "nothing was touched");
    assert_eq!(tidy("2d", 0), Tidied { gone: vec![1, 2, 3], held: None, put_off: false });
    let same = |old: &Versions, numbers: &[u32]| {
        let now = versions_of(&s, &archive);
        assert_eq!(numbers_in(&archive), numbers);
        for n in numbers.iter().filter(|n| old.contains_key(n)) {
            assert!(now[n] == old[n], "version {n}");
        }
    };
    same(&all[4], &[4, 5]);
    let pages = load(pages_of(&archive));
    let times: Vec<u64> = pages.chunks(RECORD).map(|x| u64::from_le_bytes(x[..8].try_into().unwrap())).collect();
    assert_eq!(times, [start + 3 * DAY, start + 4 * DAY], "the others lead nowhere any more");

    // and it goes on: with a version in which everything is new, and nobody can make it smaller
    save(desk.join("large.bin"), c.make(Kind::Random, 400_000));
    add(&mut all, "encrypted?");
    save(desk.join("large.bin"), c.make(Kind::Random, 400_000));
    add(&mut all, "and once more");
    let before = load(&archive);
    assert_eq!(tidy("1", 0), Tidied { gone: vec![], held: Some((6, Strange::MuchIsNew)), put_off: false });
    assert_eq!(tidy("1", 5), Tidied { gone: vec![], held: Some((6, Strange::MuchIsNew)), put_off: false });
    assert_eq!(tidy("1", 6), Tidied { gone: vec![], held: Some((7, Strange::MuchIsNew)), put_off: false });
    assert!(load(&archive) == before, "nothing was touched");
    assert_eq!(tidy("2", 7), Tidied { gone: vec![4, 5], held: None, put_off: false });
    same(&all[6], &[6, 7]);

    // the owner has put an archive there himself, so there is no other time than that of its versions
    fs::remove_file(pages_of(&archive)).unwrap();
    assert_eq!(tidy("1d", 7), Tidied { gone: vec![6], held: None, put_off: false });
    same(&all[6], &[7]);
    add(&mut all, "the end");
    same(&all[7], &[7, 8]);

    // somebody deletes files on the PC. Half of them can go, and nobody wonders
    (0..8).for_each(|i| save(desk.join(format!("{i}.txt")), format!("{i}")));
    add(&mut all, "ten files");
    (0..5).for_each(|i| fs::remove_file(desk.join(format!("{i}.txt"))).unwrap());
    add(&mut all, "five");
    assert_eq!(tidy("9", 8).held, None);
    (5..8).for_each(|i| fs::remove_file(desk.join(format!("{i}.txt"))).unwrap());
    add(&mut all, "two");
    assert_eq!(tidy("1", 8), Tidied { gone: vec![], held: Some((11, Strange::FilesAreGone)), put_off: false });
    same(&all[10], &[7, 8, 9, 10, 11]);

    // a PC restores its files meanwhile
    let mut reader = Rogue::at(&server, &there);
    reader.try_to(Ask::Open, b"a").unwrap();
    let put_off = Tidied { put_off: true, ..Tidied::default() };
    assert_eq!((tidy("1", 11), tidy("9", 11)), (put_off, Tidied::default()));
    assert!(reader.ask(Ask::List, b"").is_ok());
    let tidied = |spares| {
        good(
            server.tidy(&archive, &Keep::parse("1").unwrap(), 11, &[], Duration::ZERO, spares, u64::MAX, &never()),
            "1",
        )
    };
    assert_eq!(tidied(false).gone, [7, 8, 9, 10]);
    assert!(reader.ask(Ask::List, b"").is_err(), "not for ever");
}

/// One connection reads while another one adds, which is broken off the first time. Whoever has the archive open goes on with what counted when he came, to the last byte, and so does whoever comes before the new version counts.
#[test]
fn one_reads_and_another_one_adds() {
    let s = Scratch::new("reads and adds");
    let (b, there) = (base(&s, "both", 2, &[]), s.join("pcs/PC"));
    let (was, archive) = (load(&b.before), there.join("a.furl"));
    save(&archive, &was);
    let (server, parcel) = (Server::new(&s.join("pcs")), Forged::new(&b.before, &b.after).put_together());
    let comes = || Rogue::at(&server, &there);
    let size = |r: &mut Rogue| u64::from_le_bytes(r.try_to(Ask::Open, b"a").unwrap().try_into().unwrap());
    let all = |r: &mut Rogue, size: u64| {
        let mut all = Vec::new();
        while (all.len() as u64) < size {
            let most = (size - all.len() as u64).min(50_001) as u32;
            let part = r.try_to(Ask::Read, &[&all.len().to_le_bytes()[..], &most.to_le_bytes()].concat()).unwrap();
            assert!(!part.is_empty(), "it ends at {}", all.len());
            all.extend(part);
        }
        all
    };
    let same = |r: &mut Rogue, when: &str| assert!(all(r, was.len() as u64) == was, "{when}");
    let mut first = comes();
    assert_eq!(size(&mut first), was.len() as u64);
    let half = parcel.data.len() / 2;
    let begins = |data: &[u8]| {
        let mut adds = comes();
        assert_eq!(adds.try_to(Ask::Begin, b"a").unwrap(), parcel.from.to_le_bytes());
        adds.add(parcel.from, data).unwrap();
        adds
    };

    let adds = begins(&parcel.data[..half]);
    assert!(soon(|| load(&archive).len() == was.len() + half));
    let mut second = comes();
    assert_eq!(size(&mut second), was.len() as u64, "what is being added doesn't count yet");
    same(&mut first, "while somebody adds");
    same(&mut second, "opened while somebody adds");
    _ = adds.hang_up();
    assert_eq!(load(&archive).len(), was.len(), "that was cut off");
    same(&mut first, "after that");

    // the server goes down in the middle of it, and the next one who adds something cuts that off
    save(&archive, [&was[..], &parcel.data[..half]].concat());
    let mut third = comes();
    assert_eq!(size(&mut third), was.len() as u64);
    let mut adds = begins(&parcel.data);
    same(&mut third, "what nobody needs was cut off");
    adds.try_to(Ask::Commit, &parcel.page()).unwrap();
    for r in [&mut first, &mut second, &mut third] {
        same(r, "there is a new version now");
    }
    // the old ones stay as long as somebody reads
    let keep = Keep::parse("1").unwrap();
    let tidy = || good(server.tidy(&archive, &keep, 3, &[], Duration::ZERO, true, u64::MAX, &never()), "tidy");
    assert_eq!(tidy(), Tidied { put_off: true, ..Tidied::default() });
    same(&mut first, "the server wanted to tidy up");
    let mut late = comes();
    let now = size(&mut late);
    assert_eq!((now, all(&mut late, now) == load(&archive)), (parcel.ledger.end, true), "whoever comes now sees it");
    assert_eq!(numbers_in(&archive), [1, 2, 3]);

    for r in [first, second, third, late, adds] {
        _ = r.hang_up();
    }
    assert_eq!(tidy().gone, [1, 2]);
}

/// In a folder no server keeps the beginning of an archive as it was, so whoever reads it there for hours does that himself: if somebody adds a version, he goes on with the one before, and hears nothing of damage.
#[test]
fn a_version_is_added_in_a_folder_while_somebody_reads() {
    struct Here(io::File, u64);
    impl MadeUp for Here {
        fn size(&self) -> u64 {
            self.1
        }
        fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
            self.0.read_at(offset, to)
        }
        fn is_still(&self) -> bool {
            true
        }
    }
    let s = Scratch::new("adds in a folder");
    let b = base(&s, "folder", 2, &[]);
    let (archive, there) = (s.join("a.furl"), s.join("there.furl"));
    fs::copy(&b.before, &archive).unwrap();
    let path = archive.clone();
    let dial = move |_| {
        let file = io::File::open(&path)?;
        let size = file.size()?;
        Ok(Ok(Arc::new(Here(file, size)) as Arc<dyn MadeUp>))
    };
    mount(&there, Arc::new(good(Lasting::of(Box::new(dial), None, Persistence::new(&never())), "open")));
    let was = versions_of(&s, &there);
    keep(&archive, &b.folder);
    assert_eq!((numbers_in(&archive).len(), numbers_in(&there).len()), (3, 2));
    let a = good(open_with(&there, ""), "open once more");
    assert_eq!((a.info().damaged, &a.info().flaw[..]), (false, ""));
    assert!(versions_of(&s, &there) == was);
    unmount(&there);
}

/// Each PC has a limit. Whoever is at it can't add anything, and everything that is there stays and can be read.
#[test]
fn a_pc_that_is_full() {
    let (s, mut c) = (Scratch::new("full"), Content::new("full"));
    let (here, desk) = (s.join("pcs"), s.join("in"));
    let (one, two) = (here.join("one"), here.join("two"));
    [&one, &two].iter().for_each(|x| fs::create_dir_all(x).unwrap());
    save(desk.join("a.bin"), c.make(Kind::Random, 300_000));
    let server = Server::new(&here);
    let add = |folder: &Path, name: &str, wants: Wants| {
        let (at, there) = line();
        keep_on(Served::on(at, serve_for(&server, there, folder), name, wants)?, folder, name, &desk)
    };
    // as `serve_for` calls it
    let pc = served_as(&one);
    server.set_limits(Some(1_000_000), HashMap::from([(pc, 500_000)]));
    good(add(&one, "a", Wants::ANewOne), "there is room");
    good(add(&two, "a", Wants::ANewOne), "there is room");
    let before = load(one.join("a.furl"));
    save(desk.join("b.bin"), c.make(Kind::Random, 300_000));
    for _ in 0..3 {
        let e = fails(add(&one, "a", Wants::ToAdd), Errc::DiskFull, "its own limit");
        assert!(e.detail.contains("used all the space"), "{e}");
    }
    // not with another name either
    fails(add(&one, "b", Wants::ANewOne), Errc::DiskFull, "one more backup");
    assert!(load(one.join("a.furl")) == before, "nothing was changed");
    assert_eq!(server.news(), [News::Full { folder: one.clone() }], "people hear of it once");
    good(add(&two, "a", Wants::ToAdd), "the other one has more room");
    // what is left there, for the window on that PC
    let room = |folder: &Path| {
        let (at, there) = line();
        serve_for(&server, there, folder);
        Link::new(at).unwrap().about()
    };
    assert!(room(&one).is_err(), "nobody has said anything about the server");
    let keep = Keep { days: 7, years: u32::MAX, ..Default::default() };
    server.say(About { free: 1 << 40, keep });
    let size = |name: &str| fs::metadata(one.join(name)).unwrap().len();
    assert_eq!(room(&one).unwrap(), About { free: 500_000 - size("a.furl") - size("b.furl"), keep });
    server.say(About { free: 7, keep });
    assert_eq!(room(&one).unwrap().free, 7, "no more than the disk has");
    // somebody raises the limit, and it goes on
    server.set_limits(None, HashMap::new());
    good(add(&one, "a", Wants::ToAdd), "without a limit");
    assert_eq!((numbers_in(&one.join("a.furl")), server.news()), (vec![1, 2], vec![]));
}
