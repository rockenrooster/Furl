//! `PROGRAM --monkey [SECONDS] [SEED]`: clicks, types, drags and scrolls at random in a program on its stage, and says where it panics. In the real window a panic does not end the program, but
//! whatever was going on stops halfway. Every run begins with another seed, which repeats it. What is only about Furl stands in furl_monkey.rs.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Instant;

use super::say;
use super::stage::{Setup, StageOf};
use crate::base::geom::*;
use crate::base::words::Language;
use crate::shell::window::Program;
use crate::ui::widget::*;

/// What the last panic was about.
static LAST: Mutex<String> = Mutex::new(String::new());
// What this run has done.
thread_local!(static STORY: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
pub fn note(what: String) {
    STORY.with_borrow_mut(|s| s.push(what));
}

#[derive(Clone)]
pub struct Dice(u64);
impl Dice {
    /// The same for the same seed.
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(7919))
    }
    pub fn setup(&mut self) -> Setup {
        Setup {
            dark: self.percent(50),
            contrast: self.percent(10),
            compact: self.percent(33),
            language: *self.pick(&Language::ALL),
            scale: *self.pick(&[1.0, 1.25, 1.5, 2.0]),
            size: *self.pick(&[size(1080.0, 720.0), size(760.0, 520.0), size(2000.0, 1200.0)]),
            software: false,
        }
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    pub fn between(&mut self, from: f32, to: f32) -> f32 {
        from + (to - from) * (self.next() % 10_000) as f32 / 10_000.0
    }
    pub fn pick<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
    pub fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }
}

pub const TEXTS: [&str; 18] = [
    "a",
    "light",
    "*.png",
    "Größe",
    "ÖÄÜ/Bilder",
    "x.tar.gz",
    "日本",
    "😀x",
    "e\u{301}",
    "../..",
    "C:",
    "con",
    " . ",
    "furl",
    "Slack water",
    "*",
    "港",
    "章 朝",
];
pub const KEYS: [u16; 27] = [
    key::BACK,
    key::TAB,
    key::TAB,
    key::ENTER,
    key::ESCAPE,
    key::SPACE,
    key::PAGE_UP,
    key::PAGE_DOWN,
    key::END,
    key::HOME,
    key::LEFT,
    key::UP,
    key::RIGHT,
    key::DOWN,
    key::DOWN,
    key::DELETE,
    key::MENU,
    key::F3,
    key::F4,
    key::F5,
    key::F6,
    key::F10,
    key::COMMA,
    b'A' as u16,
    b'F' as u16,
    b'N' as u16,
    b'V' as u16,
];

pub fn mods(dice: &mut Dice) -> Mods {
    Mods { ctrl: dice.percent(20), shift: dice.percent(20), alt: dice.percent(8) }
}
/// Everything that can be seen, or only what is on top.
pub fn widgets<A: Program, M>(s: &StageOf<A, M>) -> Vec<Rc<dyn Widget>> {
    fn walk(w: &Rc<dyn Widget>, out: &mut Vec<Rc<dyn Widget>>) {
        if w.visible() {
            out.push(w.clone());
            w.children().iter().for_each(|child| walk(child, out));
        }
    }
    let mut all = Vec::new();
    match s.app.ui().top() {
        Some(top) => walk(&(top as Rc<dyn Widget>), &mut all),
        None => s.app.ui().view().iter().chain(&s.app.ui().strip()).for_each(|root| walk(root, &mut all)),
    }
    s.app.ui().frame().into_iter().for_each(|frame| walk(&(frame as Rc<dyn Widget>), &mut all));
    all
}
pub fn somewhere<A: Program, M>(dice: &mut Dice, s: &StageOf<A, M>) -> Point {
    let (all, size) = (widgets(s), s.app.ui().size());
    if all.is_empty() || dice.percent(25) {
        return point(dice.between(-60.0, size.w + 60.0), dice.between(-60.0, size.h + 60.0));
    }
    let r = dice.pick(&all).rect();
    point(dice.between(r.x, r.right()), dice.between(r.y, r.bottom()))
}

