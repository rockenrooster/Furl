//! Images of drives. The volumes are Linux' work (`images/make.py`), and which of their clusters are in use is what Linux says. Every
//! cluster of a file says by itself to which one it belongs. So nothing in here has to believe what Furl makes of NTFS.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use furl_engine::archive::io::{BadDisk, pretend_bad, repair};
use furl_engine::*;
use furl_tests::*;

struct Volume {
    name: String,
    data: Vec<u8>,
    /// A bit for every cluster that is in use.
    map: Vec<u8>,
    cluster: usize,
}
fn volumes() -> Vec<Volume> {
    let a = good(open_with(Path::new("tests/images/volumes.furl"), ""), "the frozen volumes");
    let read = |name: &str| {
        let i = a.entries().iter().position(|e| e.path == name).unwrap();
        good(a.read(i as u32, u64::MAX), name)
    };
    let volume = |(name, cluster): (&str, usize)| {
        let (data, map) = (read(&format!("{name}.img")), read(&format!("{name}.map")));
        Volume { name: name.into(), data, map, cluster }
    };
    [("small clusters", 512), ("large sectors", 4096)].map(volume).into()
}
/// The file that a cluster is of: every line says it, and how many come before it.
fn owner(cluster: &[u8]) -> Option<&str> {
    let line = cluster.split(|b| *b == b'\n').nth(1)?;
    let (name, number) = std::str::from_utf8(line).ok()?.rsplit_once(':')?;
    (number.len() == 7 && number.bytes().all(|b| b.is_ascii_digit())).then_some(name)
}
const EMPTY: [&str; 3] = ["pagefile.sys", "hiberfil.sys", "SwapFile.sys"];
impl Volume {
    fn used(&self, i: usize) -> bool {
        self.map[i / 8] >> (i % 8) & 1 != 0
    }
    /// Whether that is what should have become of it.
    fn check(&self, restored: &[u8], what: &str) {
        let mut empty = 0;
        for (i, (old, new)) in self.data.chunks(self.cluster).zip(restored.chunks(self.cluster)).enumerate() {
            // the volume ends in the middle of a cluster, and with a sector that is not in the map
            let used = i == self.data.len() / self.cluster - 1 || self.used(i);
            let gone = !used || owner(old).is_some_and(|name| EMPTY.contains(&name));
            empty += usize::from(gone && used);
            let right = if gone { new.iter().all(|b| *b == 0) } else { old == new };
            assert!(right, "{what}: cluster {i} of {}, which belongs to {:?}", self.name, owner(old));
        }
        assert!(
            restored.len() >= self.data.len() && empty > 90,
            "{what}: {empty} clusters of files that are not needed"
        );
    }
    /// Fills what is free with noise.
    fn with_noise(&self, c: &mut Content) -> Vec<u8> {
        let mut data = self.data.clone();
        for (i, cluster) in data.chunks_mut(self.cluster).enumerate().filter(|(i, _)| i / 8 < self.map.len()) {
            if !self.used(i) && i * self.cluster < self.data.len() - 2 * self.cluster {
                cluster.iter_mut().for_each(|b| *b = c.rng.number() as u8);
            }
        }
        data
    }
}

/// The partitions of a new disk: where they begin, and their sizes.
fn partitions(disk: &[u8], sector: usize) -> Vec<(usize, usize)> {
    assert!(&disk[sector..sector + 8] == b"EFI PART" && disk[510..512] == [0x55, 0xAA]);
    let entries = disk[2 * sector..][..128 * 128].chunks(128).filter(|e| e[0] != 0);
    let at = |e: &[u8], at: usize| u64::from_le_bytes(e[at..at + 8].try_into().unwrap()) as usize * sector;
    entries.map(|e| (at(e, 32), at(e, 40) + sector - at(e, 32))).collect()
}

fn keep(archive: &Path, drive: &Path) -> Result<(Stats, ImageInfo)> {
    let (stats, mut about) =
        image(archive, &[drive.into()], &at_level(Level::Balanced), NO_PROGRESS, &StopToken::new())?;
    assert_eq!(about.len(), 1);
    Ok((stats, about.remove(0)))
}
/// Extracts the image and returns its path.
fn restore(s: &Scratch, archive: &Path, version: Option<u32>) -> PathBuf {
    let to = s.fresh();
    let a = match version {
        None => open_with(archive, ""),
        Some(n) => open_version(archive, "", n, &StopToken::new()),
    };
    let a = good(a, "open");
    good(a.check(), "test");
    assert!(good(a.extract_all(&to), "extract").skipped.is_empty());
    let [e] = a.entries() else { panic!("one file, not {}", a.entries().len()) };
    to.join(&e.path)
}

/// Two backups of a drive: which files have changed on it says the comparison of what is in both images. They have no checksums, so size and date have to do.
#[test]
fn what_has_changed_on_a_drive() {
    let s = Scratch::new("image-changes");
    let v = volumes().into_iter().find(|v| v.name != "large sectors").unwrap();
    let (source, archive) = (s.join("C.img"), s.join("a.furl"));
    save(&source, &v.data);
    good(keep(&archive, &source), "the first version");
    let inside = |n| {
        let path = archive.join("C.vhdx");
        good(open_version(&path, "", n, &StopToken::new()), "the image in a version")
    };
    let before = inside(1);
    let is_it = |x: &&Entry| !x.is_folder() && x.size > 0 && x.modified > 0;
    let file = before.entries().iter().rev().find(is_it).unwrap().clone();

    // another date in the table of files, which several files may share
    let mut data = v.data.clone();
    let (old, new) = (file.modified.to_le_bytes(), (file.modified + 10_000_000).to_le_bytes());
    let places: Vec<usize> = data.windows(8).enumerate().filter(|x| x.1 == old).map(|x| x.0).collect();
    places.iter().for_each(|&at| data[at..at + 8].copy_from_slice(&new));
    save(&source, &data);
    good(keep(&archive, &source), "the second version");
    let after = inside(2);
    let all = good(differences_by_date(&*before, &*after), "compare").files;
    let path = |i: Option<u32>| &after.entries()[i.unwrap() as usize].path;
    assert!(all.iter().any(|d| d.change == Change::Changed && *path(d.after) == file.path), "{all:?}");
    for d in &all {
        let was = &before.entries()[d.before.unwrap() as usize];
        assert!(d.change == Change::Changed && was.modified == file.modified, "{}", was.path);
    }
    assert!(good(differences_by_date(&*before, &*inside(1)), "the same").files.is_empty());
}

#[test]
fn volumes_come_back() {
    let s = Scratch::new("images");
    let mut c = Content::new("images");
    for v in volumes() {
        let source = s.join(format!("{}.img", v.name));
        save(&source, &v.data);
        let archive = s.join(format!("{}.furl", v.name));
        let (stats, about) = good(keep(&archive, &source), &v.name);
        assert_eq!((stats.files, stats.skipped.len(), &about.name), (1, 0, &format!("{}.vhdx", v.name)));
        assert_eq!((about.unknown, about.size), (0, v.data.len() as u64));
        let clusters = v.data.len() / v.cluster - 1;
        let free = (0..clusters).filter(|&i| !v.used(i)).count() * v.cluster;
        assert_eq!(about.free, free as u64, "{}", v.name);
        let mut names: Vec<&str> = about.left_out.iter().map(|x| &x.0[..]).collect();
        names.sort_unstable();
        assert_eq!(names, ["hiberfil.sys", "pagefile.sys", "swapfile.sys"]);

        let disk = restore(&s, &archive, None);
        assert_eq!(fs::metadata(&disk).unwrap().len(), about.file_size);
        let (data, sector) = disks::contents_of(&disk);
        assert_eq!(sector, if v.name == "large sectors" { 4096 } else { 512 });
        let parts = partitions(&data, sector);
        assert_eq!(parts, [(1 << 20, v.data.len())]);
        v.check(&data[1 << 20..][..v.data.len()], "restored");

        // what is free takes no room, whatever is in there
        save(&source, v.with_noise(&mut c));
        let noisy = s.join(format!("{} with noise.furl", v.name));
        good(keep(&noisy, &source), "noise");
        let (plain, noisy) = (fs::metadata(&archive).unwrap().len(), fs::metadata(&noisy).unwrap().len());
        assert!(noisy <= plain + 100, "{plain} bytes, and {noisy} with noise in free clusters");
    }
}

#[test]
fn versions_of_a_volume() {
    let s = Scratch::new("image-versions");
    let (archive, source) = (s.join("a.furl"), s.join("disk.img"));
    let v = &volumes()[0];
    save(&source, &v.data);
    // long ago, or it may have changed after it was read
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(100_000);
    fs::File::options().write(true).open(&source).unwrap().set_modified(long_ago).unwrap();
    let first = good(keep(&archive, &source), "first").0.version.unwrap();
    let same = good(keep(&archive, &source), "same").0.version.unwrap();
    assert_eq!((same.number, same.read), (2, 0), "nobody has changed the file, so nobody reads it");

    let mut changed = Volume { name: v.name.clone(), data: v.data.clone(), map: v.map.clone(), cluster: v.cluster };
    let mut count = 0;
    for cluster in changed.data.chunks_mut(v.cluster) {
        if owner(cluster) == Some("Docs/letter.txt") {
            count += 1;
            if count % 100 == 0 {
                cluster[60..70].copy_from_slice(b"new words:");
            }
        }
    }
    assert_eq!(count, 700);
    save(&source, &changed.data);
    let next = good(keep(&archive, &source), "changed").0.version.unwrap();
    assert!(next.read > 3 << 20 && next.added < first.added / 4, "{} added first, {} then", first.added, next.added);
    for (n, right) in [(1, v), (2, v), (3, &changed)] {
        let (data, _) = disks::contents_of(&restore(&s, &archive, Some(n)));
        right.check(&data[1 << 20..][..v.data.len()], &format!("version {n}"));
    }
}

