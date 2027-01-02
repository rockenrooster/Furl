//! The app itself: which view is showing, what is open, what is running. Knows nothing about windows or messages; those live
//! behind `Host`.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use furl_engine::archive::attributes::is_link;
use furl_engine::archive::io::{ask_for, local_path, set_web_mark, web_mark};
use furl_engine::*;

use super::archive_model::{ArchiveModel, NodeId, ROOT, simplify};
use super::draft::{Draft, DraftItem, free_name};
use super::job::{Job, JobKind, JobPlan, JobQuestion, Listener, Work};
use super::names::{bare_name, is_disk_image};
use super::scan::name_of;
use super::settings::{Recent, Settings, ThemeChoice};
use super::worker::{LatestWorker, or_error};
use crate::base::format;
use crate::base::geom::*;
use crate::base::words::{self, Language};
use crate::gfx::canvas::Canvas;
use crate::gfx::density;
use crate::gfx::icons::Icon;
use crate::gfx::roll::{Roll, Stripe, brand_bands};
use crate::gfx::text::TextEngine;
use crate::gfx::theme::{DARK, Theme, Tok};
use crate::shell::selection::{Others, Selection};
use crate::ui::anim::{Fade, MENU, Moves};
use crate::ui::controls::Look;
use crate::ui::dialog::Dialog;
use crate::ui::host::{DragOut, Host, TaskbarState};
use crate::ui::list::List;
use crate::ui::title_bar::TitleBar;
use crate::ui::ui::{Overlay, OverlayKind, OverlayState, Ui};
use crate::ui::widget::*;
use crate::update::{Stage, UpdateStatus, Updates, Version};
use crate::views::archive_view::ArchiveView;
use crate::views::changes_sheet::{Changes, changes_sheet};
use crate::views::create_view::CreateView;
use crate::views::dialogs::{confirm, conflict_dialog, error_dialog, links_dialog, password_dialog};
use crate::views::home_view::{HomeView, RecentList};
use crate::views::job_view::JobView;
use crate::views::opening_view::OpeningView;
use crate::views::settings_sheet::settings_sheet;
use crate::views::unfurl_view::{UnfurlView, suggested_folder};
use crate::views::update_banner::UpdateBanner;
use crate::views::update_sheet::{UpdateSheet, available_text};
use crate::views::{DragFiles, View};
use crate::{EXTRACTOR, engine};

// seconds
/// Opening faster than this never shows an empty archive view.
const OPEN_PATIENCE: f64 = 0.12;
/// The same for quiet jobs and the job view.
const QUIET_PATIENCE: f64 = 0.30;
/// Before the list of versions says that it compares two of them.
const COMPARE_PATIENCE: f64 = 0.30;
/// For what can wait until there is something to see.
const AFTER_PICTURE: f64 = 0.2;
/// Worth a flash in the taskbar when it ends in the background.
const LONG_JOB: f64 = 5.0;
/// After the start, before looking for a new version.
const UPDATE_PATIENCE: f64 = 4.0;
/// See `App::backup_offer`.
#[derive(Clone, PartialEq, Debug)]
pub struct BackupOffer {
    /// What is going on, or what went wrong. Empty if the line says enough.
    pub text: String,
    pub button: &'static str,
    pub is_on: bool,
}
/// So long nobody may have touched mouse and keyboard before Furl does something about updates by itself: the look for them takes
/// some work, and the view moves down for the banner.
const HANDS_REST: f64 = 1.0;
/// Explorer starts us once for every selected file; when none has come for this long, that was all.
const GATHER_PATIENCE: f64 = 0.4;
/// The same once it is clear that there are several.
const GATHER_MORE: f64 = 1.0;
/// The same if Explorer has said that some are still to come.
const GATHER_MISSING: f64 = 5.0;

/// An open archive and where the user is in it. Shared by the archive view and jobs that return to it.
#[derive(Default)]
pub struct Session {
    pub path: PathBuf,
    /// The archive that this one lies in, if it is the image of a disk that somebody has opened from there. It stays open, so that people come back to where they were.
    pub around: Option<Rc<Session>>,
    pub password: RefCell<String>,
    /// One of those that the archive keeps, if not the latest one. For an image: of those that the archive around it keeps.
    pub version: Cell<Option<u32>>,
    /// None while loading.
    pub model: RefCell<Option<Arc<ArchiveModel>>>,
    /// Path being browsed, "" at the top.
    pub folder: RefCell<String>,
    pub back: RefCell<Vec<String>>,
    pub forward: RefCell<Vec<String>>,
    pub query: RefCell<String>,
    /// What is in here is about a state that nobody can read any more, see `App::reopen`.
    stale: Cell<bool>,
    /// Row to return to after a reload.
    pub focus_name: RefCell<String>,
    pub scroll: Cell<f64>,
}
impl Session {
    fn new(path: &Path, around: Option<Rc<Session>>) -> Rc<Self> {
        Rc::new(Self { path: path.into(), around, ..Default::default() })
    }
    /// The file that lies on the disk: this archive, or the one around it.
    pub fn on_disk(&self) -> &Path {
        self.around.as_ref().map_or(&self.path, |around| around.on_disk())
    }
}
/// How the engine calls a file in an archive that it opens where it lies. Joining these as paths would make something else of a name like "C:x".
fn path_within(archive: &Path, entry: &str) -> PathBuf {
    let mut path = archive.as_os_str().to_os_string();
    path.push("\\");
    path.push(entry);
    path.into()
}
/// Kinds of drives in an image of a disk that Furl can't look into. The engine shows such a drive as one file, and says in its name what it is: "3 Data (BitLocker).img".
const CLOSED_DRIVES: [&str; 8] = ["BitLocker", "ReFS", "exFAT", "XFS", "Btrfs", "F2FS", "LUKS", "LVM"];

/// What to do with an archive when it is open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Then {
    Browse,
    ExtractAsk,
    ExtractHere,
    Test,
    /// Of a program that has it behind itself.
    Unfurl,
    /// What had to wait for the password, see `App::unlock`.
    GoOn,
}
/// Sees to it that the archive can be opened under its path. Called in another thread every time before it is opened, and may take a while.
pub type Bring = Arc<dyn Fn() -> Result<()> + Send + Sync>;
/// What a self-extracting archive has been told on its command line.
#[derive(Clone, Default, Debug)]
pub struct Wishes {
    pub folder: Option<PathBuf>,
    pub password: String,
    /// Without any question.
    pub at_once: bool,
    /// What would be opened afterwards is not to be.
    pub leave_closed: bool,
}

/// All that is at the top of an archive, if it still lies beside it: that is where most archives are made.
fn beside(archive: &Path, model: &ArchiveModel) -> Option<Vec<PathBuf>> {
    let folder = archive.parent()?;
    let top: Vec<PathBuf> = model.children(ROOT).iter().map(|&id| folder.join(model.name(id))).collect();
    (!top.is_empty() && top.iter().all(|path| path.exists())).then_some(top)
}

/// The job that is running.
struct Current {
    job: Job,
    kind: JobKind,
    subject: String,
    stripes: Vec<Stripe>,
    quiet: bool,
    failure: String,
    /// Where the files of a new version come from.
    sources: Vec<PathBuf>,
    then: Option<Box<dyn FnOnce(&Result<Stats>)>>,
}

/// Invisible, takes every click and key.
struct Shield {
    base: Base,
    overlay: OverlayState,
}
impl Overlay for Shield {
    fn overlay(&self) -> &OverlayState {
        &self.overlay
    }
    fn dismiss(&self) -> bool {
        false
    }
}
impl Widget for Shield {
    fn base(&self) -> &Base {
        &self.base
    }
    fn takes_mouse(&self) -> bool {
        true
    }
    fn mouse_down(&self, _: &MouseEvent) -> bool {
        true
    }
    fn key_down(&self, _: &KeyEvent) -> bool {
        true
    }
    fn paint(&self, c: &Canvas) {
        self.overlay.shown(c);
    }
}

pub struct App {
    me: Weak<App>,
    host: Weak<dyn Host>,
    pub ui: Rc<Ui>,
    pub settings: RefCell<Settings>,
    settings_file: Option<PathBuf>,
    /// What this window has read or written there the last time.
    saved: Arc<Mutex<Settings>>,
    save_order: Cell<u32>,
    theme: RefCell<Rc<Theme>>,
    /// What Windows uses: dark, high contrast.
    system: Cell<(bool, bool)>,
    title_bar: Rc<TitleBar>,
    view: RefCell<Option<Rc<dyn View>>>,

    pub draft: RefCell<Option<Rc<RefCell<Draft>>>>,
    pub session: RefCell<Option<Rc<Session>>>,
    /// Explorer has started us for one task; finishing it closes the window.
    pub one_task: Cell<bool>,
    /// In a window that has only room for that.
    small: Cell<bool>,
    /// The program is an archive that unpacks itself, and this window is there for nothing else.
    wishes: RefCell<Option<Wishes>>,
    /// This window is there for one archive that lies somewhere else, and can only read it.
    bring: RefCell<Option<Bring>>,
    /// What the small window has grown by; it does not shrink again under the pointer.
    grown: Cell<f32>,
    /// The last job of this window did all that it was to do.
    went_well: Cell<bool>,
    /// To be opened when all is unpacked, with its size and time.
    open_after: RefCell<Option<(PathBuf, u64, u64)>>,
    /// What somebody wants to do with files whose password nobody has given yet, see `unlock`.
    waits_for_password: RefCell<Option<Box<dyn FnOnce(&App)>>>,

    opener: LatestWorker,
    load_timer: u32,
    job_timer: u32,
    update_timer: u32,
    banner_timer: u32,
    gather_timer: u32,
    drop_timer: u32,
    sheet_timer: u32,
    compare_timer: u32,
    /// Files from Explorer that are to be packed at once.
    gathered: RefCell<Vec<PathBuf>>,
    /// All that is selected there, as soon as it has said so.
    selected: RefCell<Option<Selection>>,
    asker: LatestWorker,
    comparer: LatestWorker,
    /// That was all of them; whoever comes now is on their own.
    pub on_gathered: Handler,
    job: RefCell<Option<Current>>,
    /// What the engine was asked for last, for tests.
    #[cfg(feature = "dev")]
    pub last_work: RefCell<Work>,
    job_view: RefCell<Option<Rc<JobView>>>,
    /// Of a quiet job that has not taken long enough to be shown.
    waiting_view: RefCell<Option<Rc<JobView>>>,
    /// Keeps hands off while a quiet job runs.
    shield: RefCell<Option<Rc<Shield>>>,
    /// Widget id of the last question about the job: the dialog may be long gone.
    question: Cell<u32>,
    temporary_count: Cell<u32>,
    dragging: Cell<bool>,
    dragging_out: Cell<bool>,
    drag_in: Cell<Fade>,

    updates: RefCell<Option<Rc<dyn Updates>>>,
    update_offered: Cell<bool>,
    /// Furl Backup, which somebody wants to have: whoever gets its installer, whether that is going on, and why it didn't work.
    backup: RefCell<Option<Rc<dyn Updates>>>,
    adding_backup: Cell<bool>,
    backup_trouble: RefCell<String>,
    /// From "Update now" until it is installed, cancelled or has failed.
    updating: Cell<bool>,
    /// What kept us from installing, although the installer is ready.
    update_trouble: RefCell<String>,
    /// Only made when there is something to say.
    banner: RefCell<Option<Rc<UpdateBanner>>>,
    /// Somebody has said "Later".
    update_later: Cell<bool>,
}

