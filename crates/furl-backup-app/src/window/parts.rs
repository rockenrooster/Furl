//! Widgets that the pages of this window are made of, besides those of the app's toolkit.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use furl_app::base::format;
use furl_app::base::geom::*;
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::{TextStyle, Type};
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look, draw_check};
use furl_app::ui::groups::Groups;
use furl_app::ui::menu::{MenuItem, open_menu_under};
use furl_app::ui::text_field::TextField;
use furl_app::ui::widget::*;

use furl_backup::Code;

use super::app::App;
use crate::model::Update;

const RADIUS: f32 = 6.0;
/// Of things that cannot be used right now.
const DIM: f32 = 0.5;

// ---- text

/// Words on a page. As a widget of their own a screen reader finds them, and they say how much room they need.
pub struct Words {
    base: Base,
    text: RefCell<String>,
    style: TextStyle,
    tone: Cell<Tok>,
    /// In front of the first line.
    icon: Cell<Icon>,
}
impl Words {
    const ICON: f32 = 26.0;
    pub fn new(text: impl Into<String>, style: impl Into<TextStyle>, tone: Tok) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            text: RefCell::new(text.into()),
            style: style.into(),
            tone: Cell::new(tone),
            icon: Cell::default(),
        })
    }
    pub fn with_icon(text: impl Into<String>, icon: Icon) -> Rc<Self> {
        let words = Self::new(text, Type::Row.wrapped(), Tok::Text2);
        words.icon.set(icon);
        words
    }
    pub fn set_icon(&self, icon: Icon) {
        if self.icon.replace(icon) != icon {
            self.relayout();
        }
    }
    fn before(&self) -> f32 {
        if self.icon.get().is_some() { Self::ICON } else { 0.0 }
    }
    pub fn set(&self, text: impl Into<String>, tone: Tok) {
        let text = text.into();
        if self.tone.replace(tone) != tone {
            self.repaint();
        }
        if self.text.replace(text.clone()) != text {
            self.relayout();
        }
    }
    /// Puts it at the top of `r`, as high as it is with that width, and takes that and the gap away. Nothing if there are no words.
    pub fn cut_top(&self, r: &mut Rect, gap: f32) {
        let h = self.measure(r.w).h;
        self.place(r.cut_top(h, if h > 0.0 { gap } else { 0.0 }));
    }
}
impl Widget for Words {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let text = &*self.text.borrow();
        if text.is_empty() {
            return Size::default();
        }
        let found = self.ui().text().measure_in(text, self.style, max_width - self.before());
        size(found.w + self.before(), found.h.ceil())
    }
    fn paint(&self, c: &Canvas) {
        let (mut r, ink) = (self.rect(), c[self.tone.get()]);
        if self.icon.get().is_some() {
            let first = c.text_engine.line_height(self.style.kind);
            c.icon(rect(r.x, r.y, 16.0, first), self.icon.get(), ink);
            r.cut_left(self.before(), 0.0);
        }
        c.text_top(r, &self.text.borrow(), self.style, ink);
    }
    fn role(&self) -> Role {
        if self.text.borrow().is_empty() { Role::None } else { Role::Text }
    }
    fn label(&self) -> String {
        self.text.borrow().clone()
    }
}

/// Says what needs administrator rights, and offers them. For pages that somebody may only look at.
pub fn rights_line(app: &Weak<App>, about: &str) -> Rc<Line> {
    let about = Words::new(about, Type::Row.wrapped(), Tok::Text2);
    Line::new(16.0, &[(Wide::Rest, about as _), (Wide::Own, rights_button(app) as _)])
}
pub fn rights_button(app: &Weak<App>) -> Rc<Button> {
    let button = Button::new(t!("Continue as administrator"), Icon::Shield, Look::Plain);
    button.set_tag("rights");
    button.on_click(when(app, App::take_rights));
    button
}

