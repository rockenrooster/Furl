//! A shadow copy of a volume: what was on it at one moment, although everybody goes on writing to it. Windows makes one for programs with
//! administrator rights, and takes it away again when they let go of it or end, however that may happen.
//!
//! NOBODY HAS TRIED THIS SO FAR except for the way it is refused without these rights. It follows vsbackup.h of the Windows SDK 10.0.26100, from which
//! the numbers of the functions come (Microsoft's compiler, asked where calls through this interface go, says the same), and Microsoft's own sample (vshadow) with "-nw": no program is asked to write down first what it has in
//! memory, so files are as they would be after a power failure, but with all that was written.
use core::ffi::c_void;
use core::ptr::null_mut;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::core::{GUID, HRESULT, w};

use super::device::Device;
use crate::archive::io::wide;
use crate::base::{Fault, Res};
use crate::{Errc, Error};

const NOBODY: GUID = GUID { data1: 0, data2: 0, data3: 0, data4: [0; 8] };
/// What a copy is for: to be read once by this program, without asking others.
const FOR_BACKUP_WITHOUT_WRITERS: i32 = 0x10;
const FULL_BACKUP: i32 = 1;
const ALL_THREADS: u32 = 0;

const ACCESS_DENIED: HRESULT = 0x8007_0005_u32 as i32;
const FINISHED: HRESULT = 0x0004_230A;
const NOT_SUPPORTED: [HRESULT; 2] = [0x8004_230C_u32 as i32, 0x8004_230E_u32 as i32];
const BUSY: HRESULT = 0x8004_2316_u32 as i32;
const NO_ROOM: HRESULT = 0x8004_231F_u32 as i32;

/// VSS_SNAPSHOT_PROP
#[repr(C)]
struct Properties {
    id: GUID,
    set: GUID,
    count: i32,
    device: *const u16,
    volume: *const u16,
    from: *const u16,
    service: *const u16,
    exposed_name: *const u16,
    exposed_path: *const u16,
    provider: GUID,
    attributes: i32,
    created: i64,
    status: i32,
}

/// An object of Windows with a table of functions, whose places in there are fixed for ever.
struct Object(*mut *const *const c_void);
impl Object {
    /// The first three belong to every object: ask for another interface, hold it, let go of it.
    const LET_GO: usize = 2;
    /// # Safety
    /// `F` has to be the type of the function at this place.
    unsafe fn function<F: Copy>(&self, place: usize) -> F {
        const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
        (*self.0).add(place).cast::<F>().read()
    }
    fn raw(&self) -> *mut c_void {
        self.0.cast()
    }
}
impl Drop for Object {
    fn drop(&mut self) {
        unsafe { self.function::<unsafe extern "system" fn(*mut c_void) -> u32>(Self::LET_GO)(self.raw()) };
    }
}

