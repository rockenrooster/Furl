//! Archives: how they are made, read and changed.
use std::path::Path;

use crate::base::heap;
use crate::base::pool::attempt;
use crate::base::{Fault, Res};
use crate::{Archive, Errc, Result, StopToken};

pub mod classify;
pub mod container;
pub mod contents;
pub mod create;
pub mod crypto;
pub mod decode;
pub mod direct;
pub mod earlier;
pub mod encode;
pub mod group;
pub mod index;
pub mod io;
pub mod opened;
pub mod other;
pub mod photos;
pub mod pieces;
pub mod program;
pub mod progress;
pub mod read;
pub mod repeats;
pub mod tar;
pub mod thorough;
pub mod writer;

/// Reads the list of what is in an archive of any kind.
pub fn open(path: &Path, password: &str, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_with(path, stop, || match read::open(path, password, stop) {
        Err(Fault::Error(e)) if e.code == Errc::NotAnArchive => Ok(Box::new(other::open(path, password, stop)?)),
        own => Ok(Box::new(own?)),
    })
}
/// The same for Furl's own kind alone. A program that uses this instead does not have to have all the others inside.
pub fn open_own(path: &Path, password: &str, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_with(path, stop, || Ok(Box::new(read::open(path, password, stop)?)))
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