/// Something is wrong with all of Furl Backup. It lies between title bar and page, whichever page that is.
pub struct Problem {
    base: Base,
    words: Rc<Words>,
    /// What people can do about it.
    button: Option<Rc<Button>>,
    /// Left and right, and above.
    around: (f32, f32),
}
impl Problem {
    pub fn new(what: &str) -> Rc<Self> {
        Self::with((24.0, 4.0), what, None)
    }
    pub fn with_button(what: &str, text: &str, act: impl Fn() + 'static) -> Rc<Self> {
        let button = Button::plain(text);
        button.on_click(act);
        Self::with((24.0, 4.0), what, Some(button))
    }
    /// In a page, which has a margin of its own.
    pub fn inside() -> Rc<Self> {
        Self::with((0.0, 0.0), "", None)
    }
    fn with(around: (f32, f32), what: &str, button: Option<Rc<Button>>) -> Rc<Self> {
        let words = Words::new(furl_app::base::words::of_any(what), Type::Row.wrapped(), Tok::Text1);
        let strip = Rc::new_cyclic(|me| Self { base: Base::new(me), words, button, around });
        strip.add(strip.words.clone());
        strip.button.iter().for_each(|button| strip.add(button.clone()).set_tag("strip-button"));
        strip
    }
    /// None: it is not there.
    pub fn set(&self, what: Option<&str>) {
        self.show(what.is_some());
        self.words.set(what.map_or(String::new(), furl_app::base::words::of_any), Tok::Text1);
    }
    /// What it says, in the language of the window.
    pub fn text(&self) -> String {
        self.words.label()
    }
    /// For the button, and between that and the words.
    fn beside(&self) -> f32 {
        self.button.as_ref().map_or(0.0, |button| button.measure(0.0).w + 16.0)
    }
    fn card(&self) -> Rect {
        let mut r = self.rect().inset_by(self.around.0, 0.0);
        r.cut_top(self.around.1, 0.0);
        r
    }
}
impl Widget for Problem {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let words = self.words.measure(max_width - 2.0 * self.around.0 - 56.0 - self.beside()).h;
        let least = if self.button.is_some() { 32.0 - 6.0 } else { 0.0 };
        size(max_width, words.max(least) + 22.0 + self.around.1)
    }
    fn layout(&self) {
        let mut r = self.card().inset_by(14.0, 11.0);
        r.cut_left(16.0, 12.0);
        if let Some(button) = &self.button {
            let (w, card) = (button.measure(0.0).w, self.card());
            button.place(rect(card.right() - 8.0 - w, card.centre().y - 16.0, w, 32.0));
            r.cut_right(self.beside(), 0.0);
            let words = self.words.measure(r.w).h;
            r = r.middle(r.w, words);
        }
        self.words.place(r);
    }
    fn paint(&self, c: &Canvas) {
        let card = self.card();
        c.fill(card, c[Tok::Surface1], 8.0);
        c.stroke(card, c[Tok::Bad], 8.0);
        let first = c.text_engine.line_height(Type::Row);
        // beside the first line, wherever that is
        c.icon(rect(card.x + 14.0, self.words.rect().y, 16.0, first), Icon::Error, c[Tok::Bad]);
        self.paint_children(c);
    }
}

/// A field for the code that a backup server shows. Capitals and the dash come by themselves, and whatever somebody pastes, only the code stays. `says`: where people read what is wrong with what they have typed.
pub fn code_field(says: &Rc<Words>) -> Rc<TextField> {
    let field = TextField::new(t!("Code"), t!("Such as K7QF-2MXR"));
    field.set_groups(Groups {
        of: Code::GROUP,
        most: Code::LETTERS,
        letter: Code::letter,
        find: |text| Code::find_in(text).map(|x| x.to_string()),
    });
    let (is_ours, says) = (Rc::new(Cell::new(false)), Rc::downgrade(says));
    // it's over with the next letter, but what somebody else has said stays
    let (was_ours, words) = (is_ours.clone(), says.clone());
    field.on_change.set_with(move |_: &str| {
        if let Some(says) = words.upgrade().filter(|_| was_ours.take()) {
            says.set("", Tok::Bad);
            says.relayout();
        }
    });
    field.on_strange.set_with(move |letter: &str| {
        let Some(says) = says.upgrade() else { return };
        let why = match letter {
            "" => t!("There's no code in what you've pasted. A code looks like K7QF-2MXR."),
            _ => t!("A code never has the letters I and O or the digits 0 and 1, because they look too much alike. Please look at it again."),
        };
        is_ours.set(true);
        says.set(why, Tok::Bad);
        says.relayout();
        says.ui().announce(why);
    });
    field
}
/// There is a newer Furl. In the same place, and with what is wrong, if something is.
pub struct NewVersion {
    base: Base,
    head: Rc<Words>,
    line: Rc<Words>,
    main: Rc<Button>,
    later: Rc<Button>,
}
impl NewVersion {
    /// Left and right of it, and above.
    const AROUND: (f32, f32) = (24.0, 4.0);

