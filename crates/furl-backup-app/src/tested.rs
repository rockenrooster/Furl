//! Tests one backup: every file of every version, or only whether the archive is still what was written. In a process of its own, as a backup is made (`job`): the service says what to do in one line, hears about everything that was read, so that it can go on there another time, and stops it
//! the same way.
//!
//! What is read comes from the drive and not from the memory of this PC (`past_the_cache`): right after a backup Windows still has much of it there, and that would say nothing about the drive. What the drive itself keeps in its own memory, or another PC with a shared folder, nobody can know here.
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use furl_engine::{
    Errc, Error, KnownGroups, Progress, ProgressFn, Rank, Result, Skipped, StopToken, open, recheck, set_priority,
};
use serde_json::{Value, json};

use crate::job::{self, Process};
use crate::model::{Flaw, HowFar};
use crate::said::{flaw, flaw_to_json, how_far, how_far_to_json};
use crate::tester::{How, Outcome};

pub const TEST: &str = "--test";
/// So many damaged files are named at most. How many there are is always said.
const MOST_NAMED: usize = 1000;
/// Between two lines about how far it is.
const PACE: Duration = Duration::from_millis(500);

/// What to do.
#[derive(Clone, PartialEq, Debug)]
pub struct Order {
    pub archive: PathBuf,
    pub how: How,
    /// What was read already, for `How::Reading`.
    pub known: KnownGroups,
}
impl Order {
    fn write(&self) -> String {
        let known: Vec<_> = self.known.iter().collect();
        json!({ "archive": self.archive.to_string_lossy(), "everyFile": self.how == How::EveryFile, "known": known })
            .to_string()
    }
    fn read(line: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(line).ok()?;
        let known = |x: &Value| Some((x.get(0)?.as_u64()?, x.get(1)?.as_bool()?));
        Some(Self {
            archive: v["archive"].as_str()?.into(),
            how: if v["everyFile"].as_bool()? { How::EveryFile } else { How::Reading },
            known: v["known"].as_array()?.iter().map(known).collect::<Option<_>>()?,
        })
    }
}

