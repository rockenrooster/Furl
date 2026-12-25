//! Writes a ZIP file from front to back: first what is kept from other ones, then new entries.
use core::sync::atomic::{AtomicUsize, Ordering};
use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FileTimeToLocalFileTime};
use windows_sys::Win32::System::WindowsProgramming::FileTimeToDosDateTime;

use super::pack::{Method, ParallelPacker, pack_part};
use super::zip::*;
use crate::archive::classify::{Look, look_at};
use crate::archive::io::{File, Found};
use crate::archive::progress::Status;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{Pool, Priority, lock, wait};
use crate::base::{Fault, Res, SLACK};
use crate::{Errc, Error, Level, Skipped, StopToken};

/// Little-endian numbers and bytes, one behind the other.
#[derive(Default)]
struct Bytes(Vec<u8>);
impl Bytes {
    fn u16(&mut self, v: u16) -> &mut Self {
        self.put(&v.to_le_bytes())
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.put(&v.to_le_bytes())
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.put(&v.to_le_bytes())
    }
    fn put(&mut self, b: &[u8]) -> &mut Self {
        self.0.add_all(b);
        self
    }
    /// An extra field.
    fn field(&mut self, id: u16, content: &[u8]) -> &mut Self {
        self.u16(id).u16(content.len() as u16).put(content)
    }
}
/// The number for a field of 32 bits; what does not fit goes to `large`.
fn fill(v: u64, large: &mut Bytes) -> u32 {
    if v >= FULL.into() {
        large.u64(v);
    }
    v.min(FULL.into()) as u32
}

struct DosTime {
    time: u16,
    date: u16,
}
fn dos_time(modified: u64) -> DosTime {
    let utc = FILETIME { dwLowDateTime: modified as u32, dwHighDateTime: (modified >> 32) as u32 };
    let (mut local, mut date, mut time) = (FILETIME::default(), 0, 0);
    let good = unsafe {
        FileTimeToLocalFileTime(&utc, &mut local) != 0 && FileTimeToDosDateTime(&local, &mut date, &mut time) != 0
    };
    if good { DosTime { time, date } } else { DosTime { time: 0, date: 0x21 } } // 1980, the first day there is
}
/// Seconds since 1970, UTC; that is what most programs understand.
fn unix_time(modified: u64) -> Vec<u8> {
    let mut b = Bytes::default();
    let seconds = (modified / 10_000_000) as i64 - 11_644_473_600;
    if modified != 0 && (0..=0x7fff_ffff).contains(&seconds) {
        let mut content = vec![1];
        content.extend_from_slice(&(seconds as u32).to_le_bytes());
        b.field(UNIX_TIME, &content);
    }
    b.0
}
fn name_in_zip(f: &Found) -> Res<String> {
    let name = if f.folder { format!("{}/", f.name) } else { f.name.clone() };
    if name.len() > 0xffff {
        let detail = "This name is too long for a ZIP archive.";
        return Err(Error::new(Errc::InvalidArgument, detail, &f.source).into());
    }
    Ok(name)
}

/// An entry on its way into the archive.
#[derive(Default)]
struct Job {
    number: usize,
    /// What is packed already, until it is this one's turn.
    waiting: Vec<Vec<u8>>,
    /// Of its local header, once that is known.
    at: u64,
    packed: u64,
    size: u64,
    crc: u32,
    method: u16,
    /// The local header has room for 64-bit sizes.
    large: bool,
    /// The header has its place.
    begun: bool,
    error: Option<Error>,
}

/// Entries are packed side by side but lie in the file one behind the other. The one that is next goes right into the file.
/// What others have is collected in memory, and they wait if that becomes too much.
#[derive(Default)]
struct Turns {
    state: Mutex<State>,
    moved: Condvar,
}
#[derive(Default)]
struct State {
    finished: BTreeMap<usize, Job>,
    next: usize,
    held: u64,
    broken: Option<Fault>,
}
impl Turns {
    const MOST: u64 = 512 << 20;

