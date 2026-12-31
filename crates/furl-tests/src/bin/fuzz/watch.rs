//! What is going on, what has gone wrong, and what a single case may take.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Debug, Display};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{fs, thread};

use furl_engine::base::{guard, heap};
use furl_engine::{Errc, Result};
use furl_tests::Rng;

use crate::system;
pub use crate::system::{clear, limit_memory, literal};

pub struct Options {
    pub seed: u64,
    pub seconds: f64,
    pub quick: bool,
    /// The folder with the last archive stays.
    pub keep: bool,
    /// Wait for a debugger when a case does not end.
    pub stay: bool,
    pub only: String,
    /// A single case.
    pub one: Option<u64>,
    pub from: u64,
    /// For packing and extracting; testing and reading use all there are ...
    pub threads: u32,
    /// ... so this is what keeps the load down: 0 = all, or the number to stay on.
    pub processors: u32,
    /// Seconds that a case may take ...
    pub patience: f64,
    /// ... and megabytes.
    pub memory: usize,
    pub folder: PathBuf,
}
pub static OPTIONS: OnceLock<Options> = OnceLock::new();
pub fn options() -> &'static Options {
    OPTIONS.get().unwrap()
}

// ---- what is going on

/// Also in a mapped file, which survives the process however it ends.
struct Story {
    text: String,
    file: *mut u8,
}
unsafe impl Send for Story {}
static STORY: Mutex<Story> = Mutex::new(Story { text: String::new(), file: null_mut() });
const MOST: usize = 1 << 16;

fn with_story<R>(f: impl FnOnce(&mut Story) -> R) -> R {
    f(&mut STORY.lock().unwrap_or_else(|e| e.into_inner()))
}
impl Story {
    fn add(&mut self, s: &str) {
        let from = self.text.len();
        let room = MOST - 1 - from.min(MOST - 1);
        self.text.extend(s.chars().take(room / 4));
        if !self.file.is_null() {
            unsafe {
                self.text.as_ptr().add(from).copy_to(self.file.add(from), self.text.len() - from);
                *self.file.add(self.text.len()) = 0;
            }
        }
    }
}
pub fn keep_story_in(path: &Path) {
    let file = system::lasting_memory(path, MOST);
    with_story(|s| s.file = file);
}
/// So that the file can be deleted.
pub fn let_go_of_story() {
    with_story(|s| {
        let file = std::mem::replace(&mut s.file, null_mut());
        if !file.is_null() {
            system::let_go(file, MOST);
        }
    });
}
/// A new case. `how`: to repeat it.
pub fn begin_story(how: &str) {
    with_story(|s| {
        s.text.clear();
        s.add(how);
    });
}
pub fn note(what: impl Display) {
    with_story(|s| s.add(&format!("; {what}")));
}
pub fn story() -> String {
    with_story(|s| s.text.clone())
}

// ---- what is wrong

static FAILURES: AtomicUsize = AtomicUsize::new(0);
static CHECKS: AtomicU64 = AtomicU64::new(0);

pub fn failures() -> usize {
    FAILURES.load(Relaxed)
}
pub fn checks() -> u64 {
    CHECKS.load(Relaxed)
}
pub fn fail(what: impl Display) {
    println!("  FAILED: {what}\n    {}", story());
    if FAILURES.fetch_add(1, Relaxed) + 1 >= 25 {
        exit(1);
    }
}
pub fn check(ok: bool, what: impl Display) -> bool {
    CHECKS.fetch_add(1, Relaxed);
    if !ok {
        fail(what);
    }
    ok
}
pub fn die(what: impl Display, code: i32) -> ! {
    say(what);
    exit(code);
}
/// With what was going on.
pub fn say(what: impl Display) {
    println!("  {what}\n    {}", story());
}
/// A panic in the engine is a mistake, though the engine makes an error of it. What it throws on purpose does not come
/// here.
pub fn watch_for_crashes() {
    std::panic::set_hook(Box::new(|p| {
        let trace = std::backtrace::Backtrace::capture();
        fail(format!("{p}\n{trace}"));
    }));
    system::watch_for_crashes();
}

/// How the cases ended, to see that they get somewhere.
static TALLY: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
pub fn count(what: impl Into<String>) {
    *TALLY.lock().unwrap().entry(what.into()).or_default() += 1;
}
pub fn print_tally() {
    for (what, n) in std::mem::take(&mut *TALLY.lock().unwrap()) {
        println!("  {what:<34} {n}");
    }
}

// ---- what a case takes

