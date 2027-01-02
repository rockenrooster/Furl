//! What the service does all the time: starts backups when they are due, waits for them, and remembers how they went. Whoever calls `tick` every few seconds says what time it is.
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use furl_engine::Keep;

use crate::changes::{self, Evidence, Header, Since, Starts, Why};
use crate::history::{self, Ended, Run};
use crate::job::{End, Job, Order, Report};
use crate::keeper::{Keeper, Now};
#[cfg(windows)]
use crate::locked;
use crate::log;
use crate::model::HowFar;
use crate::network::Way;
use crate::profile::{Profile, Target, What, at_the_same_place};
use crate::readers::{Readers, Reading};
use crate::run::{Changes, REASONS, STEPS, archive_in};
use crate::store::{Store, Trouble as StoreTrouble};
use crate::tested::{self, Test};
use crate::tester::{How, Next, Outcome, Tested, Tester};
use crate::when::{Calendar, MINUTE, Past, Trouble};

/// What people hear if that happens. It is no reason to do anything, as the newest backup has everything.
pub const MISSED: &str =
    "Changes on this PC were missed in earlier backups. This backup has read everything, so it's complete.";
/// What people see at a backup of a whole PC if Windows' journal didn't go back far enough, see `Report::wants_restart`.
pub const RESTART: &str = "Restart this PC once, and later backups will be much quicker. Choose Restart, not Shut down. The first backup after that still reads everything.";
/// For somebody who wants to continue a backup. Another name doesn't help then, as the archive is called what it's called.
const USES_IT: &str = "Another backup on this PC uses the same archive. Remove that one from your list of backups first, then continue this one. The archive stays.";
/// Behind what a backup has found, if its archive is tested here.
const TESTED_SOON: &str = "Furl Backup tests it by itself soon, and then shows which files are damaged.";
/// How the last backup of a profile ended, in words for people.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Last {
    Good(Box<Report>),
    Failed(String),
}
/// What people see of a backup.
pub struct State<'a> {
    pub profile: &'a Profile,
    pub past: Option<&'a Past>,
    pub last: Option<&'a Last>,
    /// Bytes that are done and all of them, if it is going on.
    pub progress: Option<HowFar>,
    /// It waits for another one.
    pub is_waiting: bool,
    /// See `RESTART`.
    pub wants_restart: bool,
    /// What people have heard about it.
    pub trouble: Option<Trouble>,
    /// None if it's on a server, or if there is no backup yet.
    pub tested: Option<&'a Tested>,
    /// Somebody tests it just now.
    pub testing: Option<(How, HowFar)>,
}
/// Something that people have to hear about a backup.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum News {
    Trouble(Trouble),
    /// A test has found damage.
    Damaged,
    /// Earlier backups have missed something that had changed, and the newest one has found that.
    Missed,
}
/// Whether everything that changes on the drives of this PC leaves its traces. Without this nobody vouches for that, as in tests.
pub struct Traces {
    pub starts: Starts,
    /// The newest entry in the system log.
    pub newest: fn() -> Option<changes::Event>,
    pub since: fn(&changes::Event) -> Since,
    /// See `events::is_over`.
    pub is_over: fn(&changes::Event) -> bool,
    /// For the next start of Windows.
    pub noted: fn() -> Option<changes::Noted>,
}
/// Why a change was not made.
#[derive(Debug)]
pub enum Refusal {
    /// In words for people.
    No(&'static str),
    /// The same about a folder.
    Folder(io::Error),
    Store(StoreTrouble),
}
impl From<StoreTrouble> for Refusal {
    fn from(e: StoreTrouble) -> Self {
        Self::Store(e)
    }
}

const CRASHED: &str = "The backup ended unexpectedly.";
pub struct Service {
    store: Store,
    /// This program, which makes each backup in a process of its own.
    program: PathBuf,
    /// What this PC is called.
    pc: String,
    /// Never in tests: they stay away from real drives.
    shadow_copies: bool,
    profiles: Vec<Profile>,
    keeper: Keeper,
    /// To the servers that this PC is connected to, by their fingerprints.
    ways: BTreeMap<String, Way>,
    job: Option<(u32, Job)>,
    tester: Tester,
    test: Option<Test>,
    traces: Option<Traces>,
    /// When that was written down the last time.
    tests_saved: u64,
    /// Who reads the backups of this PC on a server just now.
    readers: Arc<Readers>,
    /// Where the one goes that is going on, as `Target::place` has it. Somebody can choose another place meanwhile.
    goes_to: String,
    /// When it began.
    begun: u64,
    last: BTreeMap<u32, Last>,
    /// At the last `tick`.
    time: u64,
    /// Those that somebody waits for who may decide about them, and whether the one that is going on is one of these.
    is_manual: bool,
}
impl Service {
    /// An error if the profiles can't be read: then nothing is backed up, and nobody writes over them.
    pub fn new(store: Store, program: &Path, pc: &str, shadow_copies: bool, time: u64) -> Result<Self, StoreTrouble> {
        let (profiles, ways) = (store.load_profiles()?, store.load_ways()?);
        let keeper = store.load_past(&profiles, time)?;
        let (program, pc, last, tester) = (program.into(), pc.into(), store.load_last(), store.load_tests());
        let mut service = Self {
            store,
            program,
            pc,
            shadow_copies,
            profiles,
            keeper,
            ways,
            job: None,
            tester,
            test: None,
            traces: None,
            tests_saved: 0,
            readers: Arc::default(),
            goes_to: String::new(),
            begun: 0,
            last,
            time,
            is_manual: false,
        };
        service.tester.follow(&service.to_test());
        Ok(service)
    }

