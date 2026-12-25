//! The real `Updates`.
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

use super::installer::{is_installed_copy, start_installer};
use super::key::RELEASE_KEY;
use super::release::{INSTALLER, PROJECT, Release, Verdict, newest_release};
use super::trust::Sha256;
use super::web::{Web, WindowsWeb};
use super::{Stage, UpdateStatus, Updates, Version};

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
    folder: Option<PathBuf>,
    changed: Changed,
    state: Mutex<State>,
    stop: AtomicBool,
    /// Retains `(Child, File)` if the watcher thread cannot be spawned so the installer file stays locked.
    pending_installer: Mutex<Option<Arc<Mutex<Option<(std::process::Child, fs::File)>>>>>,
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
    fn installer(&self) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(INSTALLER))
    }
    fn partial(&self) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(format!("{INSTALLER}.download")))
    }

    fn look(&self) {
        let verdict = newest_release(&*self.web, self.current, &self.key);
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
        let (Some(folder), Some(partial)) = (&self.folder, self.partial()) else {
            return self.fail("The update folder could not be found.");
        };
        _ = fs::create_dir_all(folder);
        let result = self.load(&wanted);
        if result.is_err() || self.stop.load(Relaxed) {
            _ = fs::remove_file(partial);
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
        const DISK: &str = "The download could not be written to the disk.";
        const WRONG: &str = "The download is not what it should be.";
        let (Some(partial), Some(installer)) = (self.partial(), self.installer()) else {
            return Err("The update folder could not be found.".into());
        };
        // nobody may take it away, least of all another window that clears up when it opens
        let mut how = fs::File::options();
        how.write(true).create(true).truncate(true).share_mode(FILE_SHARE_READ.0);
        let mut file = how.open(&partial).map_err(|_| "There is no room for the download.")?;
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
        if too_much || got != wanted.size || sha.finish() != wanted.sha256 {
            return Err(WRONG.into());
        }
        // only what has been checked gets the real name
        if self.stop.load(Relaxed) {
            Ok(())
        } else {
            fs::rename(&partial, &installer).map_err(|_| DISK.into())
        }
    }
}

impl RealUpdates {
    /// Everything exchangeable, for tests.
    pub fn with(web: Box<dyn Web>, key: &str, current: Version, folder: PathBuf, changed: Changed) -> Self {
        let folder = (!folder.as_os_str().is_empty()).then_some(folder);
        Self::with_folder(web, key, current, folder, changed)
    }
    fn with_folder(web: Box<dyn Web>, key: &str, current: Version, folder: Option<PathBuf>, changed: Changed) -> Self {
        let (state, stop, pending_installer) = Default::default();
        let shared = Shared { web, key: key.into(), current, folder, changed, state, stop, pending_installer };
        // what an update has left behind; while its installer is still running that stays until the next time
        for old in [shared.installer(), shared.partial()].into_iter().flatten() {
            _ = fs::remove_file(old);
        }
        Self { shared: Arc::new(shared), worker: RefCell::default() }
    }
    pub fn new(changed: Changed) -> Self {
        let web = WindowsWeb::new(format!("Furl/{}", furl_engine::VERSION));
        // %LOCALAPPDATA%\Furl\Updates
        let folder = crate::core::settings::local_folder().map(|p| p.join("Updates"));
        Self::with_folder(Box::new(web), RELEASE_KEY, Version::current(), folder, changed)
    }
    fn begin(&self, stage: Stage, may: impl Fn(&State) -> bool, work: fn(&Shared)) {
        let shared = &self.shared;
        if shared.folder.is_none() {
            return shared.fail("The update folder could not be found.");
        }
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
        let started = std::thread::Builder::new().name("furl updates".into()).spawn(move || work(&mine));
        match started {
            Ok(worker) => *self.worker.borrow_mut() = Some(worker),
            Err(_) => shared.fail("There is not enough memory."),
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
        let Some(installer) = shared.installer() else {
            shared.fail("The update folder could not be found.");
            return false;
        };
        let wanted = {
            let mut state = shared.state();
            if state.status.stage != Stage::Ready {
                return false;
            }
            let Some(wanted) = state.release.clone() else { return false };
            state.status.stage = Stage::Installing;
            state.status.message.clear();
            wanted
        };
        (shared.changed)();
        let (process, checked) = match start_installer(&installer, wanted.size, &wanted.sha256) {
            Ok(started) => started,
            Err(why) => {
                shared.fail(why);
                return false;
            }
        };
        let holder = Arc::new(Mutex::new(Some((process, checked))));
        // It closes this program when it gets that far. If it ends before that, somebody has said no to Windows.
        let shared_watch = shared.clone();
        let watch_holder = holder.clone();
        let watch = move || {
            let pair = watch_holder.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((mut process, checked)) = pair {
                _ = process.wait();
                drop(checked);
            }
            shared_watch.set(|s| {
                s.status.stage = Stage::Ready;
                s.status.message = "The update was not installed.".into();
            });
        };
        if std::thread::Builder::new().name("furl waits for its installer".into()).spawn(watch).is_err() {
            *shared.pending_installer.lock().unwrap_or_else(|e| e.into_inner()) = Some(holder);
        }
        true
    }
    fn installed(&self) -> bool {
        is_installed_copy()
    }
    fn page(&self) -> String {
        format!("{PROJECT}/releases/latest")
    }
}
impl Drop for RealUpdates {
    fn drop(&mut self) {
        self.cancel();
    }
}
