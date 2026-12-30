//! The library of 7-Zip: the one that comes with Furl, or the one that is installed on this PC. It knows more kinds of
//! archives than the one of Windows, and what that one cannot do with 7z and RAR: passwords, several volumes, rare
//! methods.
//!
//! It also packs, for systems whose own library knows nothing but DEFLATE.
//!
//! Its interfaces look like COM but need none of it: a pointer to a table of functions comes first in every object.
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use super::Receiver;
use super::library::{KIND_MASK, LINK, wide_at};
use super::volumes::{Known, Volumes};
use crate::archive::attributes::{A_FILE, A_FOLDER, A_LINK, HAS_MODE, REPARSE_POINT, is_device};
use crate::archive::io::{File, HAS_LINKS, HAS_MODES, Readable};
use crate::base::heap::{self, Roomy};
use crate::base::pool::{attempt, lock};
use crate::base::system::{self, OwnedTexts, Wide};
use crate::base::{Fault, Res};
use crate::{Errc, Error, StopToken};

// ---- the interfaces

type Status = i32;
const S_OK: Status = 0;
const S_FALSE: Status = 1;
const E_NOTIMPL: Status = 0x8000_4001u32 as i32;
const E_NOINTERFACE: Status = 0x8000_4002u32 as i32;
const E_ABORT: Status = 0x8000_4004u32 as i32;
const E_OUTOFMEMORY: Status = 0x8007_000eu32 as i32;
const INVALID_FUNCTION: Status = 0x8003_0001u32 as i32;
const NEGATIVE_SEEK: Status = 0x8007_0083u32 as i32;

/// The names of interfaces and kinds of archives.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}
const fn id(data4: [u8; 8]) -> Guid {
    Guid { data1: 0x2317_0f69, data2: 0x40c1, data3: 0x278a, data4 }
}
const fn interface_id(group: u8, number: u8) -> Guid {
    id([0, 0, 0, group, 0, number, 0, 0])
}
const fn format_id(number: u8) -> Guid {
    id([0x10, 0, 0, 1, 0x10, number, 0, 0])
}
/// The coder that packs with one of the methods that 7z archives know, by its number there.
const fn packs_with(method: u64) -> Guid {
    Guid { data1: 0x2317_0f69, data2: 0x40c1, data3: 0x2791, data4: method.to_le_bytes() }
}
const SEQUENTIAL_IN: Guid = interface_id(3, 1);
const SEQUENTIAL_OUT: Guid = interface_id(3, 2);
const IN: Guid = interface_id(3, 3);
const CODER: Guid = interface_id(4, 5);
const SET_PROPERTIES: Guid = interface_id(4, 0x20);
const SET_DECODER: Guid = interface_id(4, 0x22);
const CODECS: Guid = interface_id(4, 0x60);
const TAKES_CODECS: Guid = interface_id(4, 0x61);
const ASK_PASSWORD: Guid = interface_id(5, 0x10);
const OPEN_CALLBACK: Guid = interface_id(6, 0x10);
const EXTRACT_CALLBACK: Guid = interface_id(6, 0x20);
const OTHER_VOLUMES: Guid = interface_id(6, 0x30);
const IN_ARCHIVE: Guid = interface_id(6, 0x60);
const OPENS_STREAM: Guid = interface_id(6, 0x61);
const UNKNOWN: Guid = Guid { data1: 0, data2: 0, data3: 0, data4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };

type This = *mut c_void;
type Text = *const Wide; // BSTR
#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(This, *const Guid, *mut This) -> Status,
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
struct SequentialInTable {
    unknown: Unknown,
    read: unsafe extern "system" fn(This, *mut u8, u32, *mut u32) -> Status,
}
#[repr(C)]
struct CoderTable {
    unknown: Unknown,
    code: unsafe extern "system" fn(This, This, This, *const u64, *const u64, This) -> Status,
}
#[repr(C)]
struct ProgressTable {
    unknown: Unknown,
    ratio: unsafe extern "system" fn(This, *const u64, *const u64) -> Status,
}
#[repr(C)]
struct PropertiesTable {
    unknown: Unknown,
    set: unsafe extern "system" fn(This, *const u32, *const Value, u32) -> Status,
}
#[repr(C)]
struct SetDecoderTable {
    unknown: Unknown,
    set: unsafe extern "system" fn(This, *const u8, u32) -> Status,
}
#[repr(C)]
struct CodecsTable {
    unknown: Unknown,
    count: unsafe extern "system" fn(This, *mut u32) -> Status,
    property: unsafe extern "system" fn(This, u32, u32, *mut Value) -> Status,
    decoder: unsafe extern "system" fn(This, u32, *const Guid, *mut This) -> Status,
    encoder: unsafe extern "system" fn(This, u32, *const Guid, *mut This) -> Status,
}
/// For interfaces that only take another object.
#[repr(C)]
struct TakesTable {
    unknown: Unknown,
    take: unsafe extern "system" fn(This, This) -> Status,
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
    stream: unsafe extern "system" fn(This, *const Wide, *mut This) -> Status,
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
const CHECKSUM: u32 = 19;
const REMOVES: u32 = 21;
const METHOD: u32 = 22;
const BLOCK: u32 = 27;
const COMMENT: u32 = 28;
const UNIX_MODE: u32 = 53;
const LINK_TO: u32 = 54;
const FLAWS: u32 = 71;
// What became of an item.
const DONE: i32 = 0;
const UNSUPPORTED: i32 = 1;
const UNAVAILABLE: i32 = 4;
const WRONG_PASSWORD: i32 = 9;

type CreateObject = unsafe extern "system" fn(*const Guid, *const Guid, *mut This) -> Status;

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
impl Ref {
    /// The same object as something else that it can be.
    unsafe fn also(&self, id: &Guid) -> Option<Self> {
        let mut other = null_mut();
        let r = (self.table::<Unknown>().query)(self.0, id, &mut other);
        (r == S_OK && !other.is_null()).then_some(Self(other))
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
    const IDS: &'static [(Guid, usize)];
    fn count(&self) -> &AtomicU32;
}
/// The object of which `this` is table number K.
unsafe fn object<'a, T, const K: usize>(this: This) -> &'a mut T {
    &mut *this.cast::<*const c_void>().sub(K).cast()
}
unsafe extern "system" fn query<T: Object, const K: usize>(this: This, id: *const Guid, out: *mut This) -> Status {
    let o = object::<T, K>(this);
    let found = T::IDS.iter().find(|x| x.0 == *id).map(|x| x.1);
    let Some(k) = found.or((*id == UNKNOWN).then_some(0)) else {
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

static TEXTS: OnceLock<OwnedTexts> = OnceLock::new();
fn make_text(s: &str) -> Text {
    TEXTS.get().map_or(null_mut(), |t| t.make(s))
}

/// PROPVARIANT, as far as it is used here.
#[repr(C)]
struct Value {
    kind: u16,
    reserved: [u16; 3],
    data: [u64; system::WORDS_OF_VALUE],
}
const TEXT: u16 = 8;
impl Value {
    const fn new() -> Self {
        Self { kind: 0, reserved: [0; 3], data: [0; system::WORDS_OF_VALUE] }
    }
    fn of(number: u32) -> Self {
        Self { kind: 19, data: core::array::from_fn(|i| if i == 0 { number.into() } else { 0 }), ..Self::new() }
    }
    fn text(&self) -> String {
        let p = self.data[0] as Text;
        match TEXTS.get() {
            Some(t) if self.kind == TEXT && !p.is_null() => unsafe { t.read(p) },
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
            unsafe { t.free(self.data[0] as Text) };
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
    /// Files that it has asked for besides the first one.
    volumes: Mutex<Vec<PathBuf>>,
    known: Arc<Known>,
    /// What the disk refuses is ...
    refused_is: Mutex<Meaning>,
    /// It has refused something that the current file may need, and nobody else would notice.
    is_doubtful: AtomicBool,
}
/// Of a place that the disk refuses, by kinds.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Meaning {
    /// The library finds out by its checksums what that costs.
    #[default]
    Damage,
    /// It is packed as a whole, and what comes behind makes no sense.
    End,
    /// There are no checksums, so the file that is being read is lost.
    Loss,
    /// The same, but the library may have something in memory for the next files as well.
    LossOfTheRest,
}
impl Trouble {
    fn about(known: &Arc<Known>, stop: &StopToken) -> Arc<Self> {
        Arc::new(Self { stop: Mutex::new(stop.clone()), known: known.clone(), ..Default::default() })
    }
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
    const IDS: &'static [(Guid, usize)] = &[(IN, 0), (SEQUENTIAL_IN, 0)];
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
            let stop = lock(&o.trouble.stop).clone();
            let mut n = o.file.read(o.at, core::slice::from_raw_parts_mut(data, size as usize), &stop)?;
            if let Some(refused) = o.file.first_refused(o.at..o.at + n as u64) {
                match *lock(&o.trouble.refused_is) {
                    Meaning::Damage => {}
                    Meaning::End => n = (refused - o.at) as usize,
                    Meaning::Loss | Meaning::LossOfTheRest => o.trouble.is_doubtful.store(true, Ordering::Relaxed),
                }
            }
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
        let from = match origin {
            0 => 0,
            1 => o.at as i64,
            2 => o.file.size() as i64,
            _ => return INVALID_FUNCTION,
        };
        if offset < -from {
            return NEGATIVE_SEEK;
        }
        o.at = (from + offset) as u64;
        if !position.is_null() {
            *position = o.at;
        }
        S_OK
    }
}

/// What is going to be packed.
#[repr(C)]
struct Given {
    table: *const SequentialInTable,
    count: AtomicU32,
    /// Lives until the call that uses this returns.
    data: *const [u8],
    trouble: Arc<Trouble>,
}
impl Object for Given {
    const IDS: &'static [(Guid, usize)] = &[(SEQUENTIAL_IN, 0)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl Given {
    const TABLE: &'static SequentialInTable = &SequentialInTable { unknown: unknown::<Self, 0>(), read: Self::read };
    unsafe extern "system" fn read(this: This, to: *mut u8, size: u32, done: *mut u32) -> Status {
        /// As much at a time as leaves room to stop soon.
        const STEP: usize = 1 << 20;
        let o = object::<Self, 0>(this);
        if !done.is_null() {
            *done = 0;
        }
        let trouble = o.trouble.clone();
        trouble.guard(|| {
            let data = &*o.data;
            let (now, rest) = data.split_at(data.len().min(size as usize).min(STEP));
            core::ptr::copy_nonoverlapping(now.as_ptr(), to, now.len());
            o.data = rest;
            if !done.is_null() {
                *done = now.len() as u32;
            }
            Ok(S_OK)
        })
    }
}

/// The password, if there is one, and whether anybody has asked for it.
struct Password {
    text: String,
    asked: Arc<AtomicBool>,
}
impl Password {
    unsafe fn give(&self, out: *mut Text) -> Status {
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
    const IDS: &'static [(Guid, usize)] = &[(OPEN_CALLBACK, 0), (OTHER_VOLUMES, 1), (ASK_PASSWORD, 2)];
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
    unsafe extern "system" fn stream(this: This, name: *const Wide, out: *mut This) -> Status {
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
            let stream = FileStream::make(Volumes::single(&path, &o.trouble.known)?, &o.trouble);
            lock(&o.trouble.volumes).push(path);
            *out = core::mem::ManuallyDrop::new(stream).0;
            Ok(S_OK)
        })
    }
    unsafe extern "system" fn ask(this: This, out: *mut Text) -> Status {
        object::<Self, 2>(this).password.give(out)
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
    /// It lives for longer.
    archive: This,
}
impl Object for Extraction {
    const IDS: &'static [(Guid, usize)] = &[(EXTRACT_CALLBACK, 0), (ASK_PASSWORD, 1)];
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
            if mode > 1 {
                return Ok(S_OK); // passed over on the way to something else
            }
            (*o.receiver).begin(index)?;
            o.current = Some(index);
            if *lock(&o.trouble.refused_is) != Meaning::LossOfTheRest {
                o.trouble.is_doubtful.store(false, Ordering::Relaxed);
            }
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
                DONE if o.trouble.is_doubtful.load(Ordering::Relaxed) => Some(Errc::Corrupt.into()),
                DONE => None,
                UNSUPPORTED | UNAVAILABLE => {
                    let mut method = Value::new();
                    let archive = &**o.archive.cast::<*const ArchiveTable>();
                    let _ = (archive.property)(o.archive, item, METHOD, &mut method);
                    Some(Error::unknown_method(name_of_unknown(&method.text()), ""))
                }
                WRONG_PASSWORD => Some(Errc::WrongPassword.into()),
                _ => Some(Errc::Corrupt.into()),
            };
            (*o.receiver).end(item, why.as_ref())?;
            Ok(S_OK)
        })
    }
    unsafe extern "system" fn ask(this: This, out: *mut Text) -> Status {
        object::<Self, 1>(this).password.give(out)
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
    const IDS: &'static [(Guid, usize)] = &[(SEQUENTIAL_OUT, 0)];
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

// ---- a method that the library lacks

/// Programs like 7-Zip can have additional codecs, and then there are 7z archives that the library cannot unpack. By far the most of them are packed with Zstandard. It can read that, but only as an archive of its own kind, a .zst
/// file. So it gets a codec from here that asks it to read the stream as one of these.
#[repr(C)]
struct MoreCodecs {
    table: *const CodecsTable,
    count: AtomicU32,
    create: CreateObject,
}
impl Object for MoreCodecs {
    const IDS: &'static [(Guid, usize)] = &[(CODECS, 0)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl MoreCodecs {
    const TABLE: &'static CodecsTable = &CodecsTable {
        unknown: unknown::<Self, 0>(),
        count: Self::how_many,
        property: Self::property,
        decoder: Self::decoder,
        encoder: Self::encoder,
    };
    /// As all programs have it that can do this.
    const ZSTANDARD: u64 = 0x4f7_1101;

    unsafe extern "system" fn how_many(_: This, count: *mut u32) -> Status {
        *count = 1;
        S_OK
    }
    unsafe extern "system" fn property(_: This, _: u32, what: u32, out: *mut Value) -> Status {
        let of = |kind: u16, x: u64| Value {
            kind,
            data: core::array::from_fn(|i| if i == 0 { x } else { 0 }),
            ..Value::new()
        };
        // nobody has put anything in there yet
        out.write(match what {
            0 => of(21, Self::ZSTANDARD),
            1 => match make_text(ZSTANDARD) {
                name if name.is_null() => Value::new(),
                name => of(TEXT, name as u64),
            },
            7 => of(11, 0xffff), // it unpacks
            _ => Value::new(),
        });
        S_OK
    }
    unsafe extern "system" fn decoder(this: This, index: u32, id: *const Guid, out: *mut This) -> Status {
        *out = null_mut();
        if index != 0 || *id != CODER {
            return E_NOINTERFACE;
        }
        let create = object::<Self, 0>(this).create;
        let (coder, set) = (ZstandardStream::CODER, ZstandardStream::SET);
        let stream = Ref::new(ZstandardStream { coder, set, count: AtomicU32::new(1), create });
        *out = core::mem::ManuallyDrop::new(stream).0;
        S_OK
    }
    unsafe extern "system" fn encoder(_: This, _: u32, _: *const Guid, out: *mut This) -> Status {
        *out = null_mut();
        E_NOINTERFACE
    }
}

#[repr(C)]
struct ZstandardStream {
    coder: *const CoderTable,
    set: *const SetDecoderTable,
    count: AtomicU32,
    create: CreateObject,
}
impl Object for ZstandardStream {
    const IDS: &'static [(Guid, usize)] = &[(CODER, 0), (SET_DECODER, 1)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl ZstandardStream {
    const CODER: &'static CoderTable = &CoderTable { unknown: unknown::<Self, 0>(), code: Self::code };
    const SET: &'static SetDecoderTable = &SetDecoderTable { unknown: unknown::<Self, 1>(), set: Self::set };

