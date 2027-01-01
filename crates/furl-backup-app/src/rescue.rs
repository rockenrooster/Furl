//! What the USB stick does: finds the backups of whole PCs and brings one back onto a drive. No window in here (`window/rescue` has that).
//!
//! It runs in Windows' recovery environment, as the system, with nobody signed in and nothing kept: when the PC restarts, all of it is gone.
use std::fs;
#[cfg(windows)]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use furl_backup::{Strange, strange};
use furl_engine::archive::index::LATEST_VERSION;
#[cfg(windows)]
use furl_engine::archive::io::{key_of, key_of_path};
use furl_engine::{
    DriveInfo, DriveLeft, Errc, Error, ProgressFn, RestoreInfo, Result, StopToken, Version, open, open_version,
};

#[cfg(windows)]
use crate::host::SETTINGS as KEPT;
use crate::run::MARK;

/// So deep below the top of a drive somebody looks for backups: "E:\Backups\My PC\Daily.furl". Whoever has them further down can choose the folder.
const DEEPEST: usize = 3;
/// So many files and folders of a drive are looked at then. Backups lie on top, and nobody wants to wait for a drive with millions of pictures.
const MOST_LOOKED_AT: usize = 20_000;
/// So many are looked at before a drive is erased, if there is enough time for that. Their folders have to fit into the memory.
pub const MOST_BEFORE_ERASING: usize = 3_000_000;
/// What lies at the top of every drive with a Windows. Hardly anybody has backups in there.
const OF_WINDOWS: [&str; 6] =
    ["Windows", "Program Files", "Program Files (x86)", "ProgramData", "$Recycle.Bin", "System Volume Information"];
fn is_of_windows(name: &std::ffi::OsStr) -> bool {
    OF_WINDOWS.iter().any(|x| name.eq_ignore_ascii_case(x))
}

/// An archive with images of the drives of a PC.
#[derive(Clone, PartialEq, Debug)]
pub struct Backup {
    pub archive: PathBuf,
    /// What the PC was called, if its folder says so.
    pub pc: String,
    /// As people have called it.
    pub name: String,
    /// The newest version first.
    pub versions: Vec<Saved>,
    /// The newest version can't be read, and why. These are the ones before it.
    pub flaw: String,
    /// Where it is, for people: "E: (Backups)", or the name of a server.
    pub place: String,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Saved {
    pub number: u32,
    /// FILETIME, UTC.
    pub created: u64,
    /// Far more in it is new than usual. Somebody may have encrypted the files, and then this is a backup of that.
    pub is_unusual: bool,
}
/// A disk of the PC in a version of a backup.
#[derive(Clone, PartialEq, Debug)]
pub struct Disk {
    /// In the archive, such as "C.vhdx".
    pub file: String,
    /// What people know it by: "C".
    pub name: String,
}

/// What people hear if the backup is newer than the stick.
pub const STICK_TOO_OLD: &str = "This backup was made by a newer version of Furl. Make a new stick on a PC with Furl Backup, and start from that one.";
/// Which version of the format this stick can read.
pub const READS: u32 = LATEST_VERSION as u32;

/// The archive, if there is an image of a drive in its newest version. None if it is something else, or nobody can open it without a password.
fn look_at(archive: &Path, stop: &StopToken) -> Result<Option<Backup>> {
    let a = match open(archive, "", stop) {
        Ok(a) => a,
        Err(e) if e.code == Errc::UnsupportedVersion => {
            return Err(Error::new(Errc::Unsupported, STICK_TOO_OLD, archive));
        }
        Err(e) if matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword | Errc::NotAnArchive) => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let info = a.info();
    if !a.entries().iter().any(|e| is_disk(&e.path)) || info.versions.is_empty() {
        return Ok(None);
    }
    let text = |x: Option<&std::ffi::OsStr>| x.unwrap_or_default().to_string_lossy().into_owned();
    // Furl Backup puts those of each PC into a folder of its own
    let is_ours = info.versions.iter().any(|v| v.comment.starts_with(MARK));
    let pc = if is_ours { text(archive.parent().and_then(Path::file_name)) } else { String::new() };
    // the same rule as on the backup server, which keeps old versions then
    let before = std::iter::once(None).chain(info.versions.iter().map(Some));
    let one = |(v, before): (&Version, Option<&Version>)| Saved {
        number: v.number,
        created: v.created,
        is_unusual: before.is_some_and(|before| strange(v, before) == Some(Strange::MuchIsNew)),
    };
    let mut versions: Vec<Saved> = info.versions.iter().zip(before).map(one).collect();
    versions.sort_unstable_by_key(|v| std::cmp::Reverse(v.number));
    Ok(Some(Backup {
        archive: archive.into(),
        pc,
        name: text(archive.file_stem()),
        versions,
        flaw: info.flaw.clone(),
        place: String::new(),
    }))
}
fn is_disk(path: &str) -> bool {
    path.to_lowercase().ends_with(".vhdx")
}
/// The disks in this version, in order.
pub fn disks_in(archive: &Path, version: u32, stop: &StopToken) -> Result<Vec<Disk>> {
    let a = open_version(archive, "", version, stop)?;
    let disks = a.entries().iter().filter(|e| is_disk(&e.path));
    Ok(disks.map(|e| Disk { file: e.path.clone(), name: e.path[..e.path.len() - ".vhdx".len()].into() }).collect())
}

/// What somebody has found in a folder: backups, and archives that nobody can read, with the reason.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Found {
    pub backups: Vec<Backup>,
    pub unreadable: Vec<(PathBuf, String)>,
    /// Drives that are locked with BitLocker, such as "E:". There may be backups on them.
    pub locked: Vec<String>,
    /// Folders or drives with so many files that not all of them were looked at, as people know them: "E: (Photos)". There may be more backups deeper down, and whoever chooses their folder finds them.
    pub not_all: Vec<String>,
}
impl Found {
    fn take(&mut self, archive: &Path, stop: &StopToken) {
        match look_at(archive, stop) {
            Ok(Some(backup)) => self.backups.push(backup),
            Ok(None) => {}
            Err(e) => self.unreadable.push((archive.into(), e.to_string())),
        }
    }
    /// The one with the newest version first.
    pub fn sort(&mut self) {
        self.backups.sort_by_key(|x| std::cmp::Reverse(x.versions.first().map(|v| v.created)));
    }
}
/// Looks for backups of whole PCs in a folder and a little below it. What nobody may read is passed over: on the drive of another Windows there is a lot of that.
pub fn look_in(folder: &Path, stop: &StopToken) -> Found {
    look_at_some(folder, MOST_LOOKED_AT, stop)
}
fn look_at_some(folder: &Path, most: usize, stop: &StopToken) -> Found {
    let mut found = Found::default();
    let is_all = walk(folder, most, &mut || !stop.stopped(), &mut |file| {
        if is_archive(file) {
            found.take(file, stop);
        }
    });
    // whoever has stopped it knows
    if matches!(is_all, Walked::NotAll) && !stop.stopped() {
        found.not_all.push(folder.to_string_lossy().into_owned());
    }
    found.sort();
    found
}
fn is_archive(file: &Path) -> bool {
    file.extension().is_some_and(|x| x.eq_ignore_ascii_case("furl"))
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Walked {
    All,
    /// There is too much on it, or it takes too long.
    NotAll,
    /// Nobody can open the folder itself.
    Nowhere,
}
/// For somebody who wants a backup back: shows the files in a folder and a little below it, as long as he wants to go on. `most`: so many files and folders. It leaves out what hardly ever has a backup in it, so whoever erases something asks `sweep`.
fn walk(folder: &Path, most: usize, goes_on: &mut dyn FnMut() -> bool, show: &mut dyn FnMut(&Path)) -> Walked {
    let mut left = most;
    // one level after the other, as most of them lie on top
    let mut level = vec![folder.to_path_buf()];
    for depth in 0..=DEEPEST {
        let mut next = Vec::new();
        for folder in std::mem::take(&mut level) {
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(_) if depth == 0 => return Walked::Nowhere,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                if left == 0 || !goes_on() {
                    return Walked::NotAll;
                }
                left -= 1;
                // not where a link leads
                let (Ok(kind), path) = (entry.file_type(), entry.path()) else { continue };
                if kind.is_file() {
                    show(&path);
                } else if kind.is_dir() && depth < DEEPEST && (depth != 0 || !is_of_windows(&entry.file_name())) {
                    next.push(path);
                }
            }
        }
        level = next;
    }
    Walked::All
}

