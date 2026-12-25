//! Images of drives: a whole volume as one file in an archive. That file is a virtual disk (VHDX), which Windows opens like a drive.
//!
//! It never lies on a disk before it is extracted. `Image` makes it up while the archive reads it: the tables that a virtual disk begins
//! with, and behind them those blocks in which there is something. What the file system calls free reads as zeros, and so do files that
//! were memory of Windows until it was shut down. Archives know nothing of all this: for them it is a large file that changes a little
//! from one version to the next.
mod ntfs;
mod plain;
#[cfg(windows)]
mod shadow;
mod table;
pub mod vhdx;
#[cfg(windows)]
mod volume;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::archive::crypto::random;
use crate::archive::io::{File, Found, MadeUp, facts_of, now};
use crate::archive::versions;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{attempt, lock};
use crate::base::{Fault, Res};
use crate::*;
use ntfs::{Ntfs, Used};
use plain::Plain;
#[cfg(windows)]
use shadow::Shadow;
use table::Layout;
use vhdx::{BLOCK, Vhdx};
#[cfg(windows)]
use volume::{Aligned, Device};

const MB: u64 = 1 << 20;

/// Bytes at positions: a disk, a volume, or a file that is one of them.
pub trait Disk: Send + Sync {
    fn size(&self) -> u64;
    /// How large a sector is; 0 if there is nobody to tell.
    fn sector(&self) -> u32;
    /// Fills all of `to`. If something of that lies behind the end, it does not work.
    fn read(&self, at: u64, to: &mut [u8]) -> Result;
    /// There are only zeros, and nobody has to read them to know that.
    fn is_empty(&self, _at: u64, _size: u64) -> bool {
        false
    }
    /// What messages call it.
    fn path(&self) -> &Path;
}

fn unusable(why: &str, path: &Path) -> Fault {
    Error::new(Errc::Unsupported, why, path).into()
}
fn behind_the_end(path: &Path) -> Error {
    Error::new(Errc::Corrupt, "It ends too early.", path)
}

/// A part of a disk, like a disk of its own.
struct Section {
    disk: Arc<dyn Disk>,
    at: u64,
    size: u64,
}
impl Disk for Section {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector(&self) -> u32 {
        self.disk.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        if at.checked_add(to.len() as u64).is_none_or(|end| end > self.size) {
            return Err(behind_the_end(self.path()));
        }
        self.disk.read(self.at + at, to)
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        self.disk.is_empty(self.at + at, size)
    }
    fn path(&self) -> &Path {
        self.disk.path()
    }
}

/// A disk that is made up around a volume, because a virtual disk is not one without a table of partitions.
struct Framed {
    volume: Arc<dyn Disk>,
    frame: table::Frame,
}
impl Disk for Framed {
    fn size(&self) -> u64 {
        self.frame.size
    }
    fn sector(&self) -> u32 {
        self.volume.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        let end = at + to.len() as u64;
        if end > self.size() {
            return Err(behind_the_end(self.path()));
        }
        to.fill(0);
        // what `from`, which begins at `begin`, has of it
        let mut take = |begin: u64, size: u64, copy: &mut dyn FnMut(u64, &mut [u8]) -> Result| {
            let (first, last) = (at.max(begin), end.min(begin + size));
            if first < last {
                copy(first - begin, &mut to[(first - at) as usize..(last - at) as usize])
            } else {
                Ok(())
            }
        };
        for (begin, data) in [(0, &self.frame.front), (self.size() - self.frame.back.len() as u64, &self.frame.back)] {
            take(begin, data.len() as u64, &mut |at, to| {
                to.copy_from_slice(&data[at as usize..][..to.len()]);
                Ok(())
            })?;
        }
        take(MB, self.volume.size(), &mut |at, to| self.volume.read(at, to))
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        let (begin, end) = (MB, MB + self.volume.size());
        at >= begin && at + size <= end && self.volume.is_empty(at - begin, size)
    }
    fn path(&self) -> &Path {
        self.volume.path()
    }
}