    /// Counts memory. Returns whether it is this one's turn now.
    fn hold(&self, number: usize, bytes: u64) -> Res<bool> {
        let mut s = lock(&self.state);
        s.held += bytes;
        while s.next != number && s.held > Self::MOST && s.broken.is_none() {
            s = wait(&self.moved, s);
        }
        if s.broken.is_some() { Err(Fault::Cancelled) } else { Ok(s.next == number) }
    }
    fn let_go(&self, bytes: usize) {
        lock(&self.state).held -= bytes as u64;
        self.moved.notify_all();
    }
    /// An entry is finished. Nobody waits for its turn: whoever brings the one that is next completes it, and then all behind
    /// it that are here already.
    fn bring(&self, job: Job) -> Res {
        let mut s = lock(&self.state);
        if s.broken.is_some() {
            return Err(Fault::Cancelled);
        }
        s.finished.insert(job.number, job);
        Ok(())
    }
    fn take(&self) -> Option<Job> {
        let mut s = lock(&self.state);
        let next = s.next;
        s.finished.remove(&next)
    }
    fn next(&self) {
        lock(&self.state).next += 1;
        self.moved.notify_all();
    }
    /// Nobody's turn will come any more. The first reason counts: the others only give up because of it.
    fn give_up(&self, why: &Fault) {
        lock(&self.state).broken.get_or_insert_with(|| why.clone());
        self.moved.notify_all();
    }
}

/// How far the file is written. Only the one whose turn it is uses this.
#[derive(Default)]
struct Progress {
    at: u64,
    directory: Vec<u8>,
    count: u64,
}
pub struct ZipWriter<'a> {
    file: &'a File,
    level: Level,
    stop: &'a StopToken,
    status: &'a Status,
    progress: Mutex<Progress>,
}
impl<'a> ZipWriter<'a> {
    pub fn new(file: &'a File, level: Level, status: &'a Status, stop: &'a StopToken) -> Self {
        Self { file, level, stop, status, progress: Mutex::default() }
    }

