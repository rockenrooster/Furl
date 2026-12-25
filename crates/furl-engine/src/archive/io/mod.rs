//! Files and folders: positional reads and writes from many threads, files as memory, names and times. What is special about a system is in a
//! folder of its own, with the same functions for all of them.
#[cfg(target_os = "linux")]
mod linux;
mod names;
mod scan;
#[cfg(windows)]
mod windows;

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(windows)]
use windows as system;

pub use names::{lower, lower_wide, numbered, wildcard_match};
pub use scan::{Found, refresh_size, scan};
pub use system::*;

use crate::base::Sent;
use crate::base::heap;
use crate::base::pool::{lock, wait};
use crate::{Errc, Error, Result, numbered_archive};

/// `os_code`: as the system counts them.
pub fn error_of(os_code: u32, path: &Path) -> Error {
    Error { code: classify(os_code), path: path.to_path_buf(), os_code, ..Default::default() }
}

/// Something that is read like a file, although nobody has written one.
pub trait MadeUp: Send + Sync {
    fn size(&self) -> u64;
    /// Returns fewer bytes only at the end. Whoever asks twice has to get the same, if it `is_still`.
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize>;
    /// Nobody can change what it is made of.
    fn is_still(&self) -> bool;
}
impl core::fmt::Debug for dyn MadeUp {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{} bytes that are made up", self.size())
    }
}

static NEVER_MAP: AtomicBool = AtomicBool::new(false);
/// Files are only mapped into memory on disks whose file system is known to do that well. This treats all disks as if they had another one, for
/// tests.
pub fn never_map(never: bool) {
    NEVER_MAP.store(never, Ordering::Relaxed);
}
static PART_SIZE: AtomicU64 = AtomicU64::new(16 << 20);
/// Big files that are being made are mapped in parts of so many bytes: 16 MB unless a test wants something else, always a
/// multiple of `HASH_LEAF`.
pub fn part_size() -> u64 {
    PART_SIZE.load(Ordering::Relaxed)
}
/// Not to be changed while anything is extracted.
pub fn set_part_size(bytes: u64) {
    PART_SIZE.store(bytes, Ordering::Relaxed);
}

/// Below this a plain read is quicker than setting up a mapping.
const MAP_FROM: u64 = 256 * 1024;

impl File {
    /// Like `read_at()`, but in steps: `seen` is called for every `step` bytes as soon as they are there and still in the
    /// cache, with their position in `to`. `together`: other threads read the same file at the same time. They would have
    /// to take turns with `read_at()`.
    pub fn read_steps(
        &self, offset: u64, to: &mut [u8], together: bool, step: usize, mut seen: impl FnMut(&[u8], usize),
    ) -> Result<usize> {
        let mut done = 0;
        while done < to.len() {
            let n = step.min(to.len() - done);
            let part = &mut to[done..done + n];
            let from = offset + done as u64;
            // the plain way also tells what went wrong
            let got = match together.then(|| self.read_beside_others(from, part)).flatten() {
                Some(got) => got,
                None => self.read_at(from, part)?,
            };
            if got != 0 {
                seen(&part[..got], done);
            }
            done += got;
            if got < n {
                break;
            }
        }
        Ok(done)
    }
    /// The same without anybody watching.
    pub fn read(&self, offset: u64, to: &mut [u8], together: bool) -> Result<usize> {
        self.read_steps(offset, to, together, 1 << 20, |_, _| {})
    }
}

