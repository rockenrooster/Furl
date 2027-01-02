//! What the engine offers to the programs around it.
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::archive::io::IN_USE;
use crate::archive::same::Same;
use crate::base::pool::{lock, wait};
use crate::base::system::message_of;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The same as a number that grows with every release: 1.6.0 is 0x010600. Archives say with it which Furl has made something, so its three parts have to stay below 256.
pub const VERSION_NUMBER: u32 = {
    let (text, mut parts, mut i, mut k) = (VERSION.as_bytes(), [0; 3], 0, 0);
    while i < text.len() && (text[i] == b'.' || text[i].is_ascii_digit()) {
        match text[i] {
            b'.' => k += 1,
            digit => parts[k] = parts[k] * 10 + (digit - b'0') as u32,
        }
        i += 1;
    }
    assert!(k == 2 && parts[0] != 0 && parts[0] < 256 && parts[1] < 256 && parts[2] < 256);
    parts[0] << 16 | parts[1] << 8 | parts[2]
};
pub const EXTENSION: &str = ".furl";
/// Of an archive that unpacks itself. Windows usually hides the last part, so that it looks like any other of Furl's, but for the icon.
pub const SELF_EXTRACTING: &str = ".furl.exe";
/// Of any program, which may have an archive inside as well.
pub const PROGRAM_EXTENSION: &str = ".exe";

// ---- errors

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Errc {
    Cancelled,
    NotFound,
    AccessDenied,
    AlreadyExists,
    DiskFull,
    /// Any other operating system failure, see `Error::os_code`.
    #[default]
    Io,
    /// Nothing that can be opened.
    NotAnArchive,
    /// Made by a newer Furl.
    UnsupportedVersion,
    /// A checksum does not agree, or malformed data.
    Corrupt,
    PasswordRequired,
    WrongPassword,
    OutOfMemory,
    InvalidArgument,
    /// An archive of another kind with something in it that only other programs can handle.
    Unsupported,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Error {
    pub code: Errc,
    /// Short English sentence, may be empty.
    pub detail: String,
    /// File concerned, may be empty.
    pub path: PathBuf,
    /// As the system counts them (`GetLastError()`, `errno`), 0 when not applicable.
    pub os_code: u32,
}
pub type Result<T = ()> = std::result::Result<T, Error>;

impl From<Errc> for Error {
    fn from(code: Errc) -> Self {
        Self { code, ..Default::default() }
    }
}
impl Error {
    pub fn new(code: Errc, detail: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self { code, detail: detail.into(), path: path.into(), os_code: 0 }
    }
    /// That a file is packed with a method that Furl does not know. `method`: its name, if there is one.
    pub(crate) fn unknown_method(method: Option<&str>, path: impl Into<PathBuf>) -> Self {
        let detail = match method {
            Some(method) => format!("{UNSUPPORTED}{method} compression."),
            None => UNKNOWN_METHOD.into(),
        };
        Self::new(Errc::Unsupported, detail, path)
    }
    /// Whether it is that. Then nothing is damaged, and nobody can say whether anything is in order.
    pub fn is_unknown_method(&self) -> bool {
        self.code == Errc::Unsupported && {
            let is_named = self.detail.starts_with(UNSUPPORTED) && self.detail.ends_with(" compression.");
            self.detail == UNKNOWN_METHOD || is_named
        }
    }
    /// What has become of the drive, if this comes from a restore that had begun with it.
    pub fn drive_left(&self) -> Option<DriveLeft> {
        let all = [DriveLeft::Untouched, DriveLeft::Unknown, DriveLeft::Unfinished, DriveLeft::Unread];
        all.into_iter().find(|left| self.detail.ends_with(left.says()))
    }
    /// Whether a file was left out although nothing is known to be wrong with it: Furl doesn't know how it is packed, or it has a password of its own.
    pub fn leaves_it_open(&self) -> bool {
        self.is_unknown_method()
            || matches!(self.code, Errc::PasswordRequired | Errc::WrongPassword)
            || [PACKED_BY_WINDOWS, LOCKED_BY_WINDOWS, LOCKED_BY_LINUX].contains(&&self.detail[..])
    }
}
/// How the errors begin that are Furl's own fault, or perhaps that of a disk that does not keep what is written. Tests look for these words, so nobody writes them anywhere else.
pub const INTERNAL_ERROR: &str = "Internal Furl error";
pub const PART_SKIPPED: &str = "Furl encountered an internal error and skipped part of this file.";
pub const NOT_READ_BACK: &str = "Furl couldn't read back the data it wrote. The archive hasn't changed.";
/// For an archive on another PC whose first version was begun there and never finished, see `archive::ledger::Ledger::has_nothing_yet`.
pub const NO_VERSION_YET: &str = "There's nothing in this archive yet, because its first version was never finished.";
pub const NOT_VERIFIED: &str =
    "Furl couldn't verify the new archive and discarded it. Try a different compression level.";
/// For files that were there already when a damaged archive was extracted, if it can't tell which of its files are right.
pub const OLDER_ONES_STAY: &str = "Furl didn't replace existing files, because recovered files may be damaged. To get them all, extract to an empty folder.";
/// For a file with a password that is not right, in archives that cannot tell these two apart. Others have shown that the password is the right one for them.
pub const DAMAGED_OR_LOCKED: &str = "This file is damaged, or it has a different password.";
/// For files in the image of a drive, whose contents are not where one reads them. What would come out are zeros, or what is encrypted.
pub const PACKED_BY_WINDOWS: &str = "Windows has compressed or deduplicated this file, or keeps it in the cloud. Furl can't extract such files from a disk image.";
pub const LOCKED_BY_WINDOWS: &str = "Windows encrypted this file (EFS). Furl can't decrypt it.";
pub const LOCKED_BY_LINUX: &str = "Linux encrypted this file. Furl can't decrypt it.";
/// If the end of a `log.txt.gz` is missing: what has come out is called "log (incomplete).txt".
pub const PART_RECOVERED: &str = "Furl saved the part it could read and added \"(incomplete)\" to the file's name.";
/// If nothing at all has come out of a damaged archive.
pub const NOTHING_RECOVERED: &str = "Furl couldn't recover any of the files. Existing files weren't changed.";
impl Error {
    /// Whether it is one of these.
    pub fn is_internal(&self) -> bool {
        let text = self.to_string();
        [INTERNAL_ERROR, PART_SKIPPED, NOT_READ_BACK, NOT_VERIFIED].iter().any(|words| text.contains(words))
    }
}
const UNKNOWN_METHOD: &str = "Furl doesn't support this archive's compression method.";
const UNSUPPORTED: &str = "Furl doesn't support ";
impl std::error::Error for Error {}
/// One readable sentence for a message box or the console.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let last = self.path.file_name().map_or(self.path.as_os_str(), |n| n); // or it is a whole drive
        let name = if last.is_empty() { String::new() } else { format!("\"{}\"", last.to_string_lossy()) };
        match self.code {
            Errc::Cancelled => f.write_str("Cancelled."),
            Errc::NotFound if !self.detail.is_empty() => f.write_str(&self.detail),
            Errc::NotFound if name.is_empty() => f.write_str("The file was not found."),
            Errc::NotFound => write!(f, "{name} was not found."),
            Errc::AccessDenied if !self.detail.is_empty() => f.write_str(&self.detail),
            Errc::AccessDenied if IN_USE.contains(&self.os_code) => {
                write!(f, "{name} is open in another program.")
            }
            Errc::AccessDenied => {
                write!(f, "{} does not allow access to {name}.", if cfg!(windows) { "Windows" } else { "The system" })
            }
            Errc::AlreadyExists => write!(f, "{name} already exists."),
            Errc::DiskFull if !self.detail.is_empty() => f.write_str(&self.detail),
            Errc::DiskFull => f.write_str("There is not enough space on the disk."),
            Errc::NotAnArchive => write!(f, "Furl can't open {name} as an archive."),
            Errc::UnsupportedVersion => write!(f, "{name} was made by a newer version of Furl."),
            Errc::Corrupt => write!(f, "{name} is damaged."),
            Errc::PasswordRequired => write!(f, "{name} is protected with a password."),
            Errc::WrongPassword if !self.detail.is_empty() => f.write_str(&self.detail),
            Errc::WrongPassword => f.write_str("The password is not correct."),
            Errc::OutOfMemory => f.write_str("There is not enough memory."),
            Errc::InvalidArgument if self.detail.is_empty() => f.write_str("The request is not valid."),
            Errc::Unsupported if self.detail.is_empty() => {
                write!(f, "{name} requires a feature Furl doesn't support.")
            }
            Errc::InvalidArgument | Errc::Unsupported => f.write_str(&self.detail),
            Errc::Io => {
                if !name.is_empty() {
                    write!(f, "{name}: ")?;
                }
                let said = if self.os_code != 0 { message_of(self.os_code) } else { String::new() };
                f.write_str(match (said.as_str(), self.detail.as_str()) {
                    ("", "") => "Reading or writing failed.",
                    ("", detail) => detail.trim_end(),
                    (said, _) => said,
                })
            }
        }
    }
}
// ---- cancelling and pausing

