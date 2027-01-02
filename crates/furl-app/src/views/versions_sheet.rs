//! The versions that an archive keeps: what there is, and what can be done with them.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};

use furl_engine::{Format, Version};

use super::dialogs::confirm;
use crate::base::format;
use crate::base::geom::*;
use crate::base::words;
use crate::core::app::{App, Session};
use crate::core::archive_model::ArchiveModel;
use crate::core::scan::name_of;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::controls::{Button, Look};
use crate::ui::dialog::Dialog;
use crate::ui::list::{List, ListState, RowLook};
use crate::ui::menu::{MenuItem, open_menu};
use crate::ui::widget::*;

const ROW: f32 = 46.0;
/// More than these scroll.
const MOST_ROWS: usize = 8;
const ON_SCREEN: &str = "Viewing";
/// In one line. Furl Backup writes down with numbers whose version it is, which says nothing to people.
fn comment_of(v: &Version) -> String {
    const BACKUP: &str = "Furl Backup";
    let is_number = |x: &str| x.len() >= 16 && x.bytes().all(|c| c.is_ascii_hexdigit());
    match v.comment.strip_prefix(BACKUP) {
        Some(rest) if rest.starts_with(' ') && rest.split_whitespace().all(|x| is_number(x) || x == "manual") => {
            if rest.ends_with(" manual") { t!("Furl Backup, manual").into() } else { BACKUP.into() }
        }
        _ => v.comment.replace(['\r', '\n'], " "),
    }
}
pub const ONE_STAYS: &str = "Keep at least one version";

/// "4,498 files, 101 MB", and what there is to say besides.
fn contents(v: &Version) -> String {
    let mut text = format!("{}, {}", format::plural(v.files.into(), "file", "files"), format::size(v.bytes));
    if v.left_out != 0 {
        text += &t!(", {} could not be read", format::count(v.left_out.into()));
    }
    if !v.comment.is_empty() {
        text += &format!(". {}", comment_of(v));
    }
    text
}

/// What there was to read for it. That says nothing about files that are gone, or empty, or that were only read to be sure.
fn news(v: &Version) -> String {
    match v.read {
        0 => t!("no new data").into(),
        all if all == v.bytes && v.number == 1 => t!("everything new").into(),
        all if all == v.bytes => t!("all files read").into(), // to be sure, so they need not have changed
        some => t!("{} of changes", format::size(some)),
    }
}