    pub fn new(app: &Weak<App>, update: &Update, may_change: bool, problem: Option<&str>) -> Rc<Self> {
        let head = Words::new(t!("Furl {} is available", update.version), Type::RowStrong, Tok::Text1);
        let of_any = furl_app::base::words::of_any;
        let (line, tone) = match &update.why {
            why if problem.is_some() => {
                let all: Vec<String> = problem.into_iter().chain(why.as_deref()).map(of_any).collect();
                (all.join("\n"), Tok::Bad)
            }
            _ if update.is_coming => {
                (t!("It will be installed as soon as no backup is running and Furl is closed.").into(), Tok::Text2)
            }
            Some(why) => (of_any(why), Tok::Bad),
            None if !may_change => (t!("To install it, continue as administrator.").into(), Tok::Text2),
            None => (t!("It also updates Furl Backup. Your backups and settings stay.").into(), Tok::Text2),
        };
        let line = Words::new(line, Type::Row.wrapped(), tone);
        let (main, later) = (Button::new(t!("Update now"), Icon::None, Look::Accent), Button::plain(t!("Later")));
        main.on_click(when(app, App::update_now));
        later.on_click(when(app, App::put_update_off));
        // the page has a button for more rights already
        main.show(!update.is_coming && may_change);
        later.show(!update.is_coming);
        let strip = Rc::new_cyclic(|me| Self { base: Base::new(me), head, line, main, later });
        strip.add(strip.head.clone());
        strip.add(strip.line.clone());
        strip.add(strip.main.clone()).set_tag("update");
        strip.add(strip.later.clone()).set_tag("later");
        strip
    }
    /// So much do the buttons take.
    fn buttons(&self) -> f32 {
        let all = [&self.main, &self.later].into_iter().filter(|x| x.visible());
        all.map(|x| x.measure(0.0).w + 8.0).sum()
    }
    fn card(&self) -> Rect {
        let mut r = self.rect().inset_by(Self::AROUND.0, 0.0);
        r.cut_top(Self::AROUND.1, 0.0);
        r
    }
}
impl Widget for NewVersion {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let inside = max_width - 2.0 * Self::AROUND.0 - 56.0 - self.buttons();
        let words = self.head.measure(inside).h + self.line.measure(inside).h;
        size(max_width, words.max(34.0) + 22.0 + Self::AROUND.1)
    }
    fn layout(&self) {
        let mut r = self.card().inset_by(14.0, 11.0);
        r.cut_left(16.0, 12.0);
        for button in [&self.later, &self.main].into_iter().filter(|x| x.visible()) {
            let wanted = button.measure(0.0);
            button.place(r.cut_right(wanted.w, 8.0).middle(wanted.w, wanted.h));
        }
        let (head, line) = (self.head.measure(r.w).h, self.line.measure(r.w).h);
        let mut r = r.middle(r.w, head + line);
        self.head.place(r.cut_top(head, 0.0));
        self.line.place(r);
    }
    fn paint(&self, c: &Canvas) {
        let card = self.card();
        c.fill(card, c[Tok::Surface1], 8.0);
        c.stroke(card, c[Tok::Accent].alpha(0.6), 8.0);
        c.circle(point(card.x + 20.0, card.y + card.h / 2.0), 4.0, c[Tok::Accent]);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
}

// ---- a field that opens a menu

