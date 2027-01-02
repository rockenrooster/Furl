//! Backups that are at a place already and belong to no job on this PC: those of a PC that has lost its settings, or of one that somebody doesn't have any more. Somebody can continue one of them.
//!
//! Only the service looks, as the folders are locked, and it only looks where `run::archive_in` would put something. What an archive says about itself can be a lie, so a window never says whose it is: it names a folder and a file, and the service reads the rest itself.
use std::fs;
use std::path::Path;

use furl_engine::{Archive, Errc, NO_VERSION_YET, StopToken, open};

use crate::model::Existing;
use crate::profile::is_name;
use crate::run::{Mark, archive_of};

/// So many folders and files at most. Nobody has as many backups.
const MOST: usize = 500;

/// All of them, the one with the newest version first. `own`: as in `Profile::owner`, of the jobs on this PC.
pub fn look_in(folder: &Path, own: &[u128], stop: &StopToken) -> Vec<Existing> {
    let mut all = Vec::new();
    // not where a link leads
    let names = |folder: &Path, is_folder: bool| -> Vec<String> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let wanted = entries.filter(|x| x.file_type().is_ok_and(|x| if is_folder { x.is_dir() } else { x.is_file() }));
        wanted.filter_map(|x| x.file_name().into_string().ok()).take(MOST).collect()
    };
    for pc in names(folder, true).into_iter().filter(|x| is_name(x)) {
        for file in names(&folder.join(&pc), false) {
            let Some(file) = file.strip_suffix(".furl").filter(|x| is_name(x)) else { continue };
            if stop.stopped() || all.len() >= MOST {
                return all;
            }
            if let Some((there, mark)) = look_at(folder, &pc, file, stop)
                && mark.is_none_or(|x| !own.contains(&x.owner))
            {
                all.push(there);
            }
        }
    }
    all.sort_by_key(|x| std::cmp::Reverse(x.last));
    all
}
/// One of them, and whose it is, if it says so. None if there is no backup of Furl Backup.
pub fn look_at(folder: &Path, pc: &str, file: &str, stop: &StopToken) -> Option<(Existing, Option<Mark>)> {
    let nothing = Existing { pc: pc.into(), file: file.into(), ..Existing::default() };
    let (mut there, mark) = look_into(&archive_of(folder, pc, file), nothing, stop)?;
    #[cfg(windows)]
    if there.refused.is_empty() && crate::locked::would_lock_others(&folder.join(pc)) {
        there.refused = format!(
            "The folder \"{pc}\" has other files in it, and you couldn't change those any more if the backup went on in there. Make a new folder next to it and move \"{file}.furl\" into that one. Then open this page again to continue the backup."
        );
    }
    Some((there, mark))
}
/// The same for one that lies anywhere.
pub fn look_into(archive: &Path, nothing: Existing, stop: &StopToken) -> Option<(Existing, Option<Mark>)> {
    let refused = |why: String| Some((Existing { refused: why, ..nothing.clone() }, None));
    let there = match open(archive, "", stop) {
        Ok(there) => there,
        Err(e) if matches!(e.code, Errc::NotAnArchive | Errc::NotFound | Errc::Cancelled) => return None,
        // the first backup broke off, so there is nothing to go on with
        Err(e) if e.detail == NO_VERSION_YET => return None,
        Err(e) if matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword) => {
            return refused("This archive has a password, and Furl Backup can't add to those.".into());
        }
        Err(e) if e.code == Errc::UnsupportedVersion => {
            return refused("A newer version of Furl Backup has made this backup. Update Furl Backup first.".into());
        }
        Err(e) => return refused(e.to_string()),
    };
    describe(&*there, nothing)
}
fn describe(there: &dyn Archive, mut x: Existing) -> Option<(Existing, Option<Mark>)> {
    let info = there.info();
    let mark = info.versions.iter().rev().find_map(|v| Mark::read(&v.comment))?;
    x.versions = info.versions.len() as u32;
    x.last = info.versions.last().map(|v| v.created);
    if !info.flaw.is_empty() {
        x.refused = format!("Part of this backup is damaged, so it can't be continued. {}", info.flaw);
    }
    // what lies at the top: disks, or the files and folders that somebody has chosen
    let mut top: Vec<&str> = there.entries().iter().map(|e| e.path.split('/').next().unwrap_or_default()).collect();
    top.dedup();
    top.sort_unstable();
    top.dedup();
    let disk = |x: &&str| x.len() > 5 && x.to_lowercase().ends_with(".vhdx");
    if !top.is_empty() && top.iter().all(disk) {
        x.drives = top.iter().flat_map(|x| letters_in(&x[..x.len() - 5])).collect();
        x.drives.dedup();
    } else {
        x.has_files = true;
        x.names = top.into_iter().take(20).map(Into::into).collect();
    }
    Some((x, Some(mark)))
}
/// The drives in the name of an image: "Disk with C and D" has two.
fn letters_in(name: &str) -> Vec<String> {
    let words = name.split(|c: char| !c.is_alphanumeric()).filter(|x| x.len() == 1);
    words.filter(|x| x.bytes().all(|c| c.is_ascii_uppercase())).map(|x| format!("{x}:\\")).collect()
}

