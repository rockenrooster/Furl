//! furl: the command line tool. `main.rs` makes the program of it.
use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::io::{Write, stderr, stdout};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use console::answer;
use furl_engine::base::trace;
use furl_engine::*;

mod console;

const HELP: &str = "Furl {version} - rolls files up tight

  furl a <archive> <files or folders>...   create an archive, or add to it
  furl x <archive> [names...] [-o folder]  extract
  furl l <archive>                         list what is inside
  furl t <archive>                         test every checksum
  furl d <archive> <names>...              delete from the archive
  furl i <archive>                         show details

  furl s <archive> <files or folders>...   save a new version of files and folders. Only what has changed is read and
                                           stored
  furl v <archive>                         list its versions
  furl v <archive> <number> [<number>]     show what changed since the version before, or between two versions
  furl f <archive> <numbers>...            forget versions and free their space, for example 3 or 1-9
  furl m <archive> <drives>...             experimental: save an image of whole drives (C:) or of disk image files
                                           (.vhdx, .img) as a new version. It extracts to a virtual disk (.vhdx),
                                           which Windows opens like a drive. With --disk, a PC can start from it

Images and archives in a .furl archive don't have to be extracted first. For x, l, t and i, write the name after the
archive: furl x backup.furl/C.vhdx Users/Anna/letter.docx

The file extension sets the archive format: .furl (small and quick), .furl.exe (self-extracting, for people without
Furl), .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz, .tar.zst. Furl can also open RAR, ISO, CAB, LZH and many others,
but not create them.

Options
  -0 -1 -2 -3     store, fast, balanced (default), maximum
  -4              ultra, experimental: smaller still, but takes much longer, also to extract. Only for .furl
  -p <password>   encrypt (.furl, .furl.exe, .zip, .7z), or open an encrypted archive
  -o <folder>     where to extract to (default: current folder)
  -t <threads>    how many CPU threads to use (default: all)
  -x <pattern>    leave out matching names, including files named here, for example -x *.tmp
  -c <text>       comment
  -v <number>     use this version instead of the latest one, for x, l, t and i
  --keep <n>      forget all but the last n versions, for s, m and f. --keep 7d4w12m keeps one for each of the
                  last 7 days, 4 weeks and 12 months. Days without a version don't count
  --read-all      read every file again, even if its size and date haven't changed
  --shadow-copy   for s, on Windows: also save files that are open in other programs, and all files as they are at
                  one moment. Needs administrator rights
  --disk          for m: save the whole disk that the drive is on, with everything a PC needs to start from it
  --test          test a new archive before it replaces the old one. If anything is wrong, nothing changes
  --links-outside <what>
                  links that point outside the files named here: follow (default) includes the files they point to,
                  skip leaves them out and lists them, ask lets you decide
  -sfx            create a self-extracting archive, regardless of the file extension
  --open <name>   suggest a file to open after extraction, such as setup.exe
  --background    let other programs use the CPU and disk first
  -y              replace existing files without asking
  -s              skip existing files
  --no-card       don't use the graphics card, which helps to extract a gigabyte of text or more
  -q              quiet
";

// ---- the screen

/// When nobody listens any more, as behind `furl l x | more`, there is nothing left to do.
fn put(to: &mut dyn Write, text: fmt::Arguments) {
    let mut text = text.to_string();
    if console::LINE_END != "\n" {
        text = text.replace('\n', console::LINE_END);
    }
    if to.write_all(text.as_bytes()).and_then(|()| to.flush()).is_err() {
        exit(1);
    }
}
macro_rules! show { ($($text:tt)*) => { put(&mut stdout(), format_args!($($text)*)) }; }
macro_rules! say { ($($text:tt)*) => { put(&mut stdout(), format_args!("{}\n", format_args!($($text)*))) }; }
macro_rules! complain { ($($text:tt)*) => { put(&mut stderr(), format_args!("{}\n", format_args!($($text)*))) }; }

/// Names can hold anything, but a terminal would obey control characters, a line break would look like another entry in a list, and marks that turn the direction of writing around make "gnp.exe" look like a picture.
fn plain(text: &str) -> String {
    let is_bad = |c: char| {
        c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    text.chars().map(|c| if is_bad(c) { char::REPLACEMENT_CHARACTER } else { c }).collect()
}
/// Comments have lines. All but the first one begin with these spaces, so that none looks like something that Furl says.
fn comment_of(text: &str, indent: usize) -> String {
    let lines: Vec<String> = text.trim_end().lines().map(|line| plain(&line.replace('\t', "    "))).collect();
    lines.join(&format!("\n{:indent$}", ""))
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
    let Some([y, m, d, hour, minute]) = Some(time).filter(|t| *t != 0).and_then(local_date) else {
        return " ".repeat(16);
    };
    format!("{y:04}-{m:02}-{d:02} {hour:02}:{minute:02}")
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
    /// Not the drives that are named, but the disks that they lie on.
    whole_disk: bool,
    create: CreateOptions,
    /// A password that somebody was asked for. Whatever comes after that needs it as well.
    typed: OnceLock<String>,
    /// Somebody has given one that is empty.
    empty_password: bool,
    replace: bool,
    skip: bool,
    quiet: bool,
    comment: bool,
    /// Somebody has said what becomes of links that lead outside.
    knows_links: bool,
    unpacks_itself: bool,
    no_card: bool,
    terminal: bool,
    version: Option<u32>,
    keep: Option<Keep>,
    /// Of a disk that is restored.
    size: Option<u64>,
    /// Whoever says so knows that nobody should rely on it yet.
    experimental: bool,
    /// Restores without reading everything before.
    skip_check: bool,
}

/// Whoever has it writes to the last line.
static SCREEN: Mutex<()> = Mutex::new(());
/// Set by Ctrl+C.
static STOP: OnceLock<StopToken> = OnceLock::new();
fn stop() -> &'static StopToken {
    STOP.get_or_init(StopToken::new)
}

