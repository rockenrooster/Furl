//! Each backup runs in a process of its own. Priorities go for a whole process, and one that crashes, or runs out of memory, takes nothing else along.
//!
//! The service starts this program once more with `BACK_UP` and tells it in one line what to do. Nothing of that stands in the command line, which everybody on the PC can read. Then it hears how far
//! that is, one line for each step, and at the end what has become of it. `STOP`, or the end of the pipe because the service is gone, stops the backup: the archive is as it was then.
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use furl_engine::{Errc, Error, Phase, Progress, Rank, StopToken, set_priority, stay_awake};
use serde_json::{Value, json};

use crate::changes::{Header, position};
use crate::log;
use crate::model::HowFar;
use crate::network::Way;
use crate::profile::Profile;
use crate::run::{Changes, Done, KeptAll, back_up};
use crate::said::{how_far, how_far_to_json};

pub const BACK_UP: &str = "--back-up";
const STOP: &str = "stop";
/// So many files that could not be read are named at most. How many there were is always said.
const MOST_NAMED: usize = 1000;
/// So many lines go into the log if it says what is wrong with itself.
const MOST_WRONG: usize = 50;
/// So long does a backup get to end that somebody has stopped. Much longer than it needs, as a slow drive may still have to write what Windows has in its memory.
const TO_STOP: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(10 * 60) };
/// The same if the service ends. Whoever waits for that, such as an installer, gives up after twice as long.
const TO_BREAK_OFF: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(20) };
/// Between two lines about how far it is.
const PACE: Duration = Duration::from_millis(200);

/// What to do.
#[derive(Clone, PartialEq, Debug)]
pub struct Order {
    pub profile: Profile,
    pub archive: PathBuf,
    /// If that is on a server.
    pub way: Option<Way>,
    /// See `run::back_up`.
    pub had_one: bool,
    pub shadow_copy: bool,
    /// Somebody has started it by hand.
    pub is_manual: bool,
    /// See `run::back_up`.
    pub readers: Option<Vec<String>>,
    /// For whole drives.
    pub changes: Option<Changes>,
}
impl Order {
    fn write(&self) -> String {
        let archive = self.archive.to_string_lossy();
        let changes = self.changes.as_ref().map(|x| json!({ "file": x.file.to_string_lossy(), "readAll": x.read_all, "isCheck": x.is_check, "isFastStartup": x.is_fast_startup, "next": x.next.as_ref().map(Header::to_json), "earlier": x.earlier.iter().map(|x| [x.serial, x.journal, x.next]).collect::<Vec<_>>() }));
        json!({ "profile": self.profile.to_json(), "archive": archive, "way": self.way.as_ref().map(Way::to_json), "hadOne": self.had_one, "shadowCopy": self.shadow_copy, "isManual": self.is_manual, "readers": self.readers, "changes": changes })
            .to_string()
    }
    fn read(line: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(line).ok()?;
        Some(Self {
            profile: Profile::from_json(&v["profile"])?,
            archive: v["archive"].as_str()?.into(),
            way: if v.get("way")?.is_null() { None } else { Some(Way::from_json(&v["way"])?) },
            had_one: v["hadOne"].as_bool()?,
            shadow_copy: v["shadowCopy"].as_bool()?,
            is_manual: v["isManual"].as_bool()?,
            readers: match v.get("readers")? {
                Value::Null => None,
                v => Some(v.as_array()?.iter().map(|x| x.as_str().map(String::from)).collect::<Option<_>>()?),
            },
            changes: match v.get("changes")? {
                Value::Null => None,
                v => Some(Changes {
                    file: v["file"].as_str()?.into(),
                    read_all: if v.get("readAll")?.is_null() { None } else { Some(v["readAll"].as_str()?.into()) },
                    is_check: v["isCheck"].as_bool()?,
                    is_fast_startup: v["isFastStartup"].as_bool()?,
                    next: if v.get("next")?.is_null() { None } else { Some(Header::from_json(&v["next"])?) },
                    earlier: v["earlier"].as_array()?.iter().map(position).collect::<Option<_>>()?,
                }),
            },
        })
    }
}