/// Shows what is chosen, and a click opens the rest. Switched off it only says how things are, in as many lines as that takes.
pub struct DropDown {
    base: Base,
    control: Control,
    name: String,
    /// A field as for text. Otherwise only words at the right end of a line.
    boxed: bool,
    icon: Cell<Icon>,
    text: RefCell<String>,
    note: RefCell<String>,
    pub on_open: Handler,
}
impl DropDown {
    pub fn new(name: impl Into<String>, boxed: bool) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            name: name.into(),
            boxed,
            icon: Cell::default(),
            text: RefCell::default(),
            note: RefCell::default(),
            on_open: Handler::default(),
        })
    }
    pub fn set(&self, text: impl Into<String>) {
        self.set_all(Icon::None, text, "");
    }
    /// `note`: quieter, at the right end.
    pub fn set_all(&self, icon: Icon, text: impl Into<String>, note: impl Into<String>) {
        let (text, note) = (text.into(), note.into());
        let same = self.icon.replace(icon) == icon;
        if !same | (self.text.replace(text.clone()) != text) | (self.note.replace(note.clone()) != note) {
            self.relayout();
        }
    }
    /// One line for each choice, the present one with a mark.
    pub fn open<T: Clone + PartialEq + 'static>(
        &self, all: Vec<(String, T)>, now: Option<&T>, more: Vec<MenuItem>, chosen: impl Fn(T) + 'static,
    ) {
        let (start, chosen) = (all.iter().position(|x| now == Some(&x.1)).unwrap_or(0), Rc::new(chosen));
        let mark = |x: &T| if now == Some(x) { Icon::Check } else { Icon::None };
        let mut entries: Vec<MenuItem> = Vec::new();
        for (text, value) in all {
            let (icon, chosen) = (mark(&value), chosen.clone());
            entries.push(MenuItem::new(text, icon, move || chosen(value.clone())));
        }
        entries.extend(more);
        open_menu_under(&self.ui(), self.rect(), entries, start);
    }
    fn lines(&self) -> TextStyle {
        if self.enabled() { Type::Row.into() } else { Type::Row.wrapped() }
    }
    const ARROW: f32 = 22.0;
}
impl Widget for DropDown {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn click(&self) {
        if self.enabled() {
            self.on_open.call();
        }
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        if e.vk == key::DOWN && self.enabled() {
            self.on_open.call();
            return true;
        }
        self.control_key(e)
    }
    fn measure(&self, max_width: f32) -> Size {
        let (text, ui) = (self.text.borrow(), self.ui());
        if !self.boxed {
            return size((ui.text().measure(&text, Type::Row).w + Self::ARROW + 16.0).min(max_width), 28.0);
        }
        let h = ui.text().measure_in(&text, self.lines(), max_width - 20.0).h;
        size(max_width, if self.enabled() { 32.0 } else { (h + 14.0).ceil().max(32.0) })
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let (hover, press, on) = (c.follow(&self.control.hover), c.follow(&self.control.press), self.enabled());
        let (hover, press) = if on { (hover, press) } else { (0.0, 0.0) };
        let r = self.rect();
        if self.boxed {
            let fill = c[Surface1].mix(c[Surface2], hover).mix(c[Surface3], press);
            c.fill(r, fill.alpha(if on { 1.0 } else { DIM }), RADIUS);
            c.stroke(r, c[if on { LineStrong } else { Line }].mix(c[Text3], hover.max(press)), RADIUS);
        } else if hover.max(press) > 0.0 {
            c.fill(r, c[Surface2].alpha(0.0).mix(c[Surface2], hover).mix(c[Surface3], press), RADIUS);
            c.stroke(r, c[Line].alpha(0.0).mix(c[LineStrong], hover.max(press)), RADIUS);
        }
        let mut line = r.inset_by(if self.boxed { 10.0 } else { 8.0 }, 0.0);
        if on {
            c.icon_sized(
                line.cut_right(12.0, Self::ARROW - 12.0),
                Icon::ChevronDown,
                c[Text2].mix(c[Text1], hover),
                10.0,
            );
        }
        if self.icon.get().is_some() {
            c.icon(line.cut_left(16.0, 10.0), self.icon.get(), c[Text2]);
        }
        let note = &*self.note.borrow();
        if !note.is_empty() {
            let w = c.measure(note, Type::Caption).w.min(line.w * 0.5);
            c.text(line.cut_right(w, 10.0), note, Type::Caption.end(), c[Text2]);
        }
        let (text, ink) = (&*self.text.borrow(), c[if on { Text1 } else { Text2 }]);
        if self.boxed && !on {
            c.text(line, text, self.lines(), ink);
        } else {
            // the name of a server or a rule may be too long
            let text = c.text_engine.fit_middle(text, Type::Row, line.w);
            c.text(line, &text, if self.boxed { Type::Row.into() } else { Type::Row.end() }, ink);
        }
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(r, RADIUS, ring);
        }
    }
    fn role(&self) -> Role {
        Role::Button
    }
    fn label(&self) -> String {
        let (text, note) = (self.text.borrow(), self.note.borrow());
        let text = if text.is_empty() { self.name.clone() } else { format!("{}: {text}", self.name) };
        if note.is_empty() { text } else { format!("{text}, {note}") }
    }
}