/// Asks a job to stop, or to wait for a while. All clones belong together.
///
/// Whoever works for the job asks `stopped()` again and again, and that is where the threads wait while it is paused.
#[derive(Clone, Default, Debug)]
pub struct StopToken(Arc<Signal>);
impl StopToken {
    pub fn new() -> Self {
        Self::default()
    }
    /// For good, also if it is paused. A signal handler may call this for a job that nobody pauses.
    pub fn stop(&self) {
        if self.0.wish.fetch_or(STOP, Ordering::AcqRel) & PAUSE != 0 {
            self.resume();
        }
    }
    /// For those who work: they go on until this says true. It does not come back while the job is paused, so whoever must not wait,
    /// like the thread of a window, or holds what that needs, asks `cancelled()` instead.
    pub fn stopped(&self) -> bool {
        self.0.stopped()
    }
    /// Whether somebody has called `stop()`. Answers at once.
    pub fn cancelled(&self) -> bool {
        self.0.wish.load(Ordering::Acquire) & STOP != 0 || self.0.of.as_ref().is_some_and(Self::cancelled)
    }
    /// For a part of the job that goes on while it is paused, because others may wait for that as well. It only ends if the job is cancelled.
    pub(crate) fn without_pauses(&self) -> Self {
        let wish = AtomicU32::new(LOOK_THERE);
        Self(Arc::new(Signal { wish, of: Some(self.clone()), ..Default::default() }))
    }
    /// The job stands still within a fifth of a second. It keeps its memory and its open files, and its clock stops.
    pub fn pause(&self) {
        let mut pauses = lock(&self.0.pauses);
        if self.0.wish.fetch_or(PAUSE, Ordering::AcqRel) & PAUSE == 0 {
            pauses.begin();
        }
        drop(pauses);
        if self.cancelled() {
            self.resume(); // there is nothing to wait for any more
        }
    }
    pub fn resume(&self) {
        let mut pauses = lock(&self.0.pauses);
        if self.0.wish.fetch_and(!PAUSE, Ordering::AcqRel) & PAUSE != 0 {
            pauses.end();
        }
        drop(pauses);
        self.0.changed.notify_all();
    }
    pub fn paused(&self) -> bool {
        self.0.wish.load(Ordering::Acquire) & PAUSE != 0
    }
    /// Somebody is asked something, and nothing goes on before there is an answer. The clock stops as if it was paused.
    pub(crate) fn while_asked<R>(&self, ask: impl FnOnce() -> R) -> R {
        lock(&self.0.pauses).begin();
        let answer = ask();
        lock(&self.0.pauses).end();
        answer
    }
    /// How long it has been paused until then, all in all.
    pub(crate) fn pauses_until(&self, now: Instant) -> Duration {
        let pauses = lock(&self.0.pauses);
        pauses.over + pauses.since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }
    pub(crate) fn signal(&self) -> *const Signal {
        Arc::as_ptr(&self.0)
    }
}
const STOP: u32 = 1;
const PAUSE: u32 = 2;
/// The job that it belongs to knows.
const LOOK_THERE: u32 = 4;
/// What all clones of a token share.
#[derive(Default, Debug)]
pub(crate) struct Signal {
    /// `STOP`, `PAUSE`, or 0 as nearly always: threads look at it in the middle of their work.
    wish: AtomicU32,
    /// See `without_pauses`.
    of: Option<StopToken>,
    pauses: Mutex<Pauses>,
    changed: Condvar,
}
#[derive(Default, Debug)]
struct Pauses {
    /// Why it stands still: it is paused, or somebody is asked something, or both.
    reasons: u32,
    since: Option<Instant>,
    /// Those that are over, together.
    over: Duration,
}
impl Pauses {
    fn begin(&mut self) {
        self.reasons += 1;
        self.since.get_or_insert_with(Instant::now);
    }
    fn end(&mut self) {
        self.reasons -= 1;
        if self.reasons == 0
            && let Some(since) = self.since.take()
        {
            self.over += since.elapsed();
        }
    }
}
impl Signal {
    #[inline(always)]
    pub fn stopped(&self) -> bool {
        self.wish.load(Ordering::Acquire) != 0 && self.wait()
    }
    #[cold]
    fn wait(&self) -> bool {
        if let Some(job) = &self.of {
            return job.cancelled();
        }
        let mut pauses = lock(&self.pauses);
        loop {
            match self.wish.load(Ordering::Acquire) {
                PAUSE => pauses = wait(&self.changed, pauses),
                wish => return wish & STOP != 0,
            }
        }
    }
}

