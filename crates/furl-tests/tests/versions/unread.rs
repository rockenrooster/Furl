//! Files of which only a part is read again, because they say that the rest is as in the version before (`MadeUp::as_before`), as images of drives do.
use std::sync::atomic::AtomicU64;

use furl_engine::archive::group::FilePart;
use furl_engine::archive::older::{Hands, Older};
use furl_engine::archive::versions;
use furl_engine::base::hash::{HASH_LEAF, hash_combine};
use furl_engine::base::pool::Priority;

use super::*;

const LEAF: usize = HASH_LEAF;

/// What the next version can know of this one: the checksums of all megabytes.
type Leaves = Arc<Mutex<Vec<u64>>>;

struct Drive {
    data: Vec<u8>,
    /// For each megabyte: which one of the version before it is for certain.
    before: Vec<Option<u64>>,
    known: Vec<u64>,
    size_before: u64,
    /// The version before has the contents that `known` is about.
    belongs: AtomicBool,
    /// So many bytes were read.
    read: AtomicU64,
    leaves: Leaves,
}
impl MadeUp for Drive {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let from = (offset as usize).min(self.data.len());
        let n = to.len().min(self.data.len() - from);
        to[..n].copy_from_slice(&self.data[from..from + n]);
        self.read.fetch_add(n as u64, Relaxed);
        Ok(n)
    }
    fn is_still(&self) -> bool {
        true
    }
    fn comes_after(&self, size: u64, checksum: u64) {
        let is_it = size == self.size_before && !self.known.is_empty() && hash_combine(&self.known, size) == checksum;
        self.belongs.store(is_it, Relaxed);
    }
    fn as_before(&self, leaf: u64) -> Option<(u64, u64)> {
        let old = self.before.get(leaf as usize).copied().flatten().filter(|_| self.belongs.load(Relaxed))?;
        Some((old, self.known[old as usize]))
    }
    fn has_leaves(&self, leaves: &[u64]) {
        *self.leaves.lock().unwrap() = leaves.to_vec();
    }
}

fn add(archive: &Path, drive: &Arc<Drive>, o: &CreateOptions, time: u64) -> Result<Stats> {
    let found = || {
        let made: Arc<dyn MadeUp> = drive.clone();
        let (size, modified) = (made.size(), 130_000_000_000_000_000 + time * 600_000_000);
        Ok(vec![Found {
            name: "drive".into(),
            size,
            modified,
            attributes: 0x20,
            made: Some(made),
            ..Default::default()
        }])
    };
    versions::keep(archive, &found, o, NO_PROGRESS, &never())
}
#[track_caller]
fn has(archive: &Path, number: u32, o: &CreateOptions, data: &[u8], what: &str) {
    let s = Scratch::new("unread-out");
    let a = good(open_at(archive, number, &o.password), what);
    let r = good(a.extract_all(&s.join("out")), what);
    assert!(r.skipped.is_empty(), "{what}, version {number}: {:?}", r.skipped);
    let there = fs::read(s.join("out").join("drive")).unwrap();
    let wrong = there.iter().zip(data).position(|(a, b)| a != b);
    assert!(there.len() == data.len() && wrong.is_none(), "{what}, version {number}: other bytes at {wrong:?}");
}

