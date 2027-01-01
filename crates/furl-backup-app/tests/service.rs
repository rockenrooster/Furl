//! The service with the real program and a pretended clock. No shadow copies and no real drives.
#![cfg(windows)]
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use furl_backup_app::keeper::Now;
use furl_backup_app::log;
use furl_backup_app::profile::{Profile, Target, What};
use furl_backup_app::service::{Last, Refusal, Service};
use furl_backup_app::store::Store;
use furl_backup_app::when::{DAY, HOUR, MINUTE, Often, Trouble};
use furl_engine::{StopToken, open};

const START: u64 = 1000 * DAY;

/// A folder that goes with this.
struct Room(PathBuf);
impl Room {
    fn new(name: &str) -> Self {
        let room = std::env::temp_dir().join(format!("furl-backup-service-{name}-{}", std::process::id()));
        for folder in ["Work", "settings"] {
            fs::create_dir_all(room.join(folder)).unwrap();
        }
        fs::write(room.join("Work/a.txt"), "text").unwrap();
        Self(room)
    }
    fn service(&self, time: u64) -> Service {
        self.with(Path::new(env!("CARGO_BIN_EXE_FurlBackup")), time)
    }
    fn with(&self, program: &Path, time: u64) -> Service {
        Service::new(Store::new(&self.0.join("settings")), program, "PC", false, START + time).unwrap()
    }
    fn profile(&self, id: u32, name: &str) -> Profile {
        let (what, to) = (What::Files(vec![self.0.join("Work")]), Target::Folder(self.0.join("to")));
        Profile { often: Often::Hours(24), keep: None, ..Profile::new(id, id.into(), name, what, to) }
    }
    fn versions(&self, name: &str) -> usize {
        let archive = self.0.join("to/PC").join(format!("{name}.furl"));
        open(&archive, "", &StopToken::new()).map_or(0, |a| a.info().versions.len())
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn tick(service: &mut Service, time: u64) -> Vec<(u32, Trouble)> {
    service.tick(Now { time: START + time, on_for: DAY, on_battery: false, is_anybody_there: true }, &|_| None).unwrap()
}
/// Until nothing is going on, while the clock stands still.
fn finish(service: &mut Service, time: u64) -> Vec<(u32, Trouble)> {
    let (began, mut news) = (Instant::now(), tick(service, time));
    while service.states().iter().any(|x| x.progress.is_some()) {
        assert!(began.elapsed() < Duration::from_secs(60), "it never ends");
        std::thread::sleep(Duration::from_millis(5));
        news.extend(tick(service, time));
    }
    news
}

#[test]
fn backups_come_by_themselves() {
    let room = Room::new("whole");
    let mut service = room.service(0);
    assert!(finish(&mut service, 0).is_empty() && service.states().is_empty());
    service.set(room.profile(1, "Daily")).unwrap();
    service.set(room.profile(2, "Other")).unwrap();
    // one after the other, and then not before tomorrow
    assert!(finish(&mut service, 0).is_empty());
    assert_eq!((room.versions("Daily"), room.versions("Other")), (1, 1));
    finish(&mut service, 23 * HOUR);
    assert_eq!(room.versions("Daily"), 1);
    // also by a service that has just started
    drop(service);
    let mut service = room.service(DAY);
    assert_eq!(service.states().len(), 2);
    finish(&mut service, DAY);
    assert_eq!((room.versions("Daily"), room.versions("Other")), (2, 2));
    let states = service.states();
    assert!(matches!(states[0].last, Some(Last::Good(report)) if report.version == 2));
    assert_eq!(states[0].past.unwrap().good, Some(START + DAY));
    // the PC has another name now, and its backups go on where they are
    drop(service);
    let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
    let store = Store::new(&room.0.join("settings"));
    let mut service = Service::new(store, program, "NEW NAME", false, START + DAY).unwrap();
    // and now, if somebody wants it
    assert!(service.back_up_now(2) && !service.back_up_now(3));
    finish(&mut service, DAY + HOUR);
    assert_eq!((room.versions("Daily"), room.versions("Other")), (2, 3));
}

/// Whoever wants to know later what happened at night finds it in the log: when a backup began, how it ended, and why it didn't work.
#[test]
fn what_is_in_the_log() {
    let room = Room::new("log");
    // other tests in this process write into it as well from now on
    log::begin(&room.0, "log.txt");
    let read = || fs::read_to_string(room.0.join("log.txt")).unwrap_or_default();
    let mut service = room.service(0);
    service.set(room.profile(1, "In the log")).unwrap();
    finish(&mut service, 0);
    fs::rename(room.0.join("to"), room.0.join("away")).unwrap();
    service.back_up_now(1);
    finish(&mut service, HOUR);
    let text = read();
    let said: Vec<&str> = text.lines().filter_map(|x| x.split_once("\"In the log\" ")).map(|x| x.1).collect();
    let begins = format!("begins, 1 files and folders, to {}", room.0.join("to/PC/In the log.furl").display());
    let begins = begins.replace('/', "\\");
    let [set, one, good, two, failed] = said[..] else { panic!("{text}") };
    assert!(set.starts_with("has new settings, Hours(24)") && [one, two] == [&begins[..]; 2], "{text}");
    assert!(good.starts_with("is good after 0 s, version 1, the archive has 0 MB"), "{text}");
    assert!(failed.starts_with("failed after 0 s, ") && failed.contains("isn't there any more"), "{text}");

    // it crashes without a word
    drop(service);
    let other = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe");
    let mut service = room.with(&other, 2 * HOUR);
    service.back_up_now(1);
    finish(&mut service, 2 * HOUR);
    let text = read();
    assert!(text.contains("the backup has ended without a word, exit code: "), "{text}");
    assert!(text.contains("\"In the log\" ended unexpectedly after 0 s"), "{text}");
}

/// Somebody chooses another folder. The next backup saves everything there, at once, and the old archive stays as it is. But if the new one is gone later, nobody begins anew without a word.
#[test]
fn another_folder() {
    let room = Room::new("moves");
    let mut service = room.service(0);
    let old = room.profile(1, "Daily");
    service.set(old.clone()).unwrap();
    finish(&mut service, 0);
    let before = fs::read(room.0.join("to/PC/Daily.furl")).unwrap();
    let (place, new) = (room.0.join("new"), room.0.join("new/PC/Daily.furl"));
    let count = |archive: &Path| open(archive, "", &StopToken::new()).map_or(0, |a| a.info().versions.len());
    let to = |place: &Path| Profile { target: Target::Folder(place.into()), ..old.clone() };
    fs::write(room.0.join("Work/a.txt"), "second").unwrap();
    service.set(to(&place)).unwrap();
    // the same with a service that has just started
    drop(service);
    let mut service = room.service(HOUR);
    finish(&mut service, HOUR);
    assert_eq!((count(&new), room.versions("Daily")), (1, 1), "{:?}", service.states()[0].last);
    assert!(fs::read(room.0.join("to/PC/Daily.furl")).unwrap() == before);
    finish(&mut service, 2 * HOUR);
    assert_eq!(count(&new), 1, "and then it's tomorrow's turn");

    // the drive is missing
    fs::rename(&place, room.0.join("away")).unwrap();
    finish(&mut service, 2 * DAY);
    assert!(matches!(service.states()[0].last, Some(Last::Failed(why)) if why.contains("isn't there any more")));
    // writing the same folder in another way changes nothing about that
    service.set(to(&room.0.join("NEW\\"))).unwrap();
    service.back_up_now(1);
    finish(&mut service, 2 * DAY);
    assert!(!new.exists() && matches!(service.states()[0].last, Some(Last::Failed(_))));
    fs::rename(room.0.join("away"), &place).unwrap();
    service.back_up_now(1);
    finish(&mut service, 2 * DAY);
    assert_eq!(count(&new), 2);

    // To a third folder and back before anything was saved there. What is gone meanwhile is missed.
    service.set(to(&room.0.join("third"))).unwrap();
    service.set(to(&place)).unwrap();
    fs::rename(&place, room.0.join("away")).unwrap();
    finish(&mut service, 3 * DAY);
    assert!(!place.exists() && matches!(service.states()[0].last, Some(Last::Failed(_))));
    fs::rename(room.0.join("away"), &place).unwrap();

    // And while one is going on. That one still goes to the old folder, and then the new one gets its own.
    service.back_up_now(1);
    tick(&mut service, 3 * DAY + HOUR);
    assert!(service.states()[0].progress.is_some());
    service.set(to(&room.0.join("fourth"))).unwrap();
    finish(&mut service, 3 * DAY + HOUR);
    finish(&mut service, 3 * DAY + HOUR);
    assert_eq!((count(&new), count(&room.0.join("fourth/PC/Daily.furl"))), (3, 1));
}

/// The archive is gone, or there is a program that only crashes: people hear of it once, and can read why.
#[test]
fn backups_that_fail() {
    let room = Room::new("fails");
    let mut service = room.service(0);
    service.set(room.profile(1, "Daily")).unwrap();
    finish(&mut service, 0);
    fs::remove_dir_all(room.0.join("to")).unwrap();
    let mut news = Vec::new();
    for time in [0, 10, 70, 71, 300].map(|x| DAY + x * MINUTE) {
        news.extend(finish(&mut service, time));
    }
    assert_eq!(news, [(1, Trouble::Failed)]);
    let why = |service: &Service| match service.states()[0].last {
        Some(Last::Failed(why)) => why.clone(),
        last => panic!("{last:?}"),
    };
    assert!(why(&service).contains("isn't there any more"), "{}", why(&service));
    drop(service);
    let other = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe");
    for (program, says) in [(other, "ended unexpectedly"), (room.0.join("none.exe"), "")] {
        let mut service = room.with(&program, 2 * DAY);
        service.back_up_now(1);
        finish(&mut service, 2 * DAY);
        assert!(why(&service).contains(says) && !why(&service).is_empty(), "{}", why(&service));
    }
}

/// The disk with the settings is full, or something else is wrong with it: people still hear that their backups fail.
#[test]
fn a_history_that_nobody_can_write() {
    let room = Room::new("history");
    let mut service = room.service(0);
    service.set(room.profile(1, "Daily")).unwrap();
    finish(&mut service, 0);
    // in the place of the file that would become the new history
    fs::create_dir(room.0.join("settings/history.new")).unwrap();
    let mut news = Vec::new();
    for time in [0, 10, 70].map(|x| DAY + x * MINUTE) {
        let now = Now { time: START + time, on_for: DAY, on_battery: false, is_anybody_there: true };
        assert!(service.tick(now, &|_| None).is_err(), "no backup begins");
        news.extend(tick(&mut service, time));
    }
    assert_eq!((news, room.versions("Daily")), (vec![(1, Trouble::Failed)], 1));
    fs::remove_dir(room.0.join("settings/history.new")).unwrap();
    finish(&mut service, 2 * DAY);
    assert_eq!(room.versions("Daily"), 2);
}

/// Nobody knows any more whether there was a good backup. One that is there goes on, but none begins anew without a word: its drive may only be missing.
#[test]
fn a_history_that_is_lost() {
    let room = Room::new("lost");
    let history = room.0.join("settings/history.json");
    let mut service = room.service(0);
    service.set(room.profile(1, "Daily")).unwrap();
    drop(service);
    // one that was never made is no secret, as on a laptop that isn't plugged in
    let mut service = room.service(0);
    finish(&mut service, 0);
    assert_eq!(room.versions("Daily"), 1);
    for (n, text) in [None, Some("{"), Some("")].into_iter().enumerate() {
        drop(service);
        let _ = text.map_or_else(|| fs::remove_file(&history), |text| fs::write(&history, text));
        service = room.service(HOUR);
        finish(&mut service, HOUR);
        assert_eq!(room.versions("Daily"), n + 2);
    }
    drop(service);
    fs::write(&history, "").unwrap();
    fs::rename(room.0.join("to"), room.0.join("away")).unwrap();
    service = room.service(HOUR);
    finish(&mut service, HOUR);
    let gone =
        |x: &Service| matches!(x.states()[0].last, Some(Last::Failed(why)) if why.contains("isn't there any more"));
    assert!(gone(&service) && !room.0.join("to").exists());
    // also after another start
    drop(service);
    service = room.service(DAY);
    finish(&mut service, 2 * DAY);
    assert!(gone(&service) && !room.0.join("to").exists());
    fs::rename(room.0.join("away"), room.0.join("to")).unwrap();
    finish(&mut service, 3 * DAY);
    assert_eq!((room.versions("Daily"), matches!(service.states()[0].last, Some(Last::Good(_)))), (5, true));
}

/// The disk takes no more just when somebody removes a backup or makes another one. What is known about those that stay is still known, also after the next start.
#[test]
fn a_change_that_cannot_be_saved() {
    let room = Room::new("unsaved");
    let mut service = room.service(0);
    service.set(room.profile(1, "Daily")).unwrap();
    finish(&mut service, 0);
    // in the place of the file that would become the new one
    let new = room.0.join("settings/profiles.new");
    fs::create_dir(&new).unwrap();
    assert!(matches!(service.remove(1), Err(Refusal::Store(_))));
    assert!(matches!(service.set(room.profile(2, "Other")), Err(Refusal::Store(_))));
    fs::rename(room.0.join("to"), room.0.join("away")).unwrap();
    for day in [1, 2] {
        finish(&mut service, day * DAY);
        let states = service.states();
        assert!(states.len() == 1 && states[0].past.unwrap().good == Some(START));
        assert!(matches!(states[0].last, Some(Last::Failed(why)) if why.contains("isn't there any more")));
        assert!(!room.0.join("to").exists(), "nobody begins anew without a word");
        drop(service);
        service = room.service(day * DAY);
    }
    fs::remove_dir(&new).unwrap();
    service.remove(1).unwrap();
    assert!(service.states().is_empty());
}

#[test]
fn changing_and_removing() {
    let room = Room::new("changes");
    let mut service = room.service(0);
    service.set(room.profile(service.free_id(), "Daily")).unwrap();
    assert_eq!(service.free_id(), 2);
    finish(&mut service, 0);
    let says = |r: Result<(), Refusal>| match r {
        Err(Refusal::No(why)) => why,
        r => panic!("{r:?}"),
    };
    assert!(says(service.set(room.profile(2, "daily"))).contains("same place"));
    assert!(says(service.set(room.profile(2, ""))).contains("name"));
    let other = Profile { owner: 99, ..room.profile(1, "Daily") };
    assert!(says(service.set(other)).contains("in the meantime"));
    // another name for people, and the same archive
    service.set(Profile { name: "Nightly".into(), ..room.profile(1, "Daily") }).unwrap();
    finish(&mut service, DAY);
    assert_eq!((room.versions("Daily"), service.states()[0].profile.name.as_str()), (2, "Nightly"));
    // nobody can write over what nobody can read
    let file = room.0.join("settings/profiles.json");
    fs::write(&file, "{}").unwrap();
    assert!(matches!(service.remove(1), Err(Refusal::Store(_))) && service.states().len() == 1);
    assert!(Service::new(Store::new(&room.0.join("settings")), Path::new("x"), "PC", false, 0).is_err());
    fs::remove_file(&file).unwrap();
    // the archive stays, and the number is free as soon as the history has forgotten it
    service.remove(1).unwrap();
    assert_eq!(service.free_id(), 2);
    finish(&mut service, 5 * DAY);
    assert_eq!((service.states().len(), room.versions("Daily"), service.free_id()), (0, 2, 1));
}
