//! The first page: all backups of this PC, and how they are.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use furl_app::base::geom::*;
use furl_app::base::words;
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::dialog::Dialog;
use furl_app::ui::file_list::FileList;
use furl_app::ui::list::List;
use furl_app::ui::menu::{MenuItem, open_menu, open_menu_under};
use furl_app::ui::scroll::ScrollView;
use furl_app::ui::widget::*;

use super::app::{App, Page, Place};
use super::parts::{Stack, Words, draw_panel, rights_button};
use super::say::{self, Status};
use crate::model::{Backup, Command, State, View};
use crate::profile::{Profile, Target, What};
use crate::service::RESTART;

// ---- one backup

/// What stands on a card, as long as it is the same.
#[derive(Clone, PartialEq)]
struct Shown {
    name: String,
    what: String,
    what_is_words: bool,
    to: String,
    status: Status,
    icon: Icon,
    unread: u32,
    unfollowed: u32,
    /// What would make later backups quicker.
    hint: String,
    /// Whether it's still good, as far as anybody knows.
    tested: String,
    /// What the button says that leads to the damage, if there is any.
    damaged: String,
}
#[derive(Clone, Copy, Default)]
struct Places {
    high: f32,
    icon: Rect,
    name: Rect,
    what: Rect,
    /// Below `what`, if both have no room in one line.
    to: Option<Rect>,
    head: Rect,
    line: Rect,
    /// The line has all of the width, as it is too long for the right end.
    is_below: bool,
    /// The links that nobody followed, in a line of their own.
    links: Rect,
    hint: Rect,
    damaged: Rect,
    tested: Rect,
    track: Rect,
    /// Below that, in as many lines as it takes.
    facts: Rect,
}
/// What the large button does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Main {
    BackUp,
    Stop,
    Resume,
}
pub struct Card {
    me: Weak<Card>,
    base: Base,
    app: Weak<App>,
    backup: RefCell<Backup>,
    shown: RefCell<Shown>,
    pub main: Rc<Button>,
    pub open: Rc<Button>,
    pub more: Rc<Button>,
    pub skipped: Rc<Button>,
    pub links: Rc<Button>,
    pub damaged: Rc<Button>,
    places: Cell<Places>,
}
impl Card {
    fn new(app: &Weak<App>, backup: &Backup, view: &View) -> Rc<Self> {
        let card = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            backup: RefCell::new(backup.clone()),
            shown: RefCell::new(Self::words_for(backup, view)),
            main: Button::plain(""),
            open: Button::plain(t!("Open")),
            more: Button::new("", Icon::More, Look::Plain),
            skipped: Button::new("", Icon::Warning, Look::Ghost),
            links: Button::new("", Icon::None, Look::Ghost),
            damaged: Button::new("", Icon::Warning, Look::Ghost),
            places: Cell::default(),
        });
        let me = &card.me;
        for (button, tag) in [
            (&card.skipped, "skipped"),
            (&card.main, "main"),
            (&card.open, "open"),
            (&card.more, "more"),
            (&card.links, "links"),
            (&card.damaged, "damaged"),
        ] {
            card.add(button.clone()).set_tag(tag);
        }
        card.skipped.on_click(when(me, Self::show_skipped));
        card.skipped.set_quiet(true);
        card.links.on_click(when(me, Self::show_links));
        card.links.set_quiet(true);
        card.damaged.on_click(when(me, Self::show_damage));
        card.damaged.set_quiet(true);
        card.main.on_click(when(me, Self::do_main));
        card.open.on_click(when(me, Self::open_archive));
        card.more.on_click(when(me, Self::open_menu));
        card.more.set_tooltip(t!("More"));
        card.set(backup, view);
        card
    }
    fn id(&self) -> u32 {
        self.backup.borrow().profile.id
    }
    fn words_for(b: &Backup, view: &View) -> Shown {
        Shown {
            name: b.profile.name.clone(),
            what: say::what(&b.profile.what, &view.drives),
            what_is_words: matches!(b.profile.what, What::Drives(_)),
            to: say::target(&b.profile.target),
            status: say::status(b),
            icon: say::icon(&b.profile.what, &b.profile.target),
            unread: if matches!(b.state, State::Good) { b.unread } else { 0 },
            unfollowed: if matches!(b.state, State::Good) { b.unfollowed } else { 0 },
            hint: match b.state {
                State::Good if b.wants_restart => furl_app::base::words::of(RESTART).into(),
                _ => String::new(),
            },
            // while a backup is going on that says enough
            tested: match &b.test {
                Some(x) if !matches!(b.state, State::Running(_)) => say::is_good(x),
                _ => String::new(),
            },
            damaged: match b.test.as_ref().and_then(|x| x.flaw.as_ref()) {
                Some(x) if !matches!(b.state, State::Running(_)) => say::more_about(x),
                _ => String::new(),
            },
        }
    }
    fn what_main_does(&self) -> Main {
        match self.backup.borrow().state {
            State::Running(_) | State::Waiting => Main::Stop,
            State::Paused => Main::Resume,
            _ => Main::BackUp,
        }
    }
    fn set(&self, backup: &Backup, view: &View) {
        let was_running = matches!(self.backup.borrow().state, State::Running(_));
        *self.backup.borrow_mut() = backup.clone();
        let (main, may_change) = (self.what_main_does(), view.may_change);
        let is_touched = self.app.upgrade().is_some_and(|app| app.is_touched(self.id()));
        self.main.set_text(match main {
            Main::BackUp => t!("Back up now"),
            Main::Stop => t!("Stop"),
            Main::Resume => t!("Resume"),
        });
        // starting is for everybody
        let (is_allowed, why) = match main {
            Main::BackUp => (true, ""),
            Main::Stop => {
                (backup.may_stop, t!("Only administrators and the person who set up this backup can stop it."))
            }
            Main::Resume => (may_change, furl_app::base::words::of(say::ONLY_ADMINISTRATORS)),
        };
        self.main.enable(is_allowed && !is_touched);
        self.main.set_tooltip(if is_allowed { "" } else { why });
        let can_open = backup.archive.is_some() || backup.is_on_server;
        self.open.enable(can_open);
        self.open.set_tooltip(match can_open {
            true => t!("Look inside and restore files"),
            false if backup.last_good.is_none() => t!("There is no backup to open yet"),
            false => t!("The backup can't be reached right now"),
        });
        let words = Self::words_for(backup, view);
        self.more.set_label(t!("More for {}", words.name));
        self.skipped.show(words.unread > 0);
        self.skipped.set_text(say::skipped(words.unread));
        self.links.show(words.unfollowed > 0);
        self.links.set_text(say::unfollowed(words.unfollowed));
        self.damaged.show(!words.damaged.is_empty());
        self.damaged.set_text(&words.damaged);
        let before = self.shown.replace(words);
        if *self.shown.borrow() != before {
            self.relayout();
            if was_running
                && !matches!(backup.state, State::Running(_))
                && let Some(ui) = self.try_ui()
            {
                ui.announce(&self.label());
            }
        }
    }

    fn with_app(&self, f: impl FnOnce(&App)) {
        if let Some(app) = self.app.upgrade() {
            f(&app);
        }
    }
    fn do_main(&self) {
        let id = self.id();
        self.with_app(|app| match self.what_main_does() {
            Main::BackUp => app.tell_service(id, Command::BackUpNow { id }, t!("The backup didn't start")),
            Main::Stop => app.tell_service(id, Command::Stop { id }, t!("The backup didn't stop")),
            Main::Resume => self.pause(false),
        });
    }
    fn pause(&self, on: bool) {
        let profile = Profile { paused: on, ..self.backup.borrow().profile.clone() };
        let failed = if on { t!("The backup wasn't paused") } else { t!("The backup wasn't resumed") };
        self.with_app(|app| app.save(profile, failed));
    }
    fn open_archive(&self) {
        if self.backup.borrow().is_on_server {
            return self.with_app(|app| app.open_on_server(&self.backup.borrow()));
        }
        let (archive, place) = {
            let b = self.backup.borrow();
            (b.archive.clone(), say::target(&b.profile.target))
        };
        self.with_app(|app| archive.iter().for_each(|archive| app.open_archive(archive, &place)));
    }
    fn open_menu(&self) {
        open_menu_under(&self.ui(), self.more.rect(), self.entries(), 0);
    }
    fn show_history(&self) {
        self.with_app(|app| app.show_history(self.id()));
    }
    fn entries(&self) -> Vec<MenuItem> {
        let (may_change, is_paused) = {
            let may_change = self.app.upgrade().and_then(|app| app.view()).is_some_and(|v| v.may_change);
            (may_change, self.backup.borrow().state == State::Paused)
        };
        let of = |text: &str, icon, f: fn(&Self)| {
            let item = MenuItem::new(text, icon, when(&self.me, f)).enabled(may_change);
            if may_change { item } else { item.note(t!("Needs administrator rights")) }
        };
        let pause = if is_paused {
            of(t!("Resume"), Icon::Play, |card| card.pause(false))
        } else {
            of(t!("Pause"), Icon::Pause, |card| card.pause(true))
        };
        let history = MenuItem::new(t!("History"), Icon::History, when(&self.me, Self::show_history));
        let may_see = self.backup.borrow().may_stop;
        let why = t!("Only administrators and the person who set up this backup can see its history.");
        vec![
            if may_see { history } else { history.enabled(false).note(why) },
            of(t!("Edit"), Icon::Edit, |card| {
                let profile = card.backup.borrow().profile.clone();
                card.with_app(|app| app.edit(Some(profile)));
            }),
            pause,
            MenuItem::line(),
            of(t!("Remove"), Icon::Delete, Self::ask_to_remove).danger(),
        ]
    }
    /// For the self-test.
    #[cfg(feature = "dev")]
    pub fn status_at(&self) -> Point {
        self.places.get().head.centre()
    }
    /// What has become of the last one. Whoever wonders about that clicks there.
    fn is_status(&self, at: Point) -> bool {
        let p = self.places.get();
        self.backup.borrow().may_stop && (p.head.contains(at) || p.line.contains(at))
    }
    pub(super) fn ask_to_remove(&self) {
        let p = self.backup.borrow().profile.clone();
        let text = match &p.target {
            _ if self.backup.borrow().last_good.is_none() => {
                t!("There will be no backups of it. Nothing has been backed up so far.").to_string()
            }
            Target::Folder(to) => {
                t!("There will be no more backups of it. The backup files stay in {}.", say::in_one_line(to))
            }
            Target::Server { name, .. } => {
                t!("There will be no more backups of it. The backup files stay on the server \"{}\".", name)
            }
        };
        let remove = move |app: &App| {
            app.tell_service(p.id, Command::Remove { id: p.id }, t!("The backup wasn't removed"));
        };
        let title = t!("Remove \"{}\"?", self.shown.borrow().name);
        self.with_app(|app| app.ask(&title, &text, (t!("Remove"), Look::Danger), remove));
    }
    fn show_skipped(&self) {
        let (all, unread) = (self.backup.borrow().skipped.clone(), self.backup.borrow().unread as usize);
        let more = unread.saturating_sub(all.len());
        let text = if more > 0 && !all.is_empty() {
            t!(
                "These files couldn't be read this time. If they were backed up before, the last saved version is still in the backup. Furl Backup tries them again the next time. Here are the first {}.",
                all.len()
            )
        } else {
            t!("These files couldn't be read this time. If they were backed up before, the last saved version is still in the backup. Furl Backup tries them again the next time.").into()
        };
        let secret = t!(
            "These files couldn't be read this time. If they were backed up before, the last saved version is still in the backup. Some of them may belong to other people, so you need administrator rights to see which ones they are."
        );
        let all = all.into_iter().map(|(path, why)| (path, words::of_any(&why))).collect();
        self.show_list(&say::skipped(unread as u32), &text, secret, t!("Skipped files"), all);
    }
    fn show_links(&self) {
        let (all, count) = (self.backup.borrow().links.clone(), self.backup.borrow().unfollowed);
        let text = t!(
            "These links lead to other places, so what is there isn't in this backup. To save it as well, add those places to the backup."
        );
        let secret = t!(
            "These links lead to other places, so what is there isn't in this backup. You need administrator rights to see which ones they are."
        );
        let all = all.into_iter().map(|(link, to)| (link, t!("Leads to {}", to))).collect();
        self.show_list(&say::unfollowed(count), text, secret, t!("Links that weren't followed"), all);
    }
    fn show_damage(&self) {
        let Some(x) = self.backup.borrow().test.as_ref().and_then(|x| x.flaw.clone()) else { return };
        let to_do = t!(
            "The files on your PC weren't touched. The drive with the backup may be failing, so make a new backup on another drive, and keep this one until that's done."
        );
        let text = if x.count == 0 {
            format!("{} {to_do}", words::of_any(&x.why))
        } else {
            let what = t!(
                "Furl Backup can't read these files in the backup any more, or older versions of them. Everything else in it is fine."
            );
            let is_cut = x.count as usize > x.files.len() && !x.files.is_empty();
            let first = if is_cut { t!(" Here are the first {}.", x.files.len()) } else { String::new() };
            format!("{what} {to_do}{first}")
        };
        let secret = format!(
            "{} {to_do}",
            t!(
                "Furl Backup can't read some files in this backup any more. They may belong to other people, so you need administrator rights to see which ones they are."
            )
        );
        let secret = if x.count == 0 { &text } else { &secret };
        let all = x.files.into_iter().map(|(path, why)| (path, words::of_any(&why))).collect();
        let title = t!("Part of \"{}\" is damaged", self.shown.borrow().name);
        self.show_list(&title, &text, secret, t!("Damaged files"), all);
    }
    /// `secret`: instead of the text, for those who don't get to see the list.
    fn show_list(&self, title: &str, text: &str, secret: &str, name: &'static str, all: Vec<(String, String)>) {
        let may_see = self.app.upgrade().and_then(|app| app.view()).is_some_and(|view| view.may_change);
        let dialog = Dialog::new(title, text, if all.is_empty() { Dialog::WIDTH } else { 680.0 });
        if !all.is_empty() {
            dialog.set_body(Listed::new(name, all));
        } else if !may_see {
            dialog.set_message(secret);
            dialog
                .add_button(t!("Continue as administrator"), Look::Plain, when(&self.app, App::take_rights))
                .set_tag("rights");
        }
        dialog.add_button(t!("Done"), Look::Accent, || {}).set_tag("ok");
        self.ui().open(dialog);
    }

    /// Where everything goes with this much width, and how high that is.
    fn plan(&self, all: Rect) -> Places {
        let (ui, shown) = (self.ui(), self.shown.borrow());
        let text = ui.text();
        let wide = |s: &str, kind: Type| text.measure(s, kind.tabular()).w.ceil();
        let (strong, row) = (text.line_height(Type::BodyStrong).ceil(), text.line_height(Type::Row).ceil());
        let mut r = all.inset_by(18.0, 16.0);
        let high = strong + 3.0 + row;
        let mut first = rect(r.x, r.y, r.w, high);
        let icon = first.cut_left(40.0, 14.0);
        let buttons = [&self.main, &self.open].iter().map(|b| b.measure(0.0).w + 8.0).sum::<f32>() + 32.0;
        first.cut_right(buttons, 18.0);

        // The right end takes what it needs, up to half. What is longer goes below.
        let (status, most) = (&shown.status, (first.w * 0.55).floor());
        let skipped = if shown.unread > 0 { self.skipped.measure(0.0).w + 6.0 } else { 0.0 };
        let line_wide = wide(&status.line, Type::Row) + skipped;
        let is_below = line_wide > most;
        let right = wide(&status.head, Type::RowStrong).max(if is_below { skipped } else { line_wide }).min(most);
        let mut at_right = first.cut_right(right, 16.0);
        let head = at_right.cut_top(strong, 3.0);
        let mut left = first;
        let name = left.cut_top(strong, 3.0);
        let mut p = Places {
            icon: rect(icon.x, r.y + (high - 40.0) / 2.0, 40.0, 40.0),
            name,
            head,
            is_below,
            ..Places::default()
        };
        p.what = left;
        p.line = at_right;
        r.cut_top(high, 0.0);
        if wide(&self.both(&shown), Type::Row) > left.w {
            // paths are shortened in the middle, words go on in the next line
            if shown.what_is_words {
                p.what.h = text.measure_in(&shown.what, Type::Row.wrapped(), left.w).h.ceil().max(row);
            }
            p.to = Some(rect(left.x, p.what.bottom() + 1.0, left.w, row));
            r.y = p.what.bottom() + row + 1.0;
        } else {
            r.y = left.bottom();
        }
        if is_below {
            let w = all.right() - 18.0 - left.x;
            let h = text.measure_in(&status.line, Type::Row.wrapped(), w).h.ceil();
            p.line = rect(left.x, r.y + 8.0, w, h);
            r.y += 8.0 + h;
        }
        if !shown.hint.is_empty() {
            let w = all.right() - 18.0 - left.x;
            p.hint = rect(left.x, r.y + 6.0, w, text.measure_in(&shown.hint, Type::Row.wrapped(), w).h.ceil());
            r.y = p.hint.bottom();
        }
        if shown.unfollowed > 0 {
            // its words are in line with everything above
            p.links = rect(left.x - 10.0, r.y + 4.0, self.links.measure(0.0).w, row + 6.0);
            r.y = p.links.bottom() - 2.0;
        }
        if !shown.tested.is_empty() {
            let (mut x, mut y) = (left.x, r.y + 6.0);
            if !shown.damaged.is_empty() {
                // its words are in line with everything above
                p.damaged = rect(x - 10.0, y - 3.0, self.damaged.measure(0.0).w, row + 6.0);
                x = p.damaged.right() + 4.0;
            }
            if x + wide(&shown.tested, Type::Row) > all.right() - 18.0 && p.damaged.w > 0.0 {
                (x, y) = (left.x, p.damaged.bottom() + 1.0);
            }
            let w = all.right() - 18.0 - x;
            p.tested = rect(x, y, w, text.measure_in(&shown.tested, Type::Row.wrapped(), w).h.ceil());
            r.y = p.tested.bottom();
        }
        if matches!(self.backup.borrow().state, State::Running(_)) {
            p.track = rect(r.x, r.y + 12.0, r.w, 4.0);
            r.y += 16.0;
            if !status.facts.is_empty() {
                let h = text.measure_in(&status.facts, Type::Row.wrapped(), r.w).h.ceil();
                p.facts = rect(r.x, r.y + 8.0, r.w, h);
                r.y += 8.0 + h;
            }
        }
        p.high = (r.y + 16.0 - all.y).ceil();
        p
    }
    fn both(&self, shown: &Shown) -> String {
        format!("{}  \u{2192}  {}", shown.what, shown.to)
    }
}
impl Widget for Card {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.plan(rect(0.0, 0.0, max_width, 1000.0)).high)
    }
    fn layout(&self) {
        let (r, p) = (self.rect(), self.plan(self.rect()));
        let mut line = rect(p.name.x, p.icon.y + 4.0, r.right() - 18.0 - p.name.x, 32.0);
        self.more.place(line.cut_right(32.0, 8.0));
        self.open.place(line.cut_right(self.open.measure(0.0).w, 8.0));
        self.main.place(line.cut_right(self.main.measure(0.0).w, 0.0));
        if self.skipped.visible() {
            let (w, ui) = (self.skipped.measure(0.0).w, self.ui());
            let text = if p.is_below {
                0.0
            } else {
                self.ui().text().measure(&self.shown.borrow().status.line, Type::Row.tabular()).w.ceil() + 6.0
            };
            let y = p.head.bottom() + 3.0;
            self.skipped.place(rect(
                p.head.right() - text - w,
                y - 3.0,
                w,
                ui.text().line_height(Type::Row).ceil() + 6.0,
            ));
        }
        if self.links.visible() {
            self.links.place(p.links);
        }
        if self.damaged.visible() {
            self.damaged.place(p.damaged);
        }
        self.places.set(p);
    }
    /// For the tooltip, the menu and the status.
    fn takes_mouse(&self) -> bool {
        true
    }
    fn cursor(&self, at: Point) -> Cursor {
        if self.is_status(at) { Cursor::Hand } else { Cursor::Arrow }
    }
    fn mouse_down(&self, e: &MouseEvent) -> bool {
        !e.right && self.is_status(e.at)
    }
    fn mouse_up(&self, e: &MouseEvent) {
        if !e.right && self.is_status(e.at) {
            self.show_history();
        }
    }
    fn context_menu(&self, at: Option<Point>) -> bool {
        match at {
            Some(at) => _ = open_menu(&self.ui(), at, self.entries()),
            None => self.open_menu(),
        }
        true
    }
    fn tooltip(&self) -> String {
        let (shown, p, ui) = (self.shown.borrow(), self.places.get(), self.ui());
        let fits = |text: &str, kind: Type, r: Rect| ui.text().measure(text, kind).w <= r.w + 0.5;
        let is_whole = fits(&shown.name, Type::BodyStrong, p.name)
            && p.to.is_none_or(|to| {
                (shown.what_is_words || fits(&shown.what, Type::Row, p.what))
                    && fits(&format!("\u{2192}  {}", shown.to), Type::Row, to)
            });
        if is_whole { String::new() } else { format!("{}\n{}\n\u{2192} {}", shown.name, shown.what, shown.to) }
    }
    fn paint(&self, c: &Canvas) {
        let (shown, p) = (self.shown.borrow(), self.places.get());
        draw_panel(c, self.rect());
        c.fill(p.icon, c[Tok::Surface2], 8.0);
        c.icon_sized(p.icon, shown.icon, c[Tok::Text2], 20.0);
        let short = |r: Rect, text: &str, kind: Type, tone: Tok| {
            c.text(r, &c.text_engine.fit_middle(text, kind, r.w), kind, c[tone]);
        };
        short(p.name, &shown.name, Type::BodyStrong, Tok::Text1);
        match p.to {
            Some(to) => {
                if shown.what_is_words {
                    c.text_top(p.what, &shown.what, Type::Row.wrapped(), c[Tok::Text2]);
                } else {
                    short(p.what, &shown.what, Type::Row, Tok::Text2);
                }
                short(to, &format!("\u{2192}  {}", shown.to), Type::Row, Tok::Text2);
            }
            None => _ = c.text(p.what, &self.both(&shown), Type::Row, c[Tok::Text2]),
        }
        let status = &shown.status;
        c.text(p.head, &status.head, Type::RowStrong.end().tabular(), c[status.tone]);
        if p.is_below {
            c.text_top(p.line, &status.line, Type::Row.wrapped(), c[Tok::Text2]);
        } else {
            c.text(p.line, &status.line, Type::Row.end().tabular(), c[Tok::Text2]);
        }
        if !shown.hint.is_empty() {
            c.text_top(p.hint, &shown.hint, Type::Row.wrapped(), c[Tok::Text2]);
        }
        if !shown.tested.is_empty() {
            c.text_top(p.tested, &shown.tested, Type::Row.wrapped(), c[Tok::Text2]);
        }
        if p.track.h > 0.0 {
            c.fill(p.track, c[Tok::Surface3], 2.0);
            let done = rect(p.track.x, p.track.y, p.track.w * status.progress.unwrap_or(0.0), p.track.h);
            c.fill(done, c[Tok::Accent], 2.0);
            c.text_top(p.facts, &status.facts, Type::Row.wrapped(), c[Tok::Text2]);
        }
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        let s = self.shown.borrow();
        let line =
            if s.status.line.is_empty() { String::new() } else { format!(" {}.", s.status.line.trim_end_matches('.')) };
        let all = t!("{}. {}, to {}. {}.{}", s.name, s.what, s.to, s.status.head, line);
        let more = [&s.status.facts, &s.hint, &s.tested];
        more.into_iter().filter(|x| !x.is_empty()).fold(all, |all, x| format!("{all} {x}"))
    }
}

