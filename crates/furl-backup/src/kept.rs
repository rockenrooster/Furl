//! An archive that this PC keeps for another one, while that adds a version. **Nothing else writes to such an archive**, and here it only happens in three places:
//!
//! - `add` writes behind everything that counts;
//! - `commit` lets a new page count if `check` has nothing against it. As always with Furl, that page takes the place of the older one of the two;
//! - what lies behind everything that counts is cut off, after a connection has broken in the middle (`Undo`), or the server itself has gone down (`begin`).
//!
//! So whatever comes from the network, everything in front of the end stays as it is.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use furl_engine::archive::container::{Container, Header};
use furl_engine::archive::io::{File, NewFile, Original, There, now};
use furl_engine::archive::ledger::{PAGE, Undo, begin, mistake};
use furl_engine::base::Res;
use furl_engine::{Errc, Error};

use crate::{check, no};

/// As long as this is there, nobody else can change the archive: the system sees to that.
pub struct Kept {
    file: Arc<File>,
    /// Where everything ends that counts ...
    end: u64,
    /// ... and how far this connection has written behind that.
    written: u64,
    /// Cuts that off again, unless the file itself says that it counts by then.
    undo: Option<Undo>,
}
impl Kept {
    /// Makes the archive if there is none yet.
    pub fn begin(path: &Path) -> Res<Self> {
        if !path.exists() {
            // It had versions, and what a PC sends now would hide that they are gone.
            if pages_of(path).exists() {
                let why = "This archive had versions, but its file is gone from the backup server. To start it again, delete its .pages file on the server too.";
                return Err(Error::new(Errc::NotFound, why, path).into());
            }
            make(path)?;
        }
        let file = Arc::new(File::open_to_change(path, false)?);
        let now = Container::newest(&file, file.size()?)?.book.expect("this archive keeps versions");
        let end = now.ledger.end;
        // the server has gone down in the middle of something
        if file.size()? > end {
            file.set_size(end)?;
        }
        Ok(Self { undo: Undo::new(&file, &now), file, end, written: end })
    }
    pub fn file(&self) -> &File {
        &self.file
    }
    /// Where everything ends that counts. What comes next goes there.
    pub fn end(&self) -> u64 {
        self.end
    }
    /// `place`: where the PC believes that it is. It has no say in that, but if it is wrong, something has got lost.
    pub fn add(&mut self, place: u64, data: &[u8]) -> Res {
        if place != self.written {
            return Err(no("The backup server only takes new data right behind the last. Nothing else was changed."));
        }
        self.file.write_at(self.written, data)?;
        self.written += data.len() as u64;
        Ok(())
    }
    /// Lets what was added count, or nothing of it. Whatever happens in between, the state before is still there until the new page is on the disk as a whole.
    pub fn commit(&mut self, page: &[u8; PAGE]) -> Res<u64> {
        let old = Container::newest(&self.file, self.end)?;
        let new = check(&old, page, self.written)?;
        // Everything that the page tells of has to be on the disk before the page is.
        self.file.flush()?;
        remember(self.file.path(), page)?;
        let place = new.ledger.place();
        self.file.write_at(place, page)?;
        self.file.flush()?;
        let mut there = [0; PAGE];
        if self.file.read_at(place, &mut there)? != PAGE || there != *page {
            return Err(mistake(self.file.path()));
        }
        (self.end, self.undo) = (self.written, Undo::new(&self.file, &new));
        Ok(self.end)
    }
}
/// A new archive without any version. It gets its name when it is complete, so there is never an empty file: Furl would take that for an archive that never had any versions.
fn make(path: &Path) -> Res {
    let new = NewFile::new(path)?;
    begin(new.file(), Header::default(), None)?;
    new.file().flush()?;
    new.put_in_place(&[], There::IsStill(Original::default()))?;
    Ok(())
}

/// Beside every archive lies a file with all pages that have ever counted there. As long as nobody has taken versions out, each of them still leads to what the archive was then.
///
/// One after the other, each with 8 bytes in front: when that was, by the clock of this PC, as FILETIME. What a version says about its time comes from the other PC, so this is the only thing that tells how old it really is. A page stands
/// here before it counts. So if two of them have the same count, the first one never did: something has come in between.
pub fn pages_of(archive: &Path) -> PathBuf {
    archive.with_extension("pages")
}
fn remember(archive: &Path, page: &[u8; PAGE]) -> Res {
    let path = pages_of(archive);
    let file = match File::open_to_change(&path, false) {
        Err(e) if e.code == Errc::NotFound => File::create(&path, false)?,
        file => file?,
    };
    let record = [&now().to_le_bytes(), &page[..]].concat();
    // if the power has failed while somebody wrote the last one, only a part of that is there, and it never counted
    let whole = file.size()? / record.len() as u64;
    file.write_at(whole * record.len() as u64, &record)?;
    Ok(file.flush()?)
}
