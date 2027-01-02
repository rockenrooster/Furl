//! What can be seen when a PC starts from the USB stick: choose a backup, choose a drive, read what will be deleted, and wait. One thing on each page, as whoever sits there has lost a PC.
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender as Answers, channel};
use std::sync::{Arc, Mutex, PoisonError};

use furl_app::base::{format, words};
use furl_app::core::settings::{Settings, ThemeChoice};
use furl_app::core::worker::{Inbox, LatestWorker, Sender, elsewhere, or_error};
use furl_app::gfx::app_icon::draw_app_icon;
use furl_app::gfx::canvas::translation;
use furl_app::gfx::density;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::{TextEngine, Type};
use furl_app::gfx::theme::{LIGHT, Theme, Tok};
use furl_app::shell::window::{PCWSTR, Program, WindowOf, w};
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::dialog::Dialog;
use furl_app::ui::host::Host;
use furl_app::ui::text_field::TextField;
use furl_app::ui::title_bar::TitleBar;
use furl_app::ui::ui::Ui;
use furl_app::ui::widget::*;
use furl_engine::{DriveInfo, Phase, StopToken};

use super::parts::{DropDown, Stack, Tick, Words, code_field};
use super::say;
use super::sheet::{Goes, Sheet, as_sold};
use crate::rescue::{Away, Backup, Disk, Failure, Found, Helper, Plan, Saved, Wish};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Backup,
    Drive,
    Confirm,
    Working,
    Done,
    Failed,
}

/// What the other threads have to say.
enum News {
    /// None: the drives of this PC have been looked through. Otherwise somebody waits in a dialog for it.
    Found(Found),
    Disks(Result<Vec<Disk>, String>),
    Drives(Result<Vec<DriveInfo>, String>),
    /// The job with this number is ready to begin and waits for an answer. If nobody takes it, that is a no.
    Asks(u32, Box<Plan>, Answers<bool>),
    Ended(u32, Result<(), Failure>),
    /// A mistake in the program itself, where somebody waits for one of the others.
    Broken(String),
}
/// A restore, from the moment at which somebody has chosen a drive until it has ended. There is never more than one, and whatever another one still has to say is not heard.
struct Job {
    number: u32,
    /// What people read before they agree, and this is what is restored: both are from the moment at which it began, whatever is chosen in the lists since then.
    backup: String,
    created: u64,
    stop: StopToken,
    /// What is going to happen, and who waits for a yes.
    plan: Option<(Plan, Answers<bool>)>,
}
/// How the drive is that somebody has restored to. Closing the window says so.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    Untouched,
    Incomplete,
    /// The window before this one has ended unexpectedly.
    Unknown,
}
/// How far it is. Written by the thread that works, read when the window has time for it.
#[derive(Clone, Copy, Default)]
struct Far {
    phase: Phase,
    done: u64,
    total: u64,
}

pub struct RescueApp {
    me: Weak<Self>,
    host: Weak<dyn Host>,
    ui: Rc<Ui>,
    helper: Arc<dyn Helper>,
    theme: RefCell<Rc<Theme>>,
    look: (ThemeChoice, bool),
    title_bar: Rc<TitleBar>,
    page: Rc<Sheet>,
    step: Cell<Step>,
    inbox: RefCell<Option<Inbox<News>>>,
    opener: LatestWorker,

