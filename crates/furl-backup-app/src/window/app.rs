//! What the window knows, and how it talks to the service: always in other threads, so that the window never waits.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use furl_app::base::words;
use furl_app::core::settings::{Settings, ThemeChoice};
use furl_app::core::worker::{Inbox, LatestWorker, elsewhere, or_error};
use furl_app::gfx::app_icon::draw_app_icon;
use furl_app::gfx::canvas::translation;
use furl_app::gfx::density;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::TextEngine;
use furl_app::gfx::theme::{DARK, Theme, Tok};
use furl_app::shell::platform;
use furl_app::shell::window::{PCWSTR, Program, WindowOf, w};
use furl_app::t;
use furl_app::ui::controls::Look;
use furl_app::ui::dialog::Dialog;
use furl_app::ui::host::Host;
use furl_app::ui::menu::{MenuItem, open_menu_under};
use furl_app::ui::title_bar::TitleBar;
use furl_app::ui::ui::Ui;
use furl_app::ui::widget::*;

use super::SETTINGS;
use super::backups::BackupsPage;
use super::edit::EditPage;
use super::history::HistoryPage;
use super::others::OthersPage;
use super::parts::{NewVersion, Problem};
use super::reader;
use super::say;
use super::sign_in;
use super::silent::SilentPage;
use super::stick::StickPage;
use super::versions::VersionsPage;
use crate::model::{Answer, Backend, Backup, Command, Update, View};
use crate::profile::Profile;
use crate::tray;
use crate::when::MINUTE;

/// So often the window looks for news, in seconds.
const EVERY: f64 = 1.0;

/// Where people are. If the service does not answer something else can be seen there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Backups,
    Others,
    Stick,
    Edit,
    /// Of one backup.
    History,
    /// Of the backups of another PC.
    Versions,
}
pub trait Page: Widget {
    /// The service has answered, or not. Usually nothing has changed.
    fn news(&self, view: Option<&View>);
    fn has_back(&self) -> bool {
        true
    }
    fn shortcut(&self, _: &KeyEvent) -> bool {
        false
    }
}

#[derive(Clone, Default, PartialEq)]
enum Strip {
    #[default]
    Nothing,
    Problem(String),
    /// And whether whoever has opened the window may install it.
    /// With what is wrong, if something is: perhaps the newer one puts that right.
    Update(Update, bool, Option<String>),
}

type Then = Box<dyn FnOnce(&Rc<App>, Answer)>;
pub struct App {
    me: Weak<App>,
    host: Weak<dyn Host>,
    ui: Rc<Ui>,
    backend: Arc<dyn Backend>,
    look: (ThemeChoice, bool),
    /// For a window with other rights, which may belong to somebody else: it is to look the same.
    settings_file: Option<PathBuf>,
    theme: RefCell<Rc<Theme>>,
    title_bar: Rc<TitleBar>,
    page: RefCell<Option<Rc<dyn Page>>>,
    place: Cell<Place>,

    /// What the service has said last. None: it did not answer.
    view: RefCell<Option<Rc<View>>>,
    has_answered: Cell<bool>,
    for_news: RefCell<Vec<Box<dyn FnOnce(Option<&View>)>>>,
    /// What lies between title bar and page.
    strip: RefCell<Strip>,
    /// The version that somebody wants to hear of later. That lasts until the window is opened again.
    put_off: RefCell<String>,
    /// The minute of the last news.
    shown_at: Cell<u64>,
    looker: LatestWorker,
    /// What is on its way may be from before something was done.
    look_again: Cell<bool>,
    timer: u32,
    seen: Cell<bool>,

