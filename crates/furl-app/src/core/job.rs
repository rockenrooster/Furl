//! One engine call running in its own thread, with progress and questions delivered in the thread of the window.
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use furl_engine::*;

use super::archive_model::ArchiveModel;
use super::worker::{Inbox, Sender, or_error};
use crate::engine::{create, forget, snapshot, update, with_reason};
use crate::gfx::roll::Stripe;
use crate::ui::host::Host;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum JobKind {
    #[default]
    Create,
    /// Another version of what is in an archive, or the first one.
    Snapshot,
    Extract,
    Test,
    Add,
    Remove,
    /// Versions.
    Forget,
}
impl JobKind {
    /// It comes from the form for new archives.
    pub fn creates(self) -> bool {
        matches!(self, Self::Create | Self::Snapshot)
    }
}

/// What the engine needs to know.
#[derive(Clone, Default)]
pub struct Work {
    pub kind: JobKind,
    pub archive: PathBuf,
    /// Create, snapshot, add.
    pub inputs: Vec<Input>,
    pub remove: Vec<String>,
    /// Forget: their numbers.
    pub versions: Vec<u32>,
    pub options: CreateOptions,
    /// Extract, test.
    pub source: Option<Arc<ArchiveModel>>,
    /// Extract: entry indexes, empty = everything.
    pub which: Vec<u32>,
    pub destination: PathBuf,
    pub strip_prefix: String,
    /// Extract: files that are there already, without asking.
    pub replace: bool,
    /// Extract: path in the archive of what is to be opened afterwards.
    pub opens: String,
    /// The archive file must be closed before it can be replaced.
    pub wait_for: Weak<ArchiveModel>,
}
#[derive(Default)]
pub struct JobPlan {
    pub work: Work,
    /// What the headline names: "Harbour.furl", "12 files".
    pub subject: String,
    /// The roll to show.
    pub stripes: Vec<Stripe>,
    /// Extract: what there is to see afterwards, if not the folder.
    pub result: Option<PathBuf>,
    /// A small errand (open one file, change the archive): shown only if it takes a while, and when it is done the app goes
    /// on by itself instead of presenting a result.
    pub quiet: bool,
    /// The headline when a quiet one does not work.
    pub failure: String,
    pub then: Option<Box<dyn FnOnce(&Result<Stats>)>>,
}

#[derive(Clone, Debug)]
pub enum JobQuestion {
    /// Reply with `Job::answer()`.
    Exists(Existing),
    /// These lead out of what is to be packed, or, if these are `more`, out of what somebody has just agreed to. Reply with `Job::answer_about_links()`.
    Links { links: Vec<LinkOutside>, more: bool },
}
/// A file that would be replaced.
#[derive(Clone, Debug)]
pub struct Existing {
    pub destination: PathBuf,
    pub existing_size: u64,
    pub existing_modified: u64,
    pub incoming_size: u64,
    pub incoming_modified: u64,
}

