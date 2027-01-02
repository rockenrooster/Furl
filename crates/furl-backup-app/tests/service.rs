//! The service with the real program and a pretended clock. No shadow copies and no real drives.
#![cfg(windows)]
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use furl_backup_app::keeper::Now;
use furl_backup_app::log;
use furl_backup_app::profile::{Profile, Target, What};
use furl_backup_app::service::{Last, News, Refusal, Service};
use furl_backup_app::store::Store;
use furl_backup_app::tester::{TEST_AGAIN, Tested};
use furl_backup_app::when::{DAY, HOUR, MINUTE, Often, Trouble};
use furl_engine::{Keep, StopToken, open};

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
    let trouble = |(id, x)| if let News::Trouble(x) = x { Some((id, x)) } else { None };
    all_news(service, time).into_iter().filter_map(trouble).collect()
}
fn all_news(service: &mut Service, time: u64) -> Vec<(u32, News)> {
    service.tick(Now { time: START + time, on_for: DAY, on_battery: false, is_anybody_there: true }, &|_| None).unwrap()
}
/// There is only one for all tests in this process, so whoever looks for something looks for its name.
fn log_file() -> &'static Path {
    static FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        // no `Room` has a name like this, as it goes with its test
        let folder = std::env::temp_dir().join(format!("furl-backup-log-of-all-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        log::begin(&folder, "log.txt");
        folder.join("log.txt")
    })
}
/// Until nothing is going on, while the clock stands still.
fn finish(service: &mut Service, time: u64) -> Vec<(u32, Trouble)> {
    let (began, mut news) = (Instant::now(), tick(service, time));
    while service.states().iter().any(|x| x.progress.is_some() || x.testing.is_some()) {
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

/// The battery on the mainboard is empty, or somebody has set the clock to another month: the last backup lies far in the future then. Backups go on all the same, by themselves and if somebody asks for one, and people see the right time again.
#[test]
fn a_clock_that_was_wrong() {
    const MONTH: u64 = 31 * DAY;
    let room = Room::new("clock");
    let good = |service: &Service, i: usize| {
        let states = service.states();
        assert!(matches!(states[i].last, Some(Last::Good(_))) && states[i].trouble.is_none());
        states[i].past.unwrap().good
    };
    let mut service = room.service(MONTH);
    let asked = Profile { often: Often::Hours(1000), ..room.profile(1, "Asked") };
    service.set(asked).unwrap();
    service.set(room.profile(2, "By itself")).unwrap();
    finish(&mut service, MONTH);
    assert_eq!((good(&service, 0), good(&service, 1)), (Some(START + MONTH), Some(START + MONTH)));
    // the test of an archive is going on when the PC restarts
    all_news(&mut service, MONTH + HOUR);
    assert!(service.states().iter().any(|x| x.testing.is_some()));
    service.end();
    drop(service);

    let mut service = room.service(0);
    assert!(service.back_up_now(1));
    assert!(finish(&mut service, 0).is_empty(), "nobody has to hear anything");
    assert_eq!((good(&service, 0), good(&service, 1)), (Some(START), Some(START)));
    assert_eq!((room.versions("Asked"), room.versions("By itself")), (2, 2));
    // and then as always
    finish(&mut service, 23 * HOUR);
    assert_eq!(room.versions("By itself"), 2);
    finish(&mut service, DAY);
    assert_eq!((good(&service, 1), room.versions("By itself")), (Some(START + DAY), 3));
    // Also if it goes back while the service runs, and the other way round.
    service.back_up_now(1);
    finish(&mut service, 2 * MONTH);
    service.back_up_now(1);
    finish(&mut service, 2 * DAY);
    assert_eq!(good(&service, 0), Some(START + 2 * DAY));
    let states = service.states();
    assert!(states.iter().all(|x| x.tested.is_some() && x.testing.is_none() && x.progress.is_none()));
}

/// Whoever wants to know later what happened at night finds it in the log: when a backup began, how it ended, and why it didn't work.
#[test]
fn what_is_in_the_log() {
    let room = Room::new("log");
    let read = || fs::read_to_string(log_file()).unwrap_or_default();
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
fn started_by_hand_and_tried_again() {
    let room = Room::new("by-hand");
    let profile = room.profile(1, "By hand");
    let set_up = |service: &mut Service| service.set(profile.clone()).unwrap();
    let mut service = room.service(0);
    set_up(&mut service);
    finish(&mut service, 0);
    // the drive with the backup is missing for a while
    let (to, away) = (room.0.join("to"), room.0.join("away"));
    fs::rename(&to, &away).unwrap();
    assert!(service.back_up_and_keep(1));
    finish(&mut service, HOUR);
    assert!(matches!(service.states()[0].last, Some(Last::Failed(_))));
    // also after the PC was off
    drop(service);
    let mut service = room.service(HOUR);
    fs::rename(&away, &to).unwrap();
    let time = (1..48).map(|n| HOUR + n * HOUR).find(|time| {
        finish(&mut service, *time);
        room.versions("By hand") == 2
    });
    assert!(time.is_some_and(|time| time < DAY), "it's tried again long before the next one is due: {time:?}");
    finish(&mut service, 2 * DAY);
    let there = open(&room.0.join("to/PC/By hand.furl"), "", &StopToken::new()).unwrap();
    let all: Vec<bool> = there.info().versions.iter().map(furl_backup::is_manual).collect();
    assert_eq!(all, [false, true, false]);
}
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

/// Somebody removes a backup in the middle of it, and sets up new ones at once. None of these gets its number as long as it's still ending, or it would get its history as well.
#[test]
fn removed_in_the_middle() {
    let room = Room::new("removed");
    let mut service = room.service(0);
    service.set(room.profile(1, "Old")).unwrap();
    tick(&mut service, 0);
    assert!(service.states()[0].progress.is_some());
    service.remove(1).unwrap();
    let new = service.free_id();
    service.set(room.profile(new, "New")).unwrap();
    assert!(new == 2 && service.free_id() == 3, "{new}, {}", service.free_id());
    // as its process writes it
    let known = room.0.join("settings/changes-1.bin");
    fs::write(&known, "x").unwrap();
    let began = Instant::now();
    while service.free_id() != 1 {
        assert!(began.elapsed() < Duration::from_secs(60), "it never ends");
        std::thread::sleep(Duration::from_millis(5));
        tick(&mut service, 0);
    }
    assert!(!known.exists() && service.history(1).is_empty());
}

// ---- tests of backups

/// Files with so much that is new in each version, so the archive has many parts.
fn grow(room: &Room, service: &mut Service, versions: u64) {
    for n in 0..versions {
        let mut x = n * 7919 + 1;
        let noise = std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        });
        fs::write(room.0.join("Work").join(format!("{n}.bin")), noise.take(200_000).collect::<Vec<u8>>()).unwrap();
        service.back_up_now(1);
        finish(service, 0);
    }
}
fn known(service: &Service) -> Tested {
    service.states()[0].tested.unwrap().clone()
}
fn log_in(name: &str) -> impl Fn() -> Vec<String> {
    let (path, name) = (log_file(), format!("\"{name}\""));
    move || fs::read_to_string(path).unwrap_or_default().lines().filter(|x| x.contains(&name)).map(Into::into).collect()
}
/// A new backup is tested as a whole, and then read once a month. What the drive has lost people hear once, and the window names the files.
#[test]
fn backups_in_folders_are_tested() {
    let room = Room::new("tested");
    let mut service = room.service(0);
    service.set(room.profile(1, "Is tested")).unwrap();
    finish(&mut service, 0);
    grow(&room, &mut service, 3);
    // from now on it's only about the tests
    service.set(Profile { paused: true, ..room.profile(1, "Is tested") }).unwrap();
    assert_eq!(known(&service), known(&room.service(0)), "nothing so far");
    finish(&mut service, 9 * MINUTE);
    assert!(known(&service).every_file.is_none(), "somebody may want to take the drive along");
    finish(&mut service, 10 * MINUTE);
    let x = known(&service);
    assert_eq!((x.every_file, x.read, x.flaw.as_ref()), (Some(START + 10 * MINUTE), None, None));
    let month = 10 * MINUTE + TEST_AGAIN;
    finish(&mut service, month);
    assert_eq!((known(&service).every_file, known(&service).read), (x.every_file, Some(START + month)));

    // a byte turns over on the drive, in the middle of one file
    let archive = room.0.join("to/PC/Is tested.furl");
    let (good, wanted) = (fs::read(&archive).unwrap(), fs::read(room.0.join("Work/1.bin")).unwrap());
    let at = good.windows(64).position(|x| *x == wanted[100_000..100_064]).expect("noise lies there as it is");
    let mut bad = good.clone();
    bad[at] ^= 1;
    fs::write(&archive, &bad).unwrap();
    finish(&mut service, 2 * month - DAY);
    assert!(known(&service).flaw.is_none(), "not every day");
    let (mut news, began) = (Vec::new(), Instant::now());
    while news.is_empty() {
        news = all_news(&mut service, 2 * month);
        assert!(began.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(news, [(1, News::Damaged)]);
    let flaw = known(&service).flaw.unwrap();
    assert!(flaw.count == 1 && flaw.files[0].0 == "Work/1.bin" && flaw.why.is_empty(), "{flaw:?}");
    // the good versions may be the old ones
    let keep = Some(Keep { days: 7, ..Keep::default() });
    service.set(Profile { paused: true, keep, ..room.profile(1, "Is tested") }).unwrap();
    assert_eq!(service.rule_now(1), None);
    // also after the PC was off, and when the next test finds the same
    drop(service);
    let mut service = room.service(2 * month);
    for time in [2 * month + DAY, 3 * month + DAY] {
        assert!(all_news(&mut service, time).is_empty());
        finish(&mut service, time);
        assert!(all_news(&mut service, time).is_empty() && known(&service).flaw.as_ref() == Some(&flaw));
    }
    fs::write(&archive, good).unwrap();
    finish(&mut service, 4 * month + 2 * DAY);
    assert!(known(&service).flaw.is_none(), "it's good again");
    assert_eq!(service.rule_now(1), keep);
}
/// A backup comes across damage before any test does. People hear of it once, no old version goes, and every file is tested soon after that, which says what is lost.
#[test]
fn a_backup_comes_across_damage() {
    let room = Room::new("across");
    let mut service = room.service(0);
    let keep = Some(Keep { days: 7, ..Keep::default() });
    let profile = Profile { keep, ..room.profile(1, "Across") };
    service.set(Profile { keep: None, ..profile.clone() }).unwrap();
    finish(&mut service, 0);
    grow(&room, &mut service, 3);
    let (archive, lost) = (room.0.join("to/PC/Across.furl"), fs::read(room.0.join("Work/1.bin")).unwrap());
    let mut bytes = fs::read(&archive).unwrap();
    let at = bytes.windows(64).position(|x| *x == lost[100_000..100_064]).expect("noise lies there as it is");
    bytes[at] ^= 1;
    fs::write(&archive, bytes).unwrap();
    // the same contents once more, so the archive has to be read for it
    fs::write(room.0.join("Work/again.bin"), &lost).unwrap();
    service.set(profile).unwrap();
    service.back_up_now(1);
    let (mut news, began) = (all_news(&mut service, 0), Instant::now());
    while service.states()[0].progress.is_some() {
        assert!(began.elapsed() < Duration::from_secs(60), "it never ends");
        std::thread::sleep(Duration::from_millis(5));
        news.extend(all_news(&mut service, 0));
    }
    assert_eq!(news, [(1, News::Damaged)]);
    let Some(Last::Good(report)) = service.states()[0].last.cloned() else { panic!("the backup is good") };
    assert_eq!((report.skipped_count, report.forgotten, room.versions("Across")), (0, 0, 5));
    let flaw = known(&service).flaw.unwrap();
    assert!(flaw.count == 0 && flaw.why.contains("is damaged") && flaw.why.contains("tests it by itself"), "{flaw:?}");
    assert_eq!(service.rule_now(1), None);
    // also after the PC was off
    drop(service);
    let mut service = room.service(10 * MINUTE);
    assert!(all_news(&mut service, 10 * MINUTE).is_empty());
    finish(&mut service, 10 * MINUTE);
    let flaw = known(&service).flaw.unwrap();
    assert!(flaw.files.iter().any(|x| x.0 == "Work/1.bin"), "{flaw:?}");
}
/// What was read before the PC went off isn't read again. What was written down about it comes from a file: if that makes no sense, or is far too large, everything begins anew, and nothing worse happens.
#[test]
fn a_test_goes_on_where_it_was() {
    let room = Room::new("goes-on");
    let said = log_in("Goes on");
    let mut service = room.service(0);
    service.set(room.profile(1, "Goes on")).unwrap();
    finish(&mut service, 0);
    grow(&room, &mut service, 8);
    service.set(Profile { paused: true, ..room.profile(1, "Goes on") }).unwrap();
    finish(&mut service, HOUR);
    drop(service);
    let (archive, path) = (room.0.join("to/PC/Goes on.furl"), room.0.join("settings/tests.json"));
    // as if that had been interrupted in the middle of a round
    let mut parts = Vec::new();
    let never = StopToken::new();
    furl_engine::recheck(&archive, &Default::default(), &mut |number, _| parts.push(number), None, &never).unwrap();
    assert!(parts.len() > 6, "{}", parts.len());
    let text = fs::read_to_string(&path).unwrap();
    let half: Vec<String> = parts[..5].iter().map(|x| format!("[{x},true]")).collect();
    let halfway = text.replace("\"known\":[]", &format!("\"known\":[{}]", half.join(",")));
    assert_ne!(text, halfway);
    fs::write(&path, &halfway).unwrap();
    let mut service = room.service(0);
    finish(&mut service, 31 * DAY);
    assert!(known(&service).read == Some(START + 31 * DAY) && known(&service).flaw.is_none());
    assert!(said().iter().any(|x| x.contains("5 parts are done already")), "{:#?}", said());
    drop(service);

    let too_large = || {
        let mut large = halfway.trim_end().to_string().into_bytes();
        large.resize(65 << 20, b' ');
        large
    };
    for (what, bytes) in [
        ("cut off", halfway.as_bytes()[..halfway.len() / 2].to_vec()),
        ("nothing", Vec::new()),
        ("no text", vec![0xff; 1000]),
        ("something else", b"{\"tests\":[{\"id\":1}]}".to_vec()),
        ("much too large", too_large()),
    ] {
        fs::write(&path, bytes).unwrap();
        let mut service = room.service(31 * DAY);
        assert!(service.states()[0].tested.is_none_or(|x| x.every_file.is_none() && x.read.is_none()), "{what}");
        finish(&mut service, 31 * DAY);
        assert_eq!(known(&service).every_file, Some(START + 31 * DAY), "{what}: it's tested anew");
    }
    fs::remove_file(&path).unwrap();
    finish(&mut room.service(31 * DAY), 31 * DAY);
}
/// A backup never waits for a test, and a drive that isn't there is no damage.
#[test]
fn a_test_is_never_in_the_way() {
    let room = Room::new("in-the-way");
    let said = log_in("In the way");
    let mut service = room.service(0);
    service.set(room.profile(1, "In the way")).unwrap();
    finish(&mut service, 0);
    grow(&room, &mut service, 4);
    let begins = || said().iter().filter(|x| x.contains("a test of") && x.contains("begins")).count();
    all_news(&mut service, HOUR);
    assert!(service.states()[0].testing.is_some() && begins() == 1);
    // somebody wants one now
    service.back_up_now(1);
    let began = Instant::now();
    while service.states()[0].progress.is_none() {
        all_news(&mut service, HOUR);
        assert!(began.elapsed() < Duration::from_secs(20), "the backup waits for the test");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(service.states()[0].testing.is_none(), "deleting old versions needs the archive alone");
    finish(&mut service, HOUR);
    assert_eq!(room.versions("In the way"), 6);
    // it is due by itself
    all_news(&mut service, 2 * HOUR);
    finish(&mut service, DAY + 2 * HOUR);
    assert_eq!(room.versions("In the way"), 7);

    // the drive is unplugged, and comes back
    service.set(Profile { paused: true, ..room.profile(1, "In the way") }).unwrap();
    let month = 40 * DAY;
    finish(&mut service, 2 * DAY);
    assert!(known(&service).every_file.is_some());
    fs::rename(room.0.join("to"), room.0.join("away")).unwrap();
    finish(&mut service, month);
    let before = begins();
    finish(&mut service, month + 30 * MINUTE);
    assert!(known(&service).read.is_none() && known(&service).flaw.is_none() && begins() == before);
    assert!(said().iter().any(|x| x.contains("isn't possible just now")), "{:#?}", said());
    fs::rename(room.0.join("away"), room.0.join("to")).unwrap();
    finish(&mut service, month + 2 * HOUR);
    assert_eq!(known(&service).read, Some(START + month + 2 * HOUR));
    // the PC shuts down, and somebody takes the backup off the list, both in the middle of a test
    all_news(&mut service, 3 * month);
    service.end();
    assert!(service.states()[0].testing.is_none());
    all_news(&mut service, 3 * month);
    service.remove(1).unwrap();
    let began = Instant::now();
    while said().iter().filter(|x| x.contains("the test of")).count() < begins() {
        all_news(&mut service, 3 * month);
        if began.elapsed() > Duration::from_secs(5) {
            break; // its name is gone by then, or the PC has shut down
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(service.states().is_empty());
}