/// A volume of which it is known what is free.
struct Space {
    at: u64,
    cluster: u64,
    used: Used,
}
impl Space {
    fn end(&self) -> u64 {
        self.at + self.used.clusters * self.cluster
    }
}

/// The file with a virtual disk, as if it was there.
struct Image {
    disk: Arc<dyn Disk>,
    /// In the order in which they lie on it.
    spaces: Vec<Space>,
    /// What stands in front of the blocks.
    head: Vec<u8>,
    /// Those of the disk that have something in them.
    blocks: Vec<u32>,
    /// Nobody can change it any more.
    still: bool,
    /// It goes when nobody reads from it any more.
    #[cfg(windows)]
    _shadow: Option<Shadow>,
}
impl Image {
    /// `source`: a drive ("C:"), or a file with the contents of a disk or a volume.
    fn open(source: &Path) -> Res<(Self, ImageInfo)> {
        #[cfg(windows)]
        if let Some(volume) = volume_of(source) {
            let shadow = Shadow::of(&volume, source)?;
            let (mut image, about) = Self::of_device(shadow.device(), source)?;
            image._shadow = Some(shadow);
            return Ok((image, about));
        }
        if cfg!(not(windows)) && (volume_of(source).is_some() || source.starts_with("/dev")) {
            let why = "Images of drives that are in use are only made on Windows. Here they are made of files with the contents of a disk.";
            return Err(unusable(why, source));
        }
        if source.is_dir() {
            let why = "An image is made of a drive, or of a file with the contents of a disk. For folders there are snapshots.";
            return Err(Error::new(Errc::InvalidArgument, why, source).into());
        }
        // Nobody writes to it while it is being read, where the system can promise that. Elsewhere it is read once.
        let (file, still) = match File::open_still(source) {
            Ok(file) => (file, true),
            Err(e) if cfg!(windows) => return Err(e.into()),
            Err(_) => (File::open(source)?, false),
        };
        let disk: Arc<dyn Disk> =
            if Vhdx::is_one(&file) { Arc::new(Vhdx::open(file)?) } else { Arc::new(Plain::new(file)?) };
        let (image, about) = Self::of(disk, false)?;
        Ok((Self { still, ..image }, about))
    }
    /// `device`: what Windows calls a volume that nobody writes to; `drive`: what people call it.
    #[cfg(windows)]
    fn of_device(device: &Path, drive: &Path) -> Res<(Self, ImageInfo)> {
        Self::of(Arc::new(Aligned::new(Device::open(device, drive)?)), true)
    }
    /// `volume`: it is one for certain, even if nobody here knows its kind.
    fn of(disk: Arc<dyn Disk>, volume: bool) -> Res<(Self, ImageInfo)> {
        let (layout, sector) = table::look(&*disk)?;
        let mut about = ImageInfo { size: disk.size(), ..Default::default() };
        let mut ids = [[0; 16]; 5];
        for id in &mut ids {
            random(id)?;
            // says that it is a random one
            (id[7], id[8]) = (id[7] & 0x0F | 0x40, id[8] & 0x3F | 0x80);
        }
        let single = volume || layout == Layout::Volume;
        let whole = table::Part { at: 0, size: disk.size() };
        let parts = match layout {
            _ if single => heap::gather([whole]),
            Layout::Parts(parts) => parts,
            _ => Vec::new(),
        };
        let mut spaces = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let section = Arc::new(Section { disk: disk.clone(), at: part.at, size: part.size });
            let mut boot = [0; 512];
            if part.size >= 512 {
                section.read(0, &mut boot)?;
            }
            if !Ntfs::is_one(&boot) {
                about.unknown += 1;
                continue;
            }
            let damaged = |e| match e {
                Fault::Damaged => {
                    let place = if single { String::new() } else { format!(" on partition {}", i + 1) };
                    let why =
                        format!("The file system{place} is damaged. Let Windows check and repair it first (chkdsk).");
                    unusable(&why, disk.path())
                }
                e => e,
            };
            let look = || {
                let volume = Ntfs::open(section.clone())?;
                let mut used = volume.used()?;
                let gone = volume.leave_out(&mut used)?;
                Ok((Space { at: part.at, cluster: volume.cluster, used }, gone))
            };
            let (space, gone) = look().map_err(damaged)?;
            about.free += (space.used.clusters - space.used.count()) * space.cluster;
            for (name, size) in gone {
                about.free -= size;
                about.left_out.add((name, size));
            }
            spaces.add(space);
        }
        about.unknown += u32::from(parts.is_empty());

