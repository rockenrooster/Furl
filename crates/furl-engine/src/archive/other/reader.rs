//! Goes through an archive of another kind from its beginning to its end, with the library of the system.
use core::ffi::{c_int, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU64, Ordering};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use super::Receiver;
use super::library::*;
use super::lz4::{Lz4, is_lz4, skipped_in_front};
use super::seven_zip::SevenZip;
use super::volumes::{Known, Volumes};
use super::zip::crc32;
use crate::archive::attributes::{HIDDEN, READ_ONLY, SYSTEM, from_mode};
use crate::archive::ends::ends_early;
use crate::archive::index::path_is_plain;
use crate::archive::io::{HAS_LINKS, HAS_MODES, name_from_outside};
use crate::archive::tar;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{attempt, lock, wait};
use crate::base::system::{encoded, old_code_pages};
use crate::base::{Fault, Res};
use crate::codec::deflate::{BitSource, Inflater, Portions};
use crate::{Errc, Error, Format, StopToken, find_format};

// Numbers of formats ...
const BASE: c_int = 0xff_0000 | 0x10_0000;
const CPIO: c_int = 0x1_0000;
const TAR: c_int = 0x3_0000;
const ISO: c_int = 0x4_0000;
const ZIP: c_int = 0x5_0000;
const EMPTY: c_int = 0x6_0000;
const AR: c_int = 0x7_0000;
const RAW: c_int = 0x9_0000;
const XAR: c_int = 0xa_0000;
const LHA: c_int = 0xb_0000;
const CAB: c_int = 0xc_0000;
const RAR: c_int = 0xd_0000;
const SEVEN_ZIP: c_int = 0xe_0000;
const WARC: c_int = 0xf_0000;
const RAR5: c_int = 0x10_0000;
// ... and filters.
const NONE: c_int = 0;
const GZIP: c_int = 1;
const BZIP2: c_int = 2;
const COMPRESS: c_int = 3;
const LZMA: c_int = 5;
const XZ: c_int = 6;
const RPM: c_int = 8;
const LZIP: c_int = 9;
const LZ4: c_int = 13;
const ZSTD: c_int = 14;

fn filter_name(filter: c_int) -> &'static str {
    match filter {
        GZIP => "GZIP",
        BZIP2 => "BZIP2",
        COMPRESS => "COMPRESS",
        LZMA => "LZMA",
        XZ => "XZ",
        LZIP => "LZIP",
        LZ4 => "LZ4",
        ZSTD => "ZSTD",
        _ => "",
    }
}

/// Nobody has ever laid down which bytes a password with letters beyond ASCII stands for. These are the ways it is done,
/// the one that programs for Windows use for ZIP files first, if it can express all letters.
pub fn password_bytes(password: &str) -> Vec<Vec<u8>> {
    let mut ways: Vec<Vec<u8>> = Vec::new();
    let [ansi, oem] = old_code_pages();
    for way in [encoded(password, ansi), Some(password.into()), encoded(password, oem)].into_iter().flatten() {
        if !ways.contains(&way) {
            ways.push(way);
        }
    }
    ways
}
/// For the library, with a zero at the end.
pub fn password_strings(password: &str) -> Vec<Vec<u8>> {
    let mut ways = password_bytes(password);
    ways.iter_mut().for_each(|s| s.push(0));
    ways
}

pub fn from_utf8(s: &[u8]) -> Option<String> {
    core::str::from_utf8(s).ok().map(str::to_string)
}

// ---- what comes before the library

/// Unpacks a file as a whole before the library sees it.
pub trait Unpacker {
    /// The next stretch of the content, empty at the end.
    fn next(&mut self) -> Res<&[u8]>;
    /// How much of the file has been read, if it reads it itself.
    fn position(&self) -> Option<u64> {
        None
    }
    /// Whether something in what has been unpacked so far had no checksum.
    fn lacks_checksums(&self) -> bool {
        false
    }
    /// After an error: whether the file just ends there, or the disk refuses the rest. None if it can't tell.
    fn is_cut_off(&self) -> Option<bool> {
        None
    }
}

/// The archive file, bit by bit.
struct Input {
    file: Arc<Volumes>,
    at: Arc<AtomicU64>,
    buffer: Vec<u8>,
    stop: StopToken,
    /// It is packed as a whole: what comes behind a place that the disk refuses makes no sense any more.
    ends_at_refused: bool,
}
impl Portions for Input {
    fn next(&mut self) -> Res<&[u8]> {
        if self.stop.stopped() {
            return Err(Fault::Cancelled);
        }
        let at = self.at.load(Ordering::Relaxed);
        let mut n = self.file.read(at, &mut self.buffer, &self.stop)?;
        if self.ends_at_refused
            && let Some(refused) = self.file.first_refused(at..at + n as u64)
        {
            n = (refused - at) as usize;
            if n == 0 {
                return Err(Fault::DiskFailed);
            }
        }
        self.at.fetch_add(n as u64, Ordering::Relaxed);
        Ok(&self.buffer[..n])
    }
}

