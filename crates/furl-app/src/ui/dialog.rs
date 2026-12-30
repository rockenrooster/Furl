//! A card in the middle of a dimmed window: a title, a sentence, an optional body, buttons.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::anim::RISE;
use super::controls::{Button, Look};
use super::ui::{Overlay, OverlayKind, OverlayState};
use super::widget::*;
use crate::base::geom::*;
use crate::gfx::canvas::{Canvas, translation};
use crate::gfx::icons::Icon;
use crate::gfx::text::Type;
use crate::gfx::theme::{Color, Tok};

const PAD: f32 = 24.0;
const BUTTONS: f32 = 32.0;

pub struct Dialog {
    me: Weak<Dialog>,
    base: Base,
    overlay: OverlayState,
    title: String,
    message: RefCell<String>,
    width: f32,
    icon: Cell<(Icon, Tok)>,
    body: RefCell<Option<Rc<dyn Widget>>>,
    corner: RefCell<Option<Rc<dyn Widget>>>,
    first_focus: Link,
    buttons: RefCell<Vec<Rc<Button>>>,
    card: Cell<Rect>,
    /// Escape
    pub on_cancel: Handler,
    /// Whatever has closed it, but only once.
    pub on_closed: Handler,
}
impl Dialog {
    pub const WIDTH: f32 = 440.0;