fn check(r: HRESULT) -> core::result::Result<(), HRESULT> {
    if r < 0 { Err(r) } else { Ok(()) }
}
type This = *mut c_void;
/// The functions of IVssBackupComponents that are needed, by their places in vsbackup.h.
struct Backup(Object);
impl Backup {
    unsafe fn begin(&self) -> core::result::Result<(), HRESULT> {
        let f: unsafe extern "system" fn(This, *const u16) -> HRESULT = self.0.function(5); // InitializeForBackup
        check(f(self.0.raw(), null_mut()))?;
        let f: unsafe extern "system" fn(This, i32) -> HRESULT = self.0.function(35); // SetContext
        check(f(self.0.raw(), FOR_BACKUP_WITHOUT_WRITERS))?;
        let f: unsafe extern "system" fn(This, u8, u8, i32, u8) -> HRESULT = self.0.function(6); // SetBackupState
        check(f(self.0.raw(), 1, 1, FULL_BACKUP, 0))
    }
    /// Returns the name of the copy.
    unsafe fn copy(&self, volume: &[u16]) -> core::result::Result<GUID, HRESULT> {
        let (mut set, mut id) = (NOBODY, NOBODY);
        let f: unsafe extern "system" fn(This, *mut GUID) -> HRESULT = self.0.function(36); // StartSnapshotSet
        check(f(self.0.raw(), &mut set))?;
        let f: unsafe extern "system" fn(This, *const u16, GUID, *mut GUID) -> HRESULT = self.0.function(37); // AddToSnapshotSet
        check(f(self.0.raw(), volume.as_ptr(), NOBODY, &mut id))?;
        let mut going: *mut *const *const c_void = null_mut();
        let f: unsafe extern "system" fn(This, *mut *mut *const *const c_void) -> HRESULT = self.0.function(38); // DoSnapshotSet
        check(f(self.0.raw(), &mut going))?;
        // IVssAsync: Cancel, Wait, QueryStatus
        let going = Object(going);
        let f: unsafe extern "system" fn(This, u32) -> HRESULT = going.function(4);
        check(f(going.raw(), u32::MAX))?;
        let mut result = 0;
        let f: unsafe extern "system" fn(This, *mut HRESULT, *mut i32) -> HRESULT = going.function(5);
        check(f(going.raw(), &mut result, null_mut()))?;
        check(result)?;
        if result == FINISHED { Ok(id) } else { Err(result) }
    }
    /// Where the copy can be read.
    unsafe fn device(&self, id: GUID, free: Free) -> core::result::Result<PathBuf, HRESULT> {
        let mut p: Properties = core::mem::zeroed();
        let f: unsafe extern "system" fn(This, GUID, *mut Properties) -> HRESULT = self.0.function(42); // GetSnapshotProperties
        check(f(self.0.raw(), id, &mut p))?;
        let mut length = 0;
        while !p.device.is_null() && *p.device.add(length) != 0 {
            length += 1;
        }
        let name = if length == 0 { &[] } else { core::slice::from_raw_parts(p.device, length) };
        let name = String::from_utf16_lossy(name);
        free(&mut p);
        Ok(name.into())
    }
}
type Free = unsafe extern "system" fn(*mut Properties);
type Create = unsafe extern "system" fn(*mut *mut *const *const c_void) -> HRESULT;
type Initialize = unsafe extern "system" fn(*const c_void, u32) -> HRESULT;
type InitializeSecurity = unsafe extern "system" fn(
    *const c_void,
    i32,
    *const c_void,
    *const c_void,
    u32,
    u32,
    *const c_void,
    u32,
    *const c_void,
) -> HRESULT;
type Uninitialize = unsafe extern "system" fn();

