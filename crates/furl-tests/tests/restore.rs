//! Whole disks that come back from an image, also to one of another size. The volumes are the work of Windows (`images/windows.py`) and of Linux (`images/make.py`). Whether everything is there afterwards says `furl_tests::ntfs`, which reads them without the help of the engine.
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use furl_engine::archive::other::crc32;
use furl_engine::*;
use furl_tests::ntfs::{self, Volume};
use furl_tests::*;

const MB: u64 = 1 << 20;

/// The volumes that there are, and how large a sector is on them.
fn volumes() -> Vec<(String, Vec<u8>, usize)> {
    let mut all = Vec::new();
    for archive in ["volumes.furl", "windows.furl"] {
        let a = good(open_with(Path::new("tests/images").join(archive), ""), archive);
        for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| e.path.ends_with(".img")) {
            let data = good(a.read(i as u32, u64::MAX), &e.path);
            let sector = usize::from(u16::from_le_bytes([data[11], data[12]]));
            all.push((e.path.clone(), data, sector));
        }
    }
    all
}
/// A disk with these partitions, each of them so many megabytes behind the one before it: what it is for, what is in it, and how large it is.
fn disk(parts: &[(disks::Purpose, &[u8], u64)], gap: u64, size: u64, sector: usize) -> Vec<u8> {
    let (mut disk, mut places, mut at) = (vec![0; (size * MB) as usize], Vec::new(), 1);
    for (purpose, data, megabytes) in parts {
        disk[(at * MB) as usize..][..data.len()].copy_from_slice(data);
        places.push((*purpose, "a name", (at * MB) as usize, (megabytes * MB) as usize));
        at += megabytes + gap;
    }
    disks::gpt_around(&mut disk, &places, sector);
    disk
}
/// What a new table says: for every partition which entry it has, what stands in that but for its place, and the place. Both tables have to be right, and to say the same.
fn table_of(disk: &[u8], sector: usize) -> Vec<(usize, Vec<u8>, usize, usize)> {
    let u32_at = |at: usize| u32::from_le_bytes(disk[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(disk[at..at + 8].try_into().unwrap()) as usize;
    let last = disk.len() / sector - 1;
    assert!(disk[510..512] == [0x55, 0xAA] && disk[450] == 0xEE, "what older programs look at");
    assert_eq!(u32_at(446 + 12) as usize, last, "it covers the whole disk for them");
    let mut all = Vec::new();
    for (itself, other) in [(1, last), (last, 1)] {
        let at = itself * sector;
        assert_eq!(&disk[at..at + 8], b"EFI PART");
        assert_eq!((u64_at(at + 24), u64_at(at + 32)), (itself, other));
        let mut head = disk[at..at + 92].to_vec();
        head[16..20].fill(0);
        assert_eq!(crc32(0, &head), u32_at(at + 16), "the checksum of the head");
        let (from, size) = (u64_at(at + 72) * sector, (u32_at(at + 80) * u32_at(at + 84)) as usize);
        let entries = &disk[from..from + size];
        assert_eq!(crc32(0, entries), u32_at(at + 88), "the checksum of the entries");
        let usable = (u64_at(at + 40), u64_at(at + 48));
        let used = entries.chunks(128).enumerate().filter(|(_, e)| e[0] != 0);
        let parts: Vec<_> = used
            .map(|(i, e)| {
                let at = |at: usize| u64::from_le_bytes(e[at..at + 8].try_into().unwrap()) as usize;
                let (first, end) = (at(32), at(40) + 1);
                assert!(usable.0 <= first && first < end && end <= usable.1 + 1, "partition {i}");
                let mut rest = e.to_vec();
                rest[32..48].fill(0);
                (i, rest, first * sector, (end - first) * sector)
            })
            .collect();
        // and the tables themselves lie where no partition is
        let inside = |x: usize| parts.iter().any(|p| (p.2..p.2 + p.3).contains(&x));
        assert!(![at, from, from + size - 1].into_iter().any(inside));
        all.push((parts, disk[at + 56..at + 72].to_vec()));
    }
    assert!(all[0] == all[1], "both tables say the same");
    all.remove(0).0
}

/// A size as Furl writes it: in tenths of the gigabytes in which drives are sold, and rather too much than too little.
fn gigabytes(megabytes: u64) -> String {
    let tenths = (megabytes * MB).div_ceil(100_000_000);
    if tenths % 10 == 0 { format!("{} GB", tenths / 10) } else { format!("{}.{} GB", tenths / 10, tenths % 10) }
}
/// Down to the last cluster: people get a volume with some free room, and so there would be less that has to move.
fn at_size(megabytes: u64) -> RestoreOptions {
    RestoreOptions { size: Some(megabytes * MB), free: Some(0), replace: true, ..Default::default() }
}
/// Restores an image to a file with the contents of a disk, and reads that.
fn restored(s: &Scratch, image: &Path, options: &RestoreOptions) -> Result<(Vec<u8>, RestoreInfo)> {
    let to = s.join("restored.img");
    let _ = fs::remove_file(&to);
    let r = restore(image, &to, options, NO_PROGRESS, &StopToken::new());
    assert_eq!(to.exists(), r.is_ok(), "{r:?}");
    let info = r?;
    Ok((load(&to), info))
}
/// The error says this, and there is no file.
fn refused(s: &Scratch, image: &Path, options: &RestoreOptions, why: &str) -> Error {
    let e = restored(s, image, options).expect_err(why);
    assert!(e.code == Errc::Unsupported && e.to_string().contains(why), "{e:?}");
    e
}
/// Everything that was on the volume is on the new one. Returns how many attributes lie somewhere else now.
fn same(old: &[u8], new: &[u8], what: &str) -> usize {
    let open = |data, which| Volume::open(data).unwrap_or_else(|e| panic!("{what}, the {which} volume: {e}"));
    let (old, new) = (open(old, "old"), open(new, "new"));
    new.check().unwrap_or_else(|e| panic!("{what}, the new volume: {e}"));
    old.compare(&new).unwrap_or_else(|e| panic!("{what}: {e}"))
}

/// The volumes with which all this is tried are in order themselves, and have on them what makes it hard. Otherwise nobody knows whom to blame when something cannot be read.
#[test]
fn the_volumes_themselves() {
    for (name, volume, _) in volumes() {
        let v = Volume::open(&volume).unwrap_or_else(|e| panic!("{name}: {e}"));
        v.owners().unwrap_or_else(|e| panic!("{name}: {e}"));
        if !name.contains("clusters of") {
            continue;
        }
        let all = || v.records.iter().filter(|r| r.is_used).flat_map(|r| &r.attributes);
        let lies = |a: &ntfs::Attribute, f: &dyn Fn(u64, &[ntfs::Run]) -> bool| matches!(&a.body, ntfs::Body::There { sizes, runs, .. } if f(sizes[1], runs));
        // a list of attributes in clusters, shorter than they are: what stands behind it is no entry
        let clusters = |runs: &[ntfs::Run]| runs.iter().map(|r| r.count).sum::<u64>() * v.cluster;
        assert!(all().any(|a| a.kind == 0x20 && lies(a, &|size, runs| size < clusters(runs))), "{name}");
        assert!(all().any(|a| lies(a, &|_, runs| runs.len() > 20)), "{name}: nothing lies in many pieces");
        assert!(all().any(|a| lies(a, &|_, runs| runs.iter().any(|r| r.at.is_none()))), "{name}: no holes");
        assert!(all().any(|a| a.kind == 0x80 && a.name == "stream 9"), "{name}: no streams");
        assert!(all().any(|a| a.flags & 0xFF == 1) || v.cluster > 4096, "{name}: nothing that NTFS has packed");
    }
}

/// Every volume, as small as it can be, as large as anybody wants, and much in between. All that is in them is there, every cluster belongs to somebody, and the partitions around it are what they were.
#[test]
fn every_size() {
    let s = Scratch::new("restore-sizes");
    let mut c = Content::new("restore-sizes");
    let (front, back) = (c.any(2 * MB as usize), c.any(3 * MB as usize));
    for (name, volume, sector) in volumes() {
        // most partitions are as large as their volume, but for what is less than a cluster
        let size = (volume.len() as u64).div_ceil(MB);
        let all = disk(
            &[(disks::SWAP, &front, 2), (disks::WINDOWS, &volume, size), (disks::LINUX, &back, 3)],
            0,
            size + 9,
            sector,
        );
        let image = s.join("disk.img");
        save(&image, &all);
        let table = table_of(&all, sector);
        // it says itself how much is missing, in tenths of a gigabyte, which is no help here
        let works = |megabytes: u64| restored(&s, &image, &at_size(megabytes)).is_ok();
        let (mut low, mut high) = (8, size + 9);
        while high - low > 1 {
            let middle = (low + high) / 2;
            if works(middle) { high = middle } else { low = middle }
        }
        let e = refused(&s, &image, &at_size(low), "This image needs a drive with at least");
        assert!(e.to_string().ends_with(" GB."), "{e}");
        let mut moved = 0;
        for megabytes in
            [high, high + 1, high + 2, (high + size) / 2, size + 7, size + 8, size + 10, size + 40, 3 * size]
        {
            if megabytes < high {
                continue;
            }
            let what = format!("{name}, {megabytes} MB");
            let (new, info) = good(restored(&s, &image, &at_size(megabytes)), &what);
            assert_eq!(new.len() as u64, megabytes * MB, "{what}");
            let now = table_of(&new, sector);
            // the same entries with the same numbers and names; the first partition stays, the last one moves
            assert!(
                table.iter().zip(&now).all(|(a, b)| (a.0, &a.1) == (b.0, &b.1)) && table.len() == now.len(),
                "{what}"
            );
            assert_eq!(
                (now[0].2, now[0].3, now[1].2, now[2].3),
                (table[0].2, table[0].3, table[1].2, table[2].3),
                "{what}"
            );
            assert!(new[now[0].2..][..front.len()] == front && new[now[2].2..][..back.len()] == back, "{what}");
            let sizes: Vec<_> = info.partitions.iter().map(|p| (p.number, p.size_before, p.size)).collect();
            let expected: Vec<_> =
                table.iter().zip(&now).map(|(a, b)| (a.0 as u32 + 1, a.3 as u64, b.3 as u64)).collect();
            assert_eq!(sizes, expected, "{what}");
            // no room is lost, but for what was free behind the last one before
            let behind = |disk: &[u8], last: &(usize, Vec<u8>, usize, usize)| disk.len() - last.2 - last.3;
            let left = behind(&new, &now[2]) as u64;
            assert!(
                left < 2 * MB || megabytes > size + 9 && left == behind(&all, &table[2]) as u64 || now == table,
                "{what}"
            );
            let there = &new[now[1].2..][..now[1].3];
            if now[1].3 == table[1].3 {
                assert!(there[..volume.len()] == volume[..], "{what}: nothing has changed");
            } else {
                moved += same(&volume, there, &what);
            }
        }
        // the volumes of Linux are tiny, and there is less on them
        let wanted = if name.contains("clusters of") { 250 } else { 40 };
        assert!(moved > wanted, "{name}: only {moved} attributes had to move");
    }
}

/// Changes a record of a volume.
fn changed(volume: &mut [u8], number_of: u64, change: impl FnOnce(&mut Vec<u8>)) {
    assert!(Volume::change_record(volume, number_of, change), "no record {number_of}");
}
/// The volume with this cluster size and these sectors that Windows has made.
fn by_windows(name: &str) -> Vec<u8> {
    volumes().into_iter().find(|v| v.0.contains(name)).unwrap_or_else(|| panic!("no {name}")).1
}
/// So much less has room for everything on the volumes of Windows, if something of them moves.
const LESS: u64 = 16;
/// A disk with one volume, 9 MB larger than that.
fn with_one(volume: &[u8]) -> (Vec<u8>, u64) {
    let size = (volume.len() as u64).div_ceil(MB);
    (disk(&[(disks::WINDOWS, volume, size)], 0, size + 9, 512), size + 9)
}
/// What is on the disk that this is restored to.
fn volume_of(disk: &[u8]) -> &[u8] {
    let table = table_of(disk, 512);
    &disk[table[0].2..][..table[0].3]
}

/// Whatever is not in order, or nobody understands, keeps its size, and people hear why. To a drive of the same size it goes as it is, and to a larger one as well.
#[test]
fn what_keeps_its_size() {
    let s = Scratch::new("restore-keeps");
    let good_one = by_windows("clusters of 4096, sectors of 512");
    let image = s.join("disk.img");
    let try_with = |good_one: &Vec<u8>, what: &str, why: &str, change: &dyn Fn(&mut Vec<u8>)| {
        let mut volume = good_one.clone();
        change(&mut volume);
        assert!(volume != *good_one, "{what}: nothing is different");
        let (all, size) = with_one(&volume);
        save(&image, &all);
        // it would fit otherwise
        let e = refused(&s, &image, &at_size(size - LESS), why);
        assert!(
            e.to_string().contains("This image needs a drive with at least")
                && e.to_string().contains("partition 1 smaller"),
            "{what}: {e}"
        );
        for megabytes in [size, size + 100] {
            let (new, _) = good(restored(&s, &image, &at_size(megabytes)), what);
            assert!(volume_of(&new)[..volume.len()] == volume[..], "{what}: it is not what it was");
            assert!(megabytes > size || new == all, "{what}: the disk is not what it was");
        }
    };
    let try_it = |what: &str, why: &str, change: &dyn Fn(&mut Vec<u8>)| try_with(&good_one, what, why, change);
    // Windows would write into the old places
    const IN_USE: &str = "because Windows still had changes to write when the image was made";
    let log = |volume: &[u8], at: u64| {
        let v = Volume::open(volume).unwrap();
        v.place(v.runs_of(2, ""), at).unwrap()
    };
    try_it("a log that is in use", IN_USE, &|v| {
        for page in [0, 4096] {
            let at = log(v, page);
            v[at + 48 + 14] = 0;
        }
    });
    try_it("a log of an open volume", IN_USE, &|v| {
        for page in [0, 4096] {
            let at = log(v, page);
            v[at + 28] = 2;
            v[at + 26] = 0;
        }
    });
    try_it("half a log", IN_USE, &|v| {
        let at = log(v, 4096);
        v[at..at + 4096].fill(0);
    });

    const ERRORS: &str = "because its file system has errors";
    let bit = |v: &mut Vec<u8>, is_used: bool| {
        let (at, size) = {
            let v = Volume::open(v).unwrap();
            (v.place(v.runs_of(6, ""), 0).unwrap(), v.clusters as usize / 8)
        };
        let i = (at + size / 3..).find(|&i| v[i] == if is_used { 0xFF } else { 0 }).unwrap();
        v[i] ^= 4;
    };
    try_it("a cluster that belongs to somebody is free", ERRORS, &|v| bit(v, true));
    try_it("a map that nobody finds", ERRORS, &|v| {
        let at = Volume::open(v).unwrap().place_of_record(6).unwrap();
        v[at..at + 4].fill(0);
    });
    try_it("a cluster in use belongs to nobody", ERRORS, &|v| bit(v, false));
    try_it("a record that was not written to its end", ERRORS, &|v| {
        let at = Volume::open(v).unwrap().place_of_record(40).unwrap();
        v[at + 511] ^= 1;
    });
    // the record of a file that lies in clusters, and where its attribute for them stands
    let some = |v: &[u8]| {
        let v = Volume::open(v).unwrap();
        let is_one =
            |a: &ntfs::Attribute| a.kind == 0x80 && matches!(&a.body, ntfs::Body::There { runs, .. } if runs.len() > 3);
        v.records.iter().skip(64).find(|r| r.attributes.iter().any(is_one)).unwrap().number
    };
    fn data_in(record: &[u8]) -> usize {
        let number = |at: usize| u32::from_le_bytes(record[at..at + 4].try_into().unwrap()) as usize;
        let mut at = usize::from(record[20]);
        while number(at) != 0x80 || record[at + 8] == 0 {
            at += number(at + 4);
        }
        at
    }
    fn change(record: &mut [u8], at: usize, bit: u8) {
        let at = data_in(record) + at;
        record[at] ^= bit;
    }
    try_it("two files in the same place", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| {
            let at = data_in(r);
            let runs = at + usize::from(r[at + 32]);
            // the first step gets one larger or smaller: it begins in somebody else's cluster, or in nobody's
            let step = runs + 1 + usize::from(r[runs] & 15);
            r[step] ^= 1;
        });
    });
    try_it("two files in the same place, of which the map says nothing", ERRORS, &|v| {
        let (files, map) = {
            let v = Volume::open(v).unwrap();
            // both lie in a single cluster, whose number takes two bytes
            let place = |r: &ntfs::Record| {
                let mut lies = r.attributes.iter().filter_map(|a| match &a.body {
                    ntfs::Body::There { runs, .. } => Some((a.kind, &runs[..])),
                    _ => None,
                });
                match (lies.next(), lies.next()) {
                    (Some((0x80, [ntfs::Run { count: 1, at: Some(at @ 128..32768) }])), None) => Some((r.number, *at)),
                    _ => None,
                }
            };
            let files: Vec<_> = v.records.iter().skip(64).filter_map(place).take(2).collect();
            (files, v.place(v.runs_of(6, ""), 0).unwrap())
        };
        let [(one, before), (_, after)] = files[..] else { panic!("no two files like that") };
        changed(v, one, |r| {
            let at = data_in(r);
            let runs = at + usize::from(r[at + 32]);
            assert_eq!(r[runs..runs + 2], [0x21, 1]);
            r[runs + 2..runs + 4].copy_from_slice(&(after as u16).to_le_bytes());
        });
        v[map + before as usize / 8] ^= 1 << (before % 8);
    });
    try_it("a record that says it is longer than what is in it", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| r[24] ^= 8);
    });
    // here the table of files lies in so many pieces that it needs a list
    let in_pieces = by_windows("clusters of 512");
    try_with(&in_pieces, "a list of attributes with something behind its last entry", ERRORS, &|v| {
        changed(v, 0, |r| {
            let number = |r: &[u8], at: usize| u32::from_le_bytes(r[at..at + 4].try_into().unwrap()) as usize;
            let mut at = usize::from(r[20]);
            while number(r, at) != 0x20 {
                assert!(number(r, at) < 0x20, "there is no list");
                at += number(r, at + 4);
            }
            assert!(r[at + 8] == 1 && number(r, at + 48) == number(r, at + 56), "it lies in clusters");
            r[at + 48] += 8;
            r[at + 56] += 8;
        });
    });
    try_it("a file that is longer than its clusters", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| change(r, 48 + 3, 1));
    });
    try_it("a file with more written than it is long", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| change(r, 56 + 3, 1));
    });
    try_it("a file that says it has more room than its clusters", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| change(r, 40 + 3, 1));
    });
    try_it("more records than there is room for", ERRORS, &|v| {
        // all three sizes fit together, but not to the clusters
        changed(v, 0, |r| [40, 48, 56].into_iter().for_each(|at| change(r, at + 3, 1)));
    });
    try_it("a record that belongs to a file which isn't there", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| r[32..40].copy_from_slice(&(1u64 << 48 | 1 << 40).to_le_bytes()));
    });
    try_it("a record that belongs to an earlier file in this place", ERRORS, &|v| {
        let belongs = |r: &ntfs::Record| r.is_used && r.head[4] != 0;
        let n = Volume::open(v).unwrap().records.iter().skip(24).find(|r| belongs(r)).unwrap().number;
        changed(v, n, |r| r[38] ^= 1);
    });
    try_it("more clusters than it says", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| change(r, 24, 1));
    });
    try_it("a name that stands behind the places", ERRORS, &|v| {
        // the list of a folder: a name of four letters, and then no more than eight bytes that say where it lies
        let in_folder = |r: &[u8]| {
            let number = |at: usize| u32::from_le_bytes(r[at..at + 4].try_into().unwrap()) as usize;
            let mut at = usize::from(r[20]);
            while number(at) != 0xFFFF_FFFF && number(at) != 0xA0 {
                at += number(at + 4);
            }
            (number(at) == 0xA0 && number(at + 4) == 80 && r[at + 9] == 4 && r[at + 10] == 64).then_some(at)
        };
        let numbers: Vec<_> = Volume::open(v).unwrap().records.iter().filter(|r| r.is_used).map(|r| r.number).collect();
        let mut done = 0;
        for n in numbers.into_iter().filter(|n| *n > 24) {
            changed(v, n, |r| {
                if let Some(at) = in_folder(r) {
                    r[at + 64..at + 80].rotate_left(8);
                    (r[at + 10], r[at + 32]) = (72, 64);
                    done += 1;
                }
            });
        }
        assert!(done > 0, "no folder like that");
    });
    try_it("an attribute that is packed in a way that nobody knows", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| change(r, 12, 2));
    });
    try_it("an attribute of a kind that nobody knows", ERRORS, &|v| {
        let n = some(v);
        changed(v, n, |r| change(r, 1, 2));
    });
    try_it(
        "room that is set aside in another way",
        "because it keeps room for the updates of Windows in a way",
        &|v| {
            *v = set_aside(v, [(1000, 0), (0, 0), (0, 0)], 16);
        },
    );
    try_it(
        "the file system of an old Windows",
        "because its file system comes from another version of Windows",
        &|v| {
            changed(v, 3, |r| {
                let at = (0..r.len() - 4).step_by(8).find(|&i| r[i..i + 4] == [0x70, 0, 0, 0]).unwrap();
                let value = at + usize::from(r[at + 20]);
                assert_eq!(r[value + 8], 3);
                r[value + 8] = 1;
            });
        },
    );
}

