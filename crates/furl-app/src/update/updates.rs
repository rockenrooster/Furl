//! The real `Updates`.
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

use super::installer::{WITH_BACKUP, WITH_WINDOW, WITHOUT_WINDOW, is_installed_copy, start_installer};
use super::key::RELEASE_KEY;
use super::release::{INSTALLER, PROJECT, Release, Verdict, newest_release, release_with_installer};
use super::trust::Sha256;
use super::web::{Web, WindowsWeb};
use super::{Stage, UpdateStatus, Updates, Version};
use crate::core::worker::or_error;

/// Called whenever the status is another one, from any thread.
pub type Changed = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    status: UpdateStatus,
    /// The one that is offered.
    release: Option<Release>,
}
struct Shared {
    web: Box<dyn Web>,
    key: String,
    current: Version,
    folder: PathBuf,
    changed: Arc<Changed>,
    state: Mutex<State>,
    stop: AtomicBool,
    /// What the installer is told.
    how: &'static str,
    /// It's about adding Furl Backup, and not about a newer version.
    adds_backup: bool,
}
pub struct RealUpdates {
    shared: Arc<Shared>,
    worker: RefCell<Option<JoinHandle<()>>>,
}

impl Shared {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        (self.changed)();
    }
    fn fail(&self, why: impl Into<String>) {
        self.set(|s| {
            s.status.stage = Stage::Failed;
            s.status.message = why.into();
        });
    }
    fn installer(&self) -> PathBuf {
        self.folder.join(INSTALLER)
    }
    fn partial(&self) -> PathBuf {
        self.folder.join(format!("{INSTALLER}.download"))
    }

    fn look(&self) {
        let look = if self.adds_backup { release_with_installer } else { newest_release };
        let verdict = look(&*self.web, self.current, &self.key);
        self.set(|s| {
            let (stage, latest, message) = match &verdict {
                Verdict::Good(r) => (Stage::Available, r.version, String::new()),
                Verdict::NothingNewer => (Stage::Current, self.current, String::new()),
                Verdict::Doubtful(version, why) => (Stage::Failed, *version, why.clone()),
                Verdict::Unknown(why) => (Stage::Failed, Version::default(), why.clone()),
            };
            s.release = if let Verdict::Good(release) = verdict { Some(release) } else { None };
            let notes = s.release.as_ref().map_or_else(Vec::new, |r| r.notes.clone());
            s.status = UpdateStatus { stage, latest, notes, progress: 0.0, message };
        });
    }

    fn fetch(&self) {
        let Some(wanted) = self.state().release.clone() else { return };
        _ = fs::create_dir_all(&self.folder);
        let result = self.load(&wanted);
        if result.is_err() || self.stop.load(Relaxed) {
            _ = fs::remove_file(self.partial());
        }
        match result {
            _ if self.stop.load(Relaxed) => self.set(|s| s.status.stage = Stage::Available),
            Ok(()) => self.set(|s| {
                s.status.stage = Stage::Ready;
                s.status.progress = 1.0;
            }),
            Err(why) => self.fail(why),
        }
    }
    fn load(&self, wanted: &Release) -> Result<(), String> {
        const DISK: &str = "Couldn't save the download to disk.";
        const WRONG: &str = "Furl couldn't verify the downloaded update.";
        const CUT: &str = "The download was interrupted. Try again.";
        const IN_USE: &str = "An update is already in progress in another Furl window.";
        // of Windows: access denied, in use by somebody else
        let why = |e: std::io::Error| if matches!(e.raw_os_error(), Some(5 | 32)) { IN_USE } else { DISK };
        // nobody may take it away, least of all another window that clears up when it opens
        let mut how = fs::File::options();
        how.write(true).create(true).truncate(true).share_mode(FILE_SHARE_READ.0);
        let mut file = how.open(self.partial()).map_err(why)?;
        let (mut sha, mut got, mut shown) = (Sha256::new(), 0, 0);
        let (mut too_much, mut written) = (false, true);
        let answer = self.web.fetch(&wanted.url, &mut |data| {
            too_much = data.len() as u64 > wanted.size - got;
            if too_much || self.stop.load(Relaxed) {
                return false;
            }
            written = file.write_all(data).is_ok();
            sha.add(data);
            got += data.len() as u64;
            let percent = got * 100 / wanted.size;
            if percent != shown {
                shown = percent;
                self.set(|s| s.status.progress = got as f64 / wanted.size as f64);
            }
            written
        });
        written &= file.flush().is_ok();
        drop(file);
        if !written {
            return Err(DISK.into());
        }
        if let Some(trouble) = answer.trouble().filter(|_| !too_much) {
            return Err(trouble);
        }
        if got < wanted.size && !too_much {
            return Err(CUT.into()); // some servers just stop, and that is no error for Windows
        }
        if too_much || sha.finish() != wanted.sha256 {
            return Err(WRONG.into());
        }
        // only what has been checked gets the real name
        if self.stop.load(Relaxed) {
            Ok(())
        } else {
            fs::rename(self.partial(), self.installer()).map_err(|e| why(e).into())
        }
    }
}

