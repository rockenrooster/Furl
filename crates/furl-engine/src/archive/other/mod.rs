//! Archives that are not Furl's own.
//!
//! ZIP files are read, written and changed here (`zip`, `zip_writer`), like 7z and TAR archives when they are made
//! (`seven_zip_writer`, `tar_writer`). For all else there is the library of the system (`library`, `reader`) and that of
//! 7-Zip (`seven_zip`), which comes first for 7z and RAR. The system's library also packs (`pack`), and where it cannot,
//! that of 7-Zip does. ZPAQ archives are only read, and only here (`zpaq`).
mod borrowed;
mod catalog;
mod library;
mod lz4;
mod open;
pub mod pack;
#[allow(clippy::unnecessary_cast, clippy::useless_conversion)] // numbers of C have other sizes elsewhere
mod reader;
mod seven_zip;
mod seven_zip_writer;
mod system;
mod tar_writer;
mod volumes;
#[allow(clippy::useless_conversion)] // the same
mod write;
mod zip;
mod zip_archive;
mod zip_writer;
mod zpaq;

pub use library::{library_version, pretend_old};
pub use lz4::skipped_in_front;
pub use open::{Other, look_into, open, open_to_change};
pub use pack::can_make;
pub use reader::gzip_ends_early;
pub use seven_zip::SevenZip;
pub use system::EXTRA_DATA;
pub use volumes::other_parts;
pub use write::{Task, Written, write};
pub use zip::crc32;

use crate::Error;
use crate::archive::io::File;
use crate::base::Res;

/// How much there is in a ZIP file that has been packed with the usual method. None if it is none.
pub fn content_of_zip(file: &File) -> Option<u64> {
    let directory = zip::ZipDirectory::read(file)?;
    let packed = directory.entries.iter().filter(|e| directory.record(e).method() == 8);
    Some(packed.fold(0, |n: u64, e| n.saturating_add(e.size)))
}
/// Whether what a ZIP file ends with belongs to another one that lies in it.
pub fn ends_with_another_zip(file: &File) -> bool {
    matches!(zip::ZipDirectory::look_for(file), Err(zip::Without::Another))
}
/// Whether a file that begins as something else ends as a ZIP archive with something in it.
pub fn has_zip_behind(file: &File) -> bool {
    zip::ZipDirectory::read(file).is_some_and(|d| d.in_front && !d.entries.is_empty())
}

/// Where contents go, item after item, in a single thread.
pub trait Receiver: Send {
    fn begin(&mut self, item: u32) -> Res;
    fn data(&mut self, item: u32, offset: u64, data: &[u8]) -> Res;
    /// `why`: if something went wrong with it.
    fn end(&mut self, item: u32, why: Option<&Error>) -> Res;
}

/// What stands in an archive, by the number of the item: names as they are there, but for parts that mean nothing, and
/// attributes with the mode of other systems in their upper half. Items have what this system can take of that.
#[derive(Default)]
pub struct Originals {
    /// Empty if it is the item's path.
    pub names: Vec<String>,
    pub attributes: Vec<u32>,
}