// ---- kinds of archives

/// Archives of other kinds are opened, extracted, created and changed like Furl's own, with the help of a library
/// that is a part of Windows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Format {
    #[default]
    Furl,
    Zip,
    SevenZip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    /// A program that unpacks itself: Furl's own kind behind `Furl.sfx`, which has to lie beside this program.
    SelfExtracting,
    /// Can only be read: RAR, ISO, CAB, LZH ... and single files packed with gzip, xz and so on.
    Other,
}

impl Format {
    /// Furl's own kind, by itself or behind a program.
    pub fn is_own(self) -> bool {
        matches!(self, Self::Furl | Self::SelfExtracting)
    }
}

pub struct FormatInfo {
    pub format: Format,
    /// "ZIP"
    pub name: &'static str,
    /// Of new archives: ".zip"
    pub extension: &'static str,
    /// For people who have to choose, one short sentence.
    pub about: &'static str,
    /// Contents can be encrypted ...
    pub passwords: bool,
    /// ... and the names as well.
    pub hides_names: bool,
    /// `CreateOptions::comment` is kept.
    pub comments: bool,
}

const fn format(
    format: Format, name: &'static str, extension: &'static str, about: &'static str,
    [passwords, hides_names, comments]: [bool; 3],
) -> FormatInfo {
    FormatInfo { format, name, extension, about, passwords, hides_names, comments }
}
/// What `create()` can make, Furl's own format first.
pub static CREATABLE_FORMATS: [FormatInfo; 9] = [
    format(Format::Furl, "Furl", ".furl", "A password also protects file names", [true; 3]),
    format(Format::SelfExtracting, "Self-extracting", SELF_EXTRACTING, "Runs on Windows without Furl", [true; 3]),
    format(Format::Zip, "ZIP", ".zip", "Works with most operating systems", [true, false, true]),
    format(Format::SevenZip, "7z", ".7z", "For people who use 7-Zip", [true, true, false]),
    format(Format::TarGz, "TAR.GZ", ".tar.gz", "Common on Linux and macOS", [false; 3]),
    format(Format::TarXz, "TAR.XZ", ".tar.xz", "For Linux, smaller but slower", [false; 3]),
    format(Format::TarZst, "TAR.ZST", ".tar.zst", "For Linux, small and quick", [false; 3]),
    format(Format::TarBz2, "TAR.BZ2", ".tar.bz2", "For older Linux systems", [false; 3]),
    format(Format::Tar, "TAR", ".tar", "Groups files without compression", [false; 3]),
];
/// None for `Format::Other`.
pub fn find_format(format: Format) -> Option<&'static FormatInfo> {
    CREATABLE_FORMATS.iter().find(|f| f.format == format)
}

