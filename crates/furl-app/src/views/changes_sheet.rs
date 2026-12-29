//! What is different in one version of an archive from another one.
use std::rc::{Rc, Weak};

use furl_engine::{Archive, Change, Result, Version, differences};

use crate::base::format;
use crate::base::geom::*;
use crate::core::app::App;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::controls::Look;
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
    pub fn between(before: &dyn Archive, after: &dyn Archive) -> Result<Self> {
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
        let rows = differences(old, new)?.iter().filter_map(row).collect();
        Ok(Self { from: version(before), to: version(after), rows })
    }
    /// "4 new, 1 gone"
    fn counts(&self) -> String {
        let count = |change: Change| self.rows.iter().filter(|r| r.change == change).count() as u64;
        let mut all = Vec::new();
        for (change, text) in [
            (Change::New, t!("{} new", format::count(count(Change::New)))),
            (Change::Changed, t!("{} changed", format::count(count(Change::Changed)))),
            (Change::Moved, t!("{} moved", format::count(count(Change::Moved)))),
            (Change::Gone, t!("{} gone", format::count(count(Change::Gone)))),
        ] {
            if count(change) != 0 {
                all.push(text);
            }
        }
        all.join(", ")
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

pub struct ChangeList {
    base: Base,
    list: ListState,
    rows: Vec<Row>,
}
impl ChangeList {
    fn new(rows: Vec<Row>) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            list: ListState::new(ROW, false, false),
            rows,
        });
        let me: Weak<dyn List> = Rc::downgrade(&list) as _;
        list.set_up(me);
        list.set_tag("change-list");
        list
    }
}
impl List for ChangeList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.rows.len()
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let x = &self.rows[row];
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
        let (mut line, room) = (r.inset_by(14.0, 0.0), c.room());
        c.icon_sized(line.cut_left(16.0, 8.0), icon, c[colour], 13.0);
        c.text(line.cut_left(64.0 * room, 8.0), word(x.change), Type::Row, c[Tok::Text2]);
        if !x.folder {
            let size = line.cut_right(74.0 * room, 12.0);
            c.text(size, &format::size(x.size), Type::Row.end().tabular(), c[Tok::Text2]);
        }
        if !x.before.is_empty() {
            let wanted = c.measure(&x.before, Type::Caption).w + 2.0;
            let place = line.cut_right(wanted.min(line.w * 0.45), 12.0);
            c.text(
                place,
                &c.text_engine.fit_middle(&x.before, Type::Caption, place.w),
                Type::Caption.end(),
                c[Tok::Text2],
            );
        }
        // the end of a path says more than its middle
        let ink = c[if x.change == Change::Gone { Tok::Text2 } else { Tok::Text1 }];
        c.text(line, &c.text_engine.fit_middle(&x.path, Type::Row, line.w), Type::Row, ink);
    }
    fn row_label(&self, row: usize) -> String {
        let x = &self.rows[row];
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

pub fn changes_sheet(app: &Weak<App>, changes: Changes) -> Rc<Dialog> {
    let (from, to) = (changes.from.number, changes.to.number);
    let when_made = |v: &Version| format::date(v.created);
    let counts = changes.counts();
    let note = if counts.is_empty() {
        t!("No file is different from version {} of {}.", from, when_made(&changes.from))
    } else {
        t!("Since version {} of {}: {}.", from, when_made(&changes.from), counts)
    };
    let dialog = Dialog::new(t!("Changes in version {}", to), note, 720.0);
    dialog.set_tag("changes-sheet");
    if !changes.rows.is_empty() {
        let list = dialog.set_body(ChangeList::new(changes.rows));
        dialog.set_first_focus(&*list);
    }
    dialog.add_button(t!("Close"), Look::Accent, || {}).set_tag("cancel");
    dialog
        .add_button(t!("Versions"), Look::Plain, when(app, |app: &App| app.show_versions()))
        .set_tag("back-to-versions");
    dialog
}
