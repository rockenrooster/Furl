//! What has become of a backup so far, run by run, with the most important numbers on top.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use furl_app::base::geom::*;
use furl_app::base::{format, words};
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::scroll::ScrollView;
use furl_app::ui::widget::*;

use super::app::{App, Page};
use super::parts::{Line, Problem, Stack, Wide, Words, draw_panel};
use super::say;
use crate::history::{Ended, Run};
use crate::model::{Answer, Command, State, View};
use crate::when::DAY;

/// The numbers on top are about so many days.
const DAYS: u64 = 30;
/// So many runs have a bar.
const BARS: usize = 60;

// ---- in words

/// What stands on top: a number, and what it is.
fn numbers(all: &[Run], now: u64) -> Vec<(String, &'static str)> {
    let recent: Vec<&Run> = all.iter().filter(|x| x.at + DAYS * DAY > now).collect();
    let of = |ended: Ended| recent.iter().filter(move |x| x.ended == ended);
    let (good, failed) = (of(Ended::Good).count() as u64, of(Ended::Failed).count() as u64);
    let seconds: u64 = of(Ended::Good).map(|x| u64::from(x.seconds)).sum();
    let added: u64 = of(Ended::Good).map(|x| x.added).sum();
    vec![
        (format::count(good), t!("good backups in the last 30 days")),
        (format::count(failed), t!("failed")),
        (if good == 0 { "-".into() } else { format::seconds(seconds as f64 / good as f64) }, t!("on average")),
        (format::size_round(added), t!("added")),
    ]
}
/// What one run has to say, behind its date and its time.
fn about(x: &Run) -> String {
    match x.ended {
        Ended::Failed => return words::of_any(&x.why),
        Ended::Stopped => return t!("Stopped").into(),
        Ended::Good => {}
    }
    let size = format::size_round;
    let all = [
        x.is_manual.then(|| t!("Manual").into()),
        match x.read {
            Some(read) if read < x.total => Some(t!("read {} of {}", size(read), size(x.total))),
            Some(read) => Some(t!("read all {}", size(read))),
            None => (x.total > 0).then(|| size(x.total)),
        },
        Some(t!("{} added to the backup", size(x.added))),
        (x.unread > 0).then(|| say::skipped(x.unread)),
        (x.forgotten > 0).then(|| format::plural(x.forgotten.into(), "old version deleted", "old versions deleted")),
        (x.memory > 0).then(|| t!("up to {} of memory", size(x.memory))),
    ];
    all.into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ")
}
fn tone(ended: Ended) -> Tok {
    match ended {
        Ended::Good => Tok::Good,
        Ended::Failed => Tok::Bad,
        Ended::Stopped => Tok::Text2,
    }
}

// ---- the numbers and the bars

/// One beside the other, each with what it is below.
struct Numbers {
    base: Base,
    all: Vec<(String, &'static str)>,
}
impl Numbers {
    fn wide(&self, width: f32) -> f32 {
        width / self.all.len() as f32 - 16.0
    }
}
impl Widget for Numbers {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let (ui, w) = (self.ui(), self.wide(max_width));
        let below = |x: &(String, &str)| ui.text().measure_in(x.1, Type::Row.wrapped(), w).h.ceil();
        size(max_width, ui.text().line_height(Type::Heading).ceil() + self.all.iter().map(below).fold(0.0, f32::max))
    }
    fn paint(&self, c: &Canvas) {
        let (r, w) = (self.rect(), self.wide(self.rect().w));
        let high = c.text_engine.line_height(Type::Heading).ceil();
        for (i, (number, what)) in self.all.iter().enumerate() {
            let x = r.x + i as f32 * (w + 16.0);
            c.text(rect(x, r.y, w, high), number, Type::Heading.tabular(), c[Tok::Text1]);
            c.text_top(rect(x, r.y + high, w, r.h - high), what, Type::Row.wrapped(), c[Tok::Text2]);
        }
    }
    fn role(&self) -> Role {
        Role::Text
    }
    fn label(&self) -> String {
        self.all.iter().map(|x| format!("{} {}", x.0, x.1)).collect::<Vec<_>>().join(", ")
    }
}

/// How long each run took, the newest one on the right.
struct Bars {
    base: Base,
    all: RefCell<Vec<(u32, Ended)>>,
}
impl Widget for Bars {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 96.0)
    }
    fn paint(&self, c: &Canvas) {
        draw_panel(c, self.rect());
        let (r, all) = (self.rect().inset_by(16.0, 14.0), self.all.borrow());
        let most = all.iter().map(|x| x.0).max().unwrap_or(0).max(1) as f32;
        // a few runs don't make giant bars
        let step = r.w / all.len().clamp(20, BARS) as f32;
        for (i, (seconds, ended)) in all.iter().rev().enumerate() {
            // one that has failed often took no time at all, and that's what people look for
            let least = if *ended == Ended::Good { 3.0 } else { 14.0 };
            let h = (r.h * *seconds as f32 / most).max(least);
            let bar = rect(r.right() - (i + 1) as f32 * step, r.bottom() - h, (step - 3.0).max(2.0), h);
            c.fill(bar, c[if *ended == Ended::Good { Tok::Accent } else { tone(*ended) }], 2.0);
        }
    }
    fn role(&self) -> Role {
        Role::Image
    }
    fn label(&self) -> String {
        let most = self.all.borrow().iter().map(|x| x.0).max().unwrap_or(0);
        t!("How long the last backups took, {} at most", format::seconds(most.into()))
    }
}

// ---- the page