/// The list in a dialog, as high as it has to be, up to ten lines.
struct Listed {
    base: Base,
    list: Rc<FileList>,
}
impl Listed {
    fn new(name: &'static str, all: Vec<(String, String)>) -> Rc<Self> {
        let body = Rc::new_cyclic(|me| Self { base: Base::new(me), list: FileList::new(name, false, all) });
        body.add(body.list.clone());
        body
    }
}
impl Widget for Listed {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.list.count().min(10) as f32 * FileList::ROW + 8.0)
    }
    fn layout(&self) {
        self.list.place(self.rect().inset_by(4.0, 4.0));
    }
    fn paint(&self, c: &Canvas) {
        draw_panel(c, self.rect());
        self.paint_children(c);
    }
}

// ---- the page

pub struct BackupsPage {
    base: Base,
    app: Weak<App>,
    title: Rc<Words>,
    /// Why some buttons are off, and what to do about it.
    about_rights: Rc<Words>,
    rights: Rc<Button>,
    new: Rc<Button>,
    scroll: Rc<ScrollView>,
    list: Rc<Stack>,
    cards: RefCell<Vec<Rc<Card>>>,
    empty: Rc<Words>,
    others: Rc<Button>,
    stick: Rc<Button>,
    foot: Rc<Words>,
    next: Rc<Words>,
    /// Name and time.
    comes: RefCell<Option<(String, u64)>>,
    foot_line: Cell<Rect>,
}
impl BackupsPage {
    pub fn new(app: &Weak<App>) -> Rc<Self> {
        let page = Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            app: app.clone(),
            title: Words::new(t!("Backups"), Type::Title, Tok::Text1),
            about_rights: Words::new(
                t!("Everyone can start backups. To change them, you need administrator rights."),
                Type::Row.wrapped(),
                Tok::Text2,
            ),
            rights: rights_button(app),
            new: Button::new(t!("New backup"), Icon::Add, Look::Accent),
            scroll: ScrollView::new(),
            list: Stack::new(12.0),
            cards: RefCell::default(),
            empty: Words::new(t!("Looking at your backups..."), Type::Body.centre().wrapped(), Tok::Text2),
            others: Button::new("", Icon::None, Look::Ghost),
            stick: Button::new("", Icon::None, Look::Ghost),
            foot: Words::new("", Type::Caption, Tok::Text2),
            next: Words::new("", Type::Caption.end(), Tok::Text2),
            comes: RefCell::default(),
            foot_line: Cell::default(),
        });
        page.add(page.title.clone());
        page.add(page.about_rights.clone()).show(false);
        page.add(page.rights.clone()).show(false);
        page.add(page.new.clone()).set_tag("new");
        page.new.show(false);
        page.new.on_click(when(app, |app: &App| app.edit(None)));
        page.add(page.scroll.clone()).set_bleed(18.0); // the bar lives in the page margin
        page.scroll.set_content(page.list.clone());
        page.add(page.empty.clone());
        page.add(page.others.clone()).set_tag("others");
        page.others.set_quiet(true);
        page.others.show(false);
        page.others.on_click(when(app, |app: &App| app.show(Place::Others)));
        page.add(page.stick.clone()).set_tag("stick");
        page.stick.set_quiet(true);
        page.stick.show(false);
        page.stick.on_click(when(app, |app: &App| app.show(Place::Stick)));
        page.add(page.foot.clone());
        page.add(page.next.clone());
        page
    }
    #[cfg(feature = "dev")]
    pub fn card(&self, i: usize) -> Option<Rc<Card>> {
        self.cards.borrow().get(i).cloned()
    }
    /// Keeps the cards that are there already, with whatever has the focus in them.
    fn set_cards(&self, view: &View) {
        let ids = |all: &[Rc<Card>]| all.iter().map(|card| card.id()).collect::<Vec<_>>();
        let (before, mut cards) = (self.cards.take(), Vec::new());
        for b in &view.backups {
            match before.iter().find(|card| card.id() == b.profile.id) {
                Some(card) => {
                    card.set(b, view);
                    cards.push(card.clone());
                }
                None => cards.push(Card::new(&self.app, b, view)),
            }
        }
        if ids(&before) != ids(&cards) {
            before
                .iter()
                .filter(|old| !cards.iter().any(|new| new.id() == old.id()))
                .for_each(|old| self.list.remove(&**old));
            let is_there = |card: &Rc<Card>| before.iter().any(|old| old.id() == card.id());
            for (i, card) in cards.iter().enumerate().filter(|(_, card)| !is_there(card)) {
                self.list.adopt(card.clone(), i);
            }
        }
        *self.cards.borrow_mut() = cards;
    }
}
impl Page for BackupsPage {
    fn news(&self, view: Option<&View>) {
        let Some(view) = view else { return };
        self.set_cards(view);
        let none = view.backups.is_empty();
        // if something is wrong with everything, nobody knows whether there are any
        let is_sure = none && view.problem.is_none();
        self.empty.set(
            if is_sure { t!("No backups yet. Choose what to save, and Furl Backup does the rest.") } else { "" },
            Tok::Text2,
        );
        self.new.show(view.may_change && (is_sure || !none));
        self.about_rights.show(!view.may_change);
        self.rights.show(!view.may_change);
        self.others.show(true);
        let (text, warns) = match &view.keeps {
            None => (t!("Keep backups for other PCs"), false),
            Some(keeps) => (t!("Backups of other PCs"), keeps.pcs.iter().any(|pc| pc.warning.is_some())),
        };
        self.others.set_text(text);
        self.others.set_icon(if warns { Icon::Warning } else { Icon::None });
        self.others.set_label(if warns { t!("{}, something needs a look", text) } else { String::new() });
        let sticks = &view.sticks;
        self.stick.show(true);
        self.stick.set_text(match sticks.making {
            Some(_) => t!("Making a USB stick..."),
            None if sticks.is_too_old => t!("USB stick is too old"),
            None => t!("USB stick for emergencies"),
        });
        self.stick.set_icon(if sticks.is_too_old { Icon::Warning } else { Icon::None });
        self.foot.set(
            if none { "" } else { t!("Backups run in the background, even when this window is closed.") },
            Tok::Text2,
        );
        let next = view.backups.iter().filter_map(|b| Some((b.profile.name.clone(), b.next?))).min_by_key(|x| x.1);
        let is_same_time =
            self.comes.borrow().as_ref().map(|x| say::next(&x.0, x.1)) == next.as_ref().map(|x| say::next(&x.0, x.1));
        if self.comes.replace(next).is_none() || !is_same_time {
            self.relayout();
        }
    }
    fn has_back(&self) -> bool {
        false
    }
}
impl Widget for BackupsPage {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let (ui, mut r) = (self.ui(), self.rect().inset_by(24.0, 0.0));
        let room = ui.text().room();
        r.cut_top(4.0, 0.0);
        let mut foot = r.cut_bottom(40.0, 0.0);
        self.foot_line.set(foot);
        let mut head = r.cut_top(40.0, 0.0);
        let none = self.cards.borrow().is_empty();
        let main = if self.rights.visible() { &self.rights } else { &self.new };
        if !none {
            main.place(head.cut_right(main.measure(0.0).w, 16.0).inset_by(0.0, 4.0));
        }
        self.title.place(head.middle(head.w, ui.text().line_height(Type::Title)));
        if self.about_rights.visible() {
            self.about_rights.cut_top(&mut r, 4.0);
        }
        r.cut_top(8.0, 0.0);
        self.scroll.show(!none);
        self.scroll.place(r);