// ---- two cards, one of them chosen

pub struct Choice {
    base: Base,
    control: Control,
    name: String,
    /// Name, and a few words about it.
    options: [(&'static str, &'static str); 2],
    selected: Cell<usize>,
    hot: Cell<Option<usize>>,
    pub on_change: Handler<usize>,
}
impl Choice {
    const GAP: f32 = 10.0;
    pub fn new(name: impl Into<String>, options: [(&'static str, &'static str); 2]) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            name: name.into(),
            options,
            selected: Cell::default(),
            hot: Cell::default(),
            on_change: Handler::default(),
        })
    }
    pub fn select(&self, i: usize) {
        self.selected.set(i);
        self.repaint();
    }
    fn card(&self, i: usize) -> Rect {
        let (r, w) = (self.rect(), (self.rect().w - Self::GAP) / 2.0);
        rect(r.x + i as f32 * (w + Self::GAP), r.y, w, r.h)
    }
    fn index_at(&self, p: Point) -> Option<usize> {
        (0..2).find(|&i| self.card(i).contains(p))
    }
    fn pick(&self, i: usize) {
        if self.enabled() && self.selected.replace(i) != i {
            self.repaint();
            self.on_change.tell(&i);
        }
    }
}
impl Widget for Choice {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn measure(&self, max_width: f32) -> Size {
        let (ui, w) = (self.ui(), (max_width - Self::GAP) / 2.0 - 28.0);
        let note = |o: &(&str, &str)| ui.text().measure_in(o.1, Type::Row.wrapped(), w).h;
        let notes = self.options.iter().map(note).fold(0.0, f32::max);
        size(max_width, (24.0 + ui.text().line_height(Type::BodyStrong) + 4.0 + notes).ceil())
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
        if self.control.up(&self.base, e)
            && let Some(i) = self.index_at(e.at)
        {
            self.pick(i);
        }
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        match e.vk {
            key::LEFT | key::UP => self.pick(0),
            key::RIGHT | key::DOWN => self.pick(1),
            _ => return false,
        }
        true
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let (press, ring) = (c.follow(&self.control.press), self.control.ring(c));
        for (i, (name, note)) in self.options.iter().enumerate() {
            let (r, on, hot) = (self.card(i), self.selected.get() == i, self.hot.get() == Some(i));
            let fill = match (hot, on) {
                (true, true) => c[Surface3],
                (true, false) => c[Surface2].mix(c[Surface3], press),
                (false, _) => c[if on { Surface2 } else { Surface1 }],
            };
            c.fill(r, fill, 8.0);
            let line = if hot { LineStrong } else { Line };
            c.stroke_wide(r, c[if on { Accent } else { line }], 8.0, if on { 2.0 } else { 0.0 });
            if on && ring > 0.0 {
                c.focus_ring(r, 8.0, ring);
            }
            let mut words = r.inset_by(14.0, 12.0);
            let high = c.text_engine.line_height(Type::BodyStrong);
            c.text_top(words.cut_top(high, 4.0), name, Type::BodyStrong, c[Text1]);
            c.text_top(words, note, Type::Row.wrapped(), c[Text2]);
        }
    }
    fn role(&self) -> Role {
        Role::Radio
    }
    fn label(&self) -> String {
        self.name.clone()
    }
    fn value(&self) -> String {
        self.options[self.selected.get()].0.into()
    }
    fn items(&self) -> Range<usize> {
        0..2
    }
    fn item(&self, i: usize) -> Item {
        let (name, note) = self.options[i];
        Item {
            name: format!("{name}. {note}"),
            rect: self.card(i),
            role: Role::Radio,
            selected: self.selected.get() == i,
            position: i + 1,
            count: 2,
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

// ---- a line that can be ticked

/// A drive, or a server that was found.
pub struct Tick {
    base: Base,
    control: Control,
    /// One of several. Otherwise each can be ticked on its own.
    is_one_of: bool,
    icon: Icon,
    name: String,
    about: String,
    on: Cell<bool>,
    pub on_click: Handler,
}
impl Tick {
    pub fn new(is_one_of: bool, icon: Icon, name: String, about: String) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            is_one_of,
            icon,
            name,
            about,
            on: Cell::default(),
            on_click: Handler::default(),
        })
    }
    pub fn set_on(&self, on: bool) {
        if self.on.replace(on) != on {
            self.repaint();
        }
    }
    pub fn on(&self) -> bool {
        self.on.get()
    }
    /// The tick and the icon.
    const BEFORE: f32 = 18.0 + 12.0 + 16.0 + 12.0;
}
impl Widget for Tick {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn click(&self) {
        if self.enabled() {
            self.on_click.call();
        }
    }
    fn measure(&self, max_width: f32) -> Size {
        let ui = self.ui();
        let about = ui.text().measure_in(&self.about, Type::Caption.wrapped(), max_width - Self::BEFORE).h;
        size(max_width, (ui.text().line_height(Type::Row) + about + 11.0).ceil())
    }
    fn paint(&self, c: &Canvas) {
        let (hover, press) = (c.follow(&self.control.hover), c.follow(&self.control.press));
        let mut line = self.rect();
        let usable = self.enabled();
        let square = line.cut_left(18.0, 12.0).middle(18.0, 18.0);
        let on = if self.on() { 1.0 } else { 0.0 };
        {
            let _dim = c.layer(if usable { 1.0 } else { DIM }, self.rect().inset(-6.0));
            if self.is_one_of {
                let rest = c[Tok::Text3].mix(c[Tok::Text1], hover.max(press));
                c.ring(
                    square.centre(),
                    8.0,
                    if self.on() { c[Tok::Accent] } else { rest },
                    if self.on() { 5.0 } else { 1.5 },
                );
            } else {
                let (hover, press) = if usable { (hover, press) } else { (0.0, 0.0) };
                draw_check(c, square, on, hover, press);
            }
            c.icon(line.cut_left(16.0, 12.0), self.icon, c[Tok::Text1]);
        }
        let name = c.text_engine.line_height(Type::Row);
        let about = c.measure_in(&self.about, Type::Caption.wrapped(), line.w).h;
        let mut words = line.middle(line.w, name + about);
        let ink = c[if usable { Tok::Text1 } else { Tok::Text2 }];
        let first = words.cut_top(name, 0.0);
        c.text_top(first, &c.text_engine.fit_middle(&self.name, Type::Row, first.w), Type::Row, ink);
        c.text_top(words, &self.about, Type::Caption.wrapped(), c[Tok::Text2]);
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(square, if self.is_one_of { 9.0 } else { 4.0 }, ring);
        }
    }
    fn role(&self) -> Role {
        Role::Checkbox
    }
    fn label(&self) -> String {
        format!("{}. {}", self.name, self.about)
    }
    fn checked(&self) -> Option<bool> {
        Some(self.on())
    }
}

