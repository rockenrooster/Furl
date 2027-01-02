//! The real program with a backup of its own, as the service starts it. No shadow copies and no real drives.
#![cfg(windows)]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use furl_backup_app::job::{End, Job, Order};
use furl_backup_app::profile::{Profile, Target, What};
use furl_engine::{Rank, StopToken, open};

const PROGRAM: &str = env!("CARGO_BIN_EXE_FurlBackup");

/// A folder that goes with this.
struct Room(PathBuf);
impl Room {
    fn new(name: &str) -> Self {
        let room = std::env::temp_dir().join(format!("furl-backup-job-{name}-{}", std::process::id()));
        fs::create_dir_all(room.join("Work")).unwrap();
        fs::write(room.join("Work/a.txt"), "text").unwrap();
        Self(room)
    }
    fn order(&self) -> Order {
        let (what, to) = (What::Files(vec![self.0.join("Work")]), self.0.join("to"));
        // all versions stay, also several of the same day
        let profile = Profile { keep: None, ..Profile::new(1, 2, "Work", what, Target::Folder(to.clone())) };
        Order {
            profile,
            archive: to.join("Work.furl"),
            way: None,
            had_one: false,
            shadow_copy: false,
            is_manual: false,
            readers: None,
            changes: None,
        }
    }
    /// So much that it takes a moment.
    fn fill(&self, files: u64) {
        let mut x = 1u64;
        for i in 0..files {
            let mut next = |_| {
                x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
                b"abcdefgh"[(x >> 40) as usize % 8]
            };
            let data: Vec<u8> = (0..16 << 20).map(&mut next).collect();
            fs::write(self.0.join("Work").join(format!("{i}.txt")), data).unwrap();
        }
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn start(order: &Order) -> Job {
    Job::start(PROGRAM.as_ref(), order).unwrap()
}
#[track_caller]
fn wait(job: &mut Job) -> End {
    let began = Instant::now();
    loop {
        if let Some(end) = job.end() {
            return end;
        }
        assert!(began.elapsed() < Duration::from_secs(120), "it never ends: {:?}", job.progress());
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// As if a game ran beside it that takes all processors. A backup at the lowest priority gets next to nothing then.
fn busy<T>(f: impl FnOnce() -> T) -> T {
    let (over, began) = (AtomicBool::new(false), Instant::now());
    // one that hangs has to end as well
    let goes_on = || !over.load(Ordering::Relaxed) && began.elapsed() < Duration::from_secs(60);
    std::thread::scope(|all| {
        for _ in 0..std::thread::available_parallelism().unwrap().get() {
            all.spawn(|| while goes_on() {});
        }
        let x = f();
        over.store(true, Ordering::Relaxed);
        x
    })
}
fn versions(archive: &Path) -> usize {
    open(archive, "", &StopToken::new()).unwrap().info().versions.len()
}

#[test]
fn from_beginning_to_end() {
    let room = Room::new("whole");
    let mut order = room.order();
    for n in 1..=2 {
        let mut job = start(&order);
        let End::Good(report) = wait(&mut job) else { panic!("{:?}", job.end()) };
        assert_eq!((report.version, report.size), (n, fs::metadata(&order.archive).unwrap().len()));
        assert_eq!(job.end(), Some(End::Good(report)), "and it says so again");
        order.had_one = true;
    }
    // the archive has gone, and people hear why there is no backup
    fs::remove_file(&order.archive).unwrap();
    let end = wait(&mut start(&order));
    assert!(matches!(&end, End::Failed(why) if why.contains("isn't there any more")), "{end:?}");
}

/// Somebody stops it, or the service goes away: the archive has all that was in it before, and nothing half done. That is over soon, also on a busy PC.
#[test]
fn one_that_is_stopped() {
    let room = Room::new("stopped");
    let mut order = room.order();
    assert!(matches!(wait(&mut start(&order)), End::Good(_)));
    order.had_one = true;
    room.fill(12);
    for goes_away in [false, true] {
        let mut job = start(&order);
        let began = Instant::now();
        while job.progress().done == 0 {
            assert!(began.elapsed() < Duration::from_secs(120) && job.end().is_none(), "it says nothing");
            std::thread::sleep(Duration::from_millis(1));
        }
        let began = Instant::now();
        busy(|| {
            if goes_away {
                drop(job);
            } else {
                job.stop();
                assert_eq!(wait(&mut job), End::Stopped);
            }
        });
        assert!(began.elapsed() < Duration::from_secs(30), "{:?}", began.elapsed());
        assert_eq!(versions(&order.archive), 1);
    }
    // this one is about what comes out, and other tests may keep the PC busy for long
    (order.profile.cpu, order.profile.disk) = (Rank::Normal, Rank::Normal);
    let End::Good(report) = wait(&mut start(&order)) else { panic!("not good") };
    assert_eq!((report.version, versions(&order.archive)), (2, 2));
}

/// It crashes, or was never this program: nobody takes that for a backup.
#[test]
fn one_that_ends_without_a_word() {
    let room = Room::new("crashed");
    let other = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe");
    assert_eq!(wait(&mut Job::start(&other, &room.order()).unwrap()), End::Crashed);
    assert!(Job::start(&room.0.join("none.exe"), &room.order()).is_err());
    assert!(!room.0.join("to").exists());
}