/// Below the folder for updates.
const BACKUP: &str = "Furl Backup";
impl RealUpdates {
    /// Everything exchangeable, for tests.
    pub fn with(web: Box<dyn Web>, key: &str, current: Version, folder: PathBuf, changed: Changed) -> Self {
        Self::told(web, key, current, folder, Arc::new(changed), WITH_WINDOW, false)
    }
    /// The same to add Furl Backup to a Furl that is installed. Its installer lies elsewhere, so that the two are never in each other's way.
    pub fn for_backup(web: Box<dyn Web>, key: &str, current: Version, folder: PathBuf, changed: Arc<Changed>) -> Self {
        Self::told(web, key, current, folder, changed, WITH_BACKUP, true)
    }
    fn told(
        web: Box<dyn Web>, key: &str, current: Version, folder: PathBuf, changed: Arc<Changed>, how: &'static str,
        adds_backup: bool,
    ) -> Self {
        let (state, stop) = Default::default();
        let shared = Shared { web, key: key.into(), current, folder, changed, state, stop, how, adds_backup };
        // what an update has left behind; while its installer is still running that stays until the next time
        for old in [shared.installer(), shared.partial()] {
            _ = fs::remove_file(old);
        }
        Self { shared: Arc::new(shared), worker: RefCell::default() }
    }
    pub fn new(changed: Changed) -> Self {
        let web = WindowsWeb::new(format!("Furl/{}", furl_engine::VERSION));
        // %LOCALAPPDATA%\Furl\Updates
        let folder = crate::core::settings::local_folder().unwrap_or_default().join("Updates");
        // what adding Furl Backup has left behind, unless another window is at it
        _ = fs::remove_dir_all(folder.join(BACKUP));
        Self::with(Box::new(web), RELEASE_KEY, Version::current(), folder, changed)
    }
    /// For a service. `folder`: nobody but administrators may write there, as what comes there is started with all rights.
    pub fn of_service(folder: PathBuf) -> Self {
        let web = WindowsWeb::new(format!("Furl/{}", furl_engine::VERSION));
        let changed: Changed = Box::new(|| {});
        Self::told(Box::new(web), RELEASE_KEY, Version::current(), folder, Arc::new(changed), WITHOUT_WINDOW, false)
    }
    fn begin(&self, stage: Stage, may: impl Fn(&State) -> bool, work: fn(&Shared)) {
        let shared = &self.shared;
        {
            let mut state = shared.state();
            if !may(&state) {
                return;
            }
            state.status.stage = stage;
            state.status.progress = 0.0;
            state.status.message.clear();
        }
        (shared.changed)();
        // the one before has nothing more to do
        if let Some(before) = self.worker.take() {
            _ = before.join();
        }
        shared.stop.store(false, Relaxed);
        shared.web.resume();
        let mine = shared.clone();
        let work = move || {
            let done = or_error(|| {
                work(&mine);
                Ok(())
            });
            if let Err(e) = done {
                mine.fail(e.detail);
            }
        };
        let started = std::thread::Builder::new().name("furl updates".into()).spawn(work);
        match started {
            Ok(worker) => *self.worker.borrow_mut() = Some(worker),
            Err(_) => shared.fail(t!("There is not enough memory.")),
        }
    }
}
impl Updates for RealUpdates {
    fn status(&self) -> UpdateStatus {
        self.shared.state().status.clone()
    }
    fn check(&self) {
        let busy = |s: Stage| matches!(s, Stage::Checking | Stage::Downloading | Stage::Ready | Stage::Installing);
        self.begin(Stage::Checking, |s| !busy(s.status.stage), Shared::look);
    }
    fn download(&self) {
        // after a failure as well, if it was the download that failed
        let may = |s: &State| matches!(s.status.stage, Stage::Available | Stage::Failed) && s.release.is_some();
        self.begin(Stage::Downloading, may, Shared::fetch);
    }
    /// An answer that does not come must not keep anybody waiting.
    fn cancel(&self) {
        self.shared.stop.store(true, Relaxed);
        self.shared.web.stop();
    }
    fn install(&self) -> bool {
        let shared = &self.shared;
        let wanted = {
            let state = shared.state();
            state.release.clone().filter(|_| state.status.stage == Stage::Ready)
        };
        let Some(wanted) = wanted else { return false };
        let (mut process, checked) = match start_installer(&shared.installer(), wanted.size, &wanted.sha256, shared.how)
        {
            Ok(started) => started,
            Err(why) => {
                shared.fail(why);
                return false;
            }
        };
        shared.set(|s| {
            s.status.stage = Stage::Installing;
            s.status.message.clear();
        });
        // It closes this program when it gets that far. If it ends before that, somebody has said no to Windows.
        let shared = shared.clone();
        let watch = move || {
            _ = process.wait();
            drop(checked);
            shared.set(|s| {
                s.status.stage = Stage::Ready;
                s.status.message = match shared.adds_backup {
                    true => t!("Furl Backup wasn't installed."),
                    false => t!("The update was not installed."),
                }
                .into();
            });
        };
        _ = std::thread::Builder::new().name("furl waits for its installer".into()).spawn(watch);
        true
    }
    fn installed(&self) -> bool {
        is_installed_copy()
    }
    fn page(&self) -> String {
        format!("{PROJECT}/releases/latest")
    }
    fn with_backup(&self) -> Option<Rc<dyn Updates>> {
        let shared = &self.shared;
        let web = Box::new(WindowsWeb::new(format!("Furl/{}", furl_engine::VERSION)));
        let (folder, changed) = (shared.folder.join(BACKUP), shared.changed.clone());
        Some(Rc::new(Self::for_backup(web, &shared.key, shared.current, folder, changed)))
    }
}
impl Drop for RealUpdates {
    fn drop(&mut self) {
        self.cancel();
    }
}