pub struct VersionList {
    me: Weak<VersionList>,
    base: Base,
    list: ListState,
    /// The latest first.
    rows: Vec<Version>,
    picked: RefCell<Vec<bool>>,
    /// Before the rubber band.
    band_base: RefCell<Vec<bool>>,
    /// The number of the one whose files are on screen.
    shown: u32,
    /// Those that have a sign, and what stands on that.
    marked: (Vec<u32>, &'static str),
    /// For somebody who looks at many archives and can only delete something.
    only_deletes: bool,
    /// Archives of other kinds stay as they are.
    can_change: bool,
    /// It has a place, so that rows can be brought into view.
    placed: Cell<bool>,
    open: Handler,
    compare: Handler,
    extract: Handler,
    delete: Handler,
}
impl VersionList {
    fn new(versions: &[Version], shown: u32, can_change: bool) -> Rc<Self> {
        Self::made(versions, shown, can_change, Default::default(), false)
    }
    /// For Furl Backup: the same list, where versions can only be deleted. `on_delete` says what that means. `marked`: those that somebody should look at, and `mark` stands on them.
    pub fn to_delete(versions: &[Version], marked: Vec<u32>, mark: &'static str) -> Rc<Self> {
        Self::made(versions, 0, true, (marked, mark), true)
    }
    pub fn on_delete(&self, act: impl Fn() + 'static) {
        self.delete.set(act);
    }
    fn made(
        versions: &[Version], shown: u32, can_change: bool, marked: (Vec<u32>, &'static str), only_deletes: bool,
    ) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            list: ListState::new(ROW, true, false),
            rows: versions.iter().rev().cloned().collect(),
            picked: RefCell::new(vec![false; versions.len()]),
            band_base: RefCell::default(),
            shown,
            marked,
            only_deletes,
            can_change,
            placed: Cell::default(),
            open: Handler::default(),
            compare: Handler::default(),
            extract: Handler::default(),
            delete: Handler::default(),
        });
        list.set_up(list.me.clone());
        list.set_tag("version-list");
        list
    }
    /// The numbers of those that are selected.
    pub fn chosen(&self) -> Vec<u32> {
        let picked = self.picked.borrow();
        self.rows.iter().zip(&*picked).filter(|x| *x.1).map(|x| x.0.number).collect()
    }
    pub fn can_delete(&self) -> bool {
        self.can_change && (1..self.rows.len()).contains(&self.chosen().len())
    }
    /// Two versions to compare: those that are selected, or the one that is and what was there before it.
    fn to_compare(&self) -> Option<(u32, u32)> {
        match self.chosen()[..] {
            [later, earlier] => Some((earlier, later)),
            [one] => {
                let at = self.rows.iter().position(|v| v.number == one)?;
                Some((self.rows.get(at + 1)?.number, one))
            }
            _ => None,
        }
    }
    /// The way to open the one that is selected. None stands for the latest.
    fn wanted(&self) -> Option<Option<u32>> {
        match self.chosen()[..] {
            [one] => Some(Some(one).filter(|&n| n != self.rows[0].number)),
            _ => None,
        }
    }
}
impl List for VersionList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.rows.len()
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let v = &self.rows[row];
        let card = r.inset_by(4.0, 1.0);
        if look.selected {
            c.fill(card, c[if look.active { Tok::Surface3 } else { Tok::Surface2 }], 6.0);
            if look.hot {
                c.stroke(card, c[Tok::LineStrong], 6.0);
            }
            let mark = c[if look.active { Tok::Accent } else { Tok::Text3 }];
            c.fill(rect(card.x, r.y + 12.0, 3.0, r.h - 24.0), mark, 1.5);
        } else if look.hot {
            c.fill(card, c[Tok::Surface2], 6.0);
        }
        if look.ring {
            c.stroke_wide(card, c[Tok::Focus], 6.0, 2.0);
        }
        let (mut line, room) = (r.inset_by(18.0, 0.0), c.room());
        c.text(line.cut_left(40.0 * room, 14.0), &v.number.to_string(), Type::Heading.end().tabular(), c[Tok::Text2]);
        let mut words = line.middle(line.w, 38.0);
        let (mut upper, mut lower) = (words.cut_top(20.0, 0.0), words);
        let added = t!("{} added", format::size(v.added));
        c.text(upper.cut_right(120.0 * room, 12.0), &added, Type::Row.end().tabular(), c[Tok::Text1]);
        let used = c.text(upper, &format::date(v.created), Type::RowStrong.tabular(), c[Tok::Text1]);
        let is_marked = self.marked.0.contains(&v.number);
        if v.number == self.shown || is_marked {
            let (sign, tone) = if is_marked { (self.marked.1, Tok::Warn) } else { (words::of(ON_SCREEN), Tok::Accent) };
            let width = c.measure(sign, Type::Caption).w + 14.0;
            let chip = rect(upper.x + used + 10.0, upper.centre().y - 9.0, width, 18.0);
            c.stroke(chip, c[tone], 9.0);
            c.text(chip, sign, Type::Caption.centre(), c[tone]);
        }
        let ink = c[Tok::Text2];
        c.text(lower.cut_right(120.0 * room, 12.0), &news(v), Type::Caption.end().tabular(), ink);
        if v.left_out != 0 {
            c.icon_sized(lower.cut_left(14.0, 6.0), Icon::Warning, c[Tok::Warn], 12.0);
        }
        c.text(lower, &contents(v), Type::Caption.tabular(), ink);
    }
    fn row_label(&self, row: usize) -> String {
        let v = &self.rows[row];
        let shown = if v.number == self.shown { t!(", currently open") } else { "" };
        let added = format::size(v.added);
        let when = format::date(v.created);
        let sign = if self.marked.0.contains(&v.number) { format!(", {}", self.marked.1) } else { shown.into() };
        t!("Version {}{}, {}, {}, {}, {} added", v.number, sign, when, contents(v), news(v), added)
    }
    fn activate(&self, _: usize) {
        self.open.call();
    }
    fn row_menu(&self, row: Option<usize>, at: Point) {
        if row.is_none() {
            return;
        }
        let one = self.wanted().is_some();
        let run = |what: fn(&Self) -> &Handler| when(&self.me, move |list: &Self| what(list).call());
        let mut entries = vec![
            MenuItem::new(t!("Open"), Icon::OpenFile, run(|list| &list.open)).shortcut("Enter").enabled(one),
            MenuItem::new(t!("What has changed"), Icon::Edit, run(|list| &list.compare))
                .enabled(self.to_compare().is_some()),
            MenuItem::new(t!("Unfurl to..."), Icon::Extract, run(|list| &list.extract))
                .help(t!("Extract to a folder"))
                .enabled(one),
        ];
        if self.only_deletes {
            entries.clear();
        } else if self.can_change {
            entries.push(MenuItem::line());
        }
        if self.can_change {
            entries.push(
                MenuItem::new(t!("Delete"), Icon::Delete, run(|list| &list.delete))
                    .shortcut("Del")
                    .enabled(self.can_delete())
                    .danger(),
            );
        }
        open_menu(&self.ui(), at, entries);
    }

    fn selected(&self, row: usize) -> bool {
        self.picked.borrow()[row]
    }
    fn select_only(&self, row: usize) {
        self.select_none();
        self.picked.borrow_mut()[row] = true;
    }
    fn toggle(&self, row: usize) {
        let on = &mut self.picked.borrow_mut()[row];
        *on = !*on;
    }
    fn select_range(&self, from: usize, to: usize, additive: bool) {
        if !additive {
            self.select_none();
        }
        self.picked.borrow_mut()[from.min(to)..=from.max(to)].fill(true);
    }
    fn select_none(&self) {
        self.picked.borrow_mut().fill(false);
    }
    fn select_all(&self) {
        self.picked.borrow_mut().fill(true);
    }
    fn band_begin(&self, additive: bool) {
        if !additive {
            self.select_none();
        }
        *self.band_base.borrow_mut() = self.picked.borrow().clone();
    }
    fn band_to(&self, rows: Range<usize>) {
        let mut picked = self.band_base.borrow().clone();
        picked[rows].fill(true);
        *self.picked.borrow_mut() = picked;
    }
}
impl Widget for VersionList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.rows.len().min(MOST_ROWS) as f32 * ROW + 8.0)
    }
    fn layout(&self) {
        if !self.placed.replace(true)
            && let Some(row) = self.focus_row()
        {
            self.reveal_row(row, true);
        }
        self.layout_list();
    }
    fn paint(&self, c: &Canvas) {
        c.fill(self.rect(), c[if c.theme.dark { Tok::Bg } else { Tok::Surface1 }], 8.0);
        c.stroke(self.rect(), c[Tok::Line], 8.0);
        self.paint_list(c);
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        const A: u16 = key::of('A');
        match e.vk {
            key::DELETE if !e.mods.ctrl && !e.mods.alt => {
                if self.can_delete() {
                    self.delete.call();
                }
            }
            A if e.mods.ctrl && !e.mods.alt => {
                self.select_all();
                self.notify();
            }
            _ => return self.key_in_list(e),
        }
        true
    }
    fn label(&self) -> String {
        t!("Versions").into()
    }
}

