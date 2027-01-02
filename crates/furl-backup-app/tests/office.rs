//! What the window gets to see of the real service, and what it can do there. No shadow copies and no real drives.
#![cfg(windows)]
use std::collections::BTreeMap;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use furl_backup::{Identity, Kept, Lasting, Persistence, Server, Tidied, listen};
use furl_backup_app::keeper::Now;
use furl_backup_app::model::{
    Answer, Backend, Command, Drive, Keeps, Pc, Seen, State, Stick, StickStep, StickTo, Sticks, Update, UsbDrive, View,
    Warning,
};
use furl_backup_app::office::{Around, Neighbour, Office, time};
use furl_backup_app::pipe::{Desk, Pipe, stop_listening};
use furl_backup_app::profile::{Profile, Target, What};
use furl_backup_app::rescue::READS;
use furl_backup_app::service::Service;
use furl_backup_app::store::Store;
use furl_backup_app::when::DAY;
use furl_engine::archive::ledger::PAGE;
use furl_engine::{Archive, Keep, MadeUp, StopToken, mount, open, snapshot, unmount};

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
    let office = || room.office().with_server(Store::new(&room.0.join("settings")), Arc::new(Server2::default()));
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
    assert!(one.seen(5, true).always && one.seen(5, true).is_idle);
    // the icon beside the clock asks all the time, and that is no window in which somebody does something
    assert!(one.look_for_icon(false).updates_itself && one.seen(5, true).is_idle);
    assert!(one.look(true).updates_itself && !one.seen(5, true).is_idle);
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
    let office = || room.office().with_server(Store::new(&settings), Arc::new(server.clone()));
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
    let office = room.office().with_server(Store::new(&room.0.join("settings")), Arc::new(server));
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

