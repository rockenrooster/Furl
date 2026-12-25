//! The versions that an archive keeps: what there is, and what can be done with them.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};

use furl_engine::Version;

use super::dialogs::confirm;
use crate::base::format;
use crate::base::geom::*;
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
const ON_SCREEN: &str = "On screen";
pub const ONE_STAYS: &str = "One version has to stay";

/// "4,498 files, 101 MB", and what there is to say besides.
fn contents(v: &Version) -> String {
    let mut text = format!("{}, {}", format::plural(v.files.into(), "file", "files"), format::size(v.bytes));
    if v.left_out != 0 {
        text += &format!(", {} could not be read", format::count(v.left_out.into()));
    }
    if !v.comment.is_empty() {
        text += &format!(". {}", v.comment.replace(['\r', '\n'], " "));
    }
    text
}

/// What there was to read for it.
fn news(v: &Version) -> String {
    match v.read {
        0 => "nothing changed".into(),
        all if all == v.bytes => "everything new".into(),
        some => format!("{} changed", format::size(some)),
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
    /// It has a place, so that rows can be brought into view.
    placed: Cell<bool>,
    open: Handler,
    extract: Handler,
    delete: Handler,
}
impl VersionList {
    fn new(versions: &[Version], shown: u32) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            list: ListState::new(ROW, true, false),
            rows: versions.iter().rev().cloned().collect(),
            picked: RefCell::new(vec![false; versions.len()]),
            band_base: RefCell::default(),
            shown,
            placed: Cell::default(),
            open: Handler::default(),
            extract: Handler::default(),
            delete: Handler::default(),
        });
        list.set_up(list.me.clone());
        list.set_tag("version-list");
        list
    }
    /// The numbers of those that are selected.
    fn chosen(&self) -> Vec<u32> {
        let picked = self.picked.borrow();
        self.rows.iter().zip(&*picked).filter(|x| *x.1).map(|x| x.0.number).collect()
    }
    fn can_delete(&self) -> bool {
        (1..self.rows.len()).contains(&self.chosen().len())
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
        let mut line = r.inset_by(18.0, 0.0);
        c.text(line.cut_left(40.0, 14.0), &v.number.to_string(), Type::Heading.end().tabular(), c[Tok::Text2]);
        let mut words = line.middle(line.w, 38.0);
        let (mut upper, mut lower) = (words.cut_top(20.0, 0.0), words);
        let added = format!("{} added", format::size(v.added));
        c.text(upper.cut_right(120.0, 12.0), &added, Type::Row.end().tabular(), c[Tok::Text1]);
        let used = c.text(upper, &format::date(v.created), Type::RowStrong.tabular(), c[Tok::Text1]);
        if v.number == self.shown {
            let width = c.measure(ON_SCREEN, Type::Caption).w + 14.0;
            let chip = rect(upper.x + used + 10.0, upper.centre().y - 9.0, width, 18.0);
            c.stroke(chip, c[Tok::Accent], 9.0);
            c.text(chip, ON_SCREEN, Type::Caption.centre(), c[Tok::Accent]);
        }
        let ink = c[Tok::Text2];
        c.text(lower.cut_right(120.0, 12.0), &news(v), Type::Caption.end().tabular(), ink);
        if v.left_out != 0 {
            c.icon_sized(lower.cut_left(14.0, 6.0), Icon::Warning, c[Tok::Warn], 12.0);
        }
        c.text(lower, &contents(v), Type::Caption.tabular(), ink);
    }
    fn row_label(&self, row: usize) -> String {
        let v = &self.rows[row];
        let shown = if v.number == self.shown { ", on screen" } else { "" };
        let added = format::size(v.added);
        let when = format::date(v.created);
        format!("Version {}{shown}, {when}, {}, {}, {added} added", v.number, contents(v), news(v))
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
        let entries = vec![
            MenuItem::new("Open", Icon::OpenFile, run(|list| &list.open)).shortcut("Enter").enabled(one),
            MenuItem::new("Unfurl to...", Icon::Extract, run(|list| &list.extract))
                .help("Extract to a folder")
                .enabled(one),
            MenuItem::line(),
            MenuItem::new("Delete", Icon::Delete, run(|list| &list.delete))
                .shortcut("Del")
                .enabled(self.can_delete())
                .danger(),
        ];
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
        "Versions".into()
    }
}