/// Gives a volume a list of the clusters that Windows has set aside, as Windows 11 writes it: how many of each kind, and how many of them are in use. `each`: so many bytes an entry says that it has.
fn set_aside(volume: &[u8], kinds: [(u32, u32); 3], each: u32) -> Vec<u8> {
    let mut list = vec![0x6683_96B7, 0x0301_0038, each << 16 | 16, 4];
    for (i, (all, _)) in kinds.iter().enumerate() {
        list.extend([i as u32 + 1, 1, *all]);
    }
    list.push(0);
    list.extend(kinds.map(|(_, used)| used));
    let list: Vec<u8> = list.into_iter().flat_map(u32::to_le_bytes).collect();
    let mut volume = volume.to_vec();
    changed(&mut volume, 6, |r| {
        let number = |r: &[u8], at: usize| u32::from_le_bytes(r[at..at + 4].try_into().unwrap());
        let mut at = usize::from(r[20]);
        while number(r, at) != u32::MAX {
            at += number(r, at + 4) as usize;
        }
        let mut a = Vec::new();
        a.extend([0x80, 112].into_iter().flat_map(u32::to_le_bytes));
        a.extend([0, 5, 24, 0, 0, 0, r[40], 0]); // it stands here, with a name of five letters
        a.extend([list.len() as u32, 40].into_iter().flat_map(u32::to_le_bytes));
        a.extend("$SRAT".encode_utf16().flat_map(u16::to_le_bytes));
        a.resize(40, 0);
        a.extend(&list);
        a.resize(112, 0);
        r[40] += 1;
        let used = number(r, 24) + 112;
        r[24..28].copy_from_slice(&used.to_le_bytes());
        r.copy_within(at..at + 8, at + 112);
        r[at..at + 112].copy_from_slice(&a);
    });
    volume
}