static BASE: AtomicUsize = AtomicUsize::new(0);
static RECORD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static MORE: AtomicUsize = AtomicUsize::new(0);
/// Milliseconds after `start()`, 0 while there is no case.
static SINCE: AtomicU64 = AtomicU64::new(0);
fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// From here on somebody looks after the case that is running: nobody else can report one that never ends.
pub fn begin_case() {
    let (now_used, record) = system::usage();
    BASE.store(now_used, Relaxed);
    RECORD.store(record, Relaxed);
    PEAK.store(0, Relaxed);
    SINCE.store(now(), Relaxed);
}
/// Megabytes, for the cases that follow.
pub fn allow_more_memory(megabytes: usize) {
    MORE.store(megabytes, Relaxed);
}
pub fn end_case() {
    SINCE.store(0, Relaxed);
    // the thread below may have missed a short peak, but the system does not
    let record = system::usage().1;
    if record > RECORD.load(Relaxed) {
        PEAK.fetch_max(record.saturating_sub(BASE.load(Relaxed)), Relaxed);
    }
    let megabytes = PEAK.load(Relaxed) >> 20;
    check(megabytes <= options().memory + MORE.load(Relaxed), format!("took {megabytes} MB of memory"));
    look_for_carelessness();
}
/// If there was no memory for one of these, the program would end.
pub fn look_for_carelessness() {
    static KNOWN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    for place in std::mem::take(&mut *heap::testing::CARELESS.lock().unwrap()) {
        if KNOWN.lock().unwrap().insert(place.clone()) {
            fail(format!("asks for much memory and is not prepared for a refusal: {place}"));
        }
    }
}
/// Megabytes that the last case took.
pub fn peak() -> usize {
    PEAK.load(Relaxed) >> 20
}
pub fn start_watching() {
    thread::spawn(|| {
        loop {
            thread::sleep(Duration::from_millis(5));
            let since = SINCE.load(Relaxed);
            if since == 0 {
                continue;
            }
            PEAK.fetch_max(system::usage().0.saturating_sub(BASE.load(Relaxed)), Relaxed);
            let o = options();
            if (now().saturating_sub(since) as f64) < o.patience * 1000.0 || SINCE.load(Relaxed) != since {
                continue;
            }
            println!("  FAILED: no end after {} seconds\n    {}", o.patience, story());
            if !o.stay {
                exit(3);
            }
            loop {
                thread::sleep(Duration::from_secs(1));
            }
        }
    });
}

/// Others work on this computer as well.
pub fn behave() {
    system::behave(options().processors);
}

// ---- cases

/// Whether a quick run has seen enough of something that began at `start`.
pub fn enough(start: Instant, seconds: f64) -> bool {
    options().quick && start.elapsed().as_secs_f64() > seconds
}
fn mix(a: u64, b: u64) -> u64 {
    (a ^ b.wrapping_add(0x9e37_79b9_7f4a_7c15)).wrapping_mul(0xd6e8_feb8_6659_fd93) ^ a >> 29
}
/// The random numbers of a case, which do not depend on those before it.
pub fn numbers_of(stage: &str, case: u64) -> Rng {
    let salt = stage.bytes().fold(7, |n: u64, c| n * 31 + u64::from(c));
    Rng::from(mix(mix(options().seed, salt), case))
}
pub fn how_to_repeat(stage: &str, case: u64) -> String {
    let guard = if guard::is_on() { "--guard " } else { "" };
    format!("fuzz {guard}--seed {} --only {stage} --case {case}", options().seed)
}
/// Calls one(random numbers) until the time is up, or only for the case that was asked for.
pub fn run_cases(stage: &str, seconds: f64, mut one: impl FnMut(&mut Rng)) {
    let o = options();
    let (start, mut n) = (Instant::now(), 0);
    for i in o.one.unwrap_or(o.from).. {
        begin_story(&how_to_repeat(stage, i));
        one(&mut numbers_of(stage, i));
        n += 1;
        if o.one.is_some() || start.elapsed().as_secs_f64() >= seconds {
            break;
        }
    }
    println!("{stage:<9} {n} cases, {:.1} s", start.elapsed().as_secs_f64());
}

/// Notes how something went. Too little memory or a failing disk mean that something was not checked.
pub fn judge<T>(what: &str, r: &Result<T>) {
    let ending = match r {
        Ok(_) => "succeeds",
        Err(e) if e.code == Errc::Cancelled => "is cancelled",
        Err(_) => "fails",
    };
    count(format!("{what} {ending}"));
    match r {
        Ok(_) => note("ok"),
        Err(e) => {
            note(e);
            check(matches!(e.code, Errc::Corrupt | Errc::Cancelled), format!("{what} fails with {}", full(e)));
        }
    }
}
pub fn full(e: &impl Debug) -> String {
    format!("{e:?}")
}

// ---- files

/// The names of what is directly in a folder.
pub fn names_in(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    all.map(|e| e.file_name().to_string_lossy().into_owned()).collect()
}
pub fn save_file(path: &Path, data: &[u8]) {
    // the same archives on every day
    let time = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_400_000_000);
    let r = fs::write(path, data).and_then(|()| fs::File::options().write(true).open(path)?.set_modified(time));
    if let Err(e) = r {
        die(format!("cannot write {}: {e}", path.display()), 1);
    }
}
