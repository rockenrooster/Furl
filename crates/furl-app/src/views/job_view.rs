//! A running job, and in the same place its result. The roll is the progress bar.
//!
//! Jobs from the right-click menu have a small window of their own, in which there is only the most important. It shows the
//! result for a moment and closes.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use furl_engine::{
    DISK_FAILS, END_IS_MISSING, Errc, MEMORY_FAILS, MORE_BEHIND, NOTHING_RECOVERED, OLDER_ONES_STAY, PART_RECOVERED,
    Phase, Progress, Result, Skipped, Stats,
};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::ID2D1PathGeometry1;
use windows_numerics::Vector2;

use super::View;
use super::dialogs::{Details, error_details};
use super::meter::Meter;
use crate::EXTRACTOR;
use crate::base::format;
use crate::base::geom::*;
use crate::base::words;
use crate::core::app::App;
use crate::core::job::{JobKind, JobPlan};
use crate::core::scan::name_of;
use crate::core::usage::Usage;
use crate::gfx::canvas::{Canvas, vector};
use crate::gfx::icons::Icon;
use crate::gfx::roll::*;
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::anim::*;
use crate::ui::controls::{Button, Look};
use crate::ui::host::TaskbarState;
use crate::ui::list::{List, ListState, RowLook};
use crate::ui::widget::*;

const COLUMN: f32 = 560.0;
/// One number about a job that is done.
const STAT: f32 = 112.0;
const ROLL: f32 = 220.0;
const SMALL_ROLL: f32 = 76.0;
const RIPPLE: f32 = 3.2;
/// How fast the end of the ribbon is pulled in at least when a job is done, in rolls per second.
const TUG: f64 = 0.9;
/// How long an unfurled ribbon swings, in seconds.
const SWING: f64 = 1.3;
const GRAPH_SECONDS: f64 = 30.0;
/// So much of a job is packing if the archive is tested afterwards.
const PACKED: f64 = 0.75;
const PAUSE: &str = "Pause until you're ready to resume";
const BACKGROUND: &str = "Let other apps use the CPU and disk first";
const FULL_SPEED: &str = "Run at full speed again";

// ---- files, and something about each of them

/// Why files were skipped, or what links lead to.
pub struct FileList {
    base: Base,
    list: ListState,
    label: &'static str,
    /// What is said about them ends with a path, of which the end matters as well.
    has_paths: bool,
    rows: RefCell<Vec<(String, String)>>,
    /// Width of the widest name in the normal look, so that what is said about them lines up.
    names: Cell<Option<f32>>,
}
impl FileList {
    pub const ROW: f32 = 32.0;

    pub fn new(label: &'static str, has_paths: bool, rows: Vec<(String, String)>) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            list: ListState::new(Self::ROW, false, false),
            label,
            has_paths,
            rows: RefCell::new(rows),
            names: Cell::default(),
        });
        let me: Weak<dyn List> = Rc::downgrade(&list) as _;
        list.set_up(me);
        list
    }
    fn set(&self, rows: Vec<(String, String)>) {
        *self.rows.borrow_mut() = rows;
        self.names.take();
        self.rows_changed(false);
    }
    fn names_width(&self, c: &Canvas) -> f32 {
        let widest = self.names.get().unwrap_or_else(|| {
            // Measuring a few hundred is plenty; longer names are cut in the middle anyway.
            let rows = self.rows.borrow();
            let widest = rows.iter().take(300).fold(0f32, |w, row| w.max(c.measure(&row.0, Type::Row).w));
            widest / c.room()
        });
        self.names.set(Some(widest));
        widest * c.room()
    }
}
impl List for FileList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.rows.borrow().len()
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let card = r.inset_by(4.0, 1.0);
        if look.hot || look.selected {
            c.fill(card, c[if look.selected { Tok::Surface3 } else { Tok::Surface2 }], 6.0);
        }
        if look.ring {
            c.stroke_wide(card, c[Tok::Focus], 6.0, 2.0);
        }
        let (name, reason) = &self.rows.borrow()[row];
        let mut line = r.inset_by(14.0, 0.0);
        let left = line.cut_left((line.w * 0.36).min(self.names_width(c) + 4.0), 20.0);
        c.text(left, &c.text_engine.fit_middle(name, Type::Row, left.w), Type::Row, c[Tok::Text1]);
        let cut = self.has_paths.then(|| c.text_engine.fit_middle(reason, Type::Row, line.w));
        c.text(line, cut.as_deref().unwrap_or(reason), Type::Row, c[Tok::Text2]);
    }
    fn row_label(&self, row: usize) -> String {
        let (name, reason) = &self.rows.borrow()[row];
        format!("{name}. {reason}")
    }
}
impl Widget for FileList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn label(&self) -> String {
        self.label.into()
    }
}

// ---- the job

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Running,
    Finished,
    Failed,
}
/// Speed at a moment.
#[derive(Clone, Copy)]
struct Sample {
    at: f64,
    speed: f64,
}
/// What there is to read.
#[derive(Default)]
struct Texts {
    headline: String,
    summary: String,
    /// The verb, later the headline, in words that everybody knows.
    spoken: String,
    /// Speed, elapsed, left, and how much.
    facts: [String; 4],
    /// When it is done, whatever neither the headline nor the summary says: numbers, and what they are.
    stats: Vec<(String, &'static str)>,
    /// The same in two lines.
    stats_told: String,
    phase: Phase,
    file: String,
}
#[derive(Clone, Copy, Default)]
struct Places {
    stage: Rect,
    percent: Rect,
    subject: Rect,
    graph: Rect,
    facts: Rect,
    file: Rect,
    summary: Rect,
    stats: Rect,
    skipped_title: Rect,
    skipped_card: Rect,
    /// In the small window.
    bar: Rect,
}
pub struct JobView {
    me: Weak<JobView>,
    base: Base,
    app: Weak<App>,
    small: bool,
    kind: JobKind,
    /// What has been packed is tested before it counts.
    proves: bool,
    /// Of the archive that is tested.
    checksums: bool,
    /// Why its newest state cannot be read, if that is so.
    flaw: String,
    /// See `ArchiveInfo::more_behind`.
    more_behind: bool,
    subject: String,
    verb: &'static str,
    archive: RefCell<PathBuf>,
    destination: PathBuf,
    /// What "Show in folder" shows.
    result: PathBuf,
    stripes: Vec<Stripe>,
    state: Cell<State>,
    /// What has been extracted is not the newest state of the archive.
    warns: Cell<bool>,
    lacks: Cell<bool>,
    /// Of an archive that is damaged: how many files are not, as far as anybody knows.
    not_tested: Cell<u64>,
    texts: RefCell<Texts>,

    /// How long it has been going on.
    seconds: Cell<f64>,
    /// How far it has come, from 0 to 1.
    share: Cell<f64>,
    speed: Cell<f64>,
    last_seconds: Cell<f64>,
    last_bytes: Cell<u64>,
    samples: RefCell<VecDeque<Sample>>,
    roll: Cell<Spring>,
    peak: Cell<Glide>,
    // after the engine is done
    facts_out: Cell<Fade>,
    flat: Cell<Fade>,
    /// After that the ribbon still swings for a moment.
    swing: Cell<Fade>,
    cancelling: Cell<bool>,
    paused: Cell<bool>,
    in_background: Cell<bool>,
    /// Until the window closes, from 1 to 0.
    closing: Cell<Fade>,
    /// Somebody wants to read on or to press a button.
    held: Cell<bool>,
    last_mouse: Cell<Option<Point>>,

