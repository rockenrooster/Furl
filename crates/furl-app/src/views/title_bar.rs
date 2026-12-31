//! The strip at the top: back, roll, name of the archive, update, settings, caption buttons.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::update_sheet::available_text;
use crate::base::geom::*;
use crate::base::words;
use crate::core::app::App;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::roll::{Roll, brand_bands};
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::controls::{Button, Look};
use crate::ui::host::Command;
use crate::ui::ui::Frame;
use crate::ui::widget::*;

/// What a point in the title bar means to Windows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaptionPart {
    /// One of our own buttons.
    None,
    Caption,
    Icon,
    Minimize,
    Maximize,
    Close,
}

struct CaptionButton {
    base: Base,
    control: Control,
    part: CaptionPart,
    label: &'static str,
    /// For the middle one.
    maximized: Cell<bool>,
}
impl CaptionButton {
    fn new(part: CaptionPart, label: &'static str) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            part,
            label,
            maximized: Cell::default(),
        })
    }
}
impl Widget for CaptionButton {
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
        let (hover, press) = (c.follow(&self.control.hover), c.follow(&self.control.press));
        let (r, mut ink) = (self.rect(), c[if self.ui().active() { Tok::Text1 } else { Tok::Text3 }]);
        if self.part == CaptionPart::Close {
            let red = c[Tok::CloseHover];
            c.fill(r, red.alpha(hover).mix(red.mix(c[Tok::Bg], 0.25), press), 0.0);
            ink = ink.mix(c[Tok::OnDanger], hover.max(press));
        } else {
            let fill = c[if c.theme.dark { Tok::Surface2 } else { Tok::Surface3 }];
            c.fill(r, fill.alpha(hover).mix(c[Tok::Surface3], press), 0.0);
        }
        let icon = match self.part {
            CaptionPart::Minimize => Icon::Minimize,
            CaptionPart::Maximize if self.maximized.get() => Icon::Restore,
            CaptionPart::Maximize => Icon::Maximize,
            _ => Icon::Close,
        };
        c.icon_sized(r, icon, ink, 10.0);
    }
    fn role(&self) -> Role {
        Role::Button
    }
    fn label(&self) -> String {
        words::of(self.label).into()
    }
}

pub struct TitleBar {
    base: Base,
    app: Weak<App>,
    back: Rc<Button>,
    /// Only there when there is something to be had, and the banner does not say so.
    update: Rc<Button>,
    settings: Rc<Button>,
    minimize: Rc<CaptionButton>,
    maximize: Rc<CaptionButton>,
    close: Rc<CaptionButton>,
    title: RefCell<String>,
    icon: Cell<Rect>,
    text: Cell<Rect>,
    small: Cell<bool>,
}
impl TitleBar {
    pub const HEIGHT: f32 = 44.0;

