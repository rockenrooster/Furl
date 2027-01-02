//! The window of the USB stick, on a PC that is not there.
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use furl_app::base::geom::size;
use furl_app::base::words::Language;
use furl_app::dev::drive::Drive;
use furl_app::dev::selftest::Report;
use furl_app::dev::stage::Setup;
use furl_app::shell::window::{Options, Program, SW_SHOWNOACTIVATE};
use furl_app::ui::text_field::TextField;
use furl_app::ui::widget::{WidgetExt, key};
use furl_engine::DriveInfo;

use crate::rescue::{Away, Disk, Failure, Found};
use crate::window::create_rescue;
use crate::window::rescue::{RescueApp, Step};
use crate::window::rescue_dev::{PretendedPc, SCENES, stage};

struct Test<'a> {
    drive: Drive<'a, RescueApp>,
    pc: Arc<PretendedPc>,
}
impl<'a> Deref for Test<'a> {
    type Target = Drive<'a, RescueApp>;
    fn deref(&self) -> &Self::Target {
        &self.drive
    }
}
impl<'a> Test<'a> {
    fn new(r: &'a Report, name: &str, change: impl FnOnce(&PretendedPc)) -> Self {
        r.section(name);
        let pc = Arc::new(PretendedPc::new());
        change(&pc);
        let window = create_rescue(Options { test: true, ..Default::default() }, pc.clone()).expect("a window");
        let t = Self { drive: Drive::new(r, window), pc };
        t.window().show(SW_SHOWNOACTIVATE);
        t.until(10.0, || t.app().is_idle());
        t.pause(0.3);
        t
    }
    fn says(&self, text: &str) -> bool {
        self.everything().iter().any(|x| x.name.contains(text))
    }
    /// "Title|text" of the dialog that is open.
    fn dialog(&self) -> String {
        self.app().ui().top().map_or(String::new(), |d| format!("{}|{}", d.label(), d.value()))
    }
    fn go(&self, tag: &str, to: Step) -> bool {
        self.click(tag);
        let there = self.until(10.0, || self.app().step() == to);
        self.pause(0.3);
        there
    }
    fn fill(&self, tag: &str, text: &str) {
        self.click(tag);
        self.find(tag).as_a::<TextField>().expect("a field").select_all();
        self.type_in(text);
    }
    fn to_the_plan(&self) {
        self.go("next", Step::Drive);
        self.app().choose_drive(2);
        self.pause(0.1);
        self.go("next", Step::Confirm);
    }
    fn agreed(&self) -> u32 {
        self.pc.agreed.load(Relaxed)
    }
}

