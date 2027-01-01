//! A file as its drive has it. Windows keeps much of what was written or read in memory, and whoever wants to know whether a drive still has something would only hear what the memory has. What the drive keeps in its own memory nobody can rule out from here.
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Arc;

use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, GetLastError};
use windows_sys::Win32::Storage::FileSystem::ReadFile;

use super::{File, at, refused};
use crate::Result;
use crate::archive::io::{MadeUp, error_of};
use crate::base::heap;

/// Windows wants places, sizes and memory in multiples of the size of a sector, and no drive has larger ones.
const SECTOR: usize = 4096;
/// So much at a time.
const MOST: usize = 1 << 20;

struct PastTheCache {
    file: OwnedHandle,
    path: PathBuf,
    size: u64,
}
/// For `mount`, so that whoever reads the file there hears what the drive has.
pub fn past_the_cache(path: &Path) -> Result<Arc<dyn MadeUp>> {
    let size = File::open_here(path)?.size()?;
    Ok(Arc::new(PastTheCache { file: File::open_past_the_cache(path)?, path: path.into(), size }))
}
impl PastTheCache {
    /// `from` and the size of `to` are multiples of a sector, and `to` begins at one. Fewer bytes only at the end.
    fn read(&self, from: u64, to: &mut [u8]) -> Result<usize> {
        if let Some(code) = refused::refuses(&self.path, from, to.len()) {
            return Err(error_of(code, &self.path));
        }
        let (mut got, mut place) = (0, at(from, null_mut()));
        let done =
            unsafe { ReadFile(self.file.as_raw_handle(), to.as_mut_ptr(), to.len() as u32, &mut got, &mut place) };
        match if done == 0 { unsafe { GetLastError() } } else { 0 } {
            0 => Ok(got as usize),
            ERROR_HANDLE_EOF => Ok(0),
            code => Err(error_of(code, &self.path)),
        }
    }
}
impl MadeUp for PastTheCache {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let wanted = self.size.saturating_sub(offset).min(to.len() as u64) as usize;
        if wanted == 0 {
            return Ok(0);
        }
        let skip = (offset % SECTOR as u64) as usize;
        let room = (skip + wanted).next_multiple_of(SECTOR).min(MOST);
        let mut memory = heap::filled(0u8, room + SECTOR);
        let begin = memory.as_ptr().align_offset(SECTOR);
        let memory = &mut memory[begin..begin + room];
        let mut done = 0;
        while done < wanted {
            let from = offset + done as u64;
            let skip = (from % SECTOR as u64) as usize;
            let n = (skip + wanted - done).next_multiple_of(SECTOR).min(room);
            let there = self.read(from - skip as u64, &mut memory[..n])?.saturating_sub(skip).min(wanted - done);
            if there == 0 {
                break; // somebody has made it shorter
            }
            to[done..done + there].copy_from_slice(&memory[skip..skip + there]);
            done += there;
        }
        Ok(done)
    }
    fn is_still(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_from_every_place() {
        let path = std::env::temp_dir().join(format!("furl-past-the-cache-{}", std::process::id()));
        let bytes: Vec<u8> = (0..2_500_001u32).map(|x| (x.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let there = past_the_cache(&path).unwrap();
        assert_eq!(there.size(), bytes.len() as u64);
        for from in [0, 1, 4095, 4096, 4097, 1 << 20, (1 << 20) + 5, 2_499_999, 2_500_001, 9_999_999] {
            for size in [0, 1, 4096, 5000, (1 << 20) - 1, (1 << 20) + 1, 2_600_000] {
                let mut to = vec![1; size];
                let n = there.read_at(from as u64, &mut to).unwrap();
                let wanted = bytes.get(from..).unwrap_or_default();
                assert!(to[..n] == wanted[..size.min(wanted.len())], "{size} bytes from {from}: {n}");
            }
        }
        drop(there);
        std::fs::remove_file(path).unwrap();
    }
}
