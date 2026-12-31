//! The table of files inside an archive: sortable, resizable columns, any number of rows, multiple selection.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS;

use crate::base::format;
use crate::base::geom::*;
use crate::base::kinds::type_name;
use crate::base::words;
use crate::core::archive_model::{ArchiveModel, Column, NodeId, ROOT, Sort};
use crate::core::names::{Query, fold, visible_name};
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::{Align, Type};
use crate::gfx::theme::Tok;
use crate::ui::list::{List, ListState, RowLook};
use crate::ui::widget::*;

const ICON: f32 = 16.0;
const LEFT: f32 = 14.0;
const GAP: f32 = 10.0;
const LEAST_NAME: f32 = 210.0;
const RIGHT: f32 = 16.0;
pub const HEADER: f32 = 30.0;

#[derive(Clone, Copy)]
struct Col {
    id: Column,
    title: &'static str,
    width: f32,
    least: f32,
    number: bool,
    shown: bool,
    x: f32,
}
const fn col(id: Column, title: &'static str, width: f32, least: f32, number: bool) -> Col {
    Col { id, title, width, least, number, shown: true, x: 0.0 }
}
const COLUMNS: [Col; 6] = [
    col(Column::Name, "Name", 0.0, LEAST_NAME, false),
    col(Column::Size, "Size", 92.0, 64.0, true),
    col(Column::Packed, "Packed", 92.0, 64.0, true),
    col(Column::Saved, "Saved", 112.0, 92.0, true),
    col(Column::Modified, "Modified", 148.0, 80.0, false),
    col(Column::Type, "Type", 132.0, 70.0, false),
];

/// One bit per node.
#[derive(Clone, Default)]
struct Selection {
    bits: Vec<u64>,
    count: usize,
}
impl Selection {
    fn has(&self, id: NodeId) -> bool {
        self.bits[id as usize / 64] >> (id % 64) & 1 != 0
    }
    fn set(&mut self, id: NodeId, on: bool) {
        if self.has(id) != on {
            self.bits[id as usize / 64] ^= 1 << (id % 64);
            self.count = if on { self.count + 1 } else { self.count - 1 };
        }
    }
    fn clear(&mut self) {
        self.bits.fill(0);
        self.count = 0;
    }
}

/// The edge between two columns that is being moved.
#[derive(Clone, Copy)]
struct Resizing {
    column: usize,
    /// The one before it that is shown.
    before: usize,
    from: f32,
    width: f32,
    left: f32,
    /// With room to spare the name has a width of its own.
    name: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Totals {
    pub size: u64,
    pub files: u64,
}

pub struct ArchiveList {
    base: Base,
    list: ListState,
    model: RefCell<Option<Arc<ArchiveModel>>>,
    rows: RefCell<Vec<NodeId>>,
    searching: Cell<bool>,
    query: RefCell<Query>,
    columns: Cell<[Col; 6]>,
    sort: Cell<Sort>,
    drop_row: Cell<Option<usize>>,
    hot_column: Cell<Option<usize>>,
    down_column: Cell<Option<usize>>,
    resizing: Cell<Option<Resizing>>,
    /// On a very wide window the rest stays empty, as in Explorer.
    widest_name: Cell<f32>,
    /// All widths are for text that needs so much room.
    room: Cell<f32>,
    name_limited: Cell<bool>,
    selection: RefCell<Selection>,
    /// What was selected before the rubber band.
    band_base: RefCell<Selection>,

