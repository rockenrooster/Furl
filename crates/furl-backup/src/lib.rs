//! Furl Backup: a PC, and the server that keeps its backups. Everything that the two have to do with each other is in here, and no window, no service and no schedule.
//!
//! **What it is for:** a PC may read its own backups and add versions to them, and that is all that it can ask for. So whoever takes over that PC cannot get at the backups that are there already. `docs/BACKUP-PROTOCOL.md` tells people
//! how that works.
//!
//! On the server, from the network to the disk:
//! - `wire`: the messages, and how long each of them can be;
//! - `serve`: what a PC may ask for;
//! - `kept`: an archive that somebody adds to. Nothing else writes to one;
//! - `check`: whether what somebody has added may count. Old backups are safe as long as this and `kept` are right.
//!
//! On the PC, `far` makes a file of an archive on the server, and Furl's engine does with it what it does with any other (`furl_engine::mount`).
mod check;
mod far;
mod kept;
mod serve;
mod wire;

pub use check::check;
pub use far::{Backup, Far, LOST, Link};
pub use kept::{Kept, pages_of};
pub use serve::{MOST_BACKUPS, is_a_name, serve};
pub use wire::{Ask, HEAD, Hello, MOST_DATA, MOST_NAME, Message, PROTOCOL, Said};

use furl_engine::base::Fault;
use furl_engine::{Errc, Error};

/// Something that is against the rules, for people.
fn no(why: impl Into<String>) -> Fault {
    Error::new(Errc::InvalidArgument, why, "").into()
}
