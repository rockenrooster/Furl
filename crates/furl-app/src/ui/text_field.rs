//! One-line text input: selection, clipboard, undo, word movement, passwords, input methods.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use windows::Win32::Graphics::DirectWrite::*;
use windows::core::BOOL;

use super::anim::{Fade, HOVER, Moves};
use super::groups::Groups;
use super::menu::{MenuItem, open_menu};
use super::widget::*;
use crate::base::geom::*;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::{Shaped, Type, UNLIMITED};
use crate::gfx::theme::Tok;

const RADIUS: f32 = 6.0;
const PAD: f32 = 10.0;
const DOT: &str = "\u{25CF}";

/// Places in the text are counted in UTF-16 units, as DirectWrite does.
#[derive(Clone, Default)]
pub(super) struct State {
    pub(super) text: Vec<u16>,
    pub(super) caret: usize,
    pub(super) anchor: usize,
}
impl State {
    pub(super) fn low(&self) -> usize {
        self.caret.min(self.anchor)
    }
    pub(super) fn high(&self) -> usize {
        self.caret.max(self.anchor)
    }
    pub(super) fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }
    fn is_word(&self, at: usize) -> bool {
        let unit = self.text[at];
        unit == u16::from(b'_') || char::from_u32(unit.into()).is_some_and(char::is_alphanumeric)
    }
}

/// First look at every key.
type OnKey = Rc<dyn Fn(&KeyEvent) -> bool>;

