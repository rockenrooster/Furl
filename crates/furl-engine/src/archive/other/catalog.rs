//! What is in archives of other kinds, and what goes wrong with single files of them.
//!
//! Anything can stand in such an archive: names that lead elsewhere, the same one twice, or a file where others need a
//! folder. Items must have names that work, each of them only once whatever the case.
use core::sync::atomic::{AtomicUsize, Ordering};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Condvar, Mutex};

use super::Originals;
use super::reader::{plain_path, tidy_name};
use super::volumes::{Known, Volumes};
use crate::archive::attributes::known_here;
use crate::archive::contents::{Listing, Target, not_good};
use crate::archive::index::{Item, MOST_RAW};
use crate::archive::io;
use crate::archive::progress::Status;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, Priority, lock, wait};
use crate::base::{Fault, Res};
use crate::{DAMAGED_OR_LOCKED, Errc, Error, MethodShare, extension_length};

/// Which item an entry of the archive belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Belongs {
    To(u32),
    /// A folder without a name.
    Nowhere,
    /// A file that a later one of the same name replaces, which is this item.
    ReplacedBy(u32),
}
impl Belongs {
    pub fn item(self) -> Option<usize> {
        if let Belongs::To(i) = self { Some(i as usize) } else { None }
    }
}

#[derive(Default)]
pub struct Catalog {
    /// Taken out when the archive is listed.
    pub items: Vec<Item>,
    pub originals: Originals,
    /// By the number of the entry in the archive. Folders can come several times.
    pub belongs: Vec<Belongs>,
    /// By item.
    pub packed: Vec<u64>,
    /// Files with the very same name are different ones, and none of them replaces another.
    pub all_stay: bool,
    /// Bytes of all files.
    total: u64,
}
/// What the name of a file begins with that has none anybody could use, such as "" or ".", or one that nobody can read. No tidy name begins like this. What stands in the archive follows, or a
/// number, as two of these are two files.
const NO_NAME: &str = "/";
impl Catalog {
    /// Entries have to be added in their order. An error if there is more in them than anybody can have.
    pub fn add(&mut self, name: &str, backslash_separates: bool, mut item: Item, packed: u64) -> Res {
        self.total = self.total.saturating_add(item.size);
        if self.total > MOST_RAW {
            return Err(Fault::Damaged);
        }
        let mut tidy = tidy_name(name, backslash_separates);
        item.path = plain_path(&tidy);
        if item.path.is_empty() {
            if item.folder {
                self.belongs.add(Belongs::Nowhere); // "./" and the like
                return Ok(());
            }
            item.path = "unnamed".into();
        }
        if tidy.is_empty() {
            tidy = format!("{NO_NAME}{name}");
        } else if item.path == tidy {
            tidy.clear();
        }
        self.originals.names.add(tidy);
        self.originals.attributes.add(item.attributes);
        item.attributes = known_here(item.attributes);
        self.belongs.add(Belongs::To(self.items.len() as u32));
        self.items.add(item);
        self.packed.add(packed);
        Ok(())
    }

    /// The same for one whose name nobody can read. `shown`: as much of it as there is. Another file can really be called like that, and it is no other version of this one.
    pub fn add_unreadable(&mut self, shown: &str, item: Item, packed: u64) -> Res {
        let before = self.items.len();
        self.add(shown, false, item, packed)?;
        if self.items.len() > before {
            *self.originals.names.last_mut().unwrap() = format!("{NO_NAME}{}", self.belongs.len());
        }
        Ok(())
    }

