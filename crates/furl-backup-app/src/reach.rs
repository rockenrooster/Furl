//! A backup that is a file, in a shared folder or on a drive, for somebody who reads it for hours. By the time a network fails or a cable comes loose, the drive that it goes to is empty. So nobody hears of that as long as it comes back (`Lasting`).
//!
//! Windows says a lot of things when a file is gone, and some of them as well if it only can't read a place. What decides is whether the file is still there.
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use furl_backup::{Lasting, Persistence, Tried, aside, is_lost};
use furl_engine::archive::io::{File, IN_USE, is_refusal, name_of_volume, paths_of, volume_with};
use furl_engine::{Errc, Error, MadeUp, Result, StopToken, mount, unmount};

use crate::rescue::Away;
use crate::{bitlocker, shares};

/// What somebody has typed to get to a backup, for as long as the stick runs. It is nowhere but in the memory.
#[derive(Clone)]
pub enum Typed {
    /// A folder of another PC, a name and a password.
    Share(PathBuf, String, String),
    /// A volume ("\\?\Volume{...}\"), and its password or recovery key.
    Drive(String, String),
}

/// An archive that can be read under this path as long as this is there. One that can be gone for a while is opened anew when it's back.
pub struct Opened {
    pub path: PathBuf,
    is_mounted: bool,
}
/// The same archive can be open more than once, and whoever closes it leaves it to the others.
static MOUNTED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
impl Opened {
    /// As it is. Nobody waits for it if it's gone.
    pub fn here(path: &Path) -> Self {
        Self { path: path.into(), is_mounted: false }
    }
    pub fn mounted(path: PathBuf, there: Lasting) -> Self {
        let mut all = MOUNTED.lock().unwrap_or_else(PoisonError::into_inner);
        mount(&path, Arc::new(there));
        all.push(path.clone());
        Self { path, is_mounted: true }
    }
    /// `typed`: for when it comes back. An archive of which Windows can't say where it is can only be read as it is.
    pub fn lasting(path: &Path, typed: Vec<Typed>, how: Persistence) -> Result<Self> {
        let Some(place) = Place::of(path) else { return Ok(Self::here(path)) };
        place.lasting(typed, how).map(|there| Self::mounted(path.into(), there))
    }
}
impl Place {
    fn lasting(self, typed: Vec<Typed>, how: Persistence) -> Result<Lasting> {
        let place = self;
        let (stop, place, errors) = (how.stop.clone(), Arc::new(place), Arc::default());
        let open = move |_| {
            let (its, typed) = (place.clone(), typed.clone());
            let Ok(opened) = aside(&stop, move || its.open(&typed)) else {
                return Ok(Err(place.away.lost()));
            };
            Ok(opened?.map(|file| Arc::new(Readers::new(file, &place, &stop, &errors)) as Arc<dyn MadeUp>))
        };
        Lasting::of(Box::new(open), None, how)
    }
}
impl Drop for Opened {
    fn drop(&mut self) {
        if self.is_mounted {
            let mut all = MOUNTED.lock().unwrap_or_else(PoisonError::into_inner);
            all.iter().position(|x| *x == self.path).map(|i| all.swap_remove(i));
            if !all.contains(&self.path) {
                unmount(&self.path);
            }
        }
    }
}

