//! Buttons, switches, sliders and friends.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use super::anim::{Fade, HOVER, MENU, Moves, VIEW};
use super::widget::*;
use crate::base::format;
use crate::base::geom::*;
use crate::base::kinds::{Kind, KindTotals};
use crate::gfx::canvas::{Canvas, geometry_of};
use crate::gfx::icons::Icon;
use crate::gfx::text::Type;
use crate::gfx::theme::{Color, Tok};

const RADIUS: f32 = 6.0;
/// Of things that cannot be used right now.
const DIM: f32 = 0.5;
fn dim(w: &dyn Widget) -> f32 {
    if w.enabled() { 1.0 } else { DIM }
}

// ---- Button

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    /// Filled quietly, hairline border.
    Plain,
    /// The one main action of a view.
    Accent,
    /// No box until hovered: toolbars.
    Ghost,
    /// Destructive, in dialogs.
    Danger,
}
struct ButtonColors {
    fill: Color,
    border: Color,
    ink: Color,
}
fn button_colors(c: &Canvas, look: Look, hover: f32, press: f32, enabled: bool) -> ButtonColors {
    use Tok::*;
    let (dark, none) = (c.theme.dark, Color::default());
    let of = |fill, border, ink| ButtonColors { fill, border, ink };
    if !enabled {
        return match look {
            Look::Ghost => of(none, none, c[Text3].alpha(0.75)),
            _ => of(c[Surface2].alpha(0.6), c[Line], c[Text3].alpha(0.85)),
        };
    }
    match look {
        Look::Accent => of(
            c[Accent].mix(c[AccentHover], hover).mix(c[AccentPressed], press),
            c[OnAccent].alpha(0.35 * hover * (1.0 - press)),
            c[OnAccent],
        ),
        Look::Danger => of(
            c[Danger].mix(c[OnDanger], 0.14 * hover).mix(c.theme.under(c[Danger]), press),
            c[OnDanger].alpha(0.4 * hover * (1.0 - press)),
            c[OnDanger],
        ),
        Look::Ghost => of(
            c[Surface2].alpha(0.0).mix(c[Surface2], hover).mix(c[Surface3], press),
            c[Line].alpha(0.0).mix(c[LineStrong], press.max(hover * 0.6)),
            c[Text1],
        ),
        Look::Plain => {
            let (rest, hot, down) = if dark { (Surface2, Surface3, Surface1) } else { (Surface1, Surface2, Surface3) };
            of(c[rest].mix(c[hot], hover).mix(c[down], press), c[Line].mix(c[LineStrong], hover.max(press)), c[Text1])
        }
    }
}

pub struct Button {
    base: Base,
    control: Control,
    text: RefCell<String>,
    /// All that it may say. There is always room for that, so that nothing moves when it changes.
    texts: Cell<[&'static str; 2]>,
    label: RefCell<String>,
    icon: Cell<Icon>,
    look: Look,
    quiet: Cell<bool>,
    drop_down: Cell<bool>,
    /// Opens the menu of a second part with an arrow, which is there when this is set.
    pub on_menu: Handler,
}
impl Button {
    const ARROW: f32 = 30.0;
    const SMALL_ARROW: f32 = 16.0;