/// The smallest disk for a volume, in megabytes, if so much of it is to stay free.
fn least(s: &Scratch, volume: &[u8], free: Option<u64>) -> u64 {
    let image = s.join("disk.img");
    let (all, size) = with_one(volume);
    save(&image, &all);
    let at = |megabytes: u64| RestoreOptions { free, ..at_size(megabytes) };
    let (mut low, mut high) = (8, size);
    while high - low > 1 {
        let middle = (low + high) / 2;
        if restored(s, &image, &at(middle)).is_ok() { high = middle } else { low = middle }
    }
    let (new, _) = good(restored(s, &image, &at(high)), "as small as it can be");
    _ = same(volume, volume_of(&new), "as small as it can be");
    high
}

/// A volume without free room is of no use: Windows cannot make shadow copies there, and programs cannot write anything.
#[test]
fn some_room_stays_free() {
    let s = Scratch::new("restore-free");
    let volume = by_windows("clusters of 65536");
    assert_eq!(least(&s, &volume, None), least(&s, &volume, Some(0)) + 48);
}

/// Newer versions of Windows set room aside for their updates. A volume on which nothing else is free is full for everybody, so what is left of that room has to come along.
#[test]
fn room_that_windows_has_set_aside() {
    let s = Scratch::new("restore-aside");
    let volume = by_windows("clusters of 4096, sectors of 512");
    let without = least(&s, &volume, Some(0));
    // 2,560 clusters are 10 MB, and what is in use already is among the clusters in use
    for (kinds, megabytes) in [
        ([(0, 0), (0, 0), (0, 0)], 0),
        ([(2560, 0), (0, 0), (0, 0)], 10),
        ([(3000, 1720), (1280, 0), (0, 0)], 10),
        ([(500, 2000), (0, 0), (300, 300)], 0),
    ] {
        assert_eq!(least(&s, &set_aside(&volume, kinds, 12), Some(0)), without + megabytes, "{kinds:?}");
    }
}