impl Away {
    /// What people hear if it doesn't come back.
    fn lost(self) -> Error {
        let why = match self {
            Self::Server => furl_backup::LOST,
            Self::Folder => "The connection to the shared folder was lost.",
            Self::Drive => "The drive with the backup isn't connected any more.",
        };
        Error::new(Errc::Io, why, "")
    }
}
/// Where a file is, also after its drive has got another letter.
struct Place {
    away: Away,
    /// Another name for the same file, as what is mounted only has the usual one.
    file: PathBuf,
    /// The share or the volume that it is in.
    root: PathBuf,
}
impl Place {
    fn of(path: &Path) -> Option<Self> {
        let mut parts = path.components();
        let Component::Prefix(prefix) = parts.next()? else { return None };
        if let Prefix::UNC(pc, share) = prefix.kind() {
            let root = PathBuf::from(format!(r"\\?\UNC\{}\{}\", pc.to_str()?, share.to_str()?));
            let file = root.join(parts.as_path().strip_prefix(r"\").ok()?);
            return Some(Self { away: Away::Folder, file, root });
        }
        let begins = volume_with(path).ok()?;
        let root = PathBuf::from(name_of_volume(&begins).ok()?);
        Some(Self { away: Away::Drive, file: root.join(path.strip_prefix(&begins).ok()?), root })
    }
    fn open(&self, typed: &[Typed]) -> Tried<File> {
        if let Ok(file) = File::open(&self.file) {
            return Ok(Ok(file));
        }
        let is_there = || std::fs::read_dir(&self.root).is_ok();
        if !is_there() {
            self.enter(typed);
        }
        match File::open(&self.file) {
            Ok(file) => Ok(Ok(file)),
            // everything around it is there, so it was deleted or moved
            Err(now) if now.code == Errc::NotFound && is_there() => {
                Err(Error::new(Errc::NotFound, "This backup isn't there any more.", ""))
            }
            Err(now) if now.code == Errc::AccessDenied && !IN_USE.contains(&now.os_code) && is_there() => Err(now),
            // also if another program has it open just now
            Err(_) => Ok(Err(self.away.lost())),
        }
    }
    /// With what somebody has typed before.
    fn enter(&self, typed: &[Typed]) {
        for x in typed {
            match x {
                Typed::Share(folder, user, password)
                    if self.away == Away::Folder && Self::of(folder).is_some_and(|x| x.root == self.root) =>
                {
                    _ = shares::visit(folder, user, password);
                }
                Typed::Drive(volume, secret) if Path::new(volume) == self.root && bitlocker::is_locked(&self.root) => {
                    let letters = paths_of(volume).unwrap_or_default();
                    if let Some(letter) = letters.iter().find(|x| x.len() == 3) {
                        _ = bitlocker::unlock(&letter[..2], secret);
                    }
                }
                _ => {}
            }
        }
    }
}
/// A path that begins with "\\" is no such thing for `Path::starts_with`, which looks at whole parts.
pub fn away_of(path: &Path) -> Away {
    match path.components().next() {
        Some(Component::Prefix(x)) if matches!(x.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)) => Away::Folder,
        _ => Away::Drive,
    }
}
/// The name of the volume with this letter ("E:"), for `Typed::Drive`.
pub fn volume_of(letter: &str) -> Option<String> {
    name_of_volume(Path::new(&format!("{letter}\\"))).ok()
}

/// A file that several threads read at once, and none of them has to wait for Windows if nobody wants it any more. `File` alone lets them take turns, and a network that is gone can hold whoever reads for a minute.
struct Readers {
    size: u64,
    /// Also the first one. If there are more, each has opened the file for itself.
    idle: Mutex<Vec<Reader>>,
    place: Arc<Place>,
    stop: StopToken,
    /// So often Windows couldn't read from this place although the file was there.
    errors: Arc<Mutex<HashMap<u64, u32>>>,
}
struct Reader {
    ask: Sender<(u64, Vec<u8>)>,
    answers: Receiver<(Vec<u8>, Result<usize>)>,
    room: Vec<u8>,
}
impl Reader {
    /// Its thread ends as soon as nobody has this any more, or when Windows lets it go.
    fn new(file: File) -> std::io::Result<Self> {
        let ((ask, asked), (say, answers)) = (channel::<(u64, Vec<u8>)>(), channel());
        let work = move || {
            for (at, mut room) in asked {
                let n = file.read_at(at, &mut room);
                if say.send((room, n)).is_err() {
                    break;
                }
            }
        };
        std::thread::Builder::new().name("furl reads".into()).spawn(work)?;
        Ok(Self { ask, answers, room: Vec::new() })
    }
    /// None if nobody wants it any more: then it may still be reading.
    fn read(&mut self, at: u64, to: &mut [u8], stop: &StopToken) -> Option<Result<usize>> {
        let mut room = std::mem::take(&mut self.room);
        room.resize(to.len(), 0);
        self.ask.send((at, room)).ok()?;
        loop {
            match self.answers.recv_timeout(Duration::from_millis(100)) {
                Ok((room, n)) => {
                    if let Ok(n) = n {
                        to[..n].copy_from_slice(&room[..n]);
                    }
                    self.room = room;
                    return Some(n);
                }
                Err(RecvTimeoutError::Timeout) if !stop.cancelled() => {}
                Err(_) => return None,
            }
        }
    }
}
impl Readers {
    fn new(file: File, place: &Arc<Place>, stop: &StopToken, errors: &Arc<Mutex<HashMap<u64, u32>>>) -> Self {
        let size = file.size().unwrap_or(0);
        let idle = Mutex::new(Reader::new(file).into_iter().collect());
        Self { size, idle, place: place.clone(), stop: stop.clone(), errors: errors.clone() }
    }
    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<Reader>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Whether the file can be opened and read just now, whatever has gone wrong with one place.
    fn is_there(&self) -> bool {
        let (place, size) = (self.place.clone(), self.size);
        let look = move || {
            let file = File::open(&place.file)?;
            file.read_at(0, &mut [0; 512])?;
            file.size().map(|now| now == size)
        };
        aside(&self.stop, look).is_ok_and(|x: Result<bool>| x.unwrap_or(false))
    }
    /// What an error means: an answer, or that the file is gone.
    fn judge(&self, e: Error, place: u64) -> Error {
        /// Windows may only be about to notice that it's gone.
        const MOST: u32 = 5;
        if is_lost(&e) || !self.is_there() {
            return self.place.away.lost();
        }
        // a bad place on a disk stays one, however often somebody asks
        let mut errors = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        let so_often = errors.entry(place).or_default();
        *so_often += 1;
        if is_refusal(e.os_code) || *so_often > MOST { e } else { self.place.away.lost() }
    }
}
impl MadeUp for Readers {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let idle = self.idle().pop();
        let reader = idle.map_or_else(
            || {
                let place = self.place.clone();
                let file = aside(&self.stop, move || File::open(&place.file)).map_err(|_| self.place.away.lost())?;
                let file = file.map_err(|_| self.place.away.lost())?;
                Reader::new(file).map_err(|_| Error::from(Errc::OutOfMemory))
            },
            Ok,
        );
        let mut reader = reader?;
        let whole = self.size.saturating_sub(offset).min(to.len() as u64) as usize;
        match reader.read(offset, to, &self.stop) {
            Some(Ok(n)) if n == whole => {
                self.idle().push(reader);
                Ok(n)
            }
            // it has become shorter, and whoever opens it again sees that
            Some(Ok(_)) | None => Err(self.place.away.lost()),
            Some(Err(e)) => Err(self.judge(e, offset)),
        }
    }
    fn is_still(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
    use std::time::Instant;

    use furl_engine::archive::io::{BadDisk, pretend_bad, repair};

    use super::*;

    /// A link to a folder stands for a drive: without it, the drive is gone, also for whoever has the file open already. Nothing of Windows has to be taken away for that.
    struct Pretended {
        folder: PathBuf,
        file: PathBuf,
        data: Vec<u8>,
        stop: StopToken,
        is_trying: Arc<AtomicBool>,
    }
    impl Drop for Pretended {
        fn drop(&mut self) {
            repair(&self.file);
            _ = fs::remove_dir(&self.folder);
            _ = fs::remove_dir_all(self.folder.parent().unwrap());
        }
    }
    impl Pretended {
        fn new(name: &str, size: usize) -> Self {
            let folder = std::env::temp_dir().join(format!("furl-reach-{name}-{}", std::process::id())).join("drive");
            let file = folder.join("PC").join("Daily.furl");
            // each place says where it is
            let data: Vec<u8> = (0..size as u32 / 4).flat_map(|i| (i ^ 0x5A5A_1234).to_le_bytes()).collect();
            let it = Self { folder, file, data, stop: StopToken::new(), is_trying: Arc::default() };
            it.comes_back();
            fs::write(&it.file, &it.data).unwrap();
            it
        }
        fn open(&self, patience: Duration) -> Result<Lasting> {
            let (away, file, root) = (Away::Drive, self.file.clone(), self.folder.clone());
            let how = Persistence { patience, is_trying: self.is_trying.clone(), ..Persistence::new(&self.stop) };
            Place { away, file, root }.lasting(Vec::new(), how)
        }
        /// Every read says this, until it's back.
        fn goes(&self, code: u32) {
            pretend_bad(BadDisk { file: self.file.clone(), places: vec![0..u64::MAX], code, ..Default::default() });
            fs::remove_dir(&self.folder).unwrap();
        }
        fn comes_back(&self) {
            repair(&self.file);
            let really = self.away();
            fs::create_dir_all(really.join("PC")).unwrap();
            let link = std::process::Command::new("cmd.exe")
                .args(["/c", "mklink", "/J"])
                .args([&self.folder, &really])
                .output();
            assert!(link.unwrap().status.success());
        }
        /// Where the file really is.
        fn away(&self) -> PathBuf {
            self.folder.with_file_name("really")
        }
        fn waits(&self) -> bool {
            (0..400).any(|_| self.is_trying.load(Relaxed) || (std::thread::sleep(Duration::from_millis(5)), false).1)
        }
    }
    const CRC: u32 = 23;
    const LONG: Duration = Duration::from_secs(60);

    /// Whatever Windows says about it: the drive was pulled out, the network has failed, or only "a device error", which a bad place has as well.
    #[test]
    fn every_byte_comes_once() {
        let t = Pretended::new("bytes", 24 << 20);
        let there = t.open(LONG).unwrap();
        assert_eq!(there.size(), t.data.len() as u64);
        let (is_over, reads) = (AtomicBool::new(false), [const { AtomicU32::new(0) }; 4]);
        std::thread::scope(|scope| {
            let (t, there, is_over, reads) = (&t, &there, &is_over, &reads);
            let work: Vec<_> = (0..4)
                .map(|k: usize| {
                    scope.spawn(move || {
                        // pieces of all sizes, also larger than one request
                        let (mut at, mut rounds, mut size) = (k * 1000, 0, 40_000 + k);
                        while !is_over.load(Relaxed) || rounds < 2 {
                            let mut to = vec![1; size];
                            let n = there.read_at(at as u64, &mut to).unwrap();
                            assert_eq!(n, size.min(t.data.len() - at));
                            assert!(to[..n] == t.data[at..at + n], "{size} bytes at {at}");
                            reads[k].fetch_add(1, Relaxed);
                            (at, size) = (at + n, (size * 3 + 7) % 3_000_000 + 1);
                            if at == t.data.len() {
                                (at, rounds) = (0, rounds + 1);
                            }
                        }
                    })
                })
                .collect();
            // not connected, no such network name, an unexpected network error, the device does not work, a timeout
            for code in [1167, 64, 59, 1117, 121] {
                // all of them are at it again since the last time
                reads.iter().for_each(|x| x.store(0, Relaxed));
                let busy = || reads.iter().all(|x| x.load(Relaxed) > 2) && !t.is_trying.load(Relaxed);
                assert!((0..4000).any(|_| busy() || (std::thread::sleep(Duration::from_millis(5)), false).1), "{code}");
                t.goes(code);
                assert!(t.waits(), "{code}: people hear that it's gone");
                std::thread::sleep(Duration::from_millis(150));
                t.comes_back();
            }
            is_over.store(true, Relaxed);
            work.into_iter().for_each(|x| x.join().unwrap());
        });
        assert!(!t.is_trying.load(Relaxed));
    }
    /// It stays one, and nobody waits for it. Everything around it can still be read.
    #[test]
    fn a_bad_place() {
        let t = Pretended::new("bad", 4 << 20);
        let there = t.open(LONG).unwrap();
        let places = vec![1_000_000..1_000_512];
        pretend_bad(BadDisk { file: t.file.clone(), places, code: CRC, ..Default::default() });
        let (began, mut to) = (Instant::now(), vec![0; 4096]);
        for _ in 0..3 {
            let e = there.read_at(999_000, &mut to).unwrap_err();
            assert!(e.os_code == CRC && is_refusal(e.os_code), "{e:?}");
            assert_eq!(there.read_at(1_000_512, &mut to).unwrap(), 4096);
            assert!(to == t.data[1_000_512..][..4096]);
        }
        // three times the first answer, and nobody has opened the file again and again
        assert!(began.elapsed() < Duration::from_secs(5) && !t.is_trying.load(Relaxed), "{:?}", began.elapsed());
        let asked = repair(&t.file).unwrap().refused.len();
        assert_eq!(asked, 3, "a bad disk takes its time for every answer");
        // something else that Windows says again and again, although the file is there, is an answer as well
        let places = vec![1_000_000..1_000_512];
        pretend_bad(BadDisk { file: t.file.clone(), places, code: 5, ..Default::default() });
        assert_eq!(there.read_at(999_000, &mut to).unwrap_err().os_code, 5);
        assert!(began.elapsed() < Duration::from_secs(20), "{:?}", began.elapsed());
    }
    /// What is there afterwards isn't what somebody has chosen, or nothing is.
    #[test]
    fn another_one_comes_back() {
        for (name, after, says) in [
            ("other", Some(1), "has changed in the meantime"),
            ("shorter", Some(2), "has changed in the meantime"),
            ("deleted", None, "isn't there any more"),
        ] {
            let t = Pretended::new(name, 1 << 20);
            let there = t.open(LONG).unwrap();
            t.goes(1167);
            let file = t.away().join("PC").join("Daily.furl");
            match after {
                Some(1) => fs::write(&file, [&[7; 100][..], &t.data[100..]].concat()).unwrap(),
                Some(_) => fs::write(&file, &t.data[..t.data.len() - 1]).unwrap(),
                None => fs::remove_file(&file).unwrap(),
            }
            t.comes_back();
            let began = Instant::now();
            pretend_bad(BadDisk { file: t.file.clone(), later: None, away: 0..1, code: 1167, ..Default::default() });
            let e = there.read_at(500_000, &mut [0; 100]).unwrap_err();
            assert!(e.to_string().contains(says) && began.elapsed() < Duration::from_secs(10), "{name}: {e}");
        }
    }
    /// Windows can take a minute before it says that a network is gone.
    #[test]
    fn nobody_waits_for_windows() {
        let ((ask, _asked), (_say, answers)) = (channel(), channel());
        let mut reader = Reader { ask, answers, room: Vec::new() };
        let stop = StopToken::new();
        std::thread::scope(|scope| {
            let reads = scope.spawn(|| reader.read(0, &mut [0; 10], &stop).is_none());
            std::thread::sleep(Duration::from_millis(50));
            let began = Instant::now();
            stop.stop();
            assert!(reads.join().unwrap() && began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
        });
    }
    /// It doesn't come back, or nobody wants to wait any longer.
    #[test]
    fn it_stays_away() {
        let t = Pretended::new("away", 1 << 20);
        let there = t.open(Duration::from_millis(500)).unwrap();
        t.goes(1167);
        // the beginning is known already
        let e = there.read_at(50_000, &mut [0; 100]).unwrap_err();
        assert!(is_lost(&e) && e.detail.contains("isn't connected any more"), "{e:?}");
        t.comes_back();
        // whoever tries it again needs nothing else for that
        let there = t.open(LONG).unwrap();
        let mut to = vec![0; 5000];
        assert!(there.read_at(70_000, &mut to).unwrap() == 5000 && to == t.data[70_000..][..5000]);
        t.goes(64);
        std::thread::scope(|scope| {
            let reads = scope.spawn(|| there.read_at(50_000, &mut [0; 100]).unwrap_err().code);
            assert!(t.waits());
            let began = Instant::now();
            t.stop.stop();
            assert_eq!(reads.join().unwrap(), Errc::Cancelled);
            assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
        });
        t.comes_back();
    }
    /// The real names, for a file of this PC: nobody finds it by its letter afterwards.
    #[test]
    fn where_it_is() {
        let t = Pretended::new("where", 4096);
        let place = Place::of(&t.file).unwrap();
        assert!(place.root.to_string_lossy().starts_with(r"\\?\Volume{"), "{:?}", place.root);
        assert!(place.file.starts_with(&place.root) && fs::read(&place.file).unwrap() == t.data);
        let share = Place::of(Path::new(r"\\NAS\Backups\PC\Daily.furl")).unwrap();
        assert_eq!((place.away, away_of(&t.file), away_of(&place.file)), (Away::Drive, Away::Drive, Away::Drive));
        assert_eq!((share.away, away_of(&share.file)), (Away::Folder, Away::Folder));
        assert_eq!(away_of(Path::new(r"\\NAS\Backups\PC\Daily.furl")), Away::Folder);
        assert_eq!(share.root, Path::new(r"\\?\UNC\NAS\Backups\"));
        assert_eq!(share.file, Path::new(r"\\?\UNC\NAS\Backups\PC\Daily.furl"));
        // whoever closes it first doesn't take it away from the other one
        let how = || Persistence::new(&t.stop);
        let (one, two) = (Opened::lasting(&t.file, vec![], how()), Opened::lasting(&t.file, vec![], how()));
        let (one, two) = (one.unwrap(), two.unwrap());
        drop(one);
        assert!(File::open(&two.path).unwrap().is_made_up());
        drop(two);
        assert!(!File::open(&t.file).unwrap().is_made_up());
    }
}