    pub fn new(text: impl Into<String>, icon: Icon, look: Look) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            text: RefCell::new(text.into()),
            texts: Cell::default(),
            label: RefCell::default(),
            icon: Cell::new(icon),
            look,
            quiet: Cell::default(),
            drop_down: Cell::default(),
            on_menu: Handler::default(),
        })
    }
    pub fn plain(text: impl Into<String>) -> Rc<Self> {
        Self::new(text, Icon::None, Look::Plain)
    }
    /// A plain one that begins with the first of these, and changes between them.
    pub fn changing(texts: [&'static str; 2]) -> Rc<Self> {
        let button = Self::plain(texts[0]);
        button.texts.set(texts);
        button
    }
    /// There is room for these as well, so that nothing moves when it says one of them.
    pub fn may_say(&self, texts: [&'static str; 2]) {
        self.texts.set(texts);
    }
    pub fn on_click(&self, f: impl Fn() + 'static) {
        self.control.on_click.set(f);
    }
    pub fn set_text(&self, text: impl Into<String>) {
        let text = text.into();
        if self.text.replace(text.clone()) != text {
            self.relayout();
        }
    }
    pub fn set_icon(&self, icon: Icon) {
        self.icon.set(icon);
        self.repaint();
    }
    pub fn text(&self) -> String {
        self.text.borrow().clone()
    }
    /// Spoken name of a button with nothing but an icon.
    pub fn set_label(&self, label: impl Into<String>) {
        *self.label.borrow_mut() = label.into();
    }
    /// Secondary text until hovered.
    pub fn set_quiet(&self, on: bool) {
        self.quiet.set(on);
        self.repaint();
    }
    /// A small arrow: a click opens a menu.
    pub fn set_drop_down(&self, on: bool) {
        self.drop_down.set(on);
    }
    pub fn pose(&self, hover: f32, press: f32, focus: f32) {
        self.control.pose(hover, press, focus);
    }
    fn style(&self) -> Type {
        if matches!(self.look, Look::Accent | Look::Danger) { Type::RowStrong } else { Type::Row }
    }
}
impl Widget for Button {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn measure(&self, _: f32) -> Size {
        let text = &*self.text.borrow();
        if text.is_empty() {
            return size(32.0, 32.0);
        }
        let more = |on, width| if on { width } else { 0.0 };
        let measure = |text: &str| self.ui().text().measure(text, self.style()).w;
        let width = self.texts.get().into_iter().map(measure).fold(measure(text), f32::max)
            + more(self.icon.get().is_some(), 24.0)
            + if self.look == Look::Ghost { 20.0 } else { 28.0 }
            + more(self.on_menu.is_set(), Self::ARROW)
            + more(self.drop_down.get(), Self::SMALL_ARROW);
        size(width, 32.0)
    }
    fn paint(&self, c: &Canvas) {
        let (hover, press) = (c.follow(&self.control.hover), c.follow(&self.control.press));
        let ButtonColors { fill, border, mut ink } = button_colors(c, self.look, hover, press, self.enabled());
        if self.quiet.get() && self.enabled() {
            ink = c[Tok::Text2].mix(ink, hover);
        }
        let r = self.rect();
        c.fill(r, fill, RADIUS);
        c.stroke(r, border, RADIUS);
        let mut inner = r.moved(0.0, if press > 0.5 { 1.0 } else { 0.0 });
        if self.on_menu.is_set() {
            let arrow = inner.cut_right(Self::ARROW, 0.0);
            c.vline(arrow.x, r.y + 8.0, r.bottom() - 8.0, ink.alpha(0.28));
            c.icon_sized(arrow.moved(-1.0, 0.5), Icon::ChevronDown, ink, 10.0);
        }
        let (text, icon) = (&*self.text.borrow(), self.icon.get());
        if text.is_empty() {
            c.icon(inner, icon, ink);
        } else {
            let icon_width = if icon.is_some() { 24.0 } else { 0.0 };
            let arrow = if self.drop_down.get() { Self::SMALL_ARROW } else { 0.0 };
            let width = c.measure(text, self.style()).w + icon_width + arrow;
            let mut line = inner.middle(width.min(inner.w - 12.0), inner.h);
            if icon.is_some() {
                c.icon(line.cut_left(16.0, 8.0), icon, ink);
            }
            if arrow > 0.0 {
                c.icon_sized(line.cut_right(10.0, 0.0).moved(0.0, 0.5), Icon::ChevronDown, ink, 10.0);
            }
            c.text(line, text, self.style(), ink);
        }
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(r, RADIUS, ring);
        }
    }
    fn mouse_down(&self, e: &MouseEvent) -> bool {
        let on_arrow = self.on_menu.is_set() && e.at.x >= self.rect().right() - Self::ARROW;
        if on_arrow && self.enabled() && !e.right {
            self.ui().focus(Some(&self.this()), false);
            self.on_menu.call();
            return true;
        }
        self.control.down(&self.base, e)
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        if e.vk == key::DOWN && self.on_menu.is_set() && self.enabled() {
            self.on_menu.call();
            return true;
        }
        if e.vk == key::DOWN && self.drop_down.get() {
            self.click();
            return true;
        }
        self.control_key(e)
    }
    fn role(&self) -> Role {
        if self.on_menu.is_set() { Role::MenuButton } else { Role::Button }
    }
    fn label(&self) -> String {
        let label = self.label.borrow();
        if label.is_empty() { self.text() } else { label.clone() }
    }
}

