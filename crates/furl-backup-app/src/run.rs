//! One backup from beginning to end: a new version, and after it the old ones go that nobody wants to keep.
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Instant;

use furl_engine::archive::keep::Keep;
use furl_engine::{
    CreateOptions, Errc, Error, ImageInfo, Input, Level, LinkOutside, LinksOutside, NO_VERSION_YET, Phase, Position,
    Progress, ProgressFn, Reasons, Result, Since, Skipped, Stats, StopToken, Times, Version, disk_of, forget,
    image_since, open, snapshot,
};

use crate::changes::{self, Header};
use crate::network::{Way, mount_to_add};
use crate::profile::{Profile, Target, What};
use furl_backup::MANUAL;

/// What became of a backup that has a new version. That one is complete, whatever else is in here.
#[derive(Default, Debug)]
pub struct Done {
    /// Its number.
    pub version: u32,
    /// The size of the archive with all versions.
    pub size: u64,
    /// How many versions are in there now.
    pub versions: Option<u32>,
    /// What could not be read. The new version has it as it was before, if it was in there.
    pub skipped: Vec<Skipped>,
    /// Drives that Windows makes no shadow copies of. Their files were read one after the other, while others could change them.
    pub without_copy: Vec<PathBuf>,
    /// Links that lead out of the folders. Nobody follows them.
    pub links: Vec<LinkOutside>,
    /// How many old versions went ...
    pub forgotten: usize,
    /// ... or why none did although it was time.
    pub kept_all: Option<KeptAll>,
    /// What is wrong with the archive itself, in words for people, if this has come across that.
    pub damage: Option<String>,
    /// Of whole drives: how much is on them.
    pub on_drives: u64,
    /// So much of that was taken from the last version without reading it.
    pub unread: u64,
    /// So much had changed although nothing said so.
    pub missed: u64,
    /// Where that was, for the log: see `Known::missed_at`.
    pub missed_at: Vec<String>,
    /// So much was read and compared with what would have been taken over.
    pub checked: u64,
    /// Why the rest was read, or would have been: some of `REASONS`, in bytes.
    pub reasons: Vec<(String, u64)>,
    /// So much the next backup reads again because the change journal is too short, see `Known::unproven`.
    pub unproven: u64,
    /// How long the steps took, in milliseconds: some of `STEPS`.
    pub steps: Vec<(String, u64)>,
    /// Why everything was read, for the log.
    pub read_all: Option<String>,
}
/// How much of whole drives has to be read, as the service has decided it.
#[derive(Clone, PartialEq, Debug)]
pub struct Changes {
    /// See `changes::file_of`.
    pub file: PathBuf,
    /// Why everything is read, in the words of `changes::Why`. None: only what has changed.
    pub read_all: Option<String>,
    /// Everything is read and compared with what would have been read.
    pub is_check: bool,
    /// That is done because of Fast Startup. If nothing was missed, it isn't necessary any more.
    pub is_fast_startup: bool,
    /// For the next time. None if nobody can vouch for anything then.
    pub next: Option<Header>,
    /// See `Starts::earlier`.
    pub earlier: Vec<Position>,
}
#[derive(Debug)]
pub enum KeptAll {
    /// This could not be read, or may be damaged in the new version. So an earlier one may be the last good one.
    Unread(PathBuf),
    /// The newest state of the archive could not be read before this backup, and the new version builds on the one before that.
    Flaw(String),
    Failed(Error),
}