    /// Which version of Zstandard has packed this at which level. Nobody needs that to unpack it, but the library insists on telling.
    unsafe extern "system" fn set(_: This, _: *const u8, _: u32) -> Status {
        S_OK
    }
    /// Whoever cancels does so in the streams or when he hears of the progress, so what they say goes back as it is.
    unsafe extern "system" fn code(
        this: This, from: This, to: This, _: *const u64, _: *const u64, progress: This,
    ) -> Status {
        let mut archive = null_mut();
        let r = (object::<Self, 0>(this).create)(&format_id(ZST), &IN_ARCHIVE, &mut archive);
        // before 7-Zip 24.01 the library knows nothing of Zstandard. For any other answer than this one the archive would be damaged.
        if archive.is_null() {
            return if r == E_OUTOFMEMORY { r } else { E_NOTIMPL };
        }
        let archive = Ref(archive);
        let Some(opens) = archive.also(&OPENS_STREAM) else { return E_NOTIMPL };
        let r = (opens.table::<TakesTable>().take)(opens.0, from);
        if r != S_OK {
            return r;
        }
        let passing = Passing { table: Passing::TABLE, count: AtomicU32::new(1), to, progress, result: DONE };
        let passing = Ref::new(passing);
        // all there is
        let r = (archive.table::<ArchiveTable>().extract)(archive.0, core::ptr::null(), u32::MAX, 0, passing.0);
        let result = object::<Passing, 0>(passing.0).result;
        if r == S_OK && result != DONE { S_FALSE } else { r }
    }
}
/// Hands on what comes out of the stream.
#[repr(C)]
struct Passing {
    table: *const ExtractTable,
    count: AtomicU32,
    /// Both live until the call that uses this returns.
    to: This,
    /// Nobody, if somebody else reports it.
    progress: This,
    result: i32,
}
impl Object for Passing {
    const IDS: &'static [(Guid, usize)] = &[(EXTRACT_CALLBACK, 0)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl Passing {
    const TABLE: &'static ExtractTable = &ExtractTable {
        unknown: unknown::<Self, 0>(),
        set_total: Self::set_total,
        set_completed: Self::set_completed,
        stream: Self::stream,
        prepare: Self::prepare,
        set_result: Self::set_result,
    };
    unsafe extern "system" fn set_total(_: This, _: u64) -> Status {
        S_OK
    }
    /// While files are passed over that nobody wants, whoever cancels is only heard here.
    unsafe extern "system" fn set_completed(this: This, read: *const u64) -> Status {
        let progress = object::<Self, 0>(this).progress;
        if progress.is_null() {
            return S_OK;
        }
        ((**progress.cast::<*const ProgressTable>()).ratio)(progress, read, core::ptr::null())
    }
    unsafe extern "system" fn stream(this: This, _: u32, out: *mut This, _: i32) -> Status {
        let to = object::<Self, 0>(this).to;
        ((**to.cast::<*const Unknown>()).add_ref)(to);
        *out = to;
        S_OK
    }
    unsafe extern "system" fn prepare(_: This, _: i32) -> Status {
        S_OK
    }
    unsafe extern "system" fn set_result(this: This, result: i32) -> Status {
        object::<Self, 0>(this).result = result;
        S_OK
    }
}

