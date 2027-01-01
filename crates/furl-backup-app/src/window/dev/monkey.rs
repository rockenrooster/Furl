//! The random clicker in this window. Meanwhile the service changes its mind, is slow, says no, or is gone.
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::time::Duration;

use furl_app::base::geom::*;
use furl_app::dev::monkey::{Dice, KEYS, TEXTS, click, mods, note, pull, read, somewhere};
use furl_app::dev::stage::Setup;
use furl_app::shell::window::Program;
use furl_app::ui::widget::{KeyEvent, WheelEvent, key};

use super::Stage;
use crate::model::View;
use crate::window::app::Place;
use crate::window::pretended;

fn view(dice: &mut Dice) -> View {
    let mut view = match dice.below(6) {
        0 => pretended::many(0),
        1 => pretended::many(dice.below(31) as u32),
        2 => pretended::keeps_others(),
        3 => pretended::keeps_others_with_trouble(),
        _ => pretended::usual_view(),
    };
    view.may_change = dice.percent(85);
    if dice.percent(15) {
        view.servers.clear();
    }
    if dice.percent(15) {
        view.drives.truncate(dice.below(3));
    }
    for b in &mut view.backups {
        if dice.percent(10) {
            b.archive = None;
        }
    }
    view
}
fn act(dice: &mut Dice, s: &Stage) {
    let (app, ui) = (&s.app, s.app.ui());
    match dice.below(100) {
        0..=34 => click(dice, s),
        35..=39 => pull(dice, s),
        40..=55 => {
            let e = KeyEvent { vk: *dice.pick(&KEYS), mods: mods(dice), repeat: dice.percent(10) };
            note(format!("key {e:?}"));
            ui.key_down(&e);
        }
        56..=61 => {
            let text = *dice.pick(&TEXTS);
            note(format!("type {text:?}"));
            text.chars().for_each(|c| ui.character(c));
        }
        62..=66 => {
            let e = WheelEvent { at: somewhere(dice, s), dy: dice.between(-900.0, 900.0), precise: dice.percent(30) };
            ui.wheel(&e);
        }
        67..=76 => s.advance(dice.between(0.0, 1.5).into()),
        77..=80 => {
            std::thread::sleep(Duration::from_millis(dice.below(10) as u64));
            s.host.run_posted();
        }
        81..=84 => {
            note("other news".into());
            let view = view(dice);
            s.more.change(|v| *v = view);
        }
        85 => {
            let on = dice.percent(40);
            note(format!("silent: {on}"));
            s.more.is_silent.store(on, Ordering::Relaxed);
        }
        86 => s.more.patience.store(dice.below(20) as u32, Ordering::Relaxed),
        87 => *s.more.refuses.lock().unwrap() = Some("Not now.".into()),
        88..=90 => {
            let size = size(dice.between(300.0, 2400.0), dice.between(230.0, 1500.0));
            note(format!("{size:?}"));
            s.resize(size);
        }
        91 => app.system_theme(dice.percent(50), dice.percent(30)),
        92 => app.seen(dice.percent(70)),
        93 => ui.window_active(dice.percent(50)),
        94 => match dice.below(3) {
            0 => app.edit(None),
            1 => app.show(Place::Others),
            _ => app.back(),
        },
        _ => read(dice, s),
    }
}
pub fn one(seed: u64) -> std::thread::Result<()> {
    let mut dice = Dice::new(seed);
    // After a panic nobody knows in which state it is, so it is not taken apart then.
    // Drawn by the processor: every run has a graphics device of its own, and after some hundreds of them the driver of a graphics card can crash.
    let setup = Setup { software: true, ..dice.setup() };
    let s = ManuallyDrop::new(super::stage(setup).expect("a stage"));
    s.host.picks.set(true);
    catch_unwind(AssertUnwindSafe(|| {
        let first = view(&mut dice);
        s.more.change(|v| *v = first);
        for _ in 0..400 {
            if s.app.ui().modal() && dice.percent(35) {
                s.key(if dice.percent(60) { key::ESCAPE } else { key::ENTER });
            }
            act(&mut dice, &s);
            if dice.percent(30) {
                s.advance(0.02);
            }
        }
    }))?;
    drop(ManuallyDrop::into_inner(s));
    Ok(())
}