/// What the program ends with.
type Code = i32;
fn fail(e: Error) -> Code {
    complain!("furl: {}", plain(&e.to_string()));
    if e.code == Errc::Corrupt && ends_early(&e.path, stop()) {
        complain!("furl: {END_IS_MISSING}");
    }
    if e.code == Errc::OutOfMemory {
        complain!("furl: fewer threads need less memory, for example -t 4, and -1 needs the least");
    }
    if e.code == Errc::Cancelled { 130 } else { 1 }
}

impl Options {
    /// Runs something that takes a while, and shows how far it is. The PC does not go to sleep meanwhile: whoever comes back finds it done.
    fn watch<R>(&self, run: impl FnOnce(Option<ProgressFn>) -> R) -> R {
        stay_awake(true);
        let r = self.show(run);
        stay_awake(false);
        r
    }
    fn show<R>(&self, run: impl FnOnce(Option<ProgressFn>) -> R) -> R {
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
                // a job of several steps, each of which begins at 0%
                let step = match p.phase {
                    _ if self.command != "restore" => "",
                    Phase::Checking => "Checking the image: ",
                    Phase::Extracting => "Writing: ",
                    Phase::Testing => "Comparing: ",
                    _ => "",
                };
                let line = format!("{step}{:5.1}%  {done} of {total}  {speed:.0} MB/s   ", now as f64 / 10.0);
                // over what is left of the step before
                let width = if step.is_empty() { 0 } else { 68 };
                show!("\r{line:width$}");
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
    /// What the last line says about it.
    fn tested(&self) -> &str {
        if self.create.prove { ", tested" } else { "" }
    }
    fn archive(&self) -> &Path {
        Path::new(&self.names[0])
    }
    /// With the password that has been typed, if one was.
    fn changes(&self) -> CreateOptions {
        let mut o = self.create.clone();
        if let Some(password) = self.typed.get() {
            o.password.clone_from(password);
        }
        o
    }
    fn open(&self) -> Result<Box<dyn Archive>> {
        self.open_at(self.archive())
    }
    fn open_at(&self, archive: &Path) -> Result<Box<dyn Archive>> {
        self.open_as(archive, self.version)
    }
    /// Asks for a password if that takes one, but only once.
    fn open_as(&self, archive: &Path, version: Option<u32>) -> Result<Box<dyn Archive>> {
        let open = |path: &Path, password: &str, stop: &StopToken| match version {
            Some(n) => open_version(path, password, n, stop),
            None => open(path, password, stop),
        };
        let a = open(archive, self.typed.get().unwrap_or(&self.create.password), stop());
        match a {
            Err(e)
                if matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword)
                    && self.terminal
                    && self.create.password.is_empty()
                    && self.typed.get().is_none() =>
            {
                let password = answer(true, || show!("Password: "));
                say!("");
                let password = password.ok_or(Errc::Cancelled)?;
                let a = open(archive, &password, stop());
                if a.is_ok() {
                    _ = self.typed.set(password);
                }
                a
            }
            a => a,
        }
    }
}
fn report_skipped(skipped: &[Skipped]) {
    report_kept(skipped, &[]);
}
/// `kept`: what the new version has as the one before had it.
fn report_kept(skipped: &[Skipped], kept: &[PathBuf]) {
    let kept: HashSet<&Path> = kept.iter().map(|path| &**path).collect();
    for s in skipped {
        // of damage the text only names the file once more
        let is_damage = s.reason.code == Errc::Corrupt && !s.reason.detail.is_empty();
        let mut why = if is_damage { s.reason.detail.clone() } else { s.reason.to_string() };
        if kept.contains(&*s.path) {
            // Linux says these things without a full stop
            why = format!("{}. The new version has the copy from last time.", why.trim_end_matches('.'));
        }
        complain!("skipped: {}: {}", path_of(&s.path), plain(&why));
    }
}

/// Nobody finds out otherwise that this is not all.
fn tell_of_more(i: &ArchiveInfo) -> Code {
    if i.more_behind {
        complain!("furl: {MORE_BEHIND}");
    }
    Code::from(i.more_behind)
}
/// The last thing that somebody reads.
fn tell_of_this_pc(r: &Stats) {
    if r.disk_fails {
        complain!("furl: {DISK_FAILS}");
    }
    if r.memory_fails {
        complain!("furl: {MEMORY_FAILS}");
    }
}

fn links(n: usize) -> String {
    if n == 1 { "1 link points".into() } else { format!("{n} links point") }
}
/// About those that lead out of what was named. Nobody should pass on more than intended without knowing.
fn report_links(o: &Options, all: &[LinkOutside]) {
    match (all, &o.create.links_outside) {
        _ if o.quiet || all.is_empty() => {}
        (_, LinksOutside::LeaveOut) => all.iter().for_each(|x| {
            say!("left out: {}: a link to {}", path_of(&x.path), path_of(&x.to));
        }),
        ([first, ..], LinksOutside::Follow) if !o.knows_links => {
            let count = links(all.len());
            let such = if all.len() == 1 { "" } else { "such as " };
            say!(
                "{count} outside the files you named ({such}{}). Furl included the files there too.",
                path_of(&first.path)
            );
            say!("Use --links-outside skip to leave them out.");
        }
        _ => {}
    }
}
/// The same answer counts for all of them. `more`: they were found behind others that somebody has just agreed to.
fn ask_about_links(all: &[LinkOutside], more: bool) -> AboutLinks {
    const SHOWN: usize = 10;
    let _screen = SCREEN.lock();
    show!("\r{:70}\r", "");
    match more {
        false => say!("{} outside the files you named:", links(all.len())),
        true => say!("In the folders you included, {} somewhere else:", links(all.len())),
    }
    all.iter().take(SHOWN).for_each(|x| say!("  {} -> {}", path_of(&x.path), path_of(&x.to)));
    if all.len() > SHOWN {
        say!("  and {} more", all.len() - SHOWN);
    }
    let ask = || show!("Include the files and folders these links point to? [y]es, [n]o, [c]ancel: ");
    match answer(false, ask).unwrap_or_default().trim().chars().next() {
        Some('y' | 'Y') => AboutLinks::Follow,
        Some('n' | 'N') => AboutLinks::LeaveOut,
        _ => AboutLinks::Abort,
    }
}