const SOON: Duration = Duration::from_secs(5);
/// Of whoever runs this test (SID).
fn own_account() -> String {
    let who = std::process::Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]).output().unwrap().stdout;
    let who = String::from_utf8_lossy(&who).trim().trim_matches('"').rsplit('"').next().unwrap().to_string();
    assert!(who.starts_with("S-1-5-"), "{who}");
    who
}
/// A PC has lost its settings, or there is a new one: it goes on with a backup that is there. The old PC notices, and adds nothing any more.
#[test]
fn a_backup_goes_on_elsewhere() {
    let (old, new) = (Room::new("goes-on-old"), Room::new("goes-on-new"));
    let to = old.0.join("backups");
    let office = old.office();
    assert_eq!(act(&office, Command::Set(Box::new(old.profile("Daily", Target::Folder(to.clone()))))), Answer::Done);
    assert_eq!(finish(&office).backups[0].state, State::Good);
    let at = || Target::Folder(to.clone());
    assert_eq!(act(&office, Command::FindExisting { at: at() }), Answer::Existing(vec![]), "that one has a job here");

    // another PC, with another name
    let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
    let service = Service::new(Store::new(&new.0.join("settings")), program, "NEW", false, time());
    let there = Office::new(service, AROUND);
    let Answer::Existing(found) = act(&there, Command::FindExisting { at: at() }) else { panic!() };
    assert!(found.len() == 1 && (&found[0].pc[..], &found[0].file[..]) == ("PC", "Daily"), "{found:?}");
    assert!(found[0].versions == 1 && found[0].names == ["Work"] && found[0].refused.is_empty());
    let go_on = |pc: &str, file: &str| Command::Continue {
        // otherwise only one of today would stay
        profile: Box::new(Profile { keep: None, ..new.profile("My files", at()) }),
        pc: pc.into(),
        file: file.into(),
    };
    for (pc, file) in [("PC", "Other"), ("..", "Daily"), (r"PC\..\PC", "Daily"), ("PC", r"..\PC\Daily")] {
        assert!(no(act(&there, go_on(pc, file))).contains("isn't there any more"), "{pc} {file}");
    }
    assert_eq!(act(&there, go_on("PC", "Daily")), Answer::Done);
    assert!(no(act(&there, go_on("PC", "Daily"))).contains("belongs to another backup"));
    fs::write(new.0.join("Work/b.txt"), "from the new one").unwrap();
    let one = finish(&there).backups.remove(0);
    assert_eq!((&one.state, one.versions, &one.profile.name[..]), (&State::Good, Some(2), "My files"));
    assert!(!to.join("NEW").exists() && !one.profile.takes_over, "it lies where it was");

    // the old one is turned on again
    fs::write(old.0.join("Work/a.txt"), "changed").unwrap();
    assert_eq!(act(&office, Command::BackUpNow { id: 1 }), Answer::Done);
    let state = finish(&office).backups.remove(0).state;
    assert!(matches!(&state, State::Failed { why, .. } if why.contains("continued on another PC")), "{state:?}");
    // and the new one goes on, also after a restart
    drop(there);
    let service = Service::new(Store::new(&new.0.join("settings")), program, "NEW", false, time());
    let there = Office::new(service, AROUND);
    assert_eq!(act(&there, Command::BackUpNow { id: 1 }), Answer::Done);
    assert_eq!(finish(&there).backups.remove(0).versions, Some(3));
}
/// Two PCs have a backup of the same name in the same folder, and one of them continues that of the other one. Each has its own archive there, so that works. If a backup here really uses the same archive, people hear what to do, and it helps.
#[test]
fn the_same_name_on_two_pcs() {
    let (old, new) = (Room::new("name-old"), Room::new("name-new"));
    let to = old.0.join("backups");
    let daily = |room: &Room| Profile { keep: None, ..room.profile("Daily", Target::Folder(to.clone())) };
    let office = old.office();
    assert_eq!(act(&office, Command::Set(Box::new(daily(&old)))), Answer::Done);
    assert_eq!(finish(&office).backups[0].state, State::Good);
    let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
    let pc = |name: &str| {
        let service = Service::new(Store::new(&new.0.join("settings")), program, name, false, time());
        Office::new(service, AROUND)
    };
    let go_on = || Command::Continue { profile: Box::new(daily(&new)), pc: "PC".into(), file: "Daily".into() };

    let there = pc("NEW");
    assert_eq!(act(&there, Command::Set(Box::new(daily(&new)))), Answer::Done);
    assert_eq!(finish(&there).backups[0].state, State::Good);
    assert_eq!(act(&there, go_on()), Answer::Done);
    let all = finish(&there).backups;
    assert!(all.iter().all(|x| x.state == State::Good), "{all:?}");
    assert_eq!(all.iter().map(|x| x.versions).collect::<Vec<_>>(), [Some(1), Some(2)]);
    assert!(to.join("NEW/Daily.furl").exists());
    all.iter().for_each(|x| assert_eq!(act(&there, Command::Remove { id: x.profile.id }), Answer::Done));
    drop(there);

    // Windows was installed again, with the same name, and somebody begins anew before he knows better
    let again = pc("PC");
    assert_eq!(act(&again, Command::Set(Box::new(daily(&new)))), Answer::Done);
    let one = finish(&again).backups.remove(0);
    let why = if let State::Failed { why, .. } = &one.state { why } else { panic!("{:?}", one.state) };
    assert!(why.contains("remove this backup from your list"), "{why}");
    assert!(no(act(&again, go_on())).contains("Remove that one from your list"));
    assert_eq!(act(&again, Command::Remove { id: one.profile.id }), Answer::Done);
    assert_eq!(act(&again, go_on()), Answer::Done);
    let one = finish(&again).backups.remove(0);
    assert_eq!((&one.state, one.versions), (&State::Good, Some(3)));
}
/// The same with a server: its owner shows a code for the backups of the old PC, and the new one goes on with them. The old one is refused.
#[test]
fn a_new_pc_goes_on_with_a_server() {
    let (old, new) = (Room::new("server-old"), Room::new("server-new"));
    let name = format!("furl-test-successor-{}", std::process::id());
    let me = Identity::make(&name).unwrap();
    struct Key(String);
    impl Drop for Key {
        fn drop(&mut self) {
            let _ = Identity::delete(&self.0);
        }
    }
    let _key = Key(name);
    let (server, door) = (Server::new(&old.0.join("backups")), TcpListener::bind("127.0.0.1:0").unwrap());
    let address = door.local_addr().unwrap().to_string();
    let its = server.clone();
    std::thread::spawn(move || listen(&door, &Arc::new(me), &its));
    let connect = |office: &Office, code: furl_backup::Code| {
        let code = code.to_string();
        assert_eq!(act(office, Command::Connect { address: address.clone(), code }), Answer::Done);
        Target::Server { fingerprint: office.look(true).servers.remove(0).fingerprint, name: "Attic".into() }
    };
    let office = old.office();
    let to = connect(&office, server.invite().unwrap());
    let profile = Profile { keep: None, ..old.profile("Daily", to.clone()) };
    assert_eq!(act(&office, Command::Set(Box::new(profile))), Answer::Done);
    assert_eq!(finish(&office).backups[0].state, State::Good);
    assert_eq!(act(&office, Command::FindExisting { at: to }), Answer::Existing(vec![]), "that one has a job here");

    let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
    let service = Service::new(Store::new(&new.0.join("settings")), program, "NEW", false, time());
    let there = Office::new(service, AROUND);
    let pc = server.pcs().unwrap().remove(0);
    let to = connect(&there, server.invite_successor(&pc).unwrap());
    let Answer::Existing(found) = act(&there, Command::FindExisting { at: to.clone() }) else { panic!() };
    assert!(found.len() == 1 && found[0].file == "Daily" && found[0].pc.is_empty(), "{found:?}");
    assert!(found[0].versions == 1 && found[0].names == ["Work"] && found[0].refused.is_empty());
    let go_on = |file: &str| Command::Continue {
        profile: Box::new(Profile { keep: None, ..new.profile("My files", to.clone()) }),
        pc: String::new(),
        file: file.into(),
    };
    assert!(no(act(&there, go_on("Other"))).contains("isn't there any more"));
    assert_eq!(act(&there, go_on("Daily")), Answer::Done);
    fs::write(new.0.join("Work/b.txt"), "from the new one").unwrap();
    let one = finish(&there).backups.remove(0);
    assert_eq!((&one.state, one.versions, &one.profile.pc[..]), (&State::Good, Some(2), "NEW"));
    assert_eq!(server.pcs().unwrap().len(), 1);

    assert_eq!(act(&office, Command::BackUpNow { id: 1 }), Answer::Done);
    let state = finish(&office).backups.remove(0).state;
    assert!(matches!(&state, State::Failed { .. }), "{state:?}");
    let archive = pc.folder.join("Daily.furl");
    let versions = || {
        let there = open(&archive, "", &StopToken::new()).unwrap();
        there.info().versions.iter().map(|v| v.number).collect::<Vec<_>>()
    };
    assert_eq!(versions(), [1, 2]);

    // The owner of the server deletes the only version that the new PC has made. What is left is all from the old one.
    let began = Instant::now();
    while let Err(e) = server.delete_versions(&archive, &[2], || Ok(()), None, &StopToken::new()) {
        assert!(began.elapsed() < SOON, "{e}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let id = there.look(true).backups[0].profile.id;
    assert_eq!(act(&there, Command::BackUpNow { id }), Answer::Done);
    assert_eq!(finish(&there).backups[0].state, State::Good);
    assert_eq!(versions(), [1, 3]);
}
/// A backup on a server that stops after the first bytes as soon as somebody wants that, and goes on when he says so.
struct Held {
    far: Lasting,
    /// How many requests there can still be. None: as many as anybody likes.
    left: Mutex<Option<u32>>,
    changed: Condvar,
}
impl Held {
    fn new(far: Lasting) -> Arc<Self> {
        Arc::new(Self { far, left: Mutex::new(None), changed: Condvar::new() })
    }
    fn set(&self, left: Option<u32>) {
        *self.left.lock().unwrap() = left;
        self.changed.notify_all();
    }
    fn until(&self, is_so: impl Fn(Option<u32>) -> bool) {
        let left = self.left.lock().unwrap();
        let wait = self.changed.wait_timeout_while(left, Duration::from_secs(50), |left| !is_so(*left));
        assert!(!wait.unwrap().1.timed_out(), "nobody goes on");
    }
}
impl MadeUp for Held {
    fn size(&self) -> u64 {
        self.far.size()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> furl_engine::Result<usize> {
        self.until(|left| left != Some(0));
        let n = self.far.read_at(offset, to);
        let mut left = self.left.lock().unwrap();
        *left = left.map(|n| n.saturating_sub(1));
        self.changed.notify_all();
        n
    }
    fn is_still(&self) -> bool {
        true
    }
}
type Opened = Box<dyn Archive>;
type Files = BTreeMap<String, Vec<u8>>;
/// What is in a folder that has no folders in it.
fn files_in(folder: &Path) -> Files {
    let all = fs::read_dir(folder).unwrap().map(|x| x.unwrap().path());
    all.map(|x| (x.file_name().unwrap().to_string_lossy().into(), fs::read(&x).unwrap())).collect()
}
/// Nobody can make these smaller.
fn noise(seed: u64, size: usize) -> Vec<u8> {
    let mut x = seed;
    let next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 32) as u8
    };
    std::iter::repeat_with(next).take(size).collect()
}
/// Files come back out of a backup on a server: from the archive over there through the service, which has the key, to somebody without any rights. Backups go on meanwhile, and neither is in the way of the other.
#[test]
fn files_back_from_a_server() {
    let room = Room::new("back");
    let name = format!("furl-test-back-{}", std::process::id());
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
    // the other tests in here write to the same one
    furl_backup_app::log::begin(&room.0, "log.txt");
    let office = Arc::new(room.office());
    let code = server.invite().unwrap().to_string();
    assert_eq!(act(&*office, Command::Connect { address, code }), Answer::Done);
    let fingerprint = office.look(true).servers.remove(0).fingerprint;
    let to = || Target::Server { fingerprint: fingerprint.clone(), name: "Attic".into() };

    let work = room.0.join("Work");
    fs::write(work.join("large.bin"), noise(1, 6_000_000)).unwrap();
    // whoever runs this test has set up the first one, and somebody else the other
    let who = own_account();
    assert_eq!(office.act(Command::Set(Box::new(room.profile("Daily", to()))), &who), Answer::Done);
    assert_eq!(act(&*office, Command::Set(Box::new(room.profile("Other", to())))), Answer::Done);
    let view = finish(&office);
    assert!(view.backups.iter().all(|x| x.state == State::Good && x.is_on_server && x.archive.is_none()), "{view:?}");

    let (name, stop) = (format!(r"\\.\pipe\furl-test-back-{}", std::process::id()), Arc::new(AtomicBool::new(false)));
    let (its, pipe, ends) = (office.clone(), name.clone(), stop.clone());
    let listens = std::thread::spawn(move || furl_backup_app::pipe::listen(&pipe, &its, &ends));
    let began = Instant::now();
    let pipe = loop {
        let pipe = Pipe::of_anybody(&name);
        match pipe.look() {
            Some(view) if view.backups[0].may_stop => break pipe,
            Some(_) => panic!("it's his"),
            None => assert!(began.elapsed() < Duration::from_secs(20)),
        }
    };
    let why = |id: u32| pipe.to_read(id, SOON).err().map(|e| e.detail).unwrap_or_default();
    let may_change = pipe.look().unwrap().may_change;
    assert!(may_change || why(2).contains("Only administrators"), "{}", why(2));
    assert!(why(7).contains("isn't there") || !may_change);
    // somebody who may not do that tries all numbers, see the log below
    assert!(may_change || (100..130).all(|id| why(id).contains("Only administrators")));
    (100..130).for_each(|id| assert!(no(pipe.act(Command::BackUpNow { id })).contains("isn't there")));

    let place = room.0.join("Attic/PC/Daily.furl");
    // the same archive, where the server has it
    let pcs = fs::read_dir(room.0.join("backups")).unwrap().map(|x| x.unwrap().path().join("Daily.furl"));
    let archive = pcs.into_iter().find(|x| x.is_file()).unwrap();
    let read = |patience: u64| {
        let name = name.clone();
        let dial = Box::new(move |patience| Pipe::of_anybody(&name).to_read(1, patience));
        let patience = Duration::from_secs(patience);
        Lasting::open(dial, None, "", Persistence { patience, ..Persistence::new(&StopToken::new()) })
    };
    let log = || fs::read_to_string(room.0.join("log.txt")).unwrap();
    let count = |what: &str| log().lines().filter(|x| x.contains("\"Daily\"") && x.contains(what)).count();
    let look = || {
        let far = Held::new(read(20).unwrap());
        mount(&place, far.clone());
        (far, open(&place, "", &StopToken::new()).unwrap())
    };
    let extract = |there: &Opened, name: &str| {
        let to = room.0.join(name);
        let all = there.extract(&[], &to, &Default::default(), None, &StopToken::new()).unwrap();
        assert!(all.skipped.is_empty(), "{name}: {:?}", all.skipped);
        let files = files_in(&to.join("Work"));
        fs::remove_dir_all(&to).unwrap();
        files
    };
    let back_up = |versions: u32| {
        assert_eq!(act(&*office, Command::BackUpNow { id: 1 }), Answer::Done);
        let one = finish(&office).backups.remove(0);
        assert_eq!((&one.state, one.versions), (&State::Good, Some(versions)), "{one:?}");
    };
    // restores all files, and does something else in the middle of it
    let meanwhile = |(far, there): &(Arc<Held>, Opened), was: &Files, what: &str, act: &mut dyn FnMut()| {
        let ended = count("isn't read any more after");
        far.set(Some(2));
        std::thread::scope(|scope| {
            let files = scope.spawn(|| extract(there, what));
            far.until(|left| left == Some(0));
            act();
            assert!(!files.is_finished(), "{what}: that was before or after it");
            far.set(None);
            assert!(files.join().unwrap() == *was, "{what}: other files");
        });
        assert_eq!(count("isn't read any more after"), ended, "{what}: his connection was broken off");
    };
    let first = files_in(&work);
    let one = look();
    assert!(extract(&one.1, "out") == first);

    // a whole backup comes and goes while somebody restores files, and then one while he does nothing else
    fs::write(work.join("b.txt"), "more").unwrap();
    fs::write(work.join("large.bin"), noise(2, 6_000_000)).unwrap();
    meanwhile(&one, &first, "during a backup", &mut || {
        back_up(2);
        assert!(!office.seen(time(), true).is_idle, "no update comes in between");
    });
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let again = scope.spawn(|| {
            while !is_over.load(Relaxed) {
                assert!(extract(&one.1, "again and again") == first);
            }
        });
        fs::write(work.join("large.bin"), noise(3, 6_000_000)).unwrap();
        back_up(3);
        is_over.store(true, Relaxed);
        again.join().unwrap();
    });
    assert_eq!(one.1.info().versions.len(), 1, "nothing of the new ones");
    drop(one);

    // Somebody opens it while a version is being added. What Furl would send is made on a copy, so that this can stop in the middle.
    let (third, copy) = (files_in(&work), room.0.join("copy.furl"));
    let was = fs::read(&archive).unwrap();
    fs::write(&copy, &was).unwrap();
    fs::write(work.join("c.txt"), noise(4, 100_000)).unwrap();
    snapshot(&copy, &[work.clone().into()], &Default::default(), None, &StopToken::new()).unwrap();
    let new = fs::read(&copy).unwrap();
    let page = (1..3).map(|i| i * PAGE..(i + 1) * PAGE).find(|x| new[x.clone()] != was[x.clone()]).unwrap();
    let (page, data) = (<&[u8; PAGE]>::try_from(&new[page]).unwrap(), &new[was.len()..]);
    let half = data.len() / 2;
    let sees = |x: &(Arc<Held>, Opened), versions: usize| {
        assert_eq!((x.1.info().versions.len(), &x.1.info().flaw[..]), (versions, ""));
    };
    let mut kept = Kept::begin(&archive).unwrap();
    kept.add(was.len() as u64, &data[..half]).unwrap();
    let two = look();
    assert_eq!(two.0.size(), was.len() as u64, "or he would hear that it has changed if he comes back later");
    sees(&two, 3);
    meanwhile(&two, &third, "while a version is added", &mut || {
        kept.add((was.len() + half) as u64, &data[half..]).unwrap();
        kept.commit(page).unwrap();
    });
    drop(kept);
    sees(&two, 3);
    drop(two);
    let three = look();
    sees(&three, 4);
    let fourth = files_in(&work);
    assert!(extract(&three.1, "the new one") == fourth);
    drop(three);

    // the server has gone down in the middle of a version, and the next backup cuts off what is left of that
    let whole = fs::read(&archive).unwrap();
    fs::write(&archive, [&whole[..], &noise(5, 3_000_000)].concat()).unwrap();
    let four = look();
    assert_eq!(four.0.size(), whole.len() as u64);
    fs::write(work.join("d.txt"), "and one more").unwrap();
    meanwhile(&four, &fourth, "what nobody needs is cut off", &mut || {
        back_up(5);
        assert!(fs::metadata(&archive).unwrap().len() < whole.len() as u64 + 3_000_000, "nothing was cut off");
    });

    // the server would take old versions out now
    let tidy = || {
        let keep = Keep::parse("1").unwrap();
        server.tidy(&archive, &keep, 5, &[], Duration::ZERO, true, u64::MAX, &StopToken::new()).unwrap()
    };
    meanwhile(&four, &fourth, "old versions", &mut || {
        assert_eq!(tidy(), Tidied { put_off: true, ..Tidied::default() });
    });
    sees(&four, 4);
    drop(four);
    unmount(&place);
    let began = Instant::now();
    while tidy().put_off {
        assert!(began.elapsed() < Duration::from_secs(20), "nobody has it open any more");
        std::thread::sleep(Duration::from_millis(5));
    }

    // it is taken off the list, and then nobody reads it any more
    let last = look();
    sees(&last, 1);
    assert!(extract(&last.1, "the last one") == files_in(&work));
    assert_eq!(act(&*office, Command::Remove { id: 1 }), Answer::Done);
    let e = last.1.extract(&[], &room.0.join("late"), &Default::default(), None, &StopToken::new());
    assert!(e.is_err(), "{e:?}");
    drop(last);
    unmount(&place);

    // the service ends, as for an update
    stop_listening(&name, &stop);
    listens.join().unwrap().unwrap();
    let e = read(1).err().unwrap();
    assert!(e.detail.contains("doesn't answer"), "{e}");

    let (log, all) = (log(), count(""));
    assert!(count("is opened to be read") > 0 && count("and had to go") == 1, "{log}");
    let refused = log.lines().filter(|x| x.contains("Only administrators")).count();
    assert!(may_change || refused == 1, "one line, however often and for whatever somebody asks: {log}");
    let asked = log.lines().filter(|x| x.contains("is asked to back up")).count();
    assert!(may_change || asked < 10, "a line a minute, and everybody can ask for that: {log}");
    assert!(all < 60, "not one for each request: {log}");
}