        let disk = if single {
            let frame = table::frame(disk.size(), sector, [ids[3], ids[4]]);
            spaces.iter_mut().for_each(|s| s.at += MB);
            Arc::new(Framed { volume: disk, frame })
        } else {
            disk
        };
        if disk.size() > vhdx::LARGEST {
            return Err(unusable("A virtual disk cannot be as large as that.", disk.path()));
        }
        let mut image = Self {
            disk,
            spaces,
            head: Vec::new(),
            blocks: Vec::new(),
            still: true,
            #[cfg(windows)]
            _shadow: None,
        };
        for block in 0..image.disk.size().div_ceil(BLOCK) {
            if image.has_something(block * BLOCK) {
                image.blocks.add(block as u32);
            }
        }
        // whole sectors, whatever the file has
        let size = image.disk.size().next_multiple_of(sector);
        image.head = vhdx::head(size, sector, &image.blocks, [ids[0], ids[1], ids[2]]);
        about.file_size = image.size();
        Ok((image, about))
    }

    /// Goes through those stretches of the disk that are not free.
    fn each_used(&self, mut at: u64, end: u64, mut f: impl FnMut(u64, u64)) {
        let end = end.min(self.disk.size());
        let mut i = self.spaces.partition_point(|s| s.end() <= at);
        while at < end {
            let Some(s) = self.spaces.get(i).filter(|s| s.at < end) else { return f(at, end) };
            if at < s.at {
                f(at, s.at);
                at = s.at;
            }
            let stop = end.min(s.end());
            while at < stop {
                let cluster = (at - s.at) / s.cluster;
                let count = s.used.alike(cluster, (stop - s.at).div_ceil(s.cluster));
                let next = (s.at + (cluster + count) * s.cluster).min(stop);
                if s.used.has(cluster) {
                    f(at, next);
                }
                at = next;
            }
            i += 1;
        }
    }
    fn has_something(&self, at: u64) -> bool {
        let mut any = false;
        self.each_used(at, at + BLOCK, |from, to| any |= !self.disk.is_empty(from, to - from));
        any
    }
    /// What the disk has there, with zeros for all that is free.
    fn fill(&self, at: u64, to: &mut [u8]) -> Result {
        /// To read a little too much is quicker than to ask once more.
        const NEAR: u64 = 64 << 10;
        let mut runs: Vec<(u64, u64)> = Vec::new();
        self.each_used(at, at + to.len() as u64, |from, end| runs.add((from, end)));
        let mut done = at;
        let place = |from: u64, end: u64| (from - at) as usize..(end - at) as usize;
        for together in runs.chunk_by(|a, b| b.0 - a.1 < NEAR) {
            let (from, end) = (together[0].0, together.last().unwrap().1);
            to[place(done, from)].fill(0);
            self.disk.read(from, &mut to[place(from, end)])?;
            for gap in together.windows(2) {
                to[place(gap[0].1, gap[1].0)].fill(0);
            }
            done = end;
        }
        to[(done - at) as usize..].fill(0);
        Ok(())
    }
}
impl MadeUp for Image {
    fn is_still(&self) -> bool {
        self.still
    }
    fn size(&self) -> u64 {
        self.head.len() as u64 + self.blocks.len() as u64 * BLOCK
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let n = self.size().saturating_sub(offset).min(to.len() as u64) as usize;
        let (mut at, mut to) = (offset, &mut to[..n]);
        while !to.is_empty() {
            let part;
            if let Some(head) = self.head.get(at as usize..).filter(|h| !h.is_empty()) {
                (part, to) = to.split_at_mut(head.len().min(to.len()));
                part.copy_from_slice(&head[..part.len()]);
            } else {
                let inside = at - self.head.len() as u64;
                let (i, inside) = ((inside / BLOCK) as usize, inside % BLOCK);
                // blocks that follow each other on the disk as well are read at once
                let follow = self.blocks[i..].windows(2).take_while(|b| b[1] == b[0] + 1).count() as u64;
                let size = ((1 + follow) * BLOCK - inside).min(to.len() as u64);
                (part, to) = to.split_at_mut(size as usize);
                self.fill(u64::from(self.blocks[i]) * BLOCK + inside, part)?;
            }
            at += part.len() as u64;
        }
        Ok(n)
    }
}

