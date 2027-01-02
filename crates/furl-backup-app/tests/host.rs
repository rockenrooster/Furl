//! A PC that keeps the backups of another one, both in this process and over the network of this PC alone. What its owner sees, and what becomes of the backups.
#![cfg(windows)]
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use furl_backup::Identity;
use furl_backup_app::host::Host;
use furl_backup_app::keeper::Now;
use furl_backup_app::model::{Answer, Command, Keeps, State, Warning};
use furl_backup_app::office::{Around, Office, time};
use furl_backup_app::pipe::Desk;
use furl_backup_app::profile::{Profile, Target, What};
use furl_backup_app::service::Service;
use furl_backup_app::store::Store;
use furl_backup_app::when::{DAY, MINUTE};
use furl_engine::{Keep, StopToken, open};

/// Somebody who sits at this PC.
const ME: &str = "S-1-5-21-1-2-3-1001";
fn act(desk: &impl Desk, command: Command) -> Answer {
    desk.act(command, ME)
}

/// A folder that goes with this, and with it the keys that stand in there.
struct Room(PathBuf);
impl Room {
    fn new(name: &str) -> Self {
        let room = std::env::temp_dir().join(format!("furl-backup-host-{name}-{}", std::process::id()));
        for folder in ["Work", "settings", "backups"] {
            fs::create_dir_all(room.join(folder)).unwrap();
        }
        Self(room)
    }
    fn host(&self) -> Result<(Arc<Host>, String), String> {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = door.local_addr().unwrap().to_string();
        Host::open(&self.0.join("backups"), door).map(|x| (x, address))
    }
    fn settings(&self) -> PathBuf {
        self.0.join("backups/Furl Backup Server.json")
    }
    fn noise(&self, name: &str, seed: u64, bytes: usize) {
        let mut x = seed;
        let all = std::iter::repeat_with(|| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (x >> 33) as u8
        });
        fs::write(self.0.join("Work").join(name), all.take(bytes).collect::<Vec<u8>>()).unwrap();
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        for file in [self.settings(), self.0.join("settings/servers.json")] {
            let text = fs::read_to_string(file).unwrap_or_default();
            for key in text.split('"').filter(|x| x.starts_with("Furl Backup ") && x.len() > 27) {
                let _ = Identity::delete(key);
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}
const NOTHING: Around = Around {
    drives: Vec::new,
    servers: |_| Vec::new(),
    is_closed: |_| None,
    sign_in: |_, _, _| Err("no".into()),
    usb_drives: |_| Ok(Vec::new()),
    make_stick: |_, _, _, _| Err("no".into()),
};
fn keeps(host: &Host) -> Keeps {
    host.look(true).keeps.unwrap()
}
fn back_up(office: &Office) -> State {
    act(office, Command::BackUpNow { id: 1 });
    wait(office)
}
/// Until no backup is going on.
fn wait(office: &Office) -> State {
    let began = Instant::now();
    loop {
        office.tick(Now { time: time(), on_for: 0, on_battery: false, is_anybody_there: true }).unwrap();
        let state = office.look(true).backups.remove(0).state;
        if !matches!(state, State::Running { .. } | State::Waiting) {
            return state;
        }
        assert!(began.elapsed() < Duration::from_secs(60), "it never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn versions(archive: &Path) -> Vec<u32> {
    open(archive, "", &StopToken::new()).unwrap().info().versions.iter().map(|x| x.number).collect()
}

#[test]
fn the_backups_of_another_pc() {
    let (room, stop) = (Room::new("all"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let now = keeps(&host);
    assert!(now.pcs.is_empty() && now.code.is_none() && now.tested.is_none() && now.free > 0 && now.problem.is_none());

    // the code works once
    assert_eq!(act(&*host, Command::Invite), Answer::Done);
    let (code, left) = keeps(&host).code.unwrap();
    assert!((595..=600).contains(&left), "{left}");
    let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
    let service = Service::new(Store::new(&room.0.join("settings")), program, "Laptop", false, time());
    let office = Office::new(service, NOTHING);
    assert_eq!(act(&office, Command::Connect { address, code }), Answer::Done);
    assert!(keeps(&host).code.is_none());
    assert_eq!(office.look(true).servers[0].free, None, "nobody has asked so far");
    let before = keeps(&host).free;
    office.ask_servers();
    let there = office.look(true).servers.remove(0);
    assert_eq!(there.keep, Some(keeps(&host).keep));
    // others may write gigabytes to the same disk meanwhile
    let (free, after) = (there.free.unwrap(), keeps(&host).free);
    let between = before.min(after).saturating_sub(1 << 30)..=before.max(after) + (1 << 30);
    assert!(between.contains(&free), "{between:?}, {there:?}");
    let fingerprint = there.fingerprint;

    // the first backup
    (0..8).for_each(|i| room.noise(&format!("{i}"), i, 100_000));
    let what = What::Files(vec![room.0.join("Work")]);
    let profile = Profile::new(0, 0, "Daily", what, Target::Server { fingerprint, name: "Attic".into() });
    assert_eq!(act(&office, Command::Set(Box::new(profile))), Answer::Done);
    assert_eq!(back_up(&office), State::Good);
    let archive = room.0.join("backups/Laptop/Daily.furl");
    act(&*host, Command::StopInviting); // looks anew
    let now = keeps(&host);
    let pc = now.pcs[0].clone();
    assert_eq!((pc.name.as_str(), pc.backups, pc.size), ("Laptop", 1, fs::metadata(&archive).unwrap().len()));
    assert!(pc.warning.is_none() && pc.last.unwrap().abs_diff(time()) < MINUTE && now.used == pc.size);

    // a new one is tested at once, and then not before a month is over
    let start = time();
    assert!(now.tested.is_none());
    host.look_after(start, &stop);
    assert_eq!(keeps(&host).tested, Some((start, 0)));
    host.look_after(start + 29 * DAY, &stop);
    assert_eq!(keeps(&host).tested, Some((start, 0)));
    host.look_after(start + 30 * DAY, &stop);
    assert_eq!(keeps(&host).tested, Some((start + 30 * DAY, 0)));

    // Somebody encrypts all files on that PC. Nothing is deleted until the owner has looked at it, whatever the rule says.
    // of the last day that has any: that is always the newest one alone
    let only_last = Keep { days: 1, ..Default::default() };
    for keep in [Keep::default(), Keep { last: 5, ..Default::default() }] {
        assert!(matches!(act(&*host, Command::SetRule { keep, limit: 0 }), Answer::No(_)));
    }
    assert_eq!(act(&*host, Command::SetRule { keep: only_last, limit: 0 }), Answer::Done);
    (0..8).for_each(|i| room.noise(&format!("{i}"), 100 + i, 100_000));
    assert_eq!(back_up(&office), State::Good);
    host.look_after(start + 32 * DAY, &stop);
    let held = Warning::Unusual {
        backup: "Daily".into(),
        version: 2,
        is_less: false,
        archive: Some(archive.display().to_string().replace('/', "\\")),
    };
    assert_eq!(keeps(&host).pcs[0].warning, Some(held.clone()));
    assert_eq!(versions(&archive), [1, 2]);
    let confirm = |version| {
        act(&*host, Command::Confirm { fingerprint: pc.fingerprint.clone(), backup: "Daily".into(), version })
    };
    assert!(matches!(confirm(1), Answer::No(_)), "that is not the one");
    assert_eq!(keeps(&host).pcs[0].warning, Some(held));
    assert_eq!(confirm(2), Answer::Done);
    host.look_after(start + 32 * DAY, &stop);
    assert_eq!((versions(&archive), keeps(&host).pcs[0].warning.clone()), (vec![2], None));

    // no more room for this PC, until its owner gives it more
    assert_eq!(act(&*host, Command::SetRule { keep: only_last, limit: 1 }), Answer::Done);
    room.noise("new", 7, 50_000);
    assert!(matches!(back_up(&office), State::Failed { .. }));
    host.look_after(start + 32 * DAY, &stop);
    assert_eq!(keeps(&host).pcs[0].warning, Some(Warning::Full));
    assert_eq!(act(&*host, Command::SetRule { keep: only_last, limit: 1 << 30 }), Answer::Done);
    assert_eq!(keeps(&host).pcs[0].warning, None);
    assert_eq!(back_up(&office), State::Good);

    // the disk has changed a bit somewhere in the middle
    let size = fs::metadata(&archive).unwrap().len();
    let mut data = fs::read(&archive).unwrap();
    data[size as usize / 2] ^= 1;
    fs::write(&archive, data).unwrap();
    host.look_after(start + 70 * DAY, &stop);
    let now = keeps(&host);
    assert!(
        matches!(&now.pcs[0].warning, Some(Warning::Damaged { backup, why }) if backup == "Daily" && why.contains("test")),
        "{now:?}"
    );
    assert_eq!(now.tested, Some((start + 70 * DAY, 1)));
    assert_eq!(confirm(0), Answer::Done);
    assert_eq!(keeps(&host).pcs[0].warning, None, "the owner has seen it");

    // nothing for ten days, by the clock of the server
    let pages = archive.with_extension("pages");
    let mut all = fs::read(&pages).unwrap();
    let record = all.len() - (8 + furl_engine::archive::ledger::PAGE);
    all[record..][..8].copy_from_slice(&(time() - 10 * DAY).to_le_bytes());
    fs::write(&pages, all).unwrap();
    act(&*host, Command::StopInviting);
    assert_eq!(keeps(&host).pcs[0].warning, Some(Warning::Missing { days: 10 }));

    // all of that is known after the next start as well, also by PCs: the key is the same
    let (again, _) = room.host().unwrap();
    let now = keeps(&again);
    assert_eq!((now.keep, now.limit, now.tested), (only_last, 1 << 30, Some((start + 70 * DAY, 1))));

    // off the list, and its backups stay
    assert_eq!(act(&*host, Command::Forget { fingerprint: pc.fingerprint.clone() }), Answer::Done);
    assert!(keeps(&host).pcs.is_empty() && archive.exists());
    assert!(matches!(back_up(&office), State::Failed { .. }));
    assert!(matches!(confirm(0), Answer::No(_)));
}

/// A PC with a backup of eight files on this server, one good version so far.
fn connected(room: &Room, host: &Arc<Host>, address: String) -> (Office, PathBuf) {
    act(&**host, Command::Invite);
    let code = keeps(host).code.unwrap().0;
    let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
    let service = Service::new(Store::new(&room.0.join("settings")), program, "Laptop", false, time());
    let office = Office::new(service, NOTHING);
    assert_eq!(act(&office, Command::Connect { address, code }), Answer::Done);
    (0..8).for_each(|i| room.noise(&format!("{i}"), i, 100_000));
    set_up(room, &office);
    assert_eq!(back_up(&office), State::Good);
    (office, room.0.join("backups/Laptop/Daily.furl"))
}
fn set_up(room: &Room, office: &Office) {
    let fingerprint = office.look(true).servers.remove(0).fingerprint;
    let (what, to) = (What::Files(vec![room.0.join("Work")]), Target::Server { fingerprint, name: "Attic".into() });
    assert_eq!(act(office, Command::Set(Box::new(Profile::new(0, 0, "Daily", what, to)))), Answer::Done);
}
/// Nobody waits until the server looks into its folders again.
fn keeps_now(host: &Host) -> Keeps {
    act(host, Command::StopInviting);
    keeps(host)
}

/// A damaged backup doesn't look good again because the PC was restarted.
#[test]
fn damage_is_remembered() {
    let (room, stop) = (Room::new("remembered"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (_office, archive) = connected(&room, &host, address);
    let mut data = fs::read(&archive).unwrap();
    let middle = data.len() / 2;
    data[middle] ^= 1;
    fs::write(&archive, data).unwrap();
    host.look_after(time(), &stop);
    let is_damaged = |host: &Host| matches!(keeps_now(host).pcs[0].warning, Some(Warning::Damaged { .. }));
    assert!(is_damaged(&host));
    let (again, _) = room.host().unwrap();
    assert!(is_damaged(&again));
    again.look_after(time(), &stop);
    assert!(is_damaged(&again));
}

/// Only the newest version is damaged. By the rule the good one before it would go, and nobody could get these files back.
#[test]
fn good_versions_stay_as_long_as_there_is_damage() {
    let (room, stop) = (Room::new("damaged-newest"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    act(&*host, Command::SetRule { keep: Keep { days: 1, ..Default::default() }, limit: 0 });
    let before = fs::metadata(&archive).unwrap().len() as usize;
    room.noise("3", 50, 100_000);
    assert_eq!(back_up(&office), State::Good);
    let mut data = fs::read(&archive).unwrap();
    data[before + 50_000] ^= 1;
    fs::write(&archive, data).unwrap();
    host.look_after(time(), &stop);
    assert!(matches!(keeps_now(&host).pcs[0].warning, Some(Warning::Damaged { .. })));
    host.look_after(time() + 2 * DAY, &stop);
    assert_eq!(versions(&archive), [1, 2]);
    // after the owner has seen it
    let (fingerprint, backup) = (keeps_now(&host).pcs[0].fingerprint.clone(), "Daily".into());
    assert_eq!(act(&*host, Command::Confirm { fingerprint, backup, version: 0 }), Answer::Done);
    host.look_after(time() + 4 * DAY, &stop);
    assert_eq!(versions(&archive), [2]);
}

/// The owner of the server deletes an archive, and the PC begins anew with the same name. What was said about the old one doesn't go for this one, or the good version could be deleted after all files were encrypted.
#[test]
fn another_archive_of_the_same_name() {
    let (room, stop) = (Room::new("same-name"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    let encrypt = |seed: u64| (0..8).for_each(|i| room.noise(&format!("{i}"), seed + i, 100_000));
    act(&*host, Command::SetRule { keep: Keep { days: 1, ..Default::default() }, limit: 0 });
    encrypt(100);
    back_up(&office);
    host.look_after(time(), &stop);
    let fingerprint = keeps_now(&host).pcs[0].fingerprint.clone();
    assert_eq!(act(&*host, Command::Confirm { fingerprint, backup: "Daily".into(), version: 2 }), Answer::Done);
    assert!(keeps_now(&host).tested.is_some());

    fs::remove_file(&archive).unwrap();
    fs::remove_file(archive.with_extension("pages")).unwrap();
    host.look_after(time(), &stop);
    act(&office, Command::Remove { id: 1 });
    office.tick(Now { time: time(), on_for: 0, on_battery: false, is_anybody_there: true }).unwrap();
    set_up(&room, &office);
    assert_eq!(back_up(&office), State::Good);
    assert!(keeps_now(&host).tested.is_none(), "nobody has tested this one");
    encrypt(200);
    assert_eq!(back_up(&office), State::Good);
    host.look_after(time() + 2 * DAY, &stop);
    assert_eq!(versions(&archive), [1, 2]);
    assert!(matches!(keeps_now(&host).pcs[0].warning, Some(Warning::Unusual { version: 2, .. })));
}

/// The backup on this server as the PC gets at it, for somebody who reads.
fn read_it(room: &Room) -> furl_backup::Far {
    let settings = fs::read_to_string(room.0.join("settings/servers.json")).unwrap();
    let way = &serde_json::from_str::<serde_json::Value>(&settings).unwrap()["servers"][0];
    let text = |name: &str| way[name].as_str().unwrap();
    let digits = text("certificate").as_bytes().chunks(2).map(|x| std::str::from_utf8(x).unwrap());
    let certificate: Vec<u8> = digits.map(|x| u8::from_str_radix(x, 16).unwrap()).collect();
    let me = Identity::open(text("key"), &certificate).unwrap();
    let server = furl_backup::from_text(text("fingerprint")).unwrap();
    furl_backup::connect(text("address").parse().unwrap(), &me, &server).unwrap().open("Daily").unwrap()
}
/// What comes out of the newest version is what lies in the folder now.
fn newest_is_right(room: &Room, archive: &Path) {
    let (to, stop) = (room.0.join("out"), StopToken::new());
    open(archive, "", &stop).unwrap().extract(&[], &to, &Default::default(), None, &stop).unwrap();
    let all = |folder: PathBuf| {
        let files = fs::read_dir(folder).unwrap().map(|x| x.unwrap().path());
        let one = |x: PathBuf| (x.file_name().unwrap().to_owned(), fs::read(x).unwrap());
        files.map(one).collect::<std::collections::BTreeMap<_, _>>()
    };
    assert!(all(to.join("Work")) == all(room.0.join("Work")));
    fs::remove_dir_all(to).unwrap();
}
/// Until it is done.
fn finish(host: &Host) -> Keeps {
    let began = Instant::now();
    while keeps(host).deletion.is_some_and(|x| x.failed.is_none()) {
        assert!(began.elapsed() < Duration::from_secs(60), "it never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
    keeps_now(host)
}
/// The number of each version, whether it is a manual one, and whether it is held back.
fn stored(host: &Host, fingerprint: &str) -> Vec<(u32, bool, bool)> {
    let Answer::Stored(all) = act(host, Command::ListVersions { fingerprint: fingerprint.into() }) else { panic!() };
    assert!(all.len() == 1 && all[0].backup == "Daily" && all[0].why.is_empty(), "{all:?}");
    all[0].versions.iter().map(|x| (x.number, x.is_manual, x.is_unusual)).collect()
}
/// The version that is held back, or 0.
fn held(x: &Keeps) -> u32 {
    match x.pcs[0].warning {
        Some(Warning::Unusual { version, .. }) => version,
        _ => 0,
    }
}

/// Also the newest one, one from today, a manual one and one that is held back. The PC goes on as if nothing had happened.
#[test]
fn versions_that_the_owner_deletes() {
    let (room, stop) = (Room::new("owner-versions"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    let fingerprint = keeps_now(&host).pcs[0].fingerprint.clone();
    let delete = |versions: &[u32]| {
        let (fingerprint, backup) = (fingerprint.clone(), "Daily".into());
        act(&*host, Command::DeleteVersions { fingerprint, backup, versions: versions.into() })
    };
    let encrypt = |seed: u64| (0..8).for_each(|i| room.noise(&format!("{i}"), seed + i, 100_000));
    room.noise("new", 50, 1000);
    assert_eq!(act(&office, Command::BackUpAndKeep { id: 1 }), Answer::Done);
    assert_eq!(wait(&office), State::Good);
    encrypt(100);
    assert_eq!(back_up(&office), State::Good);
    host.look_after(time(), &stop);
    assert_eq!((versions(&archive), held(&keeps_now(&host))), (vec![1, 2, 3], 3));
    assert_eq!(stored(&host, &fingerprint), [(1, false, false), (2, true, false), (3, false, true)]);

    // whoever reads goes first
    let far = read_it(&room);
    let before = fs::read(&archive).unwrap();
    assert!(matches!(delete(&[3]), Answer::No(why) if why.contains("right now")));
    assert!(furl_engine::MadeUp::read_at(&far, 0, &mut [0; 10]).is_ok() && keeps(&host).deletion.is_none());
    drop(far);
    // none that isn't there, and never all of them
    for wrong in [&[][..], &[77], &[1, 2, 3]] {
        assert!(matches!(delete(wrong), Answer::No(_)), "{wrong:?}");
    }
    assert!(fs::read(&archive).unwrap() == before);

    // the newest one, and with it the warning. The server hears a moment later that the reader has gone.
    while matches!(delete(&[3]), Answer::No(why) if why.contains("right now")) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let now = finish(&host);
    assert!(now.deletion.is_none() && now.pcs[0].warning.is_none(), "{now:?}");
    assert_eq!(versions(&archive), [1, 2]);
    assert_eq!(back_up(&office), State::Good);
    newest_is_right(&room, &archive);
    assert_eq!(versions(&archive), [1, 2, 4], "no number comes twice");

    // all files are encrypted in the fourth, and so they are in the fifth, which looks like any other
    room.noise("new", 51, 1000);
    assert_eq!(back_up(&office), State::Good);
    host.look_after(time(), &stop);
    assert_eq!(held(&keeps_now(&host)), 4);
    assert_eq!(delete(&[4, 2]), Answer::Done);
    assert_eq!((held(&finish(&host)), versions(&archive)), (5, vec![1, 5]));
    let (again, _) = room.host().unwrap();
    again.look_after(time() + 400 * DAY, &stop);
    assert_eq!((held(&keeps_now(&again)), versions(&archive)), (5, vec![1, 5]), "the good version stays");
}

/// A version is held back only because another one was deleted, so nothing but the settings knows that. That stays if deleting doesn't work: because somebody reads the backup, or because the service ends.
#[test]
fn what_is_held_back_stays_so() {
    let (room, stop) = (Room::new("owner-fails"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    let fingerprint = keeps_now(&host).pcs[0].fingerprint.clone();
    let delete = |host: &Host, versions: &[u32]| {
        let (fingerprint, backup) = (fingerprint.clone(), "Daily".into());
        act(host, Command::DeleteVersions { fingerprint, backup, versions: versions.into() })
    };
    (0..8).for_each(|i| room.noise(&format!("{i}"), 100 + i, 100_000));
    assert_eq!(back_up(&office), State::Good);
    room.noise("new", 50, 1000);
    assert_eq!(back_up(&office), State::Good);
    // the server hears a moment later that the PC has gone
    while matches!(delete(&host, &[2]), Answer::No(why) if why.contains("right now")) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!((held(&finish(&host)), versions(&archive)), (3, vec![1, 3]));

    let far = read_it(&room);
    let (its, backup) = (fingerprint.clone(), "Daily".into());
    let all = act(&*host, Command::DeleteBackup { fingerprint: its, backup, versions: 2 });
    assert!(matches!(all, Answer::No(why) if why.contains("right now")));
    drop(far);
    // without the suspicion only the last version of the day would stay
    act(&*host, Command::SetRule { keep: Keep { days: 1, ..Default::default() }, limit: 0 });
    let much_later = time() + 400 * DAY;
    let stays = |host: &Host| {
        host.look_after(much_later, &stop);
        assert_eq!((held(&keeps_now(host)), versions(&archive)), (3, vec![1, 3]), "the good version stays");
    };
    stays(&host);

    host.end();
    assert_eq!(delete(&host, &[3]), Answer::Done);
    assert!(finish(&host).deletion.is_some_and(|x| x.failed.is_some()));
    stays(&room.host().unwrap().0);
}

/// The PC begins a new one, because the owner has said so, and only then.
#[test]
fn a_whole_backup_that_the_owner_deletes() {
    let (room, stop) = (Room::new("owner-backup"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    let fingerprint = keeps_now(&host).pcs[0].fingerprint.clone();
    let delete = |versions| {
        let (fingerprint, backup) = (fingerprint.clone(), "Daily".into());
        act(&*host, Command::DeleteBackup { fingerprint, backup, versions })
    };
    assert_eq!(back_up(&office), State::Good);
    host.look_after(time(), &stop);
    assert!(matches!(delete(3), Answer::No(why) if why.contains("changed")) && archive.exists());
    assert_eq!(delete(2), Answer::Done);
    let now = keeps_now(&host);
    assert!(!archive.exists() && now.pcs[0].backups == 0 && now.pcs[0].warning.is_none());
    assert_eq!(back_up(&office), State::Good);
    assert_eq!(versions(&archive), [1]);
    newest_is_right(&room, &archive);
    assert!(keeps_now(&host).tested.is_none(), "nobody has tested this one");
    assert_eq!(back_up(&office), State::Good);
    // it's gone in some other way
    fs::remove_file(&archive).unwrap();
    let state = back_up(&office);
    assert!(matches!(&state, State::Failed { why, .. } if why.contains("doesn't have this backup")), "{state:?}");
    assert!(!archive.exists());
}

/// A PC restores its files, and old versions wait for a week. That it has to begin again then is tried in furl-tests, as it gets ten minutes here.
#[test]
fn a_pc_that_reads() {
    let (room, stop) = (Room::new("reads"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    act(&*host, Command::SetRule { keep: Keep { days: 1, ..Default::default() }, limit: 0 });
    assert_eq!(back_up(&office), State::Good);
    let far = read_it(&room);
    let reads = || furl_engine::MadeUp::read_at(&far, 0, &mut [0; 10]).is_ok();
    let start = time();
    for day in 0..7 {
        host.look_after(start + day * DAY, &stop);
        assert!(reads() && versions(&archive) == [1, 2], "day {day}");
    }
    drop(far);
    // on a busy PC it takes the server a moment to notice that nobody reads any more
    let begin = Instant::now();
    while versions(&archive) != [2] {
        assert!(begin.elapsed() < Duration::from_secs(20), "{:?}", versions(&archive));
        std::thread::sleep(Duration::from_millis(50));
        host.look_after(start + 7 * DAY, &stop);
    }
}

/// The disk is full, or the whole folder is gone.
#[test]
fn a_disk_that_fails() {
    let (room, stop) = (Room::new("disk"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    // in the place of the file that would become the new settings
    fs::create_dir(room.0.join("backups/Furl Backup Server.new")).unwrap();
    host.look_after(time(), &stop);
    assert!(keeps_now(&host).tested.is_some(), "it isn't tested again every minute");
    fs::remove_dir(room.0.join("backups/Furl Backup Server.new")).unwrap();

    // old versions can't be deleted, but that isn't because of the newest one
    act(&*host, Command::SetRule { keep: Keep { days: 1, ..Default::default() }, limit: 0 });
    back_up(&office);
    let pages = archive.with_extension("pages");
    fs::rename(&pages, room.0.join("pages")).unwrap();
    fs::create_dir(&pages).unwrap();
    host.look_after(time() + 2 * DAY, &stop);
    let warning = keeps_now(&host).pcs.remove(0).warning;
    assert!(
        matches!(&warning, Some(Warning::Untidy { backup, why }) if backup == "Daily" && !why.is_empty()),
        "{warning:?}"
    );
    fs::remove_dir(&pages).unwrap();
    fs::rename(room.0.join("pages"), &pages).unwrap();
    host.look_after(time() + 3 * DAY, &stop);
    assert_eq!((keeps_now(&host).pcs[0].warning.clone(), versions(&archive)), (None, vec![2]));

    fs::rename(room.0.join("backups"), room.0.join("away")).unwrap();
    let now = keeps_now(&host);
    fs::rename(room.0.join("away"), room.0.join("backups")).unwrap();
    assert!(now.pcs.is_empty() && now.problem.unwrap().contains("can't be read"));
    assert!(keeps_now(&host).problem.is_none());
}

/// Somebody has taken over the PC, deletes the files and makes one backup after the other. Whatever he does in a day, the version of the day before stays.
#[test]
fn many_versions_in_a_row() {
    let (room, stop) = (Room::new("in-a-row"), StopToken::new());
    let (host, address) = room.host().unwrap();
    let (office, archive) = connected(&room, &host, address);
    act(&*host, Command::SetRule { keep: Keep { last: 1, days: 3, ..Default::default() }, limit: 0 });
    // the good one is from yesterday, by the clock of the server
    let pages = archive.with_extension("pages");
    let mut all = fs::read(&pages).unwrap();
    all[..8].copy_from_slice(&(time() - DAY).to_le_bytes());
    fs::write(&pages, all).unwrap();
    fs::write(room.0.join("Work/0"), "").unwrap();
    for _ in 0..6 {
        assert_eq!(back_up(&office), State::Good);
    }
    host.look_after(time(), &stop);
    assert_eq!(versions(&archive).len(), 7, "nobody loses a backup of today");
    host.look_after(time() + 2 * DAY, &stop);
    let left = versions(&archive);
    // one more if it is midnight just now
    assert!(left[0] == 1 && *left.last().unwrap() == 7 && left.len() <= 3, "{left:?}");
}

/// Old versions go by what stands in the settings. So if nobody can read these, nothing happens at all.
#[test]
fn settings_that_nobody_can_read() {
    let room = Room::new("damaged");
    drop(room.host().unwrap());
    let good = fs::read_to_string(room.settings()).unwrap();
    fs::write(room.settings(), &good[..good.len() / 2]).unwrap();
    assert!(room.host().err().unwrap().contains("damaged"));
    assert_eq!(fs::read_to_string(room.settings()).unwrap(), good[..good.len() / 2]);
    // from another PC, which has the key
    let key = good.split('"').find(|x| x.starts_with("Furl Backup Server ")).unwrap();
    fs::write(room.settings(), good.replace(key, "Furl Backup Server of another PC")).unwrap();
    assert!(room.host().err().unwrap().contains("another PC"));
    fs::write(room.settings(), &good).unwrap();
    assert!(room.host().is_ok());
}
