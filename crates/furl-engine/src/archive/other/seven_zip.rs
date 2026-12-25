//! The library of 7-Zip: the one that comes with Furl, or the one that is installed on this PC. It knows more kinds of
//! archives than the one of Windows, and what that one cannot do with 7z and RAR: passwords, several volumes, rare
//! methods.
//!
//! Its interfaces look like COM but need none of it: a pointer to a table of functions comes first in every object.
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, FreeLibrary};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW};
use windows_sys::core::{GUID, s, w};

use super::Receiver;
use super::library::{FILE, FOLDER, KIND_MASK, LINK, wide_at};
use super::volumes::Volumes;
use crate::archive::io::{self, File};
use crate::base::heap;
use crate::base::pool::{attempt, lock};
use crate::base::{Fault, Res};
use crate::{Errc, Error, StopToken};

// ---- the interfaces

type Status = i32;
const S_OK: Status = 0;
const S_FALSE: Status = 1;
const E_NOINTERFACE: Status = 0x8000_4002u32 as i32;
const E_ABORT: Status = 0x8000_4004u32 as i32;
const E_OUTOFMEMORY: Status = 0x8007_000eu32 as i32;
const INVALID_FUNCTION: Status = 0x8003_0001u32 as i32;
const NEGATIVE_SEEK: Status = 0x8007_0083u32 as i32;

const fn id(data4: [u8; 8]) -> GUID {
    GUID { data1: 0x2317_0f69, data2: 0x40c1, data3: 0x278a, data4 }
}
const fn interface_id(group: u8, number: u8) -> GUID {
    id([0, 0, 0, group, 0, number, 0, 0])
}
const fn format_id(number: u8) -> GUID {
    id([0x10, 0, 0, 1, 0x10, number, 0, 0])
}
const SEQUENTIAL_IN: GUID = interface_id(3, 1);
const SEQUENTIAL_OUT: GUID = interface_id(3, 2);
const IN: GUID = interface_id(3, 3);
const ASK_PASSWORD: GUID = interface_id(5, 0x10);
const OPEN_CALLBACK: GUID = interface_id(6, 0x10);
const EXTRACT_CALLBACK: GUID = interface_id(6, 0x20);
const OTHER_VOLUMES: GUID = interface_id(6, 0x30);
const IN_ARCHIVE: GUID = interface_id(6, 0x60);
const UNKNOWN: GUID = GUID { data1: 0, data2: 0, data3: 0, data4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };

type This = *mut c_void;
type Text = *const u16; // BSTR
#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(This, *const GUID, *mut This) -> Status,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
}
#[repr(C)]
struct InTable {
    unknown: Unknown,
    read: unsafe extern "system" fn(This, *mut u8, u32, *mut u32) -> Status,
    seek: unsafe extern "system" fn(This, i64, u32, *mut u64) -> Status,
}
#[repr(C)]
struct OutTable {
    unknown: Unknown,
    write: unsafe extern "system" fn(This, *const u8, u32, *mut u32) -> Status,
}
#[repr(C)]
struct PasswordTable {
    unknown: Unknown,
    get: unsafe extern "system" fn(This, *mut Text) -> Status,
}
#[repr(C)]
struct OpenTable {
    unknown: Unknown,
    set_total: unsafe extern "system" fn(This, *const u64, *const u64) -> Status,
    set_completed: unsafe extern "system" fn(This, *const u64, *const u64) -> Status,
}
#[repr(C)]
struct VolumesTable {
    unknown: Unknown,
    property: unsafe extern "system" fn(This, u32, *mut Value) -> Status,
    stream: unsafe extern "system" fn(This, *const u16, *mut This) -> Status,
}
#[repr(C)]
struct ExtractTable {
    unknown: Unknown,
    set_total: unsafe extern "system" fn(This, u64) -> Status,
    set_completed: unsafe extern "system" fn(This, *const u64) -> Status,
    stream: unsafe extern "system" fn(This, u32, *mut This, i32) -> Status,
    prepare: unsafe extern "system" fn(This, i32) -> Status,
    set_result: unsafe extern "system" fn(This, i32) -> Status,
}
#[repr(C)]
struct ArchiveTable {
    unknown: Unknown,
    open: unsafe extern "system" fn(This, This, *const u64, This) -> Status,
    close: unsafe extern "system" fn(This) -> Status,
    count: unsafe extern "system" fn(This, *mut u32) -> Status,
    property: unsafe extern "system" fn(This, u32, u32, *mut Value) -> Status,
    extract: unsafe extern "system" fn(This, *const u32, u32, i32, This) -> Status,
    archive_property: unsafe extern "system" fn(This, u32, *mut Value) -> Status,
}
// Properties.
const PATH: u32 = 3;
const NAME: u32 = 4;
const IS_FOLDER: u32 = 6;
const SIZE: u32 = 7;
const PACKED: u32 = 8;
const ATTRIBUTES: u32 = 9;
const MODIFIED: u32 = 12;
const ENCRYPTED: u32 = 15;
const REMOVES: u32 = 21;
const COMMENT: u32 = 28;
const UNIX_MODE: u32 = 53;
const LINK_TO: u32 = 54;
const FLAWS: u32 = 71;
// What became of an item.
const DONE: i32 = 0;
const UNSUPPORTED: i32 = 1;
const UNAVAILABLE: i32 = 4;
const WRONG_PASSWORD: i32 = 9;