    found: RefCell<Found>,
    /// The drives are still being looked through.
    is_looking: Cell<bool>,
    backup: Cell<usize>,
    version: Cell<u32>,
    disks: RefCell<Vec<Disk>>,
    disk: Cell<usize>,
    drives: RefCell<Vec<DriveInfo>>,
    drive: Cell<Option<usize>>,
    job: RefCell<Option<Job>>,
    /// Whoever has a yes needs this, and there is only one.
    turn: Arc<AtomicBool>,
    far: Arc<Mutex<Far>>,
    /// Now, and before the restore that is going on.
    left: Cell<[Left; 2]>,
    /// Whether to stop, if somebody has been asked that.
    question: RefCell<Weak<Dialog>>,
    /// Why it did not work.
    why: RefCell<Option<Failure>>,
    timer: u32,
}
impl RescueApp {
    pub fn new(host: &Weak<dyn Host>, text: Rc<TextEngine>, settings: &Settings, helper: Arc<dyn Helper>) -> Rc<Self> {
        if let Some(language) = settings.language {
            words::speak(language);
        }
        text.use_compact(settings.compact);
        let app = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            host: host.clone(),
            ui: Ui::new(host, text),
            helper,
            theme: RefCell::new(Rc::new(LIGHT.clone())),
            look: (settings.theme, settings.compact),
            title_bar: TitleBar::new(say::NAME, |c, r| {
                let (at, mut there) = (r.middle(24.0, 24.0), translation(0.0, 0.0));
                (there.m11, there.m22) = (1.0 / c.scale, 1.0 / c.scale);
                (there.m31, there.m32) = (c.snap(at.x), c.snap(at.y));
                let _there = c.transform(there);
                draw_app_icon(c, (24.0 * c.scale).round());
            }),
            page: Sheet::new(),
            step: Cell::new(Step::Backup),
            inbox: RefCell::default(),
            opener: LatestWorker::default(),
            found: RefCell::default(),
            is_looking: Cell::new(true),
            backup: Cell::default(),
            version: Cell::default(),
            disks: RefCell::default(),
            disk: Cell::default(),
            drives: RefCell::default(),
            drive: Cell::default(),
            job: RefCell::default(),
            turn: Arc::default(),
            far: Arc::default(),
            left: Cell::new([Left::Untouched; 2]),
            question: RefCell::default(),
            why: RefCell::default(),
            timer: next_id(),
        });
        let me = app.me.clone();
        *app.inbox.borrow_mut() = Some(Inbox::new(move |news| {
            if let Some(app) = me.upgrade() {
                app.hear(news);
            }
        }));
        let (page, me) = (&app.page, &app.me);
        page.back.on_click(when(me, Self::go_back));
        page.next.iter().for_each(|next| next.on_click(when(me, Self::go_on)));
        // there is no taskbar from which it would come back
        app.title_bar.set_only_close();
        app.ui.set_frame(app.title_bar.clone(), TitleBar::HEIGHT);
        app.ui.set_view(app.page.clone());
        let me = app.me.clone();
        app.ui.set_accelerator(move |e| me.upgrade().is_some_and(|app| app.accelerator(e)));
        if app.helper.what_happened().is_some() {
            app.left.set([Left::Unknown; 2]);
        }
        app.show(Step::Backup);
        app.look_again();
        app
    }
    fn host(&self) -> Rc<dyn Host> {
        self.host.upgrade().expect("the window goes last")
    }
    pub fn step(&self) -> Step {
        self.step.get()
    }
    /// Nobody is at work but the restore itself.
    pub fn is_idle(&self) -> bool {
        !self.opener.busy() && !self.is_looking.get()
    }
    pub fn use_theme(&self, theme: Theme) {
        *self.theme.borrow_mut() = Rc::new(theme);
        self.ui.invalidate();
    }
    fn sender(&self) -> Sender<News> {
        self.inbox.borrow().as_ref().expect("it is there from the beginning").sender(&*self.host())
    }
    /// In a thread of its own. What comes of it is the next news, unless somebody has asked for something else since then.
    fn ask(&self, work: impl FnOnce(&dyn Helper, &StopToken) -> News + Send + 'static) {
        let (helper, me) = (self.helper.clone(), self.me.clone());
        let work = move |stop: &StopToken| {
            Some(or_error(|| Ok(work(&*helper, stop))).unwrap_or_else(|e| News::Broken(e.to_string())))
        };
        self.opener.run(&*self.host(), work, move |news: News| {
            if let Some(app) = me.upgrade() {
                app.hear(news);
            }
        });
    }

    // ---- the first page: which backup

    pub fn look_again(&self) {
        self.drop_plan();
        self.is_looking.set(true);
        // nobody goes on with what was there before: it may be gone
        self.found.take();
        self.disks.borrow_mut().clear();
        self.ask(|helper, stop| News::Found(helper.on_drives(stop)));
        self.show(Step::Backup);
    }
    fn hear(&self, news: News) {
        match news {
            News::Found(found) => {
                self.take_found(found);
            }
            News::Disks(Ok(disks)) => {
                *self.disks.borrow_mut() = disks;
                self.disk.set(0);
                self.show(self.step());
            }
            News::Disks(Err(why)) => {
                self.say(t!("This version can't be read"), &why);
                self.show(self.step());
            }
            News::Drives(all) => {
                let all = match all {
                    Ok(all) => all,
                    Err(why) => {
                        self.say(t!("Windows doesn't say which drives there are"), &why);
                        return self.show(Step::Backup);
                    }
                };
                *self.drives.borrow_mut() = all;
                let drives = self.drives.borrow();
                let mut usable = drives.iter().enumerate().filter(|x| x.1.refused.is_none());
                // The only one is meant if it is empty, and it still has to be confirmed. One with something on it may be there because Windows has no driver for the one that is meant.
                let only = usable.next().filter(|x| x.1.is_blank && usable.next().is_none());
                self.drive.set(only.map(|x| x.0));
                drop(drives);
                self.show(Step::Drive);
            }
            News::Asks(number, plan, answer) => {
                // nobody hears this answer any more if somebody has gone back meanwhile, and that is a no
                let mut job = self.job.borrow_mut();
                let Some(its) = job.as_mut().filter(|job| job.number == number) else { return };
                its.plan = Some((*plan, answer));
                drop(job);
                self.show(Step::Confirm);
            }
            News::Ended(number, done) => {
                if self.job.borrow_mut().take_if(|job| job.number == number).is_none() {
                    return;
                }
                match done {
                    Ok(()) => self.show(Step::Done),
                    Err(why) => self.failed(why),
                }
            }
            News::Broken(why) => {
                self.is_looking.set(false);
                self.say(t!("Something went wrong in Furl Backup"), &why);
                self.show(self.step());
            }
        }
    }
    /// These stand in the list from now on, and the newest is chosen.
    fn take_found(&self, found: Found) {
        // the drives may still be looked through, and what is found there would take the place of this
        self.opener.cancel();
        self.is_looking.set(false);
        *self.found.borrow_mut() = found;
        self.choose(0);
    }
    fn choose(&self, i: usize) {
        self.backup.set(i);
        let newest = self.found.borrow().backups.get(i).and_then(|x| x.versions.first().map(|v| v.number));
        match newest {
            Some(number) => self.choose_version(number),
            None => {
                self.disks.borrow_mut().clear();
                self.show(Step::Backup);
            }
        }
    }
    /// Nobody goes on before it is clear which disks are in this version, as those of another one can be different.
    fn choose_version(&self, number: u32) {
        self.version.set(number);
        self.disks.borrow_mut().clear();
        self.disk.set(0);
        let Some(backup) = self.chosen() else { return };
        self.ask(move |helper, _| News::Disks(helper.disks(&backup.archive, number)));
        self.show(Step::Backup);
    }
    fn chosen(&self) -> Option<Backup> {
        self.found.borrow().backups.get(self.backup.get()).cloned()
    }

    // ---- from page to page

    fn go_on(&self) {
        match self.step() {
            Step::Backup => {
                let Some(backup) = self.chosen().filter(|_| !self.disks.borrow().is_empty()) else { return };
                self.page.next.iter().for_each(|next| next.enable(false));
                // one that was there before can be another one by now
                self.drives.borrow_mut().clear();
                self.drive.set(None);
                self.ask(move |helper, _| News::Drives(helper.drives(&backup.archive)));
            }
            Step::Drive => self.begin(),
            Step::Confirm => {
                let plan = self.job.borrow_mut().as_mut().and_then(|job| job.plan.take());
                if let Some((_, answer)) = plan {
                    self.left.set([Left::Incomplete, self.left.get()[0]]); // unless it says later that nothing has changed
                    _ = answer.send(true);
                    self.show(Step::Working);
                }
            }
            Step::Working => self.ask_to_stop(),
            Step::Done | Step::Failed => self.helper.restart(),
        }
    }
    /// Without a mouse: there may be no driver for a touchpad here. Enter goes on wherever nothing is deleted and nothing else has the focus.
    fn accelerator(&self, e: &KeyEvent) -> bool {
        if self.ui.modal() || e.mods != Mods::default() {
            return false;
        }
        match e.vk {
            key::ESCAPE => self.go_back(),
            key::ENTER if self.ui.focused().is_none() && self.page.next.iter().any(|x| x.visible() && x.enabled()) => {
                if matches!(self.step(), Step::Backup | Step::Drive | Step::Done) {
                    self.go_on();
                }
            }
            _ => return false,
        }
        true
    }
    fn go_back(&self) {
        match self.step() {
            Step::Drive => {
                self.drop_plan();
                self.show(Step::Backup);
            }
            Step::Confirm => {
                self.drop_plan();
                self.show(Step::Drive);
            }
            // the list is still right, and somebody may want an older version of the same backup
            Step::Failed => self.show(Step::Backup),
            _ => {}
        }
    }
    /// Somebody has gone back, or chosen something else. Nobody has said yes so far, and a job that hears nothing takes that for a no.
    fn drop_plan(&self) {
        if self.step() != Step::Working
            && let Some(job) = self.job.take()
        {
            job.stop.stop();
        }
    }
    /// The drive is chosen. Furl works out what will be on it, and asks before it does anything.
    fn begin(&self) {
        self.drop_plan();
        let (Some(backup), Some(drive)) = (self.chosen(), self.drive.get()) else { return };
        let Some(disk) = self.disks.borrow().get(self.disk.get()).cloned() else { return };
        let Some(version) = backup.versions.iter().find(|v| v.number == self.version.get()) else { return };
        if self.job.borrow().is_some() {
            return; // one is writing
        }
        let drive = self.drives.borrow()[drive].path.clone();
        let (number, stop) = (next_id(), StopToken::new());
        let wish = Wish { archive: backup.archive.clone(), version: version.number, disk, drive };
        let (name, created) = (name_of(&backup), version.created);
        *self.job.borrow_mut() = Some(Job { number, backup: name, created, stop: stop.clone(), plan: None });
        *lock(&self.far) = Far::default();
        let (helper, sender, far) = (self.helper.clone(), self.sender(), self.far.clone());
        let turn = self.turn.clone();
        let work = move || {
            let asks = Mutex::new(sender.clone());
            // from the yes until all of it is over
            let mine = Mutex::new(None);
            let ask = |plan: &Plan| {
                let (answer, answers) = channel();
                lock(&asks).send(News::Asks(number, Box::new(plan.clone()), answer));
                *lock(&mine) = answers.recv().unwrap_or(false).then(|| Turn::take(&turn)).flatten();
                lock(&mine).is_some()
            };
            let report = |p: &furl_engine::Progress| {
                *lock(&far) = Far { phase: p.phase, done: p.bytes_done, total: p.bytes_total };
            };
            // whoever waits for it has to hear of a mistake in there as well
            let done = catch_unwind(AssertUnwindSafe(|| helper.restore(&wish, &ask, &report, &stop).map(drop)));
            sender.send(News::Ended(number, done.unwrap_or_else(|_| Err(BROKEN.into()))));
        };
        // not in this thread if there is no other: it would wait for an answer that only this one can give
        if std::thread::Builder::new().name("furl restore".into()).spawn(work).is_err() {
            self.job.take();
            return self.failed("There isn't enough memory to restore. Restart the PC and try again.".into());
        }
        self.show(Step::Drive);
    }
    /// Nothing is written at this moment: the plan is being made.
    fn is_planning(&self) -> bool {
        self.job.borrow().as_ref().is_some_and(|job| job.plan.is_none()) && self.step() == Step::Drive
    }
    fn failed(&self, why: Failure) {
        if self.step() == Step::Drive {
            // it doesn't fit, for example, and nothing has happened
            self.say(t!("This drive can't be used"), &why.why);
            return self.show(Step::Drive);
        }
        if why.is_untouched {
            self.left.set([self.left.get()[1]; 2]);
        }
        *self.why.borrow_mut() = Some(why);
        self.show(Step::Failed);
    }
    fn ask_to_stop(&self) {
        if self.ui.modal() {
            return; // it stands there already
        }
        let Some(stop) = self.job.borrow().as_ref().map(|job| job.stop.clone()) else { return };
        let dialog = Dialog::new(t!("Stop restoring?"), "", Dialog::WIDTH);
        dialog.add_button(t!("Stop"), Look::Danger, move || stop.stop()).set_tag("yes");
        dialog.add_button(t!("Go on"), Look::Plain, || {}).set_tag("cancel");
        *self.question.borrow_mut() = Rc::downgrade(&dialog);
        self.keep_question_true();
        self.ui.open(dialog);
    }
    /// While somebody thinks about it, Furl may begin to write.
    fn keep_question_true(&self) {
        let Some(dialog) = self.question.borrow().upgrade() else { return };
        let now = if is_writing(lock(&self.far).phase) {
            t!(
                "The old contents of the drive are gone already, and the PC won't start from it until you restore a backup."
            )
        } else {
            t!("Nothing on the drive has changed yet.")
        };
        if dialog.value() != now {
            dialog.set_message(now);
        }
    }
    fn ask_to_restart(&self) {
        if self.ui.modal() {
            return; // it stands there already
        }
        let text = match self.left.get()[0] {
            Left::Untouched => t!("Nothing on your drives has changed."),
            Left::Incomplete => t!(
                "The drive that you restored to is incomplete. The PC won't start from it until you restore a backup."
            ),
            Left::Unknown => t!(
                "If a restore was running before, the drive is incomplete, and the PC won't start from it until you restore a backup."
            ),
        };
        let dialog = Dialog::new(t!("Close Furl Backup and restart the PC?"), text, Dialog::WIDTH);
        let helper = self.helper.clone();
        dialog.add_button(t!("Restart"), Look::Accent, move || helper.restart()).set_tag("yes");
        dialog.add_button(t!("Cancel"), Look::Plain, || {}).set_tag("cancel");
        self.ui.open(dialog);
    }
    fn say(&self, title: &str, text: &str) {
        let dialog = Dialog::new(title, words::of_any(text), Dialog::WIDTH);
        dialog.set_icon(Icon::Warning, Tok::Warn);
        dialog.add_button(t!("OK"), Look::Accent, || {}).set_tag("ok");
        self.ui.open(dialog);
    }

    // ---- what the pages have on them

    pub fn show(&self, step: Step) {
        self.step.set(step);
        self.ui.cancel_timers(self.timer);
        let page = &self.page;
        page.clear();
        match step {
            Step::Backup => self.show_backups(),
            Step::Drive => self.show_drives(),
            Step::Confirm => self.show_plan(),
            Step::Working => self.show_work(),
            Step::Done => {
                page.head(
                    t!("Your PC is restored"),
                    t!("Everything was compared with the backup. Remove the USB stick, then restart."),
                );
                page.buttons("", t!("Restart"), Look::Accent, true);
                self.ui.announce(t!("Your PC is restored"));
            }
            Step::Failed => {
                let why = self.why.borrow().clone().unwrap_or_else(|| "".into());
                let (mut about, mut back) = (words::of_any(&why.why), t!("Try again"));
                if why.is_damaged {
                    about = format!("{about} {}", t!("An older version may still be fine. Go back and choose one."));
                    back = t!("Choose another version");
                }
                page.head(t!("The PC wasn't restored"), &about);
                if !why.is_damaged && !why.is_untouched {
                    page.add_text(t!("Your backup is unharmed, so you can try again."));
                }
                page.buttons(back, t!("Restart"), Look::Plain, true);
            }
        }
        page.relayout();
    }
    fn show_backups(&self) {
        let (page, found, is_looking) = (&self.page, self.found.borrow(), self.is_looking.get());
        let about = match found.backups.len() {
            _ if is_looking => t!("Looking for backups on the drives of this PC..."),
            0 => t!(
                "There are no backups of a whole PC on the drives here. Connect the drive with your backups, or look somewhere else:"
            ),
            _ => t!("Choose the backup that you want to restore."),
        };
        page.head(t!("Restore a PC"), about);
        if let Some(what) = self.helper.what_happened() {
            page.add_problem(&words::of_any(&what));
        }
        let chosen = self.backup.get();
        for (i, backup) in found.backups.iter().enumerate() {
            let tick = page.add_line(Tick::new(true, icon_of(backup), name_of(backup), about_of(backup)), "backup");
            tick.set_on(i == chosen);
            tick.on_click.set(when(&self.me, move |app: &Self| app.choose(i)));
        }
        if let Some(backup) = found.backups.get(chosen) {
            self.show_versions(backup);
        }
        for place in &found.not_all {
            page.add_warning(&t!("There is so much on {} that Furl hasn't looked through all of it. If your backup isn't in the list, choose its folder with \"In a shared folder...\".", place));
        }
        for drive in &found.locked {
            let about = t!("Locked with BitLocker. If your backups are on it, click here to unlock it.");
            let line = Tick::new(true, Icon::Lock, t!("Drive {}", drive), about.into());
            let (line, drive) = (page.add_line(line, "locked"), drive.clone());
            line.on_click.set(when(&self.me, move |app: &Self| app.open_locked(&drive)));
        }
        for (path, why) in &found.unreadable {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            page.add_problem(&t!("{} can't be read: {}", name, words::of_any(why)));
        }
        let elsewhere = [
            (t!("In a shared folder..."), "in-folder", Self::open_folder as fn(&Self)),
            (t!("On a backup server..."), "on-server", Self::open_server),
            (t!("Look again"), "again", Self::look_again),
        ];
        for (text, tag, act) in elsewhere {
            let button = Button::plain(text);
            button.on_click(when(&self.me, act));
            page.more.add(button).set_tag(tag);
        }
        page.buttons("", t!("Next"), Look::Accent, !self.disks.borrow().is_empty());
    }
    fn show_versions(&self, backup: &Backup) {
        let (page, versions) = (&self.page, &backup.versions);
        let now = self.version.get();
        let chosen = DropDown::new(t!("Version"), true);
        let text = versions.iter().position(|v| v.number == now).map(|i| version(&versions[i], i == 0));
        chosen.set(text.unwrap_or_default());
        let (all, me) = (versions.clone(), self.me.clone());
        let menu = Rc::downgrade(&chosen);
        chosen.on_open.set(move || {
            let (Some(menu), me) = (menu.upgrade(), me.clone()) else { return };
            let all = all.iter().enumerate().map(|(i, v)| (version(v, i == 0), v.number)).collect();
            menu.open(all, Some(&now), Vec::new(), move |number| {
                if let Some(app) = me.upgrade() {
                    app.choose_version(number);
                }
            });
        });
        page.add_field(t!("Version"), chosen).set_tag("version");
        // The newest one is chosen already, and after an attack it has in it what the attacker has left.
        if versions.iter().any(|v| v.number == now && v.is_unusual) {
            page.add_warning(t!(
                "This version has far more new data than usual. If your files were encrypted by ransomware, choose an older one."
            ));
        }
        let disks = self.disks.borrow();
        // nearly every PC has one disk with Windows on it, and then there is nothing to choose
        if disks.len() > 1 {
            let chosen = DropDown::new(t!("Drive in the backup"), true);
            chosen.set(disks.get(self.disk.get()).map(|x| x.name.clone()).unwrap_or_default());
            let (names, me, now) = (disks.clone(), self.me.clone(), self.disk.get());
            let menu = Rc::downgrade(&chosen);
            chosen.on_open.set(move || {
                let (Some(menu), me) = (menu.upgrade(), me.clone()) else { return };
                let all = names.iter().enumerate().map(|(i, x)| (x.name.clone(), i)).collect();
                menu.open(all, Some(&now), Vec::new(), move |i| {
                    if let Some(app) = me.upgrade() {
                        app.disk.set(i);
                        app.show(Step::Backup);
                    }
                });
            });
            page.add_field(t!("Drive in the backup"), chosen).set_tag("disk");
        }
        if !backup.flaw.is_empty() {
            page.add_problem(&words::of_any(&backup.flaw));
        }
    }
    fn show_drives(&self) {
        let (page, drives) = (&self.page, self.drives.borrow());
        let about = if self.is_planning() {
            self.ui.after(
                0.5,
                self.timer,
                when(&self.me, |app: &Self| {
                    if app.is_planning() {
                        app.show(Step::Drive);
                    }
                }),
            );
            self.helper.is_trying_again().map_or(
                t!("Looking at the backup and the drive. Nothing on it changes before you have confirmed that."),
                gone,
            )
        } else {
            t!("Your PC goes onto this drive. It can be smaller than the old one if everything fits.")
        };
        page.head(t!("Choose a drive"), about);
        for (i, drive) in drives.iter().enumerate() {
            let has_twin = drives.iter().filter(|x| (&x.model, x.size) == (&drive.model, drive.size)).count() > 1;
            let icon = if drive.is_usb { Icon::Usb } else { Icon::Drive };
            let tick = Tick::new(true, icon, drive_name(drive, has_twin), drive_about(drive));
            let tick = page.add_line(tick, "drive");
            tick.set_on(self.drive.get() == Some(i));
            tick.enable(drive.refused.is_none());
            tick.on_click.set(when(&self.me, move |app: &Self| app.choose_drive(i)));
        }
        if drives.is_empty() {
            page.add_problem(t!(
                "No drive was found. If the PC has one, it may need a driver that isn't on this stick."
            ));
        }
        page.buttons(t!("Back"), t!("Next"), Look::Accent, self.drive.get().is_some() && !self.is_planning());
    }
    pub fn choose_drive(&self, i: usize) {
        if self.step() != Step::Drive {
            return;
        }
        self.drop_plan();
        self.drive.set(Some(i));
        self.show(Step::Drive);
    }
    fn show_plan(&self) {
        let (page, job) = (&self.page, self.job.borrow());
        let Some((job, (plan, _))) = job.as_ref().and_then(|job| Some((job, job.plan.as_ref()?))) else { return };
        page.head(t!("Everything on this drive will be deleted"), "");
        let info = &plan.info;
        if let Some(drive) = &info.drive {
            page.list.add(Goes::new(&what_goes(drive), &drive_name(drive, true)));
            if !plan.backups.is_empty() {
                let all = plan.backups.join(", ");
                page.add_problem(&t!("The backups of {} on this drive will be deleted as well.", all));
            }
            if let Some(why) = &plan.unsure {
                page.add_warning(&words::of_any(why));
            }
        }
        page.add_text(&t!("After that, Furl restores {} from {} to it.", job.backup, say::from(job.created)));
        for p in info.partitions.iter().filter(|p| p.size != p.size_before) {
            let name = if p.name.is_empty() { t!("Partition {}", p.number) } else { p.name.clone() };
            let (before, now) = (as_sold(p.size_before), as_sold(p.size));
            page.add_text(&t!("{} will have {} instead of {}.", name, now, before));
        }
        if !info.in_use.is_empty() {
            page.add_text(&t!(
                "Other programs could write to {} while this backup was made. Files there may be damaged.",
                info.in_use.join(", ")
            ));
        }
        page.add_text(t!("Furl checks the whole backup first. If something is wrong with it, nothing is deleted."));
        page.buttons(t!("Back"), t!("Delete everything and restore"), Look::Danger, true);
    }
    fn show_work(&self) {
        let far = *lock(&self.far);
        let (page, share) = (&self.page, far.done as f64 / far.total.max(1) as f64);
        // about as long as each of them takes
        let (number, text, from, to) = match far.phase {
            Phase::Extracting => (2, t!("Writing to the drive"), 0.4, 0.9),
            Phase::Testing | Phase::Finishing => (3, t!("Comparing the drive with the backup"), 0.9, 1.0),
            _ => (1, t!("Checking the backup"), 0.0, 0.4),
        };
        let about = match far.phase {
            Phase::Extracting | Phase::Testing | Phase::Finishing => t!("Don't turn off the PC."),
            _ => t!("Nothing on the drive has changed yet."),
        };
        // as soon as it is there again, all goes on where it was
        let about = self.helper.is_trying_again().map_or(about, gone);
        page.head(&t!("Step {} of 3: {}", number, text), about);
        page.bar.set(from + (to - from) * share.min(1.0));
        page.bar.show(true);
        if far.total != 0 {
            page.add_text(&t!("{} of {}", format::size_round(far.done), format::size_round(far.total)));
        }
        page.buttons("", t!("Stop"), Look::Plain, true);
        self.keep_question_true();
        self.ui.after(
            0.25,
            self.timer,
            when(&self.me, |app: &Self| {
                if app.step() == Step::Working {
                    app.show(Step::Working);
                }
            }),
        );
    }

    // ---- backups that lie somewhere else

    fn open_folder(&self) {
        let fields = [
            Field::new("folder", t!("Folder"), t!("Such as \\\\NAS\\Backups"), ""),
            Field::new("user", t!("User name"), "", ""),
            Field::new("password", t!("Password"), "", ""),
        ];
        fields[2].field.set_password();
        let title = t!("Backups in a shared folder");
        let still = t!("Still looking. A PC or NAS that was asleep can take a minute to answer.");
        self.open_dialog(title, t!("Show backups"), still, fields, |helper, [folder, user, password], _, _| {
            helper.in_folder(&folder, &user, &password).map(if_any)
        });
    }
    fn open_locked(&self, drive: &str) {
        let about = t!(
            "You find the recovery key in your Microsoft account, at account.microsoft.com/devices/recoverykey, or where you have saved it."
        );
        let fields = [Field::new("secret", t!("Password or recovery key"), "", about)];
        fields[0].field.set_password();
        let title = t!("Unlock drive {}", drive);
        let drive = drive.to_string();
        let still = t!("Furl unlocks the drive and then looks for backups on it. That can take a moment.");
        self.open_dialog(&title, t!("Unlock"), still, fields, move |helper, [secret], _, stop| {
            helper.unlock(&drive, &secret)?;
            // whatever is on it
            Ok(Some(helper.on_drives(stop)))
        });
    }
    fn open_server(&self) {
        let about = t!(
            "On the server, open Furl Backup and choose \"Backups of other PCs\". In the menu of your PC, choose \"Restore this PC\". Then you see the code."
        );
        let wrong = Words::new("", Type::Row.wrapped(), Tok::Bad);
        let fields = [
            Field::new("address", t!("Backup server"), t!("Name or address, such as 192.168.1.20"), ""),
            Field { field: code_field(&wrong), ..Field::new("code", t!("Code"), "", about) },
        ];
        let (address, found) = (Rc::downgrade(&fields[0].field), Rc::downgrade(&fields[0].found));
        let title = t!("Backups on a backup server");
        let still = t!("Still looking. A backup server that was asleep can take a minute to answer.");
        self.open_dialog_with(
            &wrong,
            title,
            t!("Show backups"),
            still,
            fields,
            |helper, [address, code], unknown, stop| helper.on_server(&address, &code, unknown, stop).map(if_any),
        );
        // what is found on the network meanwhile
        let helper = self.helper.clone();
        let inbox: Rc<RefCell<Option<Inbox<Vec<(String, String)>>>>> = Rc::default();
        let keep = inbox.clone();
        let made = Inbox::new(move |all: Vec<(String, String)>| {
            if let (Some(field), Some(found)) = (address.upgrade(), found.upgrade()) {
                show_servers(&field, &found, all);
            }
            keep.take();
        });
        let sender = made.sender(&*self.host());
        *inbox.borrow_mut() = Some(made);
        elsewhere(
            move || sender.send(helper.servers()),
            |work| std::thread::Builder::new().name("furl servers".into()).spawn(work).map(drop),
        );
    }
    /// Fields, and a button that looks there. It stays open until there is something, or somebody gives up. `still`: what people read if that takes longer, as nobody should think that it hangs. `open`: also gets what it calls if there is no PC with that name so far.
    fn open_dialog<const N: usize>(
        &self, title: &str, button: &str, still: &'static str, fields: [Field; N],
        open: impl Fn(&dyn Helper, [String; N], &dyn Fn(), &StopToken) -> Result<Option<Found>, String>
        + Clone
        + Send
        + 'static,
    ) {
        self.open_dialog_with(&Words::new("", Type::Row.wrapped(), Tok::Bad), title, button, still, fields, open);
    }
    /// `wrong`: where people read what is wrong, if one of the fields has something to say there as well.
    fn open_dialog_with<const N: usize>(
        &self, wrong: &Rc<Words>, title: &str, button: &str, still: &'static str, fields: [Field; N],
        open: impl Fn(&dyn Helper, [String; N], &dyn Fn(), &StopToken) -> Result<Option<Found>, String>
        + Clone
        + Send
        + 'static,
    ) {
        let dialog = Dialog::new(title, "", 480.0);
        let (body, wrong) = (Stack::new(6.0), wrong.clone());
        for x in &fields {
            body.put(16.0, &Words::new(x.name, Type::RowStrong, Tok::Text1));
            if !x.about.is_empty() {
                body.add(Words::new(x.about, Type::Row.wrapped(), Tok::Text2));
            }
            body.add(x.found.clone());
            body.add(x.field.clone()).set_tag(x.tag);
        }
        body.put(12.0, &wrong);
        dialog.set_body(body);
        let (me, shown, worker) = (self.me.clone(), Rc::downgrade(&dialog), Rc::new(LatestWorker::default()));
        let look: Rc<RefCell<Option<Rc<Button>>>> = Rc::default();
        // somebody may have made a typing mistake, and that says more than that it takes longer
        let is_unknown = Rc::new(Cell::new(false));
        let (says, knows) = (wrong.clone(), is_unknown.clone());
        let news = Inbox::new(move |()| {
            knows.set(true);
            says.set(t!("No PC with this name was found so far. Furl is still looking."), Tok::Text2);
        });
        let (its, typed) = (look.clone(), fields.each_ref().map(|x| x.field.clone()));
        let go = move || {
            let Some(app) = me.upgrade() else { return };
            let values = typed.each_ref().map(|x| x.text().trim().to_string());
            wrong.set(t!("Looking for backups..."), Tok::Text2);
            is_unknown.set(false);
            if let Some(button) = &*its.borrow() {
                button.enable(false);
            }
            let (helper, open) = (app.helper.clone(), open.clone());
            let wrong_too = wrong.clone();
            let (me, shown, wrong, its) = (me.clone(), shown.clone(), wrong.clone(), its.clone());
            let done = move |found: Result<Option<Found>, String>| {
                let (Some(app), Some(dialog)) = (me.upgrade(), shown.upgrade()) else { return };
                let why = match found {
                    Ok(Some(found)) => {
                        dialog.close();
                        return app.take_found(found);
                    }
                    Ok(None) => t!("There are no backups of a whole PC there.").to_string(),
                    Err(why) => words::of_any(&why),
                };
                app.ui.announce(&why);
                wrong.set(why, Tok::Bad);
                if let Some(button) = &*its.borrow() {
                    button.enable(true);
                }
            };
            let unknown = news.sender(&*app.host());
            let work = move |stop: &StopToken| Some(open(&*helper, values, &|| unknown.send(()), stop));
            worker.run(&*app.host(), work, done);
            let (busy, wrong, is_unknown) = (Rc::downgrade(&worker), wrong_too.clone(), is_unknown.clone());
            app.ui.after(6.0, next_id(), move || {
                if busy.upgrade().is_some_and(|worker| worker.busy()) && !is_unknown.get() {
                    wrong.set(still, Tok::Text2);
                }
            });
        };
        let ok = dialog.add_staying_button(button, Look::Accent, go);
        ok.set_tag("look");
        *look.borrow_mut() = Some(ok);
        dialog.add_button(t!("Cancel"), Look::Plain, || {}).set_tag("cancel");
        dialog.set_first_focus(&*fields[0].field);
        self.ui.open(dialog);
    }
}
/// Otherwise somebody can go on and try another place.
fn if_any(found: Found) -> Option<Found> {
    (!found.backups.is_empty() || !found.unreadable.is_empty()).then_some(found)
}
/// A field in a dialog, with a name that stays.
struct Field {
    tag: &'static str,
    name: &'static str,
    about: &'static str,
    /// What there is to choose from, if something has been found.
    found: Rc<Stack>,
    field: Rc<TextField>,
}
impl Field {
    fn new(tag: &'static str, name: &'static str, example: &'static str, about: &'static str) -> Self {
        Self { tag, name, about, found: Stack::new(4.0), field: TextField::new(name, example) }
    }
}
/// The only one is meant, unless somebody has begun to type. Of several, one can be clicked.
fn show_servers(field: &Rc<TextField>, found: &Rc<Stack>, all: Vec<(String, String)>) {
    if let [(_, address)] = &all[..]
        && field.is_empty()
    {
        field.set_text(address);
    }
    let ticks: Rc<RefCell<Vec<(String, Rc<Tick>)>>> = Rc::default();
    for (name, address) in all {
        let tick = found.add(Tick::new(true, Icon::Server, name, address.clone()));
        tick.set_on(field.text() == address);
        let (weak, field, to) = (Rc::downgrade(&ticks), Rc::downgrade(field), address.clone());
        let keep = ticks.clone();
        tick.on_click.set(move || {
            _ = &weak;
            if let Some(field) = field.upgrade() {
                field.set_text(&to);
            }
            keep.borrow().iter().for_each(|(at, tick)| tick.set_on(*at == to));
        });
        ticks.borrow_mut().push((address, tick));
    }
    found.relayout();
}
/// It is no answer of the engine, so nobody knows how far it has come.
const BROKEN: &str = "Something went wrong in Furl Backup itself. If it was writing already, the drive is incomplete, and the PC won't start from it.";
/// As long as it is there, nobody else gets one.
struct Turn(Arc<AtomicBool>);
impl Turn {
    fn take(from: &Arc<AtomicBool>) -> Option<Self> {
        (!from.swap(true, Ordering::AcqRel)).then(|| Self(from.clone()))
    }
}
impl Drop for Turn {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
/// What is gone, and what Furl does about it.
fn gone(what: Away) -> &'static str {
    match what {
        Away::Server => t!("The connection to the backup server is gone. Furl is trying to connect again."),
        Away::Folder => t!("The connection to the shared folder is gone. Furl is trying to connect again."),
        Away::Drive => t!("The drive with the backup is gone. Connect it again, and Furl goes on by itself."),
    }
}
/// The old contents of the drive are gone then.
fn is_writing(phase: Phase) -> bool {
    matches!(phase, Phase::Extracting | Phase::Testing | Phase::Finishing)
}
fn lock<T>(x: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    x.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- what is said about all that

fn icon_of(backup: &Backup) -> Icon {
    if backup.place.starts_with(r"\\") || backup.place.len() > 1 && !backup.place[1..].starts_with(':') {
        Icon::Server
    } else {
        Icon::Drive
    }
}
fn name_of(backup: &Backup) -> String {
    match &backup.pc[..] {
        "" => backup.name.clone(),
        // as Furl Backup suggests it, see `say::suggested_name`
        pc if backup.name.starts_with(&format!("{pc} - ")) => backup.name.clone(),
        pc => format!("{pc} ({})", backup.name),
    }
}
fn about_of(backup: &Backup) -> String {
    let newest = backup.versions.first().map_or(String::new(), |v| version(v, false));
    match backup.versions.len() {
        1 => t!("Only version: {}, {}", newest, backup.place),
        n => t!("Newest version: {}. {} versions, {}", newest, n, backup.place),
    }
}
fn version(v: &Saved, is_newest: bool) -> String {
    let when = say::on(v.created);
    let when = if is_newest { t!("{} (newest)", when) } else { when };
    if v.is_unusual { t!("{}, a lot of new data", when) } else { when }
}
/// `exactly`: so that nobody takes it for another one of the same model.
fn drive_name(d: &DriveInfo, exactly: bool) -> String {
    let model = if d.model.is_empty() { t!("Unknown drive").to_string() } else { d.model.clone() };
    let mut name = format!("{model}, {}", as_sold(d.size));
    if d.is_usb {
        name += ", USB";
    }
    let serial: Vec<char> = d.serial.chars().filter(|c| c.is_alphanumeric()).collect();
    if exactly && !serial.is_empty() {
        let end: String = serial[serial.len().saturating_sub(4)..].iter().collect();
        name = t!("{}, serial number ends with {}", name, end);
    }
    name
}
fn drive_about(d: &DriveInfo) -> String {
    if let Some(why) = &d.refused {
        return words::of_any(why);
    }
    let all = volumes(d);
    match &all[..] {
        "" if d.is_blank => t!("Empty").into(),
        "" => t!("Windows can't show what's on it").into(),
        all => t!("On it now: {}", all),
    }
}
/// The last time that anybody sees it.
fn what_goes(d: &DriveInfo) -> String {
    let all = volumes(d);
    match &all[..] {
        "" if d.is_blank => t!("Nothing, it's empty").into(),
        "" => t!("Something that Windows can't show").into(),
        _ => all,
    }
}
/// "D: (Photos), F:"
fn volumes(d: &DriveInfo) -> String {
    let known = d.volumes.iter().filter(|(path, label)| !path.is_empty() || !label.is_empty());
    let mut names: Vec<String> = known
        .map(|(path, label)| match (path.trim_end_matches('\\'), &label[..]) {
            ("", label) => format!("\"{label}\""),
            (path, "") => path.to_string(),
            (path, label) => format!("{path} ({label})"),
        })
        .collect();
    let nameless = d.volumes.len() - names.len();
    if nameless != 0 {
        names.push(say::nameless(nameless));
    }
    names.join(", ")
}

thread_local!(static HELPER: RefCell<Option<Arc<dyn Helper>>> = const { RefCell::new(None) });
pub fn helped_by(helper: Arc<dyn Helper>) {
    HELPER.set(Some(helper)); // `RescueApp::open` takes it from there
}
impl Program for RescueApp {
    const CLASS: PCWSTR = w!("FurlBackupStick");
    const NAME: PCWSTR = w!("Furl Backup");

    fn open(window: &WindowOf<Self>) -> Rc<Self> {
        let helper = HELPER.take().expect("whoever makes the window says who helps it");
        let language = window.options().test.then_some(words::Language::English); // whatever this Windows speaks
        Self::new(
            &window.as_host(),
            window.text().clone(),
            &Settings { theme: ThemeChoice::Light, language, ..Default::default() },
            helper,
        )
    }
    fn ui(&self) -> &Rc<Ui> {
        &self.ui
    }
    fn title_bar(&self) -> &TitleBar {
        &self.title_bar
    }
    fn theme(&self) -> Rc<Theme> {
        self.theme.borrow().clone()
    }
    fn system_theme(&self, dark: bool, contrast: bool) {
        self.use_theme(self.look.0.theme(dark, contrast));
        self.host().theme_changed(Program::theme(self).dark);
    }
    fn scale_on(&self, monitor: f32) -> f32 {
        density::scale(monitor, self.look.1)
    }
    fn back(&self) {
        self.go_back();
    }
    fn working(&self) -> bool {
        self.step() == Step::Working
    }
    /// When the window goes, the PC restarts.
    fn may_close(&self) -> bool {
        match self.step() {
            Step::Working => self.ask_to_stop(),
            Step::Done => return true,
            _ => self.ask_to_restart(),
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the pages do: two restores never write at the same time.
    #[test]
    fn only_one_has_its_turn() {
        let turn = Arc::default();
        let first = Turn::take(&turn);
        assert!(first.is_some() && Turn::take(&turn).is_none());
        drop(first);
        assert!(Turn::take(&turn).is_some());
        // also after a mistake in the middle of it
        let broken = turn.clone();
        let done = std::thread::spawn(move || {
            let _mine = Turn::take(&broken);
            panic!("a mistake on purpose");
        });
        assert!(done.join().is_err() && Turn::take(&turn).is_some());
    }
}
