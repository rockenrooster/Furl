//! What the window and the service tell each other. The window shows a `View` and sends `Command`s, and never touches a backup, a key or a setting itself.
//!
//! The service answers through a pipe (`pipe`), and for pictures and tests there is a pretended one. So nothing in here may need the service, or Windows.
use crate::history::Run;
use crate::profile::{Profile, Target};
use crate::when::Trouble;

/// All that the window shows, as it is at one moment.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct View {
    /// Something is wrong with all of Furl Backup, such as settings that can't be read, and nothing is backed up. In words for people, and above everything else.
    pub problem: Option<String>,
    /// What this PC is called.
    pub pc: String,
    pub backups: Vec<Backup>,
    /// Servers that this PC is connected to.
    pub servers: Vec<Server>,
    /// Drives of this PC, for a new backup.
    pub drives: Vec<Drive>,
    /// There is a newer Furl.
    pub update: Option<Update>,
    /// Updates are installed without anybody being asked.
    pub updates_itself: bool,
    /// If this PC keeps the backups of others.
    pub keeps: Option<Keeps>,
    /// USB sticks that start a PC which has lost its drive.
    pub sticks: Sticks,
    /// Whether whoever has opened the window may change something, or only look and start backups.
    pub may_change: bool,
}
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Sticks {
    /// One is being made: what is going on, and how far that is, from 0 to 1.
    pub making: Option<(StickStep, f64)>,
    /// What has become of the last one since the service began. In words for people if it didn't work.
    pub last: Option<Result<(), String>>,
    /// The newest first.
    pub made: Vec<Stick>,
    /// This Furl writes backups that one of them can't read.
    pub is_too_old: bool,
}
/// Nothing in here says what it is on: nobody has to know that, and it is somebody's drive.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Stick {
    /// When, as FILETIME. No two are made at once, so they are told apart by that.
    pub made: u64,
    /// The newest version of the format that it can read.
    pub reads: u32,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StickStep {
    /// The recovery environment of this PC is copied and gets Furl Backup.
    Preparing,
    Writing,
    Comparing,
}
/// A USB drive that can become a stick.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UsbDrive {
    /// Which one it is for Windows at the moment. Only together with the rest it is surely the same one.
    pub number: u32,
    pub model: String,
    pub serial: String,
    pub size: u64,
    /// What people see of it now: "E: (Photos)", or nothing for one without a letter and a name. All of that goes.
    pub volumes: Vec<String>,
    /// See `furl_engine::DriveInfo`: Windows may show nothing of a drive that has something on it.
    pub is_blank: bool,
    /// Why it has to stay as it is, in words for people.
    pub refused: Option<String>,
}
/// A USB drive, and what somebody has to know before he lets it be erased.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Seen {
    pub drive: UsbDrive,
    /// Backups on it that aren't this PC's, such as "Laptop (Daily)". They go as well, so people have to read that, and such a drive is never chosen by itself. One with backups of this PC is refused.
    pub backups: Vec<String>,
    /// Why nobody knows whether there are more, in words for people. Such a drive isn't chosen by itself either.
    pub unsure: Option<String>,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StickTo {
    /// With everything that somebody has read about it before he agreed. If there is anything else on it by then, nothing happens.
    Usb(Seen),
    /// An ISO file, for a virtual PC or to put it on a drive with another program.
    Iso(String),
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Update {
    pub version: String,
    /// It is downloaded, or waits until nothing else is going on, or is being installed.
    pub is_coming: bool,
    /// Why it couldn't be installed, in words for people.
    pub why: Option<String>,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Backup {
    pub profile: Profile,
    pub state: State,
    /// When the last good one began, as FILETIME.
    pub last_good: Option<u64>,
    /// Of the archive, as far as the service knows.
    pub versions: Option<u32>,
    pub size: Option<u64>,
    /// When the next one begins by itself. None if it is paused.
    pub next: Option<u64>,
    /// Files that could not be read the last time, and why. `unread` is how many there were.
    pub skipped: Vec<(String, String)>,
    pub unread: u32,
    /// Links that lead out of what is backed up, and where to. Nobody follows them, so that is not in the backup. `unfollowed` is how many there were.
    pub links: Vec<(String, String)>,
    pub unfollowed: u32,
    /// The archive, for "Open". None if it is on a server, or if there is none yet.
    pub archive: Option<String>,
    /// There is one on a server. For "Open" as well, but only the service can read it, see `pipe`.
    pub is_on_server: bool,
    /// Whoever has opened the window is an administrator or has set it up. He may read it, too.
    pub may_stop: bool,
    /// None if there is no backup yet. One on a server is tested there, so this only says if a backup has come across damage.
    pub test: Option<Test>,
    /// Of a whole PC: so many bytes were read for the last backup, if that wasn't all of it.
    pub read: Option<u64>,
    /// See `service::MISSED`.
    pub missed_some: bool,
    /// See `service::RESTART`.
    pub wants_restart: bool,
}
/// What is known about whether a backup is still good, see `tester`.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Test {
    /// When every file was unpacked and compared. None if that has never come to an end.
    pub every_file: Option<u64>,
    /// When the archive was read and compared with its checksums. That says that nothing has changed on the drive, and no more.
    pub read: Option<u64>,
    pub running: Option<Testing>,
    /// What was wrong the last time.
    pub flaw: Option<Flaw>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Testing {
    pub every_file: bool,
    pub percent: u32,
}
/// Damage in a backup.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Flaw {
    /// What is wrong with the archive itself, in words for people. Otherwise empty.
    pub why: String,
    /// Files that are lost, and why. Not all of them if there are very many, and `count` is how many there are.
    pub files: Vec<(String, String)>,
    pub count: u32,
}
/// How far a backup is that is going on.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct HowFar {
    /// Bytes of the files or drives that are done, and all of them, or 0 while nobody knows.
    pub done: u64,
    pub total: u64,
    /// What has come into the archive for that.
    pub added: u64,
    pub files: u32,
    pub files_total: u32,
    pub seconds: u32,
    /// Of `done`, so many bytes in a second just now.
    pub speed: u64,
    /// The most memory that it had so far.
    pub memory: u64,
    /// The new version is there, and old ones are deleted.
    pub is_finishing: bool,
}
#[derive(Clone, PartialEq, Debug)]
pub enum State {
    /// There has been none so far.
    New,
    Good,
    Running(HowFar),
    /// It waits for another one.
    Waiting,
    /// The last one failed, and why. It is tried again. `trouble`: several in a row failed, or there has been none for days.
    Failed {
        why: String,
        trouble: Option<Trouble>,
    },
    Paused,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Server {
    pub name: String,
    /// As in `profile::Target::Server`.
    pub fingerprint: String,
    /// None if it can't be reached at the moment.
    pub free: Option<u64>,
    /// Which old versions stay there. Only the server decides that.
    pub keep: Option<furl_engine::Keep>,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Drive {
    /// "C:\"
    pub root: String,
    pub label: String,
    pub used: u64,
    pub size: u64,
    /// Windows starts from it.
    pub is_system: bool,
    /// Whether it can be saved as a whole. Pools and drives with FAT can't: people choose folders there.
    pub as_image: bool,
}
/// This PC as a server.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Keeps {
    pub folder: String,
    /// Why no other PC can save anything here at the moment, in words for people.
    pub problem: Option<String>,
    pub used: u64,
    pub free: u64,
    pub keep: furl_engine::Keep,
    /// For each PC, 0 for no limit.
    pub limit: u64,
    pub pcs: Vec<Pc>,
    /// The code to type on another PC, and for how many seconds it still works.
    pub code: Option<(String, u32)>,
    /// The code is for restoring this PC, as in `Pc::fingerprint`, and not for connecting a new one.
    pub code_for: Option<String>,
    /// And if it is for a PC: whether a new PC gets its backups with it. Otherwise somebody can read them.
    pub code_hands_over: bool,
    /// A PC is connected and has a backup open.
    pub is_busy: bool,
    /// The newest Furl that one of the PCs has, like `furl_engine::VERSION_NUMBER`, or 0.
    pub newest: u32,
    /// When all backups were tested last, and how many were not as they should be.
    pub tested: Option<(u64, u32)>,
    /// The last time that somebody has deleted versions here, if that still goes on or has failed.
    pub deletion: Option<Deletion>,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Deletion {
    /// As in `Pc::fingerprint`, and which backup of that one.
    pub fingerprint: String,
    pub backup: String,
    pub percent: u32,
    /// It's over, and why it didn't work, in words for people.
    pub failed: Option<String>,
}
/// A backup of another PC with its versions, for whoever wants to delete some.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Stored {
    pub backup: String,
    pub size: u64,
    /// The oldest one first.
    pub versions: Vec<StoredVersion>,
    /// Why nobody can say which there are, in words for people. Otherwise empty.
    pub why: String,
}
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct StoredVersion {
    pub number: u32,
    /// When it came, by the clock of this PC.
    pub at: u64,
    pub files: u32,
    /// Of all its files, and of those that were read for it.
    pub bytes: u64,
    pub read: u64,
    /// What it added to the backup.
    pub added: u64,
    pub left_out: u32,
    pub is_manual: bool,
    /// No old version is deleted by itself until somebody has looked at this one.
    pub is_unusual: bool,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Pc {
    pub name: String,
    pub fingerprint: String,
    pub backups: u32,
    pub size: u64,
    /// When its last version came, by the clock of the server.
    pub last: Option<u64>,
    /// Somebody has typed a code from here and can read its backups, to restore the PC.
    pub is_read: bool,
    /// What its owner has to look at, in words for people.
    pub warning: Option<Warning>,
}
#[derive(Clone, PartialEq, Debug)]
pub enum Warning {
    /// No backup for so many days.
    Missing { days: u32 },
    /// This version of this backup brought unusually much that is new, or has far fewer files than the one before (`is_less`). Nothing is deleted until somebody says that all is well (`Command::Confirm`).
    /// `archive`: to look at it with Furl, if whoever has opened the window can read it.
    Unusual { backup: String, version: u32, is_less: bool, archive: Option<String> },
    /// It has used up its limit.
    Full,
    /// This backup has to be looked at: its newest version can't be read, or the PC has sent something that no Furl sends.
    Damaged { backup: String, why: String },
    /// Old versions of this backup should go and can't be deleted. It is tried again every day.
    Untidy { backup: String, why: String },
}

/// What people do in the window. The service refuses what somebody has no right to, whatever the window has offered.
#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    BackUpNow {
        id: u32,
    },
    /// What the service makes of that if it comes from somebody who may decide about the backup: the version stays until somebody deletes it.
    BackUpAndKeep {
        id: u32,
    },
    Stop {
        id: u32,
    },
    /// A new backup if its number is 0, or other settings for one that is there. The service gives out the numbers.
    Set(Box<Profile>),
    /// The archive stays.
    Remove {
        id: u32,
    },
    /// What has become of this backup so far, run by run. It comes as `Answer::History`.
    History {
        id: u32,
    },
    /// Which backups are there already that belong to no job on this PC. They come as `Answer::Existing`.
    FindExisting {
        at: Target,
    },
    /// A new job that goes on with one of these. Whose it is the service reads itself. Somebody has confirmed that no other PC uses it any more.
    Continue {
        profile: Box<Profile>,
        pc: String,
        file: String,
    },
    /// The service gets into a folder that another PC shares from now on, with this name and password. `folder`: as it is in the profile.
    SignIn {
        folder: String,
        user: String,
        password: String,
    },
    /// Installs the newer Furl that there is, as soon as nothing else is going on.
    UpdateNow,
    /// From now on without anybody being asked, or not any more.
    UpdateItself {
        on: bool,
    },
    /// Which USB drives there are for a stick, and what is on them, which can take half a minute. They come as `Answer::Usb`.
    FindUsb,
    /// Everything on it goes, and somebody has read and confirmed that.
    MakeStick {
        to: StickTo,
    },
    StopStick,
    /// Nobody has it any more. By when it was made.
    ForgetStick {
        made: u64,
    },
    /// Looks for servers on the network. They come as `Answer::Found`.
    FindServers,
    /// `code`: as somebody has typed it.
    Connect {
        address: String,
        code: String,
    },
    Disconnect {
        fingerprint: String,
    },

