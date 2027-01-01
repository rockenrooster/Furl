//! Keeps the program up to date. The service looks for a new Furl once a day, with Furl's own updater: that only believes what has the signature of Furl, whoever has told it to look. Nothing is installed unless people want that, now or always.
//!
//! A PC and its server tell each other which Furl they have. If this one is the older one, it looks at once.
use furl_app::update::{Stage, Updates};
use furl_engine::VERSION_NUMBER;

use crate::model::Update;
use crate::when::{DAY, HOUR};

/// What there is to know for `Renewal::step`.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    pub time: u64,
    /// The newest Furl that a server or another PC has, like `VERSION_NUMBER`, or 0. Anybody can say anything here, so it is only a reason to look.
    pub newest: u32,
    /// People have said that all updates are to be installed ...
    pub always: bool,
    /// ... or this one.
    pub now: bool,
    /// Nothing is going on that the installer would break off.
    pub is_idle: bool,
    /// Or only what others can keep going on for ever, if they want: another PC that has a backup open, or a window of somebody without rights. After a day that has to give way, or somebody who has taken over a PC could see to it that its
    /// server never gets rid of a hole.
    pub is_nearly_idle: bool,
}
pub struct Renewal {
    updates: Box<dyn Updates>,
    looked: Option<u64>,
    /// Since when there is one that only waits for a good moment.
    waits: Option<u64>,
    /// When the installer was started.
    tried: Option<u64>,
}
impl Renewal {
    pub fn new(updates: Box<dyn Updates>) -> Self {
        Self { updates, looked: None, waits: None, tried: None }
    }
    /// Goes on with what there is to do, without waiting for anything. As soon as the installer runs it stops this process.
    pub fn step(&mut self, seen: Seen) {
        // a copy that somebody has only unpacked is not ours to replace
        if !self.updates.installed() {
            return;
        }
        let wait = if seen.newest > VERSION_NUMBER { HOUR } else { DAY };
        // also if the clock was wrong then
        let is_over = |last: Option<u64>, wait: u64| {
            last.is_none_or(|last| seen.time.saturating_sub(last) >= wait || last > seen.time.saturating_add(DAY))
        };
        let (is_due, stage) = (is_over(self.looked, wait), self.updates.status().stage);
        self.waits = self.waits.filter(|_| stage == Stage::Ready).or((stage == Stage::Ready).then_some(seen.time));
        let is_wanted = seen.now || seen.always && is_over(self.tried, DAY);
        match stage {
            Stage::Unknown | Stage::Current | Stage::Failed if is_due => {
                self.looked = Some(seen.time);
                self.updates.check();
            }
            // there may be a newer one by now
            Stage::Available if is_due && !seen.now => {
                self.looked = Some(seen.time);
                self.updates.check();
            }
            Stage::Available if seen.always || seen.now => self.updates.download(),
            // If the installer gives up it is there again a moment later. Each time it has stopped backups, so it doesn't get another try every minute.
            Stage::Ready if is_wanted && (seen.is_idle || seen.is_nearly_idle && is_over(self.waits, DAY)) => {
                self.tried = Some(seen.time);
                _ = self.updates.install();
            }
            _ => {}
        }
    }
    /// For the window. None as long as there is nothing newer, or nobody knows.
    pub fn update(&self) -> Option<Update> {
        let status = self.updates.status();
        let is_coming = matches!(status.stage, Stage::Downloading | Stage::Ready | Stage::Installing);
        let is_known = is_coming || status.stage == Stage::Available || status.stage == Stage::Failed;
        // one that could not even look has no version, and that is nothing that people have to hear of
        let version = Some(status.latest.to_string()).filter(|_| is_known && status.latest != Default::default())?;
        let why = Some(status.message).filter(|x| !x.is_empty());
        Some(Update { version, is_coming, why })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use furl_app::update::{UpdateStatus, Version};

    use super::*;

    /// Does at once what it is asked to, and remembers that.
    #[derive(Default)]
    struct Pretended {
        stage: Cell<Stage>,
        newer: Cell<bool>,
        is_portable: Cell<bool>,
        fails: Cell<bool>,
        asked: RefCell<String>,
    }
    struct Shared(Rc<Pretended>);
    impl Updates for Shared {
        fn status(&self) -> UpdateStatus {
            let latest = if self.0.newer.get() { Version::parse("99.1").unwrap() } else { Version::current() };
            UpdateStatus { stage: self.0.stage.get(), latest, ..Default::default() }
        }
        fn check(&self) {
            self.0.asked.borrow_mut().push('?');
            self.0.stage.set(if self.0.newer.get() { Stage::Available } else { Stage::Current });
        }
        fn download(&self) {
            self.0.asked.borrow_mut().push('d');
            self.0.stage.set(Stage::Ready);
        }
        fn cancel(&self) {}
        fn install(&self) -> bool {
            self.0.asked.borrow_mut().push('i');
            self.0.stage.set(if self.0.fails.get() { Stage::Ready } else { Stage::Installing });
            true
        }
        fn installed(&self) -> bool {
            !self.0.is_portable.get()
        }
        fn page(&self) -> String {
            String::new()
        }
    }
    const QUIET: Seen =
        Seen { time: 1000 * DAY, newest: 0, always: false, now: false, is_idle: true, is_nearly_idle: true };
    fn some() -> (Rc<Pretended>, Renewal) {
        let there = Rc::new(Pretended::default());
        (there.clone(), Renewal::new(Box::new(Shared(there))))
    }
    /// Every minute for so long. Returns what was done.
    fn run(there: &Pretended, renewal: &mut Renewal, from: u64, minutes: u64, seen: Seen) -> String {
        there.asked.borrow_mut().clear();
        (0..minutes).for_each(|i| renewal.step(Seen { time: QUIET.time + from + i * (HOUR / 60), ..seen }));
        there.asked.borrow().clone()
    }

    #[test]
    fn looks_once_a_day() {
        let (there, mut renewal) = some();
        assert_eq!(run(&there, &mut renewal, 0, 3 * 24 * 60, QUIET), "???");
        assert!(renewal.update().is_none());
        // somebody has a newer one that this PC cannot find
        let seen = Seen { newest: u32::MAX, ..QUIET };
        assert_eq!(run(&there, &mut renewal, 3 * DAY, 180, seen), "???");
        // the clock goes back a year
        let back = Seen { time: 0, ..QUIET };
        there.asked.borrow_mut().clear();
        renewal.step(Seen { time: QUIET.time - 365 * DAY, ..back });
        assert_eq!(*there.asked.borrow(), "?");
    }
    #[test]
    fn nothing_comes_that_nobody_wants() {
        let (there, mut renewal) = some();
        there.newer.set(true);
        assert_eq!(run(&there, &mut renewal, 0, 24 * 60, QUIET), "?");
        let update = renewal.update().unwrap();
        assert!(update.version == "99.1.0" && !update.is_coming);
        // now, but not in the middle of a backup
        let now = Seen { now: true, is_idle: false, is_nearly_idle: false, ..QUIET };
        assert_eq!(run(&there, &mut renewal, DAY, 300, now), "d");
        assert!(renewal.update().unwrap().is_coming);
        assert_eq!(run(&there, &mut renewal, DAY, 300, Seen { is_idle: true, ..now }), "i");
    }
    /// The installer gives up each time, perhaps because of a virus scanner. It stops all backups before it gets that far.
    #[test]
    fn an_installer_that_fails() {
        let (there, mut renewal) = some();
        there.newer.set(true);
        there.fails.set(true);
        let always = Seen { always: true, ..QUIET };
        assert_eq!(run(&there, &mut renewal, 0, 24 * 60, always), "?di");
        assert_eq!(run(&there, &mut renewal, DAY, 24 * 60, always), "i");
        // nobody wants it any more
        assert_eq!(run(&there, &mut renewal, 2 * DAY, 24 * 60, QUIET), "");
    }
    /// Somebody has taken over a PC and keeps its backup open, so that the server never gets rid of a hole.
    #[test]
    fn somebody_who_is_always_there() {
        let (there, mut renewal) = some();
        there.newer.set(true);
        let busy = Seen { always: true, is_idle: false, ..QUIET };
        assert_eq!(run(&there, &mut renewal, 0, 24 * 60, busy), "?d");
        assert_eq!(run(&there, &mut renewal, DAY, 60, busy), "i");
        // but nothing breaks off a backup of this PC
        let (there, mut renewal) = some();
        there.newer.set(true);
        assert_eq!(run(&there, &mut renewal, 0, 3 * 24 * 60, Seen { is_nearly_idle: false, ..busy }), "?d");
    }
    #[test]
    fn always() {
        let (there, mut renewal) = some();
        there.newer.set(true);
        assert_eq!(run(&there, &mut renewal, 0, 24 * 60, Seen { always: true, ..QUIET }), "?di");
        // but never in the place of a copy that somebody has only unpacked
        let (there, mut renewal) = some();
        there.newer.set(true);
        there.is_portable.set(true);
        assert_eq!(run(&there, &mut renewal, 0, 24 * 60, Seen { always: true, newest: u32::MAX, ..QUIET }), "");
    }
}
