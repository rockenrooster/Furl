//! New versions of Furl that do not exist: for tests, pictures and the feature `mock`. Asks nobody, downloads and starts
//! nothing.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use furl_engine::StopToken;

use crate::update::updates::Changed;
use crate::update::{Stage, UpdateStatus, Updates, Version, VersionNotes};

struct Shared {
    status: Mutex<UpdateStatus>,
    changed: Arc<Changed>,
}
impl Shared {
    fn tell(&self, status: UpdateStatus) {
        *self.status.lock().unwrap() = status;
        (self.changed)();
    }
    fn stage(&self, stage: Stage, progress: f64, message: &str) {
        let before = self.status.lock().unwrap().clone();
        self.tell(UpdateStatus { stage, progress, message: message.into(), ..before });
    }
}
pub struct PretendUpdates {
    shared: Arc<Shared>,
    // how often somebody asked for it
    pub checks: Cell<u32>,
    pub downloads: Cell<u32>,
    pub cancels: Cell<u32>,
    pub installs: Cell<u32>,
    /// What `installed()` says.
    pub from_installer: Cell<bool>,
    /// Whether `install()` works.
    pub starts: Cell<bool>,
    /// `download()` and `cancel()` do nothing.
    pub deaf: Cell<bool>,
    /// Goes from stage to stage by itself, with the pauses of a real one.
    by_itself: bool,
    stop: RefCell<StopToken>,
    /// The one for Furl Backup, as soon as somebody has asked for it.
    pub for_backup: RefCell<Option<Rc<Self>>>,
}
impl PretendUpdates {
    pub fn new(changed: Changed, by_itself: bool) -> Rc<Self> {
        Self::telling(Arc::new(changed), by_itself)
    }
    fn telling(changed: Arc<Changed>, by_itself: bool) -> Rc<Self> {
        Rc::new(Self {
            for_backup: RefCell::default(),
            shared: Arc::new(Shared { status: Mutex::default(), changed }),
            checks: Cell::default(),
            downloads: Cell::default(),
            cancels: Cell::default(),
            installs: Cell::default(),
            from_installer: Cell::new(true),
            starts: Cell::new(true),
            deaf: Cell::default(),
            by_itself,
            stop: RefCell::default(),
        })
    }
    /// The next version, and what is new in it.
    pub fn news() -> UpdateStatus {
        let latest = Version::parse("9.1.0").unwrap();
        let items = [
            "Large 7z archives open in half the time.",
            "Files can be renamed inside an archive.",
            "The list of files remembers its columns for each kind of archive, and long names show their end as well.",
        ];
        let notes = vec![VersionNotes { version: latest, items: items.map(String::from).into() }];
        UpdateStatus { stage: Stage::Available, latest, notes, ..Default::default() }
    }
    /// This is how things are from now on.
    pub fn tell(&self, status: UpdateStatus) {
        self.shared.tell(status);
    }
    /// Version and notes stay.
    pub fn stage(&self, stage: Stage, progress: f64, message: &str) {
        self.shared.stage(stage, progress, message);
    }
    fn go(&self, what: impl FnOnce(&Shared, &dyn Fn(u64) -> bool) + Send + 'static) {
        self.stop.borrow().stop();
        let (stop, shared) = (StopToken::new(), self.shared.clone());
        *self.stop.borrow_mut() = stop.clone();
        // False when there is no need to go on.
        let rest = move |ms| {
            std::thread::sleep(Duration::from_millis(ms));
            !stop.stopped()
        };
        std::thread::spawn(move || what(&shared, &rest));
    }
}
fn count(what: &Cell<u32>) {
    what.set(what.get() + 1);
}
impl Updates for PretendUpdates {
    fn status(&self) -> UpdateStatus {
        self.shared.status.lock().unwrap().clone()
    }
    fn check(&self) {
        count(&self.checks);
        self.stage(Stage::Checking, 0.0, "");
        if self.by_itself {
            self.go(|shared, rest| {
                if rest(1200) {
                    shared.tell(Self::news());
                }
            });
        }
    }
    fn download(&self) {
        count(&self.downloads);
        if !self.deaf.get() {
            self.stage(Stage::Downloading, 0.0, "");
        }
        if self.by_itself {
            self.go(|shared, rest| {
                for i in 1..=60 {
                    if !rest(60) {
                        return;
                    }
                    shared.stage(Stage::Downloading, f64::from(i) / 60.0, "");
                }
                shared.stage(Stage::Ready, 1.0, "");
            });
        }
    }
    fn cancel(&self) {
        count(&self.cancels);
        self.stop.borrow().stop();
        if !self.deaf.get() && self.status().stage == Stage::Downloading {
            self.stage(Stage::Available, 0.0, "");
        }
    }
    fn install(&self) -> bool {
        count(&self.installs);
        if !self.starts.get() {
            self.stage(Stage::Failed, 0.0, "Windows did not start the installer. Try again.");
            return false;
        }
        self.stage(Stage::Installing, 1.0, "");
        if self.by_itself {
            self.go(|shared, rest| {
                if rest(4000) {
                    shared.stage(Stage::Ready, 1.0, "The update was not installed.");
                }
            });
        }
        true
    }
    fn installed(&self) -> bool {
        self.from_installer.get()
    }
    fn page(&self) -> String {
        "https://example.com/furl".into()
    }
    fn with_backup(&self) -> Option<Rc<dyn Updates>> {
        let new = Self::telling(self.shared.changed.clone(), self.by_itself);
        *self.for_backup.borrow_mut() = Some(new.clone());
        Some(new)
    }
}
