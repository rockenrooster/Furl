//! A new backup on one page: what, where to, when, and how many old versions, with good answers filled in. The same page changes one that is there.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use furl_app::base::geom::*;
use furl_app::base::{format, words};
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::shell::platform;
use furl_app::t;
use furl_app::ui::controls::{Button, Look, Segmented, Switch};
use furl_app::ui::dialog::Dialog;
use furl_app::ui::menu::MenuItem;
use furl_app::ui::scroll::ScrollView;
use furl_app::ui::text_field::TextField;
use furl_app::ui::widget::*;
use furl_engine::Rank;

use super::app::{App, Page, Place};
use super::connect;
use super::keep;
use super::letters::real_path;
use super::parts::{Choice, Days, DropDown, Line, Panel, PathLine, Stack, Tick, Wide, Words};
use super::say;
use super::sign_in;
use crate::model::{Answer, Command, Drive, Existing, Server, View};
use crate::profile::{Part, Profile, Target, What, at_the_same_place, is_whole};
use crate::when::{DAY, Often};

/// How the days are chosen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rhythm {
    Daily,
    Weekdays,
    SomeDays,
    Hours,
}
const WEEKDAYS: [bool; 7] = [true, true, true, true, true, false, false];
impl Rhythm {
    const ALL: [(Self, &str); 4] = [
        (Self::Daily, "Every day"),
        (Self::Weekdays, "Monday to Friday"),
        (Self::SomeDays, "On some days"),
        (Self::Hours, "Every few hours"),
    ];
    fn of(often: &Often) -> Self {
        match often {
            Often::Hours(_) => Self::Hours,
            Often::At { on, .. } if *on == [true; 7] => Self::Daily,
            Often::At { on, .. } if *on == WEEKDAYS => Self::Weekdays,
            Often::At { .. } => Self::SomeDays,
        }
    }
}
/// If a backup has a version that isn't older, another PC may still use it.
const STILL_USED: u64 = 7 * DAY;
/// No time of day, so `Profile` says that one is missing.
const NO_TIME: u16 = 24;

/// What people have put in so far. What belongs to the other choice stays as well, in case they change their mind.
struct Draft {
    /// All that is not in the fields below.
    profile: Profile,
    drives: Vec<PathBuf>,
    files: Vec<PathBuf>,
    has_files: bool,
    /// Fingerprint and name.
    server: Option<(String, String)>,
    folder: String,
    to_server: bool,
    rhythm: Rhythm,
    days: [bool; 7],
    time: (u16, u16),
    hours: u32,
}
impl Draft {
    fn new(view: &View) -> Self {
        let first = view.drives.iter().find(|d| d.is_system && d.as_image);
        let server = view.servers.first().map(|s| (s.fingerprint.clone(), s.name.clone()));
        let nothing = What::Drives(Vec::new());
        Self {
            profile: Profile::new(0, 0, "", nothing, Target::Folder(PathBuf::new())),
            drives: first.map(|d| PathBuf::from(&d.root)).into_iter().collect(),
            files: Vec::new(),
            has_files: first.is_none(),
            to_server: server.is_some(),
            server,
            folder: String::new(),
            rhythm: Rhythm::Daily,
            days: WEEKDAYS,
            time: (21, 0),
            hours: 6,
        }
    }
    fn of(p: Profile, view: &View) -> Self {
        let mut d = Self { drives: Vec::new(), ..Self::new(view) };
        match &p.what {
            What::Drives(all) => (d.has_files, d.drives) = (false, all.clone()),
            What::Files(all) => (d.has_files, d.files) = (true, all.clone()),
        }
        match &p.target {
            Target::Folder(to) => (d.to_server, d.folder) = (false, to.display().to_string()),
            Target::Server { fingerprint, name } => {
                (d.to_server, d.server) = (true, Some((fingerprint.clone(), name.clone())));
            }
        }
        d.rhythm = Rhythm::of(&p.often);
        match p.often {
            Often::Hours(n) => d.hours = n,
            Often::At { hour, minute, on } => (d.time, d.days) = ((hour, minute), on),
        }
        d.profile = p;
        d
    }
    fn profile(&self) -> Profile {
        let mut p = self.profile.clone();
        p.what = if self.has_files { What::Files(self.files.clone()) } else { What::Drives(self.drives.clone()) };
        p.target = match &self.server {
            _ if !self.to_server => Target::Folder(self.folder.trim().into()),
            Some((fingerprint, name)) => Target::Server { fingerprint: fingerprint.clone(), name: name.clone() },
            None => Target::Server { fingerprint: String::new(), name: String::new() },
        };
        let on = match self.rhythm {
            Rhythm::Daily => [true; 7],
            Rhythm::Weekdays => WEEKDAYS,
            _ => self.days,
        };
        let (hour, minute) = self.time;
        p.often = if self.rhythm == Rhythm::Hours { Often::Hours(self.hours) } else { Often::At { hour, minute, on } };
        if !self.to_server {
            p.most_mb = 0; // that is only for servers
        }
        if p.id == 0 {
            p.file = p.name.clone(); // later on it stays as it is
        }
        p
    }
}

pub struct EditPage {
    me: Weak<EditPage>,
    base: Base,
    app: Weak<App>,
    draft: RefCell<Draft>,
    /// None for a new one.
    original: Option<Profile>,
    name_is_typed: Cell<bool>,
    /// What people have changed: only there a mistake is one.
    touched: RefCell<Vec<Part>>,
    is_sending: Cell<bool>,
    /// As the ticks show them.
    drives_shown: RefCell<Vec<Drive>>,

