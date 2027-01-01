//! Files that lie somewhere else, such as an archive on the PC that keeps the backups of others.
//!
//! Whoever can reach such a file gives it a path (`mount`). From then on every function of the engine that takes a path takes this one as well, and messages call the file by it. It can be read, written, flushed and cut, which
//! is all that an archive with versions needs. Nothing else that a system does for a file works there: it is never mapped, has no date and no other names, and no other file can take its place.
//!
//! This PC cannot keep anybody over there from changing the file. That is up to whoever mounts it, see `MadeUp`.
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::{File, IN_USE, MadeUp, error_of, is_refusal};
use crate::base::pool::lock;
use crate::base::{heap, memory};
use crate::{Errc, Error, Result, StopToken};

/// What somebody wants to do with a file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    Read,
    /// To write to it, while others may read.
    Change,
    /// The same, and nobody else may have it open.
    Alone,
}
thread_local!(static ASKS: RefCell<Option<StopToken>> = const { RefCell::new(None) });
/// Reads something for a job. What is made up can take its time, and hears by `asked_by()` when nobody wants it any more.
pub fn ask_for<R>(stop: &StopToken, read: impl FnOnce() -> R) -> R {
    struct Before(Option<StopToken>);
    impl Drop for Before {
        fn drop(&mut self) {
            ASKS.replace(self.0.take());
        }
    }
    let _before = Before(ASKS.replace(Some(stop.clone())));
    read()
}
/// The job that this thread reads for at the moment. One that nobody ever cancels if it is not known.
pub fn asked_by() -> StopToken {
    ASKS.with_borrow(|stop| stop.clone().unwrap_or_default())
}

/// Who has a file open. On a disk the system sees to that.
#[derive(Default)]
struct Users {
    readers: usize,
    /// Whoever changes it, and how.
    writer: Option<How>,
}
impl Users {
    /// False if somebody is in the way.
    fn let_in(&mut self, how: How) -> bool {
        let is_free = match how {
            How::Read => self.writer != Some(How::Alone),
            How::Change => self.writer.is_none(),
            How::Alone => self.writer.is_none() && self.readers == 0,
        };
        match how {
            _ if !is_free => {}
            How::Read => self.readers += 1,
            how => self.writer = Some(how),
        }
        is_free
    }
    fn let_go(&mut self, how: How) {
        match how {
            How::Read => self.readers -= 1,
            _ => self.writer = None,
        }
    }
}

struct Place {
    path: PathBuf,
    made: Arc<dyn MadeUp>,
    users: Arc<Mutex<Users>>,
}
static PLACES: Mutex<Vec<Place>> = Mutex::new(Vec::new());
/// Who has which file open, whatever path it was opened by. Only for as long as it is mounted, or somebody still has it.
static KNOWN: Mutex<Vec<(Weak<dyn MadeUp>, Weak<Mutex<Users>>)>> = Mutex::new(Vec::new());
/// Those of this file: the same ones if it is mounted once more, or in another place.
fn users_of(made: &Arc<dyn MadeUp>) -> Arc<Mutex<Users>> {
    let mut known = lock(&KNOWN);
    known.retain(|(_, users)| users.strong_count() != 0);
    let is_it = |x: &&(Weak<dyn MadeUp>, Weak<Mutex<Users>>)| core::ptr::addr_eq(x.0.as_ptr(), Arc::as_ptr(made));
    if let Some(users) = known.iter().find(is_it).and_then(|x| x.1.upgrade()) {
        return users;
    }
    let users = Arc::default();
    known.push((Arc::downgrade(made), Arc::downgrade(&users)));
    users
}
/// For tests, see `pretend_elsewhere`.
static AROUND: Mutex<Option<Around>> = Mutex::new(None);
/// Whether there is anything at all in the two above. Hardly ever, and then nobody has to wait for a lock.
static ANY: AtomicBool = AtomicBool::new(false);
fn note_any(places: &[Place]) {
    ANY.store(!places.is_empty() || lock(&AROUND).is_some(), Ordering::Release);
}