pub fn pages(r: &Report) {
    let t = Test::new(r, "The USB stick", |pc| {
        pc.found.lock().unwrap().backups[0].versions[0].is_unusual = true;
    });
    r.check(t.says("Desktop (Whole PC)") && t.says("Laptop (Whole PC)"), "shows the backups on the drives");
    r.check(t.says("If your files were encrypted by ransomware"), "warns of a newest version that is unusual");
    t.click("version");
    t.pause(0.2);
    let menu = t.app().ui().top().expect("the versions");
    let marked = menu.items().filter(|&i| menu.item(i).name.contains("a lot of new data")).count();
    r.check(menu.items().len() == 23 && marked == 1, "and marks it among all versions");
    menu.invoke_item(1);
    t.until(5.0, || t.app().is_idle());
    t.pause(0.3);
    r.check(!t.says("ransomware") && t.says("Yesterday at"), "an older one can be chosen, and needs no warning");

    t.go("next", Step::Drive);
    r.check(!t.find("next").enabled(), "of several drives, none is chosen already");
    r.check(t.says("The backup is on this drive."), "the one with the backup can't be chosen");
    t.app().choose_drive(2);
    t.pause(0.1);
    t.go("next", Step::Confirm);
    r.check(
        t.says("D: (Photos), F:, 1 partition without a name") && t.says("serial number ends with 0241"),
        "says what will be deleted, and on which drive",
    );
    r.check(t.says("After that, Furl restores Desktop (Whole PC) from yesterday at"), "and what comes onto it");
    t.key(key::ENTER);
    t.pause(0.2);
    r.check(t.app().step() == Step::Confirm && t.agreed() == 0, "Enter alone deletes nothing");
    t.go("back-button", Step::Drive);
    t.pause(0.2);
    r.check(t.agreed() == 0 && t.app().step() == Step::Drive, "going back is a no");

    t.pc.stops_at.store(500, Relaxed);
    t.go("next", Step::Confirm);
    t.go("next", Step::Working);
    let writes = t.until(10.0, || t.says("Step 2 of 3: Writing to the drive"));
    r.check(t.agreed() == 1 && writes && t.says("Don't turn off the PC."), "a yes starts it");
    for (what, says) in [
        (Away::Server, "The connection to the backup server is gone."),
        (Away::Folder, "The connection to the shared folder is gone."),
        (Away::Drive, "The drive with the backup is gone. Connect it again"),
    ] {
        *t.pc.is_lost.lock().unwrap() = Some(what);
        r.check(t.until(5.0, || t.says(says)), format!("says what is gone: {what:?}"));
    }
    *t.pc.is_lost.lock().unwrap() = None;
    r.check(t.until(5.0, || t.says("Don't turn off the PC.")), "until it is there again");
    t.click("next");
    t.pause(0.2);
    r.check(t.dialog().contains("The old contents of the drive are gone already"), "stopping says what that means");
    t.click("cancel");
    t.pc.stops_at.store(1000, Relaxed);
    r.check(t.until(20.0, || t.app().step() == Step::Done), "and it goes on to the end");
    t.pause(0.3);
    t.click("next");
    t.pause(0.1);
    r.check(t.pc.restarts.load(Relaxed) == 1, "then the PC restarts");
}

/// There may be no driver for a touchpad.
pub fn keyboard(r: &Report) {
    let t = Test::new(r, "The USB stick without a mouse", |pc| pc.drives.lock().unwrap().truncate(1));
    let press = |vk: u16, to: Step| {
        t.key(vk);
        let there = t.until(10.0, || t.app().step() == to);
        t.pause(0.3);
        there
    };
    r.check(press(key::ENTER, Step::Drive), "Enter goes on");
    r.check(press(key::ESCAPE, Step::Backup), "Escape goes back");
    press(key::ENTER, Step::Drive);
    r.check(press(key::ENTER, Step::Confirm), "with the only drive");
    press(key::ENTER, Step::Confirm);
    r.check(t.agreed() == 0, "but it deletes nothing");
    t.key(key::TAB);
    t.key(key::TAB);
    r.check(press(key::ENTER, Step::Working) && t.agreed() == 1, "only once somebody has gone to that button");
    t.until(20.0, || t.app().step() == Step::Done);
    t.pause(0.3);
    t.app().ui().focus(None, false);
    t.key(key::ENTER);
    t.pause(0.1);
    r.check(t.pc.restarts.load(Relaxed) == 1, "and in the end Enter restarts");
}

/// The usual case: the drive has something on it, so somebody has to choose it, also if it is the only one. `tools/stick-test.ps1` presses these keys as well.
pub fn keyboard_used_drive(r: &Report) {
    let t = Test::new(r, "A used drive, without a mouse", |pc| {
        pc.drives.lock().unwrap().remove(1);
        pc.drives.lock().unwrap().remove(0);
    });
    t.key(key::ENTER);
    t.until(10.0, || t.app().step() == Step::Drive);
    t.pause(0.3);
    t.key(key::ENTER);
    t.pause(0.3);
    r.check(t.app().step() == Step::Drive && !t.find("next").enabled(), "it isn't chosen by itself");
    t.key(key::TAB);
    t.key(key::ENTER);
    t.pause(0.3);
    t.key(key::ENTER);
    t.until(10.0, || t.app().step() == Step::Confirm);
    t.pause(0.3);
    r.check(t.app().step() == Step::Confirm && t.says("D: (Photos)"), "Tab and Enter choose it");
    t.key(key::TAB);
    t.key(key::TAB);
    t.key(key::ENTER);
    r.check(t.until(10.0, || t.agreed() == 1), "and then the button that deletes");
}