// ---- a file or folder

pub struct PathLine {
    base: Base,
    path: PathBuf,
    pub cross: Rc<Button>,
}
impl PathLine {
    pub const HEIGHT: f32 = 32.0;
    pub fn new(path: &Path) -> Rc<Self> {
        let cross = Button::new("", Icon::Remove, Look::Ghost);
        let line = Rc::new_cyclic(|me| Self { base: Base::new(me), path: path.into(), cross });
        line.add(line.cross.clone());
        line.cross.set_label(t!("Remove {}", path.display()));
        line.cross.set_tooltip(t!("Remove"));
        line
    }
}
impl Widget for PathLine {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, Self::HEIGHT)
    }
    fn layout(&self) {
        let mut r = self.rect();
        self.cross.place(r.cut_right(26.0, 0.0).middle(26.0, 26.0));
    }
    /// Where the pointer has to be for the whole path.
    fn takes_mouse(&self) -> bool {
        true
    }
    fn tooltip(&self) -> String {
        let (text, r) = (self.path.display().to_string(), self.rect());
        if self.ui().text().measure(&text, Type::Row).w > r.w - 34.0 { text } else { String::new() }
    }
    fn paint(&self, c: &Canvas) {
        let mut line = self.rect();
        line.cut_right(34.0, 0.0);
        let text = c.text_engine.fit_middle(&self.path.display().to_string(), Type::Row, line.w);
        c.text(line, &text, Type::Row, c[Tok::Text1]);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Text
    }
    fn label(&self) -> String {
        self.path.display().to_string()
    }
}