pub struct TextField {
    me: Weak<TextField>,
    base: Base,
    name: String,
    placeholder: RefCell<String>,
    now: RefCell<State>,
    icon: Cell<Icon>,
    password: Cell<bool>,
    revealed: Cell<bool>,
    clearable: Cell<bool>,
    error: Cell<bool>,
    dragging: Cell<bool>,
    hot_button: Cell<bool>,
    has_focus: Cell<bool>,
    caret_on: Cell<bool>,
    blinks: Cell<u32>,
    scroll: Cell<f32>,
    end_room: Cell<f32>,
    hover: Cell<Fade>,
    focus: Cell<Fade>,
    undo: RefCell<Vec<State>>,
    redo: RefCell<Vec<State>>,
    /// Consecutive typing is one undo step.
    typing: Cell<bool>,
    pub on_change: Handler<str>,
    /// When it is not set, Enter goes to the dialog.
    pub on_enter: Handler,
    on_key: RefCell<Option<OnKey>>,
    groups: Cell<Option<Groups>>,
    /// Only for a code: somebody has typed a letter that no code has, or has pasted something without a code in it, and then this is empty.
    pub on_strange: Handler<str>,
}
impl TextField {
    pub fn new(name: impl Into<String>, placeholder: impl Into<String>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            name: name.into(),
            placeholder: RefCell::new(placeholder.into()),
            now: RefCell::default(),
            icon: Cell::default(),
            password: Cell::default(),
            revealed: Cell::default(),
            clearable: Cell::default(),
            error: Cell::default(),
            dragging: Cell::default(),
            hot_button: Cell::default(),
            has_focus: Cell::default(),
            caret_on: Cell::new(true),
            blinks: Cell::default(),
            scroll: Cell::default(),
            end_room: Cell::default(),
            hover: Cell::default(),
            focus: Cell::default(),
            undo: RefCell::default(),
            redo: RefCell::default(),
            typing: Cell::default(),
            on_change: Handler::default(),
            on_enter: Handler::default(),
            on_key: RefCell::default(),
            groups: Cell::default(),
            on_strange: Handler::default(),
        })
    }
    pub fn text(&self) -> String {
        String::from_utf16_lossy(&self.now.borrow().text)
    }
    pub fn is_empty(&self) -> bool {
        self.now.borrow().text.is_empty()
    }
    pub fn set_text(&self, text: &str) {
        let text: Vec<u16> = text.encode_utf16().collect();
        if self.now.borrow().text == text {
            return;
        }
        let end = text.len();
        *self.now.borrow_mut() = State { text, caret: end, anchor: end };
        self.scroll.set(0.0);
        self.undo.borrow_mut().clear();
        self.redo.borrow_mut().clear();
        self.typing.set(false);
        self.repaint();
    }
    /// For a code. What is in there always looks like one from then on.
    pub fn set_groups(&self, groups: Groups) {
        self.groups.set(Some(groups));
    }
    pub fn set_icon(&self, icon: Icon) {
        self.icon.set(icon);
    }
    /// Dots, with an eye to show them.
    pub fn set_password(&self) {
        self.password.set(true);
    }
    /// A cross while there is text.
    pub fn set_clearable(&self) {
        self.clearable.set(true);
    }
    /// The owner puts a small control of its own over the right end; the text stops before it.
    pub fn set_end_room(&self, width: f32) {
        self.end_room.set(width);
    }
    pub fn set_error(&self, on: bool) {
        self.error.set(on);
        self.repaint();
    }
    pub fn on_key(&self, f: impl Fn(&KeyEvent) -> bool + 'static) {
        *self.on_key.borrow_mut() = Some(Rc::new(f));
    }
    pub fn select_all(&self) {
        self.select(0, usize::MAX);
    }
    /// In UTF-16 units.
    pub fn select(&self, from: usize, to: usize) {
        self.edit(|s| {
            s.anchor = from.min(s.text.len());
            s.caret = to.min(s.text.len());
        });
        self.touch();
    }

    fn edit<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.now.borrow_mut())
    }
    fn state(&self) -> State {
        self.now.borrow().clone()
    }
    fn hidden_text(&self) -> bool {
        self.password.get() && !self.revealed.get()
    }
    /// What is drawn: the text or dots.
    fn shown(&self) -> String {
        if self.hidden_text() { DOT.repeat(self.now.borrow().text.len()) } else { self.text() }
    }
    fn shaped(&self) -> Rc<Shaped> {
        self.ui().text().shape(&self.shown(), Type::Row.clipped(), UNLIMITED)
    }
    /// The eye or the cross, empty when absent.
    fn button_rect(&self) -> Rect {
        let wanted = (self.password.get() || self.clearable.get()) && !self.is_empty();
        if wanted { self.rect().cut_right(32.0, 0.0) } else { Rect::default() }
    }
    fn text_rect(&self) -> Rect {
        let mut r = self.rect().inset_by(PAD, 0.0);
        if self.icon.get().is_some() {
            r.cut_left(16.0, 8.0);
        }
        if self.password.get() || self.clearable.get() {
            r.cut_right(24.0, 0.0);
        }
        r.cut_right(self.end_room.get(), 0.0);
        r
    }
    fn x_of(&self, index: usize) -> f32 {
        let (mut x, mut y, mut m) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
        if let Some(layout) = &self.shaped().layout {
            _ = unsafe { layout.HitTestTextPosition(index as u32, false, &mut x, &mut y, &mut m) };
        }
        x
    }
    fn hit_text(&self, p: Point) -> usize {
        let shaped = self.shaped();
        let Some(layout) = &shaped.layout else { return 0 };
        let (mut trailing, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
        let x = p.x - self.text_rect().x + self.scroll.get();
        _ = unsafe { layout.HitTestPoint(x, shaped.height / 2.0, &mut trailing, &mut inside, &mut m) };
        let at = m.textPosition + if trailing.as_bool() { m.length } else { 0 };
        self.not_inside((at as usize).min(self.now.borrow().text.len()), false)
    }
    /// Behind dots nobody sees that a character takes two units. Half of one is nothing, least of all in a password.
    fn not_inside(&self, at: usize, forward: bool) -> usize {
        let is = |i: usize, half: std::ops::RangeInclusive<u16>| {
            self.now.borrow().text.get(i).is_some_and(|unit| half.contains(unit))
        };
        let inside = at != 0 && is(at - 1, 0xd800..=0xdbff) && is(at, 0xdc00..=0xdfff);
        if !inside {
            at
        } else if forward {
            at + 1
        } else {
            at - 1
        }
    }
    /// One visible character on.
    fn step(&self, from: usize, forward: bool) -> usize {
        self.not_inside(self.next_place(from, forward), forward)
    }
    fn next_place(&self, from: usize, forward: bool) -> usize {
        let end = self.now.borrow().text.len();
        if from == if forward { end } else { 0 } {
            return from;
        }
        let shaped = self.shaped();
        let mut clusters = vec![DWRITE_CLUSTER_METRICS::default(); end];
        let mut count = 0;
        let known = shaped
            .layout
            .as_ref()
            .is_some_and(|layout| unsafe { layout.GetClusterMetrics(Some(&mut clusters), &mut count) }.is_ok());
        if !known {
            return if forward { from + 1 } else { from - 1 };
        }
        let mut at = 0;
        for cluster in &clusters[..count as usize] {
            let next = at + usize::from(cluster.length);
            if if forward { next > from } else { next >= from } {
                return if forward { next } else { at };
            }
            at = next;
        }
        end
    }
    fn word(&self, mut at: usize, forward: bool) -> usize {
        let s = self.now.borrow();
        let end = s.text.len();
        if self.hidden_text() {
            return if forward { end } else { 0 };
        }
        for in_word in if forward { [true, false] } else { [false, true] } {
            if forward {
                while at < end && s.is_word(at) == in_word {
                    at += 1;
                }
            } else {
                while at > 0 && s.is_word(at - 1) == in_word {
                    at -= 1;
                }
            }
        }
        at
    }

    // ---- editing

    fn remember(&self) {
        let mut undo = self.undo.borrow_mut();
        undo.push(self.state());
        if undo.len() > 200 {
            undo.remove(0);
        }
        self.redo.borrow_mut().clear();
    }
    fn take_over(&self, new: State, strange: Option<char>) {
        let old = self.now.replace(new);
        if old.text == self.now.borrow().text {
            self.touch();
        } else {
            self.changed_text();
        }
        // behind what the change has to say
        if let Some(c) = strange {
            self.on_strange.tell(c.encode_utf8(&mut [0; 4]));
        }
    }
    /// From the clipboard, or from a program that fills in the field.
    fn paste(&self, text: &str) {
        let Some(groups) = self.groups.get() else { return self.replace_selection(text) };
        match groups.paste(&self.state(), text) {
            Ok((new, strange)) => self.take_over(new, strange),
            Err(()) => self.on_strange.tell(""),
        }
    }
    fn replace_selection(&self, with: &str) {
        if let Some(groups) = self.groups.get() {
            let (new, strange) = groups.put(&self.state(), with);
            return self.take_over(new, strange);
        }
        // one line only
        let line = with.split(['\r', '\n']).next().unwrap_or("");
        let clean: Vec<u16> = line.chars().filter(|c| !c.is_control()).collect::<String>().encode_utf16().collect();
        let changed = self.edit(|s| {
            let (from, to) = (s.low(), s.high());
            let changed = from != to || !clean.is_empty();
            s.caret = from + clean.len();
            s.anchor = s.caret;
            s.text.splice(from..to, clean);
            changed
        });
        if changed {
            self.changed_text();
        }
    }
    fn changed_text(&self) {
        self.touch();
        self.on_change.tell(&self.text());
    }
    fn move_to(&self, to: usize, extend: bool) {
        self.edit(|s| {
            s.caret = to;
            if !extend {
                s.anchor = to;
            }
        });
        self.typing.set(false);
        self.touch();
    }
    /// The caret is solid again, and stays in view.
    fn touch(&self) {
        let Some(ui) = self.try_ui() else { return };
        self.caret_on.set(true);
        self.blinks.set(0);
        let area = self.text_rect();
        let (room, x) = ((area.w - 2.0).max(10.0), self.x_of(self.now.borrow().caret));
        let mut scroll = self.scroll.get();
        if x - scroll > room {
            scroll = x - room;
        }
        scroll = scroll.min(x).clamp(0.0, (self.shaped().width - room).max(0.0));
        self.scroll.set(scroll);
        ui.host().caret_at(rect(area.x + x - scroll, self.rect().y + 7.0, 1.0, 18.0));
        if ui.has_focus(self.id()) {
            ui.cancel_timers(self.id());
            ui.after(ui.host().blink_seconds(), self.id(), when(&self.me, Self::blink));
        }
        self.repaint();
    }
    fn blink(&self) {
        // Like Windows itself: after a few seconds without typing the caret stays put and nothing wakes up any more.
        self.blinks.set(self.blinks.get() + 1);
        if self.blinks.get() >= 10 {
            self.caret_on.set(true);
        } else {
            self.caret_on.set(!self.caret_on.get());
            let ui = self.ui();
            ui.after(ui.host().blink_seconds(), self.id(), when(&self.me, Self::blink));
        }
        self.repaint();
    }
    /// Takes the selection away, or what lies between the caret and there.
    fn erase(&self, to: usize) {
        self.remember();
        if let Some(groups) = self.groups.get() {
            self.typing.set(false);
            return self.take_over(groups.erase(&self.state(), to), None);
        }
        self.edit(|s| {
            if !s.has_selection() {
                s.anchor = to;
            }
        });
        self.typing.set(false);
        self.replace_selection("");
    }
    fn go_back(&self, from: &RefCell<Vec<State>>, to: &RefCell<Vec<State>>) {
        let Some(state) = from.borrow_mut().pop() else { return };
        to.borrow_mut().push(self.now.replace(state));
        self.typing.set(false);
        self.changed_text();
    }
    fn shortcut(&self, vk: u16, shift: bool) -> bool {
        const A: u16 = key::of('A');
        const C: u16 = key::of('C');
        const X: u16 = key::of('X');
        const V: u16 = key::of('V');
        const Y: u16 = key::of('Y');
        const Z: u16 = key::of('Z');
        match vk {
            A => self.select_all(),
            C | X => {
                let s = self.state();
                if s.has_selection() && !self.password.get() {
                    let part = String::from_utf16_lossy(&s.text[s.low()..s.high()]);
                    self.ui().host().set_clipboard(&part);
                    if vk == X {
                        self.erase(0);
                    }
                }
            }
            V => {
                self.remember();
                self.typing.set(false);
                let text = self.ui().host().clipboard();
                self.paste(&text);
            }
            Z if !shift => self.go_back(&self.undo, &self.redo),
            Z | Y => self.go_back(&self.redo, &self.undo),
            _ => return false,
        }
        true
    }
}
impl Widget for TextField {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 32.0)
    }
    fn takes_mouse(&self) -> bool {
        true
    }
    fn focusable(&self) -> bool {
        true
    }
    fn focus_changed(&self, on: bool) {
        self.focus.go(if on { 1.0 } else { 0.0 }, self.now(), HOVER);
        // It is also told when only the ring around it comes or goes, as with the first arrow key. Whoever is typing must not lose their place then.
        let is_new = self.has_focus.replace(on) != on;
        if on {
            self.touch();
            if is_new && self.ui().focus_visible() && !self.dragging.get() {
                self.select_all();
            }
        } else {
            if let Some(ui) = self.try_ui() {
                ui.cancel_timers(self.id());
            }
            self.typing.set(false);
        }
        self.repaint();
    }
    fn character(&self, c: char) -> bool {
        if c.is_control() || !self.enabled() {
            return !c.is_control();
        }
        if !self.typing.get() || self.now.borrow().has_selection() {
            self.remember();
        }
        self.replace_selection(c.encode_utf8(&mut [0; 4]));
        self.typing.set(c != ' ');
        true
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        let on_key = self.on_key.borrow().clone();
        if on_key.is_some_and(|f| f(e)) {
            return true;
        }
        let Mods { ctrl, shift, alt } = e.mods;
        if alt {
            return false;
        }
        let s = self.state();
        let has = s.has_selection();
        let next = |forward| if ctrl { self.word(s.caret, forward) } else { self.step(s.caret, forward) };
        match e.vk {
            key::LEFT => self.move_to(if has && !shift { s.low() } else { next(false) }, shift),
            key::RIGHT => self.move_to(if has && !shift { s.high() } else { next(true) }, shift),
            key::HOME => self.move_to(0, shift),
            key::END => self.move_to(s.text.len(), shift),
            key::BACK => self.erase(next(false)),
            key::DELETE if !(shift && has) => self.erase(next(true)),
            key::ENTER if self.on_enter.is_set() => self.on_enter.call(),
            key::SPACE => {} // arrives again as a character
            _ => return ctrl && self.shortcut(e.vk, shift),
        }
        true
    }

    fn cursor(&self, p: Point) -> Cursor {
        if self.button_rect().contains(p) || !self.enabled() { Cursor::Arrow } else { Cursor::Text }
    }
    fn mouse_enter(&self) {
        self.hover.go(1.0, self.now(), HOVER);
        self.repaint();
    }
    fn mouse_leave(&self) {
        self.hover.go(0.0, self.now(), HOVER);
        self.hot_button.set(false);
        self.repaint();
    }
    fn mouse_move(&self, e: &MouseEvent) {
        if self.dragging.get() {
            let at = self.hit_text(e.at);
            self.edit(|s| s.caret = at);
            return self.touch();
        }
        let hot = self.button_rect().contains(e.at);
        if self.hot_button.replace(hot) != hot {
            self.repaint();
        }
    }
    fn mouse_down(&self, e: &MouseEvent) -> bool {
        if !self.enabled() {
            return false;
        }
        let ui = self.ui();
        if !e.right && self.button_rect().contains(e.at) {
            if self.password.get() {
                self.revealed.set(!self.revealed.get());
            } else {
                self.remember();
                self.select_all();
                self.replace_selection("");
            }
            ui.focus(Some(&self.this()), false);
            self.repaint();
            return true;
        }
        let at = self.hit_text(e.at);
        if e.right {
            ui.focus(Some(&self.this()), false);
            if !self.now.borrow().has_selection() {
                self.move_to(at, false);
            }
            return true;
        }
        self.dragging.set(true);
        ui.focus(Some(&self.this()), false);
        ui.capture(&self.this());
        if e.clicks == 2 && !self.hidden_text() {
            self.edit(|s| {
                (s.anchor, s.caret) = (at, at);
                while s.anchor > 0 && s.is_word(s.anchor - 1) {
                    s.anchor -= 1;
                }
                while s.caret < s.text.len() && s.is_word(s.caret) {
                    s.caret += 1;
                }
            });
            self.touch();
        } else if e.clicks >= 2 {
            self.select_all();
        } else {
            self.move_to(at, e.mods.shift);
        }
        true
    }
    fn mouse_up(&self, _: &MouseEvent) {
        if self.dragging.replace(false) {
            self.ui().release();
        }
    }
    fn mouse_lost(&self) {
        self.dragging.set(false);
    }
    fn context_menu(&self, at: Option<Point>) -> bool {
        if !self.enabled() {
            return false;
        }
        let (ui, s) = (self.ui(), self.state());
        let (has, secret) = (s.has_selection(), self.password.get());
        let press = |c| when(&self.me, move |field: &Self| _ = field.key_down(&KeyEvent::with(key::of(c), Mods::CTRL)));
        let paste = !ui.host().clipboard().is_empty();
        let entries = vec![
            MenuItem::new(t!("Cut"), Icon::Cut, press('X')).shortcut("Ctrl+X").enabled(has && !secret),
            MenuItem::new(t!("Copy"), Icon::Copy, press('C')).shortcut("Ctrl+C").enabled(has && !secret),
            MenuItem::new(t!("Paste"), Icon::Paste, press('V')).shortcut("Ctrl+V").enabled(paste),
            MenuItem::line(),
            MenuItem::new(t!("Select all"), Icon::None, press('A')).shortcut("Ctrl+A").enabled(!s.text.is_empty()),
        ];
        let at_caret = || point(self.text_rect().x + self.x_of(s.caret) - self.scroll.get(), self.rect().bottom());
        open_menu(&ui, at.unwrap_or_else(at_caret), entries);
        true
    }

    fn paint(&self, c: &Canvas) {
        let (hover, focus) = (c.follow(&self.hover), c.follow(&self.focus));
        let (r, dark) = (self.rect(), c.theme.dark);
        let dim = if self.enabled() { 1.0 } else { 0.55 };
        c.fill(r, c[Tok::Surface1].alpha(dim), RADIUS);
        let bad = self.error.get().then_some(c[Tok::Bad]);
        let rest = c[Tok::LineStrong].mix(c[Tok::Text3], hover);
        c.stroke(r, bad.unwrap_or(rest.alpha(dim)), RADIUS);
        if focus > 0.0 {
            c.stroke_wide(r, bad.unwrap_or(c[Tok::Accent]).alpha(focus), RADIUS, 2.0);
        }

        let mut inner = r.inset_by(PAD, 0.0);
        if self.icon.get().is_some() {
            let ink = c[if focus > 0.5 { Tok::Text1 } else { Tok::Text2 }];
            c.icon_sized(inner.cut_left(16.0, 8.0), self.icon.get(), ink, 14.0);
        }
        let button = self.button_rect();
        if !button.is_empty() {
            if self.hot_button.get() {
                c.fill(button.inset(4.0), c[Tok::Surface3], 4.0);
            }
            let (icon, size) = match (self.password.get(), self.revealed.get()) {
                (true, true) => (Icon::EyeOff, 16.0),
                (true, false) => (Icon::Eye, 16.0),
                _ => (Icon::Clear, 12.0),
            };
            c.icon_sized(button, icon, c[if self.hot_button.get() { Tok::Text1 } else { Tok::Text2 }], size);
        }

        let (area, s) = (self.text_rect(), self.state());
        let _clip = c.clip(rect(area.x - 1.0, r.y, area.w + 3.0, r.h));
        let x = area.x - self.scroll.get();
        if s.text.is_empty() {
            c.text(area, &self.placeholder.borrow(), Type::Row, c[Tok::Text3]);
        } else {
            if s.has_selection() {
                let (a, b) = (x + self.x_of(s.low()), x + self.x_of(s.high()));
                let strength = if focus <= 0.0 {
                    0.18
                } else if dark {
                    0.42
                } else {
                    0.26
                };
                c.fill(rect(a, r.y + 6.0, b - a, r.h - 12.0), c[Tok::Accent].alpha(strength), 2.0);
            }
            let ink = c[if self.enabled() { Tok::Text1 } else { Tok::Text3 }];
            c.text(rect(x, r.y, UNLIMITED, r.h), &self.shown(), Type::Row.clipped(), ink);
        }
        let ui = self.ui();
        if ui.has_focus(self.id()) && ui.active() && self.caret_on.get() {
            let (x, width) = (c.snap(x + self.x_of(s.caret)), c.scale.round().max(1.0) / c.scale);
            c.fill(rect(x, r.y + 7.0, width, r.h - 14.0), c[Tok::Text1], 0.0);
        }
    }

    fn role(&self) -> Role {
        Role::Edit
    }
    fn label(&self) -> String {
        self.name.clone()
    }
    fn value(&self) -> String {
        if self.password.get() { String::new() } else { self.text() }
    }
    fn set_value(&self, value: &str) {
        self.select_all();
        match self.groups.get() {
            Some(groups) if value.is_empty() => self.take_over(groups.erase(&self.state(), 0), None),
            _ => self.paste(value),
        }
    }
}