/// The same with a backup that lies somewhere else. `tools/stick-test.ps1` presses exactly these keys.
pub fn keyboard_elsewhere(r: &Report) {
    let t = Test::new(r, "A backup somewhere else, without a mouse", |pc| {
        pc.drives.lock().unwrap().truncate(1);
        *pc.found.lock().unwrap() = Found { locked: vec!["K:".into()], ..Default::default() };
    });
    let press = |keys: &[u16]| keys.iter().for_each(|k| t.key(*k));
    let back_to_the_list = || {
        let closed = t.until(5.0, || !t.modal() && t.app().is_idle());
        t.pause(0.3);
        closed
    };
    let goes_on = || {
        t.key(key::ENTER);
        let there = t.until(5.0, || t.app().step() == Step::Drive);
        t.pause(0.3);
        t.key(key::ESCAPE);
        t.pause(0.3);
        there
    };
    press(&[key::TAB, key::ENTER]);
    t.pause(0.3);
    t.type_in("right");
    t.key(key::ENTER);
    r.check(back_to_the_list() && t.says("K: (Safe)") && goes_on(), "a locked drive");
    *t.pc.found.lock().unwrap() = Found::default();
    t.app().look_again();
    back_to_the_list();
    press(&[key::TAB, key::ENTER]);
    t.pause(0.3);
    t.type_in(r"\\NAS\Backups");
    t.key(key::TAB);
    t.type_in("Mara");
    t.key(key::TAB);
    t.type_in("right");
    t.key(key::ENTER);
    r.check(back_to_the_list() && t.says(r"\\NAS\Backups") && goes_on(), "a shared folder");
    t.app().look_again();
    back_to_the_list();
    press(&[key::TAB, key::TAB, key::ENTER]);
    t.until(5.0, || t.says("Attic"));
    t.pause(0.3);
    t.key(key::TAB);
    t.type_in("R4WN-8TCH");
    t.key(key::ENTER);
    r.check(back_to_the_list() && t.says("2 versions, Attic") && goes_on(), "a backup server");
}

pub fn elsewhere(r: &Report) {
    let t = Test::new(r, "The USB stick without a backup beside it", |pc| {
        *pc.found.lock().unwrap() = Found::default();
        pc.drives.lock().unwrap().truncate(1);
    });
    *t.pc.error.lock().unwrap() = Some("It ended unexpectedly.".into());
    t.click("again");
    t.until(5.0, || t.app().is_idle());
    t.pause(0.3);
    r.check(t.says("It ended unexpectedly."), "after a crash, people hear of it");
    *t.pc.error.lock().unwrap() = None;
    r.check(t.says("There are no backups of a whole PC") && !t.find("next").enabled(), "says so, and goes no further");
    t.pc.found.lock().unwrap().locked.push("K:".into());
    t.click("again");
    t.until(5.0, || t.app().is_idle());
    t.pause(0.3);
    r.check(t.says("Locked with BitLocker"), "a locked drive says so");
    t.click("locked");
    t.pause(0.2);
    t.fill("secret", "wrong");
    t.click("look");
    r.check(t.until(5.0, || t.says("isn't right")) && t.modal(), "a wrong key is said");
    t.fill("secret", "right");
    t.click("look");
    t.until(5.0, || !t.modal() && t.app().is_idle());
    t.pause(0.3);
    r.check(t.says("K: (Safe)") && !t.says("Locked with"), "the right one shows what is on it");

    t.click("in-folder");
    t.pause(0.2);
    for (tag, text) in [("folder", r"\\NAS\Backups"), ("user", "Mara"), ("password", "wrong")] {
        t.fill(tag, text);
    }
    t.click("look");
    let refused = t.until(5.0, || t.says("the password is wrong"));
    r.check(refused && t.modal() && t.find("look").enabled(), "a wrong password is said, and can be corrected");
    t.fill("password", "right");
    t.click("look");
    t.until(5.0, || !t.modal() && t.app().is_idle());
    t.pause(0.3);
    r.check(t.says(r"\\NAS\Backups") && t.find("next").enabled(), "the right one shows the backups");

    t.click("on-server");
    let found = t.until(5.0, || t.says("Attic"));
    let address = t.find("address").as_a::<TextField>().expect("a field").text();
    r.check(found && address == "192.168.1.20:47820", "the only server on the network is filled in");
    t.fill("code", "r4w1n8tch");
    let code = t.find("code").as_a::<TextField>().expect("a field").text();
    r.check(code == "R4WN-8TCH" && !t.says("A code never has"), "capitals and the dash come by themselves");
    t.click("look");
    t.until(5.0, || !t.modal() && t.app().is_idle());
    t.pause(0.3);
    r.check(t.says("2 versions, Attic"), "a code shows what is on it");
    t.go("next", Step::Drive);
    r.check(t.find("next").enabled(), "the only drive is chosen");
    *t.pc.refuses.lock().unwrap() = Some("This image needs a drive with at least 2 TB.".into());
    t.click("next");
    t.until(5.0, || t.modal());
    r.check(t.dialog().contains("at least 2 TB") && t.app().step() == Step::Drive, "one that is too small is refused");
    t.click("ok");
    t.pause(0.3);
    *t.pc.refuses.lock().unwrap() = None;
    *t.pc.fails.lock().unwrap() =
        Some(Failure { why: "\"Whole PC.furl\" is damaged.".into(), is_damaged: true, is_untouched: false });
    t.go("next", Step::Confirm);
    t.go("next", Step::Working);
    t.until(20.0, || t.app().step() == Step::Failed);
    t.pause(0.3);
    r.check(t.says("An older version may still be fine."), "after a damaged backup it says what is left");
    t.go("back-button", Step::Backup);
    r.check(t.says("2 versions, Attic"), "and the versions are still there");
}

