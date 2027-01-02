//! Archives: how they are made, read and changed.
use std::path::Path;
use std::sync::atomic::Ordering;

use crate::base::heap;
use crate::base::pool::attempt;
use crate::base::{Fault, Res, trace};
use crate::{Archive, CreateOptions, Errc, Error, Format, Phase, Result, StopToken, format_of};
use io::NewFile;
use ledger::VERSIONS;
use progress::Status;

pub mod attributes;
pub mod classify;
pub mod compare;
pub mod container;
pub mod contents;
pub mod create;
pub mod crypto;
pub mod decode;
pub mod direct;
pub mod earlier;
pub mod encode;
pub mod ends;
pub mod forget;
pub mod group;
pub mod index;
pub mod inside;
pub mod io;
pub mod keep;
pub mod ledger;
pub mod older;
pub mod opened;
pub mod other;
pub mod photos;
pub mod pieces;
pub mod program;
pub mod progress;
pub mod proven;
pub mod read;
pub mod recheck;
pub mod repeats;
pub mod salvage;
pub mod same;
pub mod sounds;
pub mod tar;
pub mod thorough;
pub mod versions;
pub mod writer;

/// For `CreateOptions::prove`: unpacks everything in an archive that is complete, but has no name yet. Memory and disks that are faulty change bits without a word, and it is better to hear of that now than on the
/// day when somebody needs the archive.
fn prove(new: &NewFile, options: &CreateOptions, status: &Status, stop: &StopToken) -> Res {
    let _span = trace::span("(prove)");
    status.again(Phase::Testing);
    let tested = open(new.temporary(), &options.password, stop)
        .and_then(|a| a.test_with_threads(options.threads, Some(&|p| status.follow(p)), stop));
    status.phase(Phase::Finishing);
    match tested {
        Ok(r) if r.skipped.is_empty() && !r.disk_fails => {
            // the archive is right, but something had to be unpacked once more to know that
            status.memory_fails.fetch_or(r.memory_fails, Ordering::Relaxed);
            Ok(())
        }
        // that is only recognized by its name, and it has another one so far
        Err(e) if e.code == Errc::NotAnArchive && is_empty_tar(new) => Ok(()),
        Err(e) if !matches!(e.code, Errc::Corrupt | Errc::NotAnArchive | Errc::WrongPassword) => Err(e.into()),
        _ => Err(not_proven(new.target())),
    }
}
/// A TAR archive with nothing in it consists of zeros.
fn is_empty_tar(new: &NewFile) -> bool {
    let zeros = |path: &Path| {
        let file = io::File::open(path).ok()?;
        let mut all = vec![1; usize::try_from(file.size().ok()?).ok().filter(|n| *n <= 1 << 16)?];
        (file.read_at(0, &mut all).ok()? == all.len()).then(|| all.iter().all(|x| *x == 0))
    };
    format_of(new.target()) == Some(Format::Tar) && zeros(new.temporary()) == Some(true)
}
/// What to say then. Nobody has lost anything: what was there so far still counts.
fn not_proven(path: &Path) -> Fault {
    let what = "The test has shown that not everything would come out again as it was packed, so this was not kept. The memory or a disk of this PC may be faulty.";
    Error::new(Errc::Io, what, path).into()
}