    pub fn new(app: &Weak<App>) -> Rc<Self> {
        let bar = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            app: app.clone(),
            back: Button::new("", Icon::Back, Look::Ghost),
            update: Button::new(t!("Update"), Icon::None, Look::Accent),
            settings: Button::new("", Icon::Settings, Look::Ghost),
            minimize: CaptionButton::new(CaptionPart::Minimize, "Minimise"),
            maximize: CaptionButton::new(CaptionPart::Maximize, "Maximise"),
            close: CaptionButton::new(CaptionPart::Close, "Close"),
            title: RefCell::new("Furl".into()),
            icon: Cell::default(),
            text: Cell::default(),
            small: Cell::default(),
        });
        for (button, tag) in [(&bar.back, "back"), (&bar.update, "update"), (&bar.settings, "settings")] {
            bar.add(button.clone()).set_tag(tag);
        }
        bar.speak();
        bar.back.on_click(when(app, |app: &App| app.go_back()));
        bar.update.on_click(when(app, |app: &App| app.show_update()));
        bar.settings.on_click(when(app, |app: &App| app.show_settings()));
        bar.back.show(false);
        bar.update.show(false);
        for (button, tag, command) in [
            (&bar.minimize, "minimize", Command::Minimize),
            (&bar.maximize, "maximize", Command::MaximizeOrRestore),
            (&bar.close, "close", Command::Close),
        ] {
            bar.add(button.clone()).set_tag(tag);
            button.control.on_click.set(when(app, move |app: &App| app.host().window_command(command)));
        }
        bar
    }
    /// In the language that is chosen now.
    pub fn speak(&self) {
        for (button, label, keys) in [(&self.back, t!("Back"), "Esc"), (&self.settings, t!("Settings"), "Ctrl+,")] {
            button.set_label(label);
            button.set_tooltip(format!("{label}  ({keys})"));
        }
        self.update.set_text(t!("Update"));
    }
    /// For a window that only shows one job.
    pub fn set_small(&self) {
        self.small.set(true);
        self.settings.show(false);
        self.maximize.show(false);
    }
    /// After the view has changed.
    pub fn refresh(&self) {
        let Some(app) = self.app.upgrade() else { return };
        let view = app.view();
        let title = view.as_ref().map_or("Furl".into(), |v| v.title());
        let name = view.as_ref().map_or(title.clone(), |v| v.window_title());
        self.back.show(!self.small.get() && view.is_some_and(|v| v.has_back()));
        app.host().set_title(&if name == "Furl" { name } else { format!("{name} - Furl") });
        *self.title.borrow_mut() = title;
        self.relayout();
    }
    pub fn set_maximized(&self, on: bool) {
        if self.maximize.maximized.replace(on) != on {
            self.repaint();
        }
    }
    fn caption_buttons(&self) -> impl Iterator<Item = &Rc<CaptionButton>> {
        [&self.minimize, &self.maximize, &self.close].into_iter().filter(|b| b.visible())
    }
    pub fn part_at(&self, p: Point) -> CaptionPart {
        if !self.rect().contains(p) {
            return CaptionPart::None;
        }
        if let Some(button) = self.caption_buttons().find(|b| b.rect().contains(p)) {
            return button.part;
        }
        let ours = [&self.back, &self.update, &self.settings];
        if ours.into_iter().any(|b| b.visible() && b.rect().contains(p)) {
            return CaptionPart::None;
        }
        if self.icon.get().contains(p) { CaptionPart::Icon } else { CaptionPart::Caption }
    }
}
impl Frame for TitleBar {
    fn paint_caption(&self, c: &Canvas) {
        self.caption_buttons().for_each(|b| b.paint(c));
    }
    fn caption_hit(&self, p: Point) -> Option<Rc<dyn Widget>> {
        self.caption_buttons().find(|b| b.rect().contains(p)).map(|b| b.this())
    }
}
impl Widget for TitleBar {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let mut r = self.rect();
        for button in [&self.close, &self.maximize, &self.minimize] {
            if button.visible() {
                button.place(r.cut_right(46.0, 0.0));
            }
        }
        if self.settings.visible() {
            self.settings.place(r.cut_right(40.0, 8.0).middle(32.0, 32.0));
        }
        if self.update.visible() {
            let w = self.update.measure(0.0).w;
            self.update.place(r.cut_right(w, 12.0).middle(w, 28.0));
        }
        if self.back.visible() {
            r.cut_left(8.0, 0.0);
            self.back.place(r.cut_left(32.0, 10.0).middle(32.0, 32.0));
        } else {
            r.cut_left(16.0, 0.0);
        }
        self.icon.set(r.cut_left(24.0, 8.0));
        self.text.set(r);
    }
    fn paint(&self, c: &Canvas) {
        Roll::fitted(20.0, c.scale).draw_still(c, self.icon.get(), &brand_bands(c.theme), 0.0);
        let (r, ink) = (self.text.get(), c[if self.ui().active() { Tok::Text1 } else { Tok::Text3 }]);
        c.text(r, &c.text_engine.fit_middle(&self.title.borrow(), Type::Row, r.w), Type::Row, ink);
        self.paint_children(c);
    }
    fn updates_changed(&self) {
        let Some(app) = self.app.upgrade() else { return };
        self.update.show(app.update_offered() && !app.banner_wanted() && !self.small.get());
        if self.update.visible() {
            self.update.set_tooltip(available_text(app.update_status().latest));
        }
    }
    fn role(&self) -> Role {
        Role::TitleBar
    }
    fn label(&self) -> String {
        self.title.borrow().clone()
    }
}
