//! A PC has lost its drive. Its backups lie on a server, and the stick brings them back with a code from there: over the network of this PC alone, and into a file instead of onto a drive.
#![cfg(windows)]
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use furl_backup::{FINGERPRINT, Identity, News, Server, listen, to_text};
use furl_backup_app::rescue::{Visit, disks_in};
use furl_backup_app::run::MARK;
use furl_engine::{CreateOptions, Errc, Level, NO_PROGRESS, RestoreOptions, StopToken, image, restore};

struct Room(PathBuf);
impl Drop for Room {
    fn drop(&mut self) {
        _ = fs::remove_dir_all(&self.0);
    }
}
struct Key(String, Arc<Identity>);
impl Drop for Key {
    fn drop(&mut self) {
        _ = Identity::delete(&self.0);
    }
}

#[test]
fn a_pc_without_a_drive() {
    let room = Room(std::env::temp_dir().join(format!("furl-rescue-server-{}", std::process::id())));
    let (root, stop) = (room.0.join("backups"), StopToken::new());
    let laptop = root.join("Laptop");
    fs::create_dir_all(&laptop).unwrap();
    fs::write(laptop.join(FINGERPRINT), to_text(&[1; 32])).unwrap();
    // two versions of a disk of which nobody knows what is on it, and another backup without any disk
    let (disk, archive) = (room.0.join("C.img"), laptop.join("Daily.furl"));
    let contents = |day: u8| -> Vec<u8> {
        let mut x = u32::from(day) + 1;
        let noise = std::iter::repeat_with(|| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        });
        noise.take(9 << 20).collect()
    };
    let options = CreateOptions { level: Level::Fast, comment: format!("{MARK}01"), ..Default::default() };
    for day in [1, 2] {
        fs::write(&disk, contents(day)).unwrap();
        image(&archive, std::slice::from_ref(&disk), &options, NO_PROGRESS, &stop).unwrap();
    }
    furl_engine::snapshot(&laptop.join("Files.furl"), &[disk.clone().into()], &options, NO_PROGRESS, &stop).unwrap();

    let name = format!("furl-test-rescue-{}", std::process::id());
    let key = Key(name.clone(), Arc::new(Identity::make(&name).unwrap()));
    let (server, door) = (Server::new(&root), TcpListener::bind("127.0.0.1:0").unwrap());
    let (address, me, its) = (door.local_addr().unwrap().to_string(), key.1.clone(), server.clone());
    std::thread::spawn(move || listen(&door, &me, &its));
    let pc = server.pcs().unwrap().remove(0);

    let no = |code: &str| Visit::new(&address, code, &stop).err().expect("this can't work");
    assert!(no("R4WN").contains("8 letters and digits"));
    assert!(no("R4WN-8TCH").contains("doesn't work any more"), "the server shows no code");
    assert!(no(&server.invite().unwrap().to_string()).contains("connects a new PC"));
    // whoever has made a typing mistake hears of it after the first try, and only once. An address that is right is no mistake.
    for (address, why, unknown) in
        [("127.0.0.1:9", "can't reach the backup server", 0), ("furl test.invalid", "can't find the backup server", 1)]
    {
        let heard = AtomicUsize::new(0);
        let hear = || _ = heard.fetch_add(1, Relaxed);
        let nobody = Visit::within(Duration::from_millis(300), address, "R4WN-8TCH", &hear, &stop);
        assert!(nobody.err().unwrap().contains(why), "{address}");
        assert_eq!(heard.load(Relaxed), unknown, "{address}");
    }

    let visit = Visit::new(&address, &server.invite_reader(&pc).unwrap().to_string().to_lowercase(), &stop).unwrap();
    assert_eq!(server.news(), [News::Reader { folder: laptop.clone() }]);
    assert!(visit.found.unreadable.is_empty(), "{:?}", visit.found.unreadable);
    let [backup] = &visit.found.backups[..] else { panic!("{:?}", visit.found.backups) };
    assert_eq!((&backup.name[..], backup.versions.len()), ("Daily", 2));
    let there = visit.open(&backup.archive, &stop).unwrap();
    assert_eq!(disks_in(&there.path, 1, &stop).unwrap()[0].file, "C.vhdx");
    let to = room.0.join("new.img");
    fs::write(&to, "what was there").unwrap();
    let bring_back = |archive: &Path, version: u32| {
        let options = RestoreOptions { version: Some(version), replace: true, ..Default::default() };
        restore(&archive.join("C.vhdx"), &to, &options, None, &stop)
    };
    for day in [1, 2] {
        bring_back(&there.path, day).unwrap();
        assert!(fs::read(&to).unwrap() == contents(day as u8), "version {day}");
    }
    // The owner of the server ends it. What was there before stays.
    fs::write(&to, "what was there").unwrap();
    server.end_reading(&laptop);
    let e = bring_back(&there.path, 1).unwrap_err();
    assert!(e.to_string().contains("doesn't know this PC"), "{e}");
    assert_eq!(fs::read(&to).unwrap(), b"what was there");
    // nothing of it stays on this PC
    let path = there.path.clone();
    drop((there, visit));
    assert!(bring_back(&path, 1).is_err_and(|e| e.code == Errc::NotFound));
}