/// Extensions of all archives that can be opened, in lower case, Furl's own first. Two at once come before the
/// single ones they end with.
pub static ARCHIVE_EXTENSIONS: [(&str, Format); 44] = {
    use Format::*;
    [
        (".furl", Furl),
        (SELF_EXTRACTING, SelfExtracting),
        (".zip", Zip),
        (".7z", SevenZip),
        (".rar", Other),
        (".tar.gz", TarGz),
        (".tar.bz2", TarBz2),
        (".tar.xz", TarXz),
        (".tar.zst", TarZst),
        (".tar.lz4", Other),
        (".tar.lzma", Other),
        (".tar.lz", Other),
        (".tar.z", Other),
        (".tar", Tar),
        (".tgz", TarGz),
        (".tbz2", TarBz2),
        (".tbz", TarBz2),
        (".txz", TarXz),
        (".tzst", TarZst),
        (".gz", Other),
        (".bz2", Other),
        (".xz", Other),
        (".zst", Other),
        (".lz4", Other),
        (".lzma", Other),
        (".lz", Other),
        (".z", Other),
        (".iso", Other),
        (".cab", Other),
        (".lzh", Other),
        (".lha", Other),
        (".cpio", Other),
        (".xar", Other),
        (".rpm", Other),
        (".deb", Other),
        (".jar", Zip),
        (".zipx", Other),
        (".wim", Other),
        (".arj", Other),
        (".zpaq", Other),
        (".7z.001", Other),
        (".zip.001", Other),
        (".nupkg", Zip),
        (".vsix", Zip),
    ]
};
/// What virtual disks and images of drives are called. `open()` takes them, but nobody means that when they drop one on the app: they want to pack it.
pub static DISK_EXTENSIONS: [&str; 8] = [".vhdx", ".vhd", ".vmdk", ".vdi", ".qcow2", ".qcow", ".img", ".dmg"];
/// Most programs are no archives, see `is_archive()`. But a new archive that somebody gives such a name is to be one that unpacks itself.
static PROGRAM: (&str, Format) = (PROGRAM_EXTENSION, Format::SelfExtracting);
/// A name that is nothing but an extension does not count: that is a hidden file.
fn extension_of(name: &str) -> Option<&'static (&'static str, Format)> {
    let name = &name.as_bytes()[name.rfind(['/', '\\']).map_or(0, |i| i + 1)..];
    ARCHIVE_EXTENSIONS
        .iter()
        .chain([&PROGRAM]) // comes last: it is the end of a longer one
        .find(|(end, _)| name.len() > end.len() && name[name.len() - end.len()..].eq_ignore_ascii_case(end.as_bytes()))
}
/// The format of a new archive with this name. Nothing if the name does not say.
pub fn format_of(name: &Path) -> Option<Format> {
    extension_of(&name.to_string_lossy()).map(|e| e.1).filter(|f| *f != Format::Other)
}
/// How many characters at the end of a file name tell what kind of archive it may be: 4 for "a.zip" and "a.exe", 7 for
/// "b.tar.gz", 9 for "c.furl.exe", 0 if none do.
pub fn extension_length(name: &str) -> usize {
    extension_of(name).map_or(0, |e| e.0.len())
}
/// A name for an archive when there is one already: "a.tar.gz" becomes "a (2).tar.gz".
pub fn numbered_archive(path: &Path, number: u32) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (stem, end) = name.split_at(name.len() - extension_length(&name));
    let end = format!(" ({number}){end}");
    // no disk takes longer ones
    let mut stem = stem.to_string();
    while stem.encode_utf16().count() + end.encode_utf16().count() > 255 && stem.pop().is_some() {}
    path.with_file_name(stem + &end)
}
/// Whether `open()` is worth trying, judging by the name. That of any other program does not say.
pub fn is_archive_name(name: &str) -> bool {
    extension_of(name).is_some_and(|e| e.0 != PROGRAM_EXTENSION)
}
/// The same for a file that is there. This looks into programs, whether they have an archive behind them.
pub fn is_archive(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match extension_of(&name) {
        Some((PROGRAM_EXTENSION, _)) => crate::archive::program::unpacks_itself(path),
        Some(_) => !path.is_dir(), // a folder can be called "photos.zip" too
        None => false,
    }
}

// ---- options and progress

/// Whether people can choose `Level::Ultra`. That level is an experiment, and this is the only place to leave it out of a release: then nobody meets it in the app or on the command line. What was made with it can be read and
/// changed all the same.
pub const OFFERS_ULTRA: bool = true;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Level {
    /// No compression, only packaging and checksums.
    Store,
    /// Quickest.
    Fast,
    /// Denser than 7-Zip ultra, quicker than zstd.
    #[default]
    Balanced,
    /// Much denser, and still quick to unpack.
    Maximum,
    /// Smallest. Foretells text by many contexts, and whoever unpacks it has to do all of that again. Other formats have nothing beyond `Maximum`.
    Ultra,
}
impl Level {
    pub const ALL: [Level; 5] = [Level::Store, Level::Fast, Level::Balanced, Level::Maximum, Level::Ultra];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Phase {
    #[default]
    Scanning,
    /// Reads an image once before anything is deleted for it, see `RestoreOptions::skip_check`.
    Checking,
    Compressing,
    Extracting,
    Testing,
    Finishing,
}

#[derive(Clone, Default, Debug)]
pub struct Progress {
    pub phase: Phase,
    /// Uncompressed bytes in the whole job, 0 while unknown.
    pub bytes_total: u64,
    /// Uncompressed bytes finished.
    pub bytes_done: u64,
    /// Archive bytes written (create) or read (extract, test).
    pub bytes_packed: u64,
    pub files_total: u32,
    pub files_done: u32,
    /// Since the operation started.
    pub seconds: f64,
    /// Archive path of a file being worked on.
    pub current: String,
}
/// Called from a thread of the engine, never concurrently, at most about 60 times a second plus once at the end.
pub type ProgressFn<'a> = &'a (dyn Fn(&Progress) + Sync);
/// For callers who do not want to know.
pub const NO_PROGRESS: Option<ProgressFn<'static>> = None;

/// How much something may stand in the way of everything else, see `set_priority`.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Rank {
    /// Only what nobody else wants.
    #[default]
    Lowest,
    Low,
    /// Like any other program.
    Normal,
}

// ---- creating

#[derive(Clone, Default, Debug)]
pub struct Input {
    /// File or folder on disk; folders are added recursively.
    pub source: PathBuf,
    /// Name inside the archive; empty = the source's own file name.
    pub archive_path: String,
}
impl From<PathBuf> for Input {
    fn from(source: PathBuf) -> Self {
        Self { source, archive_path: String::new() }
    }
}