pub fn click<A: Program, M>(dice: &mut Dice, s: &StageOf<A, M>) {
    let ui = s.app.ui();
    let e = MouseEvent { at: somewhere(dice, s), mods: mods(dice), clicks: 1, right: dice.percent(15) };
    note(format!("click {e:?}"));
    ui.mouse_move(&e);
    for clicks in 1..=if dice.percent(25) { 2 } else { 1 } {
        let e = MouseEvent { clicks, ..e };
        ui.mouse_down(&e);
        if dice.percent(10) {
            s.advance(0.05);
        }
        ui.mouse_up(&e);
    }
}
/// Pulls something, with the wheel, keys and time in between.
pub fn pull<A: Program, M>(dice: &mut Dice, s: &StageOf<A, M>) {
    let (ui, mods) = (s.app.ui(), mods(dice));
    let at = |at| MouseEvent { at, mods, ..Default::default() };
    let from = at(somewhere(dice, s));
    note(format!("pull from {from:?}"));
    ui.mouse_move(&from);
    ui.mouse_down(&from);
    for _ in 0..dice.below(8) {
        let to = somewhere(dice, s);
        note(format!("  to {to:?}"));
        ui.mouse_move(&at(to));
        if dice.percent(40) {
            s.advance(dice.between(0.01, 0.2).into());
        }
        if dice.percent(20) {
            ui.wheel(&WheelEvent { at: to, dy: dice.between(-400.0, 400.0), precise: dice.percent(30) });
        }
        if dice.percent(10) {
            ui.key_down(&KeyEvent::with(*dice.pick(&KEYS), Mods::default()));
        }
    }
    if dice.percent(10) {
        ui.mouse_capture_lost();
    } else {
        ui.mouse_up(&at(somewhere(dice, s)));
    }
}
/// As a screen reader does it.
pub fn read<A: Program, M>(dice: &mut Dice, s: &StageOf<A, M>) {
    s.app.ui().layout_now();
    let all = widgets(s);
    if all.is_empty() {
        return;
    }
    let w = dice.pick(&all).clone();
    _ = (w.label(), w.value(), w.tooltip(), w.role(), w.checked(), w.focused_item());
    let items = w.items();
    note(format!("read {:?} {:?} {items:?}", w.role(), w.tag()));
    if !items.is_empty() {
        let i = items.start + dice.below(items.len());
        _ = w.item(i);
        match dice.below(3) {
            0 => w.select_item(i),
            1 => w.invoke_item(i),
            _ => {}
        }
    } else if w.enabled() {
        match dice.below(10) {
            0..=3 => w.invoke(),
            4 | 5 => w.set_value(dice.pick(&TEXTS)),
            _ => {}
        }
    }
}
/// `one`: what one run does with its seed.
pub fn run(arguments: &[String], one: fn(u64) -> std::thread::Result<()>) -> i32 {
    let number = |i: usize, otherwise| arguments.get(i).and_then(|a| a.parse().ok()).unwrap_or(otherwise);
    let (seconds, first) = (number(0, 60), number(1, 1));
    std::panic::set_hook(Box::new(|info| {
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let ours = trace.lines().filter(|l| l.contains("furl-") || l.contains("FurlApp::")).take(14);
        *LAST.lock().unwrap() = format!("{info}\n{}", ours.collect::<Vec<_>>().join("\n"));
    }));
    let (start, mut seed, mut found) = (Instant::now(), first, BTreeMap::<String, u32>::new());
    while start.elapsed().as_secs() < seconds {
        STORY.with_borrow_mut(Vec::clear);
        if one(seed).is_err() {
            let what = LAST.lock().unwrap().clone();
            let place = what.lines().next().unwrap_or_default().to_string();
            let count = found.entry(place).or_default();
            *count += 1;
            if *count == 1 {
                let story = STORY.with_borrow(|s| s[s.len().saturating_sub(12)..].join("\n    "));
                say(&format!("FAIL  --monkey 1 {seed}: {what}\n  after\n    {story}\n"));
            }
        }
        seed += 1;
    }
    say(&format!("{} runs, {} different panics {found:#?}", seed - first, found.len()));
    i32::from(!found.is_empty())
}