/// A server with images of a small disk, such as "Daily", which a PC called Laptop has saved there.
struct There {
    room: Room,
    server: Arc<Server>,
    address: String,
    disk: Vec<u8>,
    key: Key,
}
fn there(name: &str, backups: &[String], size: usize) -> There {
    let room = Room(std::env::temp_dir().join(format!("furl-rescue-{name}-{}", std::process::id())));
    let (root, stop) = (room.0.join("backups"), StopToken::new());
    let laptop = root.join("Laptop");
    fs::create_dir_all(&laptop).unwrap();
    fs::write(laptop.join(FINGERPRINT), to_text(&[1; 32])).unwrap();
    let (image_of, mut x) = (room.0.join("C.img"), 7u64);
    let mut noise = || {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (x >> 56) as u8
    };
    let disk: Vec<u8> = (0..size).map(|_| noise()).collect();
    fs::write(&image_of, &disk).unwrap();
    let options = CreateOptions { level: Level::Fast, comment: format!("{MARK}01"), ..Default::default() };
    for backup in backups {
        let archive = laptop.join(format!("{backup}.furl"));
        image(&archive, std::slice::from_ref(&image_of), &options, NO_PROGRESS, &stop).unwrap();
    }
    let name = format!("furl-test-rescue-{name}-{}", std::process::id());
    let key = Key(name.clone(), Arc::new(Identity::make(&name).unwrap()));
    let (server, door) = (Server::new(&root), TcpListener::bind("127.0.0.1:0").unwrap());
    let (address, me, its) = (door.local_addr().unwrap().to_string(), key.1.clone(), server.clone());
    std::thread::spawn(move || listen(&door, &me, &its));
    There { room, server, address, disk, key }
}
impl There {
    fn code(&self) -> String {
        self.server.invite_reader(&self.server.pcs().unwrap().remove(0)).unwrap().to_string()
    }
}

/// As soon as another thread has got that far.
fn soon(is_so: impl Fn() -> bool) -> bool {
    let pause = || std::thread::sleep(Duration::from_millis(5));
    (0..4000).any(|_| is_so() || (pause(), false).1)
}

/// A PC can have more backups than it may have connections, and one that nobody can open just now is in no other one's way.
#[test]
fn many_backups_on_a_server() {
    let names: Vec<String> = (1..=10).map(|i| format!("Backup {i:02}")).collect();
    let (t, stop) = (there("many", &names, 100_000), StopToken::new());
    let laptop = t.room.0.join("backups").join("Laptop");
    fs::write(laptop.join("Backup 05.furl"), &fs::read(laptop.join("Backup 05.furl")).unwrap()[..100]).unwrap();
    // the server takes old versions out of it, and that can take hours
    let _alone = t.server.alone_with(&laptop.join("Backup 07.furl"), Duration::ZERO).unwrap();
    let visit = Visit::new(&t.address, &t.code(), &stop).unwrap();
    assert!(soon(|| !t.server.is_busy()), "no backup stays open");
    let mut found: Vec<&str> = visit.found.backups.iter().map(|x| &x.name[..]).collect();
    found.sort_unstable();
    let good = names.iter().filter(|x| !["Backup 05", "Backup 07"].contains(&&x[..]));
    assert_eq!(found, good.collect::<Vec<_>>());
    let why = |name: &str| visit.found.unreadable.iter().find(|x| x.0.ends_with(name)).map(|x| &x.1[..]);
    assert!(visit.found.unreadable.len() == 2 && why("Backup 05.furl").is_some(), "{:?}", visit.found.unreadable);
    assert!(why("Backup 07.furl").unwrap().contains("in use on the backup server"));
    for backup in &visit.found.backups {
        let there = visit.open(&backup.archive, &stop).unwrap();
        assert!(visit.has(&backup.archive) && t.server.is_busy());
        assert_eq!(disks_in(&there.path, 1, &stop).unwrap().len(), 1, "{}", backup.name);
    }
    assert!(!visit.has(&laptop.join("Backup 01.furl")));
}