#[derive(Clone, Debug)]
pub struct CreateOptions {
    /// None: what the archive's name says, else Furl's own.
    pub format: Option<Format>,
    pub level: Level,
    /// 0 = all logical processors
    pub threads: u32,
    /// Empty = not encrypted; see `FormatInfo::passwords`.
    pub password: String,
    /// Free text stored in the archive.
    pub comment: String,
    /// Wildcard patterns matched against names, for example "*.tmp".
    pub exclude: Vec<String>,
    /// Record files that cannot be opened in `Stats::skipped`.
    pub skip_unreadable: bool,
    /// Only for self-extracting archives: path in the archive of a file that is opened when everything is unpacked, a program or
    /// anything else. Whoever unpacks it sees that before and can say no. Empty = none.
    pub open_after: String,
    /// When there is a file with the archive's name in the end, it stays, and the archive gets a number:
    /// `Stats::archive`. Otherwise it is replaced.
    pub keep_existing: bool,
    /// If there is a file with the archive's name in the end, this fails. For whoever has seen that there is none.
    pub only_new: bool,
    /// For archives that keep versions: reads all files, also those whose size and date are as before.
    pub read_all: bool,
    /// For archives that keep versions: reads files from shadow copies of their drives. So all of them are as they were at one moment, and nobody is in the way who has them open. Only on Windows, where it takes administrator rights.
    /// `Stats::without_copy` names the drives of which there are none.
    pub shadow_copy: bool,
    /// Unpacks everything in the new archive before it takes its place, and compares the checksums. If anything is not as it should be, all stays as it was. Of another version: what it adds.
    pub prove: bool,
    pub links_outside: LinksOutside,
}
impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            format: None,
            level: Level::default(),
            threads: 0,
            password: String::new(),
            comment: String::new(),
            exclude: Vec::new(),
            skip_unreadable: true,
            open_after: String::new(),
            keep_existing: false,
            only_new: false,
            read_all: false,
            shadow_copy: false,
            prove: false,
            links_outside: LinksOutside::Follow,
        }
    }
}

/// A link that leads out of everything that is packed, to a file or folder that nobody has named. There are none on Linux, where links go into archives as links.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct LinkOutside {
    pub path: PathBuf,
    /// What it leads to, as that is really called.
    pub to: PathBuf,
}
/// What becomes of such links. Those that lead to something that is packed anyway are always followed; what is left out by its name is not packed anyway. Those that nobody can follow are always left out.
#[derive(Clone, Default)]
pub enum LinksOutside {
    /// What they lead to is packed as if it lay there.
    #[default]
    Follow,
    /// Whatever they lead to, also if an earlier version has it.
    LeaveOut,
    /// Somebody is asked, as soon as all of them are known, and only if there are any. Meanwhile the job stands still. If the answer is `Follow`, and there are more of them behind these that lead to
    /// other places again, there is a second question about those, with `true`, and one more each time if links are changed meanwhile. So nothing is packed that nobody has heard of. Links that nobody can follow at the moment are not in the question, and no answer is one about them:
    /// they are among `Stats::skipped`, and an archive that keeps versions still has what they led to the last time.
    Ask(Arc<dyn Fn(&[LinkOutside], bool) -> AboutLinks + Send + Sync>),
}
impl core::fmt::Debug for LinksOutside {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Follow => "Follow",
            Self::LeaveOut => "LeaveOut",
            Self::Ask(_) => "Ask",
        })
    }
}
/// The answer. It counts for the links in the question.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AboutLinks {
    Follow,
    LeaveOut,
    Abort,
}

#[derive(Clone, Debug)]
pub struct Skipped {
    pub path: PathBuf,
    pub reason: Error,
}

/// What people have to know who read an archive from a disk that does not read all of it.
pub const MORE_BEHIND: &str = "More files follow after the end of this TAR archive. Furl left them out.";
pub const DISK_FAILS: &str = "The disk this archive is on is failing. Copy important files to another disk first.";

/// What people have to know if a file came out wrong once, and right the second time.
pub const MEMORY_FAILS: &str = if cfg!(windows) {
    "A file only unpacked correctly on the second try. This PC's memory may be faulty. To test it, search for \"Windows Memory Diagnostic\" in the Start menu."
} else {
    "A file only unpacked correctly on the second try. This PC's memory may be faulty. You can test it with Memtest86+."
};

#[derive(Clone, Default, Debug)]
pub struct Stats {
    /// Uncompressed bytes.
    pub bytes_in: u64,
    /// Archive size in bytes.
    pub bytes_packed: u64,
    pub files: u32,
    /// Of these files those that were there already with the same contents, see `ExtractOptions::compare`.
    pub unchanged: u32,
    pub folders: u32,
    pub seconds: f64,
    pub skipped: Vec<Skipped>,
    /// The disk with the archive could not read all of it, and that is rarely the last place. Whoever shows this to people says `DISK_FAILS`.
    pub disk_fails: bool,
    /// Something went wrong although all that the disk has read was right, and did not when it was done once more. Whoever shows this to people says `MEMORY_FAILS`.
    pub memory_fails: bool,
    /// Links that lead out of everything that was packed. What becomes of them is up to `CreateOptions::links_outside`, and with `Ask` to the answers: either what they lead to is in the archive, or they are not.
    pub links_outside: Vec<LinkOutside>,
    /// What was made or changed.
    pub archive: PathBuf,
    /// If the archive keeps versions: the one that was added.
    pub version: Option<Version>,
    /// After a snapshot: the first of what could not be read although it was named, or although the version before has it. The new one has it as it
    /// was there, but this is no time to forget earlier versions. After an image it can also be a drive that others could write to while it was read, see `ImageInfo::in_use`.
    pub stale: Option<PathBuf>,
    /// After a snapshot, of all that is in `skipped`: what the new version has as the one before had it, folders with all that was in them.
    pub kept: Vec<PathBuf>,
    /// Drives whose files were read as they are, although somebody wanted them from a shadow copy, see `CreateOptions::shadow_copy`.
    pub without_copy: Vec<PathBuf>,
    /// For a new version: where the time went.
    pub times: Times,
}
/// How long the steps of a new version took, in seconds. Some go on at the same time, so together they can take longer than all of it.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Times {
    /// Windows makes shadow copies of whole drives. For folders that counts as `look`.
    pub shadow_copy: f64,
    /// Finding all files, or what may have changed on a drive.
    pub look: f64,
    /// Reading, with the checksums.
    pub read: f64,
    /// Finding out what the archive has already, without `unpack`.
    pub compare: f64,
    /// Older contents that the new ones are compared with.
    pub unpack: f64,
    /// Reading what the version takes from older ones, to see whether that is still good.
    pub check: f64,
    /// Of all threads together.
    pub write: f64,
    /// From the last file on, until all of it is on the disk.
    pub finish: f64,
}

