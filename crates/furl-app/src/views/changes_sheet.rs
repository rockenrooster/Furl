//! What is different in one version of an archive from another one.
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use furl_engine::{Archive, Change, Result, StopToken, Version, differences};

use crate::base::format;
use crate::base::geom::*;
use crate::core::app::App;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::{TextEngine, Type};
use crate::gfx::theme::Tok;
use crate::ui::controls::{Look, Segmented};
use crate::ui::dialog::Dialog;
use crate::ui::list::{List, ListState, RowLook};
use crate::ui::widget::*;

const ROW: f32 = 32.0;
/// More than these scroll.
const MOST_ROWS: usize = 12;

struct Row {
    change: Change,
    folder: bool,
    path: String,
    /// Where it was before, or how large.
    before: String,
    size: u64,
}

/// What has become of the files, ready to be shown. Made in another thread.
pub struct Changes {
    from: Version,
    to: Version,
    rows: Vec<Row>,
}
impl Changes {
    pub fn between(before: &dyn Archive, after: &dyn Archive, stop: &StopToken) -> Result<Self> {
        let version = |a: &dyn Archive| {
            let i = a.info();
            i.versions.iter().find(|v| v.number == i.version).cloned().unwrap_or_default()
        };
        let (old, new) = (before.entries(), after.entries());
        let row = |d: &furl_engine::Difference| {
            let (was, is) = (d.before.map(|i| &old[i as usize]), d.after.map(|i| &new[i as usize]));
            let e = is.or(was)?;
            let before = match (d.change, was) {
                (Change::Changed, Some(was)) if was.size != e.size => t!("{} before", format::size(was.size)),
                (Change::Moved, Some(was)) => t!("from {}", was.path),
                _ => String::new(),
            };
            Some(Row { change: d.change, folder: e.is_folder(), path: e.path.clone(), before, size: e.size })
        };
        let rows = differences(before, after, stop)?.iter().filter_map(row).collect();
        Ok(Self { from: version(before), to: version(after), rows })
    }
    /// "4 new", "1 gone", and what that is about.
    fn counts(&self) -> Vec<(Change, String)> {
        let count = |change: Change| self.rows.iter().filter(|r| r.change == change).count() as u64;
        let mut all = Vec::new();
        for (change, text) in [
            (Change::New, t!("{} new", format::count(count(Change::New)))),
            (Change::Changed, t!("{} changed", format::count(count(Change::Changed)))),
            (Change::Moved, t!("{} moved", format::count(count(Change::Moved)))),
            (Change::Gone, t!("{} gone", format::count(count(Change::Gone)))),
        ] {
            if count(change) != 0 {
                all.push((change, text));
            }
        }
        all
    }
}

fn word(change: Change) -> &'static str {
    match change {
        Change::New => t!("New"),
        Change::Changed => t!("Changed"),
        Change::Moved => t!("Moved"),
        Change::Gone => t!("Gone"),
    }
}

/// Where things go in a row.
struct Places {
    sign: Rect,
    word: Rect,
    path: Rect,
    before: Rect,
    size: Rect,
}
impl Places {
    fn of(text: &TextEngine, r: Rect, x: &Row) -> Self {
        let (mut line, room) = (r.inset_by(14.0, 0.0), text.room());
        let sign = line.cut_left(16.0, 8.0);
        let word = line.cut_left(64.0 * room, 8.0);
        let size = if x.folder { Rect::default() } else { line.cut_right(74.0 * room, 12.0) };
        let mut before = Rect::default();
        if !x.before.is_empty() {
            let wanted = text.measure(&x.before, Type::Caption).w + 2.0;
            before = line.cut_right(wanted.min(line.w * 0.45), 12.0);
        }
        Self { sign, word, path: line, before, size }
    }
}

