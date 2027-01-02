//! The library of 7-Zip: the one that comes with Furl, or the one that is installed on this PC. It knows more kinds of
//! archives than the one of Windows, and what that one cannot do with 7z and RAR: passwords, several volumes, rare
//! methods.
//!
//! It also packs, for systems whose own library knows nothing but DEFLATE.
//!
//! Its interfaces look like COM but need none of it: a pointer to a table of functions comes first in every object.
mod disks;

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use super::Receiver;
use super::library::{KIND_MASK, LINK, wide_at};
use super::volumes::{Known, Volumes};
use crate::archive::attributes::{A_FILE, A_FOLDER, A_LINK, HAS_MODE, REPARSE_POINT, is_device};
use crate::archive::io::{File, HAS_LINKS, HAS_MODES, Readable, disk_name};
use crate::base::heap::{self, Roomy};
use crate::base::pool::{attempt, lock};
use crate::base::system::{self, OwnedTexts, Wide};
use crate::base::{Fault, Res};
use crate::{Errc, Error, LOCKED_BY_LINUX, LOCKED_BY_WINDOWS, PACKED_BY_WINDOWS, StopToken};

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
const HAS_STREAMS: Guid = interface_id(6, 0x40);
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
struct StreamsTable {
    unknown: Unknown,
    stream: unsafe extern "system" fn(This, u32, *mut This) -> Status,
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
const FILE_SYSTEM: u32 = 24;
const BLOCK: u32 = 27;
const COMMENT: u32 = 28;
const OFFSET: u32 = 36;
const PHYSICAL: u32 = 44;
const MARKS: u32 = 47;
const UNIX_MODE: u32 = 53;
const LINK_TO: u32 = 54;
const ERROR: u32 = 55;
const VOLUME_NAME: u32 = 59;
const IS_STREAM: u32 = 63;
const FLAWS: u32 = 71;
const WARNING: u32 = 73;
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
    /// One that is not there. Whoever reads an archive in several parts asks for one more than there are, but a disk needs all of them.
    missing: Mutex<Option<String>>,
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
    odd: Option<Odd>,
}
/// The library refuses a VHDX file whose disk has an odd number of sectors. Nothing is wrong with such a disk, so it gets to see one with a sector more, in which there is nothing.
#[derive(Clone, Copy)]
struct Odd {
    /// Where the size of the disk stands in the file.
    at: u64,
    size: u64,
}
impl Odd {
    /// None for every other file.
    fn of(file: &Volumes, stop: &StopToken) -> Option<Self> {
        let read = |at: u64, size: usize| {
            let mut data = heap::filled(0, size);
            (file.read(at, &mut data, stop).ok()? == size).then_some(data)
        };
        let (at, size) = crate::image::place_of_size(&read)?;
        (size % 1024 == 512 && size.checked_add(512).is_some()).then_some(Self { at, size })
    }
    /// `data`: what stands at `from` in the file.
    fn change(self, from: u64, data: &mut [u8]) {
        for (at, byte) in (self.at..).zip((self.size + 512).to_le_bytes()) {
            if let Some(to) = at.checked_sub(from).and_then(|i| data.get_mut(usize::try_from(i).ok()?)) {
                *to = byte;
            }
        }
    }
}
impl Object for FileStream {
    const IDS: &'static [(Guid, usize)] = &[(IN, 0), (SEQUENTIAL_IN, 0)];
    fn count(&self) -> &AtomicU32 {
        &self.count
    }
}
impl FileStream {
    const TABLE: &'static InTable = &InTable { unknown: unknown::<Self, 0>(), read: Self::read, seek: Self::seek };
    fn make(file: Volumes, trouble: &Arc<Trouble>, odd: Option<Odd>) -> Ref {
        Ref::new(Self { table: Self::TABLE, count: AtomicU32::new(1), file, at: 0, trouble: trouble.clone(), odd })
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
            let data = core::slice::from_raw_parts_mut(data, size as usize);
            let mut n = o.file.read(o.at, data, &stop)?;
            if let Some(odd) = o.odd {
                odd.change(o.at, &mut data[..n]);
            }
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
            let whole = wide_at(name).unwrap_or_default();
            // Snapshots say in which folder the disk was that they belong to. Nobody looks there, but both may have been moved into this one.
            let name = whole.rsplit(['/', '\\', ':']).next().unwrap_or_default();
            let path = o.path.with_file_name(name);
            // a name like "nul" or "com1" leads to a device of this PC
            let is_file = !matches!(name, "" | "." | "..") && disk_name(name) == Path::new(name);
            if !is_file || File::open(&path).is_err() {
                lock(&o.trouble.missing).get_or_insert(name.into());
                return Ok(S_FALSE);
            }
            let file = Volumes::single(&path, &o.trouble.known)?;
            let odd = Odd::of(&file, &lock(&o.trouble.stop).clone());
            let stream = FileStream::make(file, &o.trouble, odd);
            let mut volumes = lock(&o.trouble.volumes);
            if !volumes.contains(&path) {
                volumes.push(path);
            }
            drop(volumes);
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
    /// The last one that it has begun with.
    begun: Option<u32>,
    /// It lives for longer.
    part: *const Part,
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
            let item = (*o.part).item(index);
            (*o.receiver).begin(item)?;
            (o.current, o.begun) = (Some(index), Some(index));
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
                    item,
                    at: 0,
                    end: (*o.part).most.unwrap_or(u64::MAX),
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
            let Some(index) = o.current.take() else { return Ok(S_OK) };
            let why = match result {
                DONE if o.trouble.is_doubtful.load(Ordering::Relaxed) => Some(Errc::Corrupt.into()),
                DONE => None,
                UNSUPPORTED | UNAVAILABLE => {
                    let method = (*o.part).layers.last().map(|layer| layer.text(index, METHOD)).unwrap_or_default();
                    Some(Error::unknown_method(name_of_unknown(&method), ""))
                }
                WRONG_PASSWORD => Some(Errc::WrongPassword.into()),
                _ => Some(Errc::Corrupt.into()),
            };
            (*o.receiver).end((*o.part).item(index), why.as_ref())?;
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
    /// What comes behind that isn't part of it.
    end: u64,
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
                let data = core::slice::from_raw_parts(data, size as usize);
                let data = &data[..o.end.saturating_sub(o.at).min(data.len() as u64) as usize];
                if !data.is_empty() {
                    (*o.receiver).data(o.item, o.at, data)?;
                }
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
    /// It does not stand there, but at the beginning of the last `TAIL` bytes.
    at_end: bool,
    /// If that alone could be chance.
    sure: Option<fn(&[u8]) -> bool>,
    holds: Holds,
}
/// What such a file has in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Holds {
    Files,
    /// The same, on a drive, and things of its own beside them.
    Volume,
    Partitions,
    /// A whole disk, as a single item.
    Disk,
}
const fn kind(number: u8, name: &'static str, checksums: bool, begin: &'static [u8]) -> Kind {
    kind_at(number, name, checksums, begin, 0)
}
const fn kind_at(number: u8, name: &'static str, checksums: bool, begin: &'static [u8], at: usize) -> Kind {
    Kind { number, name, checksums, begin, at, at_end: false, sure: None, holds: Holds::Files }
}
/// Of a drive or a disk, or of a file with one of these.
const fn on_disk(holds: Holds, number: u8, name: &'static str, begin: &'static [u8], at: usize) -> Kind {
    Kind { holds, ..kind_at(number, name, false, begin, at) }
}
/// The same if it says so at its end.
const fn on_disk_at_end(holds: Holds, number: u8, name: &'static str, end: &'static [u8]) -> Kind {
    Kind { at_end: true, ..on_disk(holds, number, name, end, 0) }
}
impl Kind {
    const fn if_sure(self, sure: fn(&[u8]) -> bool) -> Self {
        Self { sure: Some(sure), ..self }
    }
    /// `head`: how the file begins, `HEAD` bytes unless it is only about some of them. `tail`: its last `TAIL` bytes, or nothing if they are of no interest.
    fn is(&self, head: &[u8], tail: &[u8]) -> bool {
        let there = if self.at_end { tail } else { head.get(self.at..).unwrap_or_default() };
        !self.begin.is_empty() && there.starts_with(self.begin) && self.sure.is_none_or(|sure| sure(head))
    }
    /// Whether a partition can be one.
    fn is_volume(&self) -> bool {
        self.holds == Holds::Volume || matches!(self.name, "SQUASHFS" | "ISO" | "UDF")
    }
}
/// In the order in which they are tried. What Windows can read as well comes here only when that has failed.
const ZST: u8 = 0x0e;
static KINDS: [Kind; 42] = [
    // these can begin with anything: a disk, or what is packed in one way or another
    on_disk_at_end(Holds::Disk, 0xdc, "VHD", b"conectix"),
    on_disk_at_end(Holds::Partitions, 0xe4, "DMG", b"koly\0\0\0\x04\0\0\x02\0"),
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
    on_disk(Holds::Disk, 0xc4, "VHDX", b"vhdxfile", 0),
    on_disk(Holds::Disk, 0xc8, "VMDK", b"KDMV", 0),
    on_disk(Holds::Disk, 0xc8, "VMDK", b"# Disk DescriptorFile", 0),
    on_disk(Holds::Disk, 0xc9, "VDI", b"\x7f\x10\xda\xbe", 64),
    on_disk(Holds::Disk, 0xca, "QCOW", b"QFI\xfb", 0),
    on_disk(Holds::Disk, 0xdc, "VHD", b"conectix", 0),
    on_disk(Holds::Disk, 0xe4, "DMG", b"encrcdsa", 0),
    on_disk(Holds::Partitions, 0xcb, "GPT", b"EFI PART\0\0\x01\0", 512),
    on_disk(Holds::Partitions, 0xcb, "GPT", b"EFI PART\0\0\x01\0", 4096),
    on_disk(Holds::Volume, 0xd9, "NTFS", b"NTFS    ", 3),
    on_disk(Holds::Volume, 0xda, "FAT", b"FAT1", 54).if_sure(disks::is_fat),
    on_disk(Holds::Volume, 0xda, "FAT", b"FAT32   ", 82).if_sure(disks::is_fat),
    on_disk(Holds::Volume, 0xc7, "EXT", b"\x53\xef", 1080).if_sure(disks::is_ext),
    on_disk(Holds::Volume, 0xc3, "APFS", b"NXSB", 32),
    on_disk(Holds::Volume, 0xe3, "HFS", b"H+\0\x04", 1024),
    on_disk(Holds::Volume, 0xe3, "HFS", b"HX\0\x05", 1024),
    // the others have this mark as well
    on_disk(Holds::Partitions, 0xdb, "MBR", b"\x55\xaa", 510).if_sure(disks::is_partition_table),
    on_disk(Holds::Partitions, 0xd4, "APM", b"ER", 0).if_sure(disks::is_apple_table),
    // in case that something else comes behind their end
    on_disk(Holds::Disk, 0xdc, "VHD", b"", 0),
    on_disk(Holds::Partitions, 0xe4, "DMG", b"", 0),
];
/// For those kinds that say at their end what they are.
pub const TAIL: usize = 512;