/// Names on the command line may be paths inside the archive or patterns. Also returns whether some are missing.
fn select(a: &dyn Archive, names: &[OsString]) -> (Vec<u32>, bool) {
    let (mut found, mut missing) = (Vec::new(), false);
    for name in names {
        let shown = name.to_string_lossy();
        let name = pattern_for(name);
        let name = name.trim_end_matches('/');
        let before = found.len();
        let select = |pattern: &str, found: &mut Vec<u32>| {
            let fits = a.entries().iter().enumerate().filter(|(_, e)| matches(pattern, &e.path));
            found.extend(fits.map(|(i, _)| i as u32));
        };
        select(name, &mut found);
        // A ZIP may list "Docs/a" and "Docs/b" without any entry for "Docs" itself.
        if found.len() == before && !name.is_empty() && !name.contains(['*', '?']) {
            select(&format!("{name}/*"), &mut found);
        }
        if found.len() == before {
            complain!("furl: nothing in the archive is called {}", plain(&shown));
            missing = true;
        }
    }
    (found, missing)
}

/// Whether each of them is the name of something in the archive, and none only stands for what lies below it.
fn lists_names(a: &dyn Archive, names: &[OsString]) -> bool {
    names.iter().all(|name| {
        let name = pattern_for(name);
        a.entries().iter().any(|e| matches(name.trim_end_matches('/'), &e.path))
    })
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
        complain!("furl: --open is only for new self-extracting archives (.furl.exe)");
        return 2;
    }
    let inputs: Vec<Input> = o.names[1..].iter().map(|n| PathBuf::from(n).into()).collect();
    let r = o.watch(|progress| {
        if !archive.exists() {
            // somebody else may be doing the same
            let options = CreateOptions { only_new: true, ..o.create.clone() };
            return create(archive, &inputs, &options, progress, stop());
        }
        let comment = o.comment.then(|| o.create.comment.clone());
        update(archive, &UpdateRequest { add: inputs, comment, ..Default::default() }, &o.create, progress, stop())
    });
    let r = match r {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    report_skipped(&r.skipped);
    report_links(o, &r.links_outside);
    let kind = find_format(format_of(archive).unwrap_or_default());
    if let Some(kind) = kind.filter(|k| o.comment && !k.comments) {
        complain!("furl: {} archives cannot hold a comment, so it was left out", kind.name);
    }
    if !o.quiet {
        let name = path_of(Path::new(archive.file_name().unwrap_or_default()));
        let (before, after) = (bytes(r.bytes_in), bytes(r.bytes_packed));
        let gain = gain(r.bytes_in, r.bytes_packed);
        say!("{name}: {} files, {before} -> {after} ({gain}), {}{}", r.files, speed(&r), o.tested());
    }
    tell_of_this_pc(&r);
    Code::from(!r.skipped.is_empty())
}

