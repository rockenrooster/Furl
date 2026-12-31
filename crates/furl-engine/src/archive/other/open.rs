//! Finds out who can read an archive.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::catalog::{Belongs, Catalog};
use super::lz4::is_lz4;
use super::seven_zip::SevenZip;
use super::volumes::{Known, Volumes};
use super::zip::{Without, ZipDirectory};
use super::{Originals, Receiver, borrowed, library, seven_zip, system, volumes, zip_archive, zpaq};
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::index::Item;
use crate::archive::io;
use crate::archive::program::archive_behind;
use crate::archive::same::{Content, Same};
use crate::base::{Fault, Res};
use crate::{Errc, Error, StopToken};

/// An archive that is not Furl's own.
pub enum Other {
    Zip(zip_archive::ZipArchive),
    Library(system::LibraryArchive),
    Borrowed(borrowed::BorrowedArchive),
    Zpaq(zpaq::ZpaqArchive),
}
impl Other {
    fn kind(&self) -> &dyn Kind {
        match self {
            Other::Zip(a) => a,
            Other::Library(a) => a,
            Other::Borrowed(a) => a,
            Other::Zpaq(a) => a,
        }
    }
    fn catalog(&self) -> &Catalog {
        match self {
            Other::Zip(a) => &a.catalog,
            Other::Library(a) => &a.catalog,
            Other::Borrowed(a) => &a.catalog,
            Other::Zpaq(a) => &a.catalog,
        }
    }
    pub fn originals(&self) -> &Originals {
        &self.catalog().originals
    }
    /// The items that the entries of a ZIP file belong to, in the order of its directory. None for other archives.
    pub fn items_in_zip(&self) -> Option<&[Belongs]> {
        if let Other::Zip(a) = self { Some(&a.catalog.belongs) } else { None }
    }
    /// Goes through the items that are `wanted` (one flag for each), folders among them, in the order of the archive.
    pub fn walk(&self, list: &Listing, wanted: &[bool], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        match self {
            Other::Zip(_) | Other::Zpaq(_) => Err(Errc::Unsupported.into()),
            Other::Library(a) => a.walk(list, wanted, receiver, stop),
            Other::Borrowed(a) => a.walk(list, wanted, receiver, stop),
        }
    }
    /// The same for TAR archives, byte by byte. True if some of that may mean something else now, see `LibraryArchive::copy_tar`.
    pub fn copy_tar(
        &self, list: &Listing, wanted: &[bool], stop: &StopToken, put: &mut dyn FnMut(&[u8]) -> Res,
    ) -> Res<bool> {
        match self {
            Other::Library(a) => a.copy_tar(list, wanted, stop, put),
            _ => Err(Errc::Unsupported.into()),
        }
    }
}
impl Kind for Other {
    fn decode(&self, list: &Listing, request: Request) -> Res {
        self.kind().decode(list, request)
    }
    fn has_content(&self, list: &Listing, item: u32) -> bool {
        self.kind().has_content(list, item)
    }
    fn sizes_are_certain(&self) -> bool {
        self.kind().sizes_are_certain()
    }
    fn data_stays(&self) -> bool {
        self.kind().data_stays()
    }
    fn same(&self, files: Vec<Content>, stop: &StopToken) -> Res<Same> {
        self.kind().same(files, stop)
    }
    fn all_there_is(&self) -> Res<Option<Vec<Item>>> {
        self.kind().all_there_is()
    }
    fn more_files(&self) -> Vec<PathBuf> {
        self.kind().more_files()
    }
    fn tells_in_the_end(&self) -> bool {
        self.kind().tells_in_the_end()
    }
    fn may_lack(&self) -> Option<Error> {
        self.kind().may_lack()
    }
    fn disk_fails(&self) -> bool {
        self.kind().disk_fails()
    }
}
fn other<K>(c: Contents<K>, which: fn(K) -> Other) -> Contents<Other> {
    Contents { list: c.list, kind: which(c.kind) }
}