/// What to do with those that are selected is up to the buttons, so the list comes to them as well.
pub fn versions_sheet(app: &Rc<App>, session: &Session, model: &ArchiveModel) -> Rc<Dialog> {
    let (info, name, app) = (model.info(), name_of(&session.path), &Rc::downgrade(app));
    let next = when(app, |app: &App| app.new_version());
    if info.versions.is_empty() {
        let note = "This archive keeps no versions so far. If you add one, what is in it now stays as the first version. \
                    Each new one only takes what has changed, and you can look into all of them and extract them.";
        let dialog = Dialog::new(format!("Versions of {name}"), note, Dialog::WIDTH);
        dialog.set_tag("versions-sheet");
        dialog.add_button("New version...", Look::Accent, next).set_tag("new-version");
        dialog.add_button("Close", Look::Plain, || {}).set_tag("cancel");
        return dialog;
    }
    let count = format::plural(info.versions.len() as u64, "version takes", "versions take");
    let mut note = format!("{count} {} together.", format::size(info.bytes_packed));
    if info.damaged {
        note += " There is a newer one, but it is damaged.";
    }
    let dialog = Dialog::new(format!("Versions of {name}"), note, 620.0);
    dialog.set_tag("versions-sheet");
    let list = dialog.set_body(VersionList::new(&info.versions, info.version));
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
        "Open",
        Look::Accent,
        with(|app, list| {
            if let Some(version) = list.wanted() {
                app.show_version(version);
            }
        }),
    );
    let extract = dialog.add_button(
        "Unfurl to...",
        Look::Plain,
        with(|app, list| {
            if let Some(version) = list.wanted() {
                app.extract_version(version);
            }
        }),
    );
    let delete = dialog.add_button("Delete", Look::Plain, with(|app, list| ask_to_delete(app, list.chosen())));
    dialog.add_button("Close", Look::Plain, || {}).set_tag("cancel");
    let new = dialog.set_corner(Button::plain("New version..."));
    let sheet = Rc::downgrade(&dialog);
    new.on_click(move || {
        if let Some(sheet) = sheet.upgrade() {
            sheet.close();
        }
        next();
    });
    for (button, tag, tip) in [
        (&open, "open-version", "Look into it"),
        (&extract, "extract-version", "Extract what it has to a folder"),
        (&delete, "delete-versions", ""),
        (&new, "new-version", "Add what has changed since the last one"),
    ] {
        button.set_tag(tag);
        button.set_tooltip(tip);
    }
    for (handler, button) in [(&list.open, &open), (&list.extract, &extract), (&list.delete, &delete)] {
        let button = Rc::downgrade(button);
        handler.set(move || {
            if let Some(button) = button.upgrade() {
                button.invoke();
            }
        });
    }
    let buttons = [&open, &extract, &delete].map(Rc::downgrade);
    let changed = when(&me, move |list: &VersionList| {
        let [Some(open), Some(extract), Some(delete)] = [0, 1, 2].map(|i| buttons[i].upgrade()) else { return };
        open.enable(list.wanted().is_some());
        extract.enable(list.wanted().is_some());
        delete.enable(list.can_delete());
        let all = list.chosen().len() == list.count();
        delete.set_tooltip(if all { ONE_STAYS } else { "Take them out of the archive  (Del)" });
    });
    list.list.on_selection.set(changed);
    let shown = list.rows.iter().position(|v| v.number == list.shown).unwrap_or(0);
    list.select_only(shown);
    list.set_focus_row(Some(shown), false);
    list.notify();
    dialog
}

fn ask_to_delete(app: &App, numbers: Vec<u32>) {
    let title = match numbers[..] {
        [] => return,
        [one] => format!("Delete version {one}?"),
        _ => format!("Delete {} versions?", format::count(numbers.len() as u64)),
    };
    let note =
        "Files that no other version has are gone then. The other versions stay as they are. This cannot be undone.";
    let me = app.weak();
    let delete = when(&me, move |app: &App| app.forget_versions(numbers.clone()));
    confirm(&app.ui, &title, note, ("Delete", Look::Danger), "Cancel", delete);
}
