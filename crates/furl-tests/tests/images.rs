//! Images of drives. The volumes are Linux' work (`images/make.py`), and which of their clusters are in use is what Linux says. Every
//! cluster of a file says by itself to which one it belongs. So nothing in here has to believe what Furl makes of NTFS.
use std::fs;
use std::path::{Path, PathBuf};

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

/// What is on a virtual disk, and how large its sectors are. By the documents, and not by the engine.
fn contents_of(disk: &Path) -> (Vec<u8>, usize) {
    let f = load(disk);
    let u32_at = |at: usize| u32::from_le_bytes(f[at..at + 4].try_into().unwrap()) as usize;
    let u64_at = |at: usize| u64::from_le_bytes(f[at..at + 8].try_into().unwrap()) as usize;
    assert!(&f[..8] == b"vhdxfile" && &f[192 << 10..][..4] == b"regi" && f.len() % (1 << 20) == 0);
    // both lists begin with the first bytes of the numbers that name what is in them
    let find = |list: usize, count: usize, name: u32| {
        (0..count)
            .map(|i| list + 32 * i)
            .find(|&at| u32_at(at) == name as usize)
            .unwrap_or_else(|| panic!("no {name:x}"))
    };
    let regions = (192 << 10) + 16;
    let count = u32_at((192 << 10) + 8);
    let table = u64_at(find(regions, count, 0x2DC2_7766) + 16);
    let facts = u64_at(find(regions, count, 0x8B7C_A206) + 16);
    let count = usize::from(f[facts + 10]);
    let fact = |name| facts + u32_at(find(facts + 32, count, name) + 16);
    let (block, size, sector) = (u32_at(fact(0xCAA1_6737)), u64_at(fact(0x2FA5_4224)), u32_at(fact(0x8141_BF1D)));
    let ratio = (sector << 23) / block;
    let mut data = vec![0; size];
    for (i, to) in data.chunks_mut(block).enumerate() {
        let entry = u64_at(table + 8 * (i + i / ratio));
        if entry & 7 == 6 {
            let n = to.len();
            to.copy_from_slice(&f[entry >> 20 << 20..][..n]);
        }
    }
    (data, sector)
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
        let (data, sector) = contents_of(&disk);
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
        let (data, _) = contents_of(&restore(&s, &archive, Some(n)));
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
    let (data, sector) = contents_of(&restored);
    assert_eq!((data.len(), sector), (disk.len(), 512));
    for at in [MB, 12 * MB] {
        v.check(&data[at..at + n], "a volume on a disk");
    }
    let others = [0..MB, MB + n..12 * MB, 12 * MB + n..disk.len()];
    assert!(others.into_iter().all(|r| data[r.clone()] == disk[r]), "nothing else is touched");

    // a virtual disk can be the source as well, and another image of the same does not change anything any more
    let again = s.join("again.furl");
    good(keep(&again, &restored), "from a virtual disk");
    assert!(contents_of(&restore(&s, &again, None)).0 == data);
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
    let (data, _) = contents_of(&restore(&s, &archive, None));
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
        let (data, sector) = contents_of(&ours);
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
        assert!(contents_of(&theirs) == (data.clone(), sector), "and reads the same");
        // and what Windows has written Furl can read
        let back = s.join("back.furl");
        good(keep(&back, &theirs), "a disk of Windows");
        let again = contents_of(&restore(&s, &back, None)).0;
        v.check(&again[1 << 20..][..v.data.len()], "after Windows had it");
        fs::remove_file(&back).unwrap();
    }
}