// ---- Switch

/// A line of text with a switch at its right end; the whole line is clickable.
pub struct Switch {
    base: Base,
    control: Control,
    title: String,
    note: RefCell<String>,
    on: Cell<bool>,
    knob: Cell<Fade>,
    pub on_change: Handler<bool>,
}
impl Switch {
    /// `note`: small print under the title.
    pub fn new(title: impl Into<String>, note: impl Into<String>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            title: title.into(),
            note: RefCell::new(note.into()),
            on: Cell::default(),
            knob: Cell::default(),
            on_change: Handler::default(),
        })
    }
    /// At once.
    pub fn set_on(&self, on: bool) {
        self.on.set(on);
        self.knob.snap(if on { 1.0 } else { 0.0 });
        self.repaint();
    }
    pub fn slide_to(&self, on: bool) {
        self.on.set(on);
        self.knob.go(if on { 1.0 } else { 0.0 }, self.now(), MENU);
        self.repaint();
    }
    pub fn on(&self) -> bool {
        self.on.get()
    }
    pub fn set_note(&self, note: impl Into<String>) {
        let note = note.into();
        if self.note.replace(note.clone()) != note {
            self.relayout();
        }
    }
    pub fn pose(&self, hover: f32, press: f32, focus: f32) {
        self.control.pose(hover, press, focus);
    }
}
impl Widget for Switch {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn click(&self) {
        if self.enabled() {
            self.slide_to(!self.on());
            self.on_change.tell(&self.on());
        }
    }
    /// Enter is for the main button.
    fn key_down(&self, e: &KeyEvent) -> bool {
        e.vk != key::ENTER && self.control_key(e)
    }
    fn measure(&self, max_width: f32) -> Size {
        let note = &*self.note.borrow();
        if note.is_empty() {
            return size(max_width, 36.0);
        }
        size(max_width, 30.0 + self.ui().text().measure_in(note, Type::Caption.wrapped(), max_width - 60.0).h)
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let (hover, press) = (c.follow(&self.control.hover), c.follow(&self.control.press));
        let on = c.follow(&self.knob);
        let mut r = self.rect();
        let bar = r.cut_right(40.0, 20.0).middle(40.0, 20.0);
        let dim = dim(self);
        let track = c[Surface2].mix(c[Surface3], hover).mix(c[Accent].mix(c[AccentHover], hover), on);
        c.fill(bar, track.alpha(dim), 10.0);
        c.stroke(bar, c[Text3].mix(c[Text1], hover).mix(c[Accent].alpha(0.0), on).alpha(dim), 10.0);
        // The knob grows under the pointer and stretches towards the other side while it is held.
        let size = 12.0 + 2.0 * hover + 1.0 * on;
        let wide = size + 4.0 * press;
        let x = bar.x + 10.0 + 20.0 * on + 2.0 * press * (1.0 - 2.0 * on);
        let knob = rect(x - wide / 2.0, bar.centre().y - size / 2.0, wide, size);
        c.fill_exact(knob, c[Text2].mix(c[OnAccent], on).alpha(dim), size / 2.0);

        let (note, ink) = (&*self.note.borrow(), c[if self.enabled() { Text1 } else { Text3 }]);
        if note.is_empty() {
            c.text(r, &self.title, Type::Body, ink);
        } else {
            c.text(r.cut_top(20.0, 2.0), &self.title, Type::Body, ink);
            c.text_top(r, note, Type::Caption.wrapped(), c[Text2]);
        }
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(bar, 10.0, ring);
        }
    }
    fn role(&self) -> Role {
        Role::Toggle
    }
    fn label(&self) -> String {
        let note = self.note.borrow();
        if note.is_empty() { self.title.clone() } else { format!("{}. {note}", self.title) }
    }
    fn checked(&self) -> Option<bool> {
        Some(self.on())
    }
}