/// Every version comes out byte for byte, although most of it was never read for it.
#[test]
fn only_what_has_changed_is_read() {
    let _alone = alone();
    let _small = SmallGroups::of(6);
    for (level, password) in [(Level::Balanced, ""), (Level::Fast, "secret"), (Level::Maximum, ""), (Level::Store, "")]
    {
        let s = Scratch::new("unread");
        let mut desk = Desk::new(s.join("in"), "unread");
        let mut rng = Rng::new(&format!("unread {level:?}"));
        let (archive, o) = (s.join("a.furl"), CreateOptions { password: password.into(), ..at_level(level) });
        let mut data = [
            desk.c.make(Kind::Random, 5_300_000),
            vec![0; 3 << 20],
            desk.c.make(Kind::Program, 6_000_001),
            desk.c.make(Kind::Random, 2_000_000),
        ]
        .concat();
        data.extend_from_within(1_000_003..4_500_000); // something that is there twice
        data.resize(data.len().next_multiple_of(LEAF), 7);
        let (mut known, mut before, mut old): (Vec<u64>, Vec<Option<u64>>, _) = (Vec::new(), Vec::new(), Vec::new());
        let mut all: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        for round in 1..=12 {
            let damaged = round == 7;
            let what = format!("{level:?}, round {round}");
            if damaged {
                fingerprints_are_right(&archive, password, &what);
                // the newest version still opens, but a block that it has from long ago does not
                let mut bytes = load(&archive);
                let at = bytes.len() / 5;
                bytes[at] ^= 1;
                save(&archive, &bytes);
            }
            let leaves = Leaves::default();
            let unknown = before.iter().filter(|x| x.is_none()).count() as u64;
            let drive = Arc::new(Drive {
                size_before: std::mem::replace(&mut old, data.clone()).len() as u64,
                data: data.clone(),
                before: std::mem::take(&mut before),
                known: std::mem::take(&mut known),
                belongs: AtomicBool::new(false),
                read: AtomicU64::new(0),
                leaves: leaves.clone(),
            });
            let number = good(add(&archive, &drive, &o, round), &what).version.unwrap().number;
            let read = drive.read.load(Relaxed);
            assert_eq!(drive.belongs.load(Relaxed), round > 1, "{what}: whether it knows the version before");
            match round {
                1 => {}
                // Once for the group, and once more if that turns out to be too large. And now and then something is torn to shreds.
                _ if !damaged => {
                    let most = (2 * unknown + 3) * LEAF as u64;
                    assert!(read <= most, "{what}: {read} bytes, {unknown} MB are unknown");
                }
                _ => assert!(read > unknown * LEAF as u64, "{what}: nobody has noticed the damage"),
            }
            known = leaves.lock().unwrap().clone();
            assert_eq!(known.len(), data.len() / LEAF, "{what}");
            if damaged {
                all.clear(); // the older ones may have lost something
            }
            all.insert(number, data.clone());
            all.iter().for_each(|(n, data)| has(&archive, *n, &o, data, &what));
            if all.len() > 4 && round != 12 {
                let first = *all.keys().next().unwrap();
                good(drop_versions(&archive, &[first], &o), &what);
                all.remove(&first);
                all.iter().for_each(|(n, data)| has(&archive, *n, &o, data, &what));
            }

            // What happens on a drive until the next time. Megabytes move as well, as those of a virtual disk do when it gets another block.
            let mut parts: Vec<(Vec<u8>, Option<u64>)> =
                data.chunks(LEAF).enumerate().map(|(i, x)| (x.to_vec(), Some(i as u64))).collect();
            for _ in 0..rng.below(5) {
                let i = rng.below(parts.len());
                let (at, n) = (rng.below(LEAF - 5000), 1 + rng.below(5000));
                parts[i].0[at..at + n].iter_mut().for_each(|b| *b = b.wrapping_add(3));
                parts[i].1 = None;
            }
            match rng.below(4) {
                0 => parts.insert(rng.below(parts.len()), (desk.c.make(Kind::Random, LEAF), None)),
                1 => _ = parts.remove(rng.below(parts.len())),
                2 => {
                    let (a, b) = (rng.below(parts.len()), rng.below(parts.len()));
                    parts.swap(a, b);
                }
                _ => {}
            }
            // some are as before, and nobody knows that
            parts.iter_mut().filter(|_| rng.one_in(9)).for_each(|x| x.1 = None);
            before = parts.iter().map(|x| x.1).collect();
            data = parts.into_iter().flat_map(|x| x.0).collect();
        }
    }
}