pub fn closing(r: &Report) {
    let t = Test::new(r, "Closing the window of the USB stick", |pc| pc.stops_at.store(500, Relaxed));
    let restarts = || t.pc.restarts.load(Relaxed);
    t.click("close");
    t.pause(0.2);
    r.check(t.modal() && t.says("Close Furl Backup and restart the PC?") && restarts() == 0, "asks first");
    t.click("cancel");
    t.pause(0.3);
    t.to_the_plan();
    t.go("next", Step::Working);
    t.until(10.0, || t.says("Step 2 of 3"));
    t.click("close");
    t.pause(0.2);
    r.check(t.modal() && t.says("Stop restoring?"), "while it writes, it asks whether to stop");
    t.click("yes");
    r.check(t.until(10.0, || t.app().step() == Step::Failed), "a yes stops the restore");
    t.pause(0.3);
    r.check(t.says("the new ones aren't complete") && restarts() == 0, "and says how the drive is now");
    t.click("close");
    t.pause(0.2);
    t.click("yes");
    t.pause(0.1);
    r.check(restarts() == 1, "then closing restarts the PC");
}

/// Every text has room, on screens as the recovery environment has them, and with the longest names.
pub fn words_fit(r: &Report) {
    r.section("The words of the USB stick");
    for (language, compact) in [(Language::English, false), (Language::Chinese, false), (Language::English, true)] {
        for (w, h) in [(1024.0, 768.0), (800.0, 600.0)] {
            for (name, scene) in SCENES {
                let setup = Setup { language, compact, size: size(w, h), ..Default::default() };
                let Some(s) = stage(setup) else {
                    r.check(false, "a stage");
                    return;
                };
                scene(&s);
                s.draw();
                let cut: Vec<String> = s.text.cut_off.borrow().iter().cloned().collect();
                r.check(cut.is_empty(), format!("{name}, {language:?}, {w} x {h}: {cut:?}"));
            }
        }
    }
    furl_app::base::words::speak(Language::English);
    let all = [("", ""), ("C:\\", "A drive with a very long name that somebody gave it"), ("D:\\", "Photos")];
    let volumes: Vec<(String, String)> =
        all.iter().cycle().take(24).map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let setup = Setup { size: size(800.0, 600.0), ..Default::default() };
    let Some(s) = stage(setup) else {
        r.check(false, "a stage");
        return;
    };
    for d in s.more.drives.lock().unwrap().iter_mut() {
        *d = DriveInfo { volumes: volumes.clone(), ..d.clone() };
    }
    SCENES.iter().find(|x| x.0 == "3-confirm").expect("the page").1(&s);
    s.draw();
    let next = s.app.ui().find("next").expect("the button").rect();
    r.check(next.bottom() <= 600.0 && next.h > 20.0, "with many partitions the buttons are still there");
}

