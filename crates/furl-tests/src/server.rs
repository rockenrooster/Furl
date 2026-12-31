//! A backup server without a network: PC, protocol and server in one program, and the line in between is only memory.
//!
//! `tests/served.rs` has all tests of `versions.rs` run on archives that such a server keeps. `Rogue` and `Forged` are for whoever has taken over a PC: he says to the server what he wants, and has all of Furl to make it look right.
use std::cell::Cell;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use furl_backup::{Ask, Far, HEAD, Hello, Link, MOST_DATA, Message, is_a_name, pages_of, serve};
use furl_engine::archive::container::{Container, HEADER_SIZE, Header};
use furl_engine::archive::group::pack_small;
use furl_engine::archive::index::{Group, Index, LATEST_VERSION};
use furl_engine::archive::io::{File, How};
use furl_engine::archive::ledger::{Book, Edition, Ledger, PAGE, Sheet, pieces_of};
use furl_engine::archive::older::{Prints, write_prints};
use furl_engine::base::bytes::ByteWriter;
use furl_engine::base::hash::hash_leaf;
use furl_engine::base::pool::attempt;
use furl_engine::*;

use crate::{load, never};

/// What goes one way.
#[derive(Default)]
struct Way {
    /// What is on its way, and whether that is all that will ever come.
    state: Mutex<(VecDeque<u8>, bool)>,
    changed: Condvar,
}
impl Way {
    fn lock(&self) -> MutexGuard<'_, (VecDeque<u8>, bool)> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn close(&self) {
        self.lock().1 = true;
        self.changed.notify_all();
    }
}
/// One end of a line.
pub struct End {
    from: Arc<Way>,
    to: Arc<Way>,
    /// So many bytes still get to the other side, and then it breaks. The others are counted.
    left: usize,
    sent: Arc<AtomicUsize>,
}
pub fn line() -> (End, End) {
    let (a, b) = (Arc::new(Way::default()), Arc::new(Way::default()));
    let end = |from: &Arc<Way>, to: &Arc<Way>| End {
        from: from.clone(),
        to: to.clone(),
        left: usize::MAX,
        sent: Arc::default(),
    };
    (end(&a, &b), end(&b, &a))
}
impl End {
    pub fn breaks_after(mut self, bytes: usize) -> Self {
        self.left = bytes;
        self
    }
    /// How many bytes have gone out from here, also when it is gone itself.
    pub fn sent(&self) -> Arc<AtomicUsize> {
        self.sent.clone()
    }
}
impl Drop for End {
    fn drop(&mut self) {
        self.from.close();
        self.to.close();
    }
}
impl Read for End {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let mut state = self.from.lock();
        while state.0.is_empty() && !state.1 && !to.is_empty() {
            state = self.from.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.0.read(to)
    }
}
impl Write for End {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = data.len().min(self.left);
        self.left -= n;
        self.sent.fetch_add(n, Relaxed);
        let mut state = self.to.lock();
        if state.1 {
            return Err(ErrorKind::BrokenPipe.into());
        }
        state.0.extend(&data[..n]);
        drop(state);
        self.to.changed.notify_all();
        if n < data.len() {
            self.from.close();
            self.to.close();
            return Err(ErrorKind::ConnectionReset.into());
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

thread_local!(static IS_THE_SERVER: Cell<bool> = const { Cell::new(false) });
/// What this thread opens lies where it lies.
fn as_the_server<R>(act: impl FnOnce() -> R) -> R {
    let before = IS_THE_SERVER.replace(true);
    let r = act();
    IS_THE_SERVER.set(before);
    r
}
/// A server that listens at this end. `folder`: that of the PC at the other one.
pub fn serve_at(mut end: End, folder: &Path) -> JoinHandle<io::Result<()>> {
    let folder = folder.to_path_buf();
    std::thread::spawn(move || as_the_server(|| serve(&mut end, &folder)))
}

/// An archive on a server, with all that belongs to it. When this goes, the server has closed the file.
pub struct Served {
    far: Option<Far>,
    server: Option<JoinHandle<io::Result<()>>>,
    /// What the server leaves beside the archive, if it lies among the files of a test, which believe that it's on another PC.
    leaves: Option<PathBuf>,
}
impl Served {
    pub fn new(folder: &Path, name: &str, adds: bool) -> Result<Self> {
        let (here, there) = line();
        Self::on(here, there, folder, name, adds)
    }
    pub fn on(here: End, there: End, folder: &Path, name: &str, adds: bool) -> Result<Self> {
        let mut x = Self { far: None, server: Some(serve_at(there, folder)), leaves: None };
        let link = Link::new(here)?;
        x.far = Some(if adds { link.begin(name)? } else { link.open(name)? });
        Ok(x)
    }
    fn far(&self) -> &Far {
        self.far.as_ref().unwrap()
    }
}
impl Drop for Served {
    fn drop(&mut self) {
        self.far = None;
        // the connection has ended, whatever the server makes of that, but it must not have fallen over
        let r = self.server.take().unwrap().join();
        assert!(r.is_ok() || std::thread::panicking(), "the server has panicked");
        if let Some(path) = &self.leaves {
            _ = fs::remove_file(path);
        }
    }
}
impl MadeUp for Served {
    fn size(&self) -> u64 {
        self.far().size()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.far().read_at(offset, to)
    }
    fn is_still(&self) -> bool {
        self.far().is_still()
    }
    fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        self.far().write_at(offset, from)
    }
    fn flush(&self) -> Result {
        self.far().flush()
    }
    fn set_size(&self, size: u64) -> Result {
        self.far().set_size(size)
    }
}

/// For `pretend_elsewhere`: every archive that a server takes, and an empty file that is to become one, see `elsewhere::snapshot`.
pub(crate) fn around(file: File, how: How) -> Result<std::result::Result<Arc<dyn MadeUp>, File>> {
    let path = file.path().to_path_buf();
    // The server itself opens files as they are, and nobody else takes versions out of an archive.
    if IS_THE_SERVER.get() || how == How::Alone || path.extension().is_none_or(|x| x != "furl") {
        return Ok(Err(file));
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_stem().and_then(|x| x.to_str())) else {
        return Ok(Err(file));
    };
    if !is_a_name(name) {
        return Ok(Err(file));
    }
    if file.size()? == 0 {
        // the server makes it itself
        drop(file);
        fs::remove_file(&path).unwrap();
    } else {
        let mut front = [0; HEADER_SIZE];
        let n = file.read_at(0, &mut front).unwrap_or(0);
        let is_one = |h: Header| h.keeps_versions && !h.encrypted && h.version == LATEST_VERSION;
        if !Header::unpack(&front[..n], &path).is_ok_and(is_one) {
            return Ok(Err(file));
        }
        let file = Arc::new(file);
        let newest = attempt(|| Container::newest(&file, file.size()?).map(|_| ()));
        if let Err(e) = newest {
            // It does not take one whose newest state cannot be read. But only then.
            let c = as_the_server(|| Container::open(&path, "", &never()));
            let is_flawed = c.map_or(true, |c| c.book.is_none_or(|book| book.lost.is_some()));
            assert!(is_flawed || !e.is_damage(), "{}: the server refuses a good archive", path.display());
            return Ok(Err(Arc::into_inner(file).unwrap()));
        }
    }
    let mut served = Served::new(folder, name, how == How::Change)?;
    served.leaves = Some(pages_of(&path));
    COUNT.fetch_add(1, Relaxed);
    Ok(Ok(Arc::new(served)))
}
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// How often a server has opened an archive for the tests of `served.rs`.
pub fn count() -> usize {
    COUNT.load(Relaxed)
}

/// Somebody who says to the server what he wants.
pub struct Rogue {
    line: Option<End>,
    message: Message,
    server: Option<JoinHandle<io::Result<()>>>,
}
impl Rogue {
    pub fn new(folder: &Path) -> Self {
        let (mut here, there) = line();
        let server = Some(serve_at(there, folder));
        Hello::send(&mut here).unwrap();
        assert_eq!(Hello::receive(&mut here).unwrap(), Hello::OWN);
        Self { line: Some(here), message: Message::default(), server }
    }
    /// Any bytes at all.
    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.line.as_mut().unwrap().write_all(bytes)
    }
    /// What the server says to that, and how it went. An error if it does not listen any more.
    pub fn hear(&mut self) -> io::Result<(u8, Vec<u8>)> {
        let said = self.message.receive(self.line.as_mut().unwrap(), |_| Some(MOST_DATA))?;
        Ok((said, self.message.body().to_vec()))
    }
    pub fn say(&mut self, kind: u8, body: &[u8]) -> io::Result<(u8, Vec<u8>)> {
        // a server that has gone away in the middle may still have said something
        _ = self.send(&[&[kind][..], &(body.len() as u32).to_le_bytes(), body].concat());
        self.hear()
    }
    pub fn ask(&mut self, ask: Ask, body: &[u8]) -> io::Result<(u8, Vec<u8>)> {
        self.say(ask as u8, body)
    }
    /// Good, or what the server says against it.
    pub fn try_to(&mut self, ask: Ask, body: &[u8]) -> std::result::Result<Vec<u8>, String> {
        let (said, body) = self.ask(ask, body).map_err(|e| format!("the server has hung up: {e}"))?;
        if said == 0 { Ok(body) } else { Err(String::from_utf8(body).unwrap()) }
    }
    /// All of it, from this place on.
    pub fn add(&mut self, mut place: u64, data: &[u8]) -> std::result::Result<(), String> {
        for part in data.chunks(MOST_DATA) {
            self.try_to(Ask::Add, &[&place.to_le_bytes(), part].concat())?;
            place += part.len() as u64;
        }
        Ok(())
    }
    /// The server has nothing open any more when this comes back.
    pub fn hang_up(mut self) -> io::Result<()> {
        self.line = None;
        self.server.take().unwrap().join().expect("the server has panicked")
    }
}
impl Drop for Rogue {
    fn drop(&mut self) {
        self.line = None;
        if let Some(server) = self.server.take() {
            let r = server.join();
            assert!(r.is_ok() || std::thread::panicking(), "the server has panicked");
        }
    }
}
const _: () = assert!(HEAD == 5);

