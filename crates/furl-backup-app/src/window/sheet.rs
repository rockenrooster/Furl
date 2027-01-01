//! One question on a page: a title, a list in the middle, and the buttons at the bottom, always in the same place. The window of the USB stick is made of these, and so is the page that makes one.
use std::cell::Cell;
use std::rc::Rc;

use furl_app::base::geom::*;
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::scroll::ScrollView;
use furl_app::ui::widget::*;

use super::parts::{DropDown, Problem, Stack, Tick, Words, draw_panel};

/// What will be deleted, larger than anything else there, and the drive that it is on.
pub struct Goes {
    base: Base,
    what: Rc<Words>,
    drive: Rc<Words>,
}
impl Goes {
    pub fn new(what: &str, drive: &str) -> Rc<Self> {
        let goes = Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            what: Words::new(what, Type::Heading.wrapped(), Tok::Text1),
            drive: Words::new(drive, Type::Row.wrapped(), Tok::Text2),
        });
        goes.add(goes.what.clone());
        goes.add(goes.drive.clone());
        goes
    }
    const BEFORE: f32 = 16.0 + 16.0 + 14.0;
}
impl Widget for Goes {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let w = max_width - Self::BEFORE - 16.0;
        size(max_width, self.what.measure(w).h + 4.0 + self.drive.measure(w).h + 28.0)
    }
    fn layout(&self) {
        let mut r = self.rect().inset_by(0.0, 14.0);
        r = rect(r.x + Self::BEFORE, r.y, r.w - Self::BEFORE - 16.0, r.h);
        self.what.cut_top(&mut r, 4.0);
        self.drive.cut_top(&mut r, 0.0);
    }
    fn paint(&self, c: &Canvas) {
        let r = self.rect();
        c.fill(r, c[Tok::Surface1], 8.0);
        c.stroke_wide(r, c[Tok::Bad], 8.0, 2.0);
        let first = c.text_engine.line_height(Type::Heading);
        c.icon(rect(r.x + 16.0, r.y + 14.0, 16.0, first), Icon::Delete, c[Tok::Bad]);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
}

/// How far it is.
pub struct Bar {
    base: Base,
    share: Cell<f64>,
}
impl Bar {
    pub fn set(&self, share: f64) {
        self.share.set(share);
        self.repaint();
    }
}
impl Widget for Bar {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 6.0)
    }
    fn paint(&self, c: &Canvas) {
        let r = self.rect();
        c.fill(r, c[Tok::Surface3], 3.0);
        c.fill(rect(r.x, r.y, (r.w * self.share.get() as f32).max(6.0), r.h), c[Tok::Accent], 3.0);
    }
    fn role(&self) -> Role {
        Role::Progress
    }
    fn label(&self) -> String {
        t!("Progress").into()
    }
    fn value(&self) -> String {
        format!("{}%", (self.share.get() * 100.0) as u32)
    }
}

