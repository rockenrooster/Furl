//! libarchive, the library for archives of other kinds: Windows has had it since 2018, and hardly any Linux is without it. Nothing of it is
//! linked: it is loaded when somebody needs it.
use core::ffi::{CStr, c_char, c_int, c_long, c_ulong, c_void};
use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::base::system::{self, Mode, Wide, from_wide};
use crate::{Errc, Error, Result};

/// libarchive's own types.
#[repr(C)]
pub struct Handle([u8; 0]);
#[repr(C)]
pub struct EntryHandle([u8; 0]);

// Its return values.
pub const END: c_int = 1;
pub const OK: c_int = 0;
pub const RETRY: c_int = -10;
pub const WARN: c_int = -20;
pub const FATAL: c_int = -30;
// Kinds of entries.
pub use crate::archive::attributes::{A_FILE as FILE, A_FOLDER as FOLDER, A_LINK as LINK, KIND_MASK};

pub type ReadCallback = unsafe extern "C" fn(*mut Handle, *mut c_void, *mut *const c_void) -> i64;
pub type SeekCallback = unsafe extern "C" fn(*mut Handle, *mut c_void, i64, c_int) -> i64;
pub type SkipCallback = unsafe extern "C" fn(*mut Handle, *mut c_void, i64) -> i64;
pub type WriteCallback = unsafe extern "C" fn(*mut Handle, *mut c_void, *const c_void, usize) -> i64;
pub type OpenCallback = unsafe extern "C" fn(*mut Handle, *mut c_void) -> c_int;
/// Adds a format or a filter.
pub type Support = unsafe extern "C" fn(*mut Handle) -> c_int;

macro_rules! libarchive {
    (support $($support:ident)* ; $($name:ident($($arg:ty),*) $(-> $result:ty)?;)*) => {
        pub struct Library {
            // Older versions know fewer kinds, which is no reason to do without the others.
            $(pub $support: Option<Support>,)*
            $(pub $name: unsafe extern "C" fn($($arg),*) $(-> $result)?,)*
        }
        impl Library {
            unsafe fn load() -> Option<Self> {
                let library = system::libarchive()?;
                let name = |s: &'static str| CStr::from_bytes_with_nul(s.as_bytes()).unwrap();
                let mut library = Self {
                    $($support: library.find(name(concat!("archive_", stringify!($support), "\0"))),)*
                    $($name: library.find(name(concat!("archive_", stringify!($name), "\0")))?,)*
                };
                library.leave_out_what_it_cannot();
                Some(library)
            }
        }
    };
}
type A = *mut Handle;
type E = *mut EntryHandle;
libarchive! {
    support
    read_support_filter_gzip read_support_filter_bzip2 read_support_filter_compress read_support_filter_lzma
    read_support_filter_xz read_support_filter_lzip read_support_filter_zstd
    read_support_filter_rpm
    read_support_format_ar read_support_format_cab read_support_format_cpio read_support_format_empty
    read_support_format_iso9660 read_support_format_lha read_support_format_rar read_support_format_rar5
    read_support_format_raw read_support_format_tar read_support_format_warc read_support_format_xar
    read_support_format_zip read_support_format_zip_streamable read_support_format_7zip
    write_add_filter_gzip write_add_filter_bzip2 write_add_filter_xz write_add_filter_zstd;
    version_number() -> c_int;
    read_new() -> A;
    read_free(A) -> c_int;
    read_set_options(A, *const c_char) -> c_int;
    read_set_read_callback(A, ReadCallback) -> c_int;
    read_set_seek_callback(A, SeekCallback) -> c_int;
    read_set_skip_callback(A, SkipCallback) -> c_int;
    read_set_callback_data(A, *mut c_void) -> c_int;
    read_open1(A) -> c_int;
    read_add_passphrase(A, *const c_char) -> c_int;
    read_next_header(A, *mut E) -> c_int;
    read_data_block(A, *mut *const c_void, *mut usize, *mut i64) -> c_int;
    read_header_position(A) -> i64;
    format(A) -> c_int;
    filter_count(A) -> c_int;
    filter_code(A, c_int) -> c_int;
    filter_bytes(A, c_int) -> i64;
    error_string(A) -> *const c_char;
    entry_pathname(E) -> *const c_char;
    entry_pathname_w(E) -> *const Wide;
    entry_hardlink(E) -> *const c_char;
    entry_hardlink_w(E) -> *const Wide;
    entry_symlink(E) -> *const c_char;
    entry_filetype(E) -> Mode;
    entry_mode(E) -> Mode;
    entry_size(E) -> i64;
    entry_size_is_set(E) -> c_int;
    entry_mtime(E) -> i64;
    entry_mtime_nsec(E) -> c_long;
    entry_mtime_is_set(E) -> c_int;
    entry_fflags(E, *mut c_ulong, *mut c_ulong);
    entry_is_data_encrypted(E) -> c_int;
    write_new() -> A;
    write_free(A) -> c_int;
    write_set_format_zip(A) -> c_int;
    write_set_format_pax_restricted(A) -> c_int;
    write_set_format_raw(A) -> c_int;
    write_set_options(A, *const c_char) -> c_int;
    write_set_passphrase(A, *const c_char) -> c_int;
    write_set_bytes_per_block(A, c_int) -> c_int;
    write_set_bytes_in_last_block(A, c_int) -> c_int;
    write_open(A, *mut c_void, Option<OpenCallback>, WriteCallback, Option<OpenCallback>) -> c_int;
    write_header(A, E) -> c_int;
    write_data(A, *const c_void, usize) -> i64;
    write_finish_entry(A) -> c_int;
    write_close(A) -> c_int;
    write_fail(A) -> c_int;
    entry_new() -> E;
    entry_free(E);
    entry_copy_pathname_w(E, *const Wide);
    entry_copy_symlink_w(E, *const Wide);
    entry_set_size(E, i64);
    entry_set_filetype(E, u32);
    entry_set_perm(E, Mode);
    entry_set_mtime(E, i64, c_long);
    entry_set_fflags(E, c_ulong, c_ulong);
}

