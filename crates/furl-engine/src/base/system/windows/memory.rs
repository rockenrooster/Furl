//! Memory from Windows.
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER,
    PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::{s, w};

type Allocate = unsafe extern "system" fn(HANDLE, *const c_void, usize, u32, u32, *mut c_void, u32) -> *mut c_void;

/// A block of so many bytes, a multiple of 64 KB, with zeros in it. Large ones consist of allocations of `slice` bytes side by side, each
/// of which is given back by itself: then the second number is `slice`, else 0. Null if there is no memory.
pub fn big_block(bytes: usize, slice: usize) -> (*mut u8, usize) {
    // came with Windows 10 1803
    static ALLOCATE: OnceLock<Option<Allocate>> = OnceLock::new();
    let allocate = *ALLOCATE.get_or_init(|| unsafe {
        let library = GetModuleHandleW(w!("kernelbase.dll"));
        GetProcAddress(library, s!("VirtualAlloc2"))
            .map(|f| core::mem::transmute::<unsafe extern "system" fn() -> isize, Allocate>(f))
    });
    const WAY: u32 = MEM_RESERVE | MEM_COMMIT;
    // Pages of 64 KB if the system has them: touched for the first time, they cost half as much as sixteen small
    // ones.
    const PAGES_64K: u32 = 0x2040_0000;
    unsafe {
        let Some(allocate) = allocate else {
            return (VirtualAlloc(null(), bytes, WAY, PAGE_READWRITE).cast(), 0);
        };
        let one = |at: *const u8, size: usize, way: u32| -> *mut u8 {
            let p = allocate(null_mut(), at.cast(), size, way | PAGES_64K, PAGE_READWRITE, null_mut(), 0);
            if !p.is_null() {
                return p.cast();
            }
            allocate(null_mut(), at.cast(), size, way, PAGE_READWRITE, null_mut(), 0).cast()
        };
        if bytes >= 2 * slice {
            let place = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
            let base: *mut u8 = allocate(null_mut(), null(), bytes, place, PAGE_NOACCESS, null_mut(), 0).cast();
            let mut at = 0;
            while !base.is_null() && at < bytes {
                let last = bytes - at <= slice;
                let apart =
                    last || VirtualFree(base.add(at).cast(), slice, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) != 0;
                if apart && !one(base.add(at), slice.min(bytes - at), WAY | MEM_REPLACE_PLACEHOLDER).is_null() {
                    at += slice;
                    continue;
                }
                if apart && !last {
                    VirtualFree(base.add(at + slice).cast(), 0, MEM_RELEASE);
                }
                VirtualFree(base.add(at).cast(), 0, MEM_RELEASE);
                while at != 0 {
                    at -= slice;
                    VirtualFree(base.add(at).cast(), 0, MEM_RELEASE);
                }
                break;
            }
            if !base.is_null() && at >= bytes {
                return (base, slice);
            }
        }
        let mut p = one(null(), bytes, WAY);
        if p.is_null() {
            p = VirtualAlloc(null(), bytes, WAY, PAGE_READWRITE).cast();
        }
        (p, 0)
    }
}
/// Address space alone. `commit()` puts memory there. Null if there is none.
pub fn reserve(bytes: usize) -> *mut u8 {
    unsafe { VirtualAlloc(null(), bytes, MEM_RESERVE, PAGE_NOACCESS).cast() }
}
/// False if there is no memory.
///
/// # Safety
/// The stretch lies in what `reserve()` has given, and begins and ends with a page.
pub unsafe fn commit(at: *mut u8, bytes: usize) -> bool {
    !VirtualAlloc(at.cast(), bytes, MEM_COMMIT, PAGE_READWRITE).is_null()
}
/// Takes the memory away again and leaves the address space reserved.
///
/// # Safety
/// `commit()` has put it there, and nobody uses it any more.
#[cfg(feature = "testing")]
pub unsafe fn withdraw(at: *mut u8, bytes: usize) {
    VirtualFree(at.cast(), bytes, windows_sys::Win32::System::Memory::MEM_DECOMMIT);
}
/// # Safety
/// A whole allocation: a block or one of its slices, or what `reserve()` has given. Nobody uses it any more.
pub unsafe fn give_back(at: *mut u8, _bytes: usize) {
    VirtualFree(at.cast(), 0, MEM_RELEASE);
}

/// Of the whole PC: what programs can still have before the system has to put something out to the disk.
pub fn available() -> u64 {
    status().ullAvailPhys
}
/// What programs can still ask for before the system refuses, on the disk as well.
pub fn left_to_ask_for() -> u64 {
    status().ullAvailPageFile
}
/// All zero if the system does not say.
fn status() -> MEMORYSTATUSEX {
    let mut s = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut s) } != 0 { s } else { Default::default() }
}
