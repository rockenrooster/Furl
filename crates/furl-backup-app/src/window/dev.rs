//! Tools for work on the window, only there with the feature `dev`. All of them have the pretended service (`pretended.rs`), and nothing of them can be seen on the screen.
//!
//! ```text
//! FurlBackup.exe --shot SCENE|all OUT ...       pictures, with the same options as those of Furl (crates/furl-app/src/dev/pictures.rs)
//! FurlBackup.exe --shot-reading SCENE|all OUT ...    the same of Furl's window with a backup on a server
//! FurlBackup.exe --selftest [--only NAME]       drives the real window off screen
//! FurlBackup.exe --monkey [SECONDS] [SEED]      clicks and types at random
//! FurlBackup.exe --pretend                      the window itself, to look at it
//! ```
mod monkey;
mod reading;
mod selftest;

use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use furl_app::dev::pictures;
use furl_app::dev::stage::{Setup, StageOf};
use furl_app::ui::host::Host;
use furl_app::ui::widget::{Behaviour, key};

use super::app::{App, Place};
use super::pretended::{self, Pretended};
use crate::model::{Backend, Deletion, Stick, StickStep, Sticks, Update, View};
use crate::profile::{Target, What};

pub type Stage = StageOf<App, Arc<Pretended>>;

pub fn pretended() -> Arc<dyn Backend> {
    Arc::new(Pretended::new(pretended::keeps_others_with_trouble()))
}
/// None: not one of ours.
pub fn run(arguments: &[String]) -> Option<i32> {
    let (verb, rest) = arguments.split_first()?;
    match &verb[..] {
        "--shot" => Some(pictures::run(rest, SCENES, stage, |_, _, _, _| None)),
        "--shot-stick" => {
            Some(pictures::run(rest, super::rescue_dev::SCENES, super::rescue_dev::stage, |_, _, _, _| None))
        }
        "--shot-reading" => Some(pictures::run(rest, reading::SCENES, reading::stage, |_, _, _, _| None)),
        "--selftest" => Some(selftest::run(rest)),
        "--monkey" => Some(furl_app::dev::monkey::run(rest, monkey::one)),
        _ => None,
    }
}
fn stage(setup: Setup) -> Option<Stage> {
    let s = Stage::with(setup, |host, text| {
        let (weak, backend): (Weak<dyn Host>, _) =
            (Rc::downgrade(host) as _, Arc::new(Pretended::new(pretended::usual_view())));
        let app = App::new(&weak, text.clone(), (&setup.settings(), None), backend.clone());
        app.use_theme(setup.theme());
        (app, backend)
    })?;
    settle(&s);
    Some(s)
}
/// Until the service has said everything.
fn settle(s: &Stage) {
    s.wait_for(|| s.app.is_idle());
}
/// What the service says from now on.
fn show(s: &Stage, view: View) {
    s.more.change(|v| *v = view);
    s.app.look();
    settle(s);
    s.advance(0.5);
}
fn others(s: &Stage, view: View) {
    show(s, view);
    s.app.show(Place::Others);
    s.advance(0.5);
}
fn versions(s: &Stage, view: View) {
    others(s, view);
    s.app.show_versions("f-Laptop".into());
    settle(s);
    s.advance(0.5);
}
fn new(s: &Stage) {
    s.click("new");
    s.advance(0.5);
}
fn scroll(s: &Stage, by: f32) {
    let all = s.app.ui().size();
    for x in [0.3, 0.8] {
        let at = furl_app::base::geom::point(all.w * x, all.h * 0.5);
        s.app.ui().wheel(&furl_app::ui::widget::WheelEvent { at, dy: by, precise: true });
    }
    s.advance(0.3);
}
fn edit(s: &Stage, i: usize) {
    let profile = s.app.view().expect("there is a service").backups[i].profile.clone();
    s.app.edit(Some(profile));
    s.advance(0.5);
}
/// A new backup, and a folder in which there are some already.
fn existing(s: &Stage) {
    new(s);
    s.app.ui().find("to").inspect(|w| w.select_item(1));
    s.app.ui().find("folder").inspect(|w| w.set_value(r"F:\Old backups"));
    s.advance(1.0);
    settle(s);
    s.advance(0.3);
}
fn silent(s: &Stage, on: bool) {
    s.more.is_silent.store(on, Ordering::Relaxed);
    s.app.look();
    settle(s);
    s.advance(0.5);
}
fn readonly(mut view: View) -> View {
    view.may_change = false;
    view
}
/// Only that one of `pretended::tested`.
fn damaged(id: u32) -> View {
    let mut view = pretended::tested();
    view.backups.retain(|x| x.profile.id == id);
    view
}
fn only(f: impl Fn(&crate::model::Backup) -> bool) -> View {
    let mut view = pretended::many(30);
    view.backups.retain(f);
    view
}