/// Where the backups of a PC lie in the folder that somebody has chosen. Two PCs can have backups of the same name there.
pub fn archive_in(folder: &Path, profile: &Profile) -> PathBuf {
    archive_of(folder, &profile.pc, &profile.file)
}
pub fn archive_of(folder: &Path, pc: &str, file: &str) -> PathBuf {
    folder.join(pc).join(format!("{file}.furl"))
}
/// What every version of ours says first, and behind it whose it is.
pub const MARK: &str = "Furl Backup ";
/// Whose a version is. Every version says it, so nobody adds to the archive of another backup.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mark {
    /// As in `Profile::owner`. It stays when somebody continues the backup on another PC.
    pub owner: u128,
    /// As in `Profile::job`. That is a new one then, and so the old PC notices.
    pub job: u64,
    /// Somebody has started it by hand, see `furl_backup::MANUAL`.
    pub is_manual: bool,
}
impl Mark {
    fn of(profile: &Profile, is_manual: bool) -> Self {
        Self { owner: profile.owner, job: profile.job, is_manual }
    }
    pub fn text(&self) -> String {
        let job = if self.job == 0 { String::new() } else { format!(" {:016x}", self.job) };
        format!("{MARK}{:032x}{job}{}", self.owner, if self.is_manual { MANUAL } else { "" })
    }
    /// None if it isn't from Furl Backup.
    pub fn read(comment: &str) -> Option<Self> {
        let (comment, is_manual) = comment.strip_suffix(MANUAL).map_or((comment, false), |x| (x, true));
        let (owner, job) = comment.strip_prefix(MARK)?.split_at_checked(32)?;
        let owner = u128::from_str_radix(owner, 16).ok()?;
        let job = if job.is_empty() { 0 } else { u64::from_str_radix(job.strip_prefix(' ')?, 16).ok()? };
        Some(Self { owner, job, is_manual })
    }
}
fn is_ours(v: &Version, profile: &Profile) -> bool {
    Mark::read(&v.comment).is_some_and(|x| x.owner == profile.owner)
}
/// Nobody makes a new archive in place of one that has gone: that would look as if all was well, without any of the old versions. And if a drive is missing, its folder may still be there and
/// belong to another one.
///
/// Returns the folder if that is on this PC and locked, see `locked::lock_up`. Nobody can put another one in its place as long as this is there.
fn prepare(
    archive: &Path, profile: &Profile, had_one: bool, is_elsewhere: bool, readers: Option<&[String]>, stop: &StopToken,
) -> Result<Option<fs::File>> {
    let failed = |e: std::io::Error, path: &Path| {
        let code = if e.kind() == ErrorKind::NotFound { Errc::NotFound } else { Errc::Io };
        Error { code, os_code: e.raw_os_error().unwrap_or(0) as u32, path: path.into(), ..Default::default() }
    };
    let mut held = None;
    if !is_elsewhere {
        let is_new = match fs::metadata(archive) {
            Ok(_) => false,
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(failed(e, archive)),
            Err(_) if had_one => {
                let detail = "The backup isn't there any more. If it's on another drive, connect that drive.";
                return Err(Error::new(Errc::NotFound, detail, archive));
            }
            Err(_) => true,
        };
        let folder = archive.parent().unwrap_or(archive);
        #[cfg(windows)]
        if let Some(readers) = readers {
            let readers: Vec<&str> = readers.iter().map(String::as_str).collect();
            if is_new {
                is_free(folder)?;
            }
            // also if the archive is there: somebody may have moved all of it to another drive
            held = crate::locked::lock_up(folder, &readers, &[], is_new).map_err(|e| Error {
                detail: if e.raw_os_error().is_none() { e.to_string() } else { String::new() },
                ..failed(e, folder)
            })?;
        }
        let _ = (readers, &mut held);
        fs::create_dir_all(folder).map_err(|e| failed(e, folder))?;
        // somebody may have put one there in the last moment
        if is_new && !archive.exists() {
            return Ok(held);
        }
        #[cfg(windows)]
        if held.is_some() {
            belongs_to(archive, readers.unwrap_or_default())?;
        }
    }
    // Also if there has been no good one so far: the PC may have gone off just after the first one. And somebody may have added a version by hand.
    let there = match open(archive, "", stop) {
        // The first one broke off, so the server has an archive without any version. This one goes on with it.
        Err(e) if is_elsewhere && !had_one && e.detail == NO_VERSION_YET => return Ok(held),
        there => there?,
    };
    let mut marks = there.info().versions.iter().rev().filter_map(|v| Mark::read(&v.comment));
    let newest = marks.find(|x| x.owner == profile.owner);
    drop(there);
    match newest {
        // The server lets nobody else into this folder, not even the PC that had it before. And its owner may have deleted all versions that this PC has made.
        Some(x) if x.job == profile.job || profile.takes_over || is_elsewhere => return Ok(held),
        // two PCs that add to the same archive would mix up their files, and each would delete versions of the other one
        Some(_) => {
            let detail = "This backup is continued on another PC now, so nothing was added. To back up this PC as well, make a new backup.";
            return Err(Error::new(Errc::InvalidArgument, detail, archive));
        }
        None => {}
    }
    let detail = "This archive belongs to another backup, so nothing was changed. To continue that one, remove this backup from your list, click \"New backup\" and choose that one there. To keep both, edit this backup and choose another folder.";
    Err(Error::new(Errc::InvalidArgument, detail, archive))
}
/// An error if a new backup would lock a folder in which people have other files: one that is called like this PC.
#[cfg(windows)]
fn is_free(folder: &Path) -> Result<()> {
    if !crate::locked::would_lock_others(folder) {
        return Ok(());
    }
    let detail = format!(
        "The folder \"{}\" has other files in it, and you couldn't change those any more if backups went in there. Choose another folder for the backup.",
        folder.display()
    );
    Err(Error::new(Errc::InvalidArgument, detail, folder))
}
/// An error if neither the system, an administrator nor one of these accounts has put the archive there. Before its folder was locked everybody could, and whoever has done that can read all that comes into it: everybody's files.
#[cfg(windows)]
fn belongs_to(archive: &Path, accounts: &[String]) -> Result<()> {
    let accounts: Vec<&str> = accounts.iter().map(String::as_str).collect();
    match crate::locked::is_ours(archive, &accounts) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::new(Errc::InvalidArgument, crate::locked::PUT_THERE, archive)),
        Err(e) => {
            let os_code = e.raw_os_error().unwrap_or(0) as u32;
            Err(Error { code: Errc::Io, os_code, path: archive.into(), ..Default::default() })
        }
    }
}