/// Always from the system folder, and only when somebody needs them.
struct Functions {
    initialize: Initialize,
    initialize_security: InitializeSecurity,
    uninitialize: Uninitialize,
    create: Create,
    free: Free,
}
impl Functions {
    fn load() -> Option<Self> {
        unsafe {
            let com = LoadLibraryExW(w!("ole32.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            let shadows = LoadLibraryExW(w!("vssapi.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if com.is_null() || shadows.is_null() {
                return None;
            }
            type Any = unsafe extern "system" fn() -> isize;
            Some(Self {
                initialize: core::mem::transmute::<Any, Initialize>(GetProcAddress(
                    com,
                    c"CoInitializeEx".as_ptr().cast(),
                )?),
                initialize_security: core::mem::transmute::<Any, InitializeSecurity>(GetProcAddress(
                    com,
                    c"CoInitializeSecurity".as_ptr().cast(),
                )?),
                uninitialize: core::mem::transmute::<Any, Uninitialize>(GetProcAddress(
                    com,
                    c"CoUninitialize".as_ptr().cast(),
                )?),
                create: core::mem::transmute::<Any, Create>(GetProcAddress(
                    shadows,
                    c"CreateVssBackupComponentsInternal".as_ptr().cast(),
                )?),
                free: core::mem::transmute::<Any, Free>(GetProcAddress(
                    shadows,
                    c"VssFreeSnapshotPropertiesInternal".as_ptr().cast(),
                )?),
            })
        }
    }
    /// Makes a copy, tells where it is, and keeps it until nobody `needs` it any more.
    fn run(&self, volume: &str, tell: &dyn Fn(core::result::Result<PathBuf, HRESULT>), needs: &dyn Fn()) {
        unsafe {
            if let Err(e) = check((self.initialize)(null_mut(), ALL_THREADS)) {
                return tell(Err(e));
            }
            // Others may have said something else before, in the app for example. Then that counts.
            const PRIVACY: u32 = 6;
            const IDENTIFY: u32 = 2;
            const DYNAMIC_CLOAKING: u32 = 0x40;
            let none = null_mut();
            (self.initialize_security)(none, -1, none, none, PRIVACY, IDENTIFY, none, DYNAMIC_CLOAKING, none);
            let make = || {
                let mut backup = null_mut();
                check((self.create)(&mut backup))?;
                let backup = Backup(Object(backup));
                backup.begin()?;
                let id = backup.copy(&wide(volume))?;
                let device = backup.device(id, self.free)?;
                Ok((backup, device))
            };
            match make() {
                Ok((backup, device)) => {
                    tell(Ok(device));
                    needs();
                    drop(backup); // and with it the copy
                }
                Err(e) => tell(Err(e)),
            }
            (self.uninitialize)();
        }
    }
}

/// It goes with this.
pub struct Shadow {
    device: PathBuf,
    done: Option<Sender<()>>,
    /// Everything that Windows wants to hear about it comes from there.
    thread: Option<JoinHandle<()>>,
}
impl Shadow {
    /// `volume`: "C:\"; `drive`: what messages call it.
    pub fn of(volume: &str, drive: &Path) -> Res<Self> {
        let failed = |code: HRESULT| -> Fault {
            let what = match code {
                ACCESS_DENIED => "Making an image of a drive takes administrator rights.",
                BUSY => "Another program is making a shadow copy at the moment. Try again in a minute.",
                NO_ROOM => "There is not enough room on the drive for a shadow copy.",
                c if NOT_SUPPORTED.contains(&c) => "Windows cannot make shadow copies of this drive.",
                _ => "Windows could not make a shadow copy of this drive.",
            };
            let kind = match code {
                ACCESS_DENIED | BUSY => Errc::AccessDenied,
                NO_ROOM => Errc::DiskFull,
                _ => Errc::Unsupported,
            };
            Error { os_code: code as u32, ..Error::new(kind, what, drive) }.into()
        };
        let functions = Functions::load().ok_or_else(|| failed(NOT_SUPPORTED[0]))?;
        let ((tell, hear), (done, needs)) = (channel(), channel::<()>());
        let volume = volume.to_string();
        let run = move || {
            let tell = |r| _ = tell.send(r);
            functions.run(&volume, &tell, &|| _ = needs.recv());
        };
        let thread = std::thread::Builder::new().name("furl shadow copy".into()).spawn(run);
        let thread = thread.map_err(|_| Fault::from(Error::from(Errc::OutOfMemory)))?;
        let device = hear.recv().unwrap_or(Err(NOT_SUPPORTED[0])).map_err(failed)?;
        Ok(Self { device, done: Some(done), thread: Some(thread) })
    }
    pub fn open(&self, drive: &Path) -> Res<Device> {
        Device::open(&self.device, drive)
    }
}
impl Drop for Shadow {
    fn drop(&mut self) {
        self.done = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Whether this program may ask for shadow copies at all.
#[cfg(test)]
fn is_allowed() -> crate::Result<bool> {
    let functions = Functions::load().ok_or(Errc::Unsupported)?;
    let ask = move || unsafe {
        (functions.initialize)(null_mut(), ALL_THREADS);
        let mut backup = null_mut();
        let r = (functions.create)(&mut backup);
        let made = check(r).map(|()| drop(Object(backup)));
        (functions.uninitialize)();
        made.is_ok()
    };
    std::thread::spawn(ask).join().map_err(|_| Errc::Io.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_rights() {
        use core::mem::offset_of;
        // as Microsoft's compiler lays it out
        let places = [
            offset_of!(Properties, device),
            offset_of!(Properties, provider),
            offset_of!(Properties, attributes),
            offset_of!(Properties, created),
            offset_of!(Properties, status),
            size_of::<Properties>(),
        ];
        assert_eq!(places, [40, 88, 104, 112, 120, 128]);
        // Tests do not touch real drives. Without the rights there is an answer before Windows looks at the name of one.
        if is_allowed() == Ok(false) {
            let e = Shadow::of("?:\\", Path::new("?:")).err().expect("no copy");
            assert!(matches!(e, Fault::Error(e) if e.code == Errc::AccessDenied), "it says why");
        }
    }
}