/// How the library calls the method that it gets from here.
const ZSTANDARD: &str = "ZSTD";
/// What a method is called that the library does not know. `methods`: "BCJ 3F6AB3E446D10005", with its number, whose digits come in pairs.
fn name_of_unknown(methods: &str) -> Option<&'static str> {
    const NAMES: [(&str, &str); 7] = [
        (ZSTANDARD, "Zstandard"),
        ("04F71102", "Brotli"),
        ("04F71104", "LZ4"),
        ("04F71105", "LZ5"),
        ("04F71106", "Lizard"),
        ("3F3CEFAE0460", "Density"),
        ("3F6AB3E446D1", "ZPAQ"),
    ];
    methods.split(' ').find_map(|x| NAMES.iter().find(|(number, _)| x.starts_with(number))).map(|(_, name)| *name)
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
const ZST: u8 = 0x0e;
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
    kind(ZST, "ZSTD", false, b"\x28\xb5\x2f\xfd"),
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

/// What a file is, judging by how it begins, or by what is there `from` some place on.
pub fn kind_of(file: &impl Readable, from: u64) -> Option<&'static str> {
    let mut head = heap::filled(0, HEAD);
    file.read_at(from, &mut head).ok()?;
    KINDS.iter().find(|k| !k.begin.is_empty() && head[k.at..].starts_with(k.begin)).map(|k| k.name)
}
/// All kinds that say what they are at their beginning do so within that.
const HEAD: usize = 32776;