    /// The real ones of this PC.
    pub fn with(mut self, traces: Traces) -> Self {
        self.traces = Some(traces);
        self
    }
    /// How much of the drives the next backup has to read.
    fn changes_for(&self, profile: &Profile, time: u64) -> Changes {
        let file = changes::file_of(self.store.folder(), profile.id);
        let known = changes::load(&file).map(|x| x.0);
        let (place, traces) = (profile.target.place(), self.traces.as_ref());
        let since = || Some((traces?.since)(known.as_ref()?.event.as_ref()?));
        let epoch = traces.and_then(|x| x.starts.epoch());
        let decided = changes::decide(&Evidence {
            is_wanted: profile.only_changed,
            place: &place,
            known: known.as_ref(),
            epoch,
            since: since().unwrap_or(Since::Unknown),
            time,
        });
        let decided = decided.and(if changes::IS_TRUSTED { Ok(()) } else { Err(Why::NotTrusted) });
        let is_distrusted = known.as_ref().is_some_and(|x| x.is_distrusted);
        let next = || {
            let (epoch, event) = (epoch?.to_string(), Some((traces?.newest)()?));
            // it was read as a whole then, or is now
            let full = if decided.is_ok() { known.as_ref()?.full } else { time };
            let trusts_fast_startup = known.as_ref().is_some_and(|x| x.trusts_fast_startup);
            let is_checked = known.as_ref().is_some_and(|x| x.is_checked);
            Some(Header { place, epoch, event, full, trusts_fast_startup, is_checked, is_distrusted })
        };
        let next = match is_distrusted {
            true => Some(Header { is_distrusted, ..Header::default() }),
            false => next().filter(|_| profile.only_changed),
        };
        let (is_check, is_fast_startup) =
            (matches!(decided, Err(Why::Check | Why::FastStartup | Why::NotTrusted)), decided == Err(Why::FastStartup));
        let earlier = traces.map_or(Vec::new(), |x| x.starts.earlier(x.is_over));
        Changes { file, is_check, is_fast_startup, read_all: decided.err().map(|x| x.text().into()), next, earlier }
    }
    /// Returns what people should hear now. An error if the history can't be written. Then no backup begins, as nobody would know of it after the next start of the PC.
    pub fn tick(&mut self, now: Now, calendar: Calendar) -> io::Result<Vec<(u32, News)>> {
        self.time = now.time;
        if let Some((id, end)) = self.job.as_mut().and_then(|(id, job)| Some((*id, job.end()?))) {
            let far = self.job.take().map(|x| x.1.progress()).unwrap_or_default();
            self.ended(id, end, far, now.time);
            self.store.save_past(&self.keeper)?;
        }
        let is_about_to = self.keeper.choose(&self.profiles, now, calendar).is_some();
        self.look_after_tests(now, self.job.is_none() && !is_about_to);
        // deleting old versions needs the archive alone
        if self.test.is_none()
            && let Some(id) = self.keeper.next(&self.profiles, now, calendar)
        {
            self.goes_to = self.profiles.iter().find(|x| x.id == id).map_or(String::new(), |x| x.target.place());
            self.begun = now.time;
            // it counts as running from here on, so a PC that goes off now tries it again
            let begun = self.store.save_past(&self.keeper).map(|()| self.begin(id));
            if !matches!(begun, Ok(Ok(()))) {
                let why = begun.and_then(|x| x).unwrap_err();
                self.ended(id, End::Failed(why.to_string()), HowFar::default(), now.time);
                self.store.save_past(&self.keeper)?;
            }
        }
        let news = self.keeper.news(&self.profiles, now, calendar);
        if !news.is_empty() {
            // if that can't be written people hear it once more after the next start, and that's better than not at all
            _ = self.store.save_past(&self.keeper);
        }
        let damaged = self.tester.news(now.is_anybody_there);
        if !damaged.is_empty() {
            self.save_tests();
        }
        let news = news.into_iter().map(|(id, x)| (id, News::Trouble(x)));
        let mut news: Vec<_> = news.chain(damaged.into_iter().map(|id| (id, News::Damaged))).collect();
        let mut is_changed = false;
        for (id, last) in self.last.iter_mut().filter(|_| now.is_anybody_there) {
            if let Last::Good(x) = last
                && x.missed != 0
                && changes::IS_TRUSTED
                && !x.is_told
            {
                x.is_told = true;
                news.push((*id, News::Missed));
                is_changed = true;
            }
        }
        // what is in a folder is tested, and the tests tell people of that
        let on_servers = self.profiles.iter().filter(|x| matches!(x.target, Target::Server { .. }));
        for x in on_servers.filter(|_| now.is_anybody_there) {
            if let Some(Last::Good(report)) = self.last.get_mut(&x.id)
                && report.damage.is_some()
                && !report.is_damage_told
                && self.keeper.past(x.id).is_some_and(|past| past.had_one_at(&x.target.place()))
            {
                report.is_damage_told = true;
                news.push((x.id, News::Damaged));
                is_changed = true;
            }
        }
        if is_changed {
            _ = self.store.save_last(&self.last);
        }
        Ok(news)
    }
    /// What is written down about tests can be made anew, so nobody hears of it if that doesn't work.
    fn save_tests(&mut self) {
        self.tests_saved = self.time;
        _ = self.store.save_tests(&self.tester);
    }
    /// The backups that can be tested here: a good one is there, and not on a server, which does that itself.
    fn to_test(&self) -> Vec<(u32, String)> {
        let place = |x: &Profile| {
            let (Target::Folder(_), place) = (&x.target, x.target.place()) else { return None };
            self.keeper.past(x.id)?.good.filter(|_| self.keeper.past(x.id).is_some_and(|x| x.had_one_at(&place)))?;
            Some((x.id, place))
        };
        self.profiles.iter().filter_map(place).collect()
    }
    /// `is_free`: no backup is going on or about to begin.
    fn look_after_tests(&mut self, now: Now, is_free: bool) {
        /// What was read since then is read again if the power fails.
        const SAVE: u64 = 5 * MINUTE;
        self.tester.follow(&self.to_test());
        self.hear_test();
        if let Some((outcome, how)) = self.test.as_mut().and_then(Test::end) {
            self.hear_test(); // all that it has said at the end
            self.test = None;
            let name = self
                .tester
                .running()
                .and_then(|(id, _)| self.name(id))
                .unwrap_or("a backup that was removed")
                .to_string();
            log::note(&format!("the test of \"{name}\" {}", in_words(&outcome, &how)));
            self.tester.end(outcome, now.time);
            self.save_tests();
        } else if self.test.is_some() && now.time.abs_diff(self.tests_saved) >= SAVE {
            self.save_tests();
        }
        match self.tester.next(now, is_free) {
            Next::Nothing => {}
            Next::Stop => self.test.iter_mut().for_each(Test::stop),
            Next::Begin(id, how) => {
                self.save_tests();
                let Some(profile) = self.profiles.iter().find(|x| x.id == id) else { return };
                let Target::Folder(folder) = &profile.target else { return };
                let (archive, known) = (archive_in(folder, profile), self.tester.known(id));
                let what = match how {
                    How::EveryFile => "every file is tested".into(),
                    How::Reading => format!("it's read and compared, {} parts are done already", known.len()),
                };
                log::note(&format!("a test of \"{}\" begins, {what}", profile.name));
                match Test::start(&self.program, &tested::Order { archive, how, known }) {
                    Ok(test) => self.test = Some(test),
                    Err(e) => {
                        log::note(&format!("the test can't begin, {e}"));
                        self.tester.end(Outcome::Later, now.time);
                    }
                }
            }
        }
    }
    fn hear_test(&mut self) {
        let Some(test) = &self.test else { return };
        let far = test.progress();
        self.tester.note_progress(far.done, far.total, far.seconds);
        for (number, is_good) in test.read() {
            self.tester.note_read(number, is_good);
        }
    }
    fn name(&self, id: u32) -> Option<&str> {
        self.profiles.iter().find(|x| x.id == id).map(|x| &x.name[..])
    }
    /// The rule for old versions, as it goes for the next backup. If a test has found damage, all of them stay until a test says that the backup is good: the damage may be in the newer versions only, and then the old ones are the good ones.
    pub fn rule_now(&self, id: u32) -> Option<Keep> {
        let is_damaged = self.tester.of(id).is_some_and(|x| x.flaw.is_some());
        self.profiles.iter().find(|x| x.id == id)?.keep.filter(|_| !is_damaged)
    }
    fn begin(&mut self, id: u32) -> io::Result<()> {
        self.is_manual = self.keeper.past(id).is_some_and(|x| x.is_manual);
        let mut profile = self.profiles.iter().find(|x| x.id == id).ok_or(io::ErrorKind::NotFound)?.clone();
        let rule = self.rule_now(id);
        if rule != profile.keep {
            log::note(&format!("\"{}\", all old versions stay, as a test has found damage", profile.name));
            profile.keep = rule;
        }
        let (folder, way) = match &profile.target {
            Target::Folder(folder) => (folder.clone(), None),
            // nothing is ever made there, it only is a name
            Target::Server { fingerprint, name } => (name.into(), self.ways.get(fingerprint).cloned()),
        };
        let archive = archive_in(&folder, &profile);
        let what = match &profile.what {
            What::Drives(all) => all.iter().map(|x| x.to_string_lossy()).collect::<Vec<_>>().join(" "),
            What::Files(all) => format!("{} files and folders", all.len()),
        };
        let place = match &profile.target {
            Target::Folder(_) => archive.to_string_lossy().into_owned(),
            Target::Server { name, .. } => format!("the backup server {name}"),
        };
        log::note(&format!("\"{}\" begins, {what}, to {place}", profile.name));
        let order = Order {
            archive,
            way,
            // one that somebody wants to continue is there, and nobody begins anew without a word
            had_one: profile.takes_over || self.keeper.past(id).is_some_and(|x| x.had_one_at(&self.goes_to)),
            shadow_copy: self.shadow_copies,
            is_manual: self.is_manual,
            // all archives of this PC lie in the same folder there
            readers: self.shadow_copies.then(|| {
                let same = self.profiles.iter().filter(|x| x.target == profile.target).map(|x| x.reader.clone());
                same.filter(|x| !x.is_empty()).collect()
            }),
            changes: matches!(profile.what, What::Drives(_)).then(|| self.changes_for(&profile, self.time)),
            profile,
        };
        self.job = Some((id, Job::start(&self.program, &order)?));
        Ok(())
    }
    /// What has become of the one that has just ended.
    fn run_of(&self, end: &End, far: HowFar, time: u64) -> Run {
        let seconds = time.saturating_sub(self.begun) / (MINUTE / 60);
        // the last numbers that it has told
        let run = Run {
            at: self.begun,
            seconds: seconds.try_into().unwrap_or(u32::MAX),
            total: far.total,
            added: far.added,
            memory: far.memory,
            is_manual: self.is_manual,
            ..Run::default()
        };
        match end {
            End::Good(x) if x.on_drives != 0 => Run {
                total: x.on_drives,
                read: Some(x.on_drives.saturating_sub(x.unread)),
                size: x.size,
                unread: x.skipped_count,
                forgotten: x.forgotten,
                ..run
            },
            End::Good(x) => Run { size: x.size, unread: x.skipped_count, forgotten: x.forgotten, ..run },
            End::Failed(why) => Run { ended: Ended::Failed, why: why.clone(), ..run },
            End::Crashed => Run { ended: Ended::Failed, why: CRASHED.into(), ..run },
            End::Stopped => Run { ended: Ended::Stopped, ..run },
        }
    }
    pub fn history(&self, id: u32) -> Vec<Run> {
        history::load(&history::file_of(self.store.folder(), id))
    }
    /// For the log: how it went, and how long it took.
    fn write_down(&self, id: u32, end: &End, far: HowFar, time: u64) {
        let name = self.profiles.iter().find(|x| x.id == id).map_or("a backup that was removed", |x| &x.name[..]);
        let took = time.saturating_sub(self.begun) / (MINUTE / 60);
        let how = match end {
            End::Good(x) => {
                let mut how =
                    format!("is good after {took} s, version {}, the archive has {} MB", x.version, x.size / 1_000_000);
                for (n, what) in [
                    (x.skipped_count, "files couldn't be read"),
                    (x.links_count, "links weren't followed"),
                    (x.forgotten, "old versions were deleted"),
                ] {
                    if n != 0 {
                        how += &format!(", {n} {what}");
                    }
                }
                if !x.without_copy.is_empty() {
                    how += &format!(", no shadow copy of {}", x.without_copy.join(" "));
                }
                let mb = |n: u64| n / 1_000_000;
                match &x.read_all {
                    Some(why) => how += &format!(", read all {} MB, {why}", mb(x.on_drives)),
                    None if x.unread != 0 => {
                        let read = mb(x.on_drives.saturating_sub(x.unread));
                        how += &format!(", read {read} MB and took over {} MB from the last version", mb(x.unread));
                    }
                    None => {}
                }
                if x.checked != 0 {
                    how += &format!(", compared {} MB with the last version", mb(x.checked));
                }
                let reasons = REASONS.iter().filter_map(|(key, words)| {
                    Some(format!("{words} {} MB", mb(x.reasons.iter().find(|r| r.0 == *key)?.1)))
                });
                let reasons: Vec<String> = reasons.collect();
                if !reasons.is_empty() {
                    let what = if x.checked != 0 { "needed to be read" } else { "read because" };
                    how += &format!(", {what}: {}", reasons.join(", "));
                }
                // a little of it is normal
                if x.is_unproven() {
                    how += &format!(
                        ", the next one reads {} MB again because the change journal doesn't go back to the last start of Windows. After a restart of this PC and one more backup that's over",
                        mb(x.unproven)
                    );
                }
                let steps = STEPS.iter().filter_map(|(key, words)| {
                    let time = x.steps.iter().find(|s| s.0 == *key)?.1;
                    (time >= 100).then(|| format!("{words} {}.{} s", time / 1000, time % 1000 / 100))
                });
                let steps: Vec<String> = steps.collect();
                if !steps.is_empty() {
                    how += &format!(", steps that can overlap: {}", steps.join(", "));
                }
                if x.missed != 0 && !changes::IS_TRUSTED {
                    how += &format!(
                        ". It would have missed {} bytes if it had only read what seems to have changed",
                        x.missed
                    );
                } else if x.missed != 0 {
                    how += &format!(". {MISSED} That was {} bytes, and from now on everything is read", x.missed);
                }
                for place in &x.missed_at {
                    how += &format!(". Missed in {place}");
                }
                how + &x.kept_all.as_ref().map_or(String::new(), |why| format!(", all old versions stay, {why}"))
            }
            End::Failed(why) => format!("failed after {took} s, {why}"),
            End::Stopped => format!("was stopped after {took} s"),
            End::Crashed => format!("ended unexpectedly after {took} s"),
        };
        // the last numbers that it has told, so they can be a moment old
        let mb = |n: u64| n / 1_000_000;
        let numbers = if far == HowFar::default() {
            String::new()
        } else {
            format!(
                ", {} of {} MB and {} of {} files done, {} MB added, at most {} MB of memory",
                mb(far.done),
                mb(far.total),
                far.files,
                far.files_total,
                mb(far.added),
                mb(far.memory)
            )
        };
        log::note(&format!("\"{name}\" {how}{numbers}"));
    }
    fn ended(&mut self, id: u32, end: End, far: HowFar, time: u64) {
        self.write_down(id, &end, far, time);
        if self.profiles.iter().any(|x| x.id == id) {
            history::add(&history::file_of(self.store.folder(), id), self.run_of(&end, far, time));
        } else {
            // it was removed meanwhile, and its process may have written that at the very end
            changes::forget(&changes::file_of(self.store.folder(), id), true);
        }
        let last = match end {
            End::Good(report) => {
                let session = self.traces.as_ref().and_then(|x| x.starts.session());
                // each backup finds the same damage again, and people hear of it once
                let is_damage_told = report.damage.is_some()
                    && matches!(self.last.get(&id), Some(Last::Good(x)) if x.damage.is_some() && x.is_damage_told);
                Some(Last::Good(Box::new(Report { session, is_damage_told, ..*report })))
            }
            End::Failed(why) => Some(Last::Failed(why)),
            End::Crashed => Some(Last::Failed(CRASHED.into())),
            // whoever has stopped it knows
            End::Stopped => None,
        };
        self.keeper.end(matches!(last, Some(Last::Good(_))), time);
        self.tester.backed_up(id, time);
        if matches!(last, Some(Last::Good(_)))
            && let Some(x) = self.profiles.iter_mut().find(|x| x.id == id && x.takes_over)
        {
            // from now on this is the job that has made the newest version
            x.takes_over = false;
            _ = self.store.save_profiles(&self.profiles);
        }
        if self.profiles.iter().any(|x| x.id == id && x.target.place() != self.goes_to) {
            self.keeper.move_from(id, self.goes_to.clone());
        }
        if let Some(Last::Good(report)) = &last
            && let Some(why) = &report.damage
        {
            // it may be new there, or be gone from the list, or go to another place by now: then this is about none of those that are tested
            self.tester.follow(&self.to_test());
            self.tester.came_across(id, format!("{why} {TESTED_SOON}"));
            self.save_tests();
        }
        if let Some(last) = last.filter(|_| self.profiles.iter().any(|x| x.id == id)) {
            self.last.insert(id, last);
            self.last.retain(|id, _| self.profiles.iter().any(|x| x.id == *id));
            // that is only there to be looked at
            _ = self.store.save_last(&self.last);
        }
    }