/// Why nobody can say that all of a drive was looked at.
#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Missed {
    /// There is too much on it, or it takes too long.
    TooMuch,
    /// Windows doesn't show what is in a folder.
    Unreadable,
}
/// For somebody who is going to erase all of it: shows every file, however deep it lies, and says what it hasn't looked at. One level after the other, and what Windows has for itself comes last: if the time is over before that, most likely nothing was missed, but
/// nobody says so.
///
/// It doesn't follow links: what lies on this drive is found where it really is, and whatever lies on another one stays.
#[cfg(windows)]
fn sweep(root: &Path, most: usize, goes_on: &mut dyn FnMut() -> bool, show: &mut dyn FnMut(&Path)) -> Option<Missed> {
    let (mut left, mut missed) = (most, None);
    let (mut level, mut last) = (vec![root.to_path_buf()], Vec::new());
    let mut is_top = true;
    while !level.is_empty() {
        let mut next = Vec::new();
        for folder in std::mem::take(&mut level) {
            let Ok(entries) = fs::read_dir(&folder) else {
                missed = Some(Missed::Unreadable);
                continue;
            };
            for entry in entries {
                if left == 0 || !goes_on() {
                    return Some(Missed::TooMuch);
                }
                left -= 1;
                let Some((entry, kind)) = entry.ok().and_then(|x| x.file_type().ok().map(|kind| (x, kind))) else {
                    missed = Some(Missed::Unreadable);
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() {
                    if is_top && is_of_windows(&entry.file_name()) { &mut last } else { &mut next }.push(path);
                } else if kind.is_file() || is_archive(&path) {
                    // also a link that is called like a backup, as the file itself may be called differently
                    show(&path);
                }
            }
        }
        is_top = false;
        level = if next.is_empty() { std::mem::take(&mut last) } else { next };
    }
    missed
}

/// Which backups are this PC's own, wherever they lie by now.
#[cfg(windows)]
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Own {
    /// As in `Profile::owner`, and what this PC is called, or was.
    pub owners: Vec<u128>,
    pub pcs: Vec<String>,
    /// The folder in which it keeps the backups of other PCs.
    pub keeps: Option<PathBuf>,
}
/// What lies on a drive that somebody wants to erase.
#[cfg(windows)]
#[derive(Clone, Default, PartialEq, Debug)]
pub struct OnIt {
    /// Backups of this PC, or the folder in which it keeps those of others.
    pub has_own: bool,
    /// Backups of other PCs, or of nobody knows whom, as people know them: "Laptop (Daily)".
    pub others: Vec<String>,
    /// Not all of it was looked at, for this reason. Only without one is "nothing" an answer.
    pub missed: Option<Missed>,
}
#[cfg(windows)]
impl Own {
    /// Looks at all of the archives there: also those with files alone, and those that can't be opened. `stop`: nobody waits for it any more, or it takes too long.
    pub fn look_on(&self, root: &Path, most: usize, stop: &dyn Fn() -> bool, on_it: &mut OnIt) {
        let never = StopToken::new();
        let mut show = |file: &Path| {
            let (text, folder) =
                (|x: &std::ffi::OsStr| x.to_string_lossy().into_owned(), file.parent().unwrap_or(root));
            if file.file_name().is_some_and(|x| x.eq_ignore_ascii_case(KEPT)) {
                // on another PC, or with another letter, it's the same folder
                let below = |x: &Path| x.components().filter(|x| matches!(x, Component::Normal(_))).count();
                let end = self.keeps.as_deref().filter(|own| below(own) != 0);
                on_it.has_own |= end.is_some_and(|own| {
                    let own: PathBuf = own.components().filter(|x| matches!(x, Component::Normal(_))).collect();
                    key_of_path(folder.strip_prefix(root).unwrap_or(folder)) == key_of_path(&own)
                });
            }
            if !is_archive(file) {
                return;
            }
            let name = file.file_stem().map(text).unwrap_or_default();
            let pc = folder.file_name().filter(|_| folder != root).map(text);
            let in_folder = pc.as_ref().map_or_else(|| name.clone(), |pc| format!("{pc} ({name})"));
            let a = match open(file, "", &never) {
                Ok(a) => a,
                // a text that somebody has called like that
                Err(e) if e.code == Errc::NotAnArchive => return,
                // it may be a backup, and people know better
                Err(_) => return on_it.others.push(in_folder),
            };
            let info = a.info();
            let mut marks = info.versions.iter().filter_map(|v| v.comment.strip_prefix(MARK)).peekable();
            if marks.peek().is_none() {
                // made by hand, or no backup at all
                if a.entries().iter().any(|e| is_disk(&e.path)) {
                    on_it.others.push(name);
                }
                return;
            }
            let is_own = marks.any(|mark| {
                let owner = mark.get(..32).and_then(|x| u128::from_str_radix(x, 16).ok());
                owner.is_some_and(|x| self.owners.contains(&x))
            });
            let is_called_so = pc.is_some_and(|pc| self.pcs.iter().any(|x| key_of(x) == key_of(&pc)));
            if is_own || is_called_so { on_it.has_own = true } else { on_it.others.push(in_folder) }
        };
        on_it.missed = on_it.missed.or(sweep(root, most, &mut || !stop(), &mut show));
        on_it.others.sort();
        on_it.others.dedup();
    }
}

#[cfg(windows)]
pub use server::Visit;
#[cfg(windows)]
mod server {
    use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::time::Duration;

    use furl_backup::{
        AT_FIRST, Code, Fingerprint, Identity, Lasting, Persistence, aside, connect_soon, is_lost, visit,
    };

    use super::*;
    use crate::network::PORT;
    use crate::reach::Opened;

    /// The backups of one PC on a Furl Backup Server, which somebody may read who has typed the code. He never has to type it again as long as this is there, whatever happens to the network.
    pub struct Visit {
        me: Option<Arc<Identity>>,
        key: String,
        at: SocketAddr,
        server: Fingerprint,
        is_trying: Arc<AtomicBool>,
        /// Their paths lead nowhere by themselves, see `open`.
        pub found: Found,
    }
    impl Drop for Visit {
        fn drop(&mut self) {
            self.me = None;
            _ = Identity::delete(&self.key);
        }
    }
    /// As `connect_soon` says it.
    const UNREACHABLE: &str = "This PC can't reach the backup server.";
    impl Visit {
        /// `address`: a name or a number, with a port if it is another one. `code`: as somebody has typed it. An error is in words for people.
        pub fn new(address: &str, code: &str, stop: &StopToken) -> std::result::Result<Self, String> {
            Self::within(AT_FIRST, address, code, &|| {}, stop)
        }
        /// `patience`: as long as nobody answers there. `unknown` is called once if there is no PC with this name at first: it may be a typing mistake, and somebody can look at it while this goes on trying.
        pub fn within(
            patience: Duration, address: &str, code: &str, unknown: &dyn Fn(), stop: &StopToken,
        ) -> std::result::Result<Self, String> {
            let code = Code::typed(code).ok_or("A code has 8 letters and digits, such as R4WN-8TCH.")?;
            let address = match address.parse::<IpAddr>() {
                Ok(number) => SocketAddr::new(number, PORT).to_string(),
                Err(_) if address.contains(':') => address.to_string(),
                Err(_) => format!("{address}:{PORT}"),
            };
            // a key for this visit alone: nobody has to know this stick again
            let mut random = [0; 8];
            furl_engine::base::system::crypto::random(&mut random).map_err(|_| "Windows has no random numbers.")?;
            let key = format!("Furl Backup Stick {:016x}", u64::from_le_bytes(random));
            let me = Arc::new(Identity::make(&key).map_err(|e| e.to_string())?);
            let how = Persistence { patience, ..Persistence::new(stop) };
            let (at, server) = match say_the_code(&address, &me, &code, unknown, &how) {
                Ok(there) => there,
                Err(why) => {
                    drop(me);
                    _ = Identity::delete(&key);
                    return Err(why.to_string());
                }
            };
            let (is_trying, found) = (Arc::default(), Found::default());
            let mut it = Self { me: Some(me), key, at, server, is_trying, found };
            it.look(patience, stop).map_err(|e| e.to_string())?;
            Ok(it)
        }
        fn how(&self, patience: Duration, stop: &StopToken) -> Persistence {
            Persistence { patience, is_trying: self.is_trying.clone(), ..Persistence::new(stop) }
        }
        /// What there is. Each backup is opened for a moment, one after the other, and one that can't be opened is in nobody's way.
        fn look(&mut self, patience: Duration, stop: &StopToken) -> Result {
            let me = self.me.clone().expect("it is there");
            let all = self.how(patience, stop).try_to(|patience| {
                let link = connect_soon(self.at, &me, &self.server, patience, stop);
                match link.and_then(|mut link| link.list()) {
                    Err(e) if e.code == Errc::NotFound || is_lost(&e) => Ok(Err(e)),
                    all => all.map(Ok),
                }
            })?;
            let mut gone: Option<Error> = None;
            for backup in all {
                // No folder has this name. It lies on this PC, or Windows would go and look for it on the network.
                let path = std::env::temp_dir().join(&self.key).join(format!("{}.furl", backup.name));
                // the server has gone away meanwhile, and nobody waits a minute for each of them
                if let Some(why) = &gone {
                    self.found.unreadable.push((path, why.to_string()));
                    continue;
                }
                let there = self.open_within(patience, &path, stop);
                gone = there.as_ref().err().filter(|e| e.detail == UNREACHABLE).cloned();
                match there.and_then(|there| look_at(&there.path, stop)) {
                    // the folder is no PC here
                    Ok(Some(backup)) => self.found.backups.push(Backup { archive: path, pc: String::new(), ..backup }),
                    Ok(None) => {}
                    Err(e) => self.found.unreadable.push((path, e.to_string())),
                }
            }
            self.found.sort();
            Ok(())
        }
        /// Whether this archive is one of these.
        pub fn has(&self, archive: &Path) -> bool {
            archive.parent().is_some_and(|folder| folder.ends_with(&self.key))
        }
        /// So that it can be read, for as long as the result is there. If the connection breaks it comes back by itself, or there is an error after ten minutes.
        pub fn open(&self, archive: &Path, stop: &StopToken) -> Result<Opened> {
            self.open_within(furl_backup::PATIENCE, archive, stop)
        }
        fn open_within(&self, patience: Duration, archive: &Path, stop: &StopToken) -> Result<Opened> {
            let (at, server, me) = (self.at, self.server, self.me.clone().expect("it is there"));
            let name = archive.file_stem().unwrap_or_default().to_string_lossy();
            let its = stop.clone();
            let dial = Box::new(move |patience| connect_soon(at, &me, &server, patience, &its));
            let far = Lasting::open(dial, Some(at), &name, self.how(patience, stop));
            let far =
                far.map_err(|e| if e.path.as_os_str().is_empty() { Error { path: archive.into(), ..e } } else { e })?;
            // two can be at the same archive at once, and neither may end what the other one reads
            static NUMBER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let folder = archive.parent().unwrap_or(Path::new("")).join(NUMBER.fetch_add(1, Relaxed).to_string());
            let path = folder.join(archive.file_name().unwrap_or_default());
            Ok(Opened::mounted(path, far))
        }
        /// The connection is gone, and this tries to get a new one.
        pub fn is_trying_again(&self) -> bool {
            self.is_trying.load(Relaxed)
        }
    }
    /// A name can stand for several addresses of the same server, and the code has only so many tries. So whoever can be reached hears it, and nobody after him.
    fn say_the_code(
        address: &str, me: &Identity, code: &Code, unknown: &dyn Fn(), how: &Persistence,
    ) -> Result<(SocketAddr, Fingerprint)> {
        let mut unknown = Some(unknown);
        how.try_to(|patience| {
            let name = address.to_string();
            // also every time: a server that is asleep has no name on the network
            let places = aside(&how.stop, move || name.to_socket_addrs().map(Iterator::collect::<Vec<_>>));
            let places = places.and_then(|places| places).unwrap_or_default();
            if let Some(unknown) = unknown.take()
                && places.is_empty()
                && !how.stop.cancelled()
            {
                unknown();
            }
            let mut why = Error::new(Errc::NotFound, "This PC can't find the backup server on the network.", "");
            for place in places {
                match visit(place, me, code, patience, &how.stop) {
                    Ok(server) => return Ok(Ok((place, server))),
                    Err(e) if e.code == Errc::NotFound => why = e,
                    Err(e) => return Err(e),
                }
            }
            Ok(Err(why))
        })
    }
}

/// What somebody has chosen.
#[derive(Clone, PartialEq, Debug)]
pub struct Wish {
    pub archive: PathBuf,
    pub version: u32,
    pub disk: Disk,
    /// As in `DriveInfo::path`.
    pub drive: PathBuf,
}
/// What is going to happen to the drive that somebody has chosen, and what he has to know about it before he agrees.
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Plan {
    pub info: RestoreInfo,
    /// Backups on that drive, such as "Laptop (Daily)". They go as well.
    pub backups: Vec<String>,
    /// Why nobody knows whether there are more, in words for people.
    pub unsure: Option<String>,
}
/// Asks whether everything on a drive may go, and waits for the answer.
pub type Ask<'a> = &'a (dyn Fn(&Plan) -> bool + Sync);
/// Where a backup is that is gone for a moment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Away {
    Server,
    Folder,
    Drive,
}
/// Whoever does the work for the window. Everything here can take long, so the window asks in other threads. Errors are in words for people.
pub trait Helper: Send + Sync {
    /// If the window had to be opened a second time: why, and what that means.
    fn what_happened(&self) -> Option<String>;
    /// The backups on the drives of this PC.
    fn on_drives(&self, stop: &StopToken) -> Found;
    /// With a password or a recovery key.
    fn unlock(&self, drive: &str, secret: &str) -> std::result::Result<(), String>;
    /// Names and addresses of backup servers on the network.
    fn servers(&self) -> Vec<(String, String)>;
    fn in_folder(&self, folder: &str, user: &str, password: &str) -> std::result::Result<Found, String>;
    /// They can be read until the next time. `unknown`: see `Visit::within`.
    fn on_server(
        &self, address: &str, code: &str, unknown: &dyn Fn(), stop: &StopToken,
    ) -> std::result::Result<Found, String>;
    /// What is gone, in the middle of a restore or of anything else, while this waits for it. As soon as it has one, all goes on where it was. After ten minutes that ends with an error, and somebody can try the same again
    /// without a new code.
    fn is_trying_again(&self) -> Option<Away> {
        None
    }
    fn disks(&self, archive: &Path, version: u32) -> std::result::Result<Vec<Disk>, String>;
    /// Those of this PC, without the stick.
    fn drives(&self, archive: &Path) -> std::result::Result<Vec<DriveInfo>, String>;
    /// Checks the backup, and then writes it to the drive.
    fn restore(
        &self, wish: &Wish, ask: Ask<'_>, progress: ProgressFn<'_>, stop: &StopToken,
    ) -> std::result::Result<RestoreInfo, Failure>;
    fn restart(&self);
}