/// Clusters that the old drive could not read have nothing to do with the new one, and nobody has lost anything in them.
#[test]
fn bad_clusters_are_forgotten() {
    let s = Scratch::new("restore-bad");
    let mut volume = by_windows("clusters of 4096, sectors of 512");
    let (map, clusters, free) = {
        let v = Volume::open(&volume).unwrap();
        let map = v.place(v.runs_of(6, ""), 0).unwrap();
        // three of them, in the middle and at the end
        let free = |from: u64| (from..).find(|c| volume[map + *c as usize / 8] >> (c % 8) & 1 == 0).unwrap();
        (map, v.clusters, [free(v.clusters / 2), free(v.clusters / 2 + 900), free(v.clusters * 15 / 16)])
    };
    for c in free {
        volume[map + c as usize / 8] |= 1 << (c % 8);
    }
    changed(&mut volume, 8, |r| {
        let number = |r: &[u8], at: usize| u32::from_le_bytes(r[at..at + 4].try_into().unwrap()) as usize;
        let mut at = usize::from(r[20]);
        while number(r, at) != 0x80 || r[at + 8] == 0 {
            at += number(r, at + 4);
        }
        let runs = at + usize::from(r[at + 32]);
        let (mut code, mut done, mut place) = (Vec::new(), 0, 0);
        for c in free {
            code.push(0x04);
            code.extend(((c - done) as u32).to_le_bytes());
            code.extend([0x41, 1]);
            code.extend((c as i32 - place).to_le_bytes());
            (done, place) = (c + 1, c as i32);
        }
        code.push(0x04);
        code.extend(((clusters - done) as u32).to_le_bytes());
        code.extend([0xFF; 4]); // whatever stands behind its end
        code[3 * 11 + 5] = 0;
        let end = (runs + code.len()).next_multiple_of(8);
        r[runs..runs + code.len()].copy_from_slice(&code);
        r[at + 4..at + 8].copy_from_slice(&((end - at) as u32).to_le_bytes());
        r[end..end + 8].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        r[24..28].copy_from_slice(&((end + 8) as u32).to_le_bytes());
    });
    let v = Volume::open(&volume).unwrap();
    assert_eq!(v.runs_of(8, "$Bad").iter().filter_map(|r| r.at).collect::<Vec<_>>(), free);
    let (all, size) = with_one(&volume);
    let image = s.join("disk.img");
    save(&image, &all);
    for megabytes in [size - LESS, size - 11, size + 30] {
        let what = format!("{megabytes} MB");
        let (new, _) = good(restored(&s, &image, &at_size(megabytes)), &what);
        let there = volume_of(&new);
        same(&volume, there, &what);
        let there = Volume::open(there).unwrap();
        assert_eq!(there.runs_of(8, "$Bad"), [ntfs::Run { count: there.clusters, at: None }], "{what}");
    }
}

/// Windows would go on writing into old shadow copies, by their places on the volume.
#[test]
fn no_list_of_old_shadow_copies() {
    let s = Scratch::new("restore-shadows");
    let mut volume = by_windows("clusters of 4096, sectors of 512");
    const LIST: usize = 0x1E30;
    assert_eq!(volume[0x1E00..0x1E04], [0x6B, 0x87, 0x08, 0x38], "Windows has been there");
    volume[LIST..LIST + 8].copy_from_slice(&0x0123_4000u64.to_le_bytes());
    let (all, size) = with_one(&volume);
    let image = s.join("disk.img");
    save(&image, &all);
    for megabytes in [size - LESS, size, size + 30] {
        let (new, _) = good(restored(&s, &image, &at_size(megabytes)), "restore");
        let there = &volume_of(&new)[LIST..LIST + 8];
        assert_eq!(there == [0; 8], megabytes != size, "{megabytes} of {size} MB");
    }
}