impl App {
    pub fn new(
        host: &Weak<dyn Host>, text: Rc<TextEngine>, settings: Settings, settings_file: Option<PathBuf>,
    ) -> Rc<Self> {
        words::speak(settings.language.unwrap_or_else(crate::shell::platform::language));
        text.language_changed();
        text.use_compact(settings.compact);
        let app = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            host: host.clone(),
            ui: Ui::new(host, text),
            saved: Arc::new(Mutex::new(settings.clone())),
            settings: RefCell::new(settings),
            settings_file,
            save_order: Cell::default(),
            theme: RefCell::new(Rc::new(DARK.clone())),
            system: Cell::new((true, false)),
            title_bar: TitleBar::new("Furl", |c, r| {
                Roll::fitted(20.0, c.scale).draw_still(c, r, &brand_bands(c.theme), 0.0);
            }),
            view: RefCell::default(),
            draft: RefCell::default(),
            session: RefCell::default(),
            one_task: Cell::default(),
            small: Cell::default(),
            wishes: RefCell::default(),
            bring: RefCell::default(),
            grown: Cell::default(),
            went_well: Cell::default(),
            open_after: RefCell::default(),
            waits_for_password: RefCell::default(),
            opener: LatestWorker::default(),
            load_timer: next_id(),
            job_timer: next_id(),
            update_timer: next_id(),
            banner_timer: next_id(),
            gather_timer: next_id(),
            drop_timer: next_id(),
            sheet_timer: next_id(),
            compare_timer: next_id(),
            gathered: RefCell::default(),
            selected: RefCell::default(),
            asker: LatestWorker::default(),
            comparer: LatestWorker::default(),
            on_gathered: Handler::default(),
            job: RefCell::default(),
            #[cfg(feature = "dev")]
            last_work: RefCell::default(),
            job_view: RefCell::default(),
            waiting_view: RefCell::default(),
            shield: RefCell::default(),
            question: Cell::default(),
            temporary_count: Cell::default(),
            dragging: Cell::default(),
            dragging_out: Cell::default(),
            drag_in: Cell::default(),
            updates: RefCell::default(),
            update_offered: Cell::default(),
            backup: RefCell::default(),
            adding_backup: Cell::default(),
            backup_trouble: RefCell::default(),
            updating: Cell::default(),
            update_trouble: RefCell::default(),
            banner: RefCell::default(),
            update_later: Cell::default(),
        });
        let bar = &app.title_bar;
        bar.back.on_click(when(&app.me, Self::go_back));
        bar.update.on_click(when(&app.me, Self::show_update));
        bar.settings.on_click(when(&app.me, Self::show_settings));
        app.ui.set_frame(bar.clone(), TitleBar::HEIGHT);
        let me = app.me.clone();
        app.ui.set_accelerator(move |e| me.upgrade().is_some_and(|app| app.accelerator(e)));
        let me = app.me.clone();
        app.ui.set_paint_above_view(move |c| {
            if let Some(app) = me.upgrade() {
                app.paint_drag_outline(c);
            }
        });
        app
    }
    pub fn weak(&self) -> Weak<Self> {
        self.me.clone()
    }
    /// The window goes last.
    pub fn host(&self) -> Rc<dyn Host> {
        self.host.upgrade().expect("the window is gone")
    }
    pub fn title_bar(&self) -> &TitleBar {
        &self.title_bar
    }

    // ---- settings and theme

    /// Soon, and in another thread: a busy disk can take its time.
    pub fn save_settings(&self) {
        if let Some(file) = self.settings_file.clone().filter(|_| !EXTRACTOR) {
            let (settings, order) = (self.settings.borrow().clone(), self.next_order());
            let saved = self.saved.clone();
            let write = move || write_settings(&settings, &saved, &file, order);
            _ = std::thread::Builder::new().name("furl settings".into()).spawn(write);
        }
    }
    /// Now, before the program ends.
    pub fn flush_settings(&self) {
        if let Some(file) = self.settings_file.as_ref().filter(|_| !EXTRACTOR) {
            write_settings(&self.settings.borrow(), &self.saved, file, self.next_order());
        }
    }
    fn next_order(&self) -> u32 {
        // tests have several apps, which must not outrun each other
        self.save_order.set(self.save_order.get() + 1);
        self.save_order.get()
    }
    pub fn theme(&self) -> Rc<Theme> {
        self.theme.borrow().clone()
    }
    /// Tells what Windows uses now.
    pub fn system_theme(&self, dark: bool, contrast: bool) {
        self.system.set((dark, contrast));
        self.apply_theme();
    }
    /// After the setting has changed.
    pub fn apply_theme(&self) {
        let ((dark, contrast), choice) = (self.system.get(), self.settings.borrow().theme);
        self.use_theme(choice.theme(dark, contrast));
        self.host().theme_changed(self.theme().dark);
    }
    /// Pixels for one unit of the layout, on a monitor that wants so many of them for everything: 1.5 at 150%.
    pub fn scale_on(&self, monitor: f32) -> f32 {
        density::scale(monitor, !EXTRACTOR && self.settings.borrow().compact)
    }
    /// Somebody wants all windows to look like this from now on.
    pub fn choose_look(&self, theme: ThemeChoice, compact: bool) {
        self.use_look(theme, compact);
        self.save_settings();
        self.host().tell_look(theme, compact);
    }
    /// It has been chosen here or in another window. That one has saved it, but this one saves its settings as well, later.
    pub fn use_look(&self, theme: ThemeChoice, compact: bool) {
        let mut settings = self.settings.borrow_mut();
        let before = (settings.theme, settings.compact);
        (settings.theme, settings.compact) = (theme, compact);
        drop(settings);
        if before.0 != theme {
            self.apply_theme();
        }
        if before.1 != compact {
            self.ui.text().use_compact(compact);
            self.host().scale_changed();
        }
        self.ui.relayout();
    }
    /// Whether Ultra stands beside the other levels. An archive that is being put together without it goes back to the next one.
    pub fn offer_ultra(&self, on: bool) {
        self.settings.borrow_mut().ultra = on;
        self.save_settings();
        if let Some(draft) = &*self.draft.borrow()
            && !on
        {
            draft.borrow_mut().take_ultra_back();
        }
        if let Some(create) = self.view_as::<CreateView>() {
            create.form().show_level();
        }
        self.ui.relayout();
    }
    /// All that is on the screen is made anew, but for a job that is at work: that goes on as it is. Other windows take it over when they are opened the next time.
    pub fn choose_language(&self, language: Option<Language>) {
        self.settings.borrow_mut().language = language;
        self.save_settings();
        words::speak(language.unwrap_or_else(crate::shell::platform::language));
        self.ui.text().language_changed();
        self.title_bar.speak();
        if self.view_as::<HomeView>().is_some() {
            self.put_view(HomeView::new(&self.me));
        } else if self.view_as::<ArchiveView>().is_some() {
            self.show_archive();
        } else if self.view_as::<CreateView>().is_some()
            && let Some(me) = self.me.upgrade()
        {
            self.put_view(CreateView::new(&me)); // all that somebody has typed is in the draft
        }
        self.refresh_title();
        self.ui.relayout();
        // The sheet with the settings as well, but its switch is still at work.
        let me = self.me.clone();
        self.ui.after(0.0, self.sheet_timer, move || {
            let Some(app) = me.upgrade() else { return };
            if let Some(sheet) = app.ui.top() {
                app.ui.close(&*sheet);
                app.show_settings();
            }
        });
    }
    pub fn use_theme(&self, theme: Theme) {
        *self.theme.borrow_mut() = Rc::new(theme);
        self.ui.invalidate();
    }

    // ---- navigation

    pub fn view(&self) -> Option<Rc<dyn View>> {
        self.view.borrow().clone()
    }
    pub fn view_as<T: View>(&self) -> Option<Rc<T>> {
        let any: Rc<dyn std::any::Any> = self.view()?;
        any.downcast().ok()
    }
    pub fn put_view<T: View>(&self, next: Rc<T>) {
        if self.job_view.borrow().as_ref().is_some_and(|v| v.id() != next.id()) {
            self.job_view.take();
        }
        self.ui.set_view(next.clone());
        let old = self.view.replace(Some(next.clone()));
        self.refresh_title();
        next.shown();
        drop(old);
        if self.update_offered() {
            self.place_banner(true);
        }
    }
    /// After the view has changed, or what it says about itself.
    fn refresh_title(&self) {
        let view = self.view();
        let title = view.as_ref().map_or("Furl".into(), |v| v.title());
        let name = view.as_ref().map_or(title.clone(), |v| v.window_title());
        self.host().set_title(&if name == "Furl" { name } else { format!("{name} - Furl") });
        self.title_bar.show_title(title, view.is_some_and(|v| v.has_back()));
    }
    /// Back to the archive that the image on the screen lies in, or else to the start page.
    pub fn leave(&self) {
        let session = self.session.borrow().clone();
        let Some(around) = session.as_ref().and_then(|s| s.around.clone()).filter(|_| !EXTRACTOR) else {
            return self.show_home();
        };
        self.opener.cancel();
        self.ui.cancel_timers(self.load_timer);
        *around.focus_name.borrow_mut() = session.map_or(String::new(), |s| name_of(&s.path));
        *self.session.borrow_mut() = Some(around.clone());
        self.show_archive();
        if around.stale.take() {
            self.load(&around.path, &around.password.borrow(), around.version.get(), Then::Browse, "");
        }
    }
    pub fn show_home(&self) {
        if EXTRACTOR {
            return self.host().close_window();
        }
        if self.only_reads() {
            return; // there is nothing else in this window
        }
        self.opener.cancel();
        self.ui.cancel_timers(self.load_timer);
        self.session.take();
        self.draft.take();
        self.put_view(HomeView::new(&self.me));
    }
    /// What the view for a new archive is about to create.
    pub fn draft_or_new(&self) -> Rc<RefCell<Draft>> {
        let new = || Rc::new(RefCell::new(Draft::new(&self.settings.borrow())));
        self.draft.borrow_mut().get_or_insert_with(new).clone()
    }
    pub fn show_create(&self, add: Vec<PathBuf>) {
        if EXTRACTOR {
            return;
        }
        if self.view_as::<CreateView>().is_none() {
            let Some(me) = self.me.upgrade() else { return };
            self.put_view(CreateView::new(&me));
        }
        self.add_paths_late(add);
    }
    /// More files from the same Explorer selection. False if it is too late for them.
    pub fn add_paths_late(&self, paths: Vec<PathBuf>) -> bool {
        if EXTRACTOR {
            return false;
        }
        if let Some(create) = self.view_as::<CreateView>() {
            create.add_paths(paths);
        } else if !self.gathered.borrow().is_empty() {
            self.gather(paths);
        } else {
            return paths.is_empty();
        }
        true
    }
    pub fn show_archive(&self) {
        if EXTRACTOR {
            return;
        }
        let session = self.session.borrow().clone();
        if let Some(session) = session {
            self.put_view(ArchiveView::new(&self.me, &session));
        }
    }
    /// The folder that is on the screen, for the tests of others.
    #[cfg(feature = "dev")]
    pub fn folder(&self) -> String {
        self.session.borrow().as_ref().map_or(String::new(), |s| s.folder.borrow().clone())
    }
    #[cfg(feature = "dev")]
    pub fn browse(&self, folder: &str) {
        if let Some(view) = self.view_as::<ArchiveView>() {
            view.browse(folder, true);
        }
    }
    pub fn open_archive(&self, path: &Path) {
        self.load(path, "", None, Then::Browse, "");
    }
    /// Shows an archive that another program gets from somewhere, and nothing else from now on. It can't be changed.
    pub fn show_from_elsewhere(&self, path: &Path, bring: Bring) {
        *self.bring.borrow_mut() = Some(bring);
        self.title_bar.settings.show(false);
        self.open_archive(path);
    }
    pub fn only_reads(&self) -> bool {
        !EXTRACTOR && self.bring.borrow().is_some()
    }
    /// What has been opened can't be read any more. Opens it anew, in the same folder if that is still there.
    pub fn reopen(&self) {
        let session = self.session.borrow().clone();
        if let Some(s) = session.filter(|_| !self.working()) {
            let mut around = s.around.clone();
            while let Some(x) = around {
                x.stale.set(true);
                around = x.around.clone();
            }
            self.load(&s.path, &s.password.borrow(), s.version.get(), Then::Browse, "");
        }
    }
    pub fn open_and_extract(&self, path: &Path) {
        self.load(path, "", None, Then::ExtractAsk, "");
    }
    /// After it was changed on disk.
    pub fn reload_archive(&self, toast: &str) {
        let session = self.session.borrow().clone();
        if let Some(s) = session {
            self.load(&s.path, &s.password.borrow(), s.version.get(), Then::Browse, toast);
        }
    }
    /// What the open archive had then. None: the latest version.
    pub fn show_version(&self, version: Option<u32>) {
        self.load_version(version, Then::Browse);
    }
    /// Asks where to.
    pub fn extract_version(&self, version: Option<u32>) {
        self.load_version(version, Then::ExtractAsk);
    }
    /// The sheet with all versions of the archive on the screen.
    /// `picked`: the numbers of those that are selected in it.
    pub fn show_versions_with(&self, picked: &[u32]) {
        if let Some(view) = self.view_as::<ArchiveView>() {
            view.show_versions_with(picked);
        }
    }
    /// Another thread compares two versions.
    pub fn comparing(&self) -> bool {
        self.comparer.busy()
    }
    pub fn stop_comparing(&self) {
        self.ui.cancel_timers(self.compare_timer);
        if self.comparing() {
            self.comparer.cancel();
        }
    }
    /// What is different in one version from another one. `sheet` stays until that is known, and `takes_long` hears if that is not at once. `picked`: what is selected there.
    pub fn show_changes(
        &self, first: u32, second: u32, picked: Vec<u32>, sheet: Weak<Dialog>, takes_long: impl Fn() + 'static,
    ) {
        let Some(s) = self.session.borrow().clone().filter(|_| !self.working()) else { return };
        let (file, secret) = (s.path.clone(), s.password.borrow().clone());
        let work = move |stop: &StopToken| {
            Some(or_error(|| {
                let open = |number| engine::open(&file, &secret, Some(number), stop);
                let inside = |name: &str| {
                    let open = |number| engine::open(&path_within(&file, name), &secret, Some(number), stop);
                    // With hundreds of thousands of files each takes seconds, so both at the same time. Without memory for a thread, one after the other.
                    std::thread::scope(|scope| {
                        let one = std::thread::Builder::new().spawn_scoped(scope, || open(first));
                        let other = open(second);
                        let one = one.ok().and_then(|one| one.join().ok()).unwrap_or_else(|| open(first));
                        Ok([one?, other?])
                    })
                };
                Changes::between(&*open(first)?, &*open(second)?, inside, stop)
            }))
        };
        let me = self.me.clone();
        let done = move |changes: std::result::Result<Changes, Error>| {
            let (Some(app), Some(sheet)) = (me.upgrade(), sheet.upgrade()) else { return };
            // whoever has closed it in the meantime does not want to know any more
            if sheet.try_ui().is_none() {
                return;
            }
            sheet.close();
            match changes {
                Ok(changes) => {
                    app.ui.open(changes_sheet(&me, changes, picked.clone()));
                }
                Err(e) if e.code == Errc::Cancelled => {}
                Err(e) => app.show_error(&e, ""),
            }
        };
        self.stop_comparing();
        self.comparer.run(&*self.host(), work, done);
        let still = when(&self.me, move |app: &Self| {
            if app.comparing() {
                takes_long();
            }
        });
        self.ui.after(COMPARE_PATIENCE, self.compare_timer, still);
    }
    fn load_version(&self, version: Option<u32>, then: Then) {
        let session = self.session.borrow().clone();
        if let Some(s) = session.filter(|_| !self.working()) {
            self.load(&s.path, &s.password.borrow(), version, then, "");
        }
    }
    pub fn show_settings(&self) {
        if EXTRACTOR {
            return;
        }
        if let Some(me) = self.me.upgrade().filter(|_| !self.ui.modal()) {
            self.ui.open(settings_sheet(&me));
        }
    }
    pub fn go_back(&self) {
        if let Some(view) = self.view().filter(|_| !self.ui.modal()) {
            view.back();
        }
    }
    pub fn go_forward(&self) {
        if let Some(view) = self.view().filter(|_| !self.ui.modal()) {
            view.forward();
        }
    }
    fn accelerator(&self, e: &KeyEvent) -> bool {
        const N: u16 = key::of('N');
        const O: u16 = key::of('O');
        let Some(view) = self.view() else { return false };
        if view.shortcut(e) {
            return true;
        }
        let ctrl = e.mods == Mods::CTRL;
        let usable = !self.small.get() && !EXTRACTOR && !self.only_reads();
        match e.vk {
            key::ESCAPE if !e.mods.ctrl && !e.mods.alt => view.back(),
            key::COMMA if ctrl && usable => self.show_settings(),
            N if ctrl && usable && !self.working() => self.show_create(Vec::new()),
            O if ctrl && usable && !self.working() => {
                if let Some(path) = self.host().pick_archive() {
                    self.open_archive(&path);
                }
            }
            _ => return false,
        }
        true
    }

    // ---- opening

    pub fn model(&self) -> Option<Arc<ArchiveModel>> {
        self.session.borrow().as_ref()?.model.borrow().clone()
    }
    /// The open archive, unless its file has been let go of.
    fn open_model(&self) -> Option<(PathBuf, Arc<ArchiveModel>)> {
        let path = self.session.borrow().as_ref()?.path.clone();
        self.model().filter(|m| m.archive().is_some()).map(|m| (path, m))
    }
    /// Another thread still reads an archive.
    pub fn is_opening(&self) -> bool {
        self.opener.busy()
    }
    pub fn is_open(&self, path: &Path) -> bool {
        self.session.borrow().as_ref().is_some_and(|s| s.path == path)
    }
    fn load(&self, path: &Path, password: &str, version: Option<u32>, then: Then, toast: &str) {
        type Opened = std::result::Result<Arc<ArchiveModel>, Error>;
        let (file, secret) = (path.to_path_buf(), password.to_string());
        // what will be on the screen: after a change that is the folder that people are in
        let folder = self.session.borrow().as_ref().filter(|s| s.path == path).map(|s| s.folder.borrow().clone());
        let (folder, sort) = (folder.unwrap_or_default(), self.settings.borrow().sort());
        let bring = self.bring.borrow().clone();
        // for a look inside nobody needs the password, unless the names are encrypted as well
        let is_a_look = then == Then::Browse && version.is_none();
        let open: fn(&Path, &str, Option<u32>, &StopToken) -> Result<Box<dyn Archive>> =
            if is_a_look { engine::look_into } else { engine::open };
        let work = move |stop: &StopToken| -> Option<Opened> {
            let open = || open(&file, &secret, version, stop).map_err(|e| engine::with_reason(e, &file, stop));
            let build = || {
                let Some(bring) = bring.filter(|_| !EXTRACTOR) else {
                    return Ok(ArchiveModel::build(open()?, &folder, sort, stop));
                };
                ask_for(stop, || bring())?;
                let mut model = ArchiveModel::build(open()?, &folder, sort, stop);
                model.iter_mut().filter_map(Arc::get_mut).for_each(ArchiveModel::only_read);
                Ok(model)
            };
            or_error(build).transpose()
        };
        let (me, file, secret, toast) = (self.me.clone(), path.to_path_buf(), password.to_string(), toast.to_string());
        let done = move |opened: Opened| {
            let Some(app) = me.upgrade() else { return };
            match opened {
                Ok(model) => app.loaded(&file, &secret, version, model, then, &toast),
                Err(e) => app.load_failed(&e, &file, version, then),
            }
        };
        self.opener.run(&*self.host(), work, done);
        if self.small.get() {
            if self.view().is_none() {
                let text = t!("Opening {}", name_of(path));
                self.put_view(OpeningView::new(&self.me, text, t!("Looking inside...")));
            }
            return;
        }
        // Something on screen already shows this archive (a reload, or another try at the password): leave it.
        if self.is_open(path) {
            return;
        }
        self.ui.cancel_timers(self.load_timer);
        let path = path.to_path_buf();
        self.ui.after(
            OPEN_PATIENCE,
            self.load_timer,
            when(&self.me, move |app: &Self| {
                if app.opener.busy() {
                    app.show_loading(&path);
                }
            }),
        );
    }
    /// The page of an archive that is not there yet.
    pub fn show_loading(&self, path: &Path) {
        self.begin_session(path);
        self.show_archive();
    }
    fn begin_session(&self, path: &Path) {
        let around = self.session.borrow().clone().filter(|s| path.starts_with(&s.path));
        *self.session.borrow_mut() = Some(Session::new(path, around));
    }
    fn loaded(
        &self, path: &Path, password: &str, version: Option<u32>, model: Arc<ArchiveModel>, then: Then, toast: &str,
    ) {
        self.ui.cancel_timers(self.load_timer);
        if !self.is_open(path) {
            self.begin_session(path);
        }
        let Some(session) = self.session.borrow().clone() else { return };
        if then != Then::Unfurl && version.is_none() && session.around.is_none() && !EXTRACTOR && !self.only_reads() {
            self.remember(path, &model);
        }
        *session.password.borrow_mut() = password.into();
        session.version.set(version);
        *session.model.borrow_mut() = Some(model);
        match then {
            Then::ExtractHere => {
                let here = path.parent().unwrap_or(path).to_path_buf();
                return self.extract_into(Vec::new(), String::new(), here, name_of(path));
            }
            Then::Test => return self.test_archive(),
            Then::Unfurl => return self.show_unfurl(),
            Then::ExtractAsk if self.small.get() => {
                return self.extract_to(Vec::new(), String::new(), name_of(path));
            }
            _ => {}
        }
        if EXTRACTOR {
            return;
        }
        match self.view_as::<ArchiveView>().filter(|v| v.shows(&session)) {
            Some(view) => {
                view.model_ready();
                self.refresh_title();
            }
            None => self.show_archive(),
        }
        if !toast.is_empty() {
            self.ui.toast(toast, Icon::Check);
        }
        if then == Then::GoOn {
            let waits = self.waits_for_password.take();
            waits.into_iter().for_each(|go_on| go_on(self));
        }
        if then == Then::ExtractAsk {
            // After the window had a chance to show what is about to be extracted.
            let what = name_of(path);
            let ask = when(&self.me, move |app: &Self| app.extract_to(Vec::new(), String::new(), what.clone()));
            self.ui.after(0.05, self.load_timer, ask);
        }
    }
    /// Does something that needs what is in the files of the open archive. If somebody has only looked inside so far, it asks for the password first. The files have the same places in the list afterwards.
    fn unlock(&self, go_on: impl FnOnce(&Self) + 'static) {
        let Some((path, model)) = self.open_model() else { return };
        if !model.info().locked {
            return go_on(self);
        }
        *self.waits_for_password.borrow_mut() = Some(Box::new(go_on));
        let (me, name) = (self.me.clone(), name_of(&path));
        let open = move |password: String| {
            if let Some(app) = me.upgrade() {
                app.load(&path, &password, None, Then::GoOn, "");
            }
        };
        let why = Errc::PasswordRequired.into();
        self.ui.open(password_dialog(&name, &why, open, when(&self.me, |app: &Self| app.forget_what_waits())));
    }
    fn forget_what_waits(&self) {
        self.waits_for_password.take();
    }
    fn load_failed(&self, e: &Error, path: &Path, version: Option<u32>, then: Then) {
        self.ui.cancel_timers(self.load_timer);
        let name = name_of(path);
        // A view that was waiting for this archive has nothing to show now. One that shows another archive stays, or another version.
        let place = path.to_path_buf();
        let give_up = when(&self.me, move |app: &Self| {
            app.forget_what_waits();
            if app.one_task.get() {
                app.host().close_window();
            } else if app.view().is_none() || (app.is_open(&place) && app.open_model().is_none()) {
                app.leave();
            }
        });
        if matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword) {
            let (me, path) = (self.me.clone(), path.to_path_buf());
            let again = move |password: String| {
                if let Some(app) = me.upgrade() {
                    app.load(&path, &password, version, then, "");
                }
            };
            self.ui.open(password_dialog(&name, e, again, give_up));
            return;
        }
        // without the archive there is nothing that this window could show
        let is_all = self.one_task.get() || (self.only_reads() && self.model().is_none());
        if !is_all {
            give_up();
        }
        if let Some(image) = self.image_at(path) {
            return self.say_closed(&t!("Furl can't look into {}", name), &words::of_error(e), image);
        }
        let dialog = error_dialog(e, &t!("{} could not be opened", name));
        if !EXTRACTOR && e.code == Errc::NotFound && self.settings.borrow().recent.iter().any(|r| r.path == path) {
            let path = path.to_path_buf();
            dialog.add_button(
                t!("Remove from list"),
                Look::Plain,
                when(&self.me, move |app: &Self| {
                    app.settings.borrow_mut().forget(&path);
                    app.save_settings();
                    if let Some(list) = app.ui.find("recent").as_ref().and_then(|w| w.as_a::<RecentList>()) {
                        list.rows_changed(true);
                    }
                }),
            );
        }
        if is_all {
            dialog.on_closed.set(when(&self.me, |app: &Self| app.host().close_window()));
        }
        self.ui.open(dialog);
    }
    fn remember(&self, path: &Path, model: &ArchiveModel) {
        let info = model.info();
        self.settings.borrow_mut().remember(Recent {
            path: path.into(),
            size: info.bytes_unpacked,
            packed: info.bytes_packed,
            opened: format::now(),
            stripes: simplify(model.stripes(), 8),
        });
        self.save_settings();
        // That loads a part of Explorer, while somebody waits for the first picture.
        let path = path.to_path_buf();
        self.ui.after(AFTER_PICTURE, next_id(), when(&self.me, move |app: &Self| app.host().document_opened(&path)));
    }

    // ---- jobs

    pub fn working(&self) -> bool {
        self.job.borrow().is_some()
    }
    pub fn start(&self, plan: JobPlan) {
        if self.working() {
            return;
        }
        self.ui.close_menus();
        let host = self.host();
        let next = JobView::new(&self.me, &plan, self.small.get());
        *self.job_view.borrow_mut() = Some(next.clone());
        if plan.quiet {
            *self.waiting_view.borrow_mut() = Some(next);
            let shield =
                Rc::new_cyclic(|me| Shield { base: Base::new(me), overlay: OverlayState::new(OverlayKind::Sheet) });
            *self.shield.borrow_mut() = Some(self.ui.open(shield));
            self.ui.after(QUIET_PATIENCE, self.job_timer, when(&self.me, Self::show_job_view));
        } else {
            self.put_view(next);
        }
        host.taskbar(TaskbarState::Busy, 0.0);
        let listener = Listener {
            news: self.told(|app, p: Progress| {
                let view = app.job_view.borrow().clone();
                if let Some(view) = view {
                    view.news(&p);
                }
                if p.bytes_total != 0 {
                    let paused = app.job.borrow().as_ref().is_some_and(|c| c.job.paused());
                    let state = if paused { TaskbarState::Paused } else { TaskbarState::Normal };
                    app.host().taskbar(state, p.bytes_done as f64 / p.bytes_total as f64);
                }
            }),
            question: self.told(|app, q| {
                app.show_job_view();
                let host = app.host();
                host.taskbar(TaskbarState::Paused, 1.0);
                if !host.in_foreground() {
                    host.attention();
                }
                app.close_question();
                let me = app.me.clone();
                let answer = move |answer: &dyn Fn(&Job)| {
                    if let Some(app) = me.upgrade()
                        && let Some(current) = &*app.job.borrow()
                    {
                        answer(&current.job);
                    }
                };
                let dialog = match q {
                    JobQuestion::Exists(file) => {
                        conflict_dialog(file, move |choice, rest| answer(&|job| job.answer(choice, rest)))
                    }
                    JobQuestion::Links { .. } if EXTRACTOR => return,
                    JobQuestion::Links { links, more } => {
                        links_dialog(&links, more, move |choice| answer(&|job| job.answer_about_links(choice)))
                    }
                };
                app.question.set(app.ui.open(dialog).id());
            }),
            done: self.told(|app, result| app.job_done(result)),
        };
        let JobPlan { work, subject, stripes, quiet, failure, then, .. } = plan;
        let kind = work.kind;
        let sources = match kind {
            JobKind::Snapshot => work.inputs.iter().map(|input| input.source.clone()).collect(),
            _ => Vec::new(),
        };
        #[cfg(feature = "dev")]
        {
            let source = None; // it must not keep the archive open
            *self.last_work.borrow_mut() = Work { source, ..work.clone() };
        }
        let job = Job::start(&*host, work, listener);
        *self.job.borrow_mut() = Some(Current { job, kind, subject, stripes, quiet, failure, sources, then });
        host.set_busy(true);
        self.updates_changed();
    }
    fn told<T>(&self, f: impl Fn(&Self, T) + 'static) -> Box<dyn Fn(T)> {
        let me = self.me.clone();
        Box::new(move |value| {
            if let Some(app) = me.upgrade() {
                f(&app, value);
            }
        })
    }
    pub fn cancel_job(&self) {
        if let Some(current) = &*self.job.borrow() {
            current.job.cancel();
        }
    }
    #[cfg(feature = "mock")]
    pub fn job_is_free(&self) -> bool {
        self.job.borrow().as_ref().is_some_and(|c| c.job.is_free())
    }
    /// Or lets it go on. `done`: the share that is.
    pub fn pause_job(&self, on: bool, done: f64) {
        if let Some(current) = &*self.job.borrow() {
            current.job.pause(on);
            self.host().taskbar(if on { TaskbarState::Paused } else { TaskbarState::Normal }, done);
        }
    }
    fn show_job_view(&self) {
        self.ui.cancel_timers(self.job_timer);
        self.close_shield();
        if let Some(view) = self.waiting_view.take() {
            self.put_view(view);
        }
    }
    fn close_shield(&self) {
        if let Some(shield) = self.shield.take() {
            self.ui.close(&*shield);
        }
    }
    /// The one about the running job, if it is still open.
    fn close_question(&self) {
        if let Some(dialog) = self.ui.by_id(self.question.take()) {
            self.ui.close(&*dialog);
        }
    }
    fn job_done(&self, result: Result<Stats>) {
        let Some(current) = self.job.take() else { return };
        let Current { job, kind, stripes, quiet, failure, sources, then, .. } = current;
        if job.another_stays() {
            self.open_after.take();
        }
        drop(job); // its thread has nothing left to do
        let host = self.host();
        host.set_busy(false);
        host.run_in_background(false);
        self.updates_changed();
        self.ui.cancel_timers(self.job_timer);
        self.close_question();
        self.close_shield();
        self.waiting_view.take();
        let shown = self.view_as::<JobView>();
        if shown.is_none() {
            self.job_view.take();
        }
        host.taskbar(TaskbarState::None, 0.0);

        self.went_well.set(result.as_ref().is_ok_and(|s| s.skipped.is_empty()));
        let cancelled = matches!(&result, Err(e) if e.code == Errc::Cancelled);
        if quiet {
            if shown.is_some() {
                self.show_archive();
            }
            if let Some(then) = then {
                then(&result);
            }
            if let Err(e) = result
                && !cancelled
            {
                self.show_error(&e, &failure);
            }
            return;
        }
        if cancelled {
            if self.wishes.borrow().as_ref().is_some_and(|w| !w.at_once) {
                return self.show_unfurl();
            }
            if self.small.get() {
                return host.close_window();
            }
            if kind.creates() {
                self.show_create(Vec::new())
            } else {
                self.show_archive()
            }
            let next = self.draft.borrow().as_ref().is_some_and(|d| d.borrow().next_of.is_some());
            let text = match kind.creates() {
                true if next => t!("Cancelled. The archive is unchanged."),
                true => t!("Cancelled. No archive was created."),
                false => t!("Cancelled"),
            };
            return self.ui.toast(text, Icon::None);
        }
        match &result {
            Ok(stats) if kind.creates() => {
                // of an archive with versions: what the new one has, and all that the archive takes up
                let on_disk = || std::fs::metadata(&stats.archive).map_or(stats.bytes_packed, |m| m.len());
                let version = stats.version.as_ref();
                let mut settings = self.settings.borrow_mut();
                settings.remember(Recent {
                    path: stats.archive.clone(),
                    size: version.map_or(stats.bytes_in, |v| v.bytes),
                    packed: version.map_or(stats.bytes_packed, |_| on_disk()),
                    opened: format::now(),
                    stripes: simplify(&stripes, 8),
                });
                if version.is_some() {
                    settings.remember_sources(&stats.archive, sources);
                }
                drop(settings);
                self.save_settings();
            }
            Ok(stats) if stats.skipped.is_empty() && self.open_unpacked() => return host.close_window(),
            Ok(_) => {}
            Err(_) => host.taskbar(TaskbarState::Error, 1.0),
        }
        if let Some(shown) = shown {
            shown.done(&result);
            self.ui.announce(&shown.outcome());
        }
        self.refresh_title();
        let seconds = result.as_ref().map_or(LONG_JOB + 1.0, |s| s.seconds);
        if seconds > LONG_JOB && !host.in_foreground() {
            host.attention();
        }
    }

    /// Asks where.
    pub fn extract_to(&self, which: Vec<u32>, strip_prefix: String, what: String) {
        self.unlock(move |app| app.ask_where(which, strip_prefix, what));
    }
    fn ask_where(&self, which: Vec<u32>, strip_prefix: String, what: String) {
        let Some(session) = self.session.borrow().clone() else { return };
        let start = session.on_disk().parent().unwrap_or(&session.path).to_path_buf();
        match self.host().pick_folder(&t!("Extract {} to", what), &start) {
            Some(picked) => self.extract_into(which, strip_prefix, picked, what),
            None if self.one_task.get() => self.host().close_window(),
            None => {}
        }
    }
    /// The program is an archive that unpacks itself, `path`.
    pub fn unpack_itself(&self, path: &Path, wishes: Wishes) {
        self.be_small();
        // Whoever has got it from somebody wants to know where things are, so the window stays.
        self.settings.borrow_mut().close_after = if wishes.at_once { Some(0) } else { None };
        let password = wishes.password.clone();
        *self.wishes.borrow_mut() = Some(wishes);
        self.load(path, &password, None, Then::Unfurl, "");
    }
    pub fn went_well(&self) -> bool {
        self.went_well.get()
    }
    /// Whether jobs show what they take of the PC. Whoever has only got an archive that unpacks itself has other things on
    /// their mind.
    pub fn has_meters(&self) -> bool {
        !EXTRACTOR && !self.unpacks_itself()
    }
    pub fn unpacks_itself(&self) -> bool {
        self.wishes.borrow().is_some()
    }
    /// Asks where to. Or does not.
    pub fn show_unfurl(&self) {
        let (Some((archive, model)), Some(me)) = (self.open_model(), self.me.upgrade()) else { return };
        let Some(wishes) = self.wishes.borrow().clone() else { return };
        let folder = wishes.folder.unwrap_or_else(|| suggested_folder(&archive, &model));
        let opens = self.opened_afterwards(&archive, &model).map_or(String::new(), |e| e.path.clone());
        // The archive can suggest that. Whoever wants no questions has not been asked whether it may.
        let open = !wishes.leave_closed && !wishes.at_once;
        let view = UnfurlView::new(&me, &archive, model, &folder, &opens, open);
        self.put_view(view.clone());
        self.ui.on_structure.call(); // the window may need another size
        if wishes.at_once {
            view.start();
        }
    }
    /// The file that whoever made it wants to have opened, if it is there.
    fn opened_afterwards(&self, archive: &Path, model: &ArchiveModel) -> Option<Entry> {
        let path = engine::settings_of(archive).open.to_lowercase();
        let entries = model.archive()?.entries().iter();
        entries.filter(|e| !e.is_folder()).find(|e| !path.is_empty() && e.path.to_lowercase() == path).cloned()
    }
    pub fn unfurl_to(&self, folder: &Path, open: bool) {
        let Some((archive, model)) = self.open_model() else { return };
        if let Some(wishes) = &mut *self.wishes.borrow_mut() {
            // for when somebody comes back to the page
            (wishes.folder, wishes.leave_closed) = (Some(folder.into()), !open);
        }
        let entry = self.opened_afterwards(&archive, &model).filter(|_| open);
        let opens = entry.as_ref().map_or(String::new(), |e| e.path.clone());
        // as the engine calls it: Windows takes "a.exe." for "a.exe", which can be another file
        *self.open_after.borrow_mut() = entry.map(|e| (local_path(folder, &e.path), e.size, e.modified));
        let result = match model.children(ROOT) {
            &[one] => local_path(folder, model.name(one)),
            _ => folder.to_path_buf(),
        };
        self.start(JobPlan {
            stripes: model.stripes().to_vec(),
            subject: bare_name(&name_of(&archive)).into(),
            result: Some(result),
            work: Work {
                kind: JobKind::Extract,
                archive,
                source: Some(model),
                destination: folder.into(),
                replace: self.wishes.borrow().as_ref().is_some_and(|w| w.at_once),
                opens,
                ..Default::default()
            },
            ..Default::default()
        });
        self.ui.on_structure.call();
    }
    /// Only what has just been unpacked. If something else was there under that name and has been kept, there is nothing to open (`Job::another_stays`): it can have the same size and time.
    fn open_unpacked(&self) -> bool {
        let Some((file, size, modified)) = self.open_after.take() else { return false };
        let is_it = std::fs::metadata(&file).is_ok_and(|m| m.len() == size && m.last_write_time() == modified);
        is_it && self.host().open_file(&file)
    }
    pub fn extract_into(&self, which: Vec<u32>, strip_prefix: String, destination: PathBuf, what: String) {
        self.unlock(move |app| app.extract(which, strip_prefix, destination, what));
    }
    fn extract(&self, which: Vec<u32>, strip_prefix: String, destination: PathBuf, what: String) {
        let Some((archive, model)) = self.open_model() else { return };
        self.start(JobPlan {
            stripes: model.stripes().to_vec(),
            subject: what,
            work: Work {
                kind: JobKind::Extract,
                archive,
                source: Some(model),
                which,
                destination,
                strip_prefix,
                options: self.options(),
                ..Default::default()
            },
            ..Default::default()
        });
    }
    /// What the settings say about every job.
    pub fn options(&self) -> CreateOptions {
        let settings = self.settings.borrow();
        CreateOptions { threads: settings.threads, prove: settings.prove, ..Default::default() }
    }
    pub fn test_archive(&self) {
        self.unlock(Self::test);
    }
    fn test(&self) {
        let Some((archive, model)) = self.open_model() else { return };
        self.start(JobPlan {
            stripes: model.stripes().to_vec(),
            subject: name_of(&archive),
            work: Work {
                kind: JobKind::Test,
                archive,
                source: Some(model),
                options: self.options(),
                ..Default::default()
            },
            ..Default::default()
        });
    }
    /// Closes the file of the open archive, if it is this one, as soon as nobody needs what is returned any more. The view goes on
    /// showing a copy of the contents until somebody loads it again.
    pub fn let_go(&self, archive: &Path) -> std::sync::Weak<ArchiveModel> {
        let session = self.session.borrow().clone();
        let (Some(session), Some((_, model))) = (session, self.open_model().filter(|(path, _)| path == archive)) else {
            return Default::default();
        };
        let held = Arc::downgrade(&model);
        *session.model.borrow_mut() = Some(model.detached());
        drop(model);
        if let Some(view) = self.view_as::<ArchiveView>() {
            view.model_detached();
        }
        held
    }
    /// Adding and deleting rewrite the archive file, which must not be open while that happens.
    fn change_archive(&self, work: Work, toast: String) {
        let Some((archive, model)) = self.open_model().filter(|_| self.view_as::<ArchiveView>().is_some()) else {
            return;
        };
        let Some(session) = self.session.borrow().clone() else { return };
        if self.working() || !(model.info().can_change || work.kind == JobKind::Forget) {
            return;
        }
        if model.info().locked {
            return self.unlock(move |app| app.change_archive(work, toast));
        }
        let options =
            CreateOptions { level: model.info().level, password: session.password.borrow().clone(), ..self.options() };
        let (stripes, subject) = (model.stripes().to_vec(), name_of(&archive));
        drop(model);
        let work = Work { wait_for: self.let_go(&archive), archive, options, ..work };
        let me = self.me.clone();
        let then = move |result: &Result<Stats>| {
            let Some(app) = me.upgrade() else { return };
            let missed = result.as_ref().map_or(&[][..], |s| &s.skipped);
            app.reload_archive(if result.is_ok() && missed.is_empty() { &toast } else { "" });
            if let Some(first) = missed.first() {
                let title = format::plural(missed.len() as u64, "file was not added", "files were not added");
                app.show_error(&first.reason, &title);
            }
        };
        self.start(JobPlan {
            work,
            subject,
            stripes,
            quiet: true,
            failure: t!("The archive was not changed").into(),
            then: Some(Box::new(then)),
            ..Default::default()
        });
    }
    /// Takes versions out of the open archive.
    pub fn forget_versions(&self, numbers: Vec<u32>) {
        let toast = match &numbers[..] {
            [] => return,
            [one] => t!("Deleted version {}", one),
            all => t!("Deleted {} versions", format::count(all.len() as u64)),
        };
        if let Some(session) = &*self.session.borrow()
            && session.version.get().is_some_and(|shown| numbers.contains(&shown))
        {
            session.version.set(None);
        }
        self.change_archive(Work { kind: JobKind::Forget, versions: numbers, ..Default::default() }, toast);
    }
    /// The form for new archives, but what comes out of it becomes another version of the open one.
    pub fn new_version(&self) {
        if EXTRACTOR || self.working() {
            return;
        }
        let (Some(session), Some(model)) = (self.session.borrow().clone(), self.model()) else { return };
        let known = self.settings.borrow().sources_of(&session.path).map(<[_]>::to_vec);
        let sources = known.or_else(|| beside(&session.path, &model)).unwrap_or_default();
        let draft = Draft::next_version(&session.path, model.info().level, &session.password.borrow());
        *self.draft.borrow_mut() = Some(Rc::new(RefCell::new(draft)));
        self.show_create(sources);
    }
    /// Into the folder on screen, or the one given.
    pub fn add_to_archive(&self, paths: Vec<PathBuf>, into: Option<String>) {
        let (Some(session), Some(model)) = (self.session.borrow().clone(), self.model()) else { return };
        if paths.is_empty() || !model.info().can_change {
            return;
        }
        let shown = session.folder.borrow().clone();
        let inside = into.unwrap_or_else(|| shown.clone());
        let folder = model.find_folder(&inside);
        let names: Vec<String> = paths.iter().map(|p| name_of(p)).collect();
        // The engine lets "A.TXT" take the place of "a.txt", as Windows does.
        let keys: Vec<String> = names.iter().map(|name| key_of(name)).collect();
        let mut there: HashMap<&str, [bool; 2]> = keys.iter().map(|key| (&key[..], [false; 2])).collect();
        for &id in model.children(folder) {
            if let Some(kinds) = there.get_mut(&key_of(model.name(id))[..]) {
                kinds[usize::from(model.node(id).folder)] = true;
            }
        }
        // a file only takes the place of a file, and a folder that of a folder
        let is_there = |path: &Path, key: &str| there[key] != [false; 2] && there[key][usize::from(path.is_dir())];
        let replaced = paths.iter().zip(&keys).filter(|(path, key)| is_there(path, key)).count();
        let place = |name: &str| if inside.is_empty() { name.into() } else { format!("{inside}/{name}") };
        let inputs =
            paths.iter().zip(&names).map(|(path, name)| Input { source: path.clone(), archive_path: place(name) });
        let work = Work { kind: JobKind::Add, inputs: inputs.collect(), ..Default::default() };
        // Afterwards the new file is selected, or the folder it went into.
        let last = if inside == shown { names.last().cloned() } else { inside.rsplit('/').next().map(String::from) };
        *session.focus_name.borrow_mut() = last.unwrap_or_default();
        let count = names.len() as u64;
        let what = if count == 1 { names[0].clone() } else { format::plural(count, "item", "items") };
        let toast = t!("Added {}", what);
        if replaced == 0 {
            return self.change_archive(work, toast);
        }
        let title = if count == 1 {
            t!("Replace \"{}\"?", what)
        } else {
            t!("Replace {}?", format::plural(replaced as u64, "item", "items"))
        };
        let note = t!("This folder in the archive already contains an item with that name.");
        let go = when(&self.me, move |app: &Self| app.change_archive(work.clone(), toast.clone()));
        confirm(&self.ui, &title, note, (t!("Replace"), Look::Accent), t!("Cancel"), go);
    }
    pub fn delete_from_archive(&self, paths: Vec<String>) {
        let toast = match &paths[..] {
            [] => return,
            [path] => t!("Deleted {}", path.trim_end_matches('/').rsplit('/').next().unwrap_or("")),
            paths => t!("Deleted {}", format::plural(paths.len() as u64, "item", "items")),
        };
        self.change_archive(Work { kind: JobKind::Remove, remove: paths, ..Default::default() }, toast);
    }
    /// A fresh one every time.
    fn temporary_folder(&self) -> Option<PathBuf> {
        let base = std::env::temp_dir().join("Furl");
        let count = self.temporary_count.get();
        if count == 0 {
            // Left over from earlier runs: whatever is older than a day is not being looked at any more. That can be a lot,
            // and nobody has to wait for it.
            const DAY: Duration = Duration::from_secs(24 * 3600);
            let base = base.clone();
            let clear_up = move || {
                for old in std::fs::read_dir(&base).into_iter().flatten().flatten() {
                    let modified = old.metadata().and_then(|m| m.modified()).ok();
                    if modified.and_then(|m| m.elapsed().ok()).is_some_and(|age| age > DAY) {
                        _ = std::fs::remove_dir_all(old.path());
                    }
                }
            };
            _ = std::thread::Builder::new().name("furl clears up".into()).spawn(clear_up);
        }
        self.temporary_count.set(count + 1);
        let random = RandomState::new().build_hasher().finish() as u32;
        let folder = base.join(format!("{random:08x}{count:04x}"));
        std::fs::create_dir_all(&folder).ok().map(|()| folder)
    }
    /// Extracts one file to a private temporary folder and opens it with whatever Windows uses for it.
    pub fn open_entry(&self, id: NodeId) {
        self.unlock(move |app| app.open_one(id));
    }
    fn open_one(&self, id: NodeId) {
        let Some((archive, model)) = self.open_model() else { return };
        let n = model.node(id);
        let Some(entry) = n.entry else { return };
        if Self::is_image(&model, id) {
            return self.look_inside(id);
        }
        if let Some(kind) = Self::closed_drive(&model, id) {
            let why = t!("Furl can't read files on {} drives.", kind);
            return self.say_closed(t!("Furl can't look into this drive"), &why, id);
        }
        let Some(destination) = self.temporary_folder() else {
            return self.ui.toast(t!("Not enough disk space for temporary files."), Icon::Warning);
        };
        const FAILURE: &str = "The file could not be opened";
        let name = model.name(id).to_string();
        // the engine may have to call it something else there: "aux" is a device for Windows
        let from = self.session.borrow().as_ref().map_or_else(|| archive.clone(), |s| s.on_disk().to_path_buf());
        let (me, file) = (self.me.clone(), local_path(&destination, &name));
        let then = move |result: &Result<Stats>| {
            let (Some(app), Ok(stats)) = (me.upgrade(), result) else { return };
            if let Some(skipped) = stats.skipped.first() {
                return app.show_error(&skipped.reason, words::of(FAILURE)); // damaged, or a link
            }
            // Files from an archive that came from the internet are treated as from the internet themselves.
            set_web_mark(&file, &web_mark(&from));
            if !app.host().open_file(&file) {
                app.ui.toast(t!("No app is set up to open {}.", name_of(&file)), Icon::Warning);
            }
        };
        self.start(JobPlan {
            subject: name,
            stripes: vec![Stripe { kind: n.kind, share: 1.0 }],
            quiet: true,
            failure: words::of(FAILURE).into(),
            then: Some(Box::new(then)),
            work: Work {
                kind: JobKind::Extract,
                archive,
                which: vec![entry],
                strip_prefix: model.path(id)[..(n.name_at as usize).saturating_sub(1)].into(),
                destination,
                options: self.options(),
                source: Some(model.clone()),
                ..Default::default()
            },
            ..Default::default()
        });
    }
    /// Whether this is the image of a disk that Furl can look into where it lies. That only goes in its own archives: in others nobody gets to a place in the middle without unpacking all that comes before.
    pub fn is_image(model: &ArchiveModel, id: NodeId) -> bool {
        let is_file = |entry: &Entry| !entry.is_folder() && !is_link(entry.attributes);
        let entry = model.node(id).entry.and_then(|i| model.archive()?.entries().get(i as usize));
        model.info().format == Format::Furl && is_disk_image(model.name(id)) && entry.is_some_and(is_file)
    }
    /// What kind of drive this is, if it is one in the image of a disk that Furl can't look into. See `CLOSED_DRIVES`.
    pub fn closed_drive(model: &ArchiveModel, id: NodeId) -> Option<&'static str> {
        let n = model.node(id);
        let name = model.name(id).strip_suffix(".img").filter(|_| model.info().is_disk && n.parent == ROOT)?;
        let is_it = |kind: &&str| {
            let rest = name.strip_suffix(')').unwrap_or(name).strip_suffix(*kind);
            rest.is_some_and(|rest| rest.ends_with([' ', '(']))
        };
        CLOSED_DRIVES.into_iter().find(is_it).filter(|_| !n.folder)
    }
    /// Opens the image of a disk in the open archive, as it is in the version on the screen. Nothing of it goes to the disk.
    pub fn look_inside(&self, id: NodeId) {
        let (Some((archive, model)), Some(session)) = (self.open_model(), self.session.borrow().clone()) else {
            return;
        };
        if !self.working() {
            let (path, password) = (path_within(&archive, model.path(id)), session.password.borrow().clone());
            self.load(&path, &password, session.version.get(), Then::Browse, "");
        }
    }
    /// The image with this path, if it lies in the open archive.
    fn image_at(&self, path: &Path) -> Option<NodeId> {
        let (archive, model) = self.open_model()?;
        let is_it = |id: &NodeId| Self::is_image(&model, *id) && path_within(&archive, model.path(*id)) == path;
        (1..model.len() as NodeId).find(is_it)
    }
    /// Nobody can look into this file of the open archive, but it can still be had as a whole.
    fn say_closed(&self, title: &str, why: &str, id: NodeId) {
        let Some((_, model)) = self.open_model() else { return };
        let text = format!("{why} {}", t!("You can still unfurl the whole image."));
        let dialog = Dialog::new(title, text, Dialog::WIDTH);
        dialog.set_icon(Icon::Info, Tok::Accent);
        let (entries, what) = (model.entries_of(&[id]), model.name(id).to_string());
        let folder = model.path(model.node(id).parent).to_string();
        let extract = when(&self.me, move |app: &Self| app.extract_to(entries.clone(), folder.clone(), what.clone()));
        dialog.add_button(t!("Unfurl to..."), Look::Accent, extract).set_tag("unfurl-image");
        dialog.add_button(t!("Close"), Look::Plain, || {}).set_tag("cancel");
        self.ui.open(dialog);
    }
    pub fn drag_out(&self, nodes: Vec<NodeId>) {
        let Some((archive, model)) = self.open_model().filter(|_| !nodes.is_empty() && !self.working()) else { return };
        if model.info().locked {
            return self.unlock(|_| {}); // nobody can type while something is dragged
        }
        // Things from one folder travel without it. Search results can come from all over; those keep their paths, and the target
        // still gets each of them as a single file.
        let parent = model.node(nodes[0]).parent;
        let together = nodes.iter().all(|&id| model.node(id).parent == parent);
        let prefix = if together { model.path(parent).to_string() } else { String::new() };
        let name = |&id: &NodeId| if together { model.name(id) } else { model.path(id) }.to_string();
        let names = nodes.iter().map(name).collect();
        let me = self.me.clone();
        let extract = move || {
            let app = me.upgrade().filter(|app| !app.working())?;
            let folder = app.temporary_folder()?;
            let done: Rc<Cell<Option<bool>>> = Rc::default();
            let (tell, me, from) = (done.clone(), me.clone(), archive.clone());
            let then = move |result: &Result<Stats>| {
                // Of a damaged archive there is what could be read.
                tell.set(Some(result.as_ref().map_or_else(|e| e.code == Errc::Corrupt, |_| true)));
                // what is said about the archive itself is about no file
                let all = result.as_ref().map_or(&[][..], |s| &s.skipped);
                let (about, files): (Vec<_>, Vec<_>) = all.iter().partition(|s| s.path == from);
                let text = match (files.len() as u64, about.first()) {
                    (0, None) => return,
                    (0, Some(s)) => words::of_any(&s.reason.detail),
                    (n, _) => t!("{} could not be extracted", format::plural(n, "file", "files")),
                };
                if let Some(app) = me.upgrade() {
                    app.ui.toast(text, Icon::Warning);
                }
            };
            app.start(JobPlan {
                subject: format::plural(nodes.len() as u64, "item", "items"),
                stripes: model.stripes().to_vec(),
                quiet: true,
                failure: t!("Not everything was extracted").into(),
                then: Some(Box::new(then)),
                work: Work {
                    kind: JobKind::Extract,
                    archive: archive.clone(),
                    source: Some(model.clone()),
                    which: model.entries_of(&nodes),
                    strip_prefix: prefix.clone(),
                    destination: folder.clone(),
                    options: app.options(),
                    ..Default::default()
                },
                ..Default::default()
            });
            app.host().run_until(&|| done.get().is_some());
            done.get().unwrap_or(false).then_some(folder)
        };
        self.dragging_out.set(true);
        self.host().drag_out(DragOut { names, extract: Box::new(extract) });
        self.dragging_out.set(false);
    }

    // ---- drops

    pub fn accepts_drop(&self) -> bool {
        let busy = self.dragging_out.get() || self.working() || self.ui.modal();
        !busy && self.view().is_some_and(|v| v.takes_drop())
    }
    pub fn set_dragging(&self, on: bool, paths: Vec<PathBuf>) {
        if self.dragging.replace(on) == on {
            return;
        }
        self.drag_in.go(if on { 1.0 } else { 0.0 }, self.ui.now(), MENU);
        if let Some(view) = self.view() {
            view.drag(on.then_some(&DragFiles { paths }));
        }
        self.ui.invalidate();
    }
    /// False when they cannot be dropped here.
    pub fn drag_over(&self, paths: Vec<PathBuf>) -> bool {
        if self.accepts_drop() {
            self.set_dragging(true, paths);
            return true;
        }
        let quiet = self.dragging_out.get() || self.working() || self.ui.modal();
        if let Some(view) = self.view().filter(|_| !quiet) {
            view.refuse_drop();
        }
        false
    }
    pub fn drag_move(&self, p: Point) {
        if let Some(view) = self.view().filter(|_| self.dragging.get()) {
            view.drag_move(p);
        }
    }
    pub fn drag_leave(&self) {
        self.set_dragging(false, Vec::new());
    }
    /// For what follows a drop.
    pub fn drop_timer(&self) -> u32 {
        self.drop_timer
    }
    pub fn drop_files(&self, paths: Vec<PathBuf>) {
        let wanted = self.accepts_drop() && !paths.is_empty();
        self.drag_leave();
        if let Some(view) = self.view().filter(|_| wanted) {
            view.drop_files(paths);
        }
    }
    fn paint_drag_outline(&self, c: &Canvas) {
        let shown = c.follow(&self.drag_in);
        if let Some(view) = self.view().filter(|_| shown > 0.0) {
            let r = view.rect();
            let r = rect(r.x + 8.0, r.y, r.w - 16.0, r.h - 8.0).inset(4.0 * (1.0 - shown));
            c.stroke_wide(r, c[Tok::Accent].alpha(shown), 8.0, 2.0);
        }
    }

    // ---- updates

    pub fn set_updates(&self, updates: Option<Rc<dyn Updates>>) {
        *self.updates.borrow_mut() = updates;
        self.updates_changed();
    }
    fn updates(&self) -> Option<Rc<dyn Updates>> {
        self.updates.borrow().clone()
    }
    /// Not in most tests.
    pub fn has_updates(&self) -> bool {
        self.updates.borrow().is_some()
    }
    pub fn update_status(&self) -> UpdateStatus {
        self.updates().map_or_else(UpdateStatus::default, |u| u.status())
    }
    /// Whether there is a new version to be had. The newest version in the status says nothing about that: it may be there
    /// without a valid signature.
    pub fn update_offered(&self) -> bool {
        self.update_offered.get()
    }
    pub fn updating(&self) -> bool {
        self.updating.get()
    }
    /// Why the last try did not work, in one sentence. Empty when it did, or when there was none.
    pub fn update_failure(&self) -> String {
        let trouble = self.update_trouble.borrow().clone();
        let s = self.update_status();
        match s.stage {
            _ if !trouble.is_empty() => trouble,
            Stage::Failed if s.message.is_empty() => t!("The update failed. Try again later.").into(),
            Stage::Failed | Stage::Ready => words::of_any(&s.message),
            _ => String::new(),
        }
    }
    /// The status is another one, or a job has started or ended.
    pub fn updates_changed(&self) {
        let UpdateStatus { stage, message, .. } = self.update_status();
        // It stays on offer while it is downloaded and installed, and when that fails.
        if !matches!(stage, Stage::Downloading | Stage::Installing | Stage::Failed) {
            self.update_offered.set(matches!(stage, Stage::Available | Stage::Ready));
        }
        if self.updating.get() {
            match stage {
                Stage::Downloading | Stage::Installing => {}
                Stage::Ready if message.is_empty() => self.install_update(),
                _ => self.updating.set(false),
            }
        }
        self.backup_changed();
        self.place_banner(false);
        for tag in ["update-sheet", "settings-body"] {
            if let Some(w) = self.ui.find(tag) {
                w.updates_changed();
            }
        }
    }
    /// Whether the banner is the place to tell of a new version. Otherwise it is the small button in the title bar.
    pub fn banner_wanted(&self) -> bool {
        // a job has the window to itself
        let has_room = || self.view().is_some() && self.view_as::<JobView>().is_none();
        !EXTRACTOR && self.update_offered() && !self.update_later.get() && !self.small.get() && has_room()
    }
    /// `anew`: the view has just changed, so nothing moves away from under the pointer.
    fn place_banner(&self, anew: bool) {
        self.ui.cancel_timers(self.banner_timer);
        let (wanted, there) = (self.banner_wanted(), self.banner.borrow().clone());
        match there {
            Some(banner) if wanted => banner.updates_changed(),
            Some(_) => {
                self.banner.take();
                self.ui.hide_strip();
            }
            None if !wanted => {}
            None if anew || (self.ui.hands_rest(HANDS_REST) && !self.dragging.get() && !self.dragging_out.get()) => {
                let (Some(me), Some(updates)) = (self.me.upgrade(), self.updates()) else { return };
                let banner = UpdateBanner::new(&me, updates.installed());
                self.ui.show_strip(banner.clone());
                self.ui.announce(&banner.label());
                *self.banner.borrow_mut() = Some(banner);
            }
            None => {
                let again = when(&self.me, |app: &Self| app.place_banner(false));
                self.ui.after(HANDS_REST / 4.0, self.banner_timer, again);
            }
        }
        let elsewhere = self.update_offered() && !self.banner_wanted();
        self.title_bar.offer_update(elsewhere.then(|| available_text(self.update_status().latest)));
    }
    #[cfg(feature = "mock")]
    pub fn forget_later(&self) {
        self.update_later.set(false);
    }
    /// "Later": from now on there is only the small button.
    pub fn put_update_off(&self) {
        self.update_later.set(true);
        self.settings.borrow_mut().update_put_off = format::now();
        self.save_settings();
        self.place_banner(false);
    }
    fn install_update(&self) {
        if !self.updates().is_some_and(|u| self.hands_over_to(&*u, &self.update_trouble)) {
            self.updating.set(false);
        }
    }
    /// Starts the installer. False if that doesn't work, and then either `trouble` or the status says why.
    fn hands_over_to(&self, updates: &dyn Updates, trouble: &RefCell<String>) -> bool {
        if self.working() {
            return false;
        }
        if self.host().others_busy() {
            // The installer would close that window as well.
            *trouble.borrow_mut() = t!("Another Furl window is still working. Try again when it is done.").into();
            return false;
        }
        if !updates.install() {
            return false;
        }
        // It closes this window, and then Furl opens again where somebody has been.
        let session = self.session.borrow().clone().filter(|_| self.view_as::<ArchiveView>().is_some());
        self.settings.borrow_mut().reopen = session.map(|s| s.on_disk().to_path_buf());
        self.flush_settings();
        true
    }

    // ---- Furl Backup

    /// What the settings have to say about Furl Backup now. None if there is nothing to offer.
    pub fn backup_offer(&self) -> Option<BackupOffer> {
        let updates = self.updates().filter(|_| !EXTRACTOR && !self.only_reads())?;
        let offer = |text: String, button: &'static str| BackupOffer { text, button, is_on: true };
        if self.host().backup_program().is_some() {
            return Some(offer(String::new(), t!("Open")));
        }
        if !updates.installed() {
            let text = t!(
                "This copy of Furl isn't installed. Run Furl-Setup.exe from the download page and tick \"Install Furl Backup\"."
            );
            return Some(offer(text.into(), t!("Open download page")));
        }
        let trouble = self.backup_trouble.borrow().clone();
        let s = self.backup.borrow().as_ref().map(|x| x.status()).unwrap_or_default();
        if self.adding_backup.get() {
            return Some(match s.stage {
                Stage::Downloading => offer(
                    t!("Downloading Furl {} with Furl Backup... {}%", s.latest, (s.progress * 100.0) as u32),
                    t!("Cancel"),
                ),
                Stage::Installing => BackupOffer {
                    is_on: false,
                    ..offer(t!("Installing... Windows asks for permission first.").into(), t!("Install"))
                },
                _ => BackupOffer { is_on: false, ..offer(t!("Looking for the installer...").into(), t!("Install")) },
            });
        }
        let why = match s.stage {
            _ if !trouble.is_empty() => trouble,
            Stage::Failed if s.message.is_empty() => t!("Furl Backup couldn't be installed. Try again later.").into(),
            Stage::Failed | Stage::Ready => words::of_any(&s.message),
            _ => String::new(),
        };
        if !why.is_empty() {
            return Some(offer(why, t!("Try again")));
        }
        let latest = self.update_status().latest;
        let text = if self.update_offered() { t!("This also updates Furl to {}.", latest) } else { String::new() };
        Some(offer(text, t!("Install")))
    }
    /// The button beside that.
    pub fn take_backup_offer(&self) {
        let Some(updates) = self.updates() else { return };
        if let Some(program) = self.host().backup_program() {
            if !self.host().open_file_without_rights(&program) {
                self.ui.toast(t!("Windows couldn't start Furl Backup."), Icon::Warning);
            }
        } else if !updates.installed() {
            self.open_download_page();
        } else if self.adding_backup.get() {
            self.adding_backup.set(false);
            self.backup.borrow().iter().for_each(|x| x.cancel());
            self.updates_changed();
        } else {
            self.add_backup(&*updates);
        }
    }
    /// Gets the installer of the newest release, which brings Furl along as well, and starts it. Everything that it needs to know somebody has said with one click.
    fn add_backup(&self, updates: &dyn Updates) {
        let trouble = if self.working() {
            t!("Wait until Furl has finished what it is doing.")
        } else if self.updating.get() {
            t!("Furl is being updated. Try again when that's done.")
        } else {
            ""
        };
        *self.backup_trouble.borrow_mut() = trouble.into();
        if trouble.is_empty() {
            let there = self.backup.borrow().clone().or_else(|| updates.with_backup());
            let Some(there) = there else { return };
            *self.backup.borrow_mut() = Some(there.clone());
            self.adding_backup.set(true);
            // what has been downloaded is still there if somebody has said no to Windows
            if there.status().stage == Stage::Ready {
                self.install_backup(&*there);
            } else {
                there.check();
            }
        }
        self.updates_changed();
    }
    fn install_backup(&self, there: &dyn Updates) {
        if self.working() {
            *self.backup_trouble.borrow_mut() = t!("Wait until Furl has finished what it is doing.").into();
        }
        if !self.hands_over_to(there, &self.backup_trouble) {
            self.adding_backup.set(false);
        }
    }
    /// One step after the other. Nothing but the first click begins this.
    fn backup_changed(&self) {
        let Some(there) = self.backup.borrow().clone().filter(|_| self.adding_backup.get()) else { return };
        let UpdateStatus { stage, message, .. } = there.status();
        match stage {
            Stage::Checking | Stage::Downloading | Stage::Installing => {}
            Stage::Available => there.download(),
            Stage::Ready if message.is_empty() => self.install_backup(&*there),
            _ => self.adding_backup.set(false),
        }
    }
    /// Setup has just put Furl Backup beside this Furl. `code`: what its own part has ended with, and 0 if all is well.
    fn backup_was_added(&self, code: u32) {
        if code == 0 {
            // That's what somebody wanted to have. A moment after this window, so that it comes up in front.
            let open = when(&self.me, |app: &Self| {
                if let Some(program) = app.host().backup_program() {
                    app.host().open_file_without_rights(&program);
                }
            });
            self.ui.after(1.0, next_id(), open);
            return self.ui.toast(t!("Furl Backup is installed."), Icon::Check);
        }
        // see `windows.rs` of Furl Backup
        let why = match code {
            0x2000_0001 => t!(
                "People without administrator rights can change the folder that Furl Backup is in, so they could put another program in its place. Ask whoever looks after this PC to correct the permissions of this folder, then try again."
            ),
            0x2000_0002 => t!(
                "Somebody without administrator rights has made the folder \"Furl Backup\" in C:\\ProgramData, or put files into it. Rename this folder, then try again. If Furl Backup has worked here before, set up your backups again with new names."
            ),
            _ => t!("Restart your PC, then try again in the settings of Furl."),
        };
        let dialog = Dialog::new(t!("Furl Backup didn't start"), why, Dialog::WIDTH);
        dialog.add_button(t!("Done"), Look::Accent, || {}).set_tag("ok");
        self.ui.open(dialog);
    }
    /// In a few seconds: nothing of it may slow down the start. In a window for one task it is never done.
    pub fn look_for_updates(&self) {
        if !self.has_updates() || self.one_task.get() || !self.settings.borrow().look_for_updates {
            return;
        }
        // Every archive that somebody opens is a start as well, and whoever has said "Later" does not want to hear of it each time.
        let alone = self.view_as::<HomeView>().is_some();
        self.update_later.set(!alone && self.settings.borrow().update_is_put_off(format::now()));
        self.ui.after(UPDATE_PATIENCE, self.update_timer, when(&self.me, Self::look_when_idle));
    }
    fn look_when_idle(&self) {
        // Meanwhile somebody may have switched it off, or looked by hand.
        if !self.settings.borrow().look_for_updates || self.update_status().stage != Stage::Unknown {
            return;
        }
        if self.ui.hands_rest(HANDS_REST) && !self.working() && !self.is_opening() {
            return self.check_for_updates();
        }
        self.ui.after(HANDS_REST, self.update_timer, when(&self.me, Self::look_when_idle));
    }
    /// Now.
    pub fn check_for_updates(&self) {
        let Some(updates) = self.updates().filter(|u| u.status().stage != Stage::Checking) else { return };
        self.update_offered.set(false);
        self.update_trouble.borrow_mut().clear();
        updates.check();
        self.updates_changed();
    }
    pub fn show_update(&self) {
        if EXTRACTOR {
            return;
        }
        let (Some(updates), Some(me)) = (self.updates(), self.me.upgrade()) else { return };
        if self.ui.find("update-sheet").is_none() {
            self.update_trouble.borrow_mut().clear(); // the other window may be done by now
            self.ui.open(UpdateSheet::new(&me, &updates.status(), updates.installed()));
        }
    }
    pub fn open_download_page(&self) {
        if let Some(updates) = self.updates() {
            self.host().open_page(&updates.page());
        }
    }
    /// Downloads if necessary, and then installs without asking again.
    pub fn update_now(&self) {
        if self.adding_backup.get() {
            // that installer brings the new version along
            *self.update_trouble.borrow_mut() = t!("Furl is getting Furl Backup, and is updated along with it.").into();
            return self.updates_changed();
        }
        let Some(updates) = self.updates().filter(|_| !self.working() && !self.updating.get()) else { return };
        self.updating.set(true);
        self.update_trouble.borrow_mut().clear();
        if updates.status().stage == Stage::Ready {
            self.install_update();
        } else {
            updates.download();
        }
        self.updates_changed();
    }
    pub fn cancel_update(&self) {
        self.updating.set(false);
        if let Some(updates) = self.updates() {
            updates.cancel();
        }
        self.updates_changed();
    }

    // ---- command line

    /// Names of files can hold what is no valid Unicode.
    pub fn run_command_line(&self, arguments: &[OsString]) {
        let verb = arguments.first().and_then(|a| a.to_str()).filter(|a| a.starts_with("--")).unwrap_or("");
        if verb == "--updated" {
            // "--updated --backup 0"
            let word = |i: usize| arguments.get(i).and_then(|x| x.to_str());
            let added = word(2).filter(|_| word(1) == Some("--backup")).and_then(|x| x.parse::<u32>().ok());
            let news =
                if added.is_some() { String::new() } else { t!("Furl has been updated to {}.", Version::current()) };
            let archive = self.settings.borrow_mut().reopen.take();
            if let Some(archive) = archive {
                self.save_settings();
                self.load(&archive, "", None, Then::Browse, &news);
            } else {
                self.show_home();
                if !news.is_empty() {
                    self.ui.toast(news, Icon::Check);
                }
            }
            return added.into_iter().for_each(|code| self.backup_was_added(code));
        }
        let paths = arguments.iter().skip(usize::from(!verb.is_empty()));
        // Explorer passes a bare drive as D:" because of the closing quote after the backslash.
        let plain = |a: &OsString| a.encode_wide().filter(|&c| c != u16::from(b'"')).collect::<Vec<u16>>();
        let paths = paths.map(|a| OsString::from_wide(&plain(a))).filter(|a| !a.is_empty());
        let paths: Vec<PathBuf> = paths.map(|a| std::path::absolute(&a).unwrap_or(a.into())).collect();
        if paths.is_empty() {
            return self.show_home();
        }
        let then = match verb {
            "--create" => {
                self.one_task.set(true);
                return self.show_create(paths);
            }
            "--create-here" => {
                self.be_small();
                return self.gather(paths);
            }
            "--extract" => Then::ExtractAsk,
            "--extract-here" => Then::ExtractHere,
            "--test" => Then::Test,
            _ => Then::Browse,
        };
        if then != Then::Browse {
            self.be_small();
        }
        self.load(&paths[0], "", None, then, "");
    }
    /// For a single job from the right-click menu.
    pub fn be_small(&self) {
        self.one_task.set(true);
        self.small.set(true);
        self.title_bar.set_small();
    }
    pub fn is_small(&self) -> bool {
        self.small.get()
    }
    /// How large the small window has to be for what is in it, title bar included.
    pub fn small_size(&self) -> Size {
        let mut more = self.view().map_or(Size::default(), |v| v.wants_more());
        if self.unpacks_itself() {
            self.grown.set(self.grown.get().max(more.h));
            more.h = self.grown.get();
        }
        let meters = if self.has_meters() { JobView::SMALL_METERS } else { 0.0 };
        let base = size(JobView::SMALL.w + more.w, JobView::SMALL.h + meters + TitleBar::HEIGHT + more.h);
        let top = self.ui.top().map(|o| o as Rc<dyn Widget>);
        let dialog = top.as_ref().and_then(|w| w.as_a::<Dialog>());
        dialog.map_or(base, |d| {
            let card = d.wanted_size(base.w.max(540.0 * self.ui.text().room()));
            size(base.w.max(card.w + 40.0), base.h.max(card.h + TitleBar::HEIGHT + 32.0))
        })
    }
    /// Packs these files beside themselves as soon as no more of them come.
    fn gather(&self, paths: Vec<PathBuf>) {
        self.gathered.borrow_mut().extend(paths);
        if self.view().is_none() {
            let text = match &self.gathered.borrow()[..] {
                [path] => t!("Furling {}", name_of(path)),
                paths => t!("Furling {}", format::plural(paths.len() as u64, "item", "items")),
            };
            self.put_view(OpeningView::new(&self.me, text, t!("Looking at the files...")));
            let (host, me) = (self.host(), self.me.clone());
            let ask = host.selection();
            let answer = move |all| {
                if let Some(app) = me.upgrade().filter(|app| !app.gathered.borrow().is_empty()) {
                    *app.selected.borrow_mut() = Some(all);
                    app.wait_for_more();
                }
            };
            self.asker.run(&*host, move |_| ask(), answer);
        }
        self.wait_for_more();
    }
    /// Begins to wait for more of them, from now on. If it is known that those are all nobody waits.
    pub fn wait_for_more(&self) {
        let several = self.gathered.borrow().len() > 1;
        let others = self.selected.borrow().as_ref().map_or(Others::Unknown, |s| s.others(&self.gathered.borrow()));
        let patience = match others {
            Others::None => 0.0,
            Others::ToCome => GATHER_MISSING,
            Others::Unknown if several => GATHER_MORE,
            Others::Unknown => GATHER_PATIENCE,
        };
        self.ui.cancel_timers(self.gather_timer);
        self.ui.after(
            patience,
            self.gather_timer,
            when(&self.me, |app: &Self| {
                app.on_gathered.call();
                let plan = {
                    // here means here, wherever other new archives go
                    let settings = Settings { beside: true, ..app.settings.borrow().clone() };
                    let item = |path: PathBuf| DraftItem { folder: path.is_dir(), path, ..Default::default() };
                    let items = app.gathered.take().into_iter().map(item).collect();
                    let mut draft = Draft { items, ..Draft::new(&settings) };
                    draft.suggest(&settings);
                    draft.plan(&free_name(&draft.target()), app.options())
                };
                app.start(plan);
            }),
        );
    }

    // ---- closing and errors

    /// False when it has asked first. A job that has been cancelled already goes on by itself for a moment, and the window does
    /// not have to wait for that.
    pub fn may_close(&self) -> bool {
        if self.job.borrow().as_ref().is_none_or(|c| c.job.cancelled()) {
            return true;
        }
        self.show_job_view();
        self.close_question();
        self.ask_about_job(t!("Stop and close"), |app| {
            app.cancel_job();
            app.host().close_window();
        });
        false
    }
    /// Before a long job is thrown away.
    pub fn ask_to_stop(&self) {
        if self.working() && !self.ui.modal() {
            self.ask_about_job(t!("Stop"), |app| {
                let view = app.job_view.borrow().clone();
                if let Some(view) = view {
                    view.cancel();
                }
            });
        }
    }
    fn ask_about_job(&self, yes: &str, action: fn(&Self)) {
        let (title, note) = {
            let job = self.job.borrow();
            let Some(c) = &*job else { return };
            let title = match c.kind {
                JobKind::Create | JobKind::Snapshot => t!("Stop creating {}?", c.subject),
                JobKind::Extract => t!("Stop extracting {}?", c.subject),
                JobKind::Test => t!("Stop testing {}?", c.subject),
                _ => t!("Stop changing {}?", c.subject),
            };
            let note = match c.kind {
                JobKind::Create => t!("The unfinished archive will be removed."),
                JobKind::Extract => t!("Files already extracted will stay in the destination folder."),
                _ => t!("The archive will stay unchanged."),
            };
            (title, note)
        };
        let action = when(&self.me, action);
        self.question.set(confirm(&self.ui, &title, note, (yes, Look::Danger), t!("Keep going"), action));
    }
    pub fn show_error(&self, e: &Error, title: &str) {
        self.ui.open(error_dialog(e, if title.is_empty() { t!("That did not work") } else { title }));
    }
    /// What it holds has to go while the window is still there.
    pub fn close(&self) {
        self.opener.cancel();
        self.updates.take(); // its threads may still have something to tell
        drop(self.job.take()); // cancels it
        self.waiting_view.take();
        self.job_view.take();
        self.view.take();
    }
}

/// Saves run in other threads except the last one. An older state must never land on top of a newer one.
fn write_settings(settings: &Settings, saved: &Mutex<Settings>, file: &Path, order: u32) {
    static NEWEST: Mutex<Vec<(PathBuf, u32)>> = Mutex::new(Vec::new());
    let mut newest = NEWEST.lock().unwrap_or_else(|e| e.into_inner());
    let i = newest.iter().position(|n| n.0 == file).unwrap_or_else(|| {
        newest.push((file.into(), 0));
        newest.len() - 1
    });
    if order >= newest[i].1 {
        newest[i].1 = order;
        settings.save_changes(&mut saved.lock().unwrap_or_else(|e| e.into_inner()), file);
    }
}