    /// Copies an entry as it is. `counts`: whether its content has not been reported yet.
    pub fn copy(&self, from: &File, entry: &ZipEntry, record: Record, counts: bool) -> Res {
        let mut p = lock(&self.progress);
        let place = p.at;
        let mut buffer = heap::filled(0, (entry.end - entry.at).min(4 << 20) as usize);
        let mut at = entry.at;
        while at < entry.end {
            if self.stop.stopped() {
                return Err(Fault::Cancelled);
            }
            let n = (entry.end - at).min(buffer.len() as u64) as usize;
            if from.read_at(at, &mut buffer[..n])? != n {
                return Err(Fault::Damaged);
            }
            self.file.write_at(p.at, &buffer[..n])?;
            at += n as u64;
            p.at += n as u64;
        }
        // the same record, but for the position
        let mut b = Bytes::default();
        b.put(&record.0[..CENTRAL_SIZE]).put(record.name());
        let begin = b.0.len();
        for (id, content) in extra_fields(record.extra()).filter(|f| f.0 != LARGE) {
            b.field(id, content);
        }
        let mut large = Bytes::default();
        for (place, v) in [(24, entry.size), (20, entry.packed), (42, place)] {
            let v = fill(v, &mut large);
            b.0[place..place + 4].copy_from_slice(&v.to_le_bytes());
        }
        if !large.0.is_empty() {
            let needed = u16::from_le_bytes([b.0[6], b.0[7]]).max(45);
            b.0[6..8].copy_from_slice(&needed.to_le_bytes());
            b.field(LARGE, &large.0);
        }
        let extra = u16::try_from(b.0.len() - begin).map_err(|_| Fault::Damaged)?;
        b.0[30..32].copy_from_slice(&extra.to_le_bytes());
        b.put(record.comment());
        p.directory.add_all(&b.0);
        p.count += 1;
        if counts {
            self.status.bytes_done.fetch_add(entry.size, Ordering::Relaxed);
            self.status.bytes_packed.store(p.at, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Reads a file and packs it. The result goes to the file as soon as it is this one's turn, else to `job.waiting`.
    fn pack(&self, found: &Found, job: &mut Job, turns: &Turns, pool: &Pool) -> Res {
        const STEP: usize = 1 << 20;
        // The listing of a folder can be behind.
        let opened = File::open(&found.source).and_then(|f| f.size().map(|size| (f, size)));
        let (file, now) = match opened {
            Ok(x) => x,
            Err(e) => {
                job.error = Some(e);
                return Ok(());
            }
        };
        job.large = now >= 0xfff0_0000;
        let head =
            LOCAL_SIZE + name_in_zip(found)?.len() + unix_time(found.modified).len() + if job.large { 20 } else { 0 };
        // Whatever is there of it already gets overwritten by the next one.
        let leave_out = |job: &mut Job, why: Error| {
            if job.begun {
                lock(&self.progress).at = job.at;
            }
            job.begun = false;
            job.error = Some(why);
            Ok(())
        };
        let put = |job: &mut Job, data: &[u8]| -> Res {
            if data.is_empty() {
                return Ok(());
            }
            job.packed += data.len() as u64;
            if !job.begun {
                job.waiting.add(heap::copy_of(data));
                if !turns.hold(job.number, data.len() as u64)? {
                    return Ok(());
                }
                // From here on it goes right into the file. What is not known yet follows later.
                let mut p = lock(&self.progress);
                job.at = p.at;
                job.begun = true;
                p.at += head as u64;
                for w in job.waiting.drain(..) {
                    self.file.write_at(p.at, &w)?;
                    p.at += w.len() as u64;
                    turns.let_go(w.len());
                }
                return Ok(());
            }
            let mut p = lock(&self.progress);
            self.file.write_at(p.at, data)?;
            p.at += data.len() as u64;
            self.status.bytes_packed.store(p.at, Ordering::Relaxed);
            Ok(())
        };
        // Returns fewer bytes than there is room for only at the end.
        let read = |at: u64, buffer: &mut [u8]| {
            let n = buffer.len() - SLACK;
            if self.stop.stopped() { Err(Fault::Cancelled) } else { Ok(file.read_at(at, &mut buffer[..n])) }
        };
        let done = |n: usize| self.status.bytes_done.fetch_add(n as u64, Ordering::Relaxed);
        let mut step = STEP.min(now as usize + 1);
        let mut buffer = heap::filled(0, step + SLACK);
        let mut first = read(0, &mut buffer)?;
        if step < STEP && matches!(first, Ok(n) if n == step) {
            // it has grown since
            step = STEP;
            buffer.stretch(step + SLACK, 0);
            first = read(0, &mut buffer)?;
        }
        let mut n = match first {
            Ok(n) => n,
            Err(e) => return leave_out(job, e),
        };
        // Pictures, films and other archives do not get smaller: no need to try.
        let sample = n.min(65536);
        let random = |part: &[u8]| look_at(&[part]).look == Look::Random;
        let dense =
            self.level == Level::Store || n < 64 || (random(&buffer[..sample]) && random(&buffer[n - sample..n]));
        let mut packer = None;
        if !dense {
            job.method = 8;
            if n < step {
                let data = &buffer[..n];
                let small = pack_part(Method::Deflate, self.level, data, self.stop)?;
                job.size = n as u64;
                job.crc = crc32(0, data);
                done(n);
                if small.len() < n {
                    put(job, &small)?;
                } else {
                    job.method = 0;
                    put(job, data)?;
                }
                n = 0;
            } else {
                packer = Some(ParallelPacker::new(Method::Deflate, self.level, pool, self.status, self.stop));
            }
        }
        while n != 0 {
            let data = &buffer[..n];
            job.crc = crc32(job.crc, data);
            job.size += n as u64;
            match &mut packer {
                Some(packer) => {
                    let size = job.size;
                    packer.put(data, size, &mut |data| put(job, data))?;
                }
                None => {
                    done(n);
                    put(job, data)?;
                }
            }
            if n < step {
                break;
            }
            n = match read(job.size, &mut buffer)? {
                Ok(n) => n,
                Err(e) => return leave_out(job, e),
            };
        }
        if let Some(packer) = &mut packer {
            packer.finish(&mut |data| put(job, data))?;
        }
        if !job.large && (job.size >= FULL.into() || job.packed >= FULL.into()) {
            let detail = "The file has become much larger while it was being packed.";
            return leave_out(job, Error::new(Errc::Io, detail, &found.source));
        }
        Ok(())
    }

    /// Packs files with many threads, large ones one after the other. What cannot be read is added to `skipped`.
    pub fn add(&self, found: &[Found], pool: &Pool, skipped: &Mutex<Vec<Skipped>>) -> Res {
        // A large file is packed in parts, with all threads. Others next to it could only wait for its end.
        let alone = |f: &Found| f.size >= 32 << 20;
        found.chunk_by(|a, b| !alone(a) && !alone(b)).try_for_each(|some| self.add_together(some, pool, skipped))
    }
    fn add_together(&self, found: &[Found], pool: &Pool, skipped: &Mutex<Vec<Skipped>>) -> Res {
        let turns = Turns::default();
        let next = AtomicUsize::new(0);
        let work = || -> Res {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = found.get(i) else { return Ok(()) };
                let mut job = Job { number: i, ..Default::default() };
                if !f.folder {
                    if i % 16 == 0 {
                        self.status.current(&f.name);
                    }
                    self.pack(f, &mut job, &turns, pool)?;
                }
                turns.bring(job)?;
                while let Some(ready) = turns.take() {
                    self.complete(&found[ready.number], ready, &turns, skipped)?;
                    turns.next();
                }
            }
        };
        let r = pool.each(pool.size(), Priority::Normal, |_| {
            let r = crate::base::pool::attempt(work);
            if let Err(why) = &r {
                turns.give_up(why);
            }
            r
        });
        let first = lock(&turns.state).broken.take();
        first.map_or(r, Err)
    }
    /// For one entry at a time, in their order.
    fn complete(&self, f: &Found, job: Job, turns: &Turns, skipped: &Mutex<Vec<Skipped>>) -> Res {
        let done = || self.status.files_done.fetch_add(1, Ordering::Relaxed);
        if let Some(reason) = job.error {
            job.waiting.iter().for_each(|w| turns.let_go(w.len()));
            lock(skipped).add(Skipped { path: f.source.clone(), reason });
            self.status.bytes_done.fetch_add(f.size, Ordering::Relaxed);
            done();
            return Ok(());
        }
        let name = name_in_zip(f)?;
        let t = dos_time(f.modified);
        let time = unix_time(f.modified);
        let mut p = lock(&self.progress);
        let begin = if job.begun { job.at } else { p.at };
        let mut head = Bytes::default();
        head.u32(LOCAL).u16(if job.large { 45 } else { 20 }).u16(UTF8_NAMES).u16(job.method);
        head.u16(t.time).u16(t.date).u32(job.crc);
        head.u32(if job.large { FULL } else { job.packed as u32 }).u32(if job.large { FULL } else { job.size as u32 });
        head.u16(name.len() as u16).u16((time.len() + if job.large { 20 } else { 0 }) as u16);
        head.put(name.as_bytes()).put(&time);
        if job.large {
            head.u16(LARGE).u16(16).u64(job.size).u64(job.packed);
        }
        let together = !job.begun && job.waiting.len() == 1 && job.packed <= 1 << 20;
        if together {
            head.put(&job.waiting[0]);
        }
        self.file.write_at(begin, &head.0)?;
        if !job.begun {
            p.at = begin + head.0.len() as u64;
        }
        for w in &job.waiting {
            if !together {
                self.file.write_at(p.at, w)?;
                p.at += w.len() as u64;
            }
            turns.let_go(w.len());
        }

        let (mut b, mut large, mut fields) = (Bytes::default(), Bytes::default(), Bytes::default());
        let (size, packed, at) = (fill(job.size, &mut large), fill(job.packed, &mut large), fill(begin, &mut large));
        if !large.0.is_empty() {
            fields.field(LARGE, &large.0);
        }
        fields.put(&time);
        if f.modified != 0 {
            fields.u16(NTFS).u16(32).u32(0).u16(1).u16(24).u64(f.modified).u64(f.modified).u64(f.modified);
        }
        let version = if large.0.is_empty() && !job.large { 20 } else { 45 };
        b.u32(CENTRAL).u16(version).u16(version).u16(UTF8_NAMES).u16(job.method).u16(t.time).u16(t.date);
        b.u32(job.crc).u32(packed).u32(size).u16(name.len() as u16);
        b.u16(fields.0.len() as u16).u16(0).u16(0).u16(0);
        b.u32(f.attributes & 0x37 | if f.folder { FILE_ATTRIBUTE_DIRECTORY } else { 0 }).u32(at);
        b.put(name.as_bytes()).put(&fields.0);
        p.directory.add_all(&b.0);
        p.count += 1;
        self.status.bytes_packed.store(p.at, Ordering::Relaxed);
        if !f.folder {
            done();
        }
        Ok(())
    }

    /// Writes the directory. Returns the size of the file.
    pub fn finish(self, comment: &[u8]) -> Res<u64> {
        let comment = &comment[..comment.len().min(0xffff)];
        let Progress { at, directory, count } = self.progress.into_inner().unwrap_or_else(|e| e.into_inner());
        let (begin, size) = (at, directory.len() as u64);
        self.file.write_at(at, &directory)?;
        let end = at + size;
        let mut b = Bytes::default();
        if count >= 0xffff || size >= FULL.into() || begin >= FULL.into() {
            b.u32(END_64).u64(END_64_SIZE as u64 - 12).u16(45).u16(45).u32(0).u32(0);
            b.u64(count).u64(count).u64(size).u64(begin);
            b.u32(LOCATOR).u32(0).u64(end).u32(1);
        }
        let few = count.min(0xffff) as u16;
        b.u32(END_32).u16(0).u16(0).u16(few).u16(few);
        b.u32(size.min(FULL.into()) as u32).u32(begin.min(FULL.into()) as u32);
        b.u16(comment.len() as u16).put(comment);
        self.file.write_at(end, &b.0)?;
        let total = end + b.0.len() as u64;
        self.file.set_size(total)?;
        Ok(total)
    }
}