/// The library unpacks GZIP as well, but does not look at the checksums. So this is done here, and the library gets what is
/// inside.
struct Gunzip {
    file: Arc<Volumes>,
    input: BitSource<'static>,
    inflate: Inflater,
    first: bool,
    inside: bool,
    ended: bool,
    /// Why it can't go on. What was unpacked before that is handed over first.
    broken: Option<Fault>,
    crc: u32,
    size: u32,
}
impl Gunzip {
    /// Whoever unpacks what is damaged can lose the way, and then also comes to the end of the file. The last thing in there is how large all of it is unpacked. If that is about as much as has come out,
    /// nothing is missing.
    fn has_its_end(&self) -> bool {
        let mut said = [0; 4];
        let at = self.file.size().saturating_sub(4);
        if !self.file.read(at, &mut said, &StopToken::new()).is_ok_and(|n| n == 4) {
            return false;
        }
        let away = u32::from_le_bytes(said).wrapping_sub(self.size);
        // more than this would often be right by chance, where these are any four bytes of a file that is cut off
        const MOST: u32 = 16 << 20;
        away.min(away.wrapping_neg()) <= (self.size / 4).min(MOST)
    }
    fn new(input: Input) -> Self {
        let file = input.file.clone();
        let (input, inflate) = (BitSource::new(input), Inflater::new(false));
        Self { file, input, inflate, first: true, inside: false, ended: false, broken: None, crc: 0, size: 0 }
    }
    fn byte(&mut self) -> Res<u8> {
        self.input.byte().ok_or_else(|| self.input.fault())
    }
    fn skip(&mut self, n: usize) -> Res {
        (0..n).try_for_each(|_| self.byte().map(|_| ()))
    }
    fn number(&mut self) -> Res<u32> {
        if self.input.need(32) { Ok(self.input.take(32)) } else { Err(self.input.fault()) }
    }
    /// There can be several, one behind the other. Behind the last one only zeros may follow: they fill up tapes.
    fn begin_member(&mut self) -> Res<bool> {
        let first = core::mem::replace(&mut self.first, false);
        let mut c = self.input.byte();
        while !first && c == Some(0) {
            c = self.input.byte();
        }
        let Some(c) = c else {
            return match self.input.fault() {
                Fault::Damaged if !first => Ok(false), // it just ends
                fault => Err(fault),
            };
        };
        if c != 0x1f || self.byte()? != 0x8b || self.byte()? != 8 {
            return Err(Fault::Damaged);
        }
        let flags = self.byte()?;
        if flags & 0xe0 != 0 {
            return Err(Fault::Damaged);
        }
        self.skip(6)?; // time, strength, system
        if flags & 4 != 0 {
            let size = u16::from_le_bytes([self.byte()?, self.byte()?]);
            self.skip(size.into())?;
        }
        for text in [8, 16] {
            // name, comment
            while flags & text != 0 && self.byte()? != 0 {}
        }
        if flags & 2 != 0 {
            self.skip(2)?;
        }
        Ok(true)
    }
}
impl Unpacker for Gunzip {
    fn is_cut_off(&self) -> Option<bool> {
        let is_refused = self.file.first_refused(0..self.file.size()).is_some();
        Some(self.input.has_ended() && (is_refused || !self.has_its_end()))
    }
    fn next(&mut self) -> Res<&[u8]> {
        while !self.ended && self.broken.is_none() {
            if !self.inside {
                if !self.begin_member()? {
                    self.ended = true;
                    break;
                }
                self.inflate = Inflater::new(false);
                self.inside = true;
                (self.crc, self.size) = (0, 0);
            }
            let data = match self.inflate.next(&mut self.input) {
                // If the file is cut off or the disk refuses the rest, everything before that is right. Damage in the middle is only noticed some way behind it.
                Err(fault @ (Fault::Damaged | Fault::DiskFailed)) if self.input.has_ended() => {
                    self.broken = Some(fault);
                    self.inflate.so_far()
                }
                data => data?,
            };
            if !data.is_empty() {
                self.crc = crc32(self.crc, data);
                self.size = self.size.wrapping_add(data.len() as u32);
                // the checker does not see that nothing else borrows it when this returns
                return Ok(unsafe { &*core::ptr::from_ref(data) });
            }
            if self.broken.is_some() {
                break;
            }
            self.input.to_byte_border();
            if self.number()? != self.crc || self.number()? != self.size {
                return Err(Fault::Damaged);
            }
            self.inside = false;
        }
        self.broken.clone().map_or(Ok(&[]), Err)
    }
}
/// Whether a GZIP file ends in the middle of what is packed.
pub fn gzip_ends_early(path: &Path, stop: &StopToken) -> Res<bool> {
    let file = Arc::new(Volumes::single(path, &Arc::default())?);
    let (at, buffer) = (Arc::default(), heap::filled(0, 256 << 10));
    let mut gunzip = Gunzip::new(Input { file, at, buffer, stop: stop.clone(), ends_at_refused: true });
    loop {
        match gunzip.next() {
            Ok([]) => return Ok(false),
            Ok(_) => {}
            Err(Fault::Damaged) => return Ok(gunzip.is_cut_off() == Some(true)),
            Err(fault) => return Err(fault),
        }
    }
}

/// Windows' library unpacks XZ and BZIP2 with a single thread, if at all, that of 7-Zip with many. It hands over what it has, while the
/// reader wants to fetch it. So it works on a thread of its own, some way ahead.
struct Fetched {
    ahead: Arc<Ahead>,
    now: Vec<u8>,
    position: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}
#[derive(Default)]
struct Ahead {
    state: Mutex<Waiting>,
    ready: Condvar,
    room: Condvar,
}
#[derive(Default)]
struct Waiting {
    data: VecDeque<Vec<u8>>,
    held: usize,
    ended: Option<Res>,
    given_up: bool,
}
impl Fetched {
    const MOST: usize = 64 << 20;

