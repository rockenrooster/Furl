//! A service that is none: for pictures, for tests, and to look at the window without one (`FurlBackup.exe --pretend`). It does what it is told, in its own memory.
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use furl_backup::{Far, Link};
use furl_engine::{Keep, local_date};

use crate::history::{Ended, Run};
use crate::model::*;
use crate::profile::{Profile, Target, What};
use crate::when::{DAY, HOUR, MINUTE, Trouble};

const GB: u64 = 1 << 30;
const TB: u64 = 1 << 40;
pub const ATTIC: &str = "a771c0";

pub struct Pretended {
    pub view: Mutex<View>,
    /// It does not answer.
    pub is_silent: AtomicBool,
    /// It takes so many milliseconds to answer.
    pub patience: AtomicU32,
    /// What it says to the next command, if that is not to go well.
    pub refuses: Mutex<Option<String>>,
    /// The name of a PC that wants a name and a password ("right") before anything is saved in its folders.
    pub closed: Mutex<Option<String>>,
    /// How many times somebody has looked, and all that they have sent.
    pub looks: AtomicU32,
    /// What the next ones hear who ask for USB drives, each after so many milliseconds. Empty: the usual ones.
    pub usb: Mutex<std::collections::VecDeque<(u64, Vec<Seen>)>>,
    pub told: Mutex<Vec<Command>>,
    /// The backups that each of the other PCs has here.
    pub stored: Mutex<Vec<Stored>>,
}
impl Pretended {
    pub fn new(view: View) -> Self {
        Self {
            view: Mutex::new(view),
            is_silent: AtomicBool::default(),
            patience: AtomicU32::default(),
            refuses: Mutex::default(),
            closed: Mutex::default(),
            looks: AtomicU32::default(),
            usb: Mutex::default(),
            told: Mutex::default(),
            stored: Mutex::new(stored()),
        }
    }
    pub fn change(&self, f: impl FnOnce(&mut View)) {
        f(&mut self.view.lock().unwrap());
    }
    fn take_time(&self) {
        std::thread::sleep(std::time::Duration::from_millis(self.patience.load(Ordering::Relaxed).into()));
    }
}
/// One way there and one back, in memory.
struct Both(io::PipeReader, io::PipeWriter, Arc<AtomicBool>);
impl Both {
    fn is_there(&self) -> io::Result<()> {
        if self.2.load(Ordering::Acquire) { Err(io::ErrorKind::ConnectionReset.into()) } else { Ok(()) }
    }
}
impl Read for Both {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        self.is_there()?;
        self.0.read(to)
    }
}
impl Write for Both {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.is_there()?;
        self.1.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
/// Breaks a line.
pub struct Cut(Arc<AtomicBool>);
impl Cut {
    pub fn now(&self) {
        self.0.store(true, Ordering::Release);
    }
}
fn line() -> (Both, Both, Cut) {
    let ((a, b), (c, d)) = (io::pipe().unwrap(), io::pipe().unwrap());
    let is_cut = Arc::<AtomicBool>::default();
    (Both(a, d, is_cut.clone()), Both(c, b, is_cut.clone()), Cut(is_cut))
}
/// "Daily" on a server in this program, which keeps the backups of a PC in "Laptop" in this folder.
pub fn daily_of(root: &Path) -> furl_engine::Result<Far> {
    let (here, mut there, _) = line();
    let pc = furl_backup::Pc { fingerprint: [1; 32], folder: root.join("Laptop"), only_reads: false };
    let visit = furl_backup::Server::new(root).enter(|| {}).unwrap();
    std::thread::spawn(move || furl_backup::serve(&mut there, &visit, &pc, &[2; 32]));
    Link::new(here)?.open("Daily")
}
/// The same as the service lets a window read it.
pub fn daily_through_service(root: &Path) -> (furl_engine::Result<Link>, Cut) {
    let (here, mut there, cut) = line();
    let far = match daily_of(root) {
        Ok(far) => far,
        Err(e) => return (Err(e), cut),
    };
    std::thread::spawn(move || furl_backup::pass(&mut there, &far, |_| Ok(())));
    (Link::new(here), cut)
}
impl Backend for Pretended {
    fn look(&self) -> Option<View> {
        self.looks.fetch_add(1, Ordering::Relaxed);
        self.take_time();
        if self.is_silent.load(Ordering::Relaxed) {
            return None;
        }
        let mut view = self.view.lock().unwrap().clone();
        if !view.may_change {
            // as the service does it: these can be names of other people's files, and the code is for administrators
            view.backups.iter_mut().for_each(|b| b.skipped.clear());
            view.backups.iter_mut().for_each(|b| b.links.clear());
            let tests = view.backups.iter_mut().filter_map(|b| b.test.as_mut());
            tests.filter_map(|x| x.flaw.as_mut()).for_each(|x| x.files.clear());
            // as if he had set up number 3
            view.backups.iter_mut().for_each(|b| b.may_stop = b.profile.id == 3);
            view.keeps.iter_mut().for_each(|k| k.code = None);
        }
        Some(view)
    }
    fn act(&self, command: Command) -> Answer {
        self.told.lock().unwrap().push(command.clone());
        self.take_time();
        if self.is_silent.load(Ordering::Relaxed) {
            return Answer::No("The backup service isn't answering.".into());
        }
        if let Some(why) = self.refuses.lock().unwrap().take() {
            return Answer::No(why);
        }
        if let Some(pc) = &*self.closed.lock().unwrap()
            && let Command::Set(profile) = &command
            && matches!(&profile.target, Target::Folder(to) if to.starts_with(format!(r"\\{pc}\Backup")))
        {
            return Answer::SignIn { pc: pc.clone() };
        }
        if command == Command::FindUsb
            && let Some((takes, all)) = { self.usb.lock().unwrap().pop_front() }
        {
            std::thread::sleep(std::time::Duration::from_millis(takes));
            return Answer::Usb(all);
        }
        let mut view = self.view.lock().unwrap();
        let view = &mut *view;
        let anybody =
            matches!(command, Command::BackUpNow { .. } | Command::BackUpAndKeep { .. } | Command::Stop { .. });
        if !view.may_change && !anybody {
            return Answer::No("Only administrators can change backups.".into());
        }
        let change = |view: &mut View, id: u32, f: &dyn Fn(&mut Backup)| {
            view.backups.iter_mut().filter(|b| b.profile.id == id).for_each(f);
        };
        match command {
            Command::UpdateNow => view.update.iter_mut().for_each(|x| x.is_coming = true),
            Command::UpdateItself { on } => view.updates_itself = on,
            Command::FindUsb => return Answer::Usb(usb_drives()),
            Command::MakeStick { .. } => {
                (view.sticks.making, view.sticks.last) = (Some((StickStep::Preparing, 0.1)), None);
            }
            Command::StopStick => view.sticks.making = None,
            Command::ForgetStick { made } => {
                view.sticks.made.retain(|x| x.made != made);
                view.sticks.is_too_old = false;
            }
            Command::BackUpNow { id } | Command::BackUpAndKeep { id } => {
                change(view, id, &|b| b.state = State::Running(HowFar::default()))
            }
            Command::Stop { id } => {
                change(view, id, &|b| b.state = if b.last_good.is_some() { State::Good } else { State::New });
            }
            Command::History { id } => return Answer::History(if id == 1 { history() } else { Vec::new() }),
            Command::FindExisting { at } => {
                return Answer::Existing(match &at {
                    Target::Folder(x) if x.ends_with("Old backups") => existing(),
                    _ => Vec::new(),
                });
            }
            Command::Continue { profile, pc, file } => {
                let id = view.backups.iter().map(|b| b.profile.id).max().unwrap_or(0) + 1;
                view.backups.push(one(Profile { id, owner: id.into(), pc, file, ..*profile }, State::New));
            }
            Command::Set(profile) if profile.id == 0 => {
                let id = view.backups.iter().map(|b| b.profile.id).max().unwrap_or(0) + 1;
                view.backups.push(one(Profile { id, owner: id.into(), ..*profile }, State::New));
            }
            Command::Set(profile) => change(view, profile.id, &|b| {
                b.state = match (profile.paused, &b.state) {
                    (true, _) => State::Paused,
                    (false, State::Paused) => State::Good,
                    (false, state) => state.clone(),
                };
                b.profile = (*profile).clone();
            }),
            Command::Remove { id } => view.backups.retain(|b| b.profile.id != id),
            Command::FindServers => {
                let of = |name: &str, address: &str| (name.to_string(), address.to_string());
                return Answer::Found(vec![of("Attic", "192.168.1.20:47820"), of("Office", "192.168.1.31:47820")]);
            }
            Command::SignIn { password, .. } => {
                if password != "right" {
                    return Answer::No("The user name or the password isn't right.".into());
                }
                *self.closed.lock().unwrap() = None;
            }
            Command::Connect { code, .. } if !code.to_uppercase().starts_with('K') => {
                return Answer::No("This code isn't right. Look at the other PC and type it again.".into());
            }
            Command::Connect { address, .. } => {
                let fingerprint = format!("{:06x}", view.servers.len() + 0xb0);
                let name = if address.contains(".31") { "Office" } else { "New server" }.into();
                view.servers.push(Server { name, fingerprint, free: Some(900 * GB), keep: Some(usual()) });
            }
            Command::Disconnect { fingerprint } => view.servers.retain(|s| s.fingerprint != fingerprint),
            Command::KeepForOthers { folder } => {
                view.keeps = folder.map(|folder| Keeps { folder, pcs: vec![], code: None, tested: None, ..attic() });
            }
            Command::SetRule { keep, limit } => view.keeps.iter_mut().for_each(|k| (k.keep, k.limit) = (keep, limit)),
            Command::Invite => {
                view.keeps.iter_mut().for_each(|k| (k.code, k.code_for) = (Some(("K7QF-2MXR".into(), 600)), None))
            }
            Command::StopInviting => view.keeps.iter_mut().for_each(|k| (k.code, k.code_for) = (None, None)),
            Command::Restore { fingerprint } => view.keeps.iter_mut().for_each(|k| {
                (k.code, k.code_for) = (Some(("R4WN-8TCH".into(), 600)), Some(fingerprint.clone()));
                k.code_hands_over = false;
            }),
            Command::ConnectNewPc { fingerprint } => view.keeps.iter_mut().for_each(|k| {
                (k.code, k.code_for) = (Some(("R4WN-8TCH".into(), 600)), Some(fingerprint.clone()));
                k.code_hands_over = true;
            }),
            Command::EndReading { fingerprint } => {
                let pcs = view.keeps.iter_mut().flat_map(|k| &mut k.pcs);
                pcs.filter(|pc| pc.fingerprint == fingerprint).for_each(|pc| pc.is_read = false);
            }
            Command::Forget { fingerprint } => {
                view.keeps.iter_mut().for_each(|k| k.pcs.retain(|pc| pc.fingerprint != fingerprint));
            }
            Command::ListVersions { .. } => return Answer::Stored(self.stored.lock().unwrap().clone()),
            Command::DeleteVersions { backup, versions, .. } => {
                let mut stored = self.stored.lock().unwrap();
                let it = stored.iter_mut().find(|x| x.backup == backup);
                it.into_iter().for_each(|x| x.versions.retain(|v| !versions.contains(&v.number)));
                view.keeps.iter_mut().flat_map(|k| &mut k.pcs).for_each(|pc| pc.size -= 1);
            }
            Command::DeleteBackup { backup, .. } => {
                self.stored.lock().unwrap().retain(|x| x.backup != backup);
                view.keeps.iter_mut().flat_map(|k| &mut k.pcs).for_each(|pc| pc.size -= 1);
            }
            Command::Confirm { fingerprint, .. } => {
                let pcs = view.keeps.iter_mut().flat_map(|k| &mut k.pcs);
                pcs.filter(|pc| pc.fingerprint == fingerprint).for_each(|pc| pc.warning = None);
            }
        }
        Answer::Done
    }
}

/// One a day, of which one has failed and one was stopped. The later ones only read what has changed.
fn history() -> Vec<Run> {
    let of = |i: u64| Run {
        at: at(39 - i as i64, 21, 0),
        seconds: if i == 0 { 1510 } else { 95 + (i * 37 % 60) as u32 },
        total: 214 * GB + i * GB / 4,
        read: Some(if i == 0 { 214 * GB } else { (7 + i % 5) * GB }),
        added: if i == 0 { 96 * GB } else { (300 + i * 71 % 900) << 20 },
        size: 97 * GB + i * GB / 2,
        unread: if i == 30 { 3 } else { 0 },
        memory: 1_240 << 20,
        is_manual: i % 13 == 12,
        ..Run::default()
    };
    let gone = "The backup isn't there any more. If it's on another drive, connect that drive.";
    (0..39)
        .map(|i| match i {
            25 => Run { ended: Ended::Failed, why: gone.into(), seconds: 2, added: 0, ..of(i) },
            33 => Run { ended: Ended::Stopped, seconds: 41, added: 0, ..of(i) },
            _ => of(i),
        })
        .collect()
}
fn stored() -> Vec<Stored> {
    let version = |n: u32| StoredVersion {
        number: n,
        at: at(31 - i64::from(n), 21, 0),
        files: 48_000 + 31 * n,
        bytes: 212 * GB + u64::from(n) * GB / 9,
        read: if n == 1 { 212 * GB } else { (900 + u64::from(n) * 71 % 700) << 20 },
        added: match n {
            1 => 130 * GB,
            31 => 190 * GB,
            n => (200 + u64::from(n) * 37 % 400) << 20,
        },
        left_out: if n == 28 { 3 } else { 0 },
        is_manual: n == 29,
        is_unusual: n == 31,
    };
    let of = |backup: &str, size, numbers: &[u32]| Stored {
        backup: backup.into(),
        size,
        versions: numbers.iter().map(|n| version(*n)).collect(),
        why: String::new(),
    };
    vec![
        of("Shared files", 340 * GB, &[1, 9, 16, 23, 25, 26, 27, 28, 29, 30, 31]),
        of("Whole PC", 130 * GB, &[1]),
        Stored { why: "The archive is damaged.".into(), ..of("Old letters", GB, &[]) },
    ]
}
fn existing() -> Vec<Existing> {
    let of = |pc: &str, file: &str, versions, days| Existing {
        pc: pc.into(),
        file: file.into(),
        versions,
        last: Some(at(days, 21, 0)),
        ..Existing::default()
    };
    vec![
        Existing { drives: vec![r"C:\".into()], ..of("Laptop", "Laptop - Whole PC", 23, 1) },
        Existing {
            has_files: true,
            names: vec!["Documents".into(), "Photos".into()],
            ..of("Desktop", "Documents and photos", 41, 60)
        },
        Existing {
            last: None,
            refused: "This archive has a password, and Furl Backup can't add to those.".into(),
            ..of("Laptop", "Secret", 0, 0)
        },
    ]
}
fn usual() -> Keep {
    Keep { days: 7, weeks: 4, months: 12, ..Default::default() }
}
/// At this time of the day, so many days ago, or to come if that is below 0.
pub fn at(days_ago: i64, hour: u64, minute: u64) -> u64 {
    let now = furl_app::base::format::now();
    let [.., h, m] = local_date(now).unwrap_or_default();
    let midnight = now - u64::from(h) * HOUR - u64::from(m) * MINUTE;
    midnight.wrapping_add_signed(-days_ago * DAY as i64) + hour * HOUR + minute * MINUTE
}
fn one(profile: Profile, state: State) -> Backup {
    Backup {
        profile,
        state,
        last_good: None,
        versions: None,
        size: None,
        next: Some(at(-1, 21, 0)),
        skipped: Vec::new(),
        unread: 0,
        links: Vec::new(),
        unfollowed: 0,
        archive: None,
        is_on_server: false,
        may_stop: true,
        test: None,
        read: None,
        missed_some: false,
        wants_restart: false,
    }
}
fn on_attic() -> Target {
    Target::Server { fingerprint: ATTIC.into(), name: "Attic".into() }
}
fn files(all: &[&str]) -> What {
    What::Files(all.iter().map(Into::into).collect())
}
fn drive(root: &str, label: &str, used: u64, size: u64) -> Drive {
    Drive { root: root.into(), label: label.into(), used, size, is_system: false, as_image: true }
}

/// The four of the first sketch.
pub fn usb_drives() -> Vec<Seen> {
    let one = |number, model: &str, size, volumes: &[&str]| UsbDrive {
        number,
        model: model.into(),
        serial: format!("4C53000{number}"),
        size,
        volumes: volumes.iter().map(|x| x.to_string()).collect(),
        is_blank: volumes.is_empty(),
        refused: None,
    };
    let all = vec![
        one(4, "SanDisk Ultra", 32_000_000_000, &["F: (HOLIDAY)"]),
        one(5, "Kingston DataTraveler 3.0", 64_000_000_000, &[]),
        one(6, "Samsung PSSD T7", 2_000_000_000_000, &["G: (Photos)", "H:"]),
        UsbDrive {
            refused: Some("Your backups go to this drive.".into()),
            ..one(7, "WD Elements 25A3", 4_000_000_000_000, &["E: (Backups)"])
        },
    ];
    let mut all: Vec<Seen> = all.into_iter().map(|drive| Seen { drive, backups: Vec::new(), unsure: None }).collect();
    all[2].backups = vec!["Laptop (Daily)".into()];
    all
}
pub fn usual_view() -> View {
    let whole = Backup {
        last_good: Some(at(0, 0, 4)),
        versions: Some(23),
        size: Some(214 * GB),
        read: Some(3 * GB),
        is_on_server: true,
        ..one(Profile::new(1, 1, "Whole PC", What::Drives(vec![r"C:\".into()]), on_attic()), State::Good)
    };
    let documents = Backup {
        last_good: Some(at(1, 21, 0)),
        versions: Some(41),
        size: Some(31 * GB),
        next: Some(at(-1, 21, 30)),
        is_on_server: true,
        ..one(
            Profile::new(2, 2, "Documents and photos", files(&[r"D:\Documents", r"D:\Photos"]), on_attic()),
            State::Running(HowFar {
                done: 12 * GB / 10,
                total: 29 * GB / 10,
                added: 310 << 20,
                files: 3420,
                files_total: 12_041,
                seconds: 75,
                speed: 85 << 20,
                memory: 1_240 << 20,
                is_finishing: false,
            }),
        )
    };
    let projects = Backup {
        last_good: Some(at(4, 21, 0)),
        versions: Some(9),
        size: Some(12 * GB),
        next: Some(at(-1, 22, 0)),
        ..one(
            Profile::new(
                3,
                3,
                "Projects on the USB drive",
                files(&[r"D:\Projects"]),
                Target::Folder(r"E:\Backups".into()),
            ),
            State::Failed {
                why: "The backup isn't there any more. If it's on another drive, connect that drive.".into(),
                trouble: Some(Trouble::Missing { since: Some(at(4, 21, 0)) }),
            },
        )
    };
    let music = Profile {
        paused: true,
        ..Profile::new(4, 4, "Music", files(&[r"D:\Music"]), Target::Folder(r"\\NAS\Backup".into()))
    };
    let music = Backup {
        last_good: Some(at(11, 21, 0)),
        versions: Some(3),
        size: Some(88 * GB),
        next: None,
        archive: Some(r"\\NAS\Backup\Music.furl".into()),
        test: Some(Test { every_file: Some(at(11, 23, 40)), ..Test::default() }),
        ..one(music, State::Paused)
    };
    View { backups: vec![whole, documents, projects, music], ..many(0) }
}
/// Everything that can be known about whether a backup is still good.
pub fn tested() -> View {
    let gone = |count: u32| Flaw { why: String::new(), files: (0..count.min(100)).map(lost).collect(), count };
    let known = |every_file: Option<u64>, read: Option<u64>| Test { every_file, read, ..Test::default() };
    let (long_ago, last_week) = (Some(at(48, 11, 20)), Some(at(7, 13, 5)));
    let all = [
        known(None, None),
        known(Some(at(0, 0, 10)), None),
        known(long_ago, last_week),
        known(None, last_week),
        Test { running: Some(Testing { every_file: true, percent: 42 }), ..Test::default() },
        Test { running: Some(Testing { every_file: false, percent: 7 }), ..known(long_ago, last_week) },
        Test { flaw: Some(gone(3)), ..known(long_ago, last_week) },
        Test { flaw: Some(gone(240)), ..known(last_week, None) },
        Test {
            flaw: Some(Flaw {
                why: "A newer version is damaged. The latest readable version is 7.".into(),
                ..Flaw::default()
            }),
            ..known(long_ago, last_week)
        },
        Test {
            flaw: Some(Flaw {
                why: "Part of this archive is damaged. Furl saved the contents it needed from there again, from your files. Unchanged files and earlier versions may still be damaged, so test the archive. Furl Backup tests it by itself soon, and then shows which files are damaged.".into(),
                ..Flaw::default()
            }),
            ..Test::default()
        },
    ];
    let mut view = many(0);
    for (i, test) in (1..).zip(all) {
        let to = Target::Folder(if i % 3 == 0 { r"\\NAS\Backup" } else { r"E:\Backups" }.into());
        let profile = Profile::new(i, i.into(), &format!("Documents {i}"), files(&[r"D:\Documents"]), to);
        view.backups.push(Backup {
            last_good: Some(at(1, 21, 0)),
            versions: Some(12),
            size: Some(31 * GB),
            archive: Some(format!(r"E:\Backups\Desktop\Documents {i}.furl")),
            test: Some(test),
            ..one(profile, State::Good)
        });
    }
    view
}
fn lost(i: u32) -> (String, String) {
    (format!("Documents/Letters/letter {}.docx", i + 1), "The archive is damaged.".into())
}
/// So many, in turn in every state there is, and some with long names.
pub fn many(n: u32) -> View {
    let states = [
        State::New,
        State::Good,
        State::Running(HowFar::default()),
        State::Running(HowFar { done: 700 << 20, seconds: 9, speed: 80_000_000, ..HowFar::default() }),
        State::Waiting,
        State::Failed { why: "The connection to the backup server was lost.".into(), trouble: None },
        State::Failed {
            why: "This archive belongs to another backup, so nothing was changed. To continue that one, remove this backup from your list, click \"New backup\" and choose that one there. To keep both, edit this backup and choose another folder."
                .into(),
            trouble: Some(Trouble::Failed),
        },
        State::Failed {
            why: "This PC can't find the backup server on the network.".into(),
            trouble: Some(Trouble::Missing { since: None }),
        },
        State::Paused,
        State::Good,
    ];
    let backups = (1..=n).map(|id| {
        let state = states[(id as usize - 1) % states.len()].clone();
        let (name, to) = match id % 5 {
            0 => (
                format!("Photos and films of the whole family, sorted by year and by who took them, number {id}"),
                Target::Folder(r"\\NAS-in-the-basement\Backups of everybody\Photos and films\2026 and before".into()),
            ),
            1 => (format!("港の写真と歌 {id}"), on_attic()),
            _ => (format!("Backup {id}"), Target::Folder(r"E:\Backups".into())),
        };
        let what =
            files(if id % 3 == 0 { &[r"D:\Photos", r"D:\Films", r"F:\Camera"] } else { &[r"C:\Users\Mara\Documents"] });
        let has_any =
            !matches!(state, State::New | State::Failed { trouble: Some(Trouble::Missing { since: None }), .. });
        let unread = if id % 10 == 0 { 214 } else { 0 };
        let paused = state == State::Paused;
        let mut b = one(Profile { paused, ..Profile::new(id, id.into(), &name, what, to) }, state);
        if has_any {
            (b.last_good, b.versions, b.size) =
                (Some(at(i64::from(id) % 40, 9, 30)), Some(id), Some(u64::from(id) * 7 * GB));
            b.archive = Some(format!(r"E:\Backups\{}.furl", b.profile.file));
        }
        b.next = b.next.filter(|_| !paused);
        b.unread = unread;
        b.skipped = (0..unread.min(100)).map(skipped).collect();
        if id % 10 == 2 {
            b.links = ["Pictures", "Music", "Old projects"].map(link).to_vec();
            b.unfollowed = 3;
        }
        b
    });
    View {
        problem: None,
        pc: "Desktop".into(),
        backups: backups.collect(),
        servers: vec![Server {
            name: "Attic".into(),
            fingerprint: ATTIC.into(),
            free: Some(31 * TB / 10),
            keep: Some(usual()),
        }],
        drives: vec![
            Drive { is_system: true, ..drive(r"C:\", "Windows", 412 * GB, TB) },
            Drive { as_image: false, ..drive(r"D:\", "Data", 19 * TB / 10, 4 * TB) },
            drive(r"G:\", "Games", 640 * GB, 2 * TB),
        ],
        update: None,
        updates_itself: false,
        keeps: None,
        sticks: Sticks { made: vec![Stick { made: at(40, 18, 30), reads: 6 }], ..Default::default() },
        may_change: true,
    }
}
fn link(name: &str) -> (String, String) {
    (format!(r"C:\Users\Mara\Documents\{name}"), format!(r"D:\{name}"))
}
fn skipped(i: u32) -> (String, String) {
    let why = match i % 2 {
        0 => format!("\"message {i}.db\" is open in another program."),
        _ => format!("Windows does not allow access to \"message {i}.db\"."),
    };
    (format!(r"C:\Users\Mara\AppData\Local\Mail\Store\message {i}.db"), why)
}

fn attic() -> Keeps {
    let pc = |name: &str, backups, size, last, warning| Pc {
        name: name.into(),
        fingerprint: format!("f-{name}"),
        backups,
        size,
        last: Some(last),
        is_read: false,
        warning,
    };
    Keeps {
        folder: r"F:\Backups".into(),
        problem: None,
        used: 29 * TB / 10,
        free: 31 * TB / 10,
        keep: usual(),
        limit: 0,
        pcs: vec![
            pc("Desktop", 2, 21 * TB / 10, at(0, 0, 4), None),
            pc("Laptop", 1, 640 * GB, at(1, 19, 30), None),
            pc("Workshop", 1, 180 * GB, at(6, 21, 0), Some(Warning::Missing { days: 6 })),
        ],
        code: Some(("K7QF-2MXR".into(), 581)),
        code_for: None,
        code_hands_over: false,
        is_busy: false,
        newest: 0,
        tested: Some((at(17, 3, 0), 0)),
        deletion: None,
    }
}
/// A PC that keeps the backups of others, as in the third sketch.
pub fn keeps_others() -> View {
    View { pc: "Attic".into(), keeps: Some(attic()), ..usual_view() }
}
/// The same with everything that can be wrong.
pub fn keeps_others_with_trouble() -> View {
    let mut view = keeps_others();
    let keeps = view.keeps.as_mut().unwrap();
    let of = |name: &str, warning| Pc {
        name: name.into(),
        fingerprint: format!("f-{name}"),
        warning,
        ..keeps.pcs[1].clone()
    };
    let more = [
        of("Reception", Some(Warning::Full)),
        of(
            "Laptop of the new colleague",
            Some(Warning::Damaged { backup: "Documents".into(), why: "The last test found damage in it.".into() }),
        ),
        of(
            "Accounting",
            Some(Warning::Unusual {
                backup: "Shared files".into(),
                version: 31,
                is_less: false,
                archive: Some(r"F:\Backups\Accounting\Shared files.furl".into()),
            }),
        ),
        of("Kitchen", Some(Warning::Unusual { backup: "Recipes".into(), version: 8, is_less: true, archive: None })),
        of(
            "Garage",
            Some(Warning::Untidy { backup: "Plans".into(), why: "There is not enough space on the disk.".into() }),
        ),
        Pc { backups: 0, size: 0, last: None, ..of("New PC", None) },
    ];
    keeps.pcs.extend(more);
    keeps.pcs[0].is_read = true;
    keeps.problem =
        Some("The backup server doesn't start: The Windows firewall didn't let the backup server in.".into());
    (keeps.code, keeps.limit, keeps.tested) = (None, 500 * GB, Some((at(3, 3, 0), 1)));
    view
}