/// `version`: if one is wanted that is not the latest, which only ZPAQ archives have.
pub fn open(path: &Path, password: &str, version: Option<u32>, stop: &StopToken) -> Res<Contents<Other>> {
    let a = look_into(path, password, version, stop)?;
    if a.list.info.locked { Err(Error::new(Errc::PasswordRequired, "", path).into()) } else { Ok(a) }
}
/// The same without a password, too, if the archive only encrypts its files and not their names. See `ArchiveInfo::locked`.
pub fn look_into(path: &Path, password: &str, version: Option<u32>, stop: &StopToken) -> Res<Contents<Other>> {
    open_what_is_there(path, password, version, stop).map_err(|fault| match fault {
        // without one of its parts an archive looks damaged, which it is not
        Fault::Error(e) if matches!(e.code, Errc::Corrupt | Errc::NotAnArchive) => match volumes::missing(path) {
            Some(part) => Error::new(Errc::NotFound, "", &part).into(),
            None => Fault::Error(e),
        },
        fault => fault,
    })
}
/// The same for whoever is going to change it: what the disk does not read would be missing in the new one.
pub fn open_to_change(path: &Path, password: &str, stop: &StopToken) -> Res<Contents<Other>> {
    let old = open(path, password, None, stop).map_err(io::nothing_was_changed)?;
    // or it would look like one that cannot be changed at all
    if old.kind.disk_fails() { Err(io::cannot_be_changed(path).into()) } else { Ok(old) }
}
fn open_what_is_there(path: &Path, password: &str, version: Option<u32>, stop: &StopToken) -> Res<Contents<Other>> {
    let known = &Arc::<Known>::default();
    // All its parts, before anybody looks at how it ends: the first one can end with an archive that lies in this one.
    let file = Volumes::open(path, known)?;
    let mut head = [0; 72];
    // programs that unpack themselves are what lies in them
    file.read(archive_behind(&file)?.map_or(0, |b| b.start), &mut head, stop)?;
    // before anybody looks at how it ends, as it can end with a file that is a ZIP archive
    if zpaq::is_beginning(&head) {
        return Ok(other(zpaq::open(path, password, version, known, stop)?, Other::Zpaq));
    }
    if zpaq::is_locked_by_zpaqfranz(&head) {
        let detail =
            "This archive was encrypted with zpaqfranz's -franzen option. Furl can't open it, but zpaqfranz can.";
        return Err(Error::new(Errc::Unsupported, detail, path).into());
    }
    let found = open_others(path, file, &head, password, known, stop);
    // An encrypted one looks like nothing at all.
    let is_called_zpaq = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zpaq"));
    match (found, version) {
        (Err(Fault::Error(e)), _) if is_called_zpaq && matches!(e.code, Errc::NotAnArchive | Errc::Unsupported) => {
            Ok(other(zpaq::open(path, password, version, known, stop)?, Other::Zpaq))
        }
        (Ok(_), Some(n)) => {
            let detail = format!("Can't open version {n}. This archive has no version history.");
            Err(Error::new(Errc::InvalidArgument, detail, path).into())
        }
        (found, _) => found,
    }
}
fn open_others(
    path: &Path, file: Volumes, head: &[u8], password: &str, known: &Arc<Known>, stop: &StopToken,
) -> Res<Contents<Other>> {
    // takes a few milliseconds to load, which ZIP files hardly ever need
    let seven = SevenZip::get;
    let borrow = |library| Ok(other(borrowed::open(library, path, password, known, stop)?, Other::Borrowed));
    // Nobody else knows these. What is on the disk may look like the end of a ZIP file, or be packed like a .bz2 file.
    if seven_zip::is_virtual_disk(head, &seven_zip::tail_of(&file, stop)?)
        && let Some(library) = seven()
    {
        return borrow(library);
    }
    let mut rare = false;
    let directory = ZipDirectory::look_for(&file);
    let another = matches!(directory, Err(Without::Another));
    // the first of several parts whose others are missing, and nobody knows what it begins with: that may be a part of something else
    let is_doubtful = directory.as_ref().is_ok_and(|d| d.is_strange && file.is_alone(path));
    let no_directory = directory.is_err() || is_doubtful;
    if let Ok(directory) = directory
        && !is_doubtful
    {
        // Windows itself packs large files in a way that its own library cannot unpack, and what unpacks other methods in there is what unpacks
        // files that are packed like that
        let is_common = |method: u16| match method {
            0 | 8 | 9 | 99 => true,
            12 | 14 | 93 | 95 => library::Library::get().is_ok_and(|lib| match method {
                12 => lib.read_support_filter_bzip2.is_some(),
                93 => lib.read_support_filter_zstd.is_some(),
                _ => lib.read_support_filter_xz.is_some(),
            }),
            _ => false,
        };
        rare = directory.entries.iter().any(|e| !is_common(directory.record(e).method()));
        if !rare || seven().is_none() {
            return Ok(other(zip_archive::open(path, file, directory, password, known, stop)?, Other::Zip));
        }
    }
    drop(file);
    // 7-Zip knows its own archives and RAR best, and unpacks them with several threads. In a CAB file with several folders, the library of the system loses its way at damage and wherever it passes over a file.
    let is_cab = head.starts_with(b"MSCF\0\0\0\0");
    let first = rare || is_cab || head.starts_with(b"7z\xbc\xaf\x27\x1c") || head.starts_with(b"Rar!\x1a\x07");
    if first && let Some(library) = seven() {
        match borrow(library) {
            Err(Fault::Error(e)) if matches!(e.code, Errc::NotAnArchive | Errc::Unsupported) => {}
            Err(Fault::Error(e)) if is_cab && e.code == Errc::Corrupt => {}
            done => return done,
        }
    }
    if library::Library::get().is_err() && seven().is_none() {
        // nobody asks for a library because of a file that is no archive
        let file = Volumes::open(path, known)?;
        let is_lz4 = is_lz4(|at, to| file.read(at, to, stop))?;
        let Some(kind) = seven_zip::kind_of(&file, 0).or(is_lz4.then_some("LZ4")) else {
            return Err(Error::new(Errc::NotAnArchive, "", path).into());
        };
        return Err(Error::new(Errc::Unsupported, format!("{kind}: {}", library::no_support().detail), path).into());
    }
    let why = match system::open(path, password, known, stop, no_directory, another) {
        Err(Fault::Error(e)) => e,
        done => return Ok(other(done?, Other::Library)),
    };
    let perhaps = matches!(why.code, Errc::Corrupt | Errc::Unsupported | Errc::NotAnArchive);
    // of GZIP 7-Zip only knows what the last bytes say, and when they are damaged that can be anything
    let is_gzip = head.starts_with(b"\x1f\x8b");
    match seven() {
        Some(library) if !first && perhaps && !is_gzip => match borrow(library) {
            Err(Fault::Error(e)) if !matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword) => {
                Err(Fault::Error(why))
            }
            done => done,
        },
        _ => Err(Fault::Error(why)),
    }
}