pub struct ChangeList {
    base: Base,
    list: ListState,
    rows: Vec<Row>,
    /// Those on the screen, as somebody may only want to see the new ones.
    shown: RefCell<Vec<u32>>,
}
impl ChangeList {
    fn new(rows: Vec<Row>) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            list: ListState::new(ROW, false, false),
            shown: RefCell::new((0..rows.len() as u32).collect()),
            rows,
        });
        let me: Weak<dyn List> = Rc::downgrade(&list) as _;
        list.set_up(me);
        list.set_tag("change-list");
        list
    }
    /// None: all of them.
    fn show_only(&self, change: Option<Change>) {
        let is_one = |x: &Row| change.is_none_or(|change| x.change == change);
        *self.shown.borrow_mut() = (0..).zip(&self.rows).filter(|(_, x)| is_one(x)).map(|(i, _)| i).collect();
        self.select_none();
        self.rows_changed(false);
    }
    fn at(&self, row: usize) -> &Row {
        &self.rows[self.shown.borrow()[row] as usize]
    }
}
impl List for ChangeList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.shown.borrow().len()
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let x = self.at(row);
        let card = r.inset_by(4.0, 1.0);
        if look.hot || look.selected {
            c.fill(card, c[if look.selected { Tok::Surface3 } else { Tok::Surface2 }], 6.0);
        }
        if look.ring {
            c.stroke_wide(card, c[Tok::Focus], 6.0, 2.0);
        }
        let (icon, colour) = match x.change {
            Change::New => (Icon::Add, Tok::Good),
            Change::Changed => (Icon::Edit, Tok::Warn),
            Change::Moved => (Icon::Forward, Tok::Accent),
            Change::Gone => (Icon::Delete, Tok::Bad),
        };
        let (p, quiet) = (Places::of(c.text_engine, r, x), c[Tok::Text2]);
        c.icon_sized(p.sign, icon, c[colour], 13.0);
        c.text(p.word, word(x.change), Type::Row, quiet);
        if !x.folder {
            c.text(p.size, &format::size(x.size), Type::Row.end().tabular(), quiet);
        }
        if !x.before.is_empty() {
            let before = c.text_engine.fit_middle(&x.before, Type::Caption, p.before.w);
            c.text(p.before, &before, Type::Caption.end(), quiet);
        }
        // the end of a path says more than its middle
        let ink = c[if x.change == Change::Gone { Tok::Text2 } else { Tok::Text1 }];
        c.text(p.path, &c.text_engine.fit_middle(&x.path, Type::Row, p.path.w), Type::Row, ink);
    }
    fn row_tooltip(&self, row: usize) -> String {
        let (x, ui) = (self.at(row), self.ui());
        let (text, p) = (ui.text(), Places::of(ui.text(), self.row_rect(row), x));
        let is_cut = |words: &str, kind, place: Rect| text.measure(words, kind).w > place.w;
        match (is_cut(&x.path, Type::Row, p.path), is_cut(&x.before, Type::Caption, p.before)) {
            (false, false) => String::new(),
            _ if x.before.is_empty() => x.path.clone(),
            _ => format!("{}\n{}", x.path, x.before),
        }
    }
    fn row_label(&self, row: usize) -> String {
        let x = self.at(row);
        let mut text = format!("{}, {}", word(x.change), x.path);
        if !x.folder {
            text += &format!(", {}", format::size(x.size));
        }
        if !x.before.is_empty() {
            text += &format!(", {}", x.before);
        }
        text
    }
}
impl Widget for ChangeList {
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
        self.layout_list();
    }
    fn paint(&self, c: &Canvas) {
        c.fill(self.rect(), c[if c.theme.dark { Tok::Bg } else { Tok::Surface1 }], 8.0);
        c.stroke(self.rect(), c[Tok::Line], 8.0);
        self.paint_list(c);
    }
    fn label(&self) -> String {
        t!("Changes").into()
    }
}

/// The list, and above it what to show of it if there is a choice. It stays as high as it is with all of them.
struct ChangesBody {
    base: Base,
    choice: Option<Rc<Segmented>>,
    list: Rc<ChangeList>,
}
impl ChangesBody {
    const CHOICE: f32 = 32.0;
    const GAP: f32 = 10.0;

    fn new(counts: Vec<(Change, String)>, rows: Vec<Row>) -> Rc<Self> {
        let all = t!("All {}", format::count(rows.len() as u64));
        let list = ChangeList::new(rows);
        let choice = (counts.len() > 1).then(|| {
            let texts: Vec<&str> = [&all[..]].into_iter().chain(counts.iter().map(|x| &x.1[..])).collect();
            let choice = Segmented::new(t!("Show"), &texts);
            choice.set_tag("show-changes");
            let kinds: Vec<Change> = counts.iter().map(|x| x.0).collect();
            let show = move |list: &ChangeList, &i: &usize| list.show_only(i.checked_sub(1).map(|i| kinds[i]));
            choice.on_change.set_with(when_told(&Rc::downgrade(&list), show));
            choice
        });
        let body = Rc::new_cyclic(|me: &Weak<Self>| Self { base: Base::new(me), choice, list });
        if let Some(choice) = &body.choice {
            body.add(choice.clone());
        }
        body.add(body.list.clone());
        body
    }
}
impl Widget for ChangesBody {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let above = if self.choice.is_some() { Self::CHOICE + Self::GAP } else { 0.0 };
        size(max_width, above + self.list.rows.len().min(MOST_ROWS) as f32 * ROW + 8.0)
    }
    fn layout(&self) {
        let mut r = self.rect();
        if let Some(choice) = &self.choice {
            let line = r.cut_top(Self::CHOICE, Self::GAP);
            choice.place(rect(line.x, line.y, choice.measure(line.w).w.min(line.w), line.h));
        }
        self.list.place(r);
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
}

/// `picked`: what was selected in the list of versions, for whoever goes back to it.
pub fn changes_sheet(app: &Weak<App>, changes: Changes, picked: Vec<u32>) -> Rc<Dialog> {
    let (from, to) = (changes.from.number, changes.to.number);
    let when_made = format::date(changes.from.created);
    let counts = changes.counts();
    let note = match &counts[..] {
        [] => t!("No file is different from version {} of {}.", from, when_made),
        [one] => t!("Since version {} of {}: {}.", from, when_made, one.1),
        // the list says how many of each
        _ => t!("Compared with version {} of {}.", from, when_made),
    };
    let dialog = Dialog::new(t!("Changes in version {}", to), note, 720.0);
    dialog.set_tag("changes-sheet");
    if !changes.rows.is_empty() {
        let body = dialog.set_body(ChangesBody::new(counts, changes.rows));
        dialog.set_first_focus(&*body.list);
    }
    dialog.add_button(t!("Close"), Look::Accent, || {}).set_tag("cancel");
    dialog
        .add_button(t!("Versions"), Look::Plain, when(app, move |app: &App| app.show_versions_with(&picked)))
        .set_tag("back-to-versions");
    dialog
}