type CreateObject = unsafe extern "system" fn(*const GUID, *const GUID, *mut This) -> Status;

/// A reference to an object, ours or theirs.
struct Ref(This);
impl Ref {
    /// A new object of ours. The first of its tables is what the reference stands for.
    fn new<T: Object>(x: T) -> Self {
        Self(Box::into_raw(Box::new(x)).cast())
    }
    unsafe fn table<T>(&self) -> &T {
        &**self.0.cast::<*const T>()
    }
}
impl Drop for Ref {
    fn drop(&mut self) {
        unsafe { (self.table::<Unknown>().release)(self.0) };
    }
}

/// An object of ours. It begins with pointers to its tables.
trait Object: Sized {
    /// What it can be asked for, and which table has it.
    const IDS: &'static [(GUID, usize)];
    fn count(&self) -> &AtomicU32;
}
/// The object of which `this` is table number K.
unsafe fn object<'a, T, const K: usize>(this: This) -> &'a mut T {
    &mut *this.cast::<*const c_void>().sub(K).cast()
}
unsafe extern "system" fn query<T: Object, const K: usize>(this: This, id: *const GUID, out: *mut This) -> Status {
    let o = object::<T, K>(this);
    let key = |g: &GUID| (g.data1, g.data2, g.data3, g.data4);
    let wanted = key(&*id);
    let found = T::IDS.iter().find(|(id, _)| key(id) == wanted).map(|x| x.1);
    let Some(k) = found.or((wanted == key(&UNKNOWN)).then_some(0)) else {
        *out = null_mut();
        return E_NOINTERFACE;
    };
    o.count().fetch_add(1, Ordering::Relaxed);
    *out = core::ptr::from_mut(o).cast::<*const c_void>().add(k).cast();
    S_OK
}
unsafe extern "system" fn add_ref<T: Object, const K: usize>(this: This) -> u32 {
    object::<T, K>(this).count().fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "system" fn release<T: Object, const K: usize>(this: This) -> u32 {
    let o = object::<T, K>(this);
    let left = o.count().fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(o));
    }
    left
}
const fn unknown<T: Object, const K: usize>() -> Unknown {
    Unknown { query: query::<T, K>, add_ref: add_ref::<T, K>, release: release::<T, K> }
}