static OLD: AtomicBool = AtomicBool::new(false);
/// For tests, before anything else: the library can do no more than that of Windows 10, which unpacks and packs nothing but GZIP.
pub fn pretend_old() {
    OLD.store(true, Ordering::Relaxed);
}

/// For tests: 3_007_002 is 3.7.2. 0 if there is none.
pub fn library_version() -> i32 {
    Library::get().map_or(0, |lib| unsafe { (lib.version_number)() })
}

impl Library {
    /// Every build has a function for every filter. Those that were made without one of them say so when it is called, or start a program
    /// of that name, "xz" or "bzip2", wherever Windows finds one, in the current folder as well. Neither is of any use here.
    unsafe fn leave_out_what_it_cannot(&mut self) {
        let old = OLD.load(Ordering::Relaxed);
        let packing =
            [&mut self.write_add_filter_bzip2, &mut self.write_add_filter_xz, &mut self.write_add_filter_zstd];
        for filter in packing {
            let a = (self.write_new)();
            *filter = filter.filter(|add| !old && !a.is_null() && add(a) == OK);
            (self.write_free)(a);
        }
        let unpacking = [
            &mut self.read_support_filter_bzip2,
            &mut self.read_support_filter_lzma,
            &mut self.read_support_filter_xz,
            &mut self.read_support_filter_lzip,
            &mut self.read_support_filter_zstd,
        ];
        for filter in unpacking {
            let a = (self.read_new)();
            *filter = filter.filter(|add| !old && !a.is_null() && add(a) == OK);
            (self.read_free)(a);
        }
    }
    /// An error if this system does not have it, or one that is too old.
    pub fn get() -> Result<&'static Library> {
        // tried once; the library stays loaded
        static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
        let library = LIBRARY.get_or_init(|| unsafe { Library::load() });
        library.as_ref().ok_or_else(no_support)
    }
}
pub fn no_support() -> Error {
    Error::new(Errc::Unsupported, system::NO_LIBARCHIVE, "")
}
/// What stands at a pointer that the library has returned, which may be null.
pub unsafe fn text_at<'a>(p: *const c_char) -> Option<&'a [u8]> {
    (!p.is_null()).then(|| CStr::from_ptr(p).to_bytes())
}
pub unsafe fn wide_at(p: *const Wide) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    Some(from_wide(core::slice::from_raw_parts(p, n)))
}
/// With a zero at the end.
pub fn c_string(s: &str) -> std::ffi::CString {
    std::ffi::CString::new(s.replace('\0', "")).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows 10 nearly all of them would.
    #[test]
    fn it_never_starts_other_programs() {
        let Ok(lib) = Library::get() else { return println!("there is no libarchive here") };
        let unpacking = [
            ("gzip", lib.read_support_filter_gzip),
            ("bzip2", lib.read_support_filter_bzip2),
            ("compress", lib.read_support_filter_compress),
            ("lzma", lib.read_support_filter_lzma),
            ("xz", lib.read_support_filter_xz),
            ("lzip", lib.read_support_filter_lzip),
            ("zstd", lib.read_support_filter_zstd),
            ("rpm", lib.read_support_filter_rpm),
        ];
        let packing = [
            ("gzip", lib.write_add_filter_gzip),
            ("bzip2", lib.write_add_filter_bzip2),
            ("xz", lib.write_add_filter_xz),
            ("zstd", lib.write_add_filter_zstd),
        ];
        unsafe {
            let (from, to) = ((lib.read_new)(), (lib.write_new)());
            for (name, add) in unpacking {
                assert!(add.is_none_or(|add| add(from) == OK), "unpacking {name}");
            }
            for (name, add) in packing {
                assert!(add.is_none_or(|add| add(to) == OK), "packing {name}");
            }
            (lib.read_free)(from);
            (lib.write_free)(to);
        }
        assert!(lib.read_support_filter_gzip.is_some() && lib.write_add_filter_gzip.is_some());
    }
}
