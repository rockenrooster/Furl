//! Packs a stream with many threads for the formats of others: cuts it into parts of a fixed size, packs each of them on its
//! own and joins the results, so that they are one ordinary stream again. The parts are packed by the library of Windows,
//! which does that with a single thread, or with as many as it is told, however much memory that takes.
use core::ffi::c_void;
use core::sync::atomic::Ordering;

use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use super::library::*;
use super::zip::crc32;
use crate::archive::progress::Status;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{Pool, Priority};
use crate::base::{Fault, Res, trace};
use crate::codec::deflate::{BitSource, Inflater, Whole};
use crate::{Errc, Error, Level, StopToken};

/// Where bytes go, one after the other.
pub type Out<'a> = &'a mut dyn FnMut(&[u8]) -> Res;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    /// Without a header, as ZIP and GZIP have it inside.
    Deflate,
    /// A .bz2 file; several streams one behind the other, as other programs with many threads make it.
    Bzip2,
    /// An .xz file with a block for every part.
    Xz,
    /// As 7z archives have it inside.
    Lzma2,
}

const MEGA: usize = 1 << 20;
struct Strength {
    level: u32,
    /// Bytes packed at once.
    part: usize,
    /// That takes beside them.
    memory: usize,
}
/// For LZMA the sizes follow from the dictionary: a part of two or three times its size hardly loses anything.
const fn strength_of(method: Method, level: Level) -> Strength {
    let (level, part, memory) = match (method, level) {
        (Method::Deflate, Level::Maximum) => (9, 2 * MEGA, MEGA),
        (Method::Deflate, Level::Balanced) => (6, 2 * MEGA, MEGA),
        (Method::Deflate, _) => (1, 2 * MEGA, MEGA),
        // whole blocks of 900,000 bytes
        (Method::Bzip2, Level::Maximum | Level::Balanced) => (9, 3_600_000, 8 * MEGA),
        (Method::Bzip2, _) => (1, 3_600_000, 8 * MEGA),
        (_, Level::Maximum) => (8, 64 * MEGA, 370 * MEGA),
        (_, Level::Balanced) => (6, 16 * MEGA, 94 * MEGA),
        (_, _) => (1, 3 * MEGA, 9 * MEGA),
    };
    Strength { level, part, memory }
}

/// One of the library's archives that are being written. What comes out is collected, and goes on from there when the call
/// that made it has returned: nothing of ours runs inside of the library.
pub struct Written {
    pub lib: &'static Library,
    pub a: *mut Handle,
    pub entry: *mut EntryHandle,
    /// The library knows its address.
    out: Box<Collected>,
    open: bool,
}
#[derive(Default)]
struct Collected {
    data: Vec<u8>,
    no_memory: bool,
}
// Used by one thread at a time.
unsafe impl Send for Written {}
unsafe extern "C" fn collect(_: *mut Handle, this: *mut c_void, data: *const c_void, n: usize) -> i64 {
    if n == 0 {
        return 0;
    }
    if data.is_null() {
        return -1;
    }
    let Ok(ret) = i64::try_from(n) else {
        return -1;
    };
    let out = &mut *this.cast::<Collected>();
    // nothing unwinds through the library
    if n > out.data.capacity() - out.data.len() && heap::prepared(|| out.data.try_reserve(n)).is_err() {
        out.no_memory = true;
        return -1;
    }
    out.data.extend_from_slice(core::slice::from_raw_parts(data.cast(), n));
    ret
}
impl Written {
    pub fn new() -> Res<Self> {
        let lib = Library::get()?;
        let (a, entry) = unsafe { ((lib.write_new)(), (lib.entry_new)()) };
        let w = Self { lib, a, entry, out: Box::default(), open: false };
        if a.is_null() || entry.is_null() { Err(Fault::NoMemory) } else { Ok(w) }
    }
    /// Older versions do not know all options, and can do without them. False if this one does not.
    pub fn set(&self, option: &str) -> bool {
        unsafe { (self.lib.write_set_options)(self.a, c_string(option).as_ptr()) == OK }
    }
    pub fn open(&mut self, block: i32) -> Res {
        unsafe {
            (self.lib.write_set_bytes_per_block)(self.a, block);
            (self.lib.write_set_bytes_in_last_block)(self.a, 1);
            self.open = true;
            let to: *mut Collected = &mut *self.out;
            self.check((self.lib.write_open)(self.a, to.cast(), None, collect, None))
        }
    }
    pub fn check(&self, r: i32) -> Res {
        if r >= WARN {
            return Ok(());
        }
        if self.out.no_memory {
            return Err(Fault::NoMemory);
        }
        let said = unsafe { text_at((self.lib.error_string)(self.a)) }.unwrap_or(b"");
        Err(Error::new(Errc::Io, String::from_utf8_lossy(said), "").into())
    }
    /// The header of the entry.
    pub fn begin(&mut self, out: Out) -> Res {
        self.check(unsafe { (self.lib.write_header)(self.a, self.entry) })?;
        self.pass_on(out)
    }
    /// Contents, in steps, so that everything can be stopped soon.
    pub fn put(&mut self, mut data: &[u8], stop: &StopToken, out: Out) -> Res {
        const STEP: usize = 64 << 10;
        while !data.is_empty() {
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
            let n = unsafe { (self.lib.write_data)(self.a, data.as_ptr().cast(), data.len().min(STEP)) };
            if n <= 0 {
                self.check(FATAL)?;
            }
            data = &data[n as usize..];
            self.pass_on(out)?;
        }
        Ok(())
    }
    pub fn end(&mut self, out: Out) -> Res {
        self.check(unsafe { (self.lib.write_finish_entry)(self.a) })?;
        self.pass_on(out)
    }
    pub fn finish(&mut self, out: Out) -> Res {
        self.check(unsafe { (self.lib.write_close)(self.a) })?;
        self.open = false;
        self.pass_on(out)
    }
    fn pass_on(&mut self, out: Out) -> Res {
        if !self.out.data.is_empty() {
            out(&self.out.data)?;
            self.out.data.clear();
        }
        Ok(())
    }
}
impl Drop for Written {
    fn drop(&mut self) {
        unsafe {
            if !self.a.is_null() {
                if self.open {
                    (self.lib.write_fail)(self.a); // or it would try to complete it
                }
                (self.lib.write_free)(self.a);
            }
            if !self.entry.is_null() {
                (self.lib.entry_free)(self.entry);
            }
        }
    }
}

