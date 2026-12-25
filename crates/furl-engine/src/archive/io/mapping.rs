//! Files as memory.
//!
//! Reading or writing such memory raises an exception of the operating system when the disk fails, see `base::disk`.
use core::ffi::c_void;
use core::mem::transmute;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{ERROR_DISK_FULL, ERROR_NOT_ENOUGH_QUOTA, GetLastError, HANDLE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::core::{s, w};

use super::File;
use crate::Result;
use crate::base::disk::with_disk;
use crate::base::heap;
use crate::base::{SLACK, trace};

static NEVER_MAP: AtomicBool = AtomicBool::new(false);
/// Files are only mapped into memory on disks that one of Microsoft's own file systems runs. This treats all disks as if
/// they were run by something else, for tests.
pub fn never_map(never: bool) {
    NEVER_MAP.store(never, Ordering::Relaxed);
}
static PART_SIZE: AtomicU64 = AtomicU64::new(16 << 20);
/// Big files that are being made are mapped in parts of so many bytes: 16 MB unless a test wants something else, always a
/// multiple of `HASH_LEAF`.
pub fn part_size() -> u64 {
    PART_SIZE.load(Ordering::Relaxed)
}
/// Not to be changed while anything is extracted.
pub fn set_part_size(bytes: u64) {
    PART_SIZE.store(bytes, Ordering::Relaxed);
}

/// Below this a plain read is quicker than setting up a mapping.
const MAP_FROM: u64 = 256 * 1024;
const PAGE: u64 = 4096;

fn granularity() -> u64 {
    static G: OnceLock<u64> = OnceLock::new();
    *G.get_or_init(|| unsafe {
        let mut i: SYSTEM_INFO = core::mem::zeroed();
        GetSystemInfo(&mut i);
        i.dwAllocationGranularity.into()
    })
}

/// Whether this driver has a part in getting at the file.
fn run_by(file: HANDLE, driver: &str) -> bool {
    /// FILE_FS_DRIVER_PATH_INFORMATION
    #[repr(C)]
    struct DriverPath {
        in_path: u8,
        name_length: u32,
        name: [u16; 32],
    }
    const WHAT: u32 = 9; // FileFsDriverPathInformation
    type Query = unsafe extern "system" fn(HANDLE, *mut c_void, *mut c_void, u32, u32) -> i32;
    static QUERY: OnceLock<Option<Query>> = OnceLock::new();
    let query = QUERY.get_or_init(|| unsafe {
        transmute(GetProcAddress(GetModuleHandleW(w!("ntdll.dll")), s!("NtQueryVolumeInformationFile")))
    });
    let Some(query) = query else { return false };
    let mut path = DriverPath { in_path: 0, name_length: 0, name: [0; 32] };
    for (to, c) in path.name.iter_mut().zip(driver.encode_utf16()) {
        *to = c;
        path.name_length += 2;
    }
    let size = core::mem::offset_of!(DriverPath, name) as u32 + path.name_length;
    let mut status = [0usize; 2];
    let r = unsafe { query(file, status.as_mut_ptr().cast(), (&raw mut path).cast(), size, WHAT) };
    r >= 0 && path.in_path != 0
}
/// Whether mapping the file is a good idea. On other computers it is slow and breaks with the connection. And drivers that
/// only pretend to be NTFS, which is all one learns by asking for the name of the file system, get it wrong: StableBit
/// DrivePool 2.3 loses a lock when several threads create mappings of one file, and soon after the whole PC hangs.
fn can_map(file: HANDLE) -> bool {
    !NEVER_MAP.load(Ordering::Relaxed)
        && [r"\FileSystem\Ntfs", r"\FileSystem\ReFS", r"\FileSystem\exfat", r"\FileSystem\fastfat"]
            .iter()
            .any(|driver| run_by(file, driver))
}

fn unmap(at: *mut c_void) {
    unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: at }) };
}

