//! A backup on a server, in Furl's own window: this program has all of that inside. It runs in the name of whoever is signed in, without administrator rights and without any key, and the service reads for it (`pipe::Pipe::to_read`).
//!
//! If the connection breaks, `Lasting` gets a new one, and a line above the page says so. Others may add versions meanwhile, and whoever is connected goes on with what counted when he came. But a new connection that finds another state there ends it, as the server may have moved everything by then. Then that line says why, and has a button that opens the backup once more, in the
//! folder that somebody is in.
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use furl_app::base::words;
use furl_app::core::settings::Settings;
use furl_app::shell::window::Options;
use furl_app::ui::widget::{next_id, when};
use furl_app::{Furl, t};
use furl_backup::{Lasting, Link, Persistence, is_lost};
use furl_engine::{Errc, Error, MadeUp, Result, StopToken, mount};

use super::parts::Problem;
use super::{CHINESE, SETTINGS, say};
use crate::model::Backup;
use crate::pipe::Pipe;
use crate::profile::Target;

/// `--open 3 "Attic\Laptop\Documents.furl"`: the number of the backup, and what the window calls it. Only the number counts.
pub const OPEN: &str = "--open";
/// Seconds between two looks at how it goes, and so long nobody says that something is in the way.
const EVERY: f64 = 0.25;
const PATIENCE: f64 = 1.0;

pub type Dial = Arc<dyn Fn(Duration) -> Result<Link> + Send + Sync>;

/// How it goes, for the window.
#[derive(Default)]
pub struct Course {
    is_there: AtomicBool,
    is_trying: Arc<AtomicBool>,
    /// Why nothing more can be read, in words for people.
    ended: Mutex<Option<String>>,
}
impl Course {
    fn ended(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.ended.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// What people hear of an error.
    fn note(&self, e: Error) -> Error {
        // a place that can't be read is no reason to give up all others
        let why = match e.code {
            _ if is_lost(&e) => "The backup server can't be reached any more.",
            // as `Lasting` has it, for somebody who can choose another one
            Errc::Unsupported if e.detail.contains("has changed in the meantime") => {
                "This backup has changed since you opened it, so the files you see here can't be read any more."
            }
            Errc::Unsupported | Errc::NotFound => &e.detail,
            _ => return e,
        };
        let why = why.to_string();
        self.ended().get_or_insert_with(|| why.clone());
        Error { detail: why, ..e }
    }
}
/// The archive, as the engine reads it.
struct There {
    lasting: Lasting,
    course: Arc<Course>,
}
impl MadeUp for There {
    fn size(&self) -> u64 {
        self.lasting.size()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.lasting.read_at(offset, to).map_err(|e| self.course.note(e))
    }
    fn is_still(&self) -> bool {
        true
    }
}
/// Connects, if that hasn't happened yet or has come to an end. From then on the archive is at this path.
fn bring(path: &Path, dial: &Dial, patience: Duration, course: &Arc<Course>) -> Result<()> {
    if course.is_there.load(Ordering::Acquire) {
        return Ok(());
    }
    let (is_trying, dial) = (course.is_trying.clone(), dial.clone());
    let how = Persistence { is_trying, patience, stop: StopToken::new() };
    // the service knows which one it is
    let lasting = Lasting::open(Box::new(move |patience| dial(patience)), None, "", how)?;
    course.ended().take();
    mount(path, Arc::new(There { lasting, course: course.clone() }));
    course.is_there.store(true, Ordering::Release);
    Ok(())
}

/// What the line above the page says just now.
#[derive(Clone, PartialEq)]
enum Line {
    Nothing,
    Trying,
    Ended(String),
}
/// Shows it in this window, and how it goes. `patience`: for a server that doesn't answer.
pub fn show(app: &Rc<Furl>, path: &Path, dial: Dial, patience: Duration) -> Arc<Course> {
    let course = Arc::<Course>::default();
    let (its, place) = (course.clone(), path.to_path_buf());
    app.show_from_elsewhere(path, Arc::new(move || bring(&place, &dial, patience, &its)));
    look(app, course.clone(), Rc::new((RefCell::new(Line::Nothing), Cell::new(None))), next_id());
    course
}
type Shown = Rc<(RefCell<Line>, Cell<Option<f64>>)>;
fn look(app: &Rc<Furl>, course: Arc<Course>, shown: Shown, timer: u32) {
    let (line, since) = &*shown;
    let now = app.ui.now();
    if course.is_trying.load(Ordering::Relaxed) {
        since.set(since.get().or(Some(now)));
    } else {
        since.set(None);
    }
    let next = match course.ended().clone() {
        Some(why) => Line::Ended(why),
        None if since.get().is_some_and(|since| now - since >= PATIENCE) => Line::Trying,
        None => Line::Nothing,
    };
    if *line.borrow() != next {
        let strip = match &next {
            Line::Nothing => None,
            Line::Trying => Some(Problem::new(t!("The backup server isn't answering. Furl keeps trying."))),
            Line::Ended(why) => {
                let course = course.clone();
                let again = when(&app.weak(), move |app: &Furl| {
                    // what is going on ends by itself in a moment, as it can't read anything
                    if !app.working() {
                        course.is_there.store(false, Ordering::Release);
                        app.reopen();
                    }
                });
                Some(Problem::with_button(why, t!("Open again"), again))
            }
        };
        match strip {
            Some(strip) => {
                app.ui.show_strip(strip.clone());
                app.ui.announce(&strip.text());
            }
            None => app.ui.hide_strip(),
        }
        *line.borrow_mut() = next;
    }
    let me = app.weak();
    app.ui.after(EVERY, timer, move || {
        if let Some(app) = me.upgrade() {
            look(&app, course.clone(), shown.clone(), timer);
        }
    });
}

/// The command line that opens this backup.
pub fn words_for(backup: &Backup, settings: Option<&Path>) -> String {
    let p = &backup.profile;
    let server = if let Target::Server { name, .. } = &p.target { &name[..] } else { "" };
    // it is only there to be read, so nothing in it may mean anything to Windows
    let plain = |x: &str| x.replace(['"', '/', '\\', '<', '>', '|', ':', '*', '?'], "_");
    let name = format!("{}\\{}\\{}.furl", plain(server), plain(&p.pc), plain(&p.file));
    let settings = settings.map_or(String::new(), |file| format!(" {SETTINGS} \"{}\"", file.display()));
    format!("{OPEN} {} \"{name}\"{settings}", p.id)
}
/// `words`: those behind `OPEN`. Shows the window until somebody closes it, and ends the process.
pub fn open(words: impl Iterator<Item = OsString>) -> ! {
    let words: Vec<OsString> = words.collect();
    words::also_speaks(CHINESE);
    furl_app::start(say::NAME, move || {
        let text = |i: usize| words.get(i).map(|x| x.to_string_lossy().into_owned());
        let Some(id) = text(0).and_then(|x| x.parse::<u32>().ok()) else { return 2 };
        let path = PathBuf::from(text(1).filter(|x| !x.is_empty()).unwrap_or_else(|| "Backup.furl".into()));
        let settings = words.iter().position(|x| x == SETTINGS).and_then(|i| words.get(i + 1)).map(PathBuf::from);
        furl_app::keep_crash_log(say::NAME);
        let options = Options { settings: settings.or_else(Settings::default_file), ..Default::default() };
        furl_app::show_from_elsewhere(say::NAME, options, |window| {
            let pipe = Pipe::to_service();
            show(window.app(), &path, Arc::new(move |patience| pipe.to_read(id, patience)), furl_backup::PATIENCE);
        })
    })
}
