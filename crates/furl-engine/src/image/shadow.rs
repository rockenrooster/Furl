//! A shadow copy of a volume: what was on it at one moment, although everybody goes on writing to it. Windows makes one for programs with
//! administrator rights, and takes it away again when they let go of it or end, however that may happen.
//!
//! `tools/image-test.ps1` tries it on a volume of a virtual disk that is in use, with administrator rights; the other tests have the whole conversation with a
//! stand-in, and see how Windows refuses it without these rights. It follows vsbackup.h of the Windows SDK 10.0.26100, from which the numbers of the functions come
//! (Microsoft's compiler, asked where calls through this interface go, says the same), and Microsoft's own sample (vshadow) with "-nw": no program is asked to write
//! down first what it has in memory, so files are as they would be after a power failure, but with all that was written.
use core::ffi::c_void;
use core::ptr::null_mut;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::core::{GUID, HRESULT, w};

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
                let name: Vec<u16> = volume.encode_utf16().chain([0]).collect();
                let id = backup.copy(&name)?;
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
    pub fn device(&self) -> &Path {
        &self.device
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

    /// Something that has the same table of functions as Windows' own object, and writes down who calls it. One of its functions fails.
    mod stand_in {
        use super::super::*;
        use std::cell::{Cell, RefCell};

        thread_local! {
            pub static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
            pub static FAILS: Cell<&'static str> = const { Cell::new("") };
        }
        fn call(name: &'static str, with: String) -> HRESULT {
            CALLS.with_borrow_mut(|c| c.push(format!("{name}{with}")));
            if FAILS.get() == name { NO_ROOM } else { 0 }
        }
        const COPY: GUID = GUID { data1: 7, data2: 8, data3: 9, data4: [1; 8] };
        const NAME: &[u16] = &[b'\\' as u16, b'?' as u16, b'5' as u16, 0];

        unsafe extern "system" fn begin(_: This, document: *const u16) -> HRESULT {
            call("begin", format!(" {}", document.is_null()))
        }
        unsafe extern "system" fn context(_: This, what: i32) -> HRESULT {
            call("context", format!(" {what}"))
        }
        unsafe extern "system" fn state(_: This, a: u8, b: u8, kind: i32, c: u8) -> HRESULT {
            call("state", format!(" {a} {b} {kind} {c}"))
        }
        unsafe extern "system" fn set(_: This, id: *mut GUID) -> HRESULT {
            *id = GUID { data1: 1, ..NOBODY };
            call("set", String::new())
        }
        unsafe extern "system" fn volume(_: This, name: *const u16, by: GUID, id: *mut GUID) -> HRESULT {
            *id = COPY;
            let name: Vec<u16> = (0..).map(|i| *name.add(i)).take_while(|c| *c != 0).collect();
            call("volume", format!(" {} {}", String::from_utf16_lossy(&name), by.data1))
        }
        unsafe extern "system" fn make(_: This, going: *mut *mut *const *const c_void) -> HRESULT {
            static OBJECT: Table = Table::new(&[(2, let_go as *const c_void), (4, wait as _), (5, ask as _)]);
            *going = OBJECT.object();
            call("make", String::new())
        }
        unsafe extern "system" fn wait(_: This, time: u32) -> HRESULT {
            call("wait", format!(" {}", time == u32::MAX))
        }
        unsafe extern "system" fn ask(_: This, result: *mut HRESULT, _: *mut i32) -> HRESULT {
            *result = if FAILS.get() == "result" { NOT_SUPPORTED[0] } else { FINISHED };
            call("ask", String::new())
        }
        unsafe extern "system" fn properties(_: This, id: GUID, p: *mut Properties) -> HRESULT {
            (*p).device = NAME.as_ptr();
            call("properties", format!(" {}", id.data1))
        }
        unsafe extern "system" fn let_go(_: This) -> u32 {
            call("let go", String::new());
            0
        }
        unsafe extern "system" fn wrong(_: This) -> HRESULT {
            call("a function that nobody should call", String::new());
            NOT_SUPPORTED[0]
        }
        struct Table(std::sync::OnceLock<(Box<[usize]>, Box<[usize; 1]>)>, &'static [(usize, *const c_void)]);
        unsafe impl Sync for Table {}
        impl Table {
            const fn new(all: &'static [(usize, *const c_void)]) -> Self {
                Self(std::sync::OnceLock::new(), all)
            }
            fn object(&self) -> *mut *const *const c_void {
                let (_, object) = self.0.get_or_init(|| {
                    let mut table = vec![wrong as *const c_void as usize; 51].into_boxed_slice();
                    self.1.iter().for_each(|(i, f)| table[*i] = *f as usize);
                    let object = Box::new([table.as_ptr() as usize]);
                    (table, object)
                });
                object.as_ptr().cast_mut().cast()
            }
        }
        unsafe extern "system" fn create(object: *mut *mut *const *const c_void) -> HRESULT {
            static OBJECT: Table = Table::new(&[
                (2, let_go as *const c_void),
                (5, begin as _),
                (6, state as _),
                (35, context as _),
                (36, set as _),
                (37, volume as _),
                (38, make as _),
                (42, properties as _),
            ]);
            *object = OBJECT.object();
            call("create", String::new())
        }
        unsafe extern "system" fn free(_: *mut Properties) {
            call("free", String::new());
        }
        unsafe extern "system" fn initialize(_: *const c_void, how: u32) -> HRESULT {
            call("initialize", format!(" {how}"))
        }
        unsafe extern "system" fn security(
            _: *const c_void, n: i32, _: *const c_void, _: *const c_void, a: u32, b: u32, _: *const c_void, c: u32,
            _: *const c_void,
        ) -> HRESULT {
            call("security", format!(" {n} {a} {b} {c}"))
        }
        unsafe extern "system" fn uninitialize() {
            call("uninitialize", String::new());
        }
        pub fn functions() -> Functions {
            Functions { initialize, initialize_security: security, uninitialize, create, free }
        }
    }

    #[test]
    fn the_whole_conversation() {
        use std::cell::RefCell;
        let run = |fails: &'static str| {
            stand_in::FAILS.set(fails);
            stand_in::CALLS.take();
            let told = RefCell::new(None);
            let tell = |r| *told.borrow_mut() = Some(r);
            // the copy is there until nobody needs it any more
            let needs = || stand_in::CALLS.with_borrow_mut(|c| c.push("reading".into()));
            stand_in::functions().run("X:\\", &tell, &needs);
            (told.into_inner().expect("an answer"), stand_in::CALLS.take())
        };
        let (device, calls) = run("");
        assert_eq!(device, Ok(PathBuf::from("\\?5")));
        let all = [
            "initialize 0",
            "security -1 6 2 64",
            "create",
            "begin true",
            "context 16",
            "state 1 1 1 0",
            "set",
            "volume X:\\ 0",
            "make",
            "wait true",
            "ask",
            "let go",
            "properties 7",
            "free",
            "reading",
            "let go",
            "uninitialize",
        ];
        assert_eq!(calls, all);
        // Whatever fails, nobody reads, and everything is let go of that was there.
        for fails in ["begin", "context", "state", "set", "volume", "make", "wait", "ask", "result", "properties"] {
            let (device, calls) = run(fails);
            let code = if fails == "result" { NOT_SUPPORTED[0] } else { NO_ROOM };
            assert_eq!(device, Err(code), "{fails}");
            let count = |name: &str| calls.iter().filter(|c| *c == name).count();
            let going = matches!(fails, "wait" | "ask" | "result" | "properties");
            assert_eq!((count("reading"), count("let go")), (0, 1 + usize::from(going)), "{fails}: {calls:?}");
            assert_eq!(calls.last().unwrap(), "uninitialize", "{fails}");
        }
        assert_eq!(run("initialize"), (Err(NO_ROOM), vec!["initialize 0".to_string()]));
    }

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