/// A stretch of a file mapped for writing. Several times faster than WriteFile when many threads fill it, and the order in
/// which they do does not matter. There is none on network drives and other disks where mappings are a bad idea, and the
/// caller writes in the ordinary way.
pub struct Mapping {
    view: *mut c_void,
    data: *mut u8,
    /// Size of the parts.
    part: u64,
    /// For each of several, whether it was let go of.
    gone: Vec<AtomicBool>,
    _section: OwnedHandle,
}
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    /// Nothing without an error if the file cannot be mapped.
    fn section_of(file: &File, size: u64) -> Result<Option<OwnedHandle>> {
        let _span = trace::span("(map)");
        let (high, low) = ((size >> 32) as u32, size as u32);
        unsafe {
            let section = CreateFileMappingW(file.raw(), null(), PAGE_READWRITE, high, low, null());
            if section.is_null() {
                let e = GetLastError();
                if e == ERROR_DISK_FULL || e == ERROR_NOT_ENOUGH_QUOTA {
                    return Err(super::error_of(e, file.path()));
                }
                return Ok(None);
            }
            Ok(Some(OwnedHandle::from_raw_handle(section)))
        }
    }
    /// Makes the file at least offset + size bytes long and maps that stretch. Small ones only if asked for: files written
    /// through mappings should not be written to in other ways as well.
    pub fn for_writing(file: &File, offset: u64, size: u64, small_too: bool) -> Result<Option<Self>> {
        if (size < MAP_FROM && !small_too) || size == 0 || !can_map(file.raw()) {
            return Ok(None);
        }
        let Some(end) = offset.checked_add(size) else { return Ok(None) };
        let Some(section) = Self::section_of(file, end)? else { return Ok(None) };
        let base = offset / granularity() * granularity();
        let handle = section.as_raw_handle();
        let view = unsafe {
            MapViewOfFile(handle, FILE_MAP_WRITE, (base >> 32) as u32, base as u32, (end - base) as usize).Value
        };
        if view.is_null() {
            return Ok(None);
        }
        let data = unsafe { view.cast::<u8>().add((offset - base) as usize) };
        Ok(Some(Self { view, data, part: 0, gone: Vec::new(), _section: section }))
    }
    /// The same for the first `size` bytes of a file, in parts that lie side by side in memory, if the system can do that. A
    /// single view of everything would be a lot of work for one thread in the end, while all others have nothing left to
    /// do.
    pub fn in_parts(file: &File, size: u64) -> Result<Option<Self>> {
        let part = part_size();
        if size <= part || !can_map(file.raw()) {
            return Self::for_writing(file, 0, size, false);
        }
        let Some(section) = Self::section_of(file, size)? else { return Ok(None) };
        let handle = section.as_raw_handle();
        let mut gone: Vec<AtomicBool> = heap::gather((0..size.div_ceil(part)).map(|_| AtomicBool::new(false)));
        let mut view = unsafe { map_side_by_side(handle, size, part) };
        if view.is_null() {
            gone.clear();
            view = unsafe { MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, size as usize).Value };
        }
        if view.is_null() {
            return Ok(None);
        }
        Ok(Some(Self { view, data: view.cast(), part, gone, _section: section }))
    }
    /// Nobody is going to touch bytes [part * part_size(), (part + 1) * part_size()) any more. Any thread can say so. Does
    /// nothing when there is only one view.
    pub fn let_go(&self, part: usize) {
        if let Some(gone) = self.gone.get(part)
            && !gone.swap(true, Ordering::Relaxed)
        {
            let _span = trace::span("let go");
            unmap(unsafe { self.view.add(part * self.part as usize) });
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
            unmap(self.view);
        }
        for part in 0..self.gone.len() {
            if !*self.gone[part].get_mut() {
                unmap(unsafe { self.view.add(part * self.part as usize) });
            }
        }
    }
}

/// Views of `part` bytes side by side for the first `size` bytes of a section. Null if that does not work: the functions
/// for it came with Windows 10 1803.
unsafe fn map_side_by_side(section: HANDLE, size: u64, part: u64) -> *mut c_void {
    type Allocate = unsafe extern "system" fn(HANDLE, *const c_void, usize, u32, u32, *mut c_void, u32) -> *mut c_void;
    type Map =
        unsafe extern "system" fn(HANDLE, HANDLE, *const c_void, u64, usize, u32, u32, *mut c_void, u32) -> *mut c_void;
    static FUNCTIONS: OnceLock<(Option<Allocate>, Option<Map>)> = OnceLock::new();
    let (allocate, map) = FUNCTIONS.get_or_init(|| {
        let library = GetModuleHandleW(w!("kernelbase.dll"));
        let (allocate, map) =
            (GetProcAddress(library, s!("VirtualAlloc2")), GetProcAddress(library, s!("MapViewOfFile3")));
        (transmute(allocate), transmute(map))
    });
    let (Some(allocate), Some(map)) = (allocate, map) else { return null_mut() };
    let room = size.next_multiple_of(PAGE);
    let reserve = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
    let base = allocate(null_mut(), null(), room as usize, reserve, PAGE_NOACCESS, null_mut(), 0);
    if base.is_null() {
        return base;
    }
    let mut at = 0;
    while at < room {
        let here = base.add(at as usize);
        let last = room - at <= part;
        let apart = last || VirtualFree(here, part as usize, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) != 0;
        let n = part.min(size - at) as usize;
        if !apart
            || map(section, null_mut(), here, at, n, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, null_mut(), 0).is_null()
        {
            if apart && !last {
                VirtualFree(here.add(part as usize), 0, MEM_RELEASE);
            }
            VirtualFree(here, 0, MEM_RELEASE);
            while at != 0 {
                at -= part;
                unmap(base.add(at as usize));
            }
            return null_mut();
        }
        at += part;
    }
    base
}

/// A stretch of a file as memory to read from. The file must not change meanwhile. Make only one at a time of a file: the
/// callbacks into the file system that come with each are not something to do from many threads at once.
pub struct View {
    view: *mut c_void,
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
        let Some(data_end) = offset.checked_add(size) else { return None };
        let Some(slack_end) = data_end.checked_add(SLACK as u64) else { return None };
        if size == 0 || data_end > end || slack_end > readable || !can_map(file.raw()) {
            return None;
        }
        let _span = trace::span("(map)");
        let section = unsafe { CreateFileMappingW(file.raw(), null(), PAGE_READONLY, 0, 0, null()) };
        if section.is_null() {
            return None;
        }
        let section = unsafe { OwnedHandle::from_raw_handle(section) };
        let base = offset / granularity() * granularity();
        let n = (slack_end.min(end) - base) as usize;
        let handle = section.as_raw_handle();
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, (base >> 32) as u32, base as u32, n).Value };
        if view.is_null() {
            return None;
        }
        let data = unsafe { view.cast::<u8>().add((offset - base) as usize) };
        Some(Self { view, data, size: size as usize })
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
        unmap(self.view);
    }
}

/// Asks the system to load a stretch of a view in big pieces, which is quicker than page by page.
pub fn load_soon(data: *const u8, size: usize) {
    let range = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: data.cast_mut().cast(), NumberOfBytes: size };
    unsafe { PrefetchVirtualMemory(GetCurrentProcess(), 1, &range, 0) };
}