/// The virtual disk with what is on a drive, to be read like a file. See `image()`.
pub fn open(drive: &Path) -> Result<(Arc<dyn MadeUp>, ImageInfo)> {
    let open = || {
        let (image, about) = Image::open(drive)?;
        let made: Arc<dyn MadeUp> = Arc::new(image);
        Ok((made, ImageInfo { name: name_for(drive), ..about }))
    };
    attempt(open).map_err(|e| e.into_error(drive))
}

/// The volume that is meant, the way Windows wants to have it, if this is not the name of a file: "C:\" for "C:" or "c:\".
fn volume_of(source: &Path) -> Option<String> {
    let name = source.to_str()?;
    let bare = name.trim_end_matches(['\\', '/']);
    let letter = bare.len() == 2 && bare.as_bytes()[0].is_ascii_alphabetic() && bare.ends_with(':');
    let by_number = bare.starts_with(r"\\?\Volume{") && bare.ends_with('}');
    (letter || by_number).then(|| if letter { bare.to_uppercase() + "\\" } else { bare.to_string() + "\\" })
}
/// What the image is called in the archive.
fn name_for(source: &Path) -> String {
    let name = match volume_of(source) {
        Some(volume) if volume.len() == 3 => volume[..1].into(),
        Some(_) => "Volume".into(),
        None => source.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
    };
    format!("{name}.vhdx")
}

