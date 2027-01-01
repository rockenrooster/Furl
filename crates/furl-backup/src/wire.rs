//! What a PC and its server say to each other, over anything that reads and writes bytes.
//!
//! Both say first who they are (`Hello`), the PC before the server. From then on the PC asks and the server answers, one after the other. Every message has five bytes in front: one for what it is, and four for how many bytes follow. How
//! many that can be depends on what it is, and nobody asks for memory before he has looked at that.
use std::io::{self, ErrorKind, Read, Write};

use furl_engine::archive::index::LATEST_VERSION;
use furl_engine::archive::io::{DAMAGED, IN_USE, is_refusal};
use furl_engine::archive::ledger::PAGE;
use furl_engine::base::heap;
use furl_engine::{Errc, Error, VERSION_NUMBER};

use crate::pairing::PROOF;

/// Goes up with everything that an older Furl would not understand.
pub const PROTOCOL: u16 = 1;
/// The oldest one that this Furl speaks as well.
const OLDEST: u16 = 1;
/// So many bytes of an archive go in one message at most.
pub const MOST_DATA: usize = 1 << 20;
/// Of a backup or a PC, in bytes.
pub const MOST_NAME: usize = 200;
/// In front of every message.
pub const HEAD: usize = 5;
/// Of what is said to people.
const MOST_WORDS: usize = 1000;

/// What people hear if only an update of this PC helps.
pub const PC_TOO_OLD: &str = "Furl Backup on this PC is too old for the backup server. Update Furl on this PC.";

/// The first thing that either side says. These 16 bytes stay as they are in all versions of the protocol, so that a new Furl and an old one can still find out which of them needs an update.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hello {
    pub protocol: u16,
    pub oldest: u16,
    /// The latest version of the format of archives that this side knows.
    pub format: u16,
    /// Which Furl it is, like `VERSION_NUMBER`.
    pub program: u32,
}
impl Hello {
    pub const SIZE: usize = 16;
    const SIGNATURE: [u8; 6] = *b"FURLBK";
    /// What this Furl says.
    pub const OWN: Self =
        Self { protocol: PROTOCOL, oldest: OLDEST, format: LATEST_VERSION as u16, program: VERSION_NUMBER };

    pub fn pack(&self) -> [u8; Self::SIZE] {
        let mut out = [0; Self::SIZE];
        out[..6].copy_from_slice(&Self::SIGNATURE);
        for (at, n) in [(6, self.protocol), (8, self.oldest), (10, self.format)] {
            out[at..at + 2].copy_from_slice(&n.to_le_bytes());
        }
        out[12..].copy_from_slice(&self.program.to_le_bytes());
        out
    }
    pub fn send(line: &mut dyn Write) -> io::Result<()> {
        line.write_all(&Self::OWN.pack())?;
        line.flush()
    }
    pub fn receive(line: &mut dyn Read) -> io::Result<Self> {
        let mut said = [0; Self::SIZE];
        line.read_exact(&mut said)?;
        if !said.starts_with(&Self::SIGNATURE) {
            return Err(ErrorKind::InvalidData.into());
        }
        let number = |at: usize| u16::from_le_bytes([said[at], said[at + 1]]);
        let program = u32::from_le_bytes([said[12], said[13], said[14], said[15]]);
        Ok(Self { protocol: number(6), oldest: number(8), format: number(10), program })
    }
    /// What people have to do before the two can talk to each other. Both sides come to the same answer. None if all is well.
    pub fn obstacle(pc: &Self, server: &Self) -> Option<&'static str> {
        let common = pc.protocol.min(server.protocol);
        let is_understood = common >= pc.oldest.max(server.oldest);
        if !is_understood && pc.protocol < server.protocol {
            return Some(PC_TOO_OLD);
        }
        // it has to understand whatever the PC adds to an archive
        let is_known = pc.format <= server.format;
        (!is_understood || !is_known).then_some("The backup server is too old for this PC. Update Furl on the server.")
    }
}

/// What a PC can ask for. There is nothing here that deletes something or writes over it, and there never will be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Ask {
    /// To be known from now on: a proof that somebody has typed the code, and a name.
    Pair = 1,
    /// Which backups there are of this PC.
    List,
    /// To read one: its name.
    Open,
    /// To add a version to one that is there: its name. The answer says where everything ends that counts.
    Begin,
    /// The same for one that is not there yet. If there is one, or has been, that is a no: nobody begins from the beginning without knowing.
    New,
    /// Where, and how much.
    Read,
    /// Where, and the data. Only right behind what this connection has added so far.
    Add,
    /// The page that makes it count.
    Commit,
    /// How much room there is for this PC, and which old versions the server keeps.
    About,
    /// To read the backups of a PC that is gone, and nothing else: a proof that somebody has typed the code for that.
    Visit,
}
impl Ask {
    pub const ALL: [Self; 10] = [
        Self::Pair,
        Self::List,
        Self::Open,
        Self::Begin,
        Self::New,
        Self::Read,
        Self::Add,
        Self::Commit,
        Self::About,
        Self::Visit,
    ];
    pub fn of(kind: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|x| *x as u8 == kind)
    }
    /// So many bytes can follow.
    pub fn most(self) -> usize {
        match self {
            Self::Pair => PROOF + MOST_NAME,
            Self::Visit => PROOF,
            Self::List | Self::About => 0,
            Self::Open | Self::Begin | Self::New => MOST_NAME,
            Self::Read => 8 + 4,
            Self::Add => 8 + MOST_DATA,
            Self::Commit => PAGE,
        }
    }
}

