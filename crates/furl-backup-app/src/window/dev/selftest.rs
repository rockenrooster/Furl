//! Drives the real window off screen, on the pretended service, and says what is wrong. Each part has a window of its own.
#[path = "selftest_stick.rs"]
mod stick;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Deref;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use furl_app::base::geom::*;
use furl_app::base::words::Language;
use furl_app::dev::drive::{Drive, Seen, cpu_seconds};
use furl_app::dev::say;
use furl_app::dev::selftest::Report;
use furl_app::dev::stage::Setup;
use furl_app::gfx::density;
use furl_app::shell::window::{Options, Program, SW_SHOWNOACTIVATE};
use furl_app::ui::text_field::TextField;
use furl_app::ui::widget::{Mods, Role, Widget, WidgetExt, key};
use furl_engine::{Keep, Rank};

use super::{SCENES, reading, stage};
use crate::model::{Command, HowFar, State, StickStep, StickTo, Update, View};
use crate::profile::{Target, What};
use crate::when::Often;
use crate::window::app::{App, Place};
use crate::window::backups::BackupsPage;
use crate::window::pretended::{self, Pretended};
use crate::window::{create, say as words};

const ALL: &[(&str, fn(&Report))] = &[
    ("basics", basics),
    ("asking", asking),
    ("resting", resting),
    ("commands", commands),
    ("new", new),
    ("own-rule", own_rule),
    ("history", history),
    ("edit", edit),
    ("mistakes", mistakes),
    ("connecting", connecting),
    ("signing-in", signing_in),
    ("others", others),
    ("usb-stick", usb_stick),
    ("silence", silence),
    ("rights", rights),
    ("keyboard", keyboard),
    ("reader", reader),
    ("sizes", sizes),
    ("closing", closing),
    ("on-a-server", on_a_server),
    ("tested", tested),
    ("existing", existing),
    ("reading", reading::reads),
    ("reading-broken-lines", reading::broken_lines),
    ("reading-words", reading::words_fit),
    ("stick", stick::pages),
    ("stick-keyboard", stick::keyboard),
    ("stick-keyboard-used", stick::keyboard_used_drive),
    ("stick-keyboard-elsewhere", stick::keyboard_elsewhere),
    ("stick-not-blank", stick::not_blank),
    ("stick-other-version", stick::other_version),
    ("stick-other-drives", stick::other_drives),
    ("usb-stick-late", usb_stick_late),
    ("stick-asleep-server", |r| stick::asleep(r, "on-server")),
    ("stick-asleep-folder", |r| stick::asleep(r, "in-folder")),
    ("stick-asleep-drive", |r| stick::asleep(r, "locked")),
    ("stick-elsewhere", stick::elsewhere),
    ("stick-closing", stick::closing),
    ("stick-words", stick::words_fit),
    ("stick-late-plan", stick::late_plan),
    ("stick-two-plans", stick::two_plans),
    ("stick-slow-drives", stick::slow_drives),
    ("stick-enter", stick::enter),
    ("stick-close-after-failure", stick::close_after_failure),
    ("stick-stop-too-late", stick::stop_too_late),
    ("stick-broken-restore", stick::broken_restore),
    ("stick-only-the-backup-drive", stick::only_the_backup_drive),
    ("stick-on-the-drive", stick::on_the_drive),
    ("words", |r| words_fit(r, 1.0, false, Language::English)),
    ("words-125", |r| words_fit(r, 1.25, false, Language::English)),
    ("words-150", |r| words_fit(r, 1.5, false, Language::English)),
    ("words-300", |r| words_fit(r, 3.0, false, Language::English)),
    ("words-compact", |r| words_fit(r, 1.0, true, Language::English)),
    ("words-compact-150", |r| words_fit(r, 1.5, true, Language::English)),
    ("words-chinese", |r| words_fit(r, 1.0, false, Language::Chinese)),
    ("words-chinese-compact", |r| words_fit(r, 1.5, true, Language::Chinese)),
];

pub fn run(arguments: &[String]) -> i32 {
    if arguments.iter().any(|x| x == "--names") {
        ALL.iter().for_each(|x| say(x.0));
        return 0;
    }
    let only = arguments.iter().position(|x| x == "--only").and_then(|i| arguments.get(i + 1));
    let (r, start) = (Report::default(), Instant::now());
    ALL.iter().filter(|x| only.is_none_or(|only| only == x.0)).for_each(|x| (x.1)(&r));
    let (passed, failed) = r.counts();
    say(&format!("\n{passed} passed, {failed} failed, {:.0} s", start.elapsed().as_secs_f64()));
    i32::from(failed != 0 || passed == 0)
}

struct Test<'a> {
    drive: Drive<'a, App>,
    service: Arc<Pretended>,
}
impl<'a> Deref for Test<'a> {
    type Target = Drive<'a, App>;
    fn deref(&self) -> &Self::Target {
        &self.drive
    }
}
impl<'a> Test<'a> {
    fn new(r: &'a Report, name: &str, view: View) -> Self {
        r.section(name);
        let service = Arc::new(Pretended::new(view));
        let options = Options { test: true, settings: Some(PathBuf::from("no such file")), ..Default::default() };
        let window = create(options, service.clone()).expect("a window");
        let t = Self { drive: Drive::new(r, window), service };
        t.window().show(SW_SHOWNOACTIVATE);
        t.answered();
        t.pause(0.3);
        t
    }
    /// Until the service has answered everything.
    fn answered(&self) {
        self.until(10.0, || self.app().is_idle());
    }
    /// What the service says from now on.
    fn news(&self, f: impl FnOnce(&mut View)) {
        self.service.change(f);
        self.app().look();
        self.answered();
        self.pause(0.05);
    }
    fn told(&self) -> Vec<Command> {
        std::mem::take(&mut *self.service.told.lock().unwrap())
    }
    fn looks(&self) -> u32 {
        self.service.looks.load(Ordering::Relaxed)
    }
    fn go(&self, place: Place) {
        self.app().show(place);
        self.pause(0.3);
    }
    /// Clicks on this, and waits for what comes of it.
    fn do_it(&self, tag: &str) {
        self.click(tag);
        self.answered();
        self.pause(0.3);
    }
    /// Opens a menu and takes the entry that is called like this, or begins with it. What a long page has further down comes into view first, as with the Tab key: nobody can click on what is below the edge.
    fn choose(&self, tag: &str, entry: &str) -> bool {
        let field = self.find(tag);
        field.reveal(field.rect());
        self.pause(0.5);
        self.click(tag);
        self.pause(0.2);
        let found = self.app().ui().top().and_then(|menu| {
            let is_it = |i: &usize| menu.item(*i).name == entry;
            let i =
                menu.items().find(is_it).or_else(|| menu.items().find(|&i| menu.item(i).name.starts_with(entry)))?;
            menu.item(i).enabled.then(|| menu.item(i).rect.centre())
        });
        if let Some(at) = found {
            self.click_at(at);
        }
        self.pause(0.2);
        self.answered();
        found.is_some()
    }
    fn fill(&self, tag: &str, text: &str) {
        self.click(tag);
        self.find(tag).as_a::<TextField>().expect("a field").select_all();
        self.type_in(text);
    }
    fn modal(&self) -> bool {
        self.app().ui().modal()
    }
    fn dialog(&self) -> String {
        self.app().ui().top().map_or(String::new(), |d| format!("{}|{}", d.label(), d.value()))
    }
    /// All words on the page, and in what lies above it.
    fn text(&self) -> String {
        fn walk(w: &Rc<dyn Widget>, out: &mut String) {
            if w.visible() {
                *out += &w.label();
                *out += "\n";
                w.children().iter().for_each(|child| walk(child, out));
            }
        }
        let (ui, mut out) = (self.app().ui(), String::new());
        ui.layout_now();
        ui.view().iter().chain(&ui.strip()).for_each(|root| walk(root, &mut out));
        ui.top().into_iter().for_each(|top| walk(&(top as Rc<dyn Widget>), &mut out));
        out
    }
    fn says(&self, what: &str) -> bool {
        self.text().contains(what)
    }
    fn card(&self, i: usize) -> Rc<crate::window::backups::Card> {
        self.app().page_as::<BackupsPage>().and_then(|page| page.card(i)).expect("there is such a card")
    }
}