/// From now on this path leads to that file, whatever the disk may have there. What has been mounted at the same path before is replaced, but stays for those who have it open.
pub fn mount(path: &Path, made: Arc<dyn MadeUp>) {
    let users = users_of(&made);
    let mut all = lock(&PLACES);
    all.retain(|x| x.path != path);
    all.push(Place { path: path.to_path_buf(), made, users });
    note_any(&all);
}
/// Nobody finds it there any more. Whoever has it open can go on.
pub fn unmount(path: &Path) {
    let mut all = lock(&PLACES);
    all.retain(|x| x.path != path);
    note_any(&all);
}
fn find(path: &Path) -> Option<(Arc<dyn MadeUp>, Arc<Mutex<Users>>)> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    lock(&PLACES).iter().find(|x| x.path == path).map(|x| (x.made.clone(), x.users.clone()))
}
/// Whether this path leads to a file that lies elsewhere. Then whatever the disk has there is something else.
pub fn is_elsewhere(path: &Path) -> bool {
    find(path).is_some()
}
/// The PC on which a mounted file lies, if it says so.
pub fn server_of(path: &Path) -> Option<SocketAddr> {
    find(path).and_then(|(made, _)| made.server())
}
/// The file around it, see `MadeUp::lies_in`.
pub fn lies_in(path: &Path) -> Option<PathBuf> {
    find(path).and_then(|(made, _)| made.lies_in().map(Path::to_path_buf))
}
/// What the file says about where it comes from. None if it does not lie elsewhere: then the disk knows.
pub(super) fn web_mark(path: &Path) -> Option<Vec<u8>> {
    find(path).map(|(made, _)| made.web_mark())
}
/// What whoever wants to put a new file there hears.
pub(super) fn refuse_to_replace(path: &Path) -> Result {
    let detail = "This archive isn't on this PC, so Furl can only add versions to it.";
    if is_elsewhere(path) { Err(Error::new(Errc::Unsupported, detail, path)) } else { Ok(()) }
}
/// Makes a file that lies elsewhere of one that has just been opened, or hands it back.
pub type Around = fn(File, How) -> Result<core::result::Result<Arc<dyn MadeUp>, File>>;
/// Lets the files that this function takes lie elsewhere, for tests: they are opened as always, and it does the rest.
pub fn pretend_elsewhere(around: Option<Around>) {
    let all = lock(&PLACES);
    *lock(&AROUND) = around;
    note_any(&all);
}

/// Opens a file, wherever it lies. `here`: does that if it is one on a disk.
pub(super) fn open(path: &Path, how: How, here: impl FnOnce() -> Result<File>) -> Result<File> {
    if !ANY.load(Ordering::Acquire) {
        return here();
    }
    let (made, users) = match find(path) {
        Some(place) => place,
        None => {
            let (file, around) = (here()?, *lock(&AROUND));
            let Some(around) = around else { return Ok(file) };
            match around(file, how)? {
                Ok(made) => (made, Arc::default()),
                Err(file) => return Ok(file),
            }
        }
    };
    if !lock(&users).let_in(how) {
        return Err(error_of(IN_USE[0], path));
    }
    // To read something a second time is only necessary for whoever adds a version.
    let room = if how == How::Change { (memory::available() / 8).min(MOST_KEPT) } else { 0 };
    let opened = Opened {
        made,
        path: path.to_path_buf(),
        how,
        users,
        gone: OnceLock::new(),
        written: AtomicU64::new(u64::MAX),
        kept: Mutex::default(),
        room: AtomicUsize::new(room as usize),
    };
    Ok(File::made_up(Arc::new(opened), path))
}