        let w = r.w.min(440.0 * room);
        let high = self.empty.measure(w).h;
        let mut middle = r.middle(w, high + 20.0 + 32.0);
        self.empty.place(middle.cut_top(high, 20.0));
        if none {
            main.place(middle.middle(main.measure(0.0).w, 32.0));
        }

        // First the way to the other page, then what comes next, and the sentence if there is room for all of it.
        let wide = self.others.measure(0.0).w;
        let others = foot.cut_left(wide, 12.0).middle(wide, 30.0);
        self.others.place(others.moved(-10.0, 0.0)); // its words are in line with everything else
        let wide = self.stick.measure(0.0).w;
        let stick = foot.cut_left(wide, 12.0).middle(wide, 30.0);
        self.stick.place(stick.moved(-10.0, 0.0));
        let line = ui.text().line_height(Type::Caption).ceil();
        let comes = self.comes.borrow().clone().filter(|_| !none);
        let next = comes.map_or(String::new(), |(name, at)| {
            let all = |name: &str| ui.text().measure(&say::next(name, at), Type::Caption).w.ceil();
            let free = foot.w - (all(&name) - ui.text().measure(&name, Type::Caption).w);
            say::next(&ui.text().fit_middle(&name, Type::Caption, free.max(40.0)), at)
        });
        self.next.set(next.clone(), Tok::Text2);
        let next = ui.text().measure(&next, Type::Caption).w.ceil();
        self.next.place(foot.cut_right(next, 20.0).middle(next, line));
        let fits = ui.text().measure(&self.foot.label(), Type::Caption).w <= foot.w;
        self.foot.show(fits);
        self.foot.place(foot.middle(foot.w, line));
    }
    fn paint(&self, c: &Canvas) {
        let foot = self.foot_line.get();
        c.hline(foot.x, foot.right(), foot.y, c[Tok::Line]);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        t!("Backups").into()
    }
}