/// What a snapshot has brought.
fn tell_version(o: &Options, archive: &Path, r: &Stats) {
    let Some(v) = &r.version else { return };
    let name = path_of(Path::new(archive.file_name().unwrap_or_default()));
    let (all, read, added, size) = (bytes(v.bytes), bytes(v.read), bytes(v.added), bytes(r.bytes_packed));
    say!(
        "{name}: version {}: {} files, {all}. New or changed: {read}. Added {added}, {size} now, {:.2} s{}",
        v.number,
        v.files,
        r.seconds,
        o.tested()
    );
}
/// What an image was made of.
fn tell_image(i: &ImageInfo) {
    let mut text = format!("{}: {}", plain(&i.name), bytes(i.size));
    if i.free != 0 {
        text += &format!(", of which {} are free", bytes(i.free));
    }
    let left_out: Vec<String> =
        i.left_out.iter().map(|(name, size)| format!("{} ({})", plain(name), bytes(*size))).collect();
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
/// Drives that others could write to while they were read. Whoever wants to hear nothing else has to hear of these. Returns whether there are any.
fn tell_in_use(images: &[ImageInfo]) -> bool {
    let drives = || images.iter().flat_map(|i| &i.in_use);
    for drive in drives() {
        complain!(
            "{}: Windows cannot make a copy of this drive as it is at one moment. It was read while in use, so files that somebody \
             wrote to may be damaged in the image.",
            plain(drive.trim_end_matches('\\'))
        );
    }
    drives().next().is_some()
}
/// Which drives have been read without a shadow copy, and what to do about files that others have open.
fn tell_of_copies(o: &Options, r: &Stats) {
    if o.quiet {
        return;
    }
    for drive in &r.without_copy {
        let drive = path_of(drive);
        complain!("furl: Windows can't make a shadow copy of {drive}. Furl read the files there as they are now");
    }
    let is_open = |s: &Skipped| s.reason.code == Errc::AccessDenied && archive::io::IN_USE.contains(&s.reason.os_code);
    if cfg!(windows) && !o.create.shadow_copy && r.skipped.iter().any(is_open) {
        complain!("furl: with --shadow-copy, Furl can also save files that are open in other programs");
    }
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
    let mut paths: Vec<PathBuf> = o.names[1..].iter().map(PathBuf::from).collect();
    if o.whole_disk {
        for path in &mut paths {
            match disk_of(path) {
                Ok(disk) => *path = disk,
                Err(e) => return fail(e),
            }
        }
        // several drives may lie on the same one
        paths.sort_unstable();
        paths.dedup();
    }
    let r = o.watch(|progress| match of_drives {
        true => image(archive, &paths, &o.create, progress, stop()),
        false => {
            let inputs: Vec<Input> = paths.iter().map(|p| p.clone().into()).collect();
            snapshot(archive, &inputs, &o.create, progress, stop()).map(|r| (r, Vec::new()))
        }
    });
    match r {
        Ok((r, images)) => after_snapshot(o, archive, &r, &images),
        Err(e) => fail(e),
    }
}
/// Says what has become of it, and forgets the versions that nobody wants to keep, if this is the time for that.
fn after_snapshot(o: &Options, archive: &Path, r: &Stats, images: &[ImageInfo]) -> Code {
    report_kept(&r.skipped, &r.kept);
    tell_of_copies(o, r);
    report_links(o, &r.links_outside);
    if !o.quiet {
        images.iter().for_each(tell_image);
    }
    let in_use = tell_in_use(images);
    if !o.quiet {
        tell_version(o, archive, r);
    }
    // A drive that is missing, or a single file that cannot be read any more, is reason to keep the earlier backups, and so is a drive that may be damaged in the new one. What has never been in the
    // archive is none, like links that lead to nothing, or nothing would ever be forgotten.
    let kept = match (o.keep, &r.stale) {
        (None, _) => 0,
        (_, None) => forget_some(o, archive, &[]),
        (_, Some(path)) => {
            let is_in_use = images.iter().flat_map(|i| &i.in_use).any(|x| Path::new(x) == path);
            let why = if is_in_use { "was read while in use" } else { "could not be read" };
            complain!("furl: all versions are kept this time, because {} {why}", path_of(path));
            1
        }
    };
    kept.max(Code::from(in_use || !r.skipped.is_empty()))
}
/// A size as people write it: 500 GB, 1.5TB, or only a number of bytes. The units are those in which drives are sold.
fn size_of(text: &str) -> Option<u64> {
    let text = text.trim().to_uppercase();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match text[digits.len()..].trim_end_matches('B') {
        "" => 1.0,
        "K" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        _ => return None,
    };
    let bytes = digits.trim().parse::<f64>().ok()? * unit;
    // whole sectors
    (1e6..1e17).contains(&bytes).then_some(bytes as u64 / 4096 * 4096)
}
/// A drive, and what people know on it.
fn drive_of(d: &DriveInfo) -> String {
    let (mut volumes, mut nameless) = (Vec::new(), 0);
    for (path, label) in &d.volumes {
        match (path.trim_end_matches('\\'), &label[..]) {
            ("", "") => nameless += 1,
            ("", label) => volumes.push(format!("\"{}\" without a drive letter", plain(label))),
            (path, "") => volumes.push(plain(path)),
            (path, label) => volumes.push(format!("{} ({})", plain(path), plain(label))),
        }
    }
    match nameless {
        0 => {}
        1 => volumes.push("1 partition without a name".into()),
        n => volumes.push(format!("{n} partitions without a name")),
    }
    // Windows doesn't show anything of a drive that is switched off, for example because it is a copy of another one
    let volumes = if volumes.is_empty() { "Windows shows nothing on it".into() } else { volumes.join(", ") };
    let model = if d.model.is_empty() { "Unknown drive".into() } else { plain(&d.model) };
    format!("{model}, {}: {volumes}", bytes(d.size))
}
/// What is going to happen, before it does.
fn tell_of_restore(i: &RestoreInfo) {
    say!("The disk in the image has {}, the new one {}.", bytes(i.size_before), bytes(i.size));
    for p in &i.partitions {
        let size = match p.size == p.size_before {
            true => bytes(p.size),
            false => format!("{} -> {}", bytes(p.size_before), bytes(p.size)),
        };
        say!("  {:2}  {:32} {size}", p.number, plain(&p.name));
    }
    if !i.in_use.is_empty() {
        let names: Vec<String> = i.in_use.iter().map(|x| plain(x)).collect();
        say!(
            "Other programs could write to {} while this image was made. Files there may be damaged.",
            names.join(", ")
        );
    }
    if let Some(drive) = &i.drive {
        say!("Everything on this drive will be deleted:");
        say!("  {}", drive_of(drive));
    }
}
/// Only for those who test it: it is not in the help.
fn restore_disk(o: &Options) -> Code {
    if !o.experimental {
        complain!("furl: restore is experimental, and nobody should rely on it yet. To test it, add --experimental");
        return 2;
    }
    let (image, to) = match &o.names[..] {
        [image] => {
            say!(
                "Name the new disk after the image: a file, such as new.vhdx, or one of these drives. Everything on that drive will be deleted."
            );
            return match drives(Path::new(image)) {
                Ok(all) => {
                    for d in &all {
                        let why = d.refused.as_ref().map_or(String::new(), |why| format!(". Not possible: {why}"));
                        say!("  {}  {}{why}", path_of(&d.path), drive_of(d));
                    }
                    0
                }
                Err(e) => fail(e),
            };
        }
        [image, to] => (Path::new(image), Path::new(to)),
        _ => {
            complain!(
                "furl: name the image and the new disk, for example: furl restore backup.furl/C.vhdx new.vhdx --size 500GB"
            );
            return 2;
        }
    };
    let (quiet, terminal, sure) = (o.quiet, o.terminal, o.replace);
    let options = RestoreOptions {
        password: o.create.password.clone(),
        version: o.version,
        size: o.size,
        free: None,
        replace: o.replace,
        skip_check: o.skip_check,
        confirm: Arc::new(move |i| {
            let _screen = SCREEN.lock();
            // a drive is always named, whoever wants to hear nothing
            if !quiet || i.drive.is_some() {
                tell_of_restore(i);
            }
            if i.drive.is_none() || sure {
                return true;
            }
            if !terminal {
                complain!("furl: add -y to delete everything on this drive without being asked");
                return false;
            }
            let ask = || show!("Type \"delete\" to go on: ");
            answer(false, ask).is_some_and(|x| x.trim().eq_ignore_ascii_case("delete"))
        }),
    };
    match o.watch(|progress| restore(image, to, &options, progress, stop())) {
        Ok(i) => {
            if !o.quiet {
                say!("{}: restored and compared, {:.0} s", path_of(to), i.seconds);
                for number in i.partitions.iter().filter_map(|p| p.recovery_off) {
                    say!(
                        "Windows will switch off its recovery system on the restored PC, because that partition has moved. To switch it on again, run these two commands there as administrator:"
                    );
                    say!(
                        r"  reagentc /setreimage /path \\?\GLOBALROOT\device\harddisk0\partition{number}\Recovery\WindowsRE"
                    );
                    say!("  reagentc /enable");
                }
                for p in i.partitions.iter().filter(|p| p.other_letter) {
                    say!("Partition {} has moved, so its drive letter may change on the restored PC.", p.number);
                }
            }
            0
        }
        Err(e) => {
            if e.code == Errc::Cancelled && !e.detail.is_empty() {
                complain!("furl: {}", plain(&e.detail));
            }
            fail(e)
        }
    }
}

/// These versions, or all that nobody wants to --keep.
fn forget_some(o: &Options, archive: &Path, numbers: &[(u32, u32)]) -> Code {
    let (there, flaw) = match o.open_at(archive) {
        Ok(a) => (a.info().versions.clone(), a.info().flaw.clone()),
        Err(e) => return fail(e),
    };
    if !flaw.is_empty() {
        complain!("furl: {flaw}");
        if o.keep.is_some() {
            // the last ones are not those that somebody has in mind
            complain!("furl: nothing is deleted this time. furl s adds a version, and from then on --keep works again");
            return 1;
        }
    }
    let mut gone: Vec<u32> = Vec::new();
    for &(first, last) in numbers {
        let some = there.iter().map(|v| v.number).filter(|n| (first..=last).contains(n));
        let before = gone.len();
        gone.extend(some);
        // Some in between may have gone already. But who names one that has never been has mistyped something.
        let newest = there.last().map_or(0, |v| v.number);
        let wrong = if gone.len() == before || first == 0 { first } else { last };
        if gone.len() == before || first == 0 || last > newest {
            complain!("furl: there is no version {wrong} in this archive");
            return 1;
        }
    }
    if let Some(keep) = o.keep {
        gone.extend(keep.gone(&there));
    }
    if gone.is_empty() {
        return 0;
    }
    let before = std::fs::metadata(archive).map_or(0, |m| m.len());
    match o.watch(|progress| forget(archive, &gone, &o.changes(), progress, stop())) {
        Ok(r) => {
            if !o.quiet {
                let left = there.iter().filter(|v| !gone.contains(&v.number)).count();
                say!(
                    "{left} {} left, {}, {} freed",
                    if left == 1 { "version" } else { "versions" },
                    bytes(r.bytes_packed),
                    bytes(before.saturating_sub(r.bytes_packed))
                );
            }
            tell_of_this_pc(&r);
            Code::from(!flaw.is_empty())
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
            complain!("furl: {} isn't a version number", plain(&text));
            return 2;
        };
        if first > last {
            complain!("furl: in {} the smaller number has to come first", plain(&text));
            return 2;
        }
        numbers.push((first, last));
    }
    if numbers.is_empty() && o.keep.is_none() {
        complain!("furl: name the versions to forget, or how many to --keep");
        return 2;
    }
    forget_some(o, o.archive(), &numbers)
}
/// What is different in a version from the one before it, or in one from any other.
fn changes(o: &Options, a: &dyn Archive) -> Code {
    let there: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
    let mut numbers = Vec::new();
    for name in &o.names[1..] {
        let text = name.to_string_lossy();
        match text.parse::<u32>() {
            Ok(n) if there.contains(&n) => numbers.push(n),
            Ok(n) => {
                complain!("furl: there is no version {n}");
                return 1;
            }
            Err(_) => {
                complain!("furl: {} isn't a version number", plain(&text));
                return 2;
            }
        }
    }
    let (first, second) = match numbers[..] {
        [n] => match there.iter().rev().find(|x| **x < n) {
            Some(before) => (*before, n),
            None => {
                complain!("furl: version {n} is the first one, so there's nothing to compare it with");
                return 1;
            }
        },
        [first, second] => (first, second),
        _ => {
            complain!("furl: name one version or two");
            return 2;
        }
    };
    let both = |n| o.open_as(o.archive(), Some(n));
    let (before, after) = match (both(first), both(second)) {
        (Ok(before), Ok(after)) => (before, after),
        (Err(e), _) | (_, Err(e)) => return fail(e),
    };
    let all = match differences(&*before, &*after, stop()) {
        Ok(all) => all,
        Err(e) => return fail(e),
    };
    let (before, after) = (before.entries(), after.entries());
    let count = |what: Change| all.iter().filter(|d| d.change == what).count();
    let kinds = [(Change::New, "new"), (Change::Changed, "changed"), (Change::Moved, "moved"), (Change::Gone, "gone")];
    let counts: Vec<String> =
        kinds.iter().filter(|k| count(k.0) != 0).map(|k| format!("{} {}", count(k.0), k.1)).collect();
    if !o.quiet {
        let counts = if counts.is_empty() { "nothing is different".into() } else { counts.join(", ") };
        say!("From version {first} to version {second}: {counts}");
    }
    let mut out = String::new();
    for d in &all {
        let (old, new) = (d.before.map(|i| &before[i as usize]), d.after.map(|i| &after[i as usize]));
        let Some(e) = new.or(old) else { continue };
        let (size, end) = if e.is_folder() { (String::new(), "/") } else { (bytes(e.size), "") };
        let more = match (d.change, old) {
            (Change::Changed, Some(old)) if old.size != e.size => format!("  ({} before)", bytes(old.size)),
            (Change::Moved, Some(old)) => format!("  (from {})", plain(&shown_path(&old.path))),
            _ => String::new(),
        };
        out += &format!("{:<8}{size:>12}  {}{end}{more}\n", format!("{:?}", d.change), plain(&shown_path(&e.path)));
        if out.len() > 1 << 16 {
            show!("{out}");
            out.clear();
        }
    }
    show!("{out}");
    tell_damage(o, a.info())
}
fn versions(o: &Options) -> Code {
    let a = match o.open() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let i = a.info();
    if i.versions.is_empty() && i.flaw.is_empty() {
        let hint = if i.format == Format::Furl {
            "has no versions yet. Use furl s to save one"
        } else {
            "doesn't keep versions"
        };
        complain!("furl: this archive {hint}");
        return 1;
    }
    if o.names.len() > 1 {
        return changes(o, &*a);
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
            out += &format!("  {}", comment_of(&v.comment, 0).replace('\n', " "));
        }
        out.push('\n');
    }
    show!("{out}");
    tell_damage(o, i)
}
/// Whoever reads a list, or a script that does, has to know that something may be missing in it.
fn tell_damage(o: &Options, i: &ArchiveInfo) -> Code {
    match (i.damaged, &i.flaw[..]) {
        (false, _) => return tell_of_more(i),
        (_, "") => complain!("furl: this archive is damaged, so files may be missing from this list"),
        (_, flaw) => complain!("furl: {flaw}"),
    }
    if ends_early(o.archive(), stop()) {
        complain!("furl: {END_IS_MISSING}");
    }
    1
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
    let left = AtomicU32::new(0);
    let on_conflict = |c: &ConflictInfo| {
        if !ask && !o.skip {
            // nobody can be asked, and nobody has said that files may be replaced
            left.fetch_add(1, Ordering::Relaxed);
            return Conflict::Skip;
        }
        let mut all = all.lock().unwrap();
        if let Some(all) = *all {
            return all;
        }
        let _screen = SCREEN.lock();
        o.clear_line();
        let name = path_of(c.destination);
        let ask = || show!("{name} exists. [r]eplace, [s]kip, [k]eep both, [R]eplace all, [S]kip all, [c]ancel? ");
        match answer(false, ask).unwrap_or_default().chars().next() {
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
        on_conflict: if o.replace && !o.skip { None } else { Some(&on_conflict) },
        compare: !o.skip, // whatever is there stays anyway
        ..Default::default()
    };
    let to = if o.folder.as_os_str().is_empty() { Path::new(".") } else { &o.folder };
    let r = match o.watch(|progress| a.extract(&which, to, &options, progress, stop())) {
        Ok(r) => r,
        Err(e) => {
            let is_damage = e.code == Errc::Corrupt;
            let known = [OLDER_ONES_STAY, PART_RECOVERED, NOTHING_RECOVERED].into_iter().find(|x| e.detail == *x);
            let code = fail(e);
            if let Some(what) = known {
                complain!("furl: {what}");
            } else if is_damage {
                let folder = if o.folder.as_os_str().is_empty() { "the current folder".into() } else { path_of(to) };
                complain!("furl: the files that could be recovered are in {folder}. Some may be missing or damaged");
            }
            return code;
        }
    };
    report_skipped(&r.skipped);
    let i = a.info();
    // whoever names a single file gets it as it was before the newest state, too
    let is_older = !i.flaw.is_empty() && o.version.is_none();
    if is_older && r.skipped.iter().all(|s| s.reason.detail != i.flaw) {
        complain!("furl: {}", i.flaw);
    }
    // of a folder the engine knows that something may be missing, but it never hears of a pattern
    let by_pattern =
        || o.names[1..].iter().any(|n| n.to_string_lossy().contains(['*', '?'])) || !lists_names(&*a, &o.names[1..]);
    let lacks = i.damaged && i.flaw.is_empty() && r.skipped.is_empty() && by_pattern();
    if lacks {
        complain!("furl: this archive is damaged, so files may be missing");
    }
    let left = left.into_inner();
    if left != 0 {
        complain!("furl: skipped {left} files that already exist. Use -y to replace them");
    }
    if !o.quiet {
        let there = match r.unchanged {
            0 => String::new(),
            1 => ", 1 of them already existed".into(),
            n => format!(", {n} of them already existed"),
        };
        say!("{} files, {}, {}{there}", r.files, bytes(r.bytes_in), speed(&r));
    }
    tell_of_this_pc(&r);
    let more = tell_of_more(i) != 0;
    Code::from(more || !r.skipped.is_empty() || missing || is_older || lacks || left != 0)
}

fn list(o: &Options) -> Code {
    // nobody needs a password for that, unless the names are encrypted as well
    let look = || look_into(o.archive(), &o.create.password, stop());
    let a = match o.version.is_none().then(look) {
        Some(Ok(a)) => a,
        Some(Err(e)) if e.code != Errc::PasswordRequired => return fail(e),
        _ => match o.open() {
            Ok(a) => a,
            Err(e) => return fail(e),
        },
    };
    let mut out = format!("{:16}  {:>14}  {:>14}  Name\n", "Modified", "Size", "Packed");
    for e in a.entries() {
        let folder = e.is_folder();
        let number = |n: u64| if folder { String::new() } else { n.to_string() };
        let (size, packed, end) = (number(e.size), number(e.packed), if folder { "/" } else { "" });
        out += &format!("{}  {size:>14}  {packed:>14}  {}{end}\n", date(e.modified), plain(&shown_path(&e.path)));
        if out.len() > 1 << 16 {
            show!("{out}");
            out.clear();
        }
    }
    let i = a.info();
    let (before, after) = (bytes(i.bytes_unpacked), bytes(i.bytes_packed));
    let gain = gain(i.bytes_unpacked, i.bytes_packed);
    let size =
        if i.is_disk { format!("{before} in a {after} disk image") } else { format!("{before} -> {after} ({gain})") };
    say!("{out}{} files, {} folders, {size}", i.files, i.folders);
    if i.locked {
        say!("The files are protected with a password.");
    }
    tell_damage(o, i)
}

fn test(o: &Options) -> Code {
    let a = match o.open() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let r = match o.watch(|progress| a.test_with_threads(o.create.threads, progress, stop())) {
        Ok(r) => r,
        // it need not be damage, see `ledger::Lost`
        Err(e) if e.code == Errc::Corrupt && !a.info().flaw.is_empty() && o.version.is_none() => {
            let hint = if a.info().versions.is_empty() { "" } else { " Use -v to test one of the readable versions" };
            complain!("furl: {}{hint}", a.info().flaw);
            return 1;
        }
        Err(e) => return fail(e),
    };
    if !r.skipped.is_empty() {
        let mut not_tested = 0;
        for x in &r.skipped {
            let is_open = x.reason.leaves_it_open();
            not_tested += usize::from(is_open);
            let what = if is_open { "not tested" } else { "damaged" };
            complain!("{what}: {}: {}", path_of(&x.path), plain(&x.reason.detail));
        }
        match r.skipped.len() - not_tested {
            0 => complain!(
                "furl: this archive couldn't be fully tested. {} files are fine, and Furl can't check the others",
                r.files
            ),
            _ if not_tested == 0 => {
                complain!("furl: this archive is damaged. {} files are fine, the ones listed here are not", r.files);
            }
            damaged => complain!(
                "furl: this archive is damaged. {} files are fine, {damaged} are damaged, {not_tested} couldn't be tested",
                r.files
            ),
        }
        tell_of_this_pc(&r);
        return 1;
    }
    if !o.quiet {
        let verdict = if a.info().has_checksums {
            "Everything is in order."
        } else {
            "Furl could read all the files, but this archive has no checksums, so it can't verify their contents."
        };
        say!("{verdict} {} files, {}, {}", r.files, bytes(r.bytes_in), speed(&r));
    }
    tell_of_this_pc(&r);
    tell_of_more(a.info())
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
        if !i.program.is_empty() {
            say!("Written    by Furl {}", i.program);
        }
    } else {
        say!("Format     {}", plain(&i.format_name));
    }
    if !i.versions.is_empty() {
        say!("Versions   {}, this is number {}", i.versions.len(), i.version);
    }
    say!("Contents   {} files, {} folders, {before}", i.files, i.folders);
    match i.is_disk {
        true => say!("Disk image {after}"),
        false => say!("Packed     {after} ({})", gain(i.bytes_unpacked, i.bytes_packed)),
    }
    if i.bytes_deduplicated != 0 {
        say!("Repeated   {} stored only once", bytes(i.bytes_deduplicated));
    }
    if i.bytes_opened != 0 {
        say!("Opened     {} that was already compressed inside files", bytes(i.bytes_opened));
    }
    if own {
        say!("Level      {}", ["store", "fast", "balanced", "maximum", "ultra"][i.level as usize]);
    }
    say!("Encrypted  {}", if i.encrypted { "yes" } else { "no" });
    if !i.has_checksums {
        say!("Checksums  none for file contents");
    }
    if i.damaged {
        say!("Damaged    {}", if i.flaw.is_empty() { "yes, files may be missing" } else { &i.flaw });
    }
    if i.created != 0 {
        say!("Created    {}", date(i.created));
    }
    let opens = archive::program::settings_of(a.path()).open;
    if !opens.is_empty() {
        say!("Opens      {} after extraction", plain(&opens));
    }
    if !i.comment.is_empty() {
        say!("Comment    {}", comment_of(&i.comment, 11));
    }
    if !own && i.methods.len() == 1 {
        return Code::from(i.damaged) | tell_of_more(i); // it only repeats what stands above
    }
    let wide = i.methods.iter().map(|m| m.name.chars().count()).max().unwrap_or(0);
    for m in &i.methods {
        let (name, before, after) = (plain(&m.name), bytes(m.bytes_in), bytes(m.bytes_packed));
        say!("  {name:wide$}  {before:>9} -> {after:>9} ({})", gain(m.bytes_in, m.bytes_packed));
    }
    Code::from(i.damaged) | tell_of_more(i)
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
            let end = |e: &Entry| if e.is_folder() { "/" } else { "" };
            request.remove =
                which.iter().map(|&i| &a.entries()[i as usize]).map(|e| format!("{}{}", e.path, end(e))).collect();
        }
        Err(e) => return fail(e),
    }
    match o.watch(|progress| update(o.archive(), &request, &o.changes(), progress, stop())) {
        Ok(r) => {
            report_skipped(&r.skipped);
            if !o.quiet {
                say!("{} files left, {}", r.files, bytes(r.bytes_packed));
            }
            Code::from(!r.skipped.is_empty())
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
            "-4" if OFFERS_ULTRA => o.create.level = Level::Ultra,
            "-y" => o.replace = true,
            "-s" => o.skip = true,
            "-q" => o.quiet = true,
            "-sfx" | "--sfx" => o.unpacks_itself = true,
            "--no-card" => o.no_card = true,
            "--read-all" => o.create.read_all = true,
            "--shadow-copy" => o.create.shadow_copy = true,
            "--test" => o.create.prove = true,
            "--disk" => o.whole_disk = true,
            "--experimental" => o.experimental = true,
            "--skip-check" => o.skip_check = true,
            "--size" => {
                let Some(v) = value() else { return Some(2) };
                o.size = size_of(&text(v));
                if o.size.is_none() {
                    complain!("furl: --size needs a size, for example 500GB");
                    return Some(2);
                }
            }
            "--background" => run_in_background(true), // at once: on Linux it only counts for threads that come later
            "--links-outside" => {
                let Some(v) = value() else { return Some(2) };
                o.create.links_outside = match &text(v)[..] {
                    "follow" => LinksOutside::Follow,
                    "skip" => LinksOutside::LeaveOut,
                    "ask" if o.terminal => LinksOutside::Ask(Arc::new(ask_about_links)),
                    "ask" => {
                        complain!("furl: --links-outside ask needs a terminal where you can answer");
                        return Some(2);
                    }
                    _ => {
                        complain!("furl: --links-outside needs follow, skip or ask");
                        return Some(2);
                    }
                };
                o.knows_links = true;
            }
            "-v" => {
                let Some(v) = value() else { return Some(2) };
                o.version = text(v).trim().parse().ok().filter(|n| *n != 0);
                if o.version.is_none() {
                    complain!("furl: -v needs a number");
                    return Some(2);
                }
            }
            "--keep" => {
                let Some(v) = value() else { return Some(2) };
                o.keep = Keep::parse(&text(v));
                if o.keep.is_none() {
                    complain!(
                        "furl: --keep needs a number of versions, or something like 7d4w12m for days, weeks and months"
                    );
                    return Some(2);
                }
            }
            "-p" | "-o" | "-t" | "-x" | "-c" | "--open" => {
                let Some(v) = value() else { return Some(2) };
                match &a[..] {
                    "-p" => {
                        o.create.password = text(v);
                        o.empty_password = o.create.password.is_empty();
                    }
                    "-o" => o.folder = v.into(),
                    "-t" => {
                        let Ok(n) = text(v).trim().parse() else {
                            complain!("furl: -t needs a number");
                            return Some(2);
                        };
                        o.create.threads = n;
                    }
                    "-x" => o.create.exclude.push(pattern_for(&v)),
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
        let here = |text: String, (from, to): &(&str, &str)| text.replace(from, to);
        let mut help = console::IN_HELP.iter().fold(HELP.replace("{version}", VERSION), here);
        if !OFFERS_ULTRA {
            help = help.split_inclusive('\n').filter(|line| !line.starts_with("  -4 ")).collect();
        }
        show!("{help}");
        return Some(if matches!(&o.command[..], "" | "help") { 0 } else { 2 });
    }
    let reads = ["x", "extract", "unfurl", "l", "list", "t", "test", "i", "info", "restore"];
    if o.version.is_some() && !reads.contains(&&o.command[..]) {
        // earlier versions stay as they are: whoever wants to delete from one would lose something in the latest
        complain!("furl: -v is only for x, l, t and i");
        return Some(2);
    }
    if o.whole_disk && !["m", "image"].contains(&&o.command[..]) {
        complain!("furl: --disk is only for m");
        return Some(2);
    }
    if o.create.shadow_copy && !["s", "snapshot"].contains(&&o.command[..]) {
        complain!(
            "furl: --shadow-copy is only for s. An image (m) always comes from a shadow copy if the drive has one"
        );
        return Some(2);
    }
    let packs = ["a", "add", "create", "s", "snapshot", "m", "image"];
    if o.empty_password && packs.contains(&&o.command[..]) {
        // most likely a script whose variable has nothing in it: what it makes would be open to everybody
        complain!("furl: the password after -p is empty. Leave -p out for an archive without one");
        return Some(2);
    }
    None
}

/// Does what the command line says, and ends the process.
pub fn main() -> ! {
    load_nothing_from_current_folder();
    let span = trace::span("(main)");
    let mut o = Options { terminal: console::is_terminal(), ..Default::default() };
    stop(); // is there before anybody can want it
    console::on_cancel(|| stop().stop());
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
        "restore" => restore_disk(&o),
        c => {
            complain!("furl: unknown command {}", plain(c));
            2
        }
    });
    drop(span);
    trace::write();
    exit(code)
}