    opener: LatestWorker,
    answers: Inbox<(u32, Answer)>,
    /// How many commands are on their way.
    sending: Arc<AtomicU32>,
    /// Who waits for what has been sent.
    waiting: RefCell<HashMap<u32, Then>>,
    /// Backups that somebody has just done something with, and whether that is done. Until their new state is there, nobody can press the same button twice.
    touched: RefCell<HashMap<u32, bool>>,
}
impl App {
    pub fn new(
        host: &Weak<dyn Host>, text: Rc<TextEngine>, (settings, file): (&Settings, Option<PathBuf>),
        backend: Arc<dyn Backend>,
    ) -> Rc<Self> {
        words::speak(settings.language.unwrap_or_else(platform::language));
        text.use_compact(settings.compact);
        let app = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            host: host.clone(),
            ui: Ui::new(host, text),
            backend,
            look: (settings.theme, settings.compact),
            settings_file: file,
            theme: RefCell::new(Rc::new(DARK.clone())),
            title_bar: TitleBar::new(say::NAME, |c, r| {
                // as large as it is in pixels, because it has more turns then
                let (at, mut there) = (r.middle(24.0, 24.0), translation(0.0, 0.0));
                (there.m11, there.m22) = (1.0 / c.scale, 1.0 / c.scale);
                (there.m31, there.m32) = (c.snap(at.x), c.snap(at.y));
                let _there = c.transform(there);
                draw_app_icon(c, (24.0 * c.scale).round());
            }),
            page: RefCell::default(),
            place: Cell::new(Place::Backups),
            view: RefCell::default(),
            has_answered: Cell::default(),
            for_news: RefCell::default(),
            strip: RefCell::default(),
            put_off: RefCell::default(),
            shown_at: Cell::default(),
            looker: LatestWorker::default(),
            look_again: Cell::default(),
            timer: next_id(),
            seen: Cell::new(true),
            opener: LatestWorker::default(),
            answers: Inbox::new({
                let me = me.clone();
                move |(number, answer)| {
                    if let Some(app) = me.upgrade() {
                        app.answered(number, answer);
                    }
                }
            }),
            sending: Arc::default(),
            waiting: RefCell::default(),
            touched: RefCell::default(),
        });
        let (bar, me) = (&app.title_bar, &app.me);
        bar.back.on_click(when(me, Self::go_back));
        bar.settings.set_tooltip("");
        bar.settings.set_label(t!("Menu"));
        bar.settings.on_click(when(me, Self::open_menu));
        app.ui.set_frame(bar.clone(), TitleBar::HEIGHT);
        let me = me.clone();
        app.ui.set_accelerator(move |e| me.upgrade().is_some_and(|app| app.accelerator(e)));
        app.show(Place::Backups);
        app.look();
        app
    }
    pub fn host(&self) -> Rc<dyn Host> {
        self.host.upgrade().expect("the window goes last")
    }
    pub fn ui(&self) -> &Rc<Ui> {
        &self.ui
    }
    pub fn view(&self) -> Option<Rc<View>> {
        self.view.borrow().clone()
    }
    pub fn place(&self) -> Place {
        self.place.get()
    }
    /// Nobody waits for the service at this moment.
    pub fn is_idle(&self) -> bool {
        !self.looker.busy() && self.waiting.borrow().is_empty()
    }
    pub fn use_theme(&self, theme: Theme) {
        *self.theme.borrow_mut() = Rc::new(theme);
        self.ui.invalidate();
    }

    // ---- news

    /// Asks the service how things are. If it is being asked already, once more after that.
    pub fn look(&self) {
        if self.looker.busy() {
            return self.look_again.set(true);
        }
        self.ui.cancel_timers(self.timer);
        let (backend, me) = (self.backend.clone(), self.me.clone());
        let ask = move |_: &_| Some(or_error(|| Ok(backend.look())).unwrap_or(None));
        self.looker.run(&*self.host(), ask, move |view| {
            if let Some(app) = me.upgrade() {
                app.news(view);
            }
        });
    }
    fn news(&self, view: Option<View>) {
        // what it says may be the same, but "today" is not for ever
        let minute = furl_app::base::format::now() / MINUTE;
        let mut is_news = !self.has_answered.replace(true) | (self.shown_at.replace(minute) != minute);
        if self.view.borrow().as_deref() != view.as_ref() {
            *self.view.borrow_mut() = view.map(Rc::new);
            is_news = true;
            self.show_strip();
        }
        if self.look_again.take() {
            self.look();
        } else {
            let before = self.touched.borrow().len();
            self.touched.borrow_mut().retain(|_, is_done| !*is_done);
            is_news |= self.touched.borrow().len() != before;
            let waiting = self.for_news.take();
            let view = self.view();
            waiting.into_iter().for_each(|f| f(view.as_deref()));
            if self.seen.get() {
                self.ui.after(EVERY, self.timer, when(&self.me, Self::look));
            }
        }
        // what somebody is typing stays, whatever happens to the service
        let is_silent = self.page().is_some_and(|page| (&*page as &dyn Widget).as_a::<SilentPage>().is_some());
        if self.place() != Place::Edit && is_silent != self.view.borrow().is_none() {
            self.show(self.place());
        }
        if is_news || is_silent {
            self.tell_page();
        }
    }
    /// What is wrong with everything is always there, and beside it a newer version, unless that is on its way already.
    fn show_strip(&self) {
        let view = self.view();
        let now = match view.as_deref() {
            Some(View { update: Some(update), may_change, problem, .. })
                if update.version != *self.put_off.borrow() && !(update.is_coming && problem.is_some()) =>
            {
                Strip::Update(update.clone(), *may_change, problem.clone())
            }
            Some(View { problem: Some(problem), .. }) => Strip::Problem(problem.clone()),
            _ => Strip::Nothing,
        };
        if *self.strip.borrow() == now {
            return;
        }
        match &now {
            Strip::Nothing => self.ui.hide_strip(),
            Strip::Problem(problem) => {
                self.ui.show_strip(Problem::new(problem));
                self.ui.announce(&words::of_any(problem));
            }
            Strip::Update(update, may_change, problem) => {
                self.ui.show_strip(NewVersion::new(&self.me, update, *may_change, problem.as_deref()));
                problem.iter().for_each(|x| self.ui.announce(&words::of_any(x)));
                self.ui.announce(&t!("Furl {} is available", update.version));
            }
        }
        *self.strip.borrow_mut() = now;
    }
    pub fn update_now(&self) {
        self.tell_service(0, Command::UpdateNow, "Furl couldn't be updated");
    }
    pub fn put_update_off(&self) {
        if let Some(update) = self.view().and_then(|x| x.update.clone()) {
            *self.put_off.borrow_mut() = update.version;
        }
        self.show_strip();
    }
    /// What is known already.
    fn tell_page(&self) {
        if let Some(page) = self.page().filter(|_| self.has_answered.get()) {
            page.news(self.view().as_deref());
        }
    }
    /// Nobody has to ask for a window that is minimized.
    fn set_seen(&self, on: bool) {
        if self.seen.replace(on) == on {
            return;
        }
        if on { self.look() } else { self.ui.cancel_timers(self.timer) }
    }

    // ---- what people do

    /// Sends this to the service. `then` hears what came of it.
    pub fn act(&self, command: Command, then: impl FnOnce(&Rc<App>, Answer) + 'static) {
        let number = next_id();
        self.waiting.borrow_mut().insert(number, Box::new(then));
        let (backend, sender) = (self.backend.clone(), self.answers.sender(&*self.host()));
        let sending = self.sending.clone();
        sending.fetch_add(1, Ordering::AcqRel);
        let work = move || {
            let answer = or_error(|| Ok(backend.act(command)));
            sending.fetch_sub(1, Ordering::AcqRel);
            sender.send((number, answer.unwrap_or_else(|e| Answer::No(e.to_string()))));
        };
        elsewhere(work, |work| std::thread::Builder::new().name("furl backup command".into()).spawn(work).map(drop));
    }
    /// The window is gone. What was clicked just before is still to reach the service, but nobody waits long for that.
    pub fn finish(&self) {
        let end = Instant::now() + Duration::from_secs(5);
        while self.sending.load(Ordering::Acquire) > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn answered(&self, number: u32, answer: Answer) {
        let then = self.waiting.borrow_mut().remove(&number);
        if let Some((then, me)) = then.zip(self.me.upgrade()) {
            then(&me, answer);
        }
        self.look();
    }
    /// The same, if all that there is to say about it is why it did not work. `id`: the backup that it is about, or 0.
    pub fn tell_service(&self, id: u32, command: Command, failed: &'static str) {
        if id != 0 {
            self.touched.borrow_mut().insert(id, false);
        }
        self.act(command, move |app, answer| {
            if id != 0 {
                app.touched.borrow_mut().insert(id, true);
            }
            if let Answer::No(why) = answer {
                app.say(words::of(failed), &why);
            }
        });
        self.tell_page();
    }
    /// Other settings for a backup that is there.
    pub fn save(&self, profile: Profile, failed: &'static str) {
        let id = profile.id;
        self.touched.borrow_mut().insert(id, false);
        sign_in::save(self, profile, move |app, answer| {
            app.touched.borrow_mut().insert(id, true);
            app.look();
            if let Some(Answer::No(why)) = answer {
                app.say(words::of(failed), &why);
            }
        });
        self.tell_page();
    }
    pub fn is_touched(&self, id: u32) -> bool {
        self.touched.borrow().contains_key(&id)
    }
    /// With Furl. `place`: what it is on, for people.
    pub fn open_archive(&self, archive: &str, place: &str) {
        let (archive, place, me) = (PathBuf::from(archive), place.to_string(), self.me.clone());
        // on a network it can take half a minute to hear that something is not there
        let look = move |_: &_| Some(std::fs::metadata(&archive).map(|_| archive).map_err(|e| e.kind()));
        self.opener.run(&*self.host(), look, move |found| {
            let Some(app) = me.upgrade() else { return };
            let why = match found {
                // whoever opens a program in there must not give it administrator rights
                Ok(archive) if app.view().is_some_and(|x| x.may_change) => {
                    if app.host().open_file_without_rights(&archive) {
                        return;
                    }
                    t!("Windows couldn't start Furl.").into()
                }
                Ok(archive) if app.host().open_file(&archive) => return,
                Err(ErrorKind::PermissionDenied) => {
                    t!("Only administrators and the person who set up this backup can open it.").into()
                }
                _ => t!("{} can't be reached. Connect the drive or the network folder and try again.", place),
            };
            app.say(t!("The backup can't be opened"), &why);
        });
    }
    /// In a window of its own, which reads it through the service.
    pub fn open_on_server(&self, backup: &Backup) {
        let why = if !backup.may_stop {
            t!("Only administrators and the person who set up this backup can open it.")
        } else if self.host().start_without_rights(&reader::words_for(backup, self.settings_file.as_deref())) {
            return;
        } else {
            t!("Windows couldn't start Furl.")
        };
        self.say(t!("The backup can't be opened"), why);
    }
    /// A message with nothing to decide.
    pub fn say(&self, title: &str, text: &str) {
        let dialog = Dialog::new(title, words::of_any(text), Dialog::WIDTH);
        dialog.set_icon(Icon::Warning, Tok::Warn);
        dialog.add_button(t!("OK"), Look::Accent, || {}).set_tag("ok");
        self.ui.open(dialog);
    }
    pub fn ask(&self, title: &str, text: &str, (yes, look): (&str, Look), action: impl Fn(&App) + 'static) {
        let dialog = Dialog::new(title, text, Dialog::WIDTH);
        dialog.add_button(yes, look, when(&self.me, action)).set_tag("yes");
        dialog.add_button(t!("Cancel"), Look::Plain, || {}).set_tag("cancel");
        self.ui.open(dialog);
    }

    // ---- where people are

    /// Calls this with the next news, whatever they are.
    pub fn when_news(&self, f: impl FnOnce(Option<&View>) + 'static) {
        self.for_news.borrow_mut().push(Box::new(f));
        self.look();
    }
    #[cfg(feature = "dev")]
    pub fn begin_anew(&self) {
        self.view.take();
        self.has_answered.set(false);
        self.show(Place::Backups);
        self.look();
    }

    pub fn page(&self) -> Option<Rc<dyn Page>> {
        self.page.borrow().clone()
    }
    pub fn page_as<T: Page>(&self) -> Option<Rc<T>> {
        let any: Rc<dyn std::any::Any> = self.page()?;
        any.downcast().ok()
    }
    pub fn show(&self, place: Place) {
        if self.view.borrow().is_none() && self.has_answered.get() {
            self.put(place, SilentPage::new(&self.me));
        } else if place == Place::Others {
            self.put(place, OthersPage::new(&self.me));
        } else if place == Place::Stick {
            self.put(place, StickPage::new(&self.me));
        } else {
            self.put(Place::Backups, BackupsPage::new(&self.me));
        }
    }
    /// The same window with administrator rights, in place of this one. Windows asks first.
    pub fn take_rights(&self) {
        let settings =
            self.settings_file.as_ref().map_or(String::new(), |file| format!("--settings \"{}\"", file.display()));
        if self.host().open_as_administrator(&settings) {
            self.host().close_window();
        }
    }
    pub fn show_history(&self, id: u32) {
        self.put(Place::History, HistoryPage::new(&self.me, id));
    }
    pub fn show_versions(&self, fingerprint: String) {
        self.put(Place::Versions, VersionsPage::new(&self.me, fingerprint));
    }
    /// None: a new backup.
    pub fn edit(&self, profile: Option<Profile>) {
        if let Some(view) = self.view().filter(|v| v.may_change) {
            self.put(Place::Edit, EditPage::new(&self.me, &view, profile));
        }
    }
    fn put<T: Page>(&self, place: Place, page: Rc<T>) {
        self.place.set(place);
        self.ui.set_view(page.clone());
        self.title_bar.show_title(say::NAME.into(), page.has_back());
        drop(self.page.replace(Some(page)));
        self.tell_page();
    }
    pub fn go_back(&self) {
        if !self.ui.modal() && self.page().is_some_and(|page| page.has_back()) {
            self.show(if self.place() == Place::Versions { Place::Others } else { Place::Backups });
        }
    }
    fn accelerator(&self, e: &KeyEvent) -> bool {
        const N: u16 = key::of('N');
        if self.page().is_some_and(|page| page.shortcut(e)) {
            return true;
        }
        match e.vk {
            key::ESCAPE if e.mods == Mods::default() => self.go_back(),
            key::LEFT if e.mods == Mods::ALT => self.go_back(),
            N if e.mods == Mods::CTRL && self.place() != Place::Edit => self.edit(None),
            _ => return false,
        }
        true
    }
    fn open_menu(&self) {
        let mut entries = Vec::new();
        if let Some(view) = self.view() {
            let on = view.updates_itself;
            let switch =
                move |app: &App| app.tell_service(0, Command::UpdateItself { on: !on }, "That couldn't be changed");
            let icon = if on { Icon::Check } else { Icon::None };
            let item = MenuItem::new(t!("Install updates automatically"), icon, when(&self.me, switch));
            entries.push(item.enabled(view.may_change).help(if on { t!("On") } else { t!("Off") }));
        }
        let on = tray::is_on(self.settings_file.as_deref());
        let icon = if on { Icon::Check } else { Icon::None };
        let item =
            MenuItem::new(t!("Show an icon in the taskbar"), icon, when(&self.me, move |app: &App| app.show_icon(!on)));
        entries.push(item.help(if on { t!("On") } else { t!("Off") }));
        entries.push(MenuItem::new(t!("About"), Icon::Info, when(&self.me, Self::show_about)));
        open_menu_under(&self.ui, self.title_bar.settings.rect(), entries, 0);
    }
    /// Beside the clock, for whoever this window belongs to.
    fn show_icon(&self, on: bool) {
        let Some(file) = &self.settings_file else { return };
        if !tray::switch(file, on) {
            self.say(t!("That couldn't be changed"), super::tray::not_saved());
        } else if on {
            // it gets no administrator rights, also if this window has them
            self.host().start_without_rights(&format!("{} {SETTINGS} \"{}\"", tray::TRAY, file.display()));
        }
    }
    pub fn show_about(&self) {
        let title = format!("{} {}", say::NAME, env!("CARGO_PKG_VERSION"));
        let text = t!("Backs up drives and folders on a schedule. Furl opens the backups like any other archive.");
        let dialog = Dialog::new(title, text, Dialog::WIDTH);
        dialog.add_button(t!("Done"), Look::Accent, || {}).set_tag("ok");
        self.ui.open(dialog);
    }
}
impl Program for App {
    const CLASS: PCWSTR = w!("FurlBackupWindow");
    const NAME: PCWSTR = w!("Furl Backup");

    fn open(window: &WindowOf<Self>) -> Rc<Self> {
        let o = window.options();
        let mut settings = Settings::load(o.settings.as_deref());
        if o.test {
            settings.language = Some(words::Language::English); // whatever this Windows speaks
        }
        let backend = super::BACKEND.take().expect("whoever makes the window says who answers it");
        Self::new(&window.as_host(), window.text().clone(), (&settings, o.settings.clone()), backend)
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
    fn is_opening(&self) -> bool {
        !self.has_answered.get()
    }
    fn seen(&self, on: bool) {
        self.set_seen(on);
    }
    fn back(&self) {
        self.go_back();
    }
}