/// One title, a list in the middle, and two buttons at the bottom, always in the same place.
pub struct Sheet {
    base: Base,
    title: Rc<Words>,
    about: Rc<Words>,
    pub bar: Rc<Bar>,
    scroll: Rc<ScrollView>,
    pub list: Rc<Stack>,
    /// Further ways to a backup, below the list.
    pub more: Rc<Row>,
    pub back: Rc<Button>,
    /// One for each look, and only one of them is there.
    pub next: [Rc<Button>; 3],
    panel: Cell<Rect>,
}
impl Sheet {
    const WIDTH: f32 = 720.0;
    const LOOKS: [Look; 3] = [Look::Accent, Look::Plain, Look::Danger];
    pub fn new() -> Rc<Self> {
        let page = Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            title: Words::new("", Type::Title.wrapped(), Tok::Text1),
            about: Words::new("", Type::Body.wrapped(), Tok::Text2),
            bar: Rc::new_cyclic(|me| Bar { base: Base::new(me), share: Cell::default() }),
            scroll: ScrollView::new(),
            list: Stack::new(12.0),
            more: Row::new(),
            back: Button::plain(""),
            next: Self::LOOKS.map(|look| Button::new("", Icon::None, look)),
            panel: Cell::default(),
        });
        page.add(page.title.clone());
        page.add(page.about.clone());
        page.add(page.bar.clone());
        page.add(page.scroll.clone()).set_content(page.list.clone());
        page.add(page.more.clone());
        page.add(page.back.clone()).set_tag("back-button");
        page.next.iter().for_each(|next| page.add(next.clone()).set_tag("next"));
        page
    }
    pub fn clear(&self) {
        self.list.clear();
        self.more.clear();
        self.bar.show(false);
    }
    pub fn head(&self, title: &str, about: &str) {
        self.title.set(title, Tok::Text1);
        self.about.set(about, Tok::Text2);
    }
    pub fn add_line(&self, tick: Rc<Tick>, tag: &'static str) -> Rc<Tick> {
        self.list.add(tick.clone()).set_tag(tag);
        tick
    }
    pub fn add_text(&self, text: &str) {
        self.list.add(Words::new(text, Type::Body.wrapped(), Tok::Text1));
    }
    pub fn add_warning(&self, text: &str) {
        let words = Words::with_icon(text, Icon::Warning);
        words.set(text, Tok::Warn);
        self.list.add(words);
    }
    pub fn add_problem(&self, text: &str) {
        let problem = Problem::inside();
        problem.set(Some(text));
        self.list.add(problem);
    }
    pub fn add_field(&self, name: &str, field: Rc<DropDown>) -> Rc<DropDown> {
        let line = super::parts::Line::new(
            16.0,
            &[
                (super::parts::Wide::Fixed(140.0), Words::new(name, Type::Row, Tok::Text2) as _),
                (super::parts::Wide::Rest, field.clone() as _),
            ],
        );
        self.list.add(line);
        field
    }
    pub fn buttons(&self, back: &str, next: &str, look: Look, on: bool) {
        self.back.show(!back.is_empty());
        self.back.set_text(back);
        for (button, its) in self.next.iter().zip(Self::LOOKS) {
            button.show(its == look);
            button.set_tag(if its == look { "next" } else { "" });
            button.set_text(next);
            button.enable(on);
        }
    }
}
impl Widget for Sheet {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let all = self.rect().inset_by(24.0, 0.0);
        let w = all.w.min(Self::WIDTH * self.ui().text().room());
        let mut r = rect(all.x + (all.w - w) / 2.0, all.y + 20.0, w, all.h - 40.0);
        let mut foot = r.cut_bottom(36.0, 20.0);
        if let Some(next) = self.next.iter().find(|next| next.visible()) {
            next.place(foot.cut_right(next.measure(0.0).w.max(110.0), 10.0));
        }
        self.back.place(foot.cut_right(self.back.measure(0.0).w.max(90.0), 0.0));
        self.title.cut_top(&mut r, 8.0);
        self.about.cut_top(&mut r, 8.0);
        r.cut_top(12.0, 0.0);
        if self.bar.visible() {
            self.bar.place(r.cut_top(6.0, 14.0));
        }
        let more = self.more.measure(r.w).h;
        let below = if more > 0.0 { more + 14.0 } else { 0.0 };
        let list = self.list.measure(r.w - 36.0).h;
        self.scroll.show(list > 0.0);
        let panel = r.cut_top((list + 32.0).min(r.h - below).max(0.0), 14.0);
        self.panel.set(if list > 0.0 { panel } else { Rect::default() });
        self.scroll.place(panel.inset_by(18.0, 16.0));
        let more_at = if list > 0.0 { r } else { rect(panel.x, panel.y, r.w, more) };
        self.more.place(rect(more_at.x, more_at.y, more_at.w, more));
    }
    fn paint(&self, c: &Canvas) {
        if self.panel.get().h > 0.0 {
            draw_panel(c, self.panel.get());
        }
        self.paint_children(c);
    }
}
/// Buttons beside each other, each as wide as it has to be.
pub struct Row {
    base: Base,
}
impl Row {
    pub fn new() -> Rc<Self> {
        Rc::new_cyclic(|me| Self { base: Base::new(me) })
    }
    fn plan(&self, r: Rect, place: bool) -> f32 {
        let (mut x, mut y) = (r.x, r.y);
        for child in self.children() {
            let wanted = child.measure(0.0);
            if x > r.x && x + wanted.w > r.right() {
                (x, y) = (r.x, y + 40.0);
            }
            if place {
                child.place(rect(x, y, wanted.w, 32.0));
            }
            x += wanted.w + 10.0;
        }
        if self.children().is_empty() { 0.0 } else { y + 32.0 - r.y }
    }
}
impl Widget for Row {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.plan(rect(0.0, 0.0, max_width, 0.0), false))
    }
    fn layout(&self) {
        self.plan(self.rect(), true);
    }
}

/// What stands on the box: whoever is told that a drive is too small may have to buy another one, and the engine says it in the same way.
pub fn as_sold(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    let (n, unit) = if gb < 999.5 { (gb, "GB") } else { (gb / 1000.0, "TB") };
    let text = if n < 9.95 { format!("{n:.1}") } else { format!("{n:.0}") };
    format!("{} {unit}", text.trim_end_matches(".0"))
}
