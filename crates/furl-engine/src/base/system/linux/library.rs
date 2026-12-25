//! Libraries (shared objects) that are only loaded when somebody needs them.
use core::ffi::{CStr, c_void};
use core::ptr::null;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use libc::{CODESET, LC_CTYPE, RTLD_LOCAL, RTLD_NOW, dlopen, dlsym, free, malloc, nl_langinfo, setlocale};

/// A library that stays loaded.
#[derive(Clone, Copy)]
pub struct Library(*mut c_void);
unsafe impl Send for Library {}
unsafe impl Sync for Library {}
impl Library {
    /// One that the system knows by its name.
    pub fn of_system(name: &str) -> Option<Self> {
        Self::at(Path::new(name))
    }
    /// One that lies somewhere.
    pub fn at(path: &Path) -> Option<Self> {
        let name = CString::new(path.as_os_str().as_bytes()).ok()?;
        let library = unsafe { dlopen(name.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        (!library.is_null()).then_some(Self(library))
    }
    /// A function of it.
    ///
    /// # Safety
    /// F is a pointer to a function of that kind.
    pub unsafe fn find<F: Copy>(&self, name: &CStr) -> Option<F> {
        const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
        let f = dlsym(self.0, name.as_ptr());
        (!f.is_null()).then(|| core::mem::transmute_copy::<_, F>(&f))
    }
}

/// The library for archives of other kinds.
pub fn libarchive() -> Option<Library> {
    // It takes names as the C library has them at the moment, and until somebody says something else that is ASCII.
    unsafe {
        let is_utf8 = || CStr::from_ptr(nl_langinfo(CODESET)).to_bytes() == b"UTF-8";
        for locale in [c"", c"C.UTF-8", c"en_US.UTF-8"] {
            if !setlocale(LC_CTYPE, locale.as_ptr()).is_null() && is_utf8() {
                break;
            }
        }
    }
    Library::of_system("libarchive.so.13")
}
pub const NO_LIBARCHIVE: &str = "Archives of this kind need the library libarchive.so.13, which is not installed.";
/// The library of 7-Zip, where distributions put it. Up to version 22 its objects have two functions more than those for Windows (destructors), and
/// it does not say so: these versions are left alone.
pub fn library_of_7zip() -> Option<Library> {
    let places = ["/usr/lib/7zip", "/usr/libexec/7zip", "/usr/lib64/7zip", "/usr/local/lib/7zip"].map(PathBuf::from);
    let own = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf()));
    own.into_iter().chain(places).find_map(|folder| {
        let library = Library::at(&folder.join("7z.so"))?;
        type Tell = unsafe extern "C" fn(u32, *mut [u64; 2]) -> i32;
        let tell = unsafe { library.find::<Tell>(c"GetModuleProp") }?;
        const KIND_OF_INTERFACE: u32 = 0;
        const A_NUMBER: u16 = 19;
        let mut value = [0; 2];
        let good = unsafe { tell(KIND_OF_INTERFACE, &mut value) } == 0 && value[0] as u16 == A_NUMBER;
        (good && value[1] as u32 == 0).then_some(library)
    })
}
/// How much a value of 7-Zip can hold (PROPVARIANT), in units of 8 bytes.
pub const WORDS_OF_VALUE: usize = 1;

/// How libarchive has the mode of a file.
pub type Mode = u32;
/// Letters as the libraries of this system write them: characters for libarchive. 7-Zip has the same units as on Windows, two for what is beyond
/// U+FFFF, but in 32 bits each.
pub type Wide = u32;
/// For libarchive, with a zero at the end.
pub fn to_wide(s: &str) -> Vec<Wide> {
    s.chars().map(u32::from).chain([0]).collect()
}
/// From both of them.
pub fn from_wide(s: &[Wide]) -> String {
    let mut units = Vec::with_capacity(s.len());
    for c in s {
        match u16::try_from(*c) {
            Ok(unit) => units.push(unit),
            Err(_) => units.extend(char::from_u32(*c).unwrap_or('\u{fffd}').encode_utf16(&mut [0; 2]).iter()),
        }
    }
    String::from_utf16_lossy(&units)
}

/// Texts that own their memory, which 7-Zip hands around (BSTR). In front of the letters stands how many bytes they are.
#[derive(Clone, Copy)]
pub struct OwnedTexts;
impl OwnedTexts {
    pub fn get() -> Option<Self> {
        Some(Self)
    }
    /// Null if there is no memory.
    pub fn make(&self, s: &str) -> *const Wide {
        let wide: Vec<Wide> = s.encode_utf16().map(u32::from).chain([0]).collect();
        unsafe {
            let p = malloc(4 + size_of_val(&wide[..])).cast::<u32>();
            if p.is_null() {
                return null();
            }
            p.write(size_of_val(&wide[1..]) as u32);
            core::ptr::copy_nonoverlapping(wide.as_ptr(), p.add(1), wide.len());
            p.add(1)
        }
    }
    /// # Safety
    /// It is one of these texts.
    pub unsafe fn read(&self, text: *const Wide) -> String {
        from_wide(core::slice::from_raw_parts(text, *text.sub(1) as usize / 4))
    }
    /// # Safety
    /// It is one of these texts, and nobody uses it any more. Null is fine.
    pub unsafe fn free(&self, text: *const Wide) {
        if !text.is_null() {
            free(text.sub(1).cast_mut().cast());
        }
    }
}