/// What a file is, judging by how it begins, or by what is there `from` some place on.
pub fn kind_of(file: &impl Readable, from: u64) -> Option<&'static str> {
    let mut head = heap::filled(0, HEAD);
    file.read_at(from, &mut head).ok()?;
    KINDS.iter().find(|k| k.is(&head, &[])).map(|k| k.name)
}
/// Whether a file that begins and ends like this has a disk in it.
pub fn is_virtual_disk(head: &[u8], tail: &[u8]) -> bool {
    KINDS.iter().any(|k| (k.holds == Holds::Disk || k.at_end) && k.is(head, tail))
}
/// The last bytes of a file, for that. None if it does not have so many.
pub fn tail_of(file: &Volumes, stop: &StopToken) -> Res<Vec<u8>> {
    let Some(at) = file.size().checked_sub(TAIL as u64) else { return Ok(Vec::new()) };
    let mut tail = vec![0; TAIL];
    let there = file.read(at, &mut tail, stop)?;
    tail.truncate(there);
    Ok(tail)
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
    /// Why nobody can have its content, if that is so.
    pub why_not: Option<&'static str>,
}

/// An archive in a stream. The stream may be what lies in another one.
struct Layer {
    // in this order
    archive: Ref,
    _stream: Ref,
}
impl Drop for Layer {
    fn drop(&mut self) {
        unsafe { (self.archive.table::<ArchiveTable>().close)(self.archive.0) };
    }
}
impl Layer {
    fn count(&self) -> Res<u32> {
        let mut count = 0;
        let r = unsafe { (self.archive.table::<ArchiveTable>().count)(self.archive.0, &mut count) };
        if r == S_OK { Ok(count) } else { Err(Fault::Damaged) }
    }
    /// Of an item.
    fn property(&self, i: u32, id: u32) -> Value {
        let mut v = Value::new();
        let r = unsafe { (self.archive.table::<ArchiveTable>().property)(self.archive.0, i, id, &mut v) };
        if r == S_OK { v } else { Value::new() }
    }
    fn text(&self, i: u32, id: u32) -> String {
        self.property(i, id).text()
    }
    /// Of the archive itself.
    fn property_of_all(&self, id: u32) -> Value {
        let mut v = Value::new();
        let r = unsafe { (self.archive.table::<ArchiveTable>().archive_property)(self.archive.0, id, &mut v) };
        if r == S_OK { v } else { Value::new() }
    }
    fn text_of_all(&self, id: u32) -> String {
        self.property_of_all(id).text()
    }
    /// Whether something is missing or makes no sense, apart from the contents of single items.
    fn is_damaged(&self) -> bool {
        // headers, encrypted ones, no beginning, no end, data, checksum
        const DAMAGE: u64 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 5 | 1 << 9 | 1 << 10;
        self.property_of_all(FLAWS).number().unwrap_or(0) & DAMAGE != 0
    }
    fn item(&self, i: u32) -> Item {
        let property = |id: u32| self.property(i, id);
        let attributes = property(ATTRIBUTES).number().unwrap_or(0) as u32;
        // Without a mark the upper half may be more attributes of Windows, and some of these look like a device. They never look like the other kinds.
        let above = attributes >> 16;
        let is_mode = attributes & HAS_MODE != 0 || matches!(above & KIND_MASK, A_FILE | A_FOLDER | A_LINK);
        let unix_mode = property(UNIX_MODE).number().map(|mode| mode as u32);
        let mode = unix_mode.unwrap_or(if is_mode { above } else { 0 });
        let (leads_to, size) = (property(LINK_TO).text(), property(SIZE).number());
        // these are extracted like files
        let has_target = HAS_LINKS && mode & KIND_MASK == LINK && leads_to.is_empty() && size.unwrap_or(0) != 0;
        Item {
            name: property(PATH).text(),
            folder: property(IS_FOLDER).yes(),
            // some entries only say that a file has to go
            link: !leads_to.is_empty()
                || (mode & KIND_MASK == LINK && !has_target)
                || attributes & REPARSE_POINT != 0
                || property(REMOVES).yes(),
            device: size.unwrap_or(0) == 0 && is_device(mode),
            encrypted: property(ENCRYPTED).yes(),
            size,
            packed: property(PACKED).number().unwrap_or(0),
            checksum: property(CHECKSUM).number().unwrap_or(0) as u32,
            block: property(BLOCK).number(),
            modified: property(MODIFIED).number().unwrap_or(0),
            // some only tell the mode
            attributes: if HAS_MODES && mode != 0 { attributes & 0x7fff | HAS_MODE | mode << 16 } else { attributes },
            why_not: None,
        }
    }
}