    /// Settles which of them stay and what they are called.
    pub fn finish(&mut self) {
        let (mut items, names) = (core::mem::take(&mut self.items), core::mem::take(&mut self.originals.names));
        let (attributes, packed) = (core::mem::take(&mut self.originals.attributes), core::mem::take(&mut self.packed));
        let n = items.len();
        // Of files with the very same name the last one counts: that is how archives on tapes are kept up to date. Names that
        // only become the same because of what Windows does not take are not meant.
        let mut last: HashMap<&str, usize> = HashMap::new();
        let mut later: Vec<Option<usize>> = heap::filled(None, n); // what replaces it
        for i in (0..n).filter(|&i| !self.all_stay && !items[i].folder) {
            let name = if names[i].is_empty() { &items[i].path } else { &names[i] };
            last.make_room();
            if let Some(before) = last.insert(name, i) {
                later[before] = Some(i);
            }
        }
        // All folders there are, as numbers made from their paths: a small archive can hold names with thousands of levels, and
        // paths for all of them would fill the memory.
        let mut folders: HashSet<u64> = HashSet::new();
        let number = |path: &str, mut parents: Option<&mut HashSet<u64>>| {
            let mut n = 0xcbf2_9ce4_8422_2325u64;
            for c in path.bytes() {
                if c == b'/'
                    && let Some(folders) = &mut parents
                {
                    folders.make_room();
                    folders.insert(n);
                }
                n = (n ^ u64::from(c)).wrapping_mul(0x100_0000_01b3);
            }
            n
        };
        for i in (0..n).filter(|&i| later[i].is_none()) {
            let x = number(&io::key_of(&items[i].path), Some(&mut folders));
            if items[i].folder {
                folders.make_room();
                folders.insert(x);
            }
        }
        let mut listed: HashMap<String, u32> = HashMap::new(); // folders
        let mut files: HashMap<String, u32> = HashMap::new(); // with the number that the next one like it may get
        // A file without a name gets one that no other file has, wherever that comes. From then on it is called that: if it had the name of another one, whoever replaces that would replace both.
        let nameless = |i: &usize| later[*i].is_none() && names[*i].starts_with(NO_NAME);
        if (0..n).any(|i| nameless(&i)) {
            let mut taken: HashSet<String> = HashSet::new();
            for i in (0..n).filter(|i| later[*i].is_none() && !items[*i].folder && !nameless(i)) {
                taken.make_room();
                taken.insert(io::key_of(&items[i].path));
            }
            let mut next = 2;
            for i in (0..n).filter(nameless) {
                let shown = items[i].path.clone();
                while taken.contains(&io::key_of(&items[i].path))
                    || files.contains_key(&io::key_of(&items[i].path))
                    || folders.contains(&number(&io::key_of(&items[i].path), None))
                {
                    items[i].path = io::numbered(&shown, next);
                    next += 1;
                }
                files.make_room();
                files.insert(io::key_of(&items[i].path), 2);
            }
        }
        let mut moved = heap::filled(0u32, n);
        for (i, ((mut item, mut name), (attributes, packed))) in
            items.into_iter().zip(names).zip(attributes.into_iter().zip(packed)).enumerate()
        {
            if later[i].is_some() {
                continue;
            }
            let k = self.items.len() as u32;
            let key = io::key_of(&item.path);
            listed.make_room();
            files.make_room();
            if item.folder {
                match listed.entry(key) {
                    Entry::Occupied(x) => {
                        moved[i] = *x.get();
                        continue;
                    }
                    Entry::Vacant(x) => _ = x.insert(k),
                }
            } else {
                let mut fresh = name.starts_with(NO_NAME);
                files.entry(key.clone()).or_insert_with(|| {
                    fresh = true;
                    2
                });
                if !fresh || (!name.starts_with(NO_NAME) && folders.contains(&number(&key, None))) {
                    let other = loop {
                        let next = files.get_mut(&key).unwrap();
                        let other = io::numbered(&item.path, *next);
                        *next += 1;
                        let key = io::key_of(&other);
                        files.make_room();
                        if !folders.contains(&number(&key, None))
                            && let Entry::Vacant(x) = files.entry(key)
                        {
                            x.insert(2);
                            break other;
                        }
                    };
                    let path = core::mem::replace(&mut item.path, other);
                    if name.is_empty() {
                        name = path;
                    }
                }
            }
            if name.starts_with(NO_NAME) {
                name.clear();
            }
            moved[i] = k;
            self.items.add(item);
            self.originals.names.add(name);
            self.originals.attributes.add(attributes);
            self.packed.add(packed);
        }
        for i in (0..n).rev() {
            if let Some(next) = later[i] {
                moved[i] = moved[next];
            }
        }
        for belongs in &mut self.belongs {
            if let Belongs::To(i) = *belongs {
                let i = i as usize;
                *belongs = if later[i].is_none() { Belongs::To(moved[i]) } else { Belongs::ReplacedBy(moved[i]) };
            }
        }
    }
    /// The entry of every item; for folders the last one of several.
    pub fn entries(&self) -> Vec<u32> {
        let mut entries = heap::filled(0, self.items.len());
        for (k, belongs) in self.belongs.iter().enumerate() {
            if let Some(i) = belongs.item() {
                entries[i] = k as u32;
            }
        }
        entries
    }
}