/// Writes an entry of a table of the older kind. All numbers are bytes.
fn old_entry(disk: &mut [u8], table: usize, i: usize, kind: u8, from: usize, size: usize) {
    let e = &mut disk[table + 446 + 16 * i..][..16];
    e[4] = kind;
    e[8..12].copy_from_slice(&((from / 512) as u32).to_le_bytes());
    e[12..].copy_from_slice(&((size / 512) as u32).to_le_bytes());
    disk[table + 510..table + 512].copy_from_slice(&[0x55, 0xAA]);
}

/// With the older kind of table, Windows is found by the byte with which its partition begins. So it stays there, or the image is refused. The Windows that gives up the room never has to move, and neither does anything on a larger drive.
#[test]
fn a_windows_that_has_to_stay() {
    let s = Scratch::new("restore-stays");
    let (large, windows) = (by_windows("clusters of 65536"), by_windows("clusters of 4096, sectors of 512"));
    let mut volumes = volumes().into_iter();
    let other = volumes.find(|v| !v.0.contains("clusters of") && &v.1[3..7] == b"NTFS").expect("a volume of Linux").1;
    let m = MB as usize;
    for (second, is_windows) in [(&windows, true), (&other, false)] {
        let (a, b) = (large.len().div_ceil(m), second.len().div_ceil(m));
        assert!(a > b, "the first one is to give up the room");
        let total = 1 + a + b;
        let mut all = vec![0; total * m];
        old_entry(&mut all, 0, 0, 7, m, a * m);
        old_entry(&mut all, 0, 1, 7, (1 + a) * m, b * m);
        all[m..m + large.len()].copy_from_slice(&large);
        all[(1 + a) * m..][..second.len()].copy_from_slice(second);
        let image = s.join("disk.img");
        save(&image, &all);
        for megabytes in [total - LESS as usize, total + 30] {
            let what = format!("Windows: {is_windows}, {megabytes} MB instead of {total}");
            if is_windows && megabytes < total {
                let e = refused(&s, &image, &at_size(megabytes as u64), "partition 2 would have to move");
                assert!(
                    e.to_string().contains(&format!("needs a drive with at least {}.", gigabytes(total as u64))),
                    "{e}"
                );
                continue;
            }
            let (new, info) = good(restored(&s, &image, &at_size(megabytes as u64)), &what);
            if is_windows {
                assert!(new[..all.len()] == all[..] && new[all.len()..].iter().all(|b| *b == 0), "{what}");
                assert!(info.partitions.iter().all(|p| p.size == p.size_before), "{what}");
            } else {
                let now = 1 + a + megabytes - total;
                _ = same(&large, &new[m..now * m], &what);
                assert!(new[now * m..][..second.len()] == second[..], "{what}");
            }
        }
    }
}

/// With the older kind of table, a second Windows can also lie in an extended partition, and a PC of that kind starts from the partition that is marked for it, whatever is in there. Neither of them may move.
#[test]
fn what_starts_a_pc_stays() {
    let s = Scratch::new("restore-starts");
    let mut c = Content::new("restore-starts");
    let (large, windows) = (by_windows("clusters of 65536"), by_windows("clusters of 4096, sectors of 512"));
    let m = MB as usize;
    let (a, b) = (large.len().div_ceil(m), windows.len().div_ceil(m));
    let noise = c.any(2 * m);
    let mut locked = noise.clone();
    locked[3..11].copy_from_slice(b"-FVE-FS-");
    let image = s.join("disk.img");
    // C:, and behind it an extended partition with two others in it, or one that is marked
    for (what, second, is_marked) in [
        ("a Windows in an extended partition", &windows, false),
        ("nobody can see whether there is a Windows, because BitLocker has locked it", &locked, false),
        ("nothing that starts", &noise, false),
        ("a marked partition of another kind", &noise, true),
    ] {
        let total = 1 + a + b + 6;
        let mut all = vec![0; total * m];
        old_entry(&mut all, 0, 0, 7, m, a * m);
        all[m..m + large.len()].copy_from_slice(&large);
        let behind = 1 + a;
        let place = if is_marked {
            old_entry(&mut all, 0, 1, 0x0C, behind * m, (b + 6) * m);
            all[446 + 16] = 0x80;
            behind
        } else {
            old_entry(&mut all, 0, 1, 0x0F, behind * m, (b + 6) * m);
            old_entry(&mut all, behind * m, 0, 0x83, m, 2 * m);
            old_entry(&mut all, behind * m, 1, 5, 4 * m, (b + 2) * m);
            old_entry(&mut all, (behind + 4) * m, 0, 7, m, b * m);
            behind + 5
        };
        all[place * m..][..second.len()].copy_from_slice(second);
        save(&image, &all);
        let may_move = what.starts_with("nothing");
        for megabytes in [total - LESS as usize, total + 30] {
            let what = format!("{what}, {megabytes} MB instead of {total}");
            if !may_move && megabytes < total {
                let e = refused(&s, &image, &at_size(megabytes as u64), "partition 2 would have to move");
                assert!(e.to_string().contains(&gigabytes(total as u64)), "{what}: {e}");
                continue;
            }
            let (new, info) = good(restored(&s, &image, &at_size(megabytes as u64)), &what);
            let at = if may_move { behind + megabytes - total } else { behind };
            // Windows knows its drives by their places
            assert_eq!([info.partitions[0].other_letter, info.partitions[1].other_letter], [false, may_move], "{what}");
            assert!(new[at * m..][..(b + 6) * m] == all[behind * m..], "{what}");
            assert!(may_move || new[..all.len()] == all[..], "{what}: something has moved");
        }
    }
}

/// Drives of other makers have a few sectors more, and not every partition ends with a whole megabyte. Nobody finds a drive with exactly the same size.
#[test]
fn a_few_sectors_more() {
    let s = Scratch::new("restore-sectors");
    let mut c = Content::new("restore-sectors");
    let m = MB as usize;
    let (image, mut noise) = (s.join("disk.img"), c.any(3 * m));
    // It only says that it is a volume, so it cannot give up any room. One partition, which ends with the disk, and not with a megabyte.
    noise[..512].copy_from_slice(&by_windows("clusters of 512")[..512]);
    let size = 9 * m + 300 * 512;
    let mut older = vec![0; size];
    older[m..4 * m].copy_from_slice(&noise);
    old_entry(&mut older, 0, 0, 7, m, size - m);
    let mut newer = vec![0; size];
    newer[m..4 * m].copy_from_slice(&noise);
    // as far as the second table
    disks::gpt_around(&mut newer, &[(disks::LINUX, "a name", m, size - m - 33 * 512)], 512);
    for (old, what) in [(older, "the older kind"), (newer, "the newer kind")] {
        save(&image, &old);
        let to = |size: usize| RestoreOptions { size: Some(size as u64), ..at_size(0) };
        for more in [512, 8 * 512, 200 * 512, 2000 * 512, 5 * m + 512] {
            let (new, info) = good(restored(&s, &image, &to(size + more)), &format!("{what}, {more} bytes more"));
            assert!(new.len() == size + more && info.partitions[0].size == info.partitions[0].size_before);
            assert!(new[m..size - 33 * 512] == old[m..size - 33 * 512], "{what}, {more} bytes more");
        }
        refused(&s, &image, &to(size - 512), "This image needs a drive with at least");
        // with a few free sectors behind the partition, it also works on a drive that has a few less, and both tables are where they belong
        let mut all = old;
        all.resize(size + 200 * 512, 0);
        if what == "the newer kind" {
            disks::gpt_around(&mut all, &[(disks::LINUX, "a name", m, size - m - 33 * 512)], 512);
        }
        save(&image, &all);
        for new_size in [size, size + 100 * 512, size + 300 * 512] {
            let (new, info) = good(restored(&s, &image, &to(new_size)), &format!("{what}, {new_size} bytes"));
            assert!(new.len() == new_size && info.partitions[0].size == info.partitions[0].size_before);
            assert!(new[m..size - 33 * 512] == all[m..size - 33 * 512], "{what}, {new_size} bytes");
            if what == "the newer kind" {
                assert_eq!(table_of(&new, 512)[0].3, size - m - 33 * 512);
            }
        }
    }
}