/// An entry of the older kind of table.
fn put_partition(disk: &mut [u8], table: usize, i: usize, kind: u8, from: usize, size: usize) {
    let e = &mut disk[table + 446 + 16 * i..][..16];
    e[4] = kind;
    e[8..12].copy_from_slice(&((from / 512) as u32).to_le_bytes());
    e[12..].copy_from_slice(&((size / 512) as u32).to_le_bytes());
    disk[table + 510..table + 512].copy_from_slice(&[0x55, 0xAA]);
}
#[test]
fn whole_disks() {
    const MB: usize = 1 << 20;
    let s = Scratch::new("disks");
    let mut c = Content::new("disks");
    let v = &volumes()[0];
    // one with a volume, something unknown, and a volume in an extended partition
    let n = v.data.len();
    let mut disk = vec![0; 24 * MB];
    put_partition(&mut disk, 0, 0, 7, MB, n);
    put_partition(&mut disk, 0, 1, 0x83, 8 * MB, 2 * MB);
    put_partition(&mut disk, 0, 2, 0x0F, 11 * MB, 10 * MB);
    put_partition(&mut disk, 11 * MB, 0, 7, MB, n);
    disk[MB..MB + n].copy_from_slice(&v.data);
    disk[8 * MB..10 * MB].iter_mut().for_each(|b| *b = c.rng.number() as u8);
    disk[12 * MB..12 * MB + n].copy_from_slice(&v.data);
    disk[23 * MB + 5] = 9; // nobody knows whose that is
    let (source, archive) = (s.join("old.img"), s.join("old.furl"));
    save(&source, &disk);
    let about = good(keep(&archive, &source), "old kind").1;
    assert_eq!((about.unknown, about.left_out.len(), about.size), (1, 6, disk.len() as u64));
    let restored = restore(&s, &archive, None);
    let (data, sector) = disks::contents_of(&restored);
    assert_eq!((data.len(), sector), (disk.len(), 512));
    for at in [MB, 12 * MB] {
        v.check(&data[at..at + n], "a volume on a disk");
    }
    let others = [0..MB, MB + n..12 * MB, 12 * MB + n..disk.len()];
    assert!(others.into_iter().all(|r| data[r.clone()] == disk[r]), "nothing else is touched");

    // a virtual disk can be the source as well, and another image of the same does not change anything any more
    let again = s.join("again.furl");
    good(keep(&again, &restored), "from a virtual disk");
    assert!(disks::contents_of(&restore(&s, &again, None)).0 == data);
}

/// A disk that is in use, of which not everything can be copied beforehand: what is in there may change between two looks. Whatever ends up in the archive is
/// one of them, and the checksums belong to that.
#[test]
fn what_changes_while_it_is_read() {
    use furl_engine::archive::io::{Found, MadeUp};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    // files that end with a page are never looked at where they lie
    const SIZE: usize = (30 << 20) + 1000;
    /// Every block of 64 KB says how many looks there have been before.
    struct Restless(Vec<u8>, AtomicU64);
    impl MadeUp for Restless {
        fn size(&self) -> u64 {
            SIZE as u64
        }
        fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
            let n = to.len().min(SIZE - offset as usize);
            to[..n].copy_from_slice(&self.0[offset as usize..][..n]);
            let look = self.1.fetch_add(1, Relaxed).to_le_bytes();
            for block in (offset as usize).next_multiple_of(65536)..offset as usize + n.saturating_sub(7) {
                if block % 65536 == 0 {
                    to[block - offset as usize..][..8].copy_from_slice(&look);
                }
            }
            Ok(n)
        }
        fn is_still(&self) -> bool {
            false
        }
    }
    let s = Scratch::new("restless");
    let mut c = Content::new("restless");
    let mut data = c.any(SIZE);
    data.resize(SIZE, 7);
    // there is a file where it is said to come from, with other contents: nobody may take these
    let source = s.join("source.img");
    save(&source, vec![b'x'; SIZE]);
    for level in [Level::Fast, Level::Balanced, Level::Maximum] {
        let archive = s.join(format!("{level:?}.furl"));
        for version in 1..=2 {
            let look = || {
                let made = Arc::new(Restless(data.clone(), AtomicU64::new(1000 * version)));
                let (name, size) = ("disk.vhdx".into(), SIZE as u64);
                Ok(vec![Found {
                    source: source.clone(),
                    name,
                    size,
                    modified: version,
                    made: Some(made),
                    ..Default::default()
                }])
            };
            let stop = StopToken::new();
            let made = furl_engine::archive::versions::keep(&archive, &look, &at_level(level), NO_PROGRESS, &stop);
            good(made, "keep it");
            let a = good(open_with(&archive, ""), "open");
            good(a.check(), "every checksum");
            let back = good(a.read(0, u64::MAX), "read");
            assert_eq!(back.len(), SIZE);
            for (i, (was, is)) in data.chunks(65536).zip(back.chunks(65536)).enumerate() {
                let look = u64::from_le_bytes(is[..8].try_into().unwrap());
                assert!((1000 * version..1000 * (version + 1)).contains(&look) && was[8..] == is[8..], "block {i}");
            }
        }
    }
}

#[test]
fn what_is_no_drive() {
    let s = Scratch::new("no-drive");
    let archive = s.join("a.furl");
    let refused = |source: &Path, code: Errc, why: &str| {
        let e = keep(&archive, source).expect_err("that is no drive");
        assert!(e.code == code && e.to_string().contains(why), "{e:?}");
        assert!(!archive.exists(), "nothing stays behind");
    };
    refused(&s.join("missing.img"), Errc::NotFound, "missing.img");
    refused(s.path(), Errc::InvalidArgument, "For folders there are snapshots");
    #[cfg(windows)]
    refused(Path::new(r"\\.\PhysicalDrive99999"), Errc::NotFound, "PhysicalDrive99999");
    let of_a_file = disk_of(&s.join("missing.img")).expect_err("only drives lie on disks");
    assert_eq!(of_a_file.code, Errc::InvalidArgument);
    let v = &volumes()[0];
    let source = s.join("disk.img");
    // where the table of all files begins
    let mut damaged = v.data.clone();
    let table = u64::from_le_bytes(damaged[48..56].try_into().unwrap()) as usize * v.cluster;
    damaged[table..table + 8].fill(0);
    save(&source, &damaged);
    refused(&source, Errc::Unsupported, "chkdsk");
    save(&source, &v.data[..v.data.len() / 2]);
    refused(&source, Errc::Unsupported, "chkdsk");

    // anything else is taken as it is
    save(&source, b"Not much of a disk");
    let about = good(keep(&archive, &source), "a little text").1;
    assert_eq!((about.unknown, about.free), (1, 0));
    let (data, _) = disks::contents_of(&restore(&s, &archive, None));
    assert!(data.starts_with(b"Not much of a disk") && data.len() == 512);
}

/// Windows has the last word on what a virtual disk is. To look into one and to copy it needs no special rights.
#[cfg(windows)]
#[test]
fn windows_reads_them() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Storage::Vhd::*;
    let kind = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    };
    let wide = |p: &Path| p.to_str().unwrap().encode_utf16().chain([0]).collect::<Vec<u16>>();
    let s = Scratch::new("by-windows");
    for v in volumes() {
        let (source, archive) = (s.join("disk.img"), s.join(format!("{}.furl", v.name)));
        save(&source, &v.data);
        good(keep(&archive, &source), &v.name);
        let ours = restore(&s, &archive, None);
        let (data, sector) = disks::contents_of(&ours);
        let theirs = s.join(format!("{}.vhdx", v.name));
        unsafe {
            let mut disk: HANDLE = core::ptr::null_mut();
            let mut p: OPEN_VIRTUAL_DISK_PARAMETERS = core::mem::zeroed();
            p.Version = OPEN_VIRTUAL_DISK_VERSION_2;
            p.Anonymous.Version2.ReadOnly = 1;
            assert_eq!(OpenVirtualDisk(&kind, wide(&ours).as_ptr(), 0, 0, &p, &mut disk), 0, "Windows opens it");
            let mut info: GET_VIRTUAL_DISK_INFO = core::mem::zeroed();
            info.Version = GET_VIRTUAL_DISK_INFO_SIZE;
            let mut size = size_of_val(&info) as u32;
            assert_eq!(GetVirtualDiskInformation(disk, &mut size, &mut info, core::ptr::null_mut()), 0);
            let there = info.Anonymous.Size;
            assert_eq!((there.VirtualSize, there.SectorSize), (data.len() as u64, sector as u32));
            CloseHandle(disk);

            let mut p: CREATE_VIRTUAL_DISK_PARAMETERS = core::mem::zeroed();
            p.Version = CREATE_VIRTUAL_DISK_VERSION_2;
            let from = wide(&ours);
            p.Anonymous.Version2.SourcePath = from.as_ptr();
            p.Anonymous.Version2.SourceVirtualStorageType = kind;
            p.Anonymous.Version2.SectorSizeInBytes = sector as u32;
            let to = wide(&theirs);
            let r =
                CreateVirtualDisk(&kind, to.as_ptr(), 0, core::ptr::null_mut(), 0, 0, &p, core::ptr::null(), &mut disk);
            assert_eq!(r, 0, "Windows copies it");
            CloseHandle(disk);
        }
        assert!(disks::contents_of(&theirs) == (data.clone(), sector), "and reads the same");
        // and what Windows has written Furl can read
        let back = s.join("back.furl");
        good(keep(&back, &theirs), "a disk of Windows");
        let again = disks::contents_of(&restore(&s, &back, None)).0;
        v.check(&again[1 << 20..][..v.data.len()], "after Windows had it");
        fs::remove_file(&back).unwrap();
    }
}

// ---- looking into virtual disks and images of drives, through the library of 7-Zip

