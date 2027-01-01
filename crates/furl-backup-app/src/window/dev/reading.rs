//! Furl's window on a backup that lies on a server (`reader.rs`), with everything in this program: an archive in a temporary folder, a server that reads it, and a line in between that can break. The engine is the real one.
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use furl_app::Furl;
use furl_app::base::geom::point;
use furl_app::base::words::Language;
use furl_app::dev::selftest::Report;
use furl_app::dev::stage::{Setup, StageOf};
use furl_app::ui::host::Host;
use furl_app::ui::widget::{WidgetExt, key};
use furl_engine::{CreateOptions, Errc, Error, Input, StopToken, snapshot};

use crate::window::parts::Problem;
use crate::window::pretended::{Cut, daily_through_service};
use crate::window::reader;

/// Furl on its stage.
pub type Stage = StageOf<Furl, Reading>;
/// What belongs to the server, and the window that reads from it.
pub struct Reading {
    room: Arc<Room>,
    app: Rc<Furl>,
}
impl Drop for Reading {
    fn drop(&mut self) {
        self.app.close();
    }
}
/// What the service says to somebody who wants to read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Says {
    Yes,
    /// The server can't be reached.
    NotNow,
    /// A backup is going on.
    No,
}
struct Room {
    root: PathBuf,
    says: Mutex<Says>,
    /// Of all connections so far.
    lines: Mutex<Vec<Cut>>,
}
impl Room {
    fn new() -> Arc<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("furl-backup-reading-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let root = std::env::temp_dir().join(name);
        fs::create_dir_all(root.join("Laptop")).unwrap();
        let room = Self { root, says: Mutex::new(Says::Yes), lines: Mutex::default() };
        for (name, size) in [
            ("Letters/To the bank.docx", 48_000),
            ("Letters/To Anna.docx", 31_000),
            ("Letters/Old/Rent.docx", 22_000),
            ("Photos/Harbour.jpg", 3_400_000),
            ("Photos/Lighthouse.jpg", 2_900_000),
            ("Taxes 2026.xlsx", 210_000),
        ] {
            room.write(name, size);
        }
        room.back_up();
        room.write("Letters/To the bank.docx", 52_000);
        room.back_up();
        Arc::new(room)
    }
    fn write(&self, name: &str, size: u32) {
        let path = self.root.join("Documents").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes: Vec<u8> = (0..size).map(|x| ((x ^ size).wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        fs::write(path, bytes).unwrap();
    }
    fn back_up(&self) {
        let input = Input { source: self.root.join("Documents"), archive_path: "Documents".into() };
        let archive = self.root.join("Laptop/Daily.furl");
        snapshot(&archive, &[input], &CreateOptions::default(), None, &StopToken::new()).unwrap();
    }
    fn say(&self, what: Says) {
        *self.says.lock().unwrap() = what;
    }
    /// As if the cable was out.
    fn cut(&self) {
        self.lines.lock().unwrap().drain(..).for_each(|line| line.now());
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        _ = fs::remove_dir_all(&self.root);
    }
}
pub fn stage(setup: Setup) -> Option<Stage> {
    with(setup, Room::new(), Duration::from_secs(60))
}
fn with(setup: Setup, room: Arc<Room>, patience: Duration) -> Option<Stage> {
    let its = room.clone();
    let dial = move |_: Duration| match *its.says.lock().unwrap() {
        Says::Yes => {
            let (link, cut) = daily_through_service(&its.root);
            its.lines.lock().unwrap().push(cut);
            link
        }
        Says::NotNow => Err(Error::new(Errc::NotFound, "This PC can't find the backup server on the network.", "")),
        Says::No => {
            let why = "Furl Backup is adding a new version to this backup. Open it again when that's done.";
            Err(Error::new(Errc::Unsupported, why, ""))
        }
    };
    let s = Stage::with(setup, |host, text| {
        let weak: Weak<dyn Host> = Rc::downgrade(host) as _;
        let app = Furl::new(&weak, text.clone(), setup.settings(), None);
        app.apply_theme();
        app.use_theme(setup.theme());
        reader::show(&app, Path::new("Attic\\Laptop\\Daily.furl"), Arc::new(dial), patience);
        (app.clone(), Reading { room, app })
    })?;
    s.wait_for(|| s.app.ui.modal() || (s.app.model().is_some() && !s.app.is_opening()));
    s.advance(1.0);
    Some(s)
}
/// What these tests do there.
pub trait Reads {
    fn unfurl_all(&self);
    /// Somebody wants something that isn't there, and the line breaks.
    fn read_on_a_broken_line(&self, says: Says);
    fn until(&self, done: impl Fn() -> bool) -> bool;
    fn line(&self) -> String;
    fn shows(&self, tag: &str) -> bool;
    fn names(&self) -> Vec<String>;
    fn menu_of(&self, row: f32) -> Vec<String>;
}
impl Reads for Stage {
    fn unfurl_all(&self) {
        self.app.extract_into(Vec::new(), String::new(), self.more.room.root.join("out"), "Daily.furl".into());
    }
    fn read_on_a_broken_line(&self, says: Says) {
        self.more.room.say(says);
        self.more.room.cut();
        self.unfurl_all();
    }
    fn until(&self, done: impl Fn() -> bool) -> bool {
        let began = Instant::now();
        while !done() {
            if began.elapsed() > Duration::from_secs(20) {
                return false;
            }
            self.advance(0.1);
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
    fn line(&self) -> String {
        self.app.ui.strip().and_then(|x| Some(x.as_a::<Problem>()?.text())).unwrap_or_default()
    }
    fn shows(&self, tag: &str) -> bool {
        self.find(tag).is_some_and(|w| w.visible())
    }
    fn names(&self) -> Vec<String> {
        let model = self.app.model().expect("an archive is open");
        let folder = model.find_folder(&self.app.folder());
        model.children(folder).iter().map(|&id| model.name(id).to_string()).collect()
    }
    fn menu_of(&self, row: f32) -> Vec<String> {
        let r = self.rect_of("files");
        self.right_click_at(point(r.x + 60.0, r.y + 46.0 + 32.0 * row));
        self.advance(0.3);
        let all = self.labels().into_iter().map(|x| x.0).collect();
        self.key(key::ESCAPE);
        self.advance(0.3);
        all
    }
}

pub const SCENES: &[(&str, fn(&Stage))] = &[
    ("reading", |_| {}),
    ("reading-folder", |s| {
        s.app.browse("Documents/Letters");
        s.advance(0.5);
    }),
    ("reading-versions", |s| {
        s.click("versions");
        s.advance(0.6);
    }),
    ("reading-old-version", |s| {
        s.app.show_version(Some(1));
        s.until(|| s.app.model().is_some_and(|m| m.info().version == 1));
        s.advance(1.0);
    }),
    ("reading-menu", |s| {
        let r = s.rect_of("files");
        s.right_click_at(point(r.x + 60.0, r.y + 46.0));
        s.advance(0.3);
    }),
    ("reading-trying", |s| {
        s.read_on_a_broken_line(Says::NotNow);
        s.until(|| !s.line().is_empty());
        s.advance(0.5);
    }),
    ("reading-changed", |s| {
        s.more.room.write("Letters/New.docx", 9000);
        s.more.room.back_up();
        s.read_on_a_broken_line(Says::Yes);
        s.until(|| !s.line().is_empty() && !s.app.working());
        s.advance(0.5);
    }),
    ("reading-backup-runs", |s| {
        s.read_on_a_broken_line(Says::No);
        s.until(|| !s.line().is_empty() && !s.app.working());
        s.advance(0.5);
    }),
];
/// The others need a service that says no from the beginning.
pub fn refused(setup: Setup) -> Option<Stage> {
    let room = Room::new();
    room.say(Says::NotNow);
    with(setup, room, Duration::from_secs(2))
}

/// What somebody can do there, and what he doesn't even see.
pub fn reads(r: &Report) {
    r.section("A backup on a server");
    let s = stage(Setup::default()).expect("a stage");
    r.check(s.names() == ["Documents"] && s.app.view().unwrap().title() == "Daily.furl", "it opens like any archive");
    r.check(
        !["add", "delete"].iter().any(|x| s.shows(x)) && s.shows("extract") && s.shows("test") && s.shows("versions"),
        "nobody sees what can't be done here",
    );
    r.check(!s.app.title_bar().settings.visible() && !s.app.title_bar().back.visible(), "there is no other page");
    let menu = s.menu_of(0.0);
    r.check(
        menu.iter().any(|x| x == "Unfurl selected to...") && !menu.iter().any(|x| x.contains("here") || x == "Delete"),
        format!("nor in the menu: {menu:?}"),
    );
    s.key(key::ESCAPE);
    s.key(key::ESCAPE);
    s.advance(0.3);
    r.check(s.names() == ["Documents"], "Escape leads nowhere else");
    s.click("versions");
    s.advance(0.5);
    r.check(
        s.shows("open-version") && !s.shows("delete-versions") && !s.shows("new-version"),
        "the versions can be looked at, and none be added or deleted",
    );
    s.key(key::ESCAPE);
    s.advance(0.5);
    s.unfurl_all();
    r.check(s.until(|| !s.app.working()), "files come back");
    let (there, here) = (s.more.room.root.join("Documents"), s.more.room.root.join("out/Documents"));
    let same = |name: &str| fs::read(there.join(name)).unwrap() == fs::read(here.join(name)).unwrap_or_default();
    r.check(same("Photos/Harbour.jpg") && same("Letters/To the bank.docx"), "byte for byte");
    r.check(s.line().is_empty(), "nobody hears of the connection as long as it is there");
}
/// What the window says when the line breaks, when a backup begins, and when there is a new version.
pub fn broken_lines(r: &Report) {
    r.section("The connection to the backup breaks");
    let s = stage(Setup::default()).expect("a stage");
    s.read_on_a_broken_line(Says::NotNow);
    r.check(
        s.until(|| s.line().contains("keeps trying")),
        format!("people can read that it tries again: {}", s.line()),
    );
    s.more.room.say(Says::Yes);
    r.check(s.until(|| s.line().is_empty() && !s.app.working()), "and that is over by itself");
    let here = s.more.room.root.join("out/Documents/Photos/Lighthouse.jpg");
    r.check(here.exists(), "all files are there as if nothing had happened");

    s.read_on_a_broken_line(Says::NotNow);
    s.until(|| !s.line().is_empty());
    let began = Instant::now();
    s.app.cancel_job();
    r.check(s.until(|| !s.app.working()) && began.elapsed() < Duration::from_secs(5), "nobody has to wait for that");
    s.more.room.say(Says::Yes);
    s.app.test_archive();
    r.check(s.until(|| !s.app.working()) && s.line().is_empty(), "and the next one tries it once more");

    // a backup has been made in the meantime
    s.app.show_archive();
    s.app.browse("Documents/Letters");
    s.advance(0.3);
    s.more.room.write("Letters/New.docx", 9000);
    s.more.room.back_up();
    s.read_on_a_broken_line(Says::Yes);
    r.check(
        s.until(|| s.line().contains("new version")),
        format!("people hear that there is a new version: {}", s.line()),
    );
    s.until(|| !s.app.working());
    s.app.show_archive();
    s.advance(0.3);
    s.click("strip-button");
    r.check(
        s.until(|| s.names().contains(&"New.docx".to_string())),
        "one click opens it once more, in the same folder",
    );
    r.check(s.until(|| s.line().is_empty()), "then there is nothing more to say");
    s.unfurl_all();
    s.until(|| !s.app.working());
    r.check(s.more.room.root.join("out/Documents/Letters/New.docx").exists(), "and it can be read");

    s.read_on_a_broken_line(Says::No);
    r.check(
        s.until(|| s.line().contains("adding a new version")),
        format!("or that a backup is going on: {}", s.line()),
    );
    s.until(|| !s.app.working());

    let s = refused(Setup::default()).expect("a stage");
    let said = s.app.ui.top().map_or(String::new(), |w| format!("{} {}", w.label(), w.value()));
    r.check(said.contains("can't find the backup server"), format!("without a server the window says why: {said}"));
    s.key(key::ESCAPE);
    s.advance(0.3);
    r.check(s.host.closed.get(), "and goes, as there is nothing in it");
}

/// Whatever the window says has room, in both languages.
pub fn words_fit(r: &Report) {
    for (scale, compact, language) in [
        (1.0, false, Language::English),
        (1.5, true, Language::English),
        (1.0, false, Language::Chinese),
        (2.0, false, Language::Chinese),
    ] {
        r.section(&format!("Room for words with a backup on a server: {scale}, compact: {compact}, {language:?}"));
        let mut cut = Vec::new();
        for (name, scene) in SCENES {
            let s = stage(Setup { scale, compact, language, ..Default::default() }).expect("a stage");
            scene(&s);
            cut.extend(s.labels().into_iter().filter(|x| !x.1).map(|x| format!("{name}: {}", x.0)));
            let line = s.line();
            let is_translated = language == Language::English || !line.contains("backup");
            r.check(is_translated, format!("{name}: {line}"));
        }
        r.check(cut.is_empty(), format!("cut off: {cut:#?}"));
    }
}