// ---- Checkbox

/// The square of a checkbox. `on`, `hover` and `press`: 0 to 1.
pub fn draw_check(c: &Canvas, square: Rect, on: f32, hover: f32, press: f32) {
    use Tok::*;
    let off = c[Surface1].mix(c[Surface3], hover).mix(c[Text3], 0.55 * press);
    c.fill(square, off.mix(c[Accent].mix(c[AccentHover], hover).mix(c[AccentPressed], press), on), 4.0);
    c.stroke(square, c[Text3].mix(c[Text1], hover).mix(c[Accent], on), 4.0);
    if on > 0.0 {
        c.icon_sized(square, Icon::Check, c[OnAccent].alpha(on), 12.0);
    }
}

pub struct Checkbox {
    base: Base,
    control: Control,
    text: String,
    on: Cell<bool>,
    mark: Cell<Fade>,
    pub on_change: Handler<bool>,
}
impl Checkbox {
    pub fn new(text: impl Into<String>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            text: text.into(),
            on: Cell::default(),
            mark: Cell::default(),
            on_change: Handler::default(),
        })
    }
    pub fn set_on(&self, on: bool) {
        self.on.set(on);
        self.mark.snap(if on { 1.0 } else { 0.0 });
        self.repaint();
    }
    pub fn on(&self) -> bool {
        self.on.get()
    }
    pub fn pose(&self, hover: f32, press: f32, focus: f32) {
        self.control.pose(hover, press, focus);
    }
}
impl Widget for Checkbox {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn click(&self) {
        if self.enabled() {
            self.on.set(!self.on());
            self.mark.go(if self.on() { 1.0 } else { 0.0 }, self.now(), MENU);
            self.repaint();
            self.on_change.tell(&self.on());
        }
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        e.vk != key::ENTER && self.control_key(e)
    }
    fn measure(&self, _: f32) -> Size {
        size(self.ui().text().measure(&self.text, Type::Row).w + 28.0, 24.0)
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let (hover, press) = (c.follow(&self.control.hover), c.follow(&self.control.press));
        let on = c.follow(&self.mark);
        let _dim = c.layer(dim(self), self.rect().inset(-6.0));
        let mut r = self.rect();
        let square = r.cut_left(18.0, 10.0).middle(18.0, 18.0);
        draw_check(c, square, on, hover, press);
        c.text(r, &self.text, Type::Row, c[Text1]);
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(square, 4.0, ring);
        }
    }
    fn role(&self) -> Role {
        Role::Checkbox
    }
    fn label(&self) -> String {
        self.text.clone()
    }
    fn checked(&self) -> Option<bool> {
        Some(self.on())
    }
}

// ---- Segmented