#[cfg(test)]
mod tests {
    use furl_tests::{Scratch, save};

    use super::*;

    /// Whoever agrees that a drive is erased has to know everything that is on it, also what Explorer doesn't show.
    #[test]
    fn what_is_on_a_drive() {
        let drive = |volumes: &[(&str, &str)]| {
            let volumes = volumes.iter().map(|(path, label)| (path.to_string(), label.to_string())).collect();
            drive_of(&DriveInfo { model: "Make 870".into(), size: 500_107_862_016, volumes, ..Default::default() })
        };
        assert_eq!(drive(&[]), "Make 870, 500.1 GB: Windows shows nothing on it");
        assert_eq!(drive(&[("D:\\", "Photos"), ("E:\\", "")]), "Make 870, 500.1 GB: D: (Photos), E:");
        assert_eq!(
            drive(&[("", ""), ("D:\\", "Photos"), ("", "Old photos"), ("", "")]),
            "Make 870, 500.1 GB: D: (Photos), \"Old photos\" without a drive letter, 2 partitions without a name"
        );
        assert_eq!(drive(&[("", "")]), "Make 870, 500.1 GB: 1 partition without a name");
    }

    #[test]
    fn sizes_that_people_write() {
        let all = [
            ("500GB", 500_000_000_000),
            ("500 gb", 500_000_000_000),
            ("1.5TB", 1_500_000_000_000),
            ("64000000", 64_000_000),
            ("20g", 20_000_000_000),
        ];
        assert!(all.iter().all(|(text, size)| size_of(text) == Some(size / 4096 * 4096)));
        assert!(["", "GB", "much", "-5GB", "1EB", "5 apples", "0", "1e400"].iter().all(|text| size_of(text).is_none()));
    }