/// The functions for texts that own their memory. They are in a library that 7z.dll brings with it.
#[derive(Clone, Copy)]
struct Texts {
    make: unsafe extern "system" fn(*const u16, u32) -> Text,
    size: unsafe extern "system" fn(Text) -> u32,
    free: unsafe extern "system" fn(Text),
}
static TEXTS: OnceLock<Texts> = OnceLock::new();
fn make_text(s: &str) -> Text {
    let count = s.encode_utf16().count();
    let Ok(len) = u32::try_from(count) else { return null_mut() };
    let mut wide: Vec<u16> = Vec::new();
    if heap::prepared(|| wide.try_reserve_exact(count)).is_err() {
        return null_mut();
    }
    wide.extend(s.encode_utf16());
    TEXTS.get().map_or(null_mut(), |t| unsafe { (t.make)(wide.as_ptr(), len) })
}

/// PROPVARIANT, as far as it is used here.
#[repr(C)]
struct Value {
    kind: u16,
    reserved: [u16; 3],
    data: [u64; 2],
}
const TEXT: u16 = 8;
impl Value {
    const fn new() -> Self {
        Self { kind: 0, reserved: [0; 3], data: [0; 2] }
    }
    fn text(&self) -> String {
        let p = self.data[0] as Text;
        match TEXTS.get() {
            Some(t) if self.kind == TEXT && !p.is_null() => unsafe {
                String::from_utf16_lossy(core::slice::from_raw_parts(p, (t.size)(p) as usize))
            },
            _ => String::new(),
        }
    }
    fn number(&self) -> Option<u64> {
        let v = self.data[0];
        match self.kind {
            17 => Some(v & 0xff),        // VT_UI1
            18 => Some(v & 0xffff),      // VT_UI2
            19 => Some(v & 0xffff_ffff), // VT_UI4
            21 | 64 => Some(v),          // VT_UI8, VT_FILETIME
            _ => None,
        }
    }
    fn yes(&self) -> bool {
        self.kind == 11 && self.data[0] as u16 != 0 // VT_BOOL
    }
}
impl Drop for Value {
    fn drop(&mut self) {
        // nothing else that is used here owns memory
        if self.kind == TEXT
            && let Some(t) = TEXTS.get()
        {
            unsafe { (t.free)(self.data[0] as Text) };
        }
    }
}

/// What went wrong in our own code while the library was calling it.
#[derive(Default)]
struct Trouble {
    /// Of the last read.
    position: Arc<AtomicU64>,
    fault: Mutex<Option<Fault>>,
    stop: Mutex<StopToken>,
}
impl Trouble {
    fn guard(&self, f: impl FnOnce() -> Res<Status>) -> Status {
        let stopped = lock(&self.stop).stopped();
        attempt(|| if stopped { Err(Fault::Cancelled) } else { f() }).unwrap_or_else(|fault| {
            lock(&self.fault).get_or_insert(fault);
            E_ABORT
        })
    }
    fn check(&self) -> Res {
        lock(&self.fault).take().map_or(Ok(()), Err)
    }
}

// ---- our objects

#[repr(C)]
struct FileStream {
    table: *const InTable,
    count: AtomicU32,
    file: Volumes,
    at: u64,
    trouble: Arc<Trouble>,
}
impl Object for FileStream {
    const IDS: &'static [(GUID, usize)] = &[(IN, 0), (SEQUENTIAL_IN, 0)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl FileStream {
    const TABLE: &'static InTable = &InTable { unknown: unknown::<Self, 0>(), read: Self::read, seek: Self::seek };
    fn make(file: Volumes, trouble: &Arc<Trouble>) -> Ref {
        Ref::new(Self { table: Self::TABLE, count: AtomicU32::new(1), file, at: 0, trouble: trouble.clone() })
    }
    unsafe extern "system" fn read(this: This, data: *mut u8, size: u32, done: *mut u32) -> Status {
        let o = object::<Self, 0>(this);
        if !done.is_null() {
            *done = 0;
        }
        let trouble = o.trouble.clone();
        trouble.guard(|| {
            if size == 0 {
                return Ok(S_OK);
            }
            let n = o.file.read_at(o.at, core::slice::from_raw_parts_mut(data, size as usize))?;
            o.at += n as u64;
            o.trouble.position.store(o.at, Ordering::Relaxed);
            if !done.is_null() {
                *done = n as u32;
            }
            Ok(S_OK)
        })
    }
    unsafe extern "system" fn seek(this: This, offset: i64, origin: u32, position: *mut u64) -> Status {
        let o = object::<Self, 0>(this);
        let base = match origin {
            0 => 0u64,
            1 => o.at,
            2 => o.file.size(),
            _ => return INVALID_FUNCTION,
        };
        let Some(next) = base.checked_add_signed(offset) else {
            return if offset < 0 { NEGATIVE_SEEK } else { INVALID_FUNCTION };
        };
        o.at = next;
        if !position.is_null() {
            *position = o.at;
        }
        S_OK
    }
}