// ---- days of the week

/// One of seven.
struct Day {
    base: Base,
    control: Control,
    /// From Monday on.
    number: usize,
    on: Cell<bool>,
    on_change: Handler,
}
impl Widget for Day {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn click(&self) {
        self.on.set(!self.on.get());
        self.repaint();
        self.on_change.call();
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let (hover, press, r) = (c.follow(&self.control.hover), c.follow(&self.control.press), self.rect());
        let (fill, line, ink) = if self.on.get() {
            (c[Accent].mix(c[AccentHover], hover).mix(c[AccentPressed], press), c[Accent], c[OnAccent])
        } else {
            (c[Surface1].mix(c[Surface2], hover).mix(c[Surface3], press), c[LineStrong].mix(c[Text3], hover), c[Text1])
        };
        c.fill(r, fill, RADIUS);
        c.stroke(r, line, RADIUS);
        c.text(r, &format::weekday(self.number, false), Type::Row.centre(), ink);
        let ring = self.control.ring(c);
        if ring > 0.0 {
            c.focus_ring(r, RADIUS, ring);
        }
    }
    fn role(&self) -> Role {
        Role::Toggle
    }
    fn label(&self) -> String {
        format::weekday(self.number, true)
    }
    fn checked(&self) -> Option<bool> {
        Some(self.on.get())
    }
}
pub struct Days {
    base: Base,
    days: Vec<Rc<Day>>,
    pub on_change: Handler<[bool; 7]>,
}
impl Days {
    pub fn new() -> Rc<Self> {
        let day = |number| {
            Rc::new_cyclic(|me: &Weak<Day>| Day {
                base: Base::new(me),
                control: Control::default(),
                number,
                on: Cell::default(),
                on_change: Handler::default(),
            })
        };
        let all = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            days: (0..7).map(day).collect(),
            on_change: Handler::default(),
        });
        for day in &all.days {
            all.add(day.clone());
            day.on_change.set(when(&Rc::downgrade(&all), |all: &Self| all.on_change.tell(&all.get())));
        }
        all
    }
    pub fn get(&self) -> [bool; 7] {
        std::array::from_fn(|i| self.days[i].on.get())
    }
    pub fn set(&self, on: [bool; 7]) {
        self.days.iter().zip(on).for_each(|(day, on)| day.on.set(on));
        self.repaint();
    }
}
impl Widget for Days {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 30.0)
    }
    fn layout(&self) {
        let (r, w) = (self.rect(), (self.rect().w - 6.0 * 4.0) / 7.0);
        self.days.iter().enumerate().for_each(|(i, day)| day.place(rect(r.x + i as f32 * (w + 4.0), r.y, w, r.h)));
    }
}

// ---- where things go

/// One below the other, each as high as it has to be. What is hidden or empty takes no room.
pub struct Stack {
    base: Base,
    /// Above each of them, unless it has one of its own.
    gap: f32,
    gaps: RefCell<Vec<(u32, f32)>>,
}
impl Stack {
    pub fn new(gap: f32) -> Rc<Self> {
        Rc::new_cyclic(|me| Self { base: Base::new(me), gap, gaps: RefCell::default() })
    }
    pub fn put<T: Widget>(&self, gap: f32, child: &Rc<T>) {
        self.gaps.borrow_mut().push((child.id(), gap));
        self.add(child.clone());
    }
    /// Gap and height of each.
    fn plan(&self, width: f32) -> Vec<(Rc<dyn Widget>, f32, f32)> {
        let (mut all, gaps) = (Vec::new(), self.gaps.borrow());
        for child in self.children() {
            let high = if child.visible() { child.measure(width).h } else { 0.0 };
            let gap = gaps.iter().find(|x| x.0 == child.id()).map_or(self.gap, |x| x.1);
            let is_first = all.iter().all(|x: &(_, f32, f32)| x.2 == 0.0);
            all.push((child, if high == 0.0 || is_first { 0.0 } else { gap }, high));
        }
        all
    }
}
impl Widget for Stack {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.plan(max_width).iter().map(|x| x.1 + x.2).sum())
    }
    fn layout(&self) {
        let mut r = self.rect();
        for (child, gap, high) in self.plan(r.w) {
            r.cut_top(gap, 0.0);
            child.place(rect(r.x, r.y, r.w, high));
            r.y += high;
        }
    }
}