    pub fn states(&self) -> Vec<State<'_>> {
        let mut all = Vec::new();
        let session = self.traces.as_ref().and_then(|x| x.starts.session());
        for profile in &self.profiles {
            let job = self.job.as_ref().filter(|x| x.0 == profile.id);
            all.push(State {
                profile,
                past: self.keeper.past(profile.id),
                last: self.last.get(&profile.id),
                wants_restart: changes::IS_TRUSTED
                    && profile.only_changed
                    && matches!(self.last.get(&profile.id), Some(Last::Good(x)) if x.wants_restart(session)),
                progress: job.map(|x| x.1.progress()),
                is_waiting: self.keeper.is_waiting(profile.id),
                trouble: self.keeper.trouble(profile.id),
                tested: self.tester.of(profile.id),
                testing: self
                    .tester
                    .running()
                    .filter(|x| x.0 == profile.id)
                    .and_then(|x| Some((x.1, self.test.as_ref()?.progress()))),
            });
        }
        all
    }
    /// The same for somebody who may decide about it: the rule for old versions leaves that version alone.
    pub fn back_up_and_keep(&mut self, id: u32) -> bool {
        let is_there = self.back_up_now(id);
        if is_there && self.job.as_ref().is_none_or(|x| x.0 != id) {
            self.keeper.is_by_hand(id);
        }
        is_there
    }
    /// "Back up now". False if there is no such backup.
    pub fn back_up_now(&mut self, id: u32) -> bool {
        let is_there = self.profiles.iter().any(|x| x.id == id);
        if is_there {
            self.keeper.ask(id);
            // nobody has to wait for the next tick
            self.test.iter_mut().for_each(Test::stop);
        }
        is_there
    }
    /// What it takes to read a backup on a server: the way there, and what it is called. Or why that can't be, in words for people, and whether that may be different in a moment.
    pub fn to_read(&self, id: u32, who: &str) -> Result<(Way, String, Reading), (&'static str, bool)> {
        let profile = self.profiles.iter().find(|x| x.id == id).ok_or(("This backup isn't there any more.", false))?;
        let Target::Server { fingerprint, .. } = &profile.target else {
            return Err(("This backup isn't on a backup server.", false));
        };
        let way =
            self.ways.get(fingerprint).ok_or(("This PC isn't connected to the backup server any more.", false))?;
        // one that has just been closed may not be gone yet
        let many =
            "There are too many windows open with backups from a backup server. Close one of them, then try again.";
        let reading = self.readers.enter(id, who, &profile.name).ok_or((many, true))?;
        Ok((way.clone(), profile.file.clone(), reading))
    }
    /// Whether somebody gets files out of a backup on a server just now.
    pub fn is_read(&self) -> bool {
        !self.readers.read_now().is_empty()
    }
    /// It ends within a moment, and the archive has all that was in it before. One that waits for another one doesn't begin.
    pub fn stop(&mut self, id: u32) {
        self.keeper.take_back(id);
        self.job.iter_mut().filter(|x| x.0 == id).for_each(|x| x.1.stop());
    }
    /// A new job that adds to a backup that is there, with its owner number and its place.
    pub fn continue_one(&mut self, mut profile: Profile) -> Result<(), Refusal> {
        if matches!(profile.target, Target::Server { .. }) {
            profile.pc.clone_from(&self.pc); // there it has a folder of its own
        }
        // before anything happens to the folder
        if at_the_same_place(&self.profiles, &profile).is_some() {
            return Err(Refusal::No(USES_IT));
        }
        #[cfg(windows)]
        if self.shadow_copies
            && let Target::Folder(folder) = &profile.target
        {
            // Accounts of another Windows are nobody here. Without this, whoever continues it couldn't open it.
            let same = self.profiles.iter().filter(|x| x.target == profile.target && x.pc == profile.pc);
            let readers = same.map(|x| &x.reader[..]).chain([&profile.reader[..]]).filter(|x| !x.is_empty());
            let (archive, folder) = (archive_in(folder, &profile), folder.join(&profile.pc));
            let readers: Vec<&str> = readers.collect();
            // before anything is changed, and `run` looks once more
            let is_ours = || Ok(!locked::knows_rights(&folder)? || locked::is_ours(&archive, &readers)?);
            if !is_ours().map_err(Refusal::Folder)? {
                return Err(Refusal::No(locked::PUT_THERE));
            }
            locked::lock_up(&folder, &readers, &[], true).map_err(Refusal::Folder)?;
        }
        self.set(profile)
    }
    /// A new one, or other settings for one that is there, by its number.
    pub fn set(&mut self, mut profile: Profile) -> Result<(), Refusal> {
        if let Some(why) = profile.problem() {
            return Err(Refusal::No(why));
        }
        let (mut all, id) = (self.profiles.clone(), profile.id);
        // which PC it belongs to nobody else decides, and where it lies depends on that
        match all.iter().find(|x| x.id == id) {
            Some(old) => profile.pc.clone_from(&old.pc),
            None if !profile.takes_over => profile.pc.clone_from(&self.pc),
            None => {}
        }
        if at_the_same_place(&self.profiles, &profile).is_some() {
            return Err(Refusal::No("Another backup with this name is in the same place. Choose another name."));
        }
        match all.iter_mut().find(|x| x.id == id) {
            // whose archive that is never changes, or it would belong to nobody
            Some(old) if (old.owner, &old.file) != (profile.owner, &profile.file) => {
                return Err(Refusal::No("This backup was changed in the meantime. Please try again."));
            }
            Some(old) => {
                profile.reader.clone_from(&old.reader);
                (profile.job, profile.takes_over) = (old.job, old.takes_over);
                *old = profile;
            }
            None => all.push(profile),
        }
        // First that there has been none of it so far. If nothing at all was written about a backup, nobody would know whether there was.
        self.store.load_profiles()?;
        self.keeper.follow(&all, self.time);
        for (old, new) in self.profiles.iter().zip(&all) {
            if old.target.place() != new.target.place() {
                self.keeper.move_from(new.id, old.target.place());
                changes::forget(&changes::file_of(self.store.folder(), new.id), false);
            }
        }
        self.store.save_past(&self.keeper).map_err(StoreTrouble::Disk)?;
        self.store.save_profiles(&all)?;
        self.profiles = all;
        if let Some(x) = self.profiles.iter().find(|x| x.id == id) {
            let Profile { name, often, keep, paused, .. } = x;
            log::note(&format!(
                "\"{name}\" has new settings, {often:?}, {keep:?}{}",
                if *paused { ", paused" } else { "" }
            ));
        }
        Ok(())
    }
    /// Windows is shutting down and not only the service, and nothing is going on any more (`end`). `number`: of this start.
    pub fn note_shutdown(&self, number: Option<u32>) {
        self.traces.iter().for_each(|x| x.starts.end(number, (x.noted)()));
    }
    /// The PC is shutting down. What is going on breaks off, and is tried again after the next start.
    pub fn end(&mut self) {
        // both at once, as Windows doesn't wait for long
        self.test.iter_mut().for_each(Test::stop);
        if let Some((_, mut job)) = self.job.take() {
            job.break_off();
            log::note("the backup that was going on has been broken off");
        }
        if let Some(test) = &mut self.test {
            test.wait();
            self.hear_test();
            self.test = None;
            self.tester.end(Outcome::Stopped, self.time);
            self.save_tests();
        }
    }
    /// It is not made any more. The archive stays, with all its versions.
    pub fn remove(&mut self, id: u32) -> Result<(), Refusal> {
        let all: Vec<Profile> = self.profiles.iter().filter(|x| x.id != id).cloned().collect();
        self.store.save_profiles(&all)?;
        self.profiles = all;
        // who may read it stands in the profile, and that is gone
        self.readers.send_away(id);
        self.stop(id);
        self.last.remove(&id);
        changes::forget(&changes::file_of(self.store.folder(), id), true);
        _ = std::fs::remove_file(history::file_of(self.store.folder(), id));
        Ok(())
    }
    /// This PC is connected to that server now, or the server has another address.
    pub fn know(&mut self, way: Way) -> Result<(), Refusal> {
        let mut all = self.ways.clone();
        all.insert(way.fingerprint.clone(), way);
        self.store.save_ways(&all)?;
        self.ways = all;
        Ok(())
    }
    /// This PC doesn't go to that server any more, and the backups that are there stay. Refused as long as there are backups that need it.
    pub fn forget(&mut self, fingerprint: &str) -> Result<(), Refusal> {
        let goes_there = |x: &Profile| matches!(&x.target, Target::Server { fingerprint: to, .. } if to == fingerprint);
        if self.profiles.iter().any(goes_there) {
            return Err(Refusal::No(
                "There are still backups that go to this server. Remove them first. What is on the server stays.",
            ));
        }
        let mut all = self.ways.clone();
        all.remove(fingerprint);
        self.store.save_ways(&all)?;
        self.ways = all;
        Ok(())
    }
    pub fn ways(&self) -> &BTreeMap<String, Way> {
        &self.ways
    }
    /// What this PC is called.
    pub fn pc(&self) -> &str {
        &self.pc
    }
    /// For a new one. Numbers of backups that are gone may still stand in the history until the next `tick`. And one that was removed in the middle of a backup may still be ending: what becomes of that is none of the new one's business.
    pub fn free_id(&self) -> u32 {
        let is_free = |id: &u32| {
            self.profiles.iter().all(|x| x.id != *id)
                && self.keeper.past(*id).is_none()
                && self.job.as_ref().is_none_or(|x| x.0 != *id)
        };
        (1..).find(is_free).unwrap_or(0)
    }
}
/// For the log. `more`: what the test itself has to say.
fn in_words(outcome: &Outcome, more: &str) -> String {
    match outcome {
        Outcome::Done(None) => "is done, all of it is good".into(),
        Outcome::Done(Some(x)) => match x.files.first() {
            Some((path, _)) => format!("has found damage in {path} and {} more, {}", x.count - 1, x.why),
            None => format!("has found damage, {}", x.why),
        },
        Outcome::Later => format!("isn't possible just now, {more}"),
        Outcome::Stopped => "stops for now".into(),
        Outcome::Crashed => more.into(),
    }
}
