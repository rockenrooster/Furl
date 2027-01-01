//! What the window gets to see of the real service, and what it can do there. No shadow copies and no real drives.
#![cfg(windows)]
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use furl_backup::{Identity, Server, listen};
use furl_backup_app::keeper::Now;
use furl_backup_app::model::{
    Answer, Backend, Command, Drive, Keeps, Pc, Seen, State, Stick, StickStep, StickTo, Sticks, Update, UsbDrive, View,
    Warning,
};
use furl_backup_app::office::{Around, Neighbour, Office, time};
use furl_backup_app::pipe::Desk;
use furl_backup_app::profile::{Profile, Target, What};
use furl_backup_app::rescue::READS;
use furl_backup_app::service::Service;
use furl_backup_app::store::Store;
use furl_backup_app::when::DAY;
use furl_engine::{StopToken, open};

/// Somebody who sits at this PC.
const ME: &str = "S-1-5-21-1-2-3-1001";
fn act(desk: &impl Desk, command: Command) -> Answer {
    desk.act(command, ME)
}

/// A folder that goes with this.
struct Room(PathBuf);
impl Room {
    fn new(name: &str) -> Self {
        let room = std::env::temp_dir().join(format!("furl-backup-office-{name}-{}", std::process::id()));
        for folder in ["Work", "settings", "backups"] {
            fs::create_dir_all(room.join(folder)).unwrap();
        }
        fs::write(room.join("Work/a.txt"), "text").unwrap();
        Self(room)
    }
    fn office(&self) -> Office {
        let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
        Office::new(Service::new(Store::new(&self.0.join("settings")), program, "PC", false, time()), AROUND)
    }
    fn profile(&self, name: &str, target: Target) -> Profile {
        Profile::new(0, 0, name, What::Files(vec![self.0.join("Work")]), target)
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn pretended() -> Vec<Drive> {
    vec![Drive { root: "Q:\\".into(), label: "Data".into(), used: 1, size: 2, is_system: false, as_image: true }]
}
const AROUND: Around = Around {
    drives: pretended,
    servers: |_| vec![("Attic".into(), "10.0.0.2:47820".into())],
    // "NAS" wants a password, and has got the right one as soon as this folder is there
    is_closed: |path| {
        let is_it = path.to_string_lossy().starts_with(r"\\NAS\");
        (is_it && !std::env::temp_dir().join(signed_in()).exists()).then(|| "NAS".into())
    },
    sign_in: |_, user, password| {
        if (user, password) != ("Anna", "right") {
            return Err("wrong".into());
        }
        fs::create_dir(std::env::temp_dir().join(signed_in())).map_err(|e| e.to_string())
    },
    // what must not go is in the name of the model
    usb_drives: |stays| {
        let model = stays.folders.iter().map(|x| x.to_string_lossy()).collect::<Vec<_>>().join("|");
        let drive = |number: u32| UsbDrive {
            number,
            model: model.clone(),
            serial: stays.own.owners.iter().map(|x| format!("{x:x}")).collect(),
            size: 1 << 34,
            volumes: vec!["E: (Photos)".into()],
            is_blank: false,
            refused: None,
        };
        let (backups, unsure) = (vec!["Laptop (Daily)".into()], Some("It's locked.".into()));
        Ok(vec![
            Seen { drive: drive(2), backups: Vec::new(), unsure: None },
            Seen { drive: drive(3), backups, unsure: None },
            Seen { drive: drive(4), backups: Vec::new(), unsure },
        ])
    },
    // onto "good" works, onto "bad" doesn't, and with "slow" it waits until somebody stops it
    make_stick: |to, _, report, stop| {
        let path = match to {
            StickTo::Iso(path) => path,
            StickTo::Usb(told) => {
                assert!(told.drive.number != 2, "a mistake in there");
                return Err(format!("{} and {:?}", told.backups.join(", "), told.unsure));
            }
        };
        report(StickStep::Writing, 0.25);
        while path == "slow" && !stop.stopped() {
            std::thread::sleep(Duration::from_millis(5));
        }
        if path == "good" { Ok(()) } else { Err("no room".into()) }
    },
};
fn signed_in() -> String {
    format!("furl-backup-signed-in-{}", std::process::id())
}
/// Until nothing is going on any more.
fn finish(office: &Office) -> View {
    let began = Instant::now();
    loop {
        office.tick(Now { time: time(), on_for: u64::MAX, on_battery: false, is_anybody_there: true }).unwrap();
        let view = office.look(true);
        if !view.backups.iter().any(|x| matches!(x.state, State::Running { .. } | State::Waiting)) {
            return view;
        }
        assert!(began.elapsed() < Duration::from_secs(60), "it never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn no(answer: Answer) -> String {
    if let Answer::No(why) = answer { why } else { panic!("{answer:?}") }
}

#[test]
fn a_backup_from_the_window() {
    let room = Room::new("folder");
    let office = room.office();
    let view = office.look(true);
    assert_eq!((view.pc.as_str(), view.drives, view.may_change), ("PC", pretended(), true));
    assert!(view.backups.is_empty() && view.problem.is_none() && !office.look(false).may_change);

    let to = room.0.join("backups");
    // or the second one of the same day would take the place of the first
    let daily = Profile { keep: None, ..room.profile("Daily", Target::Folder(to.clone())) };
    assert_eq!(act(&office, Command::Set(Box::new(daily.clone()))), Answer::Done);
    let view = office.look(true);
    let one = &view.backups[0];
    assert_eq!((&one.state, one.last_good, &one.archive), (&State::New, None, &None));
    assert!(one.profile.id == 1 && one.profile.owner != 0 && one.profile.reader == ME, "the service says whose it is");
    // the same once more would be in the same place
    assert!(
        no(act(&office, Command::Set(Box::new(daily.clone())))).contains("another name") || view.backups.len() == 1
    );
    assert!(
        no(act(&office, Command::Set(Box::new(Profile { what: What::Files(vec![]), ..daily })))).contains("Choose")
    );

    // in use, so it can't be read
    let locked = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::write(room.0.join("Work/locked.txt"), "x").unwrap();
        fs::OpenOptions::new().read(true).share_mode(0).open(room.0.join("Work/locked.txt")).unwrap()
    };
    let one = finish(&office).backups.remove(0);
    assert_eq!((&one.state, one.versions, one.unread), (&State::Good, Some(1), 1), "{one:?}");
    assert!(one.skipped[0].0.ends_with("locked.txt"), "{:?}", one.skipped);
    assert!(one.next.unwrap() > time() && one.last_good.unwrap() <= time());
    let archive = PathBuf::from(one.archive.as_ref().unwrap());
    assert_eq!(one.size, Some(fs::metadata(&archive).unwrap().len()));
    drop(locked);

    // all of it is still there after the next start of the PC
    drop(office);
    let office = room.office();
    assert_eq!(office.look(true).backups[0], one);
    assert_eq!(act(&office, Command::BackUpNow { id: 1 }), Answer::Done);
    assert_eq!(office.look(true).backups[0].state, State::Waiting);
    let mut one = finish(&office).backups.remove(0);
    assert_eq!((&one.state, one.versions, one.unread), (&State::Good, Some(2), 0));
    assert!(no(act(&office, Command::BackUpNow { id: 2 })).contains("isn't there"));
    assert_eq!(act(&office, Command::Stop { id: 1 }), Answer::Done, "nothing is going on, and that's fine");
    assert!(office.is_his(1, ME) && !office.is_his(1, "S-1-5-21-1-2-3-1002") && !office.is_his(2, ME));

    // another name, and nothing by itself; the archive stays the same
    (one.profile.name, one.profile.paused) = ("Every day".into(), true);
    assert_eq!(act(&office, Command::Set(Box::new(one.profile.clone()))), Answer::Done);
    let now = office.look(true).backups.remove(0);
    assert_eq!((now.state, now.next, now.archive), (State::Paused, None, one.archive.clone()));
    // it is gone, and nobody begins a new one without a word
    fs::rename(&archive, room.0.join("away.furl")).unwrap();
    act(&office, Command::BackUpNow { id: 1 });
    assert_eq!(finish(&office).backups[0].state, State::Paused);
    assert!(!archive.exists());
    one.profile.paused = false;
    act(&office, Command::Set(Box::new(one.profile)));
    let state = office.look(true).backups.remove(0).state;
    assert!(matches!(&state, State::Failed { why, .. } if why.contains("isn't there any more")), "{state:?}");

    fs::rename(room.0.join("away.furl"), &archive).unwrap();
    assert_eq!(act(&office, Command::Remove { id: 1 }), Answer::Done);
    assert!(finish(&office).backups.is_empty() && archive.exists(), "what there is stays");
}

/// What people want, and when there is time for it.
#[test]
fn updates() {
    let room = Room::new("updates");
    let office = || room.office().with_server(Store::new(&room.0.join("settings")), Box::new(Server2::default()));
    let one = office();
    assert!(!one.look(true).updates_itself, "only if somebody wants that");
    let quiet = one.seen(5, true);
    assert!(
        !quiet.always && !quiet.now && !quiet.is_idle && quiet.newest == 0,
        "a window has asked just now: {quiet:?}"
    );
    let some = Update { version: "9.0.0".into(), is_coming: false, why: None };
    one.note_update(Some(some.clone()));
    assert_eq!(one.look(false).update, Some(some.clone()));
    // whoever wants it now has the window open, and that is fine
    assert_eq!(act(&one, Command::UpdateNow), Answer::Done);
    assert!(one.seen(5, true).now && one.seen(5, true).is_idle && !one.seen(5, false).is_idle);
    one.note_update(Some(Update { why: Some("no internet".into()), ..some }));
    assert!(!one.seen(5, true).now, "it isn't tried for ever");
    assert_eq!(act(&one, Command::UpdateItself { on: true }), Answer::Done);
    drop(one);
    let one = office();
    assert!(one.seen(5, true).always && one.seen(5, true).is_idle && one.look(true).updates_itself);
    assert_eq!(act(&one, Command::UpdateItself { on: false }), Answer::Done);
    assert!(!one.seen(5, true).always);
}

#[test]
fn a_folder_on_another_pc() {
    let room = Room::new("share");
    let office = room.office();
    assert_eq!(act(&office, Command::FindServers), Answer::Found(vec![("Attic".into(), "10.0.0.2:47820".into())]));
    let there = r"\\NAS\Backups";
    let set = || act(&office, Command::Set(Box::new(room.profile("Daily", Target::Folder(there.into())))));
    let sign_in = |password: &str| {
        let (folder, user, password) = (there.into(), "Anna".into(), password.into());
        act(&office, Command::SignIn { folder, user, password })
    };
    assert_eq!(set(), Answer::SignIn { pc: "NAS".into() });
    assert!(office.look(true).backups.is_empty(), "nothing is half done");
    assert_eq!(no(sign_in("wrong")), "wrong");
    assert_eq!(set(), Answer::SignIn { pc: "NAS".into() });
    assert_eq!(sign_in("right"), Answer::Done);
    assert_eq!(set(), Answer::Done);
    fs::remove_dir(std::env::temp_dir().join(signed_in())).unwrap();
    for file in fs::read_dir(room.0.join("settings")).unwrap() {
        let text = fs::read_to_string(file.unwrap().path()).unwrap();
        assert!(!text.contains("right") && !text.contains("Anna"), "{text}");
    }
}

#[test]
fn settings_that_nobody_can_read() {
    let room = Room::new("damaged");
    fs::write(room.0.join("settings/profiles.json"), "{").unwrap();
    let office = room.office();
    let view = office.look(true);
    assert!(view.problem.unwrap().contains("damaged") && view.may_change);
    let now = Now { time: time(), on_for: u64::MAX, on_battery: false, is_anybody_there: true };
    assert!(office.tick(now).is_err());
    // nobody has to open the window to hear of it
    assert!(office.news(Now { is_anybody_there: false, ..now }).is_empty());
    assert!(office.news(now)[0].contains("nothing is backed up") && office.news(now).is_empty());
    for command in [Command::BackUpNow { id: 1 }, Command::Connect { address: "a".into(), code: "K7QF-2MXR".into() }] {
        assert!(no(act(&office, command)).contains("damaged"));
    }
    assert_eq!(fs::read(room.0.join("settings/profiles.json")).unwrap(), b"{");
}

/// What people are told to do then works: another folder for the settings, and other names for the backups. And what this PC keeps for others goes on all the time.
#[test]
fn begun_anew_after_damage() {
    let room = Room::new("anew");
    let (settings, server) = (room.0.join("settings"), Server2::default());
    let office = || room.office().with_server(Store::new(&settings), Box::new(server.clone()));
    let keeps = room.0.join("others");
    fs::create_dir(&keeps).unwrap();
    fs::write(keeps.join("Furl Backup Server.json"), "").unwrap();
    let keep = Command::KeepForOthers { folder: keeps.to_str().map(Into::into) };
    let profile = |name: &str| room.profile(name, Target::Folder(room.0.join("backups")));
    let set = |office: &Office, name: &str| act(office, Command::Set(Box::new(profile(name))));
    let one = office();
    assert_eq!((act(&one, keep.clone()), set(&one, "Daily")), (Answer::Done, Answer::Done));
    let archive = PathBuf::from(finish(&one).backups.remove(0).archive.unwrap());
    drop(one);

    let good = fs::read(settings.join("profiles.json")).unwrap();
    fs::write(settings.join("profiles.json"), &good[..good.len() / 2]).unwrap();
    *server.0.lock().unwrap() = There::default();
    let one = office();
    assert!(one.look(true).problem.unwrap().contains("rename the folder"));
    one.watch_server(true);
    assert!(server.0.lock().unwrap().folder.as_deref() == Some(&keeps), "the other PCs can still be backed up");
    drop(one);

    fs::rename(&settings, room.0.join("settings, damaged")).unwrap();
    fs::create_dir(&settings).unwrap();
    let one = office();
    assert!(one.look(true).problem.is_none());
    // that is why they need new names
    assert_eq!(set(&one, "Daily"), Answer::Done);
    let state = finish(&one).backups.remove(0).state;
    assert!(matches!(&state, State::Failed { why, .. } if why.contains("belongs to another backup")), "{state:?}");
    assert_eq!((act(&one, Command::Remove { id: 1 }), set(&one, "Daily 2")), (Answer::Done, Answer::Done));
    let view = finish(&one);
    assert!(view.backups.len() == 1 && view.backups[0].state == State::Good, "{view:?}");
    assert!(archive.exists(), "what there was before is still there");
    // the same folder, and not one within it
    assert_eq!(act(&one, keep), Answer::Done);
    assert!(Path::new(&one.look(true).keeps.unwrap().folder) == keeps);
}
/// Only where the backups of the others are is forgotten: this PC goes on with its own, and people hear what to do.
#[test]
fn a_forgotten_folder() {
    let room = Room::new("forgotten");
    let server = Server2::default();
    fs::write(room.0.join("settings/server.json"), "{").unwrap();
    let office = room.office().with_server(Store::new(&room.0.join("settings")), Box::new(server));
    assert!(office.look(true).problem.is_none() && office.watch_server(false).is_empty());
    let news = office.watch_server(true);
    assert!(news.len() == 1 && news[0].contains("choose the same folder"), "{news:?}");
    assert!(office.watch_server(true).is_empty(), "once");
    let folder = room.0.join("others");
    assert_eq!(act(&office, Command::KeepForOthers { folder: folder.to_str().map(Into::into) }), Answer::Done);
    assert!(office.look(true).keeps.is_some() && office.watch_server(true).is_empty());
}

/// The window doesn't say that all is well, and says what to do.
#[test]
fn days_on_battery() {
    let room = Room::new("battery");
    let office = room.office();
    act(&office, Command::Set(Box::new(room.profile("Daily", Target::Folder(room.0.join("backups"))))));
    assert_eq!(finish(&office).backups[0].state, State::Good);
    let later = Now { time: time() + 10 * DAY, on_for: u64::MAX, on_battery: true, is_anybody_there: true };
    assert!(office.news(later)[0].contains("10 days old"));
    let state = office.look(true).backups.remove(0).state;
    assert!(matches!(&state, State::Failed { why, trouble: Some(_) } if why.contains("battery")), "{state:?}");
}

#[test]
fn connected_from_the_window() {
    let room = Room::new("server");
    let name = format!("furl-test-office-{}", std::process::id());
    let me = Identity::make(&name).unwrap();
    struct Key(String);
    impl Drop for Key {
        fn drop(&mut self) {
            let _ = Identity::delete(&self.0);
        }
    }
    let _key = Key(name);
    let (server, door) = (Server::new(&room.0.join("backups")), TcpListener::bind("127.0.0.1:0").unwrap());
    let address = door.local_addr().unwrap().to_string();
    let its = server.clone();
    std::thread::spawn(move || listen(&door, &Arc::new(me), &its));

    let office = room.office();
    let connect = |code: &str| act(&office, Command::Connect { address: address.clone(), code: code.into() });
    assert!(no(connect("K7QF")).contains("can't be the code"));
    let code = server.invite().unwrap().to_string();
    let wrong = if code.starts_with('A') { "BBBB-BBBB" } else { "AAAA-AAAA" };
    no(connect(wrong));
    assert!(office.look(true).servers.is_empty());
    let nowhere = Command::Connect { address: "127.0.0.1:9".into(), code: code.clone() };
    assert!(no(act(&office, nowhere)).contains("can't reach"));
    assert_eq!(connect(&code.to_lowercase()), Answer::Done);
    let there = office.look(true).servers.remove(0);
    assert_eq!(there.name, "127.0.0.1", "nobody has given it a name so far");
    // once more, and it is still the same PC for the server
    assert_eq!(connect(&server.invite().unwrap().to_string()), Answer::Done);
    assert_eq!((office.look(true).servers.len(), server.pcs().unwrap().len()), (1, 1));

    // through there at 1 MB a second, as somebody has chosen
    let mut x = 1u64;
    let noise = std::iter::repeat_with(|| {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (x >> 33) as u8
    });
    fs::write(room.0.join("Work/noise"), noise.take(3_000_000).collect::<Vec<u8>>()).unwrap();
    let to = Target::Server { fingerprint: there.fingerprint.clone(), name: "Attic".into() };
    let slow = Profile { most_mb: 1, ..room.profile("Daily", to) };
    assert_eq!(act(&office, Command::Set(Box::new(slow))), Answer::Done);
    let began = Instant::now();
    let view = finish(&office);
    assert_eq!((&view.backups[0].state, view.backups[0].versions), (&State::Good, Some(1)), "{view:?}");
    assert!(began.elapsed() >= Duration::from_secs(2), "{:?}", began.elapsed());
    assert_eq!(view.servers[0].name, "Attic");
    let archive = room.0.join("backups/PC/Daily.furl");
    assert_eq!(open(&archive, "", &StopToken::new()).unwrap().info().versions.len(), 1);

    // not as long as a backup needs it, and afterwards this PC is somebody else
    let disconnect = || act(&office, Command::Disconnect { fingerprint: there.fingerprint.clone() });
    assert!(no(disconnect()).contains("still backups"));
    act(&office, Command::Remove { id: 1 });
    assert_eq!(disconnect(), Answer::Done);
    assert!(office.look(true).servers.is_empty());
    assert_eq!(connect(&server.invite().unwrap().to_string()), Answer::Done);
    assert_eq!(server.pcs().unwrap().len(), 2);
    assert_eq!(disconnect(), Answer::Done, "or its key would stay on this PC");
}

/// The service that keeps the backups of other PCs, pretended.
#[derive(Clone, Default)]
struct Server2(Arc<Mutex<There>>);
#[derive(Default)]
struct There {
    folder: Option<PathBuf>,
    refuses: bool,
    warning: Option<Warning>,
    asked: Vec<Command>,
}
impl Backend for Server2 {
    fn look(&self) -> Option<View> {
        let there = self.0.lock().unwrap();
        let folder = there.folder.as_ref()?.to_string_lossy().into_owned();
        let (name, warning) = ("Laptop".into(), there.warning.clone());
        let pc = Pc { name, fingerprint: "ab".into(), backups: 1, size: 1, last: None, is_read: false, warning };
        Some(View { keeps: Some(Keeps { folder, pcs: vec![pc], ..Default::default() }), ..Default::default() })
    }
    fn act(&self, command: Command) -> Answer {
        self.0.lock().unwrap().asked.push(command);
        Answer::Done
    }
}
impl Neighbour for Server2 {
    fn start(&self, folder: &Path, reader: &str) -> Result<(), String> {
        assert_eq!(reader, ME);
        let mut there = self.0.lock().unwrap();
        if there.refuses {
            return Err("no".into());
        }
        there.folder = Some(folder.into());
        Ok(())
    }
    fn stop(&self) -> Result<(), String> {
        self.0.lock().unwrap().folder = None;
        Ok(())
    }
}

#[test]
fn backups_of_other_pcs() {
    let room = Room::new("keeps");
    let server = Server2::default();
    let office = || room.office().with_server(Store::new(&room.0.join("settings")), Box::new(server.clone()));
    let one = office();
    let keep = |folder: Option<&str>| act(&one, Command::KeepForOthers { folder: folder.map(Into::into) });
    assert!(one.look(true).keeps.is_none() && one.watch_server(true).is_empty());
    assert!(no(act(&one, Command::Invite)).contains("doesn't keep"));
    assert!(no(keep(Some("backups"))).contains("Choose a folder"));
    server.0.lock().unwrap().refuses = true;
    assert_eq!(no(keep(Some("Q:\\Backups"))), "no");
    assert!(one.look(true).keeps.is_none(), "it isn't on if it can't be");
    server.0.lock().unwrap().refuses = false;
    // the server never gets a whole drive
    assert_eq!(keep(Some("Q:\\")), Answer::Done);
    assert_eq!(one.look(true).keeps.unwrap().folder, "Q:\\Furl Backups");
    assert_eq!(act(&one, Command::Invite), Answer::Done);
    assert_eq!(server.0.lock().unwrap().asked, [Command::Invite]);

    // each thing is said once, until it is over
    assert!(one.watch_server(true).is_empty());
    server.0.lock().unwrap().warning =
        Some(Warning::Unusual { backup: "Daily".into(), version: 3, is_less: false, archive: None });
    let news = one.watch_server(true);
    assert!(news.len() == 1 && news[0].contains("ransomware") && news[0].contains("Laptop"), "{news:?}");
    assert!(one.watch_server(true).is_empty());
    server.0.lock().unwrap().warning =
        Some(Warning::Unusual { backup: "Daily".into(), version: 4, is_less: true, archive: None });
    assert!(one.watch_server(true)[0].starts_with("More than half of the files are gone"));
    server.0.lock().unwrap().warning = Some(Warning::Full);
    assert!(one.watch_server(false).is_empty(), "nobody is there");
    assert_eq!(one.watch_server(true).len(), 1);
    server.0.lock().unwrap().warning = None;
    assert!(one.watch_server(true).is_empty());
    server.0.lock().unwrap().warning = Some(Warning::Full);
    assert_eq!(one.watch_server(true).len(), 1);

    // the server has crashed, and after the next start of the PC it isn't there either: both times it is started again
    let folder = room.0.join("backups");
    fs::write(folder.join("Furl Backup Server.json"), "").unwrap();
    assert_eq!(keep(folder.to_str()), Answer::Done);
    drop(one);
    *server.0.lock().unwrap() = There::default();
    let one = office();
    let problem = || one.look(true).keeps.unwrap().problem;
    assert!(Path::new(&one.look(true).keeps.unwrap().folder) == folder && problem().is_some());
    server.0.lock().unwrap().refuses = true;
    assert!(one.watch_server(true).is_empty(), "a drive can take a moment");
    assert_eq!(problem().as_deref(), Some("no"));
    let news = one.watch_server(true);
    assert!(news.len() == 1 && news[0].ends_with("no") && one.watch_server(true).is_empty(), "{news:?}");
    server.0.lock().unwrap().refuses = false;
    one.watch_server(true);
    assert!(problem().is_none());

    // another drive is there now, or none: nobody begins anew without a word
    server.0.lock().unwrap().folder = None;
    fs::rename(&folder, room.0.join("away")).unwrap();
    for news in [0, 1, 0] {
        assert_eq!(one.watch_server(true).len(), news);
        assert!(problem().unwrap().contains("isn't there any more") && !folder.exists());
    }
    fs::rename(room.0.join("away"), &folder).unwrap();
    assert!(one.watch_server(true).is_empty() && one.look(true).keeps.unwrap().pcs.len() == 1);
    assert_eq!(act(&one, Command::KeepForOthers { folder: None }), Answer::Done);
    assert!(office().look(true).keeps.is_none() && server.0.lock().unwrap().folder.is_none());
}

/// A USB stick is made beside everything else, one at a time. Furl Backup remembers it, and says when it is too old for the backups of today.
#[test]
fn usb_sticks() {
    let room = Room::new("sticks");
    let settings = room.0.join("settings");
    let begin = || {
        let service = Service::new(Store::new(&settings), Path::new("none"), "PC", false, 1);
        Office::new(service, AROUND).with_sticks(Store::new(&settings))
    };
    let office = begin();
    let to = room.0.join("Backups");
    let set = Command::Set(Box::new(room.profile("Daily", Target::Folder(to.clone()))));
    assert_eq!(office.act(set, ""), Answer::Done);
    let Answer::Usb(drives) = office.act(Command::FindUsb, "") else { panic!() };
    assert_eq!(drives[0].drive.model, to.to_string_lossy(), "where the backups go is never offered");
    assert_eq!(office.act(Command::Remove { id: 1 }, ""), Answer::Done); // the rest is not about that
    let now = |time| Now { time, on_for: 1, on_battery: false, is_anybody_there: false };

    let sticks = || office.look(true).sticks;
    let make = |path: &str| office.act(Command::MakeStick { to: StickTo::Iso(path.into()) }, "");
    let wait = || {
        while sticks().making.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    assert_eq!(make("slow"), Answer::Done);
    while sticks().making != Some((StickStep::Writing, 0.25)) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(make("good"), Answer::No(_)), "one at a time");
    assert!(!office.seen(1, true).is_nearly_idle, "no update in the middle of it");
    assert_eq!(office.act(Command::StopStick, ""), Answer::Done);
    wait();
    assert_eq!(sticks(), Sticks::default(), "whoever stops it knows why there is none");
    assert!(office.seen(1, true).is_nearly_idle);

    assert_eq!(make("bad"), Answer::Done);
    wait();
    assert_eq!(sticks().last, Some(Err("no room".into())));
    let broken = Command::MakeStick { to: StickTo::Usb(drives[0].clone()) };
    assert_eq!(office.act(broken, ""), Answer::Done);
    wait();
    assert!(
        matches!(sticks().last, Some(Err(_))) && sticks().made.is_empty(),
        "nor does a mistake of ours last for ever"
    );

    assert_eq!(make("good"), Answer::Done);
    wait();
    let made = sticks();
    assert!(made.last == Some(Ok(())) && made.made.len() == 1 && !made.is_too_old && made.made[0].reads == READS);
    assert!(office.news(now(1)).is_empty());
    assert_eq!(begin().look(true).sticks.made, made.made, "also after the next start of the PC");

    // another one from long ago, and a newer Furl since then
    let old = Stick { made: 5, reads: READS - 1 };
    Store::new(&settings).save_sticks(&[old.clone(), made.made[0].clone()], READS - 1).unwrap();
    let office = begin();
    assert!(office.look(true).sticks.is_too_old && office.look(true).sticks.made[1] == old, "the newest first");
    assert!(office.news(now(2)).is_empty(), "there is nobody who could hear it");
    let there = Now { is_anybody_there: true, ..now(3) };
    let news = office.news(there);
    assert!(news.len() == 1 && news[0].contains("make a new one"), "{news:?}");
    assert!(office.news(there).is_empty() && begin().news(there).is_empty(), "once is enough");
    assert_eq!(office.act(Command::ForgetStick { made: 5 }, ""), Answer::Done);
    let left = office.look(true).sticks;
    assert!(!left.is_too_old && left.made == made.made && begin().look(true).sticks.made == made.made);
}

/// What must not be erased, and what people have to read before a drive is.
#[test]
fn drives_for_a_stick() {
    let room = Room::new("drives");
    let settings = room.0.join("settings");
    let server = Server2::default();
    let begin = || {
        let service = Service::new(Store::new(&settings), Path::new("none"), "PC", false, 1);
        let office = Office::new(service, AROUND).with_server(Store::new(&settings), Box::new(server.clone()));
        office.with_sticks(Store::new(&settings))
    };
    let (office, to) = (begin(), room.0.join("Backups"));
    let set = Command::Set(Box::new(room.profile("Daily", Target::Folder(to.clone()))));
    assert_eq!(act(&office, set), Answer::Done);
    let Answer::Usb(all) = act(&office, Command::FindUsb) else { panic!() };
    let owner = office.look(true).backups[0].profile.owner;
    assert_eq!((&all[0].drive.model[..], &all[0].drive.serial), (&to.to_string_lossy()[..], &format!("{owner:x}")));
    assert!(all[1].backups == ["Laptop (Daily)"] && all[2].unsure.is_some());

    // whoever makes the stick hears what people have read before they agreed, and not what somebody has found since then
    let make = |office: &Office, drive: &Seen| {
        let done = act(office, Command::MakeStick { to: StickTo::Usb(drive.clone()) });
        while office.look(true).sticks.making.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
        (done, office.look(true).sticks.last.and_then(Result::err).unwrap_or_default())
    };
    assert_eq!(make(&office, &all[1]).1, "Laptop (Daily) and None");
    assert!(make(&office, &all[2]).1.contains("It's locked"));
    assert_eq!(make(&office, &Seen { backups: Vec::new(), ..all[1].clone() }).1, " and None");

    // Nobody can read which backups there are, or whether this PC keeps those of others. Then the drive that they are on would look like any other.
    for (file, text) in [("profiles.json", "{ \"version\": 99 }"), ("server.json", "{")] {
        let before = fs::read(settings.join(file));
        fs::write(settings.join(file), text).unwrap();
        let office = begin();
        let why = no(act(&office, Command::FindUsb));
        assert!(why.contains("can't tell which drives your backups are on") && why.len() > 100, "{file}: {why}");
        no(act(&office, Command::MakeStick { to: StickTo::Usb(all[0].clone()) }));
        let now = office.look(true).sticks;
        assert!(now.making.is_none() && now.last.is_none(), "{file}: {now:?}");
        // an ISO file erases nothing, and somebody with damaged settings may need it soon
        assert_eq!(act(&office, Command::MakeStick { to: StickTo::Iso("good".into()) }), Answer::Done);
        while office.look(true).sticks.making.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(office.look(true).sticks.last, Some(Ok(())), "{file}");
        match before {
            Ok(before) => fs::write(settings.join(file), before).unwrap(),
            Err(_) => fs::remove_file(settings.join(file)).unwrap(),
        }
    }
    assert!(matches!(act(&begin(), Command::FindUsb), Answer::Usb(_)));
}