/// A network between a PC and the server. It breaks as soon as so many bytes have come through, and after the last time nobody can be reached until somebody repairs it.
#[derive(Default)]
struct Network {
    lines: Mutex<Vec<TcpStream>>,
    came: AtomicUsize,
    breaks: Mutex<Vec<usize>>,
    is_down: AtomicBool,
    /// So many milliseconds the server needs for its first answer on every new connection.
    slow: AtomicU64,
}
impl Network {
    /// Returns where the server seems to be.
    fn before(self: &Arc<Self>, server: &str) -> String {
        let (door, server, its) = (TcpListener::bind("127.0.0.1:0").unwrap(), server.to_string(), self.clone());
        let address = door.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for here in door.incoming().flatten() {
                if its.is_down.load(Relaxed) {
                    continue; // it is closed right away
                }
                let there = TcpStream::connect(&server).unwrap();
                its.lines.lock().unwrap().extend([here.try_clone().unwrap(), there.try_clone().unwrap()]);
                let slow = Duration::from_millis(its.slow.load(Relaxed));
                for (a, b) in [(here.try_clone().unwrap(), there.try_clone().unwrap()), (there, here)] {
                    let its = its.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(slow);
                        its.carry(a, b);
                    });
                }
            }
        });
        address
    }
    fn carry(&self, mut from: TcpStream, mut to: TcpStream) {
        let mut piece = vec![0; 64 << 10];
        while let Ok(n @ 1..) = from.read(&mut piece) {
            self.came.fetch_add(n, Relaxed);
            let mut breaks = self.breaks.lock().unwrap();
            if breaks.first().is_some_and(|x| self.came.load(Relaxed) >= *x) {
                breaks.remove(0);
                self.is_down.store(breaks.is_empty(), Relaxed);
                self.lines.lock().unwrap().drain(..).for_each(|x| _ = x.shutdown(Shutdown::Both));
            }
            drop(breaks);
            if to.write_all(&piece[..n]).is_err() {
                break;
            }
        }
        _ = from.shutdown(Shutdown::Both);
        _ = to.shutdown(Shutdown::Both);
    }
}
/// The cable is pulled out in the middle of a restore, more than once, and then for a while nobody can be reached. The disk is the right one in the end, to the last byte, and nobody types another code.
#[test]
fn a_network_that_breaks() {
    let (t, stop) = (there("breaks", &["Daily".into()], 24 << 20), StopToken::new());
    let network = Arc::new(Network::default());
    let visit = Visit::new(&network.before(&t.address), &t.code(), &stop).unwrap();
    let archive = visit.found.backups[0].archive.clone();
    let to = t.room.0.join("new.img");
    let options = RestoreOptions { version: Some(1), replace: true, ..Default::default() };
    for round in 0..2 {
        fs::write(&to, "what was there").unwrap();
        // the noise on the disk can't be packed, so at least 24 MB have to come
        let so_far = network.came.load(Relaxed);
        *network.breaks.lock().unwrap() = [2, 5, 6, 14].map(|mb| so_far + (mb << 20)).into();
        std::thread::scope(|scope| {
            let work = scope.spawn(|| {
                let there = visit.open(&archive, &stop).unwrap();
                restore(&there.path.join("C.vhdx"), &to, &options, None, &stop)
            });
            assert!(soon(|| network.is_down.load(Relaxed)), "round {round}: it breaks in the middle");
            assert!(soon(|| visit.is_trying_again()), "round {round}: people hear that it's trying again");
            assert!(!work.is_finished());
            network.is_down.store(false, Relaxed);
            work.join().unwrap().unwrap();
        });
        assert!(!visit.is_trying_again() && fs::read(&to).unwrap() == t.disk, "round {round}");
    }
    assert!(soon(|| !t.server.is_busy()), "the connection is closed again");
}