/// What `make.py` writes into a file: every line says to which one it belongs, and how many come before it.
fn lines(name: &str, size: usize) -> Vec<u8> {
    (0..).flat_map(|k| format!("{name}:{k:07}\n").into_bytes()).take(size).collect()
}
fn holes() -> Vec<u8> {
    let mut all = vec![0; 2_000_000];
    all[23 << 16..24 << 16].copy_from_slice(&lines("holes.txt", 1 << 16));
    all
}
/// The two drives, and what is on them.
struct Drives {
    ext4: Vec<u8>,
    ntfs: Vec<u8>,
}
fn drives() -> Drives {
    let a = good(open_with(Path::new("tests/images/drives.furl"), ""), "the frozen drives");
    let read = |name: &str| {
        let i = a.entries().iter().position(|e| e.path == name).unwrap();
        good(a.read(i as u32, u64::MAX), name)
    };
    Drives { ext4: read("ext4.img"), ntfs: read("ntfs.img") }
}
fn with_lines(all: &[(&str, usize)]) -> Files {
    all.iter().map(|&(name, size)| (name.to_string(), lines(name, size))).collect()
}
fn on_both() -> Files {
    let large = ("sub/large.txt", 700_000);
    let mut all = with_lines(&[("hello.txt", 30), ("sub/deep/größe.txt", 5000), large, ("empty.txt", 0)]);
    all.insert("the same.txt".into(), lines("hello.txt", 30));
    all
}
fn on_ext4() -> Files {
    let mut all = on_both();
    all.extend(with_lines(&[("Name.txt", 100), ("[SYS]/mine.txt", 100)]));
    all.insert(if cfg!(windows) { "name (2).txt" } else { "name.txt" }.into(), lines("name.txt", 100));
    all
}
fn on_ntfs() -> Files {
    let mut all = on_both();
    all.extend(with_lines(&[("[SYSTEM]/mine.txt", 100), ("packed/lines.txt", 300_000)]));
    all.insert("holes.txt".into(), holes());
    all
}
fn on_fat(c: &mut Content) -> Files {
    let mut all = with_lines(&[("A long name with spaces.txt", 1500), ("Folder/deep/ünï.txt", 700), ("empty", 0)]);
    all.insert("Folder/noise.bin".into(), c.make(Kind::Random, 100_000));
    all
}
fn fat_of(files: &Files) -> Vec<u8> {
    let list: Vec<(&str, &[u8])> = files.iter().map(|(name, data)| (&name[..], &data[..])).collect();
    disks::fat("FURL", &list)
}
/// All of them below a folder.
fn below(folder: &str, files: Files) -> impl Iterator<Item = (String, Vec<u8>)> {
    files.into_iter().map(move |(name, data)| (format!("{folder}/{name}"), data))
}
/// Everything that is wanted comes out as it should be, on the disk as in an archive, where nobody extracts the image itself.
fn expect(s: &Scratch, path: &Path, want: &Files, left_out: &[(&str, &str)], what: &str) -> Box<dyn Archive> {
    let around = s.fresh().join("around.furl");
    good(make(&around, &[path.to_path_buf().into()], &at_level(Level::Balanced)), what);
    let inside = around.join(path.file_name().unwrap());
    let a = expect_at(s, &inside, want, left_out, &format!("{what}, in an archive"));
    assert_eq!(a.path(), inside);
    drop(a);
    fs::remove_file(&around).unwrap(); // or somebody still has it open
    expect_at(s, path, want, left_out, what)
}
/// The same at one place: all at once and one by one. Of the others Furl says why it does not have them.
fn expect_at(s: &Scratch, path: &Path, want: &Files, left_out: &[(&str, &str)], what: &str) -> Box<dyn Archive> {
    let a = good(open_with(path, ""), what);
    let info = a.info();
    assert!(info.is_disk && !info.can_change && !info.has_checksums && !info.damaged && !info.encrypted, "{what}");
    assert!(a.entries().iter().all(|e| e.packed == e.size), "{what}: nothing is packed on a disk");
    let mut names: Vec<&str> = a.entries().iter().filter(|e| !e.is_folder()).map(|e| &e.path[..]).collect();
    let mut wanted: Vec<&str> = want.keys().map(|x| &x[..]).chain(left_out.iter().map(|x| x.0)).collect();
    names.sort_unstable();
    wanted.sort_unstable();
    assert_eq!(names, wanted, "{what}");
    let to = s.fresh();
    let r = good(a.extract_all(&to), what);
    same_files(&files_in(&to), want, what);
    assert_eq!(r.skipped.len(), left_out.len(), "{what}: {:?}", r.skipped);
    for (name, why) in left_out {
        let found = r.skipped.iter().find(|x| x.path.ends_with(name)).unwrap_or_else(|| panic!("{what}: {name}"));
        assert!(found.reason.detail.contains(why), "{what}: {found:?}");
    }
    for (i, e) in a.entries().iter().enumerate() {
        match want.get(&e.path) {
            Some(data) => assert!(good(a.whole(i), what) == *data, "{what}: {} on its own", e.path),
            None => assert!(e.is_folder() || a.whole(i).is_err() || e.size == 0, "{what}: {}", e.path),
        }
    }
    a
}
const LINKS: &str = "Links and devices are not extracted";
/// Everything that is no ordinary file. The drives have that for this test.
#[test]
fn what_is_on_a_drive() {
    if !with_7zip() {
        return;
    }
    let s = Scratch::new("drives");
    let d = drives();
    let (linux, windows, small) = (s.join("ext4.img"), s.join("ntfs.img"), s.join("fat.img"));
    save(&linux, &d.ext4);
    let a = expect(&s, &linux, &on_ext4(), &[("link", LINKS), ("pipe", LINKS)], "ext4");
    assert_eq!((&a.info().format_name[..], a.info().files), ("EXT", 10));
    save(&windows, &d.ntfs);
    // the second content of a file is not in the list, and nobody gets zeros for what Windows has packed or encrypted
    let left_out = [("link", LINKS), ("by Windows.txt", "compressed or deduplicated"), ("locked.txt", "encrypted")];
    let a = expect(&s, &windows, &on_ntfs(), &left_out, "NTFS");
    assert_eq!(&a.info().format_name, "NTFS");
    // that is no damage, but nobody can say that it is right
    let r = good(a.test(NO_PROGRESS, &never()), "NTFS");
    assert!(r.skipped.len() == 2 && r.skipped.iter().all(|x| x.reason.leaves_it_open()), "{:?}", r.skipped);
    // both kinds of FAT
    let mut c = Content::new("drives");
    let mut files = on_fat(&mut c);
    save(&small, fat_of(&files));
    assert_eq!(&expect(&s, &small, &files, &[], "FAT12").info().format_name, "FAT");
    files.insert("large.bin".into(), c.make(Kind::Random, 2_500_000));
    save(&small, fat_of(&files));
    expect(&s, &small, &files, &[], "FAT16");
}
/// Every way to keep a disk, with either table and several partitions. Each of them has a folder of its own, and what nobody can read is there as an image.
#[test]
fn virtual_disks_of_all_kinds() {
    if !with_7zip() {
        return;
    }
    let (s, d) = (Scratch::new("virtual"), drives());
    let mut c = Content::new("virtual");
    let files = on_fat(&mut c);
    let fat = fat_of(&files);
    let mut swap = c.make(Kind::Random, 40 << 10);
    swap[4086..4096].copy_from_slice(b"SWAPSPACE2");
    let mut locked = c.make(Kind::Random, 8 << 10);
    locked[..11].copy_from_slice(b"\xeb\x58\x90-FVE-FS-");
    let parts = [
        disks::partition(disks::LINUX, "root", &d.ext4),
        disks::partition(disks::RESERVED, "Microsoft reserved partition", &[0; 4096]),
        disks::partition(disks::WINDOWS, "a/b", &fat),
        disks::partition(disks::WINDOWS, "Basic data partition", &locked),
        disks::partition(disks::SWAP, "", &swap),
    ];
    let mut want: Files = below("1 My data", on_ext4()).chain(below("3 FURL", files.clone())).collect();
    want.insert("4 Basic data partition (BitLocker).img".into(), locked.clone());
    want.insert("5 swap.img".into(), swap.clone());
    let left_out = [("1 My data/link", LINKS), ("1 My data/pipe", LINKS)];
    let disk = disks::gpt(&parts, 512);
    let raw = s.join("disk.img");
    save(&raw, &disk);
    expect(&s, &raw, &want, &left_out, "a disk with a GPT");
    for name in disks::VIRTUAL {
        let path = s.join(name);
        save(&path, disks::virtual_disk(name, &disk));
        let a = expect(&s, &path, &want, &left_out, name);
        let kind = &a.info().format_name;
        assert!(name.to_uppercase().contains(&kind[..]), "{name} is called {kind}");
    }
    // large sectors
    save(&raw, disks::gpt(&parts[2..], 4096));
    let mut want: Files = below("1 FURL", files.clone()).collect();
    want.insert("2 Basic data partition (BitLocker).img".into(), locked.clone());
    want.insert("3 swap.img".into(), swap.clone());
    // the library that distributions of Linux have may be too old for that: then it knows nothing of it, or sees a single partition over all of the disk
    if cfg!(windows) || open_with(&raw, "").is_ok_and(|a| a.entries().len() > 1) {
        expect(&s, &raw, &want, &[], "sectors of 4 KB");
    }
    // the older table has no names, and from the fourth on they lie in a partition of their own
    let four = [
        disks::partition(disks::SWAP, "", &swap),
        disks::partition(disks::WINDOWS, "", &fat),
        disks::partition(disks::WINDOWS, "", &fat),
        disks::partition(disks::LINUX, "", &d.ext4),
        disks::partition(disks::WINDOWS, "", &fat),
    ];
    save(&raw, disks::mbr(&four));
    let mut want: Files = below("2 FURL", files.clone()).chain(below("4 My data", on_ext4())).collect();
    want.extend(below("3 FURL", files.clone()).chain(below("5 FURL", files.clone())));
    want.insert("1 swap.img".into(), swap.clone());
    let left_out = [("4 My data/link", LINKS), ("4 My data/pipe", LINKS)];
    let a = expect(&s, &raw, &want, &left_out, "a disk with an MBR");
    assert_eq!(&a.info().format_name, "Disk image");
    // if there is only one, its files need no folder
    save(&raw, disks::gpt(&parts[1..3], 512));
    expect(&s, &raw, &files, &[], "a single partition");
}
/// The library refuses such a VHDX, although nothing is wrong with it.
#[test]
fn disks_with_an_odd_number_of_sectors() {
    if !with_7zip() {
        return;
    }
    let (s, d) = (Scratch::new("odd-disks"), drives());
    let mut c = Content::new("odd-disks");
    let files = on_fat(&mut c);
    let fat = fat_of(&files);
    let swap = |size: usize| {
        let mut swap = Content::new("odd swap").make(Kind::Random, size);
        swap[4086..4096].copy_from_slice(b"SWAPSPACE2");
        swap
    };
    let is_odd = |size: usize| size % 1024 == 512;
    // the last partition goes as far as it can, once with each kind of table
    let with = |table: &dyn Fn(&[disks::Partition]) -> Vec<u8>, last: &[u8]| {
        table(&[
            disks::partition(disks::LINUX, "root", &d.ext4),
            disks::partition(disks::WINDOWS, "", &fat),
            disks::partition(disks::SWAP, "", last),
        ])
    };
    let newer = |parts: &[disks::Partition]| disks::gpt(parts, 512);
    let tables: [(&str, &dyn Fn(&[disks::Partition]) -> Vec<u8>); 2] = [("GPT", &newer), ("MBR", &disks::mbr)];
    for (what, table) in tables {
        let (odd, even): (Vec<_>, Vec<_>) =
            [40 << 10, (40 << 10) + 512].map(swap).into_iter().partition(|last| is_odd(with(table, last).len()));
        // the others are left as they are
        let path = s.join("even.vhdx");
        save(&path, disks::virtual_disk("a.vhdx", &with(table, &even[0])));
        let a = good(open_with(&path, ""), "an even number");
        assert!(a.entries().iter().any(|e| e.path == "3 swap.img") && !a.info().damaged);
        drop(a);
        let last = odd.into_iter().next().unwrap();
        let disk = with(table, &last);
        let mut want: Files = below("1 My data", on_ext4()).chain(below("2 FURL", files.clone())).collect();
        want.insert("3 swap.img".into(), last);
        let left_out = [("1 My data/link", LINKS), ("1 My data/pipe", LINKS)];
        let look = |path: &Path, what: &str| {
            let a = expect(&s, path, &want, &left_out, what);
            assert_eq!(&a.info().format_name, "VHDX", "{what}");
        };
        // as others make it, and with the size of the disk somewhere else in the file
        let path = s.join(format!("{what}.vhdx"));
        let mut theirs = disks::virtual_disk("a.vhdx", &disk);
        save(&path, &theirs);
        look(&path, &format!("a {what} of others"));
        disks::move_facts(&mut theirs);
        save(&path, &theirs);
        look(&path, &format!("a {what} in another order"));
        // as Furl makes it. What is restored is the disk as it was, without a sector more.
        let (source, archive) = (s.join("disk.img"), s.join(format!("{what}.furl")));
        save(&source, &disk);
        good(keep(&archive, &source), what);
        expect_at(&s, &archive.join("disk.vhdx"), &want, &left_out, &format!("a {what} in Furl's image"));
        let ours = restore(&s, &archive, None);
        assert!(disks::contents_of(&ours).0 == disk, "{what}");
        look(&ours, &format!("a {what} that Furl has restored"));
        #[cfg(windows)]
        if let Some(copy) = copy_of_windows(&ours, &s.join(format!("{what} by Windows.vhdx"))) {
            assert!(is_odd(disks::contents_of(&copy).0.len()));
            look(&copy, &format!("a {what} that Windows has copied"));
        }
    }
    // nobody knows what is on it, but all of it is there, and nothing more
    let unknown = c.make(Kind::Random, (3 << 20) + 512);
    let path = s.join("unknown.vhdx");
    save(&path, disks::virtual_disk("a.vhdx", &unknown));
    expect(&s, &path, &[("unknown.img".to_string(), unknown)].into(), &[], "a disk that nobody knows");
    // half of it is missing, and that is still said
    let whole = disks::virtual_disk("a.vhdx", &with(&disks::mbr, &swap(40 << 10)));
    for size in [whole.len() - (1 << 20), whole.len() - 512] {
        save(&path, &whole[..size]);
        let r = open_with(&path, "");
        assert!(r.is_err() || r.is_ok_and(|a| a.info().damaged), "{size} of {} bytes", whole.len());
    }
}
/// The disk in this file, written once more by Windows. None if it doesn't take one like that. To look into one and to copy it needs no special rights, and nobody sees a drive.
#[cfg(windows)]
fn copy_of_windows(from: &Path, to: &Path) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Storage::Vhd::*;
    let kind = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    };
    let wide = |p: &Path| p.to_str().unwrap().encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (source, target) = (wide(from), wide(to));
    unsafe {
        let mut disk: HANDLE = core::ptr::null_mut();
        let mut p: CREATE_VIRTUAL_DISK_PARAMETERS = core::mem::zeroed();
        p.Version = CREATE_VIRTUAL_DISK_VERSION_2;
        p.Anonymous.Version2.SourcePath = source.as_ptr();
        p.Anonymous.Version2.SourceVirtualStorageType = kind;
        p.Anonymous.Version2.SectorSizeInBytes = 512;
        let none = core::ptr::null_mut();
        let r = CreateVirtualDisk(&kind, target.as_ptr(), 0, none, 0, 0, &p, core::ptr::null(), &mut disk);
        println!("Windows copies {}: {r}", from.display());
        if r != 0 {
            return None;
        }
        CloseHandle(disk);
    }
    Some(to.into())
}
/// The images that Furl makes, and drives that people have worked with.
#[test]
fn images_of_furl_and_used_drives() {
    if !with_7zip() {
        return;
    }
    let (s, d) = (Scratch::new("own-images"), drives());
    let (source, archive) = (s.join("ntfs.img"), s.join("ntfs.furl"));
    save(&source, &d.ntfs);
    good(keep(&archive, &source), "an image");
    let left_out = [("link", LINKS), ("by Windows.txt", "compressed or deduplicated"), ("locked.txt", "encrypted")];
    let a = expect(&s, &restore(&s, &archive, None), &on_ntfs(), &left_out, "a virtual disk that Furl has made");
    assert_eq!(&a.info().format_name, "VHDX");
    // many files, some of them in hundreds of pieces. The library does not know the other volume, whose sectors have 4 KB.
    for v in volumes().iter().filter(|v| v.name != "large sectors") {
        let path = s.join("volume.img");
        save(&path, &v.data);
        let a = good(open_with(&path, ""), &v.name);
        let files: Vec<&Entry> = a.entries().iter().filter(|e| !e.is_folder()).collect();
        assert!(files.len() > 60, "{}: {} files", v.name, files.len());
        let to = s.fresh();
        good(a.extract_all(&to), &v.name);
        for (name, data) in files_in(&to) {
            assert!(data == lines(&name, data.len()), "{}: {name}", v.name);
        }
    }
}
/// Other programs cut large disks into several files: one says where the others are.
#[test]
fn virtual_disks_in_several_files() {
    if !with_7zip() {
        return;
    }
    let s = Scratch::new("several-files");
    let mut c = Content::new("several-files");
    let files = on_fat(&mut c);
    let fat = fat_of(&files);
    let part = [disks::partition(disks::WINDOWS, "", &fat)];
    let disk = disks::gpt(&part, 512);
    let half = disk.len() / 1024 * 512;
    let about = |extents: &str| {
        format!(
            "# Disk DescriptorFile\nversion=1\nCID=12345678\nparentCID=ffffffff\ncreateType=\"monolithicFlat\"\n{extents}"
        )
    };
    let (all, one, two) = (disk.len() / 512, half / 512, (disk.len() - half) / 512);
    save(s.join("one/a-flat.vmdk"), &disk);
    save(s.join("one/a.vmdk"), about(&format!("RW {all} FLAT \"a-flat.vmdk\" 0\n")));
    expect_at(&s, &s.join("one/a.vmdk"), &files, &[], "a disk and what it is about");
    save(s.join("two/a-f001.vmdk"), &disk[..half]);
    save(s.join("two/a-f002.vmdk"), &disk[half..]);
    let both = format!("RW {one} FLAT \"a-f001.vmdk\" 0\nRW {two} FLAT \"a-f002.vmdk\" 0\n");
    save(s.join("two/a.vmdk"), about(&both));
    expect_at(&s, &s.join("two/a.vmdk"), &files, &[], "a disk in two files");
    // in an archive nobody finds the other one
    let around = s.join("around.furl");
    good(
        make(&around, &[s.join("one/a.vmdk").into(), s.join("one/a-flat.vmdk").into()], &at_level(Level::Fast)),
        "both",
    );
    let e = fails(open_with(around.join("a.vmdk"), ""), Errc::Unsupported, "two files in an archive");
    assert!(e.detail.contains("\"a-flat.vmdk\"") && e.path == around.join("a.vmdk"), "{e:?}");
    // some names stand for devices, and nobody may open these
    for name in ["nul", "AUX", "con", "com1", "LPT9", "a-flat.vmdk."].iter().filter(|_| cfg!(windows)) {
        save(s.join("one/device.vmdk"), about(&format!("RW {all} FLAT \"{name}\" 0\n")));
        let e = fails(open_with(s.join("one/device.vmdk"), ""), Errc::NotFound, name);
        assert!(e.path.ends_with(name), "{e:?}");
    }
    // one of them is not there, or somewhere where nobody looks
    let is_missing = |file: &str| {
        let e = fails(open_with(s.join("two/a.vmdk"), ""), Errc::NotFound, file);
        assert!(e.to_string().contains(file), "{e}");
    };
    fs::remove_file(s.join("two/a-f002.vmdk")).unwrap();
    is_missing("a-f002.vmdk");
    save(s.join("two/a.vmdk"), about(&format!("RW {all} FLAT \"../one/a-flat.vmdk\" 0\n")));
    is_missing("a-flat.vmdk");
    // what was in another folder once may lie beside it now
    save(s.join("two/a-flat.vmdk"), &disk);
    expect_at(&s, &s.join("two/a.vmdk"), &files, &[], "both in one folder");
}
/// A snapshot only has what has changed since. If the disk that it belongs to lies beside it, both are read as one.
#[cfg(windows)]
#[test]
fn snapshots_of_windows() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Storage::Vhd::*;
    if !with_7zip() {
        return;
    }
    let (s, d) = (Scratch::new("snapshots"), drives());
    let (source, archive) = (s.join("ntfs.img"), s.join("ntfs.furl"));
    save(&source, &d.ntfs);
    good(keep(&archive, &source), "an image");
    fs::rename(restore(&s, &archive, None), s.join("base.vhdx")).unwrap();
    let wide = |p: &Path| p.to_str().unwrap().encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (base, child) = (wide(&s.join("base.vhdx")), s.join("snapshot.vhdx"));
    let kind = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    };
    unsafe {
        let mut p: CREATE_VIRTUAL_DISK_PARAMETERS = core::mem::zeroed();
        p.Version = CREATE_VIRTUAL_DISK_VERSION_2;
        p.Anonymous.Version2.ParentPath = base.as_ptr();
        p.Anonymous.Version2.ParentVirtualStorageType = kind;
        let mut disk: HANDLE = core::ptr::null_mut();
        let (to, none) = (wide(&child), core::ptr::null_mut());
        let r = CreateVirtualDisk(&kind, to.as_ptr(), 0, none, 0, 0, &p, core::ptr::null(), &mut disk);
        assert_eq!(r, 0, "Windows makes a snapshot");
        CloseHandle(disk);
    }
    let left_out = [("link", LINKS), ("by Windows.txt", "compressed or deduplicated"), ("locked.txt", "encrypted")];
    expect_at(&s, &child, &on_ntfs(), &left_out, "a snapshot");
    fs::rename(s.join("base.vhdx"), s.join("elsewhere.vhdx")).unwrap();
    let e = fails(open_with(&child, ""), Errc::NotFound, "on its own");
    assert!(e.to_string().contains("base.vhdx"), "{e}");
}
/// They begin like any .bz2 file, and only their end says what they are. Up to 1.7 people heard that the end is missing.
#[test]
fn images_for_macs() {
    if !with_7zip() {
        return;
    }
    let s = Scratch::new("macs");
    let mut c = Content::new("macs");
    let files = on_fat(&mut c);
    let fat = fat_of(&files);
    let noise = c.make(Kind::Text, 8 << 10);
    let image =
        disks::dmg(&[("Protective Master Boot Record (MBR : 0)", &noise), ("disk image (DOS_FAT_32 : 1)", &fat)]);
    assert!(image.starts_with(b"BZh"));
    for name in ["a.dmg", "a", "a.bz2"] {
        save(s.join(name), &image);
        let a = expect(&s, &s.join(name), &files, &[], name);
        assert_eq!(&a.info().format_name, "DMG");
    }
    // if nobody knows what is in there, everything can be had
    save(s.join("b.dmg"), disks::dmg(&[("one", &noise), ("two", &noise)]));
    let a = good(open_with(s.join("b.dmg"), ""), "two of something");
    let names: Vec<&str> = a.entries().iter().map(|e| &e.path[..]).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!((0..2).all(|i| good(a.whole(i), "one of them") == noise), "{names:?}");
    // encrypted ones begin like this
    save(s.join("c.dmg"), [&b"encrcdsa"[..], &noise].concat());
    let e = fails(open_with(s.join("c.dmg"), ""), Errc::Unsupported, "an encrypted one");
    assert!(e.to_string().contains("encrypted"), "{e}");
}
/// Partitions that lie one over the other are no use for anybody but for those who want to fill the memory.
#[test]
fn partitions_in_the_same_place() {
    if !with_7zip() {
        return;
    }
    let s = Scratch::new("same-place");
    let fat = fat_of(&with_lines(&[("a.txt", 5000)]));
    let part = || disks::partition(disks::WINDOWS, "", &fat);
    let mut disk = disks::gpt(&[part(), part(), part()], 512);
    let second = disk[1024 + 128 + 32..1024 + 128 + 48].to_vec();
    disk[1024 + 256 + 32..1024 + 256 + 48].copy_from_slice(&second);
    disks::sum_up(&mut disk);
    let path = s.join("disk.img");
    save(&path, &disk);
    let a = good(open_with(&path, ""), "two of three are the same");
    let names: Vec<&str> = a.entries().iter().map(|e| &e.path[..]).collect();
    assert_eq!(names, ["1 FURL", "1 FURL/a.txt", "2 FURL", "2 FURL/a.txt", "3.img"]);
    assert!(good(a.whole(4), "the third one") == fat, "it can be had all the same");
}
/// Partitions that nobody can look into lie between others, and there can be thousands of them. Each is what stands in its place, and nobody waits for them.
#[test]
fn many_partitions() {
    if !with_7zip() {
        return;
    }
    use furl_engine::archive::io::{MadeUp, mount, unmount};
    use std::sync::Arc;
    let (s, mut c) = (Scratch::new("many-partitions"), Content::new("many-partitions"));
    let fat = fat_of(&with_lines(&[("a.txt", 5000)]));
    let noise: Vec<Vec<u8>> = (0..90).map(|_| c.make(Kind::Random, 1024)).collect();
    let parts: Vec<_> = (0..noise.len())
        .map(|i| disks::partition(disks::LINUX, "x", if i % 30 == 7 { &fat } else { &noise[i] }))
        .collect();
    let mut want = Files::new();
    for (i, noise) in noise.iter().enumerate() {
        match i % 30 {
            7 => want.extend(below(&format!("{} FURL", i + 1), with_lines(&[("a.txt", 5000)]))),
            _ => _ = want.insert(format!("{} x.img", i + 1), noise.clone()),
        }
    }
    for name in ["disk.img", "packed.qcow2"] {
        let disk = disks::gpt(&parts, 512);
        save(s.join(name), if name == "disk.img" { disk } else { disks::virtual_disk(name, &disk) });
        expect_at(&s, &s.join(name), &want, &[], name);
    }
    // Whoever opens the disk anew for each of them has its tables in memory as often, and they can take hundreds of megabytes.
    struct Counted(Vec<u8>);
    impl MadeUp for Counted {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
            let there = &self.0[self.0.len().min(offset as usize)..];
            let n = there.len().min(to.len());
            to[..n].copy_from_slice(&there[..n]);
            Ok(n)
        }
        fn is_still(&self) -> bool {
            true
        }
    }
    const MANY: usize = 4000;
    let mut disk = vec![0; 8 << 20];
    let all: Vec<_> = (0..MANY).map(|i| (disks::LINUX, "", (3000 + 2 * i) * 512, 1024)).collect();
    disks::gpt_around(&mut disk, &all, 512);
    let (path, disk) = (s.join("many.img"), Arc::new(Counted(disk)));
    mount(&path, disk.clone());
    let a = good(open_with(&path, ""), "many");
    let users = Arc::strong_count(&disk);
    assert!(a.entries().len() == MANY && users < 20, "{} partitions, open {users} times", a.entries().len());
    drop(a);
    unmount(&path);
}
/// A file that lies where the image is damaged costs no other one. The library gives up at the first one.
#[test]
fn damage_within_a_packed_disk() {
    if !with_7zip() {
        return;
    }
    let (s, mut c) = (Scratch::new("damage-within"), Content::new("damage-within"));
    let files: Files = (0..40).map(|i| (format!("{i}.txt"), c.make(Kind::Text, 40_000))).collect();
    let fat = fat_of(&files);
    let part = [disks::partition(disks::WINDOWS, "", &fat)];
    for name in ["packed.qcow2", "packed.vmdk"] {
        let image = disks::virtual_disk(name, &disks::gpt(&part, 512));
        let path = s.join(name);
        // in front of that stand the lists of one of them
        let (first, mut seen) = (5 << 16, 0);
        for k in 0..24 {
            let mut bytes = image.clone();
            let at = first + (image.len() - first) / 24 * k + 700;
            bytes[at..at + 40].iter_mut().for_each(|b| *b ^= 0x5a);
            save(&path, &bytes);
            let Ok(a) = open_with(&path, "") else { continue };
            if a.entries().len() != files.len() {
                continue;
            }
            let alone = a.entries().iter().enumerate().filter_map(|(i, e)| Some((e.path.clone(), a.whole(i).ok()?)));
            let alone: Files = alone.collect();
            let to = s.fresh();
            let r = good(a.extract_all(&to), "damaged");
            same_files(&files_in(&to), &alone, &format!("{name}, {k}: all at once"));
            assert_eq!(r.skipped.len(), files.len() - alone.len(), "{name}, {k}: {:?}", r.skipped);
            seen += usize::from(alone.len() != files.len());
        }
        assert!(seen > 8, "{name}: {seen}");
    }
}
/// Whoever copies a virtual disk while it is in use gets one whose last changes only stand in its log. What comes out may be older, and people hear that.
#[test]
fn a_disk_that_was_in_use() {
    if !with_7zip() {
        return;
    }
    let (s, d) = (Scratch::new("in-use"), drives());
    let (disk, mut bytes) = (s.join("disk.vhdx"), disks::virtual_disk("a.vhdx", &d.ext4));
    save(&disk, &bytes);
    assert!(disks::contents_of(&disk) == (d.ext4.clone(), 512), "made by hand");
    assert!(!good(open_with(&disk, ""), "closed").info().damaged);
    disks::leave_open(&mut bytes);
    save(&disk, &bytes);
    let a = good(open_with(&disk, ""), "in use");
    assert!(a.info().damaged && a.info().flaw.contains("in use"), "{:?}", a.info());
    let to = s.fresh();
    let e = fails(a.extract_all(&to), Errc::Corrupt, "all of it");
    assert_eq!(e.detail, a.info().flaw);
    same_files(&files_in(&to), &on_ext4(), "everything is there all the same");
}
/// What an image says of itself that changes what its bytes mean.
#[test]
fn what_a_qcow2_image_needs() {
    if !with_7zip() {
        return;
    }
    let (s, mut c) = (Scratch::new("qcow2-needs"), Content::new("qcow2-needs"));
    let files = on_fat(&mut c);
    let path = s.join("a.qcow2");
    let open = |needs: u64| {
        let mut bytes = disks::virtual_disk("a.qcow2", &fat_of(&files));
        bytes[72..80].copy_from_slice(&needs.to_be_bytes());
        save(&path, &bytes);
        open_with(&path, "")
    };
    // somebody has not closed it, which only concerns what is free in there
    for (needs, is_damaged) in [(0, false), (1, false), (2, true)] {
        let a = good(open(needs), "a good one");
        assert_eq!((a.info().damaged, a.info().files as usize), (is_damaged, files.len()), "{needs}");
    }
    // its contents lie in another file, and so the places in the tables are places in there
    let e = fails(open(4), Errc::Unsupported, "two files");
    assert!(e.detail.contains("separate file"), "{e}");
    // whatever comes after today
    fails(open(1 << 20), Errc::Unsupported, "something new");
}
/// If the folders of a drive are gone, the library puts what was in them into one. Files with the same name are different ones then, and nobody loses one of them without a word.
#[test]
fn files_without_their_folders() {
    if !with_7zip() {
        return;
    }
    let (s, mut disk) = (Scratch::new("without-folders"), drives().ntfs);
    let wide = |name: &str| name.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let (large, lines, mut gone) = (wide("large.txt"), wide("lines.txt"), 0);
    for record in disk.chunks_mut(1024).filter(|x| x.starts_with(b"FILE")) {
        let is_folder = record[22] & 2 != 0;
        let at = |name: &[u8]| record.windows(name.len()).position(|x| x == name);
        match (at(&large), is_folder) {
            (Some(at), false) => record[at..at + lines.len()].copy_from_slice(&lines),
            _ if is_folder && (at(&wide("sub")).is_some() || at(&wide("packed")).is_some()) => {
                record[..4].copy_from_slice(b"BAAD");
                gone += 1;
            }
            _ => {}
        }
    }
    assert_eq!(gone, 2);
    let path = s.join("ntfs.img");
    save(&path, &disk);
    let a = good(open_with(&path, ""), "without folders");
    assert!(a.info().damaged, "nobody says so");
    let to = s.fresh();
    fails(a.extract_all(&to), Errc::Corrupt, "without folders");
    let (there, want) = (files_in(&to), on_ntfs());
    let both = [&there["[LOST]/lines.txt"], &there["[LOST]/lines (2).txt"]];
    assert!(["sub/large.txt", "packed/lines.txt"].iter().all(|name| both.contains(&&want[*name])), "one is missing");
}
/// Linux can encrypt single files as well. Nobody gets what is on the disk then.
#[test]
fn files_that_linux_has_encrypted() {
    if !with_7zip() {
        return;
    }
    let (s, mut disk) = (Scratch::new("fscrypt"), drives().ext4);
    let number = |disk: &[u8], at: usize| u32::from_le_bytes(disk[at..at + 4].try_into().unwrap());
    // blocks of 1 KB: the groups are described in the third one, and the twelfth of the files is the first that somebody has made
    let flags = number(&disk, 2048 + 8) as usize * 1024 + 11 * 256 + 32;
    let now = number(&disk, flags) | 0x800;
    disk[flags..flags + 4].copy_from_slice(&now.to_le_bytes());
    let path = s.join("ext4.img");
    save(&path, &disk);
    let a = good(open_with(&path, ""), "fscrypt");
    let to = s.fresh();
    let r = good(a.extract_all(&to), "fscrypt");
    let why: Vec<_> = r.skipped.iter().filter(|x| !x.reason.detail.contains(LINKS)).collect();
    assert!(why.len() == 1 && why[0].reason.detail == LOCKED_BY_LINUX, "{why:?}");
    assert!(
        why[0].reason.leaves_it_open()
            && !files_in(&to).contains_key(why[0].path.file_name().unwrap().to_str().unwrap())
    );
}
/// What lies in an archive in an archive never replaces the one around both, whatever somebody has answered.
#[test]
fn the_archive_around_it_stays() {
    let s = Scratch::new("around-it");
    save(s.join("in/around.furl"), "something else");
    save(s.join("in/b.txt"), "b");
    let mut kinds = vec!["a.furl", "a.zip"];
    for name in &kinds {
        good(pack(s.join(name), &s.join("in"), &at_level(Level::Fast)), name);
    }
    if with_7zip() {
        kinds.push("a.img");
        save(s.join("a.img"), fat_of(&files([("around.furl", "something else"), ("b.txt", "b")])));
    }
    for name in kinds {
        let to = s.fresh();
        let around = to.join("around.furl");
        good(make(&around, &[s.join(name).into()], &at_level(Level::Fast)), name);
        let before = load(&around);
        let a = good(open_with(around.join(name), ""), name);
        let r = good(a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, &never()), name);
        assert!(load(&around) == before, "{name}: the archive is gone");
        assert!(r.skipped.len() == 1 && r.skipped[0].reason.detail.contains("the archive itself"), "{name}: {r:?}");
        assert_eq!(load(to.join("b.txt")), b"b", "{name}");
    }
}
/// Something is missing or wrong. What comes out all the same is right, and the rest is named.
#[test]
fn disks_that_are_not_whole() {
    if !with_7zip() {
        return;
    }
    let (s, d) = (Scratch::new("not-whole"), drives());
    let mut c = Content::new("not-whole");
    let files = on_fat(&mut c);
    let fat = fat_of(&files);
    let parts = [disks::partition(disks::LINUX, "", &d.ext4), disks::partition(disks::WINDOWS, "", &fat)];
    let disk = disks::gpt(&parts, 512);
    let want: Files = below("1 My data", on_ext4()).chain(below("2 FURL", files.clone())).collect();
    let refused = |name: &str, data: &[u8], code: Errc, why: &str| {
        let path = s.join(name);
        save(&path, data);
        let e = fails(open_with(&path, ""), code, name);
        assert!(e.to_string().contains(why), "{name}: {e}");
    };
    // only what has changed since another one
    refused("changes.vmdk", &disks::vmdk(&disk, "87654321"), Errc::Unsupported, "can't read this disk image");
    let mut changes = disks::virtual_disk("a.qcow2", &disk);
    changes[8..16].copy_from_slice(&200u64.to_be_bytes());
    changes[16..20].copy_from_slice(&8u32.to_be_bytes());
    changes[200..208].copy_from_slice(b"base.img");
    refused("changes.qcow2", &changes, Errc::Unsupported, "can't read this disk image");
    changes[8..20].fill(0);
    changes[32..36].copy_from_slice(&1u32.to_be_bytes());
    refused("encrypted.qcow2", &changes, Errc::Unsupported, "can't read this disk image");
    // The end is missing. Nothing may be wrong and called good.
    for name in ["disk.img"].iter().chain(&disks::VIRTUAL) {
        let all = if *name == "disk.img" { disk.clone() } else { disks::virtual_disk(name, &disk) };
        for part in [2, 30, 60, 90, 99] {
            let (path, what) = (s.join(name), format!("{part}% of {name}"));
            save(&path, &all[..all.len() / 100 * part]);
            let a = match open_with(&path, "") {
                Ok(a) => a,
                Err(e) => {
                    let is_told = matches!(e.code, Errc::Corrupt | Errc::NotAnArchive | Errc::Unsupported);
                    assert!(is_told, "{what}: {e:?}");
                    continue;
                }
            };
            let to = s.fresh();
            let r = a.extract_all(&to);
            let bad: Vec<_> = r.iter().flat_map(|r| &r.skipped).map(|x| x.path.clone()).collect();
            for (name, data) in files_in(&to) {
                let is_right = want.get(&name) == Some(&data);
                assert!(
                    is_right || bad.iter().any(|x| x.ends_with(&name)) || !want.contains_key(&name),
                    "{what}: {name}"
                );
            }
            // whoever only looks at the list hears of it as well
            let is_whole = || want.iter().all(|(name, data)| files_in(&to).get(name) == Some(data));
            assert!(a.info().damaged && r.is_err() || is_whole(), "{what}: nobody says so");
        }
    }
    // other things that end like the first sector of a disk, or have the mark of a drive somewhere
    let mut c = Content::new("no-disk");
    for i in 0..50 {
        let mut data = c.make(Kind::Random, 5000);
        data[510..512].copy_from_slice(&[0x55, 0xaa]);
        data[1080..1082].copy_from_slice(&[0x53, 0xef]);
        refused("anything.img", &data, Errc::NotAnArchive, "as an archive");
        assert!(i > 60 || fs::remove_file(s.join("anything.img")).is_ok());
    }
    refused("counter.vhd", b"library ieee;\nentity counter is\nend counter;\n", Errc::NotAnArchive, "as an archive");
}
/// A drive that does not read some places any more. Nobody has checksums there, so the disk is the only one who tells. What comes out is right, and of everything else somebody hears.
#[test]
fn drives_with_bad_sectors() {
    const SECTOR: usize = 4096;
    if !with_7zip() {
        return;
    }
    let (s, d) = (Scratch::new("bad-drives"), drives());
    let left_out = ["link", "pipe", "by Windows.txt", "locked.txt"];
    let part = [disks::partition(disks::LINUX, "", &d.ext4)];
    let packed = disks::virtual_disk("packed.qcow2", &disks::gpt(&part, 512));
    let all = [("ext4.img", &d.ext4, on_ext4()), ("ntfs.img", &d.ntfs, on_ntfs()), ("a.qcow2", &packed, on_ext4())];
    for (name, disk, want) in all {
        // What is wrong if the disk refuses these places, whether something is lost then, and whether anybody has read there at all.
        let look = |places: &[usize]| -> (Vec<String>, bool, bool) {
            let folder = s.fresh();
            let (path, to) = (folder.join(name), folder.join("to"));
            save(&path, disk);
            let refused = places.iter().map(|n| (n * SECTOR) as u64..((n + 1) * SECTOR) as u64).collect();
            pretend_bad(BadDisk { file: path.clone(), places: refused, code: BAD_SECTOR, ..Default::default() });
            let r = open_with(&path, "").and_then(|a| {
                let damaged = a.info().damaged;
                a.extract_all(&to).map(|r| (r, damaged))
            });
            let there = if to.exists() { files_in(&to) } else { Files::new() };
            let named = |name: &str| r.iter().any(|(r, _)| r.skipped.iter().any(|x| x.path.ends_with(name)));
            let mut faults = Vec::new();
            // the library puts files there whose folder is gone
            for (name, data) in there.iter().filter(|(name, _)| !name.starts_with("[LOST]/")) {
                if want.get(name) != Some(data) && !named(name) {
                    faults.push(format!("sectors {places:?}: {name} is wrong, {} bytes, {r:?}", data.len()));
                }
            }
            let is_lost = want.keys().any(|name| !there.contains_key(name));
            let is_told = r.as_ref().map_or(true, |(r, damaged)| {
                *damaged || r.skipped.iter().any(|x| !left_out.iter().any(|name| x.path.ends_with(name)))
            });
            if is_lost && !is_told {
                faults.push(format!("sectors {places:?}: something is lost, and nobody hears of it"));
            }
            let is_read = !repair(&path).unwrap().refused.is_empty();
            remove_all(&folder).unwrap();
            (faults, is_lost, is_read)
        };
        let is_empty = |n: usize| disk[n * SECTOR..].iter().take(SECTOR).all(|b| *b == 0);
        let used: Vec<usize> = (0..disk.len().div_ceil(SECTOR)).filter(|&n| !is_empty(n)).collect();
        let groups: Vec<&[usize]> = used.chunks(24).collect();
        let (next, costs, faults) = (AtomicUsize::new(0), AtomicUsize::new(0), Mutex::new(Vec::new()));
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    while let Some(group) = groups.get(next.fetch_add(1, Relaxed)) {
                        // nobody ever reads some places, such as the journal: once for all of these is enough
                        let (wrong, _, is_read) = look(group);
                        faults.lock().unwrap().extend(wrong);
                        for n in group.iter().filter(|_| is_read) {
                            let (wrong, is_lost, _) = look(&[*n]);
                            faults.lock().unwrap().extend(wrong);
                            costs.fetch_add(is_lost.into(), Relaxed);
                        }
                    }
                });
            }
        });
        let (faults, costs) = (faults.into_inner().unwrap(), costs.into_inner());
        println!("{name}: {costs} of {} sectors cost something", used.len());
        assert!(faults.is_empty(), "{name}: {} faults:\n{}", faults.len(), faults.join("\n"));
        assert!(costs > 20, "{name}: {costs}");
    }
}
/// Every version of an image can be looked into without extracting it, also two of them at the same time, and also if there is a password.
#[test]
fn versions_of_an_image_in_its_archive() {
    if !with_7zip() {
        return;
    }
    let (s, mut c) = (Scratch::new("in-its-archive"), Content::new("in-its-archive"));
    let (disk, archive) = (s.join("disk.img"), s.join("backup.furl"));
    let options = CreateOptions { password: "secret".into(), ..at_level(Level::Balanced) };
    let mut all = Vec::new();
    for i in 0..3 {
        let mut files = on_fat(&mut c);
        files.insert(format!("only in {i}.txt"), c.make(Kind::Text, 90_000));
        files.insert("large.bin".into(), c.make(Kind::Random, 2_500_000));
        save(&disk, fat_of(&files));
        good(image(&archive, std::slice::from_ref(&disk), &options, NO_PROGRESS, &never()), "an image");
        all.push(files);
    }
    let inside = archive.join("disk.vhdx");
    fails(open_with(&inside, ""), Errc::PasswordRequired, "without the password");
    let open = |n: u32| good(open_version(&inside, "secret", n, &never()), "a version");
    let opened: Vec<_> = (1..=3).map(open).collect();
    std::thread::scope(|scope| {
        for (a, want) in opened.iter().zip(&all) {
            let s = &s;
            scope.spawn(move || {
                let to = s.fresh();
                assert!(good(a.extract_all(&to), "all of it").skipped.is_empty());
                same_files(&files_in(&to), want, "a version");
            });
        }
    });
    let newest = good(open_with(&inside, "secret"), "the newest one");
    assert!(newest.entries().iter().any(|e| e.path == "only in 2.txt"));
    // nobody can do anything to it in there
    let request = UpdateRequest { remove: vec!["only in 2.txt".into()], ..Default::default() };
    assert!(change(&inside, &request, &options).is_err());
    fails(open_version(&inside, "secret", 4, &never()), Errc::InvalidArgument, "one that is not there");
    fails(open_with(archive.join("other.vhdx"), "secret"), Errc::NotFound, "another file");
    fails(open_with(s.join("none.furl/disk.vhdx"), "secret"), Errc::NotFound, "another archive");
    fails(open_with(disk.join("x"), "secret"), Errc::Unsupported, "what is no archive");
}
/// Any archive can lie in one of Furl's, not only a disk, and what comes from the internet is still known as that. In archives of other kinds nobody can go to any place without unpacking all that comes before.
#[test]
fn archives_in_an_archive() {
    let (s, mut c) = (Scratch::new("in-another"), Content::new("in-another"));
    some_files(&s.join("in"), &mut c, 8, 200_000);
    let want = files_in(&s.join("in"));
    let kinds: Vec<&str> =
        ["a.furl", "a.zip", "a.7z", "a.tar", "a.tar.gz"].into_iter().filter(|x| can_be_made(x)).collect();
    fs::create_dir_all(s.join("all/sub")).unwrap();
    for name in &kinds {
        good(pack(s.join("all/sub").join(name), &s.join("in"), &at_level(Level::Fast)), name);
    }
    let around = s.join("around.furl");
    good(pack(&around, &s.join("all"), &at_level(Level::Balanced)), "around them");
    let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    furl_engine::archive::io::set_web_mark(&around, mark);
    for name in kinds {
        let a = good(open_with(around.join("sub").join(name), ""), name);
        assert!(!a.info().can_change, "{name}");
        good(a.check(), name);
        let to = s.fresh();
        assert!(good(a.extract_all(&to), name).skipped.is_empty());
        same_files(&files_in(&to), &want, name);
        let first = to.join(want.keys().next().unwrap());
        assert_eq!(furl_engine::archive::io::web_mark(&first), if cfg!(windows) { &mark[..] } else { b"" }, "{name}");
    }
    let zip = s.join("around.zip");
    good(pack(&zip, &s.join("all"), &at_level(Level::Fast)), "a ZIP file");
    let e = fails(open_with(zip.join("sub/a.zip"), ""), Errc::Unsupported, "in a ZIP file");
    assert!(e.detail.contains("Extract this one first"), "{e}");
}
/// Archives of the same name in different folders, one of which has a number for a name: whatever is open at the moment, each path leads to its own.
#[test]
fn archives_of_the_same_name() {
    let (s, o) = (Scratch::new("same-name"), at_level(Level::Fast));
    let folders = ["other", "1", "2", "3", "sub/1"];
    for folder in folders {
        fs::create_dir_all(s.join("all").join(folder)).unwrap();
        save(s.join("in/x.txt"), folder);
        good(pack(s.join("all").join(folder).join("a.furl"), &s.join("in"), &o), folder);
    }
    let around = s.join("around.furl");
    good(pack(&around, &s.join("all"), &o), "around them");
    let get = |folder: &str| good(open_with(around.join(folder).join("a.furl"), ""), folder);
    let mut held = Vec::new();
    for _ in 0..2 {
        for folder in folders {
            let a = get(folder);
            assert_eq!((a.read(0, 100).unwrap(), a.info().can_change), (folder.into(), false), "{folder}");
            held.push((folder, a));
        }
    }
    assert!(held.iter().all(|(folder, a)| a.read(0, 100).unwrap() == folder.as_bytes()));
}
/// Whoever has two versions of the same archive open gets out of each what belongs to it, also when one of them is closed. Some kinds are opened once more whenever something comes out.
#[test]
fn two_versions_of_an_archive_at_once() {
    let (s, o) = (Scratch::new("two-at-once"), at_level(Level::Fast));
    let around = s.join("around.furl");
    let kinds: Vec<&str> =
        ["a.furl", "a.zip", "a.7z", "a.tar", "a.tar.gz"].into_iter().filter(|x| can_be_made(x)).collect();
    fs::create_dir_all(s.join("all")).unwrap();
    for text in ["the first one", "another one"] {
        save(s.join("in/a.txt"), text);
        for name in &kinds {
            good(pack(s.join("all").join(name), &s.join("in"), &o), name);
        }
        good(snapshot(&around, &[s.join("all").into()], &o, NO_PROGRESS, &never()), "a version");
    }
    for name in kinds {
        let open = |n: u32| good(open_version(&around.join("all").join(name), "", n, &never()), name);
        let (first, second) = (open(1), open(2));
        let text = |a: &dyn Archive| {
            let to = s.fresh();
            assert!(good(a.extract_all(&to), name).skipped.is_empty());
            String::from_utf8(load(to.join("a.txt"))).unwrap()
        };
        assert_eq!((&*text(&*first), &*text(&*second)), ("the first one", "another one"), "{name}");
        drop(second);
        assert_eq!(text(&*first), "the first one", "{name}");
    }
}
/// If something is damaged in the archive around an image, that costs the files that lie there and no others, as with a disk that does not read some places. What comes out is right, somebody hears of the rest, and nobody blames the disk.
#[test]
fn images_in_a_damaged_archive() {
    if !with_7zip() {
        return;
    }
    let (s, mut c) = (Scratch::new("damaged-around"), Content::new("damaged-around"));
    let drives: Vec<Files> = (0..6)
        .map(|_| {
            let mut files = on_fat(&mut c);
            for i in 0..12 {
                let kind = *c.rng.pick(&[Kind::Random, Kind::Text, Kind::Table]);
                files.insert(format!("some {}/{i}.dat", i / 8), c.make(kind, 80_000));
            }
            files
        })
        .collect();
    let fats: Vec<Vec<u8>> = drives.iter().map(fat_of).collect();
    let parts: Vec<_> = fats.iter().map(|fat| disks::partition(disks::WINDOWS, "", fat)).collect();
    let (disk, around) = (s.join("disk.img"), s.join("around.furl"));
    save(&disk, disks::gpt(&parts, 512));
    let mut files = Files::new();
    (1..).zip(drives).for_each(|(i, drive)| files.extend(below(&format!("{i} FURL"), drive)));
    let _small = SmallGroups::of(1);
    good(make(&around, &[disk.into()], &at_level(Level::Fast)), "an archive");
    let sound = load(&around);
    let end = u64::from_le_bytes(sound[16..24].try_into().unwrap()) as usize;
    let places: Vec<(usize, u8)> = (0..36).map(|_| (64 + c.rng.below(end - 64), 1 << c.rng.below(8))).collect();
    let (next, lost) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let look = |at: usize, bit: u8| {
        let mut bytes = sound.clone();
        bytes[at] ^= bit;
        let to = s.fresh();
        let around = to.join("around.furl");
        save(&around, &bytes);
        let a = match open_with(around.join("disk.img"), "") {
            Ok(a) => a,
            // the table of partitions, for example
            Err(e) => return assert!(matches!(e.code, Errc::Corrupt | Errc::NotAnArchive), "{at}: {e:?}"),
        };
        let r = a.extract_all(&to.join("out"));
        match &r {
            Ok(r) => assert!(!r.skipped.is_empty() && !r.disk_fails, "{at}: {r:?}"),
            Err(e) => assert_eq!(e.code, Errc::Corrupt, "{at}: {e:?}"),
        }
        let there = files_in(&to.join("out"));
        for (name, data) in &there {
            let is_told = r.iter().flat_map(|r| &r.skipped).any(|x| x.path.ends_with(name));
            assert!(is_told || files.get(name) == Some(data), "{at}: {name}");
        }
        lost.lock().unwrap().push(files.iter().filter(|(name, data)| there.get(*name) != Some(*data)).count());
    };
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some(&(at, bit)) = places.get(next.fetch_add(1, Relaxed)) {
                    look(at, bit);
                }
            });
        }
    });
    // A damaged block has two or three of these files in it, or the beginning of a drive with all that is on it.
    let mut lost = lost.into_inner().unwrap();
    lost.sort_unstable();
    println!("{lost:?} of {} files", files.len());
    assert!(lost.iter().filter(|n| **n <= 6).count() > 12, "{lost:?} of {} files", files.len());
}
/// A file that is made while somebody reads it, such as an image in an archive at the highest level, can take seconds for a single answer. Whoever cancels does not wait for that.
#[test]
fn cancelling_while_something_is_made() {
    use furl_engine::archive::io::{MadeUp, asked_by, mount, unmount};
    use std::time::{Duration, Instant};
    /// Needs a quarter of a minute for everything, unless nobody wants it any more.
    struct Slow;
    impl MadeUp for Slow {
        fn size(&self) -> u64 {
            1 << 20
        }
        fn read_at(&self, _: u64, to: &mut [u8]) -> Result<usize> {
            let (stop, when) = (asked_by(), Instant::now());
            while !stop.cancelled() && when.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(1));
            }
            to.fill(0);
            Err(Error::new(if stop.cancelled() { Errc::Cancelled } else { Errc::Corrupt }, "", ""))
        }
        fn is_still(&self) -> bool {
            true
        }
    }
    let s = Scratch::new("slow");
    for name in ["a.img", "a.zip", "a.zpaq"] {
        let (path, stop) = (s.join(name), never());
        mount(&path, std::sync::Arc::new(Slow));
        std::thread::scope(|scope| {
            let start = Instant::now();
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                stop.stop();
            });
            fails(open(&path, "", &stop), Errc::Cancelled, name);
            assert!(start.elapsed() < Duration::from_secs(10), "{name}: {:?}", start.elapsed());
        });
        unmount(&path);
    }
}
/// Whatever somebody wants of a file in an archive is what the file has there, wherever that lies and however little it is.
#[test]
fn any_place_of_a_file_in_an_archive() {
    use furl_engine::archive::inside::Inside;
    use furl_engine::archive::io::MadeUp;
    let (s, mut c) = (Scratch::new("any-place"), Content::new("any-place"));
    // streams that are opened, copies of what is far away, and all kinds of contents
    let text = c.make(Kind::Text, 700_000);
    let packed = Wrap::Gzip.around(&Packer::usual(3).pack(&text, &mut c.rng), &text, &mut c.rng);
    let mut data = Vec::new();
    for kind in [Kind::Random, Kind::Code, Kind::Table, Kind::Mixed, Kind::Program] {
        data.extend(c.make(kind, 900_000));
        data.extend(&packed);
        data.extend(&text[c.rng.below(300_000)..][..300_000]);
    }
    save(s.join("in/before.txt"), &text);
    save(s.join("in/large.bin"), &data);
    for level in Level::ALL {
        let _small = SmallGroups::of(1);
        let archive = s.join(format!("{level:?}.furl"));
        good(pack(&archive, &s.join("in"), &at_level(level)), "pack");
        let open = |name: &str| Inside::open(&archive, name, "", None, &never()).unwrap_or_else(|e| panic!("{e:?}"));
        assert!(open("large").is_none());
        let mut file = open("large.bin").unwrap();
        assert_eq!(file.size(), data.len() as u64);
        if level != Level::Balanced {
            file.room = 3 << 20;
        }
        let is_right = |at: usize, size: usize| {
            let mut to = vec![0x5a; size];
            let n = good(file.read_at(at as u64, &mut to), "read");
            let want = &data[at.min(data.len())..(at + size).min(data.len())];
            assert!(to[..n] == *want && to[n..].iter().all(|x| *x == 0x5a), "{level:?}: {size} bytes at {at}");
        };
        let places: Vec<(usize, usize)> =
            (0..300).map(|_| (c.rng.below(data.len() + 1000), c.rng.size(3_000_000))).collect();
        std::thread::scope(|scope| {
            for some in places.chunks(75) {
                scope.spawn(|| some.iter().for_each(|&(at, size)| is_right(at, size)));
            }
        });
        // the same if some of it was fetched at once: places that lie over each other, side by side, nowhere, and behind the end
        let size = data.len() as u64;
        let mut early =
            vec![(0, 10), (10, 90_000), (50_000, 9), (200_000, 0), (size - 3, 3), (size - 3, 4), (u64::MAX, 2)];
        early.extend((0..40).map(|_| (c.rng.below(data.len()) as u64, c.rng.size(20_000) as u64)));
        good(file.fetch(early.clone(), &never()).map_err(|e| e.into_error(&archive)), "fetch");
        for (at, size) in early.into_iter().filter(|x| x.0 < size) {
            is_right(at as usize, size as usize);
            is_right((at as usize).saturating_sub(5), size as usize + 100_000);
        }
        file.forget_early();
        // from the front to the back, as somebody copies it
        (0..data.len()).step_by(70_001).for_each(|at| is_right(at, 70_001));
        is_right(0, data.len() + 5);
        is_right(usize::MAX >> 1, 5);
        // no part lies over another one
        let most = if level == Level::Balanced { data.len() as u64 } else { 3 << 20 };
        assert!(file.kept() <= most, "{level:?}: {} bytes", file.kept());
    }
}
/// The last file on a disk can be a ZIP file. The disk is a disk all the same.
#[test]
fn a_disk_that_ends_with_a_zip_file() {
    if !with_7zip() {
        return;
    }
    let s = Scratch::new("ends-with-zip");
    let zip = s.join("a.zip");
    save(s.join("in/small.txt"), b"in the ZIP file");
    let options = CreateOptions { format: Some(Format::Zip), ..Default::default() };
    good(pack(&zip, &s.join("in"), &options), "a ZIP file");
    let mut fat = fat_of(&with_lines(&[("a.txt", 100)]));
    let zip = load(&zip);
    let at = fat.len() - zip.len();
    fat[at..].copy_from_slice(&zip);
    let path = s.join("disk.img");
    save(&path, &fat);
    expect(&s, &path, &with_lines(&[("a.txt", 100)]), &[], "FAT with a ZIP file at its end");
    save(&path, disks::virtual_disk("a.vdi", &fat));
    expect(&s, &path, &with_lines(&[("a.txt", 100)]), &[], "the same in a virtual disk");
}