/// A few choices side by side, one of them picked.
pub struct Segmented {
    base: Base,
    control: Control,
    name: String,
    options: Vec<String>,
    selected: Cell<usize>,
    hot: Cell<Option<usize>>,
    slide: Cell<Fade>,
    pub on_change: Handler<usize>,
}
impl Segmented {
    pub fn new(name: impl Into<String>, options: &[&str]) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            name: name.into(),
            options: options.iter().map(|o| o.to_string()).collect(),
            selected: Cell::default(),
            hot: Cell::default(),
            slide: Cell::default(),
            on_change: Handler::default(),
        })
    }
    /// At once.
    pub fn select(&self, index: usize) {
        self.selected.set(index);
        self.slide.snap(index as f32);
        self.repaint();
    }
    pub fn selected(&self) -> usize {
        self.selected.get()
    }
    fn pick(&self, index: usize) {
        if index < self.options.len() && self.selected.replace(index) != index {
            self.slide.go(index as f32, self.now(), MENU);
            self.repaint();
            self.on_change.tell(&index);
        }
    }
    fn segment(&self, index: f32) -> Rect {
        let r = self.rect().inset(3.0);
        let w = r.w / self.options.len() as f32;
        rect(r.x + w * index, r.y, w, r.h)
    }
    fn index_at(&self, p: Point) -> Option<usize> {
        let r = self.rect().inset(3.0);
        let i = ((p.x - r.x) / r.w * self.options.len() as f32) as i32;
        self.rect().contains(p).then(|| i.clamp(0, self.options.len() as i32 - 1) as usize)
    }
    pub fn pose(&self, hover: f32, press: f32, focus: f32) {
        self.control.pose(hover, press, focus);
    }
}
impl Widget for Segmented {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn measure(&self, _: f32) -> Size {
        let ui = self.ui();
        let widest = self.options.iter().fold(0f32, |w, o| w.max(ui.text().measure(o, Type::RowStrong).w));
        size((widest + 28.0) * self.options.len() as f32 + 6.0, 32.0)
    }
    fn mouse_move(&self, e: &MouseEvent) {
        self.control.moved(&self.base, e);
        let hot = self.index_at(e.at);
        if self.hot.replace(hot) != hot {
            self.repaint();
        }
    }
    fn mouse_leave(&self) {
        self.control.leave(&self.base);
        self.hot.set(None);
    }
    fn mouse_up(&self, e: &MouseEvent) {
        self.control.up(&self.base, e);
        if let Some(i) = self.index_at(e.at) {
            self.pick(i);
        }
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        match e.vk {
            key::LEFT | key::UP => self.pick(self.selected().wrapping_sub(1)),
            key::RIGHT | key::DOWN => self.pick(self.selected() + 1),
            _ => return false,
        }
        true
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let press = c.follow(&self.control.press);
        let dark = c.theme.dark;
        let _dim = c.layer(dim(self), self.rect().inset(-6.0));
        c.fill(self.rect(), c[if dark { Bg } else { Surface2 }], RADIUS + 1.0);
        c.stroke(self.rect(), c[Line], RADIUS + 1.0);
        let (selected, hot) = (self.selected(), self.hot.get());
        if let Some(hot) = hot.filter(|&hot| hot != selected) {
            let fill = c[if dark { Surface2 } else { Surface3 }].mix(c[Surface3], press);
            c.fill(self.segment(hot as f32), fill, 4.0);
        }
        let on = self.segment(c.follow(&self.slide));
        c.fill(on, c[if dark { Surface3 } else { Surface1 }], 4.0);
        c.stroke(on, c[LineStrong], 4.0);
        c.fill(rect(on.centre().x - 8.0, on.bottom() - 3.0, 16.0, 2.0), c[Accent], 1.0);
        for (i, option) in self.options.iter().enumerate() {
            let chosen = i == selected;
            let style = if chosen { Type::RowStrong } else { Type::Row }.centre();
            let ink = c[if chosen || hot == Some(i) { Text1 } else { Text2 }];
            c.text(self.segment(i as f32), option, style, ink);
        }
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(self.rect(), RADIUS + 1.0, ring);
        }
    }
    fn role(&self) -> Role {
        Role::Radio
    }
    fn label(&self) -> String {
        self.name.clone()
    }
    fn value(&self) -> String {
        self.options[self.selected()].clone()
    }
    fn items(&self) -> Range<usize> {
        0..self.options.len()
    }
    fn item(&self, i: usize) -> Item {
        Item {
            name: self.options[i].clone(),
            rect: self.segment(i as f32),
            role: Role::Radio,
            selected: i == self.selected(),
            position: i + 1,
            count: self.options.len(),
            ..Default::default()
        }
    }
    fn select_item(&self, i: usize) {
        self.pick(i);
    }
    fn invoke_item(&self, i: usize) {
        self.pick(i);
    }
}

// ---- Slider

