//! How a PC and a server come to know each other. The server shows a code, somebody types it on the PC, and both sides prove that they know it. From then on each knows the other by the fingerprint of its certificate, and the code is worth
//! nothing any more.
//!
//! **What if somebody is in between?** What either side says is made of the code and of both certificates, as it sees them (`proofs`). Whoever is in between has other certificates, so he cannot hand on what he hears. He can only find out
//! the code from it, by trying one after the other, and has to be done while the connection waits. There are a million million codes, and every try takes as long as a password does, about a second.
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use furl_engine::Result;
use furl_engine::base::pool::lock;
use furl_engine::base::system::crypto::{random, stretch};
use furl_engine::base::{Fault, Res};

use crate::{Fingerprint, News, Pc, Server, is_a_name, no};

/// 32 letters and digits that nobody takes for each other, so each stands for five bits.
const LETTERS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// A code works for so long, and for so many tries. That a try is over so soon is what keeps others from guessing.
const LASTS: Duration = Duration::from_secs(10 * 60);
const TRIES: u32 = 5;
/// Of PBKDF2, about a second.
const ROUNDS: u32 = 1_000_000;
/// Half of what comes out of that.
pub(crate) const PROOF: usize = 16;

/// What the server shows, like "K7QF-2MXR".
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Code([u8; 8]);
impl Code {
    fn new() -> Res<Self> {
        let mut some = [0; 8];
        random(&mut some)?;
        Ok(Self(some.map(|x| LETTERS[usize::from(x) % LETTERS.len()])))
    }
    /// As somebody types it: small letters are fine, with or without the line in the middle. None if that can't be a code, which costs nobody a try.
    pub fn typed(text: &str) -> Option<Self> {
        let letters = text.bytes().filter(|x| !matches!(x, b'-' | b' ')).map(|x| x.to_ascii_uppercase());
        let code: [u8; 8] = letters.collect::<Vec<u8>>().try_into().ok()?;
        code.iter().all(|x| LETTERS.contains(x)).then_some(Self(code))
    }
}
impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (front, back) = self.0.split_at(4);
        write!(f, "{}-{}", front.escape_ascii(), back.escape_ascii())
    }
}

/// What the PC says to prove that it knows the code, and what the server answers to prove the same. Nobody can make the second one of the first.
pub(crate) fn proofs(code: &Code, pc: &Fingerprint, server: &Fingerprint) -> Res<[[u8; PROOF]; 2]> {
    let mut key = [0; 2 * PROOF];
    stretch(&code.0, &[*pc, *server].concat(), ROUNDS, &mut key)?;
    Ok(*key.as_chunks().0.as_array().expect("there are two halves"))
}
/// In the same time wherever the first difference is.
pub(crate) fn is_same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |all, (x, y)| all | (x ^ y)) == 0
}

