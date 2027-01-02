//! All versions of the backups of another PC, for the owner of the server, who can delete any of them.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use furl_app::VersionList;
use furl_app::base::geom::*;
use furl_app::base::{format, words};
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::list::List;
use furl_app::ui::scroll::ScrollView;
use furl_app::ui::widget::*;
use furl_engine::Version;

use super::app::{App, Page};
use super::parts::{Line, Problem, Stack, Wide, Words};
use super::say;
use crate::model::{Answer, Command, Deletion, Stored, StoredVersion, View};
use crate::run::MARK;

/// As Furl's own list shows it.
fn shown(x: &StoredVersion) -> Version {
    let comment = if x.is_manual { format!("{}{}", MARK.trim_end(), furl_backup::MANUAL) } else { String::new() };
    Version {
        number: x.number,
        created: x.at,
        comment,
        files: x.files,
        bytes: x.bytes,
        read: x.read,
        added: x.added,
        left_out: x.left_out,
        ..Version::default()
    }
}
/// "23 versions, 214 GB", or why nobody knows.
fn about(x: &Stored) -> String {
    let size = format::size_round(x.size);
    match x.versions.len() as u64 {
        _ if !x.why.is_empty() => format!("{size}. {}", words::of_any(&x.why)),
        0 => t!("No backup yet").into(),
        n => format!("{}, {size}", format::plural(n, "version", "versions")),
    }
}
/// What goes, before it does.
fn question(x: &Stored, numbers: &[u32]) -> (String, String) {
    let mut gone = x.versions.iter().filter(|v| numbers.contains(&v.number));
    let (Some(first), last) = (gone.next(), gone.next_back()) else { return Default::default() };
    match last {
        None => (
            t!("Delete version {}?", first.number),
            t!(
                "The version of \"{}\" from {} will be deleted from this PC. You can't undo this. All other versions stay as they are.",
                x.backup,
                say::from(first.at)
            ),
        ),
        Some(last) => (
            t!("Delete {} versions?", format::count(numbers.len() as u64)),
            t!(
                "{} versions of \"{}\" will be deleted from this PC. The oldest one is from {}, the newest one from {}. You can't undo this. All other versions stay as they are.",
                format::count(numbers.len() as u64),
                x.backup,
                say::from(first.at),
                say::from(last.at)
            ),
        ),
    }
}