/// Puts images of drives into an archive that keeps versions, as its next version. A drive is a letter ("C:"), or a file that has the
/// contents of a disk or a volume in it: byte by byte, or as a virtual disk (VHDX). An image in the archive is a virtual disk that Windows can open
/// as soon as it has been extracted; what is free on the drive takes no room in there.
///
/// For a drive that is in use Windows makes a shadow copy, for which it wants administrator rights.
pub fn image(
    archive: &Path, drives: &[PathBuf], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<(Stats, Vec<ImageInfo>)> {
    let about = std::sync::Mutex::new(Vec::new());
    let look = || {
        let mut all = Vec::new();
        for source in drives {
            let (made, info) = open(source)?;
            // a file has the time when it was changed, so that nobody reads it again as long as nobody does
            let modified = match volume_of(source) {
                None => facts_of(source).map_or(0, |x| x.modified),
                Some(_) => now(),
            };
            all.add(Found {
                source: source.clone(),
                name: info.name.clone(),
                size: made.size(),
                modified,
                attributes: 0x20, // a file like any other
                made: Some(made),
                ..Default::default()
            });
            lock(&about).add(info);
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
        }
        Ok(all)
    };
    let stats = versions::keep(archive, &look, options, progress, stop)?;
    Ok((stats, about.into_inner().unwrap_or_else(|e| e.into_inner())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disk in memory, and the size of its sectors.
    pub struct Bytes(pub Vec<u8>, pub u32);
    impl Disk for Bytes {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        fn sector(&self) -> u32 {
            self.1
        }
        fn read(&self, at: u64, to: &mut [u8]) -> Result {
            let from = self.0.get(at as usize..).and_then(|x| x.get(..to.len()));
            to.copy_from_slice(from.ok_or_else(|| behind_the_end(self.path()))?);
            Ok(())
        }
        fn path(&self) -> &Path {
            Path::new("a disk in memory")
        }
    }

    #[test]
    fn names() {
        for (source, volume, name) in [
            ("C:", Some("C:\\"), "C.vhdx"),
            ("d:\\", Some("D:\\"), "D.vhdx"),
            ("e:/", Some("E:\\"), "E.vhdx"),
            #[cfg(windows)]
            ("C:\\disk.img", None, "disk.vhdx"),
            #[cfg(windows)]
            ("C:disk", None, "disk.vhdx"),
            ("disks/old disk.vhdx", None, "old disk.vhdx"),
            ("\\\\?\\Volume{1-2}\\", Some("\\\\?\\Volume{1-2}\\"), "Volume.vhdx"),
        ] {
            let path = Path::new(source);
            assert_eq!((volume_of(path).as_deref(), &name_for(path)[..]), (volume, name), "{source}");
        }
    }

    #[cfg(windows)]
    /// All the way of a drive that is in use, but for the shadow copy itself: a file takes its place. The driver of a volume says how large it is,
    /// which a file does not, so that NTFS has to.
    #[test]
    fn a_volume() {
        let frozen = concat!(env!("CARGO_MANIFEST_DIR"), "/../furl-tests/tests/images/volumes.furl");
        let a = crate::open(Path::new(frozen), "", &StopToken::new()).unwrap();
        let folder = std::env::temp_dir().join(format!("furl-volume-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| e.path.ends_with(".img")) {
            let path = folder.join(&e.path);
            std::fs::write(&path, a.read(i as u32, u64::MAX).unwrap()).unwrap();
            let (as_file, about) = Image::open(&path).ok().unwrap();
            let (as_volume, same) = Image::of_device(&path, Path::new("X:")).ok().unwrap();
            assert_eq!(about, same);
            assert!(about.left_out.len() == 3 && about.free > about.size / 4, "{about:?}");
            assert_eq!(as_file.blocks, as_volume.blocks);
            // all but the table around it, in which there are random numbers
            let size = as_file.disk.size() as usize - 2 * MB as usize;
            let (mut x, mut y) = (vec![1; size], vec![2; size]);
            as_file.fill(MB, &mut x).unwrap();
            as_volume.fill(MB, &mut y).unwrap();
            assert!(x == y && x.iter().any(|b| *b != 0), "{}", e.path);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_disk_that_nobody_knows() {
        let mut data = vec![0; 5 * MB as usize + 700];
        data.iter_mut().enumerate().skip(2 * MB as usize).for_each(|(i, b)| *b = (i / 77) as u8 | 1);
        for volume in [false, true] {
            let (image, about) = Image::of(Arc::new(Bytes(data.clone(), 512)), volume).ok().unwrap();
            assert_eq!((about.unknown, about.free, about.size), (1, 0, data.len() as u64));
            assert_eq!(about.file_size, image.size());
            // one that begins in the middle has a table around it
            let from = if volume { MB as usize } else { 0 };
            for (at, size) in [(0, 1000), (3 * MB as usize - 10, 20), (5 * MB as usize, 700), (4_000_000, 1_100_000)] {
                let mut to = vec![9; size];
                image.fill((from + at) as u64, &mut to).unwrap();
                assert!(to == data[at..at + size], "{size} at {at}");
            }
            // any part of the file is what it is in all of it
            let mut all = vec![0; image.size() as usize];
            assert_eq!(image.read_at(0, &mut all).unwrap(), all.len());
            for i in 0..200 {
                let (at, size) = (i * 77_777 % all.len(), i * i * 97);
                let mut to = vec![9; size];
                let n = image.read_at(at as u64, &mut to).unwrap();
                assert!(n == size.min(all.len() - at) && to[..n] == all[at..at + n], "{size} at {at}");
            }
        }
    }
}