/// How long it takes until somebody sees the files in the backup of a whole PC on a server, and how much is read for that. Only by hand: FURL_BACKUP_OF_A_PC is an archive with the image of a disk in it, on the drive of TEMP, and 7z.dll has to lie beside this test.
///
/// `cargo test --profile quick -p furl-backup-app --test office -- --ignored --nocapture how_long`
#[test]
#[ignore = "needs the backup of a PC"]
fn how_long_it_takes_to_look_into_a_pc() {
    /// Counts what goes through it.
    struct Counted(Lasting, Arc<(AtomicU64, AtomicU64)>);
    impl MadeUp for Counted {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn read_at(&self, offset: u64, to: &mut [u8]) -> furl_engine::Result<usize> {
            let n = self.0.read_at(offset, to)?;
            self.1.0.fetch_add(1, Relaxed);
            self.1.1.fetch_add(n as u64, Relaxed);
            Ok(n)
        }
        fn is_still(&self) -> bool {
            true
        }
    }
    let Some(archive) = std::env::var_os("FURL_BACKUP_OF_A_PC").map(PathBuf::from) else { panic!("which one?") };
    let (room, never) = (Room::new("image"), StopToken::new());
    let name = format!("furl-test-image-{}", std::process::id());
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
    let office = Arc::new(room.office());
    let code = server.invite().unwrap().to_string();
    assert_eq!(act(&*office, Command::Connect { address, code }), Answer::Done);
    let fingerprint = office.look(true).servers.remove(0).fingerprint;
    let daily = Profile { paused: true, ..room.profile("Daily", Target::Server { fingerprint, name: "Attic".into() }) };
    assert_eq!(office.act(Command::Set(Box::new(daily)), &own_account()), Answer::Done);
    fs::hard_link(&archive, room.0.join("backups/PC/Daily.furl")).unwrap();

    let (name, stop) = (format!(r"\\.\pipe\furl-test-image-{}", std::process::id()), Arc::new(AtomicBool::new(false)));
    let (its, pipe, ends) = (office.clone(), name.clone(), stop.clone());
    let listens = std::thread::spawn(move || furl_backup_app::pipe::listen(&pipe, &its, &ends));
    while Pipe::of_anybody(&name).look().is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let image = |there: &Path| {
        let all = open(there, "", &never).unwrap();
        let image = all.entries().iter().find(|x| x.path.ends_with(".vhdx")).expect("an image").path.clone();
        there.join(image)
    };
    for through_the_pipe in [false, true] {
        let (place, counts) = (room.0.join("Attic/PC/Daily.furl"), Arc::<(AtomicU64, AtomicU64)>::default());
        let began = Instant::now();
        let tell = |what: &str| {
            let (n, bytes) = (counts.0.swap(0, Relaxed), counts.1.swap(0, Relaxed));
            println!("  {:6.2} s  {n:5} reads, {:7.1} MB: {what}", began.elapsed().as_secs_f64(), bytes as f64 / 1e6);
        };
        println!("{}", if through_the_pipe { "through the service, from the server" } else { "from the disk" });
        let path = if through_the_pipe {
            let name = name.clone();
            let dial = Box::new(move |patience| Pipe::of_anybody(&name).to_read(1, patience));
            let lasting = Lasting::open(dial, None, "", Persistence::new(&never)).unwrap();
            mount(&place, Arc::new(Counted(lasting, counts.clone())));
            &place
        } else {
            &archive
        };
        let image = image(path);
        tell("the archive is open");
        let there = open(&image, "", &never).unwrap();
        tell(&format!("{} files in the image are listed", there.entries().len()));
        let wanted = there.entries().iter().enumerate().filter(|(_, x)| !x.is_folder() && x.size > 20_000);
        let wanted: Vec<u32> = wanted.step_by(20_000).map(|(i, _)| i as u32).collect();
        for one in &wanted {
            there.extract(&[*one], &room.0.join("out"), &Default::default(), None, &never).unwrap();
        }
        tell(&format!("{} single files are there", wanted.len()));
        drop(there);
        unmount(&place);
    }
    stop_listening(&name, &stop);
    listens.join().unwrap().unwrap();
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
    let office = || room.office().with_server(Store::new(&room.0.join("settings")), Arc::new(server.clone()));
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

/// The server hangs, or its drive does. The window gets what it has said last, and nothing else has to wait for it.
#[test]
fn a_server_that_hangs() {
    #[derive(Clone, Default)]
    struct Hangs(Server2, Arc<(Mutex<bool>, Condvar)>);
    impl Hangs {
        fn set(&self, on: bool) {
            *self.1.0.lock().unwrap() = on;
            self.1.1.notify_all();
        }
        fn wait(&self) {
            // not for ever, or this test would never end if it fails
            let wait = self.1.1.wait_timeout_while(self.1.0.lock().unwrap(), 20 * SOON, |hangs| *hangs);
            drop(wait.unwrap());
        }
    }
    impl Backend for Hangs {
        fn look(&self) -> Option<View> {
            self.wait();
            self.0.look()
        }
        fn act(&self, command: Command) -> Answer {
            self.wait();
            self.0.act(command)
        }
    }
    impl Neighbour for Hangs {
        fn start(&self, folder: &Path, reader: &str) -> Result<(), String> {
            self.wait();
            self.0.start(folder, reader)
        }
        fn stop(&self) -> Result<(), String> {
            self.0.stop()
        }
    }
    let (room, server) = (Room::new("hangs"), Hangs::default());
    let office = Arc::new(room.office().with_server(Store::new(&room.0.join("settings")), Arc::new(server.clone())));
    let folder = room.0.join("backups").to_string_lossy().into_owned();
    assert_eq!(act(&*office, Command::KeepForOthers { folder: Some(folder) }), Answer::Done);
    let pcs = || office.look(true).keeps.unwrap().pcs.len();
    assert_eq!(pcs(), 1);

    server.set(true);
    // somebody wants something from it, and somebody else looks after it
    let (its, other) = (office.clone(), office.clone());
    let asks = [
        std::thread::spawn(move || _ = act(&*its, Command::Invite)),
        std::thread::spawn(move || _ = other.watch_server(true)),
    ];
    std::thread::sleep(Duration::from_millis(50));
    let began = Instant::now();
    for _ in 0..20 {
        assert_eq!(pcs(), 1, "what it has said last");
        assert!(began.elapsed() < SOON, "the window waits for it");
        assert!(!office.seen(time(), true).always);
    }
    assert!(began.elapsed() < SOON, "{:?}", began.elapsed());
    // its answer counts as soon as it's there
    server.0.0.lock().unwrap().warning = Some(Warning::Full);
    server.set(false);
    asks.into_iter().for_each(|x| x.join().unwrap());
    let began = Instant::now();
    while office.look(true).keeps.unwrap().pcs[0].warning.is_none() {
        assert!(began.elapsed() < 2 * SOON, "nobody asks it any more");
    }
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
        let office = Office::new(service, AROUND).with_server(Store::new(&settings), Arc::new(server.clone()));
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