fn basics(r: &Report) {
    let t = Test::new(r, "The window", pretended::usual_view());
    r.check(t.window().frames() > 0, "it draws");
    r.check(t.app().place() == Place::Backups && !t.find("settings").rect().is_empty(), "it begins with the backups");
    for words in [
        "Whole PC. Drive C: and everything Windows needs to start, to server \"Attic\". Backed up today at",
        "23 versions, 214 GB",
        "Backing up, 41%. 1.2 GB of 2.9 GB",
        "No backup for 4 days. The backup isn't there any more. If it's on another drive, connect that drive",
        "Paused. Last backup on",
        "Next: Whole PC, tomorrow at",
    ] {
        r.check(t.says(words), format!("it says: {words}"));
    }
    t.click("settings");
    t.pause(0.2);
    t.key(key::DOWN);
    t.key(key::DOWN);
    t.key(key::DOWN);
    t.key(key::ENTER);
    t.pause(0.3);
    r.check(t.dialog().starts_with("Furl Backup 1."), "the menu has About, with the version");
    t.key(key::ESCAPE);
    t.pause(0.3);
    let newer = Update { version: "1.9.0".into(), is_coming: false, why: None };
    t.news(|v| v.update = Some(newer.clone()));
    r.check(t.says("Furl 1.9.0 is available") && t.has_visible("update"), "a newer version stands above the page");
    t.news(|v| v.problem = Some("Nothing works.".into()));
    r.check(t.has_visible("update") && t.says("Nothing works."), "with what is wrong, as it may put that right");
    t.news(|v| v.update.as_mut().unwrap().is_coming = true);
    r.check(!t.has_visible("update") && t.says("Nothing works."), "which stays there until it has come");
    t.news(|v| v.update = Some(newer.clone()));
    t.news(|v| v.problem = None);
    t.click("update");
    t.pause(0.5);
    r.check(
        t.says("as soon as no backup is running") && !t.has_visible("update"),
        "it comes when there is time for it",
    );
    t.news(|v| v.update = Some(newer.clone()));
    t.pause(0.3);
    t.click("later");
    t.pause(0.3);
    r.check(!t.says("1.9.0"), "or later");
    t.news(|v| v.update = Some(Update { version: "1.9.1".into(), ..newer.clone() }));
    r.check(t.says("Furl 1.9.1 is available"), "and the next one is news again");
    t.news(|v| v.update = None);
    t.told();
    r.check(t.choose("settings", "Install updates automatically"), "the menu has a switch for updates");
    t.answered();
    r.check(t.told() == [Command::UpdateItself { on: true }], "which is off until somebody wants that");
    let (before, card) = (t.card(0).id(), t.card(0));
    t.app().ui().focus(Some(&card.open.this()), true);
    t.news(|v| {
        v.backups.remove(1);
        v.backups[0].size = Some(1 << 40);
    });
    let kept = t.card(0).id() == before && t.app().ui().has_focus(card.open.id());
    r.check(kept && t.says("1.0 TB") && !t.says("Documents"), "news change the cards, and the focus stays");
    t.news(|v| v.problem = Some("Nothing works.".into()));
    t.pause(0.3);
    r.check(t.says("Nothing works."), "what is wrong with everything stands above the page");
    t.news(|v| v.backups.clear());
    r.check(!t.says("No backups yet") && !t.has_visible("new"), "and then nobody says that there are no backups");
    t.news(|v| v.problem = None);
    t.pause(0.3);
    r.check(!t.says("Nothing works.") && t.says("No backups yet") && t.has_visible("new"), "until it is over");
}

/// The window never waits for the service.
fn asking(r: &Report) {
    use furl_app::dev::drive::messages::*;
    let t = Test::new(r, "Asking the service", pretended::usual_view());
    let before = t.looks();
    t.pause(4.0);
    let asked = t.looks() - before;
    r.check((3..=5).contains(&asked), format!("it asks about once a second ({asked} times in 4 s)"));
    t.send(WM_SIZE, SIZE_MINIMIZED as usize, LPARAM(0));
    t.pause(0.3);
    let before = t.looks();
    t.pause(2.5);
    r.check(t.looks() == before, "but not while it is minimized");
    t.send(WM_SIZE, SIZE_RESTORED as usize, LPARAM(0));
    t.pause(0.3);
    r.check(t.looks() > before, "and at once when it is back");
    t.service.patience.store(1500, Ordering::Relaxed);
    t.app().look();
    t.longest.set((0.0, 0));
    t.click("more");
    t.pause(0.3);
    r.check(t.modal() && !t.app().is_idle(), "a menu opens while the service takes its time");
    t.key(key::ESCAPE);
    t.click("main");
    t.pause(2.0);
    let longest = t.longest.get().0;
    r.check(longest < 0.12, format!("the window was never deaf for longer than {:.0} ms", longest * 1000.0));
    t.until(8.0, || t.app().is_idle());
    r.check(t.told().len() == 1, "and what was clicked has arrived");
}

fn resting(r: &Report) {
    let mut view = pretended::usual_view();
    view.backups.iter_mut().for_each(|b| b.state = State::Good);
    let t = Test::new(r, "Doing nothing", view);
    for (place, name) in [(Place::Backups, "the backups"), (Place::Edit, "a new backup"), (Place::Others, "other PCs")]
    {
        if place == Place::Edit {
            t.app().edit(None)
        } else {
            t.app().show(place)
        }
        t.pause(1.5);
        // another minute is a reason to look at all words again
        let (mut frames, mut used) = (1, 1.0);
        for _ in 0..3 {
            if frames == 0 && used < 0.05 {
                break;
            }
            (frames, used) = (t.window().frames(), cpu_seconds());
            t.pause(3.0);
            (frames, used) = (t.window().frames() - frames, cpu_seconds() - used);
        }
        r.check(frames == 0 && used < 0.05, format!("{name}: {frames} frames and {:.0} ms in 3 s", used * 1000.0));
    }
}