/// What the job and the window have in common.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    answered: Condvar,
}
#[derive(Default)]
struct State {
    news: Progress,
    /// There is a message on its way that will take the news along.
    news_sent: bool,
    answer: Option<Conflict>,
    always: Option<Conflict>,
    about_links: Option<AboutLinks>,
    /// Another file has the name of `Work::opens`, and stays.
    another_stays: bool,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Job {
    shared: Arc<Shared>,
    stop: StopToken,
    _inboxes: (Inbox<()>, Inbox<JobQuestion>, Inbox<Result<Stats>>),
}
/// Whom a job tells what.
pub struct Listener {
    pub news: Box<dyn Fn(Progress)>,
    pub question: Box<dyn Fn(JobQuestion)>,
    /// The last call.
    pub done: Box<dyn Fn(Result<Stats>)>,
}

impl Job {
    pub fn start(host: &dyn Host, work: Work, listener: Listener) -> Self {
        let (shared, stop) = (Arc::<Shared>::default(), StopToken::new());
        let mine = shared.clone();
        let news = Inbox::new(move |()| {
            let news = {
                let mut state = mine.lock();
                state.news_sent = false;
                state.news.clone()
            };
            (listener.news)(news);
        });
        let (question, done) = (Inbox::new(listener.question), Inbox::new(listener.done));
        let runner = Runner {
            work,
            shared: shared.clone(),
            stop: stop.clone(),
            news: news.sender(host),
            asker: Asker { shared: shared.clone(), stop: stop.clone(), question: question.sender(host) },
        };
        let (tell, count) = (done.sender(host), Running::new());
        let run = move || {
            // with the runner goes the archive that it may hold
            let result = or_error(move || runner.run());
            tell.send(result);
            drop(count);
        };
        if std::thread::Builder::new().name("furl job".into()).spawn(run).is_err() {
            done.sender(host).send(Err(Errc::OutOfMemory.into()));
        }
        Self { shared, stop, _inboxes: (news, question, done) }
    }
    pub fn cancel(&self) {
        self.stop.stop();
        drop(self.shared.lock()); // whoever is about to wait for an answer must not miss this
        self.shared.answered.notify_all();
    }
    pub fn cancelled(&self) -> bool {
        self.stop.cancelled()
    }
    /// It stands still until it is told to go on, or cancelled.
    pub fn pause(&self, on: bool) {
        if on { self.stop.pause() } else { self.stop.resume() }
    }
    pub fn paused(&self) -> bool {
        self.stop.paused()
    }
    /// Whether the window gets what it has in common with the job, or would have to wait for it.
    #[cfg(feature = "mock")]
    pub fn is_free(&self) -> bool {
        !matches!(self.shared.state.try_lock(), Err(std::sync::TryLockError::WouldBlock))
    }
    /// Whether what lies where `Work::opens` belongs has not come out of the archive.
    pub fn another_stays(&self) -> bool {
        self.shared.lock().another_stays
    }
    pub fn answer(&self, choice: Conflict, same_for_the_rest: bool) {
        let mut state = self.shared.lock();
        state.answer = Some(choice);
        if same_for_the_rest {
            state.always = Some(choice);
        }
        drop(state);
        self.shared.answered.notify_all();
    }
    pub fn answer_about_links(&self, choice: AboutLinks) {
        self.shared.lock().about_links = Some(choice);
        self.shared.answered.notify_all();
    }
}
/// Does not wait for it, see `wait_for_all()`.
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The jobs that have not come to their end.
static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
struct Running;
impl Running {
    fn new() -> Self {
        *RUNNING.0.lock().unwrap() += 1;
        Self
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        *RUNNING.0.lock().unwrap() -= 1;
        RUNNING.1.notify_all();
    }
}
/// Before the program ends: cancelled jobs still have to take away what they have begun.
pub fn wait_for_all(most: Duration) {
    let end = Instant::now() + most;
    let mut running = RUNNING.0.lock().unwrap();
    while *running != 0 {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        running = RUNNING.1.wait_timeout(running, left).unwrap().0;
    }
}

/// For the other thread, which waits for the answers.
#[derive(Clone)]
struct Asker {
    shared: Arc<Shared>,
    stop: StopToken,
    question: Sender<JobQuestion>,
}
impl Asker {
    /// None if the job is cancelled meanwhile.
    fn ask<T: Copy>(&self, q: JobQuestion, answer: impl Fn(&mut State) -> &mut Option<T>) -> Option<T> {
        let mut state = self.shared.lock();
        *answer(&mut state) = None;
        self.question.send(q);
        loop {
            // not `stopped()`, which waits during a pause: the window needs the lock
            if self.stop.cancelled() {
                return None;
            }
            if let Some(answer) = *answer(&mut state) {
                return Some(answer);
            }
            state = self.shared.answered.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn about_links(&self, links: &[LinkOutside], more: bool) -> AboutLinks {
        let question = JobQuestion::Links { links: links.to_vec(), more };
        self.ask(question, |state| &mut state.about_links).unwrap_or(AboutLinks::Abort)
    }
}

/// The side of the other thread.
struct Runner {
    work: Work,
    shared: Arc<Shared>,
    stop: StopToken,
    news: Sender<()>,
    asker: Asker,
}
impl Runner {
    fn progress(&self, p: &Progress) {
        let mut state = self.shared.lock();
        state.news.clone_from(p);
        // At most one message is on its way; it takes the newest numbers along when it arrives.
        if !std::mem::replace(&mut state.news_sent, true) {
            drop(state);
            self.news.send(());
        }
    }
    fn ask(&self, c: &ConflictInfo) -> Conflict {
        let choice = self.choose(c);
        if matches!(choice, Conflict::Skip | Conflict::Rename) && c.incoming.path == self.work.opens {
            self.shared.lock().another_stays = true;
        }
        choice
    }
    fn choose(&self, c: &ConflictInfo) -> Conflict {
        if self.work.replace {
            return Conflict::Replace;
        }
        if let Some(always) = self.shared.lock().always {
            return always;
        }
        let question = JobQuestion::Exists(Existing {
            destination: c.destination.to_path_buf(),
            existing_size: c.existing_size,
            existing_modified: c.existing_modified,
            incoming_size: c.incoming.size,
            incoming_modified: c.incoming.modified,
        });
        self.asker.ask(question, |state| &mut state.answer).unwrap_or(Conflict::Abort)
    }
    fn run(&self) -> Result<Stats> {
        let (w, stop) = (&self.work, &self.stop);
        // A listing that is still running may hold the old archive for a moment longer.
        let start = Instant::now();
        while w.wait_for.strong_count() != 0 {
            if stop.cancelled() {
                return Err(Errc::Cancelled.into());
            }
            if start.elapsed() > Duration::from_secs(10) {
                const SHARING_VIOLATION: u32 = 32;
                let detail = t!("Furl is still reading the archive.");
                let e = Error::new(Errc::AccessDenied, detail, &w.archive);
                return Err(Error { os_code: SHARING_VIOLATION, ..e });
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let progress = |p: &Progress| self.progress(p);
        let progress: Option<ProgressFn> = Some(&progress);
        let archive = || {
            let archive = w.source.as_ref().and_then(|s| s.archive());
            archive.ok_or_else(|| Error::new(Errc::InvalidArgument, t!("The archive is not open."), &w.archive))
        };
        // people may not know what links in their folders lead to, and whom they are about to send it to
        let asker = self.asker.clone();
        let ask = LinksOutside::Ask(Arc::new(move |links, more| asker.about_links(links, more)));
        let options = CreateOptions { links_outside: ask, ..w.options.clone() };
        match w.kind {
            JobKind::Create => create(&w.archive, &w.inputs, &options, progress, stop),
            JobKind::Snapshot => snapshot(&w.archive, &w.inputs, &options, progress, stop),
            JobKind::Forget => forget(&w.archive, &w.versions, &w.options, progress, stop),
            JobKind::Add | JobKind::Remove => {
                let request = UpdateRequest { add: w.inputs.clone(), remove: w.remove.clone(), comment: None };
                update(&w.archive, &request, &options, progress, stop)
            }
            JobKind::Test => archive()?
                .test_with_threads(w.options.threads, progress, stop)
                .map_err(|e| with_reason(e, &w.archive, stop)),
            JobKind::Extract => {
                let ask = |c: &ConflictInfo| self.ask(c);
                let options = ExtractOptions {
                    threads: w.options.threads,
                    strip_prefix: w.strip_prefix.clone(),
                    on_conflict: Some(&ask),
                    ..Default::default()
                };
                let r = archive()?.extract(&w.which, &w.destination, &options, progress, stop);
                r.map_err(|e| with_reason(e, &w.archive, stop))
            }
        }
    }
}