/// What a code is for. Only the owner of the server says that, by asking for one. Whoever types it can't choose, and only hears about it if he knows the code.
#[derive(Clone, PartialEq, Eq, Debug)]
enum What {
    /// A PC that the server doesn't know yet. It gets an empty folder.
    NewPc,
    /// Somebody may read the backups in this folder.
    Reading(PathBuf),
    /// A new PC gets this folder, and the one that had it is nobody here any more.
    NewPcFor(PathBuf),
}
/// A code that the server shows.
pub(crate) struct Invitation {
    code: Code,
    what: What,
    until: Instant,
    tries: u32,
}
impl Server {
    /// A new code for one PC. The one before doesn't work any more.
    pub fn invite(&self) -> Result<Code> {
        self.show_code(What::NewPc)
    }
    /// A code with which somebody can read the backups of this PC, and nothing else, see `readers`. For whoever has lost the PC, and its key with it: nobody can prove any more that it is the same one, so the owner of the server decides.
    pub fn invite_reader(&self, pc: &Pc) -> Result<Code> {
        self.show_code(What::Reading(pc.folder.clone()))
    }
    /// A code with which a new PC gets the backups of this one, and can go on with them. The old PC is nobody here any more then, whoever has it or its key.
    pub fn invite_successor(&self, pc: &Pc) -> Result<Code> {
        self.show_code(What::NewPcFor(pc.folder.clone()))
    }
    fn show_code(&self, what: What) -> Result<Code> {
        let code = Code::new().map_err(|e| e.into_error(&self.folder))?;
        let until = Instant::now() + LASTS;
        *lock(&self.invitation) = Some(Invitation { code: code.clone(), what, until, tries: 0 });
        Ok(code)
    }
    pub fn stop_inviting(&self) {
        *lock(&self.invitation) = None;
    }
    /// The same if the code is for the backups in this folder.
    pub(crate) fn take_back_code_for(&self, folder: &Path) {
        let is_it = |x: &What| matches!(x, What::Reading(x) | What::NewPcFor(x) if x == folder);
        lock(&self.invitation).take_if(|x| is_it(&x.what));
    }
    /// Whether the last code that it has shown still works. If not, a PC has used it, its time is over, or there were too many wrong ones, see `News::WrongCode`.
    pub fn is_inviting(&self) -> bool {
        lock(&self.invitation).as_ref().is_some_and(Invitation::is_open)
    }
    /// A PC wants to be known from now on. `said`: its proof, `own`: the certificate that it has seen of this server. Returns the proof that this one knows the code as well.
    pub(crate) fn pair(&self, pc: &Fingerprint, own: &Fingerprint, said: &[u8], name: &str) -> Res<[u8; PROOF]> {
        if !is_a_name(name) {
            return Err(no("The backup server can't use the name of this PC."));
        }
        let (proof, what) = self.use_code(pc, own, said, false)?;
        match what {
            What::NewPc => self.add(pc, name)?,
            What::NewPcFor(folder) => self.hand_over(pc, &folder)?,
            What::Reading(_) => unreachable!("that was refused"),
        }
        Ok(proof)
    }
    /// Somebody wants to read the backups of the PC that the code is for.
    pub(crate) fn let_read(&self, who: &Fingerprint, own: &Fingerprint, said: &[u8]) -> Res<[u8; PROOF]> {
        let (proof, What::Reading(folder)) = self.use_code(who, own, said, true)? else {
            unreachable!("anything else was refused")
        };
        self.add_reader(who, folder.clone());
        // The owner may have removed the PC while the proof was made. `forget` looks for readers after that, and this looks for the PC after there is a reader, so one of them notices.
        if !self.pcs()?.iter().any(|pc| pc.folder == folder) {
            self.end_reading(&folder);
            return Err(expired());
        }
        Ok(proof)
    }
    /// The proof of the server, and what the code is for, if it is right and for what somebody wants.
    fn use_code(&self, pc: &Fingerprint, own: &Fingerprint, said: &[u8], to_read: bool) -> Res<([u8; PROOF], What)> {
        let (code, left) = {
            let mut invitation = lock(&self.invitation);
            let open = invitation.as_mut().filter(|x| x.is_open()).ok_or_else(expired)?;
            // counted before anybody knows how it ends: whoever tries several at once has no more of them
            open.tries += 1;
            (open.code.clone(), TRIES - open.tries)
        };
        let [of_pc, of_server] = proofs(&code, pc, own)?;
        if !is_same(&of_pc, said) {
            self.tell(News::WrongCode { left });
            return Err(no("This isn't the code that the backup server shows."));
        }
        // it works once, also if two have typed it at the same time
        let mut invitation = lock(&self.invitation);
        let mine = invitation.as_ref().filter(|x| x.code == code).ok_or_else(expired)?;
        if matches!(mine.what, What::Reading(_)) != to_read {
            // whoever hears that knows the code anyway
            return Err(no(if to_read {
                "This code connects a new PC. To restore a PC, choose \"Restore this PC\" on the backup server."
            } else {
                "This code is for restoring a PC. To connect a new PC, use the code under \"Add a PC\" on the backup server."
            }));
        }
        Ok((of_server, invitation.take().ok_or_else(expired)?.what))
    }
}
pub(crate) fn expired() -> Fault {
    no("This code doesn't work any more. Let the backup server show a new one.")
}
impl Invitation {
    fn is_open(&self) -> bool {
        self.tries < TRIES && Instant::now() < self.until
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::to_text;

    #[test]
    fn what_a_code_looks_like() {
        let code = Code::typed("K7QF-2MXR").unwrap();
        assert_eq!(code.to_string(), "K7QF-2MXR");
        for same in ["k7qf2mxr", " K7QF 2MXR ", "K-7-q-F-2-M-x-R"] {
            assert_eq!(Code::typed(same).as_ref(), Some(&code), "{same}");
        }
        for none in
            ["", "K7QF-2MX", "K7QF-2MXRR", "K7QF-2MX0", "K7QF-2MXO", "K7QF-2MX1", "K7QF-2MXI", "K7QF-2MXü", "K7QF_2MXR"]
        {
            assert_eq!(Code::typed(none), None, "{none}");
        }
        // every letter comes at every place, and there are no two the same
        let mut all: Vec<String> = (0..2000).map(|_| Code::new().ok().unwrap().to_string()).collect();
        for place in 0..9 {
            let mut there: Vec<u8> = all.iter().map(|code| code.as_bytes()[place]).collect();
            there.sort_unstable();
            there.dedup();
            assert_eq!(there.len(), if place == 4 { 1 } else { 32 }, "place {place}");
        }
        assert!(all.iter().all(|code| Code::typed(code).is_some_and(|x| x.to_string() == *code)));
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 2000);
    }

