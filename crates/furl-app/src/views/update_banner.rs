//! A new version of Furl, told between title bar and view. It takes neither the focus nor the view, and waits until somebody
//! has time for it. What is new in that version is in the sheet.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::update_sheet::{Show, Standing, available_text};
use crate::base::geom::*;
use crate::core::app::App;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::{TextStyle, Type};
use crate::gfx::theme::Tok;
use crate::ui::controls::{Button, Look};
use crate::ui::widget::*;

pub struct UpdateBanner {
    base: Base,
    app: Weak<App>,
    installed: bool,
    /// What's new
    news: Rc<Button>,
    main: Rc<Button>,
    /// Or "Cancel", while it downloads.
    later: Rc<Button>,
    standing: RefCell<Standing>,
    /// Between the dot and the buttons.
    text: Cell<Rect>,
}
impl UpdateBanner {
    /// Left and right of it, as in the lists below.
    const MARGIN: f32 = 12.0;
    /// Under it.
    const GAP: f32 = 8.0;
    const DOT: f32 = 8.0;

    pub fn new(app: &Rc<App>, installed: bool) -> Rc<Self> {
        let me = Rc::downgrade(app);
        let banner = Rc::new_cyclic(|b: &Weak<Self>| Self {
            base: Base::new(b),
            app: me.clone(),
            installed,
            news: Button::new(t!("What's new"), Icon::None, Look::Ghost),
            main: Button::new("", Icon::None, Look::Accent),
            later: Button::plain(""),
            standing: RefCell::new(Standing::of(app, installed)),
            text: Cell::default(),
        });
        for (button, tag) in
            [(&banner.news, "banner-news"), (&banner.main, "banner-update"), (&banner.later, "banner-later")]
        {
            banner.add(button.clone()).set_tag(tag);
        }
        banner.set_tag("update-banner");
        banner.news.on_click(when(&me, |app: &App| app.show_update()));
        let this = Rc::downgrade(&banner);
        banner.main.on_click(when(&this, Self::go));
        banner.later.on_click(when(&this, Self::leave));
        banner.updates_changed();
        banner
    }
    fn go(&self) {
        let Some(app) = self.app.upgrade() else { return };
        if self.standing.borrow().show == Show::Page {
            app.open_download_page();
            app.put_update_off();
        } else {
            app.update_now();
        }
    }
    fn leave(&self) {
        let Some(app) = self.app.upgrade() else { return };
        let loading = self.standing.borrow().show == Show::Loading;
        if loading { app.cancel_update() } else { app.put_update_off() }
    }
    fn head(&self) -> String {
        self.app.upgrade().map_or(String::new(), |app| available_text(app.update_status().latest))
    }
    /// What is going on, will happen or went wrong. The button says enough about the page for downloads.
    fn line(&self) -> String {
        let standing = self.standing.borrow();
        if standing.show == Show::Page { t!("This copy can't update itself.").into() } else { standing.line.clone() }
    }
    fn style() -> TextStyle {
        TextStyle { tabular: true, ..Type::Row.into() }
    }
    fn card(&self) -> Rect {
        let mut r = self.rect().inset_by(Self::MARGIN, 0.0);
        r.h -= Self::GAP;
        r
    }
}
impl Widget for UpdateBanner {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let ui = self.ui();
        let lines = ui.text().line_height(Type::RowStrong) + ui.text().line_height(Type::Row);
        size(max_width, (lines + 14.0).max(48.0).ceil() + Self::GAP)
    }
    fn layout(&self) {
        let mut r = self.card();
        r.cut_left(14.0 + Self::DOT, 12.0);
        r.cut_right(10.0, 0.0);
        let place = |button: &Button, r: &mut Rect| {
            let wanted = button.measure(0.0);
            button.place(r.cut_right(wanted.w, 8.0).middle(wanted.w, wanted.h));
        };
        for button in [&self.later, &self.main] {
            if button.visible() {
                place(button, &mut r);
            }
        }
        // In a narrow window the sentence goes first: the sheet can be had from "Update" and the settings as well.
        let offered = matches!(self.standing.borrow().show, Show::Offer | Show::Page);
        let ui = self.ui();
        let sentence = ui.text().measure(&self.line(), Self::style()).w;
        self.news.show(offered && sentence + self.news.measure(0.0).w + 12.0 <= r.w);
        if self.news.visible() {
            place(&self.news, &mut r);
        }
        r.cut_right(4.0, 0.0);
        self.text.set(r);
    }
    fn paint(&self, c: &Canvas) {
        let (card, text) = (self.card(), self.text.get());
        c.fill(card, c[Tok::Surface1], 8.0);
        c.stroke(card, c[Tok::Accent].alpha(0.6), 8.0);
        let dot = point(card.x + 14.0 + Self::DOT / 2.0, card.y + card.h / 2.0);
        c.circle(dot, Self::DOT / 2.0, c[Tok::Accent]);

        let standing = self.standing.borrow();
        let first = c.text_engine.line_height(Type::RowStrong);
        let lines = first + c.text_engine.line_height(Type::Row);
        let mut r = text.middle(text.w, lines);
        c.text(r.cut_top(first, 0.0), &self.head(), Type::RowStrong, c[Tok::Text1]);
        c.text(r, &self.line(), Self::style(), c[standing.ink]);
        if standing.show == Show::Loading {
            let share = self.app.upgrade().map_or(0.0, |app| app.update_status().progress.clamp(0.0, 1.0) as f32);
            let bar = rect(card.x + 8.0, card.bottom() - 4.0, card.w - 16.0, 2.0);
            c.fill(bar, c[Tok::Text3].alpha(0.28), 1.0);
            c.fill(rect(bar.x, bar.y, bar.w * share, bar.h), c[Tok::Accent], 1.0);
        }
        drop(standing);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        format!("{}. {}", self.head(), self.line())
    }
    fn updates_changed(&self) {
        let (Some(app), ui) = (self.app.upgrade(), self.try_ui()) else { return };
        if app.working() && ui.is_some() {
            return; // Beside the banner there are only jobs that take a moment and keep hands off. It would flicker each time.
        }
        let standing = Standing::of(&app, self.installed);
        let (now, wait) = (standing.show, standing.wait);
        let had_focus = ui.as_ref().and_then(|ui| ui.focused()).is_some_and(|w| w.within(self));
        self.main.show(!matches!(now, Show::Loading | Show::Installing));
        self.main.set_text(standing.main);
        self.main.enable(wait.is_empty());
        self.main.set_tooltip(wait);
        self.later.show(now != Show::Installing);
        self.later.set_text(if now == Show::Loading { t!("Cancel") } else { t!("Later") });
        let before = self.standing.replace(standing);
        self.relayout();
        let Some(ui) = ui else { return };
        // The sheet says the same, if it is open.
        let news = self.standing.borrow().news(before.show, &before.line).filter(|_| !ui.modal());
        news.iter().for_each(|news| ui.announce(news));
        if had_focus && ui.focused().is_none() {
            let left = [&self.main, &self.later].into_iter().find(|b| b.visible() && b.enabled());
            ui.focus(left.map(|b| b.this()).as_ref(), ui.focus_visible());
        }
    }
}