/// Somebody goes back while Furl still works out what would be on the drive, and chooses an older version, as the newest one is full of encrypted files.
pub fn late_plan(r: &Report) {
    let t = Test::new(r, "A plan that comes too late", |pc| {
        pc.stops_at.store(100, Relaxed);
        *pc.slow.lock().unwrap() = Some(r"\\.\PhysicalDrive2".into());
        pc.waits.store(true, Relaxed);
    });
    t.go("next", Step::Drive);
    t.app().choose_drive(2);
    t.pause(0.1);
    t.click("next");
    t.pause(0.2);
    t.go("back-button", Step::Backup);
    t.click("version");
    t.pause(0.2);
    t.app().ui().top().expect("the versions").invoke_item(5);
    t.until(5.0, || t.app().is_idle());
    t.pause(0.3);
    t.pc.waits.store(false, Relaxed);
    let asks = t.until(3.0, || t.app().step() == Step::Confirm);
    r.check(!asks, "nobody is asked about a plan that he has left");
    if asks {
        t.pause(0.3);
        let said = t.everything().iter().find(|x| x.name.contains("After that, Furl restores")).map(|x| x.name.clone());
        t.go("next", Step::Working);
        t.until(5.0, || !t.pc.wished.lock().unwrap().is_empty());
        let version = t.pc.wished.lock().unwrap()[0].version;
        r.check(
            version == 18,
            format!("the page says {said:?}, which is version 18, and version {version} is restored"),
        );
    }
}

/// The first drive was a mistake, and somebody takes another one before Furl has asked.
pub fn two_plans(r: &Report) {
    let t = Test::new(r, "Two plans at once", |pc| {
        pc.stops_at.store(500, Relaxed);
        *pc.slow.lock().unwrap() = Some(r"\\.\PhysicalDrive2".into());
        pc.waits.store(true, Relaxed);
    });
    t.go("next", Step::Drive);
    t.app().choose_drive(2);
    t.pause(0.1);
    t.click("next");
    t.pause(0.2);
    t.app().choose_drive(0);
    t.pause(0.1);
    t.go("next", Step::Confirm);
    t.go("next", Step::Working);
    t.until(10.0, || t.says("Step 2 of 3"));
    t.pc.waits.store(false, Relaxed);
    let asks = t.until(3.0, || t.app().step() == Step::Confirm);
    r.check(!asks, "nobody is asked about the other drive while this one is being written");
    if asks {
        t.pause(0.3);
        let photos = t.says("D: (Photos)");
        t.click("close");
        t.pause(0.3);
        r.check(
            !t.dialog().contains("Nothing on your drives has changed"),
            format!("closing says {:?} while {} restore is writing", t.dialog(), t.pc.at_work.load(Relaxed)),
        );
        t.click("cancel");
        t.pause(0.3);
        t.click("next");
        t.pause(0.5);
        let n = t.pc.at_work.load(Relaxed);
        r.check(n == 1, format!("{n} restores at once, the second one onto the drive with the photos: {photos}"));
    }
}

/// The drives are still being looked through when somebody types the code of the server, which works only once.
pub fn slow_drives(r: &Report) {
    let t =
        Test::new(r, "A server while the drives are looked through", |pc| *pc.found.lock().unwrap() = Found::default());
    t.pc.looks_for_long.store(true, Relaxed);
    t.app().look_again();
    t.pause(0.3);
    t.click("on-server");
    t.until(5.0, || t.says("Attic"));
    t.pause(0.3);
    t.fill("code", "R4WN-8TCH");
    t.click("look");
    t.until(5.0, || !t.modal());
    t.until(5.0, || t.app().is_idle());
    t.pause(0.5);
    r.check(t.says("2 versions, Attic"), "the backups of the server are still in the list");
}

