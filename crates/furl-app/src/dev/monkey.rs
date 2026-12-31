//! `FurlApp.exe --monkey [SECONDS] [SEED]`: clicks, types, drags and scrolls at random in the app on its stage, with the
//! pretended engine, and says where it panics. In the real window a panic does not end the program, but whatever was going
//! on stops halfway. Every run begins with another seed, which repeats it.
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::pretend_updates::PretendUpdates;
use super::say;
use super::stage::{Setup, Stage};
use crate::base::geom::*;
use crate::base::words::Language;
use crate::ui::list::List;
use crate::ui::widget::*;
use crate::update::Stage as Step;
use crate::views::archive_view::ArchiveView;
use crate::views::create_view::CreateView;

/// What the last panic was about.
static LAST: Mutex<String> = Mutex::new(String::new());
// What this run has done.
thread_local!(static STORY: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
fn note(what: String) {
    STORY.with_borrow_mut(|s| s.push(what));
}

#[derive(Clone)]
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn between(&mut self, from: f32, to: f32) -> f32 {
        from + (to - from) * (self.next() % 10_000) as f32 / 10_000.0
    }
    fn pick<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
    fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }
}

const TEXTS: [&str; 18] = [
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
const ARCHIVES: [&str; 17] = [
    "Harbour.furl",
    "Harbour.zip",
    "Harbour.tar.gz",
    "Harbour.rar",
    "quick clean.furl",
    "quick.furl",
    "quick damaged.zip",
    "quick torn.7z",
    "locked.furl",
    "locked.zip",
    "broken.furl",
    "empty.furl",
    "missing.furl",
    "strange.rar",
    "links.tar.gz",
    "quick clean secret.zip",
    "quick clean versions.furl",
];
const FOLDERS: [&str; 11] = [
    "",
    "assets",
    "assets/audio/music",
    "docs",
    "src/core",
    "tools/asset-pipeline",
    "tests/empty folder",
    "not there",
    "assets/audio/effects",
    "localisation/港の歌 - 歌詞と注釈",
    "localisation",
];
const KEYS: [u16; 27] = [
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

fn archive(dice: &mut Dice) -> PathBuf {
    format!("D:\\Backups\\{}", dice.pick(&ARCHIVES)).into()
}
fn mods(dice: &mut Dice) -> Mods {
    Mods { ctrl: dice.percent(20), shift: dice.percent(20), alt: dice.percent(8) }
}
/// Everything that can be seen, or only what is on top.
fn widgets(s: &Stage) -> Vec<Rc<dyn Widget>> {
    fn walk(w: &Rc<dyn Widget>, out: &mut Vec<Rc<dyn Widget>>) {
        if w.visible() {
            out.push(w.clone());
            w.children().iter().for_each(|child| walk(child, out));
        }
    }
    let mut all = Vec::new();
    match s.app.ui.top() {
        Some(top) => walk(&(top as Rc<dyn Widget>), &mut all),
        None => s.app.ui.view().iter().chain(&s.app.ui.strip()).for_each(|root| walk(root, &mut all)),
    }
    s.app.ui.frame().into_iter().for_each(|frame| walk(&(frame as Rc<dyn Widget>), &mut all));
    all
}
fn somewhere(dice: &mut Dice, s: &Stage) -> Point {
    let (all, size) = (widgets(s), s.app.ui.size());
    if all.is_empty() || dice.percent(25) {
        return point(dice.between(-60.0, size.w + 60.0), dice.between(-60.0, size.h + 60.0));
    }
    let r = dice.pick(&all).rect();
    point(dice.between(r.x, r.right()), dice.between(r.y, r.bottom()))
}

fn click(dice: &mut Dice, s: &Stage) {
    let ui = &s.app.ui;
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
fn pull(dice: &mut Dice, s: &Stage) {
    let (ui, mods) = (&s.app.ui, mods(dice));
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
fn read(dice: &mut Dice, s: &Stage) {
    s.app.ui.layout_now();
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
fn open(dice: &mut Dice, s: &Stage) {
    let path = archive(dice);
    note(format!("open {path:?}"));
    s.app.open_archive(&path);
    if dice.percent(80) {
        let end = Instant::now() + Duration::from_millis(400);
        while s.app.model().is_none() && !s.app.ui.modal() && Instant::now() < end {
            s.host.run_posted();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
fn act(dice: &mut Dice, s: &Stage) {
    let (app, ui) = (&s.app, &s.app.ui);
    let view = || app.view_as::<ArchiveView>();
    match dice.below(100) {
        0..=19 => click(dice, s),
        20..=27 => pull(dice, s),
        28..=45 => {
            let e = KeyEvent { vk: *dice.pick(&KEYS), mods: mods(dice), repeat: dice.percent(10) };
            note(format!("key {e:?}"));
            ui.key_down(&e);
        }
        46..=52 => {
            let text = *dice.pick(&TEXTS);
            note(format!("type {text:?}"));
            text.chars().for_each(|c| ui.character(c));
        }
        53..=58 => {
            let e = WheelEvent { at: somewhere(dice, s), dy: dice.between(-900.0, 900.0), precise: dice.percent(30) };
            note(format!("{e:?}"));
            ui.wheel(&e);
        }
        59..=66 => s.advance(dice.between(0.0, 0.6).into()),
        67..=69 => {
            std::thread::sleep(Duration::from_millis(dice.below(30) as u64));
            s.host.run_posted();
        }
        70..=75 => open(dice, s),
        76 => app.show_home(),
        77 | 78 => {
            note("a new archive".into());
            let files = vec!["S:\\x\\Größe 😀.txt".into(), "S:\\x\\b".into()];
            app.show_create(if dice.percent(50) { files } else { Vec::new() });
            if let Some(v) = app.view_as::<CreateView>() {
                v.add_ready(format!("S:\\x\\{}", dice.pick(&TEXTS)), dice.percent(50), Default::default());
                app.draft_or_new().borrow_mut().folder = std::env::temp_dir();
            }
        }
        79 => app.show_settings(),
        80..=83 => {
            if let Some(v) = view() {
                let folder = *dice.pick(&FOLDERS);
                note(format!("browse {folder:?}"));
                v.browse(folder, dice.percent(80));
            }
        }
        84 | 85 => {
            if let Some(v) = view() {
                let text = *dice.pick(&TEXTS);
                note(format!("search {text:?}"));
                v.search_field().set_text(text);
                v.search(text);
            }
        }
        86 | 87 => {
            let some = |d: &mut Dice| if d.percent(40) { archive(d) } else { "S:\\x\\ä.txt".into() };
            let files: Vec<PathBuf> = (0..=dice.below(3)).map(|_| some(dice)).collect();
            note(format!("drag {files:?} over it"));
            app.drag_over(files.clone());
            for _ in 0..dice.below(3) {
                app.drag_move(somewhere(dice, s));
                s.advance(0.03);
            }
            if dice.percent(33) { app.drag_leave() } else { app.drop_files(files) }
        }
        88 => {
            const STEPS: [Step; 8] = [
                Step::Unknown,
                Step::Checking,
                Step::Current,
                Step::Available,
                Step::Downloading,
                Step::Ready,
                Step::Installing,
                Step::Failed,
            ];
            let step = *dice.pick(&STEPS);
            note(format!("update {step:?}"));
            s.updates.tell(PretendUpdates::news());
            let message = if dice.percent(50) { "Something is wrong." } else { "" };
            s.updates.stage(step, dice.between(0.0, 1.0).into(), message);
            if dice.percent(30) {
                app.show_update();
            }
            if dice.percent(20) {
                app.put_update_off();
            }
        }
        89..=91 => {
            let size = size(dice.between(300.0, 2400.0), dice.between(230.0, 1500.0));
            note(format!("{size:?}"));
            s.resize(size);
        }
        92 => app.system_theme(dice.percent(50), dice.percent(30)),
        93..=96 => read(dice, s),
        _ => match dice.below(8) {
            0 => app.go_back(),
            1 => app.go_forward(),
            2 => app.cancel_job(),
            3 => app.test_archive(),
            4 => _ = app.may_close(),
            5 => ui.window_active(dice.percent(50)),
            6 => app.pause_job(dice.percent(50), 0.5),
            _ => {
                if let Some(v) = view() {
                    v.list().select_all();
                }
            }
        },
    }
}
/// While Windows runs a loop of its own, for a file dialog or because something is being dragged, the window goes on.
fn meanwhile(dice: &mut Dice, s: &Stage, dragging: bool) {
    let app = &s.app;
    for _ in 0..dice.below(6) {
        match dice.below(9) {
            0 => _ = s.host.run_posted(),
            1 => app.ui.on_wake(),
            2 => s.draw(),
            3 => app.updates_changed(),
            4 => app.system_theme(dice.percent(50), false),
            5 => _ = app.add_paths_late(vec!["S:\\x\\late.txt".into()]),
            6 => app.ui.window_active(dice.percent(50)),
            7 if dragging => {
                app.drag_over(vec!["S:\\x\\own.txt".into()]);
                app.drag_move(somewhere(dice, s));
                if dice.percent(50) { app.drag_leave() } else { app.drop_files(vec!["S:\\x\\own.txt".into()]) }
            }
            _ => s.resize(size(dice.between(700.0, 1500.0), dice.between(500.0, 900.0))),
        }
    }
}

fn one(seed: u64) -> std::thread::Result<()> {
    STORY.with_borrow_mut(Vec::clear);
    let mut dice = Dice(seed.wrapping_mul(7919));
    let setup = Setup {
        dark: dice.percent(50),
        contrast: dice.percent(10),
        compact: dice.percent(33),
        language: *dice.pick(&Language::ALL),
        scale: *dice.pick(&[1.0, 1.25, 1.5, 2.0]),
        size: *dice.pick(&[size(1080.0, 720.0), size(760.0, 520.0), size(2000.0, 1200.0)]),
        software: false,
    };
    // After a panic nobody knows in which state it is, so it is not taken apart then.
    let s = ManuallyDrop::new(Rc::new(Stage::new(setup).expect("a stage")));
    s.host.picks.set(true);
    let (stage, more, inside) = (Rc::downgrade(&s), RefCell::new(dice.clone()), Cell::new(false));
    *s.host.meanwhile.borrow_mut() = Some(Rc::new(move |dragging| {
        if let Some(s) = stage.upgrade().filter(|_| !inside.replace(true)) {
            meanwhile(&mut more.borrow_mut(), &s, dragging);
            inside.set(false);
        }
    }));
    let verb = *dice.pick(&[
        "",
        "",
        "",
        "D:\\Backups\\Harbour.furl",
        "--create",
        "--extract-here",
        "--test",
        "--extract",
        "--create-here",
    ]);
    let arguments: Vec<OsString> = match verb {
        "" => Vec::new(),
        "--create" | "--create-here" => vec![verb.into(), std::env::temp_dir().join("quick clean ä.txt").into()],
        "--extract-here" | "--test" | "--extract" => vec![verb.into(), archive(&mut dice).into()],
        file => vec![file.into()],
    };
    note(format!("arguments {arguments:?}"));
    catch_unwind(AssertUnwindSafe(|| {
        s.app.run_command_line(&arguments);
        if s.app.is_small() {
            s.resize(s.app.small_size());
        }
        for _ in 0..400 {
            if s.host.closed.get() {
                break;
            }
            if s.app.ui.modal() && dice.percent(45) {
                // or it would hang about in the same dialog for good
                if s.app.ui.find("password").is_some_and(|w| w.visible()) && dice.percent(60) {
                    s.type_in("furl");
                    s.key(key::ENTER);
                } else {
                    s.key(if dice.percent(70) { key::ESCAPE } else { key::ENTER });
                }
            }
            act(&mut dice, &s);
            if dice.percent(30) {
                s.advance(0.02);
            }
        }
        s.app.cancel_job();
        s.app.close();
    }))?;
    *s.host.meanwhile.borrow_mut() = None;
    drop(ManuallyDrop::into_inner(s));
    Ok(())
}

pub fn run(arguments: &[String]) -> i32 {
    let number = |i: usize, otherwise| arguments.get(i).and_then(|a| a.parse().ok()).unwrap_or(otherwise);
    let (seconds, first) = (number(0, 60), number(1, 1));
    std::panic::set_hook(Box::new(|info| {
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let ours = trace.lines().filter(|l| l.contains("furl-app") || l.contains("FurlApp::")).take(14);
        *LAST.lock().unwrap() = format!("{info}\n{}", ours.collect::<Vec<_>>().join("\n"));
    }));
    let (start, mut seed, mut found) = (Instant::now(), first, BTreeMap::<String, u32>::new());
    while start.elapsed().as_secs() < seconds {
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