/// Lets the archive be read past the memory of Windows, under another name, as this process may have it open in other ways as well.
fn from_the_drive<T>(archive: &Path, act: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    struct Mounted(PathBuf);
    impl Drop for Mounted {
        fn drop(&mut self) {
            furl_engine::unmount(&self.0);
        }
    }
    #[cfg(windows)]
    let there = match furl_engine::past_the_cache(archive) {
        Ok(there) => {
            let path = archive.join("as the drive has it.furl");
            furl_engine::mount(&path, there);
            Some(Mounted(path))
        }
        // it can't be opened at all, and whoever tries hears why; or this drive can't do that
        Err(_) => None,
    };
    #[cfg(not(windows))]
    let there = None::<Mounted>;
    act(there.as_ref().map_or(archive, |x| &x.0)).map_err(|e| match &there {
        Some(there) if e.path == there.0 => Error { path: archive.into(), ..e },
        _ => e,
    })
}
fn flaw_of(why: String, damaged: Vec<Skipped>) -> Option<Flaw> {
    let (count, files) = (damaged.len() as u32, damaged.iter().take(MOST_NAMED));
    let files = files.map(|x| (x.path.to_string_lossy().into_owned(), x.reason.to_string())).collect();
    (count != 0 || !why.is_empty()).then_some(Flaw { why, files, count })
}
/// Unpacks every file of every version, and compares it with its checksum. With one thread, as there is no hurry.
pub fn every_file(archive: &Path, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Option<Flaw>> {
    from_the_drive(archive, |there| {
        let there = open(there, "", stop)?;
        let flaw = there.info().flaw.clone();
        Ok(flaw_of(flaw, there.test_with_threads(1, progress, stop)?.skipped))
    })
}

// ---- in the process of the test

/// Does what the first line says. `input`, `output`: the pipes to the service.
pub fn work(input: impl BufRead + Send + 'static, output: impl Write + Send) {
    let output = Mutex::new((output, None::<Instant>));
    let say = |line: Value| {
        let output = &mut output.lock().unwrap_or_else(PoisonError::into_inner).0;
        // if nobody hears it, the end of the other pipe says so as well
        _ = writeln!(output, "{line}").and_then(|()| output.flush());
    };
    let begin = |line: &str| {
        let order = Order::read(line);
        if order.is_some() {
            set_priority(Rank::Lowest, Rank::Lowest);
        }
        order
    };
    let Some((order, stop)) = job::listen(input, begin) else { return say(json!({ "later": "an unknown order" })) };
    #[cfg(windows)]
    crate::shares::enter(&order.archive);
    let is_time = || {
        let last = &mut output.lock().unwrap_or_else(PoisonError::into_inner).1;
        let is_time = last.is_none_or(|last| last.elapsed() >= PACE);
        if is_time {
            *last = Some(Instant::now());
        }
        is_time
    };
    let tell = |p: &Progress| {
        // it has let go of the output by then
        if !is_time() {
            return;
        }
        let far = HowFar { done: p.bytes_done, total: p.bytes_total, seconds: p.seconds as u32, ..HowFar::default() };
        say(how_far_to_json(&far));
    };
    let done = match order.how {
        How::EveryFile => every_file(&order.archive, Some(&tell), &stop),
        How::Reading => from_the_drive(&order.archive, |there| {
            let mut read = |number, is_good| say(json!({ "read": number, "good": is_good }));
            let r = recheck(there, &order.known, &mut read, Some(&tell), &stop)?;
            Ok(flaw_of(r.flaw, r.damaged))
        }),
    };
    say(match done {
        Ok(found) => json!({ "tested": found.as_ref().map(flaw_to_json) }),
        Err(Error { code: Errc::Cancelled, .. }) => json!({ "stopped": true }),
        // not even its beginning can be read
        Err(e) if e.code == Errc::Corrupt => {
            json!({ "tested": flaw_to_json(&Flaw { why: e.to_string(), files: Vec::new(), count: 0 }) })
        }
        Err(e) => json!({ "later": e.to_string() }),
    });
}

// ---- in the service

#[derive(Default)]
struct Heard {
    far: HowFar,
    /// What was read since somebody asked the last time.
    read: Vec<(u64, bool)>,
    end: Option<(Outcome, String)>,
}
/// A test that is going on. Whoever drops it stops it, and waits until it has ended.
pub struct Test {
    process: Process,
    heard: std::sync::Arc<Mutex<Heard>>,
    /// Since when somebody has wanted it to end.
    stopped: Option<Instant>,
}
impl Test {
    /// `program`: this one.
    pub fn start(program: &Path, order: &Order) -> std::io::Result<Self> {
        let heard = std::sync::Arc::<Mutex<Heard>>::default();
        let its = heard.clone();
        let process = Process::start(program, TEST, &order.write(), move |line| hear(&its, line))?;
        Ok(Self { process, heard, stopped: None })
    }
    fn heard(&self) -> std::sync::MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn progress(&self) -> HowFar {
        self.heard().far
    }
    /// What was read since the last time, by the numbers of the engine, and whether it was good.
    pub fn read(&self) -> Vec<(u64, bool)> {
        std::mem::take(&mut self.heard().read)
    }
    /// It ends within a moment. One that doesn't is ended, as a backup waits for it, and that must not depend on a drive that doesn't answer.
    pub fn stop(&mut self) {
        const PATIENCE: Duration = Duration::from_secs(60);
        match self.stopped {
            None => {
                self.stopped = Some(Instant::now());
                self.process.stop();
            }
            Some(since) if since.elapsed() > PATIENCE => self.process.kill(),
            Some(_) => {}
        }
    }
    /// Until it has ended, but not for long: the PC is shutting down.
    pub fn wait(&mut self) {
        let until = Instant::now() + Duration::from_secs(5);
        while self.process.end().is_none() {
            if Instant::now() >= until {
                self.process.kill();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// None as long as it is going on. With what there is to say about it in the log.
    pub fn end(&mut self) -> Option<(Outcome, String)> {
        let status = self.process.end()?;
        let was_stopped = self.stopped.is_some();
        let without_a_word = || match was_stopped {
            true => (Outcome::Stopped, String::new()),
            false => (Outcome::Crashed, format!("it has ended without a word, {status}")),
        };
        Some(self.heard().end.take().unwrap_or_else(without_a_word))
    }
}
fn hear(heard: &Mutex<Heard>, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(far) = how_far(&v) {
        heard.far = far;
    } else if let (Some(number), Some(is_good)) = (v["read"].as_u64(), v["good"].as_bool()) {
        heard.read.push((number, is_good));
    } else if let Some(why) = v["later"].as_str() {
        heard.end = Some((Outcome::Later, why.into()));
    } else if v["stopped"] == true {
        heard.end = Some((Outcome::Stopped, String::new()));
    } else if let Some(found) = v.get("tested") {
        // what nobody understands is not "nothing was found"
        if found.is_null() {
            heard.end = Some((Outcome::Done(None), String::new()));
        } else if let Some(found) = flaw(found) {
            heard.end = Some((Outcome::Done(Some(found)), String::new()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_arrives() {
        for how in [How::EveryFile, How::Reading] {
            let known = [(u64::MAX, true), (0, false)].into();
            let order = Order { archive: "x/ä \"b\".furl".into(), how, known };
            let line = order.write();
            assert!(!line.contains('\n') && Order::read(&line) == Some(order), "{line}");
        }
        let heard = Mutex::new(Heard::default());
        for line in
            ["", "x", "{}", "[1]", "{\"tested\":{}}", "{\"tested\":true}", "{\"read\":1}", "{\"stopped\":false}"]
        {
            hear(&heard, line);
        }
        assert!(heard.lock().unwrap().end.is_none() && heard.lock().unwrap().read.is_empty());
        let found = Flaw { why: "w".into(), files: vec![("a".into(), "b".into())], count: 7 };
        for (line, outcome) in [
            (json!({ "tested": null }), Outcome::Done(None)),
            (json!({ "tested": flaw_to_json(&found) }), Outcome::Done(Some(found))),
            (json!({ "later": "no" }), Outcome::Later),
            (json!({ "stopped": true }), Outcome::Stopped),
        ] {
            hear(&heard, &line.to_string());
            assert_eq!(heard.lock().unwrap().end.take().unwrap().0, outcome);
        }
    }
}