/// Another version for an archive, in parts. Whoever has taken over a PC puts them together as he likes, and all checksums are right.
pub struct Forged {
    /// What Furl has packed for it. It goes behind the end of the archive on the server.
    pub payload: Vec<u8>,
    pub from: u64,
    header: [u8; HEADER_SIZE],
    /// The page before that, and where the stream and all that groups have end afterwards.
    was: Ledger,
    pub ends: [u64; 2],
    pub versions: Vec<Edition>,
    pub groups: Vec<Group>,
    /// What stands on the sheet with the files of the new version. None: it has the sheet that it says already.
    pub list: Option<Vec<u8>>,
    pub prints: [Vec<u8>; 2],
}
/// What has to be sent for that.
#[derive(Clone)]
pub struct Parcel {
    pub from: u64,
    pub data: Vec<u8>,
    pub ledger: Ledger,
    pub header: [u8; HEADER_SIZE],
}
impl Parcel {
    pub fn page(&self) -> [u8; PAGE] {
        self.ledger.page(&self.header, None).unwrap_or_else(|_| panic!("a page"))
    }
    /// The same with other bytes on it, and a checksum that fits.
    pub fn page_with(&self, change: impl FnOnce(&mut [u8; PAGE])) -> [u8; PAGE] {
        let mut page = self.page();
        change(&mut page);
        let check = hash_leaf(&page[8..], 0);
        page[..8].copy_from_slice(&check.to_le_bytes());
        page
    }
}
impl Forged {
    pub fn copy(&self) -> Self {
        let groups = self.groups.iter().map(Group::copy).collect();
        let (payload, was, versions) = (self.payload.clone(), self.was.clone(), self.versions.clone());
        Self { payload, was, versions, groups, list: self.list.clone(), prints: self.prints.clone(), ..*self }
    }
    /// `before`: as the server has it. `after`: the same with one more version, which Furl has added.
    pub fn new(before: &Path, after: &Path) -> Self {
        let old = Container::open(before, "", &never()).unwrap_or_else(|e| panic!("open: {e:?}"));
        Self::of(old.book.unwrap().ledger, after)
    }
    /// For an archive that has no version yet.
    pub fn new_first(after: &Path) -> Self {
        Self::of(Ledger::new(), after)
    }
    fn of(was: Ledger, after: &Path) -> Self {
        let mut c = Container::open(after, "", &never()).unwrap_or_else(|e| panic!("open: {e:?}"));
        let Prints { own, scattered, .. } = Prints::load(&c).unwrap_or_else(|_| panic!("fingerprints"));
        let prints = [own, scattered].map(|shelf| write_prints(&shelf.all));
        let Book { versions, ledger, .. } = *c.book.take().unwrap();
        let list = c.read_sheet(&versions.last().unwrap().items).unwrap_or_else(|_| panic!("a list"));
        let groups = std::mem::take(&mut c.index.groups);
        let ends = groups.iter().flat_map(|g| pieces_of(g, false)).filter(|p| p.size != 0).map(|p| p.at + p.size);
        let end = ends.fold(was.end, u64::max);
        let bytes = load(after);
        let header = *bytes.first_chunk().unwrap();
        let payload = bytes[was.end as usize..end as usize].to_vec();
        let (ends, list) = ([ledger.stream, ledger.held], Some(list));
        Self { payload, from: was.end, header, was, ends, versions, groups, list, prints }
    }
    /// All sheets behind the payload, and a page that knows of them.
    pub fn put_together(&self) -> Parcel {
        let (mut data, mut serial) = (self.payload.clone(), self.was.next_serial);
        let mut put = |plain: &[u8]| {
            let packed = pack_small(plain);
            let (at, size) = (self.from + data.len() as u64, packed.len() as u64);
            data.extend_from_slice(&packed);
            serial += 1;
            Sheet { at, size, check: hash_leaf(&packed, 0), serial: serial - 1, plain: plain.len() as u64 }
        };
        let mut versions = self.versions.clone();
        if let (Some(list), Some(last)) = (&self.list, versions.last_mut()) {
            last.items = put(list);
        }
        let mut groups = ByteWriter::new();
        Index::write_groups(&self.groups, &mut groups, LATEST_VERSION);
        let mut ledger = Ledger {
            count: self.was.count + 1,
            stream: self.ends[0],
            held: self.ends[1],
            next_version: self.was.next_version + 1,
            groups: vec![put(groups.data())],
            versions: vec![put(&Book::write_versions(&versions))],
            prints: vec![put(&self.prints[0])],
            scattered: vec![put(&self.prints[1])],
            program: VERSION_NUMBER,
            ..Default::default()
        };
        ledger.next_serial = serial;
        ledger.end = self.from + data.len() as u64;
        Parcel { from: self.from, data, ledger, header: self.header }
    }
}
