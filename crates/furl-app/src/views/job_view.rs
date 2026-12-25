//! A running job, and in the same place its result. The roll is the progress bar.
//!
//! Jobs from the right-click menu have a small window of their own, in which there is only the most important. It shows the
//! result for a moment and closes.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use furl_engine::{Errc, Phase, Progress, Result, Skipped, Stats};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::ID2D1PathGeometry1;
use windows_numerics::Vector2;

use super::View;
use super::dialogs::{Details, error_details};
use crate::base::format;
use crate::base::geom::*;
use crate::core::app::App;
use crate::core::job::{JobKind, JobPlan};
use crate::core::scan::name_of;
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
const ROLL: f32 = 220.0;
const SMALL_ROLL: f32 = 76.0;
const RIPPLE: f32 = 3.2;
const GRAPH_SECONDS: f64 = 30.0;

// ---- skipped files

struct SkippedList {
    base: Base,
    list: ListState,
    /// Names and reasons.
    rows: RefCell<Vec<(String, String)>>,
    /// Width of the widest name, so the reasons line up.
    names: Cell<f32>,
}
impl SkippedList {
    fn new() -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            list: ListState::new(32.0, false, false),
            rows: RefCell::default(),
            names: Cell::default(),
        });
        let me: Weak<dyn List> = Rc::downgrade(&list) as _;
        list.set_up(me);
        list
    }
    fn set(&self, skipped: &[Skipped]) {
        let reason =
            |s: &Skipped| if s.reason.detail.is_empty() { s.reason.to_string() } else { s.reason.detail.clone() };
        *self.rows.borrow_mut() = skipped.iter().map(|s| (name_of(&s.path), reason(s))).collect();
        // Measuring a few hundred is plenty; longer names are cut in the middle anyway.
        let ui = self.ui();
        let rows = self.rows.borrow();
        let widest = rows.iter().take(300).fold(0f32, |w, row| w.max(ui.text().measure(&row.0, Type::Row).w));
        self.names.set(widest);
        drop(rows);
        self.rows_changed(false);
    }
}
impl List for SkippedList {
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
        let left = line.cut_left((line.w * 0.36).min(self.names.get() + 4.0), 20.0);
        c.text(left, &c.text_engine.fit_middle(name, Type::Row, left.w), Type::Row, c[Tok::Text1]);
        c.text(line, reason, Type::Row, c[Tok::Text2]);
    }
    fn row_label(&self, row: usize) -> String {
        let (name, reason) = &self.rows.borrow()[row];
        format!("{name}. {reason}")
    }
}
impl Widget for SkippedList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn label(&self) -> String {
        "Skipped files".into()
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
    /// Of the archive that is tested.
    checksums: bool,
    subject: String,
    verb: &'static str,
    archive: RefCell<PathBuf>,
    destination: PathBuf,
    /// What "Show in folder" shows.
    result: PathBuf,
    stripes: Vec<Stripe>,
    state: Cell<State>,
    texts: RefCell<Texts>,

    /// How long it has been going on.
    seconds: Cell<f64>,
    speed: Cell<f64>,
    last_seconds: Cell<f64>,
    last_bytes: Cell<u64>,
    samples: RefCell<VecDeque<Sample>>,
    roll: Cell<Glide>,
    peak: Cell<Glide>,
    // the last stretch, after the engine is done
    finish: Cell<Fade>,
    facts_out: Cell<Fade>,
    flat: Cell<Fade>,
    finish_from: Cell<f32>,
    cancelling: Cell<bool>,
    /// Until the window closes, from 1 to 0.
    closing: Cell<Fade>,
    /// Somebody wants to read on or to press a button.
    held: Cell<bool>,
    last_mouse: Cell<Option<Point>>,