/// Somebody who has no mouse presses Enter a few times more.
pub fn enter(r: &Report) {
    let t = Test::new(r, "Enter while it writes", |pc| {
        pc.stops_at.store(500, Relaxed);
        pc.drives.lock().unwrap().truncate(1);
    });
    t.key(key::ENTER);
    t.until(10.0, || t.app().step() == Step::Drive);
    t.pause(0.3);
    t.key(key::ENTER);
    t.until(10.0, || t.app().step() == Step::Confirm);
    t.pause(0.3);
    t.key(key::TAB);
    t.key(key::TAB);
    t.key(key::ENTER);
    t.until(10.0, || t.says("Step 2 of 3"));
    let mut seen = Vec::new();
    for _ in 0..4 {
        t.key(key::ENTER);
        t.pause(0.7);
        seen.push(format!("{:?} {:?} restarts {}", t.app().step(), t.dialog(), t.pc.restarts.load(Relaxed)));
    }
    r.check(
        t.app().step() == Step::Working && t.pc.at_work.load(Relaxed) == 1,
        format!("Enter doesn't stop a restore: {seen:#?}"),
    );
    r.check(t.pc.restarts.load(Relaxed) == 0, "nor restart the PC in the middle of it");
}

/// What closing says after the old contents of the drive have gone.
pub fn close_after_failure(r: &Report) {
    let t = Test::new(r, "Closing after a restore that broke off", |pc| pc.stops_at.store(500, Relaxed));
    t.to_the_plan();
    t.go("next", Step::Working);
    t.until(10.0, || t.says("Step 2 of 3"));
    t.click("next");
    t.pause(0.3);
    t.click("yes");
    t.until(10.0, || t.app().step() == Step::Failed);
    t.pause(0.3);
    let page = t.says("The old partitions on this drive are gone");
    t.click("close");
    t.pause(0.3);
    r.check(page && !t.dialog().contains("Nothing on your drives has changed"), format!("it says {:?}", t.dialog()));
    t.click("cancel");
    t.pause(0.3);
    // the next attempt stops before it writes, and the drive is as incomplete as it was
    t.pc.stops_at.store(100, Relaxed);
    t.go("back-button", Step::Backup);
    t.to_the_plan();
    t.go("next", Step::Working);
    t.click("next");
    t.pause(0.3);
    t.click("yes");
    t.until(10.0, || t.app().step() == Step::Failed);
    t.pause(0.3);
    let page = t.says("Nothing on this drive has changed.");
    t.click("close");
    t.pause(0.3);
    r.check(page && t.dialog().contains("is incomplete"), format!("after the second attempt it says {:?}", t.dialog()));
}

/// The PC's own drive can't be seen, because the stick has no driver for it. The backups come from a server, and the USB drive with other backups is still connected.
pub fn only_the_backup_drive(r: &Report) {
    let t = Test::new(r, "Only the drive with the backups is there", |pc| {
        let mut all = pc.drives.lock().unwrap();
        all.remove(2);
        all.remove(0);
        (all[0].refused, all[0].is_usb) = (None, true);
        let names = ["Desktop (Whole PC)", "Laptop (Whole PC)"].map(String::from);
        *pc.on_it.lock().unwrap() = vec![(all[0].path.clone(), names.into(), None)];
    });
    t.click("on-server");
    t.until(5.0, || t.says("Attic"));
    t.pause(0.3);
    t.fill("code", "R4WN-8TCH");
    t.click("look");
    t.until(5.0, || !t.modal() && t.app().is_idle());
    t.pause(0.3);
    t.go("next", Step::Drive);
    r.check(!t.find("next").enabled(), "a USB drive with something on it isn't chosen already");
    if !t.find("next").enabled() {
        t.app().choose_drive(0);
        t.pause(0.1);
    }
    t.go("next", Step::Confirm);
    r.check(
        t.says("The backups of Desktop (Whole PC), Laptop (Whole PC) on this drive"),
        "says what else will be gone",
    );
}

