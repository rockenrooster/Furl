//! Files as memory.
//!
//! Reading or writing such memory brings a signal when the disk fails, see `base::disk`.
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use libc::{
    ENOSPC, MADV_WILLNEED, MAP_FAILED, MAP_SHARED, PROT_READ, PROT_WRITE, c_int, fallocate, fstatfs, madvise, mmap,
    munmap,
};

use super::File;
use crate::Result;
use crate::archive::io::{MAP_FROM, NEVER_MAP, part_size};
use crate::base::disk::with_disk;
use crate::base::heap;
use crate::base::{SLACK, trace};

const PAGE: u64 = 4096;

/// How many bytes are free on the disk, if mapping the file is a good idea. File systems on other computers and those that ordinary programs run (FUSE), among them
/// the disks of Windows as WSL shows them, get it wrong or are slow. So only those that are known to do it well count.
fn can_map(file: c_int) -> Option<u64> {
    /// ext2 to ext4, XFS, Btrfs, tmpfs, F2FS, ZFS, bcachefs, overlayfs
    const GOOD: [u32; 8] =
        [0xef53, 0x5846_5342, 0x9123_683e, 0x0102_1994, 0xf2f5_2010, 0x2fc1_2fc1, 0xca45_1a4e, 0x794c_7630];
    if NEVER_MAP.load(Ordering::Relaxed) {
        return None;
    }
    let mut s: libc::statfs = unsafe { core::mem::zeroed() };
    let known = unsafe { fstatfs(file, &mut s) } == 0 && GOOD.contains(&(s.f_type as u32));
    // one that has no limit but the memory says nothing
    let free = if s.f_blocks == 0 { u64::MAX } else { s.f_bavail.saturating_mul(s.f_frsize as u64) };
    known.then_some(free)
}
fn unmap(at: *mut u8, bytes: usize) {
    unsafe { munmap(at.cast(), bytes) };
}

/// A stretch of a file mapped for writing. The order in which many threads fill it does not matter. There is none on network drives and other
/// disks where mappings are a bad idea, and the caller writes in the ordinary way.
pub struct Mapping {
    view: *mut u8,
    /// Of the whole view.
    size: usize,
    data: *mut u8,
    /// Size of the parts.
    part: u64,
    /// For each of several, whether it was let go of.
    gone: Vec<AtomicBool>,
}
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    /// Makes the file at least offset + size bytes long and maps that stretch. Small ones only if asked for: files written
    /// through mappings should not be written to in other ways as well.
    pub fn for_writing(file: &File, offset: u64, size: u64, small_too: bool) -> Result<Option<Self>> {
        if (size < MAP_FROM && !small_too) || size == 0 {
            return Ok(None);
        }
        let Some(free) = can_map(file.raw()) else { return Ok(None) };
        if free < size {
            // the system would take all of that before it says so, and nobody else could write anything meanwhile
            return Err(super::error_of(ENOSPC as u32, file.path()));
        }
        let _span = trace::span("(map)");
        // Room on the disk comes first: when there is none left for a page, it is too late to say why.
        if unsafe { fallocate(file.raw(), 0, offset as i64, size as i64) } != 0 {
            let e = super::last_code();
            return if e == ENOSPC as u32 { Err(super::error_of(e, file.path())) } else { Ok(None) };
        }
        let base = offset / PAGE * PAGE;
        let bytes = (offset + size - base) as usize;
        let access = PROT_READ | PROT_WRITE;
        let view = unsafe { mmap(null_mut(), bytes, access, MAP_SHARED, file.raw(), base as i64) };
        if view == MAP_FAILED {
            return Ok(None);
        }
        let view = view.cast::<u8>();
        let data = unsafe { view.add((offset - base) as usize) };
        Ok(Some(Self { view, size: bytes, data, part: 0, gone: Vec::new() }))
    }
    /// The same for the first `size` bytes of a file, of which parts can be let go of. To unmap everything at once would be a lot of work for
    /// one thread in the end, while all others have nothing left to do.
    pub fn in_parts(file: &File, size: u64) -> Result<Option<Self>> {
        let part = part_size();
        let mut map = Self::for_writing(file, 0, size, false)?;
        if let Some(map) = map.as_mut().filter(|_| size > part) {
            map.part = part;
            map.gone = heap::gather((0..size.div_ceil(part)).map(|_| AtomicBool::new(false)));
        }
        Ok(map)
    }
    fn part_at(&self, part: usize) -> (*mut u8, usize) {
        let at = part * self.part as usize;
        (unsafe { self.view.add(at) }, (self.size - at).min(self.part as usize))
    }
    /// Nobody is going to touch bytes [part * part_size(), (part + 1) * part_size()) any more. Any thread can say so. Does
    /// nothing when there is only one.
    pub fn let_go(&self, part: usize) {
        if let Some(gone) = self.gone.get(part)
            && !gone.swap(true, Ordering::Relaxed)
        {
            let _span = trace::span("let go");
            let (at, bytes) = self.part_at(part);
            unmap(at, bytes);
        }
    }
    pub fn data(&self) -> *mut u8 {
        self.data
    }
    /// Writes to the mapping. False when the disk fails; the reason is lost, as with every cached write.
    ///
    /// # Safety
    /// The stretch must lie inside, and nobody else may use it at the same time.
    #[must_use]
    pub unsafe fn put(&self, at: u64, from: &[u8]) -> bool {
        let to = self.data.add(at as usize);
        with_disk(|| core::ptr::copy_nonoverlapping(from.as_ptr(), to, from.len())).is_ok()
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        if self.gone.is_empty() {
            unmap(self.view, self.size);
        }
        for part in 0..self.gone.len() {
            if !*self.gone[part].get_mut() {
                let (at, bytes) = self.part_at(part);
                unmap(at, bytes);
            }
        }
    }
}

/// A stretch of a file as memory to read from. The file must not change meanwhile.
pub struct View {
    view: *mut u8,
    bytes: usize,
    data: *const u8,
    size: usize,
}
unsafe impl Send for View {}
unsafe impl Sync for View {}
impl View {
    /// Also makes sure that `SLACK` bytes behind the stretch are readable. Nothing when that is impossible or the file
    /// should not be mapped where it is.
    pub fn of(file: &File, offset: u64, size: u64) -> Option<Self> {
        // the rest of the last page is there to be read as well
        let end = file.size().ok()?;
        let readable = end.next_multiple_of(PAGE);
        if size == 0 || offset + size > end || offset + size + SLACK as u64 > readable || can_map(file.raw()).is_none()
        {
            return None;
        }
        let _span = trace::span("(map)");
        let base = offset / PAGE * PAGE;
        let bytes = ((offset + size + SLACK as u64).min(end) - base) as usize;
        let view = unsafe { mmap(null_mut(), bytes, PROT_READ, MAP_SHARED, file.raw(), base as i64) };
        if view == MAP_FAILED {
            return None;
        }
        let view = view.cast::<u8>();
        let data = unsafe { view.add((offset - base) as usize) };
        Some(Self { view, bytes, data, size: size as usize })
    }
    pub fn data(&self) -> *const u8 {
        self.data
    }
    pub fn len(&self) -> usize {
        self.size
    }
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }
}
impl Drop for View {
    fn drop(&mut self) {
        unmap(self.view, self.bytes);
    }
}

/// Asks the system to load a stretch of a view in big pieces, which is quicker than page by page.
pub fn load_soon(data: *const u8, size: usize) {
    let first = data as usize / PAGE as usize * PAGE as usize;
    let bytes = data as usize + size - first;
    unsafe { madvise(first as *mut c_void, bytes, MADV_WILLNEED) };
}
