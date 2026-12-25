//! One engine call running in its own thread, with progress and questions delivered in the thread of the window.
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use furl_engine::*;

use super::archive_model::ArchiveModel;
use super::worker::{Inbox, Sender};
use crate::engine::{create, forget, snapshot, update};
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
pub struct JobQuestion {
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
    /// Reply with `answer()`.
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
            question: question.sender(host),
        };
        let (tell, count) = (done.sender(host), Running::new());
        let run = move || {
            let result = runner.run();
            drop(runner); // with the archive that it may hold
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
        self.stop.stopped()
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

/// The side of the other thread.
struct Runner {
    work: Work,
    shared: Arc<Shared>,
    stop: StopToken,
    news: Sender<()>,
    question: Sender<JobQuestion>,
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
        if self.work.replace {
            return Conflict::Replace;
        }
        let mut state = self.shared.lock();
        if let Some(always) = state.always {
            return always;
        }
        state.answer = None;
        self.question.send(JobQuestion {
            destination: c.destination.to_path_buf(),
            existing_size: c.existing_size,
            existing_modified: c.existing_modified,
            incoming_size: c.incoming.size,
            incoming_modified: c.incoming.modified,
        });
        loop {
            if self.stop.stopped() {
                return Conflict::Abort;
            }
            if let Some(answer) = state.answer {
                return answer;
            }
            state = self.shared.answered.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn run(&self) -> Result<Stats> {
        let (w, stop) = (&self.work, &self.stop);
        // A listing that is still running may hold the old archive for a moment longer.
        let start = Instant::now();
        while w.wait_for.strong_count() != 0 {
            if stop.stopped() {
                return Err(Errc::Cancelled.into());
            }
            if start.elapsed() > Duration::from_secs(10) {
                const SHARING_VIOLATION: u32 = 32;
                let detail = "The archive is still being read.";
                let e = Error::new(Errc::AccessDenied, detail, &w.archive);
                return Err(Error { os_code: SHARING_VIOLATION, ..e });
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let progress = |p: &Progress| self.progress(p);
        let progress: Option<ProgressFn> = Some(&progress);
        let archive = || {
            let archive = w.source.as_ref().and_then(|s| s.archive());
            archive.ok_or_else(|| Error::new(Errc::InvalidArgument, "The archive is not open.", &w.archive))
        };
        match w.kind {
            JobKind::Create => create(&w.archive, &w.inputs, &w.options, progress, stop),
            JobKind::Snapshot => snapshot(&w.archive, &w.inputs, &w.options, progress, stop),
            JobKind::Forget => forget(&w.archive, &w.versions, &w.options, progress, stop),
            JobKind::Add | JobKind::Remove => {
                let request = UpdateRequest { add: w.inputs.clone(), remove: w.remove.clone(), comment: None };
                update(&w.archive, &request, &w.options, progress, stop)
            }
            JobKind::Test => archive()?.test(progress, stop),
            JobKind::Extract => {
                let ask = |c: &ConflictInfo| self.ask(c);
                let options = ExtractOptions {
                    threads: w.options.threads,
                    strip_prefix: w.strip_prefix.clone(),
                    on_conflict: Some(&ask),
                    ..Default::default()
                };
                archive()?.extract(&w.which, &w.destination, &options, progress, stop)
            }
        }
    }
}