/// How wide something is in a line.
#[derive(Clone, Copy)]
pub enum Wide {
    /// As it has to be.
    Own,
    /// What the others leave.
    Rest,
    /// So much, and more if words need more.
    Fixed(f32),
}
/// One beside the other.
pub struct Line {
    base: Base,
    gap: f32,
    /// If there is no room for all of it, one goes below the other.
    folds: Cell<bool>,
    parts: Vec<Wide>,
}
impl Line {
    pub fn new(gap: f32, parts: &[(Wide, Rc<dyn Widget>)]) -> Rc<Self> {
        let line = Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            gap,
            folds: Cell::default(),
            parts: parts.iter().map(|x| x.0).collect(),
        });
        parts.iter().for_each(|x| line.adopt(x.1.clone(), usize::MAX));
        line
    }
    pub fn folding(self: Rc<Self>) -> Rc<Self> {
        self.folds.set(true);
        self
    }
    fn is_folded(&self, width: f32) -> bool {
        let wide = || self.children().iter().map(|x| x.measure(1e5).w + self.gap).sum::<f32>() - self.gap;
        self.folds.get() && wide() > width
    }
    fn plan(&self, width: f32) -> Vec<(Rc<dyn Widget>, f32)> {
        let all: Vec<_> = self.children().into_iter().zip(&self.parts).filter(|x| x.0.visible()).collect();
        let room = self.ui().text().room();
        let own = |(child, wide): &(Rc<dyn Widget>, &Wide)| match wide {
            Wide::Own => child.measure(width).w.ceil().min(width),
            Wide::Fixed(w) => w * room,
            Wide::Rest => 0.0,
        };
        let used: f32 = all.iter().map(own).sum::<f32>() + self.gap * all.len().saturating_sub(1) as f32;
        let wide =
            |x: &(Rc<dyn Widget>, &Wide)| if matches!(x.1, Wide::Rest) { (width - used).max(0.0) } else { own(x) };
        all.iter().map(|x| (x.0.clone(), wide(x))).collect()
    }
}
impl Widget for Line {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        if self.is_folded(max_width) {
            return size(max_width, self.children().iter().map(|x| x.measure(max_width).h).sum());
        }
        size(max_width, self.plan(max_width).iter().map(|(child, w)| child.measure(*w).h).fold(0.0, f32::max))
    }
    fn layout(&self) {
        let mut r = self.rect();
        if self.is_folded(r.w) {
            for child in self.children() {
                let wanted = child.measure(r.w);
                let line = r.cut_top(wanted.h, 0.0);
                // what has room around its words when the pointer is over it is in line with the others
                let out = if child.takes_mouse() { 8.0 } else { 0.0 };
                child.place(rect(line.x - out, line.y, wanted.w.min(line.w + out), line.h));
            }
            return;
        }
        for (child, w) in self.plan(r.w) {
            let h = child.measure(w).h;
            child.place(r.cut_left(w, self.gap).middle(w, h));
        }
    }
}

/// The card behind a few things that belong together.
pub struct Panel {
    base: Base,
    around: (f32, f32),
    inside: Rc<dyn Widget>,
}
impl Panel {
    pub fn new(around: (f32, f32), inside: Rc<dyn Widget>) -> Rc<Self> {
        let panel = Rc::new_cyclic(|me| Self { base: Base::new(me), around, inside });
        panel.adopt(panel.inside.clone(), 0);
        panel
    }
}
impl Widget for Panel {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.inside.measure(max_width - 2.0 * self.around.0).h + 2.0 * self.around.1)
    }
    fn layout(&self) {
        self.inside.place(self.rect().inset_by(self.around.0, self.around.1));
    }
    fn paint(&self, c: &Canvas) {
        draw_panel(c, self.rect());
        self.paint_children(c);
    }
}
pub fn draw_panel(c: &Canvas, r: Rect) {
    c.fill(r, c[Tok::Surface1], 10.0);
    c.stroke(r, c[Tok::Line], 10.0);
}