/// So much of what has been read is kept at most, if there is a lot of memory.
const MOST_KEPT: u64 = 1 << 30;
/// Such a file, for as long as somebody has it open.
struct Opened {
    made: Arc<dyn MadeUp>,
    path: PathBuf,
    how: How,
    users: Arc<Mutex<Users>>,
    /// Why the connection is lost, or whatever else there is no answer to. After that there are no more requests, neither to read nor to write: nobody knows what the file is like over there by then, and every attempt could take seconds.
    gone: OnceLock<Error>,
    /// The first place that somebody has written to. Everything in front of it is as it was when the file was opened.
    written: AtomicU64,
    /// What has been read of that and may be wanted once more, by its place. The first that comes stays: whoever comes back goes through all of it again from the beginning (`read_back`), and whatever has had to make room by then would always be what
    /// is wanted next.
    kept: Mutex<HashMap<u64, Arc<Vec<u8>>>>,
    room: AtomicUsize,
}
impl Opened {
    fn ask<R>(&self, request: impl FnOnce() -> Result<R>) -> Result<R> {
        if let Some(e) = self.gone.get() {
            return Err(e.clone());
        }
        request().map_err(|e| {
            let e = if e.path.as_os_str().is_empty() { Error { path: self.path.clone(), ..e } } else { e };
            // "No" is an answer as well, and so is a place that the disk over there does not read.
            let is_answer = e.code != Errc::Io || is_refusal(e.os_code);
            if is_answer { e } else { self.gone.get_or_init(|| e).clone() }
        })
    }
    fn is_as_it_was(&self, offset: u64, size: usize) -> bool {
        offset.saturating_add(size as u64) <= self.written.load(Ordering::Acquire)
    }
    fn keep(&self, offset: u64, data: &[u8]) {
        let left = |room: usize| room.checked_sub(data.len());
        if self.room.fetch_update(Ordering::Relaxed, Ordering::Relaxed, left).is_err() {
            return;
        }
        let mut copy = Vec::new();
        // nobody has to have it
        if heap::prepared(|| copy.try_reserve_exact(data.len())).is_ok() {
            copy.extend_from_slice(data);
            let (mut kept, copy) = (lock(&self.kept), Arc::new(copy));
            if heap::prepared(|| kept.try_reserve(1)).is_ok() {
                kept.insert(offset, copy);
            }
        }
    }
}
impl MadeUp for Opened {
    fn size(&self) -> u64 {
        self.made.size()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.ask(|| self.made.read_at(offset, to))
    }
    fn read_lasting(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let there = lock(&self.kept).get(&offset).filter(|x| x.len() == to.len()).cloned();
        if let Some(there) = there.filter(|_| self.is_as_it_was(offset, to.len())) {
            to.copy_from_slice(&there);
            return Ok(to.len());
        }
        let n = self.read_at(offset, to)?;
        // what this job has written itself is always read from over there, as that is what has to be right
        if n == to.len() && self.is_as_it_was(offset, n) {
            self.keep(offset, to);
        }
        Ok(n)
    }
    fn is_still(&self) -> bool {
        self.made.is_still()
    }
    fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        self.written.fetch_min(offset, Ordering::AcqRel);
        self.ask(|| self.made.write_at(offset, from))
    }
    fn flush(&self) -> Result {
        self.ask(|| self.made.flush())
    }
    fn set_size(&self, size: u64) -> Result {
        self.written.fetch_min(size, Ordering::AcqRel);
        self.ask(|| self.made.set_size(size))
    }
}
impl Drop for Opened {
    fn drop(&mut self) {
        lock(&self.users).let_go(self.how);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file in memory, which counts what is asked of it. From request number `fails` on there is an error.
    struct There {
        data: Mutex<Vec<u8>>,
        asked: AtomicUsize,
        fails: AtomicUsize,
        with: Error,
    }
    impl There {
        fn new(data: Vec<u8>, with: Error) -> Arc<Self> {
            let (data, asked, fails) = (Mutex::new(data), AtomicUsize::new(0), AtomicUsize::new(usize::MAX));
            Arc::new(Self { data, asked, fails, with })
        }
        fn answer(&self) -> Result {
            let n = self.asked.fetch_add(1, Ordering::Relaxed);
            if n < self.fails.load(Ordering::Relaxed) { Ok(()) } else { Err(self.with.clone()) }
        }
        fn asked(&self) -> usize {
            self.asked.swap(0, Ordering::Relaxed)
        }
    }
    impl MadeUp for There {
        fn size(&self) -> u64 {
            lock(&self.data).len() as u64
        }
        fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
            self.answer()?;
            let data = lock(&self.data);
            let from = data.get(offset as usize..).unwrap_or_default();
            let n = from.len().min(to.len());
            to[..n].copy_from_slice(&from[..n]);
            Ok(n)
        }
        fn is_still(&self) -> bool {
            true
        }
        fn write_at(&self, offset: u64, from: &[u8]) -> Result {
            self.answer()?;
            let (mut data, end) = (lock(&self.data), offset as usize + from.len());
            if data.len() < end {
                data.resize(end, 0);
            }
            data[offset as usize..end].copy_from_slice(from);
            Ok(())
        }
        fn flush(&self) -> Result {
            self.answer()
        }
        fn set_size(&self, size: u64) -> Result {
            self.answer()?;
            lock(&self.data).resize(size as usize, 0);
            Ok(())
        }
    }
    /// Mounted for as long as this is there.
    struct Mounted(PathBuf);
    impl Mounted {
        fn new(name: &str, there: &Arc<There>) -> Self {
            let path = std::env::temp_dir().join(format!("furl-{name}-{}", std::process::id())).join("a.furl");
            mount(&path, there.clone());
            Self(path)
        }
    }
    impl Drop for Mounted {
        fn drop(&mut self) {
            unmount(&self.0);
        }
    }