    usage: Cell<Usage>,
    /// Processors and memory, if there are any.
    meters: Option<[Rc<Meter>; 2]>,

    background: Rc<Button>,
    pause: Rc<Button>,
    cancel: Rc<Button>,
    buttons: RefCell<Vec<Rc<Button>>>,
    skipped: Rc<FileList>,
    details: RefCell<Option<Rc<Details>>>,
    places: Cell<Places>,
}
/// `lacks`: Furl does not know how they are packed, or they have a password of their own, which is no damage.
fn skipped_text(kind: JobKind, n: u64, lacks: bool) -> String {
    match kind {
        JobKind::Test if lacks => format::plural(n, "file could not be tested", "files could not be tested"),
        JobKind::Test => format::plural(n, "file is damaged", "files are damaged"),
        _ => format::plural(n, "file was skipped", "files were skipped"),
    }
}
/// How many of the files have not been written, as they were there already with the same contents.
fn there_already(s: &Stats) -> String {
    match s.unchanged {
        0 => String::new(),
        _ if s.files == 1 => t!("It was there already").into(),
        n if n == s.files => t!("All of them were there already").into(),
        1 => t!("1 of them was there already").into(),
        n => t!("{} of them were there already", format::count(n.into())),
    }
}
impl JobView {
    /// What the small window has below its title bar.
    pub const SMALL: Size = size(460.0, 168.0);
    /// And with meters.
    pub const SMALL_METERS: f32 = 8.0 + Meter::HEIGHT;
    pub fn new(app: &Weak<App>, plan: &JobPlan, small: bool) -> Rc<Self> {
        let w = &plan.work;
        let (verb, spoken) = match w.kind {
            JobKind::Create | JobKind::Snapshot => (t!("Furling"), t!("Creating")),
            JobKind::Extract => (t!("Unfurling"), t!("Extracting")),
            JobKind::Test => (t!("Testing"), t!("Testing")),
            JobKind::Add => (t!("Adding to"), t!("Adding to")),
            JobKind::Remove | JobKind::Forget => (t!("Deleting from"), t!("Deleting from")),
        };
        let view = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            small,
            kind: w.kind,
            proves: w.options.prove && !matches!(w.kind, JobKind::Extract | JobKind::Test | JobKind::Forget),
            checksums: w.source.as_ref().is_none_or(|s| s.info().has_checksums),
            flaw: w.source.as_ref().map_or(String::new(), |s| s.info().flaw.clone()),
            more_behind: w.source.as_ref().is_some_and(|s| s.info().more_behind),
            subject: plan.subject.clone(),
            verb,
            archive: RefCell::new(w.archive.clone()),
            destination: w.destination.clone(),
            result: plan.result.clone().unwrap_or_else(|| w.destination.clone()),
            stripes: plan.stripes.clone(),
            state: Cell::new(State::Running),
            warns: Cell::default(),
            lacks: Cell::default(),
            not_tested: Cell::default(),
            texts: RefCell::new(Texts {
                headline: "0%".into(),
                spoken: spoken.into(),
                facts: ["-", "0:00", "-", "-"].map(String::from),
                ..Default::default()
            }),
            seconds: Cell::default(),
            share: Cell::default(),
            speed: Cell::default(),
            last_seconds: Cell::default(),
            last_bytes: Cell::default(),
            samples: RefCell::default(),
            roll: Cell::default(),
            peak: Cell::new(Glide::new(6.0)),
            facts_out: Cell::default(),
            flat: Cell::default(),
            swing: Cell::default(),
            cancelling: Cell::default(),
            paused: Cell::default(),
            in_background: Cell::default(),
            closing: Cell::default(),
            held: Cell::default(),
            last_mouse: Cell::default(),
            usage: Cell::default(),
            meters: app
                .upgrade()
                .filter(|app| app.has_meters())
                .map(|_| [Meter::new(t!("CPU"), "100%"), Meter::new(t!("RAM"), "999 MB")]),
            background: Button::changing([t!("Background"), t!("Full speed")]),
            pause: Button::changing([t!("Pause"), t!("Resume")]),
            cancel: Button::plain(t!("Cancel")),
            buttons: RefCell::default(),
            skipped: FileList::new(t!("Skipped files"), false, Vec::new()),
            details: RefCell::default(),
            places: Cell::default(),
        });
        view.add(view.background.clone()).set_tag("background");
        view.background.set_tooltip(words::of(BACKGROUND));
        view.background.on_click(when(&view.me, |view: &Self| view.set_in_background(!view.in_background.get())));
        view.add(view.pause.clone()).set_tag("pause");
        view.pause.set_tooltip(words::of(PAUSE));
        view.pause.on_click(when(&view.me, |view: &Self| view.set_paused(!view.paused.get())));
        view.add(view.cancel.clone()).set_tag("cancel");
        view.cancel.on_click(when(&view.me, Self::cancel));
        view.add(view.skipped.clone()).show(false);
        if let Some([processors, memory]) = view.meters() {
            let load = view.app().host().load();
            view.add(processors.clone()).set_tag("cpu");
            processors.set_tooltip(t!("Furl's CPU usage across {} threads", load.processors));
            view.add(memory.clone()).set_tag("ram");
            memory.set_tooltip(t!("Furl's memory usage ({} total RAM)", format::size_round(load.memory_total)));
            view.look_at_usage();
        }
        view
    }
    /// The compiler has to see that the extractor has none, to leave out all that belongs to them.
    fn meters(&self) -> Option<&[Rc<Meter>; 2]> {
        self.meters.as_ref().filter(|_| !EXTRACTOR)
    }
    /// What the job takes of the PC right now.
    pub fn look_at_usage(&self) {
        let Some([processors, memory]) = self.meters() else { return };
        let (mut usage, host) = (self.usage.get(), self.app().host());
        let load = host.load();
        let news = usage.look(host.now(), load, self.paused.get());
        self.usage.set(usage);
        if news && self.running() {
            if let Some(share) = usage.processors {
                processors.set(share, format!("{:.0}%", share * 100.0));
            }
            memory.set(usage.memory as f64 / load.memory_total.max(1) as f64, format::size_round(usage.memory));
        }
    }
    fn app(&self) -> Rc<App> {
        self.app.upgrade().expect("the app outlives its views")
    }
    fn running(&self) -> bool {
        self.state.get() == State::Running
    }
    pub fn finished(&self) -> bool {
        !self.running()
    }
    /// For tests: whether what has been packed is being tested.
    #[cfg(feature = "dev")]
    pub fn tests_it(&self) -> bool {
        self.proves && self.texts.borrow().phase == Phase::Testing
    }
    pub fn headline(&self) -> String {
        self.texts.borrow().headline.clone()
    }
    pub fn summary(&self) -> String {
        self.texts.borrow().summary.clone()
    }
    /// What was left out and why, for tests.
    #[cfg(feature = "mock")]
    pub fn skipped(&self) -> String {
        (0..self.skipped.count()).map(|i| self.skipped.row_label(i) + "\n").collect()
    }

    pub fn cancel(&self) {
        if self.running() && !self.cancelling.replace(true) {
            self.cancel.set_text(t!("Cancelling..."));
            [&self.cancel, &self.pause, &self.background].into_iter().for_each(|button| button.enable(false));
            if self.paused.replace(false) {
                self.entitle();
            }
            if self.in_background.replace(false) {
                self.app().host().run_in_background(false); // it has to clear up, and somebody waits for that
            }
            self.app().cancel_job();
            self.repaint();
        }
    }
    fn set_paused(&self, on: bool) {
        if !self.running() || self.cancelling.get() || self.paused.replace(on) == on {
            return;
        }
        self.app().pause_job(on, self.roll.get().target());
        self.pause.set_text(if on { t!("Resume") } else { t!("Pause") });
        self.pause.set_tooltip(if on { "" } else { words::of(PAUSE) });
        self.texts.borrow_mut().facts[0] = "-".into(); // the speed, until there are news
        self.entitle();
        self.ui().announce(if on { t!("Paused") } else { t!("Resumed") });
        self.repaint();
    }
    /// It goes on, but only takes what nobody else wants, or no longer.
    fn set_in_background(&self, on: bool) {
        if !self.running() || self.cancelling.get() || self.in_background.replace(on) == on {
            return;
        }
        self.app().host().run_in_background(on);
        self.background.set_text(if on { t!("Full speed") } else { t!("Background") });
        self.background.set_tooltip(if on { words::of(FULL_SPEED) } else { words::of(BACKGROUND) });
        self.ui().announce(if on { t!("In the background") } else { t!("At full speed") });
        self.repaint();
    }
    /// For the taskbar and Alt+Tab.
    fn entitle(&self) {
        let what = format!("{} {}", self.headline(), self.subject);
        let what = if self.paused.get() { t!("Paused, {}", what) } else { what };
        self.app().host().set_title(&format!("{what} - Furl"));
    }
    fn leave(&self) {
        let app = self.app();
        app.host().taskbar(TaskbarState::None, 0.0);
        if !self.small && self.kind.creates() && self.state.get() == State::Failed {
            app.show_create(Vec::new()); // everything typed is still there
        } else if app.one_task.get() {
            app.host().close_window();
        } else if !self.kind.creates() && app.session.borrow().is_some() {
            app.show_archive();
        } else if self.is_of_session() {
            app.draft.take();
            app.show_version(None);
        } else {
            app.draft.take();
            app.show_home();
        }
    }

    /// It has made another version of the archive that is open.
    fn is_of_session(&self) -> bool {
        self.kind == JobKind::Snapshot && self.app().is_open(&self.archive.borrow())
    }

    pub fn news(&self, p: &Progress) {
        if !self.running() {
            return;
        }
        self.look_at_usage();
        // files can grow while they are read
        let share = if p.bytes_total != 0 { (p.bytes_done as f64 / p.bytes_total as f64).min(1.0) } else { 0.0 };
        // Everything comes by twice then. To unpack it is mostly quicker, and there is no way back between the two.
        let share = match p.phase {
            _ if !self.proves => share,
            Phase::Testing => PACKED + (1.0 - PACKED) * share,
            _ => PACKED * share,
        };
        let share = if self.proves { share.max(self.share.get()) } else { share };
        self.share.set(share);
        if p.bytes_done < self.last_bytes.get() {
            self.last_seconds.set(p.seconds);
            self.last_bytes.set(p.bytes_done);
        }
        self.wind(|roll| roll.to(share));
        self.seconds.set(p.seconds);
        let headline = format!("{}%", (share * 100.0) as u32);
        if self.headline() != headline {
            self.texts.borrow_mut().headline = headline;
            self.entitle();
        }
        if self.paused.get() {
            // What the threads have just completed took them no time by the clock of the job. It must not count as speed later.
            self.last_seconds.set(p.seconds);
            self.last_bytes.set(p.bytes_done);
        }

        // Speed over the last tenth of a second or more, smoothed; single callbacks are far too jumpy.
        let span = p.seconds - self.last_seconds.get();
        if span >= 0.1 || (self.last_seconds.get() == 0.0 && span > 0.02) {
            let now = p.bytes_done.saturating_sub(self.last_bytes.get()) as f64 / span;
            let mut samples = self.samples.borrow_mut();
            let speed = self.speed.get();
            let speed = if samples.is_empty() { now } else { speed + (now - speed) * (span * 3.5).min(1.0) };
            self.speed.set(speed);
            samples.push_back(Sample { at: p.seconds, speed });
            while samples.len() > 2 && samples[1].at < p.seconds - GRAPH_SECONDS {
                samples.pop_front();
            }
            self.last_seconds.set(p.seconds);
            self.last_bytes.set(p.bytes_done);
            let highest = samples.iter().fold(1f64, |h, s| h.max(s.speed));
            self.glide(&self.peak, |peak| {
                if peak.target() <= 0.0 {
                    peak.snap(highest * 1.2);
                }
                peak.to(highest * 1.2);
            });
        }
        // The rest at the average speed so far, which wanders less than the current one.
        let left = if p.seconds > 0.4 && share > 0.0 { Some(p.seconds * (1.0 / share - 1.0)) } else { None };
        let (done, total, packed) =
            (format::size_round(p.bytes_done), format::size_round(p.bytes_total), format::size_round(p.bytes_packed));
        let mut t = self.texts.borrow_mut();
        t.facts = [
            if self.speed.get() > 0.0 && !self.paused.get() { format::speed(self.speed.get()) } else { "-".into() },
            format::clock(p.seconds),
            left.map_or("-".into(), |left| format::clock(left.ceil())),
            match self.kind {
                // it stays what it was when all had been packed
                _ if self.proves && p.phase == Phase::Testing => core::mem::take(&mut t.facts[3]),
                _ if self.small => t!("{} of {}", done, total),
                JobKind::Test => t!("{} of {}", done, total),
                JobKind::Extract => t!("{} to {}", packed, done),
                _ => t!("{} to {}", done, packed),
            },
        ];
        t.phase = p.phase;
        t.file.clone_from(&p.current);
        drop(t);
        self.repaint();
    }
    fn wind(&self, f: impl FnOnce(&mut Spring)) {
        let mut roll = self.roll.get();
        f(&mut roll);
        self.roll.set(roll);
    }
    fn glide(&self, which: &Cell<Glide>, f: impl FnOnce(&mut Glide)) {
        let mut glide = which.get();
        f(&mut glide);
        which.set(glide);
    }

    fn add_result_button(&self, text: &str, tag: &'static str, action: fn(&Self)) {
        let main = self.buttons.borrow().is_empty();
        let button = self.add(Button::new(text, Icon::None, if main { Look::Accent } else { Look::Plain }));
        button.set_tag(tag);
        button.on_click(when(&self.me, action));
        self.buttons.borrow_mut().push(button);
    }
    fn reveal(&self) {
        let app = self.app();
        let place = if self.kind == JobKind::Extract { self.result.clone() } else { self.archive.borrow().clone() };
        app.host().reveal(&place);
        if self.small {
            self.leave();
        }
    }
    pub fn done(&self, result: &Result<Stats>) {
        self.look_at_usage();
        [&self.cancel, &self.pause, &self.background].into_iter().for_each(|button| button.show(false));
        self.meters().into_iter().flatten().for_each(|meter| meter.show(false));
        self.facts_out.go(1.0, self.now(), HOVER);
        match result {
            Err(e) => {
                self.state.set(State::Failed);
                self.wind(|roll| roll.snap(roll.value()));
                self.fail(e);
            }
            Ok(stats) => {
                self.state.set(State::Finished);
                // Let the roll finish its last stretch while the result is already there to read.
                self.wind(|roll| {
                    roll.to(1.0);
                    if self.tugs() {
                        roll.push((TUG - roll.speed()).max(0.0));
                    }
                });
                if self.kind == JobKind::Extract {
                    self.flat.snap(0.0);
                    self.flat.go_with(1.0, self.now(), 0.55, Ease::InOut);
                    self.swing.snap(0.0);
                    self.swing.go_with(1.0, self.now(), SWING, Ease::Linear);
                }
                self.succeed(stats);
            }
        }
        let first = self.buttons.borrow()[0].clone();
        self.ui().focus(Some(&(first as Rc<dyn Widget>)), false);
        self.relayout();
        self.ui().on_structure.call(); // the small window may need another size now
    }
    fn folder(&self) -> String {
        let folder = if self.result.is_dir() { &self.result } else { &self.destination };
        let name = name_of(folder);
        if name.is_empty() { folder.display().to_string() } else { name }
    }
    fn fail(&self, e: &furl_engine::Error) {
        // what else may stand behind it says `words::of_error`
        let detail = e.detail.strip_suffix(END_IS_MISSING).unwrap_or(&e.detail).trim_end();
        // that need not be damage, and only what is newer than all that is listed is concerned
        let is_flaw = e.code == Errc::Corrupt && !self.flaw.is_empty() && detail == self.flaw;
        let headline = match self.kind {
            JobKind::Create => t!("The archive was not created"),
            JobKind::Snapshot if !self.archive.borrow().exists() => t!("The archive was not created"),
            JobKind::Extract => t!("Not everything was extracted"),
            JobKind::Test if is_flaw => t!("Couldn't read the latest changes"),
            JobKind::Test if e.code == Errc::Corrupt => t!("This archive is damaged"),
            JobKind::Test => t!("This archive could not be tested"),
            _ => t!("The archive was not changed"),
        };
        let mut summary = if is_flaw { words::of_any(&self.flaw) } else { words::of_error(e) };
        let back = match self.kind {
            _ if self.small => t!("Close"),
            JobKind::Create | JobKind::Snapshot => t!("Edit and try again"),
            _ => t!("Back"),
        };
        if self.kind == JobKind::Extract && matches!(e.code, Errc::Corrupt | Errc::DiskFull) {
            // The engine has written all that it could read, or that there was room for, before it gave up on the rest.
            let has_none = e.code == Errc::Corrupt && detail == NOTHING_RECOVERED;
            summary += "\n";
            summary += &match e.code {
                Errc::Corrupt if [NOTHING_RECOVERED, PART_RECOVERED, OLDER_ONES_STAY].contains(&detail) => {
                    words::of_any(detail)
                }
                // some kinds have no checksums for single files, so nobody can say which of them are right
                Errc::Corrupt => {
                    let folder = self.folder();
                    t!("Furl saved the files it could recover in {}. Some files may be missing or damaged.", folder)
                }
                _ => t!("Files already extracted are in {}. Free up space and try again.", self.folder()),
            };
            if !has_none {
                self.add_result_button(t!("Show in folder"), "show", Self::reveal);
            }
        }
        if self.app().unpacks_itself() {
            // another folder may do
            self.add_result_button(t!("Back"), "back", |view| view.app().show_unfurl());
        }
        self.add_result_button(back, "done", Self::leave);
        let mut t = self.texts.borrow_mut();
        (t.headline, t.spoken, t.summary) = (headline.into(), headline.into(), summary);
        drop(t);
        let details = self.add(Details::new(error_details(e)));
        details.set_tag("details");
        if self.small {
            details.on_size.set(when(&self.me, |view: &Self| view.ui().on_structure.call()));
        } else {
            details.set_centred();
        }
        *self.details.borrow_mut() = Some(details);
    }
    fn succeed(&self, s: &Stats) {
        let (files, time) = (format::plural(s.files.into(), "file", "files"), format::seconds(s.seconds));
        let (headline, spoken, summary);
        // what the archive has is not its newest state: that is no file among others
        let is_flaw = |x: &&Skipped| !self.flaw.is_empty() && x.reason.detail == self.flaw;
        let older = s.skipped.iter().any(|x| is_flaw(&x));
        // a list of these says which files they are
        let damaged = s.skipped.iter().any(|x| !is_flaw(&x) && x.reason.code == Errc::Corrupt);
        let open = s.skipped.iter().filter(|x| x.reason.leaves_it_open()).count() as u64;
        let lacks = !damaged && open != 0;
        self.lacks.set(lacks);
        // only the others are damaged, and the list says why for each of them
        self.not_tested.set(if damaged && self.kind == JobKind::Test { open } else { 0 });
        let of_this_pc = s.disk_fails || s.memory_fails;
        self.warns.set(older || damaged || lacks || of_this_pc || self.more_behind);
        match self.kind {
            JobKind::Test if damaged || lacks => {
                headline = match () {
                    () if damaged => t!("This archive is damaged"),
                    () if s.files != 0 => t!("Some files could not be tested"),
                    () => t!("This archive could not be tested"),
                }
                .to_string();
                spoken = headline.clone();
                summary = t!("Successfully checked: {}", files);
                self.add_result_button(t!("Back"), "done", Self::leave);
            }
            JobKind::Test => {
                // Without checksums a file with wrong bytes in it reads as well as any other. Do not promise more.
                headline = if self.checksums { t!("No problems found") } else { t!("Furl could read all the files") }
                    .to_string();
                spoken = headline.clone();
                summary = if self.checksums {
                    t!("{} checked in {}", files, time)
                } else {
                    let note = t!("This archive has no checksums. Furl can't verify file contents.");
                    t!("{} read in {}", files, time) + ".\n" + note
                };
                self.add_result_button(t!("Done"), "done", Self::leave);
            }
            JobKind::Extract => {
                // not everything that somebody may have expected, and that is said first
                headline = match () {
                    () if older => t!("Unfurled an earlier version").into(),
                    () if damaged || lacks => t!("Not everything was extracted").into(),
                    () => t!("Unfurled in {}", time),
                };
                spoken = if older || damaged || lacks { headline.clone() } else { t!("Done in {}", time) };
                let bytes = format::size_round(s.bytes_in);
                let more = if older { words::of_any(&self.flaw) } else { there_already(s) };
                summary = t!("{}, {}, extracted to {}", files, bytes, self.folder())
                    + &if more.is_empty() { more } else { format!(".\n{more}") };
                self.add_result_button(t!("Show in folder"), "show", Self::reveal);
                self.add_result_button(t!("Done"), "done", Self::leave);
            }
            _ => {
                headline = t!("Furled in {}", time);
                let next = s.version.as_ref().filter(|v| v.number > 1);
                spoken = match next {
                    Some(v) => t!("Version {} created in {}", v.number, time),
                    None => t!("Archive created in {}", time),
                };
                let (before, after) = (format::size_round(s.bytes_in), format::size_round(s.bytes_packed));
                let saved = format::saved_text(s.bytes_in, s.bytes_packed);
                let saved = if saved.is_empty() { saved } else { format!(", {saved}") };
                let mut text = match next {
                    Some(v) if v.read == 0 => t!("Version {}. No new file data", v.number),
                    Some(v) => {
                        let (new, added) = (format::size_round(v.read), format::size_round(v.added));
                        t!("Version {}. New or changed files total {}. The archive grew by {}", v.number, new, added)
                    }
                    None => t!("{} before compression, {} in the archive", before, after) + &saved,
                };
                let name = name_of(&s.archive);
                if !name.is_empty() && name != name_of(&self.archive.replace(s.archive.clone())) {
                    text += ".\n";
                    text += &t!("That name was taken, so Furl saved the archive as {}", name);
                }
                // a list of what was skipped comes first, and a TAR archive has no checksums
                if self.proves && s.skipped.is_empty() {
                    let checked = furl_engine::format_of(&s.archive) != Some(furl_engine::Format::Tar);
                    text += ".\n";
                    text += if checked { t!("Tested, no problems found") } else { t!("Furl could read all the files") };
                }
                summary = text;
                if !self.small {
                    self.add_result_button(t!("Open archive"), "open", |view| {
                        let app = view.app();
                        app.draft.take();
                        app.one_task.set(false);
                        if view.is_of_session() {
                            return app.show_version(None); // no need to ask for the password again
                        }
                        app.open_archive(&view.archive.borrow().clone());
                    });
                }
                self.add_result_button(t!("Show in folder"), "show", Self::reveal);
                self.add_result_button(t!("Done"), "done", Self::leave);
            }
        }
        let more_behind = self.more_behind && matches!(self.kind, JobKind::Extract | JobKind::Test);
        let advice = [(more_behind, MORE_BEHIND), (s.disk_fails, DISK_FAILS), (s.memory_fails, MEMORY_FAILS)];
        let advice = advice.iter().filter(|x| x.0).map(|x| words::of_any(x.1));
        let summary = advice.fold(summary, |all, more| format!("{}.\n{more}", all.trim_end_matches('.')));
        let mut t = self.texts.borrow_mut();
        (t.headline, t.spoken, t.summary) = (headline, spoken, summary);
        if self.meters().is_some() {
            (t.stats, t.stats_told) = self.stats(s);
        }
        drop(t);
        let reason = |s: &Skipped| {
            if s.reason.detail.is_empty() { words::of_error(&s.reason) } else { words::of_any(&s.reason.detail) }
        };
        let left: Vec<_> = s.skipped.iter().filter(|x| !is_flaw(x)).map(|s| (name_of(&s.path), reason(s))).collect();
        if !left.is_empty() {
            self.skipped.set(left);
            self.skipped.show(true);
        } else if !older && !of_this_pc {
            self.close_soon();
        }
    }

    /// Whatever there is to know about a job that is done and neither its headline nor its summary says.
    fn stats(&self, s: &Stats) -> (Vec<(String, &'static str)>, String) {
        let creates = self.kind.creates();
        // of an archive with versions the summary only says what is new, and most of the files are not even read
        let next = s.version.as_ref().is_some_and(|v| v.number > 1);
        let [files, folders] = [(t!("file"), t!("files"), s.files), (t!("folder"), t!("folders"), s.folders)]
            .map(|(one, many, n)| (format::count(n.into()), if n == 1 { one } else { many }));
        let mut all = Vec::new();
        let mut add = |there: bool, stat: (String, &'static str)| all.extend(there.then_some(stat));
        add(creates, files);
        add(s.folders > 0, folders);
        add(self.kind == JobKind::Test || next, (format::size_round(s.bytes_in), t!("unpacked")));
        add(!creates || next, (format::size_round(s.bytes_packed), t!("archive")));
        add(!next && s.bytes_in > 0, (format::speed(s.bytes_in as f64 / s.seconds.max(1e-3)), t!("speed")));
        // two of them go without a name
        let named = |(value, what): &(String, &str)| {
            if [t!("speed"), t!("unpacked")].contains(what) { value.clone() } else { format!("{value} {what}") }
        };
        let mut told = all.iter().map(named).collect::<Vec<_>>().join(", ") + "\n";
        let usage = self.usage.get();
        if let Some((average, most)) = usage.in_all(s.seconds) {
            let [average, most] = [average, most].map(|share| format!("{:.0}%", share * 100.0));
            told += &t!("Average CPU usage {}, peak {}. ", average, most);
            all.extend([(average, t!("Average CPU")), (most, t!("Peak CPU"))]);
        }
        let memory = format::size_round(usage.most_memory);
        told += &t!("Peak RAM: {}", memory);
        all.push((memory, t!("Peak RAM")));
        (all, told)
    }

    // ---- closing by itself, when Explorer has started us for this one job

    fn close_soon(&self) {
        let app = self.app();
        let Some(seconds) = app.settings.borrow().close_after.filter(|_| app.one_task.get()) else { return };
        // even "at once" leaves time to see that it is done
        let seconds = f64::from(seconds).max(0.25);
        self.closing.snap(1.0);
        self.closing.go_with(0.0, self.now(), seconds, Ease::Linear);
        self.count_down(seconds);
    }
    fn count_down(&self, seconds: f64) {
        self.ui().after(
            seconds,
            self.id(),
            when(&self.me, |view: &Self| {
                // the mouse stops it at once; whoever goes around with the keyboard needs the window as well
                if !view.held.get() && !view.ui().focus_visible() {
                    view.leave();
                }
            }),
        );
    }
    /// Somebody is busy with it: it does not go away under their hands any more.
    fn hold(&self) {
        if self.finished() && !self.held.replace(true) && self.closing.target() < self.closing.at(self.now()) {
            self.ui().cancel_timers(self.id());
            self.closing.snap(0.0);
            self.repaint();
        }
    }

    /// Beside the small roll, when the job is done: the height of the summary, and of the numbers under it.
    fn words(&self, width: f32) -> (f32, f32) {
        let (ui, told) = (self.ui(), &self.texts.borrow().stats_told);
        let summary = ui.text().measure_in(&self.whole_summary(), Type::Row.wrapped(), width).h;
        let stats = ui.text().measure_in(told, Type::Caption.wrapped(), width).h;
        (summary, if told.is_empty() { 0.0 } else { 6.0 + stats })
    }
    /// In the small window: what was left out, or the details of an error.
    fn below(&self) -> Size {
        const MOST: usize = 6;
        const WIDER: f32 = 120.0;
        if self.running() {
            return Size::default();
        }
        if let Some(details) = &*self.details.borrow() {
            return size(0.0, details.measure(Self::SMALL.w - 40.0).h + 8.0);
        }
        match self.skipped.count().min(MOST) {
            0 => Size::default(),
            rows => size(WIDER, rows as f32 * 32.0 + 8.0 + 14.0),
        }
    }
    fn layout_small(&self) {
        let mut r = self.rect().inset_by(20.0, 0.0);
        r.cut_bottom(16.0, 0.0);
        let mut row = r.cut_bottom(32.0, 0.0);
        let mut p = Places::default();
        let mut more = r.cut_bottom(self.below().h, 0.0);
        more.cut_bottom(if more.h > 0.0 { 14.0 } else { 0.0 }, 0.0);
        if let Some(details) = &*self.details.borrow() {
            details.place(rect(more.x, more.y, more.w, details.measure(more.w).h));
        } else if more.h > 0.0 {
            p.skipped_card = more;
            self.skipped.place(more.inset_by(0.0, 4.0));
        }
        let mut upper = r;
        p.stage = upper.cut_left(SMALL_ROLL + 30.0, 14.0).middle(SMALL_ROLL + 30.0, SMALL_ROLL);
        if self.running() {
            let meters = if self.meters().is_some() { Self::SMALL_METERS } else { 0.0 };
            let mut words = upper.middle(upper.w, 84.0 + meters);
            p.subject = words.cut_top(24.0, 2.0);
            p.percent = words.cut_top(20.0, 4.0);
            p.file = words.cut_top(18.0, 8.0);
            p.bar = words.cut_top(6.0, 8.0);
            if let Some(meters) = self.meters() {
                Meter::place_both(meters, words.cut_top(Meter::HEIGHT, 0.0), 20.0);
            }
            for (button, gap) in [(&self.cancel, 8.0), (&self.pause, 8.0), (&self.background, 12.0)] {
                button.place(row.cut_right(button.measure(0.0).w.max(96.0), gap));
            }
            p.facts = row;
        } else {
            let (summary, stats) = self.words(upper.w);
            let mut words = upper.middle(upper.w, (24.0 + 4.0 + summary + stats).min(upper.h));
            p.subject = words.cut_top(24.0, 4.0);
            p.summary = words.cut_top(summary, 6.0);
            p.stats = words;
            for button in self.buttons.borrow().iter().rev() {
                button.place(row.cut_right(button.measure(0.0).w.max(96.0), 8.0));
            }
            p.facts = row;
        }
        self.places.set(p);
    }
    fn layout_large(&self) {
        let mut r = self.rect();
        let mut p = Places::default();
        // Everything under the roll has a fixed height; the roll takes what is left, up to its full size.
        const METERS: f32 = Meter::HEIGHT + 12.0;
        const BELOW: f32 = 10.0 + 66.0 + 24.0 + 14.0 + 56.0 + 14.0 + 40.0 + 12.0 + METERS + 22.0 + 14.0 + 32.0;
        let roll = (r.h - BELOW - 40.0).clamp(96.0, ROLL);
        r.cut_top((r.h - BELOW - roll).max(0.0) * 0.42, 0.0);
        p.stage = r.cut_top(roll, 10.0);
        let room = self.ui().text().room();
        let column = r.middle((COLUMN * room).min(r.w - 48.0), r.h);
        let mut col = column;
        p.percent = col.cut_top(66.0, 0.0);
        if self.running() {
            p.subject = col.cut_top(24.0, 14.0);
            p.graph = col.cut_top(56.0, 14.0);
            p.facts = col.cut_top(40.0, 12.0);
            let row = col.cut_top(Meter::HEIGHT, 12.0);
            if let Some(meters) = self.meters() {
                Meter::place_both(meters, row.middle(row.w - 40.0, row.h), 32.0);
            }
            p.file = col.cut_top(22.0, 14.0);
            let buttons = [&self.background, &self.pause, &self.cancel];
            let widths = buttons.map(|b| b.measure(0.0).w.max(104.0));
            let mut row = col.cut_top(32.0, 0.0).middle(widths.iter().sum::<f32>() + 2.0 * 8.0, 32.0);
            buttons.into_iter().zip(widths).for_each(|(b, w)| b.place(row.cut_left(w, 8.0)));
            return self.places.set(p);
        }
        p.percent.h = 42.0;
        col = column;
        col.cut_top(42.0, 0.0);
        let summary = self.ui().text().measure_in(&self.summary(), Type::Body.centre().wrapped(), col.w).h;
        p.summary = col.cut_top((summary + 4.0).max(24.0), 18.0);
        let stats = self.texts.borrow().stats.len() as f32;
        if stats > 0.0 {
            p.stats = col.cut_top(40.0, 22.0).middle((stats * STAT * room).min(r.w - 48.0), 40.0);
        }
        let buttons = self.buttons.borrow().clone();
        let widths: Vec<f32> = buttons.iter().map(|b| b.measure(0.0).w.max(104.0)).collect();
        let all = widths.iter().sum::<f32>() + 8.0 * (widths.len() - 1) as f32;
        let mut row = col.cut_top(32.0, 20.0).middle(all, 32.0);
        buttons.iter().zip(widths).for_each(|(b, w)| b.place(row.cut_left(w, 8.0)));
        if let Some(details) = &*self.details.borrow() {
            let w = col.w.min(460.0);
            let h = details.measure(w).h;
            details.place(col.cut_top(h, 0.0).middle(w, h));
        }
        let skipped = self.skipped.count();
        if skipped > 0 {
            let r = self.rect();
            let mut area = rect(r.x + 24.0, col.y, r.w - 48.0, r.bottom() - 20.0 - col.y);
            if area.w > 760.0 {
                area = area.middle(760.0, area.h);
            }
            let rows = (skipped as f32).min(((area.h - 44.0) / 32.0).floor().max(1.0));
            p.skipped_card = rect(area.x, area.y, area.w, 40.0 + rows * 32.0 + 6.0);
            let mut inner = p.skipped_card;
            p.skipped_title = inner.cut_top(40.0, 0.0).inset_by(14.0, 0.0);
            self.skipped.place(rect(inner.x, inner.y, inner.w, rows * 32.0));
        }
        self.places.set(p);
    }

    /// The end of the ribbon is pulled in with a little too much force, and comes back.
    fn tugs(&self) -> bool {
        !matches!(self.kind, JobKind::Extract | JobKind::Test)
    }
    /// 0 to 1, and for a moment a little more when the last of the ribbon is pulled in.
    fn progress(&self, c: &Canvas) -> f32 {
        let (rate, damping) = match self.state.get() {
            State::Finished if self.tugs() => (15.0, 0.68),
            State::Finished => (15.0, 1.0),
            _ => (9.0, 1.0),
        };
        self.wind(|roll| {
            if roll.step(c.now, rate, damping, 0.0004) {
                c.request_frame();
            }
        });
        (self.roll.get().value() as f32).max(0.0)
    }
    fn bands(&self, c: &Canvas) -> Vec<Band> {
        let mut bands = bands_of(c.theme, &self.stripes);
        if self.stripes.is_empty() {
            bands = vec![band(c.theme.roll_coral, 1.0)];
        }
        if self.state.get() == State::Failed {
            for b in &mut bands {
                b.color = b.color.mix(c[Tok::Text3], 0.72).over(c[Tok::Bg]).mix(c[Tok::Bg], 0.35);
            }
        }
        bands
    }
    fn paint_stage(&self, c: &Canvas, progress: f32) {
        let (stage, flat, bands) = (self.places.get().stage, c.follow(&self.flat), self.bands(c));
        let roll = if self.small {
            Roll::with(stage.h / 2.0, 4.0, 1.1, 0.19, 1.35)
        } else {
            Roll::with(stage.h / 2.0, 6.5, 1.1, 0.19, 1.35)
        };
        let ground = point(stage.centre().x, stage.bottom() - roll.thickness() / 2.0);
        if self.kind == JobKind::Test {
            // Nothing is wound or unwound; what has been read lights up along the ribbon.
            let mut lit = Vec::new();
            let mut at = 0f32;
            for b in &bands {
                let to = at + b.share;
                let cut = progress.clamp(at, to);
                if cut > at {
                    lit.push(band(b.color, cut - at));
                }
                if to > cut {
                    lit.push(band(b.color.mix(c[Tok::Surface3], 0.80), to - cut));
                }
                at = to;
            }
            return roll.draw(c, ground, roll.rest(), &lit, 1e6, 0.0);
        }
        // in the small window only as much ribbon as fits beside the words
        let (right, ripple) =
            if self.small { (stage.right(), 0.0) } else { (self.rect().right() + 20.0, RIPPLE * self.slack()) };
        let _clip = self.small.then(|| c.clip(stage.inset_by(-1.0, -4.0)));
        let span = (roll.rest() - roll.start()) * progress;
        if self.kind != JobKind::Extract {
            return roll.draw(c, ground, roll.start() + span, &bands, right, ripple);
        }
        if flat <= 0.0 {
            return roll.draw(c, ground, roll.rest() - span, &bands, right, ripple);
        }
        // All laid out: the last curl opens and the whole ribbon comes to rest in the middle, every stripe on show.
        let width = if self.small { stage.w - 8.0 } else { (self.rect().w - 96.0).min(620.0) };
        let level = stage.centre().y + if self.small { 0.0 } else { 14.0 };
        let rest = rect(ground.x - width / 2.0, level, width, 0.0);
        let swing = c.follow(&self.swing);
        let high = if self.small { 5.0 } else { 16.0 } * (1.0 - swing).powi(2);
        let wound = (roll.rest() - span).max(roll.start());
        roll.draw_unfurl(c, flat, wound, ground, rest, &bands, right, ripple, high, 11.0 * swing);
    }
    /// How loosely the ribbon hangs: the quicker the roll turns, the tighter it is pulled.
    fn slack(&self) -> f32 {
        1.6 - 1.2 * (self.roll.get().speed().abs() as f32 / 0.25).min(1.0)
    }

    fn paint_graph(&self, c: &Canvas) {
        let (g, mut peak) = (self.places.get().graph, self.peak.get());
        if peak.step(c.now, peak.target() * 0.002) {
            c.request_frame();
        }
        self.peak.set(peak);
        c.hline(g.x, g.right(), g.bottom() - 1.0, c[Tok::LineStrong]);
        let samples = self.samples.borrow();
        let (Some(first), Some(last)) = (samples.front(), samples.back().filter(|_| samples.len() > 1)) else { return };
        // Short jobs fill the whole width; after half a minute the graph starts to scroll.
        let (range, top) = ((last.at - first.at).clamp(0.3, GRAPH_SECONDS), peak.value().max(1.0));
        let ground = g.bottom() - 1.0;
        let points: Vec<Vector2> = samples
            .iter()
            .map(|s| {
                let x = 1.0 - (last.at - s.at) / range;
                vector(g.x + x as f32 * g.w, ground - (s.speed / top).min(1.0) as f32 * (g.h - 4.0))
            })
            .collect();
        let _clip = c.clip(rect(g.x, g.y - 2.0, g.w, g.h + 2.0));
        if let Ok(area) = curve(c, &points, ground, true) {
            c.path(&area, c[Tok::Accent].alpha(if c.theme.dark { 0.20 } else { 0.14 }));
        }
        if let Ok(line) = curve(c, &points, ground, false) {
            c.path_stroke(&line, c[Tok::Accent], 1.75, true, true);
        }
    }
    /// What it works on right now.
    fn file_line(&self, c: &Canvas, width: f32) -> String {
        let t = self.texts.borrow();
        match t.phase {
            _ if self.paused.get() => t!("Paused").into(),
            Phase::Scanning => t!("Looking at the files...").into(),
            Phase::Finishing => t!("Finishing...").into(),
            Phase::Testing if self.proves => t!("Testing the archive...").into(),
            _ => c.text_engine.fit_middle(&t.file, Type::Caption, width),
        }
    }

    fn paint_small(&self, c: &Canvas) {
        let progress = self.progress(c);
        self.paint_stage(c, progress);
        let p = self.places.get();
        if self.running() {
            let t = self.texts.borrow();
            let subject = format!("{} {}", self.verb, self.subject);
            let subject = c.text_engine.fit_middle(&subject, Type::BodyStrong, p.subject.w);
            c.text(p.subject, &subject, Type::BodyStrong, c[Tok::Text1]);
            let [speed, _, left, so_far] = &t.facts;
            let known: Vec<&str> =
                [&t.headline, so_far, speed].into_iter().map(|x| &x[..]).filter(|x| *x != "-").collect();
            c.text(p.percent, &known.join(", "), Type::Row.tabular(), c[Tok::Text1]);
            c.fill(p.bar, c[Tok::Text3].alpha(0.28), 3.0);
            if progress > 0.0 {
                c.fill(rect(p.bar.x, p.bar.y, (p.bar.w * progress).max(6.0), p.bar.h), c[Tok::Accent], 3.0);
            }
            if left != "-" {
                c.text(p.facts, &t!("{} left", left), Type::Caption.tabular(), c[Tok::Text2]);
            }
            drop(t);
            c.text(p.file, &self.file_line(c, p.file.w), Type::Caption, c[Tok::Text2]);
        } else {
            let shown = c.follow(&self.facts_out);
            let _fade = c.layer(shown, self.rect());
            let (icon, ink) = match self.state.get() {
                State::Finished if self.warns.get() => (Icon::Warning, Tok::Warn),
                State::Finished => (Icon::Success, Tok::Good),
                _ => (Icon::Error, Tok::Bad),
            };
            let mut line = p.subject;
            c.icon(line.cut_left(18.0, 8.0), icon, c[ink]);
            c.text(line, &self.headline(), Type::BodyStrong.tabular(), c[Tok::Text1]);
            c.text_top(p.summary, &self.whole_summary(), Type::Row.wrapped().tabular(), c[Tok::Text1]);
            c.text_top(p.stats, &self.texts.borrow().stats_told, Type::Caption.wrapped().tabular(), c[Tok::Text2]);
            if p.skipped_card.h > 0.0 {
                c.fill(p.skipped_card, c[Tok::Surface1], 10.0);
                c.stroke(p.skipped_card, c[Tok::Line], 10.0);
            }
            let closing = c.follow(&self.closing);
            if closing > 0.0 {
                let r = self.rect();
                c.fill_exact(rect(r.x, r.bottom() - 3.0, r.w * closing, 3.0), c[Tok::Accent], 0.0);
            }
        }
        self.paint_children(c);
    }
    /// How it went, for everybody who does not see it.
    pub fn outcome(&self) -> String {
        format!("{}. {}", self.texts.borrow().spoken, self.whole_summary())
    }
    fn whole_summary(&self) -> String {
        match self.skipped.count() {
            0 => self.summary(),
            _ => format!("{}. {}.", self.summary().trim_end_matches('.'), self.about_skipped()),
        }
    }
    /// How many files the list has, and what that means.
    fn about_skipped(&self) -> String {
        skipped_text(self.kind, self.skipped.count() as u64 - self.not_tested.get(), self.lacks.get())
    }
    fn paint_large(&self, c: &Canvas) {
        let progress = self.progress(c);
        self.paint_stage(c, progress);
        let p = self.places.get();
        if self.running() {
            let t = self.texts.borrow();
            c.text(p.percent, &t.headline, Type::Huge.centre().tabular(), c[Tok::Text1]);
            c.text(p.subject, &format!("{} {}", self.verb, self.subject), Type::Body.centre(), c[Tok::Text2]);
            self.paint_graph(c);
            let amount = match self.kind {
                JobKind::Test => t!("checked"),
                JobKind::Extract => t!("unpacked"),
                _ => t!("packed"),
            };
            numbers(c, p.facts, t.facts.iter().zip([t!("speed"), t!("elapsed"), t!("left"), amount]));
            drop(t);
            c.text(p.file, &self.file_line(c, p.file.w), Type::Caption.centre(), c[Tok::Text2]);
            return self.paint_children(c);
        }
        let _fade = c.layer(c.follow(&self.facts_out), self.rect());
        c.text(p.percent, &self.headline(), Type::Title.centre().tabular(), c[Tok::Text1]);
        c.text(p.summary, &self.summary(), Type::Body.centre().wrapped().tabular(), c[Tok::Text2]);
        numbers(c, p.stats, self.texts.borrow().stats.iter().map(|(number, what)| (number, *what)));
        let skipped = self.skipped.count() as u64;
        if skipped > 0 {
            let card = p.skipped_card;
            c.fill(card, c[Tok::Surface1], 10.0);
            c.stroke(card, c[Tok::Line], 10.0);
            let mut line = p.skipped_title;
            c.icon(line.cut_left(16.0, 10.0), Icon::Warning, c[Tok::Warn]);
            c.text(line, &self.about_skipped(), Type::RowStrong, c[Tok::Text1]);
            c.hline(card.x + 1.0, card.right() - 1.0, card.y + 39.0, c[Tok::Line]);
        }
        let closing = c.follow(&self.closing);
        if closing > 0.0 {
            let r = self.rect();
            c.fill_exact(rect(r.x, r.bottom() - 3.0, r.w * closing, 3.0), c[Tok::Accent], 0.0);
        }
        self.paint_children(c);
    }
}
/// Catmull-Rom through the points: the slope at each follows its neighbours. As an area, down to the ground.
fn curve(c: &Canvas, points: &[Vector2], ground: f32, area: bool) -> windows::core::Result<ID2D1PathGeometry1> {
    let n = points.len();
    unsafe {
        let shape = c.gfx.factory().CreatePathGeometry()?;
        let sink = shape.Open()?;
        if area {
            sink.BeginFigure(vector(points[0].x, ground), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(points[0]);
        } else {
            sink.BeginFigure(points[0], D2D1_FIGURE_BEGIN_HOLLOW);
        }
        for i in 0..n - 1 {
            let (before, from) = (points[i.saturating_sub(1)], points[i]);
            let (to, after) = (points[i + 1], points[(i + 2).min(n - 1)]);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: vector(from.x + (to.x - before.x) / 6.0, ground.min(from.y + (to.y - before.y) / 6.0)),
                point2: vector(to.x - (after.x - from.x) / 6.0, ground.min(to.y - (after.y - from.y) / 6.0)),
                point3: to,
            });
        }
        if area {
            sink.AddLine(vector(points[n - 1].x, ground));
        }
        sink.EndFigure(if area { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
        sink.Close()?;
        Ok(shape)
    }
}
impl View for JobView {
    fn title(&self) -> String {
        match self.kind {
            JobKind::Extract if self.app.upgrade().is_some_and(|app| app.unpacks_itself()) => self.subject.clone(),
            JobKind::Extract => "Furl".into(),
            _ => name_of(&self.archive.borrow()),
        }
    }
    /// To show what was left out, the details of an error, or a summary with a very long name in it.
    fn wants_more(&self) -> Size {
        if !self.small || self.running() {
            return Size::default();
        }
        let below = self.below();
        let (summary, stats) = self.words(Self::SMALL.w + below.w - 40.0 - (SMALL_ROLL + 30.0) - 14.0);
        // of the height the buttons take 48, and they need a gap above them
        let there = Self::SMALL.h + if self.meters().is_some() { Self::SMALL_METERS } else { 0.0 } - 48.0 - 8.0;
        size(below.w, below.h + (24.0 + 4.0 + summary + stats - there).max(0.0))
    }
    fn has_back(&self) -> bool {
        self.finished()
    }
    fn back(&self) {
        if !self.running() {
            self.leave();
        } else if self.seconds.get() > 5.0 && !self.cancelling.get() {
            // A stray Escape should not cost minutes of work.
            self.app().ask_to_stop();
        } else {
            self.cancel();
        }
    }
}
/// Each over what it is, in columns of the same width.
fn numbers<'a>(c: &Canvas, mut row: Rect, all: impl ExactSizeIterator<Item = (&'a String, &'a str)>) {
    let w = row.w / all.len() as f32;
    for (number, what) in all {
        let mut cell = row.cut_left(w, 0.0);
        c.text(cell.cut_top(21.0, 0.0), number, Type::BodyStrong.centre().tabular(), c[Tok::Text1]);
        c.text(cell, what, Type::Caption.centre(), c[Tok::Text2]);
    }
}
impl Widget for JobView {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        if self.small { self.layout_small() } else { self.layout_large() }
    }
    fn paint(&self, c: &Canvas) {
        if self.small { self.paint_small(c) } else { self.paint_large(c) }
    }
    /// So that it knows when the pointer is over it.
    fn takes_mouse(&self) -> bool {
        self.app.upgrade().is_some_and(|app| app.one_task.get())
    }
    fn mouse_move(&self, e: &MouseEvent) {
        // Windows also tells about a pointer that only lies where the window has come up.
        let last = self.last_mouse.get().filter(|_| self.finished());
        match last {
            Some(last) if (e.at.x - last.x).hypot(e.at.y - last.y) > 4.0 => self.hold(),
            Some(_) => {}
            None => self.last_mouse.set(Some(e.at)),
        }
    }
    fn role(&self) -> Role {
        Role::Progress
    }
    fn label(&self) -> String {
        let t = self.texts.borrow();
        match t.stats_told.as_str() {
            _ if self.running() => format!("{} {}", t.spoken, self.subject),
            "" => self.outcome(),
            stats => format!("{}\n{stats}", self.outcome()),
        }
    }
    fn value(&self) -> String {
        match () {
            () if self.paused.get() => t!("{}, paused", self.headline()),
            () if self.in_background.get() => t!("{}, in the background", self.headline()),
            () => self.headline(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_were_there_already() {
        for (files, unchanged, said) in [
            (5, 0, ""),
            (1, 1, "It was there already"),
            (5, 5, "All of them were there already"),
            (5, 1, "1 of them was there already"),
            (1284, 1280, "1,280 of them were there already"),
        ] {
            assert_eq!(there_already(&Stats { files, unchanged, ..Default::default() }), said);
        }
    }
}
