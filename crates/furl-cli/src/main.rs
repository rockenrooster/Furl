//! furl: the command line tool.
use std::ffi::OsString;
use std::fmt;
use std::io::{Write, stderr, stdin, stdout};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use furl_engine::base::trace;
use furl_engine::*;
use windows_sys::Win32::Foundation::{ERROR_OPERATION_ABORTED, FILETIME, GetLastError, SYSTEMTIME, SetLastError};
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

furl_engine::checks_processor!();

const HELP: &str = "Furl {version} - rolls files up tight

  furl a <archive> <files or folders>...   create an archive, or add to it
  furl x <archive> [names...] [-o folder]  extract
  furl l <archive>                         list what is inside
  furl t <archive>                         test every checksum
  furl d <archive> <names>...              delete from the archive
  furl i <archive>                         show details

  furl s <archive> <files or folders>...   make a snapshot: an archive that keeps every version of them. Only what has
                                           changed is read and stored
  furl v <archive>                         list its versions
  furl f <archive> <numbers>...            forget versions and free their space, for example 3 or 1-9
  furl m <archive> <drives>...             make an image of whole drives (C:), or of files with the contents of a disk
                                           (.vhdx, .img), and keep it as another version. It is extracted as a virtual
                                           disk (.vhdx), which Windows opens like a drive. Free space takes no room

The name of a new archive decides on its kind: .furl (small and quick), .furl.exe (unpacks itself, for people without
Furl), .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz, .tar.zst. RAR, ISO, CAB, LZH and many others can be opened, but
not made.

Options
  -0 -1 -2 -3     store, fast, balanced (default), maximum
  -p <password>   encrypt (.furl, .furl.exe, .zip, .7z), or open an encrypted archive
  -o <folder>     where to extract to (default: current folder)
  -t <threads>    how many threads to use (default: all)
  -x <pattern>    leave out matching names, e.g. -x *.tmp
  -c <text>       comment
  -v <number>     another version than the latest one, for x, l, t and i
  --keep <n>      forget all but the last n versions, for s, m and f
  --read-all      read all files for a snapshot, also those whose size and date are as before
  -sfx            make an archive that unpacks itself, whatever its name
  --open <name>   a file in there that is to be opened when it has unpacked itself, for example setup.exe
  -y              replace existing files without asking
  -s              skip existing files
  --no-card       do without the graphics card, which helps to extract a gigabyte of text and more
  -q              quiet
";

// ---- the screen

/// When nobody listens any more, as behind `furl l x | more`, there is nothing left to do.
fn put(to: &mut dyn Write, text: fmt::Arguments) {
    // other tools of Windows look for lines that end like this
    let text = text.to_string().replace('\n', "\r\n");
    if to.write_all(text.as_bytes()).and_then(|()| to.flush()).is_err() {
        exit(1);
    }
}
macro_rules! show { ($($text:tt)*) => { put(&mut stdout(), format_args!($($text)*)) }; }
macro_rules! say { ($($text:tt)*) => { put(&mut stdout(), format_args!("{}\n", format_args!($($text)*))) }; }
macro_rules! complain { ($($text:tt)*) => { put(&mut stderr(), format_args!("{}\n", format_args!($($text)*))) }; }

/// Comments can hold anything, but a terminal would obey control characters.
fn plain(text: &str) -> String {
    let harmless = |c: char| if c.is_control() && c != '\n' && c != '\t' { char::REPLACEMENT_CHARACTER } else { c };
    text.chars().filter(|&c| c != '\r').map(harmless).collect()
}
fn path_of(path: &Path) -> String {
    plain(&path.to_string_lossy())
}

fn bytes(n: u64) -> String {
    let (mut v, mut unit) = (n as f64, 0);
    while v >= 1000.0 && unit < 4 {
        v /= 1000.0;
        unit += 1;
    }
    let digits = if v < 10.0 { 2 } else { 1 };
    if unit == 0 { format!("{n} bytes") } else { format!("{v:.digits$} {}", ["", "KB", "MB", "GB", "TB"][unit]) }
}