    #[test]
    fn who_has_it_open() {
        let there = There::new(vec![7; 100], Error::default());
        let at = Mounted::new("users", &there);
        let (read, change) = (|| File::open(&at.0), |alone| File::open_to_change(&at.0, alone));
        let is_in_use = |r: Result<File>| r.is_err_and(|e| e.code == Errc::AccessDenied && e.os_code == IN_USE[0]);
        let reader = read().unwrap();
        assert!(is_in_use(change(true)), "somebody reads it");
        let writer = change(false).unwrap();
        assert!(is_in_use(change(false)) && is_in_use(change(true)), "somebody changes it");
        let another = read().unwrap();
        drop((reader, writer));
        assert!(is_in_use(change(true)), "the second one still reads it");
        drop(another);
        let alone = change(true).unwrap();
        assert!(is_in_use(read()) && is_in_use(change(false)), "somebody is alone with it");
        drop(alone);
        // as long as it is mounted, and for whoever had it before
        let file = read().unwrap();
        assert!(is_elsewhere(&at.0) && file.size().unwrap() == 100);
        unmount(&at.0);
        assert!(!is_elsewhere(&at.0) && read().is_err_and(|e| e.code == Errc::NotFound));
        assert_eq!((file.read_at(98, &mut [0; 10]).unwrap(), file.path()), (2, &*at.0));
        // another one at the same place has nothing to do with it
        mount(&at.0, There::new(vec![1; 5], Error::default()));
        assert_eq!((change(true).unwrap().size().unwrap(), file.size().unwrap()), (5, 100));
    }

    /// The same file mounted once more, there or in another place, also after it was unmounted: whoever has it open still counts.
    #[test]
    fn mounted_twice() {
        let there = There::new(vec![7; 100], Error::default());
        let (at, other) = (Mounted::new("twice", &there), Mounted::new("twice-2", &there));
        let alone = File::open_to_change(&at.0, true).unwrap();
        for again in [false, true] {
            if again {
                unmount(&at.0);
                unmount(&other.0);
            }
            mount(&at.0, there.clone());
            mount(&other.0, there.clone());
            for path in [&at.0, &other.0] {
                assert!(File::open_to_change(path, true).is_err() && File::open(path).is_err());
            }
        }
        // another file at the same place has nothing to do with it
        mount(&at.0, There::new(vec![7; 100], Error::default()));
        assert!(File::open_to_change(&at.0, true).is_ok() && File::open(&other.0).is_err());
        drop(alone);
        assert!(File::open_to_change(&other.0, true).is_ok());
    }

    /// Nothing can take its place, and nothing is made beside it on the disk of this PC.
    #[test]
    fn it_is_not_replaced() {
        let at = Mounted::new("replaced", &There::new(vec![7; 100], Error::default()));
        let folder = at.0.parent().unwrap();
        std::fs::create_dir_all(folder).unwrap();
        for e in [super::super::NewFile::new(&at.0).err(), super::super::Original::hold(&at.0).err()] {
            assert!(e.is_some_and(|e| e.code == Errc::Unsupported && e.detail.contains("isn't on this PC")));
        }
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
        std::fs::remove_dir(folder).unwrap();
    }