    /// A drive that others could write to while it was read may be damaged in the newest version. So the earlier ones stay, and scripts that want to hear of nothing else learn of it as well.
    #[test]
    fn a_drive_that_was_in_use() {
        let s = Scratch::new("cli-in-use");
        let (archive, folder) = (s.join("a.furl"), s.join("in"));
        let o = Options { quiet: true, keep: Keep::parse("1"), ..Default::default() };
        let another = |text: &str| {
            save(folder.join("file"), text);
            snapshot(&archive, &[folder.clone().into()], &o.create, None, stop()).unwrap()
        };
        another("one");
        let r = another("two");
        let versions = || o.open_at(&archive).unwrap().info().versions.len();
        let image = |in_use: Vec<String>| ImageInfo { in_use, ..Default::default() };
        let in_use = [image(vec![]), image(vec!["D:\\".into()])];
        let stale = Stats { stale: Some("D:\\".into()), ..r.clone() };
        assert_eq!((after_snapshot(&o, &archive, &stale, &in_use), versions()), (1, 2));
        // also if nobody wants to forget anything
        let keeps_all = Options { quiet: true, ..Default::default() };
        assert_eq!((after_snapshot(&keeps_all, &archive, &stale, &in_use), versions()), (1, 2));
        assert_eq!((after_snapshot(&o, &archive, &r, &in_use[..1]), versions()), (0, 1));
    }
}