pub struct HistoryPage {
    me: Weak<HistoryPage>,
    base: Base,
    app: Weak<App>,
    id: u32,
    title: Rc<Words>,
    problem: Rc<Problem>,
    scroll: Rc<ScrollView>,
    content: Rc<Stack>,
    /// When the last good one was, and whether one is going on: if that changes there's something new.
    seen: Cell<Option<(Option<u64>, bool)>>,
    shown: RefCell<Option<Vec<Run>>>,
}
impl HistoryPage {
    pub fn new(app: &Weak<App>, id: u32) -> Rc<Self> {
        let page = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            id,
            title: Words::new(t!("History"), Type::Title.wrapped(), Tok::Text1),
            problem: Problem::inside(),
            scroll: ScrollView::new(),
            content: Stack::new(0.0),
            seen: Cell::default(),
            shown: RefCell::default(),
        });
        page.add(page.title.clone());
        page.add(page.problem.clone()).show(false);
        page.add(page.scroll.clone()).set_bleed(18.0);
        page.scroll.set_content(page.content.clone());
        page
    }
    fn ask(&self) {
        let (Some(app), me) = (self.app.upgrade(), self.me.clone()) else { return };
        app.act(Command::History { id: self.id }, move |_, answer| {
            let Some(page) = me.upgrade() else { return };
            match answer {
                Answer::History(all) => {
                    page.problem.set(None);
                    page.fill(all);
                }
                Answer::No(why) => page.problem.set(Some(&why)),
                _ => {}
            }
            page.relayout();
        });
    }
    fn fill(&self, all: Vec<Run>) {
        if self.shown.borrow().as_ref() == Some(&all) {
            return;
        }
        let content = &self.content;
        content.clear();
        if all.is_empty() {
            let nothing = t!("Nothing yet. Every backup from now on is listed here.");
            content.add(Words::new(nothing, Type::Body.wrapped(), Tok::Text2));
        } else {
            let all_numbers = numbers(&all, format::now());
            content.add(Rc::new_cyclic(|me| Numbers { base: Base::new(me), all: all_numbers }));
            let last = &all[all.len().saturating_sub(BARS)..];
            let bars = last.iter().map(|x| (x.seconds, x.ended)).collect();
            content.put(16.0, &Rc::new_cyclic(|me| Bars { base: Base::new(me), all: RefCell::new(bars) }));
            for (i, run) in all.iter().rev().enumerate() {
                let words = |text: String, kind: Type, tone| Words::new(text, kind.wrapped(), tone) as Rc<dyn Widget>;
                let line = Line::new(
                    16.0,
                    &[
                        (Wide::Fixed(190.0), words(say::on(run.at), Type::RowStrong, tone(run.ended))),
                        (Wide::Fixed(100.0), words(format::seconds(run.seconds.into()), Type::Row, Tok::Text1)),
                        (Wide::Rest, words(about(run), Type::Row, Tok::Text2)),
                    ],
                );
                content.put(if i == 0 { 20.0 } else { 12.0 }, &line);
            }
        }
        *self.shown.borrow_mut() = Some(all);
    }
}
impl Widget for HistoryPage {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let mut r = self.rect().inset_by(24.0, 0.0);
        self.title.cut_top(&mut r, 14.0);
        if self.problem.visible() {
            let h = self.problem.measure(r.w).h;
            self.problem.place(r.cut_top(h, 14.0));
        }
        r.h -= 16.0;
        self.scroll.place(r);
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        self.title.label()
    }
}
impl Page for HistoryPage {
    fn news(&self, view: Option<&View>) {
        let Some(view) = view else { return };
        let Some(x) = view.backups.iter().find(|x| x.profile.id == self.id) else { return };
        self.title.set(t!("History of {}", x.profile.name), Tok::Text1);
        let now = Some((x.last_good, matches!(x.state, State::Running(_))));
        if self.seen.replace(now) != now {
            self.ask();
        }
        self.relayout();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stands_there() {
        let now = 1000 * DAY;
        let good = Run {
            at: now - DAY,
            seconds: 60,
            total: 19 << 30,
            read: Some(5 << 30),
            added: 90 << 20,
            size: 6 << 30,
            unread: 3,
            forgotten: 1,
            memory: 1 << 30,
            ..Run::default()
        };
        let text = "read 5.0 GB of 19 GB \u{b7} 90 MB added to the backup \u{b7} 3 files skipped \u{b7} 1 old version deleted \u{b7} up to 1.0 GB of memory";
        assert_eq!(about(&good), text);
        assert!(about(&Run { is_manual: true, ..good.clone() }).starts_with("Manual \u{b7} read 5.0 GB"));
        assert!(about(&Run { read: Some(19 << 30), ..good.clone() }).starts_with("read all 19 GB \u{b7}"));
        let files = Run { read: None, unread: 0, forgotten: 0, memory: 0, ..good.clone() };
        assert_eq!(about(&files), "19 GB \u{b7} 90 MB added to the backup");
        let failed = Run { ended: Ended::Failed, why: "No room.".into(), ..good.clone() };
        assert_eq!(
            (about(&failed), about(&Run { ended: Ended::Stopped, ..good.clone() })),
            ("No room.".into(), "Stopped".into())
        );
        // those that failed count for nothing else, and old ones not at all
        let slow = Run { seconds: 120, ..good.clone() };
        let old = Run { at: now - 31 * DAY, ..good.clone() };
        let all: Vec<String> = numbers(&[old, good, slow, failed], now).into_iter().map(|x| x.0).collect();
        assert_eq!(all, ["2", "1", "1 min 30 s", "180 MB"]);
        assert_eq!(numbers(&[], now)[2].0, "-");
    }
}
