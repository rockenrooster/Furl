//! The window of the USB stick on a PC that isn't there: for pictures, the self-test, and to look at it.
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use furl_app::dev::stage::{Setup, StageOf};
use furl_app::shell::window::Program as _;
use furl_app::ui::host::Host;
use furl_engine::{
    DriveInfo, DriveLeft, Errc, Error, Phase, Progress, ProgressFn, RestoreInfo, RestoredPartition, StopToken,
};

use super::pretended::at;
use super::rescue::{RescueApp, Step};
use crate::rescue::{Ask, Away, Backup, Disk, Failure, Found, Helper, Plan, Saved, Wish};

const GB: u64 = 1_000_000_000;

pub struct PretendedPc {
    pub found: Mutex<Found>,
    pub drives: Mutex<Vec<DriveInfo>>,
    pub disks: Mutex<Vec<Disk>>,
    /// What is gone just now.
    pub is_lost: Mutex<Option<Away>>,
    /// Of the window before this one.
    pub error: Mutex<Option<String>>,
    /// What lies on a drive besides, and why that may not be all.
    pub on_it: Mutex<Vec<(PathBuf, Vec<String>, Option<String>)>>,
    /// Why the restore doesn't work, before or after somebody has agreed.
    pub refuses: Mutex<Option<String>>,
    pub fails: Mutex<Option<Failure>>,
    /// It stops there and waits, in thousandths of all of it.
    pub stops_at: AtomicU64,
    /// So often has somebody said yes.
    pub agreed: AtomicU32,
    pub restarts: AtomicU32,
    /// Working out what would be on this drive takes as long as `waits` is true.
    pub slow: Mutex<Option<PathBuf>>,
    pub waits: std::sync::atomic::AtomicBool,
    /// Nobody answers as long as this is true: a server, a shared folder, a locked drive.
    pub sleeps: std::sync::atomic::AtomicBool,
    /// As long as this is true, nobody hears which disks are in a version, or which drives there are.
    pub lists_wait: std::sync::atomic::AtomicBool,
    /// Why Windows doesn't say which drives there are.
    pub no_drives: Mutex<Option<String>>,
    /// Looking through the drives takes until somebody stops it.
    pub looks_for_long: std::sync::atomic::AtomicBool,
    /// What is really restored, in the order in which somebody has agreed.
    pub wished: Mutex<Vec<Wish>>,
    /// A mistake in the program itself, after somebody has agreed.
    pub breaks: std::sync::atomic::AtomicBool,
    /// So many restores are going on.
    pub at_work: AtomicU32,
}
pub fn backup(pc: &str, name: &str, place: &str, versions: &[u64]) -> Backup {
    let all = versions.iter().enumerate();
    Backup {
        archive: PathBuf::from(format!(r"{place}\{pc}\{name}.furl")),
        pc: pc.into(),
        name: name.into(),
        versions: all
            .map(|(i, at)| Saved { number: (versions.len() - i) as u32, created: *at, is_unusual: false })
            .collect(),
        flaw: String::new(),
        place: place.into(),
    }
}
fn drive(number: u32, model: &str, size: u64, volumes: &[(&str, &str)], refused: Option<&str>) -> DriveInfo {
    DriveInfo {
        path: format!(r"\\.\PhysicalDrive{number}").into(),
        model: model.into(),
        size,
        sector: 512,
        serial: format!("S6B1NX0W90{number}41"),
        is_usb: false,
        volumes: volumes.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        is_blank: volumes.is_empty(),
        refused: refused.map(Into::into),
    }
}
impl PretendedPc {
    pub fn new() -> Self {
        let days: Vec<u64> = (0..23).map(|day| at(day, 21, 4)).collect();
        Self {
            found: Mutex::new(Found {
                backups: vec![
                    backup("Desktop", "Whole PC", "E: (Backups)", &days),
                    backup("Laptop", "Whole PC", "E: (Backups)", &days[3..9]),
                ],
                ..Default::default()
            }),
            drives: Mutex::new(vec![
                drive(0, "Samsung SSD 990 PRO 1TB", 1000 * GB, &[], None),
                drive(1, "WDC WD40EFRX", 4000 * GB, &[("E:\\", "Backups")], Some("The backup is on this drive.")),
                drive(2, "Crucial CT500MX500SSD1", 500 * GB, &[("D:\\", "Photos"), ("F:\\", ""), ("", "")], None),
            ]),
            disks: Mutex::new(vec![Disk { file: "C.vhdx".into(), name: "C".into() }]),
            is_lost: Mutex::default(),
            error: Mutex::default(),
            on_it: Mutex::default(),
            refuses: Mutex::default(),
            fails: Mutex::default(),
            stops_at: AtomicU64::new(1000),
            agreed: AtomicU32::default(),
            restarts: AtomicU32::default(),
            slow: Mutex::default(),
            waits: Default::default(),
            sleeps: Default::default(),
            lists_wait: Default::default(),
            no_drives: Mutex::default(),
            looks_for_long: Default::default(),
            wished: Mutex::default(),
            at_work: AtomicU32::default(),
            breaks: Default::default(),
        }
    }
    fn sleep(&self, stop: &StopToken) {
        while self.sleeps.load(Relaxed) && !stop.cancelled() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn wait_with_lists(&self) {
        while self.lists_wait.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn plan(&self, wish: &Wish) -> RestoreInfo {
        let drive = self.drives.lock().unwrap().iter().find(|d| d.path == wish.drive).cloned();
        let size = drive.as_ref().map_or(0, |d| d.size);
        let part = |number, name: &str, before: u64, size: u64| RestoredPartition {
            number,
            name: name.into(),
            size_before: before,
            size,
            ..Default::default()
        };
        RestoreInfo {
            size_before: 2000 * GB,
            size,
            partitions: vec![
                part(1, "EFI system partition", GB / 10, GB / 10),
                part(3, "Windows", 1998 * GB, size - 2 * GB),
                part(4, "Windows recovery", GB, GB),
            ],
            drive,
            ..Default::default()
        }
    }
}
impl Helper for PretendedPc {
    fn is_trying_again(&self) -> Option<Away> {
        *self.is_lost.lock().unwrap()
    }
    fn what_happened(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
    fn on_drives(&self, stop: &StopToken) -> Found {
        // as `rescue::look_in` does it: whoever stops it gets what was found until then
        while self.looks_for_long.load(Relaxed) {
            if stop.stopped() {
                return Found::default();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        self.found.lock().unwrap().clone()
    }
    fn unlock(&self, _: &str, secret: &str) -> Result<(), String> {
        self.sleep(&StopToken::new());
        if secret != "right" {
            return Err("The password or the recovery key isn't right.".into());
        }
        let mut found = self.found.lock().unwrap();
        found.locked.clear();
        found.backups.push(backup("Desktop", "Whole PC", "K: (Safe)", &[at(2, 21, 0)]));
        Ok(())
    }
    fn servers(&self) -> Vec<(String, String)> {
        vec![("Attic".into(), "192.168.1.20:47820".into())]
    }
    fn in_folder(&self, folder: &str, _: &str, password: &str) -> Result<Found, String> {
        self.sleep(&StopToken::new());
        if password == "wrong" {
            return Err("NAS doesn't know this name, or the password is wrong.".into());
        }
        Ok(Found { backups: vec![backup("Desktop", "Whole PC", folder, &[at(1, 21, 0)])], ..Default::default() })
    }
    fn on_server(&self, address: &str, code: &str, unknown: &dyn Fn(), stop: &StopToken) -> Result<Found, String> {
        if address == "Atic" {
            unknown();
        }
        self.sleep(stop);
        if code != "R4WN-8TCH" {
            return Err("This isn't the code that the backup server shows.".into());
        }
        Ok(Found { backups: vec![backup("", "Whole PC", "Attic", &[at(0, 0, 4), at(1, 0, 4)])], ..Default::default() })
    }
    fn disks(&self, _: &Path, _: u32) -> Result<Vec<Disk>, String> {
        let all = self.disks.lock().unwrap().clone();
        self.wait_with_lists();
        Ok(all)
    }
    fn drives(&self, _: &Path) -> Result<Vec<DriveInfo>, String> {
        let all = self.no_drives.lock().unwrap().clone().map_or_else(|| Ok(self.drives.lock().unwrap().clone()), Err);
        self.wait_with_lists();
        all
    }
    fn restore(
        &self, wish: &Wish, ask: Ask<'_>, progress: ProgressFn<'_>, stop: &StopToken,
    ) -> Result<RestoreInfo, Failure> {
        if let Some(why) = self.refuses.lock().unwrap().clone() {
            return Err(why[..].into());
        }
        let is_slow = self.slow.lock().unwrap().as_ref() == Some(&wish.drive);
        while is_slow && self.waits.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
        let plan = self.plan(wish);
        let on_it = self.on_it.lock().unwrap().iter().find(|x| x.0 == wish.drive).cloned();
        let (_, backups, unsure) = on_it.unwrap_or_default();
        if !ask(&Plan { info: plan.clone(), backups, unsure }) {
            return Err("Cancelled.".into());
        }
        self.agreed.fetch_add(1, Relaxed);
        self.wished.lock().unwrap().push(wish.clone());
        self.at_work.fetch_add(1, Relaxed);
        struct Done<'a>(&'a AtomicU32);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Relaxed);
            }
        }
        let _done = Done(&self.at_work);
        let total = 84 * GB;
        for n in 0..1000 {
            while n >= self.stops_at.load(Relaxed) && !stop.stopped() {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(n < 500 || !self.breaks.load(Relaxed), "a mistake on purpose");
            let (phase, done) = match n {
                0..400 => (Phase::Checking, n * total / 400),
                400..900 => (Phase::Extracting, (n - 400) * total / 500),
                _ => (Phase::Testing, (n - 900) * total / 100),
            };
            if stop.stopped() {
                let left = if n < 400 { DriveLeft::Untouched } else { DriveLeft::Unfinished };
                return Err(Error::new(Errc::Cancelled, left.says(), &wish.drive).into());
            }
            progress(&Progress { phase, bytes_done: done, bytes_total: total, ..Default::default() });
            std::thread::sleep(Duration::from_micros(200));
        }
        self.fails.lock().unwrap().clone().map_or(Ok(plan), Err)
    }
    fn restart(&self) {
        self.restarts.fetch_add(1, Relaxed);
    }
}

pub type Stage = StageOf<RescueApp, Arc<PretendedPc>>;
pub fn stage(setup: Setup) -> Option<Stage> {
    let s = Stage::with(setup, |host, text| {
        let (weak, pc): (Weak<dyn Host>, _) = (Rc::downgrade(host) as _, Arc::new(PretendedPc::new()));
        let app = RescueApp::new(&weak, text.clone(), &setup.settings(), pc.clone());
        app.use_theme(setup.theme());
        (app, pc)
    })?;
    settle(&s);
    Some(s)
}
fn settle(s: &Stage) {
    s.wait_for(|| s.app.is_idle());
    s.advance(0.5);
}
/// Once more from the beginning, after something has changed on this PC.
fn anew(s: &Stage) {
    s.app.look_again();
    settle(s);
}
fn next(s: &Stage, step: Step) {
    s.click("next");
    s.wait_for(|| s.app.step() == step);
    s.advance(0.5);
}
fn to_the_plan(s: &Stage) {
    next(s, Step::Drive);
    // the one with something on it: that is the case that counts
    s.app.choose_drive(2);
    s.advance(0.3);
    next(s, Step::Confirm);
}
fn to_the_work(s: &Stage, stops_at: u64) {
    s.more.stops_at.store(stops_at, Relaxed);
    to_the_plan(s);
    next(s, Step::Working);
    std::thread::sleep(Duration::from_millis(600));
    s.advance(0.6);
    s.advance(0.6);
}
pub const SCENES: &[(&str, fn(&Stage))] = &[
    ("1-backup", |s| s.advance(0.5)),
    ("1-again", |s| {
        let what = "Furl Backup ended unexpectedly (error C0000005). If a restore was running, the drive that you restored to is incomplete, and the PC won't start from it. Your backup is unharmed. You can start again below.";
        *s.more.error.lock().unwrap() = Some(what.into());
        anew(s);
    }),
    ("1-none", |s| {
        *s.more.found.lock().unwrap() = Found::default();
        anew(s);
    }),
    ("1-trouble", |s| {
        {
            let mut found = s.more.found.lock().unwrap();
            found.backups[0].flaw = "The newest version can't be read. What you see is the one before it.".into();
            found.unreadable.push((r"E:\Backups\Old PC\Whole PC.furl".into(), crate::rescue::STICK_TOO_OLD.into()));
            let disk = |name: &str| Disk { file: format!("{name}.vhdx"), name: name.into() };
            *s.more.disks.lock().unwrap() = vec![disk("C"), disk("D")];
        }
        anew(s);
    }),
    ("1-not-all", |s| {
        s.more.found.lock().unwrap().not_all.push("G: (Photos of the whole family)".into());
        anew(s);
    }),
    ("1-locked", |s| {
        *s.more.found.lock().unwrap() = Found { locked: vec!["K:".into()], ..Default::default() };
        anew(s);
    }),
    ("1-unlock", |s| {
        s.more.found.lock().unwrap().locked.push("K:".into());
        anew(s);
        s.click("locked");
        s.advance(0.5);
    }),
    ("1-folder", |s| {
        s.click("in-folder");
        s.advance(0.5);
    }),
    ("1-folder-wrong", |s| {
        s.click("in-folder");
        s.advance(0.3);
        for (tag, text) in [("folder", r"\\NAS\Backups"), ("user", "Mara"), ("password", "wrong")] {
            s.app.ui().find(tag).inspect(|w| w.set_value(text));
        }
        s.click("look");
        std::thread::sleep(Duration::from_millis(200));
        s.advance(0.5);
    }),
    ("1-server", |s| {
        s.click("on-server");
        std::thread::sleep(Duration::from_millis(200));
        s.advance(0.5);
    }),
    ("1-encrypted", |s| {
        s.more.found.lock().unwrap().backups[0].versions[0].is_unusual = true;
        anew(s);
    }),
    ("1-encrypted-menu", |s| {
        s.more.found.lock().unwrap().backups[0].versions[0].is_unusual = true;
        anew(s);
        s.click("version");
        s.advance(0.5);
    }),
    ("close", |s| {
        s.app.may_close();
        s.advance(0.5);
    }),
    ("2-drive", |s| next(s, Step::Drive)),
    ("2-refused", |s| {
        {
            let why = "Furl can't tell whether the image is on this drive. Delete the partitions on the drive first, or copy the image to an ordinary drive.";
            let mut all = s.more.drives.lock().unwrap();
            all[0].refused = Some("This is a dynamic disk, which can belong together with other drives.".into());
            all[2].refused = Some(why.into());
        }
        next(s, Step::Drive);
    }),
    ("2-twins", |s| {
        {
            let mut all = s.more.drives.lock().unwrap();
            let twin =
                DriveInfo { serial: "S6B1NX0W90777".into(), volumes: Vec::new(), is_blank: true, ..all[2].clone() };
            all.push(twin);
            all[0].is_usb = true;
        }
        next(s, Step::Drive);
    }),
    ("2-too-small", |s| {
        *s.more.refuses.lock().unwrap() = Some("This image needs a drive with at least 612 GB.".into());
        next(s, Step::Drive);
        s.app.ui().find("drive").inspect(|w| w.click());
        s.advance(0.3);
        s.click("next");
        std::thread::sleep(Duration::from_millis(200));
        s.advance(0.5);
    }),
    ("3-confirm", to_the_plan),
    ("4-checking", |s| to_the_work(s, 150)),
    ("4-writing", |s| to_the_work(s, 620)),
    ("4-lost", |s| {
        *s.more.is_lost.lock().unwrap() = Some(Away::Server);
        to_the_work(s, 620);
    }),
    ("4-stop", |s| {
        to_the_work(s, 620);
        s.click("next");
        s.advance(0.5);
    }),
    ("5-done", |s| {
        to_the_plan(s);
        next(s, Step::Working);
        s.wait_for(|| s.app.step() == Step::Done);
        s.advance(0.5);
    }),
    ("5-failed", |s| {
        *s.more.fails.lock().unwrap() = Some(Failure {
            why: "\"Whole PC.furl\" is damaged. Nothing on this drive has changed.".into(),
            is_damaged: true,
            is_untouched: true,
        });
        to_the_plan(s);
        next(s, Step::Working);
        s.wait_for(|| s.app.step() == Step::Failed);
        s.advance(0.5);
    }),
];
