//! What the services write down as they go along: a line for each thing that happens, in a text file. It's for whoever wants to know later why something went wrong at night. Nothing waits for it, and nothing fails because of it.
//!
//! It lies where only administrators get in. The names of backups, PCs and folders are in it, and those of files if an error is about one. A password, a code or a key never is.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use furl_engine::archive::io::now;
use furl_engine::local_date;

/// If there is more in it, a new one begins. The old one stays until the next one is full as well.
const MOST: u64 = 1 << 20;
/// See `note_rarely`.
const RARELY: Duration = Duration::from_secs(60);

static LOG: Mutex<Option<Log>> = Mutex::new(None);
fn lock() -> MutexGuard<'static, Option<Log>> {
    LOG.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From now on, this process writes down what it does, in this folder. Until somebody calls this nothing is written anywhere, as in nearly all tests.
pub fn begin(folder: &Path, name: &str) {
    *lock() = Some(Log::new(folder.join(name)));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // not if it broke in the middle of writing a line
        if let Ok(log) = LOG.try_lock()
            && let Some(log) = &*log
        {
            log.write(&format!("a mistake in the program, {info}"));
        }
        before(info);
    }));
}
pub fn note(text: &str) {
    if let Some(log) = &*lock() {
        log.write(text);
    }
}
/// For what is looked at again and again: it's only worth a line if it isn't the same as the last time. `about`: what it is about.
pub fn note_change(about: &str, text: &str) {
    if let Some(log) = &mut *lock() {
        log.change(about, text);
    }
}
/// For what somebody without rights can make happen as often as he likes: a line a minute, or he could push everything else out of the log. `about`: one of a few words, and never anything that he can choose.
pub fn note_rarely(about: &str, text: &str) {
    if let Some(log) = &mut *lock() {
        log.write_rarely(about, text);
    }
}

struct Log {
    path: PathBuf,
    /// What was said last, see `note_change`.
    last: BTreeMap<String, String>,
    /// When something was said, see `note_rarely`.
    when: BTreeMap<String, Instant>,
}
impl Log {
    fn new(path: PathBuf) -> Self {
        Self { path, last: BTreeMap::new(), when: BTreeMap::new() }
    }
    fn write(&self, text: &str) {
        let time = now();
        let [year, month, day, hour, minute] = local_date(time).unwrap_or_default();
        let second = time / 10_000_000 % 60;
        // some messages have several lines
        let text = text.split(char::is_control).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        let line = format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}  {text}\r\n");
        if fs::metadata(&self.path).is_ok_and(|x| x.len() > MOST) {
            _ = fs::rename(&self.path, older(&self.path));
        }
        let file = File::options().create(true).append(true).open(&self.path);
        _ = file.and_then(|mut file| file.write_all(line.as_bytes()));
    }
    fn write_rarely(&mut self, about: &str, text: &str) {
        if self.when.get(about).is_none_or(|last| last.elapsed() >= RARELY) {
            self.write(text);
            self.when.insert(about.into(), Instant::now());
        }
    }
    fn change(&mut self, about: &str, text: &str) {
        if self.last.get(about).is_none_or(|last| last != text) {
            self.write(text);
            self.last.insert(about.into(), text.into());
        }
    }
}
/// "Furl Backup log (older).txt"
fn older(path: &Path) -> PathBuf {
    path.with_file_name(format!("{} (older).txt", path.file_stem().unwrap_or_default().to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written() {
        let room = std::env::temp_dir().join(format!("furl-backup-log-{}", std::process::id()));
        fs::create_dir_all(&room).unwrap();
        let mut log = Log::new(room.join("A log.txt"));
        log.write("first");
        log.write("several\r\nlines\u{1b}[31m");
        for state in ["on", "on", "off", "on"] {
            log.change("power", state);
        }
        log.change("other", "on");
        let text = fs::read_to_string(&log.path).unwrap();
        let (dates, said): (Vec<_>, Vec<_>) = text.lines().map(|x| x.split_at(21)).unzip();
        assert_eq!(said, ["first", "several lines [31m", "on", "off", "on", "on"]);
        // "2027-01-01 13:04:22  "
        let is_date = |x: &&str| x.len() == 21 && x.starts_with("20") && x.ends_with("  ") && &x[10..11] == " ";
        assert!(dates.iter().all(is_date), "{dates:?}");

        // however often somebody does something, and whatever comes of it
        for i in 0..100 {
            log.write_rarely("back up", if i % 2 == 0 { "asked" } else { "asked, and can't" });
        }
        log.write_rarely("stop", "asked to stop");
        let text = fs::read_to_string(&log.path).unwrap();
        let said: Vec<&str> = text.lines().skip(6).map(|x| x.split_at(21).1).collect();
        assert_eq!(said, ["asked", "asked to stop"]);

        // it doesn't grow for ever, and what was last is still there
        fs::write(&log.path, vec![b'x'; MOST as usize + 1]).unwrap();
        log.write("a new one");
        assert!(fs::read_to_string(&log.path).unwrap().ends_with("  a new one\r\n"));
        assert_eq!(fs::metadata(room.join("A log (older).txt")).unwrap().len(), MOST + 1);
        fs::write(&log.path, vec![b'y'; MOST as usize + 1]).unwrap();
        log.write("and another one");
        assert!(fs::read(room.join("A log (older).txt")).unwrap()[0] == b'y');
        assert_eq!(fs::read_dir(&room).unwrap().count(), 2);

        // the drive is gone, and nobody hears of that
        fs::remove_dir_all(&room).unwrap();
        log.write("nobody reads this");
        log.change("power", "nor this");
    }
}