    title: Rc<Words>,
    left: Rc<ScrollView>,
    right: Rc<ScrollView>,
    kind: Rc<Choice>,
    drives: Rc<Stack>,
    drives_panel: Rc<Panel>,
    paths: Rc<Stack>,
    files_panel: Rc<Panel>,
    add_files: Rc<Button>,
    add_folder: Rc<Button>,
    about: Rc<Words>,

    name: Rc<TextField>,
    to: Rc<Segmented>,
    server: Rc<DropDown>,
    folder: Rc<TextField>,
    browse: Rc<Button>,
    folder_line: Rc<Line>,
    /// What it means that an old backup goes to another place.
    moved: Rc<Words>,
    /// Backups that are there already and belong to no job here, each with a tick.
    existing_head: Rc<Words>,
    existing: Rc<Stack>,
    existing_panel: Rc<Panel>,
    existing_note: Rc<Words>,
    sign_in: Rc<Button>,
    /// The place for which they are shown, or that somebody looks into just now.
    looked_into: RefCell<Option<Target>>,
    found: RefCell<Vec<Existing>>,
    ticks: RefCell<Vec<Rc<Tick>>>,
    /// The one that somebody wants to continue.
    continued: Cell<Option<usize>>,
    rhythm: Rc<DropDown>,
    time: Rc<TextField>,
    times: Rc<DropDown>,
    hours: Rc<DropDown>,
    days: Rc<Days>,
    when_off: Rc<Words>,
    keep: Rc<DropDown>,
    fold: Rc<Button>,
    speed: Rc<Stack>,
    cpu: Rc<DropDown>,
    disk: Rc<DropDown>,
    threads: Rc<DropDown>,
    only_changed: Rc<Switch>,
    keep_manual: Rc<Switch>,
    network: Rc<DropDown>,
    network_line: Rc<Line>,
    /// At the place where the mistake is.
    mistakes: [(Part, Rc<Words>); 5],
    reason: Rc<Words>,
    save: Rc<Button>,
}
fn label(text: &str) -> Rc<Words> {
    Words::new(text, Type::Row, Tok::Text2)
}
impl EditPage {
    pub fn new(app: &Weak<App>, view: &View, profile: Option<Profile>) -> Rc<Self> {
        let is_new = profile.is_none();
        let draft = match &profile {
            Some(p) => Draft::of(p.clone(), view),
            None => Draft::new(view),
        };
        let (drives, paths, speed) = (Stack::new(2.0), Stack::new(0.0), Stack::new(2.0));
        let files = Stack::new(8.0);
        files.add(paths.clone());
        let (add_files, add_folder) = (
            Button::new(t!("Add files"), Icon::Add, Look::Plain),
            Button::new(t!("Add folder"), Icon::FolderAdd, Look::Plain),
        );
        files.add(Line::new(8.0, &[(Wide::Own, add_files.clone() as _), (Wide::Own, add_folder.clone() as _)]));
        let (folder, browse) =
            (TextField::new(t!("Folder or USB drive"), t!("Choose a folder")), Button::plain(t!("Browse")));
        let existing = Stack::new(2.0);
        let network = DropDown::new(t!("Network"), false);
        let threads = DropDown::new(t!("CPU threads"), false);
        let mistake = |part| (part, Words::new("", Type::Caption.wrapped(), Tok::Bad));
        let page = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            draft: RefCell::new(draft),
            original: profile,
            name_is_typed: Cell::new(!is_new),
            touched: RefCell::default(),
            is_sending: Cell::default(),
            drives_shown: RefCell::default(),
            title: Words::new(if is_new { t!("New backup") } else { t!("Edit backup") }, Type::Title, Tok::Text1),
            left: ScrollView::new(),
            right: ScrollView::new(),
            kind: Choice::new(
                t!("What do you want to back up?"),
                [
                    (t!("Whole PC"), t!("Restore everything, even to a new drive")),
                    (t!("Files and folders"), t!("Just the ones you choose")),
                ],
            ),
            drives_panel: Panel::new((16.0, 8.0), drives.clone()),
            drives,
            paths,
            files_panel: Panel::new((12.0, 10.0), files),
            add_files,
            add_folder,
            about: Words::with_icon("", Icon::Info),
            name: TextField::new(t!("Name"), t!("Name of the backup")),
            to: Segmented::new(t!("Where should it go?"), &[t!("Backup server"), t!("Folder or USB drive")]),
            server: DropDown::new(t!("Backup server"), true),
            folder_line: Line::new(8.0, &[(Wide::Rest, folder.clone() as _), (Wide::Own, browse.clone() as _)]),
            folder,
            browse,
            moved: Words::new(
                t!("The next backup saves everything again at the new place. The old backup stays where it is."),
                Type::Caption.wrapped(),
                Tok::Text2,
            ),
            existing_head: Words::new(
                t!("Backups that are there already. Choose one to continue it, or none to start a new one."),
                Type::Caption.wrapped(),
                Tok::Text2,
            ),
            existing_panel: Panel::new((12.0, 6.0), existing.clone()),
            existing,
            existing_note: Words::new("", Type::Caption.wrapped(), Tok::Text2),
            sign_in: Button::plain(""),
            looked_into: RefCell::default(),
            found: RefCell::default(),
            ticks: RefCell::default(),
            continued: Cell::default(),
            rhythm: DropDown::new(t!("When?"), true),
            time: TextField::new(t!("Time of day"), ""),
            times: DropDown::new(t!("Choose a time of day"), false),
            hours: DropDown::new(t!("How often"), true),
            days: Days::new(),
            when_off: Words::new(
                t!("If your PC is off then, the backup starts soon after you turn it on."),
                Type::Caption.wrapped(),
                Tok::Text2,
            ),
            keep: DropDown::new(t!("Old versions"), true),
            fold: Button::new(t!("Speed and priority"), Icon::ChevronUp, Look::Ghost),
            speed,
            cpu: DropDown::new(t!("CPU"), false),
            disk: DropDown::new(t!("Disk"), false),
            network_line: Line::new(8.0, &[(Wide::Rest, label(t!("Network")) as _), (Wide::Own, network.clone() as _)]),
            threads,
            keep_manual: Switch::new(
                t!("Keep manual backups"),
                t!("Backups that you start yourself stay until you delete them."),
            ),
            only_changed: Switch::new(
                t!("Only read what has changed"),
                t!(
                    "Makes later backups of a whole PC much quicker. As a check, Furl Backup still reads everything after 3 days, and then every 30 days."
                ),
            ),
            network,
            mistakes: [Part::What, Part::Name, Part::Target, Part::When, Part::Keep].map(mistake),
            reason: Words::new("", Type::Caption.wrapped(), Tok::Text2),
            save: Button::new(if is_new { t!("Create backup") } else { t!("Save") }, Icon::None, Look::Accent),
        });
        page.put_together();
        page.connect_all();
        page.fill();
        page.changed(None);
        page
    }
    fn mistake(&self, part: Part) -> &Rc<Words> {
        &self.mistakes.iter().find(|x| x.0 == part).expect("every part has one").1
    }
    fn put_together(&self) {
        self.add(self.title.clone());
        let left = self.add(self.left.clone()).set_content(Stack::new(0.0));
        left.add(label(t!("What do you want to back up?")));
        left.put(6.0, &self.kind);
        left.put(12.0, &self.drives_panel);
        left.put(12.0, &self.files_panel);
        left.put(6.0, self.mistake(Part::What));
        left.put(14.0, &self.about);

        let right = self.add(self.right.clone()).set_content(Stack::new(0.0));
        right.add(label(t!("Name")));
        right.put(6.0, &self.name);
        right.put(4.0, self.mistake(Part::Name));
        right.put(16.0, &label(t!("Where should it go?")));
        right.put(6.0, &self.to);
        right.put(6.0, &self.server);
        right.put(6.0, &self.folder_line);
        right.put(4.0, self.mistake(Part::Target));
        right.put(5.0, &self.moved);
        right.put(8.0, &Line::new(0.0, &[(Wide::Own, self.sign_in.clone() as _)]));
        right.put(8.0, &self.existing_head);
        right.put(6.0, &self.existing_panel);
        right.put(6.0, &self.existing_note);
        right.put(16.0, &label(t!("When?")));
        let time = TimeOfDay::new(self.time.clone(), self.times.clone());
        let parts: [(Wide, Rc<dyn Widget>); 3] =
            [(Wide::Rest, self.rhythm.clone()), (Wide::Fixed(112.0), time), (Wide::Fixed(124.0), self.hours.clone())];
        right.put(6.0, &Line::new(8.0, &parts));
        right.put(6.0, &self.days);
        right.put(4.0, self.mistake(Part::When));
        right.put(5.0, &self.when_off);
        right.put(16.0, &label(t!("Old versions")));
        right.put(6.0, &self.keep);
        right.put(6.0, &self.keep_manual);
        right.put(4.0, self.mistake(Part::Keep));

        let speed = Stack::new(0.0);
        speed.add(Line::new(0.0, &[(Wide::Own, self.fold.clone() as _)]));
        // in line with the words of the button
        let before = Words::new("", Type::Row, Tok::Text2);
        speed.put(0.0, &Line::new(0.0, &[(Wide::Fixed(10.0), before as _), (Wide::Rest, self.speed.clone() as _)]));
        for (name, menu) in [(t!("CPU"), &self.cpu), (t!("Disk"), &self.disk), (t!("CPU threads"), &self.threads)] {
            self.speed.add(Line::new(8.0, &[(Wide::Rest, label(name) as _), (Wide::Own, menu.clone() as _)]));
        }
        self.speed.add(self.network_line.clone());
        self.speed.add(self.only_changed.clone());
        right.put(14.0, &Panel::new((4.0, 6.0), speed));
        self.left.set_bleed(18.0);
        self.right.set_bleed(18.0);
        self.add(self.reason.clone());
        self.add(self.save.clone());
        for (widget, tag) in [
            (&*self.kind as &dyn Widget, "kind"),
            (&*self.add_files, "add-files"),
            (&*self.add_folder, "add-folder"),
            (&*self.name, "name"),
            (&*self.to, "to"),
            (&*self.server, "server"),
            (&*self.folder, "folder"),
            (&*self.browse, "browse"),
            (&*self.sign_in, "sign-in-to-look"),
            (&*self.rhythm, "rhythm"),
            (&*self.time, "time"),
            (&*self.times, "times"),
            (&*self.hours, "hours"),
            (&*self.days, "days"),
            (&*self.keep, "keep"),
            (&*self.fold, "fold"),
            (&*self.cpu, "cpu"),
            (&*self.disk, "disk"),
            (&*self.threads, "threads"),
            (&*self.only_changed, "only-changed"),
            (&*self.keep_manual, "keep-manual"),
            (&*self.network, "network"),
            (&*self.save, "save"),
        ] {
            widget.set_tag(tag);
        }
    }
    fn connect_all(&self) {
        let me = &self.me;
        self.kind.on_change.set_with(when_told(me, |page: &Self, &i: &usize| {
            page.edit(Part::What, |d| d.has_files = i == 1);
        }));
        self.add_files.on_click(when(me, |page: &Self| page.add_paths(page.app().host().pick_files())));
        self.add_folder.on_click(when(me, |page: &Self| page.add_paths(page.app().host().pick_folders())));
        self.name.on_change.set_with(when_told(me, |page: &Self, text: &str| {
            page.name_is_typed.set(!text.is_empty());
            page.edit(Part::Name, |d| d.profile.name = text.trim().into());
        }));
        self.to.on_change.set_with(when_told(me, |page: &Self, &i: &usize| {
            page.edit(Part::Target, |d| d.to_server = i == 0);
            page.touched.borrow_mut().retain(|x| *x != Part::Target); // nobody has done anything wrong by that
            page.changed(None);
        }));
        self.server.on_open.set(when(me, Self::open_servers));
        self.folder.on_change.set_with(when_told(me, |page: &Self, text: &str| {
            page.edit(Part::Target, |d| d.folder = text.into());
        }));
        self.browse.on_click(when(me, |page: &Self| {
            let start = PathBuf::from(page.draft.borrow().folder.trim());
            if let Some(to) = page.app().host().pick_folder(t!("Choose a folder for the backup"), &start) {
                let to = real_path(&to);
                page.folder.set_text(&to.display().to_string());
                page.edit(Part::Target, |d| d.folder = to.display().to_string());
            }
        }));
        self.rhythm.on_open.set(when(me, |page: &Self| {
            let (all, now) =
                (Rhythm::ALL.map(|x| (words::of(x.1).to_string(), x.0)).to_vec(), page.draft.borrow().rhythm);
            let chosen = when_told(&page.me, |page: &Self, &to: &Rhythm| page.edit(Part::When, |d| d.rhythm = to));
            page.rhythm.open(all, Some(&now), Vec::new(), move |to| chosen(&to));
        }));
        self.time.on_change.set_with(when_told(me, |page: &Self, text: &str| {
            let time = format::parse_time(text);
            page.edit(Part::When, |d| d.time = time.unwrap_or((NO_TIME, 0)));
        }));
        self.times.on_open.set(when(me, Self::open_times));
        self.hours.on_open.set(when(me, |page: &Self| {
            let now = page.draft.borrow().hours;
            let mut all = vec![1, 2, 3, 4, 6, 8, 12];
            all.extend(Some(now).filter(|n| !all.contains(n)));
            let all = all.into_iter().map(|n| (say::every_hours(n), n)).collect();
            let chosen = when_told(&page.me, |page: &Self, &to: &u32| page.edit(Part::When, |d| d.hours = to));
            page.hours.open(all, Some(&now), Vec::new(), move |to| chosen(&to));
        }));
        self.days.on_change.set_with(when_told(me, |page: &Self, &on: &[bool; 7]| {
            page.edit(Part::When, |d| d.days = on);
        }));
        self.keep.on_open.set(when(me, |page: &Self| {
            let now = page.draft.borrow().profile.keep;
            let mut all: Vec<_> = say::keeps(now).into_iter().map(|k| (say::keep(&k), Some(k))).collect();
            all.push((t!("Keep all versions").into(), None));
            let chosen = when_told(&page.me, |page: &Self, &to: &_| page.edit(Part::Keep, |d| d.profile.keep = to));
            let own = when(&page.me, move |page: &Self| {
                let (Some(app), me) = (page.app.upgrade(), page.me.clone()) else { return };
                keep::ask(&app, now.unwrap_or(say::USUAL), false, move |keep| {
                    if let Some(page) = me.upgrade() {
                        page.edit(Part::Keep, |d| d.profile.keep = Some(keep));
                    }
                });
            });
            page.keep
                .open(all, Some(&now), vec![MenuItem::new(t!("Custom..."), Icon::None, own)], move |to| chosen(&to));
        }));
        self.fold.on_click(when(me, |page: &Self| {
            let on = !page.speed.visible();
            page.speed.show(on);
            page.fold.set_icon(if on { Icon::ChevronUp } else { Icon::ChevronDown });
        }));
        let rank = |menu: fn(&Self) -> &Rc<DropDown>, get: fn(&mut Profile) -> &mut Rank| {
            menu(self).on_open.set(when(me, move |page: &Self| {
                let now = *get(&mut page.draft.borrow_mut().profile);
                let all = say::RANKS.map(|x| (words::of(x.1).to_string(), x.0)).to_vec();
                let chosen = when_told(&page.me, move |page: &Self, &to: &Rank| {
                    *get(&mut page.draft.borrow_mut().profile) = to;
                    page.changed(None);
                });
                menu(page).open(all, Some(&now), Vec::new(), move |to| chosen(&to));
            }));
        };
        rank(|page| &page.cpu, |p| &mut p.cpu);
        rank(|page| &page.disk, |p| &mut p.disk);
        self.threads.on_open.set(when(me, |page: &Self| {
            let now = page.draft.borrow().profile.threads;
            let all = say::threads_to_choose(platform::load().processors, now);
            let all = all.into_iter().map(|n| (say::threads(n), n)).collect();
            let chosen = when_told(&page.me, |page: &Self, &to: &u32| {
                page.draft.borrow_mut().profile.threads = to;
                page.changed(None);
            });
            page.threads.open(all, Some(&now), Vec::new(), move |to| chosen(&to));
        }));
        self.keep_manual.on_change.set_with(when_told(me, |page: &Self, &on: &bool| {
            page.draft.borrow_mut().profile.keep_manual = on;
            page.changed(None);
        }));
        self.only_changed.on_change.set_with(when_told(me, |page: &Self, &on: &bool| {
            page.draft.borrow_mut().profile.only_changed = on;
            page.changed(None);
        }));
        self.network.on_open.set(when(me, |page: &Self| {
            let now = page.draft.borrow().profile.most_mb;
            let mut all = vec![0, 2, 5, 10, 25, 50, 100];
            all.extend(Some(now).filter(|n| !all.contains(n)));
            let all = all.into_iter().map(|n| (say::network(n), n)).collect();
            let chosen = when_told(&page.me, |page: &Self, &to: &u32| {
                page.draft.borrow_mut().profile.most_mb = to;
                page.changed(None);
            });
            page.network.open(all, Some(&now), Vec::new(), move |to| chosen(&to));
        }));
        self.sign_in.on_click(when(me, |page: &Self| page.look_for_existing(true)));
        // only if a shared folder wants a password
        self.sign_in.show(false);
        self.save.on_click(when(me, Self::send));
    }
    fn app(&self) -> Rc<App> {
        self.app.upgrade().expect("the app outlives its pages")
    }

    // ---- what people change

    fn edit(&self, part: Part, change: impl FnOnce(&mut Draft)) {
        change(&mut self.draft.borrow_mut());
        self.changed(Some(part));
    }
    pub(super) fn add_paths(&self, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            self.edit(Part::What, |d| {
                for path in paths.iter().map(|x| real_path(x)) {
                    if !d.files.iter().any(|x| say::same(x, &path)) {
                        d.files.push(path);
                    }
                }
            });
            self.show_paths();
        }
    }
    fn remove_path(&self, path: &Path) {
        self.edit(Part::What, |d| d.files.retain(|x| x != path));
        self.show_paths();
    }
    fn show_paths(&self) {
        self.paths.clear();
        for path in &self.draft.borrow().files {
            let (line, gone) = (self.paths.add(PathLine::new(path)), path.clone());
            line.cross.on_click(when(&self.me, move |page: &Self| {
                // not in the middle of its own click
                let (me, gone) = (page.me.clone(), gone.clone());
                page.ui().after(0.0, page.id(), when(&me, move |page: &Self| page.remove_path(&gone)));
            }));
        }
    }
    fn show_drives(&self, view: &View) {
        // How full they are changes all the time, and that is no reason to take the focus away from somebody.
        let same = |a: &Drive, b: &Drive| Drive { used: a.used, ..b.clone() } == *a;
        let shown = self.drives_shown.borrow().clone();
        if !shown.is_empty()
            && shown.len() == view.drives.len()
            && shown.iter().zip(&view.drives).all(|(a, b)| same(a, b))
        {
            return;
        }
        *self.drives_shown.borrow_mut() = view.drives.clone();
        self.drives.clear();
        let chosen = self.draft.borrow().drives.clone();
        for d in &view.drives {
            let on = chosen.iter().any(|x| say::same(x, Path::new(&d.root)));
            self.add_drive(d.root.clone().into(), say::drive_name(d), say::drive_about(d), d.as_image || on);
        }
        for gone in chosen.iter().filter(|x| !view.drives.iter().any(|d| say::same(x, Path::new(&d.root)))) {
            self.add_drive(gone.clone(), t!("Drive {}", say::short(gone)), t!("Not connected").into(), true);
        }
    }
    fn add_drive(&self, root: PathBuf, name: String, about: String, usable: bool) {
        let tick = self.drives.add(Tick::new(false, Icon::Drive, name, about));
        tick.set_on(self.draft.borrow().drives.iter().any(|x| say::same(x, &root)));
        tick.enable(usable);
        let me = Rc::downgrade(&tick);
        tick.on_click.set(when(&self.me, move |page: &Self| {
            let Some(tick) = me.upgrade() else { return };
            tick.set_on(!tick.on());
            page.edit(Part::What, |d| {
                d.drives.retain(|x| !say::same(x, &root));
                if tick.on() {
                    d.drives.push(root.clone());
                }
                d.drives.sort();
            });
        }));
    }
    fn open_servers(&self) {
        let Some(view) = self.app().view() else { return };
        let all: Vec<_> = view.servers.iter().map(|s| (s.name.clone(), s.clone())).collect();
        let fingerprint = self.draft.borrow().server.as_ref().map(|s| s.0.clone());
        let now = view.servers.iter().find(|s| Some(&s.fingerprint) == fingerprint.as_ref());
        let me = self.me.clone();
        let other = MenuItem::new(t!("Connect to another server..."), Icon::Add, when(&me, Self::connect));
        let mut more = if all.is_empty() { vec![other] } else { vec![MenuItem::line(), other] };
        if let Some(server) = now.cloned() {
            let (text, ask) =
                (t!("Disconnect from {}", server.name), when(&me, move |page: &Self| page.ask_to_disconnect(&server)));
            more.push(MenuItem::new(text, Icon::Remove, ask));
        }
        let chosen = when_told(&me, |page: &Self, s: &Server| page.use_server(s));
        self.server.open(all, now, more, move |s| chosen(&s));
    }
    /// For a PC that was hacked, or one that is to go to another server.
    fn ask_to_disconnect(&self, server: &Server) {
        let (me, server) = (self.me.clone(), server.clone());
        let title = t!("Disconnect from {}?", server.name);
        let text = t!(
            "This PC can't back up to {} or restore from it until you connect it again with a new code. The backups on {} stay there.",
            server.name,
            server.name
        );
        self.app().ask(&title, &text, (t!("Disconnect"), Look::Danger), move |app| {
            let (me, server) = (me.clone(), server.clone());
            app.act(Command::Disconnect { fingerprint: server.fingerprint.clone() }, move |app, answer| match answer {
                Answer::No(why) => app.say(t!("The server wasn't disconnected"), &why),
                _ => {
                    if let Some(page) = me.upgrade() {
                        let mut draft = page.draft.borrow_mut();
                        draft.server.take_if(|now| now.0 == server.fingerprint);
                        drop(draft);
                        page.changed(None);
                    }
                }
            });
        });
    }
    fn connect(&self) {
        let chosen = when_told(&self.me, |page: &Self, s: &Server| page.use_server(s));
        connect::open(&self.app(), move |s| chosen(s));
    }
    fn use_server(&self, s: &Server) {
        self.edit(Part::Target, |d| d.server = Some((s.fingerprint.clone(), s.name.clone())));
    }
    fn open_times(&self) {
        let now = self.draft.borrow().time;
        let entries = (0..12).map(|i| i * 2 + 1).map(|hour| {
            let set = when(&self.me, move |page: &Self| {
                page.time.set_text(&format::time_of(hour, 0));
                page.edit(Part::When, |d| d.time = (hour, 0));
            });
            MenuItem::new(format::time_of(hour, 0), if now == (hour, 0) { Icon::Check } else { Icon::None }, set)
        });
        let start = if now.0 < NO_TIME { usize::from(now.0) / 2 } else { 0 };
        furl_app::ui::menu::open_menu_under(&self.ui(), self.time.rect(), entries.collect(), start);
    }

    // ---- a backup that is there already

    /// Looks for it in the folder or on the server, a moment after somebody has typed the last letter. `may_ask`: for a password, if the folder is on a PC that wants one.
    fn look_soon(&self, place: Option<Target>) {
        if self.looked_into.replace(place.clone()) == place {
            return;
        }
        self.show_existing(Vec::new());
        self.sign_in.show(false);
        let Some((ui, place)) = self.try_ui().zip(place) else { return };
        ui.after(
            0.6,
            self.id(),
            when(&self.me, move |page: &Self| {
                if page.looked_into.borrow().as_ref() == Some(&place) {
                    page.look_for_existing(false);
                }
            }),
        );
    }
    fn look_for_existing(&self, may_ask: bool) {
        let (Some(place), me) = (self.looked_into.borrow().clone(), self.me.clone()) else { return };
        let at = match &place {
            Target::Folder(folder) => Target::Folder(real_path(folder)),
            server => server.clone(),
        };
        let command = Command::FindExisting { at };
        let hear = move |answer: Answer| {
            // somebody may have typed something else meanwhile
            let Some(page) = me.upgrade().filter(|x| x.looked_into.borrow().as_ref() == Some(&place)) else { return };
            page.sign_in.show(false);
            match answer {
                Answer::Existing(all) => page.show_existing(all),
                Answer::SignIn { pc } => {
                    page.sign_in.set_text(t!("Sign in to {} to look for backups", pc));
                    page.sign_in.show(true);
                }
                _ => {}
            }
            page.changed(None);
        };
        if may_ask {
            sign_in::act(&self.app(), command, move |_, answer| answer.into_iter().for_each(&hear));
        } else {
            self.app().act(command, move |_, answer| hear(answer));
        }
    }
    fn show_existing(&self, all: Vec<Existing>) {
        self.existing.clear();
        self.ticks.borrow_mut().clear();
        for (i, x) in all.iter().enumerate() {
            let name = if x.pc.is_empty() { x.file.clone() } else { format!("{} \u{2192} {}", x.pc, x.file) };
            let icon = if x.has_files { Icon::Folder } else { Icon::Pc };
            let tick = self.existing.add(Tick::new(true, icon, name, say::existing(x)));
            tick.set_tag("existing");
            tick.enable(x.refused.is_empty());
            tick.on_click.set(when(&self.me, move |page: &Self| page.continue_one(Some(i))));
            self.ticks.borrow_mut().push(tick);
        }
        let was_chosen = self.continued.take().is_some();
        *self.found.borrow_mut() = all;
        if was_chosen {
            self.name_is_typed.set(false);
            self.changed(None);
        }
    }
    /// The same one once more, or None: a new one after all.
    fn continue_one(&self, which: Option<usize>) {
        let which = which.filter(|x| self.continued.get() != Some(*x));
        self.continued.set(which);
        self.name_is_typed.set(which.is_some());
        if let Some(x) = which.and_then(|i| self.found.borrow().get(i).cloned()) {
            let view = self.app().view();
            let there = |root: &str| {
                let is_it = |d: &&Drive| d.as_image && say::same(Path::new(&d.root), Path::new(root));
                view.iter().flat_map(|v| &v.drives).find(is_it).map(|d| PathBuf::from(&d.root))
            };
            // two PCs can have backups of the same name, and people have to tell them apart here
            let is_taken = view.iter().flat_map(|v| &v.backups).any(|b| b.profile.name.eq_ignore_ascii_case(&x.file));
            let name = if is_taken && !x.pc.is_empty() { format!("{} - {}", x.pc, x.file) } else { x.file.clone() };
            let mut d = self.draft.borrow_mut();
            (d.has_files, d.profile.name) = (x.has_files, name.clone());
            if !x.has_files {
                d.drives = x.drives.iter().filter_map(|x| there(x)).collect();
            }
            drop(d);
            self.name.set_text(&name);
            self.kind.select(usize::from(x.has_files));
            self.drives_shown.borrow_mut().clear();
            view.iter().for_each(|view| self.show_drives(view));
        }
        self.changed(None);
    }
    /// Whether another PC may still add to it: it's from one with another name, or there has been a version just now. On a server no other PC gets at it any more.
    fn may_be_used(&self, x: &Existing) -> bool {
        if x.pc.is_empty() {
            return false;
        }
        let own = self.app().view().map(|v| v.pc.clone()).unwrap_or_default();
        let is_other = furl_engine::key_of(&own) != furl_engine::key_of(&x.pc);
        is_other || x.last.is_some_and(|last| format::now().saturating_sub(last) < STILL_USED)
    }
    fn ask_who_uses(&self, x: &Existing) {
        let pc = &x.pc;
        let text = t!(
            "Only one PC can add to a backup. If you continue it here, {} can't add to it any more. The old versions stay.",
            pc
        );
        let dialog = Dialog::new(t!("Does {} still use this backup?", pc), text, Dialog::WIDTH);
        dialog.add_button(t!("No, continue it here"), Look::Accent, when(&self.me, Self::send_it)).set_tag("continue");
        let new = when(&self.me, |page: &Self| page.continue_one(None));
        dialog.add_button(t!("Yes, start a new one"), Look::Plain, new).set_tag("start-new");
        self.ui().open(dialog);
    }

    // ---- what can be seen

    /// The fields, once.
    fn fill(&self) {
        {
            let d = self.draft.borrow();
            self.kind.select(usize::from(d.has_files));
            self.name.set_text(&d.profile.name);
            self.to.select(usize::from(!d.to_server));
            self.folder.set_text(&d.folder);
            self.time.set_text(&format::time_of(d.time.0, d.time.1));
            self.days.set(d.days);
            self.only_changed.set_on(d.profile.only_changed);
            self.keep_manual.set_on(d.profile.keep_manual);
        }
        self.show_paths();
        if let Some(view) = self.app().view() {
            self.show_drives(&view);
        }
    }
    /// Everything that follows from the draft.
    fn changed(&self, part: Option<Part>) {
        if let Some(part) = part.filter(|part| !self.touched.borrow().contains(part)) {
            self.touched.borrow_mut().push(part);
        }
        let view = self.app().view();
        let others: Vec<Profile> = view.iter().flat_map(|v| &v.backups).map(|b| b.profile.clone()).collect();
        if let Some(view) = view.as_ref().filter(|_| !self.name_is_typed.get()) {
            let mut p = self.draft.borrow().profile();
            let free = |name: &str| !others.iter().any(|x| furl_engine::key_of(&x.name) == furl_engine::key_of(name));
            p.name = say::suggested_name(&p.what, view, free);
            self.name.set_text(&p.name);
            self.draft.borrow_mut().profile.name = p.name;
        }
        let (d, p) = (self.draft.borrow(), self.draft.borrow().profile());
        self.drives_panel.show(!d.has_files);
        self.files_panel.show(d.has_files);
        self.about.set(
            if d.has_files {
                t!("The first backup saves everything. After that, each backup only adds what's new.")
            } else {
                t!("The first backup saves everything. After that, each backup only adds what's new. You can still get single files back.")
            },
            Tok::Text2,
        );
        let may_change = view.as_ref().is_some_and(|v| v.may_change);
        let folder = d.folder.trim();
        let can_look = self.original.is_none() && may_change && (d.to_server || is_whole(Path::new(folder)));
        // what has no server yet has nothing to look for
        let has_place = |x: &Target| !matches!(x, Target::Server { fingerprint, .. } if fingerprint.is_empty());
        let look_into = can_look.then(|| p.target.clone()).filter(has_place);
        let continued = self.continued.get().and_then(|i| self.found.borrow().get(i).cloned());
        let has_any = !self.found.borrow().is_empty();
        self.existing_head.show(has_any);
        self.existing_panel.show(has_any);
        self.existing_note.show(continued.is_some());
        self.existing_note.set(continued.as_ref().map_or(String::new(), say::what_it_means), Tok::Text2);
        let ticks = self.ticks.borrow();
        ticks.iter().enumerate().for_each(|(i, tick)| tick.set_on(self.continued.get() == Some(i)));
        drop(ticks);
        self.server.show(d.to_server);
        self.folder_line.show(!d.to_server);
        let server = d.server.as_ref().and_then(|s| view.as_ref()?.servers.iter().find(|x| x.fingerprint == s.0));
        match (&d.server, server) {
            (None, _) => self.server.set(t!("Choose a server")),
            (Some((_, name)), server) => {
                let free = server.and_then(|s| s.free);
                let note = free.map_or(String::new(), |n| t!("{} free", format::size_round(n)));
                self.server.set_all(Icon::Server, name.clone(), note);
            }
        }
        let is_moved = self.original.as_ref().is_some_and(|old| !is_same_place(&old.target, &p.target));
        self.moved.show(is_moved && p.mistake().is_none());

        let has_time = d.rhythm != Rhythm::Hours;
        self.rhythm.set(Rhythm::ALL.iter().find(|x| x.0 == d.rhythm).map_or("", |x| words::of(x.1)));
        self.hours.set(say::every_hours(d.hours));
        self.hours.show(!has_time);
        if let Some(time) = self.time.parent() {
            time.show(has_time);
        }
        self.days.show(d.rhythm == Rhythm::SomeDays);
        self.when_off.show(has_time);

        self.keep.enable(!d.to_server);
        // without a rule all of them stay anyway, and a server always keeps them
        self.keep_manual.show(!d.to_server && p.keep.is_some());
        self.keep.set(match (d.to_server, server.and_then(|s| s.keep), p.keep) {
            (true, Some(keep), _) => t!("The server decides: {}", say::keep(&keep)),
            (true, None, _) => t!("The server decides").into(),
            (false, _, Some(keep)) => say::keep(&keep),
            (false, _, None) => t!("Keep all versions").into(),
        });
        self.cpu.set(say::rank(p.cpu));
        self.disk.set(say::rank(p.disk));
        self.threads.set(say::threads(p.threads));
        self.network.set(say::network(p.most_mb));
        self.network_line.show(d.to_server);
        self.only_changed.show(!d.has_files && crate::changes::IS_TRUSTED);

        // what is wrong, at its place if somebody has been there, and at the button
        let clash = || {
            let mut p = p.clone();
            if let Some(x) = &continued {
                // whatever people call it here, the archive is called what it's called
                (p.pc, p.file) = (x.pc.clone(), x.file.clone());
                let other = at_the_same_place(&others, &p)?;
                let why = t!(
                    "Your backup \"{}\" uses the same archive. Remove it from your list of backups first, then continue this one. The archive stays.",
                    other.name
                );
                return Some((Part::Target, why));
            }
            if p.id == 0 {
                p.pc = view.as_ref().map(|v| v.pc.clone()).unwrap_or_default();
            }
            let other = at_the_same_place(&others, &p)?;
            Some((Part::Name, t!("\"{}\" already has this name at the same place. Choose another name.", other.name)))
        };
        let wrong = p.mistake().map(|(part, why)| (part, words::of(why).to_string())).or_else(clash);
        for (part, words) in &self.mistakes {
            let here = wrong.as_ref().filter(|x| x.0 == *part && self.touched.borrow().contains(part));
            words.set(here.map_or("", |x| &x.1), Tok::Bad);
        }
        let is_wrong = |part| wrong.as_ref().is_some_and(|x| x.0 == part) && self.touched.borrow().contains(&part);
        self.name.set_error(is_wrong(Part::Name));
        self.folder.set_error(is_wrong(Part::Target));
        self.time.set_error(is_wrong(Part::When) && d.time.0 == NO_TIME);
        let reason = match (&view, &wrong) {
            (None, _) => t!("The backup service isn't answering.").into(),
            (Some(view), _) if !view.may_change => words::of(say::ONLY_ADMINISTRATORS).into(),
            (_, Some((_, why))) => why.clone(),
            _ => String::new(),
        };
        self.save.enable(reason.is_empty() && !self.is_sending.get());
        self.save.set_tooltip(reason.clone());
        self.reason.set(reason, Tok::Text2);
        if self.original.is_none() {
            self.save.set_text(if continued.is_some() { t!("Continue backup") } else { t!("Create backup") });
        }
        drop(d);
        self.look_soon(look_into);
        self.relayout();
    }

    fn send(&self) {
        let continued = self.continued.get().and_then(|i| self.found.borrow().get(i).cloned());
        match continued.filter(|x| self.may_be_used(x)) {
            Some(x) => self.ask_who_uses(&x),
            None => self.send_it(),
        }
    }
    fn send_it(&self) {
        let continued = self.continued.get().and_then(|i| self.found.borrow().get(i).cloned());
        let (mut profile, me) = (self.draft.borrow().profile(), self.me.clone());
        if let Target::Folder(to) = &mut profile.target {
            *to = real_path(to); // it may have been typed
        }
        let done = match (&self.original, &continued) {
            (Some(_), _) => t!("{} was saved", profile.name),
            (None, None) => t!("{} was created", profile.name),
            (None, Some(_)) => t!("{} goes on here", profile.name),
        };
        let profile = Box::new(profile);
        let command = match continued {
            Some(Existing { pc, file, .. }) => Command::Continue { profile, pc, file },
            None => Command::Set(profile),
        };
        self.is_sending.set(true);
        self.changed(None);
        sign_in::act(&self.app(), command, move |app, answer| {
            let page = me.upgrade();
            if let Some(page) = &page {
                page.is_sending.set(false);
                page.changed(None);
            }
            match answer {
                None => {}
                Some(Answer::No(why)) => app.say(t!("The backup wasn't saved"), &why),
                _ => {
                    // unless somebody has gone elsewhere meanwhile
                    if page.is_some() && app.place() == Place::Edit {
                        app.show(Place::Backups);
                    }
                    app.ui().toast(&done[..], Icon::Check);
                }
            }
        });
    }
}
fn is_same_place(a: &Target, b: &Target) -> bool {
    match (a, b) {
        (Target::Folder(a), Target::Folder(b)) => say::same(a, b),
        (Target::Server { fingerprint: a, .. }, Target::Server { fingerprint: b, .. }) => a == b,
        _ => false,
    }
}
impl Page for EditPage {
    fn news(&self, view: Option<&View>) {
        if let Some(view) = view {
            self.show_drives(view);
        }
        self.changed(None);
    }
    fn shortcut(&self, e: &KeyEvent) -> bool {
        let wanted = e.vk == key::ENTER && !e.mods.alt && self.save.enabled();
        if wanted {
            self.send();
        }
        wanted
    }
}
impl Widget for EditPage {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let (ui, mut r) = (self.ui(), self.rect().inset_by(24.0, 0.0));
        let room = ui.text().room();
        r.cut_top(4.0, 0.0);
        let head = r.cut_top(40.0, 14.0);
        self.title.place(head.middle(head.w, ui.text().line_height(Type::Title)));
        r.cut_bottom(24.0, 0.0);
        let wide = ((r.w - 28.0) * 0.41).clamp(300.0 * room, 440.0 * room);
        let mut right = r.cut_right(wide, 28.0);
        self.save.place(right.cut_bottom(36.0, 8.0));
        let reason = self.reason.measure(right.w).h;
        self.reason.place(right.cut_bottom(reason, if reason > 0.0 { 8.0 } else { 0.0 }));
        r.w = r.w.min(760.0 * room);
        self.left.place(r);
        self.right.place(right);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        self.title.label()
    }
}

/// A time that can be typed, and the usual ones in a menu at the end of the field.
struct TimeOfDay {
    base: Base,
    field: Rc<TextField>,
    menu: Rc<DropDown>,
}
impl TimeOfDay {
    fn new(field: Rc<TextField>, menu: Rc<DropDown>) -> Rc<Self> {
        let all = Rc::new_cyclic(|me| Self { base: Base::new(me), field, menu });
        all.field.set_end_room(28.0);
        all.add(all.field.clone());
        all.add(all.menu.clone());
        all
    }
}
impl Widget for TimeOfDay {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 32.0)
    }
    fn layout(&self) {
        let r = self.rect();
        self.field.place(r);
        self.menu.place(rect(r.right() - 29.0, r.y + 3.0, 26.0, 26.0));
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
    }
}