/// People type a size such as 500 GB, which is no whole number of sectors of 4096 bytes. The disk ends with a whole one, and the second table stands at its end.
#[test]
fn sizes_between_two_sectors() {
    let s = Scratch::new("restore-between");
    let volume = by_windows("sectors of 4096");
    let size = (volume.len() as u64).div_ceil(MB);
    let image = s.join("disk.img");
    save(&image, disk(&[(disks::WINDOWS, &volume, size)], 0, size + 9, 4096));
    for more in [-20 * MB as i64, 0, 30 * MB as i64] {
        let asked = (((size + 9) * MB) as i64 + more) as u64 + 2048;
        let options = RestoreOptions { size: Some(asked), ..at_size(0) };
        let to = s.join("new.vhdx");
        let info = good(restore(&image, &to, &options, NO_PROGRESS, &StopToken::new()), "restore");
        let (new, sector) = disks::contents_of(&to);
        assert_eq!((new.len() as u64, info.size, sector), (asked - 2048, asked - 2048, 4096));
        let table = table_of(&new, 4096);
        same(&volume, &new[table[0].2..][..table[0].3], &format!("{asked} bytes"));
    }
}

/// Nobody makes a table whose entries lie among the partitions. But if somebody has, no partition may come to lie there.
#[test]
fn a_table_in_the_way() {
    let s = Scratch::new("restore-table");
    let mut c = Content::new("restore-table");
    let volume = by_windows("clusters of 4096, sectors of 512");
    let (size, noise, m) = ((volume.len() as u64).div_ceil(MB), c.any(3 * MB as usize), MB as usize);
    let mut all = disk(&[(disks::WINDOWS, &volume, size), (disks::LINUX, &noise, 3)], 1, size + 9, 512);
    // in the free megabyte between both
    let place = (1 + size as usize) * m;
    all.copy_within(1024..1024 + 128 * 128, place);
    all[1024..1024 + 128 * 128].fill(0);
    all[512 + 72..512 + 80].copy_from_slice(&(place as u64 / 512).to_le_bytes());
    all[512 + 16..512 + 20].fill(0);
    let sum = crc32(0, &all[512..512 + 92]);
    all[512 + 16..512 + 20].copy_from_slice(&sum.to_le_bytes());
    let image = s.join("disk.img");
    save(&image, &all);
    refused(&s, &image, &at_size(size + 5), "Furl can't move the partitions on this disk");
    // with even less room, the partition behind it moves past it
    let (new, _) = good(restored(&s, &image, &at_size(size - 12)), "past it");
    assert!(new.windows(m).step_by(m).any(|w| w == &noise[..m]), "past it");
    let (new, _) = good(restored(&s, &image, &at_size(size + 50)), "a larger drive");
    assert!(new[..all.len()] == all[..], "a larger drive");
}

/// If a volume cannot become larger, it stays as it is, and the rest of the drive is free. Here the map needs more room, and there is none in its record to say where that is.
#[test]
fn a_volume_that_cannot_grow() {
    let s = Scratch::new("restore-grow");
    let mut volume = by_windows("clusters of 4096, sectors of 512");
    changed(&mut volume, 6, |r| {
        let number = |r: &[u8], at: usize| u32::from_le_bytes(r[at..at + 4].try_into().unwrap()) as usize;
        let mut at = usize::from(r[20]);
        while number(r, at) != 0xFFFF_FFFF {
            at += number(r, at + 4);
        }
        // the last attribute there can be takes all that is left
        let size = (r.len() - at - 8) / 8 * 8;
        r.copy_within(at..at + 8, at + size);
        r[at..at + size].fill(0);
        for (place, n) in [(0, 0x100), (4, size as u32), (16, size as u32 - 24)] {
            r[at + place..at + place + 4].copy_from_slice(&n.to_le_bytes());
        }
        (r[at + 14], r[at + 20]) = (r[40], 24);
        r[40] += 1;
        let used = (at + size + 8) as u32;
        r[24..28].copy_from_slice(&used.to_le_bytes());
    });
    let (all, size) = with_one(&volume);
    let image = s.join("disk.img");
    save(&image, &all);
    let (new, _) = good(restored(&s, &image, &at_size(size + 1)), "the map has room");
    assert!(volume_of(&new).len() as u64 > volume.len() as u64);
    let (new, info) = good(restored(&s, &image, &at_size(5 * size)), "a much larger drive");
    assert!(new[..all.len()] == all[..] && info.partitions[0].size == info.partitions[0].size_before);
    let (new, _) = good(restored(&s, &image, &at_size(size - LESS)), "a smaller drive");
    _ = same(&volume, volume_of(&new), "a smaller drive");
}