    /// This PC keeps the backups of others from now on, or not any more. The backups stay.
    KeepForOthers {
        folder: Option<String>,
    },
    SetRule {
        keep: furl_engine::Keep,
        limit: u64,
    },
    /// A new code for another PC.
    Invite,
    StopInviting,
    /// A code with which somebody can read the backups of this PC and nothing else: its drive is broken, or the PC is gone.
    Restore {
        fingerprint: String,
    },
    /// A code with which a new PC gets the backups of this one and goes on with them. The server doesn't know the old one any more then.
    ConnectNewPc {
        fingerprint: String,
    },
    /// Nobody reads them any more but the PC itself.
    EndReading {
        fingerprint: String,
    },
    /// The server doesn't know this PC any more. Its backups stay.
    Forget {
        fingerprint: String,
    },
    /// All versions of all backups of this PC. They come as `Answer::Stored`.
    ListVersions {
        fingerprint: String,
    },
    /// Whichever they are, but one has to stay. It goes on by itself, see `Keeps::deletion`.
    DeleteVersions {
        fingerprint: String,
        backup: String,
        versions: Vec<u32>,
    },
    /// All of it, and the PC may begin a new one in its place. `versions`: so many has somebody seen who has confirmed that.
    DeleteBackup {
        fingerprint: String,
        backup: String,
        versions: u32,
    },
    /// Somebody has looked at this version, and all is well. Or, with the number 0, at a backup that is damaged: then there is only another warning if that is still so.
    Confirm {
        fingerprint: String,
        backup: String,
        version: u32,
    },
}
#[derive(Clone, PartialEq, Debug)]
pub enum Answer {
    Done,
    /// In words for people.
    No(String),
    /// Names and addresses of servers.
    Found(Vec<(String, String)>),
    Usb(Vec<Seen>),
    /// Nothing was changed, because this PC doesn't let the service into its folder. It takes `Command::SignIn`, and then the same once more.
    SignIn {
        pc: String,
    },
    Existing(Vec<Existing>),
    /// The oldest one first.
    History(Vec<Run>),
    Stored(Vec<Stored>),
}
/// A backup that belongs to no job on this PC, see `existing`.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Existing {
    /// What the PC was called that has made it: its folder. Empty on a server, where each PC only sees its own.
    pub pc: String,
    /// What the archive is called, without its ending.
    pub file: String,
    pub versions: u32,
    pub last: Option<u64>,
    /// What the newest version has: whole drives, such as "C:\\" ...
    pub drives: Vec<String>,
    /// ... or files and folders, and what is called how at the top. Where they were nobody knows any more.
    pub has_files: bool,
    pub names: Vec<String>,
    /// Why it can't be continued, in words for people. Otherwise empty.
    pub refused: String,
}
/// Whoever answers the window. It can take a moment, so the window asks in a thread of its own.
pub trait Backend: Send + Sync {
    /// None if the service does not answer.
    fn look(&self) -> Option<View>;
    fn act(&self, command: Command) -> Answer;
}