const PROBLEM: &str =
    "The settings are from a newer version of Furl Backup, so nothing is backed up. Please install the newest version.";
fn newer(is_coming: bool, why: Option<&str>) -> Update {
    Update { version: "1.9.0".into(), is_coming, why: why.map(Into::into) }
}
const SCENES: &[(&str, fn(&Stage))] = &[
    ("backups", |s| s.advance(0.5)),
    ("backups-first-moment", |s| {
        // before the service has answered for the first time
        s.more.patience.store(5000, Ordering::Relaxed);
        s.app.begin_anew();
        s.advance(0.5);
    }),
    ("backups-none", |s| show(s, pretended::many(0))),
    ("problem", |s| {
        show(s, View { problem: Some(PROBLEM.into()), ..pretended::many(0) });
    }),
    ("problem-others", |s| {
        others(s, View { problem: Some(PROBLEM.into()), ..pretended::keeps_others() });
    }),
    ("update", |s| show(s, View { update: Some(newer(false, None)), ..pretended::usual_view() })),
    ("update-and-problem", |s| {
        show(s, View { update: Some(newer(false, None)), problem: Some(PROBLEM.into()), ..pretended::many(0) });
    }),
    ("update-may-only-look", |s| {
        show(s, View { update: Some(newer(false, None)), may_change: false, ..pretended::usual_view() });
    }),
    ("update-coming", |s| show(s, View { update: Some(newer(true, None)), ..pretended::usual_view() })),
    ("update-failed", |s| {
        let why = "Furl couldn't verify the downloaded update.";
        show(s, View { update: Some(newer(false, Some(why))), ..pretended::usual_view() });
    }),
    ("backups-states", |s| show(s, only(|b| b.profile.id <= 5))),
    ("backups-states-more", |s| show(s, only(|b| (6..=10).contains(&b.profile.id)))),
    ("backups-restart", |s| {
        let mut view = pretended::usual_view();
        (view.backups[0].wants_restart, view.backups[0].read) = (true, None);
        show(s, view);
    }),
    ("backups-30", |s| show(s, pretended::many(30))),
    ("backups-30-end", |s| {
        show(s, pretended::many(30));
        scroll(s, 1e5);
    }),
    ("backups-may-only-look", |s| show(s, readonly(pretended::usual_view()))),
    ("backups-none-may-only-look", |s| show(s, readonly(pretended::many(0)))),
    ("history", |s| {
        s.advance(0.5);
        s.app.show_history(1);
        settle(s);
        s.advance(0.5);
    }),
    ("history-none", |s| {
        s.advance(0.5);
        s.app.show_history(2);
        settle(s);
        s.advance(0.5);
    }),
    ("backups-menu", |s| {
        s.advance(0.5);
        s.click("more");
        s.advance(0.3);
        s.key(key::DOWN);
        s.advance(0.3);
    }),
    ("backups-menu-may-only-look", |s| {
        show(s, readonly(pretended::usual_view()));
        s.click("more");
        s.advance(0.5);
    }),
    ("backups-keys", |s| {
        s.advance(0.5);
        s.focus("main");
        s.advance(0.3);
    }),
    ("remove", |s| {
        s.app
            .page_as::<super::backups::BackupsPage>()
            .and_then(|page| page.card(2))
            .inspect(|card| card.ask_to_remove());
        s.advance(0.5);
    }),
    ("skipped", |s| {
        show(s, only(|b| b.profile.id == 10));
        s.click("skipped");
        s.advance(0.5);
    }),
    ("skipped-may-only-look", |s| {
        show(s, readonly(only(|b| b.profile.id == 10)));
        s.click("skipped");
        s.advance(0.5);
    }),
    ("links", |s| {
        show(s, only(|b| b.profile.id == 2));
        s.click("links");
        s.advance(0.5);
    }),
    ("links-may-only-look", |s| {
        show(s, readonly(only(|b| b.profile.id == 2)));
        s.click("links");
        s.advance(0.5);
    }),
    ("tests", |s| show(s, pretended::tested())),
    ("tests-end", |s| {
        show(s, pretended::tested());
        scroll(s, 1e5);
    }),
    ("damage", |s| {
        show(s, damaged(7));
        s.click("damaged");
        s.advance(0.5);
    }),
    ("damage-much", |s| {
        show(s, damaged(8));
        s.click("damaged");
        s.advance(0.5);
    }),
    ("damage-of-the-archive", |s| {
        show(s, damaged(9));
        s.click("damaged");
        s.advance(0.5);
    }),
    ("damage-found-by-a-backup", |s| {
        show(s, damaged(10));
        s.click("damaged");
        s.advance(0.5);
    }),
    ("damage-may-only-look", |s| {
        show(s, readonly(damaged(7)));
        s.click("damaged");
        s.advance(0.5);
    }),
    ("refused", |s| {
        *s.more.refuses.lock().unwrap() = Some("Another backup is being removed. Try again in a moment.".into());
        s.click("main");
        settle(s);
        s.advance(0.5);
    }),
    ("about", |s| {
        s.app.show_about();
        s.advance(0.5);
    }),
    ("silent", |s| silent(s, true)),
    ("new", |s| {
        show(s, pretended::many(0));
        new(s);
    }),
    ("new-second", new),
    ("new-files-none", |s| {
        new(s);
        s.app.ui().find("kind").inspect(|w| w.select_item(1));
        s.advance(0.3);
    }),
    ("new-files", |s| {
        s.host.picks.set(true);
        new(s);
        s.app.ui().find("kind").inspect(|w| w.select_item(1));
        s.advance(0.1);
        s.click("add-folder");
        s.click("add-files");
        s.advance(0.3);
    }),
    ("new-folder", |s| {
        new(s);
        s.app.ui().find("to").inspect(|w| w.select_item(1));
        s.advance(0.3);
        s.click("browse");
        s.advance(0.3);
    }),
    ("new-existing", |s| {
        existing(s);
    }),
    ("new-existing-continued", |s| {
        existing(s);
        s.app.ui().find("existing").inspect(|w| w.click());
        s.advance(0.3);
    }),
    ("new-existing-question", |s| {
        existing(s);
        s.app.ui().find("existing").inspect(|w| w.click());
        s.click("save");
        s.advance(0.5);
    }),
    ("new-days", |s| {
        new(s);
        s.click("rhythm");
        s.advance(0.2);
        s.app.ui().top().inspect(|menu| menu.invoke_item(2));
        s.advance(0.3);
    }),
    ("new-hours", |s| {
        new(s);
        s.click("rhythm");
        s.advance(0.2);
        s.app.ui().top().inspect(|menu| menu.invoke_item(3));
        s.advance(0.3);
    }),
    ("new-times", |s| {
        new(s);
        s.click("times");
        s.advance(0.3);
    }),
    ("new-mistake", |s| {
        new(s);
        s.app.ui().find("name").inspect(|w| w.set_value("Photos: 2026"));
        s.advance(0.3);
    }),
    ("new-mistake-time", |s| {
        new(s);
        s.app.ui().find("time").inspect(|w| w.set_value("nine"));
        s.advance(0.3);
    }),
    ("new-same-place", |s| {
        new(s);
        s.app.ui().find("name").inspect(|w| w.set_value("whole pc"));
        s.advance(0.3);
    }),
    ("new-inside-itself", |s| {
        new(s);
        s.app.ui().find("to").inspect(|w| w.select_item(1));
        s.advance(0.1);
        s.app.ui().find("folder").inspect(|w| w.set_value(r"C:\Backups"));
        s.advance(0.3);
    }),
    ("new-no-server", |s| {
        show(s, View { servers: Vec::new(), ..pretended::many(0) });
        new(s);
        s.app.ui().find("to").inspect(|w| w.select_item(0));
        s.advance(0.3);
    }),
    ("new-servers", |s| {
        new(s);
        s.click("server");
        s.advance(0.3);
    }),
    ("new-end", |s| {
        new(s);
        scroll(s, 1e5);
    }),
    ("new-silent", |s| {
        new(s);
        silent(s, true);
    }),
    ("edit", |s| edit(s, 3)),
    ("edit-moved", |s| {
        edit(s, 3);
        s.click("browse");
        s.advance(0.3);
    }),
    ("edit-gone", |s| {
        // its server and its drive are not there at the moment
        let mut view = pretended::usual_view();
        view.servers.clear();
        view.backups[0].profile.what = What::Drives(vec![r"C:\".into(), r"K:\".into()]);
        show(s, view);
        edit(s, 0);
    }),
    ("edit-long", |s| {
        let mut view = pretended::many(5);
        let p = &mut view.backups[4].profile;
        p.target =
            Target::Server { fingerprint: "x".into(), name: "The old server behind the boxes in the basement".into() };
        p.what = What::Files(
            (1..=40)
                .map(|i| {
                    format!(
                        r"\\NAS-in-the-basement\Photos and films of everybody\{i}\sorted by day and by who took them"
                    )
                    .into()
                })
                .collect(),
        );
        show(s, view);
        edit(s, 4);
    }),
    ("sign-in", |s| {
        sign_in(s);
    }),
    ("sign-in-wrong", |s| {
        sign_in(s);
        s.app.ui().find("user").inspect(|w| w.set_value("Mara"));
        s.app.ui().find("password").inspect(|w| w.set_value("wrong"));
        s.click("sign-in");
        settle(s);
        s.advance(0.5);
    }),
    ("connect", |s| {
        new(s);
        connect(s);
    }),
    ("connect-wrong", |s| {
        new(s);
        connect(s);
        s.app.ui().find("address").inspect(|w| w.set_value("192.168.1.31:47820"));
        s.app.ui().find("code").inspect(|w| w.set_value("ABCD-EFGH"));
        s.advance(0.1);
        s.click("connect");
        settle(s);
        s.advance(0.5);
    }),
    ("connect-half", |s| {
        new(s);
        connect(s);
        s.app.ui().find("address").inspect(|w| w.set_value("192.168.1.31:47820"));
        s.click("code");
        s.type_in("k7qf2m");
        s.advance(0.5);
    }),
    ("connect-strange", |s| {
        new(s);
        connect(s);
        s.click("code");
        s.type_in("k7q0");
        s.advance(0.5);
    }),
    ("others", |s| others(s, pretended::keeps_others())),
    ("others-copied", |s| {
        others(s, pretended::keeps_others());
        s.click("copy-code");
        s.advance(0.5);
    }),
    ("others-off", |s| others(s, pretended::usual_view())),
    ("others-new", |s| {
        let mut view = pretended::keeps_others();
        view.keeps.iter_mut().for_each(|k| (k.pcs, k.code, k.tested, k.used) = (Vec::new(), None, None, 0));
        others(s, view);
    }),
    ("others-trouble", |s| others(s, pretended::keeps_others_with_trouble())),
    ("others-trouble-end", |s| {
        others(s, pretended::keeps_others_with_trouble());
        scroll(s, 1e5);
    }),
    ("others-may-only-look", |s| others(s, readonly(pretended::keeps_others()))),
    ("others-keep", |s| {
        others(s, pretended::keeps_others());
        s.click("keep");
        s.advance(0.3);
    }),
    ("others-keep-own", |s| {
        others(s, pretended::keeps_others());
        s.click("keep");
        s.advance(0.3);
        s.app.ui().top().inspect(|menu| menu.invoke_item(3));
        s.advance(0.5);
    }),
    ("others-fine", |s| {
        others(s, pretended::keeps_others_with_trouble());
        s.click("fine");
        s.advance(0.5);
    }),
    ("others-new-pc", |s| {
        others(s, pretended::keeps_others());
        s.click("pc-more");
        s.advance(0.2);
        s.app.ui().top().inspect(|menu| menu.invoke_item(2));
        settle(s);
        s.advance(0.5);
    }),
    ("others-remove", |s| {
        others(s, pretended::keeps_others());
        s.click("pc-more");
        s.advance(0.2);
        s.app.ui().top().inspect(|menu| menu.invoke_item(3));
        s.advance(0.5);
    }),
    ("others-versions", |s| {
        versions(s, pretended::keeps_others_with_trouble());
        if let Some(list) = s.app.ui().find("version-list")
            && let Behaviour::List(list) = list.behaviour()
        {
            list.select_range(1, 2, false);
            list.notify();
        }
        s.advance(0.3);
    }),
    ("others-versions-ask", |s| {
        versions(s, pretended::keeps_others());
        s.click("delete-backup");
        s.advance(0.5);
    }),
    ("others-versions-going", |s| {
        let mut view = pretended::keeps_others();
        let deletion =
            Deletion { fingerprint: "f-Laptop".into(), backup: "Shared files".into(), percent: 41, failed: None };
        view.keeps.as_mut().unwrap().deletion = Some(deletion);
        versions(s, view);
    }),
    ("others-stop", |s| {
        others(s, pretended::keeps_others());
        s.click("switch");
        s.advance(0.5);
    }),
    ("stick", |s| stick_page(s, |_| {})),
    ("stick-chosen", |s| {
        stick_page(s, |_| {});
        s.click("usb");
        s.advance(0.3);
    }),
    ("stick-ask", |s| {
        stick_page(s, |_| {});
        s.click("usb");
        s.advance(0.3);
        s.click("next");
        s.advance(0.5);
    }),
    ("stick-too-old", |s| {
        stick_page(s, |x| {
            x.made.push(Stick { made: pretended::at(140, 20, 3), reads: 5 });
            x.is_too_old = true;
        })
    }),
    ("stick-making", |s| stick_page(s, |x| x.making = Some((StickStep::Writing, 0.4)))),
    ("stick-ready", |s| {
        stick_page(s, |x| x.making = Some((StickStep::Comparing, 0.9)));
        sticks(s, |x| (x.making, x.last) = (None, Some(Ok(()))));
    }),
    ("stick-failed", |s| {
        stick_page(s, |x| x.making = Some((StickStep::Preparing, 0.9)));
        let why = "This PC has no recovery environment of Windows, and the stick is made from it. Make the stick on another PC with Furl Backup.";
        sticks(s, |x| (x.making, x.last) = (None, Some(Err(why.into()))));
    }),
    ("stick-may-only-look", |s| {
        show(s, readonly(pretended::usual_view()));
        s.app.show(Place::Stick);
        settle(s);
        s.advance(0.5);
    }),
    ("backups-stick-too-old", |s| sticks(s, |x| x.is_too_old = true)),
    ("backups-others-need-a-look", |s| show(s, pretended::keeps_others_with_trouble())),
];
fn sticks(s: &Stage, change: impl FnOnce(&mut Sticks)) {
    s.more.change(|v| change(&mut v.sticks));
    s.app.look();
    settle(s);
    s.advance(0.5);
}
fn stick_page(s: &Stage, change: impl FnOnce(&mut Sticks)) {
    sticks(s, change);
    s.app.show(Place::Stick);
    settle(s);
    s.advance(0.5);
}
fn sign_in(s: &Stage) {
    *s.more.closed.lock().unwrap() = Some("NAS".into());
    edit(s, 3);
    s.click("save");
    settle(s);
    s.advance(0.5);
}
fn connect(s: &Stage) {
    s.click("server");
    s.advance(0.2);
    let menu = s.app.ui().top().expect("a menu");
    let entry =
        menu.items().find(|&i| menu.item(i).name == furl_app::t!("Connect to another server...")).expect("the entry");
    menu.invoke_item(entry);
    settle(s);
    s.advance(0.5);
}