pub struct Slider {
    base: Base,
    control: Control,
    name: String,
    range: (i32, i32),
    value: Cell<i32>,
    pub on_change: Handler<i32>,
}
impl Slider {
    pub fn new(name: impl Into<String>, low: i32, high: i32) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            name: name.into(),
            range: (low, high),
            value: Cell::new(low),
            on_change: Handler::default(),
        })
    }
    pub fn set(&self, value: i32) {
        self.value.set(value.clamp(self.range.0, self.range.1));
        self.repaint();
    }
    pub fn get(&self) -> i32 {
        self.value.get()
    }
    pub fn range(&self) -> (i32, i32) {
        self.range
    }
    pub fn change(&self, value: i32) {
        let value = value.clamp(self.range.0, self.range.1);
        if self.value.replace(value) != value {
            self.repaint();
            self.on_change.tell(&value);
        }
    }
    pub fn pose(&self, hover: f32, press: f32, focus: f32) {
        self.control.pose(hover, press, focus);
    }
}
impl Widget for Slider {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 32.0)
    }
    fn mouse_down(&self, e: &MouseEvent) -> bool {
        let taken = self.control.down(&self.base, e);
        if taken {
            self.mouse_move(e);
        }
        taken
    }
    fn mouse_move(&self, e: &MouseEvent) {
        if self.ui().has_capture(self.id()) {
            let (r, (low, high)) = (self.rect().inset_by(9.0, 0.0), self.range);
            self.change(low + ((e.at.x - r.x) / r.w * (high - low) as f32).round() as i32);
        }
    }
    fn mouse_up(&self, _: &MouseEvent) {
        if self.ui().has_capture(self.id()) {
            self.ui().release();
        }
        self.control.set_pressed(&self.base, false);
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        let value = self.get();
        self.change(match e.vk {
            key::LEFT | key::DOWN => value - 1,
            key::RIGHT | key::UP => value + 1,
            key::HOME => self.range.0,
            key::END => self.range.1,
            key::PAGE_UP => value + 4,
            key::PAGE_DOWN => value - 4,
            _ => return false,
        });
        true
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let (hover, press) = (c.follow(&self.control.hover), c.follow(&self.control.press));
        let _dim = c.layer(dim(self), self.rect().inset(-6.0));
        let (r, (low, high)) = (self.rect().inset_by(9.0, 0.0), self.range);
        let at = if high > low { (self.get() - low) as f32 / (high - low) as f32 } else { 1.0 };
        let (x, y) = (r.x + r.w * at, r.centre().y);
        c.fill(rect(r.x, y - 2.0, r.w, 4.0), c[Surface3].mix(c[Text3], 0.35 * hover), 2.0);
        c.fill(rect(r.x, y - 2.0, x - r.x, 4.0), c[Accent], 2.0);
        c.circle(point(x, y), 9.0, c[if c.theme.dark { Surface3 } else { Surface1 }]);
        c.ring(point(x, y), 9.0, c[LineStrong], c.hairline());
        let dot = c[Accent].mix(c[AccentHover], hover).mix(c[AccentPressed], press);
        c.circle(point(x, y), 5.0 + 1.5 * hover - 2.5 * press, dot);
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(rect(x - 9.0, y - 9.0, 18.0, 18.0), 9.0, ring);
        }
    }
    fn role(&self) -> Role {
        Role::Slider
    }
    fn label(&self) -> String {
        self.name.clone()
    }
    fn value(&self) -> String {
        self.get().to_string()
    }
    fn set_value(&self, value: &str) {
        if let Ok(value) = value.trim().parse() {
            self.change(value);
        }
    }
}

// ---- ScrollBar

/// Vertical scroll bar: thin until the pointer comes near. The owner sets the numbers and listens.
pub struct ScrollBar {
    base: Base,
    /// Total, page and offset.
    numbers: Cell<(f64, f64, f64)>,
    grab: Cell<Option<f64>>,
    near: Cell<Fade>,
    /// While dragging the thumb.
    pub on_scroll: Handler<f64>,
    /// A click beside it: -1 or +1.
    pub on_page: Handler<f64>,
}
impl ScrollBar {
    pub const WIDTH: f32 = 14.0;