fn date(time: u64) -> String {
    let utc = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut t, mut s) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let known = time != 0
            && FileTimeToSystemTime(&utc, &mut t) != 0
            && SystemTimeToTzSpecificLocalTime(core::ptr::null(), &t, &mut s) != 0;
        if !known {
            return " ".repeat(16);
        }
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute)
}

fn gain(before: u64, after: u64) -> String {
    let saved = if before != 0 { 100.0 - 100.0 * after as f64 / before as f64 } else { 0.0 };
    if saved > -0.5 { format!("{:.0}% smaller", saved.max(0.0)) } else { format!("{:.0}% larger", -saved) }
}
fn speed(s: &Stats) -> String {
    format!("{:.2} s, {:.0} MB/s", s.seconds, s.bytes_in as f64 / 1e6 / s.seconds.max(1e-9))
}

// ---- what everything here needs

#[derive(Default)]
struct Options {
    command: String,
    names: Vec<OsString>,
    folder: PathBuf,
    create: CreateOptions,
    replace: bool,
    skip: bool,
    quiet: bool,
    comment: bool,
    unpacks_itself: bool,
    no_card: bool,
    terminal: bool,
    version: Option<u32>,
    keep: Option<u32>,
}

/// Whoever has it writes to the last line.
static SCREEN: Mutex<()> = Mutex::new(());
/// Set by Ctrl+C.
static STOP: OnceLock<StopToken> = OnceLock::new();
fn stop() -> &'static StopToken {
    STOP.get_or_init(StopToken::new)
}
unsafe extern "system" fn on_ctrl_c(_: u32) -> i32 {
    stop().stop();
    1
}

/// What the program ends with.
type Code = i32;
fn fail(e: Error) -> Code {
    complain!("furl: {}", plain(&e.to_string()));
    if e.code == Errc::Cancelled { 130 } else { 1 }
}

impl Options {
    /// Runs something that takes a while, and shows how far it is.
    fn watch<R>(&self, run: impl FnOnce(Option<ProgressFn>) -> R) -> R {
        if self.quiet || !self.terminal {
            return run(None);
        }
        let last = AtomicU64::new(u64::MAX);
        let r = run(Some(&|p| {
            let Ok(_screen) = SCREEN.try_lock() else { return }; // somebody is being asked something
            let now = (p.bytes_done as u128 * 1000 / p.bytes_total.max(1) as u128) as u64;
            if last.swap(now, Ordering::Relaxed) != now {
                let speed = if p.seconds > 0.0 { p.bytes_done as f64 / p.seconds / 1e6 } else { 0.0 };
                let (done, total) = (bytes(p.bytes_done), bytes(p.bytes_total));
                show!("\r{:5.1}%  {done} of {total}  {speed:.0} MB/s   ", now as f64 / 10.0);
            }
        }));
        self.clear_line();
        r
    }
    fn clear_line(&self) {
        if self.terminal {
            show!("\r{:70}\r", "");
        }
    }
    fn archive(&self) -> &Path {
        Path::new(&self.names[0])
    }
    fn open(&self) -> Result<Box<dyn Archive>> {
        self.open_at(self.archive())
    }
    fn open_at(&self, archive: &Path) -> Result<Box<dyn Archive>> {
        let open = |path: &Path, password: &str, stop: &StopToken| match self.version {
            Some(n) => open_version(path, password, n, stop),
            None => open(path, password, stop),
        };
        let a = open(archive, &self.create.password, stop());
        match a {
            Err(e)
                if matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword)
                    && self.terminal
                    && self.create.password.is_empty() =>
            {
                show!("Password: ");
                let password = answer(true);
                say!("");
                open(archive, &password.ok_or(Errc::Cancelled)?, stop())
            }
            a => a,
        }
    }
}
/// Reads a line. A `secret` one does not appear on the screen. None after Ctrl+C: the standard library would just go on
/// reading then.
fn answer(secret: bool) -> Option<String> {
    let mut line = String::new();
    unsafe {
        let (keyboard, mut mode) = (GetStdHandle(STD_INPUT_HANDLE), 0);
        if GetConsoleMode(keyboard, &mut mode) == 0 {
            // a file, or another program
            _ = stdin().read_line(&mut line);
        } else {
            if secret {
                SetConsoleMode(keyboard, mode & !ENABLE_ECHO_INPUT);
            }
            let (mut all, mut part) = (Vec::new(), [0u16; 256]);
            let good = loop {
                let mut n = 0;
                SetLastError(0);
                let read =
                    ReadConsoleW(keyboard, part.as_mut_ptr().cast(), part.len() as u32, &mut n, core::ptr::null());
                if read == 0 || GetLastError() == ERROR_OPERATION_ABORTED {
                    break false;
                }
                all.extend_from_slice(&part[..n as usize]);
                if n == 0 || all.ends_with(&[u16::from(b'\n')]) {
                    break true;
                }
            };
            SetConsoleMode(keyboard, mode);
            if !good {
                return None;
            }
            line = String::from_utf16_lossy(&all);
        }
    }
    Some(line.trim_end_matches(['\r', '\n']).into())
}

