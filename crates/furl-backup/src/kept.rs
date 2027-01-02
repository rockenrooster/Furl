//! An archive that this PC keeps for another one, while that adds a version. **Nothing else writes to such an archive**, and here it only happens in three places:
//!
//! - `add` writes behind everything that counts, in a thread of its own (`Behind`);
//! - `commit` lets a new page count if `check` has nothing against it. As always with Furl, that page takes the place of the older one of the two;
//! - what lies behind everything that counts is cut off, after a connection has broken in the middle (`Undo`), or the server itself has gone down (`begin`). If it has gone down while it wrote a page, that is written once more (`newest`).
//!
//! So whatever comes from the network, everything in front of the end stays as it is.
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use furl_engine::archive::container::{Container, HEADER_SIZE, Header, corrupt};
use furl_engine::archive::io::{File, NewFile, Original, There, error_of, now};
use furl_engine::archive::ledger::{FIRST_DATA, Ledger, PAGE, Undo, begin, mistake};
use furl_engine::base::{Fault, Res};
use furl_engine::{Errc, Error};

use crate::behind::Behind;
use crate::check::book_of;
use crate::{check, in_use, no};

/// As long as this is there, nobody else can change the archive: the system sees to that.
pub struct Kept {
    /// The first one to go: after that nobody writes any more, and `undo` can cut off the rest.
    behind: Behind,
    file: Arc<File>,
    /// Where everything ends that counts ...
    end: u64,
    /// ... and how far this connection has written behind that.
    written: u64,
    /// Cuts that off again, unless the file itself says that it counts by then.
    undo: Option<Undo>,
}
impl Kept {
    /// A new archive. An error if there is one already, or if there has been one that is gone now, unless the owner of the server has deleted that.
    pub fn new(path: &Path) -> Res<Self> {
        if is_let_go(path) {
            // the first version after that may have broken off
            let there = if path.exists() { Some(Self::go_on(path)?) } else { None };
            if there.as_ref().is_some_and(|x| x.1) {
                return Err(Error::new(Errc::AlreadyExists, "", path).into());
            }
            // those of the one that is gone
            remove(&pages_of(path))?;
            if let Some((kept, _)) = there {
                return Ok(kept);
            }
            make(path)?;
            return Ok(Self::go_on(path)?.0);
        }
        if pages_of(path).exists() && !path.exists() {
            let why = "This backup had versions, but its archive is gone from the backup server. To start again, choose another name, or delete its .pages file on the server.";
            return Err(Error::new(Errc::NotFound, why, path).into());
        }
        make(path)?;
        Self::begin(path)
    }
    /// One that is there.
    pub fn begin(path: &Path) -> Res<Self> {
        if !is_let_go(path) {
            return Ok(Self::go_on(path)?.0);
        }
        if path.exists()
            && let (kept, true) = Self::go_on(path)?
        {
            // the power has failed before it was deleted, so it goes on as if nobody had tried
            remove(&let_go(path))?;
            return Ok(kept);
        }
        Err(Error::new(Errc::NotFound, DELETED, path).into())
    }
    /// And whether it has any versions.
    fn go_on(path: &Path) -> Res<(Self, bool)> {
        is_there(path)?;
        let file = Arc::new(File::open_to_change(path, false)?);
        let (now, page) = newest(&file, file.size()?)?;
        let book = book_of(&now);
        // the server has gone down in the middle of something
        if let Some(page) = page {
            turn(&file, &book.ledger, &page)?;
        }
        let end = book.ledger.end;
        if file.size()? > end {
            file.set_size(end)?;
        }
        let has_versions = !book.versions.is_empty();
        let behind = Behind::new(file.clone());
        Ok((Self { behind, undo: Undo::new(&file, book), file, end, written: end }, has_versions))
    }
    pub fn file(&self) -> &File {
        &self.file
    }
    /// Where everything ends that counts. What comes next goes there.
    pub fn end(&self) -> u64 {
        self.end
    }
    /// `place`: where the PC believes that it is. It has no say in that, but if it is wrong, something has got lost.
    pub fn add(&mut self, place: u64, data: &[u8]) -> Res {
        if place != self.written {
            return Err(no("The backup server only takes new data right behind the last. Nothing else was changed."));
        }
        self.behind.add(self.written, data)?;
        self.written += data.len() as u64;
        Ok(())
    }
    pub fn read_at(&self, place: u64, to: &mut [u8]) -> Res<usize> {
        // what counts was there before, and the rest may still be on its way
        if place.saturating_add(to.len() as u64) > self.end {
            self.behind.settle()?;
        }
        Ok(self.file.read_at(place, to)?)
    }
    /// With all that was added. The file may not have all of it yet.
    pub fn size(&self) -> u64 {
        self.written
    }
    /// Lets what was added count, or nothing of it. Whatever happens in between, the state before is still there until the new page is on the disk as a whole.
    pub fn commit(&mut self, page: &[u8; PAGE]) -> Res<u64> {
        self.behind.settle()?;
        let (old, None) = newest(&self.file, self.end)? else { return Err(corrupt(self.file.path())) };
        let new = check(&old, page, self.written)?;
        // Everything that the page tells of has to be on the disk before the page is.
        self.file.flush()?;
        remember(self.file.path(), page)?;
        // If the page doesn't come to the disk as a whole, the next one who begins puts it back, and needs all that was added.
        self.undo.iter_mut().for_each(|undo| undo.size = self.written);
        turn(&self.file, &book_of(&new).ledger, page)?;
        (self.end, self.undo) = (self.written, Undo::new(&self.file, book_of(&new)));
        // From here on it's a backup like any other. If that can't be done now, the next one who begins does it.
        _ = remove(&let_go(self.file.path()));
        Ok(self.end)
    }
}
/// What a PC hears if the owner of the server has deleted its backup there, and only then. It goes by this sentence and asks for a new one: nobody begins anew because a backup is gone for any other reason.
pub const DELETED: &str = "The owner of the backup server has deleted this backup there.";
/// A file that says so, beside where the archive was. Only `delete` makes one. No PC can: whatever it asks for is called `.furl`.
fn let_go(archive: &Path) -> PathBuf {
    archive.with_extension("deleted")
}
fn is_let_go(archive: &Path) -> bool {
    let_go(archive).is_file()
}
/// Nobody has the archive open. First it is written down that somebody wants this, so that whatever the power does meanwhile, the archive is there as it was, or the PC may begin anew.
pub(crate) fn delete(archive: &Path) -> Res {
    is_there(archive)?;
    let note = File::create(&let_go(archive), true)?;
    note.write_at(0, b"deleted by the owner of this server\r\n")?;
    note.flush()?;
    drop(note);
    remove(archive).inspect_err(|_| _ = remove(&let_go(archive)))?;
    // without the archive it says nothing any more, and `Kept::new` tries that again
    _ = remove(&pages_of(archive));
    Ok(())
}
/// Also good if it isn't there.
fn remove(path: &Path) -> Res {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(error_of(e.raw_os_error().unwrap_or(0) as u32, path).into()),
        _ => Ok(()),
    }
}
/// Lets a page count that `check` has nothing against.
fn turn(file: &File, ledger: &Ledger, page: &[u8; PAGE]) -> Res {
    file.write_at(ledger.place(), page)?;
    file.flush()?;
    let mut there = [0; PAGE];
    if file.read_at(ledger.place(), &mut there)? != PAGE || there != *page {
        return Err(mistake(file.path()));
    }
    Ok(())
}
/// The state that counts, and a page that has to be written first if the newest one can't be read. Then the power has mostly failed while this PC was writing it. An error if nobody can say what stood there: whatever is added next would lie
/// over that. `size`: where the file ends, but for what somebody is adding just now.
pub fn newest(file: &Arc<File>, size: u64) -> Res<(Container, Option<[u8; PAGE]>)> {
    let (old, is_lost) = Container::newest(file, size)?;
    if !is_lost {
        return Ok((old, None));
    }
    let (path, was) = (file.path(), &book_of(&old).ledger);
    let page = last_page(path)?.ok_or_else(|| corrupt(path))?;
    let last = Ledger::of_page(&page, &old.header, path)?.ok_or_else(|| corrupt(path))?;
    if last.count > was.count {
        // It was a new version, and here is its page. Everything that it tells of was on the disk before, so it goes through the same check as when the PC has sent it.
        let is_refused = |e: &Fault| matches!(e, Fault::Error(e) if e.code == Errc::InvalidArgument);
        let new = check(&old, &page, size).map_err(|e| if is_refused(&e) { corrupt(path) } else { e })?;
        return Ok((new, Some(page)));
    }
    // A page from a PC would stand beside the archive, so this one wasn't from a PC. The server itself was taking versions out, and all that was there before is still there. That counts once more. What comes next goes behind everything that
    // is there: perhaps somebody has put this archive here himself, and then nobody writes over its newest version.
    let count = was.count.checked_add(1).ok_or_else(|| corrupt(path))?;
    let same = Ledger { count, end: size.max(was.end), ..was.clone() };
    let page = same.page(&old.header.pack(), None)?;
    Ok((Container::of_ledger(file, old.header.clone(), &same, &None)?, Some(page)))
}
/// A new archive without any version. It gets its name when it is complete, so there is never an empty file: Furl would take that for an archive that never had any versions.
fn make(path: &Path) -> Res {
    let is_taken = || match size_of(path) {
        Some(_) => Error::new(Errc::AlreadyExists, "", path).into(),
        None => no("Something else on the backup server has this name. Choose another one for the backup."),
    };
    if path.exists() {
        return Err(is_taken());
    }
    let new = NewFile::new(path)?;
    begin(new.file(), Header::default(), None)?;
    new.file().flush()?;
    // If somebody else has made one meanwhile, that one stays.
    let done = new.put_in_place(&[], There::IsStill(Original::default()));
    done.map_err(|e| if path.exists() { is_taken() } else { e.into() })?;
    Ok(())
}
/// Of an archive. None if there is none, also if a folder has its name.
pub(crate) fn size_of(archive: &Path) -> Option<u64> {
    match fs::metadata(archive) {
        Ok(facts) => facts.is_file().then_some(facts.len()),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        // It is there, and nobody can say more about it. Whoever opens it hears why.
        Err(_) => Some(0),
    }
}
fn is_there(archive: &Path) -> Res {
    let why = "The backup server doesn't have this backup, or not any more.";
    size_of(archive).map(|_| ()).ok_or_else(|| Error::new(Errc::NotFound, why, archive).into())
}
/// An archive that is only read here. As long as this is open, nobody takes versions out of it.
pub(crate) fn open(archive: &Path) -> Res<File> {
    is_there(archive)?;
    let file = File::open(archive)?;
    // on Linux nobody would know of it otherwise
    if file.held() { Ok(file) } else { Err(in_use(archive).into()) }
}
/// The same for a PC that reads it. Others may add some meanwhile, and he hears nothing of that: he gets the header and both pages as they were when he came. Otherwise the size
/// could be from before and a page from after that, and he would take the newest version for damaged.
pub(crate) struct Opened {
    file: File,
    /// Everything in front of `FIRST_DATA`.
    start: Vec<u8>,
    size: u64,
}
impl Opened {
    pub fn new(archive: &Path) -> Res<Self> {
        let file = open(archive)?;
        let read = || -> Res<Vec<u8>> {
            let mut start = vec![0; FIRST_DATA as usize];
            let n = file.read_at(0, &mut start)?;
            start.truncate(n);
            Ok(start)
        };
        // somebody may be writing a page just now, which takes a moment
        for _ in 0..10 {
            let (start, there) = (read()?, file.size()?);
            if start == read()? {
                // what comes behind that doesn't count, or not yet
                let size = end_of(&start, archive).map_or(there, |end| end.min(there));
                return Ok(Self { file, start, size });
            }
        }
        Err(in_use(archive).into())
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn read_at(&self, place: u64, to: &mut [u8]) -> Res<usize> {
        let n = self.file.read_at(place, to)?;
        if let Some(was) = self.start.get(place as usize..).filter(|_| place < self.start.len() as u64) {
            let both = n.min(was.len());
            to[..both].copy_from_slice(&was[..both]);
        }
        Ok(n)
    }
}
/// Where everything ends that counts, by how an archive begins. None if that isn't certain: a page can't be read or stands in the wrong place, or the archive isn't from a PC.
fn end_of(start: &[u8], archive: &Path) -> Option<u64> {
    let header = Header::unpack(start.get(..HEADER_SIZE)?, archive).ok()?;
    let (pages, _) = start.get(PAGE..)?.as_chunks::<PAGE>();
    let mut newest: Option<Ledger> = None;
    for (i, page) in pages.iter().enumerate() {
        // nobody has written that one yet
        if page.iter().all(|x| *x == 0) {
            continue;
        }
        let ledger = Ledger::of_page(page, &header, archive).ok()??;
        if ledger.place() != ((i + 1) * PAGE) as u64 {
            return None;
        }
        if newest.as_ref().is_none_or(|x| x.count < ledger.count) {
            newest = Some(ledger);
        }
    }
    newest.map(|x| x.end)
}

/// Beside every archive lies a file with all pages from PCs that have ever counted there. As long as nobody has taken versions out, each of them still leads to what the archive was then.
///
/// One after the other, each with 8 bytes in front: when that was, by the clock of this PC, as FILETIME. What a version says about its time comes from the other PC, so this is the only thing that tells how old it really is. A page stands
/// here before it counts. So if two of them have the same count, the first one never did: something has come in between.
pub fn pages_of(archive: &Path) -> PathBuf {
    archive.with_extension("pages")
}
fn remember(archive: &Path, page: &[u8; PAGE]) -> Res {
    let path = pages_of(archive);
    let file = match File::open_to_change(&path, false) {
        Err(e) if e.code == Errc::NotFound => File::create(&path, false)?,
        file => file?,
    };
    let record = [&now().to_le_bytes(), &page[..]].concat();
    // if the power has failed while somebody wrote the last one, only a part of that is there, and it never counted
    let whole = file.size()? / RECORD;
    file.write_at(whole * RECORD, &record)?;
    Ok(file.flush()?)
}
/// When the newest version came, by the clock of this PC. None if nobody knows.
pub(crate) fn last_time(archive: &Path) -> Option<u64> {
    let file = File::open(&pages_of(archive)).ok()?;
    let (whole, mut time) = (file.size().ok()? / RECORD, [0; 8]);
    let is_there = whole != 0 && file.read_at((whole - 1) * RECORD, &mut time).ok()? == 8;
    is_there.then(|| u64::from_le_bytes(time))
}
pub(crate) const RECORD: u64 = (8 + PAGE) as u64;
/// The last one, whether it is right or not. None if there is nothing.
fn last_page(archive: &Path) -> Res<Option<[u8; PAGE]>> {
    let file = match File::open(&pages_of(archive)) {
        Err(e) if e.code == Errc::NotFound => return Ok(None),
        file => file?,
    };
    let (whole, mut page) = (file.size()? / RECORD, [0; PAGE]);
    let is_there = whole != 0 && file.read_at((whole - 1) * RECORD + 8, &mut page)? == PAGE;
    Ok(is_there.then_some(page))
}
