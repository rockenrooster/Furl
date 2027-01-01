//! The random clicker (`monkey.rs`) in Furl, with the pretended engine.
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::monkey::*;
use super::pretend_updates::PretendUpdates;
use super::stage::Stage;
use crate::base::geom::*;
use crate::ui::list::List;
use crate::ui::widget::*;
use crate::update::Stage as Step;
use crate::views::archive_view::ArchiveView;
use crate::views::create_view::CreateView;

const ARCHIVES: [&str; 19] = [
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
    "quick clean whole pc, versions.furl",
    "quick whole pc, odd disks.furl",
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
fn archive(dice: &mut Dice) -> PathBuf {
    format!("D:\\Backups\\{}", dice.pick(&ARCHIVES)).into()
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
            s.more.updates.tell(PretendUpdates::news());
            let message = if dice.percent(50) { "Something is wrong." } else { "" };
            s.more.updates.stage(step, dice.between(0.0, 1.0).into(), message);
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

pub fn one(seed: u64) -> std::thread::Result<()> {
    let mut dice = Dice::new(seed);
    let setup = dice.setup();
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
