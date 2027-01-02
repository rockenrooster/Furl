//! This PC as the one that keeps the backups of others, for as long as its process runs. That has few rights, as all that it hears comes from the network: it can only write to the folder with the backups, and its own settings lie in there as well.
//!
//! It looks after the backups: old versions go by the rule of the owner, every backup is tested when it is new and then once a month, and the owner hears of whatever is wrong.
use std::cell::Cell;
use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use furl_backup::{
    About, Held, Identity, News, Pc as KnownPc, Server, Strange, from_text, is_manual, listen, suspects_without,
    to_text, unusual, versions_in,
};
use furl_engine::archive::io::IN_USE;
use furl_engine::{Errc, Error, Keep, Progress, StopToken, Version, local_date, stay_awake};
use serde_json::{Value, json};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

use crate::log;
use crate::model::{Answer, Command, Deletion, Keeps, Pc, Stored, StoredVersion, View, Warning};
use crate::office::{some_number, time};
use crate::pipe::Desk;
use crate::profile::{CHOOSE_A_RULE, goes_by_date, keep_from_json, keep_to_json};
use crate::store;
use crate::tested::every_file;
use crate::when::DAY;

/// In the folder with the backups.
pub(crate) const SETTINGS: &str = "Furl Backup Server.json";
/// The code of `Server::invite` works for so long.
const CODE_LASTS: Duration = Duration::from_secs(10 * 60);
/// So long does a PC get to finish what it adds, before old versions go.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
const TEST_AGAIN: u64 = 30 * DAY;
/// Some people only want a backup once a week.
const MISSING: u64 = 8 * DAY;
/// A PC that reads a backup isn't disturbed by the deletion of old versions. But after so many days it is, or somebody who has taken over a PC could fill the disk like that.
const READERS_GET: u64 = 7 * DAY;
/// The window asks every second, and with many PCs it takes a moment to look into all folders.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
const UNREADABLE: &str =
    "Its newest version can't be read, so nothing more is added or deleted. The older ones are still there.";

/// Whoever adds or reads goes first, and the owner can come back.
const NOT_NOW: &str =
    "Somebody is adding to this backup or reading it right now, so nothing was deleted. Please try again later.";
const HAS_CHANGED: &str = "This backup has changed in the meantime. Please look at it once more.";
/// A test of the same backup, or what is being deleted as the service ends, gets so long to stop.
const TO_STOP: Duration = Duration::from_secs(15);

/// What has to be there after the next start. Backups are called like their files, from the folder with all backups on: "Laptop/Daily.furl".
#[derive(Clone, PartialEq, Debug)]
struct Settings {
    /// What the key of this server is called in the key store, and the certificate for it.
    key: String,
    certificate: Vec<u8>,
    keep: Keep,
    /// Bytes for each PC, 0 for no limit.
    limit: u64,
    /// The last version of a backup that the owner has looked at.
    confirmed: BTreeMap<String, u32>,
    /// Versions that the owner has to look at although nothing is strange about themselves, see `furl_backup::suspects_without`.
    suspects: BTreeMap<String, Vec<(u32, Strange)>>,
    /// When a backup was tested, and whether it was good.
    tested: BTreeMap<String, (u64, bool)>,
}
impl Settings {
    fn write(&self) -> String {
        let (certificate, keep) = (store::digits(&self.certificate), keep_to_json(&self.keep));
        let suspect = |x: &(u32, Strange)| json!([x.0, x.1 == Strange::FilesAreGone]);
        let suspects = self.suspects.iter().map(|(name, all)| (name.clone(), all.iter().map(suspect).collect()));
        let suspects: serde_json::Map<String, Value> = suspects.collect();
        let all = json!({
            "version": 1, "suspects": suspects, "key": self.key, "certificate": certificate, "keep": keep, "limit": self.limit, "confirmed": self.confirmed, "tested": self.tested,
        });
        format!("{all:#}\n")
    }
    /// None if anything is missing or not known: old versions are deleted by what stands in here.
    fn read(text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok().filter(|v: &Value| v["version"] == 1)?;
        let confirmed = |(name, v): (&String, &Value)| Some((name.clone(), v.as_u64()?.try_into().ok()?));
        let suspect = |v: &Value| {
            let why = if v.get(1)?.as_bool()? { Strange::FilesAreGone } else { Strange::MuchIsNew };
            Some((v.get(0)?.as_u64()?.try_into().ok()?, why))
        };
        let suspects = |(name, v): (&String, &Value)| {
            Some((name.clone(), v.as_array()?.iter().map(suspect).collect::<Option<_>>()?))
        };
        let tested = |(name, v): (&String, &Value)| Some((name.clone(), (v.get(0)?.as_u64()?, v.get(1)?.as_bool()?)));
        Some(Self {
            key: v["key"].as_str()?.into(),
            certificate: store::bytes(v["certificate"].as_str()?)?,
            keep: keep_from_json(&v["keep"])?,
            limit: v["limit"].as_u64()?,
            confirmed: v["confirmed"].as_object()?.iter().map(confirmed).collect::<Option<_>>()?,
            // the first ones didn't have that
            suspects: match v.get("suspects") {
                Some(v) => v.as_object()?.iter().map(suspects).collect::<Option<_>>()?,
                None => BTreeMap::new(),
            },
            tested: v["tested"].as_object()?.iter().map(tested).collect::<Option<_>>()?,
        })
    }
}