/// What people can read about a backup that has a new version.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Report {
    pub version: u32,
    pub size: u64,
    /// How many versions the archive has now.
    pub versions: Option<u32>,
    /// Files that could not be read, and why. Not all of them if there are very many ...
    pub skipped: Vec<(String, String)>,
    /// ... but this is how many there were.
    pub skipped_count: u32,
    /// Drives without a shadow copy.
    pub without_copy: Vec<String>,
    /// Links that nobody followed, and where they lead.
    pub links: Vec<(String, String)>,
    /// Not all of them either, and this is how many there were.
    pub links_count: u32,
    pub forgotten: u32,
    /// Why no old version was deleted although it was time.
    pub kept_all: Option<String>,
    /// See `Done::damage`.
    pub damage: Option<String>,
    /// These seven as in `run::Done`.
    pub on_drives: u64,
    pub unread: u64,
    pub missed: u64,
    /// Names of files are in there, and only the log gets it, which nobody but administrators can read.
    pub missed_at: Vec<String>,
    pub checked: u64,
    pub reasons: Vec<(String, u64)>,
    pub unproven: u64,
    /// In which session of Windows that was, see `events::session`.
    pub session: Option<u64>,
    pub steps: Vec<(String, u64)>,
    pub read_all: Option<String>,
    /// People have heard that changes were missed.
    pub is_told: bool,
    /// The same about the damage. Only for a server: what is in a folder is tested, and then the tests know it.
    pub is_damage_told: bool,
}
impl Report {
    fn of(done: Done) -> Self {
        let shown = |path: &Path| path.to_string_lossy().into_owned();
        let links: Vec<_> = done.links.iter().filter(|x| !is_of_windows(&x.path)).collect();
        let why = |why: KeptAll| match why {
            KeptAll::Unread(path) => {
                format!("{} couldn't be read, so an older version may be the last good one.", shown(&path))
            }
            KeptAll::Flaw(flaw) => flaw,
            KeptAll::Failed(e) => e.to_string(),
        };
        Self {
            version: done.version,
            size: done.size,
            versions: done.versions,
            skipped_count: done.skipped.len() as u32,
            skipped: done.skipped.iter().take(MOST_NAMED).map(|x| (shown(&x.path), x.reason.to_string())).collect(),
            without_copy: done.without_copy.iter().map(|x| shown(x)).collect(),
            links: links.iter().take(MOST_NAMED).map(|x| (shown(&x.path), shown(&x.to))).collect(),
            links_count: links.len() as u32,
            forgotten: done.forgotten as u32,
            kept_all: done.kept_all.map(why),
            damage: done.damage,
            on_drives: done.on_drives,
            unread: done.unread,
            missed: done.missed,
            missed_at: done.missed_at.into_iter().take(MOST_NAMED).collect(),
            checked: done.checked,
            reasons: done.reasons,
            unproven: done.unproven,
            session: None,
            steps: done.steps,
            read_all: done.read_all,
            is_told: false,
            is_damage_told: false,
        }
    }
    /// The next backup reads much again that hasn't changed, only because the journal doesn't go back to the start of Windows. A little of that is normal.
    pub fn is_unproven(&self) -> bool {
        self.unproven > self.on_drives / 20
    }
    /// Whether a restart helps later backups. `session`: the one that goes on now. Once Windows has begun anew, people have done what they can.
    pub fn wants_restart(&self, session: Option<u64>) -> bool {
        self.is_unproven() && session.is_some() && self.session == session
    }
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "version": self.version, "size": self.size, "versions": self.versions, "skipped": self.skipped, "skippedCount": self.skipped_count, "withoutCopy": self.without_copy, "links": self.links, "linksCount": self.links_count,
            "forgotten": self.forgotten, "keptAll": self.kept_all, "onDrives": self.on_drives, "unread": self.unread, "missed": self.missed, "missedAt": self.missed_at, "reasons": self.reasons, "unproven": self.unproven, "session": self.session, "checked": self.checked, "steps": self.steps, "readAll": self.read_all, "told": self.is_told, "damage": self.damage, "damageTold": self.is_damage_told,
        })
    }
    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        let number = |name: &str| v[name].as_u64().and_then(|n| u32::try_from(n).ok());
        let text = |v: &Value| v.as_str().map(String::from);
        let texts = |name: &str| v[name].as_array()?.iter().map(text).collect::<Option<Vec<_>>>();
        let pair = |v: &Value| Some((text(v.get(0)?)?, text(v.get(1)?)?));
        let step = |v: &Value| Some((text(v.get(0)?)?, v.get(1)?.as_u64()?));
        let pairs = |name: &str| v[name].as_array()?.iter().map(pair).collect::<Option<Vec<_>>>();
        Some(Self {
            version: number("version")?,
            size: v["size"].as_u64()?,
            versions: if v.get("versions")?.is_null() { None } else { Some(number("versions")?) },
            skipped: pairs("skipped")?,
            skipped_count: number("skippedCount")?,
            without_copy: texts("withoutCopy")?,
            links: pairs("links")?,
            links_count: number("linksCount")?,
            forgotten: number("forgotten")?,
            kept_all: if v.get("keptAll")?.is_null() { None } else { Some(text(&v["keptAll"])?) },
            // the first ones didn't have these
            on_drives: v["onDrives"].as_u64().unwrap_or(0),
            unread: v["unread"].as_u64().unwrap_or(0),
            missed: v["missed"].as_u64().unwrap_or(0),
            missed_at: texts("missedAt").unwrap_or_default(),
            checked: v["checked"].as_u64().unwrap_or(0),
            unproven: v["unproven"].as_u64().unwrap_or(0),
            session: v["session"].as_u64(),
            reasons: v["reasons"].as_array().map_or_else(Vec::new, |all| all.iter().filter_map(step).collect()),
            steps: v["steps"].as_array().map_or_else(Vec::new, |all| all.iter().filter_map(step).collect()),
            read_all: text(&v["readAll"]),
            is_told: v["told"] == true,
            damage: text(&v["damage"]),
            is_damage_told: v["damageTold"] == true,
        })
    }
}
/// Windows has some links in the folders of every PC, such as "C:\Users\All Users", so that very old programs still find what they look for. They are hidden, and nobody misses anything there.
#[cfg(windows)]
fn is_of_windows(link: &Path) -> bool {
    const HIDDEN_AND_SYSTEM: u32 = 2 | 4;
    let facts = std::fs::symlink_metadata(link);
    facts.is_ok_and(|x| std::os::windows::fs::MetadataExt::file_attributes(&x) & HIDDEN_AND_SYSTEM == HIDDEN_AND_SYSTEM)
}
#[cfg(not(windows))]
fn is_of_windows(_: &Path) -> bool {
    false
}
/// What has become of it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum End {
    Good(Box<Report>),
    /// The archive is as it was before. In words for people.
    Failed(String),
    /// Somebody wanted that.
    Stopped,
    /// The process ended without a word.
    Crashed,
}