#[derive(Clone, Default, Debug)]
pub struct Item {
    pub name: String,
    pub folder: bool,
    pub link: bool,
    /// Or a pipe, or a socket. It has no content, but the archive says what it is.
    pub device: bool,
    pub encrypted: bool,
    /// Unless nobody knows.
    pub size: Option<u64>,
    pub packed: u64,
    /// Zero as well if it has none.
    pub checksum: u32,
    /// Those with the same number are packed together, one behind the other.
    pub block: Option<u64>,
    pub modified: u64,
    /// See `Originals`.
    pub attributes: u32,
}

/// An archive that the library has opened.
pub struct Opened {
    pub items: Vec<Item>,
    /// The names are encrypted as well, so nobody could have opened it with a wrong password.
    pub proves_password: bool,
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
    /// The files that it lies in, but for the first one.
    pub fn volumes(&self) -> Vec<PathBuf> {
        lock(&self.trouble.volumes).clone()
    }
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
            archive: self.archive.0,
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

/// How something is packed.
pub enum Coder {
    /// What comes out ends with the mark for the end.
    Lzma2 {
        /// Bytes that it looks back.
        dictionary: u32,
        /// Whether it takes the time to weigh what follows from each choice.
        thorough: bool,
        /// Repeats of that length are good enough to end the search.
        good: u32,
        /// How many places are looked at for each.
        tries: u32,
    },
    /// A whole .bz2 file, in blocks of that size.
    Bzip2 { block: u32 },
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
        LIBRARY.get_or_init(Self::load).as_ref()
    }
    /// For tests: from now on there is none.
    pub fn hide() {
        HIDDEN.store(true, Ordering::Relaxed);
    }
    fn load() -> Option<Self> {
        let library = system::library_of_7zip()?;
        let texts = OwnedTexts::get()?;
        TEXTS.get_or_init(|| texts);
        Some(Self { create: unsafe { library.find(c"CreateObject") }? })
    }