/// What lies on a server can be opened from here, and the service has nothing to do with that.
fn on_a_server(r: &Report) {
    let t = Test::new(r, "Opening a backup on a server", pretended::usual_view());
    r.check(t.card(0).open.enabled(), "it can be opened from here");
    // he has only set up number 3
    t.news(|v| v.may_change = false);
    t.click_at(t.card(0).open.rect().centre());
    t.pause(0.3);
    r.check(t.dialog().contains("the person who set up this backup can open it"), "but not by everybody");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.told().is_empty(), "and the service hears nothing of it");
}
/// Whether a backup is still good, and nobody may take "unchanged" for "tested".
fn tested(r: &Report) {
    let t = Test::new(r, "What is known about tests", pretended::tested());
    let says = |i: usize| t.card(i).label();
    r.check(says(0).contains("Not tested yet"), "one that nobody has tested says so");
    r.check(says(1).contains("Every file was tested today") && !says(1).contains("unchanged"), "one that is new");
    r.check(
        says(2).contains("Every file was tested on") && says(2).contains("The saved data was unchanged on"),
        "a month later both are there, each by its name",
    );
    let only_read = says(3).contains("unchanged on") && says(3).contains("Not every file has been tested yet");
    r.check(only_read && !says(3).contains("was tested"), "one that was only read never counts as tested");
    r.check(says(4).contains("Testing every file, 42%") && says(5).contains("unchanged, 7%"), "and what is going on");
    let all_tell = (6..9).all(|i| says(i).contains("Part of this backup is damaged"));
    r.check(all_tell && says(6).contains("Damage was found on"), "damage stands in place of when it was made");
    r.check(t.card(6).damaged.text() == "3 damaged files", "with a button that leads to it");
    let found =
        says(9).contains("Part of this backup is damaged") && says(9).contains("Damage was found during a backup");
    r.check(found && t.card(9).damaged.text() == "What's damaged?", "also if a backup has come across it");

    t.news(|v| v.backups.retain(|x| x.profile.id == 7));
    t.pause(0.3);
    t.click("damaged");
    t.pause(0.4);
    let text = t.dialog();
    r.check(text.contains("can't read these files") && text.contains("on another drive"), "people read what to do");
    t.key(key::ESCAPE);
    t.pause(0.3);
    // the names of files can be those of other people
    t.news(|v| v.may_change = false);
    t.click("damaged");
    t.pause(0.4);
    r.check(t.dialog().contains("administrator rights"), "but not everybody gets to see which files");
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.news(|v| v.backups[0].state = State::Running(HowFar::default()));
    r.check(!t.card(0).damaged.visible() && !t.card(0).label().contains("Damage"), "a backup that runs says enough");
}
fn commands(r: &Report) {
    let t = Test::new(r, "What people do with a backup", pretended::usual_view());
    t.service.patience.store(200, Ordering::Relaxed);
    t.click("main");
    r.check(!t.card(0).main.enabled(), "the button is off until the service has answered");
    t.click_at(t.card(0).main.rect().centre());
    t.answered();
    t.service.patience.store(0, Ordering::Relaxed);
    r.check(t.told() == [Command::BackUpNow { id: 1 }], "so a second click does nothing");
    r.check(t.card(0).main.text() == "Stop" && t.card(0).main.enabled(), "and it becomes Stop");
    t.do_it("main");
    r.check(t.told() == [Command::Stop { id: 1 }] && t.card(0).main.text() == "Back up now", "which stops it");
    t.click_at(t.card(3).main.rect().centre());
    t.answered();
    t.pause(0.1);
    let resumed = matches!(&t.told()[..], [Command::Set(p)] if p.id == 4 && !p.paused && p.name == "Music");
    r.check(resumed && t.card(3).main.text() == "Back up now", "Resume goes on with a paused one");
    let paused = t.choose("more", "Pause");
    let set =
        matches!(&t.told()[..], [Command::Set(p)] if p.id == 1 && p.paused && p.owner == 1 && p.file == "Whole PC");
    r.check(paused && set, "Pause sends the same backup, and nothing else of it has changed");
    t.choose("more", "Remove");
    r.check(t.dialog().contains("stay on the server \"Attic\""), "before removing, people hear where the files stay");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.told().is_empty() && t.card(0).main.text() == "Resume", "Escape removes nothing");
    t.choose("more", "Remove");
    t.do_it("yes");
    r.check(t.told() == [Command::Remove { id: 1 }] && !t.says("Whole PC. Drive"), "and Remove removes it");
    *t.service.refuses.lock().unwrap() = Some("The disk is gone.".into());
    t.do_it("main");
    r.check(t.dialog() == "The backup didn't stop|The disk is gone.", "what the service refuses, it says");
    t.key(key::ENTER);
    t.pause(0.3);
    t.news(|v| *v = pretended::many(30));
    r.check(!t.card(0).open.enabled() && t.card(1).open.enabled(), "a backup that can't be reached can't be opened");
    t.app().open_archive(r"Q:\not there\x.furl", "Q:");
    t.until(5.0, || t.modal());
    r.check(t.dialog().contains("Q: can't be reached."), "one that is gone meanwhile says so");
    t.key(key::ENTER);
    t.pause(0.3);
    let card = t.card(9);
    t.app().ui().focus(Some(&card.skipped.this()), true);
    t.pause(0.5);
    t.key(key::ENTER);
    t.pause(0.3);
    r.check(t.dialog().starts_with("214 files skipped|"), "skipped files can be seen");
    t.key(key::ESCAPE);
    t.pause(0.3);
    let card = t.card(1);
    t.app().ui().focus(Some(&card.links.this()), true);
    t.pause(0.5);
    t.key(key::ENTER);
    t.pause(0.3);
    r.check(t.dialog().starts_with("3 links weren't followed|"), "and so can links");
}