// ---- in the process of the backup

/// What this process has in memory, as the Task Manager counts it.
#[cfg(windows)]
fn memory() -> u64 {
    furl_app::shell::platform::load().memory as u64
}
#[cfg(not(windows))]
fn memory() -> u64 {
    0
}
/// How fast it is just now: of the last few seconds more than of those before.
#[derive(Default)]
struct Speed {
    at: f64,
    done: u64,
    speed: f64,
}
impl Speed {
    /// So many seconds count.
    const OVER: f64 = 3.0;

    fn of(&mut self, at: f64, done: u64) -> u64 {
        let span = at - self.at;
        if span > 0.0 {
            let now = done.saturating_sub(self.done) as f64 / span;
            self.speed += (now - self.speed) * (span / Self::OVER).min(1.0);
        }
        (self.at, self.done) = (at, done);
        self.speed as u64
    }
}

/// What the service wants from this process, which the first line says, and how it stops that again. `read`: understands the line, and sets the priority, before anybody can stop it and set another one.
pub(crate) fn listen<T>(
    input: impl BufRead + Send + 'static, read: impl FnOnce(&str) -> Option<T>,
) -> Option<(T, Arc<StopToken>)> {
    let (stop, input) = (Arc::new(StopToken::new()), Arc::new(Mutex::new(input)));
    let mut line = String::new();
    let _ = lock(&input).read_line(&mut line);
    let order = read(&line)?;
    let its_stop = stop.clone();
    // it waits for ever, and goes with the process
    std::thread::spawn(move || {
        let mut line = String::new();
        // a word, or the end because the service is gone
        let _ = lock(&input).read_line(&mut line);
        its_stop.stop();
        // Somebody waits for the end now, maybe Windows itself. At the lowest priority that took 45 seconds while other programs wanted all processors.
        set_priority(Rank::Normal, Rank::Normal);
    });
    Some((order, stop))
}
/// Does what the first line says. `input`, `output`: the pipes to the service.
pub fn work(input: impl BufRead + Send + 'static, mut output: impl Write + Send) {
    let begin = |line: &str| {
        let order = Order::read(line);
        order.iter().for_each(|x| set_priority(x.profile.cpu, x.profile.disk));
        order
    };
    let Some((order, stop)) = listen(input, begin) else {
        let _ = writeln!(
            output,
            "{}",
            json!({ "failed": "Furl Backup and its service are from different versions. Please restart your PC." })
        );
        return;
    };
    #[cfg(windows)]
    order.profile.paths().for_each(crate::shares::enter);
    stay_awake(true);
    let output = Mutex::new((output, None::<Instant>, Speed::default(), HowFar::default()));
    // The engine says how large the archive is by now. On a server nobody here knows how large it was, so there it's what the engine says first.
    let size_before = match std::fs::metadata(&order.archive) {
        Ok(x) => Some(x.len()),
        Err(_) if !order.had_one => Some(0),
        Err(_) => None,
    };
    let size_before = size_before.map_or_else(std::sync::OnceLock::new, std::sync::OnceLock::from);
    let tell = |p: &Progress| {
        let (output, last, speed, far) = &mut *lock(&output);
        if last.is_none_or(|last| last.elapsed() >= PACE) {
            *last = Some(Instant::now());
            // if nobody hears it, the end of the other pipe says so as well
            far.memory = far.memory.max(memory());
            far.is_finishing = p.phase == Phase::Finishing;
            // what comes then is counted anew, and has nothing to do with the files of this backup
            if !far.is_finishing {
                let added = match p.bytes_packed {
                    0 => 0, // it hasn't begun
                    now => now.saturating_sub(*size_before.get_or_init(|| now)),
                };
                (far.done, far.total, far.added) = (p.bytes_done, p.bytes_total, added);
                (far.files, far.files_total, far.seconds) = (p.files_done, p.files_total, p.seconds as u32);
                far.speed = speed.of(p.seconds, p.bytes_done);
            }
            let _ = writeln!(output, "{}", how_far_to_json(far));
            let _ = output.flush();
        }
    };
    let done = back_up(
        &order.profile,
        &order.archive,
        order.way.as_ref(),
        order.had_one,
        order.shadow_copy,
        order.is_manual,
        order.readers.as_deref(),
        order.changes.as_ref(),
        Some(&tell),
        &stop,
    );
    let last = match done {
        Ok(done) => json!({ "good": Report::of(done).to_json() }),
        Err(Error { code: Errc::Cancelled, .. }) => json!({ "stopped": true }),
        Err(e) => json!({ "failed": e.to_string() }),
    };
    let output = &mut lock(&output).0;
    let _ = writeln!(output, "{last}");
    let _ = output.flush();
    stay_awake(false);
}
fn lock<T>(x: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    x.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- in the service

#[derive(Default)]
struct Heard {
    progress: HowFar,
    end: Option<End>,
}
/// This program once more, with something to do. Whoever drops it stops it, and waits until it has ended.
pub(crate) struct Process {
    child: Child,
    input: Option<ChildStdin>,
    reader: Option<JoinHandle<()>>,
    /// Nobody waits for it any more.
    is_given_up: bool,
}
impl Process {
    /// `word`: says what kind of work that is. `hear`: gets every line that it says.
    pub fn start(
        program: &Path, word: &str, order: &str, mut hear: impl FnMut(&str) + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut command = Command::new(program);
        command.arg(word).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
        let mut child = command.spawn()?;
        let (mut input, output, wrong) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let reader = std::thread::spawn(move || {
            for line in output.into_iter().flat_map(|x| BufReader::new(x).lines()).map_while(Result::ok) {
                hear(&line);
            }
        });
        // only a mistake in the program itself says something there
        let what = if word == BACK_UP { "backup" } else { "test" };
        std::thread::spawn(move || {
            let lines = wrong.into_iter().flat_map(|x| BufReader::new(x).lines()).map_while(Result::ok);
            lines
                .enumerate()
                .filter(|x| x.0 < MOST_WRONG)
                .for_each(|x| log::note(&format!("the {what} says, {}", x.1)));
        });
        // if it is gone already, it has ended without a word
        let _ = input.as_mut().map(|x| writeln!(x, "{order}").and_then(|()| x.flush()));
        Ok(Self { child, input, reader: Some(reader), is_given_up: false })
    }
    pub fn stop(&mut self) {
        if let Some(mut input) = self.input.take() {
            let _ = writeln!(input, "{STOP}");
        }
    }
    /// For one that doesn't listen. Whatever it does just now breaks off, or never ends if a drive doesn't answer, and nobody waits for that.
    pub fn kill(&mut self) {
        self.is_given_up = true;
        let _ = self.child.kill();
    }
    /// None as long as it is going on. Then everything has been heard that it has said.
    pub fn end(&mut self) -> Option<String> {
        if self.is_given_up {
            return Some("it didn't stop".into());
        }
        let status = self.child.try_wait().ok()??;
        self.hear_all();
        Some(status.to_string())
    }
    fn hear_all(&mut self) {
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
        if !self.is_given_up {
            let _ = self.child.wait();
            self.hear_all();
        }
    }
}
/// A backup that is going on. Whoever drops it stops it, and waits until it has ended.
pub struct Job {
    process: Process,
    heard: Arc<Mutex<Heard>>,
    /// Since when somebody has wanted it to end.
    stopped: Option<Instant>,
}
impl Job {
    /// `program`: this one.
    pub fn start(program: &Path, order: &Order) -> std::io::Result<Self> {
        let heard: Arc<Mutex<Heard>> = Arc::default();
        let its = heard.clone();
        let process = Process::start(program, BACK_UP, &order.write(), move |line| hear(&its, line))?;
        Ok(Self { process, heard, stopped: None })
    }
    pub fn progress(&self) -> HowFar {
        lock(&self.heard).progress
    }
    /// It ends soon after that, and the archive is as it was. Unless it was done already.
    pub fn stop(&mut self) {
        self.stopped.get_or_insert_with(Instant::now);
        self.process.stop();
    }
    /// Stops it and waits until it has ended, but not for long: the service ends. One that hangs is broken off, and the archive survives that as it survives a power failure.
    pub fn break_off(&mut self) {
        self.stop();
        let until = Instant::now() + TO_BREAK_OFF;
        while self.process.end().is_none() {
            if Instant::now() >= until {
                self.process.kill();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// None as long as it is going on.
    pub fn end(&mut self) -> Option<End> {
        let status = match self.process.end() {
            // It hangs, such as on a drive that doesn't answer, and never looks whether somebody has stopped it. As long as it's there, no other backup begins.
            None if self.stopped.is_some_and(|since| since.elapsed() > TO_STOP) => {
                log::note("the backup that somebody has stopped didn't end, so it's broken off");
                self.process.kill();
                self.process.end()?
            }
            status => status?,
        };
        let without_a_word = if self.stopped.is_some() { End::Stopped } else { End::Crashed };
        let end = lock(&self.heard).end.clone().unwrap_or(without_a_word);
        if end == End::Crashed {
            log::note(&format!("the backup has ended without a word, {status}"));
        }
        Some(end)
    }
}
fn hear(heard: &Mutex<Heard>, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let mut heard = lock(heard);
    if let Some(far) = how_far(&v) {
        heard.progress = far;
    } else if let Some(report) = Report::from_json(&v["good"]) {
        heard.end = Some(End::Good(Box::new(report)));
    } else if let Some(why) = v["failed"].as_str() {
        heard.end = Some(End::Failed(why.into()));
    } else if v["stopped"] == true {
        heard.end = Some(End::Stopped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Target, What};

    /// Whoever stops it doesn't wait for ever, and neither does an update. Otherwise no backup would begin until the PC restarts.
    #[cfg(windows)]
    #[test]
    fn one_that_hangs() {
        let hangs = || {
            let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/ping.exe");
            let mut command = Command::new(ping);
            command.args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null());
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
            let process = Process { child: command.spawn().unwrap(), input: None, reader: None, is_given_up: false };
            Job { process, heard: Arc::default(), stopped: None }
        };
        let (mut job, mut other, began) = (hangs(), hangs(), Instant::now());
        std::thread::sleep(2 * TO_STOP);
        assert_eq!(job.end(), None, "nobody has stopped it");
        job.stop();
        assert_eq!(job.end(), None, "it gets a while");
        while job.end().is_none() {
            assert!(began.elapsed() < Duration::from_secs(30), "it never ends");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(job.end(), Some(End::Stopped));
        other.break_off();
        for mut x in [job, other] {
            assert!(!x.process.child.wait().unwrap().success());
        }
        assert!(began.elapsed() < Duration::from_secs(30), "{:?}", began.elapsed());
    }
    /// Those that Windows has made itself are on every PC, and nobody misses anything there.
    #[cfg(windows)]
    #[test]
    fn links_of_windows() {
        let all = PathBuf::from(std::env::var("SystemDrive").unwrap() + "\\Users\\All Users");
        assert!(is_of_windows(&all) && !is_of_windows(&std::env::temp_dir()) && !is_of_windows(Path::new("?")));
        let link = |path: &Path| furl_engine::LinkOutside { path: path.into(), to: "D:\\x".into() };
        let report = Report::of(Done { links: vec![link(&all), link(Path::new("a"))], ..Done::default() });
        assert_eq!((report.links, report.links_count), (vec![("a".to_string(), "D:\\x".to_string())], 1));
    }
    #[test]
    fn how_fast_it_is() {
        let mut speed = Speed::default();
        // 50 MB in every second, told five times a second
        let steady = (1..=100).map(|i| speed.of(f64::from(i) * 0.2, i as u64 * 10_000_000)).last().unwrap();
        assert!((49_000_000..=51_000_000).contains(&steady), "{steady}");
        // it stands still, and after a few seconds people see that
        let still = (101..=175).map(|i| speed.of(f64::from(i) * 0.2, 1_000_000_000)).last().unwrap();
        assert!(still < 1_000_000, "{still}");
        // the clock stands still, or goes back
        assert!(speed.of(35.0, 1_000_000_009) <= still && speed.of(0.1, 9) <= still);
    }
    #[test]
    fn when_a_restart_helps() {
        let of = |unproven| Report { on_drives: 200, unproven, session: Some(7), ..Report::default() };
        assert!(of(11).wants_restart(Some(7)));
        assert!(!of(10).wants_restart(Some(7)), "a little is normal");
        assert!(!of(200).wants_restart(Some(8)), "somebody has done that");
        assert!(!of(200).wants_restart(None) && !Report { session: None, ..of(200) }.wants_restart(None));
        assert!(!Report::default().wants_restart(Some(7)));
    }
    #[test]
    fn what_is_said_arrives() {
        let what = What::Files(vec!["a \"b\"\n".into()]);
        let profile = Profile::new(3, 4, "Täglich", what, Target::Folder("x".into()));
        let way =
            Way { address: "a:1".into(), fingerprint: "ab".into(), key: "k".into(), certificate: vec![0, 1, 255] };
        for (way, readers) in [(None, None), (Some(way), Some(vec!["S-1-5-7".to_string()]))] {
            let (profile, archive) = (profile.clone(), "x/y.furl".into());
            let header = Header { place: "e".into(), full: 7, ..Header::default() };
            let (file, read_all) = ("x".into(), readers.as_ref().map(|_| "why".to_string()));
            let changes = Some(Changes {
                file,
                is_check: read_all.is_some(),
                is_fast_startup: read_all.is_some(),
                read_all,
                next: Some(header),
                earlier: vec![furl_engine::Position { serial: u64::MAX, journal: 1, next: 2 }],
            });
            let order =
                Order { profile, archive, way, had_one: true, shadow_copy: false, is_manual: true, readers, changes };
            let line = order.write();
            assert!(!line.contains('\n') && Order::read(&line) == Some(order), "{line}");
        }
        let report = Report {
            version: 7,
            size: 1 << 40,
            versions: Some(3),
            skipped: vec![("a".into(), "in use".into())],
            skipped_count: 5000,
            without_copy: vec!["D:\\".into()],
            links: vec![("l".into(), "D:\\x".into())],
            links_count: 7,
            forgotten: 2,
            kept_all: Some("why".into()),
            on_drives: 9,
            unread: 8,
            missed: 7,
            missed_at: vec!["x".into()],
            checked: 6,
            reasons: vec![("changed".into(), 1 << 20)],
            unproven: 4,
            session: Some(u64::MAX),
            steps: vec![("read".into(), 5), ("open".into(), 0)],
            read_all: Some("x".into()),
            is_told: true,
            damage: Some("d".into()),
            is_damage_told: true,
        };
        for report in [report, Report::default()] {
            assert_eq!(Report::from_json(&report.to_json()), Some(report));
        }
        // whatever else is in a line says nothing
        let heard = Mutex::new(Heard::default());
        for line in ["", "x", "{}", "[1]", "{\"good\":{}}", "{\"done\":1}", "{\"stopped\":false}"] {
            hear(&heard, line);
        }
        assert!(lock(&heard).end.is_none() && lock(&heard).progress == HowFar::default());
    }
}
