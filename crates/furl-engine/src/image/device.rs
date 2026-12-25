//! What images are read from: files with the contents of a disk, and volumes themselves.
use std::path::{Path, PathBuf};

use super::ntfs::Ntfs;
use super::{Disk, behind_the_end};
use crate::Result;
use crate::archive::io::File;
use crate::base::Res;
use crate::base::heap;

/// A file with the contents of a disk or a volume, byte by byte.
pub struct Plain {
    file: File,
    size: u64,
    /// The stretches for which something is stored. None: nobody can tell.
    stored: Option<Vec<(u64, u64)>>,
}
impl Plain {
    pub fn new(file: File) -> Res<Self> {
        let (size, stored) = (file.size()?, file.stored());
        Ok(Self { file, size, stored })
    }
}
impl Disk for Plain {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector(&self) -> u32 {
        0
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        // other threads read other parts of it
        if self.file.read(at, to, true)? == to.len() { Ok(()) } else { Err(behind_the_end(self.path())) }
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        let Some(stored) = &self.stored else { return false };
        let next = stored.partition_point(|x| x.0 + x.1 <= at);
        stored.get(next).is_none_or(|x| x.0 >= at + size)
    }
    fn path(&self) -> &Path {
        self.file.path()
    }
}

/// A volume, or a shadow copy of one. Can only be read in whole sectors, so there is always an `Aligned` around it.
///
/// Opening one takes administrator rights. NOBODY HAS TRIED THIS SO FAR.
pub struct Device {
    file: File,
    size: u64,
    sector: u32,
    /// What people call it.
    path: PathBuf,
}
impl Device {
    /// `device`: its own name; `path`: that of the drive.
    pub fn open(device: &Path, path: &Path) -> Res<Self> {
        let file = File::open(device).map_err(|e| crate::Error { path: path.to_path_buf(), ..e })?;
        // Its last sector lies behind what its file system calls the end.
        file.allow_all_of_volume();
        let (size, sector) = file.size_of_volume().or_else(|e| {
            // NTFS knows it as well, if the driver does not want to tell
            let mut boot = [0; 4096];
            let there = file.read_at(0, &mut boot).is_ok_and(|n| n == boot.len()) && Ntfs::is_one(&boot);
            let known = there.then(|| Ntfs::sector_and_size(&boot).ok()).flatten();
            known.map(|(sector, size)| (size, sector as u32)).ok_or(crate::Error { path: path.to_path_buf(), ..e })
        })?;
        Ok(Self { file, size, sector, path: path.to_path_buf() })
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
        let there = self.file.read_at(at, to).map_err(|e| crate::Error { path: self.path.clone(), ..e })?;
        if there == to.len() {
            return Ok(());
        }
        // the copy of the first sector at the end, which some do not give away
        let last = self.size - u64::from(self.sector);
        if at + there as u64 == last && to.len() - there == self.sector as usize {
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