    /// After the first request without an answer there are no others, whatever somebody wants, and everybody hears the same. But if the other side says no, or its disk does not read some place, that is only about this one.
    #[test]
    fn a_line_that_is_dead() {
        let refusal = if cfg!(windows) { 23 } else { 5 };
        for (code, os_code, is_dead) in [(Errc::Io, 0, true), (Errc::Io, refusal, false), (Errc::DiskFull, 0, false)] {
            let there = There::new(vec![7; 100], Error { os_code, ..Error::new(code, "The line is dead.", "") });
            let at = Mounted::new(&format!("dead-{code:?}-{os_code}"), &there);
            let (file, mut some) = (File::open_to_change(&at.0, false).unwrap(), [0; 10]);
            file.read_at(0, &mut some).unwrap();
            file.write_at(100, b"more").unwrap();
            assert_eq!((there.asked(), file.size().unwrap()), (2, 104));
            there.fails.store(0, Ordering::Relaxed);
            let e = file.read_at(0, &mut some).unwrap_err();
            assert_eq!((e.code, &e.detail[..], &e.path), (code, "The line is dead.", &at.0));
            there.fails.store(usize::MAX, Ordering::Relaxed);
            there.asked();
            let all = [
                file.read_at(0, &mut some).err(),
                file.read(0, &mut some, true).err(),
                file.read_lasting(0, &mut some).err(),
                file.write_at(0, b"x").err(),
                file.flush().err(),
                file.set_size(5).err(),
            ];
            assert_eq!(there.asked(), if is_dead { 0 } else { all.len() });
            assert!(all.iter().all(|x| if is_dead { x.as_ref() == Some(&e) } else { x.is_none() }), "{all:?}");
            // whoever opens it once more begins anew
            drop(file);
            assert!(File::open(&at.0).unwrap().read_at(0, &mut some).is_ok());
        }
    }

    /// What somebody has read is not asked for again, but only what lies in front of everything that he has written.
    #[test]
    fn what_is_kept() {
        let there = There::new((0..100).collect(), Error::default());
        let at = Mounted::new("kept", &there);
        let read = |file: &File, place: u64, size: usize| {
            let mut to = vec![0; size];
            let n = file.read_lasting(place, &mut to).unwrap();
            to.truncate(n);
            (to, there.asked())
        };
        let all = |a: u8, b: u8| (a..b).collect::<Vec<u8>>();
        // whoever only reads does so once
        let reader = File::open(&at.0).unwrap();
        assert_eq!((read(&reader, 10, 5), read(&reader, 10, 5)), ((all(10, 15), 1), (all(10, 15), 1)));
        drop(reader);
        let file = File::open_to_change(&at.0, false).unwrap();
        for (asked, _) in [(1, "at first"), (0, "again")] {
            assert_eq!(read(&file, 10, 5), (all(10, 15), asked));
            assert_eq!(read(&file, 50, 20), (all(50, 70), asked));
        }
        assert_eq!(read(&file, 10, 6), (all(10, 16), 1), "another size is something else");
        assert_eq!((read(&file, 95, 10), read(&file, 95, 10)), ((all(95, 100), 1), (all(95, 100), 1)), "the end");
        // what is written behind it changes nothing, and is read from there every time
        file.write_at(60, &[1; 20]).unwrap();
        there.asked();
        assert_eq!(read(&file, 10, 6), (all(10, 16), 0));
        assert_eq!((read(&file, 60, 5), read(&file, 60, 5)), ((vec![1; 5], 1), (vec![1; 5], 1)));
        let mixed = [all(50, 60), vec![1; 10]].concat();
        assert_eq!((read(&file, 50, 20), read(&file, 50, 20)), ((mixed.clone(), 1), (mixed, 1)), "only a part of it");
        // cut, and written in front
        file.set_size(12).unwrap();
        there.asked();
        assert_eq!((read(&file, 10, 6), read(&file, 0, 12)), ((all(10, 12), 1), (all(0, 12), 1)));
        assert_eq!(read(&file, 0, 12), (all(0, 12), 0));
        file.write_at(0, &[9]).unwrap();
        there.asked();
        assert_eq!(read(&file, 0, 12).0[..2], [9, 1]);
    }

    /// Whatever cannot be written to says so.
    #[test]
    fn what_is_only_there_to_be_read() {
        struct Nothing;
        impl MadeUp for Nothing {
            fn size(&self) -> u64 {
                0
            }
            fn read_at(&self, _: u64, _: &mut [u8]) -> Result<usize> {
                Ok(0)
            }
            fn is_still(&self) -> bool {
                true
            }
        }
        let file = File::made_up(Arc::new(Nothing), Path::new("nothing"));
        for r in [file.write_at(0, b"x"), file.flush(), file.set_size(1)] {
            assert_eq!(r.unwrap_err().code, Errc::Unsupported);
        }
    }
}