    /// Packs all of it, with the calling thread alone.
    pub fn pack(&self, coder: &Coder, data: &[u8], stop: &StopToken) -> Res<Vec<u8>> {
        // the numbers of properties
        const DICTIONARY: u32 = 1;
        const GOOD: u32 = 8;
        const TRIES: u32 = 10;
        const PASSES: u32 = 11;
        const THOROUGH: u32 = 12;
        const THREADS: u32 = 13;
        let (method, properties) = match *coder {
            Coder::Lzma2 { dictionary, thorough, good, tries } => {
                (0x21, vec![(DICTIONARY, dictionary), (THOROUGH, thorough.into()), (GOOD, good), (TRIES, tries)])
            }
            Coder::Bzip2 { block } => (0x04_0202, vec![(DICTIONARY, block), (PASSES, 1)]),
        };
        let (ids, values): (Vec<u32>, Vec<Value>) =
            properties.into_iter().chain([(THREADS, 1)]).map(|(id, number)| (id, Value::of(number))).unzip();
        let cannot = || Error::new(Errc::Unsupported, "The 7z.dll that is used here cannot pack like this.", "");
        let check = |r: Status| match r {
            S_OK => Ok(()),
            E_OUTOFMEMORY => Err(Fault::NoMemory),
            _ => Err(cannot().into()),
        };

        struct Collect(Vec<u8>);
        impl Receiver for Collect {
            fn begin(&mut self, _: u32) -> Res {
                Ok(())
            }
            fn data(&mut self, _: u32, _: u64, data: &[u8]) -> Res {
                self.0.add_all(data);
                Ok(())
            }
            fn end(&mut self, _: u32, _: Option<&Error>) -> Res {
                Ok(())
            }
        }
        let mut packed = Collect(heap::list(data.len() / 3 + 100));
        let trouble = Trouble::about(&Arc::default(), stop);
        // the lifetime goes; nobody has the objects when this returns
        let receiver: *mut dyn Receiver = &mut packed;
        let from = Ref::new(Given { table: Given::TABLE, count: AtomicU32::new(1), data, trouble: trouble.clone() });
        let to = Ref::new(Sink {
            table: Sink::TABLE,
            count: AtomicU32::new(1),
            receiver,
            trouble: trouble.clone(),
            item: 0,
            at: 0,
        });
        unsafe {
            let mut made = null_mut();
            let r = (self.create)(&packs_with(method), &CODER, &mut made);
            if made.is_null() {
                return Err(if r == E_OUTOFMEMORY { Fault::NoMemory } else { cannot().into() });
            }
            let coder = Ref(made);
            let settings = coder.also(&SET_PROPERTIES).ok_or_else(cannot)?;
            let set = settings.table::<PropertiesTable>().set;
            check(set(settings.0, ids.as_ptr(), values.as_ptr(), ids.len() as u32))?;
            let code = coder.table::<CoderTable>().code;
            let r = code(coder.0, from.0, to.0, core::ptr::null(), core::ptr::null(), null_mut());
            trouble.check()?;
            check(r)?;
        }
        drop((from, to));
        Ok(packed.0)
    }