/// The password, if there is one, and whether anybody has asked for it.
struct Password {
    text: String,
    asked: Arc<AtomicBool>,
}
impl Password {
    unsafe fn give(&self, out: *mut Text) -> Status {
        if out.is_null() {
            return E_ABORT;
        }
        self.asked.store(true, Ordering::Relaxed);
        *out = null_mut();
        if self.text.is_empty() {
            return E_ABORT;
        }
        *out = make_text(&self.text);
        if (*out).is_null() { E_OUTOFMEMORY } else { S_OK }
    }
}

#[repr(C)]
struct Opening {
    callback: *const OpenTable,
    volumes: *const VolumesTable,
    ask: *const PasswordTable,
    count: AtomicU32,
    path: PathBuf,
    password: Password,
    trouble: Arc<Trouble>,
}
impl Object for Opening {
    const IDS: &'static [(GUID, usize)] = &[(OPEN_CALLBACK, 0), (OTHER_VOLUMES, 1), (ASK_PASSWORD, 2)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl Opening {
    const CALLBACK: &'static OpenTable =
        &OpenTable { unknown: unknown::<Self, 0>(), set_total: Self::set_total, set_completed: Self::set_completed };
    const VOLUMES: &'static VolumesTable =
        &VolumesTable { unknown: unknown::<Self, 1>(), property: Self::property, stream: Self::stream };
    const ASK: &'static PasswordTable = &PasswordTable { unknown: unknown::<Self, 2>(), get: Self::ask };

    fn make(path: &Path, password: Password, trouble: &Arc<Trouble>) -> Ref {
        Ref::new(Self {
            callback: Self::CALLBACK,
            volumes: Self::VOLUMES,
            ask: Self::ASK,
            count: AtomicU32::new(1),
            path: path.to_path_buf(),
            password,
            trouble: trouble.clone(),
        })
    }
    unsafe extern "system" fn set_total(_: This, _: *const u64, _: *const u64) -> Status {
        S_OK
    }
    unsafe extern "system" fn set_completed(this: This, _: *const u64, _: *const u64) -> Status {
        object::<Self, 0>(this).trouble.guard(|| Ok(S_OK))
    }
    unsafe extern "system" fn property(this: This, id: u32, value: *mut Value) -> Status {
        let o = object::<Self, 1>(this);
        value.write(Value::new());
        o.trouble.guard(|| {
            if id == NAME {
                let text = make_text(&o.path.file_name().unwrap_or_default().to_string_lossy());
                if text.is_null() {
                    return Ok(E_OUTOFMEMORY);
                }
                (*value).kind = TEXT;
                (*value).data[0] = text as u64;
            }
            Ok(S_OK)
        })
    }
    /// The other volumes lie next to the first one.
    unsafe extern "system" fn stream(this: This, name: *const u16, out: *mut This) -> Status {
        let o = object::<Self, 1>(this);
        *out = null_mut();
        o.trouble.guard(|| {
            let name = wide_at(name).unwrap_or_default();
            if name.is_empty() || name.contains(['/', '\\', ':']) {
                return Ok(S_FALSE);
            }
            let path = o.path.with_file_name(name);
            if File::open(&path).is_err() {
                return Ok(S_FALSE); // there is none
            }
            let stream = FileStream::make(Volumes::single(&path)?, &o.trouble);
            *out = core::mem::ManuallyDrop::new(stream).0;
            Ok(S_OK)
        })
    }
    unsafe extern "system" fn ask(this: This, out: *mut Text) -> Status {
        let o = object::<Self, 2>(this);
        let trouble = o.trouble.clone();
        trouble.guard(|| Ok(o.password.give(out)))
    }
}