/// One of the library's filters, for a stream that comes bit by bit.
pub struct Filter(Written);
impl Filter {
    /// `add`: none if this Windows does not have it.
    pub fn new(add: Option<Support>, options: &str) -> Res<Self> {
        let mut w = Written::new()?;
        let add = add.ok_or_else(no_support)?;
        unsafe {
            (w.lib.write_set_format_raw)(w.a);
            add(w.a);
            w.set(options);
            (w.lib.entry_set_filetype)(w.entry, FILE);
            (w.lib.entry_copy_pathname_w)(w.entry, windows_sys::core::w!("data"));
        }
        w.open(0)?;
        // what may have come out already stays where it is until something is put in
        w.check(unsafe { (w.lib.write_header)(w.a, w.entry) })?;
        Ok(Self(w))
    }
    pub fn put(&mut self, data: &[u8], stop: &StopToken, out: Out) -> Res {
        self.0.put(data, stop, out)
    }
    pub fn finish(&mut self, out: Out) -> Res {
        self.0.finish(out)
    }
}

/// Sends data through one of the library's filters.
fn filtered(add: Option<Support>, options: &str, data: &[u8], stop: &StopToken) -> Res<Vec<u8>> {
    let mut all = heap::list(data.len() / 3 + 100);
    let mut filter = Filter::new(add, options)?;
    let mut out = |x: &[u8]| {
        all.add_all(x);
        Ok(())
    };
    filter.put(data, stop, &mut out)?;
    filter.finish(&mut out)?;
    Ok(all)
}
fn surprised() -> Fault {
    let detail = "The library of this version of Windows does not do what was expected.";
    Error::new(Errc::Unsupported, detail, "").into()
}

// ---- DEFLATE

/// Lets a complete stream go on: its last block is not the last one any more, and it ends with a whole byte.
fn open_end(stream: &mut Vec<u8>) -> Res {
    let (last, end) = {
        let mut input = BitSource::new(Whole::new(stream));
        let mut inflate = Inflater::new(false);
        while !inflate.next(&mut input).map_err(|_| surprised())?.is_empty() {}
        (inflate.last_block() as usize, input.position() as usize)
    };
    stream[last / 8] &= !(1 << (last % 8));
    // an empty block that is stored fills up the byte
    stream.resize((end + 3).div_ceil(8), 0);
    if end % 8 != 0 {
        stream[end / 8] &= (1 << (end % 8)) - 1;
    }
    stream.extend_from_slice(&[0, 0, 0xff, 0xff]);
    Ok(())
}

// ---- XZ