    cancel: Rc<Button>,
    buttons: RefCell<Vec<Rc<Button>>>,
    skipped: Rc<SkippedList>,
    details: RefCell<Option<Rc<Details>>>,
    places: Cell<Places>,
}
impl JobView {
    /// What the small window has below its title bar.
    pub const SMALL: Size = size(460.0, 168.0);
    pub fn new(app: &Weak<App>, plan: &JobPlan, small: bool) -> Rc<Self> {
        let w = &plan.work;
        let (verb, spoken) = match w.kind {
            JobKind::Create | JobKind::Snapshot => ("Furling", "Creating"),
            JobKind::Extract => ("Unfurling", "Extracting"),
            JobKind::Test => ("Testing", "Testing"),
            JobKind::Add => ("Adding to", "Adding to"),
            JobKind::Remove | JobKind::Forget => ("Deleting from", "Deleting from"),
        };
        let view = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            small,
            kind: w.kind,
            checksums: w.source.as_ref().is_none_or(|s| s.info().has_checksums),
            subject: plan.subject.clone(),
            verb,
            archive: RefCell::new(w.archive.clone()),
            destination: w.destination.clone(),
            result: plan.result.clone().unwrap_or_else(|| w.destination.clone()),
            stripes: plan.stripes.clone(),
            state: Cell::new(State::Running),
            texts: RefCell::new(Texts {
                headline: "0%".into(),
                spoken: spoken.into(),
                facts: ["-", "0:00", "-", "-"].map(String::from),
                ..Default::default()
            }),
            seconds: Cell::default(),
            speed: Cell::default(),
            last_seconds: Cell::default(),
            last_bytes: Cell::default(),
            samples: RefCell::default(),
            roll: Cell::new(Glide::new(7.0)),
            peak: Cell::new(Glide::new(6.0)),
            finish: Cell::default(),
            facts_out: Cell::default(),
            flat: Cell::default(),
            finish_from: Cell::default(),
            cancelling: Cell::default(),
            closing: Cell::default(),
            held: Cell::default(),
            last_mouse: Cell::default(),
            cancel: Button::plain("Cancel"),
            buttons: RefCell::default(),
            skipped: SkippedList::new(),
            details: RefCell::default(),
            places: Cell::default(),
        });
        view.add(view.cancel.clone()).set_tag("cancel");
        view.cancel.on_click(when(&view.me, Self::cancel));
        view.add(view.skipped.clone()).show(false);
        view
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
    pub fn headline(&self) -> String {
        self.texts.borrow().headline.clone()
    }
    pub fn summary(&self) -> String {
        self.texts.borrow().summary.clone()
    }

    pub fn cancel(&self) {
        if self.running() && !self.cancelling.replace(true) {
            self.cancel.set_text("Cancelling...");
            self.cancel.enable(false);
            self.app().cancel_job();
        }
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
        let share = if p.bytes_total != 0 { p.bytes_done as f64 / p.bytes_total as f64 } else { 0.0 };
        self.glide(&self.roll, |roll| roll.to(share.clamp(0.0, 1.0)));
        self.seconds.set(p.seconds);
        let headline = format!("{}%", (share * 100.0) as u32);
        if self.texts.borrow().headline != headline {
            // for the taskbar and Alt+Tab
            self.app().host().set_title(&format!("{headline} {} - Furl", self.subject));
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
        let average = if p.seconds > 0.4 { p.bytes_done as f64 / p.seconds } else { 0.0 };
        let left = p.bytes_total.saturating_sub(p.bytes_done) as f64 / average;
        let (done, total, packed) =
            (format::size_round(p.bytes_done), format::size_round(p.bytes_total), format::size_round(p.bytes_packed));
        let mut t = self.texts.borrow_mut();
        t.headline = headline;
        t.facts = [
            if self.speed.get() > 0.0 { format::speed(self.speed.get()) } else { "-".into() },
            format::clock(p.seconds),
            if average > 0.0 && p.bytes_total != 0 { format::clock(left.ceil()) } else { "-".into() },
            match self.kind {
                _ if self.small => format!("{done} of {total}"),
                JobKind::Test => format!("{done} of {total}"),
                JobKind::Extract => format!("{packed} to {done}"),
                _ => format!("{done} to {packed}"),
            },
        ];
        t.phase = p.phase;
        t.file.clone_from(&p.current);
        drop(t);
        self.repaint();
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
        let at = self.roll.get().value();
        self.finish_from.set(at as f32);
        self.cancel.show(false);
        self.facts_out.go(1.0, self.now(), HOVER);
        match result {
            Err(e) => {
                self.state.set(State::Failed);
                self.glide(&self.roll, |roll| roll.snap(at));
                self.fail(e);
            }
            Ok(stats) => {
                self.state.set(State::Finished);
                // Let the roll finish its last stretch while the result is already there to read.
                self.finish.snap(0.0);
                self.finish.go(1.0, self.now(), 0.4);
                if self.kind == JobKind::Extract {
                    self.flat.snap(0.0);
                    self.flat.go_with(1.0, self.now(), 0.55, Ease::InOut);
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
        let headline = match self.kind {
            JobKind::Create => "The archive was not created",
            JobKind::Snapshot if !self.archive.borrow().exists() => "The archive was not created",
            JobKind::Extract => "Not everything was extracted",
            JobKind::Test if e.code == Errc::Corrupt => "This archive is damaged",
            JobKind::Test => "This archive could not be tested",
            _ => "The archive was not changed",
        };
        let mut summary = e.to_string();
        let back = match self.kind {
            _ if self.small => "Close",
            JobKind::Create | JobKind::Snapshot => "Change and try again",
            _ => "Back",
        };
        if self.kind == JobKind::Extract && e.code == Errc::Corrupt {
            // The engine has written all that it could read before it gave up on the rest.
            summary += &format!("\nWhat could be read is in {}, but something may be missing.", self.folder());
            self.add_result_button("Show in folder", "show", Self::reveal);
        }
        if self.app().unpacks_itself() {
            // another folder may do
            self.add_result_button("Back", "back", |view| view.app().show_unfurl());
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
        match self.kind {
            JobKind::Test => {
                // Without checksums a file with wrong bytes in it reads as well as any other. Do not promise more.
                headline = if self.checksums { "No problems found" } else { "Everything could be read" }.to_string();
                spoken = headline.clone();
                let did = if self.checksums { "checked" } else { "read" };
                let note = "This archive has no checksums, so damage inside a file would not show.";
                let note = if self.checksums { String::new() } else { format!(".\n{note}") };
                summary = format!("{files} {did} in {time}{note}");
                self.add_result_button("Done", "done", Self::leave);
            }
            JobKind::Extract => {
                headline = format!("Unfurled in {time}");
                spoken = format!("Done in {time}");
                let bytes = format::size_round(s.bytes_in);
                summary = format!("{files}, {bytes}, extracted to {}", self.folder());
                self.add_result_button("Show in folder", "show", Self::reveal);
                self.add_result_button("Done", "done", Self::leave);
            }
            _ => {
                headline = format!("Furled in {time}");
                let next = s.version.as_ref().filter(|v| v.number > 1);
                spoken = match next {
                    Some(v) => format!("Version {} created in {time}", v.number),
                    None => format!("Archive created in {time}"),
                };
                let (before, after) = (format::size_round(s.bytes_in), format::size_round(s.bytes_packed));
                let saved = format::saved_text(s.bytes_in, s.bytes_packed);
                let saved = if saved.is_empty() { saved } else { format!(", {saved}") };
                let mut text = match next {
                    Some(v) if v.read == 0 => format!("Version {}. Nothing in the files has changed", v.number),
                    Some(v) => {
                        let (new, added) = (format::size_round(v.read), format::size_round(v.added));
                        format!("Version {}. {new} were new or had changed and take up {added}", v.number)
                    }
                    None => format!("{before} became {after}{saved}"),
                };
                let name = name_of(&s.archive);
                if !name.is_empty() && name != name_of(&self.archive.replace(s.archive.clone())) {
                    text += &format!(".\nSomething with that name came first, so it is called {name}");
                }
                summary = text;
                if !self.small {
                    self.add_result_button("Open archive", "open", |view| {
                        let app = view.app();
                        app.draft.take();
                        app.one_task.set(false);
                        if view.is_of_session() {
                            return app.show_version(None); // no need to ask for the password again
                        }
                        app.open_archive(&view.archive.borrow().clone());
                    });
                }
                self.add_result_button("Show in folder", "show", Self::reveal);
                self.add_result_button("Done", "done", Self::leave);
            }
        }
        let mut t = self.texts.borrow_mut();
        (t.headline, t.spoken, t.summary) = (headline, spoken, summary);
        drop(t);
        if !s.skipped.is_empty() {
            self.skipped.set(&s.skipped);
            self.skipped.show(true);
        } else {
            self.close_soon();
        }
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

    fn layout_small(&self) {
        let mut r = self.rect().inset_by(20.0, 0.0);
        r.cut_bottom(16.0, 0.0);
        let mut row = r.cut_bottom(32.0, 0.0);
        let mut p = Places::default();
        let mut more = r.cut_bottom(self.wants_more().h, 0.0);
        more.cut_bottom(if more.h > 0.0 { 14.0 } else { 0.0 }, 0.0);
        if let Some(details) = &*self.details.borrow() {
            details.place(rect(more.x, more.y, more.w, details.measure(more.w).h));
        } else if more.h > 0.0 {
            p.skipped_card = more;
            self.skipped.place(more.inset_by(0.0, 4.0));
        }
        let mut upper = r;
        p.stage = upper.cut_left(SMALL_ROLL + 30.0, 14.0).middle(SMALL_ROLL + 30.0, SMALL_ROLL);
        let running = self.running();
        let mut words = upper.middle(upper.w, 84.0);
        if running {
            p.subject = words.cut_top(24.0, 2.0);
            p.percent = words.cut_top(20.0, 4.0);
            p.file = words.cut_top(18.0, 8.0);
            p.bar = words.cut_top(6.0, 0.0);
            self.cancel.place(row.cut_right(self.cancel.measure(0.0).w.max(96.0), 12.0));
            p.facts = row;
        } else {
            p.subject = words.cut_top(24.0, 4.0);
            p.summary = words;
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
        const BELOW: f32 = 10.0 + 66.0 + 24.0 + 14.0 + 56.0 + 14.0 + 40.0 + 10.0 + 22.0 + 14.0 + 32.0;
        let roll = (r.h - BELOW - 40.0).clamp(96.0, ROLL);
        r.cut_top((r.h - BELOW - roll).max(0.0) * 0.42, 0.0);
        p.stage = r.cut_top(roll, 10.0);
        let column = r.middle(COLUMN.min(r.w - 48.0), r.h);
        let mut col = column;
        p.percent = col.cut_top(66.0, 0.0);
        if self.running() {
            p.subject = col.cut_top(24.0, 14.0);
            p.graph = col.cut_top(56.0, 14.0);
            p.facts = col.cut_top(40.0, 10.0);
            p.file = col.cut_top(22.0, 14.0);
            let w = self.cancel.measure(0.0).w.max(104.0);
            self.cancel.place(col.cut_top(32.0, 0.0).middle(w, 32.0));
            return self.places.set(p);
        }
        p.percent.h = 42.0;
        col = column;
        col.cut_top(42.0, 0.0);
        let summary = self.ui().text().measure_in(&self.summary(), Type::Body.centre().wrapped(), col.w).h;
        p.summary = col.cut_top((summary + 4.0).max(24.0), 18.0);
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

    /// 0 to 1
    fn progress(&self, c: &Canvas) -> f32 {
        if self.running() {
            let mut roll = self.roll.get();
            if roll.step(c.now, 0.0004) {
                c.request_frame();
            }
            self.roll.set(roll);
        }
        if self.state.get() == State::Finished {
            let from = self.finish_from.get();
            return from + (1.0 - from) * c.follow(&self.finish);
        }
        self.roll.get().value() as f32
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
        let (right, ripple) = if self.small { (stage.right(), 0.0) } else { (self.rect().right() + 20.0, RIPPLE) };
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
        roll.draw_unfurl(c, flat, ground, rest, &bands, right, ripple);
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
            Phase::Scanning => "Looking at the files...".into(),
            Phase::Finishing => "Finishing...".into(),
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
            let done = if t.facts[3] == "-" { t.headline.clone() } else { format!("{}, {}", t.headline, t.facts[3]) };
            c.text(p.percent, &done, Type::Row.tabular(), c[Tok::Text1]);
            c.fill(p.bar, c[Tok::Text3].alpha(0.28), 3.0);
            if progress > 0.0 {
                c.fill(rect(p.bar.x, p.bar.y, (p.bar.w * progress).max(6.0), p.bar.h), c[Tok::Accent], 3.0);
            }
            let left = if t.facts[2] == "-" { String::new() } else { format!("{} left, {}", t.facts[2], t.facts[0]) };
            c.text(p.facts, &left, Type::Caption.tabular(), c[Tok::Text2]);
            drop(t);
            c.text(p.file, &self.file_line(c, p.file.w), Type::Caption, c[Tok::Text2]);
        } else {
            let shown = c.follow(&self.facts_out);
            let _fade = c.layer(shown, self.rect());
            let (icon, ink) =
                if self.state.get() == State::Finished { (Icon::Success, Tok::Good) } else { (Icon::Error, Tok::Bad) };
            let mut line = p.subject;
            c.icon(line.cut_left(18.0, 8.0), icon, c[ink]);
            c.text(line, &self.headline(), Type::BodyStrong.tabular(), c[Tok::Text1]);
            c.text_top(p.summary, &self.whole_summary(), Type::Row.wrapped().tabular(), c[Tok::Text2]);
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
    fn whole_summary(&self) -> String {
        match self.skipped.count() as u64 {
            0 => self.summary(),
            n => format!("{}. {} skipped.", self.summary(), format::plural(n, "file was", "files were")),
        }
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
            let mut row = p.facts;
            let w = row.w / 4.0;
            let amount = match self.kind {
                JobKind::Test => "checked",
                JobKind::Extract => "unpacked",
                _ => "packed",
            };
            for (fact, label) in t.facts.iter().zip(["speed", "elapsed", "left", amount]) {
                let mut cell = row.cut_left(w, 0.0);
                c.text(cell.cut_top(21.0, 0.0), fact, Type::BodyStrong.centre().tabular(), c[Tok::Text1]);
                c.text(cell, label, Type::Caption.centre(), c[Tok::Text2]);
            }
            drop(t);
            c.text(p.file, &self.file_line(c, p.file.w), Type::Caption.centre(), c[Tok::Text2]);
            return self.paint_children(c);
        }
        let _fade = c.layer(c.follow(&self.facts_out), self.rect());
        c.text(p.percent, &self.headline(), Type::Title.centre().tabular(), c[Tok::Text1]);
        c.text(p.summary, &self.summary(), Type::Body.centre().wrapped().tabular(), c[Tok::Text2]);
        let skipped = self.skipped.count() as u64;
        if skipped > 0 {
            let card = p.skipped_card;
            c.fill(card, c[Tok::Surface1], 10.0);
            c.stroke(card, c[Tok::Line], 10.0);
            let mut line = p.skipped_title;
            c.icon(line.cut_left(16.0, 10.0), Icon::Warning, c[Tok::Warn]);
            let title = format!("{} skipped", format::plural(skipped, "file was", "files were"));
            c.text(line, &title, Type::RowStrong, c[Tok::Text1]);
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
    /// To show what was left out, or the details of an error.
    fn wants_more(&self) -> Size {
        const MOST: usize = 6;
        const WIDER: f32 = 120.0;
        if !self.small || self.running() {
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
        let spoken = self.texts.borrow().spoken.clone();
        if self.running() {
            format!("{spoken} {}", self.subject)
        } else {
            format!("{spoken}. {}", self.whole_summary())
        }
    }
    fn value(&self) -> String {
        self.headline()
    }
}