#[repr(C)]
struct Extraction {
    callback: *const ExtractTable,
    ask: *const PasswordTable,
    count: AtomicU32,
    password: Password,
    /// Lives until the call that uses this returns.
    receiver: *mut dyn Receiver,
    trouble: Arc<Trouble>,
    current: Option<u32>,
}
impl Object for Extraction {
    const IDS: &'static [(GUID, usize)] = &[(EXTRACT_CALLBACK, 0), (ASK_PASSWORD, 1)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl Extraction {
    const CALLBACK: &'static ExtractTable = &ExtractTable {
        unknown: unknown::<Self, 0>(),
        set_total: Self::set_total,
        set_completed: Self::set_completed,
        stream: Self::stream,
        prepare: Self::prepare,
        set_result: Self::set_result,
    };
    const ASK: &'static PasswordTable = &PasswordTable { unknown: unknown::<Self, 1>(), get: Self::ask };

    unsafe extern "system" fn set_total(_: This, _: u64) -> Status {
        S_OK
    }
    unsafe extern "system" fn set_completed(this: This, _: *const u64) -> Status {
        object::<Self, 0>(this).trouble.guard(|| Ok(S_OK))
    }
    unsafe extern "system" fn stream(this: This, index: u32, out: *mut This, mode: i32) -> Status {
        let o = object::<Self, 0>(this);
        *out = null_mut();
        let trouble = o.trouble.clone();
        trouble.guard(|| {
            o.current = None;
            if !matches!(mode, 0 | 1) {
                return Ok(S_OK); // passed over on the way to something else
            }
            (*o.receiver).begin(index)?;
            o.current = Some(index);
            // 1 is said when the result is going to be bad, so that no file comes into being
            if mode == 0 {
                let sink = Ref::new(Sink {
                    table: Sink::TABLE,
                    count: AtomicU32::new(1),
                    receiver: o.receiver,
                    trouble: o.trouble.clone(),
                    item: index,
                    at: 0,
                });
                *out = core::mem::ManuallyDrop::new(sink).0;
            }
            Ok(S_OK)
        })
    }
    unsafe extern "system" fn prepare(_: This, _: i32) -> Status {
        S_OK
    }
    unsafe extern "system" fn set_result(this: This, result: i32) -> Status {
        let o = object::<Self, 0>(this);
        let trouble = o.trouble.clone();
        trouble.guard(|| {
            let Some(item) = o.current.take() else { return Ok(S_OK) };
            let why = match result {
                DONE => None,
                UNSUPPORTED | UNAVAILABLE => {
                    let detail = "This archive uses a method that Furl does not support.";
                    Some(Error::new(Errc::Unsupported, detail, ""))
                }
                WRONG_PASSWORD => Some(Errc::WrongPassword.into()),
                _ => Some(Errc::Corrupt.into()),
            };
            (*o.receiver).end(item, why.as_ref())?;
            Ok(S_OK)
        })
    }
    unsafe extern "system" fn ask(this: This, out: *mut Text) -> Status {
        let o = object::<Self, 1>(this);
        let trouble = o.trouble.clone();
        trouble.guard(|| Ok(o.password.give(out)))
    }
}

#[repr(C)]
struct Sink {
    table: *const OutTable,
    count: AtomicU32,
    receiver: *mut dyn Receiver,
    trouble: Arc<Trouble>,
    item: u32,
    at: u64,
}
impl Object for Sink {
    const IDS: &'static [(GUID, usize)] = &[(SEQUENTIAL_OUT, 0)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl Sink {
    const TABLE: &'static OutTable = &OutTable { unknown: unknown::<Self, 0>(), write: Self::write };
    unsafe extern "system" fn write(this: This, data: *const u8, size: u32, done: *mut u32) -> Status {
        let o = object::<Self, 0>(this);
        if !done.is_null() {
            *done = 0;
        }
        let trouble = o.trouble.clone();
        trouble.guard(|| {
            if size != 0 {
                (*o.receiver).data(o.item, o.at, core::slice::from_raw_parts(data, size as usize))?;
                o.at += u64::from(size);
            }
            if !done.is_null() {
                *done = size;
            }
            Ok(S_OK)
        })
    }
}