/// What the library makes of one part is a file with a single block.
struct XzBlock<'a> {
    /// Of the file.
    header: &'a [u8],
    /// With the mark at the end.
    lzma2: &'a [u8],
    /// Of what is in it.
    check: &'a [u8],
    dictionary: u8,
}
fn look_into(xz: &[u8]) -> Option<XzBlock<'_>> {
    const HEADER: usize = 12;
    let header = xz.get(..HEADER)?;
    if !header.starts_with(b"\xfd7zXZ\0") {
        return None;
    }
    let check = match xz[7] & 15 {
        0 => 0,
        1 => 4,
        4 => 8,
        10 => 32,
        _ => return None,
    };
    let block = xz.get(HEADER..HEADER + 12)?;
    let head = (usize::from(block[0]) + 1) * 4;
    // one filter, no sizes, LZMA2 with its one byte
    if block[0] == 0 || block[1..4] != [0, 0x21, 1] {
        return None;
    }
    let begin = HEADER + head;
    let mut at = begin;
    loop {
        let p = xz.get(at..at + 6)?;
        let size = |i: usize| usize::from(p[i]) << 8 | usize::from(p[i + 1]);
        at += match p[0] {
            0 => break,
            1..0x80 => 3 + size(1) + 1,
            0x80.. => 5 + usize::from(p[0] >= 0xc0) + size(3) + 1,
        };
    }
    let lzma2 = &xz[begin..at + 1];
    let at = (at + 1).next_multiple_of(4);
    Some(XzBlock { header, lzma2, check: xz.get(at..at + check)?, dictionary: block[4] })
}

fn put_number(b: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        b.add(v as u8 | 0x80);
        v >>= 7;
    }
    b.add(v as u8);
}
fn fill_up(b: &mut Vec<u8>) {
    b.resize(b.len().next_multiple_of(4), 0);
}
/// The block of a part once more, but with its sizes in front: only then can others unpack several at a time. Also returns
/// its size without what fills it up.
fn with_sizes(x: &XzBlock, size: u64) -> (Vec<u8>, u64) {
    let mut b = vec![0, 0xc0];
    put_number(&mut b, x.lzma2.len() as u64);
    put_number(&mut b, size);
    b.extend_from_slice(&[0x21, 1, x.dictionary]);
    fill_up(&mut b);
    b[0] = (b.len() / 4) as u8;
    let check = crc32(0, &b);
    b.extend_from_slice(&check.to_le_bytes());
    let bare = b.len() + x.lzma2.len() + x.check.len();
    b.make_room_exactly(x.lzma2.len() + 4 + x.check.len());
    b.extend_from_slice(x.lzma2);
    fill_up(&mut b);
    b.extend_from_slice(x.check);
    (b, bare as u64)
}
/// How large all blocks are, and what ends the file.
fn xz_end(blocks: &[(u64, u64)], header: &[u8]) -> Vec<u8> {
    let mut b = vec![0];
    put_number(&mut b, blocks.len() as u64);
    for (bare, size) in blocks {
        put_number(&mut b, *bare);
        put_number(&mut b, *size);
    }
    b.make_room_exactly(32);
    fill_up(&mut b);
    let check = crc32(0, &b);
    b.extend_from_slice(&check.to_le_bytes());
    let mut tail = ((b.len() / 4 - 1) as u32).to_le_bytes().to_vec();
    tail.extend_from_slice(&header[6..8]);
    b.extend_from_slice(&crc32(0, &tail).to_le_bytes());
    b.extend_from_slice(&tail);
    b.extend_from_slice(b"YZ");
    b
}

/// Everything at once, with the calling thread alone.
pub fn pack_part(method: Method, level: Level, data: &[u8], stop: &StopToken) -> Res<Vec<u8>> {
    let _span = trace::span("pack for others");
    let lib = Library::get()?;
    let strength = strength_of(method, level).level;
    match method {
        Method::Deflate => {
            let options = format!("gzip:!timestamp,gzip:compression-level={strength}");
            let mut out = filtered(lib.write_add_filter_gzip, &options, data, stop)?;
            const HEAD: usize = 10;
            const TAIL: usize = 8;
            if out.len() < HEAD + TAIL + 1 || out[3] != 0 {
                return Err(surprised());
            }
            out.truncate(out.len() - TAIL);
            out.drain(..HEAD);
            Ok(out)
        }
        Method::Bzip2 => {
            filtered(lib.write_add_filter_bzip2, &format!("bzip2:compression-level={strength}"), data, stop)
        }
        Method::Xz | Method::Lzma2 => {
            let options = format!("xz:compression-level={strength},xz:threads=1");
            let out = filtered(lib.write_add_filter_xz, &options, data, stop)?;
            if method == Method::Xz {
                return Ok(out);
            }
            let x = look_into(&out).filter(|x| x.dictionary == dictionary(level)).ok_or_else(surprised)?;
            Ok(heap::copy_of(x.lzma2))
        }
    }
}
/// What a decoder of LZMA2 has to know about the size of the dictionary.
pub fn dictionary(level: Level) -> u8 {
    // 1, 8 and 32 MB: two for every doubling from 4 KB on
    match strength_of(Method::Lzma2, level).level {
        1 => 16,
        6 => 22,
        _ => 26,
    }
}