#[derive(Default)]
struct Seen {
    /// Until when it works, and for whose backups if it is not for any new PC. `true`: a new PC gets them.
    code: Option<(String, Instant, Option<(String, bool)>)>,
    /// Backups of which nothing is deleted until the owner says that this version is fine.
    held: BTreeMap<String, (u32, Strange)>,
    /// Backups that somebody has to look at, and why.
    damaged: BTreeMap<String, String>,
    /// Those whose old versions can't be deleted, and why.
    untidy: BTreeMap<String, String>,
    /// Folders of PCs that have used up their limit, and since when.
    full: BTreeMap<PathBuf, u64>,
    tidied: Option<u64>,
    /// Since when old versions of these are only there because a PC reads the backup.
    put_off: BTreeMap<String, u64>,
    /// What the folders had in them, and when somebody looked.
    pcs: Option<(Instant, Vec<(KnownPc, Vec<Held>)>)>,
    /// Why nobody can come in any more.
    problem: Option<String>,
    /// The newest version of each backup that the log knows of.
    written: BTreeMap<String, Option<u64>>,
    deletion: Option<Deletion>,
    /// Which one is being tested, and what ends that.
    testing: Option<(PathBuf, StopToken)>,
}
pub struct Host {
    me: Weak<Host>,
    folder: PathBuf,
    server: Arc<Server>,
    settings: Mutex<Settings>,
    seen: Mutex<Seen>,
    /// The service ends.
    stop: StopToken,
}
impl Host {
    /// Keeps the backups of others in this folder from now on, or goes on with it. `door`: where they come in. An error is in words for people.
    pub fn open(folder: &Path, door: TcpListener) -> Result<Arc<Self>, String> {
        let path = folder.join(SETTINGS);
        let settings =
            match store::read(&path).map_err(|e| format!("The folder with the backups can't be read: {e}"))? {
                // Nobody begins anew by himself: all PCs would have to be connected again, and the rule would be another one.
                Some(text) => Settings::read(&text).ok_or_else(|| {
                    format!("\"{SETTINGS}\" in the folder with the backups is damaged, or from a newer Furl Backup. Nothing is added or deleted there.")
                })?,
                None => first_settings(&path)?,
            };
        let me = Identity::open(&settings.key, &settings.certificate).map_err(|e| {
            format!("This PC doesn't have the key for these backups, perhaps because they come from another PC ({e}). To go on with them here, delete \"{SETTINGS}\" in their folder and connect your other PCs again.")
        })?;
        let server = Server::new(folder);
        server.set_limits(limit_of(&settings), Default::default());
        // what the last test has found is still so
        let damaged = settings.tested.iter().filter(|x| !x.1.1);
        let damaged = damaged.map(|x| (x.0.clone(), "The last test found damage in it.".into())).collect();
        let (settings, seen) = (Mutex::new(settings), Mutex::new(Seen { damaged, ..Default::default() }));
        let (folder, stop) = (folder.into(), StopToken::new());
        let host = Arc::new_cyclic(|me| Self { me: me.clone(), folder, server, settings, seen, stop });
        host.say();
        let its = host.clone();
        let listens = move || {
            let why = listen(&door, &Arc::new(me), &its.server);
            log::note(&format!("nobody can connect any more, {why}"));
            lock(&its.seen).problem = Some(format!("Other PCs can't connect any more: {why}. Please restart this PC."));
        };
        std::thread::Builder::new().name("furl server".into()).spawn(listens).map_err(|e| e.to_string())?;
        Ok(host)
    }
    /// Tells other PCs how much room there is, and how long versions stay.
    fn say(&self) {
        self.server.say(About { free: free_in(&self.folder), keep: lock(&self.settings).keep });
    }
    /// What a backup is called in the settings.
    fn name_of(&self, archive: &Path) -> String {
        let name = archive.strip_prefix(&self.folder).unwrap_or(archive);
        name.components().map(|x| x.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
    }
    /// All PCs and their backups, as they were a moment ago.
    fn pcs(&self) -> Vec<(KnownPc, Vec<Held>)> {
        if let Some((when, all)) = &lock(&self.seen).pcs
            && when.elapsed() < LOOK_AGAIN
        {
            return all.clone();
        }
        let all: Vec<_> = self.look_into_folders();
        lock(&self.seen).pcs = Some((Instant::now(), all.clone()));
        all
    }
    fn look_into_folders(&self) -> Vec<(KnownPc, Vec<Held>)> {
        let one = |pc: KnownPc| {
            let backups = self.server.backups_of(&pc).unwrap_or_default();
            (pc, backups)
        };
        self.server.pcs().unwrap_or_default().into_iter().map(one).collect()
    }
    /// Changes the settings, or nothing at all if they can't be written.
    fn change(&self, change: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let mut settings = lock(&self.settings);
        let mut new = settings.clone();
        change(&mut new);
        if new != *settings {
            let failed = |e: std::io::Error| format!("The settings of the backup server can't be saved: {e}");
            store::write(&self.folder.join(SETTINGS), &new.write()).map_err(failed)?;
            *settings = new;
        }
        Ok(())
    }

    /// Does what there is to do now and then. Once a minute is often enough, and it can take hours.
    pub fn look_after(&self, time: u64, stop: &StopToken) {
        self.say();
        self.forget_what_is_gone();
        let pcs = self.look_into_folders();
        self.write_down(&pcs);
        self.hear(&pcs, time);
        let all: Vec<&Held> = pcs.iter().flat_map(|x| &x.1).collect();
        let is_over = |last: Option<u64>, wait: u64| {
            last.is_none_or(|last| time.saturating_sub(last) >= wait || last > time.saturating_add(DAY))
        };
        let tidied = lock(&self.seen).tidied;
        if is_over(tidied, DAY) {
            lock(&self.seen).tidied = Some(time);
            for x in &all {
                // The damage may be in the newer versions only, and then the old ones are the good ones. They stay until the owner has seen that.
                let is_damaged = lock(&self.seen).damaged.contains_key(&self.name_of(&x.archive));
                if !is_damaged && !stop.stopped() {
                    self.tidy(&x.archive, time, stop);
                }
            }
        }
        // One that was never tested comes first, and then the one that has waited longest. Without any version there is nothing to test.
        let when = |x: &Held| lock(&self.settings).tested.get(&self.name_of(&x.archive)).map(|x| x.0);
        let next = all.iter().filter(|x| x.last.is_some()).map(|x| (when(x), x)).min_by_key(|x| x.0);
        if let Some((last, next)) = next.filter(|_| !stop.stopped())
            && is_over(last, TEST_AGAIN)
        {
            self.test(&next.archive, time, stop);
        }
    }
    /// For the log: what the other PCs have saved since the last time.
    fn write_down(&self, pcs: &[(KnownPc, Vec<Held>)]) {
        let free = free_in(&self.folder) / 1_000_000_000;
        log::note_change("pcs", &format!("keeps the backups of {} PCs", pcs.len()));
        for x in pcs.iter().flat_map(|x| &x.1) {
            let name = self.name_of(&x.archive);
            let last = match x.last.and_then(local_date) {
                Some([_, month, day, hour, minute]) => {
                    format!("a version from {month:02}-{day:02} {hour:02}:{minute:02}")
                }
                // the first one is going on, or has broken off
                None => "no complete version yet".into(),
            };
            let size = x.size / 1_000_000;
            // the room on the disk changes all the time, and by itself that's no news
            if lock(&self.seen).written.insert(name.clone(), x.last) != Some(x.last) {
                log::note(&format!("\"{name}\" has {last}, {size} MB in all, {free} GB are free"));
            }
        }
    }
    /// If somebody deletes an archive, and the PC begins a new one of this name, that is another one: it was never tested, and nobody has looked at any of its versions.
    fn forget_what_is_gone(&self) {
        let is_there = |name: &String| !self.folder.join(name).try_exists().is_ok_and(|x| !x);
        // if that can't be written, as when the whole drive is gone, all of it stays
        _ = self.change(|x| {
            x.confirmed.retain(|name, _| is_there(name));
            x.suspects.retain(|name, _| is_there(name));
            x.tested.retain(|name, _| is_there(name));
        });
        let mut seen = lock(&self.seen);
        seen.held.retain(|name, _| is_there(name));
        seen.damaged.retain(|name, _| is_there(name));
        seen.untidy.retain(|name, _| is_there(name));
        seen.put_off.retain(|name, _| is_there(name));
    }
    fn hear(&self, pcs: &[(KnownPc, Vec<Held>)], time: u64) {
        let mut seen = lock(&self.seen);
        // a PC that could save something since then has room again
        for (pc, backups) in pcs {
            if let Some(last) = backups.iter().filter_map(|x| x.last).max() {
                seen.full.retain(|folder, since| *folder != pc.folder || last < *since);
            }
        }
        for news in self.server.news() {
            let (archive, why) = match news {
                // with the last try the code is gone, and the window shows that
                News::WrongCode { left } => {
                    log::note(&format!("somebody has typed a wrong code, {left} tries are left"));
                    continue;
                }
                // and this one shows it as long as it goes on
                News::Reader { folder } => {
                    log::note(&format!("somebody with a code can read the backups of {}", self.name_of(&folder)));
                    continue;
                }
                News::HandedOver { folder } => {
                    log::note(&format!(
                        "a new PC has the backups of {} now, and the old one is refused",
                        self.name_of(&folder)
                    ));
                    continue;
                }
                News::Full { folder } => {
                    log::note_change(&self.name_of(&folder), &format!("{} has no room left", self.name_of(&folder)));
                    seen.full.insert(folder, time);
                    continue;
                }
                News::Refused { archive, why } => (
                    archive,
                    format!(
                        "The PC has sent something that Furl Backup never sends, so somebody may have hacked it. The backups are as they were. {why}"
                    ),
                ),
                News::Stuck { archive } => (archive, UNREADABLE.into()),
            };
            let name = self.name_of(&archive);
            // a PC that somebody has taken over could fill the log with these
            log::note_change(&name, &format!("\"{name}\", {why}"));
            seen.damaged.insert(name, why);
        }
    }
    fn tidy(&self, archive: &Path, time: u64, stop: &StopToken) {
        let name = self.name_of(archive);
        let ((confirmed, suspects), keep) = (self.looked_at(&name), lock(&self.settings).keep);
        let since = lock(&self.seen).put_off.get(&name).copied();
        let spares_readers = since.is_none_or(|since| time.saturating_sub(since) < READERS_GET);
        let done = self.server.tidy(archive, &keep, confirmed, &suspects, PATIENCE, spares_readers, time, stop);
        match &done {
            Ok(x) if !x.gone.is_empty() => log::note(&format!("\"{name}\", old versions are deleted, {:?}", x.gone)),
            Ok(x) if x.put_off => log::note(&format!("\"{name}\", somebody reads it, so old versions stay for now")),
            Ok(x) => x
                .held
                .iter()
                .for_each(|why| log::note(&format!("\"{name}\", all old versions stay because of {why:?}"))),
            Err(e) => log::note(&format!("\"{name}\", old versions can't be deleted, {e}")),
        }
        let mut seen = lock(&self.seen);
        if done.is_ok() {
            seen.untidy.remove(&name);
        }
        match &done {
            Ok(done) if done.put_off => _ = seen.put_off.entry(name.clone()).or_insert(time),
            Ok(_) => _ = seen.put_off.remove(&name),
            Err(_) => {}
        }
        match done {
            Ok(done) => match done.held {
                Some(held) => _ = seen.held.insert(name, held),
                None => _ = seen.held.remove(&name),
            },
            Err(e) if is_for_later(&e) => {}
            Err(e) if e.code == Errc::Corrupt => _ = seen.damaged.insert(name, format!("{UNREADABLE} {e}")),
            Err(e) => _ = seen.untidy.insert(name, e.to_string()),
        }
    }
    /// Unpacks every file of every version, and compares it with its checksum.
    fn test(&self, archive: &Path, time: u64, stop: &StopToken) {
        let (began, own, is_over) = (Instant::now(), StopToken::new(), Mutex::new(false));
        lock(&self.seen).testing = Some((archive.into(), own.clone()));
        let found = std::thread::scope(|scope| {
            // it also ends if somebody wants to delete some of these versions
            scope.spawn(|| {
                while !*lock(&is_over) && !own.cancelled() {
                    if stop.cancelled() {
                        own.stop();
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
            let found = every_file(archive, None, &own);
            *lock(&is_over) = true;
            found
        });
        lock(&self.seen).testing = None;
        let flaw = match found {
            Err(e) if is_for_later(&e) => return,
            Err(e) => Some(format!("A test of this backup failed: {e}")),
            Ok(found) => found.map(|x| match (&x.files[..], x.count) {
                ([(path, _), ..], 1) if x.why.is_empty() => format!("A test has found damage in {path}."),
                ([(path, _), ..], n) if x.why.is_empty() => {
                    format!("A test has found damage in {path} and {} more.", n - 1)
                }
                _ => x.why,
            }),
        };
        let (name, is_good) = (self.name_of(archive), flaw.is_none());
        let how = flaw.as_ref().map_or("all of it is good", |why| why);
        log::note(&format!("\"{name}\" was tested for {} s, {how}", began.elapsed().as_secs()));
        if let Some(why) = flaw {
            lock(&self.seen).damaged.insert(name.clone(), why);
        }
        let note = |x: &mut Settings| _ = x.tested.insert(name.clone(), (time, is_good));
        // If that can't be written it is tested again after the next start. But not every minute, as that can take hours and no other one would ever be tested.
        if self.change(note).is_err() {
            note(&mut lock(&self.settings));
        }
    }

    // ---- what the owner deletes

    /// The last version of a backup that he has looked at, and those after it that nobody takes for good.
    fn looked_at(&self, name: &str) -> (u32, Vec<(u32, Strange)>) {
        let settings = lock(&self.settings);
        let suspects = settings.suspects.get(name).cloned().unwrap_or_default();
        (settings.confirmed.get(name).copied().unwrap_or(0), suspects)
    }
    fn unusual_in(&self, name: &str, versions: &[Version]) -> Vec<(u32, Strange)> {
        let (confirmed, suspects) = self.looked_at(name);
        unusual(versions, confirmed, &suspects)
    }
    fn list_versions(&self, fingerprint: &str) -> Result<Vec<Stored>, String> {
        let pc = self.pc(fingerprint)?;
        let one = |x: Held| {
            let (backup, size) = (called(&x), x.size);
            let versions = match versions_in(&x.archive) {
                Ok(versions) => versions,
                Err(e) if is_for_later(&e) => {
                    let why = "This backup is in use right now. Please try again later.".into();
                    return Stored { backup, size, why, ..Stored::default() };
                }
                Err(e) => return Stored { backup, size, why: e.to_string(), ..Stored::default() },
            };
            let unusual = self.unusual_in(&self.name_of(&x.archive), &versions);
            let version = |v: &Version| StoredVersion {
                number: v.number,
                at: v.created,
                files: v.files,
                bytes: v.bytes,
                read: v.read,
                added: v.added,
                left_out: v.left_out,
                is_manual: is_manual(v),
                is_unusual: unusual.iter().any(|x| x.0 == v.number),
            };
            Stored { backup, size, versions: versions.iter().map(version).collect(), why: String::new() }
        };
        Ok(self.server.backups_of(&pc).map_err(|e| e.to_string())?.into_iter().map(one).collect())
    }
    fn archive_of(&self, fingerprint: &str, backup: &str) -> Result<PathBuf, String> {
        let all = self.server.backups_of(&self.pc(fingerprint)?).map_err(|e| e.to_string())?;
        let found = all.into_iter().find(|x| called(x) == backup);
        Ok(found.ok_or("This backup isn't there any more.")?.archive)
    }
    /// A test only reads, and begins again by itself.
    fn end_test_of(&self, archive: &Path) {
        let is_going = || lock(&self.seen).testing.clone().filter(|x| x.0 == archive);
        let until = Instant::now() + TO_STOP;
        while let Some((_, stop)) = is_going().filter(|_| Instant::now() < until) {
            stop.stop();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// Comes back as soon as nothing is in the way any more, or with what is. The rest goes on by itself.
    fn delete_versions(&self, fingerprint: String, backup: String, numbers: Vec<u32>) -> Result<(), String> {
        let (archive, host) = (self.archive_of(&fingerprint, &backup)?, self.me.upgrade().ok_or("The service ends.")?);
        let name = self.name_of(&archive);
        let versions = versions_in(&archive).map_err(|e| in_words(&e))?;
        if numbers.is_empty() || !numbers.iter().all(|n| versions.iter().any(|v| v.number == *n)) {
            return Err(HAS_CHANGED.into());
        }
        if versions.iter().all(|v| numbers.contains(&v.number)) {
            return Err("Keep at least one version, or delete the whole backup.".into());
        }
        {
            let mut seen = lock(&self.seen);
            if seen.deletion.as_ref().is_some_and(|x| x.failed.is_none()) {
                return Err("Other versions are being deleted right now. Please try again when that's done.".into());
            }
            seen.deletion = Some(Deletion { fingerprint, backup, percent: 0, failed: None });
        }
        let (say, hear) = channel();
        let work = move || {
            stay_awake(true);
            let has_begun = Cell::new(false);
            let begins = || {
                // before anything goes: the good versions must never be without this
                let versions = versions_in(&archive)?;
                let (suspects, unusual) = (host.looked_at(&name).1, host.unusual_in(&name, &versions));
                let mut new = suspects_without(&versions, &numbers, &unusual, &suspects);
                // if they stay after all, they are as suspicious as before; the next time leaves out what is gone
                new.extend(suspects.iter().filter(|x| numbers.contains(&x.0)));
                host.change(|x| _ = x.suspects.insert(name.clone(), new))
                    .map_err(|why| Error::new(Errc::Io, why, ""))?;
                has_begun.set(true);
                _ = say.send(Ok(()));
                Ok(())
            };
            let tell = |p: &Progress| {
                let percent = (p.bytes_done as f64 / p.bytes_total.max(1) as f64 * 100.0).min(100.0) as u32;
                lock(&host.seen).deletion.iter_mut().for_each(|x| x.percent = percent);
            };
            host.end_test_of(&archive);
            let done = host.server.delete_versions(&archive, &numbers, begins, Some(&tell), &host.stop);
            let done = done.map_err(|e| in_words(&e));
            stay_awake(false);
            let how = done.as_ref().err().map_or(String::new(), |why| format!(", and can't, {why}"));
            log::note(&format!("\"{name}\", deletes the versions {numbers:?}, as its owner wants{how}"));
            // so the warning is about what is there now
            let held = versions_in(&archive).map(|x| host.unusual_in(&name, &x).into_iter().next());
            let mut seen = lock(&host.seen);
            match held {
                Ok(Some(held)) => _ = seen.held.insert(name, held),
                Ok(None) => _ = seen.held.remove(&name),
                Err(_) => {}
            }
            (seen.pcs, seen.tidied) = (None, None);
            let last = seen.deletion.take();
            if let Err(why) = done {
                // whoever has asked for it still waits for the first word
                if has_begun.get() {
                    seen.deletion = last.map(|x| Deletion { failed: Some(why), ..x });
                } else {
                    _ = say.send(Err(why));
                }
            }
        };
        let started = std::thread::Builder::new().name("furl delete".into()).spawn(work);
        if let Err(e) = started {
            lock(&self.seen).deletion = None;
            return Err(e.to_string());
        }
        hear.recv().unwrap_or_else(|_| Err("The service ends.".into()))
    }
    fn delete_backup(&self, fingerprint: &str, backup: &str, versions: u32) -> Result<(), String> {
        let archive = self.archive_of(fingerprint, backup)?;
        let name = self.name_of(&archive);
        // one that can't be read can go all the same
        if versions_in(&archive).is_ok_and(|x| x.len() != versions as usize) {
            return Err(HAS_CHANGED.into());
        }
        self.end_test_of(&archive);
        // The PC may begin a new one at once, and nobody has looked at that or tested it. What is suspected stays until this one is gone: without that, good versions would go if it can't be deleted.
        let (confirmed, tested) = {
            let settings = lock(&self.settings);
            (settings.confirmed.get(&name).copied(), settings.tested.get(&name).copied())
        };
        self.change(|x| {
            x.confirmed.remove(&name);
            x.tested.remove(&name);
        })?;
        let done = self.server.delete_backup(&archive).map_err(|e| in_words(&e));
        // if that can't be written, people only hear of something once more
        _ = self.change(|x| {
            if done.is_ok() {
                x.suspects.remove(&name);
                return;
            }
            x.confirmed.extend(confirmed.map(|n| (name.clone(), n)));
            x.tested.extend(tested.map(|t| (name.clone(), t)));
        });
        let how = done.as_ref().err().map_or(String::new(), |why| format!(", and can't, {why}"));
        log::note(&format!("\"{name}\", deletes all of it, as its owner wants{how}"));
        if done.is_ok() {
            let mut seen = lock(&self.seen);
            seen.held.remove(&name);
            seen.damaged.remove(&name);
            seen.untidy.remove(&name);
            seen.put_off.remove(&name);
        }
        done
    }
    /// Before the service ends. What is being deleted stops, and the archive is fine.
    pub fn end(&self) {
        self.stop.stop();
        let until = Instant::now() + TO_STOP;
        while Instant::now() < until && lock(&self.seen).deletion.as_ref().is_some_and(|x| x.failed.is_none()) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The worst that there is to say about a PC.
    fn warning(&self, pc: &KnownPc, backups: &[Held], time: u64) -> Option<Warning> {
        let seen = lock(&self.seen);
        // somebody may have encrypted the files on that PC
        let held = |x: &Held| {
            let (version, why) = *seen.held.get(&self.name_of(&x.archive))?;
            let is_less = why == Strange::FilesAreGone;
            Some(Warning::Unusual {
                backup: called(x),
                version,
                is_less,
                archive: Some(x.archive.display().to_string()),
            })
        };
        let damaged = |x: &Held| {
            let why = seen.damaged.get(&self.name_of(&x.archive))?.clone();
            Some(Warning::Damaged { backup: called(x), why })
        };
        if let Some(warning) = backups.iter().find_map(held).or_else(|| backups.iter().find_map(damaged)) {
            return Some(warning);
        }
        if seen.full.contains_key(&pc.folder) {
            return Some(Warning::Full);
        }
        // none if nobody knows, or if there was never any
        let since = backups.iter().filter_map(|x| x.last).max().map_or(0, |last| time.saturating_sub(last));
        if since > MISSING {
            return Some(Warning::Missing { days: (since / DAY) as u32 });
        }
        let untidy = |x: &Held| {
            let why = seen.untidy.get(&self.name_of(&x.archive))?.clone();
            Some(Warning::Untidy { backup: called(x), why })
        };
        backups.iter().find_map(untidy)
    }
    fn keeps(&self) -> Keeps {
        let (now, all, readers) = (time(), self.pcs(), self.server.readers());
        let pc = |(pc, backups): &(KnownPc, Vec<Held>)| Pc {
            name: pc.folder.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            fingerprint: to_text(&pc.fingerprint),
            backups: backups.len() as u32,
            size: backups.iter().map(|x| x.size).sum(),
            last: backups.iter().filter_map(|x| x.last).max(),
            is_read: readers.contains(&pc.folder),
            warning: self.warning(pc, backups, now),
        };
        let pcs: Vec<Pc> = all.iter().map(pc).collect();
        let nobody_can_look =
            || Some(format!("The folder with the backups can't be read: {}", self.server.pcs().err()?));
        let (deletion, problem, code) = {
            let seen = lock(&self.seen);
            (
                seen.deletion.clone(),
                seen.problem.clone().or_else(nobody_can_look),
                seen.code.clone().filter(|_| self.server.is_inviting()),
            )
        };
        let settings = lock(&self.settings);
        // all of them, or people would rely on one that nobody has tested
        let tested = all.iter().flat_map(|x| &x.1).map(|x| settings.tested.get(&self.name_of(&x.archive)));
        let tested = tested.collect::<Option<Vec<_>>>().and_then(|all| {
            let oldest = all.iter().map(|x| x.0).min()?;
            Some((oldest, all.iter().filter(|x| !x.1).count() as u32))
        });
        Keeps {
            folder: self.folder.to_string_lossy().into_owned(),
            problem,
            used: pcs.iter().map(|x| x.size).sum(),
            free: free_in(&self.folder),
            keep: settings.keep,
            limit: settings.limit,
            pcs,
            code_for: code.as_ref().and_then(|x| Some(x.2.as_ref()?.0.clone())),
            code_hands_over: code.as_ref().and_then(|x| x.2.as_ref()).is_some_and(|x| x.1),
            code: code.map(|(code, until, _)| (code, until.saturating_duration_since(Instant::now()).as_secs() as u32)),
            tested,
            // an update would break that off
            is_busy: self.server.is_busy() || deletion.as_ref().is_some_and(|x| x.failed.is_none()),
            newest: self.server.newest(),
            deletion,
        }
    }
    /// Somebody has looked at this backup.
    fn confirm(&self, fingerprint: &str, backup: &str, version: u32) -> Result<(), String> {
        let all = self.look_into_folders();
        let pc = all.iter().find(|x| to_text(&x.0.fingerprint) == fingerprint);
        let is_it = |x: &&Held| x.archive.file_stem().is_some_and(|x| x.to_string_lossy() == backup);
        let found = pc.and_then(|x| x.1.iter().find(is_it)).ok_or("This backup isn't there any more.")?;
        let name = self.name_of(&found.archive);
        if version == 0 {
            lock(&self.seen).damaged.remove(&name);
        } else {
            // only what has been looked at, and another one may have come meanwhile
            if lock(&self.seen).held.get(&name).is_none_or(|x| x.0 != version) {
                return Err(HAS_CHANGED.into());
            }
            self.change(|x| _ = x.confirmed.insert(name.clone(), version))?;
            lock(&self.seen).held.remove(&name);
        }
        // if something else is wrong with it, that comes up within a minute, and not tomorrow
        lock(&self.seen).tidied = None;
        Ok(())
    }
    fn invite(&self) -> Result<(), String> {
        let code = self.server.invite().map_err(|e| e.to_string())?;
        lock(&self.seen).code = Some((code.to_string(), Instant::now() + CODE_LASTS, None));
        Ok(())
    }
    /// The PC itself, or why not.
    fn pc(&self, fingerprint: &str) -> Result<KnownPc, String> {
        let all = self.server.pcs().map_err(|e| e.to_string())?;
        let found = all.into_iter().find(|x| to_text(&x.fingerprint) == fingerprint);
        found.ok_or_else(|| "This PC isn't there any more.".into())
    }
    fn restore(&self, fingerprint: String) -> Result<(), String> {
        let code = self.server.invite_reader(&self.pc(&fingerprint)?).map_err(|e| e.to_string())?;
        lock(&self.seen).code = Some((code.to_string(), Instant::now() + CODE_LASTS, Some((fingerprint, false))));
        Ok(())
    }
    fn connect_new_pc(&self, fingerprint: String) -> Result<(), String> {
        let code = self.server.invite_successor(&self.pc(&fingerprint)?).map_err(|e| e.to_string())?;
        lock(&self.seen).code = Some((code.to_string(), Instant::now() + CODE_LASTS, Some((fingerprint, true))));
        Ok(())
    }
    fn set_rule(&self, keep: Keep, limit: u64) -> Result<(), String> {
        if !goes_by_date(&keep) {
            return Err(CHOOSE_A_RULE.into());
        }
        self.change(|x| (x.keep, x.limit) = (keep, limit))?;
        self.server.set_limits(limit_of(&lock(&self.settings)), Default::default());
        lock(&self.seen).full.clear();
        self.say();
        Ok(())
    }
}
impl Desk for Host {
    fn look(&self, may_change: bool) -> View {
        View { keeps: Some(self.keeps()), may_change, ..Default::default() }
    }
    fn act(&self, command: Command, _: &str) -> Answer {
        let done = match command {
            Command::ListVersions { fingerprint } => {
                return self.list_versions(&fingerprint).map_or_else(Answer::No, Answer::Stored);
            }
            Command::DeleteVersions { fingerprint, backup, versions } => {
                self.delete_versions(fingerprint, backup, versions)
            }
            Command::DeleteBackup { fingerprint, backup, versions } => {
                self.delete_backup(&fingerprint, &backup, versions)
            }
            Command::SetRule { keep, limit } => self.set_rule(keep, limit),
            Command::Invite => self.invite(),
            Command::StopInviting => {
                self.server.stop_inviting();
                Ok(())
            }
            Command::Forget { fingerprint } => match from_text(&fingerprint) {
                Some(fingerprint) => self.server.forget(&fingerprint).map_err(|e| e.to_string()),
                None => Err("This PC isn't there any more.".into()),
            },
            Command::Restore { fingerprint } => self.restore(fingerprint),
            Command::ConnectNewPc { fingerprint } => self.connect_new_pc(fingerprint),
            Command::EndReading { fingerprint } => self.pc(&fingerprint).map(|pc| self.server.end_reading(&pc.folder)),
            Command::Confirm { fingerprint, backup, version } => self.confirm(&fingerprint, &backup, version),
            _ => Err("The backup server can't do that.".into()),
        };
        // whoever has changed something wants to see it at once
        lock(&self.seen).pcs = None;
        done.map_or_else(Answer::No, |()| Answer::Done)
    }
}

/// What people call a backup.
fn called(x: &Held) -> String {
    x.archive.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}
/// Why nothing was deleted.
fn in_words(e: &Error) -> String {
    if IN_USE.contains(&e.os_code) { NOT_NOW.into() } else { e.to_string() }
}
/// It isn't the archive that is wrong.
fn is_for_later(e: &Error) -> bool {
    e.code == Errc::Cancelled || IN_USE.contains(&e.os_code)
}
fn limit_of(settings: &Settings) -> Option<u64> {
    Some(settings.limit).filter(|x| *x != 0)
}
fn first_settings(path: &Path) -> Result<Settings, String> {
    let key = format!("Furl Backup Server {:016x}", some_number() as u64);
    let settings = Settings {
        certificate: Identity::make(&key).map_err(|e| e.to_string())?.certificate().to_vec(),
        key,
        keep: Keep { days: 7, weeks: 4, months: 12, ..Default::default() },
        limit: 0,
        confirmed: BTreeMap::new(),
        suspects: BTreeMap::new(),
        tested: BTreeMap::new(),
    };
    store::write(path, &settings.write()).map_err(|e| {
        _ = Identity::delete(&settings.key);
        format!("Nothing can be written to the folder for the backups: {e}")
    })?;
    Ok(settings)
}
fn free_in(folder: &Path) -> u64 {
    let wide: Vec<u16> = folder.to_string_lossy().encode_utf16().chain([0]).collect();
    let (mut free, none) = (0, std::ptr::null_mut());
    if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, none, none) } != 0 { free } else { 0 }
}
fn lock<T>(x: &Mutex<T>) -> MutexGuard<'_, T> {
    x.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_read_as_they_were_written() {
        let settings = Settings {
            key: "k".into(),
            certificate: vec![0, 1, 255],
            keep: Keep { days: 7, ..Default::default() },
            limit: 1 << 40,
            confirmed: BTreeMap::from([("Büro/a.furl".into(), 7)]),
            suspects: BTreeMap::from([(
                "Büro/a.furl".into(),
                vec![(9, Strange::MuchIsNew), (12, Strange::FilesAreGone)],
            )]),
            tested: BTreeMap::from([("Büro/a.furl".into(), (5, false))]),
        };
        let text = settings.write();
        assert_eq!(Settings::read(&text), Some(settings));
        let good: Value = serde_json::from_str(&text).unwrap();
        for name in good.as_object().unwrap().keys() {
            let mut v = good.clone();
            v.as_object_mut().unwrap().remove(name);
            // old versions wait for the owner, so without it nothing is taken for good that isn't
            assert_eq!(Settings::read(&v.to_string()).is_some(), name == "suspects", "without {name}");
        }
        for (name, other) in [
            ("version", json!(2)),
            ("keep", json!([0, 0, 0, 0, 0])),
            ("keep", json!([5, 0, 0, 0, 0])),
            ("certificate", json!("abc")),
        ] {
            let mut v = good.clone();
            v[name] = other;
            assert_eq!(Settings::read(&v.to_string()), None, "{name}");
        }
    }
}
