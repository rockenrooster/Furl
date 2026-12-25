//! A file with the contents of a disk or a volume, byte by byte.
use std::path::Path;

use super::{Disk, behind_the_end};
use crate::Result;
use crate::archive::io::File;
use crate::base::Res;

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