/// The older kind of table. What lies in an extended partition moves with it, and so do its own tables.
#[test]
fn the_older_kind_of_table() {
    let s = Scratch::new("restore-mbr");
    let mut c = Content::new("restore-mbr");
    let volume = by_windows("clusters of 4096, sectors of 512");
    let size = (volume.len() as u64).div_ceil(MB) as usize;
    let (first, inner) = (c.any(3 * MB as usize), c.any(2 * MB as usize));
    // the system partition, C:, one for repairs, and an extended one with two others in it
    let m = MB as usize;
    let end = 6 + size;
    let total = end + 15;
    let mut all = vec![0; total * m];
    all[..440].fill(0xFA); // the program that starts the PC, and the number of the disk
    all[440..444].copy_from_slice(&[1, 2, 3, 4]);
    old_entry(&mut all, 0, 0, 7, m, 3 * m);
    all[446] = 0x80; // it starts from here
    old_entry(&mut all, 0, 1, 7, 4 * m, size * m);
    old_entry(&mut all, 0, 2, 0x27, (end - 1) * m, 2 * m);
    old_entry(&mut all, 0, 3, 0x0F, (end + 2) * m, 8 * m);
    old_entry(&mut all, (end + 2) * m, 0, 0x83, m, 2 * m);
    old_entry(&mut all, (end + 2) * m, 1, 5, 4 * m, 4 * m);
    old_entry(&mut all, (end + 6) * m, 0, 0x83, m, 2 * m);
    all[m..4 * m].copy_from_slice(&first);
    all[4 * m..4 * m + volume.len()].copy_from_slice(&volume);
    for at in [end - 1, end + 3, end + 7] {
        all[at * m..(at + 2) * m].copy_from_slice(&inner);
    }
    let image = s.join("disk.img");
    save(&image, &all);
    let number = |disk: &[u8], at: usize| u32::from_le_bytes(disk[at..at + 4].try_into().unwrap()) as usize * 512;
    for megabytes in [total - 1, total - 5, total - 6, total - 7, total - 20, total + 1, total + 33] {
        let what = format!("{megabytes} MB instead of {total}");
        let (new, info) = good(restored(&s, &image, &at_size(megabytes as u64)), &what);
        assert_eq!(new.len(), megabytes * m);
        assert!(new[..446] == all[..446] && new[446] == 0x80 && info.partitions.len() == 4, "{what}");
        let parts: Vec<_> =
            (0..4).map(|i| (new[446 + 16 * i + 4], number(&new, 454 + 16 * i), number(&new, 458 + 16 * i))).collect();
        // What is missing is taken from the free megabytes in front of the last partition and of the one before it, and then from C:. What is left over goes to C:.
        let (missing, more) = ((total - 5).saturating_sub(megabytes), megabytes.saturating_sub(total));
        let repairs = (end - 1 - missing.saturating_sub(1) + more) * m;
        let to = |at: usize| (at - missing + more) * m;
        let of_c = (size - missing.saturating_sub(2) + more) * m;
        let want = [(7, m, 3 * m), (7, 4 * m, of_c), (0x27, repairs, 2 * m), (0x0F, to(end + 2), 8 * m)];
        assert_eq!(parts, want, "{what}");
        // Windows looks for its recovery system by the place of that partition
        let off: Vec<_> = info.partitions.iter().map(|p| p.recovery_off).collect();
        assert_eq!(off, [None, None, (repairs != (end - 1) * m).then_some(3), None], "{what}");
        assert!(new[m..4 * m] == first[..], "{what}");
        let there = &new[4 * m..][..of_c];
        if of_c == size * m {
            assert!(there[..volume.len()] == volume[..])
        } else {
            _ = same(&volume, there, &what)
        };
        for at in [repairs, to(end + 3), to(end + 7)] {
            assert!(new[at..at + 2 * m] == inner[..], "{what}");
        }
        for table in [end + 2, end + 6] {
            assert!(new[to(table)..][..512] == all[table * m..][..512], "{what}: a table in the extended partition");
        }
    }
}

/// Disks of which nobody here knows everything come back as they were, byte for byte. On a larger drive there is free room behind them, and a smaller one is refused, even if only free room is missing: some have a list there.
#[test]
fn disks_that_nobody_knows() {
    let s = Scratch::new("restore-unknown");
    let mut c = Content::new("restore-unknown");
    let image = s.join("disk.img");
    let noise = c.make(Kind::Random, 9 * MB as usize);
    save(&image, &noise);
    refused(&s, &image, &at_size(8), "doesn't know the partitions");
    for megabytes in [9, 20] {
        let (new, info) = good(restored(&s, &image, &at_size(megabytes)), "noise");
        assert!(
            new[..noise.len()] == noise[..] && new[noise.len()..].iter().all(|b| *b == 0) && info.partitions.is_empty()
        );
    }
    let as_it_was = |all: &[u8], size: u64, what: &str| {
        save(&image, all);
        for smaller in [size - LESS, size - 1] {
            let e = refused(&s, &image, &at_size(smaller), &format!("This image {what}, so it needs a drive"));
            assert!(e.to_string().ends_with(&format!("with at least {}.", gigabytes(size))), "{e}");
        }
        for larger in [size, size + 50] {
            let (new, info) = good(restored(&s, &image, &at_size(larger)), what);
            assert!(new[..all.len()] == *all && new[all.len()..].iter().all(|b| *b == 0), "{what}, {larger} MB");
            assert!(info.partitions.iter().all(|p| p.size == p.size_before), "{what}");
        }
    };
    // these say on which place of the disk something is
    let volume = by_windows("clusters of 4096, sectors of 512");
    let (all, size) = with_one(&volume);
    for (kind, what) in [
        (*b"\xaa\xc8\x08\x58\x8f\x7e\xe0\x42\x85\xd2\xe1\xe9\x04\x34\xcf\xb3", "is from a dynamic disk"),
        (*b"\x8f\xaf\x5c\xe7\x80\xf6\xee\x4c\xaf\xa3\xb0\x01\xe5\x6e\xfc\x2d", "is from a drive in Storage Spaces"),
        (*b"Hah!IdontNeedEFI", "has a boot loader of Linux"),
    ] {
        let mut all = all.clone();
        all[1024 + 128..1024 + 144].copy_from_slice(&kind);
        let (first, last) = ((size - 7) * 2048, (size - 6) * 2048 - 1);
        all[1024 + 160..1024 + 168].copy_from_slice(&first.to_le_bytes());
        all[1024 + 168..1024 + 176].copy_from_slice(&last.to_le_bytes());
        disks::sum_up(&mut all);
        as_it_was(&all, size, what);
    }
    // a table of the newer kind that also has partitions of the older one
    let mut both = all.clone();
    both[446 + 16..446 + 32].copy_from_slice(&[0, 0, 0, 0, 7, 0, 0, 0, 0, 8, 0, 0, 0, 8, 0, 0]);
    as_it_was(&both, size, "has two kinds of partition tables");
    // and the older kind of a dynamic disk
    let mut old = vec![0; (size * MB) as usize];
    old_entry(&mut old, 0, 0, 0x42, MB as usize, ((size - 2) * MB) as usize);
    old[MB as usize..MB as usize + volume.len()].copy_from_slice(&volume);
    old[((size - 1) * MB) as usize..].copy_from_slice(&noise[..MB as usize]);
    as_it_was(&old, size, "is from a dynamic disk");
}

/// The image lies in an archive, with a password and several versions, and becomes a virtual disk.
#[test]
fn out_of_an_archive() {
    let s = Scratch::new("restore-archive");
    let volume = by_windows("clusters of 4096, sectors of 512");
    let mut later = volume.clone();
    // another label: the image is from another day
    changed(&mut later, 3, |r| {
        let label: Vec<u8> = "Furl".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let at = r.windows(label.len()).position(|w| w == label).unwrap();
        r[at] = b'B';
    });
    let (archive, source, to) = (s.join("backup.furl"), s.join("disk.img"), s.join("new.vhdx"));
    let options = CreateOptions { password: "secret".into(), ..at_level(Level::Balanced) };
    let mut size = 0;
    for v in [&volume, &later] {
        let (all, megabytes) = with_one(v);
        size = megabytes;
        save(&source, &all);
        good(image(&archive, std::slice::from_ref(&source), &options, NO_PROGRESS, &StopToken::new()), "an image");
    }
    fs::remove_file(&source).unwrap();
    for (from, version, want, label) in [
        (archive.clone(), None, &later, "Burl test"),
        (archive.join("disk.vhdx"), None, &later, "Burl test"),
        (archive.join("disk.vhdx"), Some(1), &volume, "Furl test"),
        (archive.clone(), Some(1), &volume, "Furl test"),
    ] {
        let options = RestoreOptions { password: "secret".into(), version, ..at_size(size - LESS) };
        let info = good(restore(&from, &to, &options, NO_PROGRESS, &StopToken::new()), "restore");
        assert_eq!((info.size_before, info.size, &info.partitions[0].name[..]), (size * MB, (size - LESS) * MB, label));
        let (disk, sector) = disks::contents_of(&to);
        assert_eq!((disk.len() as u64, sector), ((size - LESS) * MB, 512));
        same(want, volume_of(&disk), label);
    }
    let wrong = |from: &Path, options: RestoreOptions| {
        let before = load(&to);
        let e = restore(from, &to, &options, NO_PROGRESS, &StopToken::new()).expect_err("nothing to restore");
        assert!(load(&to) == before, "what was there is still there");
        e.code
    };
    assert_eq!(wrong(&archive, at_size(size)), Errc::PasswordRequired);
    let with_password = || RestoreOptions { password: "secret".into(), ..at_size(size) };
    assert_eq!(wrong(&archive.join("other.vhdx"), with_password()), Errc::NotFound);
    assert_eq!(wrong(&s.join("none.furl"), with_password()), Errc::NotFound);
    assert_eq!(wrong(s.path(), with_password()), Errc::Unsupported, "a folder");
}

