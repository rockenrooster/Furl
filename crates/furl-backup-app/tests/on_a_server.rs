//! Backups to a real server in this process, over the network of this PC alone, made by the real program.
#![cfg(windows)]
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use furl_backup::{Identity, Server, listen, pair, to_text};
use furl_backup_app::keeper::Now;
use furl_backup_app::network::Way;
use furl_backup_app::profile::{Profile, Target, What};
use furl_backup_app::run::back_up;
use furl_backup_app::service::{Last, Service};
use furl_backup_app::store::Store;
use furl_backup_app::when::{DAY, Often};
use furl_engine::{Errc, NO_VERSION_YET, StopToken, open};

const START: u64 = 1000 * DAY;

/// A key that goes with this.
struct Key(String, Identity);
impl Key {
    fn new(who: &str) -> Self {
        let name = format!("furl-test-app-{who}-{}", std::process::id());
        let made = Identity::make(&name).unwrap();
        Self(name, made)
    }
}
impl Drop for Key {
    fn drop(&mut self) {
        let _ = Identity::delete(&self.0);
    }
}
struct Room(PathBuf);
impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn finish(service: &mut Service, time: u64) {
    let (began, now) =
        (Instant::now(), Now { time: START + time, on_for: DAY, on_battery: false, is_anybody_there: true });
    service.tick(now, &|_| None).unwrap();
    while service.states().iter().any(|x| x.progress.is_some()) {
        assert!(began.elapsed() < Duration::from_secs(60), "it never ends");
        std::thread::sleep(Duration::from_millis(5));
        service.tick(now, &|_| None).unwrap();
    }
}
fn versions(archive: &Path) -> usize {
    open(archive, "", &StopToken::new()).map_or(0, |a| a.info().versions.len())
}

#[test]
fn from_the_schedule_to_the_server() {
    let room = Room(std::env::temp_dir().join(format!("furl-backup-on-a-server-{}", std::process::id())));
    for folder in ["Work", "settings", "backups"] {
        fs::create_dir_all(room.0.join(folder)).unwrap();
    }
    fs::write(room.0.join("Work/a.txt"), "text").unwrap();
    let (of_server, of_pc) = (Key::new("server"), Key::new("pc"));
    let server = Server::new(&room.0.join("backups"));
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = door.local_addr().unwrap();
    let (me, its) = (Arc::new(Identity::open(&of_server.0, of_server.1.certificate()).unwrap()), server.clone());
    std::thread::spawn(move || listen(&door, &me, &its));
    let fingerprint = to_text(&pair(address, &of_pc.1, &server.invite().unwrap(), "Laptop").unwrap());

    let program = Path::new(env!("CARGO_BIN_EXE_FurlBackup"));
    let start = |time| Service::new(Store::new(&room.0.join("settings")), program, "PC", false, START + time).unwrap();
    let mut service = start(0);
    let (what, to) = (
        What::Files(vec![room.0.join("Work")]),
        Target::Server { fingerprint: fingerprint.clone(), name: "Attic".into() },
    );
    service.set(Profile { often: Often::Hours(24), ..Profile::new(1, 5, "Daily", what, to) }).unwrap();
    let why = |service: &Service| match service.states()[0].last {
        Some(Last::Failed(why)) => why.clone(),
        last => panic!("{last:?}"),
    };
    // nobody has said where that server is
    finish(&mut service, 0);
    assert!(why(&service).contains("isn't connected to the backup server Attic"), "{}", why(&service));
    let way = |address: &str| Way {
        address: address.into(),
        fingerprint: fingerprint.clone(),
        key: of_pc.0.clone(),
        certificate: of_pc.1.certificate().to_vec(),
    };
    service.know(way(&address.to_string())).unwrap();
    let archive = room.0.join("backups/Laptop/Daily.furl");
    // The very first one breaks off. The server has an archive then, with nothing in it, and the next one goes on with that.
    let (profile, mapped, stopped) =
        (service.states()[0].profile.clone(), room.0.join("mapped.furl"), StopToken::new());
    stopped.stop();
    let there = Some(way(&address.to_string()));
    let e = back_up(&profile, &mapped, there.as_ref(), false, false, false, None, None, None, &stopped).unwrap_err();
    assert!(e.code == Errc::Cancelled && archive.exists() && versions(&archive) == 0, "{e}");
    // but not if there has been a good one before
    let e = back_up(&profile, &mapped, there.as_ref(), true, false, false, None, None, None, &StopToken::new())
        .unwrap_err();
    assert_eq!(e.detail, NO_VERSION_YET);
    for (n, day) in [(1, 1), (2, 2), (3, 3)] {
        fs::write(room.0.join("Work/a.txt"), format!("text {n}")).unwrap();
        // also by a service that has just started
        service = start(day * DAY);
        finish(&mut service, day * DAY);
        assert!(
            matches!(service.states()[0].last, Some(Last::Good(r)) if r.version == n && r.forgotten == 0),
            "{:?}",
            service.states()[0].last
        );
        // the rule of the profile would only keep one of the same day, but here that is up to the server
        assert_eq!(versions(&archive), n as usize);
    }
    assert!(!Path::new("Attic").exists(), "nothing is made on this PC");
    // the server doesn't have it any more, and nobody begins anew without a word
    fs::rename(&archive, room.0.join("away.furl")).unwrap();
    finish(&mut service, 4 * DAY);
    assert!(why(&service).contains("doesn't have this backup"), "{}", why(&service));
    assert!(!archive.exists());
    fs::rename(room.0.join("away.furl"), &archive).unwrap();
    // from the server to a folder of this PC, and back
    let on_the_server = service.states()[0].profile.clone();
    let folder = Target::Folder(room.0.join("here"));
    service.set(Profile { target: folder, ..on_the_server.clone() }).unwrap();
    finish(&mut service, 4 * DAY);
    assert_eq!((versions(&room.0.join("here/PC/Daily.furl")), versions(&archive)), (1, 3));
    service.set(on_the_server).unwrap();
    finish(&mut service, 4 * DAY);
    assert_eq!((versions(&room.0.join("here/PC/Daily.furl")), versions(&archive)), (1, 4));
    // somebody else's backup of the same name on this PC
    let mut other = service.states()[0].profile.clone();
    (other.owner, other.id) = (6, 1);
    drop(service);
    Store::new(&room.0.join("settings")).save_profiles(&[other]).unwrap();
    let mut service = start(5 * DAY);
    finish(&mut service, 5 * DAY);
    assert!(why(&service).contains("belongs to another backup"), "{}", why(&service));
    // and nobody at home
    service.know(way("127.0.0.1:9")).unwrap();
    service.back_up_now(1);
    finish(&mut service, 6 * DAY);
    assert!(why(&service).contains("can't reach the backup server"), "{}", why(&service));
    assert_eq!(versions(&archive), 4);
}