/// What nobody can know: shares in the size of the archive, as if everything was packed equally well. `is_disk`: nothing in there is packed, and most of it may be free space.
pub fn share_out(list: &mut Listing, is_disk: bool) -> Res {
    let packed = Volumes::open(&list.path, &Known::default())?.size();
    let info = &mut list.info;
    info.bytes_packed = packed;
    let share = match info.bytes_unpacked {
        _ if is_disk => 1.0,
        0 => 0.0,
        all => packed as f64 / all as f64,
    };
    for e in &mut list.entries {
        e.packed = (e.size as f64 * share + 0.5) as u64;
    }
    let name = info.format_name.clone();
    info.methods.push(MethodShare { name, bytes_in: info.bytes_unpacked, bytes_packed: packed });
    Ok(())
}
/// What is packed but no archive gets its name from the file.
pub fn name_without_ending(path: &Path) -> String {
    let file = Volumes::name(path).file_name().unwrap_or_default().to_string_lossy().into_owned();
    file[..file.len() - extension_length(&file)].to_string()
}

/// What the part of a file is called whose end is missing: nobody may take it for all of it. "log.txt" becomes "log (incomplete).txt".
pub fn incomplete_name(name: &str) -> String {
    const MARK: &str = " (incomplete)";
    let (stem, end) = name.split_at(name.rfind('.').filter(|&dot| dot > 0).unwrap_or(name.len()));
    let mut stem = stem.to_string();
    // no disk takes longer ones
    while stem.encode_utf16().count() + MARK.len() + end.encode_utf16().count() > 255 && stem.pop().is_some() {}
    stem + MARK + end
}

/// Whoever takes a folder out of an archive that is damaged itself does not see what was in there. Who wants all of it gets the damage as an error.
pub fn may_lack(damage: &Option<Error>) -> Option<Error> {
    let detail = "This archive is damaged. Some files may be missing.";
    damage.as_ref().map(|e| Error::new(Errc::NotFound, detail, &e.path))
}

/// Reports what went wrong with single items, or keeps the first one if nobody else keeps a list.
pub struct Outcome<'a> {
    target: &'a dyn Target,
    items: &'a [Item],
    status: &'a Status,
    first: Mutex<Option<Error>>,
}
impl<'a> Outcome<'a> {
    pub fn new(target: &'a dyn Target, items: &'a [Item], status: &'a Status) -> Self {
        Self { target, items, status, first: Mutex::new(None) }
    }
    fn done(&self) {
        self.status.files_done.fetch_add(1, Ordering::Relaxed);
    }
    fn keep(&self, e: Error) {
        lock(&self.first).get_or_insert(e);
        self.done();
    }
    fn path(&self, item: u32) -> &Path {
        Path::new(&self.items[item as usize].path)
    }
    pub fn close(&self, item: u32, good: bool) -> Res {
        self.target.close(item, good)?;
        if good {
            self.done()
        } else {
            self.keep(not_good(self.path(item)))
        }
        Ok(())
    }
    pub fn refuse(&self, item: u32, mut why: Error) -> Res {
        if why.code == Errc::WrongPassword {
            // the archive is open, so it is right for others
            why.detail = DAMAGED_OR_LOCKED.into();
        }
        self.target.refuse(item, why.clone())?;
        self.keep(Error { path: self.path(item).to_path_buf(), ..why });
        Ok(())
    }
    /// Nothing is wrong with a link: it just cannot be extracted.
    pub fn link(&self, item: u32, why: Error) -> Res {
        if !self.target.is_a_test() {
            self.target.refuse(item, why)?;
        }
        self.done();
        Ok(())
    }
    /// Whether nothing is wrong with any of them so far.
    pub fn is_good(&self) -> bool {
        lock(&self.first).is_none()
    }
    pub fn result(self) -> Res {
        let first = self.first.into_inner().unwrap_or_else(|e| e.into_inner());
        first.filter(|_| !self.target.keeps_a_list()).map_or(Ok(()), |e| Err(e.into()))
    }
    /// What comes out at the end. Whoever wants everything has to know if something may be missing because of the `damage`
    /// of the archive itself.
    pub fn verdict(self, damage: &Option<Error>, all: bool, whole: bool) -> Res {
        match damage {
            Some(damage) if whole && (all || self.target.is_a_test()) => Err(damage.clone().into()),
            _ => self.result(),
        }
    }
}