/// Fills a file from front to back although its pieces come from many threads and in any order. Files that are not mapped
/// need that: whoever writes beyond the end makes the file system fill the gap with zeros on the disk first, which takes
/// up to a hundred times as long as the data itself.
pub struct FrontToBack {
    state: Mutex<Filling>,
    idle: Condvar,
}
struct Filling {
    waiting: BTreeMap<u64, Waiting>,
    next: u64,
    busy: bool,
    broken: bool,
}
enum Waiting {
    Copy(Vec<u8>),
    Stays(Sent<*const [u8]>),
}
impl Waiting {
    fn data(&self) -> &[u8] {
        match self {
            Waiting::Copy(data) => data,
            Waiting::Stays(data) => unsafe { &*data.get() },
        }
    }
}
impl FrontToBack {
    pub fn new(begin: u64) -> Self {
        let state = Filling { waiting: BTreeMap::new(), next: begin, busy: false, broken: false };
        Self { state: Mutex::new(state), idle: Condvar::new() }
    }
    /// Writes a piece if everything before it is there, and then what has been waiting behind it. Otherwise the piece waits,
    /// as a copy unless the data `stays` where it is. Reports each error once, to whoever was writing.
    ///
    /// # Safety
    /// What `stays` is there and does not change until `settle()` or until this goes.
    pub unsafe fn write(&self, file: &File, offset: u64, data: &[u8], stays: bool) -> Result {
        let mut s = lock(&self.state);
        if s.broken || data.is_empty() {
            return Ok(());
        }
        if offset < s.next {
            // a second time
            drop(s);
            return file.write_at(offset, data);
        }
        if s.busy || offset != s.next {
            // whoever is writing takes it along if it is its turn by then
            let piece = if stays { Waiting::Stays(Sent(data)) } else { Waiting::Copy(heap::copy_of(data)) };
            s.waiting.insert(offset, piece);
            return Ok(());
        }
        s.busy = true;
        let (mut offset, mut taken) = (offset, Waiting::Stays(Sent(data)));
        loop {
            drop(s);
            let r = file.write_at(offset, taken.data());
            s = lock(&self.state);
            if r.is_err() {
                s.broken = true;
                s.waiting.clear();
            }
            s.next += taken.data().len() as u64;
            let next = s.next;
            match s.waiting.remove(&next) {
                Some(piece) => (offset, taken) = (next, piece),
                None => {
                    s.busy = false;
                    self.idle.notify_all();
                    return r;
                }
            }
        }
    }
    /// Waits for threads that are still writing. Call it when all pieces have come and before the file is closed. False if a
    /// write has failed or a piece has never come.
    #[must_use]
    pub fn settle(&self) -> bool {
        let mut s = lock(&self.state);
        while s.busy {
            s = wait(&self.idle, s);
        }
        !s.broken && s.waiting.is_empty()
    }
}

/// Makes a folder, and those above it that are missing. It may be there already.
pub fn make_folder(p: &Path) -> Result {
    let name = name_for(p);
    let make = || create_folder(&name).map(|_| ()).map_err(|e| error_of(e, p));
    match (make(), p.parent()) {
        (Err(e), Some(above)) if e.code == Errc::NotFound && !above.as_os_str().is_empty() && above != p => {
            make_folder(above).map_err(|above| Error { path: p.to_path_buf(), ..above })?;
            make()
        }
        (done, _) => done,
    }
}
/// Where something from an archive goes. `name`: with '/', in a folder.
pub fn local_path(folder: &Path, name: &str) -> PathBuf {
    let mut p = folder.to_path_buf();
    p.extend(name.split('/').map(disk_name));
    p
}

