//! The server of Furl Backup, and what somebody can try who has taken over a PC: whatever he sends, all older versions come back as they were.
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use furl_backup::*;
use furl_engine::archive::container::{Container, HEADER_SIZE, Header};
use furl_engine::archive::group::{IN_PARTS, most_in_parts};
use furl_engine::archive::index::{Block, Codec, Group, Lane, Piece, Vintage};
use furl_engine::archive::io::{self, IN_USE};
use furl_engine::archive::ledger::{FIRST_DATA, Ledger, PAGE, Sheet};
use furl_engine::base::bytes::ByteWriter;
use furl_engine::base::hash::hash_leaf;
use furl_engine::base::memory;
use furl_engine::*;
use furl_tests::server::*;
use furl_tests::*;

/// Of a page in the file with all pages, with the time in front.
const RECORD: usize = 8 + PAGE;

fn keep(archive: &Path, folder: &Path) -> Stats {
    good(snapshot(archive, &inputs_in(folder), &at_level(Level::Fast), NO_PROGRESS, &never()), "a version")
}
/// The same on the server.
fn keep_there(server: &Path, name: &str, folder: &Path) -> Result<Stats> {
    let served = Served::new(server, name, true)?;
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
const NO_MEMORY: &str = "the server doesn't have enough memory to check it";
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
    honest: Forged,
}
impl Victim {
    fn new(s: &Scratch, b: &Base) -> Self {
        let server = s.fresh();
        Self {
            archive: server.join("Documents.furl"),
            server,
            was: load(&b.before),
            honest: Forged::new(&b.before, &b.after),
        }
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
    refuses("one that says something else than its page", UNREADABLE, &|p| {
        let sheet = [&[IN_PARTS, 0x80, 0x80, 0x80, 0x04][..], &[0; 100_000]].concat(); // 8 MB
        let at = p.from + p.data.len() as u64;
        let size = sheet.len() as u64;
        p.ledger.versions[0] = Sheet { at, size, check: hash_leaf(&sheet, 0), plain: 5000, ..p.ledger.versions[0] };
        p.data.extend(sheet);
        p.ledger.end += size;
    });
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

/// The first version of an archive goes through the same rules.
#[test]
fn a_first_version_that_is_forged() {
    let s = Scratch::new("first-forged");
    let (folder, server, after) = (s.join("in"), s.join("server"), s.join("after.furl"));
    some_files(&folder, &mut Content::new("first-forged"), 8, 60_000);
    fs::create_dir_all(&server).unwrap();
    // the server makes the beginning
    let mut rogue = Rogue::new(&server);
    assert_eq!(rogue.try_to(Ask::Begin, b"New"), Ok(FIRST_DATA.to_le_bytes().to_vec()));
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
    // names that lead somewhere else, or are none
    let long = "x".repeat(MOST_NAME);
    let names: Vec<&[u8]> = vec![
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
        b"nul",
        b"CON",
        b"com1",
        b"lpt9",
        b"a.",
        b"a ",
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
    for name in names {
        for ask in [Ask::Open, Ask::Begin] {
            let mut rogue = Rogue::new(&mine);
            let r = rogue.try_to(ask, name);
            let what = String::from_utf8_lossy(name);
            assert!(r.is_err_and(|e| e.contains("can't have this name")), "{ask:?} {what:?}");
            nothing_happens(rogue, &what);
        }
    }
    let mut rogue = Rogue::new(&mine);
    assert!(rogue.try_to(Ask::Open, b"Secret").is_err_and(|e| e.contains("not found")), "that is somebody else's");
    assert!(rogue.try_to(Ask::Open, long.as_bytes()).is_err());
    assert!(rogue.try_to(Ask::Pair, &[0; 40]).is_err_and(|e| e.contains("already")));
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
    assert_eq!(load(server.join("A.furl")).len() as u64, size + 3_000_000);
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
    // only the older page is damaged, which nobody needs any more
    save(&archive, with(&|x| x[3 * PAGE - newest + 100] ^= 1));
    good(keep_there(&server, "A", &b.folder), "that is no reason");
    assert_eq!(numbers_in(&archive), [1, 2, 3, 4]);
    // it had versions, and now it is gone: nobody begins it again as if there had never been any
    fs::remove_file(&archive).unwrap();
    let e = keep_there(&server, "A", &b.folder).unwrap_err();
    assert!(e.code == Errc::NotFound && e.detail.contains("its file is gone") && !archive.exists(), "{e:?}");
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
    let link = || connect(&server);
    assert_eq!(link().list().unwrap(), []);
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
    // as many as there can be, and no more
    let small = load(server.join("A.furl"));
    (0..MOST_BACKUPS - 3).for_each(|i| save(server.join(format!("{i} {}.furl", "ü".repeat(95))), &small));
    assert_eq!(link().list().unwrap().len(), MOST_BACKUPS);
    let e = link().begin("one more").err().unwrap();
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
        let served = Served::on(here.breaks_after(up), there.breaks_after(down), &server, "A", true);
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
        (Hello { protocol: 9, oldest: 9, ..Hello::OWN }, "Update it on this PC."),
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