/// Reads the list of what is in an archive of any kind. One that lies in an archive of Furl's own is opened where it lies, like one in a folder: "backup.furl/C.vhdx".
pub fn open(path: &Path, password: &str, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_any(path, password, None, stop, other::open)
}
/// The same without a password, too, if the archive only encrypts its files and not their names. Then everything can be seen, but not read: `ArchiveInfo::locked`.
pub fn look_into(path: &Path, password: &str, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_any(path, password, None, stop, other::look_into)
}
fn open_any(
    path: &Path, password: &str, version: Option<u32>, stop: &StopToken,
    other: fn(&Path, &str, Option<u32>, &StopToken) -> Res<contents::Contents<other::Other>>,
) -> Result<Box<dyn Archive>> {
    let open = |path: &Path, version| -> Res<Box<dyn Archive>> {
        match read::open(path, password, version, Some(&VERSIONS), stop) {
            Err(Fault::Error(e)) if e.code == Errc::NotAnArchive => Ok(Box::new(other(path, password, version, stop)?)),
            // The disk cannot read how it begins, and many other kinds do not need that. But one of Furl's own must not pass for what happens to lie at its end.
            Err(Fault::Error(e))
                if version.is_none() && io::is_about_refused(&e) && format_of(path) != Some(Format::Furl) =>
            {
                match other(path, password, None, stop) {
                    Err(Fault::Error(x)) if !matches!(x.code, Errc::PasswordRequired | Errc::WrongPassword) => {
                        Err(Fault::Error(e))
                    }
                    other => Ok(Box::new(other?)),
                }
            }
            own => Ok(Box::new(own?)),
        }
    };
    open_with(path, stop, || inside::open_there(path, password, version, stop, &open))
}
/// The same for one of the versions that an archive keeps, see `ArchiveInfo::versions`. If the path leads to something that lies in an archive, it is a version of that one.
pub fn open_version(path: &Path, password: &str, number: u32, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_any(path, password, Some(number), stop, other::open)
}
/// The same for Furl's own kind alone, and not for archives that keep versions. A program that uses this instead does not have to have all the
/// others inside.
pub fn open_own(path: &Path, password: &str, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_with(path, stop, || Ok(Box::new(read::open(path, password, None, None, stop)?)))
}
fn open_with(path: &Path, stop: &StopToken, open: impl FnOnce() -> Res<Box<dyn Archive>>) -> Result<Box<dyn Archive>> {
    let open = || {
        heap::lay_in()?;
        if stop.stopped() {
            return Err(Fault::Cancelled);
        }
        // whoever reads something on the way does not always say for whom
        let archive = io::ask_for(stop, open);
        if stop.stopped() { Err(Fault::Cancelled) } else { archive }
    };
    attempt(open).map_err(|e| e.into_error(path))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use super::*;
    use crate::{Input, UpdateRequest, create, snapshot, update};

    /// What happens to the next new archive when all of it has been written, and before anybody looks at it.
    enum Bad {
        /// One bit in its middle turns, as in faulty memory.
        Bit,
        /// Somebody cancels.
        Stop,
    }
    thread_local!(static NEXT: RefCell<Option<Bad>> = const { RefCell::new(None) });
    pub fn perhaps_spoil(file: &io::File, stop: &StopToken) {
        match NEXT.take() {
            Some(Bad::Bit) => {
                let (at, mut b) = (file.size().unwrap() / 2, [0]);
                file.read_at(at, &mut b).unwrap();
                file.write_at(at, &[b[0] ^ 16]).unwrap();
            }
            Some(Bad::Stop) => stop.stop(),
            None => {}
        }
    }

    /// Whoever wants a new archive to be tested never loses the old one for a bad one, and nothing of the bad one stays behind.
    #[test]
    fn proven_before_it_counts() {
        let folder = std::env::temp_dir().join(format!("furl-proven-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("in")).unwrap();
        // nothing repeats in there, so half of an archive is always content
        let mut x = 1u64;
        let noise: Vec<u8> = (0..300_000)
            .map(|_| (x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1), (x >> 40) as u8).1)
            .collect();
        std::fs::write(folder.join("in/noise"), &noise).unwrap();
        std::fs::write(folder.join("in/more"), &noise[1000..200_000]).unwrap();
        let input = |name: &str| vec![Input { source: folder.join("in").join(name), archive_path: name.into() }];
        let names = || {
            let all = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
            let mut all: Vec<String> = all.collect();
            all.sort();
            all
        };
        let is_good = |path: &PathBuf| {
            open(path, "", &StopToken::new())
                .is_ok_and(|a| a.test(None, &StopToken::new()).is_ok_and(|r| r.skipped.is_empty()))
        };
        for name in ["a.furl", "a.zip", "a.tar.gz", "versions.furl"] {
            if name == "a.tar.gz" && crate::can_make(crate::Format::TarGz).is_err() {
                continue; // that takes libarchive, which not every Linux has
            }
            let archive = folder.join(name);
            let pack = |what: &str, prove, stop: &StopToken| {
                let options = CreateOptions { prove, ..Default::default() };
                match name {
                    "versions.furl" => snapshot(&archive, &input(what), &options, None, stop),
                    _ if archive.exists() => {
                        let u = UpdateRequest { add: input(what), ..Default::default() };
                        update(&archive, &u, &options, None, stop)
                    }
                    _ => create(&archive, &input(what), &options, None, stop),
                }
            };
            let pack = |what, prove, bad: Option<Bad>| {
                NEXT.set(bad);
                let r = pack(what, prove, &StopToken::new());
                assert!(NEXT.take().is_none(), "{name}: nobody came by");
                r
            };
            // without a test nobody notices
            pack("noise", false, Some(Bad::Bit)).unwrap();
            assert!(!is_good(&archive), "{name}: the bit makes no difference");
            std::fs::remove_file(&archive).unwrap();
            for bad in [Bad::Bit, Bad::Stop] {
                let code = if matches!(bad, Bad::Stop) { Errc::Cancelled } else { Errc::Io };
                assert_eq!(pack("noise", true, Some(bad)).unwrap_err().code, code, "{name}");
                assert_eq!(names(), ["in"], "{name}: something stays behind");
            }
            pack("noise", true, None).unwrap();
            assert!(is_good(&archive), "{name}");
            if name != "versions.furl" {
                let before = std::fs::read(&archive).unwrap();
                let e = pack("more", true, Some(Bad::Bit)).unwrap_err();
                assert!(e.code == Errc::Io && e.detail.starts_with("The test has shown"), "{name}: {e}");
                assert!(std::fs::read(&archive).unwrap() == before, "{name}: the old one is not what it was");
            }
            pack("more", true, None).unwrap();
            assert!(
                is_good(&archive)
                    && open(&archive, "", &StopToken::new()).unwrap().entries().len()
                        == if name == "versions.furl" { 1 } else { 2 },
                "{name}"
            );
            std::fs::remove_file(&archive).unwrap();
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
