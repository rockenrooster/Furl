//! A PC has lost its drive. Its backups lie on a server, and the stick brings them back with a code from there: over the network of this PC alone, and into a file instead of onto a drive.
#![cfg(windows)]
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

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
    assert!(Visit::new("127.0.0.1:9", "R4WN-8TCH", &stop).err().unwrap().contains("can't reach the backup server"));

    let visit = Visit::new(&address, &server.invite_reader(&pc).unwrap().to_string().to_lowercase(), &stop).unwrap();
    assert_eq!(server.news(), [News::Reader { folder: laptop.clone() }]);
    assert!(visit.found.unreadable.is_empty(), "{:?}", visit.found.unreadable);
    let [backup] = &visit.found.backups[..] else { panic!("{:?}", visit.found.backups) };
    assert_eq!((&backup.name[..], backup.versions.len()), ("Daily", 2));
    assert_eq!(disks_in(&backup.archive, 1, &stop).unwrap()[0].file, "C.vhdx");
    let to = room.0.join("new.img");
    fs::write(&to, "what was there").unwrap();
    let bring_back = |archive: PathBuf, version: u32| {
        let options = RestoreOptions { version: Some(version), replace: true, ..Default::default() };
        restore(&archive.join("C.vhdx"), &to, &options, None, &stop)
    };
    for day in [1, 2] {
        bring_back(backup.archive.clone(), day).unwrap();
        assert!(fs::read(&to).unwrap() == contents(day as u8), "version {day}");
    }
    // The owner of the server ends it. What was there before stays.
    fs::write(&to, "what was there").unwrap();
    server.end_reading(&laptop);
    assert!(bring_back(backup.archive.clone(), 1).is_err());
    assert_eq!(fs::read(&to).unwrap(), b"what was there");
    // nothing of it stays on this PC
    let path = backup.archive.clone();
    drop(visit);
    assert!(bring_back(path, 1).is_err_and(|e| e.code == Errc::NotFound));
}
