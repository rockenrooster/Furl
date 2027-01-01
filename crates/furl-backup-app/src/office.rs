//! The service as the window sees it: what there is to show, and what becomes of what people want. Whoever calls `act` has found out before that they may (`pipe`).
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use furl_backup::{Code, Identity, pair, to_text};
use furl_engine::{Errc, disk_of, local_date};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};

use crate::keeper::Now;
use crate::model::{Answer, Backup, Command, Drive, Server, State, View};
use crate::network::{PORT, Way};
use crate::pipe::Desk;
use crate::profile::{Profile, Target, Unreadable};
use crate::run::archive_in;
use crate::service::{self, Last, Refusal, Service};
use crate::store::Trouble as StoreTrouble;
use crate::when::{Past, Trouble};

/// Nobody connects a drive more often than that, and to ask for them can take a while.
const DRIVES_LAST: Duration = Duration::from_secs(10);

/// The time as the engine counts it: 100 ns each since 1601.
pub fn time() -> u64 {
    const UNTIL_1970: u64 = 11_644_473_600;
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    UNTIL_1970 * 10_000_000 + (since.as_nanos() / 100) as u64
}

pub struct Office {
    /// Or why there is none, in words for people.
    service: Mutex<Result<Service, String>>,
    find_drives: fn() -> Vec<Drive>,
    drives: Mutex<Option<(Instant, Vec<Drive>)>>,
    /// Only one key for this PC, also if somebody connects to two servers at once.
    connecting: Mutex<()>,
}
impl Office {
    /// `find_drives`: `drives`. Tests stay away from real ones.
    pub fn new(service: Result<Service, StoreTrouble>, find_drives: fn() -> Vec<Drive>) -> Self {
        let service = Mutex::new(service.map_err(|why| in_words(&why)));
        Self { service, find_drives, drives: Mutex::default(), connecting: Mutex::default() }
    }
    fn service(&self) -> MutexGuard<'_, Result<Service, String>> {
        lock(&self.service)
    }
    /// What the service does every few seconds. Returns what people should hear now: the name of a backup, and what is wrong with it.
    pub fn tick(&self, now: Now) -> Result<Vec<(String, Trouble)>, String> {
        let mut service = self.service();
        let service = service.as_mut().map_err(|why| why.clone())?;
        let news = service.tick(now, &local_date).map_err(|e| in_words(&StoreTrouble::Disk(e)))?;
        let name = |id| service.states().iter().find(|x| x.profile.id == id).map(|x| x.profile.name.clone());
        Ok(news.into_iter().filter_map(|(id, trouble)| Some((name(id)?, trouble))).collect())
    }
    fn drives(&self) -> Vec<Drive> {
        let mut known = lock(&self.drives);
        match &*known {
            Some((when, all)) if when.elapsed() < DRIVES_LAST => all.clone(),
            _ => known.insert((Instant::now(), (self.find_drives)())).1.clone(),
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
        let drives = self.drives();
        let now = time();
        match &*self.service() {
            Err(why) => View { problem: Some(why.clone()), may_change, ..Default::default() },
            Ok(service) => View {
                problem: None,
                pc: service.pc().into(),
                backups: service.states().iter().map(|x| backup(x, service.pc(), now)).collect(),
                servers: servers(service),
                drives,
                keeps: None,
                may_change,
            },
        }
    }
    fn act(&self, command: Command) -> Answer {
        match command {
            Command::Connect { address, code } => return self.connect(&address, &code),
            Command::Disconnect { fingerprint } => return self.disconnect(&fingerprint),
            _ => {}
        }
        let mut service = self.service();
        let service = match &mut *service {
            Ok(service) => service,
            Err(why) => return Answer::No(why.clone()),
        };
        match command {
            Command::BackUpNow { id } if service.back_up_now(id) => Answer::Done,
            Command::BackUpNow { .. } => Answer::No("This backup isn't there any more.".into()),
            Command::Stop { id } => {
                service.stop(id);
                Answer::Done
            }
            Command::Set(mut profile) => {
                if profile.id == 0 {
                    // whoever asks doesn't get to say whose archive that is
                    (profile.id, profile.owner) = (service.free_id(), some_number());
                    profile.file = profile.name.clone();
                }
                answer(service.set(*profile))
            }
            Command::Remove { id } => answer(service.remove(id)),
            _ => Answer::No("This PC doesn't keep backups for other PCs.".into()),
        }
    }
}
fn lock<T>(x: &Mutex<T>) -> MutexGuard<'_, T> {
    x.lock().unwrap_or_else(PoisonError::into_inner)
}
fn some_number() -> u128 {
    let mut some = [0; 16];
    // Windows always has some, and without them nothing here would be safe
    furl_engine::base::system::crypto::random(&mut some).expect("Windows has no random numbers");
    u128::from_le_bytes(some)
}

// ---- in words

fn in_words(why: &StoreTrouble) -> String {
    match why {
        StoreTrouble::Profiles(Unreadable::Newer) => {
            "The settings are from a newer version of Furl Backup, so nothing is backed up. Please install the newest version.".into()
        }
        StoreTrouble::Profiles(Unreadable::Damaged) => {
            "The settings of Furl Backup are damaged, so nothing is backed up. The backups you have are still there.".into()
        }
        StoreTrouble::Disk(e) => format!("Furl Backup can't read or write its settings, so nothing is backed up: {e}"),
    }
}
fn refused(why: &Refusal) -> String {
    match why {
        Refusal::No(why) => (*why).into(),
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

fn backup(x: &service::State, pc: &str, now: u64) -> Backup {
    let Profile { id: _, often, paused, target, .. } = x.profile;
    let new = Past::default();
    let past = x.past.unwrap_or(&new);
    let report = match x.last {
        Some(Last::Good(report)) => Some(report),
        _ => None,
    };
    let state = match (x.progress, x.last) {
        (Some((done, total)), _) => State::Running { done, total },
        _ if x.is_waiting => State::Waiting,
        _ if *paused => State::Paused,
        (_, last) if past.failed != 0 || x.trouble.is_some() => {
            let why = if let Some(Last::Failed(why)) = last { why.clone() } else { String::new() };
            State::Failed { why, trouble: x.trouble }
        }
        _ if past.good.is_none() => State::New,
        _ => State::Good,
    };
    let archive = match target {
        Target::Folder(folder) if past.good.is_some() => Some(archive_in(folder, pc, x.profile)),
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
        archive: archive.map(|x| x.to_string_lossy().into_owned()),
    }
}
/// As people call them: that is in the backups that go there, and otherwise there is only the address.
fn servers(service: &Service) -> Vec<Server> {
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
        free: None,
        keep: None,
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
