//! A ZPAQ archive as one piece, although it can lie in several files and be encrypted.
use std::ops::Range;

use super::super::volumes::Volumes;
use crate::archive::crypto::ZpaqCipher;
use crate::base::heap::Roomy;
use crate::base::{Fault, Res};
use crate::codec::zpaq::{Reader, Source, is_beginning};
use crate::{Errc, StopToken};

pub struct Whole {
    file: Volumes,
    cipher: Option<ZpaqCipher>,
}
/// So many bytes tell whether something is an archive, and whether a password is right.
const HEAD: usize = 18;
/// If they are damaged, other blocks tell that. Most have less than 16 MB.
const FAR: u64 = 32 << 20;
impl Whole {
    /// An error if a password is needed, or another one.
    pub fn new(file: Volumes, password: &str, stop: &StopToken) -> Res<Self> {
        let mut all = Self { file, cipher: None };
        if all.is_archive(false, stop)? {
            return Ok(all);
        }
        let mut salt = [0; ZpaqCipher::SALT];
        let is_short = all.read(0, &mut salt, stop)? != salt.len();
        if !password.is_empty() && !is_short {
            all.cipher = Some(ZpaqCipher::new(password, &salt)?);
            if all.is_archive(true, stop)? {
                return Ok(all);
            }
            all.cipher = None;
        }
        // its beginning may be damaged
        if all.is_archive(true, stop)? {
            return Ok(all);
        }
        Err(match () {
            () if is_short || !is_by_chance(&salt) => Errc::NotAnArchive.into(),
            () if password.is_empty() => Errc::PasswordRequired.into(),
            () => Errc::WrongPassword.into(),
        })
    }
    /// Whether it begins like one. `far`: or whether there is a block somewhere behind that, within some megabytes.
    fn is_archive(&self, far: bool, stop: &StopToken) -> Res<bool> {
        let mut head = [0; HEAD];
        self.read(self.begin(), &mut head, stop)?;
        if is_beginning(&head) {
            return Ok(true);
        }
        let mut r = Reader::new(self.stretch(self.begin(), FAR, stop));
        // a block whose head is damaged as well is one
        Ok(far && !matches!(r.block(), Ok(false)))
    }
    pub fn is_encrypted(&self) -> bool {
        self.cipher.is_some()
    }
    /// Where the first block may begin.
    pub fn begin(&self) -> u64 {
        if self.cipher.is_some() { ZpaqCipher::SALT as u64 } else { 0 }
    }
    pub fn size(&self) -> u64 {
        self.file.size()
    }
    /// Returns fewer bytes only at the end.
    pub fn read(&self, at: u64, to: &mut [u8], stop: &StopToken) -> Res<usize> {
        let n = self.file.read(at, to, stop)?;
        if let Some(cipher) = &self.cipher {
            cipher.apply(at, &mut to[..n])?;
        }
        Ok(n)
    }
    /// Whether the disk has refused to read something there. Without a checksum nothing else tells.
    pub fn is_refused(&self, part: Range<u64>) -> bool {
        self.file.first_refused(part).is_some()
    }
    /// What stands from `at` to `end`, piece by piece.
    pub fn stretch<'a>(&'a self, at: u64, end: u64, stop: &'a StopToken) -> Stretch<'a> {
        Stretch { whole: self, from: at, at, end: end.min(self.size()), step: FIRST_STEP, most: MOST, seen: None, stop }
    }
}
/// An encrypted archive begins with 32 bytes that were made by chance. 30 of them are different on average, and never less than 20. In a text or in the head of another kind of file they are.
fn is_by_chance(salt: &[u8; ZpaqCipher::SALT]) -> bool {
    let mut seen = [false; 256];
    salt.iter().for_each(|&b| seen[usize::from(b)] = true);
    seen.iter().filter(|x| **x).count() >= 20
}
pub struct Stretch<'a> {
    whole: &'a Whole,
    from: u64,
    at: u64,
    end: u64,
    step: usize,
    /// Larger ones nobody gets.
    most: usize,
    /// Hears how far somebody has got, before he gets the next piece.
    seen: Option<&'a dyn Fn(u64)>,
    stop: &'a StopToken,
}
/// Lists are short, and there is a lot to pass over between them. Whoever reads on and on gets larger pieces.
const FIRST_STEP: usize = 16 << 10;
const MOST: usize = 1 << 20;
impl<'a> Stretch<'a> {
    pub fn telling(self, seen: &'a dyn Fn(u64)) -> Self {
        Self { seen: Some(seen), ..self }
    }
    /// For whoever needs a second for a megabyte.
    pub fn in_small_steps(&mut self) {
        self.most = 64 << 10;
    }
}
impl Source for Stretch<'_> {
    fn next(&mut self, piece: &mut Vec<u8>) -> Res {
        if self.stop.stopped() {
            return Err(Fault::Cancelled);
        }
        if let Some(seen) = self.seen {
            seen(self.at);
        }
        let n = (self.end.saturating_sub(self.at)).min(self.step as u64) as usize;
        self.step = (2 * self.step).min(self.most);
        piece.clear();
        piece.make_room(n);
        piece.resize(n, 0);
        let got = self.whole.read(self.at, piece, self.stop)?;
        piece.truncate(got);
        self.at += got as u64;
        Ok(())
    }
    fn pass(&mut self, bytes: u64) -> Res {
        self.at = self.at.saturating_add(bytes).min(self.end);
        Ok(())
    }
    fn go_to(&mut self, at: u64) -> Res<bool> {
        self.at = self.from.saturating_add(at).min(self.end);
        self.step = FIRST_STEP;
        Ok(true)
    }
}