/// Adds, replaces and removes entries. What is not touched is not compressed again, except in 7z and TAR archives.
/// The format stays what it is.
#[derive(Clone, Default, Debug)]
pub struct UpdateRequest {
    pub add: Vec<Input>,
    /// Archive paths; a folder path removes everything below it. An archive can have a file and a folder of the same name:
    /// "notes" is the file then, "notes/" always the folder.
    pub remove: Vec<String>,
    pub comment: Option<String>,
}

// ---- reading

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum EntryKind {
    #[default]
    File,
    Folder,
}

#[derive(Clone, Default, Debug)]
pub struct Entry {
    /// Relative, '/' separated, never empty, no trailing slash.
    pub path: String,
    pub kind: EntryKind,
    /// Uncompressed bytes.
    pub size: u64,
    /// This file's estimated share of the archive.
    pub packed: u64,
    /// FILETIME (100 ns ticks since 1601, UTC)
    pub modified: u64,
    /// FILE_ATTRIBUTE_*
    pub attributes: u32,
    /// 64-bit content hash; 0 in archives of other kinds.
    pub checksum: u64,
    /// Where its contents begin among those of all files, in archives of Furl's own kind. What begins at the same place is the same, but not the other way round: see `Archive::same()`.
    pub start: u64,
}
impl Entry {
    pub fn is_folder(&self) -> bool {
        self.kind == EntryKind::Folder
    }
}

/// One of the versions that an archive keeps of its contents.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Version {
    /// They are counted from 1 on, and no number is ever given to another one.
    pub number: u32,
    /// FILETIME, UTC: when its files were listed.
    pub created: u64,
    pub comment: String,
    pub files: u32,
    pub folders: u32,
    /// Of all its files.
    pub bytes: u64,
    /// Of those that were new then or had changed.
    pub read: u64,
    /// What the archive had to take in for it.
    pub added: u64,
    /// Files that could not be read then.
    pub left_out: u32,
}

/// What has become of a file from one version to another, see `differences()`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Change {
    New,
    /// It has other contents.
    Changed,
    /// The same contents are in another folder now, or have another name.
    Moved,
    Gone,
}
/// One of them, with its places in the two lists of entries. One that is new was nowhere before, and one that is gone is nowhere now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Difference {
    pub change: Change,
    pub before: Option<u32>,
    pub after: Option<u32>,
}

/// What an image was made of, see `image()`.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct ImageInfo {
    /// In the archive.
    pub name: String,
    /// Of the drive, or of the disk in a file.
    pub size: u64,
    /// What its file systems do not use. The image has zeros there.
    pub free: u64,
    /// Files that Windows makes anew when it starts, and their sizes. The image has zeros in their place.
    pub left_out: Vec<(String, u64)>,
    /// How many of its partitions have a file system that Furl does not know. Of these everything is in the image.
    pub unknown: u32,
    /// Drives of which Windows cannot make a copy as they are at one moment, such as those with FAT32 or those that are spread over several places, and those of which it does not say where they lie. What of them is
    /// on the disk was read while others could write to it.
    pub in_use: Vec<String>,
    /// Of the virtual disk that comes out of the archive.
    pub file_size: u64,
}