/// A file that is written under another name and takes the place of `target` when it is complete. If that does not happen,
/// whatever the reason, nothing of it stays behind.
pub struct NewFile {
    target: PathBuf,
    /// Where it goes instead, because something else is there.
    placed: Option<PathBuf>,
    temporary: PathBuf,
    // The same as the system wants them, made early so that nothing can fail at the end.
    from: Name,
    to: Name,
    file: Option<Arc<File>>,
    /// The file, under its temporary name.
    there: bool,
}
impl NewFile {
    pub fn new(target: &Path) -> Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let refuse = |os_code| Error {
            code: Errc::InvalidArgument,
            detail: NOT_A_NAME.into(),
            path: target.to_path_buf(),
            os_code,
        };
        let (process, time) = (std::process::id(), now() / 10_000 % 100_000);
        let end = format!(".{process}-{time}-{}.tmp", COUNT.fetch_add(1, Ordering::Relaxed) + 1);
        // not after all the work
        let leaf = temporary_name(target.file_name().unwrap_or_default(), &end).ok_or_else(|| refuse(NAME_TOO_LONG))?;
        let folder = target.parent().unwrap_or(Path::new(""));
        let temporary = folder.join(leaf);
        let (from, to) = (name_for(&temporary), name_for(target));
        let file = File::create(&temporary, true).map_err(|e| match e.os_code {
            NO_SUCH_NAME => refuse(e.os_code),
            // it is not the new file that is missing
            NO_SUCH_FOLDER => Error { path: folder.to_path_buf(), ..e },
            _ => Error { path: target.to_path_buf(), ..e },
        })?;
        Ok(Self {
            target: target.to_path_buf(),
            placed: None,
            temporary,
            from,
            to,
            file: Some(Arc::new(file)),
            there: true,
        })
    }
    pub fn file(&self) -> &Arc<File> {
        self.file.as_ref().unwrap()
    }
    pub fn temporary(&self) -> &Path {
        &self.temporary
    }
    pub fn target(&self) -> &Path {
        &self.target
    }
    /// Closes the file, for others who are to write to it.
    pub fn close(&mut self) {
        self.file = None;
    }
    /// Gives the file its name, in one step that nothing can come between. If something with that name is there it is
    /// replaced, or else, if it is to be kept, the file gets a number. Returns the path that it has in the end.
    pub fn put_in_place(mut self, web_mark: &[u8], keep_existing: bool) -> Result<PathBuf> {
        self.close();
        set_web_mark(&self.temporary, web_mark);
        let mut number = 2;
        while let Err(e) = rename(&self.from, &self.to, !keep_existing) {
            let e = error_of(e, &self.target);
            if !keep_existing || e.code != Errc::AlreadyExists {
                return Err(e);
            }
            let next = numbered_archive(&self.target, number);
            self.to = name_for(&next);
            self.placed = Some(next);
            number += 1;
        }
        self.there = false;
        Ok(self.placed.take().unwrap_or_else(|| core::mem::take(&mut self.target)))
    }
}
impl Drop for NewFile {
    fn drop(&mut self) {
        self.close();
        if self.there {
            delete(&self.from);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for a test, gone in the end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("furl-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn files_come_and_go() {
        let folder = Folder::new("files");
        let path = folder.0.join("a.bin");
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i ^ i >> 9) as u8).collect();
        {
            let f = File::create(&path, false).unwrap();
            f.write_at(5, &data).unwrap();
            f.write_at(0, b"12345").unwrap();
            f.set_modified(131_000_000_000_000_000).unwrap();
        }
        assert_eq!(File::create(&path, false).err().unwrap().code, Errc::AlreadyExists);
        let f = File::open(&path).unwrap();
        assert_eq!(f.size().unwrap(), 3_000_005);
        for together in [false, true] {
            let mut back = vec![0; data.len() + 100];
            let mut steps = Vec::new();
            let n = f.read_steps(5, &mut back, together, 1 << 20, |x, at| steps.push((x.len(), at))).unwrap();
            assert_eq!((n, back[..n] == data[..]), (data.len(), true));
            assert_eq!(steps, [(1 << 20, 0), (1 << 20, 1 << 20), (data.len() - (2 << 20), 2 << 20)]);
            assert_eq!(f.read(4_000_000, &mut back, together).unwrap(), 0);
        }
        drop(f);
        let new = NewFile::new(&path).unwrap();
        new.file().write_at(0, b"new").unwrap();
        let temporary = new.temporary().to_path_buf();
        assert!(temporary.exists());
        assert_eq!(new.put_in_place(b"[ZoneTransfer]\r\nZoneId=3\r\n", false).unwrap(), path);
        assert!(!temporary.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(web_mark(&path), if cfg!(windows) { &b"[ZoneTransfer]\r\nZoneId=3\r\n"[..] } else { b"" });
        // several that want the same name at the same time: nobody loses anything
        std::fs::create_dir(folder.0.join("b (3).tar.gz")).unwrap();
        let places = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for i in 0..8 {
                let (folder, places) = (&folder.0, &places);
                scope.spawn(move || {
                    let new = NewFile::new(&folder.join("b.tar.gz")).unwrap();
                    new.file().write_at(0, &[i]).unwrap();
                    let place = new.put_in_place(b"", true).unwrap();
                    assert_eq!(std::fs::read(&place).unwrap(), [i]);
                    lock(places).push(place);
                });
            }
        });
        let mut places = places.into_inner().unwrap();
        places.sort();
        let names = ["b (2)", "b (4)", "b (5)", "b (6)", "b (7)", "b (8)", "b (9)", "b"];
        assert_eq!(places, names.map(|name| folder.0.join(format!("{name}.tar.gz"))));
        let temporary = NewFile::new(&path).unwrap().temporary().to_path_buf();
        assert!(!temporary.exists() && path.exists());
        assert_eq!(File::open(&folder.0.join("none")).err().unwrap().code, Errc::NotFound);
        let nowhere = NewFile::new(&folder.0.join("no/b")).err().unwrap();
        assert_eq!((nowhere.code, nowhere.path), (Errc::NotFound, folder.0.join("no")));
        if cfg!(windows) {
            let e = NewFile::new(&folder.0.join("a?b")).err().unwrap();
            assert_eq!((e.code, e.os_code), (Errc::InvalidArgument, NO_SUCH_NAME));
        }
        let e = NewFile::new(&folder.0.join("a".repeat(256))).err().unwrap();
        assert_eq!((e.code, e.os_code), (Errc::InvalidArgument, NAME_TOO_LONG));
    }

    #[test]
    fn from_front_to_back() {
        let folder = Folder::new("order");
        let f = File::create(&folder.0.join("x"), true).unwrap();
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 >> 3) as u8).collect();
        let order = FrontToBack::new(0);
        std::thread::scope(|scope| {
            for t in 0..4 {
                let (order, f, data) = (&order, &f, &data);
                scope.spawn(move || {
                    for i in (0..100).rev().filter(|i| i % 4 == t) {
                        unsafe { order.write(f, i * 1000, &data[i as usize * 1000..][..1000], i % 3 == 0) }.unwrap();
                    }
                });
            }
        });
        assert!(order.settle());
        let mut back = vec![0; data.len()];
        f.read_at(0, &mut back).unwrap();
        assert!(back == data);
        let gap = FrontToBack::new(0);
        unsafe { gap.write(&f, 10, b"x", false) }.unwrap();
        assert!(!gap.settle());
    }

    #[test]
    fn mappings() {
        let folder = Folder::new("map");
        let f = File::create(&folder.0.join("x"), true).unwrap();
        let data: Vec<u8> = (0..20_000_000u32).map(|i| (i.wrapping_mul(0x9e37_79b1) >> 24) as u8).collect();
        for together in [false, true] {
            f.set_size(0).unwrap();
            let map = if together {
                Mapping::in_parts(&f, data.len() as u64)
            } else {
                Mapping::for_writing(&f, 0, data.len() as u64, false)
            };
            // a disk without mappings is no failure
            let Some(map) = map.unwrap() else { return };
            for (i, part) in data.chunks(1 << 20).enumerate() {
                assert!(unsafe { map.put((i as u64) << 20, part) });
            }
            map.let_go(0);
            drop(map);
            let mut back = vec![0; data.len()];
            f.read_at(0, &mut back).unwrap();
            assert!(back == data);
        }
        let view = View::of(&f, 70_001, 1_000_000).unwrap();
        assert!(unsafe { core::slice::from_raw_parts(view.data(), view.len()) } == &data[70_001..1_070_001]);
        assert!(View::of(&f, 0, data.len() as u64 + 1).is_none());
    }

    #[test]
    fn folders_are_listed_in_order() {
        let folder = Folder::new("scan");
        for (name, size) in [("b/2.txt", 5), ("b/c/3.txt", 0), ("a/1.tmp", 1), ("a/1.txt", 7), ("z.txt", 2)] {
            let path = folder.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![1; size]).unwrap();
        }
        let pool = crate::base::pool::Pool::new(4).unwrap();
        let inputs = [
            crate::Input { source: folder.0.clone(), archive_path: "x\\y/".into() },
            folder.0.join("z.txt").into(),
            folder.0.join("none").into(),
        ];
        let seen = AtomicU32::new(0);
        let list = |more: bool| {
            scan(&inputs, &["*.tmp".into()], &pool, &|_| {
                seen.fetch_add(1, Ordering::Relaxed);
                more
            })
        };
        let (found, skipped) = list(true).unwrap();
        let names: Vec<(&str, u64)> = found.iter().map(|f| (&f.name[..], f.size)).collect();
        let expected = [
            ("x/y", 0),
            ("x/y/a", 0),
            ("x/y/b", 0),
            ("x/y/z.txt", 2),
            ("x/y/a/1.txt", 7),
            ("x/y/b/2.txt", 5),
            ("x/y/b/c", 0),
            ("x/y/b/c/3.txt", 0),
            ("z.txt", 2),
        ];
        assert_eq!(names, expected);
        assert_eq!(seen.load(Ordering::Relaxed), 9);
        assert_eq!((skipped.len(), skipped[0].reason.code), (1, Errc::NotFound));
        assert!(matches!(list(false), Err(crate::base::Fault::Cancelled)));
    }
}
