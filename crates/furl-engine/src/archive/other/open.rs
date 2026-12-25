//! Finds out who can read an archive.
use std::path::Path;

use super::catalog::{Belongs, Catalog};
use super::seven_zip::SevenZip;
use super::volumes::Volumes;
use super::zip::ZipDirectory;
use super::{Originals, Receiver, borrowed, library, seven_zip, system, zip_archive};
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::io::File;
use crate::archive::program::archive_behind;
use crate::base::{Fault, Res};
use crate::{Errc, Error, StopToken};

/// An archive that is not Furl's own.
pub enum Other {
    Zip(zip_archive::ZipArchive),
    Library(system::LibraryArchive),
    Borrowed(borrowed::BorrowedArchive),
}
impl Other {
    fn kind(&self) -> &dyn Kind {
        match self {
            Other::Zip(a) => a,
            Other::Library(a) => a,
            Other::Borrowed(a) => a,
        }
    }
    fn catalog(&self) -> &Catalog {
        match self {
            Other::Zip(a) => &a.catalog,
            Other::Library(a) => &a.catalog,
            Other::Borrowed(a) => &a.catalog,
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
            Other::Zip(_) => Err(Errc::Unsupported.into()),
            Other::Library(a) => a.walk(list, wanted, receiver, stop),
            Other::Borrowed(a) => a.walk(list, wanted, receiver, stop),
        }
    }
    /// The same for TAR archives, byte by byte.
    pub fn copy_tar(
        &self, list: &Listing, wanted: &[bool], stop: &StopToken, put: &mut dyn FnMut(&[u8]) -> Res,
    ) -> Res {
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
}
fn other<K>(c: Contents<K>, which: fn(K) -> Other) -> Contents<Other> {
    Contents { list: c.list, kind: which(c.kind) }
}

pub fn open(path: &Path, password: &str, stop: &StopToken) -> Res<Contents<Other>> {
    let file = File::open(path)?;
    let seven = SevenZip::get();
    let mut head = [0; 6];
    // programs that unpack themselves are what lies in them
    file.read_at(archive_behind(&file)?.map_or(0, |b| b.start), &mut head)?;
    let mut rare = false;
    let mut no_directory = !Volumes::is_in_parts(path); // several parts can do without
    if let Some(directory) = ZipDirectory::read(&file) {
        no_directory = false;
        // Windows itself packs large files in a way that its own library cannot unpack
        let known = |method: u16| matches!(method, 0 | 8 | 9 | 12 | 14 | 93 | 95 | 99);
        rare = directory.entries.iter().any(|e| !known(directory.record(e).method()));
        if !rare || seven.is_none() {
            return Ok(other(zip_archive::open(path, file, directory, password, stop)?, Other::Zip));
        }
    }
    drop(file);
    // 7-Zip knows its own archives and RAR best, and unpacks them with several threads.
    let first = rare || head == *b"7z\xbc\xaf\x27\x1c" || head == *b"Rar!\x1a\x07";
    let borrow = |library| Ok(other(borrowed::open(library, path, password, stop)?, Other::Borrowed));
    if first && let Some(library) = seven {
        match borrow(library) {
            Err(Fault::Error(e)) if matches!(e.code, Errc::NotAnArchive | Errc::Unsupported) => {}
            done => return done,
        }
    }
    if library::Library::get().is_err() && seven.is_none() {
        // nobody asks for a library because of a file that is no archive
        let Some(kind) = seven_zip::kind_of(&Volumes::open(path)?) else {
            return Err(Error::new(Errc::NotAnArchive, "", path).into());
        };
        return Err(Error::new(Errc::Unsupported, format!("{kind}: {}", library::no_support().detail), path).into());
    }
    let why = match system::open(path, password, stop, no_directory) {
        Err(Fault::Error(e)) => e,
        done => return Ok(other(done?, Other::Library)),
    };
    let perhaps = matches!(why.code, Errc::Corrupt | Errc::Unsupported | Errc::NotAnArchive);
    // of GZIP 7-Zip only knows what the last bytes say, and when they are damaged that can be anything
    let is_gzip = head.starts_with(b"\x1f\x8b");
    match seven {
        Some(library) if !first && perhaps && !is_gzip => match borrow(library) {
            Err(Fault::Error(e)) if !matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword) => {
                Err(Fault::Error(why))
            }
            done => done,
        },
        _ => Err(Fault::Error(why)),
    }
}
