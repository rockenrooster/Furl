//! What the engine offers to the programs around it.
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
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
    /// `GetLastError()` value, 0 when not applicable.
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
}
impl std::error::Error for Error {}
/// One readable sentence for a message box or the console.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let last = self.path.file_name().map_or(self.path.as_os_str(), |n| n); // or it is a whole drive
        let name = if last.is_empty() { String::new() } else { format!("\"{}\"", last.to_string_lossy()) };
        match self.code {
            Errc::Cancelled => f.write_str("Cancelled."),
            Errc::NotFound if name.is_empty() => f.write_str("The file was not found."),
            Errc::NotFound => write!(f, "{name} was not found."),
            // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
            Errc::AccessDenied if matches!(self.os_code, 32 | 33) => {
                write!(f, "{name} is open in another program.")
            }
            Errc::AccessDenied => write!(f, "Windows does not allow access to {name}."),
            Errc::AlreadyExists => write!(f, "{name} already exists."),
            Errc::DiskFull => f.write_str("There is not enough space on the disk."),
            Errc::NotAnArchive => write!(f, "{name} is not an archive that Furl can open."),
            Errc::UnsupportedVersion => write!(f, "{name} was made by a newer version of Furl."),
            Errc::Corrupt => write!(f, "{name} is damaged."),
            Errc::PasswordRequired => write!(f, "{name} is protected with a password."),
            Errc::WrongPassword => f.write_str("The password is not correct."),
            Errc::OutOfMemory => f.write_str("There is not enough memory."),
            Errc::InvalidArgument if self.detail.is_empty() => f.write_str("The request is not valid."),
            Errc::Unsupported if self.detail.is_empty() => {
                write!(f, "{name} needs something that Furl does not support.")
            }
            Errc::InvalidArgument | Errc::Unsupported => f.write_str(&self.detail),
            Errc::Io => {
                if !name.is_empty() {
                    write!(f, "{name}: ")?;
                }
                let said = if self.os_code != 0 { system_message(self.os_code) } else { String::new() };
                f.write_str(match (said.as_str(), self.detail.as_str()) {
                    ("", "") => "Reading or writing failed.",
                    ("", detail) => detail.trim_end(),
                    (said, _) => said,
                })
            }
        }
    }
}
/// What Windows says about an error code, empty if it says nothing.
fn system_message(code: u32) -> String {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW,
    };
    let mut text = [0u16; 512];
    let n = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            core::ptr::null(),
            code,
            0,
            text.as_mut_ptr(),
            text.len() as u32,
            core::ptr::null(),
        )
    };
    String::from_utf16_lossy(&text[..n as usize]).trim_end().to_string()
}

// ---- cancelling

/// Asks a job to stop. All clones belong together.
#[derive(Clone, Default, Debug)]
pub struct StopToken(Arc<AtomicBool>);
impl StopToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn stop(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub(crate) fn flag(&self) -> *const AtomicBool {
        Arc::as_ptr(&self.0)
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
    format(Format::Furl, "Furl", ".furl", "Small and quick, hides names behind the password", [true; 3]),
    format(
        Format::SelfExtracting,
        "Self-extracting",
        SELF_EXTRACTING,
        "Unpacks itself, for people without Furl",
        [true; 3],
    ),
    format(Format::Zip, "ZIP", ".zip", "Opens everywhere without any program", [true, false, true]),
    format(Format::SevenZip, "7z", ".7z", "For people who use 7-Zip", [true, true, false]),
    format(Format::TarGz, "TAR.GZ", ".tar.gz", "Usual on Linux and macOS", [false; 3]),
    format(Format::TarXz, "TAR.XZ", ".tar.xz", "For Linux, smaller but slower", [false; 3]),
    format(Format::TarZst, "TAR.ZST", ".tar.zst", "For Linux, small and quick", [false; 3]),
    format(Format::TarBz2, "TAR.BZ2", ".tar.bz2", "For older Linux systems", [false; 3]),
    format(Format::Tar, "TAR", ".tar", "Only puts files together", [false; 3]),
];
/// None for `Format::Other`.
pub fn find_format(format: Format) -> Option<&'static FormatInfo> {
    CREATABLE_FORMATS.iter().find(|f| f.format == format)
}

/// Extensions of all archives that can be opened, in lower case, Furl's own first. Two at once come before the
/// single ones they end with.
pub static ARCHIVE_EXTENSIONS: [(&str, Format); 43] = {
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
        (".7z.001", Other),
        (".zip.001", Other),
        (".nupkg", Zip),
        (".vsix", Zip),
    ]
};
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Level {
    /// No compression, only packaging and checksums.
    Store,
    /// Quickest.
    Fast,
    /// Denser than 7-Zip ultra, quicker than zstd.
    #[default]
    Balanced,
    /// Smallest.
    Maximum,
}
impl Level {
    pub const ALL: [Level; 4] = [Level::Store, Level::Fast, Level::Balanced, Level::Maximum];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Phase {
    #[default]
    Scanning,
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
    /// For archives that keep versions: reads all files, also those whose size and date are as before.
    pub read_all: bool,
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
            read_all: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Skipped {
    pub path: PathBuf,
    pub reason: Error,
}

#[derive(Clone, Default, Debug)]
pub struct Stats {
    /// Uncompressed bytes.
    pub bytes_in: u64,
    /// Archive size in bytes.
    pub bytes_packed: u64,
    pub files: u32,
    pub folders: u32,
    pub seconds: f64,
    pub skipped: Vec<Skipped>,
    /// What was made or changed.
    pub archive: PathBuf,
    /// If the archive keeps versions: the one that was added.
    pub version: Option<Version>,
}

/// Adds, replaces and removes entries. What is not touched is not compressed again, except in 7z and TAR archives.
/// The format stays what it is.
#[derive(Clone, Default, Debug)]
pub struct UpdateRequest {
    pub add: Vec<Input>,
    /// Archive paths; a folder path removes everything below it.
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
    /// Of the virtual disk that comes out of the archive.
    pub file_size: u64,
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
    pub level: Level,
    pub encrypted: bool,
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
            bytes_unpacked: 0,
            bytes_packed: 0,
            bytes_deduplicated: 0,
            bytes_opened: 0,
            files: 0,
            folders: 0,
            blocks: 0,
            format_version: 0,
            level: Level::Balanced,
            encrypted: false,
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
    /// Asked once per existing file, never concurrently. None = replace.
    pub on_conflict: Option<&'a (dyn Fn(&ConflictInfo<'_>) -> Conflict + Sync)>,
    /// Removed from entry paths, for example the folder being browsed.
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
    fn test(&self, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Stats>;
    /// Decodes one file into memory, stopping after `limit` bytes. For previews.
    fn read(&self, entry: u32, limit: u64) -> Result<Vec<u8>>;
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let e = |code, os_code| Error { code, path: "C:\\x\\a.furl".into(), os_code, ..Default::default() };
        assert_eq!(e(Errc::Corrupt, 0).to_string(), "\"a.furl\" is damaged.");
        assert_eq!(e(Errc::AccessDenied, 32).to_string(), "\"a.furl\" is open in another program.");
        assert_eq!(e(Errc::Io, 0).to_string(), "\"a.furl\": Reading or writing failed.");
        assert!(e(Errc::Io, 5).to_string().len() > "\"a.furl\": ".len() + 5);
        assert_eq!(Error::from(Errc::NotFound).to_string(), "The file was not found.");
    }
}