/// How a request went. Behind all but the first one comes a sentence for people.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Said {
    Done,
    /// It is against the rules, or something is wrong with the server. All that has no other name.
    No,
    NotThere,
    IsThere,
    /// Somebody else is adding to it, or the server cleans up in there.
    InUse,
    DiskFull,
    /// The disk over there does not read this place.
    BadPlace,
    /// The archive over there is damaged.
    Damaged,
}
impl Said {
    /// What an error on the server is called here, and what people on the PC hear about it.
    pub fn of(e: &Error) -> (Self, String) {
        let plain = |kind, words: &str| (kind, words.to_string());
        match e.code {
            Errc::AccessDenied if IN_USE.contains(&e.os_code) => {
                plain(Self::InUse, "This backup is in use on the backup server. Try again later.")
            }
            Errc::AlreadyExists => plain(Self::IsThere, "The backup server has a backup with this name already."),
            // or it is only this PC that has no room there
            Errc::DiskFull if e.detail.is_empty() => plain(Self::DiskFull, "The backup server's disk is full."),
            Errc::DiskFull => plain(Self::DiskFull, &e.detail),
            Errc::OutOfMemory if e.detail.is_empty() => {
                plain(Self::No, "The backup server doesn't have enough memory for this.")
            }
            Errc::Io if is_refusal(e.os_code) => plain(Self::BadPlace, "The backup server's disk can't read this."),
            Errc::Corrupt => plain(Self::Damaged, "This archive is damaged on the backup server."),
            _ => {
                let kind = if e.code == Errc::NotFound { Self::NotThere } else { Self::No };
                (kind, if e.detail.is_empty() { e.to_string() } else { e.detail.clone() })
            }
        }
    }
    /// The same as an error on the PC. **None of these is `Errc::Io` with the `os_code` 0:** that says that the connection is lost, and then nobody asks for anything else.
    pub fn error(kind: u8, words: &[u8]) -> Error {
        let is = |x: Self| x as u8 == kind;
        let (code, os_code) = match () {
            _ if is(Self::NotThere) => (Errc::NotFound, 0),
            _ if is(Self::IsThere) => (Errc::AlreadyExists, 0),
            _ if is(Self::InUse) => (Errc::AccessDenied, IN_USE[0]),
            _ if is(Self::DiskFull) => (Errc::DiskFull, 0),
            _ if is(Self::BadPlace) => (Errc::Io, DAMAGED),
            _ if is(Self::Damaged) => (Errc::Corrupt, 0),
            _ => (Errc::Unsupported, 0),
        };
        // a server that somebody has taken over can send anything
        let words = String::from_utf8_lossy(&words[..words.len().min(MOST_WORDS)]);
        let detail = words.chars().filter(|c| !c.is_control()).collect();
        Error { code, detail, os_code, ..Default::default() }
    }
}