    pub on_sort: Handler<Sort>,
    pub on_widths: Handler,
    pub on_activate: Handler<NodeId>,
    /// `ROOT`: the empty area.
    pub on_menu: Handler<(NodeId, Point)>,
    pub on_drag: Handler,
}
impl ArchiveList {
    pub fn new() -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            list: ListState::new(32.0, true, false),
            model: RefCell::default(),
            rows: RefCell::default(),
            searching: Cell::default(),
            query: RefCell::default(),
            columns: Cell::new(COLUMNS),
            sort: Cell::default(),
            drop_row: Cell::default(),
            hot_column: Cell::default(),
            down_column: Cell::default(),
            resizing: Cell::default(),
            widest_name: Cell::new(860.0),
            room: Cell::new(1.0),
            name_limited: Cell::default(),
            selection: RefCell::default(),
            band_base: RefCell::default(),
            on_sort: Handler::default(),
            on_widths: Handler::default(),
            on_activate: Handler::default(),
            on_menu: Handler::default(),
            on_drag: Handler::default(),
        });
        let me: Weak<dyn List> = Rc::downgrade(&list) as _;
        list.set_up(me);
        list.set_tag("files");
        list
    }

    // ---- contents

    fn model(&self) -> Arc<ArchiveModel> {
        self.model.borrow().clone().expect("there are no rows without a model")
    }
    pub fn set_model(&self, model: Arc<ArchiveModel>) {
        // a rubber band that has begun before knows nothing of these rows
        self.lose_press();
        *self.band_base.borrow_mut() = Selection::default();
        *self.selection.borrow_mut() = Selection { bits: vec![0; model.len() / 64 + 1], count: 0 };
        *self.model.borrow_mut() = Some(model);
        self.rows.borrow_mut().clear();
        self.rows_changed(false);
    }
    /// The same nodes with another owner.
    pub fn swap_model(&self, same: Arc<ArchiveModel>) {
        *self.model.borrow_mut() = Some(same);
    }
    pub fn set_rows(&self, rows: Vec<NodeId>, searching: bool, query: Query, keep_scroll: bool) {
        // Follow the focused file to its new place when only the order changed.
        let focused = self.focus_row().and_then(|row| self.rows.borrow().get(row).copied());
        // What is selected can always be seen. Somebody may have clicked on one of the old rows while these were on their way.
        {
            let mut selection = self.selection.borrow_mut();
            let left: Vec<NodeId> = rows.iter().copied().filter(|&id| selection.has(id)).collect();
            if left.len() != selection.count {
                selection.clear();
                left.into_iter().for_each(|id| selection.set(id, true));
            }
        }
        *self.rows.borrow_mut() = rows;
        self.drop_row.set(None);
        self.searching.set(searching);
        *self.query.borrow_mut() = query;
        self.rows_changed(keep_scroll);
        if let Some(row) = focused.filter(|_| keep_scroll).and_then(|id| self.row_of(id)) {
            self.set_focus_row(Some(row), true);
        }
    }
    pub fn rows(&self) -> Vec<NodeId> {
        self.rows.borrow().clone()
    }
    pub fn node_at(&self, row: usize) -> NodeId {
        self.rows.borrow()[row]
    }
    pub fn row_of(&self, id: NodeId) -> Option<usize> {
        self.rows.borrow().iter().position(|&r| r == id)
    }
    /// Outlined: a drop would go in there.
    pub fn set_drop_row(&self, row: Option<usize>) {
        if self.drop_row.replace(row) != row {
            self.repaint();
        }
    }

    // ---- selection

    pub fn selected_count(&self) -> usize {
        self.selection.borrow().count
    }
    /// In the order of the rows.
    pub fn selection(&self) -> Vec<NodeId> {
        let selection = self.selection.borrow();
        self.rows.borrow().iter().copied().filter(|&id| selection.has(id)).collect()
    }
    pub fn selection_totals(&self) -> Totals {
        let (mut t, model) = (Totals::default(), self.model());
        for (i, &word) in self.selection.borrow().bits.iter().enumerate() {
            let mut left = word;
            while left != 0 {
                let n = model.node(i as u32 * 64 + left.trailing_zeros());
                left &= left - 1;
                t.size += n.size;
                t.files += if n.folder { n.files.into() } else { 1 };
            }
        }
        t
    }

    // ---- columns

    pub fn sort(&self) -> Sort {
        self.sort.get()
    }
    pub fn set_sort(&self, sort: Sort) {
        self.sort.set(sort);
        self.repaint();
    }
    /// Of all columns but the name, and then how wide that may be. As they are in the normal look.
    pub fn set_widths(&self, widths: &[f32]) {
        self.room.set(1.0);
        let mut columns = COLUMNS;
        for (col, width) in columns[1..].iter_mut().zip(widths) {
            col.width = width.max(col.least);
        }
        self.columns.set(columns);
        if let Some(&name) = widths.get(columns.len() - 1) {
            self.widest_name.set(name.max(LEAST_NAME));
        }
        self.relayout();
    }
    pub fn widths(&self) -> Vec<f32> {
        let all = self.columns.get();
        all[1..].iter().map(|c| c.width).chain([self.widest_name.get()]).map(|w| w / self.room.get()).collect()
    }
    fn place_columns(&self) {
        let mut columns = self.columns.get();
        let room = self.ui().text().room();
        let by = room / self.room.replace(room);
        columns.iter_mut().for_each(|c| (c.width, c.least) = (c.width * by, c.least * by));
        self.widest_name.set(self.widest_name.get() * by);
        let least = LEAST_NAME * room;
        columns.iter_mut().for_each(|c| c.shown = true);
        let mut rest = self.rect().w - RIGHT - columns[1..].iter().map(|c| c.width).sum::<f32>();
        // Not enough room for the name (and its path, in search results): give up the least useful columns first.
        let wanted = if self.searching.get() { least + 130.0 } else { least };
        for i in [5, 4, 2, 3] {
            if rest >= wanted {
                break;
            }
            columns[i].shown = false;
            rest += columns[i].width;
        }
        let widest = self.widest_name.get();
        self.name_limited.set(rest > widest);
        columns[0].width = rest.clamp(least, widest.max(least));
        let mut x = 0.0;
        for c in columns.iter_mut().filter(|c| c.shown) {
            c.x = x;
            x += c.width;
        }
        self.columns.set(columns);
    }
    fn in_header(&self, p: Point) -> bool {
        let r = self.rect();
        p.y >= r.y && p.y < r.y + HEADER
    }
    fn column_at(&self, p: Point) -> Option<usize> {
        let x = p.x - self.rect().x;
        let fits = |c: &Col| c.shown && x >= c.x && x < c.x + c.width;
        self.columns.get().iter().position(fits).filter(|_| self.in_header(p))
    }
    /// The column whose left edge is here.
    fn edge_at(&self, p: Point) -> Option<usize> {
        let x = p.x - self.rect().x;
        let edge = |&i: &usize| {
            let c = &self.columns.get()[i];
            c.shown && (x - c.x).abs() <= 5.0
        };
        (1..COLUMNS.len()).find(edge).filter(|_| self.in_header(p))
    }
    fn resize_to(&self, r: Resizing, x: f32) {
        let mut columns = self.columns.get();
        if r.name {
            self.widest_name.set((r.left + x - r.from).max(LEAST_NAME * self.room.get()));
            return self.relayout();
        }
        // The edge belongs to both neighbours: what one gains the other gives. The name takes what is left.
        let (gives, takes) = (r.left - columns[r.before].least, r.width - columns[r.column].least);
        let by = (x - r.from).clamp(-gives.max(0.0), takes.max(0.0));
        columns[r.column].width = r.width - by;
        if r.before > 0 {
            columns[r.before].width = r.left + by;
        }
        self.columns.set(columns);
        self.relayout();
    }

    fn paint_header(&self, c: &Canvas) {
        let (r, sort) = (self.rect(), self.sort());
        for (i, col) in self.columns.get().iter().enumerate().filter(|(_, col)| col.shown) {
            let cell = rect(r.x + col.x, r.y, col.width, HEADER);
            let (hot, down) = (self.hot_column.get() == Some(i), self.down_column.get() == Some(i));
            if hot || down {
                c.fill(cell.inset_by(1.0, 2.0), c[if down { Tok::Surface3 } else { Tok::Surface2 }], 5.0);
            }
            if i > 0 {
                c.vline(cell.x, cell.y + 9.0, cell.bottom() - 9.0, c[Tok::LineStrong]);
            }
            let mut text = cell;
            text.cut_left(if i == 0 { LEFT } else { 10.0 }, 0.0);
            text.cut_right(if col.number { 12.0 } else { 6.0 }, 0.0);
            let sorted = sort.column == col.id;
            let style = if sorted { Type::CaptionStrong } else { Type::Caption }.aligned(if col.number {
                Align::End
            } else {
                Align::Start
            });
            let w = c.measure(words::of(col.title), style).w;
            c.text(text, words::of(col.title), style, c[if sorted || hot { Tok::Text1 } else { Tok::Text2 }]);
            if sorted {
                let x = if col.number { text.right() - w - 16.0 } else { text.x + w + 4.0 };
                let arrow = if sort.descending { Icon::SortDown } else { Icon::SortUp };
                c.icon_sized(rect(x, cell.y, 12.0, cell.h), arrow, c[Tok::Text1], 8.0);
            }
        }
        c.hline(r.x, r.right(), r.y + HEADER - 1.0, c[Tok::Line]);
    }
    fn paint_name(&self, c: &Canvas, model: &ArchiveModel, id: NodeId, mut cell: Rect) {
        let n = model.node(id);
        cell.cut_left(LEFT, 0.0);
        let (icon, ink) = if n.folder { (Icon::FolderFill, c[Tok::Text2]) } else { (Icon::of(n.kind), c[n.kind]) };
        c.icon(cell.cut_left(ICON, GAP), icon, ink);
        cell.cut_right(12.0, 0.0);
        let name = visible_name(model.name(id));
        let wide = c.measure(&name, Type::Row).w;
        let searching = self.searching.get();
        // Found files also say where they are: the name first, then its folder in what is left.
        let text = if searching { cell.cut_left(room_for_name(wide, cell.w), 14.0) } else { cell };
        // Long names lose their middle, not their extension.
        let words = if wide <= text.w { name } else { c.text_engine.fit_middle(&name, Type::Row, text.w) };
        let found = if searching { self.query.borrow().highlight(&words) } else { None };
        if let Some(found) = found {
            let units = |s: &str| s.encode_utf16().count() as u32;
            let (at, length) = (units(&words[..found.start]), units(&words[found]));
            let shaped = c.text_engine.shape(&words, Type::Row, text.w);
            let (mut hits, mut count) = ([DWRITE_HIT_TEST_METRICS::default(); 4], 0);
            if let Some(layout) = &shaped.layout
                && unsafe { layout.HitTestTextRange(at, length, 0.0, 0.0, Some(&mut hits), &mut count) }.is_ok()
            {
                for hit in &hits[..count as usize] {
                    let mark = rect(text.x + hit.left - 1.0, cell.y + 7.0, hit.width + 2.0, cell.h - 14.0);
                    let strength = if c.theme.dark { 0.38 } else { 0.24 };
                    c.fill(mark.intersected(&text), c[Tok::Accent].alpha(strength), 3.0);
                }
            }
        }
        c.text(text, &words, Type::Row, c[Tok::Text1]);
        if searching && cell.w > 40.0 {
            let folder = c.text_engine.fit_middle(folder_of(model, id), Type::Caption, cell.w);
            c.text(cell, &folder, Type::Caption, c[Tok::Text2]);
        }
    }
}
/// Where it lies, for people.
fn folder_of(model: &ArchiveModel, id: NodeId) -> &str {
    let end = model.node(id).name_at as usize;
    if end == 0 { t!("root folder") } else { &model.path(id)[..end - 1] }
}
/// While somebody searches, the folder of a file stands behind its name, in what is left.
fn room_for_name(wide: f32, all: f32) -> f32 {
    wide.min((all * 0.55).max(all - 160.0))
}
impl List for ArchiveList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.rows.borrow().len()
    }
    fn row_tooltip(&self, row: usize) -> String {
        let (model, id, ui) = (self.model(), self.node_at(row), self.ui());
        let (name, room) = (visible_name(model.name(id)), self.columns.get()[0].width - LEFT - ICON - GAP - 12.0);
        let wide = ui.text().measure(&name, Type::Row).w;
        if !self.searching.get() {
            return if wide > room { name } else { String::new() };
        }
        let (text, folder) = (room_for_name(wide, room), folder_of(&model, id));
        let is_whole = wide <= text && ui.text().measure(folder, Type::Caption).w <= room - text - 14.0;
        if is_whole { String::new() } else { model.path(id).into() }
    }
    fn header_height(&self) -> f32 {
        HEADER
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let (model, id) = (self.model(), self.node_at(row));
        let n = model.node(id);
        let card = r.inset_by(4.0, 1.0);
        if look.selected {
            c.fill(card, c[if look.active { Tok::Surface3 } else { Tok::Surface2 }], 6.0);
            if look.hot {
                c.stroke(card, c[Tok::LineStrong], 6.0);
            }
            let mark = c[if look.active { Tok::Accent } else { Tok::Text3 }];
            c.fill(rect(card.x, r.y + 8.0, 3.0, r.h - 16.0), mark, 1.5);
        } else if look.hot {
            c.fill(card, c[Tok::Surface2], 6.0);
        }
        if look.ring {
            c.stroke_wide(card, c[Tok::Focus], 6.0, 2.0);
        }
        if self.drop_row.get() == Some(row) {
            c.fill(card, c[Tok::Accent].alpha(0.16), 6.0);
            c.stroke_wide(card, c[Tok::Accent], 6.0, 2.0);
        }
        let (quiet, number) = (c[Tok::Text2], Type::Row.end().tabular());
        let bytes = |v: u64| if n.folder && n.size == 0 { String::new() } else { format::size(v) };
        for col in self.columns.get().iter().filter(|col| col.shown) {
            let mut cell = rect(r.x + col.x, r.y, col.width, r.h);
            if col.id == Column::Name {
                self.paint_name(c, &model, id, cell);
                continue;
            }
            if col.number {
                cell.cut_right(12.0, 0.0);
            } else {
                cell.cut_left(10.0, 0.0);
            }
            match col.id {
                Column::Size => _ = c.text(cell, &bytes(n.size), number, quiet),
                Column::Packed => _ = c.text(cell, &bytes(n.packed), number, quiet),
                Column::Saved if n.size != 0 => {
                    let percent = format::saved_percent(n.size, n.packed);
                    c.text(cell.cut_right(34.0 * c.room(), 0.0), &format!("{percent}%"), number, quiet);
                    cell.cut_left(12.0, 0.0);
                    let track = cell.middle(cell.w.min(60.0), 4.0);
                    c.fill(track, c[Tok::Text3].alpha(0.28), 2.0);
                    let w = (track.w * percent as f32 / 100.0).max(if percent != 0 { 3.0 } else { 0.0 });
                    c.fill(rect(track.x, track.y, w, track.h), c[Tok::Good], 2.0);
                }
                Column::Modified => _ = c.text(cell, &format::date(n.modified), Type::Row.tabular(), quiet),
                Column::Type => {
                    let kind = if n.folder { t!("Folder").into() } else { type_name(model.name(id)) };
                    c.text(cell, &kind, Type::Row, quiet);
                }
                Column::Name | Column::Saved => {}
            }
        }
    }
    fn row_label(&self, row: usize) -> String {
        let (model, id) = (self.model(), self.node_at(row));
        let (n, name) = (model.node(id), visible_name(model.name(id)));
        if n.folder {
            return t!("{}, folder, {}", name, format::plural(n.files.into(), "file", "files"));
        }
        format!("{name}, {}, {}", type_name(model.name(id)), format::size(n.size))
    }
    fn find_prefix(&self, prefix: &str, from: usize) -> Option<usize> {
        let (model, rows) = (self.model(), self.rows.borrow());
        let want: Vec<char> = prefix.chars().map(fold).collect();
        let starts = |id: NodeId| {
            let mut name = model.name(id).chars().map(fold);
            want.iter().all(|&w| name.next() == Some(w))
        };
        let n = rows.len();
        (from..from + n).map(|i| i % n).find(|&row| starts(rows[row]))
    }
    fn activate(&self, row: usize) {
        self.on_activate.tell(&self.node_at(row));
    }
    fn row_menu(&self, row: Option<usize>, at: Point) {
        self.on_menu.tell(&(row.map_or(ROOT, |row| self.node_at(row)), at));
    }
    fn draggable_at(&self, row: usize, p: Point) -> bool {
        // On the icon or the name itself. The empty rest of the row starts a rubber band, as in Explorer.
        let room = self.columns.get()[0].width - LEFT - ICON - GAP;
        let name = self.ui().text().measure(self.model().name(self.node_at(row)), Type::Row).w;
        let x = p.x - self.rect().x;
        x >= LEFT && x <= LEFT + ICON + GAP + name.min(room)
    }
    fn begin_drag(&self) {
        self.on_drag.call();
    }

    fn selected(&self, row: usize) -> bool {
        self.selection.borrow().has(self.node_at(row))
    }
    fn select_only(&self, row: usize) {
        self.select_none();
        self.selection.borrow_mut().set(self.node_at(row), true);
    }
    fn toggle(&self, row: usize) {
        let on = self.selected(row);
        self.selection.borrow_mut().set(self.node_at(row), !on);
    }
    fn select_range(&self, from: usize, to: usize, additive: bool) {
        if !additive {
            self.select_none();
        }
        let (mut selection, rows) = (self.selection.borrow_mut(), self.rows.borrow());
        let end = from.max(to).min(rows.len() - 1);
        rows[from.min(to).min(end)..=end].iter().for_each(|&id| selection.set(id, true));
    }
    fn select_none(&self) {
        self.selection.borrow_mut().clear();
    }
    fn select_all(&self) {
        let mut selection = self.selection.borrow_mut();
        self.rows.borrow().iter().for_each(|&id| selection.set(id, true));
    }
    fn band_begin(&self, additive: bool) {
        if !additive {
            self.select_none();
        }
        *self.band_base.borrow_mut() = self.selection.borrow().clone();
    }
    fn band_to(&self, rows: Range<usize>) {
        let mut selection = self.band_base.borrow().clone();
        self.rows.borrow()[rows].iter().for_each(|&id| selection.set(id, true));
        *self.selection.borrow_mut() = selection;
    }
}
impl Widget for ArchiveList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn layout(&self) {
        self.place_columns();
        self.layout_list();
    }
    fn paint(&self, c: &Canvas) {
        self.paint_header(c);
        self.paint_list(c);
    }
    fn cursor(&self, p: Point) -> Cursor {
        let edge = self.resizing.get().is_some() || self.edge_at(p).is_some();
        if edge { Cursor::SizeWe } else { Cursor::Arrow }
    }
    fn mouse_move(&self, e: &MouseEvent) {
        if let Some(r) = self.resizing.get() {
            return self.resize_to(r, e.at.x);
        }
        if self.down_column.get().is_none() {
            let hot = self.column_at(e.at);
            if self.hot_column.replace(hot) != hot {
                self.repaint();
            }
        }
        self.move_in_list(e);
    }
    fn mouse_leave(&self) {
        self.hot_column.set(None);
        self.leave_list();
        self.repaint();
    }
    fn mouse_down(&self, e: &MouseEvent) -> bool {
        if e.at.y >= self.rect().y + HEADER {
            return self.press_in_list(e);
        }
        if e.right {
            return true;
        }
        if let Some(column) = self.edge_at(e.at) {
            let columns = self.columns.get();
            let before = (0..column).rev().find(|&i| i == 0 || columns[i].shown).unwrap_or(0);
            self.resizing.set(Some(Resizing {
                column,
                before,
                from: e.at.x,
                width: columns[column].width,
                left: columns[before].width,
                name: before == 0 && self.name_limited.get(),
            }));
        } else {
            self.down_column.set(self.column_at(e.at));
        }
        self.ui().capture(&self.this());
        self.repaint();
        true
    }
    fn mouse_up(&self, e: &MouseEvent) {
        if self.resizing.take().is_some() {
            self.ui().release();
            return self.on_widths.call();
        }
        let Some(column) = self.down_column.take() else { return self.release_in_list(e) };
        self.ui().release();
        self.repaint();
        if self.column_at(e.at) == Some(column) {
            let (id, sort) = (COLUMNS[column].id, self.sort());
            // First click on a number: biggest first, which is what one looks for.
            let numeric = matches!(id, Column::Size | Column::Packed | Column::Saved | Column::Modified);
            let descending = if sort.column == id { !sort.descending } else { numeric };
            self.on_sort.tell(&Sort { column: id, descending });
        }
    }
    fn mouse_lost(&self) {
        self.resizing.set(None);
        self.down_column.set(None);
        self.lose_press();
    }
    fn context_menu(&self, at: Option<Point>) -> bool {
        at.is_some_and(|p| p.y < self.rect().y + HEADER) || self.menu_in_list(at)
    }
    fn label(&self) -> String {
        t!("Files in the archive").into()
    }
}