/// Why a restore did not work.
#[derive(Clone, PartialEq, Debug)]
pub struct Failure {
    /// And what that means for the drive.
    pub why: String,
    /// It is the backup that is damaged, so an older version may still be fine.
    pub is_damaged: bool,
    /// Everything on the drive is as it was, and that is certain.
    pub is_untouched: bool,
}
impl Failure {
    /// It went wrong before Furl had begun with the drive, and people hear that as well.
    pub fn before_writing(e: Error) -> Self {
        let Self { why, is_damaged, .. } = e.into();
        Self { why: format!("{why} {}", DriveLeft::Untouched.says()), is_damaged, is_untouched: true }
    }
}
impl From<&str> for Failure {
    fn from(why: &str) -> Self {
        Self { why: why.into(), is_damaged: false, is_untouched: false }
    }
}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        // with what it means for the drive, the engine only has words for it
        let is_damaged = e.code == Errc::Corrupt || e.detail.contains(" is damaged.");
        let is_untouched = e.drive_left() == Some(DriveLeft::Untouched);
        // people know the drive that they have chosen, and not by this name
        let path = if e.path.to_string_lossy().starts_with(r"\\.\") { PathBuf::new() } else { e.path };
        let e = Error { detail: without_file(&of_backups(&e.detail)).into(), path, ..e };
        let why = if e.code == Errc::Cancelled && !e.detail.is_empty() { e.detail } else { e.to_string() };
        Self { why, is_damaged, is_untouched }
    }
}