    pub fn new(title: impl Into<String>, message: impl Into<String>, width: f32) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            overlay: OverlayState::new(OverlayKind::Sheet),
            title: title.into(),
            message: RefCell::new(message.into()),
            width,
            icon: Cell::new((Icon::None, Tok::Text1)),
            body: RefCell::default(),
            corner: RefCell::default(),
            first_focus: Link::default(),
            buttons: RefCell::default(),
            card: Cell::default(),
            on_cancel: Handler::default(),
            on_closed: Handler::default(),
        })
    }
    pub fn set_message(&self, message: impl Into<String>) {
        *self.message.borrow_mut() = message.into();
        self.relayout();
    }
    pub fn set_icon(&self, icon: Icon, color: Tok) {
        self.icon.set((icon, color));
    }
    /// The body sits between the message and the buttons, as high as it measures, or what fits.
    pub fn set_body<T: Widget>(&self, body: Rc<T>) -> Rc<T> {
        *self.body.borrow_mut() = Some(body.clone());
        self.add(body)
    }
    fn add_any_button(&self, text: &str, look: Look, closes: bool, action: impl Fn() + 'static) -> Rc<Button> {
        let button = self.add(Button::new(text, Icon::None, look));
        let me = self.me.clone();
        button.on_click(move || {
            if closes && let Some(dialog) = me.upgrade() {
                dialog.close();
            }
            action();
        });
        self.buttons.borrow_mut().push(button.clone());
        button
    }
    /// Enter presses the first visible button. It closes the dialog.
    pub fn add_button(&self, text: &str, look: Look, action: impl Fn() + 'static) -> Rc<Button> {
        self.add_any_button(text, look, true, action)
    }
    /// The dialog stays.
    pub fn add_staying_button(&self, text: &str, look: Look, action: impl Fn() + 'static) -> Rc<Button> {
        self.add_any_button(text, look, false, action)
    }
    /// A child shown left of the buttons.
    pub fn set_corner<T: Widget>(&self, corner: Rc<T>) -> Rc<T> {
        *self.corner.borrow_mut() = Some(corner.clone());
        self.add(corner)
    }
    pub fn set_first_focus(&self, w: &dyn Widget) {
        self.first_focus.set(Some(&w.this()));
    }
    pub fn close(&self) {
        if let Some(ui) = self.try_ui() {
            ui.close(self);
        }
    }
    /// If there was no limit: that of the card.
    pub fn wanted_size(&self, max_width: f32) -> Size {
        let width = (self.width * self.ui().text().room()).min(max_width - 32.0);
        let body = self.body.borrow().clone().filter(|b| b.visible());
        let body = body.map_or(0.0, |b| b.measure(width - 2.0 * PAD).h);
        size(width, self.fixed_height(width) + if body > 0.0 { body + 16.0 } else { 0.0 })
    }
    /// Of the title and the message.
    fn words_height(&self, width: f32) -> f32 {
        let ui = self.ui();
        let text_width = width - 2.0 * PAD - if self.icon.get().0.is_some() { 32.0 } else { 0.0 };
        let title = ui.text().shape(&self.title, Type::Heading.wrapped(), text_width).height.ceil();
        let message = &*self.message.borrow();
        let high = || ui.text().measure_in(message, Type::Body.wrapped(), text_width).h + 8.0;
        title + if message.is_empty() { 0.0 } else { high() }
    }
    /// Without the body.
    fn fixed_height(&self, width: f32) -> f32 {
        let buttons = if self.buttons.borrow().is_empty() { 0.0 } else { 24.0 + BUTTONS };
        PAD + self.words_height(width) + buttons + PAD
    }
    pub fn card(&self) -> Rect {
        self.card.get()
    }
    /// The first one that is there.
    fn main_button(&self) -> Option<Rc<Button>> {
        self.buttons.borrow().iter().find(|b| b.visible()).cloned()
    }
}
impl Overlay for Dialog {
    fn overlay(&self) -> &OverlayState {
        &self.overlay
    }
    fn closed(&self) {
        self.on_closed.call();
    }
    fn first_focus(&self) -> Option<Rc<dyn Widget>> {
        self.first_focus.get().or_else(|| self.main_button().map(|b| b as Rc<dyn Widget>))
    }
    fn dismiss(&self) -> bool {
        if !self.on_cancel.is_set() {
            return true;
        }
        self.close();
        self.on_cancel.call();
        false
    }
}
impl Widget for Dialog {
    fn base(&self) -> &Base {
        &self.base
    }
    fn takes_mouse(&self) -> bool {
        true
    }
    fn mouse_down(&self, _: &MouseEvent) -> bool {
        true
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        if e.vk == key::ENTER
            && !e.mods.ctrl
            && !e.mods.alt
            && let Some(main) = self.main_button()
        {
            if !e.repeat {
                main.invoke();
            }
            return true;
        }
        // Left and right walk along the buttons, as in a message box.
        if matches!(e.vk, key::LEFT | key::RIGHT) {
            let (ui, buttons) = (self.ui(), self.buttons.borrow().clone());
            if let Some(i) = buttons.iter().position(|b| ui.has_focus(b.id())) {
                let n = buttons.len();
                let next: Rc<dyn Widget> = buttons[(i + if e.vk == key::LEFT { n - 1 } else { 1 }) % n].clone();
                ui.focus(Some(&next), true);
                return true;
            }
        }
        false
    }
    fn layout(&self) {
        let (all, ui) = (self.rect(), self.ui());
        let width = (self.width * ui.text().room()).min(all.w - 32.0);
        let inner = width - 2.0 * PAD;
        let (words, fixed) = (self.words_height(width), self.fixed_height(width));
        let buttons = self.buttons.borrow().clone();
        let top_limit = ui.frame_height() + 8.0;
        let room = all.h - top_limit - 16.0;
        let body = self.body.borrow().clone();
        let body_height = match &body {
            Some(body) if body.visible() => body.measure(inner).h.min(room - fixed - 16.0),
            _ => 0.0,
        };
        let height = fixed + if body_height > 0.0 { body_height + 16.0 } else { 0.0 };
        // Whole pixels keep the hairlines crisp.
        let x = ((all.w - width) / 2.0).round();
        let y = ((all.h - height) / 2.0).max(top_limit).round();
        self.card.set(rect(x, y, width, height));

        let mut r = self.card().inset(PAD);
        r.cut_top(words, 0.0);
        if !buttons.is_empty() {
            let mut row = r.cut_bottom(BUTTONS, 24.0);
            for button in buttons.iter().rev().filter(|b| b.visible()) {
                let w = button.measure(row.w).w.max(88.0);
                button.place(row.cut_right(w, 8.0));
            }
            let corner = self.corner.borrow().clone();
            if let Some(corner) = corner {
                let size = corner.measure(row.w);
                corner.place(rect(row.x, row.y + (row.h - size.h) / 2.0, size.w.min(row.w), size.h));
            }
        }
        if let Some(body) = body {
            r.cut_top(16.0, 0.0);
            body.place(rect(r.x, r.y, r.w, body_height));
        }
    }
    fn paint(&self, c: &Canvas) {
        let (shown, card, dark) = (self.overlay.shown(c), self.card(), c.theme.dark);
        c.fill(self.rect(), Color::black(if dark { 0.50 } else { 0.32 } * shown), 0.0);
        let _rise = c.transform(translation(0.0, if self.overlay.closing() { 0.0 } else { (1.0 - shown) * RISE }));
        let _fade = c.layer(shown, card.inset(-70.0));
        c.shadow(card, 10.0, 44.0, 14.0, if dark { 0.60 } else { 0.24 });
        c.fill(card, c[if dark { Tok::Surface1 } else { Tok::Bg }], 10.0);
        c.stroke(card, c[if dark { Tok::LineStrong } else { Tok::Line }], 10.0);

        let mut r = card.inset(PAD);
        let (icon, color) = self.icon.get();
        if icon.is_some() {
            let place = r.cut_left(20.0, 12.0);
            c.icon_sized(rect(place.x, place.y + 2.0, 20.0, 20.0), icon, c[color], 20.0);
        }
        let title = Type::Heading.wrapped();
        c.text_top(r, &self.title, title, c[Tok::Text1]);
        r.cut_top(c.text_engine.shape(&self.title, title, r.w).height.ceil(), 8.0);
        c.text_top(r, &self.message.borrow(), Type::Body.wrapped(), c[Tok::Text2]);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Dialog
    }
    fn label(&self) -> String {
        self.title.clone()
    }
    fn value(&self) -> String {
        self.message.borrow().clone()
    }
}