    pub fn new() -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            numbers: Cell::default(),
            grab: Cell::default(),
            near: Cell::default(),
            on_scroll: Handler::default(),
            on_page: Handler::default(),
        })
    }
    pub fn set(&self, total: f64, page: f64, offset: f64) {
        self.numbers.set((total, page, offset));
    }
    fn thumb(&self) -> Rect {
        let (track, (total, page, offset)) = (self.rect().inset_by(0.0, 2.0), self.numbers.get());
        let high = f64::from(track.h);
        let size = (high * page / total.max(1.0)).max(28.0);
        let (room, range) = (high - size, (total - page).max(1.0));
        rect(track.x, track.y + (room * (offset / range).clamp(0.0, 1.0)) as f32, track.w, size as f32)
    }
}
impl Widget for ScrollBar {
    fn base(&self) -> &Base {
        &self.base
    }
    fn takes_mouse(&self) -> bool {
        let (total, page, _) = self.numbers.get();
        total > page + 0.5
    }
    fn paint(&self, c: &Canvas) {
        if !self.takes_mouse() {
            return;
        }
        let wide = if self.grab.get().is_some() { 1.0 } else { c.follow(&self.near) };
        let (t, w) = (self.thumb(), 3.0 + 5.0 * wide);
        c.fill(rect(t.right() - w - 3.0, t.y, w, t.h), c[Tok::Text3].alpha(0.55 + 0.35 * wide), w / 2.0);
    }
    fn mouse_enter(&self) {
        self.near.go(1.0, self.now(), HOVER);
        self.repaint();
    }
    fn mouse_leave(&self) {
        self.near.go(0.0, self.now(), VIEW);
        self.repaint();
    }
    fn mouse_down(&self, e: &MouseEvent) -> bool {
        if e.right {
            return false;
        }
        let t = self.thumb();
        if e.at.y < t.y || e.at.y > t.bottom() {
            self.on_page.tell(&if e.at.y < t.y { -1.0 } else { 1.0 });
            return true;
        }
        self.grab.set(Some(f64::from(e.at.y - t.y)));
        self.ui().capture(&self.this());
        self.repaint();
        true
    }
    fn mouse_move(&self, e: &MouseEvent) {
        let Some(grab) = self.grab.get() else { return };
        let (track, (total, page, _)) = (self.rect().inset_by(0.0, 2.0), self.numbers.get());
        let room = f64::from(track.h - self.thumb().h).max(1.0);
        let at = (f64::from(e.at.y) - grab - f64::from(track.y)) / room;
        self.on_scroll.tell(&(at.clamp(0.0, 1.0) * (total - page)));
    }
    fn mouse_up(&self, _: &MouseEvent) {
        if self.grab.take().is_some() {
            self.ui().release();
            self.repaint();
        }
    }
    fn mouse_lost(&self) {
        self.grab.set(None);
    }
}

// ---- composition