    /// See `MoreCodecs`.
    fn offer_codecs(&self, archive: &Ref) {
        unsafe {
            if let Some(takes) = archive.also(&TAKES_CODECS) {
                let codecs = MoreCodecs { table: MoreCodecs::TABLE, count: AtomicU32::new(1), create: self.create };
                let _ = (takes.table::<TakesTable>().take)(takes.0, Ref::new(codecs).0);
            }
        }
    }

    pub fn open(&self, path: &Path, password: &str, known: &Arc<Known>, stop: &StopToken) -> Res<Opened> {
        let error = |code| Error::new(code, "", path);
        let trouble = Trouble::about(known, stop);
        let mut head = vec![0; HEAD];
        let file = Volumes::open(path, known)?.without_program()?;
        file.read(0, &mut head, stop)?;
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
            let stream = FileStream::make(Volumes::open(path, known)?.without_program()?, &trouble);
            *lock(&trouble.refused_is) = match kind.name {
                "XZ" | "ZSTD" | "GZIP" | "BZIP2" => Meaning::End,
                "SQUASHFS" | "CHM" => Meaning::LossOfTheRest,
                _ if kind.checksums => Meaning::Damage,
                _ => Meaning::Loss,
            };
            let password = Password { text: password.into(), asked: asked.clone() };
            let opening = Opening::make(path, password, &trouble);
            if kind.name == "7z" {
                self.offer_codecs(&archive);
            }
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
            proves_password: asked.load(Ordering::Relaxed),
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
            // Without a mark the upper half may be more attributes of Windows, and some of these look like a device. They never look like the other kinds.
            let above = attributes >> 16;
            let is_mode = attributes & HAS_MODE != 0 || matches!(above & KIND_MASK, A_FILE | A_FOLDER | A_LINK);
            let unix_mode = property(i, UNIX_MODE).number().map(|mode| mode as u32);
            let mode = unix_mode.unwrap_or(if is_mode { above } else { 0 });
            let (leads_to, size) = (property(i, LINK_TO).text(), property(i, SIZE).number());
            // these are extracted like files
            let has_target = HAS_LINKS && mode & KIND_MASK == LINK && leads_to.is_empty() && size.unwrap_or(0) != 0;
            items.push(Item {
                name: property(i, PATH).text(),
                folder: property(i, IS_FOLDER).yes(),
                // some entries only say that a file has to go
                link: !leads_to.is_empty()
                    || (mode & KIND_MASK == LINK && !has_target)
                    || attributes & REPARSE_POINT != 0
                    || property(i, REMOVES).yes(),
                device: size.unwrap_or(0) == 0 && is_device(mode),
                encrypted: property(i, ENCRYPTED).yes(),
                size,
                packed: property(i, PACKED).number().unwrap_or(0),
                checksum: property(i, CHECKSUM).number().unwrap_or(0) as u32,
                block: property(i, BLOCK).number(),
                modified: property(i, MODIFIED).number().unwrap_or(0),
                // some only tell the mode
                attributes: if HAS_MODES && mode != 0 {
                    attributes & 0x7fff | HAS_MODE | mode << 16
                } else {
                    attributes
                },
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
        opened.items = items;
        opened.comment = comment;
        opened.is_damaged = is_damaged;
        Ok(opened)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Older libraries know no .zst files. That is no damage, and only this answer says so.
    #[test]
    fn a_library_without_zstandard() {
        unsafe extern "system" fn nothing(_: *const Guid, _: *const Guid, _: *mut This) -> Status {
            0x8004_0111u32 as i32
        }
        let (coder, set) = (ZstandardStream::CODER, ZstandardStream::SET);
        let stream = Ref::new(ZstandardStream { coder, set, count: AtomicU32::new(1), create: nothing });
        let (none, no_size) = (null_mut(), core::ptr::null());
        let r = unsafe { (stream.table::<CoderTable>().code)(stream.0, none, none, no_size, no_size, none) };
        assert_eq!(r, E_NOTIMPL);
    }
}
