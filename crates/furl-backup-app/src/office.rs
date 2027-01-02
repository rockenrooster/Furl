//! The service as the window sees it: what there is to show, and what becomes of what people want. Whoever calls `act` has found out before that they may (`pipe`).
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use furl_backup::{About, Code, Far, Identity, pair, to_text};
use furl_engine::{Errc, Error, StopToken, disk_of, local_date};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};

use crate::changes;
use crate::existing;
use crate::keeper::Now;
use crate::log;
use crate::make::{Report, Stays};
use crate::model::{
    Answer, Backend, Backup, Command, Drive, Existing, Flaw, HowFar, Keeps, Seen as SeenDrive, Server, State, Stick,
    StickStep, StickTo, Sticks, Test, Testing, Update, View, Warning,
};
use crate::network::{self, PORT, Way};
use crate::pipe::Desk;
use crate::profile::{Profile, Target, Unreadable, is_name, is_whole};
use crate::readers::Reading;
use crate::renew::Seen;
use crate::rescue::{Own, READS};
use crate::run::archive_in;
use crate::service::{self, Last, News, Refusal, Service};
use crate::store::{Store, Trouble as StoreTrouble};
use crate::tester::{How, Tested};
use crate::when::{DAY, MISSING, Past, Trouble};

/// Nobody connects a drive more often than that, and to ask for them can take a while.
const DRIVES_LAST: Duration = Duration::from_secs(10);

/// So long do servers have to answer.
const LISTEN: Duration = Duration::from_millis(1500);
/// So long does somebody who wants to read wait for the place of one who is just leaving.
const FOR_A_PLACE: Duration = Duration::from_secs(2);
/// Nobody needs to know more exactly how much room there is on a server.
const ASK_AGAIN: Duration = Duration::from_secs(10 * 60);

/// The time as the engine counts it: 100 ns each since 1601.
pub fn time() -> u64 {
    const UNTIL_1970: u64 = 11_644_473_600;
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    UNTIL_1970 * 10_000_000 + (since.as_nanos() / 100) as u64
}

/// What the office asks Windows and the network for. Tests stay away from both.
#[derive(Clone, Copy)]
pub struct Around {
    pub drives: fn() -> Vec<Drive>,
    pub servers: fn(Duration) -> Vec<(String, String)>,
    /// See `shares::is_closed` and `shares::sign_in`.
    pub is_closed: fn(&Path) -> Option<String>,
    pub sign_in: fn(&Path, &str, &str) -> Result<(), String>,
    /// See `make`.
    pub usb_drives: fn(&Stays) -> Result<Vec<SeenDrive>, String>,
    pub make_stick: fn(&StickTo, &Stays, Report<'_>, &StopToken) -> Result<(), String>,
}
impl Around {
    pub const REAL: Self = Self {
        drives,
        servers: crate::find::servers,
        is_closed: crate::shares::is_closed,
        sign_in: crate::shares::sign_in,
        usb_drives: crate::make::usb_drives,
        make_stick: crate::make::for_service,
    };
}
/// The service beside this one that keeps the backups of other PCs, see `host`.
pub trait Neighbour: Backend {
    /// From now on it keeps them in this folder, whatever it has done before. `reader`: who may read them besides administrators (SID).
    fn start(&self, folder: &Path, reader: &str) -> Result<(), String>;
    fn stop(&self) -> Result<(), String>;
}
/// The USB sticks, and the one that is being made.
#[derive(Default)]
struct Bench {
    store: Option<Store>,
    sticks: Sticks,
    stop: StopToken,
}
impl Bench {
    fn with(store: Store) -> Self {
        let (made, _) = store.load_sticks();
        let mut bench = Self { store: Some(store), ..Default::default() };
        bench.keep(made);
        bench
    }
    fn keep(&mut self, mut made: Vec<Stick>) {
        made.sort_by_key(|x| std::cmp::Reverse(x.made));
        self.sticks.is_too_old = made.iter().any(|x| x.reads < READS);
        self.sticks.made = made;
    }
    fn save(&mut self, made: Vec<Stick>) -> std::io::Result<()> {
        if let Some(store) = &self.store {
            store.save_sticks(&made, store.load_sticks().1)?;
        }
        self.keep(made);
        Ok(())
    }
}
/// The other service, asked aside: if it hangs, because of its drive or of what comes from the network, nobody else has to wait for it. Everybody gets what it has said last.
struct Beside {
    neighbour: Arc<dyn Neighbour>,
    heard: Mutex<Heard>,
    has_answered: Condvar,
}
#[derive(Default)]
struct Heard {
    /// None if it hasn't answered.
    last: Option<Keeps>,
    /// Somebody asks it since then.
    asks_since: Option<Instant>,
    /// So many answers there were so far.
    count: u64,
}
impl Beside {
    /// So long does somebody wait for an answer. Mostly it's there at once.
    const PATIENCE: Duration = Duration::from_secs(1);

