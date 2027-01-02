//! Volumes themselves, or shadow copies of them, and whole disks.
use core::sync::atomic::{AtomicUsize, Ordering};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::ntfs::Ntfs;
use super::{Disk, behind_the_end};
use crate::archive::io::File;
use crate::base::Res;
use crate::base::heap;
use crate::{Error, Result};

/// A volume, a shadow copy of one, or a disk. Can only be read in whole sectors, so there is always an `Aligned` around it.
///
/// Opening one takes administrator rights; `tools/image-test.ps1` and `tools/boot-test.ps1` do it.
pub struct Device {
    file: File,
    /// The same once more, as soon as somebody reads. Windows answers only one question at a time for each of them, and disks are much quicker if they hear several.
    others: [OnceLock<Option<File>>; 3],
    turn: AtomicUsize,
    /// How they are opened.
    name: PathBuf,
    size: u64,
    sector: u32,
    /// The first sector stands at the end once more.
    is_volume: bool,
    /// What people call it.
    path: PathBuf,
}
impl Device {
    /// `device`: its own name; `path`: that of the drive.
    pub fn open(device: &Path, path: &Path) -> Res<Self> {
        let file = File::open(device).map_err(|e| Error { path: path.to_path_buf(), ..e })?;
        // Its last sector lies behind what its file system calls the end.
        file.allow_all_of_volume();
        let (size, sector) = file.size_of_volume().or_else(|e| {
            // NTFS knows it as well, if the driver does not want to tell
            let mut boot = [0; 4096];
            let there = file.read_at(0, &mut boot).is_ok_and(|n| n == boot.len()) && Ntfs::is_one(&boot);
            let known = there.then(|| Ntfs::sector_and_size(&boot).ok()).flatten();
            known.map(|(sector, size)| (size, sector as u32)).ok_or(Error { path: path.to_path_buf(), ..e })
        })?;
        Ok(Self::with(file, size, sector, true, device, path))
    }
    /// `disk`: as in "\\.\PhysicalDrive3".
    pub fn whole_disk(disk: &Path) -> Res<Self> {
        let file = File::open(disk)?;
        let (size, sector) = file.size_of_volume()?;
        Ok(Self::with(file, size, sector, false, disk, disk))
    }
    fn with(file: File, size: u64, sector: u32, is_volume: bool, name: &Path, path: &Path) -> Self {
        let (name, path) = (name.to_path_buf(), path.to_path_buf());
        Self { file, others: Default::default(), turn: AtomicUsize::new(0), name, size, sector, is_volume, path }
    }
    /// Whose turn it is. What can't be opened a second time is asked through the first one.
    fn next(&self) -> &File {
        let i = self.turn.fetch_add(1, Ordering::Relaxed) % (1 + self.others.len());
        let open = || {
            let file = File::open(&self.name).ok()?;
            if self.is_volume {
                file.allow_all_of_volume();
            }
            Some(file)
        };
        let other = i.checked_sub(1).and_then(|i| self.others[i].get_or_init(open).as_ref());
        other.unwrap_or(&self.file)
    }
}
impl Disk for Device {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector(&self) -> u32 {
        self.sector
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        let there = self.next().read_at(at, to).map_err(|e| Error { path: self.path.clone(), ..e })?;
        if there == to.len() {
            return Ok(());
        }
        // the copy of the first sector at the end, which some do not give away
        let last = self.size - u64::from(self.sector);
        if self.is_volume && at + there as u64 == last && to.len() - there == self.sector as usize {
            return self.read(0, &mut to[there..]);
        }
        Err(behind_the_end(&self.path))
    }
    fn path(&self) -> &Path {
        &self.path
    }
}

/// Lets somebody read any bytes of a disk that only gives away whole sectors.
pub struct Aligned<D> {
    disk: D,
}
impl<D: Disk> Aligned<D> {
    /// Fits all sizes of sectors.
    const STEP: u64 = 4096;
    pub fn new(disk: D) -> Self {
        Self { disk }
    }
}
impl<D: Disk> Disk for Aligned<D> {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn sector(&self) -> u32 {
        self.disk.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        let end = at.checked_add(to.len() as u64).filter(|end| *end <= self.size());
        let end = end.ok_or_else(|| behind_the_end(self.path()))?;
        // the end of the volume is one of a sector as well
        let up = |x: u64| x.next_multiple_of(Self::STEP).min(self.size());
        let (first, last) = (up(at), if end == self.size() { end } else { end / Self::STEP * Self::STEP });
        if first >= last {
            // no whole ones in there
            let from = at / Self::STEP * Self::STEP;
            let mut around: Vec<u8> = heap::filled(0, (up(end) - from) as usize);
            self.disk.read(from, &mut around)?;
            to.copy_from_slice(&around[(at - from) as usize..][..to.len()]);
            return Ok(());
        }
        let (front, rest) = to.split_at_mut((first - at) as usize);
        let (middle, back) = rest.split_at_mut((last - first) as usize);
        self.disk.read(first, middle)?;
        for (part, at) in [(front, at), (back, last)] {
            if !part.is_empty() {
                self.read(at, part)?;
            }
        }
        Ok(())
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        self.disk.is_empty(at, size)
    }
    fn path(&self) -> &Path {
        self.disk.path()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Bytes;
    use super::*;

    /// Like a volume.
    struct Strict(Bytes);
    impl Disk for Strict {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn sector(&self) -> u32 {
            512
        }
        fn read(&self, at: u64, to: &mut [u8]) -> Result {
            assert!(at % 512 == 0 && to.len() % 512 == 0 && !to.is_empty(), "{at} {}", to.len());
            self.0.read(at, to)
        }
        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    /// Some drivers of volumes do not give away the last sector, in which the first one stands once more. On a disk that is an error like any other.
    #[test]
    fn the_last_sector() {
        let path = std::env::temp_dir().join(format!("furl-device-{}", std::process::id()));
        let data: Vec<u8> = (0..512 * 9usize).map(|i| (i / 7) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        for is_volume in [true, false] {
            let file = File::open(&path).unwrap();
            let device = Device::with(file, 512 * 10, 512, is_volume, &path, Path::new("X:"));
            let mut to = [1; 1024];
            device.read(512 * 7, &mut to).unwrap();
            assert_eq!(to, data[512 * 7..]);
            let end = device.read(512 * 8, &mut to);
            assert_eq!(end.is_ok(), is_volume);
            assert!(!is_volume || to[..512] == data[512 * 8..] && to[512..] == data[..512]);
            assert!(device.read(512 * 9, &mut to).is_err(), "behind the end");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn whole_sectors() {
        let data: Vec<u8> = (0..20_000usize).map(|i| (i * i / 7) as u8).collect();
        let data = data[..19_968].to_vec(); // 39 sectors, so the last 4096 bytes are not complete
        let disk = Aligned::new(Strict(Bytes(data.clone(), 512)));
        for at in [0, 1, 511, 512, 4095, 4096, 4097, 8192, 16_384, 19_967] {
            for size in [1, 2, 511, 512, 4095, 4096, 4097, 8192, 12_288, 19_968] {
                let mut to = vec![0; size];
                match data.get(at..at + size) {
                    Some(right) => {
                        disk.read(at as u64, &mut to).unwrap();
                        assert!(to == right, "{size} at {at}");
                    }
                    None => assert!(disk.read(at as u64, &mut to).is_err()),
                }
            }
        }
    }
}