fn report_skipped(skipped: &[Skipped]) {
    for s in skipped {
        complain!("skipped: {}: {}", path_of(&s.path), plain(&s.reason.to_string()));
    }
}

/// Names on the command line may be paths inside the archive or patterns. Also returns whether some are missing.
fn select(a: &dyn Archive, names: &[OsString]) -> (Vec<u32>, bool) {
    let (mut found, mut missing) = (Vec::new(), false);
    for name in names {
        let name = name.to_string_lossy().replace('\\', "/");
        let name = name.trim_end_matches('/');
        let before = found.len();
        let fits = a.entries().iter().enumerate().filter(|(_, e)| matches(name, &e.path));
        found.extend(fits.map(|(i, _)| i as u32));
        if found.len() == before {
            complain!("furl: nothing in the archive is called {}", plain(name));
            missing = true;
        }
    }
    (found, missing)
}

// ---- the commands

fn add(o: &Options) -> Code {
    if o.names.len() < 2 {
        complain!("furl: name the archive and at least one file or folder to add");
        return 2;
    }
    let mut archive = o.names[0].clone();
    if o.unpacks_itself {
        let has = |end: &str| archive.to_string_lossy().to_lowercase().ends_with(end);
        if !has(PROGRAM_EXTENSION) {
            let more = if has(EXTENSION) { PROGRAM_EXTENSION } else { SELF_EXTRACTING };
            archive.push(more);
        }
    } else if Path::new(&archive).extension().is_none() {
        archive.push(EXTENSION);
    }
    let archive = Path::new(&archive);
    if !o.create.open_after.is_empty() && (archive.exists() || format_of(archive) != Some(Format::SelfExtracting)) {
        complain!("furl: --open is only for new archives that unpack themselves (.furl.exe)");
        return 2;
    }
    let inputs: Vec<Input> = o.names[1..].iter().map(|n| PathBuf::from(n).into()).collect();
    let r = o.watch(|progress| {
        if !archive.exists() {
            return create(archive, &inputs, &o.create, progress, stop());
        }
        let comment = o.comment.then(|| o.create.comment.clone());
        update(archive, &UpdateRequest { add: inputs, comment, ..Default::default() }, &o.create, progress, stop())
    });
    let r = match r {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    report_skipped(&r.skipped);
    let kind = find_format(format_of(archive).unwrap_or_default());
    if let Some(kind) = kind.filter(|k| o.comment && !k.comments) {
        complain!("furl: {} archives cannot hold a comment, so it was left out", kind.name);
    }
    if !o.quiet {
        let name = path_of(Path::new(archive.file_name().unwrap_or_default()));
        let (before, after) = (bytes(r.bytes_in), bytes(r.bytes_packed));
        let gain = gain(r.bytes_in, r.bytes_packed);
        say!("{name}: {} files, {before} -> {after} ({gain}), {}", r.files, speed(&r));
    }
    Code::from(!r.skipped.is_empty())
}

/// What a snapshot has brought.
fn tell_version(archive: &Path, r: &Stats) {
    let Some(v) = &r.version else { return };
    let name = path_of(Path::new(archive.file_name().unwrap_or_default()));
    let (all, read, added, size) = (bytes(v.bytes), bytes(v.read), bytes(v.added), bytes(r.bytes_packed));
    say!(
        "{name}: version {}: {} files, {all}. New or changed: {read}. Added {added}, {size} now, {:.2} s",
        v.number,
        v.files,
        r.seconds
    );
}
/// What an image was made of.
fn tell_image(i: &ImageInfo) {
    let mut text = format!("{}: {}", plain(&i.name), bytes(i.size));
    if i.free != 0 {
        text += &format!(", of which {} are free", bytes(i.free));
    }
    let left_out: Vec<String> = i.left_out.iter().map(|(name, size)| format!("{name} ({})", bytes(*size))).collect();
    if !left_out.is_empty() {
        text += &format!(". Empty in the image: {}", left_out.join(", "));
    }
    match i.unknown {
        0 => {}
        1 => text += ". Furl does not know the file system of 1 partition, so all of it is in the image",
        n => {
            text += &format!(". Furl does not know the file systems of {n} partitions, so all of them is in the image")
        }
    }
    say!("{text}");
}
/// Files and folders, or whole drives.
fn snapshots(o: &Options, of_drives: bool) -> Code {
    if o.names.len() < 2 {
        let what = if of_drives { "drive to make an image of" } else { "file or folder to keep versions of" };
        complain!("furl: name the archive and at least one {what}");
        return 2;
    }
    let mut archive = o.names[0].clone();
    if Path::new(&archive).extension().is_none() {
        archive.push(EXTENSION);
    }
    let archive = Path::new(&archive);
    let paths: Vec<PathBuf> = o.names[1..].iter().map(PathBuf::from).collect();
    let r = o.watch(|progress| match of_drives {
        true => image(archive, &paths, &o.create, progress, stop()),
        false => {
            let inputs: Vec<Input> = paths.iter().map(|p| p.clone().into()).collect();
            snapshot(archive, &inputs, &o.create, progress, stop()).map(|r| (r, Vec::new()))
        }
    });
    let (r, images) = match r {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    report_skipped(&r.skipped);
    if !o.quiet {
        images.iter().for_each(tell_image);
    }
    if !o.quiet {
        tell_version(archive, &r);
    }
    let kept = if o.keep.is_some() { forget_some(o, archive, &[]) } else { 0 };
    kept.max(Code::from(!r.skipped.is_empty()))
}
/// These versions, or all but the last ones.
fn forget_some(o: &Options, archive: &Path, numbers: &[(u32, u32)]) -> Code {
    let there = match o.open_at(archive) {
        Ok(a) => a.info().versions.iter().map(|v| v.number).collect::<Vec<u32>>(),
        Err(e) => return fail(e),
    };
    let mut gone: Vec<u32> = Vec::new();
    for &(first, last) in numbers {
        let some = there.iter().copied().filter(|n| (first..=last).contains(n));
        let before = gone.len();
        gone.extend(some);
        if gone.len() == before {
            complain!("furl: there is no version {first} in this archive");
            return 1;
        }
    }
    if let Some(keep) = o.keep {
        gone.extend(&there[..there.len().saturating_sub(keep as usize)]);
    }
    if gone.is_empty() {
        return 0;
    }
    let before = std::fs::metadata(archive).map_or(0, |m| m.len());
    match o.watch(|progress| forget(archive, &gone, &o.create, progress, stop())) {
        Ok(r) => {
            if !o.quiet {
                let left = there.iter().filter(|n| !gone.contains(n)).count();
                say!(
                    "{left} versions left, {}, {} freed",
                    bytes(r.bytes_packed),
                    bytes(before.saturating_sub(r.bytes_packed))
                );
            }
            0
        }
        Err(e) => fail(e),
    }
}
fn forget_versions(o: &Options) -> Code {
    let mut numbers = Vec::new();
    for name in &o.names[1..] {
        let text = name.to_string_lossy();
        let (first, last) = text.split_once('-').unwrap_or((&text, &text));
        let (Ok(first), Ok(last)) = (first.parse::<u32>(), last.parse::<u32>()) else {
            complain!("furl: {} is no number of a version", plain(&text));
            return 2;
        };
        numbers.push((first, last));
    }
    if numbers.is_empty() && o.keep.is_none() {
        complain!("furl: name the versions to forget, or how many to --keep");
        return 2;
    }
    forget_some(o, o.archive(), &numbers)
}
fn versions(o: &Options) -> Code {
    let a = match o.open() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let i = a.info();
    if i.versions.is_empty() {
        complain!("furl: this archive does not keep versions. furl s adds one, and then it does");
        return 1;
    }
    let mut out =
        format!("{:>7}  {:16}  {:>9}  {:>9}  {:>9}  {:>9}\n", "Version", "Made", "Files", "Size", "Changed", "Added");
    for v in &i.versions {
        let (all, read, added) = (bytes(v.bytes), bytes(v.read), bytes(v.added));
        out += &format!("{:>7}  {}  {:>9}  {all:>9}  {read:>9}  {added:>9}", v.number, date(v.created), v.files);
        if v.left_out != 0 {
            out += &format!("  {} could not be read", v.left_out);
        }
        if !v.comment.is_empty() {
            out += &format!("  {}", plain(&v.comment).replace('\n', " "));
        }
        out.push('\n');
    }
    show!("{out}");
    if i.damaged {
        complain!("furl: a newer version than these is damaged");
        return 1;
    }
    0
}

fn extract(o: &Options) -> Code {
    let a = match o.open() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let (which, missing) = select(&*a, &o.names[1..]);
    if o.names.len() > 1 && which.is_empty() {
        return 1;
    }
    let ask = o.terminal && !o.replace && !o.skip && !o.quiet;
    // what has been said about all of them
    let all = Mutex::new(o.skip.then_some(Conflict::Skip));
    let on_conflict = |c: &ConflictInfo| {
        let mut all = all.lock().unwrap();
        if let Some(all) = *all {
            return all;
        }
        let _screen = SCREEN.lock();
        o.clear_line();
        let name = path_of(c.destination);
        show!("{name} exists. [r]eplace, [s]kip, [k]eep both, [R]eplace all, [S]kip all, [c]ancel? ");
        match answer(false).unwrap_or_default().chars().next() {
            Some('R') => *all.insert(Conflict::Replace),
            Some('S') => *all.insert(Conflict::Skip),
            Some('r') => Conflict::Replace,
            Some('s') => Conflict::Skip,
            Some('k') => Conflict::Rename,
            _ => Conflict::Abort,
        }
    };
    let options = ExtractOptions {
        threads: o.create.threads,
        on_conflict: if o.skip || ask { Some(&on_conflict) } else { None },
        ..Default::default()
    };
    let to = if o.folder.as_os_str().is_empty() { Path::new(".") } else { &o.folder };
    let r = match o.watch(|progress| a.extract(&which, to, &options, progress, stop())) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    report_skipped(&r.skipped);
    if !o.quiet {
        say!("{} files, {}, {}", r.files, bytes(r.bytes_in), speed(&r));
    }
    Code::from(!r.skipped.is_empty() || missing)
}

fn list(o: &Options) -> Code {
    let a = match o.open() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let mut out = format!("{:16}  {:>14}  {:>14}  Name\n", "Modified", "Size", "Packed");
    for e in a.entries() {
        let folder = e.is_folder();
        let number = |n: u64| if folder { String::new() } else { n.to_string() };
        let (size, packed, end) = (number(e.size), number(e.packed), if folder { "/" } else { "" });
        out += &format!("{}  {size:>14}  {packed:>14}  {}{end}\n", date(e.modified), plain(&e.path));
        if out.len() > 1 << 16 {
            show!("{out}");
            out.clear();
        }
    }
    let i = a.info();
    let (before, after) = (bytes(i.bytes_unpacked), bytes(i.bytes_packed));
    let gain = gain(i.bytes_unpacked, i.bytes_packed);
    say!("{out}{} files, {} folders, {before} -> {after} ({gain})", i.files, i.folders);
    0
}

fn test(o: &Options) -> Code {
    let a = match o.open() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let r = match o.watch(|progress| a.test(progress, stop())) {
        Ok(r) => r,
        Err(e) => {
            if let Some(last) = a.info().versions.last().filter(|_| a.info().damaged) {
                complain!(
                    "furl: there is a newer version than number {}, but it is damaged. -v tests one of the others",
                    last.number
                );
            }
            return fail(e);
        }
    };
    if !o.quiet {
        let verdict = if a.info().has_checksums {
            "Everything is in order."
        } else {
            "Everything can be read, but archives of this kind have no checksums."
        };
        say!("{verdict} {} files, {}, {}", r.files, bytes(r.bytes_in), speed(&r));
    }
    0
}

fn info(o: &Options) -> Code {
    let a = match o.open() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let i = a.info();
    let own = i.format.is_own();
    let (before, after) = (bytes(i.bytes_unpacked), bytes(i.bytes_packed));
    say!("Archive    {}", path_of(&std::path::absolute(a.path()).unwrap_or(a.path().into())));
    if own {
        say!("Format     {}, version {}, {} blocks", i.format_name, i.format_version, i.blocks);
    } else {
        say!("Format     {}", plain(&i.format_name));
    }
    if !i.versions.is_empty() {
        say!("Versions   {}, this is number {}", i.versions.len(), i.version);
    }
    say!("Contents   {} files, {} folders, {before}", i.files, i.folders);
    say!("Packed     {after} ({})", gain(i.bytes_unpacked, i.bytes_packed));
    if i.bytes_deduplicated != 0 {
        say!("Repeated   {} stored only once", bytes(i.bytes_deduplicated));
    }
    if i.bytes_opened != 0 {
        say!("Opened     {} that had been packed before, inside of files", bytes(i.bytes_opened));
    }
    if own {
        say!("Level      {}", ["store", "fast", "balanced", "maximum"][i.level as usize]);
    }
    say!("Encrypted  {}", if i.encrypted { "yes" } else { "no" });
    if !i.has_checksums {
        say!("Checksums  none for the contents of files");
    }
    if i.damaged {
        say!("Damaged    yes, something may be missing");
    }
    if i.created != 0 {
        say!("Created    {}", date(i.created));
    }
    let opens = archive::program::settings_of(a.path()).open;
    if !opens.is_empty() {
        say!("Opens      {} when it has unpacked itself", plain(&opens));
    }
    if !i.comment.is_empty() {
        say!("Comment    {}", plain(&i.comment));
    }
    if !own && i.methods.len() == 1 {
        return 0; // it only repeats what stands above
    }
    let wide = i.methods.iter().map(|m| m.name.chars().count()).max().unwrap_or(0);
    for m in &i.methods {
        let (name, before, after) = (plain(&m.name), bytes(m.bytes_in), bytes(m.bytes_packed));
        say!("  {name:wide$}  {before:>9} -> {after:>9} ({})", gain(m.bytes_in, m.bytes_packed));
    }
    0
}

fn delete(o: &Options) -> Code {
    if o.names.len() < 2 {
        complain!("furl: name what to delete");
        return 2;
    }
    let mut request = UpdateRequest::default();
    match o.open() {
        Ok(a) => {
            let (which, missing) = select(&*a, &o.names[1..]);
            if missing {
                return 1;
            }
            request.remove = which.iter().map(|&i| a.entries()[i as usize].path.clone()).collect();
        }
        Err(e) => return fail(e),
    }
    match o.watch(|progress| update(o.archive(), &request, &o.create, progress, stop())) {
        Ok(r) => {
            if !o.quiet {
                say!("{} files left, {}", r.files, bytes(r.bytes_packed));
            }
            0
        }
        Err(e) => fail(e),
    }
}

/// What the program ends with, if it is not to go on.
fn parse(o: &mut Options, mut arguments: impl Iterator<Item = OsString>) -> Option<Code> {
    while let Some(argument) = arguments.next() {
        let a = argument.to_string_lossy().into_owned();
        if a.len() < 2 || !a.starts_with('-') {
            if o.command.is_empty() {
                o.command = a;
            } else {
                o.names.push(argument);
            }
            continue;
        }
        let mut value = || {
            let v = arguments.next();
            if v.is_none() {
                complain!("furl: {} needs a value", plain(&a));
            }
            v
        };
        let text = |v: OsString| v.to_string_lossy().into_owned();
        match &a[..] {
            "-0" => o.create.level = Level::Store,
            "-1" => o.create.level = Level::Fast,
            "-2" => o.create.level = Level::Balanced,
            "-3" => o.create.level = Level::Maximum,
            "-y" => o.replace = true,
            "-s" => o.skip = true,
            "-q" => o.quiet = true,
            "-sfx" | "--sfx" => o.unpacks_itself = true,
            "--no-card" => o.no_card = true,
            "--read-all" => o.create.read_all = true,
            "-v" | "--keep" => {
                let Some(v) = value() else { return Some(2) };
                let Some(n) = text(v).trim().parse().ok().filter(|n| *n != 0) else {
                    complain!("furl: {} needs a number", plain(&a));
                    return Some(2);
                };
                *(if a == "-v" { &mut o.version } else { &mut o.keep }) = Some(n);
            }
            "-p" | "-o" | "-t" | "-x" | "-c" | "--open" => {
                let Some(v) = value() else { return Some(2) };
                match &a[..] {
                    "-p" => o.create.password = text(v),
                    "-o" => o.folder = v.into(),
                    "-t" => o.create.threads = text(v).trim().parse().unwrap_or(0),
                    "-x" => o.create.exclude.push(text(v)),
                    "--open" => o.create.open_after = text(v),
                    _ => {
                        o.create.comment = text(v);
                        o.comment = true;
                    }
                }
            }
            "--version" => {
                say!("furl {VERSION}");
                return Some(0);
            }
            "-h" | "--help" => {
                o.command = "help".into();
                break;
            }
            _ => {
                complain!("furl: unknown option {}", plain(&a));
                return Some(2);
            }
        }
    }
    if o.names.is_empty() || matches!(&o.command[..], "" | "help") {
        show!("{}", HELP.replace("{version}", VERSION));
        return Some(if matches!(&o.command[..], "" | "help") { 0 } else { 2 });
    }
    None
}

fn main() {
    let span = trace::span("(main)");
    let mut o = Options::default();
    unsafe {
        let mut mode = 0;
        o.terminal = GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &mut mode) != 0;
        SetConsoleCtrlHandler(Some(on_ctrl_c), 1);
    }
    let wrong = parse(&mut o, std::env::args_os().skip(1));
    if !o.no_card {
        allow_card(ProgramWithCard::EndsSoon);
    }
    let code = wrong.unwrap_or_else(|| match &o.command[..] {
        "a" | "add" | "create" => add(&o),
        "x" | "extract" | "unfurl" => extract(&o),
        "l" | "list" => list(&o),
        "t" | "test" => test(&o),
        "d" | "delete" => delete(&o),
        "i" | "info" => info(&o),
        "s" | "snapshot" => snapshots(&o, false),
        "m" | "image" => snapshots(&o, true),
        "v" | "versions" => versions(&o),
        "f" | "forget" => forget_versions(&o),
        c => {
            complain!("furl: unknown command {}", plain(c));
            2
        }
    });
    drop(span);
    trace::write();
    exit(code)
}