/// What becomes of a partition when a disk is restored from its image.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct RestoredPartition {
    /// Which entry it has in the table, from 1 on.
    pub number: u32,
    /// What people call it, or what it is for. Empty if nobody knows.
    pub name: String,
    /// In the image, and on the new disk.
    pub size_before: u64,
    pub size: u64,
    /// The recovery system of Windows is on it, and Windows is going to switch that off: with the older kind of table it looks for it by the place of its partition, and that has moved. This is the number that Windows gives the partition, with which `reagentc` can switch the recovery system on again.
    pub recovery_off: Option<u32>,
    /// Windows may give it another drive letter, or the drives in it: with the older kind of table it knows them by their places, and this partition has moved.
    pub other_letter: bool,
}
/// A whole drive of this PC, see `drives()`.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct DriveInfo {
    /// For `restore()`, such as "\\.\PhysicalDrive3".
    pub path: PathBuf,
    /// Who has made it, and what it is called. May be empty.
    pub model: String,
    pub size: u64,
    /// Bytes in a sector.
    pub sector: u32,
    /// Tells it from another one of the same model. May be empty.
    pub serial: String,
    pub is_usb: bool,
    /// Where people see what is on it, and what they call that: ("D:\", "Photos"). Both can be empty: a partition without a drive letter is erased like any other.
    pub volumes: Vec<(String, String)>,
    /// Nothing that somebody could miss: no partitions at all, or only one that Windows keeps for itself. Windows doesn't show every partition, so `volumes` can be empty although there is something, for example a Linux. False as well if nobody could read the drive.
    pub is_blank: bool,
    /// Why nobody can restore anything to it, if that is so.
    pub refused: Option<String>,
}
/// What has become of a drive when `restore()` to it ends with an error. People decide by that what they do with it, so nobody says more than what is known.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveLeft {
    /// Everything is as it was.
    Untouched,
    /// The first write has failed, and something may be different now.
    Unknown,
    /// The old table is gone, and not all of the new disk has been written.
    Unfinished,
    /// All of a part was written, but something else can be read there now, or nothing.
    Unread,
}
impl DriveLeft {
    /// The error ends with this.
    pub fn says(self) -> &'static str {
        match self {
            Self::Untouched => "Nothing on this drive has changed.",
            Self::Unknown => {
                "The restore didn't finish, and Furl can't tell whether the old partitions on this drive still work."
            }
            Self::Unfinished => {
                "The restore didn't finish. The old partitions on this drive are gone, and the new ones aren't complete."
            }
            Self::Unread => "The check after writing failed, so don't rely on this drive.",
        }
    }
}
/// What `restore()` does.
#[derive(Clone, PartialEq, Default, Debug)]
pub struct RestoreInfo {
    /// Of the disk in the image, and of the new one.
    pub size_before: u64,
    pub size: u64,
    pub partitions: Vec<RestoredPartition>,
    /// Drives in the image that others could write to while it was made, see `ImageInfo::in_use`. Files on them may be damaged.
    pub in_use: Vec<String>,
    /// The drive that is erased for it, with everything that is on it.
    pub drive: Option<DriveInfo>,
    pub seconds: f64,
}
#[derive(Clone)]
pub struct RestoreOptions {
    /// Of the archive with the image.
    pub password: String,
    /// None: the last one, if the archive keeps versions.
    pub version: Option<u32>,
    /// Of the new disk, in bytes. None: the same as in the image. A drive has the size that it has.
    pub size: Option<u64>,
    /// So many bytes stay free on a volume that has to get smaller. None: as many as Windows needs to work with it. Whoever wants less gets a volume that is right, but hardly of any use.
    pub free: Option<u64>,
    /// A file with the name of the new one goes. Otherwise the new one gets a number.
    pub replace: bool,
    /// Before a drive is erased, or a file with the name of the new one goes, everything that will be written is read once. If anything is damaged, all stays as it was. For those who have tested the archive a moment ago: leaves that out, and saves the time that it takes to read everything once.
    pub skip_check: bool,
    /// Hears what is going to happen before anything is written. If the answer is no, nothing does.
    pub confirm: Arc<dyn Fn(&RestoreInfo) -> bool + Send + Sync>,
}
impl Default for RestoreOptions {
    fn default() -> Self {
        let confirm = Arc::new(|_: &RestoreInfo| true);
        Self {
            password: String::new(),
            version: None,
            size: None,
            free: None,
            replace: false,
            skip_check: false,
            confirm,
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct MethodShare {
    /// For example "Text", "Executable", "Stored".
    pub name: String,
    pub bytes_in: u64,
    pub bytes_packed: u64,
}

#[derive(Clone, Debug)]
pub struct ArchiveInfo {
    pub format: Format,
    /// "ZIP", "RAR 5", "TAR, XZ" ...
    pub format_name: String,
    /// Whether `update()` works.
    pub can_change: bool,
    /// Whether damage to the contents of files is sure to be noticed. TAR, ISO and some others have nothing to tell
    /// by; `test()` can only say of them that everything could be read.
    pub has_checksums: bool,
    /// Something is missing or broken apart from the contents of single files. What is listed can still be extracted.
    pub damaged: bool,
    /// What there is to say about that, in a sentence or two for people, if it is about more than single files: that the newest state of an archive with
    /// versions cannot be read, and this is the one before, or that the last changes to a virtual disk are missing. Otherwise empty.
    pub flaw: String,
    /// It is no archive, but a virtual disk, or the image of a drive or a disk: nothing in it is packed, and most of its size may be free space.
    pub is_disk: bool,
    /// More files stand behind the end of a TAR archive. Nobody can tell whether somebody has joined two of them, or whether these are left from an older one that lay there before. So they are not listed, and whoever
    /// shows this archive to people says `MORE_BEHIND`.
    pub more_behind: bool,
    pub bytes_unpacked: u64,
    /// Size of the archive file.
    pub bytes_packed: u64,
    pub bytes_deduplicated: u64,
    /// Of files, or parts of files, that were packed already and have been opened for that: the members of ZIP files, for example. They
    /// are made again, bit for bit, when they are extracted.
    pub bytes_opened: u64,
    pub files: u32,
    pub folders: u32,
    pub blocks: u32,
    /// Of Furl's own archives, like the level.
    pub format_version: u32,
    /// Which Furl has written it, or its latest version: "1.6.0". Empty for all up to 1.5, which did not say so.
    pub program: String,
    pub level: Level,
    pub encrypted: bool,
    /// Only what `look_into()` opens: there is no password yet, so everything can be seen and nothing can be read.
    pub locked: bool,
    /// FILETIME, UTC
    pub created: u64,
    pub comment: String,
    pub methods: Vec<MethodShare>,
    /// The versions that it keeps of its contents, from the oldest one on. Empty for all archives that do not.
    pub versions: Vec<Version>,
    /// The number of the one that everything else here and the entries are about.
    pub version: u32,
}
impl Default for ArchiveInfo {
    fn default() -> Self {
        Self {
            format: Format::Furl,
            format_name: "Furl".into(),
            can_change: true,
            has_checksums: true,
            damaged: false,
            flaw: String::new(),
            is_disk: false,
            more_behind: false,
            bytes_unpacked: 0,
            bytes_packed: 0,
            bytes_deduplicated: 0,
            bytes_opened: 0,
            files: 0,
            folders: 0,
            blocks: 0,
            format_version: 0,
            program: String::new(),
            level: Level::Balanced,
            encrypted: false,
            locked: false,
            created: 0,
            comment: String::new(),
            methods: Vec::new(),
            versions: Vec::new(),
            version: 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Conflict {
    Replace,
    Skip,
    Rename,
    Abort,
}

pub struct ConflictInfo<'a> {
    /// The file that already exists.
    pub destination: &'a Path,
    pub existing_size: u64,
    pub existing_modified: u64,
    pub incoming: &'a Entry,
}

#[derive(Clone)]
pub struct ExtractOptions<'a> {
    pub threads: u32,
    /// Asked once per existing file, never concurrently: before anything is written, and in the middle of the work about files that others have made meanwhile, or that only looked like those in the archive. None = replace.
    pub on_conflict: Option<&'a (dyn Fn(&ConflictInfo<'_>) -> Conflict + Sync)>,
    /// A file that is there already with the same contents stays, and nobody is asked about it. It only gets the time and the attributes. That is how somebody goes back to an earlier version of a
    /// folder, and only what is different is written. Files of the same size are read for that, and if their checksum agrees as well, they are compared with what the archive has, byte by byte. Only for
    /// Furl's own archives, as others do not say enough about the contents.
    pub compare: bool,
    /// A folder that is cut off the paths, for example the one being browsed. What does not lie in it is left out.
    pub strip_prefix: String,
    pub restore_times: bool,
    pub restore_attributes: bool,
    /// Files from an archive that came from the internet are marked the same way, so Windows warns about them too.
    pub keep_web_mark: bool,
}
impl Default for ExtractOptions<'_> {
    fn default() -> Self {
        Self {
            threads: 0,
            on_conflict: None,
            compare: true,
            strip_prefix: String::new(),
            restore_times: true,
            restore_attributes: true,
            keep_web_mark: true,
        }
    }
}

pub trait Archive: Send + Sync {
    fn path(&self) -> &Path;
    fn info(&self) -> &ArchiveInfo;
    /// Sorted by path.
    fn entries(&self) -> &[Entry];