/// What to do with those that are selected is up to the buttons, so the list comes to them as well. `picked`: the numbers of those that are selected at first, or none for the one on screen.
pub fn versions_sheet(app: &Rc<App>, session: &Session, model: &ArchiveModel, picked: &[u32]) -> Rc<Dialog> {
    let only_reads = app.only_reads();
    let (info, name, app) = (model.info(), name_of(&session.path), &Rc::downgrade(app));
    let next = when(app, |app: &App| app.new_version());
    if info.versions.is_empty() {
        let note = t!(
            "Add a version to save the current contents as version 1. Each new version stores only the changes. You \
                can open or extract any version."
        );
        let dialog = Dialog::new(t!("Versions of {}", name), note, Dialog::WIDTH);
        dialog.set_tag("versions-sheet");
        if !only_reads {
            dialog.add_button(t!("New version..."), Look::Accent, next).set_tag("new-version");
        }
        dialog.add_button(t!("Close"), Look::Plain, || {}).set_tag("cancel");
        return dialog;
    }
    let bytes = format::size(info.bytes_packed);
    let mut note = match info.versions.len() as u64 {
        1 => t!("1 version, {}.", bytes),
        n => t!("{} versions, {} total.", format::count(n), bytes),
    };
    if !info.flaw.is_empty() {
        note += &format!(" {}", words::of_any(&info.flaw));
    }
    let dialog = Dialog::new(t!("Versions of {}", name), note.clone(), 680.0);
    dialog.set_tag("versions-sheet");
    // an older one that is open cannot be changed, but all of them can still come and go
    let can_change = info.format == Format::Furl && !only_reads;
    let list = dialog.set_body(VersionList::new(&info.versions, info.version, can_change));
    dialog.set_first_focus(&*list);

    let me = Rc::downgrade(&list);
    let with = |action: fn(&App, &VersionList)| {
        let (app, list) = (app.clone(), me.clone());
        move || {
            if let (Some(app), Some(list)) = (app.upgrade(), list.upgrade()) {
                action(&app, &list);
            }
        }
    };
    let open = dialog.add_button(
        t!("Open"),
        Look::Accent,
        with(|app, list| {
            if let Some(version) = list.wanted() {
                app.show_version(version);
            }
        }),
    );
    let compare = dialog.add_staying_button(t!("Changes"), Look::Plain, || {});
    compare.may_say([t!("Changes"), t!("Cancel")]);
    // Large archives take a while. Then the line above the list says what is going on, and the button stops it.
    let say = {
        let (sheet, button) = (Rc::downgrade(&dialog), Rc::downgrade(&compare));
        Rc::new(move |comparing: bool| {
            if let (Some(sheet), Some(button)) = (sheet.upgrade(), button.upgrade()) {
                sheet.set_message(if comparing { t!("Comparing these versions...") } else { &note[..] });
                button.set_text(if comparing { t!("Cancel") } else { t!("Changes") });
            }
        })
    };
    let (us, rows, sheet, button) = (app.clone(), me.clone(), Rc::downgrade(&dialog), Rc::downgrade(&compare));
    compare.on_click(move || {
        let (Some(app), Some(list), Some(button)) = (us.upgrade(), rows.upgrade(), button.upgrade()) else { return };
        if app.comparing() {
            // a double click is no wish to stop
            if button.text() == t!("Cancel") {
                app.stop_comparing();
                say(false);
                list.notify();
            }
        } else if let Some((first, second)) = list.to_compare() {
            let say = say.clone();
            app.show_changes(first, second, list.chosen(), sheet.clone(), move || say(true));
        }
    });
    dialog.on_closed.set(when(app, |app: &App| app.stop_comparing()));
    let extract = dialog.add_button(
        t!("Unfurl to..."),
        Look::Plain,
        with(|app, list| {
            if let Some(version) = list.wanted() {
                app.extract_version(version);
            }
        }),
    );
    let delete = dialog.add_button(t!("Delete"), Look::Plain, with(|app, list| ask_to_delete(app, list.chosen())));
    delete.show(can_change);
    dialog.add_button(t!("Close"), Look::Plain, || {}).set_tag("cancel");
    let new = dialog.set_corner(Button::plain(t!("New version...")));
    new.show(can_change);
    let sheet = Rc::downgrade(&dialog);
    new.on_click(move || {
        if let Some(sheet) = sheet.upgrade() {
            sheet.close();
        }
        next();
    });
    for (button, tag, tip) in [
        (&open, "open-version", t!("Browse this version")),
        (&compare, "compare-versions", t!("Which files are different from the version before, or between two of them")),
        (&extract, "extract-version", t!("Extract this version to a folder")),
        (&delete, "delete-versions", ""),
        (&new, "new-version", t!("Save changes as a new version")),
    ] {
        button.set_tag(tag);
        button.set_tooltip(tip);
    }
    for (handler, button) in
        [(&list.open, &open), (&list.compare, &compare), (&list.extract, &extract), (&list.delete, &delete)]
    {
        let button = Rc::downgrade(button);
        handler.set(move || {
            if let Some(button) = button.upgrade() {
                button.invoke();
            }
        });
    }
    let (buttons, us) = ([&open, &compare, &extract, &delete].map(Rc::downgrade), app.clone());
    let changed = when(&me, move |list: &VersionList| {
        let [Some(open), Some(compare), Some(extract), Some(delete)] = [0, 1, 2, 3].map(|i| buttons[i].upgrade())
        else {
            return;
        };
        open.enable(list.wanted().is_some());
        compare.enable(list.to_compare().is_some() || us.upgrade().is_some_and(|app| app.comparing()));
        extract.enable(list.wanted().is_some());
        delete.enable(list.can_delete());
        let all = list.chosen().len() == list.count();
        delete.set_tooltip(&if all {
            words::of(ONE_STAYS).to_string()
        } else {
            words::with_keys("Delete selected versions", "Del")
        });
    });
    list.list.on_selection.set(changed);
    let wanted: Vec<usize> = (0..list.count()).filter(|&row| picked.contains(&list.rows[row].number)).collect();
    let shown = list.rows.iter().position(|v| v.number == list.shown).unwrap_or(0);
    let ends = [wanted.first(), wanted.last()].map(|row| row.copied().unwrap_or(shown));
    list.select_only(ends[0]);
    wanted.iter().for_each(|&row| list.picked.borrow_mut()[row] = true);
    // Shift goes on from there, as if they had just been selected
    ends.iter().for_each(|&row| list.set_focus_row(Some(row), false));
    list.notify();
    dialog
}

fn ask_to_delete(app: &App, numbers: Vec<u32>) {
    let title = match numbers[..] {
        [] => return,
        [one] => t!("Delete version {}?", one),
        _ => t!("Delete {} versions?", format::count(numbers.len() as u64)),
    };
    let note = t!("Files unique to the selected versions will be permanently deleted. Other versions won't change.");
    let me = app.weak();
    let delete = when(&me, move |app: &App| app.forget_versions(numbers.clone()));
    confirm(&app.ui, &title, note, (t!("Delete"), Look::Danger), t!("Cancel"), delete);
}