/// What has happened, without the file in front of it: "Whole PC.furl": The connection ...
fn without_file(why: &str) -> &str {
    let name = why.strip_prefix('"').and_then(|x| x.split_once('"')).and_then(|(_, rest)| rest.strip_prefix(": "));
    name.map_or(why, without_file)
}
/// The engine speaks of images. Nobody has made one who wants to have his PC back: he knows backups.
pub fn of_backups(why: &str) -> String {
    // not every "image": files can be called like that
    const SAID: [(&str, &str); 6] = [
        ("This image ", "This backup "),
        ("The image is on", "The backup is on"),
        ("the image is on this drive", "the backup is on this drive"),
        ("copy the image to", "copy the backup to"),
        ("when the image was made", "when the backup was made"),
        ("no image of a drive in this archive", "no backup of a whole PC in this archive"),
    ];
    SAID.iter().fold(why.to_string(), |why, (image, backup)| why.replace(image, backup))
}

/// Whether this drive, seen from here, is the stick itself.
pub fn is_the_stick(root: &Path) -> bool {
    root.join(ABOUT).is_file()
}
/// Lies on the stick, and says what it is.
pub const ABOUT: &str = "Furl Backup stick.json";

#[cfg(test)]
mod tests {
    use super::*;
    use furl_engine::archive::container::HEADER_SIZE;
    use furl_engine::archive::ledger::PAGE;
    use furl_engine::base::hash::hash_leaf;
    use furl_engine::{CreateOptions, Input, Level, NO_PROGRESS, image, snapshot};