/// Creating a file takes longer than filling it. So whoever unpacks hands small ones over as a whole to other threads.
pub struct Handover<'a> {
    write: &'a (dyn Fn(&Parcel) -> Res + Sync),
    state: Mutex<Queue>,
    moved: Condvar,
    held: AtomicUsize,
}
#[derive(Default)]
pub struct Parcel {
    pub items: Vec<u32>,
    pub data: Vec<u8>,
    pub good: bool,
}
#[derive(Default)]
struct Queue {
    waiting: VecDeque<Parcel>,
    finished: bool,
    fault: Option<Fault>,
}
pub const SMALL: u64 = 1 << 20;
impl<'a> Handover<'a> {
    /// Bytes that are waiting.
    const MOST: usize = 32 << 20;

    /// Runs `unpack` in one thread and `write` for everything it puts in here in the others.
    pub fn run(
        pool: &Pool, unpack: impl FnOnce(&Handover) -> Res + Send, write: &'a (dyn Fn(&Parcel) -> Res + Sync),
    ) -> Res {
        let h = Self { write, state: Mutex::default(), moved: Condvar::new(), held: AtomicUsize::new(0) };
        let unpack = Mutex::new(Some(unpack));
        let r = pool.each(pool.size().clamp(2, 9), Priority::Normal, |k| {
            let r = crate::base::pool::attempt(|| {
                if k == 0 {
                    let unpack = lock(&unpack).take();
                    return unpack.map_or(Ok(()), |unpack| unpack(&h));
                }
                while let Some(p) = h.take(true) {
                    (h.write)(&p)?;
                }
                Ok(())
            });
            if k == 0 || r.is_err() {
                h.finish(r.as_ref().err().cloned());
            }
            r
        });
        // the first one; the others only follow from it
        let first = lock(&h.state).fault.take();
        first.map_or(r, Err)
    }
    /// When the others do not keep up, whoever unpacks takes part in their work: there may be none.
    pub fn put(&self, p: Parcel) -> Res {
        {
            let mut s = lock(&self.state);
            if s.fault.is_some() {
                return Err(Fault::Cancelled);
            }
            self.held.fetch_add(p.data.len(), Ordering::Relaxed);
            heap::enqueue(&mut s.waiting, p);
        }
        self.moved.notify_one();
        while self.held.load(Ordering::Relaxed) > Self::MOST {
            let Some(mine) = self.take(false) else { break };
            (self.write)(&mine)?;
        }
        Ok(())
    }
    fn take(&self, patient: bool) -> Option<Parcel> {
        let mut s = lock(&self.state);
        while patient && s.waiting.is_empty() && !s.finished {
            s = wait(&self.moved, s);
        }
        if s.fault.is_some() {
            return None;
        }
        let p = s.waiting.pop_front()?;
        self.held.fetch_sub(p.data.len(), Ordering::Relaxed);
        Some(p)
    }
    fn finish(&self, fault: Option<Fault>) {
        let mut s = lock(&self.state);
        if !s.finished && s.fault.is_none() {
            s.fault = fault;
        }
        s.finished = true;
        self.moved.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(entries: &[(&str, bool)]) -> Catalog {
        let mut c = Catalog::default();
        for (name, folder) in entries {
            c.add(name, true, Item { folder: *folder, ..Default::default() }, 1).unwrap();
        }
        c.finish();
        c
    }

    #[test]
    fn nobody_has_that_much() {
        let mut c = Catalog::default();
        let mut add = |size| c.add("a", true, Item { size, ..Default::default() }, 1);
        assert!(add(MOST_RAW - 5).is_ok() && add(5).is_ok() && add(1).is_err() && add(u64::MAX).is_err());
    }
    #[test]
    fn names_work_and_come_once() {
        let c = catalog(&[
            ("a/x.txt", false),
            ("./", true),
            ("A\\X.TXT", false),
            ("a", true),
            ("a/", true),
            ("b", false),
            ("b/c", false),
            ("../d:e", false),
            ("a/x.txt", false),
            ("", false),
            ("unnamed", false),
        ]);
        let paths: Vec<&str> = c.items.iter().map(|i| &i.path[..]).collect();
        let (d_e, again) = (format!("__/{}", io::name_from_outside("d:e")), io::CASE_MATTERS);
        let x = if again { "a/x.txt" } else { "a/x (2).txt" };
        assert_eq!(paths, ["A/X.TXT", "a", "b (2)", "b/c", &d_e, x, "unnamed (2)", "unnamed"]);
        let names = ["", "", "b", "", "../d:e", if again { "" } else { "a/x.txt" }, "", ""];
        assert_eq!(c.originals.names, names);
        use Belongs::*;
        let belongs = [ReplacedBy(5), Nowhere, To(0), To(1), To(1), To(2), To(3), To(4), To(5), To(6), To(7)];
        assert_eq!(c.belongs, belongs);
    }

    /// A file that is shown under a name of ours never has that of another one, wherever that comes.
    #[test]
    fn a_name_of_its_own() {
        for order in [[0, 1, 2], [1, 0, 2], [2, 1, 0], [0, 2, 1]] {
            let mut c = Catalog::default();
            for i in order {
                let item = Item { size: i + 1, ..Default::default() };
                // the first one is shown like the second one, which really has that name
                match i {
                    0 => c.add_unreadable("a.txt", item, 0).unwrap(),
                    1 => c.add("a.txt", true, item, 0).unwrap(),
                    _ => c.add("a (2).txt", true, item, 0).unwrap(),
                }
            }
            c.finish();
            let shown = |size: u64| &c.items.iter().find(|x| x.size == size).unwrap().path[..];
            assert_eq!([shown(1), shown(2), shown(3)], ["a (3).txt", "a.txt", "a (2).txt"], "{order:?}");
            assert!(c.originals.names.iter().all(String::is_empty));
        }
    }

    #[test]
    fn handing_over() {
        let pool = Pool::new(4).unwrap();
        let sum = AtomicUsize::new(0);
        let write = |p: &Parcel| {
            sum.fetch_add(p.data.len() + p.items.len(), Ordering::Relaxed);
            if p.good { Ok(()) } else { Err(Fault::Damaged) }
        };
        let fill = |bad: usize| {
            Handover::run(
                &pool,
                |h| {
                    (0..1000)
                        .try_for_each(|i| h.put(Parcel { items: vec![1, 2], data: vec![0; i * 100], good: i != bad }))
                },
                &write,
            )
        };
        fill(5000).unwrap();
        assert_eq!(sum.load(Ordering::Relaxed), 2000 + 100 * 999 * 500);
        assert!(matches!(fill(20), Err(Fault::Damaged)));
        assert!(matches!(Handover::run(&pool, |_| Err(Fault::NoMemory), &write), Err(Fault::NoMemory)));
    }
}