/// Knowledge of anything but the version before says nothing: then all of it is read.
#[test]
fn knowledge_of_another_version() {
    let _alone = alone();
    let s = Scratch::new("unread-other");
    let mut desk = Desk::new(s.join("in"), "unread-other");
    let (archive, o) = (s.join("a.furl"), at_level(Level::Balanced));
    let mut data = desk.c.make(Kind::Random, 9 << 20);
    let drive = |data: &[u8], known: &[u64]| {
        let n = data.len() / LEAF;
        let leaves = Leaves::default();
        let drive = Drive {
            data: data.to_vec(),
            before: if known.is_empty() { Vec::new() } else { (0..n as u64).map(Some).collect() },
            known: known.to_vec(),
            size_before: data.len() as u64,
            belongs: AtomicBool::new(false),
            read: AtomicU64::new(0),
            leaves: leaves.clone(),
        };
        (Arc::new(drive), leaves)
    };
    let (first, of_first) = drive(&data, &[]);
    good(add(&archive, &first, &o, 1), "first");
    data[5 << 20] ^= 1;
    let (second, _) = drive(&data, &[]);
    good(add(&archive, &second, &o, 2), "second");
    // what somebody has kept from the first one, and now the second one is the newest
    data[3 << 20] ^= 1;
    let (third, _) = drive(&data, &of_first.lock().unwrap());
    good(add(&archive, &third, &o, 3), "third");
    assert!(third.read.load(Relaxed) >= data.len() as u64, "something was taken over");
    has(&archive, 3, &o, &data, "third");
}

/// Blocks that somebody has announced to look at, and then never does: because there was no memory for his thread, or for its first step. Nobody waits for them for ever, and nobody takes them for looked at.
#[test]
fn announced_and_never_looked_at() {
    let _alone = alone();
    let s = Scratch::new("unread-ahead");
    let mut desk = Desk::new(s.join("in"), "unread-ahead");
    let (archive, o) = (s.join("a.furl"), at_level(Level::Store));
    let data = desk.c.make(Kind::Random, 12 << 20);
    let drive = Drive {
        data: data.clone(),
        before: Vec::new(),
        known: Vec::new(),
        size_before: 0,
        belongs: AtomicBool::new(false),
        read: AtomicU64::new(0),
        leaves: Leaves::default(),
    };
    good(add(&archive, &Arc::new(drive), &o, 1), "first");
    // in its second half, so that it is among the last to be looked at
    let mut bytes = load(&archive);
    let at = bytes.len() / 4 * 3;
    bytes[at] ^= 1;
    save(&archive, &bytes);
    // there is time to look at everything once, but not twice
    let _most = ReadAtMost::bytes(data.len() as u64 / 4 * 5);
    let (send, hear) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let stop = StopToken::new();
        let c = Container::open(&archive, "", &stop).ok().unwrap();
        let (x, pool) = (&c.index.items[0], Pool::new(2).ok().unwrap());
        let older = Older::new(Some(&c));
        let mut ahead = older.ahead();
        ahead.plan((x.start, x.size), x.size / LEAF as u64, Some);
        // That's what happens if the thread has no memory to begin with: what it should have called goes, and nobody has called it.
        drop(move || ahead.check(2, &StopToken::new()));
        let hands = Hands { pool: &pool, stop: &stop, priority: Priority::Normal };
        let all = FilePart { offset: 0, size: x.size, file_offset: 0 };
        let taken = older.unread(&all, x.size, (x.start, x.size), Some, hands).ok().unwrap();
        send.send((taken.iter().map(|c| c.size).sum::<u64>(), older.is_damaged())).unwrap();
    });
    let (taken, is_damaged) = hear.recv_timeout(Duration::from_secs(60)).expect("somebody waits for ever");
    assert!(is_damaged && taken < data.len() as u64, "{taken} bytes are taken from a damaged archive");
}
