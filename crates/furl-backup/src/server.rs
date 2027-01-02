//! The PC that keeps the backups of others: whom it knows, who is connected at the moment, and what its owner should hear of.
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use furl_engine::archive::io::{IN_USE, error_of, key_of_path, numbered};
use furl_engine::base::Res;
use furl_engine::base::pool::{attempt, lock};
use furl_engine::{Error, Keep, Result};

use crate::pairing::{Invitation, expired};
use crate::serve::archives_in;
use crate::{Fingerprint, from_text, in_use, kept, newest, no, to_text};

/// So many connections of somebody whom nobody knows can there be at a time, and so many of each PC that the server knows. Otherwise a single one could take all there are, and no other PC could save anything.
const MOST_STRANGERS: usize = 32;
const MOST_OF_ONE: usize = 8;
/// So many news wait for somebody who asks for them. A PC that somebody has taken over could make any number.
const MOST_NEWS: usize = 100;
/// After a connection was ended from here. The server may have to write a lot to the disk before it notices.
const LAST_WORDS: Duration = Duration::from_secs(10 * 60);

/// In the folder of a PC: the fingerprint of its certificate. Without this file the server doesn't know the PC any more, and the backups stay.
pub const FINGERPRINT: &str = "fingerprint.txt";

/// A PC that the server knows.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Pc {
    pub fingerprint: Fingerprint,
    /// Its backups are in there. The folder is called like the PC, with a number if there was one of this name already.
    pub folder: PathBuf,
    /// It isn't the PC that has made them, but somebody who may read them, see `Server::invite_reader`.
    pub only_reads: bool,
}
/// A backup of a PC, for the owner of the server.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Held {
    pub archive: PathBuf,
    /// In bytes.
    pub size: u64,
    /// When its newest version came, by the clock of this PC. None if nobody knows.
    pub last: Option<u64>,
}
/// What the owner of the server should hear of.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum News {
    /// Somebody has typed a wrong code. `left`: so many tries are left, and with none the code doesn't work any more. Then somebody on the network may be guessing.
    WrongCode { left: u32 },
    /// A PC has sent a new version that is against the rules, and the server didn't take it. Furl never does that, so somebody may have taken over this PC.
    Refused { archive: PathBuf, why: String },
    /// A PC wanted to add to an archive whose newest version can't be read. The server adds nothing, because that would lie over the newest version, see `Server::stuck`.
    Stuck { archive: PathBuf },
    /// A PC wanted to add more than its limit allows, so its backups don't go on. The owner can raise the limit, or take versions out.
    Full { folder: PathBuf },
    /// Somebody has typed the code with which he can read the backups in this folder.
    Reader { folder: PathBuf },
    /// A new PC has typed the code with which it gets this folder, in place of the one before.
    HandedOver { folder: PathBuf },
}

/// So long can somebody come back who reads the backups of a PC that is gone. Nobody writes that down, so it is also over when the server starts anew.
const READERS_STAY: Duration = Duration::from_secs(24 * 60 * 60);
struct Reader {
    folder: PathBuf,
    /// Gets later whenever he comes or goes.
    until: Instant,
}

/// Somebody who is connected.
struct Guest {
    number: u64,
    /// None as long as nobody knows.
    who: Option<Fingerprint>,
    /// The archive that he has open.
    archive: Option<OsString>,
    /// He only reads it. That can be somebody who restores a whole PC, and takes days.
    only_reads: bool,
    hang_up: Box<dyn Fn() + Send + Sync>,
}
#[derive(Default)]
struct Guests {
    all: Vec<Guest>,
    count: u64,
    /// Archives that nobody can open at the moment, see `Server::alone_with`.
    closed: Vec<OsString>,
}