    struct Room(PathBuf);
    impl Room {
        fn new(name: &str) -> Self {
            let room = std::env::temp_dir().join(format!("furl-rescue-{name}-{}", std::process::id()));
            fs::create_dir_all(&room).unwrap();
            Self(room)
        }
    }
    impl Drop for Room {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }
    fn options(comment: &str) -> CreateOptions {
        CreateOptions { level: Level::Fast, comment: comment.into(), ..Default::default() }
    }

    /// Before a drive is erased, "nothing" is only said if all of it was looked at.
    #[test]
    fn nothing_is_left_out() {
        let room = Room::new("sweep");
        let (top, never) = (room.0.join("drive"), || true);
        let files = ["a.txt", r"Windows\deep\er\b.txt", r"1\2\3\4\5\6\7\c.txt", r"1\windows\d.txt"];
        for file in files {
            fs::create_dir_all(top.join(file).parent().unwrap()).unwrap();
            fs::write(top.join(file), "x").unwrap();
        }
        let look = |most: usize, goes_on: &dyn Fn() -> bool| {
            let mut all = Vec::new();
            let missed = sweep(&top, most, &mut || goes_on(), &mut |file| {
                all.push(file.strip_prefix(&top).unwrap().to_string_lossy().into_owned());
            });
            (all, missed)
        };
        // what Windows has for itself comes last, and only at the top
        let order = [files[0], files[3], files[2], files[1]];
        let (all, missed) = look(1000, &never);
        assert!(all == order && missed.is_none(), "{all:?} {missed:?}");
        // 4 files and 11 folders
        assert_eq!(look(15, &never), (all.clone(), None));
        let (some, missed) = look(14, &never);
        assert!(some == order[..3] && missed == Some(Missed::TooMuch), "{some:?} {missed:?}");
        assert_eq!(look(1000, &|| false), (vec![], Some(Missed::TooMuch)));

        // a link leads to what is found anyway, and never around in circles
        let run = |program: &str, words: &[&std::ffi::OsStr]| {
            let done = std::process::Command::new(program).args(words).output().unwrap();
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stdout));
        };
        let link = top.join(r"1\again");
        run("cmd.exe", &["/c".as_ref(), "mklink".as_ref(), "/J".as_ref(), link.as_ref(), top.as_ref()]);
        assert_eq!(look(1000, &never), (all.clone(), None));
        // but a file can be called differently from what leads to it
        if std::os::windows::fs::symlink_file(top.join("a.txt"), top.join("old.furl")).is_ok() {
            assert!(look(1000, &never).0.contains(&"old.furl".to_string()));
            fs::remove_file(top.join("old.furl")).unwrap();
        }
        // nobody may look into a folder, and everything else is still found
        let closed = top.join(r"1\2\3\closed");
        fs::create_dir(&closed).unwrap();
        run("icacls.exe", &[closed.as_ref(), "/deny".as_ref(), "*S-1-1-0:(RD)".as_ref()]);
        let seen = look(1000, &never);
        run("icacls.exe", &[closed.as_ref(), "/remove:d".as_ref(), "*S-1-1-0".as_ref()]);
        assert_eq!(seen, (all, Some(Missed::Unreadable)));
    }
    /// For whoever changes the limits: FURL_LOOK_AT=C:\\ cargo test -- --ignored --nocapture how_long_it_takes
    #[test]
    #[ignore = "looks through a drive of this PC"]
    fn how_long_it_takes() {
        let Some(root) = std::env::var_os("FURL_LOOK_AT") else { return };
        let (began, mut entries, mut files) = (std::time::Instant::now(), 0, 0);
        let mut next = 20_000;
        let missed = sweep(
            Path::new(&root),
            usize::MAX,
            &mut || {
                entries += 1;
                if entries == next {
                    println!("{entries} after {:.1} s", began.elapsed().as_secs_f64());
                    next *= 2;
                }
                true
            },
            &mut |_| files += 1,
        );
        println!("all {entries}, {files} of them files, after {:.1} s: {missed:?}", began.elapsed().as_secs_f64());
    }

    /// What people read after a failure: what has happened, and what that means for the drive that they have chosen.
    #[test]
    fn without_what_helps_nobody() {
        let detail = format!("\"Whole PC.furl\": It is gone. {}", DriveLeft::Unfinished.says());
        let failure = Failure::from(Error::new(Errc::Io, detail, r"\\.\PhysicalDrive0"));
        assert_eq!(failure.why, format!("It is gone. {}", DriveLeft::Unfinished.says()));
        assert!(!failure.is_untouched && !failure.is_damaged);
        let damaged = Failure::from(Error::new(Errc::Corrupt, "", r"E:\PC\Whole PC.furl"));
        assert!(damaged.why.contains("\"Whole PC.furl\" is damaged.") && damaged.is_damaged);
    }
    /// Nobody in front of the stick has ever made an image.
    #[test]
    fn nobody_hears_of_images() {
        let engine = concat!(env!("CARGO_MANIFEST_DIR"), "/../furl-engine/src/image/");
        let mut count = 0;
        for file in ["restore.rs", "smaller.rs"] {
            let source = fs::read_to_string(format!("{engine}{file}")).unwrap();
            let source = source.split("mod tests {").next().unwrap();
            let lines = source.lines().filter(|l| !l.trim_start().starts_with("//"));
            for text in lines.flat_map(|l| l.split('"').skip(1).step_by(2)).filter(|x| x.contains(" image ")) {
                // what people only hear who have typed a name by themselves
                if text.starts_with("This is a folder") || text.starts_with("There are several") {
                    continue;
                }
                count += 1;
                let said = Failure::from(Error::new(Errc::Io, text, "")).why;
                assert!(said.contains("backup") && !said.to_lowercase().contains("image"), "{said}");
            }
        }
        assert!(count > 6, "{count}");
        // but a file is called what it is called
        assert!(of_backups("\"The image of Otto.furl\" is damaged.").contains("The image of Otto"));
    }

    /// After an attack the newest version has the encrypted files in it, and people have to see that. In the first one everything is new, as it should be.
    #[test]
    fn unusual_versions() {
        let room = Room::new("unusual");
        let (disk, archive, stop) = (room.0.join("C.img"), room.0.join("Daily.furl"), StopToken::new());
        let mut x = 1u64;
        let mut noise = |n: usize| -> Vec<u8> {
            let next = |_| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (x >> 56) as u8
            };
            (0..n).map(next).collect()
        };
        let mut bytes = noise(2 << 20);
        for n in [0, 100 << 10, 2 << 20] {
            let new = noise(n);
            bytes[..n].copy_from_slice(&new);
            fs::write(&disk, &bytes).unwrap();
            image(&archive, std::slice::from_ref(&disk), &options(MARK), NO_PROGRESS, &stop).unwrap();
        }
        let found = look_in(&room.0, &stop);
        let all: Vec<(u32, bool)> = found.backups[0].versions.iter().map(|v| (v.number, v.is_unusual)).collect();
        assert_eq!(all, [(3, true), (2, false), (1, false)]);
    }

    /// Backups of whole PCs are found wherever Furl Backup puts them, the newest first, and everything else is passed over.
    #[test]
    fn what_is_found() {
        let room = Room::new("found");
        let (drive, stop) = (room.0.join("drive"), StopToken::new());
        let disk = room.0.join("C.img");
        let save = |archive: &Path, text: &str, mark: &str| {
            fs::create_dir_all(archive.parent().unwrap()).unwrap();
            fs::write(&disk, text.repeat(3000)).unwrap();
            image(archive, std::slice::from_ref(&disk), &options(mark), NO_PROGRESS, &stop).unwrap();
        };
        let ours = drive.join("Backups").join("My PC").join("Daily.furl");
        for text in ["one", "two", "three"] {
            save(&ours, text, &format!("{MARK}0123"));
        }
        // by hand, later, and right on top
        save(&drive.join("by hand.furl"), "four", "");
        // too far down, in a folder of Windows, without a disk in it, damaged, and no archive at all
        save(&drive.join("a/b/c/d/deep.furl"), "five", "");
        save(&drive.join("Windows/x.furl"), "six", "");
        let files = [Input::from(disk.clone())];
        snapshot(&drive.join("files.furl"), &files, &options(MARK), NO_PROGRESS, &stop).unwrap();
        fs::write(drive.join("nothing.furl"), "nothing").unwrap();
        fs::write(drive.join("letter.txt"), "a letter").unwrap();
        let mut bytes = fs::read(&ours).unwrap();
        bytes.truncate(100);
        fs::write(drive.join("damaged.furl"), &bytes).unwrap();
        // from a Furl that there isn't yet: people hear that they need a new stick
        let mut newer = fs::read(&ours).unwrap();
        // the header, and the copy of it at the end of each of the two pages behind it
        for at in [0, 2 * PAGE - HEADER_SIZE, 3 * PAGE - HEADER_SIZE] {
            let header = &mut newer[at..at + HEADER_SIZE];
            header[7] = LATEST_VERSION + 1;
            let check = hash_leaf(&header[..HEADER_SIZE - 8], 0);
            header[HEADER_SIZE - 8..].copy_from_slice(&check.to_le_bytes());
        }
        fs::write(drive.join("newer.furl"), &newer).unwrap();

        let found = look_in(&drive, &stop);
        let names: Vec<_> = found.backups.iter().map(|x| (&x.pc[..], &x.name[..], x.versions.len())).collect();
        assert_eq!(names, [("", "by hand", 1), ("My PC", "Daily", 3)]);
        let numbers: Vec<u32> = found.backups[1].versions.iter().map(|v| v.number).collect();
        assert_eq!(numbers, [3, 2, 1]);
        let why = |name: &str| found.unreadable.iter().find(|x| x.0.ends_with(name)).map(|x| &x.1[..]);
        assert!(found.unreadable.len() == 2 && why("damaged.furl").is_some(), "{found:?}");
        assert!(why("newer.furl").unwrap().contains(STICK_TOO_OLD), "{found:?}");
        let disks = disks_in(&ours, 2, &stop).unwrap();
        assert_eq!(disks, [Disk { file: "C.vhdx".into(), name: "C".into() }]);
        assert!(look_in(&room.0.join("no such folder"), &stop).backups.is_empty());
        // a drive with more on it than anybody wants to wait for says so, and the folder itself shows them
        assert!(found.not_all.is_empty());
        let some = look_at_some(&drive, 8, &stop);
        assert_eq!((some.backups.len(), &some.not_all[..]), (1, &[drive.to_string_lossy().into_owned()][..]));
        let folder = look_at_some(&drive.join("Backups"), 8, &stop);
        assert!(folder.backups.len() == 1 && folder.not_all.is_empty());
        stop.stop();
        let none = look_in(&drive, &stop);
        assert!(none.backups.is_empty() && none.not_all.is_empty(), "whoever goes back doesn't wait");
    }

    /// Before a drive is erased: this PC's own backups are known by what they say about themselves, wherever they lie, and all others by name.
    #[cfg(windows)]
    #[test]
    fn whose_backups_these_are() {
        let room = Room::new("whose");
        let (drive, disk, stop) = (room.0.join("drive"), room.0.join("C.img"), StopToken::new());
        fs::write(&disk, "something".repeat(1000)).unwrap();
        let save = |archive: &str, comment: &str, is_image: bool| {
            let archive = drive.join(archive);
            fs::create_dir_all(archive.parent().unwrap()).unwrap();
            if is_image {
                image(&archive, std::slice::from_ref(&disk), &options(comment), NO_PROGRESS, &stop).unwrap();
            } else {
                snapshot(&archive, &[Input::from(disk.clone())], &options(comment), NO_PROGRESS, &stop).unwrap();
            }
        };
        let own = Own { owners: vec![1, 0xABC], pcs: vec!["Desktop".into()], keeps: Some(r"E:\Furl Backups".into()) };
        let look = |own: &Own, most: usize, stops: bool| {
            let mut on_it = OnIt::default();
            own.look_on(&drive, most, &|| stops, &mut on_it);
            on_it
        };
        let mark = |owner: u128| format!("{MARK}{owner:032x}");
        fs::create_dir_all(&drive).unwrap();
        assert_eq!(look(&own, 100, false), OnIt::default());

        save("Backups/Laptop/Daily.furl", &mark(7), true);
        save("Backups/Laptop/Files.furl", &mark(8), false);
        save("by hand.furl", "", true);
        // no backups, and nobody has to hear of them
        save("Photos.furl", "", false);
        fs::write(drive.join("letter.furl"), "a letter").unwrap();
        let mut cut = fs::read(drive.join("by hand.furl")).unwrap();
        cut.truncate(100);
        fs::write(drive.join("broken.furl"), cut).unwrap();
        let others = ["Laptop (Daily)", "Laptop (Files)", "broken", "by hand"];
        let now = look(&own, 100, false);
        assert!(now.others == others && !now.has_own && now.missed.is_none(), "{now:?}");
        // not all of it was looked at
        assert_eq!([look(&own, 2, false), look(&own, 100, true)].map(|x| x.missed), [Some(Missed::TooMuch); 2]);
        let mut nowhere = OnIt::default();
        own.look_on(&drive.join("no such folder"), 100, &|| false, &mut nowhere);
        assert_eq!(nowhere.missed, Some(Missed::Unreadable), "a drive that nobody can read isn't an empty one");

        // one of this PC, in any folder
        save("Old/Somewhere/Files.furl", &mark(0xABC), false);
        assert!(look(&own, 100, false).has_own);
        assert!(!look(&Own { owners: vec![1], ..own.clone() }, 100, false).has_own);
        // one that the settings have forgotten, but the folder has the name of this PC
        save("Backups/DESKTOP/Daily.furl", &mark(9), true);
        assert!(look(&Own { owners: Vec::new(), ..own.clone() }, 100, false).has_own);
        fs::remove_dir_all(drive.join("Old")).unwrap();
        fs::remove_dir_all(drive.join("Backups").join("DESKTOP")).unwrap();
        // the folder in which this PC keeps the backups of others, on a drive with another letter today
        assert!(!look(&own, 100, false).has_own);
        fs::create_dir_all(drive.join("Furl Backups")).unwrap();
        fs::write(drive.join("Furl Backups").join(KEPT), "{}").unwrap();
        assert!(look(&own, 100, false).has_own);
        for keeps in [None, Some(r"E:\Other".into()), Some(r"E:\".into())] {
            assert!(!look(&Own { keeps, ..own.clone() }, 100, false).has_own);
        }
    }
}
