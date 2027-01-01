//! What can be seen instead of the backups when the service does not answer. Never an empty list: that would look as if there were no backups.
use std::rc::{Rc, Weak};

use furl_app::base::geom::*;
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::widget::*;

use super::app::{App, Page, Place};
use super::parts::Words;
use crate::model::View;

pub struct SilentPage {
    base: Base,
    app: Weak<App>,
    title: Rc<Words>,
    about: Rc<Words>,
    again: Rc<Button>,
}
impl SilentPage {
    pub fn new(app: &Weak<App>) -> Rc<Self> {
        let about = t!("Your backup files are still there, but scheduled backups may not run until it answers again.");
        let page = Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            app: app.clone(),
            title: Words::new(t!("The backup service isn't answering"), Type::Heading.centre().wrapped(), Tok::Text1),
            about: Words::new(about, Type::Body.centre().wrapped(), Tok::Text2),
            again: Button::new(t!("Try again"), Icon::None, Look::Accent),
        });
        page.add(page.title.clone());
        page.add(page.about.clone());
        page.add(page.again.clone()).set_tag("again");
        page.again.may_say([t!("Try again"), t!("Trying...")]);
        page.again.on_click(when(&Rc::downgrade(&page), |page: &Self| {
            page.again.set_text(t!("Trying..."));
            if let Some(app) = page.app.upgrade() {
                app.look();
            }
        }));
        page
    }
}
impl Page for SilentPage {
    fn news(&self, _: Option<&View>) {
        self.again.set_text(t!("Try again"));
    }
    fn has_back(&self) -> bool {
        self.app.upgrade().is_some_and(|app| [Place::Others, Place::Stick].contains(&app.place()))
    }
}
impl Widget for SilentPage {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let all = self.rect().inset_by(24.0, 0.0);
        let w = all.w.min(460.0 * self.ui().text().room());
        let high = self.title.measure(w).h + 8.0 + self.about.measure(w).h + 20.0 + 32.0;
        let mut r = all.middle(w, high + 44.0);
        r.cut_top(44.0, 0.0);
        self.title.cut_top(&mut r, 8.0);
        self.about.cut_top(&mut r, 20.0);
        self.again.place(r.middle(self.again.measure(0.0).w.max(120.0), 32.0));
    }
    fn paint(&self, c: &Canvas) {
        let title = self.title.rect();
        c.icon_sized(rect(title.x, title.y - 44.0, title.w, 32.0), Icon::Warning, c[Tok::Warn], 28.0);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        t!("The backup service isn't answering").into()
    }
}
