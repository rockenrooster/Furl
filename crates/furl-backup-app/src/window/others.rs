//! This PC as the one that keeps the backups of others: how to add a PC, the space, and how the backups of each PC are.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use furl_app::base::geom::*;
use furl_app::base::{format, words};
use furl_app::gfx::canvas::{Canvas, translation};
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look, Switch};
use furl_app::ui::menu::{MenuItem, open_menu_under};
use furl_app::ui::scroll::ScrollView;
use furl_app::ui::widget::*;

use super::app::{App, Page};
use super::keep;
use super::parts::{DropDown, Line, Problem, Stack, Wide, Words, draw_panel, rights_line};
use super::say;
use crate::model::{Command, Keeps, Pc, View, Warning};

const TB: u64 = 1 << 40;
/// For each PC.
const LIMITS: [u64; 7] = [0, TB / 4, TB / 2, TB, 2 * TB, 4 * TB, 8 * TB];

// ---- the code for another PC

/// Large, and easy to read over the shoulder of somebody who types it elsewhere.
struct Code {
    base: Base,
    code: RefCell<String>,
}
impl Code {
    /// So much larger than a title.
    const BY: f32 = 40.0 / 28.0;

    /// As wide as it is at that size.
    fn wide(&self) -> f32 {
        (self.ui().text().measure(&self.code.borrow(), Type::Title.tabular()).w * Self::BY).ceil()
    }
}
impl Widget for Code {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, (self.ui().text().line_height(Type::Title) * Self::BY).ceil())
    }
    fn paint(&self, c: &Canvas) {
        let (r, code) = (self.rect(), self.code.borrow());
        let wide = c.measure(&code, Type::Title.tabular()).w;
        let by = Self::BY.min(r.w / wide.max(1.0));
        let mut there = translation(r.x, r.y);
        (there.m11, there.m22) = (by, by);
        let _there = c.transform(there);
        c.text_top(rect(0.0, 0.0, wide + 1.0, r.h / by), &code, Type::Title.tabular(), c[Tok::Accent]);
    }
    fn role(&self) -> Role {
        Role::Text
    }
    /// One by one, or a screen reader would make a word of it.
    fn label(&self) -> String {
        let code = self.code.borrow();
        code.chars().map(String::from).collect::<Vec<_>>().join(" ")
    }
}

// ---- a PC