/// Some of the items: those that come out of the same archive.
struct Part {
    /// The first one of them in `Opened::items`.
    first: u32,
    /// What they are called there, in their order. Empty: these are all it has.
    numbers: Vec<u32>,
    /// Each lies in the one before it, and the last one has the items. None: it is a folder that is nowhere else.
    layers: Vec<Layer>,
    /// The library gives more of the only item than there is, see `Odd`.
    most: Option<u64>,
}
impl Drop for Part {
    fn drop(&mut self) {
        while self.layers.pop().is_some() {}
    }
}
impl Part {
    /// Which one of ours that is.
    fn item(&self, number: u32) -> u32 {
        let place = if self.numbers.is_empty() { number } else { self.numbers.partition_point(|&n| n < number) as u32 };
        self.first + place
    }
    /// The one that is called so there.
    fn number(&self, item: u32) -> u32 {
        let place = item - self.first;
        if self.numbers.is_empty() { place } else { self.numbers[place as usize] }
    }
    /// All of an archive.
    fn whole(layer: Layer, stop: &StopToken) -> Res<(Vec<Item>, Vec<Self>)> {
        let count = layer.count()?;
        let mut items = heap::list(count as usize);
        for i in 0..count {
            stop_now_and_then(i, stop)?;
            items.push(layer.item(i));
        }
        Ok((items, vec![Self { first: 0, numbers: Vec::new(), layers: vec![layer], most: None }]))
    }
    /// The files of a drive, all of them below `folder`. None if there are none.
    fn of_volume(
        layers: Vec<Layer>, kind: &Kind, folder: &str, items: &mut Vec<Item>, stop: &StopToken,
    ) -> Res<Option<Self>> {
        let layer = layers.last().unwrap();
        let (first, count) = (items.len() as u32, layer.count()?);
        let mut numbers = heap::list(count as usize);
        let has_root = kind.name == "HFS";
        for i in 0..count {
            stop_now_and_then(i, stop)?;
            // the second contents of a file
            if layer.property(i, IS_STREAM).yes() {
                continue;
            }
            let mut item = layer.item(i);
            if disks::is_for_the_system(&item) {
                continue;
            }
            // drives of Apple begin with a folder that is called like themselves, which is no use below one of that name
            if !folder.is_empty() && has_root {
                match item.name.split_once(['/', '\\']) {
                    Some((_, rest)) => item.name = rest.into(),
                    None => continue,
                }
            }
            item.name.insert_str(0, folder);
            if !item.folder && item.size.unwrap_or(0) != 0 {
                item.why_not = why_not(item.attributes);
                item.link &= item.why_not.is_none();
                let is_locked = || layer.text(i, MARKS).split(' ').any(|mark| mark == "ENCRYPT");
                if kind.name == "EXT" && !item.link && is_locked() {
                    item.why_not = Some(LOCKED_BY_LINUX);
                }
            }
            // there is no password for that
            item.encrypted = false;
            items.add(item);
            numbers.push(i);
        }
        Ok((!numbers.is_empty()).then_some(Self { first, numbers, layers, most: None }))
    }
}
/// Why the content of a file of Windows is not what would come out.
const fn why_not(attributes: u32) -> Option<&'static str> {
    const LOCKED: u32 = 0x4000;
    // a link has no size
    match attributes {
        x if x & LOCKED != 0 => Some(LOCKED_BY_WINDOWS),
        x if x & REPARSE_POINT != 0 => Some(PACKED_BY_WINDOWS),
        _ => None,
    }
}
const NOT_CLOSED: &str = "This virtual disk was in use when it was copied, or wasn't closed properly, so the latest changes may be missing. \
                          To get everything, shut down the virtual PC that uses it, or mount the disk once in Windows.";