/// A message on its way, always in the same memory.
#[derive(Default)]
pub struct Message {
    bytes: Vec<u8>,
}
impl Message {
    /// `most`: what will be added at most. It is there from now on, so that nothing can fail in between.
    pub fn begin(&mut self, kind: u8, most: usize) -> io::Result<()> {
        self.bytes.clear();
        self.make_room(HEAD + most)?;
        self.bytes.extend([kind, 0, 0, 0, 0]);
        Ok(())
    }
    fn make_room(&mut self, bytes: usize) -> io::Result<()> {
        let done = heap::prepared(|| self.bytes.try_reserve_exact(bytes));
        done.map_err(|_| ErrorKind::OutOfMemory.into())
    }
    pub fn add(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
    }
    /// So many more bytes, for somebody who fills them.
    pub fn stretch(&mut self, bytes: usize) -> &mut [u8] {
        let from = self.bytes.len();
        self.bytes.resize(from + bytes, 0);
        &mut self.bytes[from..]
    }
    pub fn body(&self) -> &[u8] {
        &self.bytes[HEAD..]
    }
    pub fn cut(&mut self, bytes: usize) {
        self.bytes.truncate(HEAD + bytes);
    }
    pub fn send(&mut self, line: &mut dyn Write) -> io::Result<()> {
        let size = (self.bytes.len() - HEAD) as u32;
        self.bytes[1..HEAD].copy_from_slice(&size.to_le_bytes());
        line.write_all(&self.bytes)?;
        line.flush()
    }
    /// Waits for one, and says what it is. `most`: how many bytes such a message can have, or none if there is no such thing.
    pub fn receive(&mut self, line: &mut dyn Read, most: impl FnOnce(u8) -> Option<usize>) -> io::Result<u8> {
        let mut head = [0; HEAD];
        line.read_exact(&mut head)?;
        let [kind, size @ ..] = head;
        let size = u32::from_le_bytes(size) as usize;
        if most(kind).is_none_or(|most| size > most) {
            return Err(ErrorKind::InvalidData.into());
        }
        self.bytes.clear();
        self.make_room(HEAD + size)?;
        self.bytes.extend(head);
        line.read_exact(self.stretch(size))?;
        Ok(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_needs_an_update() {
        let now = Hello::OWN;
        assert_eq!(Hello::receive(&mut &now.pack()[..]).unwrap(), now);
        let of = |protocol, oldest, format| Hello { protocol, oldest, format, program: 0 };
        let who = |pc, server| match Hello::obstacle(&pc, &server) {
            None => "nobody",
            Some(words) if words.contains("on this PC.") => "the PC",
            Some(_) => "the server",
        };
        for (pc, server, expected) in [
            (now, now, "nobody"),
            (of(1, 1, 5), of(4, 1, 6), "nobody"),
            (of(4, 1, 5), of(1, 1, 5), "nobody"),
            (of(4, 3, 5), of(3, 2, 5), "nobody"),
            (of(1, 1, 5), of(4, 2, 5), "the PC"),
            (of(4, 2, 5), of(1, 1, 5), "the server"),
            // it could not read what the PC adds, and the other way round the PC finds out by itself when it opens an archive
            (of(1, 1, 6), of(1, 1, 5), "the server"),
            (of(1, 1, 5), of(1, 1, 6), "nobody"),
            (of(1, 1, 5), of(4, 2, 6), "the PC"),
        ] {
            assert_eq!(who(pc, server), expected, "{pc:?} {server:?}");
        }
        for at in 0..Hello::SIZE {
            let mut other = now.pack();
            other[at] ^= 1;
            assert_eq!(Hello::receive(&mut &other[..]).is_err(), at < 6, "byte {at}");
            assert!(Hello::receive(&mut &now.pack()[..at]).is_err(), "{at} bytes");
        }
    }

    /// Whoever claims that a gigabyte follows has not made anybody ask for a gigabyte.
    #[test]
    fn no_message_is_longer_than_it_can_be() {
        let most = |kind: u8| Ask::of(kind).map(Ask::most);
        for kind in 0..=255 {
            for size in [0, 1, 12, 13, 199, 200, 201, 4095, 4096, 4097, MOST_DATA + 8, MOST_DATA + 9, u32::MAX as usize]
            {
                let mut line = vec![kind];
                line.extend((size as u32).to_le_bytes());
                line.resize(HEAD + size.min(MOST_DATA + 9), 7);
                let (mut message, mut rest) = (Message::default(), &line[..]);
                let is_fine = most(kind).is_some_and(|most| size <= most);
                let r = message.receive(&mut rest, most);
                assert_eq!(r.is_ok(), is_fine, "{kind}, {size} bytes: {r:?}");
                assert!(
                    is_fine || message.bytes.capacity() == 0,
                    "{kind}, {size} bytes: somebody has asked for memory"
                );
                assert!(!is_fine || message.body().len() == size && rest.is_empty());
                // the end is missing
                assert!(!is_fine || message.receive(&mut &line[..HEAD + size - 1], most).is_err());
            }
        }
    }

    /// What the server says is never taken for a connection that is lost.
    #[test]
    fn a_no_is_an_answer() {
        for kind in 1..=255 {
            let e = Said::error(kind, b"Not\x07 now.\r\n");
            assert!(e.code != Errc::Io || is_refusal(e.os_code), "{kind}: {e:?}");
            assert_eq!(e.detail, "Not now.");
        }
        assert_eq!(Said::error(1, &[b'x'; 5000]).detail.len(), MOST_WORDS);
        for (e, kind) in [
            (Error { os_code: IN_USE[0], ..Errc::AccessDenied.into() }, Said::InUse),
            (Errc::AccessDenied.into(), Said::No),
            (Errc::DiskFull.into(), Said::DiskFull),
            (Error { os_code: DAMAGED, ..Errc::Io.into() }, Said::BadPlace),
            (Errc::Io.into(), Said::No),
            (Errc::NotFound.into(), Said::NotThere),
            (Errc::AlreadyExists.into(), Said::IsThere),
            (Errc::Corrupt.into(), Said::Damaged),
            (Errc::OutOfMemory.into(), Said::No),
        ] {
            let (said, words) = Said::of(&e);
            assert_eq!(said, kind, "{e:?}");
            assert!(words.ends_with('.'), "{words}");
        }
    }
}