/// `way`: to the server, if that has the archive. Then `archive` only is a name for it here. `had_one`: there has been a good backup before. `shadow_copy`: the service always wants them; tests never, as they are about real drives. `readers`: accounts that may read a new archive, besides the system and administrators, who alone may change it. None in tests: whoever runs them could not clean up.
pub fn back_up(
    profile: &Profile, archive: &Path, way: Option<&Way>, had_one: bool, shadow_copy: bool, is_manual: bool,
    readers: Option<&[String]>, changes: Option<&Changes>, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Done> {
    let there = match (&profile.target, way) {
        (Target::Folder(_), None) => None,
        (Target::Server { .. }, Some(way)) => {
            Some(mount_to_add(way, &profile.file, profile.most_mb, had_one, archive)?)
        }
        (Target::Server { name, .. }, None) => {
            let why = format!("This PC isn't connected to the backup server {name}. Connect to it again.");
            return Err(Error::new(Errc::NotFound, why, ""));
        }
        (Target::Folder(_), Some(_)) => return Err(Errc::InvalidArgument.into()),
    };
    // one that the server has just made has nothing in it that could belong to anybody
    let _held = match there {
        Some((_, true)) => None,
        _ => prepare(archive, profile, had_one, there.is_some(), readers, stop)?,
    };
    let options = CreateOptions {
        threads: profile.threads,
        // at the next one it takes ten times as long to get a single file out of an image
        level: Level::Balanced,
        comment: Mark::of(profile, is_manual).text(),
        exclude: profile.exclude.clone(),
        shadow_copy,
        // The service can read everything. Whoever can write to one of the folders could otherwise get a copy of files that he must not see.
        links_outside: LinksOutside::LeaveOut,
        ..Default::default()
    };
    let (mut known, mut unproven) = (None, 0);
    let (stats, images) = match &profile.what {
        What::Files(all) => {
            let inputs: Vec<Input> = all.iter().cloned().map(Into::into).collect();
            (snapshot(archive, &inputs, &options, progress, stop)?, Vec::new())
        }
        What::Drives(all) => {
            let mut disks = all.iter().map(|x| disk_with(x)).collect::<Result<Vec<_>>>()?;
            // Two drives can be on the same one. It would be in the archive once all the same, but Windows would have to copy it twice.
            disks.sort_unstable();
            disks.dedup();
            let bytes = changes.and_then(|x| changes::load(&x.file)).map(|x| x.1).filter(|x| !x.is_empty());
            let since = match (&bytes, changes) {
                (Some(bytes), Some(x)) if x.is_check => Since::Check(bytes),
                (Some(bytes), Some(x)) if x.read_all.is_none() => Since::Before(bytes),
                _ => Since::Nothing,
            };
            let options = CreateOptions { exclude: Vec::new(), shadow_copy: false, ..options };
            let earlier = changes.map_or(&[][..], |x| &x.earlier);
            let (stats, images, now) = image_since(archive, &disks, since, earlier, &options, progress, stop)?;
            // the new version is there, so what was known before is about another one
            if let Some(x) = changes {
                let header = x.next.clone().unwrap_or_default();
                let was_checked = now.missed == 0 && now.checked != 0;
                let header = Header {
                    is_distrusted: header.is_distrusted || changes::IS_TRUSTED && now.missed != 0,
                    trusts_fast_startup: header.trusts_fast_startup || was_checked && x.is_fast_startup,
                    is_checked: header.is_checked || was_checked,
                    ..header
                };
                let has_to_stay = header.is_distrusted || x.next.is_some();
                let bytes = if header.is_distrusted || !has_to_stay { &[] } else { &now.bytes[..] };
                changes::save(&x.file, &header, bytes);
            }
            let is_gone = bytes.is_none() && changes.is_some_and(|x| x.read_all.is_none());
            let why = if is_gone {
                Some("as what was known about the last backup is gone".into())
            } else {
                changes.and_then(|x| x.read_all.clone())
            };
            unproven = now.unproven;
            known = Some((now.unread, now.missed, now.missed_at, now.checked, now.reasons, why));
            (stats, images)
        }
    };
    let on_drives = stats.bytes_in;
    let mut done = tell(stats, &images, archive);
    if let Some((unread, missed, missed_at, checked, reasons, why)) = known {
        (done.missed_at, done.reasons) = (missed_at, reasons_of(&reasons));
        (done.on_drives, done.unread, done.missed, done.checked) = (on_drives, unread, missed, checked);
        done.unproven = unproven;
        // the engine has reasons of its own, such as a drive that was formatted
        let nothing = || {
            match reasons.unsure > on_drives / 2 {
            true => "as nobody could say at the last backup which files were open. Mostly the change journal doesn't go back to the last start of Windows".to_string(),
            false => "as the engine couldn't tell for certain what has changed".to_string(),
        }
        };
        done.read_all = (unread == 0).then(|| why.unwrap_or_else(nothing));
    }
    let begin = Instant::now();
    // on a server that is up to the server
    if let Some(keep) = profile.keep.filter(|_| there.is_none()) {
        // the new version is there, and nobody should believe that all of it begins anew
        let tell = |p: &Progress| progress.iter().for_each(|f| f(&Progress { phase: Phase::Finishing, ..p.clone() }));
        match clean_up(archive, profile, &keep, &done, Some(&tell), stop) {
            Ok(n) => done.forgotten = n,
            Err(why) => {
                if let KeptAll::Flaw(flaw) = &why {
                    done.damage.get_or_insert_with(|| flaw.clone());
                }
                done.kept_all = Some(why);
            }
        }
        done.size = fs::metadata(archive).map_or(done.size, |x| x.len());
    }
    let since = |begin: Instant| begin.elapsed().as_millis() as u64;
    done.steps.push(("forget".into(), since(begin)));
    let begin = Instant::now();
    done.versions = open(archive, "", stop).ok().map(|x| x.info().versions.len() as u32);
    done.steps.push(("open".into(), since(begin)));
    Ok(done)
}
/// A file with the contents of a disk stands for one.
fn disk_with(drive: &Path) -> Result<PathBuf> {
    if drive.is_file() { Ok(drive.into()) } else { disk_of(drive) }
}
/// What `Done::steps` can have, and what the log says for it.
pub const STEPS: [(&str, &str); 10] = [
    ("shadowCopy", "shadow copy"),
    ("look", "looking for changes"),
    ("read", "reading"),
    ("compare", "comparing"),
    ("unpack", "unpacking older contents"),
    ("check", "checking older contents"),
    ("write", "writing"),
    ("finish", "finishing"),
    ("forget", "deleting old versions"),
    ("open", "opening the archive again"),
];
/// What `Done::reasons` can have, and what the log says for it.
pub const REASONS: [(&str, &str); 5] = [
    ("new", "new"),
    ("changed", "changed"),
    ("unsure", "open or just written at the last backup"),
    ("always", "always read"),
    ("stored", "in too many pieces in the archive"),
];
fn reasons_of(x: &Reasons) -> Vec<(String, u64)> {
    let all = REASONS.iter().zip([x.new, x.changed, x.unsure, x.always, x.stored]);
    all.filter(|x| x.1 != 0).map(|((name, _), n)| (name.to_string(), n)).collect()
}
fn steps_of(x: &Times) -> Vec<(String, u64)> {
    let all = [x.shadow_copy, x.look, x.read, x.compare, x.unpack, x.check, x.write, x.finish];
    STEPS.iter().zip(all).map(|((name, _), s)| (name.to_string(), (s * 1000.0) as u64)).collect()
}
fn tell(stats: Stats, images: &[ImageInfo], archive: &Path) -> Done {
    let in_use = images.iter().flat_map(|x| &x.in_use).map(PathBuf::from);
    // if the archive itself is among these, that isn't a file that couldn't be read, but damage in the backup
    let (own, skipped): (Vec<_>, Vec<_>) = stats.skipped.into_iter().partition(|x| x.path == archive);
    let damage = own.first().map(|x| x.reason.to_string());
    Done {
        version: stats.version.map_or(0, |v| v.number),
        size: stats.bytes_packed,
        versions: None,
        skipped,
        without_copy: stats.without_copy.into_iter().chain(in_use).collect(),
        links: stats.links_outside,
        forgotten: 0,
        kept_all: stats.stale.map(|path| match &damage {
            Some(why) if path == archive => KeptAll::Flaw(why.clone()),
            _ => KeptAll::Unread(path),
        }),
        damage,
        steps: steps_of(&stats.times),
        ..Done::default()
    }
}
/// How many versions went. The backup itself is good, whatever happens here.
fn clean_up(
    archive: &Path, profile: &Profile, keep: &Keep, done: &Done, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> core::result::Result<usize, KeptAll> {
    match &done.kept_all {
        Some(KeptAll::Unread(path)) => return Err(KeptAll::Unread(path.clone())),
        Some(KeptAll::Flaw(why)) => return Err(KeptAll::Flaw(why.clone())),
        _ => {}
    }
    let gone = {
        let there = open(archive, "", stop).map_err(KeptAll::Failed)?;
        let info = there.info();
        if !info.flaw.is_empty() {
            return Err(KeptAll::Flaw(info.flaw.clone()));
        }
        // whatever else is in there is none of our business
        let ours: Vec<Version> = info.versions.iter().filter(|v| is_ours(v, profile)).cloned().collect();
        furl_backup::too_old(keep, &ours, profile.keep_manual, furl_engine::archive::io::now())
    }; // it has to be closed for what follows
    if !gone.is_empty() {
        forget(archive, &gone, &CreateOptions { threads: profile.threads, ..Default::default() }, progress, stop)
            .map_err(KeptAll::Failed)?;
    }
    Ok(gone.len())
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;

    use super::*;
    use crate::profile::Target;

    /// A folder that goes with this.
    struct Room(PathBuf);
    impl Room {
        fn new(name: &str) -> Self {
            let room = std::env::temp_dir().join(format!("furl-backup-{name}-{}", std::process::id()));
            fs::create_dir_all(room.join("Work").join("deep")).unwrap();
            Self(room)
        }
        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.join("Work").join(name), text).unwrap();
        }
        fn profile(&self, keep: u32) -> Profile {
            let what = What::Files(vec![self.0.join("Work")]);
            let keep = Some(Keep { last: keep, ..Default::default() });
            let pc = "PC".into();
            Profile { keep, pc, ..Profile::new(1, 77, "Work", what, Target::Folder(self.0.join("to"))) }
        }
        fn archive(&self) -> PathBuf {
            archive_in(&self.0.join("to"), &self.profile(1))
        }
        fn run(&self, profile: &Profile, had_one: bool) -> Result<Done> {
            back_up(profile, &self.archive(), None, had_one, false, false, None, None, None, &StopToken::new())
        }
        fn versions(&self) -> Vec<u32> {
            let there = open(&self.archive(), "", &StopToken::new()).unwrap();
            there.info().versions.iter().map(|v| v.number).collect()
        }
        /// What comes out of the newest version.
        fn read(&self, name: &str) -> Option<String> {
            let there = open(&self.archive(), "", &StopToken::new()).unwrap();
            let i = there.entries().iter().position(|x| x.path == name)?;
            Some(String::from_utf8(there.read(i as u32, 1000).unwrap()).unwrap())
        }
    }
    impl Drop for Room {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn versions_come_and_go() {
        let room = Room::new("versions");
        let profile = Profile { exclude: vec!["*.tmp".into()], ..room.profile(2) };
        room.write("a.tmp", "nobody wants this");
        for n in 1..=4 {
            room.write("a.txt", &format!("text {n}"));
            room.write("deep/b.txt", "always the same");
            let done = room.run(&profile, n > 1).unwrap();
            assert_eq!((done.version, done.forgotten), (n, usize::from(n > 2)), "{done:?}");
            assert!(done.skipped.is_empty() && done.kept_all.is_none());
            assert_eq!(done.size, fs::metadata(room.archive()).unwrap().len());
            assert_eq!(room.read("Work/a.txt"), Some(format!("text {n}")));
        }
        assert_eq!(room.versions(), [3, 4]);
        assert_eq!((room.read("Work/deep/b.txt").as_deref(), room.read("Work/a.tmp")), (Some("always the same"), None));
        // all of them stay
        let done = room.run(&Profile { keep: None, ..profile }, true).unwrap();
        assert_eq!((done.forgotten, room.versions()), (0, vec![3, 4, 5]));
    }
    /// An empty archive in place of the old one would look as if all was well.
    #[test]
    fn a_backup_that_has_gone() {
        let room = Room::new("gone");
        room.write("a.txt", "text");
        room.run(&room.profile(2), false).unwrap();
        fs::remove_dir_all(room.0.join("to")).unwrap();
        let e = room.run(&room.profile(2), true).unwrap_err();
        assert!(e.code == Errc::NotFound && e.detail.contains("isn't there any more"), "{e}");
        assert!(!room.0.join("to").exists(), "nothing is made there");
    }
    /// Whatever two backups are called: none adds to the archive of the other one, or deletes a version of it.
    #[test]
    fn an_archive_of_another_backup() {
        let room = Room::new("another");
        room.write("a.txt", "ours");
        let ours = Profile { keep: None, ..room.profile(1) };
        room.run(&ours, false).unwrap();
        let before = fs::read(room.archive()).unwrap();
        fs::create_dir(room.0.join("Else")).unwrap();
        fs::write(room.0.join("Else/b.txt"), "theirs").unwrap();
        let theirs = Profile { owner: 78, what: What::Files(vec![room.0.join("Else")]), ..room.profile(1) };
        for had_one in [false, true] {
            let e = room.run(&theirs, had_one).unwrap_err();
            assert!(e.code == Errc::InvalidArgument && e.detail.contains("belongs to another backup"), "{e}");
        }
        assert!(fs::read(room.archive()).unwrap() == before, "nothing has changed");
        // the PC went off right after the first one, so nobody knows that it went well
        assert_eq!(room.run(&ours, false).unwrap().version, 2);
        // with another name it is still the same backup
        let renamed = Profile { name: "Something else".into(), ..ours.clone() };
        assert_eq!(archive_in(&room.0.join("to"), &renamed), room.archive());
        // versions that somebody has added by hand stay, whatever the rule says
        let by_hand = CreateOptions { comment: "by hand".into(), ..Default::default() };
        snapshot(&room.archive(), &[room.0.join("Work").into()], &by_hand, None, &StopToken::new()).unwrap();
        let done = room.run(&Profile { keep: room.profile(1).keep, ..ours }, true).unwrap();
        assert_eq!((done.version, done.forgotten, room.versions()), (4, 2, vec![3, 4]));
    }
    /// "D:\\Laptop" may be where somebody keeps his files, and not only what the backups of this PC lie in.
    #[test]
    fn a_folder_called_like_this_pc() {
        let room = Room::new("called");
        let folder = room.0.join("to").join("PC");
        is_free(&folder).unwrap();
        room.run(&room.profile(1), false).unwrap();
        is_free(&folder).unwrap();
        fs::write(folder.join("letter.txt"), "x").unwrap();
        let e = is_free(&folder).unwrap_err().to_string();
        assert!(e.contains("has other files in it") && e.contains("Choose another folder"), "{e}");
    }
    /// Somebody has put an archive there that says it's ours, before the folder was locked.
    #[test]
    fn an_archive_that_somebody_has_put_there() {
        // what belongs to the installer of Windows belongs to no administrator
        let of_windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\ntdll.dll");
        let e = belongs_to(&of_windows, &["S-1-5-21-1-2-3-1001".into()]).unwrap_err();
        assert!(e.code == Errc::InvalidArgument && e.to_string().contains("put a copy of your own"), "{e}");
        let its = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        belongs_to(&of_windows, &[its.into()]).unwrap();
        assert_eq!(belongs_to(Path::new(r"C:\no such file"), &[]).unwrap_err().code, Errc::Io);
    }
    /// As long as a file cannot be read no version goes, as an old one may be the last that has it.
    #[test]
    fn a_file_that_is_in_use() {
        let room = Room::new("in-use");
        room.write("a.txt", "old");
        for had_one in [false, true] {
            room.run(&room.profile(5), had_one).unwrap();
        }
        room.write("a.txt", "newer");
        let held = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(room.0.join("Work/a.txt")).unwrap();
        let done = room.run(&room.profile(1), true).unwrap();
        assert!(matches!(&done.kept_all, Some(KeptAll::Unread(path)) if path.ends_with("a.txt")), "{done:?}");
        assert_eq!((done.skipped.len(), done.forgotten, room.versions()), (1, 0, vec![1, 2, 3]));
        assert_eq!(room.read("Work/a.txt").as_deref(), Some("old"));
        drop(held);
        let done = room.run(&room.profile(1), true).unwrap();
        assert!(done.kept_all.is_none() && done.forgotten == 3, "{done:?}");
        assert_eq!((room.read("Work/a.txt").as_deref(), room.versions()), (Some("newer"), vec![4]));
    }
    /// A place in the archive can't be read any more. That is no file that was skipped, and no version goes.
    #[test]
    fn damage_in_the_archive() {
        let room = Room::new("damage");
        let mut x = 7u64;
        let noise: Vec<u8> = (0..400_000)
            .map(|_| {
                x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
                (x >> 40) as u8
            })
            .collect();
        fs::write(room.0.join("Work/a.bin"), &noise).unwrap();
        for had_one in [false, true] {
            assert!(room.run(&room.profile(5), had_one).unwrap().damage.is_none());
        }
        let mut bytes = fs::read(room.archive()).unwrap();
        let at = bytes.windows(64).position(|x| *x == noise[200_000..200_064]).expect("noise lies there as it is");
        bytes[at] ^= 1;
        fs::write(room.archive(), &bytes).unwrap();
        // the same contents once more, so the archive has to be read for it
        fs::write(room.0.join("Work/b.bin"), &noise).unwrap();
        let done = room.run(&room.profile(1), true).unwrap();
        assert!(done.damage.as_ref().is_some_and(|x| x.contains("is damaged")), "{done:?}");
        assert!(done.skipped.is_empty() && matches!(done.kept_all, Some(KeptAll::Flaw(_))), "{done:?}");
        assert_eq!((done.forgotten, room.versions()), (0, vec![1, 2, 3]));
    }
    /// The service can read what others must not see, so it never goes where a link leads.
    #[test]
    fn links_that_lead_out() {
        let room = Room::new("links");
        room.write("a.txt", "text");
        fs::create_dir(room.0.join("private")).unwrap();
        fs::write(room.0.join("private/secret.txt"), "secret").unwrap();
        // a junction, for which nobody needs any rights
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/j"])
            .args([room.0.join("Work").join("way"), room.0.join("private")])
            .stdout(std::process::Stdio::null())
            .creation_flags(0x0800_0000) // no window
            .status();
        assert!(made.unwrap().success());
        let done = room.run(&room.profile(1), false).unwrap();
        fs::remove_dir(room.0.join("Work/way")).unwrap(); // only the link
        assert_eq!((done.links.len(), room.read("Work/way/secret.txt")), (1, None));
        assert!(done.links[0].path.ends_with("way") && done.links[0].to.ends_with("private"));
        assert_eq!(room.read("Work/a.txt").as_deref(), Some("text"));
        assert!(room.0.join("private/secret.txt").exists());
    }
    /// A file with the contents of a disk instead of a real one.
    #[test]
    fn an_image() {
        let room = Room::new("image");
        let disk = room.0.join("disk.img");
        fs::write(&disk, [vec![7; 1 << 20], vec![0; 3 << 20]].concat()).unwrap();
        // the same disk twice, as with two drives on one
        let profile = Profile { what: What::Drives(vec![disk.clone(), disk.clone()]), ..room.profile(1) };
        assert_eq!(room.run(&profile, false).unwrap().version, 1);
        let there = open(&room.archive(), "", &StopToken::new()).unwrap();
        assert_eq!(there.entries().iter().map(|x| &x.path[..]).collect::<Vec<_>>(), ["disk.vhdx"]);
    }
    #[test]
    fn stopped_and_out_of_reach() {
        let room = Room::new("stopped");
        room.write("a.txt", "text");
        let stop = StopToken::new();
        stop.stop();
        let e =
            back_up(&room.profile(1), &room.archive(), None, false, false, false, None, None, None, &stop).unwrap_err();
        assert_eq!(e.code, Errc::Cancelled);
        assert!(!room.archive().exists());
        // a file is where the folder should be
        fs::remove_dir_all(room.0.join("to")).unwrap();
        fs::write(room.0.join("to"), "").unwrap();
        assert!(room.run(&room.profile(1), false).is_err());
    }
    /// A file stands for a disk. What becomes of the file that says what is known about it, and what people can read afterwards.
    #[test]
    fn what_is_known_of_a_drive() {
        let room = Room::new("known");
        let disk = room.0.join("disk.img");
        fs::write(&disk, (0..3 << 20).map(|i: u32| (i / 5000) as u8).collect::<Vec<u8>>()).unwrap();
        let profile = Profile { what: What::Drives(vec![disk]), keep: None, ..room.profile(1) };
        let file = room.0.join("changes-1.bin");
        let changes = |is_distrusted| {
            let next = Header { epoch: "a".into(), is_distrusted, ..Header::default() };
            Changes {
                file: file.clone(),
                read_all: Some("as a test".into()),
                is_check: false,
                is_fast_startup: false,
                next: Some(next),
                earlier: Vec::new(),
            }
        };
        let back_up = |changes: &Changes, had_one| {
            let stop = StopToken::new();
            back_up(&profile, &room.archive(), None, had_one, false, false, None, Some(changes), None, &stop).unwrap()
        };
        let done = back_up(&changes(false), false);
        assert!(done.on_drives >= 3 << 20 && done.unread == 0 && done.missed == 0);
        assert_eq!(done.read_all.as_deref(), Some("as a test"));
        // nothing is there, or what the engine has said about this version, and never anything older
        assert!(changes::load(&file).is_none_or(|x| x.0.epoch == "a" && !x.1.is_empty()));
        back_up(&changes(true), true);
        let (header, bytes) = changes::load(&file).unwrap();
        assert!(header.is_distrusted && bytes.is_empty(), "it stays like that");
    }
}