/// One backup on the page.
struct Part {
    stored: RefCell<Stored>,
    about: Rc<Words>,
    list: Option<Rc<VersionList>>,
    delete: Rc<Button>,
    all: Rc<Button>,
}
pub struct VersionsPage {
    me: Weak<VersionsPage>,
    base: Base,
    app: Weak<App>,
    fingerprint: String,
    pc: RefCell<String>,
    title: Rc<Words>,
    /// What is going on.
    status: Rc<Words>,
    problem: Rc<Problem>,
    scroll: Rc<ScrollView>,
    content: Rc<Stack>,
    parts: RefCell<Vec<Part>>,
    /// If any of this changes there is something new: the size of all backups, when the last version came, how many there are, and whether something is being deleted.
    seen: Cell<Option<(u64, Option<u64>, u32, bool)>>,
    is_deleting: Cell<bool>,
}
impl VersionsPage {
    pub fn new(app: &Weak<App>, fingerprint: String) -> Rc<Self> {
        let page = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            fingerprint,
            pc: RefCell::default(),
            title: Words::new(t!("Versions"), Type::Title.wrapped(), Tok::Text1),
            status: Words::new(t!("Looking at the versions..."), Type::Body.wrapped(), Tok::Text2),
            problem: Problem::inside(),
            scroll: ScrollView::new(),
            content: Stack::new(0.0),
            parts: RefCell::default(),
            seen: Cell::default(),
            is_deleting: Cell::default(),
        });
        page.add(page.title.clone());
        page.add(page.status.clone());
        page.add(page.problem.clone()).show(false);
        page.add(page.scroll.clone()).set_bleed(18.0);
        page.scroll.set_content(page.content.clone());
        page
    }
    fn ask(&self) {
        let (Some(app), me) = (self.app.upgrade(), self.me.clone()) else { return };
        app.act(Command::ListVersions { fingerprint: self.fingerprint.clone() }, move |_, answer| {
            let Some(page) = me.upgrade() else { return };
            match answer {
                Answer::Stored(all) => page.fill(all),
                Answer::No(why) => page.status.set(words::of_any(&why), Tok::Text2),
                _ => {}
            }
            page.relayout();
        });
    }
    fn fill(&self, all: Vec<Stored>) {
        if !self.is_deleting.get() {
            self.status.set(if all.is_empty() { t!("No backups") } else { "" }, Tok::Text2);
        }
        // a backup that is going on changes its size all the time, and what somebody has selected stays meanwhile
        let is_same = |(part, x): (&Part, &Stored)| {
            let stored = part.stored.borrow();
            (&stored.backup, &stored.versions, &stored.why) == (&x.backup, &x.versions, &x.why)
        };
        if self.parts.borrow().len() == all.len() && self.parts.borrow().iter().zip(&all).all(is_same) {
            for (part, x) in self.parts.borrow().iter().zip(all) {
                part.about.set(about(&x), Tok::Text2);
                *part.stored.borrow_mut() = x;
            }
            return;
        }
        self.content.clear();
        let mut parts = Vec::new();
        for (i, x) in all.into_iter().enumerate() {
            let name = Words::new(x.backup.clone(), Type::Heading.wrapped(), Tok::Text1);
            self.content.put(if i == 0 { 0.0 } else { 28.0 }, &name);
            let words = Words::new(about(&x), Type::Row.wrapped(), Tok::Text2);
            self.content.put(2.0, &words);
            let list = (!x.versions.is_empty()).then(|| {
                let versions: Vec<Version> = x.versions.iter().map(shown).collect();
                let unusual = x.versions.iter().filter(|v| v.is_unusual).map(|v| v.number).collect();
                let list = VersionList::to_delete(&versions, unusual, t!("Unusual"));
                self.content.put(10.0, &list);
                list
            });
            let (delete, all) =
                (Button::new(t!("Delete"), Icon::Delete, Look::Plain), Button::plain(t!("Delete this backup")));
            delete.set_tag("delete");
            all.set_tag("delete-backup");
            delete.show(list.is_some());
            let of = move |f: fn(&Self, usize)| when(&self.me, move |page: &Self| f(page, i));
            delete.on_click(of(Self::delete));
            all.on_click(of(Self::delete_all));
            if let Some(list) = &list {
                list.on_delete(of(Self::delete));
                list.list().on_selection.set(of(|page, _| page.enable()));
            }
            self.content.put(10.0, &Line::new(8.0, &[(Wide::Own, delete.clone() as _), (Wide::Own, all.clone() as _)]));
            parts.push(Part { stored: RefCell::new(x), about: words, list, delete, all });
        }
        *self.parts.borrow_mut() = parts;
        self.enable();
    }
    fn enable(&self) {
        let is_deleting = self.is_deleting.get();
        for part in &*self.parts.borrow() {
            part.all.enable(!is_deleting);
            let Some(list) = &part.list else { continue };
            part.delete.enable(!is_deleting && list.can_delete());
            let is_all = list.chosen().len() == list.count();
            part.delete.set_tooltip(if is_all { words::of(furl_app::ONE_STAYS) } else { "" });
        }
    }
    fn delete(&self, i: usize) {
        let (Some(app), parts) = (self.app.upgrade(), self.parts.borrow()) else { return };
        let Some((list, x)) = parts.get(i).and_then(|x| Some((x.list.as_ref()?, x.stored.borrow()))) else { return };
        if self.is_deleting.get() || !list.can_delete() {
            return;
        }
        let versions = list.chosen();
        let (title, text) = question(&x, &versions);
        let command =
            Command::DeleteVersions { fingerprint: self.fingerprint.clone(), backup: x.backup.clone(), versions };
        app.ask(&title, &text, (t!("Delete"), Look::Danger), move |app| {
            app.tell_service(0, command.clone(), t!("Nothing was deleted"));
        });
    }
    fn delete_all(&self, i: usize) {
        let (Some(app), parts, pc) = (self.app.upgrade(), self.parts.borrow(), self.pc.borrow()) else { return };
        let Some(x) = parts.get(i).map(|x| x.stored.borrow()) else { return };
        let versions = x.versions.len() as u32;
        let text = if versions == 0 {
            t!(
                "The whole backup \"{}\" of {} will be deleted from this PC. You can't undo this. If {} still makes this backup, the next one saves everything again.",
                x.backup,
                pc,
                pc
            )
        } else {
            t!(
                "The whole backup \"{}\" of {} will be deleted from this PC, with {}. You can't undo this. If {} still makes this backup, the next one saves everything again.",
                x.backup,
                pc,
                format::plural(versions.into(), "version", "versions"),
                pc
            )
        };
        let command =
            Command::DeleteBackup { fingerprint: self.fingerprint.clone(), backup: x.backup.clone(), versions };
        app.ask(&t!("Delete \"{}\"?", x.backup), &text, (t!("Delete this backup"), Look::Danger), move |app| {
            app.tell_service(0, command.clone(), t!("Nothing was deleted"));
        });
    }
}
impl Page for VersionsPage {
    fn news(&self, view: Option<&View>) {
        let Some(keeps) = view.and_then(|x| x.keeps.as_ref()) else { return };
        let Some(pc) = keeps.pcs.iter().find(|x| x.fingerprint == self.fingerprint) else { return };
        self.title.set(t!("Versions from {}", pc.name), Tok::Text1);
        *self.pc.borrow_mut() = pc.name.clone();
        let going = keeps.deletion.as_ref().filter(|x| x.failed.is_none());
        let was_deleting = self.is_deleting.replace(going.is_some());
        if let Some(Deletion { backup, percent, .. }) = going {
            let text = t!("Deleting versions of \"{}\", {}%. It goes on if you close this window.", backup, percent);
            self.status.set(text, Tok::Accent);
        } else if was_deleting {
            self.status.set("", Tok::Text2);
        }
        let failed = keeps.deletion.as_ref().filter(|x| x.fingerprint == self.fingerprint);
        let failed = failed.and_then(|x| Some((&x.backup, x.failed.as_ref()?)));
        let failed =
            failed.map(|(backup, why)| t!("Not everything in \"{}\" could be deleted. {}", backup, words::of_any(why)));
        self.problem.set(failed.as_deref());
        self.enable();
        let now = Some((pc.size, pc.last, pc.backups, going.is_some()));
        if self.seen.replace(now) != now && going.is_none() {
            self.ask();
        }
        self.relayout();
    }
}
impl Widget for VersionsPage {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let mut r = self.rect().inset_by(24.0, 0.0);
        self.title.cut_top(&mut r, 10.0);
        if self.problem.visible() {
            let h = self.problem.measure(r.w).h;
            self.problem.place(r.cut_top(h, 12.0));
        }
        if self.status.measure(r.w).h > 0.0 {
            self.status.cut_top(&mut r, 12.0);
        } else {
            self.status.place(Rect::default());
        }
        r.h -= 16.0;
        self.scroll.place(r);
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        self.title.label()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_is_said() {
        let of = |number, is_manual| StoredVersion { number, is_manual, at: 1 << 50, ..StoredVersion::default() };
        let x = Stored {
            backup: "Daily".into(),
            size: 5 << 30,
            versions: vec![of(3, false), of(4, true), of(7, false)],
            why: String::new(),
        };
        let (title, text) = question(&x, &[7]);
        assert!(
            title == "Delete version 7?"
                && text.starts_with("The version of \"Daily\" from ")
                && text.contains("can't undo")
        );
        let (title, text) = question(&x, &[7, 3]);
        assert!(
            title == "Delete 2 versions?" && text.starts_with("2 versions of \"Daily\" will be deleted from this PC.")
        );
        assert_eq!(about(&x), "3 versions, 5.0 GB");
        assert_eq!(shown(&x.versions[1]).comment, "Furl Backup manual");
    }
}