/// This PC, which keeps the backups of others. Each of them has a folder of its own in here.
pub struct Server {
    pub(crate) folder: PathBuf,
    pub(crate) invitation: Mutex<Option<Invitation>>,
    guests: Mutex<Guests>,
    somebody_has_left: Condvar,
    news: Mutex<Vec<News>>,
    /// How many bytes each PC may have here, see `set_limits`.
    limits: Mutex<Limits>,
    readers: Mutex<HashMap<Fingerprint, Reader>>,
    /// Whoever changes which PC a folder belongs to does it alone.
    changes: Mutex<()>,
    about: Mutex<Option<About>>,
    /// See `newest`.
    newest: AtomicU32,
}
/// What a server says about itself to the PCs that it knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct About {
    /// So many bytes are free.
    pub free: u64,
    /// Which old versions stay.
    pub keep: Keep,
}
#[derive(Default)]
struct Limits {
    usual: Option<u64>,
    own: HashMap<Fingerprint, u64>,
}
impl Server {
    pub fn new(folder: &Path) -> Arc<Self> {
        Arc::new(Self {
            folder: folder.to_path_buf(),
            invitation: Mutex::default(),
            guests: Mutex::default(),
            somebody_has_left: Condvar::new(),
            news: Mutex::default(),
            limits: Mutex::default(),
            readers: Mutex::default(),
            changes: Mutex::default(),
            about: Mutex::default(),
            newest: AtomicU32::new(0),
        })
    }
    /// All PCs that the server knows.
    pub fn pcs(&self) -> Result<Vec<Pc>> {
        Ok(self.look()?.0)
    }
    /// All backups of a PC, by their names.
    pub fn backups_of(&self, pc: &Pc) -> Result<Vec<Held>> {
        let all = archives_in(&pc.folder).map_err(|e| e.into_error(&pc.folder))?;
        Ok(all.into_iter().map(|(archive, size)| Held { last: kept::last_time(&archive), archive, size }).collect())
    }
    /// Doesn't know this PC any more, and ends its connections. Its backups stay. If it comes back with a new code it gets another folder.
    pub fn forget(&self, fingerprint: &Fingerprint) -> Result {
        let _alone = lock(&self.changes);
        let (all, unread) = self.look()?;
        let its: Vec<&Pc> = all.iter().filter(|x| x.fingerprint == *fingerprint).collect();
        // it may be the one that can't be read just now, and then nothing would have happened
        if let Some(why) = unread.filter(|_| its.is_empty()) {
            return Err(why);
        }
        for pc in its {
            let path = pc.folder.join(FINGERPRINT);
            let done = fs::remove_file(&path).map_err(|e| error_of(e.raw_os_error().unwrap_or(0) as u32, &path));
            // after that, see `let_read`
            self.end_reading(&pc.folder);
            done?;
        }
        self.end_connections_of(fingerprint);
        Ok(())
    }
    /// A PC has typed the code for these backups: from now on they are its own. Whoever had them before is nobody here any more, and hears that when he comes the next time.
    pub(crate) fn hand_over(&self, pc: &Fingerprint, folder: &Path) -> Res {
        let _alone = lock(&self.changes);
        let all = self.pcs()?;
        // its owner may have removed it meanwhile
        let old = all.iter().find(|x| x.folder == folder).ok_or_else(expired)?;
        if old.fingerprint == *pc {
            return Ok(());
        }
        // A PC has one folder here. If it came with an ordinary code before and has saved nothing so far, that one goes.
        let own: Vec<&Pc> = all.iter().filter(|x| x.fingerprint == *pc).collect();
        for x in &own {
            if !archives_in(&x.folder)?.is_empty() {
                let name = x.folder.file_name().unwrap_or_default().to_string_lossy();
                return Err(no(format!(
                    "This PC has backups of its own on this server already. Remove {name} there first, in Furl Backup under \"Backups of other PCs\". Its backups stay. Then use a new code."
                )));
            }
        }
        let failed = |path: &Path| {
            let path = path.to_path_buf();
            move |e: std::io::Error| error_of(e.raw_os_error().unwrap_or(0) as u32, &path)
        };
        // the old one or the new one, whatever happens in between, and never none
        let (path, new) = (folder.join(FINGERPRINT), folder.join("fingerprint.new"));
        let write = || {
            let mut file = fs::File::create(&new)?;
            file.write_all(to_text(pc).as_bytes())?;
            file.sync_all()
        };
        for x in own {
            fs::remove_file(x.folder.join(FINGERPRINT)).map_err(failed(&x.folder))?;
            _ = fs::remove_dir(&x.folder);
        }
        write().map_err(failed(&new))?;
        fs::rename(&new, &path).map_err(failed(&path))?;
        // whoever was connected with the old key, or has read with a code, doesn't go on either
        self.end_reading(folder);
        self.end_connections_of(&old.fingerprint);
        self.tell(News::HandedOver { folder: folder.into() });
        Ok(())
    }
    fn end_connections_of(&self, fingerprint: &Fingerprint) {
        let guests = lock(&self.guests);
        guests.all.iter().filter(|x| x.who.as_ref() == Some(fingerprint)).for_each(|x| (x.hang_up)());
    }
    /// The folders of the PCs whose backups somebody can read just now who has typed a code for that.
    pub fn readers(&self) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = self.those_who_read().values().map(|x| x.folder.clone()).collect();
        all.sort();
        all.dedup();
        all
    }
    /// Nobody reads in this folder any more but the PC itself. That also goes for somebody who has a code for it and hasn't typed it yet.
    pub fn end_reading(&self, folder: &Path) {
        self.take_back_code_for(folder);
        let mut gone = Vec::new();
        self.those_who_read().retain(|who, x| {
            let stays = x.folder != folder;
            if !stays {
                gone.push(*who);
            }
            stays
        });
        gone.iter().for_each(|who| self.end_connections_of(who));
    }
    /// Without those whose time is over.
    fn those_who_read(&self) -> MutexGuard<'_, HashMap<Fingerprint, Reader>> {
        let mut all = lock(&self.readers);
        let there: Vec<Fingerprint> = lock(&self.guests).all.iter().filter_map(|x| x.who).collect();
        all.retain(|who, x| Instant::now() < x.until || there.contains(who));
        all
    }
    pub(crate) fn add_reader(&self, who: &Fingerprint, folder: PathBuf) {
        self.tell(News::Reader { folder: folder.clone() });
        self.those_who_read().insert(*who, Reader { folder, until: Instant::now() + READERS_STAY });
    }
    /// An error if that can't be said at the moment. Whoever isn't known has to be connected anew, and nobody should be asked to do that for nothing.
    pub fn who_is(&self, fingerprint: &Fingerprint) -> Result<Option<Pc>> {
        let (pcs, unread) = self.look()?;
        let reader = |x: &mut Reader| {
            x.until = Instant::now() + READERS_STAY;
            Pc { fingerprint: *fingerprint, folder: x.folder.clone(), only_reads: true }
        };
        // Its owner can also remove a PC by deleting this file, and nobody tells the server of that.
        let has_pc = |x: &&mut Reader| pcs.iter().any(|pc| pc.folder == x.folder);
        let pc = pcs.iter().find(|pc| pc.fingerprint == *fingerprint).cloned();
        let pc = pc.or_else(|| self.those_who_read().get_mut(fingerprint).filter(has_pc).map(reader));
        if pc.is_none() { unread.map_or(Ok(None), Err) } else { Ok(pc) }
    }
    /// The same, and what is wrong if there is a PC whose fingerprint can't be read.
    fn look(&self) -> Result<(Vec<Pc>, Option<Error>)> {
        let failed = |e: std::io::Error, path: &Path| error_of(e.raw_os_error().unwrap_or(0) as u32, path);
        let (mut all, mut unread) = (Vec::new(), None);
        for entry in fs::read_dir(&self.folder).map_err(|e| failed(e, &self.folder))? {
            let folder = entry.map_err(|e| failed(e, &self.folder))?.path();
            let path = folder.join(FINGERPRINT);
            match fs::read(&path) {
                Ok(text) => {
                    let fingerprint = from_text(&String::from_utf8_lossy(&text));
                    all.extend(fingerprint.map(|fingerprint| Pc { fingerprint, folder, only_reads: false }));
                }
                Err(e) if path.exists() => unread = Some(failed(e, &path)),
                Err(_) => {} // a folder of something else
            }
        }
        all.sort_by(|a, b| a.folder.cmp(&b.folder));
        Ok((all, unread))
    }
    /// Knows this PC from now on.
    pub(crate) fn add(&self, pc: &Fingerprint, name: &str) -> Res {
        if self.who_is(pc)?.is_some_and(|x| !x.only_reads) {
            return Ok(()); // it has forgotten the server, or never heard its answer
        }
        for number in 1.. {
            let name = if number == 1 { name.to_string() } else { numbered(name, number) };
            let folder = self.folder.join(name);
            let failed = |e: std::io::Error| error_of(e.raw_os_error().unwrap_or(0) as u32, &folder);
            match fs::create_dir(&folder) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                done => {
                    done.map_err(failed)?;
                    fs::write(folder.join(FINGERPRINT), to_text(pc)).map_err(failed)?;
                    break;
                }
            }
        }
        Ok(())
    }

    /// So many bytes may the backups of each PC have here, or those in `own` another number. Otherwise somebody who has taken over a PC could fill the disk, and no other PC could be backed up. Nothing is ever
    /// deleted because of that: whoever has more already can't add anything.
    pub fn set_limits(&self, usual: Option<u64>, own: HashMap<Fingerprint, u64>) {
        *lock(&self.limits) = Limits { usual, own };
    }
    /// PCs hear this from now on. It is only for their windows.
    pub fn say(&self, about: About) {
        *lock(&self.about) = Some(about);
    }
    /// The newest Furl that a PC has that the server knows, like `VERSION_NUMBER`. Somebody who has taken one over can say anything here.
    pub fn newest(&self) -> u32 {
        self.newest.load(Relaxed)
    }
    pub(crate) fn has_met(&self, program: u32) {
        self.newest.fetch_max(program, Relaxed);
    }
    /// Whether a PC has an archive open just now.
    pub fn is_busy(&self) -> bool {
        lock(&self.guests).all.iter().any(|x| x.archive.is_some())
    }
    pub(crate) fn about(&self) -> Option<About> {
        *lock(&self.about)
    }
    pub(crate) fn limit_of(&self, pc: &Fingerprint) -> u64 {
        let limits = lock(&self.limits);
        limits.own.get(pc).copied().or(limits.usual).unwrap_or(u64::MAX)
    }
    /// What has happened since somebody last asked.
    pub fn news(&self) -> Vec<News> {
        std::mem::take(&mut *lock(&self.news))
    }
    pub(crate) fn tell(&self, news: News) {
        let mut all = lock(&self.news);
        // a PC that is full says so with every backup
        let is_known = matches!(news, News::Full { .. }) && all.contains(&news);
        if all.len() < MOST_NEWS && !is_known {
            all.push(news);
        }
    }
    /// All archives that nothing can be added to, and why. Mostly the newest version can't be read, and the server never writes over that. Somebody has to look after these, or there are no more backups. This looks at every archive.
    pub fn stuck(&self) -> Result<Vec<(PathBuf, Error)>> {
        let look = |path: &Path| {
            let done = attempt(|| {
                let file = Arc::new(kept::open(path)?);
                newest(&file, file.size()?).map(|_| ())
            });
            // whoever takes versions out of it just now can also read it
            done.err().map(|why| why.into_error(path)).filter(|why| !IN_USE.contains(&why.os_code))
        };
        let mut all = Vec::new();
        for pc in self.pcs()? {
            for (path, _) in archives_in(&pc.folder).map_err(|e| e.into_error(&pc.folder))? {
                all.extend(look(&path).map(|why| (path, why)));
            }
        }
        Ok(all)
    }

    /// Somebody is at the door. None if there are too many whom nobody knows. `hang_up`: ends the connection, so that whoever waits for something from there hears that nothing will come.
    pub fn enter(self: &Arc<Self>, hang_up: impl Fn() + Send + Sync + 'static) -> Option<Visit> {
        let mut guests = lock(&self.guests);
        if guests.all.iter().filter(|x| x.who.is_none()).count() >= MOST_STRANGERS {
            return None;
        }
        guests.count += 1;
        let number = guests.count;
        guests.all.push(Guest { number, who: None, archive: None, only_reads: false, hang_up: Box::new(hang_up) });
        Some(Visit { server: self.clone(), number })
    }
    /// For whoever takes versions out of an archive: when this comes back nobody has it open, and nobody can open it as long as the result is there. Whoever has it open by now can finish what he does within this time. Then his
    /// connection ends. What he was adding does not count, and he can begin again later.
    pub fn alone_with(&self, archive: &Path, patience: Duration) -> Result<Alone<'_>> {
        self.alone(archive, patience, false).map(|x| x.expect("nobody is spared"))
    }
    /// The same for the owner of the server, who can come back later: an error if anybody has it open. Nobody is disturbed.
    pub(crate) fn alone_now(&self, archive: &Path) -> Result<Alone<'_>> {
        let key = key_of(archive);
        let mut guests = lock(&self.guests);
        if guests.closed.contains(&key) || guests.all.iter().any(|x| x.archive.as_ref() == Some(&key)) {
            return Err(in_use(archive));
        }
        guests.closed.push(key.clone());
        Ok(Alone { server: self, key })
    }
    /// `spares_readers`: None if somebody reads it. His connection goes on, and he doesn't notice anything.
    pub(crate) fn alone(&self, archive: &Path, patience: Duration, spares_readers: bool) -> Result<Option<Alone<'_>>> {
        let key = key_of(archive);
        {
            let mut guests = lock(&self.guests);
            if guests.closed.contains(&key) {
                return Err(in_use(archive));
            }
            guests.closed.push(key.clone());
        }
        let alone = Alone { server: self, key };
        let until = Instant::now() + patience;
        let mut guests = lock(&self.guests);
        loop {
            let has_it_open = |x: &&Guest| x.archive.as_ref() == Some(&alone.key);
            if !guests.all.iter().any(|x| has_it_open(&x)) {
                break;
            }
            if spares_readers && guests.all.iter().any(|x| has_it_open(&x) && x.only_reads) {
                return Ok(None);
            }
            let mut left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if until.elapsed() > LAST_WORDS {
                    return Err(in_use(archive));
                }
                guests.all.iter().filter(has_it_open).for_each(|x| (x.hang_up)());
                left = Duration::from_secs(1); // and once more, as it may have come at the wrong moment
            }
            guests = self.somebody_has_left.wait_timeout(guests, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        drop(guests);
        Ok(Some(alone))
    }
}
/// The same for all ways to write the path of an archive, but not if one of them leads through a link.
fn key_of(archive: &Path) -> OsString {
    key_of_path(&std::path::absolute(archive).unwrap_or_else(|_| archive.into()))
}
/// An archive that nobody else can open as long as this is there.
pub struct Alone<'a> {
    server: &'a Server,
    key: OsString,
}
impl Drop for Alone<'_> {
    fn drop(&mut self) {
        lock(&self.server.guests).closed.retain(|x| *x != self.key);
    }
}