/// The code of the server comes while the drives are still being looked through. So nobody has seen yet what is on the drive that somebody chooses, and a list of backups of whole PCs wouldn't have all of it anyway.
pub fn on_the_drive(r: &Report) {
    let t = Test::new(r, "What else is on the chosen drive", |pc| {
        let (locked, files) = (
            "It's locked with BitLocker, so Furl can't tell whether there are backups on it.",
            vec!["Laptop (Documents)".to_string()],
        );
        let drives = pc.drives.lock().unwrap();
        *pc.on_it.lock().unwrap() =
            vec![(drives[0].path.clone(), vec![], Some(locked.into())), (drives[2].path.clone(), files, None)];
    });
    t.pc.looks_for_long.store(true, Relaxed);
    t.app().look_again();
    t.pause(0.3);
    t.click("on-server");
    t.until(5.0, || t.says("Attic"));
    t.pause(0.3);
    t.fill("code", "R4WN-8TCH");
    t.click("look");
    t.until(5.0, || !t.modal() && t.app().is_idle());
    t.pause(0.3);
    t.go("next", Step::Drive);
    t.app().choose_drive(2);
    t.pause(0.1);
    t.go("next", Step::Confirm);
    let files = "The backups of Laptop (Documents) on this drive will be deleted as well.";
    r.check(t.says(files) && !t.says("BitLocker"), "a backup of files is named, although it's in no list");
    t.go("back-button", Step::Drive);
    t.app().choose_drive(0);
    t.pause(0.1);
    t.go("next", Step::Confirm);
    r.check(t.says("It's locked with BitLocker") && !t.says(files), "a locked drive says so, and nothing of the other");
}

/// The only drive has something on it that Windows doesn't show, such as a Linux.
pub fn not_blank(r: &Report) {
    let t = Test::new(r, "A drive with something that Windows can't show", |pc| {
        pc.drives.lock().unwrap().truncate(1);
        pc.drives.lock().unwrap()[0].is_blank = false;
    });
    t.go("next", Step::Drive);
    r.check(!t.find("next").enabled(), "it isn't chosen already");
    r.check(t.says("Windows can't show what's on it") && !t.says("Empty"), "and nobody calls it empty");
    t.app().choose_drive(0);
    t.pause(0.1);
    t.go("next", Step::Confirm);
    r.check(t.says("Something that Windows can't show") && !t.says("empty"), "nor at the end");
}

/// Nobody restores the disk of one version out of another one, however quick he is.
pub fn other_version(r: &Report) {
    let disk = |x: &str| Disk { file: format!("{x}.vhdx"), name: x.into() };
    let t = Test::new(r, "Another version has other disks", |pc| {
        *pc.disks.lock().unwrap() = vec![disk("C"), disk("D")];
    });
    r.check(t.find("next").enabled() && t.says("Drive in the backup"), "the newest version has two");
    *t.pc.disks.lock().unwrap() = vec![disk("E")];
    t.pc.lists_wait.store(true, Relaxed);
    t.click("version");
    t.pause(0.2);
    t.app().ui().top().expect("the versions").invoke_item(5);
    t.pause(0.5);
    r.check(!t.find("next").enabled() && !t.says("Drive in the backup"), "the old ones are gone at once");
    t.click_at(t.find("next").rect().centre());
    t.key(key::ENTER);
    t.pc.lists_wait.store(false, Relaxed);
    t.until(5.0, || t.app().is_idle());
    t.pause(0.3);
    r.check(t.app().step() == Step::Backup, "neither the mouse nor Enter goes on with them");
    t.to_the_plan();
    t.go("next", Step::Working);
    t.until(10.0, || !t.pc.wished.lock().unwrap().is_empty());
    let wished = t.pc.wished.lock().unwrap().iter().map(|x| (x.version, x.disk.file.clone())).collect::<Vec<_>>();
    r.check(wished == [(18, "E.vhdx".to_string())], format!("the disk of this version is restored: {wished:?}"));
}