/// A disk is mostly empty, and a file with one takes no more room than what is on it. It may be larger than the drive on which it lies.
#[cfg(windows)]
#[test]
fn what_is_empty_takes_no_room() {
    use furl_engine::archive::io::File;
    let s = Scratch::new("restore-sparse");
    let (all, size) = with_one(&by_windows("clusters of 4096, sectors of 512"));
    let (image, to) = (s.join("disk.img"), s.join("new.img"));
    save(&image, &all);
    good(restore(&image, &to, &at_size(1000 * size), NO_PROGRESS, &StopToken::new()), "a very large one");
    let file = good(File::open(&to), "the new one");
    let stored = file.stored().expect("Windows says what is stored").iter().map(|x| x.1).sum::<u64>();
    assert_eq!(good(file.size(), "its size"), 1000 * size * MB);
    assert!(stored < 2 * size * MB, "{stored} bytes for {size} MB");
}

/// A file that is there already only goes if the whole image is good. If it is damaged, or somebody cancels it while Furl is looking, the file has in it what it had before, byte for byte, and nothing else is left behind.
#[test]
fn the_image_is_checked_first() {
    let s = Scratch::new("restore-checked");
    let mut c = Content::new("restore-checked");
    let volume = by_windows("clusters of 4096, sectors of 512");
    let (size, noise) = ((volume.len() as u64).div_ceil(MB), c.make(Kind::Random, 12 * MB as usize));
    let source = s.join("disk.img");
    save(&source, disk(&[(disks::WINDOWS, &volume, size), (disks::LINUX, &noise, 12)], 0, size + 14, 512));
    let archive = s.join("backup.furl");
    let options = at_level(Level::Balanced);
    good(image(&archive, std::slice::from_ref(&source), &options, NO_PROGRESS, &StopToken::new()), "an image");
    fs::remove_file(&source).unwrap();
    let good_one = load(&archive);
    let mut damaged = good_one.clone();
    // nearly all of it is the noise
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;

    for name in ["new.img", "new.vhdx"] {
        let to = s.join(name);
        let old = c.any(5 * MB as usize);
        save(&to, &old);
        let files = || fs::read_dir(s.path()).unwrap().count();
        let before = files();
        // With the last step that it came to. Of those before only some are heard, but nobody begins to write and then goes back to the check.
        let run = |archive: &[u8], skip_check: bool, cancels: bool| {
            save(s.join("backup.furl"), archive);
            let (last, stop) = (Mutex::new(Phase::Scanning), StopToken::new());
            let report = |p: &Progress| {
                *last.lock().unwrap() = p.phase;
                if cancels && p.phase == Phase::Checking && p.bytes_done > 0 {
                    stop.stop();
                }
            };
            let options = RestoreOptions { skip_check, ..at_size(size + 14 - LESS) };
            let r = restore(&s.join("backup.furl"), &to, &options, Some(&report), &stop);
            (r, last.into_inner().unwrap())
        };
        let is_as_before = || load(&to) == old && files() == before;
        for (skip_check, last) in [(false, Phase::Checking), (true, Phase::Extracting)] {
            let (r, seen) = run(&damaged, skip_check, false);
            let e = r.expect_err("it is damaged");
            assert_eq!((e.code, &e.to_string()[..]), (Errc::Corrupt, "\"backup.furl\" is damaged."), "{name}");
            assert_eq!(seen, last, "{name}: it was found in another step");
            assert!(is_as_before(), "{name}: what was there is not what it was");
        }
        // a quick PC may be through before anybody has cancelled it
        let is_cancelled = (0..50).any(|_| {
            let (r, seen) = run(&good_one, false, true);
            let Err(e) = r else {
                save(&to, &old);
                return false;
            };
            assert_eq!((e.code, seen), (Errc::Cancelled, Phase::Checking), "{name}: {e:?}");
            assert!(is_as_before(), "{name}: what was there is not what it was");
            true
        });
        assert!(is_cancelled, "{name}: nobody could cancel it");
        good(run(&good_one, false, false).0, name);
        assert!(load(&to) != old && files() == before);
        // where there is nothing, nothing can go, and nobody has to look twice
        fs::remove_file(&to).unwrap();
        let (r, seen) = run(&damaged, false, false);
        assert!(r.is_err() && seen == Phase::Extracting && files() == before - 1, "{name}: {seen:?}");
    }
}

/// Nothing is written before somebody has agreed, and whoever stops it has the file that was there before.
#[test]
fn somebody_says_no() {
    let s = Scratch::new("restore-no");
    let (all, size) = with_one(&by_windows("clusters of 4096, sectors of 512"));
    let (image, to) = (s.join("disk.img"), s.join("new.img"));
    save(&image, &all);
    save(&to, "something else");
    let (asked, stop) = (Arc::new(AtomicUsize::new(0)), StopToken::new());
    let files = || fs::read_dir(s.path()).unwrap().count();
    let before = files();
    for stops in [false, true] {
        let (heard, token) = (asked.clone(), stop.clone());
        let confirm = Arc::new(move |i: &RestoreInfo| {
            heard.fetch_add(i.partitions.len(), Relaxed);
            if stops {
                token.stop();
            }
            stops
        });
        let options = RestoreOptions { confirm, ..at_size(size - LESS) };
        let e = restore(&image, &to, &options, NO_PROGRESS, &stop).expect_err("somebody has said no");
        assert_eq!(e.code, Errc::Cancelled);
    }
    assert_eq!((asked.load(Relaxed), files()), (2, before));
    assert_eq!(load(&to), b"something else");
    // where no file can be, nobody is asked in the first place
    let heard = asked.clone();
    let confirm = Arc::new(move |_: &RestoreInfo| heard.fetch_add(1, Relaxed) == 0);
    let folder = s.join("folder");
    fs::create_dir(&folder).unwrap();
    let options = RestoreOptions { confirm, ..at_size(size - LESS) };
    let e = restore(&image, &folder, &options, NO_PROGRESS, &StopToken::new()).expect_err("this is a folder");
    assert!(e.to_string().contains("can only restore to a new file here") && asked.load(Relaxed) == 2, "{e}");
    // how far it is, and that it ends with all of it
    let seen = Mutex::new(Vec::new());
    let report = |p: &Progress| seen.lock().unwrap().push((p.phase, p.bytes_done, p.bytes_total));
    good(restore(&image, &to, &at_size(size - LESS), Some(&report), &StopToken::new()), "restore");
    let seen = seen.into_inner().unwrap();
    let (_, done, total) = *seen.last().unwrap();
    assert!(done == total && total > MB && seen.iter().all(|p| p.1 <= p.2 || p.2 == 0), "{seen:?}");
}
