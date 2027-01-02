//! Furl Backup: a PC, and the server that keeps its backups. Everything that the two have to do with each other is in here, and no window, no service and no schedule.
//!
//! **What it is for:** a PC may read its own backups and add versions to them, and that is all that it can ask for. So whoever takes over that PC cannot get at the backups that are there already. `docs/BACKUP-PROTOCOL.md` tells people
//! how that works.
//!
//! On the server, from the network to the disk:
//! - `net`: who may connect, and for how long; `tls` and `identity`: who that is, and that nobody else listens (only on Windows so far);
//! - `wire`: the messages, and how long each of them can be;
//! - `server`: the PCs that it knows, and who is connected; `pairing`: how it comes to know another one;
//! - `serve`: what a PC may ask for;
//! - `kept`: an archive that somebody adds to. Nothing else writes to one;
//! - `tidy`: takes old versions out, by the rule of the server's owner;
//! - `check`: whether what somebody has added may count. Old backups are safe as long as this and `kept` are right.
//!
//! On the PC, `far` makes a file of an archive on the server, and Furl's engine does with it what it does with any other (`furl_engine::mount`). `lasting` is the same for somebody who only reads, and gets a new connection if one breaks.
//! `pass` lets another program on the PC read one backup that way, without the key.
mod behind;
mod check;
mod far;
#[cfg(windows)]
mod identity;
mod kept;
mod lasting;
#[cfg(windows)]
mod net;
mod pairing;
mod pass;
mod serve;
mod server;
mod tidy;
#[cfg(windows)]
mod tls;
mod wire;

pub use check::check;
pub use far::{Backup, Far, LOST, Link};
#[cfg(windows)]
pub use identity::Identity;
pub use kept::{DELETED, Kept, newest, pages_of};
pub use lasting::{AT_FIRST, Dial, DialServer, Lasting, PATIENCE, Persistence, Tried, is_lost};
#[cfg(windows)]
pub use net::{aside, connect, connect_soon, listen, pair, visit};
pub use pairing::Code;
pub use pass::pass;
pub use serve::{MOST_BACKUPS, is_a_name, meet, serve};
pub use server::{About, Alone, FINGERPRINT, Held, News, Pc, Server, Visit};
pub use tidy::{MANUAL, Strange, Tidied, is_manual, strange, suspects_without, too_old, unusual, versions_in};
#[cfg(windows)]
pub use tls::{Role, Tls};
pub use wire::{Ask, HEAD, Hello, MOST_DATA, MOST_NAME, Message, PC_TOO_OLD, PROTOCOL, Said};

use std::path::Path;

use furl_engine::archive::io::IN_USE;
use furl_engine::base::Fault;
use furl_engine::{Errc, Error};

/// How others know a PC or a server: SHA-256 of its certificate.
pub type Fingerprint = [u8; 32];
/// For files: 64 digits, as `from_text` reads them.
pub fn to_text(fingerprint: &Fingerprint) -> String {
    fingerprint.iter().map(|x| format!("{x:02x}")).collect()
}
pub fn from_text(text: &str) -> Option<Fingerprint> {
    let digits = text.trim().chars().map(|x| x.to_digit(16)).collect::<Option<Vec<u32>>>()?;
    let bytes: Vec<u8> = digits.as_chunks().0.iter().map(|[a, b]| (a << 4 | b) as u8).collect();
    if digits.len() == 64 { bytes.try_into().ok() } else { None }
}

/// Somebody else is at this archive.
fn in_use(archive: &Path) -> Error {
    Error { os_code: IN_USE[0], ..Error::new(Errc::AccessDenied, "", archive) }
}
/// Something that is against the rules, for people.
fn no(why: impl Into<String>) -> Fault {
    Error::new(Errc::InvalidArgument, why, "").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_as_text() {
        let some: Fingerprint = std::array::from_fn(|i| (i * 9) as u8);
        let text = to_text(&some);
        for same in [&text[..], &text.to_uppercase(), &format!(" {text}\r\n")] {
            assert_eq!(from_text(same), Some(some), "{same}");
        }
        let others =
            [&text[1..], &text[2..], &format!("{text}00"), &text.replace('9', "g"), &text.replace('9', "+"), ""];
        others.iter().for_each(|none| assert_eq!(from_text(none), None, "{none}"));
    }
}