/// What was there before is no answer: neither the drives, nor the backups.
pub fn other_drives(r: &Report) {
    let t = Test::new(r, "Drives that are gone", |pc| pc.drives.lock().unwrap().truncate(1));
    t.go("next", Step::Drive);
    r.check(t.says("Samsung SSD 990 PRO") && t.find("next").enabled(), "there is one, and it is chosen");
    t.go("back-button", Step::Backup);
    // somebody pulls it out, and Windows says nothing
    *t.pc.no_drives.lock().unwrap() = Some("The disk failed.".into());
    t.pc.lists_wait.store(true, Relaxed);
    t.click("next");
    t.pause(0.5);
    r.check(t.app().step() == Step::Backup && !t.find("next").enabled(), "waits for the answer");
    t.pc.lists_wait.store(false, Relaxed);
    t.until(5.0, || t.modal());
    t.pause(0.3);
    r.check(t.dialog().contains("The disk failed."), "says that there is no answer");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.app().step() == Step::Backup && !t.says("Samsung"), "and offers none of the old ones");
    *t.pc.no_drives.lock().unwrap() = None;
    t.pc.drives.lock().unwrap().clear();
    t.go("next", Step::Drive);
    r.check(t.says("No drive was found") && !t.find("next").enabled(), "the next answer counts");
    t.go("back-button", Step::Backup);
    // the same with the backups
    t.pc.looks_for_long.store(true, Relaxed);
    t.click("again");
    t.pause(0.5);
    r.check(!t.find("next").enabled() && !t.says("Desktop (Whole PC)"), "nor backups that may be gone");
    t.pc.looks_for_long.store(false, Relaxed);
    t.until(5.0, || t.app().is_idle());
    t.pause(0.3);
    r.check(t.says("Desktop (Whole PC)") && t.find("next").enabled(), "until they're found again");
}

/// Whoever waits for longer than a few seconds reads why, and only what is true there.
pub fn asleep(r: &Report, where_to: &str) {
    let t = Test::new(r, "It takes longer", |pc| {
        pc.sleeps.store(true, Relaxed);
        pc.found.lock().unwrap().locked.push("K:".into());
    });
    t.click(where_to);
    t.until(5.0, || t.modal());
    t.pause(0.3);
    let all = ["A backup server that was asleep", "A PC or NAS that was asleep", "Furl unlocks the drive"];
    let (field, text, mine) = match where_to {
        "on-server" => ("code", "R4WN-8TCH", 0),
        "in-folder" => ("folder", r"\\NAS\Backups", 1),
        _ => ("secret", "right", 2),
    };
    t.fill(field, text);
    t.click("look");
    r.check(t.until(12.0, || t.says(all[mine])), "says after a few seconds what it is doing");
    r.check((0..3).all(|i| i == mine || !t.says(all[i])), "and nothing that is meant for another place");
    if mine == 0 {
        t.click("cancel");
        r.check(t.until(3.0, || !t.modal()), "nobody has to wait for the end of it");
        t.click(where_to);
        t.until(5.0, || t.says("Attic"));
        t.pause(0.3);
        t.fill("address", "Atic");
        t.fill("code", "R4WN-8TCH");
        t.click("look");
        let unknown = || t.says("No PC with this name was found so far");
        r.check(t.until(3.0, unknown), "a typing mistake is said right away");
        t.pause(7.0);
        r.check(unknown() && !t.says(all[0]), "and that stays");
    }
    t.pc.sleeps.store(false, Relaxed);
    r.check(t.until(10.0, || !t.modal()), "and as soon as there is an answer, it goes on");
}

/// Somebody is asked whether to stop, and while he thinks about it, Furl begins to write.
pub fn stop_too_late(r: &Report) {
    let t = Test::new(r, "A question that isn't true any more", |pc| pc.stops_at.store(200, Relaxed));
    t.to_the_plan();
    t.go("next", Step::Working);
    t.click("next");
    t.pause(0.3);
    let before = t.dialog();
    t.pc.stops_at.store(600, Relaxed);
    t.until(10.0, || t.says("Step 2 of 3"));
    t.pause(0.3);
    let now = t.dialog();
    r.check(
        before.contains("Nothing on the drive has changed yet")
            && !now.contains("Nothing on the drive has changed yet"),
        format!("while it writes, the question is {now:?}"),
    );
}
/// A mistake in the program must not look like work for ever.
pub fn broken_restore(r: &Report) {
    let t = Test::new(r, "A restore that ends without a word", |pc| pc.breaks.store(true, Relaxed));
    t.to_the_plan();
    t.go("next", Step::Working);
    let ends = t.until(10.0, || t.app().step() != Step::Working);
    t.pause(0.3);
    r.check(t.says("Your backup is unharmed, so you can try again."), "and what people can do now");
    r.check(ends, format!("says that it isn't going on. Restores at work: {}", t.pc.at_work.load(Relaxed)));
}