/// There can be millions of items.
fn stop_now_and_then(i: u32, stop: &StopToken) -> Res {
    if i % 1024 == 0 && stop.stopped() { Err(Fault::Cancelled) } else { Ok(()) }
}

/// An archive that the library has opened.
pub struct Opened {
    pub items: Vec<Item>,
    /// The names are encrypted as well, so nobody could have opened it with a wrong password.
    pub proves_password: bool,
    pub format_name: &'static str,
    /// Of a disk or a drive, where most of the space may be free.
    pub is_disk: bool,
    pub comment: String,
    /// For the contents of items.
    pub has_checksums: bool,
    /// Whether something is missing or makes no sense, apart from the contents of single items.
    pub is_damaged: bool,
    /// See `ArchiveInfo::flaw`.
    pub flaw: &'static str,
    /// It has a program in front of it, which unpacks it.
    pub in_program: bool,
    /// How far the file has been read.
    pub position: Arc<AtomicU64>,
    password: String,
    trouble: Arc<Trouble>,
    // In this order.
    parts: Vec<Part>,
    _opening: Ref,
}
// The library does not care which thread it is used by, only that it is one at a time.
unsafe impl Send for Opened {}
impl Opened {
    /// The files that it lies in, but for the first one.
    pub fn volumes(&self) -> Vec<PathBuf> {
        lock(&self.trouble.volumes).clone()
    }
    /// Unpacks some items; their numbers must be in order.
    pub fn extract(&mut self, items: &[u32], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        let (mut left, mut result) = (items, Ok(()));
        for k in 0..self.parts.len() {
            let end = self.parts.get(k + 1).map_or(u32::MAX, |next| next.first);
            let (its, others) = left.split_at(left.partition_point(|&i| i < end));
            left = others;
            match self.extract_from(&self.parts[k], its, receiver, stop) {
                // the other ones are none the worse for it
                Err(Fault::Damaged) => result = Err(Fault::Damaged),
                done => done?,
            }
        }
        result
    }
    /// A file that lies where the disk image is damaged ends all of it for the library. Then this goes on behind that one: first with a single file, and as long as that goes well with twice as many each time. Whoever began with all
    /// that are left every time would never come to an end if there are many.
    fn extract_from(&self, part: &Part, items: &[u32], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        let (mut left, mut some) = (items, items.len());
        while !left.is_empty() {
            let (now, later) = left.split_at(some.min(left.len()));
            let (done, begun) = self.extract_some(part, now, receiver, stop);
            match done {
                Err(Fault::Damaged) if self.is_disk => {
                    // it has stopped in this one, unless that was over already: then the next one cannot even be begun
                    let (bad, is_over) = begun.unwrap_or((now[0], true));
                    let mut behind = now.partition_point(|&i| i <= bad);
                    if !is_over {
                        receiver.end(bad, Some(&Errc::Corrupt.into()))?;
                    } else if begun.is_none() {
                        receiver.begin(bad)?;
                        receiver.end(bad, Some(&Errc::Corrupt.into()))?;
                    }
                    behind = behind.max(1);
                    (left, some) = (&left[behind..], 1);
                }
                done => {
                    done?;
                    (left, some) = (later, some.saturating_mul(2));
                }
            }
        }
        Ok(())
    }
    /// Also returns which one of ours it has begun with last, and whether that came to its end.
    fn extract_some(
        &self, part: &Part, items: &[u32], receiver: &mut dyn Receiver, stop: &StopToken,
    ) -> (Res, Option<(u32, bool)>) {
        let Some(layer) = part.layers.last() else {
            let done = items.iter().try_for_each(|&i| receiver.begin(i).and_then(|()| receiver.end(i, None)));
            return (done, None);
        };
        let numbers: Vec<u32> = heap::gather(items.iter().map(|&i| part.number(i)));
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
            begun: None,
            part,
        });
        let (a, n) = (&layer.archive, numbers.len() as u32);
        let r = unsafe { (a.table::<ArchiveTable>().extract)(a.0, numbers.as_ptr(), n, 0, callback.0) };
        *lock(&self.trouble.stop) = StopToken::new();
        let o = unsafe { object::<Extraction, 0>(callback.0) };
        let begun = o.begun.map(|number| (part.item(number), o.current.is_none()));
        let done = match r {
            S_OK => Ok(()),
            E_OUTOFMEMORY => Err(Fault::NoMemory),
            _ => Err(Fault::Damaged),
        };
        (self.trouble.check().and(done), begun)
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
    /// Its version is at least this one: 26.01.
    reads_disks: bool,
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
        Some(Self {
            create: unsafe { library.find(c"CreateObject") }?,
            reads_disks: Self::is_safe_with_disks(&library),
        })
    }
    /// What an NTFS drive says of itself could make versions before 26.01 write where they should not (CVE-2026-48095). An old one may be installed on this PC, and `furl.exe` alone takes that. Linux distributions
    /// correct such things without a new number.
    fn is_safe_with_disks(library: &system::Library) -> bool {
        type GetProperty = unsafe extern "system" fn(u32, *mut Value) -> Status;
        const VERSION: u32 = 1;
        let mut v = Value::new();
        let asked = unsafe { library.find::<GetProperty>(c"GetModuleProp") }.map(|get| unsafe { get(VERSION, &mut v) });
        !cfg!(windows) || (asked == Some(S_OK) && v.number().is_some_and(|version| version >= 26 << 16 | 1))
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
            end: u64::MAX,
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

    /// Opens what a stream has in it as an archive of this kind. None if it is none.
    fn layer(&self, kind: &Kind, stream: Ref, opening: &Ref, trouble: &Trouble) -> Res<Option<Layer>> {
        let mut made = null_mut();
        if unsafe { (self.create)(&format_id(kind.number), &IN_ARCHIVE, &mut made) } < 0 || made.is_null() {
            return Ok(None);
        }
        let layer = Layer { archive: Ref(made), _stream: stream };
        if kind.name == "7z" {
            self.offer_codecs(&layer.archive);
        }
        let before = 0;
        let open = unsafe { layer.archive.table::<ArchiveTable>() }.open;
        let r = unsafe { open(layer.archive.0, layer._stream.0, &before, opening.0) };
        trouble.check()?;
        match r {
            S_OK => Ok(Some(layer)),
            // the list of a drive with millions of files
            E_OUTOFMEMORY if kind.holds != Holds::Files => Err(Fault::NoMemory),
            _ => Ok(None),
        }
    }

    pub fn open(&self, path: &Path, password: &str, known: &Arc<Known>, stop: &StopToken) -> Res<Opened> {
        let error = |code| Error::new(code, "", path);
        let trouble = Trouble::about(known, stop);
        let mut head = vec![0; HEAD];
        let file = Volumes::open(path, known)?.without_program()?;
        file.read(0, &mut head, stop)?;
        let tail = tail_of(&file, stop)?;
        let (in_program, size) = (file.has_program(), file.size());
        let odd = Odd::of(&file, stop);
        drop(file);
        let file = || Ok(FileStream::make(Volumes::open(path, known)?.without_program()?, &trouble, odd));
        let extension = Volumes::name(path).extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let asked = Arc::new(AtomicBool::new(false));
        let (mut found, is_cut) = (None, Cell::new(false));
        for kind in &KINDS {
            is_cut.set(false);
            if !(kind.is(&head, &tail) || (kind.begin.is_empty() && extension == kind.name.to_ascii_lowercase())) {
                continue;
            }
            *lock(&trouble.refused_is) = match kind.name {
                "XZ" | "ZSTD" | "GZIP" | "BZIP2" => Meaning::End,
                "SQUASHFS" | "CHM" | "DMG" | "QCOW" => Meaning::LossOfTheRest,
                // if its pieces are packed
                "VMDK" if head[10] & 1 != 0 => Meaning::LossOfTheRest,
                _ if kind.checksums => Meaning::Damage,
                _ => Meaning::Loss,
            };
            let password = Password { text: password.into(), asked: asked.clone() };
            let opening = Opening::make(path, password, &trouble);
            if kind.holds != Holds::Files && !self.reads_disks {
                let detail =
                    "To open disk images, Furl needs the 7z.dll that comes with it. The one it found is too old.";
                return Err(Error::new(Errc::Unsupported, detail, path).into());
            }
            let all = if kind.holds == Holds::Files {
                self.layer(kind, file()?, &opening, &trouble)?.map(|layer| Part::whole(layer, stop)).transpose()
            } else {
                let (head, file, opening, trouble, is_cut) = (&head[..], &file, &opening, &trouble, &is_cut);
                let odd = odd.map(|x| x.size);
                disks::Disk { library: self, path, kind, head, size, odd, file, opening, trouble, is_cut }.open(stop)
            };
            // it is one, and cannot be listed
            let all =
                all.map_err(|fault| if matches!(fault, Fault::Damaged) { error(Errc::Corrupt).into() } else { fault })?;
            if let Some((items, parts)) = all {
                found = Some((kind, items, parts, opening));
                break;
            }
        }
        let Some((kind, items, parts, opening)) = found else {
            // names can be encrypted as well: then it is the password that decides whether it is an archive
            return Err(error(match (asked.load(Ordering::Relaxed), password.is_empty()) {
                (true, true) => Errc::PasswordRequired,
                (true, false) => Errc::WrongPassword,
                _ => Errc::NotAnArchive,
            })
            .into());
        };
        // In what the disk has refused could have been more items. Of a disk the others are none the worse for it.
        let is_doubtful = trouble.is_doubtful.load(Ordering::Relaxed);
        if kind.holds != Holds::Files {
            trouble.is_doubtful.store(false, Ordering::Relaxed);
        }
        let layers = || parts.iter().flat_map(|part| &part.layers);
        // Of disks the library says it in words if something is wrong: files without a folder, or a table that makes no sense.
        let told: Vec<String> = if kind.holds == Holds::Files {
            Vec::new()
        } else {
            layers()
                .flat_map(|layer| [ERROR, WARNING].map(|id| layer.text_of_all(id)))
                .filter(|x| !x.is_empty())
                .collect()
        };
        // Then the library reads zeros there. Whatever lies in front of that place is right.
        let outermost = parts.iter().find_map(|part| part.layers.first()).filter(|_| kind.holds != Holds::Files);
        let is_cut =
            is_cut.get() || outermost.and_then(|x| x.property_of_all(PHYSICAL).number()).is_some_and(|all| all > size);
        let is_damaged = is_doubtful
            || is_cut
            || !told.is_empty()
            || (kind.name == "QCOW" && disks::is_damaged_qcow(&head))
            || layers().any(Layer::is_damaged);
        let is_open = told.iter().any(|x| x.contains(disks::NOT_CLOSED));
        let itself = parts.first().filter(|_| kind.holds == Holds::Files).and_then(|part| part.layers.first());
        Ok(Opened {
            items,
            proves_password: asked.load(Ordering::Relaxed),
            // nobody knows the tables by their names
            format_name: if matches!(kind.name, "GPT" | "MBR" | "APM") { "Disk image" } else { kind.name },
            is_disk: kind.holds != Holds::Files,
            comment: itself.map(|layer| layer.text_of_all(COMMENT)).unwrap_or_default(),
            // the library looks at them when it extracts an item as a whole, but not for whoever reads in it
            has_checksums: kind.checksums && parts.iter().all(|part| part.layers.len() == 1),
            is_damaged,
            flaw: if is_open { NOT_CLOSED } else { "" },
            in_program,
            position: trouble.position.clone(),
            password: password.into(),
            trouble,
            parts,
            _opening: opening,
        })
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