#[cfg(all(test, windows))]
mod tests {
    use furl_engine::{CreateOptions, snapshot};

    use super::*;
    use crate::run::MARK;

    #[test]
    fn what_is_there() {
        let room = std::env::temp_dir().join(format!("furl-backup-existing-{}", std::process::id()));
        let (work, to, stop) = (room.join("Work"), room.join("to"), StopToken::new());
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("a.txt"), "text").unwrap();
        let save = |place: &str, comment: String, password: &str| {
            let archive = to.join(place);
            fs::create_dir_all(archive.parent().unwrap()).unwrap();
            let options = CreateOptions { comment, password: password.into(), ..Default::default() };
            snapshot(&archive, &[work.clone().into()], &options, None, &stop).unwrap();
            archive
        };
        let mark = |owner: u128| Mark { owner, job: 5, is_manual: false }.text();
        save(r"Laptop\Daily.furl", mark(7), "");
        save(r"Laptop\Daily.furl", mark(7), "");
        save(r"Desktop\Mine.furl", mark(8), "");
        save(r"Laptop\By hand.furl", "nobody's".into(), "");
        save(r"Laptop\Secret.furl", mark(9), "x");
        // not where `archive_in` would put one
        save(r"deep\er\Daily.furl", mark(10), "");
        save("Daily.furl", mark(11), "");
        let cut = save(r"Laptop\Cut.furl", mark(12), "");
        fs::write(&cut, &fs::read(&cut).unwrap()[..5000]).unwrap();
        fs::write(to.join(r"Laptop\text.furl"), "no archive").unwrap();
        // one that lies among the photos of somebody, who could not change them any more
        save(r"Photos\Moved.furl", mark(13), "");
        fs::write(to.join(r"Photos\cat.jpg"), "a cat").unwrap();
        let found = look_in(&to, &[8], &stop);
        let name = |x: &Existing| format!("{} {}", x.pc, x.file);
        assert_eq!(
            found.iter().map(name).collect::<std::collections::BTreeSet<_>>(),
            ["Laptop Cut", "Laptop Daily", "Laptop Secret", "Photos Moved"].map(String::from).into()
        );
        for x in &found {
            assert_eq!(x.refused.is_empty(), x.file == "Daily", "{x:?}");
        }
        let daily = found.iter().find(|x| x.file == "Daily").unwrap();
        assert!(daily.versions == 2 && daily.has_files && daily.names == ["Work"] && daily.last.is_some());
        assert!(found.iter().any(|x| x.file == "Secret" && x.refused.contains("password")));
        assert!(found.iter().any(|x| x.file == "Moved" && x.refused.contains("has other files in it")));
        // as it says what to do
        fs::create_dir(to.join("Photos 2")).unwrap();
        fs::rename(to.join(r"Photos\Moved.furl"), to.join(r"Photos 2\Moved.furl")).unwrap();
        assert!(look_at(&to, "Photos 2", "Moved", &stop).unwrap().0.refused.is_empty());
        assert!(look_in(&room.join("nowhere"), &[], &stop).is_empty());
        assert_eq!(letters_in("Disk with C and D"), [r"C:\", r"D:\"]);
        assert!(letters_in("Data").is_empty());
        // the first ones had no number of their job
        let old = Mark::read(&format!("{MARK}{:032x}", 7)).unwrap();
        assert!(old == Mark { owner: 7, job: 0, is_manual: false } && Mark::read(&old.text()) == Some(old));
        fs::remove_dir_all(&room).unwrap();
    }
}