    /// Everything counts that goes into it, and who says it.
    #[test]
    fn proofs_are_about_both() {
        let (code, pc, server) = (Code::typed("K7QF-2MXR").unwrap(), [1; 32], [2; 32]);
        let ours = proofs(&code, &pc, &server).ok().unwrap();
        assert_eq!(proofs(&code, &pc, &server).ok().unwrap(), ours);
        // Every Furl has to come to the same, now and later. This is what Python's hashlib makes of it.
        let expected = "82f3247a8665b0953677aa14d5bb633d66737e881e6407739ed23bd6390637ec";
        assert_eq!(to_text(ours.as_flattened().try_into().unwrap()), expected);
        assert_ne!(ours[0], ours[1]);
        for other in [
            proofs(&Code::typed("K7QF-2MXS").unwrap(), &pc, &server),
            proofs(&code, &server, &pc),
            proofs(&code, &[3; 32], &server),
            proofs(&code, &pc, &[3; 32]),
        ] {
            let other = other.ok().unwrap();
            assert!(other.iter().all(|x| !ours.contains(x)));
        }
        assert!(is_same(b"abc", b"abc") && !is_same(b"abc", b"abd") && !is_same(b"abc", b"ab") && !is_same(b"", b"a"));
    }

    /// A server with an empty folder.
    fn server_in(name: &str) -> (Arc<Server>, PathBuf) {
        let folder = std::env::temp_dir().join(format!("furl-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        (Server::new(&folder), folder)
    }
    /// The server shows another code while it still looks whether somebody knows the one before. By then that is too old, and the new one stays.
    #[test]
    fn another_code_meanwhile() {
        let (server, folder) = server_in("meanwhile");
        let (pc, own) = ([1; 32], [2; 32]);
        let [said, _] = proofs(&server.invite().unwrap(), &pc, &own).ok().unwrap();
        let new = std::thread::scope(|scope| {
            let first = scope.spawn(|| server.pair(&pc, &own, &said, "Mine").is_err());
            // this takes as long as a password does, so there is time enough
            while lock(&server.invitation).as_ref().unwrap().tries == 0 {
                std::thread::yield_now();
            }
            let new = server.invite().unwrap();
            assert!(first.join().unwrap(), "his code doesn't count any more");
            new
        });
        assert!(server.is_inviting() && server.pcs().unwrap().is_empty());
        let [said, expected] = proofs(&new, &pc, &own).ok().unwrap();
        assert_eq!(server.pair(&pc, &own, &said, "Mine").ok(), Some(expected));
        fs::remove_dir_all(folder).unwrap();
    }
    /// After ten minutes nobody can use a code any more, whatever he says.
    #[test]
    fn a_code_that_is_too_old() {
        let (server, folder) = server_in("too-old");
        let (pc, own) = ([1; 32], [2; 32]);
        for (age, works) in [(LASTS - Duration::from_secs(60), true), (LASTS, false)] {
            let code = server.invite().unwrap();
            let left = lock(&server.invitation).as_ref().unwrap().until - Instant::now();
            assert!(left <= LASTS && left > LASTS - Duration::from_secs(60));
            lock(&server.invitation).as_mut().unwrap().until -= age;
            let [said, expected] = proofs(&code, &pc, &own).ok().unwrap();
            assert_eq!(server.pair(&pc, &own, &said, "Mine").ok(), works.then_some(expected));
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
