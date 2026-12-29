//! Archives: how they are made, read and changed.
use std::path::Path;

use crate::base::heap;
use crate::base::pool::attempt;
use crate::base::{Fault, Res};
use crate::{Archive, Errc, Result, StopToken};
use ledger::VERSIONS;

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
pub mod forget;
pub mod group;
pub mod index;
pub mod io;
pub mod ledger;
pub mod older;
pub mod opened;
pub mod other;
pub mod photos;
pub mod pieces;
pub mod program;
pub mod progress;
pub mod read;
pub mod repeats;
pub mod salvage;
pub mod sounds;
pub mod tar;
pub mod thorough;
pub mod versions;
pub mod writer;

/// Reads the list of what is in an archive of any kind.
pub fn open(path: &Path, password: &str, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_with(path, stop, || match read::open(path, password, None, Some(&VERSIONS), stop) {
        Err(Fault::Error(e)) if e.code == Errc::NotAnArchive => Ok(Box::new(other::open(path, password, stop)?)),
        own => Ok(Box::new(own?)),
    })
}
/// The same for one of the versions that an archive keeps, see `ArchiveInfo::versions`.
pub fn open_version(path: &Path, password: &str, number: u32, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_with(path, stop, || Ok(Box::new(read::open(path, password, Some(number), Some(&VERSIONS), stop)?)))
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
        let archive = open()?;
        if stop.stopped() { Err(Fault::Cancelled) } else { Ok(archive) }
    };
    attempt(open).map_err(|e| e.into_error(path))
}