    /// Extracts the given entry indexes (a folder brings everything below it); empty = everything.
    fn extract(
        &self, which: &[u32], destination: &Path, options: &ExtractOptions<'_>, progress: Option<ProgressFn<'_>>,
        stop: &StopToken,
    ) -> Result<Stats>;
    /// Decodes everything and verifies every checksum without writing files.
    fn test(&self, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Stats> {
        self.test_with_threads(0, progress, stop)
    }
    /// The same with a requested worker count. Zero uses all logical processors.
    fn test_with_threads(&self, threads: u32, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Stats>;
    /// Decodes one file into memory, stopping after `limit` bytes. For previews.
    fn read(&self, entry: u32, limit: u64) -> Result<Vec<u8>>;
    /// Which of these files, all of some version of this archive, have the same contents. Their sizes and checksums alone do not say so.
    fn same(&self, _files: &[&Entry], _stop: &StopToken) -> Result<Same> {
        Ok(Same::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whoever has to answer a question can take all the time in the world, also if the job is paused meanwhile.
    #[test]
    fn the_clock_stops_while_somebody_is_asked() {
        let (stop, some) = (StopToken::new(), Duration::from_millis(20));
        let start = Instant::now();
        let so_far = || stop.pauses_until(Instant::now());
        let answer = stop.while_asked(|| {
            std::thread::sleep(some);
            assert!(so_far() >= some && !stop.stopped());
            stop.pause();
            std::thread::sleep(some);
            42
        });
        assert_eq!(answer, 42);
        std::thread::sleep(some); // it is still paused
        assert!(stop.paused() && so_far() >= 3 * some && so_far() <= start.elapsed());
        stop.resume();
        stop.resume();
        let over = so_far();
        std::thread::sleep(some);
        assert_eq!(so_far(), over, "it goes on");
        // and it is over while somebody is still asked
        stop.pause();
        stop.while_asked(|| {
            stop.resume();
            stop.resume(); // nothing is paused any more, but there is no answer yet
            std::thread::sleep(some);
        });
        assert!(so_far() >= over + some && so_far() <= start.elapsed());
        let over = so_far();
        std::thread::sleep(some);
        assert_eq!(so_far(), over);
    }

    /// What others may wait for as well goes on during a pause, and ends with the job.
    #[test]
    fn without_pauses() {
        let job = StopToken::new();
        let part = job.without_pauses();
        assert!(!part.stopped() && !part.cancelled());
        job.pause();
        assert!(!part.stopped() && !part.cancelled());
        job.stop();
        assert!(part.stopped() && part.cancelled() && part.clone().stopped());
    }
    #[test]
    fn names_tell_the_format() {
        for (name, format) in [
            ("a.furl", Some(Format::Furl)),
            ("C:\\x\\B.ZIP", Some(Format::Zip)),
            ("b.tar.gz", Some(Format::TarGz)),
            ("c.TGZ", Some(Format::TarGz)),
            ("d.rar", None),
            ("e.Exe", Some(Format::SelfExtracting)),
            ("f.furl.EXE", Some(Format::SelfExtracting)),
            (".zip", None),
            ("folder.zip/a", None),
            ("ü.7z", Some(Format::SevenZip)),
        ] {
            assert_eq!(format_of(Path::new(name)), format, "{name}");
        }
        assert_eq!(extension_length("b.tar.gz"), 7);
        assert_eq!(extension_length("b.gz"), 3);
        assert_eq!(extension_length("folder/.gz"), 0);
        assert!(is_archive_name("a.7z.001") && !is_archive_name("a.txt"));
        assert!(is_archive_name("a.furl.exe") && !is_archive_name("a.exe") && !is_archive_name("furl.exe"));
        assert_eq!((extension_length("photos.furl.exe"), extension_length("photos.exe")), (9, 4));
        assert_eq!(numbered_archive(Path::new("C:\\x\\a.exe"), 2), Path::new("C:\\x\\a (2).exe"));
        assert_eq!(numbered_archive(Path::new("C:\\x\\a.furl.exe"), 2), Path::new("C:\\x\\a (2).furl.exe"));
        assert_eq!(numbered_archive(Path::new("C:\\x\\a.b.tar.gz"), 3), Path::new("C:\\x\\a.b (3).tar.gz"));
        let long = numbered_archive(Path::new(&format!("{}.furl", "ä".repeat(250))), 12);
        assert_eq!(long, Path::new(&format!("{} (12).furl", "ä".repeat(245))));
    }

    #[test]
    fn errors_can_be_read() {
        let e = |code, os_code| Error { code, path: "x/a.furl".into(), os_code, ..Default::default() };
        assert_eq!(e(Errc::Corrupt, 0).to_string(), "\"a.furl\" is damaged.");
        assert_eq!(e(Errc::AccessDenied, IN_USE[0]).to_string(), "\"a.furl\" is open in another program.");
        assert_eq!(e(Errc::Io, 0).to_string(), "\"a.furl\": Reading or writing failed.");
        assert!(e(Errc::Io, 5).to_string().len() > "\"a.furl\": ".len() + 5);
        assert_eq!(Error::from(Errc::NotFound).to_string(), "The file was not found.");
    }
}