    fn new(neighbour: Arc<dyn Neighbour>) -> Arc<Self> {
        Arc::new(Self { neighbour, heard: Mutex::default(), has_answered: Condvar::new() })
    }
    /// What it says now. Or what it has said last, if it takes too long: whoever asks next doesn't wait at all then.
    fn look(self: &Arc<Self>) -> Option<Keeps> {
        let mut heard = lock(&self.heard);
        if heard.asks_since.is_none() {
            let its = self.clone();
            let ask = move || {
                // whatever goes wrong in there, somebody can ask again
                let look = AssertUnwindSafe(|| its.neighbour.look().and_then(|x| x.keeps));
                let said = std::panic::catch_unwind(look).unwrap_or(None);
                let mut heard = lock(&its.heard);
                *heard = Heard { last: said, asks_since: None, count: heard.count + 1 };
                its.has_answered.notify_all();
            };
            // without memory for a thread it's as if there was no answer so far
            if std::thread::Builder::new().name("furl asks".into()).spawn(ask).is_ok() {
                heard.asks_since = Some(Instant::now());
            }
        }
        let count = heard.count;
        while let Some(since) = heard.asks_since.filter(|_| heard.count == count) {
            let left = Self::PATIENCE.saturating_sub(since.elapsed());
            if left.is_zero() {
                break;
            }
            heard = self.has_answered.wait_timeout(heard, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        heard.last.clone()
    }
    /// It has begun anew, or ended, so what it has said before is over.
    fn forget(&self) {
        lock(&self.heard).last = None;
    }
}
struct Kept {
    store: Store,
    beside: Arc<Beside>,
    /// Where, if this PC keeps any, and who has set that up.
    folder: Option<(PathBuf, String)>,
    /// Why that doesn't work.
    problem: Option<String>,
}
pub struct Office {
    /// Or why there is none, in words for people.
    service: Mutex<Result<Service, String>>,
    around: Around,
    drives: Mutex<Option<(Instant, Vec<Drive>)>>,
    /// Only one key for this PC, also if somebody connects to two servers at once.
    connecting: Mutex<()>,
    /// What the servers of this PC have said last, by their fingerprints, and when somebody asked. None if they don't answer.
    abouts: Mutex<BTreeMap<String, (Instant, Option<About>, u32)>>,
    /// A newer Furl, if there is one, whether somebody wants it now, and when a window has asked last.
    update: Mutex<Option<Update>>,
    wants_update: AtomicBool,
    asked: Mutex<Option<Instant>>,
    kept: Option<Mutex<Kept>>,
    /// Whoever starts or ends the other service. That can take a minute, and nobody has `kept` for so long.
    changes_kept: Mutex<()>,
    bench: Arc<Mutex<Bench>>,
    /// Why no backups can be made at the moment, such as a disk that is full.
    problem: Mutex<Option<String>>,
    /// Of all that was ever in `problem`, what people have heard since the service began.
    said: Mutex<BTreeSet<String>>,
    /// What its owner has heard about the backups of other PCs.
    told: Mutex<BTreeSet<String>>,
}
impl Office {
    pub fn new(service: Result<Service, StoreTrouble>, around: Around) -> Self {
        let service = Mutex::new(service.map_err(|why| in_words(&why)));
        let (drives, connecting) = (Mutex::default(), Mutex::default());
        Self {
            service,
            around,
            drives,
            connecting,
            abouts: Mutex::default(),
            update: Mutex::default(),
            wants_update: AtomicBool::new(false),
            asked: Mutex::default(),
            kept: None,
            changes_kept: Mutex::default(),
            bench: Arc::default(),
            problem: Mutex::default(),
            said: Mutex::default(),
            told: Mutex::default(),
        }
    }
    /// This PC can keep backups of others as well, and goes on with it if it did. `store`: of the same folder as that of the service.
    pub fn with_server(mut self, store: Store, neighbour: Arc<dyn Neighbour>) -> Self {
        let (folder, problem) = match store.load_kept() {
            Ok(folder) => (folder, None),
            // the backups of this PC go on
            Err(StoreTrouble::Profiles(Unreadable::Damaged)) => (None, Some(FOLDER_FORGOTTEN.into())),
            Err(why) => (None, Some(in_words(&why))),
        };
        self.kept = Some(Mutex::new(Kept { store, beside: Beside::new(neighbour), folder, problem }));
        self
    }
    /// Remembers which USB sticks were made. `store`: as for the server.
    pub fn with_sticks(mut self, store: Store) -> Self {
        self.bench = Arc::new(Mutex::new(Bench::with(store)));
        self
    }
    /// What people should hear about them, once for each newer format.
    fn news_of_sticks(&self) -> Option<String> {
        let bench = lock(&self.bench);
        let store = bench.store.as_ref().filter(|_| bench.sticks.is_too_old)?;
        if store.load_sticks().1 >= READS {
            return None;
        }
        // whoever can't be told for certain that it was said hears it once more
        _ = store.save_sticks(&bench.sticks.made, READS);
        Some(
            "Your USB stick for restoring this PC is too old for new backups. Open Furl Backup and make a new one."
                .into(),
        )
    }
    /// What must not be erased: where the backups of this PC go, and those that it keeps for others. An error if nobody can say that, for then the drive with the backups would look like any other.
    fn stays(&self) -> Result<Stays, String> {
        let unknown = |why: &str| {
            format!("Furl Backup can't tell which drives your backups are on, so it can't make a USB stick now. {why}")
        };
        let (mut folders, mut own) = (Vec::new(), Own::default());
        {
            let service = self.service();
            let service = service.as_ref().map_err(|why| unknown(why))?;
            own.pcs.push(service.pc().to_string());
            for x in service.states() {
                own.owners.push(x.profile.owner);
                own.pcs.push(x.profile.pc.clone());
                folders.extend(match &x.profile.target {
                    Target::Folder(folder) => Some(folder.clone()),
                    Target::Server { .. } => None,
                });
            }
        }
        if let Some(kept) = self.kept.as_ref().map(lock) {
            match (&kept.folder, &kept.problem) {
                (Some((folder, _)), _) => own.keeps = Some(folder.clone()),
                (None, Some(why)) => return Err(unknown(why)),
                (None, None) => {}
            }
        }
        own.pcs.retain(|x| !x.is_empty());
        own.pcs.sort();
        own.pcs.dedup();
        folders.extend(own.keeps.clone());
        Ok(Stays { folders, own })
    }
    /// In a thread of its own. The window sees from the `View` how it goes.
    fn make_stick(&self, to: StickTo) -> Answer {
        let stays = match (self.stays(), &to) {
            (Ok(stays), _) => stays,
            // that erases nothing, and nobody needs a way back more than somebody whose settings are damaged
            (Err(_), StickTo::Iso(_)) => Stays::default(),
            (Err(why), StickTo::Usb(_)) => return Answer::No(why),
        };
        let stop = StopToken::new();
        {
            let mut bench = lock(&self.bench);
            if bench.sticks.making.is_some() {
                return Answer::No("A USB stick is being made already.".into());
            }
            bench.sticks.making = Some((StickStep::Preparing, 0.0));
            bench.sticks.last = None;
            bench.stop = stop.clone();
        }
        let (bench, make) = (self.bench.clone(), self.around.make_stick);
        let work = move || {
            let report = |step: StickStep, share: f64| lock(&bench).sticks.making = Some((step, share));
            let done = std::panic::catch_unwind(AssertUnwindSafe(|| make(&to, &stays, &report, &stop)));
            let done = done.unwrap_or_else(|_| Err("Something unexpected went wrong in Furl Backup.".into()));
            let mut bench = lock(&bench);
            bench.sticks.making = None;
            if done.is_ok() {
                let mut made = bench.sticks.made.clone();
                made.push(Stick { made: time(), reads: READS });
                // the stick is good, and only nobody will hear when it is too old
                _ = bench.save(made);
            }
            // whoever has stopped it knows
            bench.sticks.last = (!stop.stopped() || done.is_ok()).then_some(done);
        };
        match std::thread::Builder::new().name("furl stick".into()).spawn(work) {
            Ok(_) => Answer::Done,
            Err(e) => {
                lock(&self.bench).sticks.making = None;
                Answer::No(e.to_string())
            }
        }
    }
    fn forget_stick(&self, made: u64) -> Answer {
        let mut bench = lock(&self.bench);
        let rest = bench.sticks.made.iter().filter(|x| x.made != made).cloned().collect();
        bench.save(rest).map_or_else(|e| Answer::No(e.to_string()), |()| Answer::Done)
    }
    /// Starts the server if it should be there and isn't. Once a minute is often enough, in a thread of its own, as it can take as long. Returns what people should hear of the backups of other PCs, each thing once until it is over, and nothing as long as nobody is there.
    pub fn watch_server(&self, is_anybody_there: bool) -> Vec<String> {
        let Some(kept) = &self.kept else { return Vec::new() };
        // nobody turns it off or chooses another folder meanwhile
        let _only = lock(&self.changes_kept);
        let (folder, beside, trouble) = {
            let kept = lock(kept);
            (kept.folder.clone(), kept.beside.clone(), kept.problem.clone())
        };
        let Some((folder, reader)) = folder else {
            // nobody would see it in the window either: there it looks as if this PC had never kept any
            let why = trouble.filter(|_| is_anybody_there);
            return why.into_iter().filter(|why| lock(&self.told).insert(why.clone())).collect();
        };
        let keeps = beside.look();
        let problem = match &keeps {
            Some(keeps) => keeps.problem.clone(),
            // it would begin anew there, without any of the other PCs, and look as if all was well
            None if !folder.join(crate::host::SETTINGS).exists() => Some(NO_FOLDER.into()),
            None => beside.neighbour.start(&folder, &reader).err(),
        };
        let mut kept = lock(kept);
        // drives can take a moment after the PC has started
        let lasts = problem.is_some() && problem == kept.problem;
        kept.problem = problem;
        if !is_anybody_there {
            return Vec::new();
        }
        let pcs = keeps.iter().flat_map(|x| &x.pcs);
        let mut now: BTreeSet<String> = pcs.filter_map(|x| Some(about(&x.name, x.warning.as_ref()?))).collect();
        if let Some(why) = kept.problem.as_ref().filter(|_| lasts) {
            now.insert(format!("Your other PCs can't be backed up to this PC. {why}"));
        }
        let mut told = lock(&self.told);
        let news = now.difference(&told).cloned().collect();
        *told = now;
        news
    }
    /// For whoever looks after updates. `is_free`: nobody uses Furl on this PC just now.
    pub fn seen(&self, time: u64, is_free: bool) -> Seen {
        let keeps = self.keeps();
        let of_servers = lock(&self.abouts).values().map(|x| x.2).max().unwrap_or(0);
        // whoever gets files back needs the service as well, and the installer would end his window
        let is_backing_up = match &*self.service() {
            Ok(service) => service.is_read() || service.states().iter().any(|x| x.progress.is_some()),
            Err(_) => false,
        };
        let is_making = lock(&self.bench).sticks.making.is_some();
        let now = self.wants_update.load(Relaxed);
        // somebody may be in the middle of a new backup, unless it is he who wants the update
        let has_window = lock(&self.asked).is_some_and(|x| x.elapsed() < Duration::from_secs(60));
        let is_nearly_idle = is_free && !is_backing_up && !is_making;
        Seen {
            time,
            is_nearly_idle,
            newest: keeps.as_ref().map_or(0, |x| x.newest).max(of_servers),
            always: self.kept.as_ref().is_some_and(|x| lock(x).store.updates_itself()),
            now,
            is_idle: is_nearly_idle && !keeps.is_some_and(|x| x.is_busy) && (now || !has_window),
        }
    }
    pub fn note_update(&self, update: Option<Update>) {
        // whoever wanted it can read why it didn't work, and try again
        if update.as_ref().is_none_or(|x| x.why.is_some()) {
            self.wants_update.store(false, Relaxed);
        }
        *lock(&self.update) = update;
    }
    fn update_itself(&self, on: bool) -> Answer {
        let Some(kept) = &self.kept else { return Answer::No("Furl Backup can't do that here.".into()) };
        let done = lock(kept).store.set_updates_itself(on);
        done.map_or_else(|e| Answer::No(in_words(&StoreTrouble::Disk(e))), |()| Answer::Done)
    }
    /// Asks the servers that this PC is connected to how they are. Nobody has to wait for that.
    pub fn ask_servers(&self) {
        let ways: Vec<Way> = match &*self.service() {
            Ok(service) => service.ways().values().cloned().collect(),
            Err(_) => return,
        };
        for way in &ways {
            let last = lock(&self.abouts).get(&way.fingerprint).map(|x| x.0);
            if last.is_none_or(|last| last.elapsed() >= ASK_AGAIN) {
                let (about, program) = crate::network::about(way);
                let how = match (&about, program) {
                    (Some(_), _) => "answers",
                    (None, 0) => "doesn't answer",
                    (None, _) => "has another version of Furl Backup, and the two don't understand each other",
                };
                log::note_change(&way.fingerprint, &format!("the backup server at {} {how}", way.address));
                lock(&self.abouts).insert(way.fingerprint.clone(), (Instant::now(), about, program));
            }
        }
        lock(&self.abouts).retain(|x, _| ways.iter().any(|way| way.fingerprint == *x));
    }
    fn keeps(&self) -> Option<Keeps> {
        let (folder, beside) = {
            let kept = lock(self.kept.as_ref()?);
            (kept.folder.clone()?.0, kept.beside.clone())
        };
        Some(beside.look().unwrap_or_else(|| {
            let problem = self.kept.as_ref().and_then(|x| lock(x).problem.clone());
            Keeps {
                folder: folder.to_string_lossy().into_owned(),
                problem: Some(problem.unwrap_or_else(|| "The backup server is starting.".into())),
                ..Default::default()
            }
        }))
    }
    fn keep_for_others(&self, folder: Option<String>, who: &str) -> Answer {
        let Some(kept) = &self.kept else { return Answer::No(NO_SERVER.into()) };
        let _only = lock(&self.changes_kept);
        let beside = lock(kept).beside.clone();
        let folder = match folder.map(PathBuf::from) {
            Some(folder) if !is_whole(&folder) => {
                return Answer::No("Choose a folder for the backups of your other PCs.".into());
            }
            // Nobody else may change anything in the folder of the server. So that is never a whole drive, or a folder that has other things in it.
            Some(folder) if folder.parent().is_none() || has_other_things(&folder) => Some(folder.join("Furl Backups")),
            folder => folder,
        };
        let folder = folder.map(|x| (x, who.to_string()));
        let done = match &folder {
            Some((folder, reader)) => beside.neighbour.start(folder, reader),
            None => beside.neighbour.stop(),
        };
        beside.forget();
        let mut kept = lock(kept);
        let done =
            done.and_then(|()| kept.store.save_kept(folder.as_ref()).map_err(|e| in_words(&StoreTrouble::Disk(e))));
        if done.is_ok() {
            (kept.folder, kept.problem) = (folder, None);
        }
        done.map_or_else(Answer::No, |()| Answer::Done)
    }
    /// Windows is, and not only the service. After `end`.
    pub fn note_shutdown(&self, number: Option<u32>) {
        if let Ok(service) = &*self.service() {
            service.note_shutdown(number);
        }
    }
    /// The PC is shutting down.
    pub fn end(&self) {
        if let Ok(service) = &mut *self.service() {
            service.end();
        }
    }
    fn way(&self, fingerprint: &str) -> Result<Way, String> {
        let service = self.service();
        let way = service.as_ref().map_err(|why| why.clone())?.ways().get(fingerprint).cloned();
        way.ok_or_else(|| "This PC isn't connected to the backup server any more.".into())
    }
    /// Of the backup that somebody wants to continue, see `Profile::owner`. Or why that can't be, in words for people.
    fn whose(&self, profile: &Profile, pc: &str, file: &str) -> Result<u128, String> {
        const GONE: &str = "This backup isn't there any more.";
        let found = match &profile.target {
            Target::Folder(_) if !is_name(pc) || !is_name(file) => None,
            Target::Folder(folder) => existing::look_at(folder, pc, file, &StopToken::new()),
            Target::Server { fingerprint, .. } => {
                let found = network::existing(&self.way(fingerprint)?, &[], Some(file), &StopToken::new());
                found.map_err(|e| e.to_string())?.pop()
            }
        };
        match found {
            Some((x, _)) if !x.refused.is_empty() => Err(x.refused),
            Some((_, Some(mark))) => Ok(mark.owner),
            _ => Err(GONE.into()),
        }
    }
    /// As in `Profile::owner`, of all jobs on this PC.
    fn owners(&self) -> Vec<u128> {
        self.service().as_ref().map_or(Vec::new(), |x| x.states().iter().map(|x| x.profile.owner).collect())
    }
    fn service(&self) -> MutexGuard<'_, Result<Service, String>> {
        lock(&self.service)
    }
    /// The same as `tick`, for the service. If no backup can be made at all people hear that as well, once: with the window closed nobody would know.
    pub fn news(&self, now: Now) -> Vec<String> {
        match self.tick(now) {
            Ok(mut news) => {
                news.extend(now.is_anybody_there.then(|| self.news_of_sticks()).flatten());
                news
            }
            Err(why) if now.is_anybody_there && lock(&self.said).insert(why.clone()) => vec![why],
            Err(_) => Vec::new(),
        }
    }
    /// What the service does every few seconds. Returns what people should hear now.
    pub fn tick(&self, now: Now) -> Result<Vec<String>, String> {
        let mut service = self.service();
        let service = service.as_mut().map_err(|why| why.clone())?;
        let news = service.tick(now, &local_date).map_err(|e| in_words(&StoreTrouble::Disk(e)));
        *lock(&self.problem) = news.as_ref().err().cloned();
        let news = news?;
        let states = service.states();
        let in_words = |(id, news)| {
            let x = states.iter().find(|x| x.profile.id == id)?;
            let name = &x.profile.name;
            let trouble = match news {
                News::Trouble(trouble) => trouble,
                News::Missed => {
                    return Some(format!(
                        "Changes on this PC were missed in earlier backups of \"{name}\". The newest one has read everything, so it's complete."
                    ));
                }
                // no names of files: they may belong to somebody else
                News::Damaged => {
                    return Some(format!(
                        "Part of the backup \"{name}\" is damaged. Open Furl Backup to see which files that is about and what you can do."
                    ));
                }
            };
            let since = x.progress.and(x.past?.began);
            Some(news_of(name, trouble, since, now.time))
        };
        Ok(news.into_iter().filter_map(in_words).collect())
    }
    fn drives(&self) -> Vec<Drive> {
        let mut known = lock(&self.drives);
        match &*known {
            Some((when, all)) if when.elapsed() < DRIVES_LAST => all.clone(),
            _ => known.insert((Instant::now(), (self.around.drives)())).1.clone(),
        }
    }
    /// The code of a server that somebody has typed here. Nobody else has to wait meanwhile.
    fn connect(&self, address: &str, code: &str) -> Answer {
        let Some(code) = Code::typed(code) else {
            return Answer::No("This can't be the code. It has 8 letters and digits, such as K7QF-2MXR.".into());
        };
        let address = address.trim();
        let address = match address.parse::<IpAddr>() {
            Ok(number) => SocketAddr::new(number, PORT).to_string(),
            Err(_) if address.contains(':') => address.into(),
            Err(_) => format!("{address}:{PORT}"),
        };
        let _only = lock(&self.connecting);
        // A server knows this PC by its key. With another one it would take it for a new PC, and the backups that are there would be out of reach.
        let (known, pc) = match &*self.service() {
            Err(why) => return Answer::No(why.clone()),
            Ok(service) => (service.ways().values().next().cloned(), service.pc().to_string()),
        };
        let (key, me) = match &known {
            Some(way) => (way.key.clone(), Identity::open(&way.key, &way.certificate)),
            None => {
                let key = format!("Furl Backup {:016x}", some_number() as u64);
                let made = Identity::make(&key);
                (key, made)
            }
        };
        let me = match me {
            Ok(me) => me,
            Err(e) => return Answer::No(e.to_string()),
        };
        let done = pair_with(&address, &me, &code, &pc).and_then(|fingerprint| {
            let certificate = me.certificate().to_vec();
            let way = Way { address, fingerprint, key: key.clone(), certificate };
            self.service().as_mut().map_err(|why| why.clone())?.know(way).map_err(|why| refused(&why))
        });
        match done {
            Ok(()) => Answer::Done,
            Err(why) => {
                if known.is_none() {
                    _ = Identity::delete(&key);
                }
                Answer::No(why)
            }
        }
    }
    fn disconnect(&self, fingerprint: &str) -> Answer {
        let _only = lock(&self.connecting);
        let mut service = self.service();
        let service = match &mut *service {
            Ok(service) => service,
            Err(why) => return Answer::No(why.clone()),
        };
        let key = service.ways().get(fingerprint).map(|x| x.key.clone());
        let done = service.forget(fingerprint);
        // Nobody knows this PC by its key any more. So it gets a new one the next time, which is what people need after somebody has taken over their PC.
        if let Some(key) = key.filter(|key| done.is_ok() && service.ways().values().all(|x| x.key != *key)) {
            _ = Identity::delete(&key);
        }
        answer(done)
    }
}
impl Desk for Office {
    fn look(&self, may_change: bool) -> View {
        // before anybody has to wait for the service
        *lock(&self.asked) = Some(Instant::now());
        self.look_for_icon(may_change)
    }
    fn look_for_icon(&self, may_change: bool) -> View {
        let (drives, keeps, now) = (self.drives(), self.keeps(), time());
        let update = lock(&self.update).clone();
        let sticks = lock(&self.bench).sticks.clone();
        let updates_itself = self.kept.as_ref().is_some_and(|x| lock(x).store.updates_itself());
        match &*self.service() {
            Err(why) => {
                let problem = Some(why.clone());
                View { problem, keeps, may_change, update, updates_itself, sticks, ..Default::default() }
            }
            Ok(service) => {
                let states = service.states();
                let is_any_running = states.iter().any(|x| x.progress.is_some());
                View {
                    problem: lock(&self.problem).clone(),
                    pc: service.pc().into(),
                    backups: states.iter().map(|x| backup(x, is_any_running, now)).collect(),
                    servers: servers(service, &lock(&self.abouts)),
                    drives,
                    update,
                    updates_itself,
                    keeps,
                    sticks,
                    may_change,
                }
            }
        }
    }
    fn is_his(&self, id: u32, who: &str) -> bool {
        let service = self.service();
        let all = service.as_ref().map(|x| x.states()).unwrap_or_default();
        all.iter().any(|x| x.profile.id == id && x.profile.reader == who)
    }
    fn to_read(&self, id: u32, who: &str, patience: Duration) -> furl_engine::Result<(Far, Reading)> {
        let until = Instant::now() + FOR_A_PLACE;
        let (way, name, reading) = loop {
            let found = match &*self.service() {
                Ok(service) => service.to_read(id, who),
                Err(why) => return Err(Error::new(Errc::Unsupported, why.clone(), "")),
            };
            match found {
                Ok(found) => break found,
                Err((_, true)) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                Err((why, _)) => return Err(Error::new(Errc::Unsupported, why, "")),
            }
        };
        // the server can take its time, and nobody else has to wait for it
        let far = crate::network::to_read(&way, &name, patience, &reading.stop())?;
        log::note_change(&format!("read {id}"), &format!("\"{}\" is opened to be read", reading.name()));
        Ok((far, reading))
    }
    fn act(&self, command: Command, who: &str) -> Answer {
        match command {
            Command::Connect { address, code } => return self.connect(&address, &code),
            Command::Disconnect { fingerprint } => return self.disconnect(&fingerprint),
            Command::KeepForOthers { folder } => return self.keep_for_others(folder, who),
            Command::FindServers => return Answer::Found((self.around.servers)(LISTEN)),
            Command::UpdateNow => {
                self.wants_update.store(true, Relaxed);
                return Answer::Done;
            }
            Command::UpdateItself { on } => return self.update_itself(on),
            Command::FindUsb => {
                let all = self.stays().and_then(|stays| (self.around.usb_drives)(&stays));
                return all.map_or_else(Answer::No, Answer::Usb);
            }
            Command::MakeStick { to } => return self.make_stick(to),
            Command::StopStick => {
                lock(&self.bench).stop.stop();
                return Answer::Done;
            }
            Command::ForgetStick { made } => return self.forget_stick(made),
            Command::SignIn { folder, user, password } => {
                let done = (self.around.sign_in)(Path::new(&folder), &user, &password);
                return done.map_or_else(Answer::No, |()| Answer::Done);
            }
            Command::History { id } => {
                return match &*self.service() {
                    Ok(service) => Answer::History(service.history(id)),
                    Err(why) => Answer::No(why.clone()),
                };
            }
            Command::FindExisting { at } => {
                let folder = match &at {
                    Target::Folder(folder) => folder.clone(),
                    Target::Server { fingerprint, .. } => {
                        let own = self.owners();
                        let found = self.way(fingerprint).and_then(|way| {
                            network::existing(&way, &own, None, &StopToken::new()).map_err(|e| e.to_string())
                        });
                        let all = |x: Vec<(Existing, _)>| x.into_iter().map(|x| x.0).collect();
                        return found.map_or_else(Answer::No, |x| Answer::Existing(all(x)));
                    }
                };
                if let Some(pc) = (self.around.is_closed)(&folder) {
                    return Answer::SignIn { pc };
                }
                let own = self.owners();
                return Answer::Existing(existing::look_in(&folder, &own, &StopToken::new()));
            }
            Command::SetRule { .. }
            | Command::Invite
            | Command::StopInviting
            | Command::Forget { .. }
            | Command::Restore { .. }
            | Command::ConnectNewPc { .. }
            | Command::EndReading { .. }
            | Command::ListVersions { .. }
            | Command::DeleteVersions { .. }
            | Command::DeleteBackup { .. }
            | Command::Confirm { .. } => {
                let kept = self.kept.as_ref().map(lock).filter(|x| x.folder.is_some());
                // some of these take a while, and nobody else has to wait for that
                let Some(beside) = kept.map(|x| x.beside.clone()) else { return Answer::No(NO_SERVER.into()) };
                return beside.neighbour.act(command);
            }
            _ => {}
        }
        // that can take half a minute if the other PC is off, and nobody else has to wait for it
        if let Command::Set(profile) | Command::Continue { profile, .. } = &command
            && let Some(pc) = profile.paths().find_map(self.around.is_closed)
        {
            return Answer::SignIn { pc };
        }
        // that can take a while as well
        let found = match &command {
            Command::Continue { profile, pc, file } => match self.whose(profile, pc, file) {
                Ok(owner) => owner,
                Err(why) => return Answer::No(why),
            },
            _ => 0,
        };
        let mut service = self.service();
        let service = match &mut *service {
            Ok(service) => service,
            Err(why) => return Answer::No(why.clone()),
        };
        match command {
            Command::Continue { mut profile, pc, file } => {
                if service.states().iter().any(|x| x.profile.owner == found) {
                    return Answer::No("This backup belongs to another backup on this PC.".into());
                }
                (profile.id, profile.owner, profile.job) = (service.free_id(), found, some_number() as u64 | 1);
                (profile.pc, profile.file, profile.reader) = (pc, file, who.into());
                profile.takes_over = true;
                answer(service.continue_one(*profile))
            }
            Command::BackUpNow { id } if service.back_up_now(id) => Answer::Done,
            Command::BackUpAndKeep { id } if service.back_up_and_keep(id) => Answer::Done,
            Command::BackUpNow { .. } | Command::BackUpAndKeep { .. } => {
                Answer::No("This backup isn't there any more.".into())
            }
            Command::Stop { id } => {
                service.stop(id);
                Answer::Done
            }
            Command::Set(mut profile) => {
                if profile.id == 0 {
                    // whoever asks doesn't get to say whose archive that is
                    (profile.id, profile.owner) = (service.free_id(), some_number());
                    (profile.job, profile.takes_over) = (some_number() as u64 | 1, false);
                    profile.file = profile.name.clone();
                    profile.reader = who.into();
                }
                answer(service.set(*profile))
            }
            Command::Remove { id } => answer(service.remove(id)),
            _ => Answer::No("Furl Backup can't do that yet.".into()),
        }
    }
}
/// Whether there is something in this folder, and it isn't that of a server.
fn has_other_things(folder: &Path) -> bool {
    let is_empty = std::fs::read_dir(folder).map_or(true, |mut x| x.next().is_none());
    !is_empty && !folder.join(crate::host::SETTINGS).exists()
}
fn lock<T>(x: &Mutex<T>) -> MutexGuard<'_, T> {
    x.lock().unwrap_or_else(PoisonError::into_inner)
}
pub(crate) fn some_number() -> u128 {
    let mut some = [0; 16];
    // Windows always has some, and without them nothing here would be safe
    furl_engine::base::system::crypto::random(&mut some).expect("Windows has no random numbers");
    u128::from_le_bytes(some)
}

// ---- in words

const NO_SERVER: &str = "This PC doesn't keep backups for other PCs.";
const NO_FOLDER: &str = "The folder with their backups isn't there any more. If it's on another drive, connect that drive. Otherwise, turn \"Keep backups for other PCs\" off and on again.";

const FOLDER_FORGOTTEN: &str = "Your other PCs can't be backed up to this PC, because Furl Backup can't read which folder their backups are in. Turn on \"Keep backups for other PCs\" again and choose the same folder.";

/// `since`: when this one began, if it is going on.
fn news_of(name: &str, trouble: Trouble, since: Option<u64>, now: u64) -> String {
    let what = match trouble {
        Trouble::Missing { .. } if since.is_some_and(|x| now.saturating_sub(x) >= MISSING) => {
            let days = now.saturating_sub(since.unwrap_or(now)) / DAY;
            return format!(
                "The backup \"{name}\" has been running for {days} days. Open Furl Backup to see how far it is. If it doesn't get any further, stop it and start it again."
            );
        }
        Trouble::Failed => format!("The backup \"{name}\" has failed several times."),
        Trouble::Missing { since: None } => format!("The backup \"{name}\" has never worked so far."),
        Trouble::Missing { since: Some(since) } => {
            format!("The backup \"{name}\" is {} days old.", now.saturating_sub(since) / DAY)
        }
    };
    format!("{what} Open Furl Backup to see why.")
}
/// Always the same as long as nothing else has happened.
fn about(pc: &str, warning: &Warning) -> String {
    match warning {
        Warning::Missing { .. } => format!(
            "There has been no backup of {pc} for more than a week. Check that it's turned on and connected to your network."
        ),
        Warning::Unusual { backup, is_less, .. } => {
            let what = if *is_less {
                format!("More than half of the files are gone from the backup \"{backup}\" of {pc}.")
            } else {
                format!("Unusually many files have changed in the backup \"{backup}\" of {pc}.")
            };
            format!(
                "{what} If you don't know why, check that PC for ransomware. All old versions stay until you say that it's fine."
            )
        }
        Warning::Full => format!(
            "{pc} has used up its space on this PC, so it isn't backed up any more. Open Furl Backup to give it more space."
        ),
        Warning::Damaged { backup, .. } => {
            format!("Something is wrong with the backup \"{backup}\" of {pc}. Open Furl Backup to see what.")
        }
        Warning::Untidy { backup, .. } => {
            format!("Old versions of the backup \"{backup}\" of {pc} can't be deleted. Open Furl Backup to see why.")
        }
    }
}

fn in_words(why: &StoreTrouble) -> String {
    match why {
        StoreTrouble::Profiles(Unreadable::Newer) => {
            "The settings are from a newer version of Furl Backup, so nothing is backed up. Please install the newest version.".into()
        }
        StoreTrouble::Profiles(Unreadable::Damaged) => {
            "The settings of Furl Backup are damaged, so nothing is backed up. The backups you have are still there. To start again, rename the folder %ProgramData%\\Furl Backup, restart this PC and set up your backups again. Give them new names, as the old ones are taken. If this PC keeps backups for other PCs, turn that on again and choose the same folder.".into()
        }
        StoreTrouble::Disk(e) => format!("Furl Backup can't read or write its settings, so nothing is backed up: {e}"),
    }
}
fn refused(why: &Refusal) -> String {
    match why {
        Refusal::No(why) => (*why).into(),
        Refusal::Folder(why) => why.to_string(),
        Refusal::Store(why) => in_words(why),
    }
}
fn answer(done: Result<(), Refusal>) -> Answer {
    done.map_or_else(|why| Answer::No(refused(&why)), |()| Answer::Done)
}
/// Returns the fingerprint of the server.
fn pair_with(address: &str, me: &Identity, code: &Code, pc: &str) -> Result<String, String> {
    let nowhere = || "This PC can't find the backup server on the network.".to_string();
    let mut done = Err(nowhere());
    for place in address.to_socket_addrs().map_err(|_| nowhere())? {
        match pair(place, me, code, pc) {
            Ok(fingerprint) => return Ok(to_text(&fingerprint)),
            Err(e) => {
                done = Err(e.to_string());
                // it was there, and the code has only so many tries
                if e.code != Errc::NotFound {
                    break;
                }
            }
        }
    }
    done
}

// ---- to be seen

/// `is_behind`: one is going on, this one or another.
fn backup(x: &service::State, is_behind: bool, now: u64) -> Backup {
    let Profile { id: _, often, paused, target, .. } = x.profile;
    let new = Past::default();
    let past = x.past.unwrap_or(&new);
    // what is said about the last one goes for its own place
    let is_there = past.good.is_some() && past.had_one_at(&target.place());
    let report = match x.last {
        Some(Last::Good(report)) if is_there => Some(&**report),
        _ => None,
    };
    let state = match (x.progress, x.last) {
        (Some(far), _) => State::Running(far),
        _ if x.is_waiting => State::Waiting,
        _ if *paused => State::Paused,
        (_, last) if past.failed != 0 || x.trouble.is_some() => {
            let why = match last {
                Some(Last::Failed(why)) => why.clone(),
                // none was even tried for days
                _ if past.failed == 0 && is_behind => {
                    "Another backup has been running for days, and this one waits for it.".into()
                }
                _ if past.failed == 0 => "Your PC was on battery. Plug it in, or click \"Back up now\".".into(),
                _ => String::new(),
            };
            State::Failed { why, trouble: x.trouble }
        }
        _ if !is_there => State::New,
        _ => State::Good,
    };
    let archive = match target {
        Target::Folder(folder) if is_there => Some(archive_in(folder, x.profile)),
        _ => None,
    };
    Backup {
        profile: x.profile.clone(),
        state,
        last_good: past.good,
        versions: report.and_then(|x| x.versions),
        size: report.map(|x| x.size),
        next: if *paused { None } else { past.next(often, now, &local_date) },
        skipped: report.map(|x| x.skipped.clone()).unwrap_or_default(),
        unread: report.map_or(0, |x| x.skipped_count),
        links: report.map(|x| x.links.clone()).unwrap_or_default(),
        unfollowed: report.map_or(0, |x| x.links_count),
        archive: archive.map(|x| x.to_string_lossy().into_owned()),
        is_on_server: is_there && matches!(target, Target::Server { .. }),
        may_stop: true,
        // the server tests it, but what a backup has found there people hear here as well
        test: x.tested.map(|tested| test(tested, x.testing)).or_else(|| {
            let why = report?.damage.clone()?;
            Some(Test { flaw: Some(Flaw { why, ..Flaw::default() }), ..Test::default() })
        }),
        read: report.filter(|x| x.unread != 0).map(|x| x.on_drives.saturating_sub(x.unread)),
        missed_some: changes::IS_TRUSTED && report.is_some_and(|x| x.missed != 0),
        wants_restart: x.wants_restart && report.is_some(),
    }
}
fn test(x: &Tested, now: Option<(How, HowFar)>) -> Test {
    let running = now.map(|(how, far)| Testing {
        every_file: how == How::EveryFile,
        percent: (far.done as f64 * 100.0 / far.total.max(1) as f64).min(100.0) as u32,
    });
    Test { every_file: x.every_file, read: x.read, running, flaw: x.flaw.clone() }
}
/// As people call them: that is in the backups that go there, and otherwise there is only the address.
fn servers(service: &Service, abouts: &BTreeMap<String, (Instant, Option<About>, u32)>) -> Vec<Server> {
    let names: BTreeMap<String, String> = service
        .states()
        .iter()
        .filter_map(|x| match &x.profile.target {
            Target::Server { fingerprint, name } => Some((fingerprint.clone(), name.clone())),
            Target::Folder(_) => None,
        })
        .collect();
    let all = service.ways().values().map(|x| Server {
        name: names
            .get(&x.fingerprint)
            .cloned()
            .unwrap_or_else(|| x.address.rsplit_once(':').map_or(&x.address[..], |(host, _)| host).into()),
        fingerprint: x.fingerprint.clone(),
        free: abouts.get(&x.fingerprint).and_then(|x| Some(x.1?.free)),
        keep: abouts.get(&x.fingerprint).and_then(|x| Some(x.1?.keep)),
    });
    all.collect()
}
/// The drives of this PC that somebody could want to back up. No network drives: the service has none of those that people have connected.
pub fn drives() -> Vec<Drive> {
    const FIXED: u32 = 3;
    let all = unsafe { GetLogicalDrives() };
    let system = std::env::var("SystemDrive").unwrap_or_default();
    let mut drives = Vec::new();
    for letter in (0..26u8).filter(|i| all >> i & 1 != 0).map(|i| (b'A' + i) as char) {
        let root = format!("{letter}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
        let (mut label, mut kind, mut size, mut free) = ([0; 64], [0; 32], 0, 0);
        let is_there = unsafe {
            use std::ptr::null_mut;
            GetDriveTypeW(wide.as_ptr()) == FIXED
                && GetVolumeInformationW(
                    wide.as_ptr(),
                    label.as_mut_ptr(),
                    label.len() as u32,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    kind.as_mut_ptr(),
                    kind.len() as u32,
                ) != 0
                && GetDiskFreeSpaceExW(wide.as_ptr(), null_mut(), &mut size, &mut free) != 0
        };
        if !is_there {
            continue;
        }
        let text = |x: &[u16]| String::from_utf16_lossy(x.split(|c| *c == 0).next().unwrap_or(x));
        // Windows makes shadow copies of these alone, and a pool lies on no disk of its own
        let as_image = ["NTFS", "ReFS"].contains(&&text(&kind)[..]) && disk_of(Path::new(&root)).is_ok();
        let is_system = root.trim_end_matches('\\').eq_ignore_ascii_case(&system);
        drives.push(Drive { label: text(&label), used: size.saturating_sub(free), size, is_system, as_image, root });
    }
    drives
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::What;

    /// Damage that a backup has found on a server is no secret in the window either.
    #[test]
    fn damage_on_a_server() {
        let to = Target::Server { fingerprint: "ab".into(), name: "Attic".into() };
        let profile = Profile::new(1, 1, "B", What::Files(vec![]), to);
        let past = Past { good: Some(95 * DAY), began: Some(95 * DAY), ..Default::default() };
        for damage in [None, Some("It's damaged.".to_string())] {
            let last = Last::Good(Box::new(crate::job::Report { damage: damage.clone(), ..Default::default() }));
            let state = service::State {
                profile: &profile,
                past: Some(&past),
                last: Some(&last),
                progress: None,
                is_waiting: false,
                wants_restart: false,
                trouble: None,
                tested: None,
                testing: None,
            };
            let shown = backup(&state, false, 96 * DAY).test.and_then(|x| x.flaw).map(|x| x.why);
            assert_eq!(shown, damage);
        }
    }
    /// Whoever wants to continue a backup hears what is wrong with its folder, and nothing about settings.
    #[test]
    fn a_folder_that_cannot_be_used() {
        let why = std::io::Error::new(std::io::ErrorKind::InvalidInput, "E:\\Old is a link.");
        assert_eq!(answer(Err(Refusal::Folder(why))), Answer::No("E:\\Old is a link.".into()));
    }
    #[test]
    fn one_that_takes_days() {
        let (now, missing) = (100 * DAY, Trouble::Missing { since: Some(95 * DAY) });
        assert!(news_of("A", missing, Some(96 * DAY), now).contains("running for 4 days"));
        assert!(news_of("A", missing, Some(99 * DAY), now).contains("5 days old"));
        assert!(news_of("A", missing, None, now).contains("5 days old"));
        assert!(news_of("A", Trouble::Failed, Some(96 * DAY), now).contains("failed several times"));
        // the one that waits for it says so, and not that the PC was on battery
        let profile = Profile::new(1, 1, "B", What::Files(vec![]), Target::Folder("".into()));
        let past = Past { good: Some(95 * DAY), began: Some(95 * DAY), ..Default::default() };
        let state = service::State {
            profile: &profile,
            past: Some(&past),
            last: None,
            progress: None,
            is_waiting: false,
            wants_restart: false,
            trouble: Some(missing),
            tested: None,
            testing: None,
        };
        for (is_behind, says) in [(true, "waits for it"), (false, "battery")] {
            let state = backup(&state, is_behind, now).state;
            assert!(matches!(&state, State::Failed { why, .. } if why.contains(says)), "{state:?}");
        }
    }
}