fn new(r: &Report) {
    let t = Test::new(r, "A new backup", pretended::many(0));
    t.do_it("new");
    r.check(t.app().place() == Place::Edit && t.find("save").enabled(), "good answers are filled in");
    t.do_it("save");
    let told = t.told();
    let [Command::Set(p)] = &told[..] else {
        r.check(false, format!("it is sent: {told:?}"));
        return;
    };
    let whole = p.what == What::Drives(vec![r"C:\".into()])
        && matches!(&p.target, Target::Server { name, .. } if name == "Attic")
        && p.often == Often::At { hour: 21, minute: 0, on: [true; 7] };
    r.check(
        p.id == 0 && p.problem().is_none() && whole && p.name == "Desktop - Whole PC",
        "the whole PC to the server, daily",
    );
    r.check(
        t.app().place() == Place::Backups && t.says("Desktop - Whole PC. Drive C:"),
        "and then it is on the first page",
    );

    t.do_it("new");
    r.check(t.says("Name") && t.value("name") == "Desktop - Whole PC 2", "the next one gets another name by itself");
    let tick = t.every(|w| w.label().starts_with("Games (G:)")).pop().expect("a drive");
    t.app().ui().focus(Some(&tick), true);
    t.news(|v| v.drives.iter_mut().for_each(|d| d.used += 1 << 30));
    r.check(t.app().ui().has_focus(tick.id()), "while drives fill up, the focus stays where it is");
    t.news(|v| _ = v.drives.pop());
    r.check(!t.says("Games (G:)"), "a drive that is gone is not there any more");
    t.find("kind").select_item(1);
    t.pause(0.1);
    r.check(
        !t.find("save").enabled() && t.find("save").tooltip() == "Choose what to back up.",
        "the button says why it is off",
    );
    let page = t.app().page_as::<super::super::edit::EditPage>().expect("the form");
    page.add_paths(vec![r"D:\Work".into(), r"D:\Photos".into(), r"d:\work\".into()]);
    t.pause(0.2);
    r.check(
        t.value("name") == "Desktop - Work" && t.says(r"D:\Photos"),
        "files and folders, each only once, and the first gives the name",
    );
    page.add_paths(vec![r"D:\x".into()]);
    t.pause(0.1);
    let cross = t.every(|w| w.label() == r"Remove D:\x").pop().expect("a cross");
    t.click_at(cross.rect().centre());
    t.pause(0.2);
    r.check(!t.says(r"D:\x"), "one can be taken away again");
    t.fill("name", "Büro");
    t.find("to").select_item(1);
    t.pause(0.1);
    t.fill("folder", r"E:\Backups");
    let menus = t.choose("rhythm", "On some days");
    t.pause(0.1);
    t.click_at(t.every(|w| w.role() == Role::Toggle).first().expect("seven days").rect().centre());
    t.fill("time", "6:30 am");
    let menus = menus
        && t.choose("keep", "7 days, 4 weeks")
        && t.choose("cpu", "Normal")
        && t.choose("disk", "Low")
        && t.choose("threads", "1");
    r.check(menus, "the menus can be used");
    r.check(!t.has_visible("network"), "a limit for the network is only offered for a server");
    t.do_it("save");
    let mut told = t.told();
    let looked = told.len();
    told.retain(|x| !matches!(x, Command::FindExisting { at } if *at == Target::Folder(r"E:\Backups".into())));
    r.check(looked == told.len() + 1, "once, somebody has looked for backups that are in that folder already");
    let [Command::Set(p)] = &told[..] else {
        r.check(false, format!("it is sent: {told:?}"));
        return;
    };
    r.check(
        p.what == What::Files(vec![r"D:\Work".into(), r"D:\Photos".into()])
            && p.target == Target::Folder(r"E:\Backups".into())
            && p.often == Often::At { hour: 6, minute: 30, on: [false, true, true, true, true, false, false] }
            && p.keep == Some(Keep { days: 7, weeks: 4, ..Default::default() })
            && (p.cpu, p.disk, p.threads, p.most_mb) == (Rank::Normal, Rank::Low, 1, 0)
            && (&p.name[..], &p.file[..]) == ("Büro", "Büro"),
        format!("everything arrives as it was chosen: {p:?}"),
    );
}

/// A backup of another PC, or of this one before Windows was installed again.
fn existing(r: &Report) {
    let t = Test::new(r, "Continuing a backup", pretended::usual_view());
    t.do_it("new");
    t.find("to").select_item(1);
    t.pause(0.1);
    t.fill("folder", r"F:\Nothing");
    t.pause(1.2);
    r.check(t.every(|w| w.tag() == "existing").is_empty(), "nothing is there in most folders");
    t.fill("folder", r"F:\Old backups");
    t.pause(1.2);
    let all = || t.every(|w| w.tag() == "existing");
    t.until(8.0, || all().len() == 3);
    r.check(all().len() == 3 && !all()[2].enabled(), "the backups are listed, and some can't be continued");
    all()[1].click();
    t.pause(0.2);
    // this PC has one called "Documents and photos" as well
    let is_filled = t.value("name") == "Desktop - Documents and photos" && t.says("It has Documents, Photos.");
    r.check(is_filled, "one fills in the page, with a name that no backup here has");
    all()[0].click();
    t.pause(0.2);
    r.check(
        t.value("name") == "Laptop - Whole PC" && t.says("a stricter rule deletes some of them"),
        "so does the other",
    );
    t.told();
    t.do_it("save");
    r.check(
        t.dialog().contains("Does Laptop still use this backup?") && t.told().is_empty(),
        "nobody takes it by mistake",
    );
    t.do_it("start-new");
    t.pause(0.2);
    r.check(t.value("name") != "Laptop - Whole PC", "then it's a new one after all");
    all()[0].click();
    t.pause(0.2);
    t.do_it("save");
    t.do_it("continue");
    let told = t.told();
    let is_it = matches!(&told[..], [Command::Continue { profile, pc, file }] if pc == "Laptop" && file == "Laptop - Whole PC" && profile.what == What::Drives(vec![r"C:\".into()]));
    r.check(is_it, format!("or the service hears which one: {told:?}"));
}

/// A rule for old versions that isn't in the menu.
fn own_rule(r: &Report) {
    let t = Test::new(r, "An own rule for old versions", pretended::usual_view());
    t.do_it("new");
    t.find("to").select_item(1);
    t.pause(0.1);
    t.fill("folder", r"E:\Backups");
    r.check(t.choose("keep", "Custom...") && t.modal(), "the menu has it");
    r.check(
        ["7", "4", "12"] == ["keep-days", "keep-weeks", "keep-months"].map(|x| t.value(x)),
        "it begins with what there is",
    );
    r.check(t.says("Keeps up to 23 versions."), "and says how much that is");
    for tag in ["keep-days", "keep-weeks", "keep-months"] {
        t.fill(tag, "0");
    }
    r.check(!t.find("use-rule").enabled() && t.says("Choose for how many days"), "nothing at all isn't a rule");
    t.fill("keep-last", "5");
    r.check(!t.find("use-rule").enabled(), "nor is a number of versions alone");
    t.fill("keep-days", "x");
    r.check(!t.find("use-rule").enabled() && t.says("Only type whole numbers"), "nor something else");
    t.fill("keep-days", "14");
    t.fill("keep-years", "3");
    r.check(t.says("Keeps up to 22 versions."), "now it is one");
    t.do_it("use-rule");
    r.check(!t.modal() && t.says("5 newest versions, 14 days, 3 years"), "the page has it");
    r.check(t.choose("keep", "5 newest versions"), "and so has the menu, like any other");
    t.choose("keep", "Custom...");
    t.fill("keep-days", "99");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(!t.modal() && t.says("5 newest versions, 14 days, 3 years"), "Escape changes nothing");
    t.do_it("save");
    let keep = Some(Keep { last: 5, days: 14, years: 3, ..Default::default() });
    let mut told = t.told();
    // it also looks whether there are backups already
    told.retain(|x| !matches!(x, Command::FindExisting { .. }));
    r.check(matches!(&told[..], [Command::Set(p)] if p.keep == keep), format!("it is sent like that: {told:?}"));
}
/// The same for the backups of all PCs, which begins with what the server has.
fn own_rule_of_the_server(r: &Report, t: &Test) {
    r.check(t.choose("keep", "Custom...") && t.dialog().contains("all your PCs"), "it says whom it goes for");
    t.fill("keep-months", "6");
    t.do_it("use-rule");
    let told = t.told();
    let keep = Keep { days: 7, weeks: 4, months: 6, ..Default::default() };
    r.check(matches!(&told[..], [Command::SetRule { keep: k, .. }] if *k == keep), format!("an own rule: {told:?}"));
    t.choose("keep", "7 days, 4 weeks, 12 months");
    r.check(t.told().len() == 1, "and back");
}

fn history(r: &Report) {
    let t = Test::new(r, "The history of a backup", pretended::usual_view());
    r.check(t.choose("more", "History") && t.app().place() == Place::History, "the menu has it");
    r.check(
        t.says("History of Whole PC") && t.says("good backups in the last 30 days"),
        "with its name and its numbers",
    );
    r.check(t.says("connect that drive") && t.says("Stopped"), "and what went wrong");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.app().place() == Place::Backups, "Escape leads back");
    // whoever wonders about the status clicks there
    let head = t.card(1).status_at();
    t.click_at(head);
    t.answered();
    r.check(t.app().place() == Place::History && t.says("Nothing yet."), "so does a click on the status");
}
fn edit(r: &Report) {
    let t = Test::new(r, "Changing a backup", pretended::usual_view());
    t.news(|v| {
        let p = &mut v.backups[0].profile;
        (p.owner, p.file, p.exclude, p.most_mb) = (77, "first name".into(), vec!["*.tmp".into()], 25);
        p.often = Often::Hours(5);
    });
    let before = t.app().view().unwrap().backups[0].profile.clone();
    t.choose("more", "Edit");
    r.check(t.says("Edit backup") && t.says("Every 5 hours") && t.says("25 MB/s"), "the form has what there is");
    t.do_it("save");
    r.check(t.told() == [Command::Set(Box::new(before.clone()))], "saved without a change, nothing has changed");
    t.choose("more", "Edit");
    t.fill("name", "Nightly");
    t.choose("rhythm", "Every day");
    t.do_it("save");
    let want = crate::profile::Profile {
        name: "Nightly".into(),
        often: Often::At { hour: 21, minute: 0, on: [true; 7] },
        ..before
    };
    r.check(
        t.told() == [Command::Set(Box::new(want))],
        "only what was changed is another, and the file keeps its name",
    );
    t.choose("more", "Edit");
    t.find("to").select_item(1);
    t.fill("folder", r"E:\x");
    r.check(t.says("saves everything again at the new place"), "another place means a new beginning");
    *t.service.refuses.lock().unwrap() = Some("Not now.".into());
    t.told();
    t.do_it("save");
    let stays = t.dialog() == "The backup wasn't saved|Not now." && t.app().place() == Place::Edit;
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(
        stays && t.value("folder") == r"E:\x" && t.find("save").enabled(),
        "if it is refused, the form is as it was",
    );
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.told();
    r.check(t.app().place() == Place::Backups, "Escape goes back");
}

fn mistakes(r: &Report) {
    let t = Test::new(r, "Mistakes in the form", pretended::usual_view());
    t.do_it("new");
    let here = |why: &str| {
        t.pause(0.05);
        // at the field and at the button
        let text = t.text();
        text.matches(why).count() == 2 && !t.find("save").enabled() && t.find("save").tooltip().contains(why)
    };
    t.fill("name", "a/b");
    r.check(here("Give the backup a name that can also be the name of a file."), "a name that no file can have");
    t.fill("name", "WHOLE pc");
    r.check(here("already has this name at the same place"), "a name that is taken");
    t.fill("name", "Fine");
    r.check(t.find("save").enabled() && !t.says("Give the backup"), "a good one");
    t.fill("time", "25:00");
    r.check(here("Choose a time of day."), "no time of day");
    t.fill("time", "0:15");
    r.check(t.find("save").enabled(), "a good one");
    t.find("to").select_item(1);
    t.pause(0.05);
    let text = t.text();
    let quiet = text.matches("Choose a folder for the backup.").count() == 1;
    r.check(quiet && !t.find("save").enabled(), "what nobody has filled in yet is no mistake, only the button says it");
    t.fill("folder", r"C:\Backups");
    r.check(here("The backup can't be on a drive that it contains."), "a backup in itself");
    t.fill("folder", r"E:\Backups");
    r.check(t.find("save").enabled(), "a good one");
    t.choose("rhythm", "On some days");
    for day in t.every(|w| w.role() == Role::Toggle).iter().take(5) {
        t.click_at(day.rect().centre());
    }
    r.check(here("Choose at least one day of the week."), "no day at all");
}

fn connecting(r: &Report) {
    let t = Test::new(r, "Connecting to a server", View { servers: Vec::new(), ..pretended::many(0) });
    t.do_it("new");
    t.find("to").select_item(0);
    t.pause(0.1);
    r.check(t.choose("server", "Connect to another server"), "the field for the server offers it");
    t.pause(0.3);
    let found = t.says("Attic") && t.says("192.168.1.31:47820");
    r.check(t.told() == [Command::FindServers] && found, "servers on the network are listed");
    r.check(!t.find("connect").enabled(), "it needs a server and a code");
    let office = t.every(|w| w.label().starts_with("Office")).pop().expect("the second one");
    t.click_at(office.rect().centre());
    t.type_in("abcd");
    r.check(
        t.value("address") == "192.168.1.31:47820" && t.value("code") == "ABCD-",
        "a click takes one and goes to the code, which gets its capitals and its dash by itself",
    );
    t.key(key::ENTER);
    t.answered();
    r.check(t.modal() && t.says("This code isn't right."), "a wrong code is said in the dialog");
    t.key(key::BACK);
    t.type_in("-e0");
    r.check(
        t.value("code") == "ABCE-" && t.says("A code never has the letters I and O"),
        "what no code has isn't taken",
    );
    t.key(key::LEFT);
    t.key(key::LEFT);
    t.type_in("x");
    r.check(t.value("code") == "ABCX-E" && !t.says("A code never has"), "and something in the middle can be changed");
    let paste = |text: &str| {
        t.app().ui().host().set_clipboard(text);
        t.chord(key::of('V'), Mods::CTRL);
        t.value("code")
    };
    r.check(
        paste("This is no code") == "ABCX-E" && t.says("There's no code in what you've pasted."),
        "nor any other text",
    );
    r.check(paste("Code: k7qf 2mxr\r\n") == "K7QF-2MXR", "but the code in a whole line");
    t.chord(key::of('Z'), Mods::CTRL);
    r.check(t.value("code") == "ABCX-E", "which can be undone");
    t.fill("code", " K7QF-2MXR ");
    r.check(!t.says("This code isn't right."), "and no longer when it is changed");
    t.told();
    t.do_it("connect");
    let told = Command::Connect { address: "192.168.1.31:47820".into(), code: "K7QF-2MXR".into() };
    r.check(t.told() == [told] && !t.modal(), "the right one connects");
    t.pause(0.2);
    r.check(
        t.says("Backup server: Office, 900 GB free") && t.says("The server decides: 7 days"),
        "and the new server is chosen",
    );
    r.check(t.choose("server", "Disconnect from Office"), "it can be disconnected again");
    r.check(t.dialog().contains("The backups on Office stay there."), "which says that the backups stay");
    t.told();
    t.do_it("yes");
    let gone = matches!(&t.told()[..], [Command::Disconnect { .. }]) && t.says("Backup server: Choose a server");
    r.check(gone && !t.find("save").enabled(), "and then another one has to be chosen");
}

fn signing_in(r: &Report) {
    let t = Test::new(r, "A folder of another PC that needs a password", pretended::usual_view());
    let closed = |on: bool| *t.service.closed.lock().unwrap() = on.then(|| "NAS".into());
    closed(true);
    let edit = || {
        t.app().edit(Some(t.app().view().unwrap().backups[3].profile.clone()));
        t.pause(0.3);
        t.told();
        t.do_it("save");
    };
    edit();
    r.check(t.dialog().starts_with("Sign in to NAS|NAS doesn't let Furl Backup"), "it asks for a name and a password");
    r.check(!t.find("sign-in").enabled(), "not without a name");
    t.type_in("Mara");
    t.key(key::TAB);
    t.type_in("wrong");
    r.check(t.find("password").value().is_empty(), "nobody can read the password, no screen reader either");
    t.told();
    t.key(key::ENTER);
    t.answered();
    t.pause(0.2);
    let sent = |password: &str| Command::SignIn {
        folder: r"\\NAS\Backup".into(),
        user: "Mara".into(),
        password: password.into(),
    };
    r.check(t.told() == [sent("wrong")], "Enter sends both, with the folder of the backup");
    let field = t.find("password");
    let is_empty = field.as_a::<TextField>().is_some_and(|x| x.is_empty());
    r.check(
        t.says("or the password isn't right.") && is_empty && t.app().ui().has_focus(field.id()),
        "a wrong one is said and gone",
    );
    t.type_in("right");
    t.key(key::ENTER);
    t.until(5.0, || t.app().place() == Place::Backups);
    t.answered();
    t.pause(0.3);
    let told = t.told();
    r.check(
        matches!(&told[..], [Command::SignIn { .. }, Command::Set(p)] if p.id == 4),
        "then the backup is saved by itself",
    );
    r.check(!t.modal() && t.app().place() == Place::Backups, "and that was all");

    closed(true);
    edit();
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.app().place() == Place::Edit && t.find("save").enabled() && !t.modal(), "Escape goes back to the form");
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.told();
    t.click_at(t.card(3).main.rect().centre());
    t.answered();
    t.pause(0.3);
    r.check(
        t.dialog().starts_with("Sign in to NAS|") && !t.card(3).main.enabled(),
        "the same when a paused one goes on",
    );
    t.key(key::ESCAPE);
    t.answered();
    t.pause(0.3);
    r.check(
        t.card(3).main.enabled() && t.card(3).main.text() == "Resume" && t.told().len() == 1,
        "and it stays as it was",
    );
}

fn others(r: &Report) {
    let t = Test::new(r, "Backups of other PCs", pretended::keeps_others_with_trouble());
    r.check(
        t.says("Backups of other PCs, something needs a look"),
        "the first page says that something is wrong there",
    );
    t.do_it("others");
    let text = t.text();
    let first = |name: &str| text.find(&format!("{name}. ")).unwrap_or(usize::MAX);
    r.check(first("Accounting") < first("Laptop of") && first("Workshop") < first("Desktop"), "the worst comes first");
    r.check(t.says("Somebody may have encrypted the files on Accounting. Nothing was deleted"), "what unusual means");
    t.do_it("fine");
    r.check(t.modal() && t.told().is_empty(), "\"It's fine\" asks once");
    t.do_it("yes");
    let confirm = Command::Confirm { fingerprint: "f-Accounting".into(), backup: "Shared files".into(), version: 31 };
    r.check(t.told() == [confirm] && !t.says("encrypted the files on Accounting"), "and then it is");
    r.check(t.says("has less than half of the files of the one before"), "the other kind of unusual");
    t.do_it("fine");
    r.check(t.dialog().contains("why files are gone from Kitchen"), "which has other words");
    t.do_it("yes");
    r.check(t.told().len() == 1 && !t.says("Unusual backup"), "and then that is fine, too");
    t.do_it("seen");
    let seen = Command::Confirm {
        fingerprint: "f-Laptop of the new colleague".into(),
        backup: "Documents".into(),
        version: 0,
    };
    r.check(t.told() == [seen] && !t.says("Problem with a backup"), "a damaged backup can be put aside");
    r.check(
        t.says("The Windows firewall didn't let the backup server in."),
        "what keeps all PCs from saving stands there",
    );
    t.do_it("invite");
    r.check(
        t.told() == [Command::Invite] && t.says("K 7 Q F - 2 M X R") && t.says("for another 10:00 minutes"),
        "a code",
    );
    let copied = || t.app().ui().host().clipboard();
    t.click("copy-code");
    let is_said = t.find("copy-code").label() == "Copied";
    r.check(copied() == "K7QF-2MXR" && is_said, "a click copies it and says so");
    t.pause(3.2);
    r.check(t.find("copy-code").label() == "Copy", "for a moment");
    t.app().ui().host().set_clipboard("");
    t.chord(key::of('C'), Mods::CTRL);
    r.check(copied() == "K7QF-2MXR", "so does Ctrl+C");
    t.do_it("stop-inviting");
    r.check(t.told() == [Command::StopInviting] && t.has_visible("invite"), "that can be taken back");
    t.find("pc-more").reveal(t.find("pc-more").rect());
    t.pause(0.3);
    t.choose("pc-more", "Restore this PC");
    let told = t.told();
    r.check(
        matches!(&told[..], [Command::Restore { .. }]) && t.says("R 4 W N - 8 T C H") && t.says("and nothing else"),
        "a code to restore a PC says whose backups it opens",
    );
    t.do_it("stop-inviting");
    r.check(t.told() == [Command::StopInviting] && t.says("Add a PC"), "and that can be taken back as well");
    t.choose("pc-more", "Connect a new PC to these backups");
    let told = t.told();
    r.check(
        matches!(&told[..], [Command::ConnectNewPc { .. }])
            && t.says("New PC for the backups of")
            && t.says("the old one can't"),
        "a code for a new PC says what becomes of the old one",
    );
    t.do_it("stop-inviting");
    _ = t.told();
    own_rule_of_the_server(r, &t);
    let limit = t.choose("limit", "1.0 TB") && t.choose("keep", "30 days");
    let (keep, old) = (
        Keep { days: 30, weeks: 12, months: 24, years: 10, ..Default::default() },
        Keep { days: 7, weeks: 4, months: 12, ..Default::default() },
    );
    let rules = [Command::SetRule { keep: old, limit: 1 << 40 }, Command::SetRule { keep, limit: 1 << 40 }];
    r.check(limit && t.told() == rules, "the rule for old versions and the limit");
    t.find("pc-more").reveal(t.find("pc-more").rect());
    t.pause(0.3);
    t.choose("pc-more", "Remove this PC");
    r.check(t.dialog().contains("Its backups stay on this PC."), "removing a PC says what stays");
    t.do_it("yes");
    r.check(matches!(&t.told()[..], [Command::Forget { .. }]), "and removes it");
    t.do_it("switch");
    r.check(t.dialog().contains("stay in F:"), "switching it off says where the backups stay");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.find("switch").checked() == Some(true) && t.told().is_empty(), "and Escape leaves it on");
    t.do_it("switch");
    t.do_it("yes");
    r.check(t.told() == [Command::KeepForOthers { folder: None }] && t.find("switch").checked() == Some(false), "off");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.app().place() == Place::Backups && t.says("Keep backups for other PCs"), "back on the first page");
}

fn usb_stick(r: &Report) {
    let t = Test::new(r, "Making a USB stick", pretended::usual_view());
    t.do_it("stick");
    r.check(t.told() == [Command::FindUsb] && t.says("SanDisk Ultra, 32 GB"), "shows the USB drives");
    r.check(!t.find("next").enabled(), "and none is chosen already");
    r.check(t.says("Your backups go to this drive."), "the one with the backups says why it has to stay");
    t.do_it("usb");
    t.do_it("next");
    let asked = t.modal() && t.says("F: (HOLIDAY)") && t.told().is_empty();
    r.check(asked, "says what will be deleted, and nothing happens before that");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.told().is_empty() && t.app().place() == Place::Stick, "Escape deletes nothing");
    t.do_it("next");
    t.do_it("yes");
    let to = StickTo::Usb(pretended::usb_drives()[0].clone());
    r.check(t.told() == [Command::MakeStick { to }], "a yes makes it, on exactly this drive");
    r.check(t.says("Step 1 of 3") && t.says("You can close this window"), "and the page says where it is");
    t.news(|v| v.sticks.making = Some((StickStep::Writing, 0.5)));
    r.check(t.says("Step 2 of 3: Writing"), "it goes on");
    t.key(key::ESCAPE);
    t.pause(0.3);
    r.check(t.says("Making a USB stick..."), "the first page says it as well");
    t.do_it("stick");
    t.news(|v| (v.sticks.making, v.sticks.last) = (None, Some(Ok(()))));
    r.check(t.says("Your USB stick is ready") && t.says("the key for the boot menu"), "done, and how to use it");
    t.do_it("next");
    r.check(t.says("SanDisk Ultra"), "and back to the list");
    t.told();
    t.do_it("forget");
    r.check(matches!(&t.told()[..], [Command::ForgetStick { .. }]), "one that is gone can be taken off the list");
    t.click("usb");
    t.pause(0.1);
    t.do_it("next");
    t.do_it("yes");
    t.do_it("next");
    r.check(matches!(&t.told()[..], [Command::MakeStick { .. }, Command::StopStick]), "it can be stopped");
    t.news(|v| v.sticks.is_too_old = true);
    r.check(t.says("too old for new backups"), "says when one is too old");

    // the third one has backups of another PC on it, which go as well
    let t = Test::new(r, "A USB stick in the place of somebody's backups", pretended::usual_view());
    t.do_it("stick");
    r.check(t.says("There are backups on it: Laptop (Daily)"), "the list says so already");
    let third = t.app().ui().tab_order().into_iter().filter(|w| w.tag() == "usb").nth(2).expect("the third one");
    t.click_at(third.rect().centre());
    t.pause(0.2);
    t.do_it("next");
    r.check(t.says("The backups of Laptop (Daily) on this drive will be deleted as well."), "and once more at the end");
    t.told();
    t.do_it("yes");
    let agreed =
        matches!(&t.told()[..], [Command::MakeStick { to: StickTo::Usb(x) }] if x.backups == ["Laptop (Daily)"]);
    r.check(agreed, "the service hears what somebody has agreed to");

    let t = Test::new(r, "A USB stick while the settings can't be read", pretended::usual_view());
    *t.service.refuses.lock().unwrap() = Some("Furl Backup can't tell which drives your backups are on.".into());
    t.do_it("stick");
    r.check(t.says("can't tell which drives your backups are on") && !t.modal(), "says why there are no drives");
    r.check(!t.find("next").enabled() && t.find("back-button").enabled(), "an ISO file is still possible");
}

/// Somebody looks again because a drive is missing, and the first answer comes after the second one.
fn usb_stick_late(r: &Report) {
    let t = Test::new(r, "A late answer about USB drives", pretended::usual_view());
    let all = pretended::usb_drives();
    // as the service says it if it couldn't look at everything
    let unsure = crate::model::Seen { backups: Vec::new(), unsure: Some("It's locked.".into()), ..all[0].clone() };
    *t.service.usb.lock().unwrap() = [(1500, vec![all[1].clone()]), (0, vec![unsure])].into();
    t.go(Place::Stick);
    t.pause(0.3);
    r.check(t.says("Searching your USB drives") && !t.find("next").enabled(), "nothing can be chosen before that");
    t.click("again");
    t.until(5.0, || t.says("SanDisk Ultra"));
    r.check(!t.find("next").enabled(), "the only drive isn't chosen by itself if nobody knows what is on it");
    t.pause(2.0);
    r.check(t.says("SanDisk Ultra") && !t.says("Kingston"), "the older answer doesn't take its place");
    t.click("usb");
    t.pause(0.1);
    t.do_it("next");
    r.check(t.modal() && t.says("It's locked."), "and whoever chooses it reads why");
}

fn silence(r: &Report) {
    let t = Test::new(r, "A service that doesn't answer", pretended::usual_view());
    let silent = |on: bool| {
        t.service.is_silent.store(on, Ordering::Relaxed);
        t.app().look();
        t.answered();
        t.pause(0.3);
    };
    silent(true);
    r.check(
        t.says("The backup service isn't answering") && !t.says("No backups yet"),
        "it says so, and shows no empty list",
    );
    t.do_it("again");
    r.check(t.has_visible("again"), "Try again asks again");
    t.service.is_silent.store(false, Ordering::Relaxed);
    t.until(4.0, || t.says("Whole PC. Drive C:"));
    r.check(t.says("Whole PC. Drive C:"), "when it answers, the backups come back by themselves");
    t.go(Place::Others);
    silent(true);
    r.check(t.says("isn't answering"), "the same for other PCs");
    silent(false);
    r.check(t.app().place() == Place::Others && t.says("Backups of other PCs"), "and back to the same page");
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.do_it("new");
    t.fill("name", "typed already");
    silent(true);
    let off = !t.find("save").enabled() && t.find("save").tooltip().contains("isn't answering");
    r.check(t.value("name") == "typed already" && off, "a form stays as it is, and only its button is off");
    silent(false);
    r.check(t.value("name") == "typed already" && t.find("save").enabled(), "and on again");
}

fn rights(r: &Report) {
    let mut view = pretended::many(10);
    view.keeps = pretended::keeps_others().keeps;
    view.may_change = false;
    let t = Test::new(r, "Somebody who may only look", view);
    r.check(
        !t.has_visible("new") && t.has_visible("rights") && t.says("you need administrator rights"),
        "says it at the top",
    );
    r.check(t.card(0).main.enabled(), "starting is for everybody");
    let (his, other) = (t.card(2), t.card(3));
    let why = other.main.tooltip();
    r.check(
        his.main.enabled() && !other.main.enabled() && why.contains("set up this backup"),
        "stopping is for whoever has set it up",
    );
    let resume = t.card(8);
    r.check(!resume.main.enabled() && resume.main.tooltip() == words::ONLY_ADMINISTRATORS, "changing is not");
    // whoever has set a backup up sees its history, and nobody else without rights: the names of files can be in there
    for (card, is_his) in [(other, false), (his, true)] {
        t.click_at(card.more.rect().centre());
        t.pause(0.2);
        let menu = t.app().ui().top().expect("the menu");
        let entries: Vec<_> = menu.items().map(|i| menu.item(i)).filter(|x| x.role == Role::MenuItem).collect();
        let [history, rest @ ..] = &entries[..] else { panic!("an empty menu") };
        let all_off = rest.iter().all(|x| !x.enabled && x.name.contains("Needs administrator rights"));
        r.check(rest.len() == 3 && all_off, "nor is anything in the menu that changes it, which says why");
        let says_why = history.name.contains("the person who set up this backup can see its history");
        let is_right = history.name.starts_with("History") && history.enabled == is_his && says_why != is_his;
        r.check(is_right, format!("the history, if he has set it up: {is_his}"));
        t.key(key::ESCAPE);
        t.pause(0.3);
    }
    t.chord(key::of('N'), Mods::CTRL);
    t.pause(0.2);
    r.check(t.app().place() == Place::Backups, "Ctrl+N does nothing");
    let card = t.card(9);
    t.app().ui().focus(Some(&card.skipped.this()), true);
    t.key(key::ENTER);
    t.pause(0.3);
    let said = t.dialog();
    r.check(
        said.starts_with("214 files skipped|") && said.contains("administrator rights to see"),
        "the number of skipped files, and why not which",
    );
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.app().ui().focus(Some(&t.card(1).links.this()), true);
    t.key(key::ENTER);
    t.pause(0.3);
    let said = t.dialog();
    r.check(said.starts_with("3 links weren't followed|") && said.contains("rights to see"), "the same for links");
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.go(Place::Others);
    let off = ["switch", "invite", "pc-more"].iter().all(|x| !t.find(x).enabled());
    r.check(
        off && t.says("To see one, you need administrator rights."),
        "other PCs: everything is off, and the code is not there",
    );
    t.do_it("rights");
    r.check(!t.hwnd_is_gone(), "if Windows or the person says no, the window stays");
    r.check(t.told().is_empty(), "and nothing of all this was sent");
}

/// Everything can be reached with the keyboard, and whatever has the focus can be seen.
fn keyboard(r: &Report) {
    let t = Test::new(r, "The keyboard", pretended::keeps_others_with_trouble());
    t.news(|v| v.backups = pretended::many(30).backups);
    let ui = t.app().ui().clone();
    let go_round = |name: &str| {
        ui.focus(None, false);
        let order = ui.tab_order();
        let (mut seen, mut hidden) = (BTreeSet::new(), Vec::new());
        for _ in 0..order.len() {
            t.key(key::TAB);
            t.until(1.5, || {
                // a list glides there
                ui.focused().is_some_and(|w| w.rect().y >= 0.0 && w.rect().bottom() <= ui.size().h - 20.0)
            });
            let Some(w) = ui.focused() else { continue };
            seen.insert(w.id());
            let (at, all) = (w.rect(), ui.size());
            if !ui.focus_visible() || at.is_empty() || at.y < 0.0 || at.bottom() > all.h || at.right() > all.w {
                hidden.push(format!("{} {at:?}", w.label()));
            }
            if w.label().is_empty() {
                hidden.push(format!("no name: {:?} {}", w.role(), w.tag()));
            }
        }
        r.check(
            seen.len() == order.len() && hidden.is_empty(),
            format!("{name}: Tab finds all {} ({} seen) {hidden:?}", order.len(), seen.len()),
        );
    };
    go_round("30 backups");
    t.go(Place::Others);
    go_round("other PCs");
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.chord(key::of('N'), Mods::CTRL);
    t.pause(0.3);
    r.check(t.app().place() == Place::Edit, "Ctrl+N begins a new backup");
    go_round("a new backup");
    ui.focus(Some(&t.find("rhythm")), true);
    t.key(key::DOWN);
    t.pause(0.2);
    t.key(key::DOWN);
    t.key(key::ENTER);
    t.pause(0.2);
    r.check(
        t.says("When?: Monday to Friday") && ui.has_focus(t.find("rhythm").id()),
        "menus work with the arrows, and the focus comes back",
    );
    ui.focus(Some(&t.find("name")), true);
    t.key(key::ENTER);
    t.answered();
    t.pause(0.3);
    r.check(matches!(&t.told()[..], [Command::Set(_)]), "Enter in a field saves");
    t.chord(key::of('N'), Mods::CTRL);
    t.pause(0.3);
    t.chord(key::LEFT, Mods::ALT);
    t.pause(0.3);
    r.check(t.app().place() == Place::Backups, "Alt+Left goes back");
}

/// As a screen reader finds it.
fn reader(r: &Report) {
    use furl_app::dev::drive::kinds::*;
    let t = Test::new(r, "Screen readers", pretended::keeps_others_with_trouble());
    let has = |all: &[Seen], name: &str, kind| all.iter().any(|x| x.name.starts_with(name) && x.kind == kind);
    let off =
        |all: &[Seen], name: &str| all.iter().any(|x| x.name.starts_with(name) && !x.enabled && !x.help.is_empty());
    let all = t.everything();
    r.check(
        has(&all, "Backups", UIA_TextControlTypeId)
            && has(&all, "New backup", UIA_ButtonControlTypeId)
            && has(&all, "Whole PC. Drive C:", UIA_GroupControlTypeId)
            && has(&all, "More for Whole PC", UIA_ButtonControlTypeId)
            && has(&all, "Backups of other PCs, something needs a look", UIA_ButtonControlTypeId),
        format!("the first page ({} elements)", all.len()),
    );
    r.check(off(&all, "Open"), "a button that is off says why");
    t.do_it("new");
    let all = t.everything();
    r.check(
        has(&all, "Name", UIA_EditControlTypeId)
            && has(&all, "Whole PC. Restore everything", UIA_RadioButtonControlTypeId)
            && has(&all, "Windows (C:). 412 GB", UIA_CheckBoxControlTypeId)
            && has(&all, "Backup server", UIA_RadioButtonControlTypeId)
            && has(&all, "When?: Every day", UIA_ButtonControlTypeId)
            && has(&all, "Time of day", UIA_EditControlTypeId)
            && has(&all, "CPU: Lowest", UIA_ButtonControlTypeId)
            && off(&all, "Data (D:)") | all.iter().any(|x| x.name.starts_with("Data (D:)") && !x.enabled),
        "the form: fields, choices, ticks and menus",
    );
    t.key(key::ESCAPE);
    t.pause(0.3);
    t.go(Place::Others);
    let all = t.everything();
    r.check(
        has(&all, "Keep backups for other PCs", UIA_ButtonControlTypeId)
            && has(&all, "Accounting. 1 backup, 640 GB. Unusual backup", UIA_GroupControlTypeId)
            && has(&all, "The last backup of \"Shared files\" has far more new data", UIA_TextControlTypeId)
            && has(&all, "It's fine", UIA_ButtonControlTypeId),
        "other PCs, with what is wrong",
    );
    let nameless: Vec<_> = all
        .iter()
        .filter(|x| x.name.is_empty() && ![UIA_GroupControlTypeId, UIA_TitleBarControlTypeId].contains(&x.kind))
        .collect();
    r.check(nameless.is_empty(), format!("everything has a name: {nameless:?}"));
}

fn sizes(r: &Report) {
    use furl_app::dev::drive::messages::*;
    let t = Test::new(r, "Sizes and scales", pretended::keeps_others_with_trouble());
    let ui = t.app().ui().clone();
    let pages = || {
        for place in [Place::Backups, Place::Others, Place::Edit] {
            if place == Place::Edit {
                t.app().edit(None)
            } else {
                t.app().show(place)
            }
            t.pause(0.05);
        }
        t.app().show(Place::Backups);
    };
    t.set_size(200, 100);
    t.pause(0.1);
    let all = ui.size();
    r.check(all.w >= 759.0 && all.h >= 519.0, format!("it gets no smaller than {:.0} x {:.0}", all.w, all.h));
    pages();
    for (w, h) in [(776, 530), (3000, 1700), (900, 1400), (2000, 540)] {
        t.set_size(w, h);
        pages();
    }
    t.set_size(1096, 728);
    for dpi in [120, 144, 192, 288, 96] {
        t.change_scale(dpi);
        t.pause(0.1);
        let right = (ui.scale() - dpi as f32 / 96.0).abs() < 0.01;
        pages();
        r.check(right, format!("{} %", dpi * 100 / 96));
    }
    t.send(WM_SETTINGCHANGE, 0, LPARAM(0));
    for (dark, contrast) in [(true, false), (false, false), (true, true)] {
        t.app().system_theme(dark, contrast);
        t.pause(0.05);
        let theme = Program::theme(&**t.app());
        r.check(
            theme.high_contrast == contrast && (contrast || theme.dark == dark),
            format!("dark: {dark}, contrast: {contrast}"),
        );
    }
}

fn closing(r: &Report) {
    use furl_app::dev::drive::messages::*;
    let t = Test::new(r, "Closing", pretended::usual_view());
    t.service.patience.store(700, Ordering::Relaxed);
    t.click("main");
    let start = Instant::now();
    t.post(WM_CLOSE, 0, LPARAM(0));
    t.until(3.0, || t.hwnd_is_gone());
    let took = start.elapsed().as_secs_f64();
    r.check(
        t.hwnd_is_gone() && took < 0.4,
        format!("it closes at once, whatever the service does ({:.0} ms)", took * 1000.0),
    );
    t.app().finish();
    let took = start.elapsed().as_secs_f64();
    let sent = t.told() == [Command::BackUpNow { id: 1 }] && (0.5..2.0).contains(&took);
    r.check(sent, format!("but the program waits until the service has what was clicked ({:.0} ms)", took * 1000.0));
    t.pause(0.2);
    r.check(t.ended.get(), "and ends then");
}

/// In the smallest window every word has room on every page, in every state. What is too long on purpose is shortened in the middle, and that is none of these.
fn words_fit(r: &Report, scale: f32, compact: bool, language: Language) {
    r.section(&format!("Room for words: {scale}, compact: {compact}, {language:?}"));
    let wide = 760.0 * if compact { density::NARROWEST } else { 1.0 };
    let (cut, seen) = (RefCell::new(BTreeSet::new()), RefCell::new(BTreeSet::new()));
    for (name, scene) in SCENES {
        let setup = Setup { scale, compact, language, size: size(wide, 520.0), ..Default::default() };
        let s = stage(setup).expect("a stage");
        scene(&s);
        for (text, fits) in s.labels() {
            if !fits {
                cut.borrow_mut().insert(format!("{name}: {text}"));
            }
            seen.borrow_mut().insert(text);
        }
        cut.borrow_mut().extend(s.text.cut_off.borrow().iter().map(|text| format!("{name}: {text}")));
    }
    let (cut, seen) = (cut.take(), seen.take());
    r.check(
        cut.is_empty() && seen.len() > 40,
        format!("{} labels in {} states, cut off: {cut:#?}", seen.len(), SCENES.len()),
    );
}

// what only these tests need to know about a page
impl Test<'_> {
    fn has_visible(&self, tag: &str) -> bool {
        let ui = self.app().ui();
        ui.layout_now();
        let mut next = ui.find(tag);
        let there = next.is_some();
        // hidden if anything around it is
        while let Some(w) = next {
            if !w.visible() {
                return false;
            }
            next = w.parent();
        }
        there
    }
    fn value(&self, tag: &str) -> String {
        self.find(tag).value()
    }
    fn hwnd_is_gone(&self) -> bool {
        self.hwnd().is_invalid()
    }
    fn every(&self, wanted: impl Fn(&dyn Widget) -> bool) -> Vec<Rc<dyn Widget>> {
        fn walk(w: &Rc<dyn Widget>, wanted: &dyn Fn(&dyn Widget) -> bool, out: &mut Vec<Rc<dyn Widget>>) {
            if w.visible() {
                if wanted(&**w) {
                    out.push(w.clone());
                }
                w.children().iter().for_each(|child| walk(child, wanted, out));
            }
        }
        let (ui, mut out) = (self.app().ui(), Vec::new());
        ui.layout_now();
        let top = ui.top().map(|x| x as Rc<dyn Widget>).or_else(|| ui.view());
        top.iter().for_each(|root| walk(root, &wanted, &mut out));
        out
    }
}