struct PcLine {
    me: Weak<PcLine>,
    base: Base,
    app: Weak<App>,
    pc: RefCell<Pc>,
    status: Rc<Words>,
    about: Rc<Words>,
    look: Rc<Button>,
    fine: Rc<Button>,
    /// For a damaged backup. Otherwise the warning would stay for ever.
    seen: Rc<Button>,
    more: Rc<Button>,
    /// Name, and what is there of it.
    words: Cell<(Rect, Rect)>,
}
impl PcLine {
    fn new(app: &Weak<App>, pc: &Pc) -> Rc<Self> {
        let line = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            pc: RefCell::new(pc.clone()),
            status: Words::new("", Type::RowStrong.end(), Tok::Text2),
            about: Words::new("", Type::Row.wrapped(), Tok::Text2),
            seen: Button::plain(t!("OK, I've seen it")),
            look: Button::plain(t!("Look at it")),
            fine: Button::plain(t!("It's fine")),
            more: Button::new("", Icon::More, Look::Plain),
            words: Cell::default(),
        });
        line.add(line.status.clone());
        line.add(line.about.clone());
        for (button, tag) in [(&line.look, "look"), (&line.fine, "fine"), (&line.seen, "seen"), (&line.more, "pc-more")]
        {
            line.add(button.clone()).set_tag(tag);
        }
        line.look.on_click(when(&line.me, Self::look_at_it));
        line.fine.on_click(when(&line.me, Self::say_it_is_fine));
        line.seen.on_click(when(&line.me, |line: &Self| {
            let (pc, Some(app)) = (line.pc.borrow().clone(), line.app.upgrade()) else { return };
            if let Some(Warning::Damaged { backup, .. }) = pc.warning {
                let confirm = Command::Confirm { fingerprint: pc.fingerprint, backup, version: 0 };
                app.tell_service(0, confirm, t!("That didn't work"));
            }
        }));
        line.more.on_click(when(&line.me, Self::open_menu));
        line.more.set_tooltip(t!("More"));
        line
    }
    fn set(&self, pc: &Pc, may_change: bool) {
        let (head, tone, about) = say::pc_status(pc);
        self.status.set(head, tone);
        self.about.set(about, Tok::Text2);
        let is_unusual = matches!(pc.warning, Some(Warning::Unusual { .. }));
        self.look.show(is_unusual);
        self.look.enable(matches!(&pc.warning, Some(Warning::Unusual { archive: Some(_), .. })));
        self.fine.show(is_unusual);
        self.seen.show(matches!(pc.warning, Some(Warning::Damaged { .. })));
        let why = if may_change { "" } else { words::of(say::ONLY_ADMINISTRATORS) };
        for button in [&self.fine, &self.seen, &self.more] {
            button.enable(may_change);
            button.set_tooltip(why);
        }
        self.more.set_label(t!("More for {}", pc.name));
        *self.pc.borrow_mut() = pc.clone();
        self.relayout();
    }
    fn look_at_it(&self) {
        let Some(Warning::Unusual { archive: Some(archive), .. }) = self.pc.borrow().warning.clone() else { return };
        if let Some(app) = self.app.upgrade() {
            app.open_archive(&archive, &archive);
        }
    }
    fn say_it_is_fine(&self) {
        let pc = self.pc.borrow().clone();
        let Some(Warning::Unusual { backup, version, is_less, .. }) = pc.warning else { return };
        let Some(app) = self.app.upgrade() else { return };
        let gone = || {
            t!(
                "Only say so if you know why files are gone from {}. Old versions of \"{}\" will be deleted again when their time has come. If somebody has deleted the files, they're only left in the old versions.",
                pc.name,
                backup
            )
        };
        let text = t!(
            "Only say so if you know where the new data on {} came from. Old versions of \"{}\" will be deleted again when their time has come. If the files were encrypted, the old versions are the only good ones.",
            pc.name,
            backup
        );
        let text = if is_less { gone() } else { text };
        let confirm = Command::Confirm { fingerprint: pc.fingerprint, backup, version };
        app.ask(t!("Is this backup fine?"), &text, (t!("It's fine"), Look::Accent), move |app| {
            app.tell_service(0, confirm.clone(), t!("That didn't work"));
        });
    }
    fn open_menu(&self) {
        let forget = when(&self.me, |line: &Self| {
            let (pc, Some(app)) = (line.pc.borrow().clone(), line.app.upgrade()) else { return };
            let title = t!("Remove {}?", pc.name);
            let text = t!(
                "{} can't add or restore backups here any more, unless you add it again with a new code. Its backups stay on this PC.",
                pc.name
            );
            app.ask(&title, &text, (t!("Remove"), Look::Danger), move |app| {
                let forget = Command::Forget { fingerprint: pc.fingerprint.clone() };
                app.tell_service(0, forget, t!("The PC wasn't removed"));
            });
        });
        let send = |command: fn(String) -> Command, failed: &'static str| {
            when(&self.me, move |line: &Self| {
                let (pc, Some(app)) = (line.pc.borrow().fingerprint.clone(), line.app.upgrade()) else { return };
                app.tell_service(0, command(pc), failed);
            })
        };
        let restore = match self.pc.borrow().is_read {
            true => MenuItem::new(
                t!("Stop restoring"),
                Icon::None,
                send(|fingerprint| Command::EndReading { fingerprint }, t!("That didn't work")),
            ),
            false => MenuItem::new(
                t!("Restore this PC"),
                Icon::None,
                send(|fingerprint| Command::Restore { fingerprint }, t!("There is no code")),
            ),
        };
        let new = MenuItem::new(
            t!("Connect a new PC to these backups"),
            Icon::None,
            send(|fingerprint| Command::ConnectNewPc { fingerprint }, t!("There is no code")),
        );
        let versions = when(&self.me, |line: &Self| {
            let (pc, Some(app)) = (line.pc.borrow().fingerprint.clone(), line.app.upgrade()) else { return };
            app.show_versions(pc);
        });
        let versions = MenuItem::new(t!("Versions..."), Icon::None, versions);
        let entries = vec![versions, restore, new, MenuItem::new(t!("Remove this PC"), Icon::Delete, forget).danger()];
        open_menu_under(&self.ui(), self.more.rect(), entries, 0);
    }
    fn plan(&self, r: Rect) -> f32 {
        let text = self.ui();
        let text = text.text();
        let (strong, small) = (text.line_height(Type::BodyStrong).ceil(), text.line_height(Type::Caption).ceil());
        let mut first = rect(r.x, r.y + 9.0, r.w, (strong + small).max(34.0));
        let bottom = first.bottom();
        first.cut_left(16.0, 14.0);
        let left = first.x;
        self.more.place(first.cut_right(32.0, 14.0).middle(32.0, 32.0));
        let status = self.status.measure(first.w * 0.6);
        self.status.place(first.cut_right(status.w.ceil(), 14.0).middle(status.w.ceil(), status.h));
        let mut names = first.middle(first.w, strong + small);
        self.words.set((names.cut_top(strong, 0.0), names));
        let mut rest = rect(left, bottom + 4.0, r.right() - left, 1e5);
        let about = self.about.measure(rest.w).h;
        if about == 0.0 {
            self.about.place(Rect::default());
            return bottom + 9.0 - r.y;
        }
        self.about.cut_top(&mut rest, 10.0);
        let buttons: Vec<_> = [&self.look, &self.fine, &self.seen].into_iter().filter(|x| x.visible()).collect();
        if !buttons.is_empty() {
            let mut line = rest.cut_top(32.0, 12.0);
            buttons.iter().for_each(|x| x.place(line.cut_left(x.measure(0.0).w, 8.0)));
        }
        rest.y - r.y
    }
}
impl Widget for PcLine {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.plan(rect(0.0, 0.0, max_width, 0.0)))
    }
    fn layout(&self) {
        self.plan(self.rect());
    }
    fn paint(&self, c: &Canvas) {
        let (r, (name, about), pc) = (self.rect(), self.words.get(), self.pc.borrow());
        c.hline(r.x, r.right(), r.y, c[Tok::Line]);
        c.icon(rect(r.x, name.y, 16.0, name.h + about.h), Icon::Pc, c[Tok::Text1]);
        c.text_top(
            name,
            &c.text_engine.fit_middle(&pc.name, Type::BodyStrong, name.w),
            Type::BodyStrong,
            c[Tok::Text1],
        );
        c.text_top(about, &say::pc_about(&pc), Type::Caption, c[Tok::Text2]);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        let pc = self.pc.borrow();
        format!("{}. {}. {}", pc.name, say::pc_about(&pc), self.status.label())
    }
}

