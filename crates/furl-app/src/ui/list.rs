//! A virtual list: only rows on screen are ever touched, so a million of them cost the same as twenty. Lists say how many rows
//! there are, how to paint one, and keep the selection.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};

use super::anim::Glide;
use super::controls::ScrollBar;
use super::widget::*;
use crate::base::geom::*;
use crate::gfx::canvas::Canvas;
use crate::gfx::theme::Tok;

const DRAG_DISTANCE: f32 = 5.0;
const TYPE_SECONDS: f64 = 1.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct RowLook {
    /// The pointer is over it.
    pub hot: bool,
    pub selected: bool,
    /// Keyboard focus.
    pub ring: bool,
    /// The list has the focus; an unfocused selection is quieter.
    pub active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Press {
    #[default]
    None,
    Waiting,
    Band,
}

/// What every list has.
pub struct ListState {
    bar: Rc<ScrollBar>,
    scroll: Cell<Glide>,
    row_height: f32,
    /// Ctrl, Shift and rubber band.
    multi: bool,
    /// Rows act like links.
    click_opens: bool,
    hot: Cell<Option<usize>>,
    focus_row: Cell<Option<usize>>,
    anchor: Cell<Option<usize>>,
    single: Cell<Option<usize>>,
    press_row: Cell<Option<usize>>,
    press: Cell<Press>,
    press_at: Cell<Point>,
    band_at: Cell<Point>,
    /// Where the band started, in list coordinates.
    band_origin: Cell<f64>,
    select_on_up: Cell<bool>,
    may_drag: Cell<bool>,
    typed: RefCell<String>,
    typed_at: Cell<f64>,
    pub on_selection: Handler,
}
impl ListState {
    pub fn row_height(&self) -> f32 {
        self.row_height
    }
    pub fn new(row_height: f32, multi: bool, click_opens: bool) -> Self {
        Self {
            bar: ScrollBar::new(),
            scroll: Cell::new(Glide::new(20.0)),
            row_height,
            multi,
            click_opens,
            hot: Cell::default(),
            focus_row: Cell::default(),
            anchor: Cell::default(),
            single: Cell::default(),
            press_row: Cell::default(),
            press: Cell::default(),
            press_at: Cell::default(),
            band_at: Cell::default(),
            band_origin: Cell::default(),
            select_on_up: Cell::default(),
            may_drag: Cell::default(),
            typed: RefCell::default(),
            typed_at: Cell::default(),
            on_selection: Handler::default(),
        }
    }
    fn high(&self) -> f64 {
        self.row_height.into()
    }
}

/// Everything that is not for others to say has a name that no widget uses, so that lists can say it differently and still
/// call it.
pub trait List: Widget {
    // ---- to implement

    fn list(&self) -> &ListState;
    fn count(&self) -> usize;
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook);
    /// For screen readers.
    fn row_label(&self, row: usize) -> String;
    fn find_prefix(&self, _prefix: &str, _from: usize) -> Option<usize> {
        None
    }
    /// What a row had to shorten, in full. It shows beside the pointer.
    fn row_tooltip(&self, _row: usize) -> String {
        String::new()
    }
    /// Double click, Enter.
    fn activate(&self, _row: usize) {}
    fn row_menu(&self, _row: Option<usize>, _at: Point) {}
    /// True where a press on the row starts dragging it out instead of a rubber band.
    fn draggable_at(&self, _row: usize, _p: Point) -> bool {
        false
    }
    fn begin_drag(&self) {}
    fn header_height(&self) -> f32 {
        0.0
    }

    // ---- selection. These keep one row at most.

    fn selected(&self, row: usize) -> bool {
        self.list().single.get() == Some(row)
    }
    fn select_only(&self, row: usize) {
        self.list().single.set(Some(row));
    }
    fn toggle(&self, row: usize) {
        let single = &self.list().single;
        single.set(if single.get() == Some(row) { None } else { Some(row) });
    }
    fn select_range(&self, _from: usize, to: usize, _additive: bool) {
        self.select_only(to);
    }
    fn select_none(&self) {
        self.list().single.set(None);
    }
    fn select_all(&self) {}
    fn band_begin(&self, _additive: bool) {}
    /// These rows lie in the rubber band.
    fn band_to(&self, _rows: Range<usize>) {}

    // ---- what they get

    /// To be called once, when the list has been made.
    fn set_up(&self, me: Weak<dyn List>) {
        let bar = &self.list().bar;
        self.adopt(bar.clone(), usize::MAX);
        bar.on_scroll.set_with(when_told::<dyn List, f64>(&me, |list, &to| list.scroll_to(to, true)));
        bar.on_page.set_with(when_told::<dyn List, f64>(&me, |list, &by| {
            let page = f64::from(list.body().h) * 0.9;
            list.scroll_to(list.list().scroll.get().target() + by * page, false);
        }));
    }
    /// After the model has changed.
    fn rows_changed(&self, keep_scroll: bool) {
        let (s, n) = (self.list(), self.count());
        if !keep_scroll {
            self.glide(&|scroll| scroll.snap(0.0));
        }
        for row in [&s.focus_row, &s.anchor, &s.single] {
            row.set(row.get().filter(|&r: &usize| r < n));
        }
        s.hot.set(None);
        self.relayout();
    }
    fn focus_row(&self) -> Option<usize> {
        self.list().focus_row.get()
    }
    fn hot_row(&self) -> Option<usize> {
        self.list().hot.get()
    }
    fn set_focus_row(&self, row: Option<usize>, reveal_it: bool) {
        let s = self.list();
        s.focus_row.set(row);
        s.anchor.set(s.anchor.get().or(row));
        if let Some(row) = row.filter(|_| reveal_it) {
            self.reveal_row(row, false);
        }
        self.repaint();
    }
    fn glide(&self, f: &dyn Fn(&mut Glide)) {
        let scroll = &self.list().scroll;
        let mut glide = scroll.get();
        f(&mut glide);
        scroll.set(glide);
    }
    /// Where rows are drawn.
    fn body(&self) -> Rect {
        let mut r = self.rect();
        r.cut_top(self.header_height(), 0.0);
        r
    }
    fn scroll_range(&self) -> f64 {
        (self.count() as f64 * self.list().high() - f64::from(self.body().h)).max(0.0)
    }
    fn scroll_offset(&self) -> f64 {
        self.list().scroll.get().value()
    }
    fn update_bar(&self) {
        let (b, s) = (self.body(), self.list());
        s.bar.place(rect(b.right() - ScrollBar::WIDTH, b.y, ScrollBar::WIDTH, b.h));
        s.bar.set(self.count() as f64 * s.high(), b.h.into(), self.scroll_offset());
    }
    fn scroll_to(&self, to: f64, at_once: bool) {
        let to = to.clamp(0.0, self.scroll_range());
        self.glide(&|scroll| if at_once { scroll.snap(to) } else { scroll.to(to) });
        self.update_bar();
        self.repaint();
    }
    fn reveal_row(&self, row: usize, at_once: bool) {
        let (s, view) = (self.list(), f64::from(self.body().h));
        let (top, mut to) = (row as f64 * s.high(), s.scroll.get().target());
        to = to.min(top);
        if top + s.high() > to + view {
            to = top + s.high() - view;
        }
        self.scroll_to(to, at_once);
    }
    fn row_at(&self, p: Point) -> Option<usize> {
        let b = self.body();
        let row = ((f64::from(p.y - b.y) + self.scroll_offset()) / self.list().high()) as usize;
        (b.contains(p) && row < self.count()).then_some(row)
    }
    fn row_rect(&self, row: usize) -> Rect {
        let (b, s) = (self.body(), self.list());
        rect(b.x, b.y + (row as f64 * s.high() - self.scroll_offset()) as f32, b.w, s.row_height)
    }
    fn visible_rows(&self) -> Range<usize> {
        let (top, high) = (self.scroll_offset(), self.list().high());
        let bottom = top + f64::from(self.body().h);
        let n = self.count();
        ((top / high).floor() as usize).min(n)..((bottom / high).ceil() as usize).min(n)
    }
    fn item_of(&self, row: usize) -> Item {
        if row >= self.count() {
            return Item::default();
        }
        Item {
            name: self.row_label(row),
            rect: self.row_rect(row).intersected(&self.body()),
            selected: self.selected(row),
            position: row + 1,
            count: self.count(),
            ..Default::default()
        }
    }
    fn select_row(&self, row: usize) {
        if row < self.count() {
            self.select_only(row);
            self.list().anchor.set(Some(row));
            self.set_focus_row(Some(row), true);
            self.notify();
        }
    }
    fn notify(&self) {
        self.list().on_selection.call();
        self.repaint();
    }

    // ---- what a list does as a widget

    fn layout_list(&self) {
        let scroll = self.list().scroll.get();
        self.scroll_to(scroll.target(), scroll.value() > self.scroll_range());
    }
    fn paint_list(&self, c: &Canvas) {
        let (s, before) = (self.list(), self.scroll_offset());
        let mut glide = s.scroll.get();
        if glide.step(c.now, 0.25) {
            c.request_frame();
        }
        s.scroll.set(glide);
        let band = s.press.get() == Press::Band;
        if self.scroll_offset() != before {
            self.update_bar();
            if band {
                self.band_update(s.band_at.get());
            }
        }
        if band {
            self.auto_scroll();
        }

        let (b, ui) = (self.body(), self.ui());
        {
            let _clip = c.clip(b);
            let focused = ui.has_focus(self.id());
            // A menu or dialog on top borrows the focus; what it is about should still look selected.
            let active = (focused || ui.modal()) && ui.active();
            let ring = focused && ui.active() && ui.focus_visible();
            for row in self.visible_rows() {
                let mut r = self.row_rect(row);
                r.y = c.snap(r.y);
                let look = RowLook {
                    hot: s.hot.get() == Some(row) && !band,
                    selected: self.selected(row),
                    ring: ring && self.focus_row() == Some(row),
                    active,
                };
                self.paint_row(c, row, r, look);
            }
            if band {
                let y0 = b.y + (s.band_origin.get() - self.scroll_offset()) as f32;
                let (from, to) = (s.press_at.get(), s.band_at.get());
                let r = rect(from.x.min(to.x), y0.min(to.y), (from.x - to.x).abs(), (y0 - to.y).abs());
                c.fill(r, c[Tok::Accent].alpha(0.14), 3.0);
                c.stroke(r, c[Tok::Accent].alpha(0.8), 3.0);
            }
        }
        if s.bar.visible() {
            s.bar.paint(c);
        }
    }
    fn leave_list(&self) {
        if self.list().hot.take().is_some() {
            self.repaint();
        }
    }
    fn move_in_list(&self, e: &MouseEvent) {
        let s = self.list();
        let from = s.press_at.get();
        if s.press.get() == Press::Waiting && (e.at.x - from.x).hypot(e.at.y - from.y) > DRAG_DISTANCE {
            if s.may_drag.get() && s.press_row.get().is_some() {
                s.press.set(Press::None);
                self.ui().release();
                return self.begin_drag();
            }
            if s.multi {
                s.press.set(Press::Band);
                s.select_on_up.set(false);
                s.band_origin.set(f64::from(from.y - self.body().y) + self.scroll_offset());
                self.band_begin(e.mods.ctrl || e.mods.shift);
            }
        }
        if s.press.get() == Press::Band {
            return self.band_update(e.at);
        }
        let row = self.row_at(e.at);
        if s.hot.replace(row) != row {
            self.set_tooltip(row.map_or_else(String::new, |row| self.row_tooltip(row)));
            self.ui().tooltip_again();
            self.repaint();
        }
    }
    fn band_update(&self, p: Point) {
        let (b, s, n) = (self.body(), self.list(), self.count());
        let at = point(p.x.clamp(b.x, b.right()), p.y.clamp(b.y - 40.0, b.bottom() + 40.0));
        s.band_at.set(at);
        let (here, origin) = (f64::from(at.y - b.y) + self.scroll_offset(), s.band_origin.get());
        let from = ((origin.min(here).max(0.0) / s.high()) as usize).min(n);
        let to = ((origin.max(here).max(0.0) / s.high()) as usize + 1).min(n).max(from);
        self.band_to(from..to);
        if to > from {
            s.focus_row.set(Some(if here < origin { from } else { to - 1 }));
        }
        self.notify();
    }
    fn auto_scroll(&self) {
        let (b, y) = (self.body(), self.list().band_at.get().y);
        let by = if y < b.y { y - b.y } else { (y - b.bottom()).max(0.0) };
        if by != 0.0 {
            self.scroll_to(self.list().scroll.get().target() + f64::from(by) * 0.5, false);
        }
    }
    fn press_in_list(&self, e: &MouseEvent) -> bool {
        self.ui().focus(Some(&self.this()), false);
        let (s, row) = (self.list(), self.row_at(e.at));
        s.press_row.set(row);
        s.press_at.set(e.at);
        let go_to = |row| {
            s.focus_row.set(Some(row));
            s.anchor.set(Some(row));
            self.notify();
        };
        if e.right {
            match row {
                None => {
                    self.select_none();
                    self.notify();
                }
                Some(row) if !self.selected(row) => {
                    self.select_only(row);
                    go_to(row);
                }
                _ => {}
            }
            return true;
        }
        s.select_on_up.set(false);
        let plain = !e.mods.ctrl && !e.mods.shift;
        match row {
            None if plain => {
                self.select_none();
                self.notify();
            }
            None => {}
            Some(row) if e.clicks == 2 && !s.click_opens && plain => {
                s.press.set(Press::None);
                self.activate(row);
                return true;
            }
            Some(row) => {
                if let Some(anchor) = s.anchor.get().filter(|_| e.mods.shift && s.multi) {
                    self.select_range(anchor, row, e.mods.ctrl);
                    s.focus_row.set(Some(row));
                    self.notify();
                } else {
                    if e.mods.ctrl && s.multi {
                        self.toggle(row);
                    } else if self.selected(row) && !s.click_opens {
                        // Wait for the button to come up: this may be the start of a drag of all of them.
                        s.select_on_up.set(true);
                    } else {
                        self.select_only(row);
                    }
                    go_to(row);
                }
            }
        }
        s.press.set(Press::Waiting);
        s.may_drag.set(row.is_some_and(|row| self.draggable_at(row, e.at)));
        self.ui().capture(&self.this());
        true
    }
    fn release_in_list(&self, e: &MouseEvent) {
        if e.right {
            return;
        }
        let s = self.list();
        let was = s.press.replace(Press::None);
        if self.ui().has_capture(self.id()) {
            self.ui().release();
        }
        let same = s.press_row.get().filter(|_| self.row_at(e.at) == s.press_row.get());
        if let Some(row) = same.filter(|_| was == Press::Waiting) {
            if s.select_on_up.get() {
                self.select_only(row);
                self.notify();
            }
            if s.click_opens {
                self.activate(row);
            }
        }
        self.repaint();
    }
    fn lose_press(&self) {
        self.list().press.set(Press::None);
        self.repaint();
    }
    fn wheel_over_list(&self, e: &WheelEvent) -> bool {
        let used = self.scroll_range() > 0.0 && e.dy != 0.0;
        if used {
            self.scroll_to(self.list().scroll.get().target() + f64::from(e.dy), e.precise);
        }
        used
    }
    fn menu_in_list(&self, at: Option<Point>) -> bool {
        let b = self.body();
        if let Some(p) = at {
            if b.contains(p) {
                self.row_menu(self.row_at(p), p);
            }
            return b.contains(p);
        }
        // From the keyboard: at the focused row, or for the list as a whole.
        match self.focus_row().filter(|&row| self.selected(row)) {
            None => self.row_menu(None, point(b.x + 48.0, b.y + 24.0)),
            Some(row) => {
                self.reveal_row(row, true);
                let r = self.row_rect(row);
                self.row_menu(Some(row), point(r.x + 48.0, r.bottom() - 6.0));
            }
        }
        true
    }
    fn focus_in_list(&self, on: bool) {
        let s = self.list();
        if on && self.ui().focus_visible() && self.count() > 0 {
            let row = self.focus_row().unwrap_or(self.visible_rows().start);
            s.focus_row.set(Some(row));
            self.reveal_row(row, false);
        }
        self.repaint();
    }
    fn move_to(&self, row: usize, mods: Mods) {
        let s = self.list();
        if mods.shift && s.multi {
            let anchor = s.anchor.get().or(self.focus_row()).unwrap_or(row);
            s.anchor.set(Some(anchor));
            self.select_range(anchor, row, mods.ctrl);
        } else if !mods.ctrl || !s.multi {
            self.select_only(row);
            s.anchor.set(Some(row));
        }
        s.focus_row.set(Some(row));
        self.reveal_row(row, false);
        self.notify();
        self.ui().focus_item_changed();
    }
    fn key_in_list(&self, e: &KeyEvent) -> bool {
        const A: u16 = key::of('A');
        let (s, n) = (self.list(), self.count());
        if e.mods.alt || n == 0 {
            return false;
        }
        let at = self.focus_row();
        let page = ((f64::from(self.body().h) / s.high()) as usize).saturating_sub(1).max(1);
        let to = match e.vk {
            key::DOWN => at.map_or(0, |at| (at + 1).min(n - 1)),
            key::UP => at.map_or(0, |at| at.saturating_sub(1)),
            key::PAGE_DOWN => at.map_or(0, |at| (at + page).min(n - 1)),
            key::PAGE_UP => at.map_or(0, |at| at.saturating_sub(page)),
            key::HOME => 0,
            key::END => n - 1,
            key::ENTER => {
                let Some(at) = at.filter(|_| !e.mods.ctrl && !e.repeat) else { return false };
                self.activate(at);
                return true;
            }
            key::SPACE => {
                // it may belong to a name that is being typed
                let typing = !s.typed.borrow().is_empty() && self.now() - s.typed_at.get() < TYPE_SECONDS;
                let Some(at) = at.filter(|_| !typing) else { return false };
                if e.mods.ctrl && s.multi {
                    self.toggle(at);
                } else {
                    self.select_only(at);
                }
                s.anchor.set(Some(at));
                self.notify();
                return true;
            }
            A if e.mods.ctrl && s.multi => {
                self.select_all();
                self.notify();
                return true;
            }
            _ => return false,
        };
        self.move_to(to, e.mods);
        true
    }
    fn type_in_list(&self, c: char) -> bool {
        if c.is_control() || self.count() == 0 {
            return false;
        }
        let s = self.list();
        let fresh = self.now() - s.typed_at.get() > TYPE_SECONDS;
        if fresh && c == ' ' {
            return false;
        }
        let typed = {
            let mut typed = s.typed.borrow_mut();
            if fresh {
                typed.clear();
            }
            // The same letter again steps through everything that starts with it.
            if !typed.chars().eq([c]) {
                typed.push(c);
            }
            typed.clone()
        };
        s.typed_at.set(self.now());
        let one = typed.chars().count() == 1;
        let from = self.focus_row().map_or(0, |row| row + usize::from(one));
        if let Some(row) = self.find_prefix(&typed, from) {
            self.move_to(row, Mods::default());
        }
        true
    }
}