/// A connection, for as long as it lasts.
pub struct Visit {
    server: Arc<Server>,
    number: u64,
}
impl Visit {
    pub fn server(&self) -> &Server {
        &self.server
    }
    fn change<R>(&self, act: impl FnOnce(&mut Guests, usize) -> R) -> R {
        let mut guests = lock(&self.server.guests);
        let at = guests.all.iter().position(|x| x.number == self.number).expect("he is here");
        act(&mut guests, at)
    }
    /// Now the server knows who that is. False if this PC has too many connections already.
    pub fn is_from(&self, pc: &Fingerprint) -> bool {
        self.change(|guests, at| {
            let is_welcome = guests.all.iter().filter(|x| x.who.as_ref() == Some(pc)).count() < MOST_OF_ONE;
            if is_welcome {
                guests.all[at].who = Some(*pc);
            }
            is_welcome
        })
    }
    /// Before he opens an archive.
    pub(crate) fn goes_to(&self, archive: &Path) -> Res {
        let key = key_of(archive);
        self.change(|guests, at| {
            if guests.closed.contains(&key) {
                return Err(in_use(archive).into());
            }
            guests.all[at].archive = Some(key);
            guests.all[at].only_reads = false; // until he has it, nobody knows
            Ok(())
        })
    }
    /// What he has opened he doesn't change.
    pub(crate) fn only_reads(&self) {
        self.change(|guests, at| guests.all[at].only_reads = true);
    }
    /// After he has closed it.
    pub(crate) fn leaves(&self) {
        self.change(|guests, at| guests.all[at].archive = None);
        self.server.somebody_has_left.notify_all();
    }
}
impl Drop for Visit {
    fn drop(&mut self) {
        let gone = self.change(|guests, at| guests.all.swap_remove(at));
        if let Some(who) = gone.who
            && let Some(x) = lock(&self.server.readers).get_mut(&who)
        {
            x.until = Instant::now() + READERS_STAY;
        }
        self.server.somebody_has_left.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nobody takes the place of anybody else.
    #[test]
    fn how_many_can_be_there() {
        let server = Server::new(Path::new("nowhere"));
        let enter = || server.enter(|| {});
        let strangers: Vec<Visit> = (0..MOST_STRANGERS).map(|_| enter().unwrap()).collect();
        assert!(enter().is_none());
        // those whom the server knows are no strangers any more, and make room
        assert!(strangers[..MOST_OF_ONE].iter().all(|x| x.is_from(&[1; 32])));
        let more: Vec<Visit> = (0..MOST_OF_ONE).map(|_| enter().unwrap()).collect();
        assert!(enter().is_none());
        assert!(!more[0].is_from(&[1; 32]), "that is one too many of this PC");
        assert!(more[1..].iter().all(|x| x.is_from(&[2; 32])), "and another one has just as many");
        drop(strangers);
        assert!(more[0].is_from(&[1; 32]) && enter().is_some());
        drop(more);
        assert!(lock(&server.guests).all.is_empty());
    }

    /// Whoever reads the backups of a PC that is gone can come back for a day, and is not sent away as long as he is there.
    #[test]
    fn how_long_somebody_can_read() {
        let root = std::env::temp_dir().join(format!("furl-readers-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let (server, folder) = (Server::new(&root), root.join("Laptop"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join(FINGERPRINT), to_text(&[9; 32])).unwrap();
        let knows = || server.who_is(&[1; 32]).unwrap().is_some_and(|pc| pc.only_reads && pc.folder == folder);
        let late = || lock(&server.readers).get_mut(&[1; 32]).unwrap().until = Instant::now();
        server.add_reader(&[1; 32], folder.clone());
        assert!(knows() && server.readers() == [folder.clone()]);
        let left = lock(&server.readers)[&[1; 32]].until - Instant::now();
        assert!(left <= READERS_STAY && left > READERS_STAY - Duration::from_secs(60));
        let visit = server.enter(|| {}).unwrap();
        assert!(visit.is_from(&[1; 32]));
        late();
        assert!(knows(), "he is still there");
        late();
        drop(visit);
        assert!(knows(), "he was there a moment ago");
        late();
        assert!(!knows() && server.readers().is_empty() && lock(&server.readers).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    /// The owner of the server removes a PC whose backups somebody reads with a code. He can also do that by deleting its file, as BACKUP-PROTOCOL.md says.
    #[test]
    fn nobody_reads_the_backups_of_a_pc_that_is_removed() {
        let root = std::env::temp_dir().join(format!("furl-removed-{}", std::process::id()));
        let (server, folder, pc, reader) = (Server::new(&root), root.join("Laptop"), [1; 32], [2; 32]);
        fs::create_dir_all(&folder).unwrap();
        let knows = |who: &Fingerprint| server.who_is(who).unwrap().is_some();
        for by_hand in [false, true] {
            fs::write(folder.join(FINGERPRINT), to_text(&pc)).unwrap();
            server.add_reader(&reader, folder.clone());
            assert!(knows(&pc) && knows(&reader));
            if by_hand {
                fs::remove_file(folder.join(FINGERPRINT)).unwrap();
            } else {
                server.forget(&pc).unwrap();
            }
            assert!(!knows(&pc) && !knows(&reader), "by hand: {by_hand}");
        }
        // nobody hears that it's removed if it isn't
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            fs::write(folder.join(FINGERPRINT), to_text(&pc)).unwrap();
            let held = fs::OpenOptions::new().read(true).share_mode(0).open(folder.join(FINGERPRINT)).unwrap();
            assert!(server.forget(&pc).is_err());
            drop(held);
            assert!(knows(&pc));
            server.forget(&pc).unwrap();
            assert!(!knows(&pc));
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn not_too_many_news() {
        let server = Server::new(Path::new("nowhere"));
        (0..3 * MOST_NEWS as u32).for_each(|left| server.tell(News::WrongCode { left }));
        let news = server.news();
        assert!(news.len() == MOST_NEWS && news[0] == News::WrongCode { left: 0 } && server.news().is_empty());
    }
}