/// The server goes away while its backups are looked at. What is known by then is there, and nobody waits for each of the others.
#[test]
fn a_server_that_goes_away() {
    let names: Vec<String> = (1..=20).map(|i| format!("Backup {i}")).collect();
    let (t, network, stop) = (there("goes", &names, 200_000), Arc::new(Network::default()), StopToken::new());
    network.breaks.lock().unwrap().push(60_000);
    let (address, began) = (network.before(&t.address), Instant::now());
    let visit = Visit::within(Duration::from_secs(2), &address, &t.code(), &|| {}, &stop).unwrap();
    assert!(network.is_down.load(Relaxed), "it has gone while somebody was reading");
    let (found, unread) = (visit.found.backups.len(), visit.found.unreadable.len());
    assert!(found + unread == 20 && unread > 15, "{found} {unread}");
    // waiting 2 s for each of them would take 40 s, and a slow PC needs up to 16 s for everything else
    assert!(began.elapsed() < Duration::from_secs(30), "{:?}", began.elapsed());
}
/// It has just woken up, or has a lot to do, and needs 8 s for the first answer to everybody. The first try is over before that, and a later one has more patience. Whoever doesn't want to wait for it any more doesn't have to.
#[test]
fn a_slow_server() {
    let (t, stop) = (there("slow", &["Daily".into()], 1 << 20), StopToken::new());
    let network = Arc::new(Network::default());
    let address = network.before(&t.address);
    let visit = Visit::new(&address, &t.code(), &stop).unwrap();
    let archive = visit.found.backups[0].archive.clone();
    network.slow.store(8000, Relaxed);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let began = Instant::now();
            let there = visit.open(&archive, &stop).unwrap();
            assert!(began.elapsed() > Duration::from_secs(8) && disks_in(&there.path, 1, &stop).is_ok());
        });
        // at the same time somebody else, with a code for another visit
        let (code, its) = (t.code(), StopToken::new());
        let (address, stop) = (&address, its.clone());
        let waits = scope.spawn(move || Visit::new(address, &code, &its).err());
        std::thread::sleep(Duration::from_millis(1500));
        let began = Instant::now();
        stop.stop();
        assert!(waits.join().unwrap().is_some());
        assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
    });
}
/// Nothing comes from the server any more, and nobody says that the connection is gone: the cable is out. Whoever calls it off doesn't wait until Windows notices.
#[test]
fn nobody_waits_for_a_dead_line() {
    let (t, stop) = (there("dead", &["Daily".into()], 24 << 20), StopToken::new());
    let network = Arc::new(Network::default());
    let visit = Visit::new(&network.before(&t.address), &t.code(), &stop).unwrap();
    let there = visit.open(&visit.found.backups[0].archive, &stop).unwrap();
    let options = RestoreOptions { version: Some(1), replace: true, ..Default::default() };
    std::thread::scope(|scope| {
        let _silence = network.breaks.lock().unwrap();
        let (to, path) = (t.room.0.join("new.img"), there.path.join("C.vhdx"));
        let options = &options;
        let (stop, its) = (&stop, stop.clone());
        let work = scope.spawn(move || restore(&path, &to, options, None, &its));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!work.is_finished());
        let began = Instant::now();
        stop.stop();
        assert!(work.join().unwrap().is_err());
        assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
    });
}

/// A name can lead to several addresses of the same server, as with a cable and Wi-Fi. One wrong code is one try.
#[test]
fn a_server_with_two_addresses() {
    let t = there("two", &["Daily".into()], 1000);
    let port = t.address.rsplit(':').next().unwrap().to_string();
    // without IPv6 there is only one
    let Ok(second) = TcpListener::bind(format!("[::1]:{port}")) else { return };
    let (me, its) = (t.key.1.clone(), t.server.clone());
    std::thread::spawn(move || listen(&second, &me, &its));
    let code = t.code();
    let (wrong, address) = (if code == "AAAA-AAAA" { "BBBB-BBBB" } else { "AAAA-AAAA" }, format!("localhost:{port}"));
    assert!(Visit::new(&address, wrong, &StopToken::new()).err().unwrap().contains("isn't the code"));
    assert_eq!(t.server.news(), [News::WrongCode { left: 4 }]);
    assert_eq!(Visit::new(&address, &code, &StopToken::new()).unwrap().found.backups.len(), 1);
}