#[derive(Default)]
struct Part {
    data: Vec<u8>,
    out: Vec<u8>,
    /// Bytes of files in the stream up to its end.
    content: u64,
    /// Of the content that nobody has been told of yet.
    news: u64,
}
pub struct ParallelPacker<'a> {
    method: Method,
    level: Level,
    pool: &'a Pool,
    status: &'a Status,
    stop: &'a StopToken,
    part_size: usize,
    parts: Vec<Part>,
    /// The part that is being filled.
    at: usize,
    /// Something of the stream has gone out.
    begun: bool,
    reported: u64,
    /// Of an .xz file.
    blocks: Vec<(u64, u64)>,
    header: Vec<u8>,
}
impl<'a> ParallelPacker<'a> {
    /// Tells `status` what is finished.
    pub fn new(method: Method, level: Level, pool: &'a Pool, status: &'a Status, stop: &'a StopToken) -> Self {
        let Strength { part: part_size, memory, .. } = strength_of(method, level);
        // As many at once as there are threads, unless that takes more than half of the memory that is free.
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let free = if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 { m.ullAvailPhys } else { 4 << 30 };
        let count = (free / 2 / (2 * part_size + memory) as u64).clamp(1, pool.size() as u64);
        Self {
            method,
            level,
            pool,
            status,
            stop,
            part_size,
            parts: (0..count).map(|_| Part::default()).collect(),
            at: 0,
            begun: false,
            reported: 0,
            blocks: Vec::new(),
            header: Vec::new(),
        }
    }
    /// `content`: how many bytes of files there are in the stream up to the end of `data`.
    pub fn put(&mut self, mut data: &[u8], content: u64, out: Out) -> Res {
        while !data.is_empty() {
            if self.at == self.parts.len() {
                self.pack(false, out)?;
            }
            let p = &mut self.parts[self.at];
            let n = (self.part_size - p.data.len()).min(data.len());
            if p.data.capacity() < self.part_size && p.data.len() + n > MEGA {
                p.data.make_room_exactly(self.part_size - p.data.len());
            }
            p.data.add_all(data.split_off(..n).unwrap());
            p.content = content;
            if p.data.len() == self.part_size {
                self.at += 1;
            }
        }
        Ok(())
    }
    fn pack(&mut self, last: bool, out: Out) -> Res {
        let count = self.parts.iter().take_while(|p| !p.data.is_empty()).count();
        let parts = &mut self.parts[..count];
        for p in &mut *parts {
            p.news = p.content - self.reported;
            self.reported = p.content;
        }
        let (method, level, stop) = (self.method, self.level, self.stop);
        self.pool.each_of(parts, Priority::Normal, |k, p| {
            p.out = pack_part(method, level, &p.data, stop)?;
            // The very last one may be the end. For the others something follows.
            if !(last && k + 1 == count) {
                match method {
                    Method::Deflate => open_end(&mut p.out)?,
                    Method::Lzma2 => _ = p.out.pop(),
                    _ => {}
                }
            }
            self.status.bytes_done.fetch_add(p.news, Ordering::Relaxed);
            Ok(())
        })?;
        for p in parts {
            if self.method == Method::Xz {
                let x = look_into(&p.out).ok_or_else(surprised)?;
                if !self.begun {
                    self.header = x.header.to_vec();
                    out(&self.header)?;
                }
                let size = p.data.len() as u64;
                let (block, bare) = with_sizes(&x, size);
                out(&block)?;
                self.blocks.add((bare, size));
            } else {
                out(&p.out)?;
            }
            self.begun = true;
            p.data.clear();
            p.out = Vec::new();
        }
        self.at = 0;
        Ok(())
    }
    /// Ends the stream. What comes next begins another one.
    pub fn finish(&mut self, out: Out) -> Res {
        // An end of its own is needed if the last part has gone already without one.
        let open = self.parts[0].data.is_empty();
        self.pack(true, out)?;
        match self.method {
            Method::Deflate if open => out(&[3, 0])?,
            Method::Lzma2 if open => out(&[0])?,
            Method::Xz if self.begun => out(&xz_end(&self.blocks, &self.header))?,
            _ => {}
        }
        self.blocks.clear();
        self.begun = false;
        Ok(())
    }
}