/// A thin bar divided by kind of content, with a legend when hovered.
pub struct CompositionBar {
    base: Base,
    control: Control,
    totals: Cell<KindTotals>,
}
impl CompositionBar {
    pub fn new() -> Rc<Self> {
        Rc::new_cyclic(|me| Self { base: Base::new(me), control: Control::default(), totals: Cell::default() })
    }
    pub fn set(&self, totals: KindTotals) {
        self.totals.set(totals);
        self.repaint();
    }
    pub fn totals(&self) -> KindTotals {
        self.totals.get()
    }
    /// Draws the legend as a small floating card; the owner calls this last so it lies on top.
    pub fn paint_legend(&self, c: &Canvas) {
        let (shown, totals) = (c.follow(&self.control.hover), self.totals());
        let sum: u64 = totals.iter().sum();
        if shown <= 0.0 || sum == 0 {
            return;
        }
        let rows = totals.iter().filter(|&&t| t > 0).count();
        let room = c.room();
        let (w, h) = (268.0 * room, rows as f32 * 26.0 + 16.0);
        let (r, all) = (self.rect(), self.ui().size());
        let mut card = rect(r.x.min(all.w - w - 12.0), r.bottom() + 4.0, w, h);
        if card.bottom() > all.h - 8.0 {
            card.y = r.y - h - 4.0;
        }
        let _fading = c.layer(shown, card.inset(-40.0));
        c.shadow(card, 10.0, 24.0, 6.0, if c.theme.dark { 0.55 } else { 0.18 });
        c.fill(card, c[if c.theme.dark { Tok::Surface2 } else { Tok::Surface1 }], 10.0);
        c.stroke(card, c[Tok::LineStrong], 10.0);
        let mut inner = card.inset_by(14.0, 8.0);
        let mut order: Vec<Kind> = Kind::ALL.into_iter().filter(|&k| totals[k as usize] != 0).collect();
        order.sort_by_key(|&k| std::cmp::Reverse(totals[k as usize]));
        for kind in order {
            let mut line = inner.cut_top(26.0, 0.0);
            let (dot, size) = (line.cut_left(10.0, 10.0), totals[kind as usize]);
            c.fill(dot.middle(10.0, 10.0), c.theme.ribbon(kind), 3.0);
            let share = 100.0 * size as f64 / sum as f64;
            let percent = if share < 0.95 { "<1%".into() } else { format!("{share:.0}%") };
            c.text(line.cut_right(40.0 * room, 0.0), &percent, Type::CaptionStrong.end().tabular(), c[Tok::Text1]);
            c.text(line.cut_right(74.0 * room, 0.0), &format::size(size), Type::Caption.end().tabular(), c[Tok::Text2]);
            c.text(line, kind.name(), Type::Caption, c[Tok::Text1]);
        }
    }
}
impl Widget for CompositionBar {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn focusable(&self) -> bool {
        false
    }
    fn paint(&self, c: &Canvas) {
        // Hit area is taller than the bar; the bar itself grows a little under the pointer.
        let h = 6.0 + 2.0 * c.follow(&self.control.hover);
        let r = self.rect();
        draw_composition(c, rect(r.x, r.centre().y - h / 2.0, r.w, h), &self.totals());
    }
    fn role(&self) -> Role {
        Role::Image
    }
    fn label(&self) -> String {
        let totals = self.totals();
        let sum: u64 = totals.iter().sum();
        let mut out = String::from(t!("Contents:"));
        for kind in Kind::ALL.into_iter().filter(|&k| totals[k as usize] != 0) {
            out += &format!(" {} {}%", kind.name(), (totals[kind as usize] * 100 + sum / 2) / sum);
        }
        out
    }
}
/// Draws a bar divided into kinds, sharing `r` in proportion, tiny shares still visible.
pub fn draw_composition(c: &Canvas, r: Rect, totals: &KindTotals) {
    let sum = totals.iter().sum::<u64>() as f64;
    let radius = r.h / 2.0;
    if sum <= 0.0 {
        return c.fill(r, c[Tok::Surface3], radius);
    }
    // Every kind that is present gets at least a few pixels; the rest is shared by size.
    let (least, gap) = (4.0, 2.0);
    let present = totals.iter().filter(|&&t| t > 0).count() as f32;
    let room = r.w - present * least - (present - 1.0) * gap;
    let _within = c.rounded(c.snap_rect(&r), radius).map(|shape| c.within(&geometry_of(&shape)));
    let mut x = r.x;
    for kind in Kind::ALL.into_iter().filter(|&k| totals[k as usize] != 0) {
        let w = least + (totals[kind as usize] as f64 / sum) as f32 * room;
        c.fill(rect(x, r.y, w, r.h), c.theme.ribbon(kind), 0.0);
        x += w + gap;
    }
}

// ---- what hangs on the pointer while files are dragged out of an archive

/// Around the text.
pub const DRAG_LABEL_ROOM: f32 = 52.0;
pub const DRAG_LABEL_HEIGHT: f32 = 36.0;
pub fn draw_drag_label(c: &Canvas, r: Rect, text: &str) {
    c.fill(r, c[if c.theme.dark { Tok::Surface3 } else { Tok::Surface1 }], 8.0);
    c.stroke_wide(r, c[Tok::Accent], 8.0, 2.0);
    let mut line = r.inset_by(12.0, 0.0);
    c.icon(line.cut_left(16.0, 10.0), Icon::Extract, c[Tok::Accent]);
    c.text(line, text, Type::RowStrong, c[Tok::Text1]);
}