    fn new(library: &'static SevenZip, path: &Path, known: &Arc<Known>, stop: &StopToken) -> Res<Self> {
        let mut opened = library.open(path, "", known, stop)?;
        if opened.items.len() != 1 {
            return Err(Error::new(Errc::Unsupported, "", path).into());
        }
        struct Collect(Arc<Ahead>);
        impl Receiver for Collect {
            fn begin(&mut self, _: u32) -> Res {
                Ok(())
            }
            fn data(&mut self, _: u32, _: u64, data: &[u8]) -> Res {
                let mut s = lock(&self.0.state);
                while s.held >= Fetched::MOST && !s.given_up {
                    s = wait(&self.0.room, s);
                }
                if s.given_up {
                    return Err(Fault::Cancelled);
                }
                let data = heap::copy_of(data);
                s.held += data.len();
                s.data.push_back(data);
                self.0.ready.notify_one();
                Ok(())
            }
            fn end(&mut self, _: u32, why: Option<&Error>) -> Res {
                why.map_or(Ok(()), |_| Err(Fault::Damaged))
            }
        }
        let (ahead, position, stop) = (Arc::<Ahead>::default(), opened.position.clone(), stop.clone());
        let mut to = Collect(ahead.clone());
        let work = move || {
            let r = attempt(|| opened.extract(&[0], &mut to, &stop));
            drop(opened);
            lock(&to.0.state).ended = Some(r);
            to.0.ready.notify_all();
        };
        let thread = std::thread::Builder::new().name("furl fetch".into()).spawn(work);
        let thread = Some(thread.map_err(|_| Fault::NoMemory)?);
        Ok(Self { ahead, now: Vec::new(), position, thread })
    }
}
impl Drop for Fetched {
    fn drop(&mut self) {
        lock(&self.ahead.state).given_up = true;
        self.ahead.room.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Unpacker for Fetched {
    fn next(&mut self) -> Res<&[u8]> {
        let mut s = lock(&self.ahead.state);
        loop {
            if let Some(data) = s.data.pop_front() {
                s.held -= data.len();
                self.now = data;
                self.ahead.room.notify_one();
                return Ok(&self.now);
            }
            if let Some(end) = &s.ended {
                return end.clone().map(|()| &[][..]);
            }
            s = wait(&self.ahead.ready, s);
        }
    }
    fn position(&self) -> Option<u64> {
        Some(self.position.load(Ordering::Relaxed))
    }
}

/// Something unpacked whose beginning has been looked at.
struct Begun {
    first: Vec<u8>,
    is_handed_on: bool,
    /// How it ended if there was no more than that.
    ended: Option<Res>,
    rest: Box<dyn Unpacker>,
}
impl Begun {
    fn new(mut rest: Box<dyn Unpacker>) -> Self {
        let (mut first, mut ended) = (Vec::new(), None);
        // The pieces can be small, and it takes a whole header to know a TAR archive.
        while first.len() < tar::BLOCK && ended.is_none() {
            match rest.next() {
                Ok([]) => ended = Some(Ok(())),
                Ok(more) => first.add_all(more),
                Err(fault) => ended = Some(Err(fault)),
            }
        }
        Self { first, is_handed_on: false, ended, rest }
    }
    /// For Windows or for Linux. A TAR archive begins with the name of its first file, which can be anything.
    fn is_program(&self) -> bool {
        (self.first.starts_with(b"MZ") || self.first.starts_with(b"\x7fELF")) && !tar::begins(&self.first)
    }
}
impl Unpacker for Begun {
    fn is_cut_off(&self) -> Option<bool> {
        self.rest.is_cut_off()
    }
    fn lacks_checksums(&self) -> bool {
        self.rest.lacks_checksums()
    }
    fn next(&mut self) -> Res<&[u8]> {
        if !core::mem::replace(&mut self.is_handed_on, true) && !self.first.is_empty() {
            return Ok(&self.first);
        }
        match &self.ended {
            Some(ended) => ended.clone().map(|()| &[][..]),
            None => self.rest.next(),
        }
    }
    fn position(&self) -> Option<u64> {
        self.rest.position()
    }
}

/// What the library itself unpacks. It stops where the archive inside ends, but the checksum stands behind all that may
/// follow. So one of its kind unpacks everything, and another one reads the archive.
struct Whole {
    reader: Reader,
    ended: bool,
}
impl Whole {
    fn new(path: &Path, known: &Arc<Known>, stop: &StopToken) -> Res<Self> {
        let mut reader = Reader::open(path, "", known, stop, Manner { one_file: true, ..Default::default() })?;
        let ended = !reader.next()?;
        Ok(Self { reader, ended })
    }
}
impl Unpacker for Whole {
    fn next(&mut self) -> Res<&[u8]> {
        if self.ended {
            return Ok(&[]);
        }
        let data = self.reader.stretch()?;
        self.ended = data.is_empty();
        Ok(data)
    }
    fn position(&self) -> Option<u64> {
        Some(self.reader.position())
    }
}

// ---- the archive

#[derive(Clone, Copy, Default, Debug)]
pub struct Manner {
    /// Names that do not say what they are written in are not in UTF-8 but in the character set of the command line, as they
    /// were in the past.
    pub old_names: bool,
    /// What is packed, or the file itself, whatever it looks like.
    pub one_file: bool,
    /// A ZIP file from front to back, as the directory at its end is not its own.
    pub no_directory: bool,
}

/// Looks for a header behind the end of a TAR archive, where only zeros should be.
#[derive(Default)]
struct Behind {
    at: u64,
    block: Vec<u8>,
    /// Whether the first thing that is there is one. None as long as there was nothing.
    found: Option<bool>,
}
impl Behind {
    fn from(at: u64) -> Self {
        Self { at, ..Default::default() }
    }
    fn look(&mut self, mut data: &[u8]) {
        while !data.is_empty() && self.found.is_none() {
            // they begin at every 512th byte
            let inside = (self.at % tar::BLOCK as u64) as usize;
            let (part, rest) = data.split_at(data.len().min(tar::BLOCK - inside));
            if self.block.len() == inside {
                self.block.add_all(part);
            }
            self.at += part.len() as u64;
            data = rest;
            if self.at.is_multiple_of(tar::BLOCK as u64) {
                if self.block.iter().any(|b| *b != 0) {
                    self.found = Some(self.block.len() == tar::BLOCK && tar::begins(&self.block));
                }
                self.block.clear();
            }
        }
    }
}

/// What the callbacks need. It stays where it is as long as the library may call.
struct Source {
    input: Input,
    /// If something else comes before the library.
    unpacker: Option<Box<dyn Unpacker>>,
    /// How much the library has got from there, and the last stretch, which stays where it is until the next one comes.
    handed: u64,
    last: (*const u8, usize),
    fault: Option<Fault>,
    /// Why what is packed ends too early, if the library has come that far.
    ended: Option<Fault>,
}
unsafe extern "C" fn read(_: *mut Handle, this: *mut c_void, data: *mut *const c_void) -> i64 {
    let s = &mut *this.cast::<Source>();
    if s.ended.is_some() {
        return 0;
    }
    let (input, unpacker) = (&mut s.input, &mut s.unpacker);
    let r = attempt(|| {
        let bytes = match unpacker {
            Some(unpacker) => unpacker.next()?,
            None => input.next()?,
        };
        s.handed += bytes.len() as u64;
        s.last = (bytes.as_ptr(), bytes.len());
        *data = bytes.as_ptr().cast();
        Ok(bytes.len() as i64)
    });
    r.unwrap_or_else(|fault| {
        // To find out what this is the library looks far ahead, and would not even begin with a small file whose end is missing or damaged. So for the library it just ends there, and whoever comes to that place hears why.
        if s.unpacker.is_some() && s.handed != 0 && matches!(fault, Fault::Damaged | Fault::DiskFailed) {
            s.ended = Some(fault);
            return 0;
        }
        s.fault = Some(fault);
        FATAL.into()
    })
}
unsafe extern "C" fn seek(_: *mut Handle, this: *mut c_void, offset: i64, whence: c_int) -> i64 {
    let input = &(*this.cast::<Source>()).input;
    let from = match whence {
        0 => 0,
        1 => input.at.load(Ordering::Relaxed) as i64,
        _ => input.file.size() as i64,
    };
    // before the beginning is an error, behind the end is not: nothing is there to be read
    if offset < -from || offset > 1 << 60 {
        return FATAL.into();
    }
    input.at.store((from + offset) as u64, Ordering::Relaxed);
    from + offset
}
unsafe extern "C" fn skip(_: *mut Handle, this: *mut c_void, n: i64) -> i64 {
    let input = &(*this.cast::<Source>()).input;
    let left = input.file.size().saturating_sub(input.at.load(Ordering::Relaxed));
    let step = (n.max(0) as u64).min(left);
    input.at.fetch_add(step, Ordering::Relaxed);
    step as i64
}

pub struct Reader {
    lib: &'static Library,
    path: PathBuf,
    source: Box<Source>,
    /// What the unpacker takes off.
    filter: c_int,
    a: *mut Handle,
    entry: *mut EntryHandle,
    one_file: bool,
    lost: bool,
    damaged: bool,
    more_behind: bool,
    has_password: bool,
    first: bool,
    /// It says that it is packed in a way that the library does not know, and nobody else has unpacked it: the reason.
    still_packed: Option<Errc>,
}
impl Drop for Reader {
    fn drop(&mut self) {
        if !self.a.is_null() {
            unsafe { (self.lib.read_free)(self.a) };
        }
    }
}

fn unsupported(path: &Path) -> Error {
    Error::unknown_method(None, path)
}

impl Reader {
    pub fn open(path: &Path, password: &str, known: &Arc<Known>, stop: &StopToken, manner: Manner) -> Res<Self> {
        Library::get()?;
        let file = Volumes::open(path, known)?;
        let file = if manner.no_directory { file.behind_program()? } else { file };
        Self::of(file, path, password, known, stop, manner)
    }
    /// The same if somebody has opened the file already, or only a part of it counts.
    pub fn of(
        file: Volumes, path: &Path, password: &str, known: &Arc<Known>, stop: &StopToken, manner: Manner,
    ) -> Res<Self> {
        let (lib, file) = (Library::get()?, Arc::new(file));
        let mut head = [0; 6];
        let there = file.read(skipped_in_front(|at, to| file.read(at, to, stop))?, &mut head, stop)?;
        let begins = |with: &[u8]| head[..there].starts_with(with);
        let packed = [&b"\x1f\x8b"[..], b"\x1f\x9d", b"BZh", b"\xfd7zXZ\0", b"\x28\xb5\x2f\xfd", b"LZIP", b"\x5d\0\0"];
        let is_packed = packed.iter().any(|x| begins(x)) || is_lz4(|at, to| file.read(at, to, stop))?;
        let input = || Input {
            file: file.clone(),
            at: Arc::default(),
            buffer: heap::filled(0, 256 << 10),
            stop: stop.clone(),
            ends_at_refused: is_packed,
        };
        let mut source =
            Box::new(Source { input: input(), unpacker: None, handed: 0, last: (null(), 0), fault: None, ended: None });
        let mut filter = NONE;
        let theirs = [(&b"\xfd7zXZ\0"[..], XZ), (b"BZh", BZIP2), (b"\x28\xb5\x2f\xfd", ZSTD)];
        // ZSTD only if nobody else can
        let by_others =
            theirs.iter().find(|(x, f)| begins(x) && (*f != ZSTD || lib.read_support_filter_zstd.is_none()));
        if begins(b"\x1f\x8b\x08") {
            let own = Input { at: source.input.at.clone(), ..input() };
            source.unpacker = Some(Box::new(Gunzip::new(own)));
            filter = GZIP;
        } else if is_lz4(|at, to| file.read(at, to, stop))? {
            let own = Input { at: source.input.at.clone(), ..input() };
            source.unpacker = Some(Box::new(Lz4::new(own)));
            filter = LZ4;
        } else if let Some((_, by)) = by_others
            && let Some(library) = SevenZip::get()
        {
            match Fetched::new(library, path, known, stop) {
                Ok(fetched) => {
                    source.unpacker = Some(Box::new(fetched));
                    filter = *by;
                }
                Err(Fault::Error(_)) => {} // then the library may have a try
                Err(fault) => return Err(fault),
            }
        }
        let checked = [&b"\xfd"[..], b"BZh", b"LZIP", b"\x28\xb5\x2f\xfd"].iter().any(|x| begins(x));
        if checked && source.unpacker.is_none() && !manner.one_file {
            let whole = Whole::new(path, known, stop)?;
            filter = whole.reader.filter();
            if filter != NONE {
                source.unpacker = Some(Box::new(whole)); // else it does not know how
            }
        }

        // The library looks for an archive in every program. One that knows archives has the marks of all kinds in it, such as 7z.dll, and then it finds a damaged one.
        let mut is_program = false;
        if let Some(unpacker) = source.unpacker.take() {
            let begun = Begun::new(unpacker);
            is_program = begun.is_program();
            source.unpacker = Some(Box::new(begun));
        }

        let missing = [
            (&b"\xfd7zXZ\0"[..], lib.read_support_filter_xz),
            (b"BZh", lib.read_support_filter_bzip2),
            (b"\x28\xb5\x2f\xfd", lib.read_support_filter_zstd),
            (b"LZIP", lib.read_support_filter_lzip),
        ];
        let still_packed = filter == NONE && missing.iter().any(|(x, by)| begins(x) && by.is_none());
        // 7-Zip knows some of them, so if it does not take one there is something wrong with it
        let damaged = by_others.is_some() && SevenZip::get().is_some();
        let still_packed = still_packed.then_some(if damaged { Errc::Corrupt } else { Errc::Unsupported });

        let a = unsafe { (lib.read_new)() };
        if a.is_null() {
            return Err(Fault::NoMemory);
        }
        let mut r = Self {
            lib,
            path: path.to_path_buf(),
            source,
            filter,
            a,
            entry: null_mut(),
            one_file: manner.one_file,
            lost: false,
            damaged: false,
            more_behind: false,
            has_password: !password.is_empty(),
            first: true,
            still_packed,
        };
        unsafe {
            // Not all there are: one kind makes the library start other programs, another one makes it read files that the
            // archive only mentions.
            let filters = [
                lib.read_support_filter_gzip,
                lib.read_support_filter_bzip2,
                lib.read_support_filter_compress,
                lib.read_support_filter_lzma,
                lib.read_support_filter_xz,
                lib.read_support_filter_lzip,
                lib.read_support_filter_zstd,
                lib.read_support_filter_rpm,
                lib.read_support_format_empty,
                lib.read_support_format_raw,
            ];
            // In the order that the library itself has. The one for ISO looks far ahead unless another one is sure before: older versions
            // would not notice any more that a small TAR archive ends in the middle.
            let formats = [
                lib.read_support_format_ar,
                lib.read_support_format_cpio,
                lib.read_support_format_lha,
                lib.read_support_format_tar,
                lib.read_support_format_xar,
                lib.read_support_format_warc,
                lib.read_support_format_7zip,
                lib.read_support_format_cab,
                lib.read_support_format_rar,
                lib.read_support_format_rar5,
                lib.read_support_format_iso9660,
                if manner.no_directory { lib.read_support_format_zip_streamable } else { lib.read_support_format_zip },
            ];
            let is_a_file = manner.one_file || is_program;
            for support in filters.iter().chain(if is_a_file { &[][..] } else { &formats }).flatten() {
                support(a);
            }
            // Names that do not say what they are written in are in UTF-8 nowadays.
            let charset = if manner.old_names { format!("CP{}", old_code_pages()[1]) } else { "UTF-8".into() };
            let options = ["zip", "tar", "cpio"].map(|kind| format!("{kind}:hdrcharset={charset}")).join(",");
            (lib.read_set_options)(a, c_string(&options).as_ptr());
            if r.has_password {
                for p in password_strings(password) {
                    (lib.read_add_passphrase)(a, p.as_ptr().cast());
                }
            }
            (lib.read_set_callback_data)(a, (&raw mut *r.source).cast());
            (lib.read_set_read_callback)(a, read);
            if r.source.unpacker.is_none() {
                (lib.read_set_seek_callback)(a, seek);
                (lib.read_set_skip_callback)(a, skip);
            }
            if (lib.read_open1)(a) < WARN {
                return Err(r.fault());
            }
        }
        Ok(r)
    }

    fn error(&self, code: Errc) -> Fault {
        Error::new(code, "", &self.path).into()
    }
    /// What has gone wrong in the last call.
    fn fault(&mut self) -> Fault {
        if let Some(fault) = self.source.fault.take().or_else(|| self.source.ended.clone()) {
            self.lost = true;
            // what lies on a place that the disk refuses is lost, like any damage
            return if matches!(fault, Fault::Damaged | Fault::DiskFailed) { self.error(Errc::Corrupt) } else { fault };
        }
        let said = unsafe { text_at((self.lib.error_string)(self.a)) }.unwrap_or(b"");
        let said = String::from_utf8_lossy(said).into_owned();
        let about = |what| said.contains(what);
        if about("Unrecognized archive format") {
            return self.error(Errc::NotAnArchive);
        }
        if about("assphrase") {
            return self.error(if self.has_password { Errc::WrongPassword } else { Errc::PasswordRequired });
        }
        if about("ncrypt") || about("nsupported") || about("not supported") {
            if !about("ncrypt") {
                return unsupported(&self.path).into();
            }
            let detail = "Furl doesn't support this archive's encryption method.";
            return Error::new(Errc::Unsupported, detail, &self.path).into();
        }
        if about("allocate") || about("ut of memory") {
            return self.error(Errc::OutOfMemory);
        }
        Error::new(Errc::Corrupt, said, &self.path).into()
    }

    /// Goes to the next entry; false after the last one.
    pub fn next(&mut self) -> Res<bool> {
        let first = core::mem::replace(&mut self.first, false);
        let mut r;
        loop {
            r = unsafe { (self.lib.read_next_header)(self.a, &mut self.entry) };
            if r != RETRY {
                break;
            }
            // This header is damaged, but another one may follow.
            if self.source.input.stop.stopped() {
                return Err(Fault::Cancelled);
            }
            self.damaged = true;
        }
        if r == END && self.source.ended.is_some() {
            return Err(self.fault());
        }
        if r == END {
            // the library takes a file without any content for an archive
            if first && self.source.input.file.size() == 0 {
                return Err(self.error(Errc::NotAnArchive));
            }
            // the checksum stands behind all of it
            let read = unsafe { (self.lib.filter_bytes)(self.a, 0) }.max(0) as u64;
            let (handed, last) = (self.source.handed, self.source.last);
            if let Some(unpacker) = &mut self.source.unpacker {
                // the library has got more than it has looked at
                let left = usize::try_from(handed.saturating_sub(read)).map_or(last.1, |n| n.min(last.1));
                let mut behind = Behind::from(handed - left as u64);
                if left != 0 {
                    behind.look(unsafe { core::slice::from_raw_parts(last.0.add(last.1 - left), left) });
                }
                loop {
                    match unpacker.next() {
                        Ok([]) => break,
                        Ok(more) => behind.look(more),
                        Err(Fault::Damaged | Fault::DiskFailed) => return Err(self.error(Errc::Corrupt)),
                        Err(fault) => return Err(fault),
                    }
                }
                self.more_behind = behind.found == Some(true);
            }
            return Ok(false);
        }
        if r < WARN {
            self.lost = r == FATAL;
            return Err(self.fault());
        }
        // It also takes any file for an archive that holds just that. Only packed ones are.
        if self.is_single_file() && self.filter() == NONE && !self.one_file {
            return Err(match self.still_packed {
                Some(Errc::Unsupported) => unsupported(&self.path).into(),
                why => self.error(why.unwrap_or(Errc::NotAnArchive)),
            });
        }
        Ok(true)
    }

    // ---- about the archive, known once next() has been called

    /// How the archive as a whole is packed.
    fn filter(&self) -> c_int {
        let inner = unsafe { (self.lib.filter_code)(self.a, 0) };
        if inner == NONE { self.filter } else { inner }
    }
    fn kind(&self) -> c_int {
        unsafe { (self.lib.format)(self.a) & BASE }
    }
    pub fn format(&self) -> Format {
        match self.kind() {
            ZIP => Format::Zip,
            SEVEN_ZIP => Format::SevenZip,
            TAR => match self.filter() {
                NONE => Format::Tar,
                GZIP => Format::TarGz,
                BZIP2 => Format::TarBz2,
                XZ => Format::TarXz,
                ZSTD => Format::TarZst,
                _ => Format::Other,
            },
            _ => Format::Other,
        }
    }
    pub fn format_name(&self) -> String {
        if let Some(info) = find_format(self.format()) {
            return info.name.into();
        }
        let how = filter_name(self.filter());
        let packed = |name: &str| if how.is_empty() { name.into() } else { format!("{name}, {how}") };
        match self.kind() {
            RAR => "RAR".into(),
            RAR5 => "RAR 5".into(),
            ISO => "ISO".into(),
            CAB => "CAB".into(),
            LHA => "LZH".into(),
            XAR => "XAR".into(),
            TAR => packed("TAR"),
            CPIO => {
                let count = unsafe { (self.lib.filter_count)(self.a) };
                let rpm = (0..count).any(|i| unsafe { (self.lib.filter_code)(self.a, i) } == RPM);
                if rpm { "RPM".into() } else { packed("CPIO") }
            }
            AR => packed("AR"),
            WARC => packed("WARC"),
            RAW | EMPTY => how.into(), // nothing in it, but packed
            _ => String::new(),
        }
    }
    /// For the contents.
    pub fn has_checksums(&self) -> bool {
        let (mut head, input) = ([0; 8], &self.source.input);
        let read = |at: u64, to: &mut [u8]| input.file.read(at, to, &input.stop);
        if !skipped_in_front(read).is_ok_and(|at| matches!(read(at, &mut head), Ok(8))) {
            return false;
        }
        match self.filter() {
            GZIP | BZIP2 | LZIP => return true,
            // whoever packed it had the choice, and the header says so
            XZ => return head[7] & 15 != 0,
            ZSTD => return head[4] & 4 != 0,
            LZ4 => return !self.source.unpacker.as_ref().is_some_and(|x| x.lacks_checksums()),
            _ => {}
        }
        // of the successor of RAR the library does not check files that are just stored
        matches!(self.kind(), ZIP | SEVEN_ZIP | RAR | CAB | LHA | XAR)
    }
    /// As a whole.
    pub fn is_packed(&self) -> bool {
        self.filter() != NONE
    }
    /// Packed, but not an archive: the name comes from outside.
    pub fn is_single_file(&self) -> bool {
        self.kind() == RAW
    }
    /// Whether it can pass over a file without reading it, or over damage. In a CAB file with several folders it goes on at the wrong place then, and nobody can tell by what comes out.
    pub fn can_pass_over(&self) -> bool {
        self.kind() != CAB
    }
    /// How large the file is.
    pub fn size_of_all(&self) -> u64 {
        self.source.input.file.size()
    }
    /// How much of the file has been read.
    pub fn position(&self) -> u64 {
        let own = || self.source.input.at.load(Ordering::Relaxed).min(self.source.input.file.size());
        self.source.unpacker.as_ref().and_then(|u| u.position()).unwrap_or_else(own)
    }
    /// After an error in a file that is packed as a whole: whether all that has come out of it so far is right, and only the end is missing.
    pub fn is_cut_off(&self) -> bool {
        let by_itself = self.source.unpacker.as_ref().and_then(|u| u.is_cut_off());
        by_itself
            .unwrap_or_else(|| !Volumes::is_in_parts(&self.path) && ends_early(&self.path, &self.source.input.stop))
    }
    /// At the end of a TAR archive: whether another one follows. If it is not packed, this looks at no more than some megabytes of zeros.
    pub fn has_more_behind(&mut self) -> Res<bool> {
        if self.kind() != TAR || self.source.unpacker.is_some() || self.filter() != NONE {
            return Ok(self.kind() == TAR && self.more_behind);
        }
        const MOST: u64 = 16 << 20;
        let (input, read) = (&self.source.input, unsafe { (self.lib.filter_bytes)(self.a, 0) }.max(0) as u64);
        let (mut behind, mut room) = (Behind::from(read), heap::filled(0, 256 << 10));
        while behind.found.is_none() && behind.at - read < MOST {
            let n = input.file.read(behind.at, &mut room, &input.stop)?;
            if n == 0 {
                break;
            }
            behind.look(&room[..n]);
        }
        Ok(behind.found == Some(true))
    }
    /// Whether headers that make no sense had to be passed over.
    pub fn is_damaged(&self) -> bool {
        self.damaged
    }

    // ---- about the entry

    fn file_type(&self) -> u32 {
        u32::from(unsafe { (self.lib.entry_filetype)(self.entry) }) & KIND_MASK
    }
    pub fn is_folder(&self) -> bool {
        self.file_type() == FOLDER
    }
    /// Else a link or a device.
    pub fn is_file(&self) -> bool {
        self.file_type() == FILE
    }
    /// None if it must be an old one. The library makes Unicode of all names if it can.
    pub fn name(&self) -> Option<String> {
        unsafe {
            wide_at((self.lib.entry_pathname_w)(self.entry))
                .or_else(|| text_at((self.lib.entry_pathname)(self.entry)).and_then(from_utf8))
        }
    }
    /// What can be read of a name that is no text in any alphabet that anybody here knows, with a sign in place of the rest. Empty if there is nothing.
    pub fn unreadable_name(&self) -> String {
        let bytes = unsafe { text_at((self.lib.entry_pathname)(self.entry)) };
        bytes.map_or_else(String::new, |s| String::from_utf8_lossy(s).into_owned())
    }
    /// An earlier entry that this is another name of.
    pub fn twin(&self) -> Option<String> {
        unsafe {
            wide_at((self.lib.entry_hardlink_w)(self.entry))
                .or_else(|| text_at((self.lib.entry_hardlink)(self.entry)).map(|s| from_utf8(s).unwrap_or_default()))
        }
    }
    /// Where it leads, if it is a link and this system has them.
    pub fn link(&self) -> Option<Vec<u8>> {
        if !HAS_LINKS || self.file_type() != LINK {
            return None;
        }
        unsafe { text_at((self.lib.entry_symlink)(self.entry)) }.map(heap::copy_of).filter(|to| !to.is_empty())
    }
    pub fn size(&self) -> Option<u64> {
        unsafe {
            ((self.lib.entry_size_is_set)(self.entry) != 0).then(|| (self.lib.entry_size)(self.entry).max(0) as u64)
        }
    }
    /// FILETIME, 0 if not known.
    pub fn modified(&self) -> u64 {
        const UNTIL_1970: i64 = 11_644_473_600; // seconds since 1601
        unsafe {
            if (self.lib.entry_mtime_is_set)(self.entry) == 0 {
                return 0;
            }
            let seconds = (self.lib.entry_mtime)(self.entry);
            if seconds <= -UNTIL_1970 || seconds > 900_000_000_000 {
                return 0;
            }
            let parts = i64::from((self.lib.entry_mtime_nsec)(self.entry) / 100);
            ((seconds + UNTIL_1970) * 10_000_000 + parts) as u64
        }
    }
    /// Read-only, hidden, system, or its mode where files have one.
    pub fn attributes(&self) -> u32 {
        if HAS_MODES {
            return from_mode(unsafe { (self.lib.entry_mode)(self.entry) }.into()).unwrap_or(0);
        }
        let (mut set, mut clear) = (0, 0);
        unsafe { (self.lib.entry_fflags)(self.entry, &mut set, &mut clear) };
        set as u32 & (READ_ONLY | HIDDEN | SYSTEM)
    }
    pub fn is_encrypted(&self) -> bool {
        unsafe { (self.lib.entry_is_data_encrypted)(self.entry) > 0 }
    }
    /// Where it begins in what is packed as a whole; after the last one: where all of them end.
    pub fn begin(&self) -> u64 {
        unsafe { (self.lib.read_header_position)(self.a) as u64 }
    }

    /// The content of the entry, piece by piece and without gaps, as long as `take(offset, data)` returns true. When it
    /// fails, `is_lost()` says whether that was all, or other entries may still be in order.
    pub fn content(&mut self, mut take: impl FnMut(u64, &[u8]) -> Res<bool>) -> Res {
        static ZEROS: [u8; 65536] = [0; 65536];
        let mut at = 0;
        loop {
            let (mut data, mut size, mut offset) = (null(), 0, 0);
            let r = unsafe { (self.lib.read_data_block)(self.a, &mut data, &mut size, &mut offset) };
            // at the end of a file in a TAR archive the offset tells whether another part is left out there
            if r == END && self.kind() != TAR {
                // of other kinds this is only the end of one of its files, and that is all there
                let is_cut = self.is_single_file() && self.source.ended.is_some();
                return if is_cut { Err(self.fault()) } else { Ok(()) };
            }
            if r < OK {
                // a checksum that does not agree is only a warning for some kinds
                self.lost = r == FATAL;
                return Err(self.fault());
            }
            if self.source.input.stop.stopped() {
                return Err(Fault::Cancelled);
            }
            if offset < at as i64 && size != 0 {
                return Err(self.error(Errc::Corrupt));
            }
            // parts that are left out are zeros
            while (at as i64) < offset {
                let n = (offset as u64 - at).min(ZEROS.len() as u64) as usize;
                if self.source.input.stop.stopped() {
                    return Err(Fault::Cancelled);
                }
                if !take(at, &ZEROS[..n])? {
                    return Ok(());
                }
                at += n as u64;
            }
            if r == END {
                return Ok(());
            }
            if self.is_refused(size) {
                return Err(self.error(Errc::Corrupt));
            }
            if size != 0 && !take(at, unsafe { core::slice::from_raw_parts(data.cast(), size) })? {
                return Ok(());
            }
            at += size as u64;
        }
    }
    /// Whether the disk has not read all of what the library has just handed out. Many kinds have no checksums, and nobody else would notice.
    fn is_refused(&self, size: usize) -> bool {
        // what is packed ends there
        if self.source.unpacker.is_some() || self.source.input.ends_at_refused {
            return false;
        }
        let (at, size) = (unsafe { (self.lib.filter_bytes)(self.a, 0) }.max(0) as u64, size as u64);
        let place = match self.kind() {
            // the library only passes over these bytes when somebody asks for the next ones
            TAR | CPIO | AR | WARC | ISO | RAW => at..at + size,
            // here it has done so, and what is just stored is not checked
            RAR5 => at.saturating_sub(size)..at + size,
            _ => return false,
        };
        self.source.input.file.first_refused(place).is_some()
    }
    /// The same for `one_file`, one stretch at a time. Empty at the end.
    pub fn stretch(&mut self) -> Res<&[u8]> {
        loop {
            let (mut data, mut size, mut offset) = (null(), 0, 0);
            let r = unsafe { (self.lib.read_data_block)(self.a, &mut data, &mut size, &mut offset) };
            if r == END {
                return if self.source.ended.is_some() { Err(self.fault()) } else { Ok(&[]) };
            }
            if r < OK {
                return Err(self.fault());
            }
            if size != 0 {
                return Ok(unsafe { core::slice::from_raw_parts(data.cast(), size) });
            }
        }
    }
    pub fn is_lost(&self) -> bool {
        self.lost
    }
}

/// The same name without parts that mean nothing: "./a//b/" is "a/b". Parts are separated by '/' in the result.
pub fn tidy_name(name: &str, backslash_separates: bool) -> String {
    let separates = |c| c == '/' || (backslash_separates && c == '\\');
    let parts: Vec<&str> = name.split(separates).filter(|part| !matches!(*part, "" | ".")).collect();
    parts.join("/")
}

/// Makes a path out of a tidy name: none of its parts leads anywhere else or cannot be the name of a file. Empty
/// if nothing is left.
pub fn plain_path(name: &str) -> String {
    let part = |p: &str| if p == ".." { "__".into() } else { name_from_outside(p) };
    let path = name.split('/').map(part).collect::<Vec<_>>().join("/");
    if path_is_plain(&path) { path } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_harmless() {
        assert_eq!(tidy_name("./a//b/", false), "a/b");
        assert_eq!(tidy_name("a\\b/./c", true), "a/b/c");
        assert_eq!(tidy_name("a\\b", false), "a\\b");
        assert_eq!(tidy_name("./", false), "");
        let [a, b, c] = ["a:b", "c\u{1}", "a\\b"].map(name_from_outside);
        assert_eq!(plain_path("../a:b/c\u{1}"), format!("__/{a}/{b}"));
        assert_eq!(plain_path("a\\b/..c"), format!("{c}/..c"));
        assert_eq!(plain_path(""), "");
    }

    #[test]
    fn passwords_as_bytes() {
        assert_eq!(password_bytes("abc"), [b"abc"]);
        assert!(password_bytes("ü").contains(&"ü".as_bytes().to_vec()));
        assert_eq!(password_bytes("日本"), ["日本".as_bytes()]);
    }
}