// ---- the page

pub struct OthersPage {
    me: Weak<OthersPage>,
    base: Base,
    app: Weak<App>,
    title: Rc<Words>,
    about: Rc<Words>,
    rights: Rc<Line>,
    switch: Rc<Switch>,
    scroll: Rc<ScrollView>,
    content: Rc<Content>,
    foot: Rc<Words>,
    foot_line: Cell<Rect>,
    /// As the service has said it last.
    keeps: RefCell<Option<Keeps>>,
}
/// What scrolls.
struct Content {
    me: Weak<Content>,
    base: Base,
    /// Why nobody can save anything here just now.
    problem: Rc<Problem>,
    invite_title: Rc<Words>,
    invite_about: Rc<Words>,
    code: Rc<Code>,
    copy: Rc<Button>,
    time_left: Rc<Words>,
    invite: Rc<Button>,
    stop: Rc<Button>,
    room_title: Rc<Words>,
    folder: Rc<Words>,
    used: Rc<Words>,
    free: Rc<Words>,
    rules: Rc<Stack>,
    keep: Rc<DropDown>,
    limit: Rc<DropDown>,
    pcs_title: Rc<Words>,
    pcs_about: Rc<Words>,
    pcs: Rc<Stack>,
    lines: RefCell<Vec<Rc<PcLine>>>,
    share: Cell<f32>,
    panels: Cell<[Rect; 3]>,
    bar: Cell<Rect>,
}
impl OthersPage {
    pub fn new(app: &Weak<App>) -> Rc<Self> {
        let content = Content::new();
        let page = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            title: Words::new(t!("Backups of other PCs"), Type::Title, Tok::Text1),
            about: Words::new("", Type::Row.wrapped(), Tok::Text2),
            rights: rights_line(app, t!("To change anything here, you need administrator rights.")),
            switch: Switch::new(t!("Keep backups for other PCs"), ""),
            scroll: ScrollView::new(),
            content,
            foot: Words::new("", Type::Caption, Tok::Text2),
            foot_line: Cell::default(),
            keeps: RefCell::default(),
        });
        let me = &page.me;
        page.add(page.title.clone());
        page.add(page.about.clone());
        page.add(page.rights.clone()).show(false);
        page.add(page.switch.clone()).set_tag("switch");
        page.switch.on_change.set_with(when_told(me, |page: &Self, &on: &bool| page.turn(on)));
        page.add(page.scroll.clone()).set_bleed(18.0);
        page.scroll.set_content(page.content.clone());
        page.add(page.foot.clone());
        let content = &page.content;
        let send = |button: &Rc<Button>, command: Command, failed: &'static str| {
            button.on_click(when(app, move |app: &App| app.tell_service(0, command.clone(), failed)));
        };
        send(&content.invite, Command::Invite, "There is no code");
        send(&content.stop, Command::StopInviting, "That didn't work");
        content.keep.on_open.set(when(me, |page: &Self| {
            let Some(now) = page.keeps.borrow().as_ref().map(|k| (k.keep, k.limit)) else { return };
            let all = say::keeps(Some(now.0)).into_iter().map(|k| (say::keep(&k), k)).collect();
            let app = page.app.clone();
            let me = page.app.clone();
            let own = when(&page.app, move |app: &App| {
                let me = me.clone();
                keep::ask(app, now.0, true, move |keep| set_rule(&me, keep, now.1));
            });
            let own = vec![MenuItem::new(t!("Custom..."), Icon::None, own)];
            page.content.keep.open(all, Some(&now.0), own, move |keep| set_rule(&app, keep, now.1));
        }));
        content.limit.on_open.set(when(me, |page: &Self| {
            let Some(now) = page.keeps.borrow().as_ref().map(|k| (k.keep, k.limit)) else { return };
            let mut all = LIMITS.to_vec();
            all.extend(Some(now.1).filter(|n| !LIMITS.contains(n)));
            let (all, app) = (all.into_iter().map(|n| (say::limit(n), n)).collect(), page.app.clone());
            page.content.limit.open(all, Some(&now.1), Vec::new(), move |limit| set_rule(&app, now.0, limit));
        }));
        page
    }
    fn turn(&self, on: bool) {
        // it shows what the service says, and not what was clicked
        self.switch.set_on(self.keeps.borrow().is_some());
        let Some(app) = self.app.upgrade() else { return };
        let failed = t!("That didn't work");
        if on {
            if let Some(folder) =
                app.host().pick_folder(t!("Choose a folder for the backups of other PCs"), &PathBuf::new())
            {
                app.tell_service(0, Command::KeepForOthers { folder: Some(folder.display().to_string()) }, failed);
            }
        } else if let Some(keeps) = &*self.keeps.borrow() {
            let text = t!(
                "Other PCs can't back up to this PC or restore from it any more. Their backups stay in {}.",
                keeps.folder
            );
            let off = move |app: &App| app.tell_service(0, Command::KeepForOthers { folder: None }, failed);
            app.ask(t!("Stop keeping backups for other PCs?"), &text, (t!("Stop"), Look::Danger), off);
        }
    }
}
fn set_rule(app: &Weak<App>, keep: furl_engine::Keep, limit: u64) {
    if let Some(app) = app.upgrade() {
        app.tell_service(0, Command::SetRule { keep, limit }, t!("The rule wasn't changed"));
    }
}
impl Page for OthersPage {
    fn shortcut(&self, e: &KeyEvent) -> bool {
        // nothing else can be copied on this page
        e.vk == key::of('C') && e.mods == Mods::CTRL && self.scroll.visible() && self.content.copy_code()
    }
    fn news(&self, view: Option<&View>) {
        let Some(view) = view else { return };
        let on = view.keeps.is_some();
        self.switch.set_on(on);
        self.switch.enable(view.may_change);
        let why = if view.may_change { "" } else { words::of(say::ONLY_ADMINISTRATORS) };
        self.switch.set_tooltip(why);
        self.rights.show(!view.may_change);
        let about = if on {
            t!("This PC is called \"{}\" on your network.", view.pc)
        } else {
            t!("Turn this on, and other PCs on your network can back up to this one. They can add and restore backups, but never delete them.").into()
        };
        self.about.set(about, Tok::Text2);
        self.scroll.show(on);
        let tested = view.keeps.as_ref().and_then(|k| k.tested);
        let foot = match tested {
            Some((at, wrong)) => say::tested(at, wrong),
            None if on => t!("Once a month, this PC tests all backups.").into(),
            None => String::new(),
        };
        self.foot.set(foot, if tested.is_some_and(|x| x.1 > 0) { Tok::Warn } else { Tok::Text2 });
        if let Some(keeps) = &view.keeps {
            self.content.set(&self.app, keeps, &view.pc, view.may_change);
        }
        *self.keeps.borrow_mut() = view.keeps.clone();
        self.relayout();
    }
}
impl Widget for OthersPage {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let (ui, mut r) = (self.ui(), self.rect().inset_by(24.0, 0.0));
        r.cut_top(4.0, 0.0);
        let foot = r.cut_bottom(40.0, 0.0);
        self.foot_line.set(foot);
        self.foot.place(foot.middle(foot.w, ui.text().line_height(Type::Caption).ceil()));
        let mut head = r.cut_top(40.0, 0.0);
        let wide = ui.text().measure(t!("Keep backups for other PCs"), Type::Body).w.ceil() + 62.0;
        self.switch.place(head.cut_right(wide, 16.0).middle(wide, 36.0));
        self.title.place(head.middle(head.w, ui.text().line_height(Type::Title)));
        self.about.cut_top(&mut r, 4.0);
        if self.rights.visible() {
            r.cut_top(4.0, 0.0);
            self.rights.place(r.cut_top(self.rights.measure(r.w).h, 4.0));
        }
        r.cut_top(8.0, 0.0);
        self.scroll.place(r);
    }
    fn paint(&self, c: &Canvas) {
        let foot = self.foot_line.get();
        if self.scroll.visible() {
            c.hline(foot.x, foot.right(), foot.y, c[Tok::Line]);
        }
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        t!("Backups of other PCs").into()
    }
}
impl Content {
    fn new() -> Rc<Self> {
        let (keep, limit, rules) = (
            DropDown::new(t!("Keep versions from"), false),
            DropDown::new(t!("Space for each PC"), false),
            Stack::new(2.0),
        );
        for (name, menu) in [(t!("Keep versions from"), &keep), (t!("Space for each PC"), &limit)] {
            let name = Words::new(name, Type::Row, Tok::Text2);
            rules.add(Line::new(8.0, &[(Wide::Own, name as _), (Wide::Rest, menu.clone() as _)]).folding());
        }
        let content = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            problem: Problem::inside(),
            invite_title: Words::new(t!("Add a PC"), Type::Heading, Tok::Text1),
            invite_about: Words::new("", Type::Row.wrapped(), Tok::Text2),
            code: Rc::new_cyclic(|me| Code { base: Base::new(me), code: RefCell::default() }),
            copy: Button::new(t!("Copy"), Icon::Copy, Look::Plain),
            time_left: Words::new("", Type::Caption.tabular(), Tok::Text2),
            invite: Button::new(t!("Show a code"), Icon::None, Look::Accent),
            stop: Button::new(t!("Cancel"), Icon::None, Look::Ghost),
            room_title: Words::new(t!("Storage"), Type::Heading, Tok::Text1),
            folder: Words::new("", Type::Row.wrapped(), Tok::Text2),
            used: Words::new("", Type::Row, Tok::Text2),
            free: Words::new("", Type::Row.end(), Tok::Text2),
            rules,
            keep,
            limit,
            pcs_title: Words::new(t!("PCs"), Type::Heading, Tok::Text1),
            pcs_about: Words::with_icon("", Icon::Lock),
            pcs: Stack::new(0.0),
            lines: RefCell::default(),
            share: Cell::default(),
            panels: Cell::default(),
            bar: Cell::default(),
        });
        content.stop.set_quiet(true);
        content.copy.may_say([t!("Copy"), t!("Copied")]);
        content.copy.set_tooltip("Ctrl+C");
        content.copy.on_click(when(&Rc::downgrade(&content), |content: &Self| _ = content.copy_code()));
        let c = &content;
        for (child, tag) in [
            (c.problem.clone() as Rc<dyn Widget>, ""),
            (c.invite_title.clone(), ""),
            (c.invite_about.clone(), ""),
            (c.code.clone(), "pairing"),
            (c.copy.clone(), "copy-code"),
            (c.time_left.clone(), ""),
            (c.invite.clone(), "invite"),
            (c.stop.clone(), "stop-inviting"),
            (c.room_title.clone(), ""),
            (c.folder.clone(), ""),
            (c.used.clone(), ""),
            (c.free.clone(), ""),
            (c.rules.clone(), ""),
            (c.pcs_title.clone(), ""),
            (c.pcs_about.clone(), ""),
            (c.pcs.clone(), ""),
        ] {
            child.set_tag(tag);
            content.adopt(child, usize::MAX);
        }
        c.keep.set_tag("keep");
        c.limit.set_tag("limit");
        content
    }
    fn set(&self, app: &Weak<App>, keeps: &Keeps, pc: &str, may_change: bool) {
        self.problem.set(keeps.problem.as_deref());
        let has_code = keeps.code.is_some();
        let restored = keeps.code_for.as_ref().and_then(|x| keeps.pcs.iter().find(|pc| pc.fingerprint == *x));
        self.invite_title.set(
            match restored {
                None => t!("Add a PC").to_string(),
                Some(pc) if keeps.code_hands_over => t!("New PC for the backups of {}", pc.name),
                Some(pc) => t!("Restore {}", pc.name),
            },
            Tok::Text1,
        );
        self.invite_about.set(
            match (has_code, may_change) {
                (true, _) if let Some(old) = restored.filter(|_| keeps.code_hands_over) => t!(
                    "Open Furl Backup on the new PC, choose \"{}\" and type this code. The new PC gets all backups of {} then, and the old one can't add or restore anything here any more.",
                    pc,
                    old.name
                ),
                (true, _) if let Some(pc) = restored => t!(
                    "Start the PC from the USB stick, choose \"On a backup server\" and type this code. With it, somebody can read all files in the backups of {}, and nothing else.",
                    pc.name
                ),
                (true, _) => t!("Open Furl Backup on the other PC, choose \"{}\" and type this code:", pc),
                (false, true) => {
                    t!("The other PC needs a code from here, so that nobody else can use your space.").into()
                }
                // there may be one all the same
                (false, false) => {
                    t!("The other PC needs a code from here. To see one, you need administrator rights.").into()
                }
            },
            Tok::Text2,
        );
        let (code, seconds) = keeps.code.clone().unwrap_or_default();
        if self.code.code.replace(code.clone()) != code {
            self.say_copied(false);
        }
        self.code.show(has_code);
        self.copy.show(has_code);
        self.time_left.show(has_code);
        self.time_left.set(t!("Works once, for another {} minutes", format::clock(seconds.into())), Tok::Text2);
        self.invite.show(!has_code);
        self.stop.show(has_code);
        let why = if may_change { "" } else { words::of(say::ONLY_ADMINISTRATORS) };
        for button in [&self.invite, &self.stop] {
            button.enable(may_change);
            button.set_tooltip(why);
        }
        self.folder.set(&keeps.folder, Tok::Text2);
        self.used.set(t!("{} used", format::size_round(keeps.used)), Tok::Text2);
        self.free.set(t!("{} free", format::size_round(keeps.free)), Tok::Text2);
        self.share.set((keeps.used as f64 / (keeps.used.saturating_add(keeps.free)).max(1) as f64) as f32);
        self.keep.set(say::keep(&keeps.keep));
        self.limit.set(say::limit(keeps.limit));
        for menu in [&self.keep, &self.limit] {
            menu.enable(may_change);
            menu.set_tooltip(why);
        }
        self.pcs_about.set_icon(if keeps.pcs.is_empty() { Icon::None } else { Icon::Lock });
        self.pcs_about.set(
            if keeps.pcs.is_empty() {
                t!("No PC has been added yet.")
            } else {
                t!("These PCs can add and restore backups, but never delete them.")
            },
            Tok::Text2,
        );
        let mut pcs: Vec<&Pc> = keeps.pcs.iter().collect();
        pcs.sort_by_key(|pc| say::urgency(pc));
        let is_same = |line: &Rc<PcLine>, pc: &&Pc| line.pc.borrow().fingerprint == pc.fingerprint;
        let same =
            self.lines.borrow().len() == pcs.len() && self.lines.borrow().iter().zip(&pcs).all(|(a, b)| is_same(a, b));
        if !same {
            self.pcs.clear();
            *self.lines.borrow_mut() = pcs.iter().map(|pc| self.pcs.add(PcLine::new(app, pc))).collect();
        }
        self.lines.borrow().iter().zip(&pcs).for_each(|(line, pc)| line.set(pc, may_change));
    }
    fn say_copied(&self, on: bool) {
        self.copy.set_text(if on { t!("Copied") } else { t!("Copy") });
        self.copy.set_icon(if on { Icon::Check } else { Icon::Copy });
    }
    /// False if there is none. Like any other text: it may go into the history of the clipboard, and to the other PCs of whoever uses this account, as that's what people copy it for. It works once and for ten minutes, and a program that could read the clipboard could read it in any case.
    fn copy_code(&self) -> bool {
        if !self.code.visible() {
            return false;
        }
        let ui = self.ui();
        if !ui.host().set_clipboard(&self.code.code.borrow()) {
            ui.toast(t!("The code couldn't be copied. Please try again."), Icon::Warning);
            return true;
        }
        self.say_copied(true);
        ui.announce(t!("Copied"));
        ui.cancel_timers(self.id());
        ui.after(3.0, self.id(), when(&self.me, |content: &Self| content.say_copied(false)));
        true
    }
    /// Puts everything in its place and says how high all of it is.
    fn plan(&self, all: Rect) -> f32 {
        let (ui, mut r) = (self.ui(), rect(all.x, all.y, all.w, 1e5));
        let room = ui.text().room();
        if self.problem.visible() {
            self.problem.place(r.cut_top(self.problem.measure(r.w).h, 12.0));
        }
        let mut left = rect(r.x, r.y, r.w, 1e5);
        let right = left.cut_right(((r.w - 16.0) * 0.45).max(300.0 * room), 16.0);

        let mut a = left.inset_by(18.0, 16.0);
        let stop = self.stop.measure(0.0).w;
        self.stop.place(rect(a.right() - stop + 8.0, a.y - 5.0, stop, 32.0));
        self.invite_title.cut_top(&mut a, 6.0);
        self.invite_about.cut_top(&mut a, 12.0);
        if self.code.visible() {
            let (copy, high) = (self.copy.measure(0.0).w, self.code.measure(a.w).h);
            let mut line = a.cut_top(high, 8.0);
            let wide = self.code.wide().min(line.w - copy - 16.0);
            self.code.place(line.cut_left(wide, 16.0));
            self.copy.place(line.cut_left(copy, 0.0).middle(copy, 32.0));
            self.time_left.cut_top(&mut a, 0.0);
        } else {
            self.invite.place(a.cut_top(32.0, 0.0).cut_left(self.invite.measure(0.0).w, 0.0));
        }

        let mut b = right.inset_by(18.0, 16.0);
        self.room_title.cut_top(&mut b, 6.0);
        self.folder.cut_top(&mut b, 12.0);
        self.bar.set(b.cut_top(8.0, 8.0));
        let mut line = b.cut_top(ui.text().line_height(Type::Row).ceil(), 8.0);
        self.used.place(line.cut_left(line.w / 2.0, 0.0));
        self.free.place(line);
        let rules = self.rules.measure(b.w).h;
        self.rules.place(b.cut_top(rules, 0.0));

        let high = a.y.max(b.y) + 16.0 - r.y;
        let (left, right) = (rect(left.x, r.y, left.w, high), rect(right.x, r.y, right.w, high));
        let top = r.y + high + 12.0;
        let mut p = rect(r.x, top, r.w, 1e5).inset_by(18.0, 16.0);
        let title = self.pcs_title.measure(p.w);
        let about = self.pcs_about.measure(p.w);
        if title.w + 24.0 + about.w <= p.w {
            let mut line = p.cut_top(title.h, 12.0);
            self.pcs_about.place(line.cut_right(about.w.ceil() + 1.0, 0.0).middle(about.w.ceil() + 1.0, about.h));
            self.pcs_title.place(line);
        } else {
            self.pcs_title.cut_top(&mut p, 6.0);
            self.pcs_about.cut_top(&mut p, 12.0);
        }
        let pcs = self.pcs.measure(p.w).h;
        self.pcs.place(p.cut_top(pcs, 0.0));
        let end = p.y + 4.0;
        self.panels.set([left, right, rect(r.x, top, r.w, end - top)]);
        end + 12.0 - all.y // so that it ends above the line at the bottom of the page
    }
}
impl Widget for Content {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.plan(rect(0.0, 0.0, max_width, 0.0)))
    }
    fn layout(&self) {
        self.plan(self.rect());
    }
    fn paint(&self, c: &Canvas) {
        self.panels.get().into_iter().for_each(|r| draw_panel(c, r));
        let bar = self.bar.get();
        c.fill(bar, c[Tok::Surface3], 4.0);
        c.fill(rect(bar.x, bar.y, bar.w * self.share.get(), bar.h), c[Tok::Accent], 4.0);
        self.paint_children(c);
    }
}