// ---- kinds of archives

struct Kind {
    number: u8,
    name: &'static str,
    /// Of the contents.
    checksums: bool,
    /// Of files of this kind; empty: cannot be told from that.
    begin: &'static [u8],
    /// Where that stands.
    at: usize,
}
const fn kind(number: u8, name: &'static str, checksums: bool, begin: &'static [u8]) -> Kind {
    Kind { number, name, checksums, begin, at: 0 }
}
const fn kind_at(number: u8, name: &'static str, checksums: bool, begin: &'static [u8], at: usize) -> Kind {
    Kind { number, name, checksums, begin, at }
}
/// In the order in which they are tried. What Windows can read as well comes here only when that has failed.
static KINDS: [Kind; 22] = [
    kind(0x07, "7z", true, b"7z\xbc\xaf\x27\x1c"),
    kind(0xcc, "RAR 5", true, b"Rar!\x1a\x07\x01\0"),
    kind(0x03, "RAR", true, b"Rar!\x1a\x07\0"),
    kind(0x01, "ZIP", true, b"PK"),
    kind(0x08, "CAB", true, b"MSCF"),
    kind(0x04, "ARJ", true, b"\x60\xea"),
    kind(0xe6, "WIM", true, b"MSWIM\0\0\0"),
    kind(0xd2, "SQUASHFS", false, b"hsqs"),
    kind(0xe1, "XAR", true, b"xar!"),
    kind(0xeb, "RPM", false, b"\xed\xab\xee\xdb"),
    kind(0x0c, "XZ", true, b"\xfd7zXZ\0"),
    kind(0x0e, "ZSTD", false, b"\x28\xb5\x2f\xfd"),
    kind(0xef, "GZIP", true, b"\x1f\x8b"),
    kind(0x02, "BZIP2", true, b"BZh"),
    kind_at(0xee, "TAR", false, b"ustar", 257),
    kind_at(0x06, "LZH", true, b"-lh", 2),
    kind_at(0xe7, "ISO", false, b"CD001", 32769),
    kind_at(0xe0, "UDF", false, b"BEA01", 32769),
    kind(0xe5, "MSI", false, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"),
    kind(0xe9, "CHM", false, b"ITSF"),
    kind(0xdc, "VHD", false, b""), // these two say what they are at their end
    kind(0xe4, "DMG", true, b""),
];

#[derive(Clone, Default, Debug)]
pub struct Item {
    pub name: String,
    pub folder: bool,
    pub link: bool,
    pub encrypted: bool,
    /// Unless nobody knows.
    pub size: Option<u64>,
    pub packed: u64,
    pub modified: u64,
    /// See `Originals`.
    pub attributes: u32,
}

/// An archive that the library has opened.
pub struct Opened {
    pub items: Vec<Item>,
    pub format_name: &'static str,
    pub comment: String,
    /// For the contents of items.
    pub has_checksums: bool,
    /// Whether something is missing or makes no sense, apart from the contents of single items.
    pub is_damaged: bool,
    /// It has a program in front of it, which unpacks it.
    pub in_program: bool,
    /// How far the file has been read.
    pub position: Arc<AtomicU64>,
    password: String,
    trouble: Arc<Trouble>,
    // In this order.
    archive: Ref,
    _opening: Ref,
    _stream: Ref,
}
// The library does not care which thread it is used by, only that it is one at a time.
unsafe impl Send for Opened {}
impl Drop for Opened {
    fn drop(&mut self) {
        unsafe { (self.archive.table::<ArchiveTable>().close)(self.archive.0) };
    }
}
impl Opened {
    /// Unpacks some items; their numbers must be in order.
    pub fn extract(&mut self, items: &[u32], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        *lock(&self.trouble.stop) = stop.clone();
        // the lifetime goes; nobody has the object when this returns
        let receiver: *mut dyn Receiver = unsafe { core::mem::transmute(core::ptr::from_mut(receiver)) };
        let callback = Ref::new(Extraction {
            callback: Extraction::CALLBACK,
            ask: Extraction::ASK,
            count: AtomicU32::new(1),
            password: Password { text: self.password.clone(), asked: Arc::default() },
            receiver,
            trouble: self.trouble.clone(),
            current: None,
        });
        let (a, n) = (&self.archive, items.len() as u32);
        let r = unsafe { (a.table::<ArchiveTable>().extract)(a.0, items.as_ptr(), n, 0, callback.0) };
        *lock(&self.trouble.stop) = StopToken::new();
        self.trouble.check()?;
        match r {
            S_OK => Ok(()),
            E_OUTOFMEMORY => Err(Fault::NoMemory),
            _ => Err(Fault::Damaged),
        }
    }
}

pub struct SevenZip {
    create: CreateObject,
}
static HIDDEN: AtomicBool = AtomicBool::new(false);
impl SevenZip {
    /// Loaded once and for good: the one that comes with Furl, else the one that is installed.
    pub fn get() -> Option<&'static SevenZip> {
        static LIBRARY: OnceLock<Option<SevenZip>> = OnceLock::new();
        if HIDDEN.load(Ordering::Relaxed) {
            return None;
        }
        LIBRARY.get_or_init(|| [installed_at(), own_folder()].into_iter().flatten().find_map(Self::load)).as_ref()
    }
    /// For tests: from now on there is none.
    pub fn hide() {
        HIDDEN.store(true, Ordering::Relaxed);
    }
    fn load(folder: PathBuf) -> Option<Self> {
        use core::mem::transmute;
        let name = io::wide(folder.join("7z.dll"));
        unsafe {
            let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
            let module = LoadLibraryExW(name.as_ptr(), null_mut(), flags);
            if module.is_null() {
                return None;
            }
            let texts = LoadLibraryExW(w!("oleaut32.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if texts.is_null() {
                FreeLibrary(module);
                return None;
            }
            type Any = unsafe extern "system" fn() -> isize;
            TEXTS.get_or_init(|| Texts {
                make: transmute::<Any, _>(GetProcAddress(texts, s!("SysAllocStringLen")).unwrap()),
                size: transmute::<Any, _>(GetProcAddress(texts, s!("SysStringLen")).unwrap()),
                free: transmute::<Any, _>(GetProcAddress(texts, s!("SysFreeString")).unwrap()),
            });
            let Some(create) = GetProcAddress(module, s!("CreateObject")) else {
                FreeLibrary(module);
                return None;
            };
            Some(Self { create: transmute::<Any, CreateObject>(create) })
        }
    }

    pub fn open(&self, path: &Path, password: &str, stop: &StopToken) -> Res<Opened> {
        let error = |code| Error::new(code, "", path);
        let trouble = Arc::new(Trouble { stop: Mutex::new(stop.clone()), ..Default::default() });
        let mut head = vec![0; 32776];
        let file = Volumes::open(path)?.without_program()?;
        file.read_at(0, &mut head)?;
        let in_program = file.has_program();
        drop(file);
        let extension = Volumes::name(path).extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let asked = Arc::new(AtomicBool::new(false));
        let mut found = None;
        for kind in &KINDS {
            let fits = match kind.begin {
                [] => extension == kind.name.to_ascii_lowercase(),
                begin => head[kind.at..].starts_with(begin),
            };
            if !fits {
                continue;
            }
            let mut a = null_mut();
            if unsafe { (self.create)(&format_id(kind.number), &IN_ARCHIVE, &mut a) } < 0 || a.is_null() {
                continue;
            }
            let archive = Ref(a);
            let stream = FileStream::make(Volumes::open(path)?.without_program()?, &trouble);
            let password = Password { text: password.into(), asked: asked.clone() };
            let opening = Opening::make(path, password, &trouble);
            let before = 0;
            let r = unsafe { (archive.table::<ArchiveTable>().open)(archive.0, stream.0, &before, opening.0) };
            trouble.check()?;
            if r == S_OK {
                found = Some((kind, archive, opening, stream));
                break;
            }
        }
        let Some((kind, archive, opening, stream)) = found else {
            // names can be encrypted as well: then it is the password that decides whether it is an archive
            return Err(error(match (asked.load(Ordering::Relaxed), password.is_empty()) {
                (true, true) => Errc::PasswordRequired,
                (true, false) => Errc::WrongPassword,
                _ => Errc::NotAnArchive,
            })
            .into());
        };
        let mut opened = Opened {
            items: Vec::new(),
            format_name: kind.name,
            comment: String::new(),
            has_checksums: kind.checksums,
            is_damaged: false,
            in_program,
            position: trouble.position.clone(),
            password: password.into(),
            trouble,
            archive,
            _opening: opening,
            _stream: stream,
        };
        let (a, table) = (opened.archive.0, unsafe { opened.archive.table::<ArchiveTable>() });
        let mut count = 0;
        if unsafe { (table.count)(a, &mut count) } != S_OK {
            return Err(error(Errc::Corrupt).into());
        }
        let property = |i: u32, id: u32| {
            let mut v = Value::new();
            if unsafe { (table.property)(a, i, id, &mut v) } == S_OK { v } else { Value::new() }
        };
        let mut items = heap::list(count as usize);
        for i in 0..count {
            let attributes = property(i, ATTRIBUTES).number().unwrap_or(0) as u32;
            let mode = property(i, UNIX_MODE).number().map_or(attributes >> 16, |mode| mode as u32);
            let kind = mode & KIND_MASK;
            let special = kind != 0 && kind != FILE && kind != FOLDER;
            items.push(Item {
                name: property(i, PATH).text(),
                folder: property(i, IS_FOLDER).yes(),
                // some entries only say that a file has to go
                link: !property(i, LINK_TO).text().is_empty()
                    || kind == LINK
                    || special
                    || attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    || property(i, REMOVES).yes(),
                encrypted: property(i, ENCRYPTED).yes(),
                size: property(i, SIZE).number(),
                packed: property(i, PACKED).number().unwrap_or(0),
                modified: property(i, MODIFIED).number().unwrap_or(0),
                attributes,
            });
        }
        let of_archive = |id: u32| {
            let mut v = Value::new();
            if unsafe { (table.archive_property)(a, id, &mut v) } == S_OK { v } else { Value::new() }
        };
        let comment = of_archive(COMMENT).text();
        // headers, encrypted ones, no beginning, no end, data, checksum
        const DAMAGE: u64 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 5 | 1 << 9 | 1 << 10;
        let is_damaged = of_archive(FLAWS).number().unwrap_or(0) & DAMAGE != 0;
        if password.is_empty() && items.iter().any(|x| x.encrypted) {
            return Err(error(Errc::PasswordRequired).into());
        }
        opened.items = items;
        opened.comment = comment;
        opened.is_damaged = is_damaged;
        Ok(opened)
    }
}

/// Where it is installed, according to the part of the registry that only administrators can write to.
fn installed_at() -> Option<PathBuf> {
    [w!("Path64"), w!("Path")].into_iter().find_map(|name| {
        let mut path = [0u16; 260];
        let mut size = size_of_val(&path) as u32;
        let (key, flags) = (w!("SOFTWARE\\7-Zip"), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY);
        let to = path.as_mut_ptr().cast();
        let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key, name, flags, null_mut(), to, &mut size) };
        let end = path.iter().position(|&c| c == 0)?;
        (r == ERROR_SUCCESS && end != 0).then(|| String::from_utf16_lossy(&path[..end]).into())
    })
}
/// The folder this program is in.
fn own_folder() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}
